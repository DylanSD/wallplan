//! Text helpers shared by the extractors: comment stripping that keeps offsets, line numbers, JS-flavoured
//! regex building, and a few of Floorplan's linear-time scanners (`callArgs`, `flattenTemplates`).
//!
//! Everything works on byte offsets. Blanking replaces each byte with a space, so a stripped text has the
//! same length and line breaks as its source and offsets found in it give the right line in the source.

use regex::{Regex, RegexBuilder};

/// Line number (1-based) of a byte offset.
pub struct Lines {
    starts: Vec<usize>,
}

impl Lines {
    pub fn new(s: &str) -> Self {
        let mut starts = vec![0];
        for (i, b) in s.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        Lines { starts }
    }
    pub fn at(&self, offset: usize) -> u32 {
        // the last start <= offset
        let i = self.starts.partition_point(|&s| s <= offset);
        i.max(1) as u32
    }
}

/// Build a regex from a JavaScript pattern: `\w`, `\d` and `\b` are ASCII as in JS, `.` and `$` treat
/// `\r` as a line end, size limits are generous (counted repeats like `{0,2000}`).
pub fn re(js: &str) -> Regex {
    re_flags(js, "")
}

/// `flags`: any of `m` (multi-line), `i` (case-insensitive), `s` (dot matches newline).
pub fn re_flags(js: &str, flags: &str) -> Regex {
    let pat = convert(js);
    let mut b = RegexBuilder::new(&pat);
    b.size_limit(256 << 20).dfa_size_limit(64 << 20).crlf(true);
    if flags.contains('m') {
        b.multi_line(true);
    }
    if flags.contains('i') {
        b.case_insensitive(true);
    }
    if flags.contains('s') {
        b.dot_matches_new_line(true);
    }
    match b.build() {
        Ok(r) => r,
        Err(e) => panic!("bad pattern {js}: {e}"),
    }
}

fn convert(js: &str) -> String {
    let mut out = String::with_capacity(js.len() + 16);
    let mut in_class = false;
    let mut chars = js.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let Some(n) = chars.next() else {
                    out.push('\\');
                    break;
                };
                match (n, in_class) {
                    ('w', false) => out.push_str("[0-9A-Za-z_]"),
                    ('w', true) => out.push_str("0-9A-Za-z_"),
                    ('d', false) => out.push_str("[0-9]"),
                    ('d', true) => out.push_str("0-9"),
                    ('W', false) => out.push_str("[^0-9A-Za-z_]"),
                    ('b', false) => out.push_str("(?-u:\\b)"),
                    ('B', false) => out.push_str("(?-u:\\B)"),
                    ('/', _) => out.push('/'),
                    _ => {
                        out.push('\\');
                        out.push(n);
                    }
                }
            }
            '[' if !in_class => {
                in_class = true;
                out.push('[');
                if chars.peek() == Some(&'^') {
                    out.push('^');
                    chars.next();
                }
                // a ] right at the start is literal in Rust, but JS's [] / [^] never appear in these patterns
            }
            '[' if in_class => out.push_str("\\["),
            ']' if in_class => {
                in_class = false;
                out.push(']');
            }
            '$' if in_class => out.push_str("\\$"),
            '&' | '~' | '-' if in_class => {
                // Rust treats `&&`, `~~` and `--` in classes as set operations
                if c == '-' {
                    out.push('-');
                } else {
                    out.push('\\');
                    out.push(c);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

pub fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}
pub fn is_ident(b: u8) -> bool {
    is_word(b) || b == b'$'
}
pub fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// The byte before `i`, or 0.
pub fn prev(s: &str, i: usize) -> u8 {
    if i == 0 {
        0
    } else {
        s.as_bytes()[i - 1]
    }
}

/// All matches of `re` in `s` whose start passes `ok(start)`, retrying one character later when it does
/// not, as a JavaScript lookbehind at the pattern's start would.
pub fn find_lb<'a>(
    re: &'a Regex,
    s: &'a str,
    ok: impl Fn(usize) -> bool + 'a,
) -> impl Iterator<Item = regex::Captures<'a>> + 'a {
    let mut at = 0usize;
    std::iter::from_fn(move || {
        while at <= s.len() {
            let c = re.captures_at(s, at)?;
            let m = c.get(0).unwrap();
            if ok(m.start()) {
                at = if m.end() > m.start() { m.end() } else { next_char(s, m.end()) };
                return Some(c);
            }
            at = next_char(s, m.start());
        }
        None
    })
}

pub fn next_char(s: &str, i: usize) -> usize {
    let mut j = i + 1;
    while j < s.len() && !s.is_char_boundary(j) {
        j += 1;
    }
    j
}

/// Clamp `i` down to a char boundary.
pub fn floor_char(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// `&s[a..b]` with both ends clamped to char boundaries.
pub fn slice(s: &str, a: usize, b: usize) -> &str {
    let b = floor_char(s, b);
    let a = floor_char(s, a.min(b));
    &s[a..b]
}

pub fn g<'a>(c: &regex::Captures<'a>, i: usize) -> Option<&'a str> {
    c.get(i).map(|m| m.as_str())
}
pub fn gs<'a>(c: &regex::Captures<'a>, i: usize) -> &'a str {
    c.get(i).map(|m| m.as_str()).unwrap_or("")
}
pub fn start(c: &regex::Captures) -> usize {
    c.get(0).map(|m| m.start()).unwrap_or(0)
}
pub fn end(c: &regex::Captures) -> usize {
    c.get(0).map(|m| m.end()).unwrap_or(0)
}

fn blank_into(out: &mut Vec<u8>, part: &[u8]) {
    out.extend(part.iter().map(|&b| if b == b'\n' { b'\n' } else { b' ' }));
}

/// Every character but line breaks as a space.
pub fn blank(s: &str) -> String {
    let mut v = Vec::with_capacity(s.len());
    blank_into(&mut v, s.as_bytes());
    String::from_utf8(v).unwrap_or_default()
}

fn to_string(v: Vec<u8>) -> String {
    String::from_utf8(v).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Comments blanked (C, JS, Go, Rust, Java, C#, Swift…), strings stepped over so a `/*` inside one stays.
pub fn strip_cstyle(src: &str) -> String {
    let s = src.as_bytes();
    let n = s.len();
    let mut out: Vec<u8> = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        let c = s[i];
        if c == b'"' || c == b'\'' || c == b'`' {
            let mut j = i + 1;
            while j < n && s[j] != c && (c == b'`' || s[j] != b'\n') {
                j += if s[j] == b'\\' { 2 } else { 1 };
            }
            let e = (j + 1).min(n);
            out.extend_from_slice(&s[i..e]);
            i = j + 1;
            continue;
        }
        let mut endp: Option<usize> = None;
        if c == b'/' && i + 1 < n && s[i + 1] == b'*' {
            endp = Some(find_bytes(s, b"*/", i + 2).map(|e| e + 2).unwrap_or(n));
        } else if c == b'/' && i + 1 < n && s[i + 1] == b'/' && !(i > 0 && (s[i - 1] == b':' || s[i - 1] == b'\\')) {
            endp = Some(memchr(s, b'\n', i).unwrap_or(n));
        }
        if let Some(e) = endp {
            blank_into(&mut out, &s[i..e]);
            i = e;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out.truncate(n);
    to_string(out)
}

/// `#` comments blanked where `#` starts the text or follows whitespace (Python, Ruby, shell).
pub fn strip_hash(src: &str) -> String {
    let s = src.as_bytes();
    let mut out = s.to_vec();
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'#' && (i == 0 || is_space(s[i - 1])) {
            let e = memchr(s, b'\n', i).unwrap_or(s.len());
            for b in &mut out[i..e] {
                *b = b' ';
            }
            i = e;
            continue;
        }
        i += 1;
    }
    to_string(out)
}

pub fn memchr(s: &[u8], b: u8, from: usize) -> Option<usize> {
    if from >= s.len() {
        return None;
    }
    s[from..].iter().position(|&x| x == b).map(|p| p + from)
}

pub fn find_bytes(s: &[u8], pat: &[u8], from: usize) -> Option<usize> {
    if from >= s.len() || pat.is_empty() || pat.len() > s.len() {
        return None;
    }
    s[from..].windows(pat.len()).position(|w| w == pat).map(|p| p + from)
}

/// `s.indexOf(ch, from)` answered for increasing `from` in one forward pass overall (Floorplan's
/// forwardIndexOf): a cached answer is reused while it is still ahead.
pub struct Forward<'a> {
    s: &'a [u8],
    ch: u8,
    from0: usize,
    found: Option<usize>,
    started: bool,
}
impl<'a> Forward<'a> {
    pub fn new(s: &'a str, ch: u8) -> Self {
        Forward { s: s.as_bytes(), ch, from0: 0, found: None, started: false }
    }
    pub fn next(&mut self, from: usize) -> Option<usize> {
        if self.started && from >= self.from0 && self.found.is_none_or(|f| f >= from) {
            return self.found;
        }
        self.started = true;
        self.from0 = from;
        self.found = memchr(self.s, self.ch, from);
        self.found
    }
}

/// Top-level arguments of a call from `start` (just inside its `(`) to its `)`, skipping strings; None when it
/// doesn't close within `limit` bytes. Empty arguments are dropped. Returns (args, offset of `)`).
pub fn call_args(src: &str, start: usize, limit: usize) -> Option<(Vec<String>, usize)> {
    let s = src.as_bytes();
    let mut args = Vec::new();
    let mut depth = 0i32;
    let mut quote = 0u8;
    let mut from = start;
    let stop = s.len().min(start.saturating_add(limit));
    let mut i = start;
    while i < stop {
        let c = s[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' | b'\'' | b'`' => quote = c,
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth > 0 {
                    depth -= 1;
                } else {
                    if c != b')' {
                        return None;
                    }
                    args.push(slice(src, from, i).to_string());
                    args.retain(|a| !a.trim().is_empty());
                    return Some((args, i));
                }
            }
            b',' if depth == 0 => {
                args.push(slice(src, from, i).to_string());
                from = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Collapse every `${…}` inside template literals to `${x}`, counting braces.
pub fn flatten_templates(line: &str) -> String {
    let s = line.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(s.len());
    let mut in_tpl = false;
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c == b'\\' {
            out.push(c);
            if i + 1 < s.len() {
                out.push(s[i + 1]);
            }
            i += 2;
            continue;
        }
        if c == b'`' {
            in_tpl = !in_tpl;
            out.push(c);
            i += 1;
            continue;
        }
        if in_tpl && c == b'$' && i + 1 < s.len() && s[i + 1] == b'{' {
            let mut depth = 1;
            let mut j = i + 2;
            while j < s.len() && depth > 0 {
                if s[j] == b'{' {
                    depth += 1;
                } else if s[j] == b'}' {
                    depth -= 1;
                }
                j += 1;
            }
            out.extend_from_slice(b"${x}");
            i = j;
            continue;
        }
        out.push(c);
        i += 1;
    }
    to_string(out)
}

/// A quoted literal at the start of `s`: `"x"`, `'x'` or `` `x` `` → (quote, body).
pub fn quoted(s: &str) -> Option<(u8, &str)> {
    let b = s.as_bytes();
    if b.len() >= 2 && matches!(b[0], b'"' | b'\'' | b'`') && b[b.len() - 1] == b[0] {
        Some((b[0], &s[1..s.len() - 1]))
    } else {
        None
    }
}

/// String literals on a line, as JS's `/(["'`])((?:\\.|(?!\1)[^\\\n])*)\1/g` finds them: (start, body).
pub fn str_literals(line: &str) -> Vec<(usize, &str)> {
    let s = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let q = s[i];
        if q == b'"' || q == b'\'' || q == b'`' {
            let mut j = i + 1;
            let mut closed = None;
            while j < s.len() {
                let c = s[j];
                if c == b'\\' {
                    if j + 1 < s.len() && s[j + 1] != b'\n' && s[j + 1] != b'\r' {
                        // `\\.`: . doesn't match line ends
                        j += 2;
                        continue;
                    }
                    break;
                }
                if c == b'\n' {
                    break;
                }
                if c == q {
                    closed = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(e) = closed {
                out.push((i, slice(line, i + 1, e)));
                i = e + 1;
                continue;
            }
            // no match from here: JS tries the next position
        }
        i += 1;
    }
    out
}

pub fn last_dot(s: &str) -> &str {
    s.rsplit('.').next().unwrap_or(s)
}

/// JS `String.prototype.trim` for the usual whitespace.
pub fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strip_keeps_offsets() {
        let s = "a /* x */ b // c\n'/*' d";
        let t = strip_cstyle(s);
        assert_eq!(t.len(), s.len());
        assert!(t.contains("'/*' d"));
        assert!(!t.contains("// c"));
    }
    #[test]
    fn flatten() {
        assert_eq!(flatten_templates("fetch(`${API}/users/${id}`)"), "fetch(`${x}/users/${x}`)");
    }
    #[test]
    fn lines() {
        let l = Lines::new("a\nb\nc");
        assert_eq!(l.at(0), 1);
        assert_eq!(l.at(2), 2);
        assert_eq!(l.at(4), 3);
    }
    #[test]
    fn convert_patterns() {
        let r = re(r"[\w$]+\b");
        assert!(r.is_match("a$b"));
        let r = re(r"[^\]]*");
        assert!(r.is_match("x"));
    }
}
