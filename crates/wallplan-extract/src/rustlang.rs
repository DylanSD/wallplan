//! Rust: `mod` and `use`, public items, Actix / Rocket attribute routes and Axum `.route("/x", get(…))`.
//! Port of Floorplan's extractRust.

use crate::calls::{extract_calls, lazy_re};
use crate::util::*;
use crate::{Imp, Out, Rt, Sym};
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

lazy_re!(MOD, r#"^[ \t]*(?:pub(?:\([^)\n]{0,60}\))?\s+)?mod\s+(\w+)\s*;"#, "m");
lazy_re!(USE, r#"^[ \t]*(?:pub(?:\([^)\n]{0,60}\))?\s+)?use\s+([\w:]+)"#, "m");
lazy_re!(PUB, r#"^[ \t]*pub\s+(?:async\s+)?(fn|struct|enum|trait|type|const|static)\s+(\w+)"#, "m");
lazy_re!(ATTR_ROUTE, r#"#\[(get|post|put|patch|delete)\(\s*"([^"]+)""#);
lazy_re!(AXUM_ROUTE, r#"\.route\(\s*"([^"]+)"\s*,\s*(get|post|put|patch|delete)"#);

pub fn extract_rust(src: &str) -> Out {
    let code = strip_cstyle(src);
    let code = code.as_str();
    let at = Lines::new(code);
    let mut imports: Vec<Imp> = MOD.captures_iter(code).map(|m| Imp::new(gs(&m, 1), at.at(start(&m))).stmt().with("kind", "mod")).collect();
    imports.extend(USE.captures_iter(code).map(|m| Imp::new(gs(&m, 1), at.at(start(&m))).stmt().with("kind", "use")));
    let symbols: Vec<Sym> = PUB
        .captures_iter(code)
        .map(|m| Sym::new(gs(&m, 2), if gs(&m, 1) == "fn" { "function" } else { gs(&m, 1) }, at.at(start(&m))))
        .collect();
    let mut routes: Vec<Rt> = ATTR_ROUTE
        .captures_iter(code)
        .map(|m| Rt { method: gs(&m, 1).to_uppercase(), path: gs(&m, 2).into(), line: at.at(start(&m)), ..Default::default() })
        .collect();
    routes.extend(
        AXUM_ROUTE.captures_iter(code).map(|m| Rt { method: gs(&m, 2).to_uppercase(), path: gs(&m, 1).into(), line: at.at(start(&m)), ..Default::default() }),
    );
    let (calls, hosts) = extract_calls(code, &at, None);
    let mut extra = Map::new();
    extra.insert("mounts".into(), Value::Array(vec![]));
    Out { imports, symbols, routes, calls, hosts, extra, ..Default::default() }
}
