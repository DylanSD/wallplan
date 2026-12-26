//! Endpoints declared as data: tables keyed by `"METHOD /path"`, route-table objects
//! (`{ method: "GET", path: /^\/x$/, handle: … }`) and Bun.serve's `routes: { "/x": … }`.
//! Port of Floorplan's keyedRouteTable / tableHandler (extract.mjs) and route-tables.mjs.

use crate::calls::lazy_re;
use crate::util::*;
use crate::Rt;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

lazy_re!(TABLE_KEY, r#"^[ \t]*["'`](GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS|ANY|ALL)[ \t]+(/[^"'`\s]*)["'`][ \t]*:[ \t]*([^\n]*)"#, "m");
lazy_re!(NOT_A_HANDLER, r#"^(?:[A-Z][A-Z0-9_]*|true|false|null|undefined|None|True|False|await|new|return|lambda|function|async)$"#);
lazy_re!(TRAILING_COMMA, r#",\s*$"#);
lazy_re!(REF, r#"^[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*$"#);
lazy_re!(INLINE, r#"^(?:lambda\b[^:]*:|(?:async\s+)?(?:\([^)]*\)|[A-Za-z_$][\w$]*)\s*=>|(?:async\s+)?function\b[^{]*\{)([\s\S]*)$"#);
lazy_re!(INLINE_CALL, r#"([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*)\s*\("#);
lazy_re!(WRAP, r#"^[A-Za-z_$][\w$.]*\(\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*)\s*[,)]"#);

/// What a table value says about its handler: None when it is not a function at all; Some(None) when it
/// is one with no name to give.
pub fn table_handler(raw: &str) -> Option<Option<String>> {
    let v0 = trim(raw);
    let v1 = TRAILING_COMMA.replace(v0, "");
    let v = trim(&v1);
    if REF.is_match(v) {
        let l = last_dot(v);
        return if NOT_A_HANDLER.is_match(l) { None } else { Some(Some(l.to_string())) };
    }
    if let Some(c) = INLINE.captures(v) {
        let body = gs(&c, 1);
        let call = find_lb(&INLINE_CALL, body, |i| {
            let p = prev(body, i);
            !(is_ident(p) || p == b'.')
        })
        .map(|m| last_dot(gs(&m, 1)).to_string())
        .find(|n| !NOT_A_HANDLER.is_match(n));
        return Some(call);
    }
    if let Some(c) = WRAP.captures(v) {
        let l = last_dot(gs(&c, 1));
        if !NOT_A_HANDLER.is_match(l) {
            return Some(Some(l.to_string()));
        }
    }
    None
}

pub fn keyed_route_table(code: &str, at: &Lines) -> Vec<Rt> {
    let mut out = Vec::new();
    for m in TABLE_KEY.captures_iter(code) {
        let Some(h) = table_handler(gs(&m, 3)) else { continue };
        let method = if gs(&m, 1) == "ALL" { "ANY" } else { gs(&m, 1) };
        out.push(Rt { method: method.into(), path: gs(&m, 2).into(), line: at.at(start(&m)), framework: Some("table".into()), handler: h, ..Default::default() });
    }
    if out.len() >= 2 {
        out
    } else {
        Vec::new()
    }
}

// ---------------------------------------------------------------- route-tables.mjs

const VERBS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
const HANDLER_KEYS: [&str; 5] = ["handle", "handler", "action", "resolve", "fetch"];
const MAX_EXPANSIONS: usize = 8;

fn quoted_end(c: &[u8], i: usize) -> usize {
    let q = c[i];
    let mut j = i + 1;
    while j < c.len() {
        if c[j] == b'\\' {
            j += 1;
        } else if c[j] == q || c[j] == b'\n' {
            return j + 1;
        }
        j += 1;
    }
    c.len()
}

fn template_end(c: &[u8], i: usize, depth: usize) -> usize {
    let mut j = i + 1;
    while j < c.len() {
        if c[j] == b'\\' {
            j += 1;
        } else if c[j] == b'`' {
            return j + 1;
        } else if c[j] == b'$' && j + 1 < c.len() && c[j + 1] == b'{' {
            j = balanced_end_d(c, j + 1, depth + 1).saturating_sub(1);
        }
        j += 1;
    }
    c.len()
}

fn regex_end(c: &[u8], i: usize) -> usize {
    let mut in_class = false;
    let mut j = i + 1;
    while j < c.len() {
        let ch = c[j];
        if ch == b'\\' {
            j += 1;
        } else if ch == b'\n' {
            return j;
        } else if in_class {
            in_class = ch != b']';
        } else if ch == b'[' {
            in_class = true;
        } else if ch == b'/' {
            j += 1;
            while j < c.len() && c[j].is_ascii_alphabetic() {
                j += 1;
            }
            return j;
        }
        j += 1;
    }
    c.len()
}

fn starts_regex(c: &[u8], i: usize) -> bool {
    let mut k = i as isize - 1;
    while k >= 0 && is_space(c[k as usize]) {
        k -= 1;
    }
    if k < 0 {
        return true;
    }
    let ch = c[k as usize];
    b"(,=:[!&|?{};".contains(&ch) || (ch == b'>' && k >= 1 && c[k as usize - 1] == b'=')
}

fn literal_end(c: &[u8], i: usize, depth: usize) -> Option<usize> {
    match c[i] {
        b'"' | b'\'' => Some(quoted_end(c, i)),
        b'`' => Some(template_end(c, i, depth)),
        b'/' if starts_regex(c, i) => Some(regex_end(c, i)),
        _ => None,
    }
}

fn balanced_end(c: &[u8], open: usize) -> usize {
    balanced_end_d(c, open, 0)
}

fn balanced_end_d(c: &[u8], open: usize, rec: usize) -> usize {
    if rec > 200 {
        return c.len(); // templates nested past any real code
    }
    let mut depth = 0i64;
    let mut j = open;
    while j < c.len() {
        if let Some(e) = literal_end(c, j, rec) {
            j = e.max(j + 1);
            continue;
        }
        let ch = c[j];
        if ch == b'{' || ch == b'(' || ch == b'[' {
            depth += 1;
        } else if ch == b'}' || ch == b')' || ch == b']' {
            depth -= 1;
            if depth == 0 {
                return j + 1;
            }
        }
        j += 1;
    }
    c.len()
}

fn value_end(c: &[u8], i: usize, close: usize) -> usize {
    let mut j = i;
    while j < close {
        if let Some(e) = literal_end(c, j, 0) {
            j = e.max(j + 1);
            continue;
        }
        let ch = c[j];
        if ch == b'{' || ch == b'(' || ch == b'[' {
            j = balanced_end(c, j).max(j + 1);
            continue;
        } else if ch == b',' {
            return j;
        }
        j += 1;
    }
    close
}

lazy_re!(KEY, r#"^\s*(?:([A-Za-z_$][\w$]*)|"([^"\n]*)"|'([^'\n]*)'|`([^`$\n]*)`)\s*:"#);

struct Entry {
    key: String,
    at: usize,
    start: usize,
    value: String,
}

fn entries(code: &str, open: usize) -> Vec<Entry> {
    let c = code.as_bytes();
    let mut out = Vec::new();
    let close = balanced_end(c, open).saturating_sub(1);
    let mut i = open + 1;
    let mut guard = 0;
    while i < close && guard < 100_000 {
        guard += 1;
        let ii = floor_char(code, i);
        let k = KEY.captures(&code[ii..]);
        let from = k.as_ref().map(|k| ii + end(k)).unwrap_or(ii);
        let e = value_end(c, from, close);
        if let Some(k) = k {
            let text = slice(code, from, e);
            let key = g(&k, 1).or(g(&k, 2)).or(g(&k, 3)).or(g(&k, 4)).unwrap_or("").to_string();
            let k0 = gs(&k, 0);
            let at = ii + k0.find(|ch: char| !ch.is_whitespace()).unwrap_or(0);
            let st = from + text.find(|ch: char| !ch.is_whitespace()).unwrap_or(text.len());
            out.push(Entry { key, at, start: st, value: trim(text).to_string() });
        }
        i = e + 1;
    }
    out
}

fn enclosing_brace(c: &[u8], i: usize) -> Option<usize> {
    let mut depth = 0i64;
    let mut j = i as isize - 1;
    while j >= 0 && (i as isize - j) < 4000 {
        let ch = c[j as usize];
        if ch == b'}' {
            depth += 1;
        } else if ch == b'{' {
            if depth == 0 {
                return Some(j as usize);
            }
            depth -= 1;
        }
        j -= 1;
    }
    None
}

// ---------- regexRoutePaths

const PARAM: char = '\u{1}';
const STAR: char = '\u{2}';
const SYNTAX: char = '\u{3}';

#[derive(Clone, Debug)]
enum Atom {
    Lit(char, String),
    Class(bool, String),
    Group(bool, Vec<Vec<Atom>>, String),
    Skip,
    Anchor(String),
    Syntax(String),
}
impl Atom {
    fn q(&self) -> &str {
        match self {
            Atom::Lit(_, q) | Atom::Class(_, q) | Atom::Group(_, _, q) | Atom::Anchor(q) | Atom::Syntax(q) => q,
            Atom::Skip => "",
        }
    }
    fn set_q(&mut self, v: String) {
        match self {
            Atom::Lit(_, q) | Atom::Class(_, q) | Atom::Group(_, _, q) | Atom::Anchor(q) | Atom::Syntax(q) => *q = v,
            Atom::Skip => {}
        }
    }
}

struct P<'a> {
    s: &'a [char],
    i: usize,
    depth: usize,
}

fn parse_class(p: &mut P) -> Atom {
    let st = p.i;
    while p.i < p.s.len() && p.s[p.i] != ']' {
        p.i += if p.s[p.i] == '\\' { 2 } else { 1 };
    }
    let body: String = p.s[st..p.i.min(p.s.len())].iter().collect();
    p.i += 1;
    let slash = body.contains('/');
    Atom::Class(if body.starts_with('^') { !slash } else { slash }, String::new())
}

fn parse_escape(p: &mut P) -> Atom {
    let e = p.s.get(p.i).copied().unwrap_or('\0');
    p.i += 1;
    match e {
        'd' | 'w' | 's' => Atom::Class(false, String::new()),
        'D' | 'W' | 'S' => Atom::Class(true, String::new()),
        '/' | '.' | '-' | '_' | '~' => Atom::Lit(e, String::new()),
        _ => Atom::Syntax(String::new()),
    }
}

fn rest(p: &P) -> String {
    p.s[p.i.min(p.s.len())..].iter().take(64).collect()
}

lazy_re!(GROUP_HEAD, r#"^(?:\?(?:[=!]|<[=!]|:|<[A-Za-z_$][\w$]*>))?"#);
lazy_re!(QUANT, r#"^(?:[*+?]|\{\d+(?:,\d*)?\})\??"#);

fn parse_group(p: &mut P) -> Atom {
    let r = rest(p);
    let head = GROUP_HEAD.find(&r).map(|m| m.as_str().to_string()).unwrap_or_default();
    p.i += head.chars().count();
    let alts = parse_alternatives(p);
    p.i += 1;
    if head == "?=" || head == "?!" || head == "?<=" || head == "?<!" {
        return Atom::Skip;
    }
    Atom::Group(head != "?:", alts, String::new())
}

fn parse_atom(p: &mut P) -> Atom {
    let c = p.s[p.i];
    p.i += 1;
    match c {
        '\\' => parse_escape(p),
        '[' => parse_class(p),
        '(' => parse_group(p),
        '.' => Atom::Class(true, String::new()),
        '^' | '$' => Atom::Anchor(String::new()),
        c if c.is_ascii_alphanumeric() || "_-~%@/".contains(c) => Atom::Lit(c, String::new()),
        _ => Atom::Syntax(String::new()),
    }
}

fn parse_alternatives(p: &mut P) -> Vec<Vec<Atom>> {
    let mut alts: Vec<Vec<Atom>> = vec![vec![]];
    p.depth += 1;
    if p.depth > 100 {
        p.i = p.s.len() + 1; // nested past reason: give up (the caller sees the parse didn't finish)
        return alts;
    }
    while p.i < p.s.len() && p.s[p.i] != ')' {
        if p.s[p.i] == '|' {
            alts.push(vec![]);
            p.i += 1;
            continue;
        }
        let mut atom = parse_atom(p);
        let r = rest(p);
        let q = QUANT.find(&r).map(|m| m.as_str().to_string()).unwrap_or_default();
        p.i += q.chars().count();
        atom.set_q(q);
        alts.last_mut().unwrap().push(atom);
    }
    p.depth -= 1;
    alts
}

fn spans(alts: &[Vec<Atom>]) -> bool {
    alts.iter().any(|seq| {
        seq.iter().any(|a| match a {
            Atom::Lit(v, _) => *v == '/',
            Atom::Class(s, _) => *s,
            Atom::Group(_, alts, _) => spans(alts),
            _ => false,
        })
    })
}
fn plain_literal(seq: &[Atom]) -> bool {
    seq.iter().all(|a| matches!(a, Atom::Lit(_, q) if q.is_empty()))
}
fn optional(q: &str) -> bool {
    q == "?" || q == "??"
}

fn group_options(a: &Atom, count: usize, room: isize) -> Vec<String> {
    let Atom::Group(_, alts, q) = a else { return vec![SYNTAX.to_string()] };
    if !q.is_empty() && !optional(q) {
        return vec![SYNTAX.to_string()];
    }
    let mut options: Vec<String> = alts
        .iter()
        .map(|seq| seq.iter().map(|x| if let Atom::Lit(v, _) = x { v.to_string() } else { String::new() }).collect())
        .collect();
    if !q.is_empty() {
        options.insert(0, String::new());
    }
    if (count * options.len()) as isize <= room {
        return options;
    }
    if q.is_empty() && !spans(alts) {
        vec![STAR.to_string()]
    } else {
        vec![SYNTAX.to_string()]
    }
}

fn render_atom(a: &Atom, count: usize, room: isize) -> Vec<String> {
    let s = |c: char| vec![c.to_string()];
    match a {
        Atom::Skip => vec![String::new()],
        Atom::Lit(v, q) => {
            if q.is_empty() {
                vec![v.to_string()]
            } else {
                s(SYNTAX)
            }
        }
        Atom::Class(sp, q) => s(if q.is_empty() || optional(q) {
            SYNTAX
        } else if *sp {
            STAR
        } else {
            PARAM
        }),
        Atom::Group(capture, alts, q) => {
            if *capture {
                s(if !q.is_empty() {
                    SYNTAX
                } else if spans(alts) {
                    STAR
                } else {
                    PARAM
                })
            } else if alts.iter().all(|x| plain_literal(x)) {
                group_options(a, count, room)
            } else {
                s(SYNTAX)
            }
        }
        _ => s(SYNTAX),
    }
}

fn to_route_path(variant: &str) -> Option<String> {
    let mut n = 0;
    let segs: Vec<&str> = variant.split('/').collect();
    if !segs[0].is_empty() || variant.contains(SYNTAX) {
        return None;
    }
    let mut out = Vec::new();
    for s in segs[1..].iter().filter(|s| !s.is_empty()) {
        if *s == PARAM.to_string() {
            n += 1;
            out.push(format!(":p{n}"));
        } else if s.contains(PARAM) {
            return None;
        } else if s.contains(STAR) {
            out.push("*".to_string());
        } else {
            out.push(s.to_string());
        }
    }
    if out.iter().any(|s| !s.starts_with(':') && LETTERS2.is_match(s)) {
        Some(format!("/{}", out.join("/")))
    } else {
        None
    }
}
lazy_re!(LETTERS2, r#"[A-Za-z]{2,}"#);

fn branch_atoms(seq: &[Atom]) -> Vec<Atom> {
    let mut atoms: Vec<Atom> = seq.to_vec();
    while matches!(atoms.first(), Some(Atom::Anchor(_))) {
        atoms.remove(0);
    }
    while matches!(atoms.last(), Some(Atom::Anchor(_))) {
        atoms.pop();
    }
    if let Some(Atom::Lit('/', q)) = atoms.last() {
        if optional(q) {
            atoms.pop();
        }
    }
    atoms
}

/// The route paths a path-matching regex source stands for: `^\/api\/items\/([^/]+)$` → `/api/items/:p1`.
pub fn regex_route_paths(source: &str) -> Vec<String> {
    let chars: Vec<char> = source.chars().take(4000).collect();
    let mut p = P { s: &chars, i: 0, depth: 0 };
    let top = parse_alternatives(&mut p);
    if p.i < chars.len() || p.i > chars.len() {
        return vec![];
    }
    let mut total = 0usize;
    let mut out: Vec<String> = Vec::new();
    for seq in &top {
        let mut variants = vec![String::new()];
        for atom in branch_atoms(seq) {
            let parts = render_atom(&atom, variants.len(), MAX_EXPANSIONS as isize - total as isize);
            let mut next = Vec::new();
            for v in &variants {
                for pt in &parts {
                    next.push(format!("{v}{pt}"));
                }
            }
            variants = next;
            if variants.len() > 4096 {
                return vec![];
            }
        }
        total += variants.len();
        for v in variants {
            if let Some(p) = to_route_path(&v) {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
    }
    let _ = Atom::q;
    out
}

lazy_re!(PATH_STR, r#"^(?:"(/[^"'`\n]*)"|'(/[^"'`\n]*)'|`(/[^"'`\n]*)`)$"#);
lazy_re!(PATH_RE, r#"^/([\s\S]+)/[a-z]*$"#);

fn path_values(value: &str) -> Vec<String> {
    if let Some(c) = PATH_STR.captures(value) {
        if let Some(t) = g(&c, 3) {
            return if t.contains("${") { vec![] } else { vec![t.to_string()] };
        }
        return vec![g(&c, 1).or(g(&c, 2)).unwrap_or("").to_string()];
    }
    if let Some(c) = PATH_RE.captures(value) {
        return regex_route_paths(gs(&c, 1));
    }
    vec![]
}

lazy_re!(VERB_STR, r#"^(?:"([A-Za-z]+)"|'([A-Za-z]+)'|`([A-Za-z]+)`)$"#);

fn table_routes(list: &[Entry], at: &Lines) -> Option<(Vec<Rt>, bool)> {
    let method = list.iter().find(|e| e.key == "method")?;
    let path = list.iter().find(|e| e.key == "path")?;
    let handle = HANDLER_KEYS.iter().find_map(|k| list.iter().find(|e| e.key == *k))?;
    let c = VERB_STR.captures(&method.value)?;
    let verb = g(&c, 1).or(g(&c, 2)).or(g(&c, 3))?.to_uppercase();
    if !VERBS.contains(&verb.as_str()) {
        return None;
    }
    let h = table_handler(&handle.value)?;
    let line = at.at(path.at);
    let routes: Vec<Rt> = path_values(&path.value)
        .into_iter()
        .map(|p| Rt { method: verb.clone(), path: p, line, framework: Some("table".into()), handler: h.clone(), ..Default::default() })
        .collect();
    if routes.is_empty() {
        None
    } else {
        Some((routes, handle.key == "handle" || handle.key == "handler"))
    }
}

lazy_re!(HAS_METHOD, r#"\bmethod\s*:\s*["'`]"#);
lazy_re!(HAS_PATH, r#"\bpath\s*:"#);
lazy_re!(BUN_SERVE, r#"\bBun\.serve\s*(?:<[^>]*>)?\s*\("#);
lazy_re!(ROUTES_KEY, r#"\broutes\s*:\s*\{"#);
lazy_re!(FALSY, r#"^(?:false|null|undefined)$"#);

fn route_table_routes(code: &str, at: &Lines, serves: bool, skip: &[usize]) -> Vec<Rt> {
    if !HAS_METHOD.is_match(code) || !HAS_PATH.is_match(code) {
        return vec![];
    }
    let c = code.as_bytes();
    let mut found = Vec::new();
    let mut seen: HashSet<usize> = skip.iter().copied().collect();
    for m in HAS_METHOD.find_iter(code) {
        let Some(open) = enclosing_brace(c, m.start()) else { continue };
        if !seen.insert(open) {
            continue;
        }
        if let Some(t) = table_routes(&entries(code, open), at) {
            found.push(t);
        }
        if found.len() > 10_000 {
            break;
        }
    }
    let table = serves || found.iter().any(|t| t.1);
    found.into_iter().filter(|t| t.1 || table).flat_map(|t| t.0).collect()
}

fn bun_routes(code: &str, at: &Lines) -> Vec<Rt> {
    if !BUN_SERVE.is_match(code) {
        return vec![];
    }
    let mut routes = Vec::new();
    for m in ROUTES_KEY.find_iter(code) {
        for e in entries(code, m.end() - 1) {
            if !e.key.starts_with('/') {
                continue;
            }
            let line = at.at(e.at);
            let methods: Vec<Entry> = if e.value.starts_with('{') && code.as_bytes().get(e.start) == Some(&b'{') {
                entries(code, e.start).into_iter().filter(|x| VERBS.contains(&x.key.as_str())).collect()
            } else {
                vec![]
            };
            let targets = if methods.is_empty() { vec![Entry { key: "ANY".into(), at: 0, start: 0, value: e.value.clone() }] } else { methods };
            for t in targets {
                if FALSY.is_match(&t.value) {
                    continue;
                }
                let handler = table_handler(&t.value).flatten();
                routes.push(Rt { method: t.key, path: e.key.clone(), line, framework: Some("table".into()), handler, ..Default::default() });
            }
        }
    }
    routes
}

pub fn data_routes(code: &str, at: &Lines, serves: bool, skip: &[usize]) -> Vec<Rt> {
    let mut v = route_table_routes(code, at, serves, skip);
    v.extend(bun_routes(code, at));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn regex_paths() {
        assert_eq!(regex_route_paths(r"^\/api\/items\/([^/]+)$"), vec!["/api/items/:p1"]);
        assert_eq!(regex_route_paths(r"^\/(?:mails|inbox)$"), vec!["/mails", "/inbox"]);
        assert!(regex_route_paths("((((((").is_empty());
    }
    #[test]
    fn handlers() {
        assert_eq!(table_handler("listOrders,"), Some(Some("listOrders".into())));
        assert_eq!(table_handler("lambda e, s: get_path(s, e)"), Some(Some("get_path".into())));
        assert_eq!(table_handler("requireAuth(listOrders)"), Some(Some("listOrders".into())));
        assert_eq!(table_handler("'x'"), None);
    }
}
