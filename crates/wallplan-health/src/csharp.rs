//! C# / ASP.NET Core: who may call each endpoint, CORS and Stripe.net webhooks (port of health-csharp.mjs).
//!
//! The scan's C# type facts (`csTypes`, `conventionalActions`, a route's `auth` object, `access`, `handlerRef`)
//! aren't in wallplan's scan model yet, so custom auth attributes, base-class chains and mounted access aren't
//! followed: an endpoint counts as checked by its own `[Authorize]` (the route's `auth`), an inline check, or an
//! app-wide policy.

use crate::guards::SIGNATURE_CHECK;
use crate::re::Re;
use crate::util::{obj, LineIndex};
use crate::{Finding, FileRef};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use wallplan_core::model::Route;

re!(CS_INLINE_CHECK, r#"\b\w{0,40}(?:Auth|Access|Permission|Tenant|Session|Token|Login|ApiKey|Signature)\w{0,40}\.(?:Check|Verify|Require|Ensure|Validate|Authorize|Authenticate)\w{0,40}\s*\(|\b(?:Check|Verify|Require|Ensure|Validate|Authorize|Authenticate)\w{0,40}(?:Auth|Access|Permission|Token|Session|User|Caller|Signature|ApiKey|Tenant)\w{0,40}\s*\(|\bUser\.Identity\??\.IsAuthenticated\b|\b(?:Unauthorized|Forbid|Challenge)\s*\(|StatusCodes\.Status40[13]|\bAuthorizeAsync\s*\(|\[FromHeader\(\s*Name\s*=\s*"(?:Authorization|X-Api-Key|X-[\w-]{0,60}(?:Token|Key|Signature)[\w-]{0,60})""#, "i");
static CS_GLOBAL_GUARDS: LazyLock<Vec<(Re, &'static str)>> = LazyLock::new(|| {
    vec![
        (Re::new(r"\bFallbackPolicy\s*=\s*(?!null\b)[^;]{0,500}?\bRequire", ""), "a fallback authorization policy"),
        (Re::new(r"\bSetFallbackPolicy\s*\(\s*(?!null\b)[^;]{0,500}?\bRequire", ""), "a fallback authorization policy"),
        (Re::new(r"\bFilters\.Add\s*(?:<\s*AuthorizeFilter\s*>|\(\s*new\s+AuthorizeFilter\b)", ""), "an AuthorizeFilter on every controller"),
        (Re::new(r"\bMapControllers\s*\(\s*\)\s*\.\s*RequireAuthorization\s*\(", ""), "MapControllers().RequireAuthorization()"),
    ]
});
re!(CS_METHOD, r"^[ \t]*((?:(?:public|private|internal|protected|static|async|override|virtual|sealed|new)[ \t]+)+)([^\n(;={}]{1,300})\(", "m");
re!(AFTER_PARAMS, r"^\s*(?:where\b[^{=;]{0,300})?(\{|=>)");
re!(CONSTRUCT_EVENT, r"\bConstructEvent\s*\(");

/// The source with comments blanked (`code`) and with strings blanked too (`flat`), same byte length.
pub fn cs_blank(src: &str) -> (String, String) {
    let b = src.as_bytes();
    let n = b.len();
    let mut code: Vec<u8> = Vec::with_capacity(n);
    let mut flat: Vec<u8> = Vec::with_capacity(n);
    let blank = |s: &[u8]| -> Vec<u8> { s.iter().map(|&c| if c == b'\n' { b'\n' } else { b' ' }).collect() };
    let mut i = 0;
    while i < n {
        let c = b[i];
        if c == b'"' || (c == b'\'' && b.get(i + 2) == Some(&b'\'')) || (c == b'\'' && b.get(i + 1) == Some(&b'\\')) {
            let verbatim = c == b'"' && i > 0 && (b[i - 1] == b'@' || (b[i - 1] == b'$' && i > 1 && b[i - 2] == b'@'));
            let mut j = i + 1;
            while j < n && b[j] != b'\n' {
                if !verbatim && b[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if b[j] == c {
                    if verbatim && b.get(j + 1) == Some(&b'"') {
                        j += 2;
                        continue;
                    }
                    break;
                }
                j += 1;
            }
            let e = (j + 1).min(n);
            code.extend_from_slice(&b[i..e]);
            flat.extend(blank(&b[i..e]));
            i = e;
            continue;
        }
        let mut end: Option<usize> = None;
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            end = Some(src[i + 2..].find("*/").map(|x| x + i + 4).unwrap_or(n));
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            end = Some(src[i..].find('\n').map(|x| x + i).unwrap_or(n));
        }
        if let Some(e) = end {
            let bl = blank(&b[i..e]);
            code.extend(&bl);
            flat.extend(bl);
            i = e;
            continue;
        }
        let mut j = i + 1;
        while j < n && b[j] != b'"' && b[j] != b'\'' && b[j] != b'/' {
            j += 1;
        }
        code.extend_from_slice(&b[i..j]);
        flat.extend_from_slice(&b[i..j]);
        i = j;
    }
    // blanking works on bytes, so a multi-byte char inside a string or comment becomes several spaces: still valid UTF-8
    (String::from_utf8_lossy(&code).into_owned(), String::from_utf8_lossy(&flat).into_owned())
}

/// Where each ( and { closes in `flat`.
fn closers(flat: &str) -> Vec<isize> {
    let b = flat.as_bytes();
    let mut close = vec![-1isize; b.len()];
    let (mut parens, mut braces) = (Vec::new(), Vec::new());
    for (i, &c) in b.iter().enumerate() {
        match c {
            b'(' => parens.push(i),
            b')' => {
                if let Some(p) = parens.pop() {
                    close[p] = i as isize;
                }
            }
            b'{' => braces.push(i),
            b'}' => {
                if let Some(p) = braces.pop() {
                    close[p] = i as isize;
                }
            }
            _ => {}
        }
    }
    close
}

/// The last name in a declaration head (`Task<IActionResult> GetMe` → GetMe), and what comes before it.
fn cs_last_name(head: &str) -> Option<(String, String)> {
    let b = head.as_bytes();
    let mut end = b.len();
    while end > 0 && b[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    if end > 0 && b[end - 1] == b'>' {
        let mut depth = 0;
        let mut k = end as isize - 1;
        while k >= 0 {
            if b[k as usize] == b'>' {
                depth += 1;
            } else if b[k as usize] == b'<' {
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
        while end > 0 && b[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
    }
    let mut start = end;
    while start > 0 && (b[start - 1].is_ascii_alphanumeric() || b[start - 1] == b'_') {
        start -= 1;
    }
    (start < end).then(|| (head[start..end].to_string(), head[..start].to_string()))
}

/// Names of methods whose parameters or body check the caller.
fn caller_checking_methods(code: &str, flat: &str) -> Vec<String> {
    let close = closers(flat);
    let mut budget: isize = 3 * code.len() as isize + 100_000;
    let mut out = Vec::new();
    let mut semi: isize = -2;
    for m in CS_METHOD.all(code) {
        let Some((name, before)) = cs_last_name(m.at(2)) else { continue };
        if before.trim().is_empty() {
            continue;
        }
        let open = m.end() - 1;
        let close_at = close.get(open).copied().unwrap_or(-1);
        if close_at < 0 {
            continue;
        }
        let after_from = close_at as usize + 1;
        let Some(b) = AFTER_PARAMS.exec(&flat[after_from..]) else { continue };
        let after_end = after_from + b.end();
        let end: usize = if b.at(1) == "=>" {
            if semi == -2 || (semi >= 0 && (semi as usize) < after_end) {
                semi = flat[after_end..].find(';').map(|x| (x + after_end) as isize).unwrap_or(-1);
            }
            if semi < 0 {
                flat.len()
            } else {
                semi as usize
            }
        } else {
            let c = close.get(after_end - 1).copied().unwrap_or(-1);
            if c < 0 {
                flat.len()
            } else {
                c as usize
            }
        };
        budget -= end as isize - open as isize;
        if budget < 0 {
            break;
        }
        if CS_INLINE_CHECK.test(crate::re::sl(code, open, end)) {
            out.push(name);
        }
    }
    out
}

/// Who may call each endpoint in a C# file, as `route` findings, plus app-wide checks.
pub fn routes(src: &str, _f: &FileRef, routes: &[Route], out: &mut Vec<Finding>) {
    let lines: Vec<&str> = src.split('\n').collect();
    let (code, flat) = cs_blank(src);
    let at = LineIndex::new(src);
    for (re, name) in CS_GLOBAL_GUARDS.iter() {
        if let Some(m) = re.exec(&code) {
            out.push(obj(vec![("k", json!("global-guard")), ("framework", json!("aspnet")), ("name", json!(name)), ("line", json!(at.at(m.idx())))]));
        }
    }
    let checking: HashSet<String> = caller_checking_methods(&code, &flat).into_iter().collect();
    let _ = checking; // handlerRef isn't in the scan model; kept for when it is
    let mut rs: Vec<&Route> = routes.iter().filter(|r| r.framework.as_deref() == Some("aspnet")).collect();
    rs.sort_by_key(|r| r.line);
    let mut read: HashMap<(usize, usize), (bool, bool)> = HashMap::new();
    let mut after = 0;
    for (idx, r) in rs.iter().enumerate() {
        let mut rec = obj(vec![("k", json!("route")), ("line", json!(r.line)), ("method", json!(r.method)), ("fn", json!(r.handler)), ("decos", json!([]))]);
        if r.auth == Some(true) {
            rec.insert("guard".into(), json!("[Authorize]"));
            rec.insert("via".into(), json!("attribute"));
        } else if r.auth == Some(false) {
            rec.insert("public".into(), json!(true));
        }
        if after <= idx {
            after = idx + 1;
        }
        while after < rs.len() && rs[after].line <= r.line {
            after += 1;
        }
        let rl = r.line as usize;
        let next = rs.get(after).map(|x| x.line as usize).unwrap_or(rl + 80);
        let to = (rl + 1).max(next.min(rl + 81));
        let facts = *read.entry((rl, to)).or_insert_with(|| {
            let a = rl.saturating_sub(1).min(lines.len());
            let b = to.saturating_sub(1).min(lines.len()).max(a);
            let body = lines[a..b].join("\n");
            (CS_INLINE_CHECK.test(&body), SIGNATURE_CHECK.test(&body) || CONSTRUCT_EVENT.test(&body))
        });
        if !rec.contains_key("via") && !rec.contains_key("public") && facts.0 {
            rec.insert("via".into(), json!("inline"));
        }
        if facts.1 {
            rec.insert("signed".into(), json!(true));
        }
        out.push(rec);
    }
}

re!(ALLOW_CREDENTIALS, r"\.\s*AllowCredentials\s*\(\s*\)");
re!(ALLOW_ANY_ORIGIN, r"\.\s*AllowAnyOrigin\s*\(\s*\)");
re!(WITH_ORIGINS_STAR, r#"\.\s*WithOrigins\s*\(\s*"\*"\s*\)"#);
re!(ORIGIN_ALLOWED_TRUE, r"\.\s*SetIsOriginAllowed\s*\(\s*(?:\w+|\(\s*\w*\s*\))\s*=>\s*true\s*\)");

/// CORS that lets every site call the server.
pub fn cors(src: &str, add: &mut dyn FnMut(usize, &str, bool)) {
    let (code, flat) = cs_blank(src);
    let credentials = ALLOW_CREDENTIALS.test(&flat);
    for m in ALLOW_ANY_ORIGIN.all(&flat) {
        add(m.idx(), "AllowAnyOrigin()", false);
    }
    for m in WITH_ORIGINS_STAR.all(&code) {
        add(m.idx(), "WithOrigins(\"*\")", false);
    }
    for m in ORIGIN_ALLOWED_TRUE.all(&flat) {
        add(m.idx(), "SetIsOriginAllowed(_ => true)", credentials);
    }
}

re!(STRIPE_EVENT_CONST, r"\b(?:EventTypes|Events)\.(CheckoutSessionCompleted|CheckoutSessionAsyncPaymentSucceeded|PaymentIntentSucceeded|InvoicePaid|InvoicePaymentSucceeded|InvoicePaymentFailed|CustomerSubscriptionCreated|CustomerSubscriptionUpdated|CustomerSubscriptionDeleted|ChargeSucceeded|ChargeRefunded)\b");
re!(STRIPE_VERIFIED_CS, r"\bConstructEvent(?:Async)?\s*\(|\bValidateSignature\s*\(");

fn stripe_event_name(c: &str) -> &'static str {
    match c {
        "CheckoutSessionCompleted" => "checkout.session.completed",
        "CheckoutSessionAsyncPaymentSucceeded" => "checkout.session.async_payment_succeeded",
        "PaymentIntentSucceeded" => "payment_intent.succeeded",
        "InvoicePaid" => "invoice.paid",
        "InvoicePaymentSucceeded" => "invoice.payment_succeeded",
        "InvoicePaymentFailed" => "invoice.payment_failed",
        "CustomerSubscriptionCreated" => "customer.subscription.created",
        "CustomerSubscriptionUpdated" => "customer.subscription.updated",
        "CustomerSubscriptionDeleted" => "customer.subscription.deleted",
        "ChargeSucceeded" => "charge.succeeded",
        _ => "charge.refunded",
    }
}
pub fn stripe_verified(src: &str) -> bool {
    STRIPE_VERIFIED_CS.test(src)
}
pub fn stripe_events(src: &str) -> Vec<(usize, String)> {
    STRIPE_EVENT_CONST.all(src).iter().map(|m| (m.idx(), stripe_event_name(m.at(1)).to_string())).collect()
}

/// The folder of the .csproj that holds a file, if any (an app-wide check covers its own project only).
pub fn project_of<'a>(projects: &'a HashSet<String>, p: &str) -> Option<&'a str> {
    let mut d = p;
    loop {
        d = match d.rfind('/') {
            Some(i) => &d[..i],
            None => ".",
        };
        if let Some(x) = projects.get(d) {
            return Some(x.as_str());
        }
        if d == "." || d.is_empty() {
            return None;
        }
    }
}
