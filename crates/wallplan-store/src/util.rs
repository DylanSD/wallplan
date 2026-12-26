use serde_json::{Map, Value};
use std::time::{SystemTime, UNIX_EPOCH};

/// The current time as ISO-8601 UTC with milliseconds (`2026-12-26T16:47:08.412Z`), as Floorplan writes it.
pub fn now_iso() -> String {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = d.as_secs() as i64;
    let ms = d.subsec_millis();
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{ms:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// The folder of a path (`a/b/c.rs` → `a/b`, `c.rs` → ``).
pub fn dirname(p: &str) -> &str {
    match p.rfind('/') {
        Some(i) => &p[..i],
        None => "",
    }
}

pub fn str_of<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v.get(*k).and_then(|x| x.as_str()))
}

pub fn u64_of(v: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|k| {
        v.get(*k)
            .and_then(|x| x.as_u64().or_else(|| x.as_f64().map(|f| f as u64)))
    })
}

/// A route's key `METHOD /path` from a route record in either shape (Floorplan's `m`/`p`, or `method`/`path`).
pub fn route_key(v: &Value) -> (String, String, String) {
    let method = str_of(v, &["method", "m"]).unwrap_or("").to_uppercase();
    let path = str_of(v, &["path", "p"]).unwrap_or("").to_string();
    let key = str_of(v, &["key"])
        .map(String::from)
        .unwrap_or_else(|| format!("{method} {path}"));
    (key, method, path)
}

/// Route refs by index (`r:3`, as Floorplan writes them) become stable `r:<METHOD /path>` refs.
pub fn canon_route_ref(r: &str, route_keys: &[String]) -> Option<String> {
    let rest = r.strip_prefix("r:")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let i: usize = rest.parse().ok()?;
    route_keys.get(i).map(|k| format!("r:{k}"))
}

/// Translate `ref` fields in flow / tour steps.
pub fn canon_steps(v: &mut Value, route_keys: &[String]) {
    let fix = |m: &mut Map<String, Value>| {
        if let Some(Value::String(r)) = m.get("ref") {
            if let Some(c) = canon_route_ref(r, route_keys) {
                m.insert("ref".into(), Value::String(c));
            }
        }
    };
    if let Some(Value::Array(steps)) = v.get_mut("steps") {
        for s in steps {
            if let Value::Object(m) = s {
                fix(m);
            }
        }
    }
    if let Value::Object(m) = v {
        fix(m);
    }
}

/// `"x"` for a string, the JSON text otherwise.
pub fn json_text(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn time_format() {
        let t = now_iso();
        assert_eq!(t.len(), 24);
        assert!(t.ends_with('Z') && t.starts_with("20"));
    }
    #[test]
    fn routes() {
        let keys = vec!["GET /a".to_string()];
        assert_eq!(canon_route_ref("r:0", &keys).as_deref(), Some("r:GET /a"));
        assert_eq!(canon_route_ref("r:GET /a", &keys), None);
        assert_eq!(dirname("a/b/c.rs"), "a/b");
        assert_eq!(dirname("c.rs"), "");
    }
}
