//! JavaScript / TypeScript (and Vue, Svelte, Astro scripts): imports, exports, Express/Koa/Hono/Fastify routes
//! and mounts, Next.js route files, route tables, NestJS, Firebase functions, and the requests the code makes.
//! Port of Floorplan's extractJs and the helpers it calls.

use crate::calls::{self, extract_calls, http_context, lazy_re, method_call, normalize_call_literal};
use crate::tables::{data_routes, keyed_route_table};
use crate::util::*;
use crate::{Imp, Out, Rt, Sym};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use wallplan_core::model::Call;

lazy_re!(IMPORT_HEAD, r#"(?:^|[;\n}])[ \t]*import\b"#);
lazy_re!(SIDE_EFFECT, r#"(?:^|[;\n])[ \t]*import\s+["']([^"'\n]+)["']"#);
lazy_re!(REEXPORT_HEAD, r#"\bexport\s+(?:type\s+)?[*{]"#);
lazy_re!(STAR_FROM, r#"^(\*(?:\s+as\s+\w+)?)\s+from\s+["']([^"'\n]+)["']"#);
lazy_re!(FROM_SPEC, r#"^\s+from\s+["']([^"'\n]+)["']"#);
lazy_re!(REQUIRE, r#"\brequire\(\s*["']([^"'\n]+)["']\s*\)"#);
lazy_re!(DYN_IMPORT, r#"\bimport\(\s*["']([^"'\n]+)["']\s*\)"#);
lazy_re!(TYPE_PREFIX, r#"^type\s+"#);
lazy_re!(BRACE_LIST, r#"\{([^}]*)\}"#);
lazy_re!(AS_SPLIT, r#"\s+as\s+"#);
lazy_re!(NS_AS, r#"\*\s+as\s+([A-Za-z_$][\w$]*)"#);
lazy_re!(LEAD_IDENT, r#"^([A-Za-z_$][\w$]*)"#);
lazy_re!(COLON_SPLIT, r#"\s*:\s*"#);

lazy_re!(EXPORT_DECL, r#"^[ \t]*export\s+(default\s+)?(?:declare\s+)?(?:abstract\s+)?(?:async\s+)?(function\*?|class|const|let|var|interface|type|enum)\s+([A-Za-z_$][\w$]*)"#, "m");
lazy_re!(EXPORT_DEFAULT_NAME, r#"^[ \t]*export\s+default\s+([A-Za-z_$][\w$]*)\s*;?\s*$"#, "m");
lazy_re!(EXPORT_LIST, r#"^[ \t]*export\s*\{([^}]*)\}\s*;?\s*$"#, "m");
lazy_re!(MODULE_EXPORTS, r#"^[ \t]*module\.exports\s*=\s*([A-Za-z_$][\w$]*)?"#, "m");

lazy_re!(ROUTER_MAKER, r#"^(?:express|Router|Hono|OpenAPIHono|Koa|KoaRouter|fastify|Fastify|polka|createRouter)$"#);
lazy_re!(SERVES, r#"\b(?:Bun|Deno)\.serve\s*(?:<[^;()]{0,200}?>\s*)?\(|\bcreateServer\s*\(|\.listen\s*\(\s*(?:\d|process\.env|PORT\b|port\b)|^[ \t]*export\s+default\s*\{[^}]{0,300}?\bfetch\b"#, "m");
lazy_re!(ROUTER_NAME, r#"^(?:app|server|fastify|hono|routes?|router|[a-z][\w$]*(?:Router|Routes))$"#);
lazy_re!(MADE, r#"(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*(?::[^=;\n]{1,200}?)?=\s*(?:await\s+)?(new\s+)?([A-Za-z_$][\w$]*(?:\s*\.\s*[A-Za-z_$][\w$]*){0,4})\s*(?:<[^;()]{0,200}?>\s*)?\("#);
lazy_re!(ROUTE_CALL, r#"([A-Za-z_$][\w$]*)\.(get|post|put|patch|delete|all|options|head)\(\s*["'`](/[^"'`]*)["'`]"#);
lazy_re!(MOUNT, r#"([A-Za-z_$][\w$]*)\.(use|route)\(\s*(?:["'`](/[^"'`]*|\*)["'`]\s*,)?"#);
lazy_re!(REGISTER, r#"\.register\(\s*(?:await\s+)?(?:(?:import|require)\(\s*["']([^"'\n]+)["']\s*\)|([A-Za-z_$][\w$]*))\s*(?:,\s*\{([^{}]*)\}\s*)?\)"#);
lazy_re!(PREFIX_OPT, r#"\bprefix\s*:\s*["'`](/[^"'`$]*)["'`]"#);
lazy_re!(PREFIX_ANY, r#"\bprefix\s*:"#);
lazy_re!(OBJ_ROUTE, r#"([A-Za-z_$][\w$]*)\.route\(\s*\{"#);
lazy_re!(TOP_URL, r#"(?:^|,)\s*(?:url|path)\s*:\s*(?:"(/[^"'`\n$]*)"|'(/[^"'`\n$]*)'|`(/[^"'`\n$]*)`)"#);
lazy_re!(TOP_METHOD, r#"(?:^|,)\s*method\s*:\s*(?:"([A-Za-z-]+)"|'([A-Za-z-]+)'|`([A-Za-z-]+)`)"#);
lazy_re!(TOP_METHODS, r#"(?:^|,)\s*method\s*:\s*\[([^\]]*)\]"#);
lazy_re!(QUOTED_WORD, r#""([A-Za-z-]+)"|'([A-Za-z-]+)'|`([A-Za-z-]+)`"#);
lazy_re!(GUARD_OPT, r#"(?:^|,)\s*(?:preHandler|onRequest|preValidation)\s*:\s*(\[[^\]]*\]|[^,\n}]+)"#);
lazy_re!(NEXT_APP, r#"(?:^|/)(?:src/)?app/(?:(.*?)/)?route\.(?:t|j)sx?$"#);
lazy_re!(NEXT_PAGES, r#"(?:^|/)(?:src/)?pages/(api/.*?)(?:/index)?\.(?:t|j)sx?$"#);
lazy_re!(NEXT_METHOD, r#"export\s+(?:async\s+)?(?:function|const)\s+(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\b"#);
lazy_re!(NEST_COMMON, r#"@nestjs/common"#);
lazy_re!(NEST_CTRL_ANY, r#"@Controller\s*\("#);
lazy_re!(SERVER_LINE, r#"\b\w+\.(use|route)\(\s*["'`]/|\b(?:app|server|fastify|hono|routes?|router|[a-z][\w$]*(?:Router|Routes))\.(?:get|post|put|patch|delete|all|options|head)\(\s*["'`]/|\bprefix\s*:\s*["'`]/"#);
lazy_re!(MOUNT_REQ, r#"^require\(\s*["']([^"'\n]+)["']\s*\)$"#);
lazy_re!(MOUNT_NAME, r#"^(?:await\s+)?([A-Za-z_$][\w$]*(?:\s*\.\s*[A-Za-z_$][\w$]*)*)\s*(\(|<)?"#);
lazy_re!(NOT_MOUNT, r#"^(?:async|function|new|class|await|typeof|void)$"#);
lazy_re!(TRAIL_STAR, r#"/?\*$"#);

/// Imported names plus their local bindings.
pub fn parse_import_clause(clause: &str) -> (Vec<String>, Map<String, Value>) {
    let mut names = Vec::new();
    let mut locals = Map::new();
    let c0 = TYPE_PREFIX.replace(clause, "");
    let c = trim(&c0);
    if let Some(b) = BRACE_LIST.captures(c) {
        for part in gs(&b, 1).split(',') {
            let p = TYPE_PREFIX.replace(trim(part), "").into_owned();
            let mut it = AS_SPLIT.split(&p).map(trim);
            let orig = it.next().unwrap_or("");
            let alias = it.next().filter(|a| !a.is_empty());
            if !orig.is_empty() {
                names.push(orig.to_string());
                locals.insert(alias.unwrap_or(orig).to_string(), orig.into());
            }
        }
    }
    let head0 = BRACE_LIST.replace(c, "").replace(',', " ");
    let head = trim(&head0);
    if let Some(ns) = NS_AS.captures(head) {
        locals.insert(gs(&ns, 1).to_string(), "*".into());
    }
    if let Some(d) = LEAD_IDENT.captures(head) {
        if gs(&d, 1) != "as" {
            names.push("default".into());
            locals.insert(gs(&d, 1).to_string(), "default".into());
        }
    }
    (names, locals)
}

pub struct ImportStmt {
    pub kw: usize,
    pub clause: String,
    pub spec: String,
}

/// Floorplan's importStatements(code, head) with `spaced`: linear in the text's length.
pub fn import_statements(code: &str, head: &Regex) -> Vec<ImportStmt> {
    let c = code.as_bytes();
    let n = c.len();
    let mut out = Vec::new();
    let mut nexts = [Forward::new(code, b'\''), Forward::new(code, b'"'), Forward::new(code, b';')];
    let tail = |stop: usize| -> Option<(usize, String, usize)> {
        if c[stop] == b';' {
            return None;
        }
        let mut e = stop + 1;
        while e < n && c[e] != b'"' && c[e] != b'\'' && c[e] != b'\n' {
            e += 1;
        }
        if e == stop + 1 || e >= n || c[e] == b'\n' {
            return None;
        }
        let mut s = stop;
        while s > 0 && is_space(c[s - 1]) {
            s -= 1;
        }
        if s == stop || s < 4 || &c[s - 4..s] != b"from" {
            return None;
        }
        let mut t = s - 4;
        while t > 0 && is_space(c[t - 1]) {
            t -= 1;
        }
        if t == s - 4 {
            return None;
        }
        Some((t, slice(code, stop + 1, e).to_string(), e + 1))
    };
    let mut endp = 0usize;
    let mut memo_at: Option<usize> = None;
    let mut memo: Option<(usize, String, usize)> = None;
    for h in head.find_iter(code) {
        if h.start() < endp {
            continue;
        }
        let mut p = h.end();
        if p >= n || !is_space(c[p]) {
            continue;
        }
        while p < n && is_space(c[p]) {
            p += 1;
        }
        if p < n && c[p] == b'(' {
            continue;
        }
        let mut stop: Option<usize> = None;
        for f in nexts.iter_mut() {
            if let Some(i) = f.next(p) {
                if stop.is_none_or(|s| i < s) {
                    stop = Some(i);
                }
            }
        }
        let Some(stop) = stop else { break };
        if memo_at != Some(stop) {
            memo_at = Some(stop);
            memo = tail(stop);
        }
        let Some((clause_end, spec, e)) = &memo else { continue };
        if *clause_end <= p {
            continue;
        }
        let kw = h.start() + h.as_str().find("import").unwrap_or(0);
        out.push(ImportStmt { kw, clause: slice(code, p, *clause_end).to_string(), spec: spec.clone() });
        endp = *e;
    }
    out
}

struct Reexport {
    index: usize,
    what: String,
    spec: String,
}

fn reexports(code: &str) -> Vec<Reexport> {
    let mut out = Vec::new();
    let mut next_close = Forward::new(code, b'}');
    let mut endp = 0usize;
    let mut memo_at: Option<usize> = None;
    let mut memo: Option<(String, usize)> = None;
    for h in REEXPORT_HEAD.find_iter(code) {
        if h.start() < endp {
            continue;
        }
        let p = h.end() - 1; // at the * or {
        if code.as_bytes()[p] == b'*' {
            if let Some(m) = STAR_FROM.captures(&code[p..]) {
                out.push(Reexport { index: h.start(), what: gs(&m, 1).into(), spec: gs(&m, 2).into() });
                endp = p + end(&m);
            }
            continue;
        }
        let Some(close) = next_close.next(p) else { break };
        if memo_at != Some(close) {
            memo_at = Some(close);
            memo = FROM_SPEC.captures(&code[close + 1..]).map(|m| (gs(&m, 1).to_string(), close + 1 + end(&m)));
        }
        let Some((spec, e)) = &memo else { continue };
        out.push(Reexport { index: h.start(), what: slice(code, p, close + 1).into(), spec: spec.clone() });
        endp = *e;
    }
    out
}

fn require_binding(code: &str, i: usize, floor: usize) -> Option<String> {
    let c = code.as_bytes();
    let space = |k: usize| k > floor && is_space(c[k - 1]);
    let keyword_before = |k: usize| {
        let mut v = k;
        while space(v) {
            v -= 1;
        }
        v < k && ((v >= floor + 5 && &c[v - 5..v] == b"const") || (v >= floor + 3 && (&c[v - 3..v] == b"let" || &c[v - 3..v] == b"var")))
    };
    let mut k = i;
    while space(k) {
        k -= 1;
    }
    if k < i && k >= floor + 5 && &c[k - 5..k] == b"await" {
        k -= 5;
        while space(k) {
            k -= 1;
        }
    }
    if k <= floor || c[k - 1] != b'=' {
        return None;
    }
    let mut b = k - 1;
    while space(b) {
        b -= 1;
    }
    if b > floor && c[b - 1] == b'}' {
        let mut opens = Vec::new();
        let mut j = b as isize - 2;
        while j >= floor as isize && c[j as usize] != b'}' {
            if c[j as usize] == b'{' {
                opens.push(j as usize);
            }
            j -= 1;
        }
        for &o in opens.iter().rev() {
            if keyword_before(o) {
                return Some(slice(code, o, b).to_string());
            }
        }
        return None;
    }
    let mut w = b;
    while w > floor && is_ident(c[w - 1]) {
        w -= 1;
    }
    if w < b && (c[w].is_ascii_alphabetic() || c[w] == b'_' || c[w] == b'$') && keyword_before(w) {
        Some(slice(code, w, b).to_string())
    } else {
        None
    }
}

#[derive(Default)]
struct MountArg {
    spec: Option<String>,
    name: Option<String>,
    call: bool,
}

fn mount_arg(arg: &str) -> MountArg {
    let t = trim(arg);
    if let Some(r) = MOUNT_REQ.captures(t) {
        return MountArg { spec: Some(gs(&r, 1).into()), ..Default::default() };
    }
    let Some(m) = MOUNT_NAME.captures(t) else { return MountArg::default() };
    if NOT_MOUNT.is_match(gs(&m, 1)) {
        return MountArg::default();
    }
    let name: String = gs(&m, 1).chars().filter(|c| !c.is_whitespace()).collect();
    if g(&m, 2).is_some() {
        return MountArg { name: Some(name), call: true, ..Default::default() };
    }
    if gs(&m, 0).len() == t.len() {
        MountArg { name: Some(name), ..Default::default() }
    } else {
        MountArg::default()
    }
}

fn not_ident_before(s: &str) -> impl Fn(usize) -> bool + '_ {
    move |i| !is_ident(prev(s, i))
}

pub fn extract_js(src: &str, file_path: &str) -> Out {
    let code = strip_cstyle(src);
    let code = code.as_str();
    let at = Lines::new(code);
    let mut imports: Vec<Imp> = Vec::new();

    for s in import_statements(code, &IMPORT_HEAD) {
        let (names, locals) = parse_import_clause(&s.clause);
        let mut i = Imp::new(s.spec, at.at(s.kw)).stmt().with("locals", Value::Object(locals));
        i.names = names;
        imports.push(i);
    }
    for m in SIDE_EFFECT.captures_iter(code) {
        let kw = start(&m) + gs(&m, 0).find("import").unwrap_or(0);
        imports.push(Imp::new(gs(&m, 1), at.at(kw)).stmt());
    }
    for m in reexports(code) {
        let mut i = Imp::new(m.spec, at.at(m.index)).stmt();
        if m.what.starts_with('{') {
            let (names, locals) = parse_import_clause(&m.what);
            i.names = names;
            i.x.insert("exported".into(), Value::Object(locals));
        }
        i.reexport = true;
        imports.push(i);
    }
    {
        let (mut line_start, mut read, mut prev_end) = (0usize, 0usize, 0usize);
        let cb = code.as_bytes();
        for m in REQUIRE.captures_iter(code) {
            let idx = start(&m);
            while read < idx {
                if cb[read] == b'\n' {
                    line_start = read + 1;
                }
                read += 1;
            }
            let bind = require_binding(code, idx, line_start.max(prev_end));
            prev_end = end(&m);
            let mut locals = Map::new();
            match &bind {
                Some(b) if b.starts_with('{') => {
                    let inner = slice(b, 1, b.len().saturating_sub(1));
                    for part in inner.split(',') {
                        let mut it = COLON_SPLIT.split(trim(part));
                        let orig = it.next().unwrap_or("");
                        let alias = it.next().filter(|a| !a.is_empty());
                        if !orig.is_empty() {
                            locals.insert(trim(alias.unwrap_or(orig)).to_string(), trim(orig).into());
                        }
                    }
                }
                Some(b) => {
                    locals.insert(b.clone(), "default".into());
                }
                None => {}
            }
            let names: Vec<String> = locals.values().filter_map(|v| v.as_str().map(String::from)).collect();
            let mut i = Imp::new(gs(&m, 1), at.at(idx)).stmt().with("locals", Value::Object(locals));
            i.names = names;
            imports.push(i);
        }
    }
    for m in DYN_IMPORT.captures_iter(code) {
        let mut i = Imp::new(gs(&m, 1), at.at(start(&m))).stmt();
        i.dynamic = true;
        imports.push(i);
    }

    let symbols = js_symbols(code, &at);

    // routes and mounts
    let mut routes: Vec<Rt> = Vec::new();
    let mut mounts: Vec<Value> = Vec::new();
    let mut router_vars: Vec<String> = Vec::new();
    let mut made_by: HashMap<String, String> = HashMap::new();
    for m in find_lb(&MADE, code, not_ident_before(code)) {
        let callee: String = gs(&m, 3).chars().filter(|c| !c.is_whitespace()).collect();
        if ROUTER_MAKER.is_match(last_dot(&callee)) {
            if !router_vars.iter().any(|v| v == gs(&m, 1)) {
                router_vars.push(gs(&m, 1).into());
            }
        } else if g(&m, 2).is_none() && !made_by.contains_key(gs(&m, 1)) {
            made_by.insert(gs(&m, 1).into(), callee);
        }
    }
    let rv: HashSet<&str> = router_vars.iter().map(|s| s.as_str()).collect();
    let is_router = |v: &str| ROUTER_NAME.is_match(v) || rv.contains(v);
    for m in find_lb(&ROUTE_CALL, code, not_ident_before(code)) {
        if !is_router(gs(&m, 1)) {
            continue;
        }
        routes.push(Rt { method: gs(&m, 2).to_uppercase(), path: gs(&m, 3).into(), var: Some(gs(&m, 1).into()), line: at.at(start(&m)), ..Default::default() });
    }
    for m in find_lb(&MOUNT, code, not_ident_before(code)) {
        let (on, kind, p) = (gs(&m, 1), gs(&m, 2), g(&m, 3));
        if p.is_none() && (kind != "use" || !is_router(on)) {
            continue;
        }
        if p == Some("*") && kind != "use" {
            continue;
        }
        let Some((args, _)) = call_args(code, end(&m), 4000) else { continue };
        if args.is_empty() || (p.is_none() && args[0].trim_start().starts_with(['"', '\'', '`'])) {
            continue;
        }
        let parts: Vec<MountArg> = args.iter().map(|a| mount_arg(a)).collect();
        let last = &parts[parts.len() - 1];
        let mw: Vec<String> = parts[..parts.len() - 1].iter().filter_map(|p| p.name.as_ref().map(|n| last_dot(n).to_string())).collect();
        let mut base = Map::new();
        let prefix = if kind == "use" { TRAIL_STAR.replace(p.unwrap_or(""), "").into_owned() } else { p.unwrap_or("").to_string() };
        base.insert("prefix".into(), prefix.into());
        base.insert("on".into(), on.into());
        base.insert("line".into(), at.at(start(&m)).into());
        if !mw.is_empty() {
            base.insert("mw".into(), json!(mw));
        }
        if let Some(s) = &last.spec {
            base.insert("spec".into(), s.clone().into());
            mounts.push(Value::Object(base));
        } else if let Some(n) = &last.name {
            base.insert("var".into(), n.clone().into());
            if last.call {
                base.insert("call".into(), true.into());
            } else if let Some(v) = made_by.get(n) {
                base.insert("via".into(), v.clone().into());
            }
            mounts.push(Value::Object(base));
        } else if !mw.is_empty() {
            mounts.push(Value::Object(base));
        }
    }
    let mut imported_locals: Option<HashSet<String>> = None;
    for m in REGISTER.captures_iter(code) {
        let opts = gs(&m, 3);
        let prefix = match PREFIX_OPT.captures(opts) {
            Some(p) => Some(gs(&p, 1).to_string()),
            None if PREFIX_ANY.is_match(opts) => None,
            None => Some(String::new()),
        };
        let Some(prefix) = prefix else { continue };
        let line = at.at(start(&m));
        if let Some(spec) = g(&m, 1) {
            mounts.push(json!({ "prefix": prefix, "spec": spec, "line": line }));
        } else if let Some(v) = g(&m, 2) {
            let il = imported_locals.get_or_insert_with(|| {
                imports.iter().filter_map(|i| i.x.get("locals").and_then(|l| l.as_object())).flat_map(|l| l.keys().cloned()).collect()
            });
            if il.contains(v) {
                mounts.push(json!({ "prefix": prefix, "var": v, "line": line }));
            }
        }
    }

    // Fastify route({ method, url, handler }) objects
    let mut object_routes: Vec<(u32, u32, String, Option<usize>)> = Vec::new();
    let cb = code.as_bytes();
    for m in find_lb(&OBJ_ROUTE, code, not_ident_before(code)) {
        let var = gs(&m, 1);
        if !is_router(var) {
            continue;
        }
        let st = end(&m);
        let (mut depth, mut quote, mut escaped) = (0i64, 0u8, false);
        let mut close: Option<usize> = None;
        let mut top: Vec<u8> = Vec::new();
        let lim = cb.len().min(st + 4000);
        let mut i = st;
        while i < lim {
            let c = cb[i];
            i += 1;
            if quote != 0 {
                if depth == 0 {
                    top.push(c);
                }
                if escaped {
                    escaped = false;
                } else if c == b'\\' {
                    escaped = true;
                } else if c == quote {
                    quote = 0;
                }
                continue;
            }
            if c == b'"' || c == b'\'' || c == b'`' {
                quote = c;
                if depth == 0 {
                    top.push(c);
                }
                continue;
            }
            if c == b'{' {
                depth += 1;
                top.push(b' ');
                continue;
            }
            if c == b'}' {
                if depth == 0 {
                    close = Some(i - 1);
                    break;
                }
                depth -= 1;
                top.push(b' ');
                continue;
            }
            top.push(if depth == 0 { c } else { b' ' });
        }
        let Some(close) = close else { continue };
        if !code[close + 1..].trim_start().starts_with(')') {
            continue;
        }
        let top = String::from_utf8_lossy(&top).into_owned();
        let Some(u) = TOP_URL.captures(&top) else { continue };
        let url = g(&u, 1).or(g(&u, 2)).or(g(&u, 3)).unwrap_or("").to_string();
        let single = TOP_METHOD.captures(&top).map(|c| g(&c, 1).or(g(&c, 2)).or(g(&c, 3)).unwrap_or("").to_string());
        let list = TOP_METHODS.captures(&top).map(|c| gs(&c, 1).to_string());
        let methods: Vec<String> = if let Some(s) = single {
            vec![s]
        } else if let Some(l) = &list {
            QUOTED_WORD.captures_iter(l).map(|c| g(&c, 1).or(g(&c, 2)).or(g(&c, 3)).unwrap_or("").to_string()).collect()
        } else {
            vec![]
        };
        if let Some(l) = &list {
            let rest: String = QUOTED_WORD.replace_all(l, "").chars().filter(|c| !c.is_whitespace() && *c != ',').collect();
            if !rest.is_empty() {
                continue;
            }
        }
        let guards: Vec<String> = GUARD_OPT.captures_iter(&top).map(|c| gs(&c, 1).to_string()).collect();
        for method in &methods {
            let mut r = Rt { method: method.to_uppercase(), path: url.clone(), var: Some(var.into()), line: at.at(start(&m)), ..Default::default() };
            if !guards.is_empty() {
                r.x.insert("guardOptions".into(), json!(guards));
            }
            routes.push(r);
        }
        if !methods.is_empty() {
            object_routes.push((at.at(start(&m)), at.at(close), url, Some(st - 1)));
        }
    }

    // Next.js app/pages route files
    if let Some(n) = NEXT_APP.captures(file_path).or_else(|| NEXT_PAGES.captures(file_path)) {
        let segs: Vec<&str> = gs(&n, 1).split('/').filter(|s| !s.is_empty() && !(s.starts_with('(') && s.ends_with(')')) && !s.starts_with('@')).collect();
        let p = format!("/{}", segs.join("/"));
        let methods: Vec<String> = NEXT_METHOD.captures_iter(code).map(|c| gs(&c, 1).to_string()).collect();
        let methods = if methods.is_empty() { vec!["ANY".to_string()] } else { methods };
        for method in methods {
            routes.push(Rt { method, path: p.clone(), line: 1, framework: Some("next".into()), ..Default::default() });
        }
    }
    let data_at = routes.len();
    let serves = data_at > 0 || !router_vars.is_empty() || SERVES.is_match(code);
    let skip: Vec<usize> = object_routes.iter().filter_map(|o| o.3).collect();
    routes.extend(data_routes(code, &at, serves, &skip));
    for r in &routes[data_at..] {
        object_routes.push((r.line, r.line, r.path.clone(), None));
    }
    routes.extend(keyed_route_table(code, &at));
    if NEST_COMMON.is_match(code) && NEST_CTRL_ANY.is_match(code) {
        routes.extend(nest_routes(code, &at));
    }
    let triggers = if code.contains("firebase-functions") { firebase_functions(code, &at, &mut routes, &mut mounts) } else { vec![] };

    // calls
    let route_on_var: Option<Regex> = if !router_vars.is_empty() && routes.iter().any(|r| r.var.as_deref().is_some_and(|v| !ROUTER_NAME.is_match(v))) {
        let alts: Vec<String> = router_vars.iter().take(200).map(|v| regex::escape(v)).collect();
        Some(re(&format!(r#"(?:{})\.(?:get|post|put|patch|delete|all|options|head)\(\s*["'`]/"#, alts.join("|"))))
    } else {
        None
    };
    let skip_fn = |line: &str| -> bool {
        SERVER_LINE.is_match(line) || route_on_var.as_ref().is_some_and(|r| find_lb(r, line, |i| !is_ident(prev(line, i))).next().is_some())
    };
    let (mut calls, hosts) = extract_calls(code, &at, Some(&skip_fn));
    if !object_routes.is_empty() {
        calls.retain(|c| !object_routes.iter().any(|(a, b, url, _)| c.line >= *a && c.line <= *b && c.path == *url));
    }
    let seen_call: HashSet<(u32, String)> = calls.iter().map(|c| (c.line, c.path.clone())).collect();
    for c in wrapper_calls(code, &at) {
        if !seen_call.contains(&(c.line, c.path.clone())) {
            calls.push(c);
        }
    }
    let (built, bodies) = url_builder_calls(code, &at);
    if !built.is_empty() || !bodies.is_empty() {
        let built_lines: HashSet<u32> = built.iter().map(|c| c.line).collect();
        calls.retain(|c| !built_lines.contains(&c.line) && !bodies.contains(&c.line));
        calls.extend(built);
    }
    let mut wrappers = Vec::new();
    if code.contains("httpsCallable") && HTTPS_CALLABLE_WORD.is_match(code) {
        let (cc, w) = callable_calls(code, &at);
        calls.extend(cc);
        wrappers = w;
    }
    if FUNCTIONS_INVOKE.is_match(code) {
        calls.extend(edge_invoke_calls(code, &at));
    }

    let mut extra = Map::new();
    extra.insert("mounts".into(), Value::Array(mounts));
    if !router_vars.is_empty() {
        extra.insert("routerVars".into(), json!(router_vars));
    }
    if !triggers.is_empty() {
        extra.insert("triggers".into(), Value::Array(triggers));
    }
    if !wrappers.is_empty() {
        extra.insert("callableWrappers".into(), json!(wrappers));
    }
    Out { imports, symbols, routes, calls, hosts, extra, ..Default::default() }
}

lazy_re!(HTTPS_CALLABLE_WORD, r#"\bhttpsCallable\b"#);
lazy_re!(FUNCTIONS_INVOKE, r#"\.functions\s*\.\s*invoke\b"#);

pub fn js_symbols(code: &str, at: &Lines) -> Vec<Sym> {
    let mut symbols = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |name: &str, kind: &str, idx: usize, def: bool| {
        let key = format!("{name}{}", if def { "#d" } else { "" });
        if !seen.insert(key) {
            return;
        }
        let mut s = Sym::new(name, kind, at.at(idx));
        s.default = def;
        symbols.push(s);
    };
    for m in EXPORT_DECL.captures_iter(code) {
        let k = gs(&m, 2);
        let kind = if k.starts_with("function") {
            "function"
        } else if matches!(k, "const" | "let" | "var") {
            "const"
        } else {
            k
        };
        add(gs(&m, 3), kind, start(&m), g(&m, 1).is_some());
    }
    for m in EXPORT_DEFAULT_NAME.captures_iter(code) {
        if !matches!(gs(&m, 1), "function" | "class" | "async") {
            add(gs(&m, 1), "default", start(&m), true);
        }
    }
    for m in EXPORT_LIST.captures_iter(code) {
        for part in gs(&m, 1).split(',') {
            let mut it = AS_SPLIT.split(trim(part));
            let orig = it.next().unwrap_or("");
            let alias = it.next().unwrap_or("");
            if !orig.is_empty() {
                let name = trim(if alias.is_empty() { orig } else { alias });
                add(name, "export", start(&m), trim(alias) == "default");
            }
        }
    }
    for m in MODULE_EXPORTS.captures_iter(code) {
        add(g(&m, 1).unwrap_or("module.exports"), "default", start(&m), true);
    }
    symbols
}

// ---------------------------------------------------------------- Supabase, Firebase

lazy_re!(EDGE_INVOKE, r#"\.functions\s*\.\s*invoke\s*(?:<[^()]{0,200}>)?\s*\(\s*(?:"([A-Za-z0-9][\w-]*(?:/[\w-]+)*)"|'([A-Za-z0-9][\w-]*(?:/[\w-]+)*)'|`([A-Za-z0-9][\w-]*(?:/[\w-]+)*)`)"#);
lazy_re!(INVOKE_METHOD, r#"\bmethod\s*:\s*["'`](GET|POST|PUT|PATCH|DELETE)["'`]"#, "i");

fn edge_invoke_calls(code: &str, at: &Lines) -> Vec<Call> {
    let mut out = Vec::new();
    for m in EDGE_INVOKE.captures_iter(code) {
        let rest = slice(code, end(&m), end(&m) + 600).as_bytes();
        let (mut depth, mut e) = (1i64, 0usize);
        while e < rest.len() && depth > 0 {
            depth += match rest[e] {
                b'(' => 1,
                b')' => -1,
                _ => 0,
            };
            e += 1;
        }
        let r = String::from_utf8_lossy(&rest[..e]);
        let method = INVOKE_METHOD.captures(&r).map(|c| gs(&c, 1).to_uppercase()).unwrap_or_else(|| "POST".into());
        let name = g(&m, 1).or(g(&m, 2)).or(g(&m, 3)).unwrap_or("");
        out.push(Call { path: format!("/functions/v1/{name}"), method, line: at.at(start(&m)) });
    }
    out
}

lazy_re!(FIREBASE_FN, r#"(?:\bexport\s+(?:const|let|var)\s+|(?:^|[;\n])[ \t]*(?:const|let|var)\s+|\b(?:module\.)?exports\.)([A-Za-z_$][\w$]*)\s*(?::[^=\n]{0,300})?=\s*((?:[A-Za-z_$][\w$]*(?:\([^()]*\))?\s*\.\s*)*)((?:on|before)[A-Z]\w*)\s*(?:<[^;]{0,300}?>)?\s*\("#);
lazy_re!(FIRST_STRING, r#"["'`]([^"'`\n]{1,120})["'`]"#);
lazy_re!(FB_APP, r#"^\s*(?:\{[^{}]*\}\s*,\s*)?([A-Za-z_$][\w$]*)\s*\)"#);
lazy_re!(FB_PROVIDER, r#"\b(pubsub|firestore|storage|auth|database|tasks|analytics|remoteConfig|testLab)\b"#);
lazy_re!(FB_V2, r#"^(onSchedule|onDocument|onObject|onMessagePublished|onValue|onTaskDispatched|onCustomEventPublished|on\w*Alert|onTestMatrix|onConfigUpdated|before[A-Z])"#);

fn firebase_functions(code: &str, at: &Lines, routes: &mut Vec<Rt>, mounts: &mut Vec<Value>) -> Vec<Value> {
    let mut triggers = Vec::new();
    for m in FIREBASE_FN.captures_iter(code) {
        let (name, chain, on) = (gs(&m, 1), gs(&m, 2), gs(&m, 3));
        let line = at.at(m.get(1).map(|x| x.start()).unwrap_or(0));
        let args = slice(code, end(&m), end(&m) + 300);
        if on == "onCall" || on == "onCallGenkit" || on == "onRequest" {
            routes.push(Rt {
                method: if on == "onRequest" { "ANY" } else { "CALL" }.into(),
                path: format!("/{name}"),
                line,
                framework: Some("firebase".into()),
                handler: Some(name.into()),
                ..Default::default()
            });
            if on == "onRequest" {
                if let Some(a) = FB_APP.captures(args) {
                    mounts.push(json!({ "prefix": format!("/{name}"), "var": gs(&a, 1), "line": line }));
                }
            }
            continue;
        }
        let provider = FB_PROVIDER.captures(chain).map(|c| gs(&c, 1).to_string());
        let ok = if !chain.is_empty() { provider.is_some() } else { FB_V2.is_match(on) };
        if !ok {
            continue;
        }
        let head = args.split(')').next().unwrap_or("");
        let what = FIRST_STRING.captures_iter(chain).last().map(|c| gs(&c, 1).to_string()).or_else(|| FIRST_STRING.captures(head).map(|c| gs(&c, 1).to_string()));
        let mut t = Map::new();
        t.insert("name".into(), name.into());
        t.insert("on".into(), provider.map(|p| format!("{p}.{on}")).unwrap_or_else(|| on.to_string()).into());
        if let Some(w) = what {
            t.insert("what".into(), w.into());
        }
        t.insert("line".into(), line.into());
        triggers.push(Value::Object(t));
    }
    triggers
}

lazy_re!(CALLABLE, r#"\bhttpsCallable\s*(?:<[^;]{0,300}?>)?\s*\(\s*(?:[^,()'"`]*(?:\([^()]*\))?\s*,\s*)?(?:"([\w-]+)"|'([\w-]+)'|`([\w-]+)`)"#);
lazy_re!(DEFS, r#"(?:async\s+)?function\s+([A-Za-z_$][\w$]*)\s*(?:<[^>]{0,300}>)?\s*\(([^)]{0,1000})\)|\b(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=\s*(?:async\s*)?(?:<[^>]{0,300}>\s*)?\(([^)]{0,1000})\)\s*(?::\s*[^=]{1,300}?)?=>"#);
const MAX_WRAPPERS: usize = 40;

fn callable_path(name: &str) -> String {
    format!("/{}", name.split('-').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("/"))
}

fn callable_calls(code: &str, at: &Lines) -> (Vec<Call>, Vec<String>) {
    let mut calls: Vec<Call> = CALLABLE
        .captures_iter(code)
        .map(|m| Call { path: callable_path(g(&m, 1).or(g(&m, 2)).or(g(&m, 3)).unwrap_or("")), method: "CALL".into(), line: at.at(start(&m)) })
        .collect();
    let mut wrappers = Vec::new();
    let mut cache: HashMap<String, Regex> = HashMap::new();
    for m in DEFS.captures_iter(code) {
        let name = g(&m, 1).or(g(&m, 3)).unwrap_or("");
        let params = g(&m, 2).or(g(&m, 4)).unwrap_or("");
        let Some(p0) = LEAD_IDENT.captures(trim(params)).map(|c| gs(&c, 1).to_string()) else { continue };
        let body = slice(code, end(&m), end(&m) + 400);
        let r = cache.entry(p0.clone()).or_insert_with(|| {
            re(&format!(r#"\bhttpsCallable\s*(?:<[^;]{{0,300}}?>)?\s*\(\s*(?:[^,()'"`]*(?:\([^()]*\))?\s*,\s*)?{}\s*[,)]"#, regex::escape(&p0)))
        });
        if !r.is_match(body) {
            continue;
        }
        wrappers.push(name.to_string());
        calls.extend(calls_via(code, name, at.at(start(&m)), at));
        if wrappers.len() >= MAX_WRAPPERS {
            break;
        }
    }
    (calls, wrappers)
}

fn calls_via(code: &str, name: &str, skip_line: u32, at: &Lines) -> Vec<Call> {
    let r = re(&format!(r#"{}\s*(?:<[^;]{{0,300}}?>)?\s*\(\s*(?:"([\w-]+)"|'([\w-]+)'|`([\w-]+)`)"#, regex::escape(name)));
    let mut out = Vec::new();
    for m in find_lb(&r, code, |i| {
        let p = prev(code, i);
        !(is_ident(p) || p == b'.')
    }) {
        let line = at.at(start(&m));
        if line != skip_line {
            out.push(Call { path: callable_path(g(&m, 1).or(g(&m, 2)).or(g(&m, 3)).unwrap_or("")), method: "CALL".into(), line });
        }
    }
    out
}

/// A callable helper's uses in another file that imports it under `local_name` (Floorplan's callableCallsVia).
pub fn callable_calls_via(src: &str, local_name: &str) -> Vec<Call> {
    let code = strip_cstyle(src);
    let at = Lines::new(&code);
    calls_via(&code, local_name, 0, &at)
}

// ---------------------------------------------------------------- same-file request helpers

lazy_re!(HTTP_METHOD_NAME, r#"^(get|post|put|patch|delete|request|fetch)$"#, "i");
lazy_re!(METHOD_WORD, r#"^method$"#, "i");
lazy_re!(METHOD_KEY_IDENT, r#"method\s*:\s*([A-Za-z_$][\w$]*)"#);
lazy_re!(DEFAULT_STR, r#"=\s*["'`](\w+)["'`]"#);
lazy_re!(VERB_IN_REST, r#"["'`](GET|POST|PUT|PATCH|DELETE)["'`]"#, "i");
lazy_re!(CALL_HEAD, r#"^\s*(?:<[^>]*>)?\(\s*"#);

/// The literal prefix right before `${param}` in the helper's URL template.
fn spliced(raw: &str, param: &str) -> Option<String> {
    let b = raw.as_bytes();
    let mut k = 0;
    while let Some(bt) = memchr(b, b'`', k) {
        // positions after 0, 1, 2… `${…}` groups
        let mut ends = vec![bt + 1];
        let mut p = bt + 1;
        while p + 1 < b.len() && b[p] == b'$' && b[p + 1] == b'{' {
            match memchr(b, b'}', p + 2) {
                Some(c) => {
                    p = c + 1;
                    ends.push(p);
                }
                None => break,
            }
        }
        for &e in ends.iter().rev() {
            let mut q = e;
            while q < b.len() && b[q] != b'`' && b[q] != b'$' {
                q += 1;
            }
            // `${\s*param\s*}` at q
            if q + 1 < b.len() && b[q] == b'$' && b[q + 1] == b'{' {
                let mut r = q + 2;
                while r < b.len() && is_space(b[r]) {
                    r += 1;
                }
                if b[r..].starts_with(param.as_bytes()) {
                    let mut t = r + param.len();
                    while t < b.len() && is_space(b[t]) {
                        t += 1;
                    }
                    if t < b.len() && b[t] == b'}' {
                        return Some(slice(raw, e, q).to_string());
                    }
                }
            }
        }
        k = bt + 1;
    }
    None
}

/// `name(` + optional generics + a string literal, then the rest of the line: (literal body, rest).
fn helper_call_on_line<'a>(line: &'a str, name: &str) -> Option<(&'a str, &'a str)> {
    let lb = line.as_bytes();
    let first_word = name.as_bytes().first().is_some_and(|&c| is_word(c));
    let mut from = 0;
    while let Some(off) = line.get(from..).and_then(|s| s.find(name)) {
        let i = from + off;
        from = i + 1;
        if first_word && i > 0 && is_word(lb[i - 1]) {
            continue;
        }
        let after = &line[i + name.len()..];
        if name.as_bytes().last().is_some_and(|&c| is_word(c)) && after.as_bytes().first().is_some_and(|&c| is_word(c)) {
            continue; // `\b` after a name that ends in a word character is implied by what follows
        }
        let Some(h) = CALL_HEAD.find(after) else { continue };
        let lit = &after[h.end()..];
        if let Some((0, body)) = str_literals(lit).first().copied() {
            let rest = &lit[body.len() + 2..];
            let rest = rest.split('\n').next().unwrap_or("");
            return Some((body, rest));
        }
    }
    None
}

fn wrapper_calls(code: &str, at: &Lines) -> Vec<Call> {
    let mut out = Vec::new();
    let mut flat: Option<Vec<String>> = None;
    let mut found = 0;
    for m in DEFS.captures_iter(code) {
        let name = g(&m, 1).or(g(&m, 3)).unwrap_or("");
        let params: Vec<&str> = g(&m, 2).or(g(&m, 4)).unwrap_or("").split(',').map(trim).filter(|p| !p.is_empty()).collect();
        let pnames: Vec<Option<String>> = params.iter().map(|p| LEAD_IDENT.captures(p).map(|c| gs(&c, 1).to_string())).collect();
        let Some(Some(p0)) = pnames.first().cloned() else { continue };
        if HTTP_METHOD_NAME.is_match(name) {
            continue;
        }
        let raw_body = slice(code, end(&m), end(&m) + 700);
        let body = flatten_templates(raw_body);
        if !http_context(&body) {
            continue;
        }
        let Some(tpl) = spliced(raw_body, &p0) else { continue };
        let method_idx = pnames.iter().enumerate().position(|(i, p)| {
            i > 0 && p.as_ref().is_some_and(|p| METHOD_WORD.is_match(p) || METHOD_KEY_IDENT.captures_iter(&body).any(|c| gs(&c, 1) == p))
        });
        let def_method = method_idx
            .and_then(|i| DEFAULT_STR.captures(params[i]).map(|c| gs(&c, 1).to_string()))
            .or_else(|| method_call(&body))
            .unwrap_or_else(|| "GET".into());
        let def_line = at.at(start(&m));
        found += 1;
        if found > MAX_WRAPPERS {
            break;
        }
        let flat = flat.get_or_insert_with(|| code.split('\n').map(|raw| if calls::jslen(raw) > 2000 { String::new() } else { flatten_templates(raw) }).collect());
        if name.is_empty() || !code.contains(name) {
            continue;
        }
        for (i, line) in flat.iter().enumerate() {
            if i as u32 + 1 == def_line || !line.contains(name) {
                continue;
            }
            let Some((lit, rest)) = helper_call_on_line(line, name) else { continue };
            let Some(n) = normalize_call_literal(&format!("{tpl}{lit}")) else { continue };
            let (Some(p), None) = (n.path, n.host) else { continue };
            let verb = if method_idx.is_some() { VERB_IN_REST.captures(rest).map(|c| gs(&c, 1).to_string()) } else { None };
            out.push(Call { path: p, method: verb.unwrap_or_else(|| def_method.clone()).to_uppercase(), line: i as u32 + 1 });
        }
    }
    out
}

// ---------------------------------------------------------------- URL-building methods

lazy_re!(URL_BUILDER, r#"^[ \t]*(?:(?:private|protected|public|static|readonly)\s+)*([A-Za-z_$][\w$]*)\s*\(([^)\n]{0,300})\)\s*(?::\s*string\s*)?\{\s*return\s+`([^`\n]{0,500})`\s*;?\s*\}"#, "m");
lazy_re!(URL_BUILDER_CHAIN, r#"^[ \t]*(?:(?:private|protected|public|static|readonly)\s+)*([A-Za-z_$][\w$]*)\s*\(([^)\n]{0,300})\)\s*(?::\s*string\s*)?\{\s*return\s+this\.([A-Za-z_$][\w$]*)\s*\("#, "m");
lazy_re!(BUILDER_SKIP, r#"^(get|post|put|patch|delete|request|fetch|constructor)$"#, "i");
lazy_re!(SLASH_LETTER, r#"/[A-Za-z]"#);
lazy_re!(THIS_CALL, r#"this\.([A-Za-z_$][\w$]*)\s*\("#);
lazy_re!(INTERP_EXPR, r#"\$\{([^}]*)\}"#);

fn param_names(s: &str) -> Vec<String> {
    s.split(',').filter_map(|p| LEAD_IDENT.captures(trim(p)).map(|c| gs(&c, 1).to_string())).collect()
}

fn uses_param(expr: &str, p: &str) -> bool {
    let b = expr.as_bytes();
    let mut from = 0;
    while let Some(off) = expr.get(from..).and_then(|s| s.find(p)) {
        let i = from + off;
        from = i + 1;
        let before = if i == 0 { 0 } else { b[i - 1] };
        let after = b.get(i + p.len()).copied().unwrap_or(0);
        if !(is_ident(before) || before == b'.') && !is_ident(after) {
            return true;
        }
    }
    false
}

fn args_at(code: &str, open: usize) -> Option<(Vec<String>, usize)> {
    call_args(code, open + 1, 800).map(|(a, e)| (a.iter().map(|x| trim(x).to_string()).collect(), e))
}

fn fill_template(tpl: &str, pnames: &[String], args: &[String], other: &dyn Fn(&str) -> String) -> String {
    INTERP_EXPR
        .replace_all(tpl, |c: &regex::Captures| {
            let expr = gs(c, 1);
            let Some(i) = pnames.iter().position(|p| uses_param(expr, p)) else { return "${x}".to_string() };
            let Some(a) = args.get(i) else { return String::new() };
            match quoted(a) {
                Some((_, body)) => body.to_string(),
                None => other(a),
            }
        })
        .into_owned()
}

fn url_builder_calls(code: &str, at: &Lines) -> (Vec<Call>, HashSet<u32>) {
    let mut builders: HashMap<String, (Vec<String>, String)> = HashMap::new();
    let mut bodies = HashSet::new();
    let mark = |from: usize, to: usize, bodies: &mut HashSet<u32>| {
        for l in at.at(from)..=at.at(to) {
            bodies.insert(l);
        }
    };
    for m in URL_BUILDER.captures_iter(code) {
        if BUILDER_SKIP.is_match(gs(&m, 1)) {
            continue;
        }
        let pn = param_names(gs(&m, 2));
        if !pn.is_empty() && SLASH_LETTER.is_match(gs(&m, 3)) {
            builders.insert(gs(&m, 1).into(), (pn, gs(&m, 3).into()));
            mark(start(&m), end(&m).saturating_sub(1), &mut bodies);
        }
    }
    if !builders.is_empty() {
        for m in URL_BUILDER_CHAIN.captures_iter(code) {
            let Some(inner) = builders.get(gs(&m, 3)).cloned() else { continue };
            if builders.contains_key(gs(&m, 1)) {
                continue;
            }
            let Some((args, e)) = args_at(code, end(&m) - 1) else { continue };
            let tpl = fill_template(&inner.1, &inner.0, &args, &|a| format!("${{{a}}}"));
            builders.insert(gs(&m, 1).into(), (param_names(gs(&m, 2)), tpl));
            mark(start(&m), e, &mut bodies);
        }
    }
    let mut out = Vec::new();
    if builders.is_empty() {
        return (out, bodies);
    }
    for c in find_lb(&THIS_CALL, code, |i| !is_ident(prev(code, i))) {
        let Some(b) = builders.get(gs(&c, 1)) else { continue };
        let line = at.at(start(&c));
        if bodies.contains(&line) {
            continue;
        }
        let Some((args, _)) = args_at(code, end(&c) - 1) else { continue };
        let filled = flatten_templates(&format!("`{}`", fill_template(&b.1, &b.0, &args, &|_| "${x}".to_string())));
        let inner = slice(&filled, 1, filled.len().saturating_sub(1));
        let Some(n) = normalize_call_literal(inner) else { continue };
        let (Some(p), None) = (n.path, n.host) else { continue };
        let before = slice(code, start(&c).saturating_sub(600), start(&c));
        let parts: Vec<&str> = before.split('\n').collect();
        let head = parts[parts.len() - 1];
        let prevl = if parts.len() > 1 { parts[parts.len() - 2] } else { "" };
        let verb = calls::wrapped_call(head).or_else(|| if head.trim().is_empty() { calls::wrapped_call(prevl) } else { None });
        let Some(verb) = verb else { continue };
        out.push(Call { path: p, method: verb.to_uppercase(), line });
    }
    (out, bodies)
}

// ---------------------------------------------------------------- NestJS

lazy_re!(NEST_CTRL, r#"@Controller\s*\(\s*(?:["'`]([^"'`$]*)["'`]|\{[^{}]{0,300}?\bpath\s*:\s*["'`]([^"'`$]*)["'`][^{}]{0,300}\})?\s*\)"#);
lazy_re!(NEST_VERB, r#"@(Get|Post|Put|Patch|Delete|All|Options|Head)\s*\(\s*(?:["'`]([^"'`$]*)["'`]\s*)?\)"#);
lazy_re!(NEST_HANDLER, r#"^[ \t]*(?:(?:public|private|protected|static|async|readonly)\s+)*([A-Za-z_$][\w$]*)\s*\("#, "m");

fn nest_routes(code: &str, at: &Lines) -> Vec<Rt> {
    let ctrls: Vec<(usize, String)> = NEST_CTRL.captures_iter(code).map(|m| (start(&m), g(&m, 1).or(g(&m, 2)).unwrap_or("").to_string())).collect();
    if ctrls.is_empty() {
        return vec![];
    }
    let clean = |s: &str| s.trim_matches('/').to_string();
    let mut out = Vec::new();
    for m in NEST_VERB.captures_iter(code) {
        let idx = start(&m);
        let Some(ctrl) = ctrls.iter().rev().find(|c| c.0 < idx) else { continue };
        let parts: Vec<String> = [clean(&ctrl.1), clean(gs(&m, 2))].into_iter().filter(|s| !s.is_empty()).collect();
        let p = format!("/{}", parts.join("/"));
        let after = slice(code, end(&m), end(&m) + 2000);
        let handler = NEST_HANDLER.captures(after).map(|c| gs(&c, 1).to_string());
        let v = gs(&m, 1);
        out.push(Rt { method: if v == "All" { "ANY".into() } else { v.to_uppercase() }, path: p, line: at.at(idx), framework: Some("nest".into()), handler, ..Default::default() });
    }
    out
}
