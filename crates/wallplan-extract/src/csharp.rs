//! C# / ASP.NET Core: usings and namespaces, types, attribute-routed controllers (with [Route], [Area],
//! [Authorize]), conventional-routing actions, base controllers, minimal APIs with route groups and mapper
//! extension methods, SignalR hubs. Port of Floorplan's extractCSharp and its cs* helpers.
//!
//! As in the original, nothing scans from every match to the end of the file: brackets are matched once per
//! file, patterns stop at a line's end or a few hundred characters, and repeated reading has a budget.

use crate::calls::{extract_calls, lazy_re};
use crate::util::*;
use crate::{Imp, Out, Rt, Sym};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::LazyLock;

lazy_re!(CS_VERB, r#"\bHttp(Get|Post|Put|Patch|Delete|Head|Options)(?:Attribute)?\b(?:\s*\(\s*(?:template\s*:\s*)?"([^"\n]{0,500})")?"#);
lazy_re!(CS_ROUTE, r#"\bRoute(?:Attribute)?\s*\(\s*(?:template\s*:\s*)?"([^"\n]{0,500})""#);
lazy_re!(CS_TYPE, r#"(^|\])([ \t]*)((?:(?:public|internal|private|protected|static|abstract|sealed|partial|readonly|ref|file|unsafe|new)\s+)*)(class|interface|enum|record|struct)\s+(\w+)([^{;]{0,500})"#, "m");
lazy_re!(CS_MAP_HEAD, r#"\b(\w+)\s*\.\s*Map(Get|Post|Put|Patch|Delete|Methods)\s*\(\s*(?:pattern\s*:\s*)?@?"([^"\n]{0,500})"\s*,\s*"#);
lazy_re!(CS_HUB, r#"\b(\w+)\s*\.\s*MapHub\s*<\s*(\w+)\s*>\s*\(\s*(?:pattern\s*:\s*)?@?"([^"\n]{0,500})""#);
lazy_re!(CS_GROUP, r#"\b(\w+)\s*=\s*(\w+)\s*\.\s*MapGroup\s*\(\s*(?:prefix\s*:\s*)?@?"([^"\n]{0,500})""#);
lazy_re!(CS_CONVENTION, r#"\bMapControllerRoute\s*\(|\bMapDefaultControllerRoute\s*\("#);
const CS_DEFAULT_CONVENTION: &str = "{controller=Home}/{action=Index}/{id?}";
lazy_re!(CS_AUTHORIZE, r#"\bAuthorize(?:Attribute)?\b(\s*\([^)]{0,300}\))?"#);
lazy_re!(CS_ANONYMOUS, r#"\bAllowAnonymous(?:Attribute)?\b"#);
lazy_re!(CS_ATTR_NAME, r#"(?:^|,)\s*(\w+)"#);
lazy_re!(NAMESPACE, r#"^[ \t]*namespace\s+([\w.]+)"#, "m");
lazy_re!(USING, r#"^[ \t]*(global\s+)?using\s+(?:static\s+)?(?:\w+\s*=\s*)?([\w.]+)\s*;"#, "m");
lazy_re!(PARENS, r#"\([^()]*\)"#);
lazy_re!(WHERE, r#"\bwhere\b"#);
lazy_re!(NESTED_MODS, r#"\b(private|protected)\b"#);
lazy_re!(ABSTRACT, r#"\babstract\b"#);
lazy_re!(TYPE_REF, r#"\b[A-Z]\w*\b"#);
lazy_re!(DECL_TYPE, r#"\b(?:class|interface|record|struct)\s+(\w+)"#);
lazy_re!(AREA, r#"\bArea(?:Attribute)?\s*\(\s*"([^"\n]{0,500})""#);
lazy_re!(ROUTE_TOKEN, r#"(?i)\[(controller|action|area)\]"#);
lazy_re!(MULTI_SLASH, r#"/{2,}"#);
lazy_re!(CS_PUBLIC_METHOD, r#"(^|\])([ \t]*)public([ \t]+)([^\n(;={}]{1,300})\("#, "m");
lazy_re!(NOT_METHOD_KW, r#"^(?:static|class|record|interface|enum|struct|const|event|delegate)\b"#);
lazy_re!(METHOD_MODS, r#"^(?:(?:async|virtual|override|new|sealed)\s+)+"#);
lazy_re!(NON_ACTION, r#"\bNonAction\b"#);
lazy_re!(CS_MAPPER, r#"\bstatic\s+[\w<>?.]+\s+(Map\w+)\s*\(\s*this\s+[\w<>?.]+\s+(\w+)"#);
lazy_re!(CS_MAPPER_CALL, r#"\b(\w+)((?:\s*\.\s*MapGroup\s*\(\s*(?:prefix\s*:\s*)?@?"([^"\n]{0,500})"\s*\))?(?:\s*\.\s*(?:RequireAuthorization|AllowAnonymous|WithTags|WithName|WithOpenApi|WithGroupName|RequireCors|RequireRateLimiting|DisableAntiforgery)\s*\([^()]*\))*)\s*\.\s*(Map\w+)\s*\(\s*\)"#);
lazy_re!(CS_BUILTIN_MAPS, r#"^Map(Controllers|DefaultControllerRoute|RazorPages|StaticAssets|OpenApi|BlazorHub|FallbackToPage|Group|Hub)$"#);
lazy_re!(GROUP_ACCESS_LINE, r#"\b(\w+)\s*\.\s*(RequireAuthorization\s*\([^;]{0,300}|AllowAnonymous\s*\(\s*\))\s*;"#);
lazy_re!(CHAIN_ANON, r#"\.\s*AllowAnonymous\s*\(\s*\)"#);
lazy_re!(CHAIN_AUTH, r#"\.\s*RequireAuthorization\s*\(([^)]{0,300})\)"#);
lazy_re!(DQ_STRING, r#""([^"\n]{0,300})""#);
lazy_re!(SKIP, r#"^\s*\[|\.Map(Get|Post|Put|Patch|Delete|Methods|Group|Hub)\s*[<(]"#);
lazy_re!(WS, r#"\s+"#);

/// Brackets matched once per file: where each `{` closes, and the next `{` or `;` after each place.
struct Index {
    flat: Vec<u8>,
    close: Vec<u32>,
    next_open: Vec<u32>,
}
const NONE: u32 = u32::MAX;

impl Index {
    fn new(flat: &str) -> Self {
        let f = flat.as_bytes().to_vec();
        let n = f.len();
        let mut close = vec![NONE; n];
        let mut stack = Vec::new();
        for (i, &c) in f.iter().enumerate() {
            if c == b'{' {
                stack.push(i);
            } else if c == b'}' {
                if let Some(o) = stack.pop() {
                    close[o] = i as u32;
                }
            }
        }
        let mut next_open = vec![NONE; n + 1];
        for i in (0..n).rev() {
            next_open[i] = if f[i] == b'{' || f[i] == b';' { i as u32 } else { next_open[i + 1] };
        }
        Index { flat: f, close, next_open }
    }
    fn body_end(&self, from: usize) -> usize {
        let n = self.flat.len();
        let j = if from < n { self.next_open[from] } else { NONE };
        if j == NONE {
            return n;
        }
        let j = j as usize;
        if self.flat[j] == b';' {
            return j;
        }
        if self.close[j] != NONE {
            self.close[j] as usize
        } else {
            n
        }
    }
}

/// The name a declaration head ends with, past a generic list: (name, text before it).
pub fn cs_last_name(head: &str) -> Option<(String, String)> {
    let h = head.as_bytes();
    let mut end = h.len();
    while end > 0 && is_space(h[end - 1]) {
        end -= 1;
    }
    if end > 0 && h[end - 1] == b'>' {
        let mut depth = 0;
        let mut k = end as isize - 1;
        while k >= 0 {
            let c = h[k as usize];
            if c == b'>' {
                depth += 1;
            } else if c == b'<' {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            k -= 1;
        }
        if k < 0 {
            return None;
        }
        end = k as usize;
        while end > 0 && is_space(h[end - 1]) {
            end -= 1;
        }
    }
    let mut st = end;
    while st > 0 && is_word(h[st - 1]) {
        st -= 1;
    }
    if st < end {
        Some((slice(head, st, end).to_string(), slice(head, 0, st).to_string()))
    } else {
        None
    }
}

fn attr_start(flat: &[u8], i: usize) -> bool {
    let mut k = i as isize - 1;
    while k >= 0 && (flat[k as usize] == b' ' || flat[k as usize] == b'\t') {
        k -= 1;
    }
    k < 0 || flat[k as usize] == b'\n' || flat[k as usize] == b']'
}

#[derive(Clone)]
struct Group {
    start: usize,
    end: usize,
    attrs: String,
    decl_at: usize,
    decl_type: bool,
    decl_name: Option<String>,
}

fn attribute_groups(code: &str, idx: &Index) -> Vec<Group> {
    let flat = &idx.flat;
    let mut groups: Vec<Group> = Vec::new();
    let mut next_bracket = Forward::new(code, b']');
    // `]` positions are the same in flat and code (strings were blanked, not brackets outside them); use flat's
    let flat_str = std::str::from_utf8(flat).unwrap_or("");
    let mut nb = Forward::new(flat_str, b']');
    let _ = &mut next_bracket;
    let mut i = memchr(flat, b'[', 0);
    while let Some(ii) = i {
        if !attr_start(flat, ii) {
            i = memchr(flat, b'[', ii + 1);
            continue;
        }
        let Some(e) = nb.next(ii + 1) else { break };
        let attrs = slice(code, ii + 1, e).to_string();
        let merge = groups.last().is_some_and(|p| slice(code, p.end, ii).trim().is_empty() && p.end <= ii);
        if merge {
            let p = groups.last_mut().unwrap();
            p.attrs.push_str(", ");
            p.attrs.push_str(&attrs);
            p.end = e + 1;
        } else {
            groups.push(Group { start: ii, end: e + 1, attrs, decl_at: 0, decl_type: false, decl_name: None });
        }
        i = memchr(flat, b'[', e + 1);
    }
    let cb = code.as_bytes();
    for g in groups.iter_mut() {
        let mut d = g.end;
        while d < cb.len() && is_space(cb[d]) {
            d += 1;
        }
        g.decl_at = d;
        let window = slice(code, d, d + 400);
        let head = &window[..window.find(['{', ';', '(', '=']).unwrap_or(window.len())];
        if let Some(t) = DECL_TYPE.captures(head) {
            g.decl_type = true;
            g.decl_name = Some(gs(&t, 1).into());
        } else {
            g.decl_name = cs_last_name(head).map(|x| x.0);
        }
    }
    groups
}

#[derive(Clone, Default, Debug)]
struct Access {
    anonymous: bool,
    guard: Option<String>,
}
impl Access {
    fn some(&self) -> bool {
        self.anonymous || self.guard.is_some()
    }
    fn to_map(&self) -> Map<String, Value> {
        let mut m = Map::new();
        if self.anonymous {
            m.insert("anonymous".into(), true.into());
        }
        if let Some(g) = &self.guard {
            m.insert("guard".into(), g.clone().into());
        }
        m
    }
}

fn squash(s: &str) -> String {
    trim(&WS.replace_all(s, " ")).to_string()
}

fn cs_access(attrs: &str) -> Access {
    if CS_ANONYMOUS.is_match(attrs) {
        return Access { anonymous: true, guard: None };
    }
    if let Some(m) = CS_AUTHORIZE.captures(attrs) {
        return Access { anonymous: false, guard: Some(format!("[Authorize{}]", g(&m, 1).map(squash).unwrap_or_default())) };
    }
    Access::default()
}

fn cs_attr_names(attrs: &str) -> Vec<String> {
    let b = attrs.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at <= attrs.len() && out.len() < 50 {
        let Some(m) = CS_ATTR_NAME.captures_at(attrs, at) else { break };
        let w = m.get(1).unwrap();
        let mut k = w.end();
        while k < b.len() && is_space(b[k]) {
            k += 1;
        }
        if k >= b.len() || b[k] == b'(' || b[k] == b',' {
            out.push(w.as_str().strip_suffix("Attribute").unwrap_or(w.as_str()).to_string());
        }
        at = if end(&m) > start(&m) { end(&m) } else { next_char(attrs, end(&m)) };
    }
    out
}

fn cs_route_path(prefix: &str, template: &str, tokens: &HashMap<&str, Option<String>>) -> Option<String> {
    let raw = if template.starts_with('/') || template.starts_with("~/") {
        template.strip_prefix('~').unwrap_or(template).to_string()
    } else {
        [prefix, template].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("/")
    };
    if raw.is_empty() {
        return None;
    }
    let path = ROUTE_TOKEN.replace_all(&raw, |c: &regex::Captures| {
        let k = gs(c, 1).to_lowercase();
        tokens.get(k.as_str()).cloned().flatten().unwrap_or_else(|| gs(c, 0).to_string())
    });
    let t = path.trim_matches('/');
    Some(format!("/{}", MULTI_SLASH.replace_all(t, "/")))
}

#[derive(Clone, Debug)]
struct Type {
    at: usize,
    name: String,
    kind: String,
    mods: String,
    nested: bool,
    prefixes: Vec<String>,
    area: Option<String>,
    attrs: String,
    generic: bool,
    bases: Vec<String>,
    end: usize,
}

fn inheritable(t: Option<&Type>) -> bool {
    t.is_some_and(|t| !t.prefixes.iter().any(|p| !p.is_empty()) && (ABSTRACT.is_match(&t.mods) || t.generic))
}

fn action_access(attrs: &str, owner: Option<&Type>) -> Value {
    let own = cs_access(attrs);
    let (inh, names) = match owner {
        Some(t) => (cs_access(&t.attrs), cs_attr_names(&t.attrs)),
        None => (Access::default(), vec![]),
    };
    let access = if own.some() { own } else { inh };
    let mut decos = cs_attr_names(attrs);
    decos.extend(names);
    if let Some(t) = owner {
        decos.extend(t.bases.iter().cloned());
    }
    let mut m = access.to_map();
    m.insert("decos".into(), json!(decos));
    Value::Object(m)
}

fn action_pairs(attrs: &str) -> Vec<(String, String)> {
    let verbs: Vec<(String, Option<String>)> = CS_VERB.captures_iter(attrs).map(|m| (gs(&m, 1).to_uppercase(), g(&m, 2).map(String::from))).collect();
    let templates: Vec<String> = CS_ROUTE.captures_iter(attrs).map(|m| gs(&m, 1).to_string()).collect();
    let mut pairs: Vec<(String, String)> = verbs.iter().filter_map(|(m, t)| t.as_ref().map(|t| (m.clone(), t.clone()))).collect();
    let bare: Vec<String> = verbs.iter().filter(|v| v.1.is_none()).map(|v| v.0.clone()).collect();
    for t in &templates {
        if bare.is_empty() {
            pairs.push(("ANY".into(), t.clone()));
        } else {
            for m in &bare {
                pairs.push((m.clone(), t.clone()));
            }
        }
    }
    if templates.is_empty() {
        for m in &bare {
            pairs.push((m.clone(), String::new()));
        }
    }
    pairs
}

fn aspnet_route(method: String, path: String, line: u32, handler: Option<String>, var: Option<String>, auth: Value) -> Rt {
    let mut r = Rt { method, path, line, handler, var, framework: Some("aspnet".into()), ..Default::default() };
    r.x.insert("caseInsensitive".into(), true.into());
    r.x.insert("auth".into(), auth);
    r
}

fn action_routes(g: &Group, owner: Option<&Type>, line: u32) -> Vec<Rt> {
    let pairs = action_pairs(&g.attrs);
    if pairs.is_empty() {
        return vec![];
    }
    let mut tokens: HashMap<&str, Option<String>> = HashMap::new();
    tokens.insert("controller", owner.map(|t| t.name.strip_suffix("Controller").unwrap_or(&t.name).to_string()));
    tokens.insert("action", g.decl_name.as_ref().map(|n| n.strip_suffix("Async").unwrap_or(n).to_string()));
    tokens.insert("area", owner.and_then(|t| t.area.clone()));
    let auth = action_access(&g.attrs, owner);
    let prefixes: Vec<String> = owner.map(|t| t.prefixes.clone()).unwrap_or_else(|| vec![String::new()]);
    let mut out = Vec::new();
    for (method, template) in &pairs {
        for prefix in &prefixes {
            if let Some(p) = cs_route_path(prefix, template, &tokens) {
                out.push(aspnet_route(method.clone(), p, line, g.decl_name.clone(), None, auth.clone()));
            }
        }
    }
    out
}

fn conventional_actions(code: &str, at: &Lines, t: &Type, group_at: &HashMap<usize, Group>, budget: &mut i64) -> Vec<Value> {
    if !t.name.ends_with("Controller") || t.prefixes.iter().any(|p| !p.is_empty()) || t.kind != "class" || ABSTRACT.is_match(&t.mods) {
        return vec![];
    }
    *budget -= (t.end.saturating_sub(t.at)) as i64;
    if *budget < 0 {
        return vec![];
    }
    let body = slice(code, t.at, t.end);
    let mut out = Vec::new();
    for m in CS_PUBLIC_METHOD.captures_iter(body) {
        let spaces = gs(&m, 3);
        let mut rest = gs(&m, 4).to_string();
        if NOT_METHOD_KW.is_match(&rest) {
            if spaces.len() < 2 {
                continue;
            }
            rest = format!(" {rest}"); // JS's [ \t]+ gives back a space, and the look-ahead passes there
        }
        let cleaned = METHOD_MODS.replace(&rest, "").into_owned();
        let Some((name, before)) = cs_last_name(&cleaned) else { continue };
        if before.trim().is_empty() || name == t.name {
            continue;
        }
        let offset = t.at + start(&m) + gs(&m, 1).len() + gs(&m, 2).len();
        let g = group_at.get(&offset).filter(|g| g.decl_name.as_deref() == Some(name.as_str()));
        let attrs = g.map(|g| g.attrs.as_str()).unwrap_or("");
        if NON_ACTION.is_match(attrs) || CS_ROUTE.is_match(attrs) || CS_VERB.captures_iter(attrs).any(|v| v.get(2).is_some()) {
            continue;
        }
        let verbs: Vec<String> = CS_VERB.captures_iter(attrs).map(|v| gs(&v, 1).to_uppercase()).collect();
        let auth = action_access(attrs, Some(t));
        let mut a = Map::new();
        a.insert("controller".into(), t.name.strip_suffix("Controller").unwrap_or(&t.name).into());
        a.insert("action".into(), name.strip_suffix("Async").unwrap_or(&name).into());
        a.insert("area".into(), t.area.clone().map(Value::from).unwrap_or(Value::Null));
        a.insert("methods".into(), json!(if verbs.is_empty() { vec!["ANY".to_string()] } else { verbs }));
        a.insert("line".into(), at.at(g.map(|g| g.start).unwrap_or(offset)).into());
        a.insert("handler".into(), name.clone().into());
        a.insert("auth".into(), auth);
        out.push(Value::Object(a));
    }
    out
}

fn base_actions(g: &Group, owner: &Type, line: u32) -> Vec<Value> {
    let own = cs_access(&g.attrs);
    action_pairs(&g.attrs)
        .into_iter()
        .map(|(method, template)| {
            let mut auth = own.to_map();
            auth.insert("decos".into(), json!(cs_attr_names(&g.attrs)));
            json!({
                "base": owner.name, "method": method, "template": template, "line": line,
                "handler": g.decl_name, "action": g.decl_name.as_ref().map(|n| n.strip_suffix("Async").unwrap_or(n).to_string()),
                "auth": Value::Object(auth),
            })
        })
        .collect()
}

struct Controllers {
    routes: Vec<Rt>,
    base: Vec<Value>,
    conventional: Vec<Value>,
}

fn controller_routes(code: &str, at: &Lines, types: &mut [Type], idx: &Index) -> Controllers {
    let groups = attribute_groups(code, idx);
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, t) in types.iter().enumerate() {
        by_name.entry(t.name.clone()).or_default().push(i);
    }
    for g in groups.iter().filter(|g| g.decl_type) {
        let Some(list) = g.decl_name.as_ref().and_then(|n| by_name.get(n)) else { continue };
        let k = list.partition_point(|&i| types[i].at < g.end);
        let Some(&ti) = list.get(k) else { continue };
        let prefixes: Vec<String> = CS_ROUTE.captures_iter(&g.attrs).map(|m| gs(&m, 1).to_string()).collect();
        let t = &mut types[ti];
        if !prefixes.is_empty() {
            t.prefixes = prefixes;
        }
        t.area = AREA.captures(&g.attrs).map(|c| gs(&c, 1).to_string());
        t.attrs = g.attrs.clone();
    }
    for t in types.iter_mut() {
        t.end = idx.body_end(t.at);
    }
    let mut open: Vec<usize> = Vec::new();
    let mut next = 0;
    let mut members: Vec<(&Group, Option<usize>)> = Vec::new();
    for g in &groups {
        while next < types.len() && types[next].at < g.start {
            open.push(next);
            next += 1;
        }
        while open.last().is_some_and(|&o| types[o].end <= g.start) {
            open.pop();
        }
        if !g.decl_type {
            members.push((g, open.last().copied()));
        }
    }
    let mut routes = Vec::new();
    let mut base = Vec::new();
    for (g, owner) in &members {
        let o = owner.map(|i| &types[i]);
        if inheritable(o) {
            base.extend(base_actions(g, o.unwrap(), at.at(g.start)));
        } else {
            routes.extend(action_routes(g, o, at.at(g.start)));
        }
    }
    let group_at: HashMap<usize, Group> = groups.iter().filter(|g| !g.decl_type).map(|g| (g.decl_at, g.clone())).collect();
    let mut budget = 2 * code.len() as i64 + 100_000;
    let mut conventional = Vec::new();
    for t in types.iter() {
        conventional.extend(conventional_actions(code, at, t, &group_at, &mut budget));
    }
    Controllers { routes, base, conventional }
}

fn cs_statement<'a>(code: &'a str, idx: &Index, from: usize, budget: &mut i64) -> &'a str {
    let flat = &idx.flat;
    let mut depth = 0i64;
    let room = (*budget).clamp(400, 8000) as usize;
    let limit = flat.len().min(from + room);
    *budget -= (limit.saturating_sub(from)) as i64;
    for (i, &c) in flat.iter().enumerate().take(limit).skip(from) {
        match c {
            b'(' | b'{' | b'[' => depth += 1,
            b')' | b'}' | b']' => depth -= 1,
            b';' if depth <= 0 => {
                *budget += (limit - i) as i64;
                return slice(code, from, i);
            }
            _ => {}
        }
    }
    slice(code, from, limit)
}

fn chain_access(stmt: &str) -> Access {
    if CHAIN_ANON.is_match(stmt) {
        return Access { anonymous: true, guard: None };
    }
    if let Some(m) = CHAIN_AUTH.captures(stmt) {
        return Access { anonymous: false, guard: Some(format!(".RequireAuthorization({})", squash(gs(&m, 1)))) };
    }
    Access::default()
}

struct Mapper {
    name: String,
    param: String,
    start: usize,
    end: usize,
}

fn mapper_at(mappers: &[Mapper], v: &str, index: usize) -> Option<String> {
    let lo = mappers.partition_point(|m| m.start < index);
    let mut k = lo as isize - 1;
    let mut n = 0;
    while k >= 0 && n < 20 {
        let m = &mappers[k as usize];
        if m.param == v && index < m.end {
            return Some(m.name.clone());
        }
        k -= 1;
        n += 1;
    }
    None
}

fn join_prefix(a: Option<&String>, b: &str) -> String {
    let parts: Vec<&str> = [a.map(|s| s.as_str()).unwrap_or(""), b].into_iter().filter(|s| !s.is_empty()).collect();
    MULTI_SLASH.replace_all(&parts.join("/"), "/").into_owned()
}

/// `[\w.]+` followed by `\s*[,)]` at the start of `s`: the name and where it ends.
fn ident_arg(s: &str) -> Option<(&str, usize)> {
    let b = s.as_bytes();
    let mut e = 0;
    while e < b.len() && (is_word(b[e]) || b[e] == b'.') {
        e += 1;
    }
    if e == 0 {
        return None;
    }
    let mut k = e;
    while k < b.len() && is_space(b[k]) {
        k += 1;
    }
    if k < b.len() && (b[k] == b',' || b[k] == b')') {
        Some((&s[..e], e))
    } else {
        None
    }
}

struct Minimal {
    routes: Vec<Rt>,
    routers: Map<String, Value>,
    mapper_calls: Vec<Value>,
}

fn minimal_routes(code: &str, at: &Lines, idx: &Index) -> Minimal {
    let mut routers: HashMap<String, Option<String>> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut group_access: HashMap<String, Access> = HashMap::new();
    let mut budget = 4 * code.len() as i64 + 100_000;
    for m in CS_GROUP.captures_iter(code) {
        let parent = routers.get(gs(&m, 2)).cloned().flatten();
        let prefix = join_prefix(parent.as_ref(), gs(&m, 3));
        let v = if prefix.len() > 1000 { parent } else { Some(prefix) };
        if !routers.contains_key(gs(&m, 1)) {
            order.push(gs(&m, 1).into());
        }
        routers.insert(gs(&m, 1).into(), v);
        let access = chain_access(cs_statement(code, idx, start(&m), &mut budget));
        let a = if access.some() { access } else { group_access.get(gs(&m, 2)).cloned().unwrap_or_default() };
        group_access.insert(gs(&m, 1).into(), a);
    }
    for m in GROUP_ACCESS_LINE.captures_iter(code) {
        if routers.get(gs(&m, 1)).is_some_and(|v| v.is_some()) {
            group_access.insert(gs(&m, 1).into(), chain_access(gs(&m, 0)));
        }
    }
    let mappers: Vec<Mapper> = CS_MAPPER
        .captures_iter(code)
        .map(|m| Mapper { name: gs(&m, 1).into(), param: gs(&m, 2).into(), start: start(&m), end: idx.body_end(end(&m)) })
        .collect();
    let endpoint = |m: &regex::Captures, method: String, path: String, handler_ref: Option<&str>, decos: Vec<String>, budget: &mut i64| {
        let var = gs(m, 1);
        let own = chain_access(cs_statement(code, idx, start(m), budget));
        let auth = if own.some() { own } else { group_access.get(var).cloned().unwrap_or_default() };
        let mapper = mapper_at(&mappers, var, start(m));
        let mut a = auth.to_map();
        a.insert("decos".into(), json!(decos));
        let mut r = aspnet_route(method, path, at.at(start(m)), handler_ref.map(|h| last_dot(h).to_string()), Some(var.into()), Value::Object(a));
        if let Some(h) = handler_ref {
            r.x.insert("handlerRef".into(), h.into());
        }
        if let Some(mp) = mapper {
            r.x.insert("mapper".into(), mp.into());
        }
        r
    };
    let mut routes = Vec::new();
    for m in CS_MAP_HEAD.captures_iter(code) {
        let after = &code[end(&m)..];
        let a4 = ident_arg(after);
        let a5 = a4.and_then(|(_, e)| {
            let rest = &after[e..];
            let t = rest.trim_start();
            t.strip_prefix(',').and_then(|t| ident_arg(t.trim_start())).map(|x| x.0)
        });
        let r = if gs(&m, 2) == "Methods" {
            endpoint(&m, "ANY".into(), gs(&m, 3).into(), a5, vec![], &mut budget)
        } else {
            endpoint(&m, gs(&m, 2).to_uppercase(), gs(&m, 3).into(), a4.map(|x| x.0), vec![], &mut budget)
        };
        routes.push(r);
    }
    for m in CS_HUB.captures_iter(code) {
        let r = endpoint(&m, "ANY".into(), gs(&m, 3).into(), Some(gs(&m, 2)), vec![gs(&m, 2).to_string()], &mut budget);
        routes.push(r);
    }
    let mut mapper_calls = Vec::new();
    for m in CS_MAPPER_CALL.captures_iter(code) {
        if CS_BUILTIN_MAPS.is_match(gs(&m, 4)) {
            continue;
        }
        let prefix = join_prefix(routers.get(gs(&m, 1)).and_then(|v| v.as_ref()), gs(&m, 3));
        let own = chain_access(gs(&m, 2));
        let access = if own.some() { own } else { group_access.get(gs(&m, 1)).cloned().unwrap_or_default() };
        let mut o = Map::new();
        o.insert("name".into(), gs(&m, 4).into());
        o.insert("prefix".into(), prefix.into());
        o.insert("line".into(), at.at(start(&m)).into());
        if access.some() {
            o.insert("access".into(), Value::Object(access.to_map()));
        }
        mapper_calls.push(Value::Object(o));
    }
    let mut rmap = Map::new();
    for k in order {
        if let Some(Some(v)) = routers.get(&k) {
            rmap.insert(k, v.clone().into());
        }
    }
    Minimal { routes, routers: rmap, mapper_calls }
}

fn conventions(code: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut semi: Option<Option<usize>> = None;
    let cb = code.as_bytes();
    for m in CS_CONVENTION.find_iter(code) {
        if m.as_str().starts_with("MapDefault") {
            out.push(CS_DEFAULT_CONVENTION.to_string());
            continue;
        }
        let from = m.end();
        if semi.is_none() || semi.is_some_and(|s| s.is_some_and(|s| s < from)) {
            semi = Some(memchr(cb, b';', from));
        }
        let stop = semi.flatten().unwrap_or(cb.len()).min(from + 600);
        let args = slice(code, from, stop);
        if let Some(p) = DQ_STRING.captures_iter(args).map(|c| gs(&c, 1).to_string()).find(|s| s.contains("{controller")) {
            out.push(p);
        }
    }
    out
}

/// The code with every string literal replaced by `with(literal)`.
fn replace_literals(code: &str, keep_len: bool) -> String {
    let mut out = String::with_capacity(code.len());
    let mut from = 0;
    for (st, body) in str_literals(code) {
        let e = st + body.len() + 2;
        out.push_str(&code[from..st]);
        if keep_len {
            out.push_str(&blank(&code[st..e]));
        } else {
            out.push(' ');
        }
        from = e;
    }
    out.push_str(&code[from..]);
    out
}

pub fn extract_csharp(src: &str) -> Out {
    let code = strip_cstyle(src);
    let code = code.as_str();
    let at = Lines::new(code);
    let namespaces: Vec<(String, u32)> = NAMESPACE.captures_iter(code).map(|m| (gs(&m, 1).to_string(), at.at(start(&m)))).collect();
    let mut imports: Vec<Imp> = USING
        .captures_iter(code)
        .map(|m| {
            let i = Imp::new(gs(&m, 2), at.at(start(&m))).stmt();
            if g(&m, 1).is_some() {
                i.with("global", true)
            } else {
                i
            }
        })
        .collect();
    for (ns, line) in &namespaces {
        let parts: Vec<&str> = ns.split('.').collect();
        for k in (1..=parts.len()).rev() {
            imports.push(Imp::new(parts[..k].join("."), *line).with("implicit", true));
        }
    }
    let mut types: Vec<Type> = CS_TYPE
        .captures_iter(code)
        .map(|m| {
            let header = PARENS.replace_all(gs(&m, 6), "").into_owned();
            let base_list = match header.find(':') {
                None => String::new(),
                Some(c) => {
                    let after = &header[c + 1..];
                    match WHERE.find(&header[c..]) {
                        Some(w) if w.start() > 0 => header[c + 1..c + w.start()].to_string(),
                        Some(_) => String::new(),
                        None => after.to_string(),
                    }
                }
            };
            Type {
                at: start(&m) + gs(&m, 1).len() + gs(&m, 2).len(),
                name: gs(&m, 5).into(),
                kind: gs(&m, 4).into(),
                mods: gs(&m, 3).into(),
                nested: NESTED_MODS.is_match(gs(&m, 3)),
                prefixes: vec![String::new()],
                area: None,
                attrs: String::new(),
                generic: gs(&m, 6).trim_start().starts_with('<'),
                bases: base_list.split(',').map(|b| trim(b.split('<').next().unwrap_or("")).to_string()).filter(|b| !b.is_empty()).collect(),
                end: 0,
            }
        })
        .collect();
    let symbols: Vec<Sym> = types.iter().filter(|t| !t.nested).map(|t| Sym::new(&t.name, &t.kind, at.at(t.at))).collect();
    let mut type_refs: Vec<String> = Vec::new();
    {
        let mut seen = std::collections::HashSet::new();
        let stripped = replace_literals(code, false);
        for m in TYPE_REF.find_iter(&stripped) {
            if seen.insert(m.as_str().to_string()) {
                type_refs.push(m.as_str().to_string());
            }
        }
    }
    let idx = Index::new(&replace_literals(code, true));
    let minimal = minimal_routes(code, &at, &idx);
    let controllers = controller_routes(code, &at, &mut types, &idx);
    let mut routes = controllers.routes;
    routes.extend(minimal.routes);
    let skip = |l: &str| SKIP.is_match(l);
    let (calls, hosts) = extract_calls(code, &at, Some(&skip));
    let conv = conventions(code);

    let mut extra = Map::new();
    extra.insert("mounts".into(), Value::Array(vec![]));
    extra.insert("routers".into(), Value::Object(minimal.routers));
    extra.insert("pkg".into(), namespaces.first().map(|n| Value::from(n.0.clone())).unwrap_or(Value::Null));
    extra.insert("namespaces".into(), json!(namespaces.iter().map(|n| n.0.clone()).collect::<Vec<_>>()));
    extra.insert("typeRefs".into(), json!(type_refs));
    let cs_types: Vec<Value> = types
        .iter()
        .map(|t| {
            let mut o = Map::new();
            o.insert("name".into(), t.name.clone().into());
            o.insert("line".into(), at.at(t.at).into());
            o.insert("bases".into(), json!(t.bases));
            o.insert("attrs".into(), t.attrs.clone().into());
            o.insert("prefixes".into(), json!(t.prefixes.iter().filter(|p| !p.is_empty()).collect::<Vec<_>>()));
            o.insert("area".into(), t.area.clone().map(Value::from).unwrap_or(Value::Null));
            if ABSTRACT.is_match(&t.mods) {
                o.insert("abstract".into(), true.into());
            }
            Value::Object(o)
        })
        .collect();
    extra.insert("csTypes".into(), Value::Array(cs_types));
    if !controllers.conventional.is_empty() {
        extra.insert("conventionalActions".into(), Value::Array(controllers.conventional));
    }
    if !controllers.base.is_empty() {
        extra.insert("baseActions".into(), Value::Array(controllers.base));
    }
    if !minimal.mapper_calls.is_empty() {
        extra.insert("mapperCalls".into(), Value::Array(minimal.mapper_calls));
    }
    if !conv.is_empty() {
        extra.insert("controllerConventions".into(), json!(conv));
    }
    Out { imports, symbols, routes, calls, hosts, extra, ..Default::default() }
}
