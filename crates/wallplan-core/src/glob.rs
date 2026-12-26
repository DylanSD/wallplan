//! Globs as Floorplan matches them: `**` across folders, `*` within one, `?`, `{a,b}`, `[abc]`, and a whole
//! bracketed folder name (`[id]`, `[...slug]`) matched literally. A pattern with no wildcard also matches
//! everything under it as a folder. Patterns are bounded so a careless one cannot make matching slow.

use regex::Regex;
use std::sync::OnceLock;

pub const MAX_LEN: usize = 300;
pub const MAX_WILDCARDS: usize = 12;
pub const MAX_BRACES: usize = 8;

#[derive(Debug, Clone, thiserror::Error, PartialEq)]
#[error("\"{glob}\" is not a valid pattern: {problem}")]
pub struct GlobError {
    pub glob: String,
    pub problem: String,
}

#[derive(Debug, Clone)]
pub struct Glob {
    pub glob: String,
    /// Length of the literal prefix: between nodes at the same depth, the more specific glob wins.
    pub specificity: usize,
    matcher: Matcher,
}

#[derive(Debug, Clone)]
enum Matcher {
    Literal(String),
    Re { re: Regex, under: Regex },
}

impl Glob {
    pub fn new(glob: &str) -> Result<Self, GlobError> {
        if let Some(problem) = problem(glob) {
            return Err(GlobError { glob: glob.chars().take(60).collect(), problem });
        }
        let g = tidy(glob);
        let literal_prefix = g.split(|c| matches!(c, '*' | '?' | '{' | '[')).next().unwrap_or("").len();
        if !g.contains(['*', '?', '{', '[']) {
            return Ok(Glob { glob: glob.to_string(), specificity: g.len(), matcher: Matcher::Literal(g) });
        }
        let re = to_regex(&g).map_err(|p| GlobError { glob: glob.into(), problem: p })?;
        let under = to_regex(&format!("{g}/**")).map_err(|p| GlobError { glob: glob.into(), problem: p })?;
        Ok(Glob { glob: glob.to_string(), specificity: literal_prefix, matcher: Matcher::Re { re, under } })
    }

    pub fn is_match(&self, path: &str) -> bool {
        match &self.matcher {
            Matcher::Literal(g) => {
                path == g || (path.len() > g.len() && path.starts_with(g.as_str()) && path.as_bytes()[g.len()] == b'/')
            }
            Matcher::Re { re, under } => re.is_match(path) || under.is_match(path),
        }
    }
}

/// Why a glob can't be used, in plain words, or `None` when it is fine.
pub fn problem(glob: &str) -> Option<String> {
    if glob.len() > MAX_LEN {
        return Some(format!("it is longer than {MAX_LEN} characters"));
    }
    let g = tidy(glob);
    static WILD: OnceLock<Regex> = OnceLock::new();
    let wild = WILD.get_or_init(|| Regex::new(r"\*+|\?").unwrap());
    if wild.find_iter(&g).count() > MAX_WILDCARDS {
        return Some(format!("it has more than {MAX_WILDCARDS} wildcards (* or ?)"));
    }
    if g.matches('{').count() > MAX_BRACES {
        return Some(format!("it has more than {MAX_BRACES} {{…}} groups"));
    }
    if let Err(p) = to_regex(&g) {
        return Some(p);
    }
    if let Err(p) = to_regex(&format!("{g}/**")) {
        return Some(p);
    }
    None
}

/// Forward slashes, no leading `./` or trailing `/`, repeated `**` segments folded into one.
pub fn tidy(glob: &str) -> String {
    static REPEAT: OnceLock<Regex> = OnceLock::new();
    static STARS: OnceLock<Regex> = OnceLock::new();
    let mut g = glob.replace('\\', "/");
    if let Some(rest) = g.strip_prefix("./") {
        g = rest.to_string();
    }
    if g.ends_with('/') {
        g.pop();
    }
    let repeat = REPEAT.get_or_init(|| Regex::new(r"(^|/)\*\*(?:/\*\*)+(/|$)").unwrap());
    while repeat.is_match(&g) {
        g = repeat.replace_all(&g, "$1**$2").into_owned();
    }
    let stars = STARS.get_or_init(|| Regex::new(r"\*{3,}").unwrap());
    stars.replace_all(&g, "**").into_owned()
}

fn is_folder_bracket(seg: &str) -> bool {
    static SEG: OnceLock<Regex> = OnceLock::new();
    SEG.get_or_init(|| Regex::new(r"^\[\[?(\.\.\.)?[A-Za-z_$][\w$-]*\]\]?$").unwrap()).is_match(seg)
}

fn to_regex(g: &str) -> Result<Regex, String> {
    let chars: Vec<char> = g.chars().collect();
    let mut re = String::from("^");
    let mut braces = 0usize;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '*' => {
                if chars.get(i + 1) == Some(&'*') {
                    let at_start = i == 0 || chars[i - 1] == '/';
                    let at_end = i + 2 == chars.len() || chars[i + 2] == '/';
                    if at_start && at_end {
                        if i + 2 == chars.len() {
                            re.push_str(".*");
                            i += 2;
                        } else {
                            re.push_str("(?:.*/)?");
                            i += 3;
                        }
                        continue;
                    }
                    re.push_str(".*");
                    i += 2;
                    continue;
                }
                re.push_str("[^/]*");
                i += 1;
            }
            '?' => {
                re.push_str("[^/]");
                i += 1;
            }
            '{' => {
                braces += 1;
                re.push_str("(?:");
                i += 1;
            }
            '}' if braces > 0 => {
                braces -= 1;
                re.push(')');
                i += 1;
            }
            ',' if braces > 0 => {
                re.push('|');
                i += 1;
            }
            '[' => {
                if i == 0 || chars[i - 1] == '/' {
                    let end = chars[i..].iter().position(|&c| c == '/').map(|p| i + p).unwrap_or(chars.len());
                    let seg: String = chars[i..end].iter().collect();
                    if is_folder_bracket(&seg) {
                        re.push_str(&regex::escape(&seg));
                        i = end;
                        continue;
                    }
                }
                let close = chars[i + 1..].iter().position(|&c| c == ']').map(|p| i + 1 + p);
                let Some(j) = close else { return Err("it has a \"[\" with no \"]\" to close it".into()) };
                let mut set: String = chars[i + 1..j].iter().collect();
                if let Some(rest) = set.strip_prefix('!') {
                    set = format!("^{rest}");
                }
                if set.is_empty() || set == "^" {
                    return Err("it has an empty [] set".into());
                }
                let sc: Vec<char> = set.chars().collect();
                for k in 0..sc.len().saturating_sub(2) {
                    if sc[k + 1] == '-' && sc[k] > sc[k + 2] {
                        return Err(format!("its range [{}-{}] runs backwards", sc[k], sc[k + 2]));
                    }
                }
                re.push('[');
                re.push_str(&set.replace('\\', "\\\\").replace('[', "\\["));
                re.push(']');
                i = j + 1;
            }
            _ => {
                re.push_str(&regex::escape(&c.to_string()));
                i += 1;
            }
        }
    }
    if braces > 0 {
        return Err("it has a \"{\" with no \"}\" to close it".into());
    }
    re.push('$');
    Regex::new(&re).map_err(|_| "it is not a pattern this map understands".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(g: &str, p: &str) -> bool {
        Glob::new(g).unwrap().is_match(p)
    }

    #[test]
    fn literals_match_as_folders() {
        assert!(m("shop-web/src", "shop-web/src/app/page.tsx"));
        assert!(m("shop-web/src", "shop-web/src"));
        assert!(!m("shop-web/src", "shop-web/srcx/a.ts"));
    }

    #[test]
    fn stars() {
        assert!(m("src/**", "src/a/b/c.ts"));
        assert!(m("**/*.test.tsx", "a/b/c.test.tsx"));
        assert!(m("**/*.test.tsx", "c.test.tsx"));
        assert!(m("src/*.ts", "src/a.ts"));
        assert!(!m("src/*.ts", "src/x/a.ts"));
        assert!(m("shop-web/src/lib/api*", "shop-web/src/lib/api.ts"));
    }

    #[test]
    fn braces_and_sets() {
        assert!(m("src/{a,b}", "src/b/x.ts"));
        assert!(m("f[0-9].py", "f3.py"));
        assert!(!m("f[0-9].py", "fx.py"));
    }

    #[test]
    fn next_folders_are_literal() {
        assert!(m("app/orders/[id]/**", "app/orders/[id]/page.tsx"));
        assert!(!m("app/orders/[id]/**", "app/orders/i/page.tsx"));
    }

    #[test]
    fn problems_are_plain() {
        assert_eq!(problem("[evil").unwrap(), "it has a \"[\" with no \"]\" to close it");
        assert!(problem("{a,b").unwrap().contains("no \"}\""));
        assert!(problem("f[z-a].py").unwrap().contains("backwards"));
        assert!(problem("src/**").is_none());
    }

    #[test]
    fn specificity() {
        assert!(Glob::new("backend/app/**").unwrap().specificity > Glob::new("backend/**").unwrap().specificity);
    }
}
