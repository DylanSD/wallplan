//! Python: imports, top-level definitions, Flask / FastAPI / Django routes, blueprint and router prefixes,
//! include / include_router / register_blueprint mounts. Port of Floorplan's extractPy.

use crate::calls::{extract_calls, lazy_re};
use crate::tables::keyed_route_table;
use crate::util::*;
use crate::{Imp, Out, Rt, Sym};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

lazy_re!(IMPORT, r#"^[ \t]*import[ \t]+([\w., \t]+)$"#, "m");
lazy_re!(FROM, r#"^[ \t]*from[ \t]+([\w.]*)[ \t]+import\b([ \t]+)"#, "m");
lazy_re!(AS_SPLIT, r#"\s+as\s+"#);
lazy_re!(DEF, r#"^(?:async[ \t]+)?def[ \t]+([A-Za-z]\w*)"#, "m");
lazy_re!(CLASS, r#"^class[ \t]+([A-Za-z]\w*)"#, "m");
lazy_re!(ROUTER, r#"^[ \t]*([A-Za-z_]\w*)\s*=\s*(?:\w+\.)?(Blueprint|APIRouter|Router)\(([^)]{0,2000})\)"#, "m");
lazy_re!(PREFIX, r#"(?:url_)?prefix\s*=\s*["']([^"']*)["']"#);
lazy_re!(DECO, r#"^[ \t]*@([A-Za-z_]\w*)\.(route|get|post|put|patch|delete|api_route|websocket)\(\s*[rf]?["']([^"']*)["']([^\n]*)"#, "m");
lazy_re!(DECO_END, r#"\n\s*(?:@|def |async def )"#);
lazy_re!(METHODS, r#"methods\s*=\s*[\[(]([^\])]*)[\])]"#);
lazy_re!(QUOTED_WORD, r#"["'](\w+)["']"#);
lazy_re!(DJANGO, r#"\b(?:re_)?path\(\s*r?["']([^"']*)["']\s*,"#);
lazy_re!(INCLUDE_AHEAD, r#"^\s*include\("#);
lazy_re!(DJANGO_INCLUDE, r#"\b(?:re_)?path\(\s*r?["']([^"']*)["']\s*,\s*include\(\s*\(?\s*["']([\w.]+)["']"#);
lazy_re!(MOUNT, r#"\b(register_blueprint|include_router|mount)\(\s*([A-Za-z_][\w.]*)"#);
lazy_re!(DEPS, r#"dependencies\s*=\s*\[([\s\S]*?)\]"#);
lazy_re!(DEPENDS, r#"\b(?:Depends|Security)\(\s*([\w.]+)"#);
lazy_re!(ROUTE_LINE, r#"^[ \t]*@\w+\.(route|get|post|put|patch|delete)\("#);

fn django_path(p: &str) -> String {
    let p = p.strip_prefix('^').unwrap_or(p);
    p.strip_suffix('$').unwrap_or(p).to_string()
}

pub fn py_level(spec: &str) -> Option<u32> {
    let n = spec.bytes().take_while(|&b| b == b'.').count();
    if n > 0 {
        Some(n as u32)
    } else {
        None
    }
}

pub fn extract_py(src: &str) -> Out {
    let code = strip_hash(src);
    let code = code.as_str();
    let at = Lines::new(code);
    let mut imports = Vec::new();
    for m in IMPORT.captures_iter(code) {
        for part in gs(&m, 1).split(',') {
            let p = trim(part);
            let mut it = AS_SPLIT.split(p);
            let module = it.next().unwrap_or("");
            let alias = it.next();
            if !module.is_empty() {
                let mut i = Imp::new(trim(module), at.at(start(&m))).stmt();
                if let Some(a) = alias {
                    i.x.insert("alias".into(), trim(a).into());
                }
                imports.push(i);
            }
        }
    }
    let mut next_paren = Forward::new(code, b')');
    let mut from_end = 0usize;
    let cb = code.as_bytes();
    for h in FROM.captures_iter(code) {
        if start(&h) < from_end {
            continue;
        }
        let p = end(&h);
        let close = if p < cb.len() && cb[p] == b'(' { next_paren.next(p) } else { None };
        let what: String = if let Some(c) = close {
            from_end = c + 1;
            slice(code, p, c + 1).to_string()
        } else if p < cb.len() && cb[p] != b'\n' {
            let e = memchr(cb, b'\n', p).unwrap_or(cb.len());
            slice(code, p, e).to_string()
        } else if gs(&h, 2).len() > 1 {
            gs(&h, 2)[gs(&h, 2).len() - 1..].to_string()
        } else {
            continue;
        };
        let mut names = Vec::new();
        let mut aliases = Map::new();
        let cleaned: String = what.chars().map(|c| if matches!(c, '(' | ')' | '\\') { ' ' } else { c }).collect();
        for part in cleaned.split(',') {
            let mut it = AS_SPLIT.split(trim(part));
            let orig = it.next().unwrap_or("");
            let alias = it.next();
            if !orig.is_empty() && orig != "*" {
                names.push(trim(orig).to_string());
                if let Some(a) = alias {
                    aliases.insert(trim(a).to_string(), trim(orig).into());
                }
            }
        }
        let spec = gs(&h, 1);
        let mut i = Imp::new(spec, at.at(start(&h))).stmt().with("aliases", Value::Object(aliases)).with("from", true);
        i.names = names;
        i.level = py_level(spec);
        imports.push(i);
    }

    let mut symbols: Vec<Sym> = DEF.captures_iter(code).map(|m| Sym::new(gs(&m, 1), "function", at.at(start(&m)))).collect();
    symbols.extend(CLASS.captures_iter(code).map(|m| Sym::new(gs(&m, 1), "class", at.at(start(&m)))));
    symbols.sort_by_key(|s| s.line);

    let mut routes = Vec::new();
    let mut routers = Map::new();
    for m in ROUTER.captures_iter(code) {
        let prefix = PREFIX.captures(gs(&m, 3)).map(|c| gs(&c, 1).to_string()).unwrap_or_default();
        routers.insert(gs(&m, 1).to_string(), prefix.into());
    }
    for m in DECO.captures_iter(code) {
        let kind = gs(&m, 2);
        let mut methods = vec![kind.to_uppercase()];
        if kind == "route" || kind == "api_route" {
            let from = end(&m) - gs(&m, 4).len();
            let rest = slice(code, from, end(&m) + 400);
            let rest = DECO_END.split(rest).next().unwrap_or("");
            methods = match METHODS.captures(rest) {
                Some(ms) => QUOTED_WORD.captures_iter(gs(&ms, 1)).map(|x| gs(&x, 1).to_uppercase()).collect(),
                None => vec!["GET".into()],
            };
        }
        for method in methods {
            routes.push(Rt { method, path: gs(&m, 3).into(), var: Some(gs(&m, 1).into()), line: at.at(start(&m)), ..Default::default() });
        }
    }
    routes.extend(keyed_route_table(code, &at));
    for m in DJANGO.captures_iter(code) {
        if INCLUDE_AHEAD.is_match(&code[end(&m)..]) {
            continue;
        }
        routes.push(Rt { method: "ANY".into(), path: format!("/{}", django_path(gs(&m, 1))), line: at.at(start(&m)), framework: Some("django".into()), ..Default::default() });
    }

    let mut mounts = Vec::new();
    for m in DJANGO_INCLUDE.captures_iter(code) {
        let line = at.at(start(&m));
        imports.push(Imp::new(gs(&m, 2), line));
        mounts.push(json!({ "spec": gs(&m, 2), "prefix": django_path(gs(&m, 1)), "line": line }));
    }
    for m in MOUNT.captures_iter(code) {
        let (mut depth, mut j) = (1i32, end(&m));
        while j < cb.len() && depth > 0 && j - start(&m) < 2000 {
            if cb[j] == b'(' {
                depth += 1;
            } else if cb[j] == b')' {
                depth -= 1;
            }
            j += 1;
        }
        let args = slice(code, end(&m), j.saturating_sub(1));
        let mw: Vec<String> = if gs(&m, 1) == "include_router" {
            DEPS.captures(args).map(|d| DEPENDS.captures_iter(gs(&d, 1)).map(|x| last_dot(gs(&x, 1)).to_string()).collect()).unwrap_or_default()
        } else {
            vec![]
        };
        let prefix = PREFIX.captures(args).map(|c| gs(&c, 1).to_string()).unwrap_or_default();
        let mut o = Map::new();
        o.insert("var".into(), gs(&m, 2).into());
        o.insert("prefix".into(), prefix.into());
        o.insert("line".into(), at.at(start(&m)).into());
        if !mw.is_empty() {
            o.insert("mw".into(), json!(mw));
        }
        mounts.push(Value::Object(o));
    }

    let skip = |l: &str| ROUTE_LINE.is_match(l);
    let (calls, hosts) = extract_calls(code, &at, Some(&skip));
    let mut extra = Map::new();
    extra.insert("mounts".into(), Value::Array(mounts));
    extra.insert("routers".into(), Value::Object(routers));
    Out { imports, symbols, routes, calls, hosts, extra, ..Default::default() }
}
