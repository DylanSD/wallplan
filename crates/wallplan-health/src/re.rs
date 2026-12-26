//! JavaScript-flavoured regular expressions on top of fancy-regex.
//!
//! The checks are ported from Floorplan's JavaScript, so patterns are written as in JS and translated here:
//! `\w` and `\d` are ASCII (as in JS, where Rust's are Unicode), a `[` inside a class is a literal, a `{` that
//! doesn't start a repetition is a literal. Matching never fails loudly: a pattern that hits the backtracking
//! limit on hostile input simply doesn't match.

use fancy_regex::{Regex, RegexBuilder};

pub struct Re {
    inner: Option<Inner>,
}

/// Plain patterns run on the `regex` crate (linear time); only lookaround and backreferences need fancy-regex's
/// backtracking engine, whose work per search is capped.
enum Inner {
    Plain(regex::Regex),
    /// `(?<![class])rest` with a plain `rest`: a plain search, then a look at the character before each match.
    NotAfter(regex::Regex, regex::Regex),
    Fancy(Regex),
}

/// Split `(?<![...])rest` into the class and the rest.
fn leading_not_after(pat: &str) -> Option<(&str, &str)> {
    let body = pat.strip_prefix("(?<![")?;
    let b = body.as_bytes();
    let mut i = 0;
    if b.first() == Some(&b'^') {
        i += 1;
    }
    if b.get(i) == Some(&b']') {
        i += 1;
    }
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b']' => break,
            _ => i += 1,
        }
    }
    if body.as_bytes().get(i + 1) != Some(&b')') {
        return None;
    }
    Some((&pat[4..4 + i + 2], &body[i + 2..]))
}

impl Inner {
    fn is_match(&self, s: &str) -> bool {
        match self {
            Inner::Plain(r) => r.is_match(s),
            Inner::Fancy(r) => r.is_match(s).unwrap_or(false),
            Inner::NotAfter(..) => self.caps_at(s, 0).is_some(),
        }
    }
    fn caps_at(&self, s: &str, pos: usize) -> Option<Vec<Option<(usize, usize)>>> {
        match self {
            Inner::Plain(r) => {
                let c = r.captures_at(s, pos)?;
                Some((0..c.len()).map(|i| c.get(i).map(|m| (m.start(), m.end()))).collect())
            }
            Inner::Fancy(r) => {
                let c = r.captures_from_pos(s, pos).ok()??;
                Some((0..c.len()).map(|i| c.get(i).map(|m| (m.start(), m.end()))).collect())
            }
            Inner::NotAfter(class, rest) => {
                let mut at = pos;
                loop {
                    let c = rest.captures_at(s, at)?;
                    let m0 = c.get(0)?;
                    let prev = s[..m0.start()].chars().next_back();
                    let blocked = prev.is_some_and(|p| class.is_match(p.encode_utf8(&mut [0; 4])));
                    if !blocked {
                        return Some((0..c.len()).map(|i| c.get(i).map(|m| (m.start(), m.end()))).collect());
                    }
                    let next = s[m0.start()..].chars().next().map(|ch| m0.start() + ch.len_utf8())?;
                    if next > s.len() {
                        return None;
                    }
                    at = next;
                }
            }
        }
    }
}

/// One match: spans of the whole match and its groups, in the text it was found in.
#[derive(Clone, Debug)]
pub struct M<'a> {
    pub s: &'a str,
    pub g: Vec<Option<(usize, usize)>>,
}

impl<'a> M<'a> {
    /// Start of the whole match.
    pub fn idx(&self) -> usize {
        self.g[0].map(|x| x.0).unwrap_or(0)
    }
    pub fn end(&self) -> usize {
        self.g[0].map(|x| x.1).unwrap_or(0)
    }
    /// Group `i`, if it took part.
    pub fn get(&self, i: usize) -> Option<&'a str> {
        self.g.get(i).copied().flatten().map(|(a, b)| &self.s[a..b])
    }
    /// Group `i`, or "" when it didn't take part.
    pub fn at(&self, i: usize) -> &'a str {
        self.get(i).unwrap_or("")
    }
    pub fn whole(&self) -> &'a str {
        self.at(0)
    }
    pub fn start_of(&self, i: usize) -> Option<usize> {
        self.g.get(i).copied().flatten().map(|x| x.0)
    }
}

/// The JS pattern as a Rust one.
pub fn translate(js: &str) -> String {
    let c: Vec<char> = js.chars().collect();
    let mut out = String::with_capacity(js.len() + 16);
    let mut i = 0;
    let mut in_class = false;
    let mut class_start = false;
    while i < c.len() {
        let ch = c[i];
        if ch == '\\' && i + 1 < c.len() {
            let n = c[i + 1];
            let rep: Option<&str> = match (n, in_class) {
                ('w', false) => Some("[0-9A-Za-z_]"),
                ('w', true) => Some("0-9A-Za-z_"),
                ('W', false) => Some("[^0-9A-Za-z_]"),
                ('d', false) => Some("[0-9]"),
                ('d', true) => Some("0-9"),
                ('D', false) => Some("[^0-9]"),
                ('/', _) => Some("/"),
                _ => None,
            };
            match rep {
                Some(r) => out.push_str(r),
                None => {
                    out.push('\\');
                    out.push(n);
                }
            }
            i += 2;
            class_start = false;
            continue;
        }
        if in_class {
            if ch == ']' && !class_start {
                in_class = false;
                out.push(']');
            } else if ch == '[' {
                out.push_str("\\[");
            } else if (ch == '&' || ch == '~' || ch == '-') && c.get(i + 1) == Some(&ch) {
                out.push('\\');
                out.push(ch);
            } else if ch == ']' {
                // `[]` / `[^]` in JS: an empty class; never in these patterns, keep it literal
                out.push_str("\\]");
            } else {
                out.push(ch);
            }
            class_start = class_start && ch == '^';
            i += 1;
            continue;
        }
        match ch {
            '[' => {
                in_class = true;
                class_start = true;
                out.push('[');
                if c.get(i + 1) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
            }
            '{' => {
                // a repetition is {n}, {n,} or {n,m}
                let mut j = i + 1;
                let mut digits = 0;
                while j < c.len() && c[j].is_ascii_digit() {
                    j += 1;
                    digits += 1;
                }
                let mut ok = digits > 0;
                if ok && j < c.len() && c[j] == ',' {
                    j += 1;
                    while j < c.len() && c[j].is_ascii_digit() {
                        j += 1;
                    }
                }
                ok = ok && j < c.len() && c[j] == '}';
                if ok {
                    out.extend(&c[i..=j]);
                    i = j + 1;
                    continue;
                }
                out.push_str("\\{");
            }
            '}' => out.push_str("\\}"),
            _ => out.push(ch),
        }
        i += 1;
    }
    out
}

impl Re {
    /// Compile a JS pattern with JS flags (`i`, `m`, `s`, `u`; `g` and `y` are ignored: use the methods).
    pub fn new(js: &str, flags: &str) -> Re {
        let mut pre = String::new();
        for f in flags.chars() {
            match f {
                'i' => pre.push('i'),
                'm' => pre.push('m'),
                's' => pre.push('s'),
                _ => {}
            }
        }
        let body = translate(js);
        let pat = if pre.is_empty() { body } else { format!("(?{pre}){body}") };
        let plain = |p: &str| regex::RegexBuilder::new(p).size_limit(64 << 20).dfa_size_limit(64 << 20).build();
        if let Ok(r) = plain(&pat) {
            return Re { inner: Some(Inner::Plain(r)) };
        }
        let flags_pre = if pre.is_empty() { String::new() } else { format!("(?{pre})") };
        let translated = translate(js);
        if let Some((class, rest)) = leading_not_after(&translated) {
            if let (Ok(c), Ok(r)) = (plain(&format!("{flags_pre}^{class}$")), plain(&format!("{flags_pre}{rest}"))) {
                return Re { inner: Some(Inner::NotAfter(c, r)) };
            }
        }
        let built = RegexBuilder::new(&pat)
            .backtrack_limit(5_000_000)
            .delegate_size_limit(64 << 20)
            .delegate_dfa_size_limit(64 << 20)
            .build();
        match built {
            Ok(r) => Re { inner: Some(Inner::Fancy(r)) },
            Err(e) => {
                if cfg!(test) {
                    panic!("pattern {js:?} does not compile as {pat:?}: {e}");
                }
                Re { inner: None }
            }
        }
    }

    pub fn test(&self, s: &str) -> bool {
        self.inner.as_ref().is_some_and(|r| r.is_match(s))
    }

    pub fn exec<'a>(&self, s: &'a str) -> Option<M<'a>> {
        self.exec_from(s, 0)
    }

    pub fn exec_from<'a>(&self, s: &'a str, pos: usize) -> Option<M<'a>> {
        let r = self.inner.as_ref()?;
        let g = r.caps_at(s, floor(s, pos))?;
        Some(M { s, g })
    }

    /// A match that starts exactly at `pos` (JS's sticky `y` flag). The pattern should not need context before
    /// `pos` (no lookbehind at its start).
    pub fn sticky<'a>(&self, s: &'a str, pos: usize) -> Option<M<'a>> {
        if pos > s.len() || !s.is_char_boundary(pos) {
            return None;
        }
        // the leftmost match from here starts here if any match does
        let m = self.exec_from(s, pos)?;
        (m.idx() == pos).then_some(m)
    }

    /// Every match, as JS's matchAll (at most 200k).
    pub fn all<'a>(&self, s: &'a str) -> Vec<M<'a>> {
        let mut out = Vec::new();
        match self.inner.as_ref() {
            None => {}
            Some(Inner::Plain(r)) => {
                for c in r.captures_iter(s).take(200_000) {
                    out.push(M { s, g: (0..c.len()).map(|i| c.get(i).map(|m| (m.start(), m.end()))).collect() });
                }
            }
            Some(Inner::NotAfter(..)) => {
                let mut at = 0;
                while at <= s.len() {
                    let Some(g) = self.inner.as_ref().unwrap().caps_at(s, at) else { break };
                    let (a, b) = g[0].unwrap_or((0, 0));
                    out.push(M { s, g });
                    at = if b > a { b } else { s[b..].chars().next().map(|c| b + c.len_utf8()).unwrap_or(s.len() + 1) };
                    if out.len() >= 200_000 {
                        break;
                    }
                }
            }
            Some(Inner::Fancy(r)) => {
                for c in r.captures_iter(s) {
                    let Ok(c) = c else { break };
                    out.push(M { s, g: (0..c.len()).map(|i| c.get(i).map(|m| (m.start(), m.end()))).collect() });
                    if out.len() >= 200_000 {
                        break;
                    }
                }
            }
        }
        out
    }

    pub fn count(&self, s: &str) -> usize {
        match self.inner.as_ref() {
            None => 0,
            Some(Inner::Plain(r)) => r.find_iter(s).count(),
            Some(Inner::Fancy(r)) => r.find_iter(s).take_while(|m| m.is_ok()).count(),
            Some(Inner::NotAfter(..)) => self.all(s).len(),
        }
    }

    /// Global replace, the replacement worked out per match.
    pub fn replace(&self, s: &str, mut f: impl FnMut(&M) -> String) -> String {
        let mut out = String::with_capacity(s.len());
        let mut last = 0;
        for m in self.all(s) {
            out.push_str(&s[last..m.idx()]);
            out.push_str(&f(&m));
            last = m.end();
        }
        out.push_str(&s[last..]);
        out
    }

    /// Global replace with a fixed string (no `$` expansion).
    pub fn replace_str(&self, s: &str, with: &str) -> String {
        self.replace(s, |_| with.to_string())
    }

    /// The first match only.
    pub fn replace_first(&self, s: &str, f: impl FnOnce(&M) -> String) -> String {
        match self.exec(s) {
            Some(m) => format!("{}{}{}", &s[..m.idx()], f(&m), &s[m.end()..]),
            None => s.to_string(),
        }
    }

    /// Byte index of the first match (JS's search), or None.
    pub fn search(&self, s: &str) -> Option<usize> {
        self.exec(s).map(|m| m.idx())
    }

    /// Split like JS's String.split(regex) without capture groups.
    pub fn split<'a>(&self, s: &'a str) -> Vec<&'a str> {
        let mut out = Vec::new();
        let mut last = 0;
        for m in self.all(s) {
            if m.end() == m.idx() {
                continue;
            }
            out.push(&s[last..m.idx()]);
            last = m.end();
        }
        out.push(&s[last..]);
        out
    }
}

/// The largest char boundary at or before `i`.
pub fn floor(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// `s[a..b]` with both ends moved onto char boundaries and clamped, like JS's slice.
pub fn sl(s: &str, a: usize, b: usize) -> &str {
    let a = floor(s, a);
    let b = floor(s, b).max(a);
    &s[a..b]
}

/// Escape text for use inside a pattern (JS's escapeRe).
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A lazily compiled pattern: `re!(NAME, r"…", "i");`
#[macro_export]
macro_rules! re {
    ($vis:vis $name:ident, $pat:expr) => {
        $vis static $name: std::sync::LazyLock<$crate::re::Re> = std::sync::LazyLock::new(|| $crate::re::Re::new($pat, ""));
    };
    ($vis:vis $name:ident, $pat:expr, $flags:expr) => {
        $vis static $name: std::sync::LazyLock<$crate::re::Re> = std::sync::LazyLock::new(|| $crate::re::Re::new($pat, $flags));
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn translates() {
        assert!(Re::new(r"^[\w.-]+$", "").test("a.b-c"));
        assert!(!Re::new(r"^\w+$", "").test("é"));
        assert!(Re::new(r"[[.]x", "").test("[x"));
        assert!(Re::new(r"\$\{", "").test("${"));
        assert!(Re::new(r"(?<![A-Za-z])AK", "").test("1AK"));
        assert!(Re::new(r"a{2}", "").test("aa"));
        assert!(Re::new(r"x{", "").test("x{"));
        assert!(Re::new(r"(['\x22])a\1", "").test("'a'"));
        let n = Re::new(r"(?<![A-Za-z_\-.])AK\d", "");
        assert!(matches!(n.inner, Some(Inner::NotAfter(..))));
        assert_eq!(n.all("xAK1 AK2 .AK3 AK4").iter().map(|m| m.whole()).collect::<Vec<_>>(), vec!["AK2", "AK4"]);
        assert!(n.test("AK9"));
        let r = Re::new(r"b+", "");
        assert_eq!(r.replace_str("abba", "-"), "a-a");
    }
}
