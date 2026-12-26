//! Python (Flask, FastAPI, Starlette): who may call each endpoint, and the dependencies build judges repo-wide.

use crate::guards::*;
use crate::re::{self, Re};
use crate::util::{obj, LineIndex};
use crate::{Finding, FileRef};
use serde_json::json;
use std::collections::{BTreeSet, HashMap, HashSet};
use wallplan_core::model::Route;

re!(LEADING_WS, r"^\s*");
re!(CLOSER_LINE, r"^\s*[)\]]");
fn indent(l: &str) -> usize {
    LEADING_WS.exec(l).map(|m| m.end()).unwrap_or(0)
}

/// A Python def's body: every line after it that's more indented, up to 120 lines.
pub fn block_after(lines: &[&str], def_idx: usize) -> String {
    let ind = indent(lines[def_idx]);
    let mut end = def_idx + 1;
    while end < lines.len() && end < def_idx + 120 && (lines[end].trim().is_empty() || indent(lines[end]) > ind || CLOSER_LINE.test(lines[end])) {
        end += 1;
    }
    lines[def_idx..end].join("\n")
}

re!(PY_DENIED, r"\b40[13]\b|HTTP_40[13]_\w+|Unauthorized|Forbidden");
re!(STMT_RR, r"^[ \t]*(?:return|raise)\b", "m");
re!(STMT_R, r"^[ \t]*(?:raise)\b", "m");
/// Does a body send the caller away: a return/raise whose statement carries a 401 or 403?
pub fn py_rejects_caller(body: &str, raise_only: bool) -> bool {
    let re = if raise_only { &*STMT_R } else { &*STMT_RR };
    let b = body.as_bytes();
    for m in re.all(body) {
        let mut depth = 0i32;
        let mut i = m.end();
        while i < b.len() && !(b[i] == b'\n' && depth <= 0) {
            match b[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                _ => {}
            }
            i += 1;
        }
        if PY_DENIED.test(&body[m.idx()..i]) {
            return true;
        }
    }
    false
}

/// The top-level items of the Python list that opens at text[open].
pub fn py_list_items(text: &str, open: usize) -> Vec<String> {
    let b = text.as_bytes();
    let mut items = Vec::new();
    let mut depth = 0i32;
    let mut start = open + 1;
    let mut i = open;
    while i < b.len() && i - open < 3000 {
        match b[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    items.push(re::sl(text, start, i).to_string());
                    break;
                }
            }
            b',' if depth == 1 => {
                items.push(re::sl(text, start, i).to_string());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    items.into_iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

re!(pub PY_DEPENDS, r"^(?:[\w.]+\.)?(?:Depends|Security)\(\s*([\w.]+)");
re!(DEPENDS_ANY, r"\b(?:Depends|Security)\(\s*([\w.]+)");
re!(DEPENDENCIES_EQ, r"\bdependencies\s*=\s*");
re!(DOTTED_NAME, r"^[A-Za-z_][\w.]*$");
re!(LIST_NAME, r"^[A-Za-z_][\w.]*(?![\w.(])");
re!(SIG_DEFAULT, r"=\s*([A-Za-z_][\w.]*)(?=\s*(?:[,)]|$))", "m");
re!(CONSTS, r"^(None|True|False)$");

fn short(n: &str) -> &str {
    n.rsplit('.').next().unwrap_or(n)
}

/// What a FastAPI route or router names as its dependencies: `fn:`, `dep:` and `list:` refs.
pub fn py_dep_refs(text: &str, sig: &str) -> Vec<String> {
    let mut refs: Vec<String> = Vec::new();
    let mut add = |r: String| {
        if !refs.contains(&r) {
            refs.push(r);
        }
    };
    for m in DEPENDS_ANY.all(text) {
        add(format!("fn:{}", short(m.at(1))));
    }
    for m in DEPENDENCIES_EQ.all(text) {
        let at = m.end();
        if text.as_bytes().get(at) == Some(&b'[') {
            for item in py_list_items(text, at) {
                if DOTTED_NAME.test(&item) {
                    add(format!("dep:{}", short(&item)));
                }
            }
        } else if let Some(n) = LIST_NAME.exec(re::sl(text, at, at + 200)) {
            add(format!("list:{}", short(n.whole())));
        }
    }
    for m in SIG_DEFAULT.all(sig) {
        if !CONSTS.test(m.at(1)) {
            add(format!("dep:{}", short(m.at(1))));
        }
    }
    refs
}

/// The inside of the Python bracket that opens at src[start], with comments and string insides blanked; "" when
/// it doesn't close.
pub fn py_enclosed(src: &str, start: usize) -> String {
    let b = src.as_bytes();
    let pair = |c: u8| match c {
        b'(' => Some(b')'),
        b'[' => Some(b']'),
        b'{' => Some(b'}'),
        _ => None,
    };
    let Some(first) = b.get(start).copied().and_then(pair) else { return String::new() };
    let mut stack = vec![first];
    let mut quote: &[u8] = b"";
    let mut comment = false;
    let mut out: Vec<u8> = Vec::new();
    let mut i = start + 1;
    while i < b.len() && i - start < 20000 {
        let c = b[i];
        if comment {
            if c == b'\n' {
                comment = false;
                out.push(c);
            } else {
                out.push(b' ');
            }
            i += 1;
            continue;
        }
        if !quote.is_empty() {
            if c == b'\\' {
                out.extend_from_slice(b"  ");
                i += 2;
                continue;
            }
            if b[i..].starts_with(quote) {
                out.extend_from_slice(quote);
                i += quote.len();
                quote = b"";
                continue;
            }
            out.push(if c == b'\n' { b'\n' } else { b' ' });
            i += 1;
            continue;
        }
        if c == b'#' {
            comment = true;
            out.push(b' ');
            i += 1;
            continue;
        }
        if c == b'"' || c == b'\'' {
            let triple: &[u8] = if c == b'"' { b"\"\"\"" } else { b"'''" };
            quote = if b[i..].starts_with(triple) { triple } else if c == b'"' { b"\"" } else { b"'" };
            out.extend_from_slice(quote);
            i += quote.len();
            continue;
        }
        if let Some(p) = pair(c) {
            stack.push(p);
        } else if c == b')' || c == b']' || c == b'}' {
            if Some(c) != stack.pop() {
                return String::new();
            }
            if stack.is_empty() {
                return String::from_utf8_lossy(&out).into_owned();
            }
        }
        out.push(c);
        i += 1;
    }
    String::new()
}

re!(BEFORE_REQUEST, r"^@(\w+)\.before_(?:app_)?request\s*\n(?:@.*\n)*\s*def\s+(\w+)", "m");
re!(BEFORE_REQUEST_CHECK, r"\b40[13]\b|Unauthorized|Forbidden|verify_jwt_in_request|login_required|is_authenticated|current_user");
re!(HTTP_MIDDLEWARE, r#"^@\w+\.middleware\(\s*["']http["']\s*\)\s*\n(?:@.*\n)*\s*(?:async\s+)?def\s+(\w+)"#, "m");
re!(API_ROUTER, r"^[ \t]*(\w+)\s*=\s*(?:\w+\.)?APIRouter\s*\(", "m");
re!(HAS_DEPENDENCIES, r"\bdependencies\s*=");
re!(SIG_END, r"\)\s*(->[^:]*)?:\s*$", "m");
re!(TYPES_IN, r"\b\w+\s*:\s*(?:[\w.]*Annotated\[\s*)?([A-Za-z_][\w.]*)");
re!(USES_DEPENDS, r"\b(?:Depends|Security)\(|\bHTTPException\b");
re!(ALIAS, r"^(?:type\s+)?(\w+)\s*(?::[^=\n]*)?=\s*(?:[\w.]+\.)?Annotated\[", "m");
re!(TOP_DEF_OR_CLASS, r"^(?:async\s+)?def\s+(\w+)\s*\(|^class\s+(\w+)\b", "m");
re!(DECORATOR_LINE, r"^\s*@");
re!(CALL_METHOD, r"^\s+(?:async\s+)?def\s+__call__\s*\(", "m");
re!(MODULE_NAME, r"^(\w+)\s*(?::[^=\n]*)?=(?!=)\s*(?:([\w.]+)\s*\(|(\[))", "m");
re!(FRAMEWORK_CALLEE, r"^(Annotated|APIRouter|FastAPI|Blueprint|Flask)$");
re!(TOP_DEF, r"^(?:async\s+)?def\s+(\w+)\s*\(", "m");
re!(REQUEST_VALIDATOR, r"\bRequestValidator\s*\(");
re!(VALIDATE_CALL, r"\.validate\s*\(");
re!(RAISE_40X, r"raise\s+HTTPException\s*\(\s*status_code\s*=\s*40[13]\b");
re!(PLAIN_DEF, r"^def\s+(\w+)\s*\(", "m");
re!(DECORATORISH, r"wraps|decorat|def\s+\w+\(\s*\*args|return\s+\w+\s*$", "m");
re!(APPLIED, r"^\s*@([\w.]+)", "m");
re!(DECO, r"^\s*@([\w.]+)");
re!(DEF_LINE, r"^\s*(async\s+)?def\s");
re!(ROUTE_DECOS, r"^(route|get|post|put|patch|delete)$");
re!(ROUTE_DECOS_ALL, r"^(route|get|post|put|patch|delete|api_route|websocket)$");
re!(DEP, r"Depends\(\s*([\w.]+)|Security\(\s*([\w.]+)");
re!(CALLS, r"\b(?:await\s+)?([A-Za-z_]\w*)\s*\(");
re!(DEF_NAME, r"def\s+(\w+)");
re!(HEADER_PARAM, r"\b([A-Za-z_]\w*(?:token|key|signature)\w*)\s*:\s*[^,\n]*=\s*Header\s*\(");

/// A Header parameter counts only when the handler checks it and rejects a bad value with 401/403.
fn py_validated_header(sig: &str, body: &str) -> bool {
    let names: Vec<String> = HEADER_PARAM.all(sig).iter().map(|m| m.at(1).to_string()).collect();
    if names.is_empty() || !RAISE_40X.test(body) {
        return false;
    }
    names.iter().any(|n| Re::new(&format!(r"\bif\s+(?:not\s+)?{}\b", re::escape(n)), "").test(body))
}

fn sig_before(text: &str) -> String {
    match SIG_END.exec(text) {
        Some(m) => text[..m.idx()].to_string(),
        None => text.to_string(),
    }
}

fn deps_in(text: &str) -> Vec<String> {
    DEPENDS_ANY.all(text).iter().map(|m| short(m.at(1)).to_string()).collect()
}
fn types_in(sig: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in TYPES_IN.all(sig) {
        let t = short(m.at(1)).to_string();
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

fn uniq(v: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    v.into_iter().filter(|x| seen.insert(x.clone())).collect()
}

pub fn py_routes(src: &str, _f: &FileRef, routes: &[Route], out: &mut Vec<Finding>) {
    let lines: Vec<&str> = src.split('\n').collect();
    let at = LineIndex::new(src);
    let line_at = |i: usize| at.at(i) as usize - 1;
    let mut guarded_vars: HashMap<String, String> = HashMap::new();
    for m in BEFORE_REQUEST.all(src) {
        let def_idx = line_at(m.end());
        let body = block_after(&lines, def_idx);
        if !BEFORE_REQUEST_CHECK.test(&body) {
            continue;
        }
        guarded_vars.insert(m.at(1).to_string(), m.at(2).to_string());
        if m.at(1) == "app" {
            out.push(obj(vec![("k", json!("global-guard")), ("framework", json!("flask")), ("name", json!(m.at(2))), ("line", json!(def_idx + 1))]));
        }
    }
    for m in HTTP_MIDDLEWARE.all(src) {
        let def_idx = line_at(m.end());
        if py_rejects_caller(&block_after(&lines, def_idx), false) {
            out.push(obj(vec![("k", json!("global-guard")), ("framework", json!("fastapi")), ("name", json!(m.at(1))), ("line", json!(def_idx + 1))]));
        }
    }
    let mut router_refs: HashMap<String, Vec<String>> = HashMap::new();
    for m in API_ROUTER.all(src) {
        let args = py_enclosed(src, m.end() - 1);
        if !HAS_DEPENDENCIES.test(&args) {
            continue;
        }
        let refs = py_dep_refs(&args, "");
        let named = refs.iter().find(|r| r.starts_with("fn:") && is_guard_dep(&r[3..]));
        if let Some(n) = named {
            guarded_vars.insert(m.at(1).to_string(), n[3..].to_string());
        } else if !refs.is_empty() {
            router_refs.insert(m.at(1).to_string(), refs);
        }
    }
    let sig_at = |idx: usize| sig_before(&lines[idx..(idx + 15).min(lines.len())].join("\n"));
    if USES_DEPENDS.test(src) {
        for m in ALIAS.all(src) {
            let b = src.as_bytes();
            let mut depth = 1;
            let mut j = m.end();
            while j < b.len() && depth > 0 && j - m.idx() < 800 {
                if b[j] == b'[' {
                    depth += 1;
                } else if b[j] == b']' {
                    depth -= 1;
                }
                j += 1;
            }
            if let Some(fname) = deps_in(re::sl(src, m.idx(), j)).into_iter().next() {
                out.push(obj(vec![("k", json!("py-alias")), ("name", json!(m.at(1))), ("fn", json!(fname)), ("line", json!(line_at(m.idx()) + 1))]));
            }
        }
        for m in TOP_DEF_OR_CLASS.all(src) {
            let idx = line_at(m.idx());
            if idx > 0 && DECORATOR_LINE.test(lines[idx - 1]) {
                continue;
            }
            let body = block_after(&lines, idx);
            let is_class = m.get(2).is_some();
            if is_class && !CALL_METHOD.test(&body) {
                continue;
            }
            let sig = if is_class { String::new() } else { sig_at(idx) };
            let deps = uniq(deps_in(&body));
            let types = types_in(&sig);
            let rejects = py_rejects_caller(&body, true);
            if !deps.is_empty() || !types.is_empty() || rejects {
                let name = m.get(1).or(m.get(2)).unwrap_or("");
                let mut rec = obj(vec![("k", json!("py-dep-fn")), ("name", json!(name))]);
                if !deps.is_empty() {
                    rec.insert("deps".into(), json!(deps));
                }
                if !types.is_empty() {
                    rec.insert("types".into(), json!(types));
                }
                if rejects {
                    rec.insert("rejects".into(), json!(true));
                }
                out.push(rec);
            }
        }
        for m in MODULE_NAME.all(src) {
            let callee = m.get(2).map(short);
            if callee == Some("Depends") || callee == Some("Security") {
                if let Some(fname) = deps_in(re::sl(src, m.idx(), m.end() + 200)).into_iter().next() {
                    out.push(obj(vec![("k", json!("py-dep-var")), ("name", json!(m.at(1))), ("depends", json!(fname))]));
                }
            } else if let Some(c) = callee.filter(|c| !FRAMEWORK_CALLEE.test(c)) {
                out.push(obj(vec![("k", json!("py-dep-var")), ("name", json!(m.at(1))), ("call", json!(c))]));
            } else if m.get(3).is_some() {
                let list: Vec<String> = py_list_items(src, m.end() - 1)
                    .iter()
                    .filter_map(|item| {
                        if let Some(d) = PY_DEPENDS.exec(item) {
                            Some(format!("fn:{}", short(d.at(1))))
                        } else if DOTTED_NAME.test(item) {
                            Some(format!("dep:{}", short(item)))
                        } else {
                            None
                        }
                    })
                    .collect();
                if !list.is_empty() {
                    out.push(obj(vec![("k", json!("py-dep-var")), ("name", json!(m.at(1))), ("list", json!(list))]));
                }
            }
        }
    }
    for m in TOP_DEF.all(src) {
        let idx = line_at(m.idx());
        let body = block_after(&lines, idx);
        if REQUEST_VALIDATOR.test(&body) && VALIDATE_CALL.test(&body) && RAISE_40X.test(&body) {
            out.push(obj(vec![("k", json!("py-verified-helper")), ("name", json!(m.at(1))), ("line", json!(idx + 1))]));
        }
    }
    // decorators defined here, and wrappers that apply one
    let mut local_guards: BTreeSet<String> = BTreeSet::new();
    struct Def {
        name: String,
        line: usize,
        body: String,
    }
    let defs: Vec<Def> = PLAIN_DEF
        .all(src)
        .iter()
        .map(|m| {
            let idx = line_at(m.idx());
            Def { name: m.at(1).to_string(), line: idx + 1, body: block_after(&lines, idx) }
        })
        .collect();
    for _pass in 0..2 {
        for d in &defs {
            if local_guards.contains(&d.name) || !DECORATORISH.test(&d.body) {
                continue;
            }
            let applied: Vec<String> = APPLIED.all(&d.body).iter().map(|m| short(m.at(1)).to_string()).collect();
            let wraps = applied.iter().any(|a| is_guard_name(a) || local_guards.contains(a));
            if is_guard_name(&d.name) || wraps {
                local_guards.insert(d.name.clone());
                let mut rec = obj(vec![("k", json!("guard-def")), ("name", json!(d.name)), ("line", json!(d.line))]);
                if wraps && !is_guard_name(&d.name) {
                    rec.insert("wrapper".into(), json!(true));
                }
                out.push(rec);
            }
        }
    }

    for r in routes {
        let fw = r.framework.as_deref().unwrap_or("");
        if fw == "django" || fw == "table" {
            continue;
        }
        let i0 = (r.line as usize).saturating_sub(1);
        if i0 >= lines.len() {
            continue;
        }
        let mut above = Vec::new();
        let mut i = i0;
        while i > 0 && DECORATOR_LINE.test(lines[i - 1]) {
            if let Some(d) = DECO.exec(lines[i - 1]) {
                above.push(short(d.at(1)).to_string());
            }
            i -= 1;
        }
        let mut below = Vec::new();
        let mut def_idx: Option<usize> = None;
        let mut i = i0 + 1;
        while i < lines.len() && i < i0 + 30 {
            if DEF_LINE.test(lines[i]) {
                def_idx = Some(i);
                break;
            }
            if let Some(d) = DECO.exec(lines[i]) {
                below.push(short(d.at(1)).to_string());
            }
            i += 1;
        }
        let deco_text = lines[i0..def_idx.unwrap_or(i0 + 1)].join("\n");
        let sig = def_idx.map(|d| sig_before(&lines[d..(d + 15).min(lines.len())].join("\n"))).unwrap_or_default();
        let body = def_idx.map(|d| block_after(&lines, d)).unwrap_or_default();
        let mut rec = obj(vec![("k", json!("route")), ("line", json!(r.line)), ("method", json!(r.method))]);
        let deco = below.iter().find(|d| (is_guard_name(d) || local_guards.contains(*d)) && !ROUTE_DECOS.test(d));
        let both = format!("{deco_text}\n{sig}");
        let deps: Vec<String> = DEP.all(&both).iter().map(|m| short(m.get(1).or(m.get(2)).unwrap_or("")).to_string()).collect();
        let var = r.router.as_deref().unwrap_or("");
        if let Some(d) = deco {
            rec.insert("guard".into(), json!(d));
            rec.insert("via".into(), json!("decorator"));
        } else if let Some(g) = guarded_vars.get(var).filter(|_| r.router.is_some()) {
            rec.insert("guard".into(), json!(g));
            rec.insert("via".into(), json!("blueprint"));
        } else if let Some(d) = deps.iter().find(|d| is_guard_dep(d)) {
            rec.insert("guard".into(), json!(d));
            rec.insert("via".into(), json!("dependency"));
        } else if INLINE_CHECK.test(&body) || py_validated_header(&sig, &body) {
            rec.insert("via".into(), json!("inline"));
        } else {
            if let Some(mp) = above.iter().find(|d| is_guard_name(d) && !ROUTE_DECOS.test(d)) {
                rec.insert("misplaced".into(), json!(mp));
            }
            let other: Vec<&String> = below.iter().filter(|d| !ROUTE_DECOS_ALL.test(d)).collect();
            if !other.is_empty() {
                rec.insert("decos".into(), json!(other));
            }
            let types = types_in(&sig);
            if !types.is_empty() {
                rec.insert("types".into(), json!(types));
            }
            let mut refs = py_dep_refs(&both, &sig);
            for x in router_refs.get(var).cloned().unwrap_or_default() {
                if !refs.contains(&x) {
                    refs.push(x);
                }
            }
            if !refs.is_empty() {
                rec.insert("depRefs".into(), json!(refs));
            }
        }
        if !body.is_empty() {
            rec.insert("calls".into(), json!(uniq(CALLS.all(&body).iter().map(|m| m.at(1).to_string()).collect())));
        }
        if SIGNATURE_CHECK.test(&body) {
            rec.insert("signed".into(), json!(true));
        }
        if PUBLIC_RESPONSE.test(&body) {
            rec.insert("publicResponse".into(), json!(true));
        }
        if let Some(d) = def_idx {
            if let Some(n) = DEF_NAME.exec(lines[d]) {
                rec.insert("fn".into(), json!(n.at(1)));
            }
        }
        out.push(rec);
    }
}
