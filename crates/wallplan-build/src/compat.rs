//! Reading what Floorplan (the Node original) wrote: its `.cache/scan.json` into a [`Scan`].

use serde_json::Value;
use std::path::Path;
use wallplan_core::model::Scan;

/// A Floorplan `scan.json` (one JSON document) as a [`Scan`]. Floorplan keeps hosts in one top-level list and
/// http matches as `{method, path}`; wallplan keeps hosts on their file and the match as `route`. Findings
/// (`{k, line, sev, …}`) become [`wallplan_core::model::FileIssue`]s the way wallplan-health encodes them.
pub fn scan_from_floorplan(mut v: Value) -> anyhow::Result<Scan> {
    let obj = v.as_object_mut().ok_or_else(|| anyhow::anyhow!("scan.json is not an object"))?;
    let hosts = obj.remove("hosts").unwrap_or(Value::Null);
    if let Some(Value::Array(files)) = obj.get_mut("files") {
        let mut at = std::collections::HashMap::new();
        for (i, f) in files.iter().enumerate() {
            if let Some(p) = f.get("path").and_then(Value::as_str) {
                at.insert(p.to_string(), i);
            }
        }
        if let Value::Array(hosts) = hosts {
            for h in hosts {
                let Some(i) = h.get("from").and_then(Value::as_str).and_then(|p| at.get(p)) else { continue };
                let rec = serde_json::json!({ "host": h.get("host").cloned().unwrap_or_default(), "line": h.get("line").cloned().unwrap_or(Value::from(0)) });
                let f = files[*i].as_object_mut().unwrap();
                f.entry("hosts").or_insert_with(|| Value::Array(vec![])).as_array_mut().unwrap().push(rec);
            }
        }
        for f in files.iter_mut() {
            let Some(f) = f.as_object_mut() else { continue };
            if let Some(Value::Array(list)) = f.remove("issues") {
                let issues: Vec<Value> = list
                    .iter()
                    .filter_map(Value::as_object)
                    .map(|m| serde_json::to_value(wallplan_health::file_issue_from_finding(m)).unwrap_or_default())
                    .collect();
                f.insert("issues".into(), Value::Array(issues));
            }
            if f.get("repo").is_none() {
                f.insert("repo".into(), Value::Null);
            }
        }
    }
    if let Some(Value::Array(http)) = obj.get_mut("http") {
        for h in http.iter_mut().filter_map(Value::as_object_mut) {
            if h.get("route").is_none() {
                let m = h.get("method").and_then(Value::as_str).unwrap_or("").to_string();
                let p = h.get("path").and_then(Value::as_str).unwrap_or("").to_string();
                h.insert("route".into(), Value::String(format!("{m} {p}")));
            }
            h.entry("line").or_insert(Value::from(0));
        }
    }
    // Floorplan's routes say how they're protected in `auth` (true, or a word such as "authorizer"); core's
    // Route keeps a yes/no
    if let Some(Value::Array(routes)) = obj.get_mut("routes") {
        for r in routes.iter_mut().filter_map(Value::as_object_mut) {
            if let Some(a) = r.get("auth").cloned() {
                if !a.is_boolean() {
                    r.insert("auth".into(), Value::Bool(!(a.is_null() || a == false || a == "")));
                }
            }
        }
    }
    for k in ["edges", "externals", "extEdges", "routes", "http", "skipped", "repos"] {
        obj.entry(k).or_insert_with(|| Value::Array(vec![]));
    }
    Ok(serde_json::from_value(v)?)
}

/// Read a Floorplan `scan.json` file.
pub fn read_floorplan_scan(path: &Path) -> anyhow::Result<Scan> {
    scan_from_floorplan(crate::util::read_json(path)?)
}
