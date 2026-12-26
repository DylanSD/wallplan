//! wallplan-health: the health check. Per-file findings during the scan (secrets, keys sent to the browser,
//! open Firebase/Supabase rules, unsigned Stripe webhooks, CORS…) and map-wide findings during the build
//! (endpoints anyone can use, unused files, very large files). Port of skills/floorplan/scripts/lib/health.mjs.
//! Secret values are never stored: only the file, line, kind and a masked hint.
//!
//! Precision beats recall: a false alarm costs this audience more than a missed one.

#[macro_use]
pub mod re;
mod build;
mod csharp;
mod guards;
mod routes_js;
mod routes_py;
mod secrets;
mod stack;
mod util;

use serde_json::{Map, Value};
use wallplan_core::model::{FileIssue, ScanFile};

pub use build::{build_health, dismissal_for, with_dismissed};
pub use secrets::{is_ulid, protected_value, HIDDEN};
pub use stack::leaky_public_var;

/// A finding as Floorplan's JavaScript writes it: `{ k, line?, sev?, hint?, … }`.
pub type Finding = Map<String, Value>;

/// The few facts about a file the checks need.
#[derive(Clone, Copy, Debug)]
pub struct FileRef<'a> {
    pub path: &'a str,
    pub lang: &'a str,
    pub category: &'a str,
}

re!(USES_SUPABASE, r"@supabase\/(?:supabase-js|ssr|auth-helpers[\w-]*)|from\s+supabase\s+import|^[ \t]*import\s+supabase\b", "m");
re!(SERVER_CODE, r"\b(?:https?\.|http2\.)?createServer\s*\(|\bDeno\.serve\s*\(|\bBun\.serve\s*\(|\bserve\s*\(\s*\{\s*fetch\b|\.listen\s*\(\s*(?:\d|process\.env|PORT\b|port\b)|\buvicorn\.run\s*\(|\bhttp\.ListenAndServe\s*\(");
re!(CREATE_SERVER, r"^createServer");
re!(VITE_IMPORT, r#"from\s+['"]vite['"]|require\(\s*['"]vite['"]"#);
re!(CALL_PAREN, r"\s*\($");
re!(RUNNABLE, r#"^#!|if\s+__name__\s*==\s*['"]__main__['"]|@(?:\w+\.)*(?:task|shared_task|command|group|receiver|scheduled_job|on_event|listener|hookimpl|periodic_task|cli\.command)\b|require\.main\s*===\s*module|import\.meta\.main"#, "m");
re!(ENV_SWITCH, r"process\.env|import\.meta\.env|NODE_ENV|location\.(hostname|host|origin)|isDev|__DEV__");
re!(LOCALHOST_URL, r#"["'`]https?:\/\/(localhost|127\.0\.0\.1):\d+"#);
re!(LOCALHOST_HOST, r"https?:\/\/(localhost|127\.0\.0\.1)");
re!(DEV_FALLBACK, r"\?\?|\|\||local|dev|fallback|default|^\s*(\/\/|\*)", "i");

/// Findings inside one file, in Floorplan's JS shape (see [`find_issues`] for the scan's encoded form).
/// `routes` are the routes the scan found in this file.
pub fn find_findings(src: &str, f: FileRef, routes: &[wallplan_core::model::Route]) -> Vec<Finding> {
    use secrets::{EXAMPLE_FILE, TEST_FILE};
    let mut out = Vec::new();
    secrets::find_secrets(src, &f, &mut out);
    if f.category != "code" {
        return out;
    }
    let lang = f.lang;
    let live = !TEST_FILE.test(f.path) && !EXAMPLE_FILE.test(f.path);
    if lang == "sql" {
        stack::find_sql(src, &mut out);
    }
    if live {
        if ["typescript", "javascript", "vue", "svelte", "astro"].contains(&lang) {
            stack::find_public_env(src, &f, &mut out);
        }
        if ["typescript", "javascript", "python", "csharp"].contains(&lang) {
            stack::find_stripe_webhook(src, &f, &mut out);
            stack::find_cors(src, &f, &mut out);
        }
    }
    if ["typescript", "javascript", "python"].contains(&lang) && USES_SUPABASE.test(src) {
        out.push(util::obj(vec![("k", "uses-supabase".into())]));
    }
    if ["typescript", "javascript", "python", "go"].contains(&lang) && live {
        if let Some(sv) = SERVER_CODE.exec(src) {
            if !(CREATE_SERVER.test(sv.whole()) && VITE_IMPORT.test(src)) {
                out.push(util::obj(vec![
                    ("k", "server-code".into()),
                    ("line", util::LineIndex::new(src).at(sv.idx()).into()),
                    ("what", CALL_PAREN.replace_str(sv.whole(), "").into()),
                ]));
            }
        }
    }
    match lang {
        "python" => routes_py::py_routes(src, &f, routes, &mut out),
        "typescript" | "javascript" => routes_js::js_routes(src, &f, routes, &mut out),
        "csharp" if !TEST_FILE.test(f.path) => csharp::routes(src, &f, routes, &mut out),
        // PHP / Laravel needs the scan's PHP method and class facts, which wallplan's scan model doesn't carry yet
        _ => {}
    }
    if RUNNABLE.test(src) {
        out.push(util::obj(vec![("k", "runnable".into())]));
    }
    if ["typescript", "javascript", "vue", "svelte"].contains(&lang) && !TEST_FILE.test(f.path) && !ENV_SWITCH.test(src) {
        for (i, t) in src.split('\n').enumerate() {
            if LOCALHOST_URL.test(t) && !DEV_FALLBACK.test(&LOCALHOST_HOST.replace_str(t, "")) {
                out.push(util::obj(vec![("k", "localhost".into()), ("line", (i + 1).into())]));
            }
        }
    }
    out
}

/// Findings inside one file. `file` has path, lang and category filled in (and its routes, when the scan has
/// resolved them). Never panics; a finding never holds a secret's value.
pub fn find_issues(src: &str, file: &ScanFile) -> Vec<FileIssue> {
    let lang = file.lang.as_deref().unwrap_or("");
    let f = FileRef { path: &file.path, lang, category: &file.category };
    let found = std::panic::catch_unwind(|| find_findings(src, f, &file.routes)).unwrap_or_default();
    found.iter().map(file_issue_from_finding).collect()
}

/// Encode a JS-shaped finding as the scan's FileIssue: kind = k, severity = sev, line, hint, and every other
/// field as a JSON object in `detail`.
pub fn file_issue_from_finding(f: &Finding) -> FileIssue {
    let mut rest = Map::new();
    for (k, v) in f {
        if !matches!(k.as_str(), "k" | "sev" | "line" | "hint") {
            rest.insert(k.clone(), v.clone());
        }
    }
    FileIssue {
        kind: f.get("k").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        severity: f.get("sev").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        line: f.get("line").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        hint: f.get("hint").and_then(|v| v.as_str()).map(String::from),
        detail: (!rest.is_empty()).then(|| Value::Object(rest).to_string()),
    }
}

/// Decode a FileIssue back to the JS-shaped finding.
pub fn finding(issue: &FileIssue) -> Finding {
    let mut m = Map::new();
    m.insert("k".into(), Value::String(issue.kind.clone()));
    if issue.line > 0 {
        m.insert("line".into(), issue.line.into());
    }
    if !issue.severity.is_empty() {
        m.insert("sev".into(), Value::String(issue.severity.clone()));
    }
    if let Some(h) = &issue.hint {
        m.insert("hint".into(), Value::String(h.clone()));
    }
    if let Some(d) = &issue.detail {
        if let Ok(Value::Object(rest)) = serde_json::from_str::<Value>(d) {
            m.extend(rest);
        }
    }
    m
}

/// Text that is safe to show or store, with every value that is or might be a secret replaced with «hidden».
/// `file`, a path (its language and category come from the path), says the text is a file's source; without it the text is prose written by a person or an agent.
pub fn mask_secrets(text: &str, file: Option<&str>) -> String {
    match file {
        None => secrets::mask_secrets(text, None),
        Some(p) => {
            let c = wallplan_core::classify::classify(p, 0, &[]);
            let lang = c.lang.unwrap_or_default();
            let f = FileRef { path: p, lang: &lang, category: c.category };
            secrets::mask_secrets(text, Some(&f))
        }
    }
}

/// [`mask_secrets`] for a file whose language and category are known.
pub fn mask_secrets_in(text: &str, f: FileRef) -> String {
    secrets::mask_secrets(text, Some(&f))
}

#[cfg(test)]
mod tests;
