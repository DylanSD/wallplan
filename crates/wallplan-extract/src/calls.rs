//! Web requests a file makes (`fetch('/api/x')`, `axios.post(…)`, `requests.get(f"{BASE}/x")`) and the hosts
//! it calls. Port of Floorplan's extractCalls and its helpers: line by line, literal strings on lines that
//! look like HTTP code.

use crate::util::*;
use regex::Regex;
use std::sync::LazyLock;
use wallplan_core::model::{Call, HostRef};

macro_rules! lazy_re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| re($pat));
    };
    ($name:ident, $pat:expr, $flags:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| re_flags($pat, $flags));
    };
}
pub(crate) use lazy_re;

lazy_re!(HTTP_CTX_A, r#"\b(fetch|axios|ky|got|request|requests|httpx|aiohttp|session|client|http|https|api|Api|API|endpoint|Endpoint|url|Url|URL|BASE|base|withUrl|WithUrl)\b|\.(get|post|put|patch|delete|head)\s*(<[^>]*>)?\s*\(|\b(?:api[A-Z]\w*|(?:http|fetch|request)(?:Get|Post|Put|Patch|Delete|Send|Json|Data|Api)\w*)\s*(?:<[^()]*>)?\s*\("#);
lazy_re!(HTTP_CTX_C, r#"(get|post|put|patch|delete)\s*\(\s*[rf]?["'`]/"#);
lazy_re!(HELPER_VERB, r#"\b(?:api|http|fetch|request)(Get|Post|Put|Patch|Delete)\w*\s*(?:<[^()]*>)?\s*\("#);
lazy_re!(HELPER_ARG_VERB, r#"\b(?:api|http|fetch|request)[A-Z]\w*\s*(?:<[^()]*>)?\s*\(\s*["'`](GET|POST|PUT|PATCH|DELETE|get|post|put|patch|delete)["'`]\s*,"#);
lazy_re!(NAV_CONTEXT, r#"\b(router\.(push|replace|prefetch)|navigate|redirect|href|revalidatePath|pathname|Link|to=|location\.)\b|window\.location"#);
lazy_re!(IGNORED_HOST, r#"^(localhost|127\.0\.0\.1|0\.0\.0\.0)(:\d+)?$|\.(test|example|invalid|local|localhost|internal)(:\d+)?$|(^|\.)example\.(com|org|net)$"#);
lazy_re!(FILE_EXT_TAIL, r#"\.(png|jpe?g|gif|svg|ico|webp|css|js|mjs|ts|tsx|json|html?|txt|md|pdf|csv|xml|woff2?|ttf|map)$"#, "i");
lazy_re!(METHOD_CALL_DOT, r#"\.(get|post|put|patch|delete)\s*(?:<[^>]*>)?\s*\("#, "i");
lazy_re!(METHOD_CALL_BARE, r#"(get|post|put|patch|delete)\s*\(\s*[rf]?["'`]/"#, "i");
lazy_re!(METHOD_OPT, r#"method\s*[:=]\s*["'`](\w+)"#, "i");
lazy_re!(ASSIGN, r#"(?:\b(?:const|let|var)\s+|^\s*(?:self\.|this\.)?)([A-Za-z_$][\w$]*)\s*(?::\s*[\w<>\[\]|. ]+?\s*)?="#);
lazy_re!(VAR_USE, r#"(?:\.(get|post|put|patch|delete|head|request)\s*(?:<[^>]*>)?\s*\(|\b(?:fetch|axios|ky|got|request|urlopen)\s*\(|\brequests\.(get|post|put|patch|delete)\s*\()\s*([A-Za-z_$][\w$]*)"#, "i");
lazy_re!(WRAPPED_CALL, r#"\.(get|post|put|patch|delete)\s*(?:<[^\n]{0,200}>)?\s*\(\s*$"#, "i");
lazy_re!(CF_FN, r#"^https?://[^/\s]*\.cloudfunctions\.net(/.*)$"#, "i");
lazy_re!(ABS, r#"^https?://([^/${}\s]+)(.*)$"#, "i");
lazy_re!(LEAD_INTERP, r#"^(?:\$\{[^}]*\}|\{[^}]*\})+"#);
lazy_re!(TAIL_INTERP, r#"([A-Za-z0-9_\-])(?:\$\{[^}]*\}|\{[^}]*\})+$"#);
lazy_re!(PATH_OK, r#"^/[\w\-.~%/*${}:@<>\[\]]*$"#);
lazy_re!(INTERP, r#"\$\{[^}]*\}|\{[^}]*\}"#);
lazy_re!(LETTERS2, r#"[a-zA-Z]{2,}"#);
lazy_re!(HTTP_VERB_ONLY, r#"^(get|post|put|patch|delete|head|options)$"#, "i");

/// JavaScript's `length`: UTF-16 code units.
pub fn jslen(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.encode_utf16().count()
    }
}

pub fn http_context(line: &str) -> bool {
    HTTP_CTX_A.is_match(line) || find_lb(&HTTP_CTX_C, line, |i| !matches!(prev(line, i), b'.') && !is_ident(prev(line, i))).next().is_some()
}

/// The verb of `x.post(`, or of a bare `post("/…")` helper.
pub fn method_call(line: &str) -> Option<String> {
    let a = METHOD_CALL_DOT.captures(line);
    let b = find_lb(&METHOD_CALL_BARE, line, |i| !is_ident(prev(line, i))).next();
    match (a, b) {
        (Some(a), Some(b)) => Some(if start(&a) <= start(&b) { gs(&a, 1) } else { gs(&b, 1) }.to_string()),
        (Some(a), None) => Some(gs(&a, 1).to_string()),
        (None, Some(b)) => Some(gs(&b, 1).to_string()),
        _ => None,
    }
}

pub fn method_opt(s: &str) -> Option<String> {
    METHOD_OPT.captures(s).map(|c| gs(&c, 1).to_string())
}

fn assigned(line: &str) -> Option<String> {
    let mut at = 0;
    while at <= line.len() {
        let c = ASSIGN.captures_at(line, at)?;
        let e = end(&c);
        let next = line.as_bytes().get(e).copied();
        if next != Some(b'=') && next != Some(b'>') {
            return Some(gs(&c, 1).to_string());
        }
        at = next_char(line, start(&c));
    }
    None
}

/// Where variable `name` is passed to an HTTP call within the next lines: Some(method or None).
fn variable_use(lines: &[&str], i: usize, name: &str) -> Option<Option<String>> {
    if name.contains('$') {
        return None; // as in JS, where `$` in the built pattern is an anchor
    }
    let lname = name.to_ascii_lowercase();
    for j in (i + 1)..lines.len().min(i + 10) {
        if jslen(lines[j]) > 500 {
            continue;
        }
        for c in VAR_USE.captures_iter(lines[j]) {
            let id = gs(&c, 3);
            if id.len() < name.len() || !id.is_char_boundary(name.len()) || id[..name.len()].to_ascii_lowercase() != lname {
                continue;
            }
            if let Some(&b) = id.as_bytes().get(name.len()) {
                if is_word(b) && name.as_bytes().last().is_some_and(|&l| is_word(l)) {
                    continue;
                }
            }
            let m1 = g(&c, 1).filter(|v| !v.eq_ignore_ascii_case("request"));
            let verb = m1.or(g(&c, 2)).map(|s| s.to_string()).or_else(|| {
                let joined = lines[j..lines.len().min(j + 4)].join(" ");
                method_opt(&joined)
            });
            let verb = verb.unwrap_or_default().to_uppercase();
            return Some(if verb.is_empty() { None } else { Some(verb) });
        }
    }
    None
}

fn method_below(lines: &[&str], i: usize) -> Option<String> {
    let depth_of = |l: &str, mut d: i64| {
        for b in l.bytes() {
            if b == b'(' {
                d += 1
            } else if b == b')' {
                d -= 1
            }
        }
        d
    };
    let mut depth = if jslen(lines[i]) <= 500 { depth_of(lines[i], 0) } else { 0 };
    let mut j = i + 1;
    while depth > 0 && j < lines.len().min(i + 12) {
        if jslen(lines[j]) > 500 {
            return None;
        }
        if let Some(m) = method_opt(lines[j]) {
            return if HTTP_VERB_ONLY.is_match(&m) { Some(m) } else { None };
        }
        depth = depth_of(lines[j], depth);
        j += 1;
    }
    None
}

pub struct Normal {
    pub host: Option<String>,
    pub path: Option<String>,
}

pub fn normalize_call_literal(raw: &str) -> Option<Normal> {
    let mut s = trim(raw).to_string();
    let mut host = None;
    if let Some(c) = CF_FN.captures(&s) {
        s = gs(&c, 1).to_string();
    }
    if let Some(c) = ABS.captures(&s) {
        host = Some(gs(&c, 1).to_lowercase());
        let rest = gs(&c, 2);
        s = if rest.is_empty() { "/".to_string() } else { rest.to_string() };
    }
    s = LEAD_INTERP.replace(&s, "").into_owned();
    if !s.starts_with('/') {
        return None;
    }
    if let Some(p) = s.find(['?', '#']) {
        s.truncate(p);
    }
    s = TAIL_INTERP.replace(&s, "$1").into_owned();
    if !PATH_OK.is_match(&s) || FILE_EXT_TAIL.is_match(&s) {
        return None;
    }
    if !LETTERS2.is_match(&INTERP.replace_all(&s, "")) {
        return host.map(|h| Normal { host: Some(h), path: None });
    }
    Some(Normal { host, path: Some(s) })
}

pub fn ignored_host(h: &str) -> bool {
    IGNORED_HOST.is_match(h)
}

pub fn wrapped_call(line: &str) -> Option<String> {
    WRAPPED_CALL.captures(line).map(|c| gs(&c, 1).to_string())
}

/// Floorplan's extractCalls over comment-stripped `src`. `skip`: lines that are route definitions.
pub fn extract_calls(src: &str, at: &Lines, skip: Option<&dyn Fn(&str) -> bool>) -> (Vec<Call>, Vec<HostRef>) {
    let mut calls = Vec::new();
    let mut hosts = Vec::new();
    let lines: Vec<&str> = src.split('\n').collect();
    let mut offset = 0usize;
    for i in 0..lines.len() {
        let raw = lines[i];
        let line_start = offset;
        offset += raw.len() + 1;
        // a line far over the limit can't pass it once flattened: skip the work
        if raw.len() > 500 * 4 + 4 && !raw.contains("${") {
            continue;
        }
        let line = flatten_templates(raw);
        if jslen(&line) > 500 || NAV_CONTEXT.is_match(&line) {
            continue;
        }
        if let Some(sk) = skip {
            if sk(&line) {
                continue;
            }
        }
        let assigned = assigned(&line);
        let use_ = assigned.as_deref().and_then(|a| variable_use(&lines, i, a));
        let wrapped = if i > 0 && line.trim_start().starts_with(['"', '\'', '`']) && jslen(lines[i - 1]) <= 500 {
            wrapped_call(lines[i - 1])
        } else {
            None
        };
        if !http_context(&line) && use_.is_none() && wrapped.is_none() {
            continue;
        }
        let method = method_call(&line)
            .or_else(|| HELPER_ARG_VERB.captures(&line).map(|c| gs(&c, 1).to_string()))
            .or_else(|| HELPER_VERB.captures(&line).map(|c| gs(&c, 1).to_string()))
            .or_else(|| method_opt(&line))
            .or_else(|| use_.clone().flatten())
            .or_else(|| wrapped.clone())
            .or_else(|| method_below(&lines, i))
            .unwrap_or_default()
            .to_uppercase();
        for (_, body) in str_literals(&line) {
            let Some(n) = normalize_call_literal(body) else { continue };
            let line_no = at.at(line_start);
            if let Some(h) = &n.host {
                if !ignored_host(h) && !h.contains("${") && !h.contains('{') {
                    hosts.push(HostRef { host: h.clone(), line: line_no });
                }
            }
            if let (Some(p), None) = (&n.path, &n.host) {
                calls.push(Call { path: p.clone(), method: method.clone(), line: line_no });
            }
        }
    }
    (calls, hosts)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalizes() {
        assert_eq!(normalize_call_literal("/api/orders/${x}").unwrap().path.as_deref(), Some("/api/orders/${x}"));
        assert_eq!(normalize_call_literal("https://api.stripe.com/v1/charges").unwrap().host.as_deref(), Some("api.stripe.com"));
        assert!(normalize_call_literal("/logo.png").is_none());
        assert_eq!(normalize_call_literal("${BASE}/items${qs}").unwrap().path.as_deref(), Some("/items"));
    }
    #[test]
    fn calls_basic() {
        let src = "export const load = (id) => fetch(`/api/orders/${id}`);\nexport const pay = (id) => axios.post('/api/orders/' + id + '/pay');";
        let (c, _) = extract_calls(src, &Lines::new(src), None);
        let v: Vec<String> = c.iter().map(|c| format!("{} {}", c.method, c.path)).collect();
        assert_eq!(v, vec![" /api/orders/${x}", "POST /api/orders/", "POST /pay"]);
    }
}
