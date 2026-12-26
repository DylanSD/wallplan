//! Go: imports, exported functions and types, net/http, Gin, Echo and chi routes. Port of Floorplan's extractGo.

use crate::calls::{extract_calls, lazy_re};
use crate::util::*;
use crate::{Imp, Out, Rt, Sym};
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

lazy_re!(IMPORT, r#"^import\s+(?:[\w.]+\s+)?"([^"]+)""#, "m");
lazy_re!(BLOCK, r#"^import\s*\("#, "m");
lazy_re!(QUOTED, r#""([^"]+)""#);
lazy_re!(FUNC, r#"^func\s+(?:\([^)\n]{0,300}\)\s*)?([A-Z]\w*)"#, "m");
lazy_re!(TYPE, r#"^type\s+([A-Z]\w*)\s+(struct|interface)?"#, "m");
lazy_re!(ROUTE, r#"\.(HandleFunc|Handle|GET|POST|PUT|PATCH|DELETE|Get|Post|Put|Patch|Delete)\(\s*"(/[^"]*)""#);
lazy_re!(VERB_PREFIX, r#"^(GET|POST|PUT|PATCH|DELETE)\s+"#);
lazy_re!(SKIP, r#"\.(HandleFunc|Handle|GET|POST)\("#);

pub fn extract_go(src: &str) -> Out {
    let code = strip_cstyle(src);
    let code = code.as_str();
    let at = Lines::new(code);
    let mut imports: Vec<Imp> = IMPORT.captures_iter(code).map(|m| Imp::new(gs(&m, 1), at.at(start(&m))).stmt()).collect();
    let mut next_paren = Forward::new(code, b')');
    let mut block_end = 0;
    for b in BLOCK.find_iter(code) {
        if b.start() < block_end {
            continue;
        }
        let Some(close) = next_paren.next(b.end()) else { break };
        block_end = close + 1;
        for m in QUOTED.captures_iter(&code[b.end()..close]) {
            imports.push(Imp::new(gs(&m, 1), at.at(b.start())).stmt());
        }
    }
    let mut symbols: Vec<Sym> = FUNC.captures_iter(code).map(|m| Sym::new(gs(&m, 1), "function", at.at(start(&m)))).collect();
    symbols.extend(TYPE.captures_iter(code).map(|m| Sym::new(gs(&m, 1), g(&m, 2).unwrap_or("type"), at.at(start(&m)))));
    let mut routes = Vec::new();
    for m in ROUTE.captures_iter(code) {
        let v = gs(&m, 1);
        let method = if v.to_ascii_lowercase().starts_with("handle") { "ANY".to_string() } else { v.to_uppercase() };
        let p = VERB_PREFIX.replace(gs(&m, 2), "").into_owned();
        routes.push(Rt { method, path: p, line: at.at(start(&m)), ..Default::default() });
    }
    let skip = |l: &str| SKIP.is_match(l);
    let (calls, hosts) = extract_calls(code, &at, Some(&skip));
    let mut extra = Map::new();
    extra.insert("mounts".into(), Value::Array(vec![]));
    Out { imports, symbols, routes, calls, hosts, extra, ..Default::default() }
}
