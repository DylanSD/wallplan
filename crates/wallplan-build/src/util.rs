//! Small helpers: JavaScript-style value checks and text (so messages read as Floorplan's do), ISO times,
//! reading JSON files.

use serde_json::Value;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn is_str(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::String(s)) if !s.is_empty())
}
pub fn as_str(v: Option<&Value>) -> Option<&str> {
    match v {
        Some(Value::String(s)) if !s.is_empty() => Some(s),
        _ => None,
    }
}
pub fn is_str_arr(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Array(a)) if a.iter().all(|x| x.is_string()))
}
pub fn str_arr(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) if a.iter().all(|x| x.is_string()) => {
            a.iter().filter_map(|x| x.as_str().map(String::from)).collect()
        }
        _ => vec![],
    }
}

/// A value as a JavaScript template string shows it: `undefined`, `null`, `[object Object]`, `a,b`.
pub fn js_str(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Object(_)) => "[object Object]".into(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| match x {
                Value::Null => String::new(),
                other => js_str(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
    }
}

/// What a value is, in the words an error uses: "null", "a list", "text", "a number".
pub fn kind_of(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Array(_) => "a list",
        Value::String(_) => "text",
        Value::Number(_) => "a number",
        Value::Bool(_) => "a boolean",
        Value::Object(_) => "a object",
    }
}

pub fn lev(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut dp: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut prev = dp[0];
        dp[0] = i;
        for j in 1..=b.len() {
            let tmp = dp[j];
            dp[j] = (dp[j] + 1).min(dp[j - 1] + 1).min(prev + usize::from(a[i - 1] != b[j - 1]));
            prev = tmp;
        }
    }
    dp[b.len()]
}

pub fn closest<'a>(word: &str, options: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let mut best = None;
    let mut best_d = usize::MAX;
    for o in options {
        let d = lev(word, o);
        if d < best_d {
            best_d = d;
            best = Some(o);
        }
    }
    let limit = 2f64.max(word.chars().count() as f64 / 3.0);
    if (best_d as f64) <= limit {
        best
    } else {
        None
    }
}

/// ` — did you mean "x"?`, or nothing.
pub fn did_you_mean<'a>(word: &str, options: impl IntoIterator<Item = &'a str>) -> String {
    match closest(word, options) {
        Some(c) => format!(" — did you mean \"{c}\"?"),
        None => String::new(),
    }
}

/// Like `JSON.stringify` of a string.
pub fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// A long pattern or ref cut for a message: 57 characters and an ellipsis past 60.
pub fn shown(s: &str) -> String {
    if s.chars().count() > 60 {
        format!("{}…", s.chars().take(57).collect::<String>())
    } else {
        s.to_string()
    }
}

/// `2026-12-26T17:17:30.392Z`
pub fn iso(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let ms = d.subsec_millis();
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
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
pub fn now_iso() -> String {
    iso(SystemTime::now())
}

/// A JSON file, with a byte-order mark allowed.
pub fn read_json(path: &Path) -> anyhow::Result<Value> {
    let text = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text))?)
}

/// `12.3k`-style, as Floorplan's fmtNum (`toFixed`, so 10500 → "11k").
pub fn fmt_num(n: u64) -> String {
    if n >= 10_000 {
        format!("{}k", (n as f64 / 1000.0).round() as u64)
    } else if n >= 1000 {
        format!("{:.1}k", (n as f64 / 100.0).round() / 10.0)
    } else {
        n.to_string()
    }
}

/// Line number (1-based) of a byte offset.
pub fn line_of(starts: &[usize], offset: usize) -> usize {
    match starts.binary_search(&offset) {
        Ok(i) => i + 1,
        Err(i) => i,
    }
}
pub fn line_starts(src: &str) -> Vec<usize> {
    std::iter::once(0).chain(src.match_indices('\n').map(|(i, _)| i + 1)).collect()
}

pub fn pad_end(s: &str, n: usize) -> String {
    format!("{s:<n$}")
}
pub fn pad_start(s: &str, n: usize) -> String {
    format!("{s:>n$}")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn iso_time() {
        let t = UNIX_EPOCH + std::time::Duration::from_millis(1_798_305_450_392);
        assert_eq!(iso(t), "2026-12-26T17:17:30.392Z");
    }
    #[test]
    fn suggestions() {
        assert_eq!(did_you_mean("servce", ["service", "ui"]), " — did you mean \"service\"?");
        assert_eq!(did_you_mean("zzzzzzzz", ["service"]), "");
    }
}
