//! JavaScript / TypeScript (Express, Fastify, Hono, Koa, NestJS, Next.js, Firebase functions): who may call each
//! endpoint.

use crate::guards::*;
use crate::re::{self, Re};
use crate::util::{call_args, obj, LineIndex};
use crate::{Finding, FileRef};
use serde_json::json;
use wallplan_core::model::Route;

re!(USE_CALL_ANY, r"\.use\(");
re!(MIDDLEWARE_FILE, r"(^|\/)middleware\.(t|j)s$");
re!(NEST_GLOBAL_ANY, r"\bAPP_GUARD\b|\.useGlobalGuards\s*\(");
re!(COMMENTED, r"(^|[^:])\/\/");
re!(APP_GUARD, r"\bprovide\s*:\s*APP_GUARD\s*,\s*useClass\s*:\s*([A-Za-z_$][\w$]*)");
re!(USE_GLOBAL_GUARDS, r"(?<![\w$])[A-Za-z_$][\w$]*\.useGlobalGuards\s*\(");
re!(NEW_NAME, r"^(?:new\s+)?([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*)");
re!(NEXT_MIDDLEWARE_FILE, r"(^|\/)(src\/)?middleware\.(t|j)s$");
re!(MATCHER, r"matcher\s*:\s*([^\n]+)");
re!(MATCHER_API, r"api|\(\?!");
re!(USE_CALL, r"(?<![\w$])(\w+)\.use\(");
re!(STARTS_STRING, r#"^\s*['"`]"#);
re!(CONTROLLER, r"@Controller\s*\(");
re!(CLASS_WORD, r"\bclass\s");
re!(DECO_LINE, r"^\s*@");
re!(USE_GUARDS, r"@UseGuards\s*\(([^)]{0,500})\)");
re!(IDENTS, r"[A-Za-z_$][\w$]*");
re!(IDENTS_DOTTED, r"[A-Za-z_$][\w$.]*");
re!(ROUTE_CALL, r#"\.\w+\(\s*["'`][^"'`]*["'`]\s*,"#);
re!(HANDLER_START, r"(?:async\s*)?(?:\(\s*req\b|function\b|\breq\s*=>|\(\s*\{|\(\s*c\s*\)|\(\s*ctx\b)");

fn commented(src: &str, i: usize) -> bool {
    let before = re::sl(src, i.saturating_sub(300), i);
    let line = &before[before.rfind('\n').map(|x| x + 1).unwrap_or(0)..];
    COMMENTED.test(line)
}

struct Use {
    v: String,
    line: u32,
    name: String,
}

pub fn js_routes(src: &str, f: &FileRef, all_routes: &[Route], out: &mut Vec<Finding>) {
    let routes: Vec<&Route> = all_routes.iter().filter(|r| r.framework.as_deref() != Some("table")).collect();
    if routes.is_empty() && !USE_CALL_ANY.test(src) && !MIDDLEWARE_FILE.test(f.path) && !NEST_GLOBAL_ANY.test(src) {
        return;
    }
    let lines: Vec<&str> = src.split('\n').collect();
    let line_of = LineIndex::new(src);
    for m in APP_GUARD.all(src) {
        if !commented(src, m.idx()) && is_nest_global_guard(m.at(1)) {
            out.push(obj(vec![("k", json!("global-guard")), ("framework", json!("nest")), ("name", json!(m.at(1))), ("line", json!(line_of.at(m.idx())))]));
        }
    }
    for m in USE_GLOBAL_GUARDS.all(src) {
        if commented(src, m.idx()) {
            continue;
        }
        let names: Vec<Option<String>> = call_args(src, m.end(), 4000)
            .unwrap_or_default()
            .iter()
            .map(|a| {
                let t = JS_STRING.replace_str(a, "\"\"");
                NEW_NAME.exec(t.trim()).map(|n| n.at(1).rsplit('.').next().unwrap_or("").to_string())
            })
            .collect();
        if let Some(name) = names.into_iter().flatten().find(|n| is_nest_global_guard(n)) {
            out.push(obj(vec![("k", json!("global-guard")), ("framework", json!("nest")), ("name", json!(name)), ("line", json!(line_of.at(m.idx())))]));
        }
    }
    if NEXT_MIDDLEWARE_FILE.test(f.path) && NEXT_MIDDLEWARE_GUARD.test(src) {
        let matcher = MATCHER.exec(src).map(|m| m.at(1).to_string()).unwrap_or_default();
        if matcher.is_empty() || MATCHER_API.test(&matcher) {
            out.push(obj(vec![("k", json!("global-guard")), ("framework", json!("next")), ("line", json!(1))]));
        }
    }
    let mut uses: Vec<Use> = Vec::new();
    for m in USE_CALL.all(src) {
        if commented(src, m.idx()) {
            continue;
        }
        let Some(args) = call_args(src, m.end(), 4000) else { continue };
        if args.is_empty() || STARTS_STRING.test(&args[0]) {
            continue;
        }
        if let Some(name) = args.iter().find_map(|a| use_arg_name(a)) {
            uses.push(Use { v: m.at(1).to_string(), line: line_of.at(m.idx()), name });
        }
    }
    for u in &uses {
        if u.v == "app" || u.v == "server" {
            out.push(obj(vec![("k", json!("global-guard")), ("framework", json!("express")), ("name", json!(u.name)), ("line", json!(u.line))]));
        }
    }

    for (idx, r) in routes.iter().enumerate() {
        let mut rec = obj(vec![("k", json!("route")), ("line", json!(r.line)), ("method", json!(r.method))]);
        let fw = r.framework.as_deref().unwrap_or("");
        let rl = r.line as usize;
        let next_after = |default: usize| routes[idx + 1..].iter().find(|x| x.line > r.line).map(|x| x.line as usize).unwrap_or(default);
        let slice = |a: usize, b: usize| lines[a.min(lines.len())..b.min(lines.len()).max(a.min(lines.len()))].join("\n");
        if fw == "nest" {
            let i0 = rl.saturating_sub(1).min(lines.len().saturating_sub(1));
            let mut top = i0;
            while top > 0 && DECO_LINE.test(lines[top - 1]) {
                top -= 1;
            }
            let mut h_idx = i0 + 1;
            let h_re = r.handler.as_ref().map(|h| {
                Re::new(&format!(r"^\s*(?:(?:public|private|protected|static|async|readonly)\s+)*{}\s*\(", re::escape(h)), "")
            });
            while h_idx < lines.len() && h_idx < i0 + 30 && !h_re.as_ref().is_some_and(|h| h.test(lines[h_idx])) {
                h_idx += 1;
            }
            let method_decos = slice(top, h_idx);
            let mut c: isize = i0 as isize;
            while c >= 0 && !CONTROLLER.test(lines[c as usize]) {
                c -= 1;
            }
            let class_decos = if c >= 0 {
                let c = c as usize;
                let mut c_top = c;
                let mut c_end = c;
                while c_top > 0 && DECO_LINE.test(lines[c_top - 1]) {
                    c_top -= 1;
                }
                while c_end + 1 < lines.len() && !CLASS_WORD.test(lines[c_end]) {
                    c_end += 1;
                }
                slice(c_top, c_end + 1)
            } else {
                String::new()
            };
            let decos = format!("{method_decos}\n{class_decos}");
            let guards: Vec<String> = USE_GUARDS.all(&decos).iter().flat_map(|m| IDENTS.all(m.at(1)).iter().map(|x| x.whole().to_string()).collect::<Vec<_>>()).collect();
            let guard = guards.iter().find(|g| is_nest_auth_guard(g));
            rec.insert("nest".into(), json!(true));
            let nest_public = NEST_PUBLIC.test(&decos);
            if nest_public {
                rec.insert("nestPublic".into(), json!(true));
            }
            let next = next_after(rl + 80);
            let body = slice(h_idx, next.saturating_sub(1).min(h_idx + 80));
            if let Some(g) = guard {
                rec.insert("guard".into(), json!(g));
                rec.insert("via".into(), json!("decorator"));
            } else if nest_public && INLINE_CHECK.test(&body) {
                rec.insert("via".into(), json!("inline"));
            }
            if SIGNATURE_CHECK.test(&body) {
                rec.insert("signed".into(), json!(true));
            }
            if PUBLIC_RESPONSE.test(&body) {
                rec.insert("publicResponse".into(), json!(true));
            }
            if let Some(h) = &r.handler {
                rec.insert("fn".into(), json!(h));
            }
            out.push(rec);
            continue;
        }
        if fw == "firebase" {
            let next = next_after(rl + 80);
            let body = slice(rl.saturating_sub(1), next.saturating_sub(1).min(rl + 80));
            if FIREBASE_CHECK.test(&body) || INLINE_CHECK.test(&body) {
                rec.insert("via".into(), json!("inline"));
            }
            if SIGNATURE_CHECK.test(&body) {
                rec.insert("signed".into(), json!(true));
            }
            if let Some(h) = &r.handler {
                rec.insert("fn".into(), json!(h));
            }
            out.push(rec);
            continue;
        }
        if fw == "next" {
            if SELF_CHECKING_ROUTES.test(src) {
                rec.insert("via".into(), json!("library"));
            } else if NEXT_GUARD.test(src) || INLINE_CHECK.test(src) {
                rec.insert("via".into(), json!("inline"));
            }
            if SIGNATURE_CHECK.test(src) {
                rec.insert("signed".into(), json!(true));
            }
            let handler = next_handler(src, &r.method);
            if METHOD_NOT_ALLOWED.test(&handler) && !READS_PRIVATE.test(&handler) {
                rec.insert("notAllowed".into(), json!(true));
            }
            if r.method == "GET" {
                rec.insert("nextGet".into(), json!(true));
            }
            rec.insert("fn".into(), json!(r.method));
            out.push(rec);
            continue;
        }
        // the route call's own arguments before its handler
        let head = slice(rl.saturating_sub(1), rl + 4);
        let mut args = String::new();
        if let Some(call) = ROUTE_CALL.exec(&head) {
            let hb = head.as_bytes();
            let mut depth = 1;
            let mut j = call.end();
            while j < hb.len() && depth > 0 {
                if hb[j] == b'(' {
                    depth += 1;
                } else if hb[j] == b')' {
                    depth -= 1;
                }
                j += 1;
            }
            let own = re::sl(&head, call.end(), if depth > 0 { j } else { j - 1 });
            args = match HANDLER_START.exec(own) {
                Some(fnm) => own[..fnm.idx()].to_string(),
                None => own[..own.rfind(',').unwrap_or(0)].to_string(),
            };
        }
        let mw = IDENTS_DOTTED
            .all(&JS_STRING.replace_str(&args, "\"\""))
            .iter()
            .map(|m| m.whole().rsplit('.').next().unwrap_or("").to_string())
            .find(|n| is_js_guard_name(n));
        let next = routes.iter().map(|x| x.line as usize).filter(|&l| l > rl).chain(std::iter::once(rl + 60)).min().unwrap_or(rl + 60);
        let body = slice(rl.saturating_sub(1), next.saturating_sub(1).min(rl + 60));
        let prior = uses.iter().find(|u| r.router.as_deref() == Some(u.v.as_str()) && u.line < r.line);
        if let Some(m) = mw {
            rec.insert("guard".into(), json!(m));
            rec.insert("via".into(), json!("middleware"));
        } else if let Some(p) = prior {
            rec.insert("guard".into(), json!(p.name));
            rec.insert("via".into(), json!("router"));
        } else if INLINE_CHECK.test(&body) {
            rec.insert("via".into(), json!("inline"));
        }
        if SIGNATURE_CHECK.test(&body) {
            rec.insert("signed".into(), json!(true));
        }
        if PUBLIC_RESPONSE.test(&body) {
            rec.insert("publicResponse".into(), json!(true));
        }
        out.push(rec);
    }
}
