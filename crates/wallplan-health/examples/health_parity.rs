//! Compare build_health with Floorplan's JS on a mapped project:
//! `cargo run -p wallplan-health --example health_parity -- <root>` (needs <root>/floorplan/{scan,graph,architecture}.json from Node)
use serde_json::{Map, Value};
use std::path::Path;
use wallplan_core::model::{Graph, Scan};
use wallplan_health::{build_health, file_issue_from_finding};

fn main() {
    let root = std::env::args().nth(1).unwrap();
    let root = Path::new(&root);
    let read = |n: &str| -> Value { serde_json::from_str(&std::fs::read_to_string(if n == "scan.json" { root.join("floorplan/.cache/scan.json") } else { root.join("floorplan").join(n) }).unwrap()).unwrap() };
    let mut scan = read("scan.json");
    for f in scan["files"].as_array_mut().unwrap() {
        let issues: Vec<Value> = f.get("issues").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let enc: Vec<Value> = issues.iter().filter_map(|i| i.as_object()).map(|i| serde_json::to_value(file_issue_from_finding(i)).unwrap()).collect();
        f.as_object_mut().unwrap().insert("issues".into(), Value::Array(enc));
        if let Some(rs) = f.get_mut("routes").and_then(|v| v.as_array_mut()) {
            for r in rs {
                fix_route(r.as_object_mut().unwrap());
            }
        }
    }
    // health doesn't read these, and their Node shape differs from core's
    scan.as_object_mut().unwrap().insert("http".into(), Value::Array(vec![]));
    for r in scan["routes"].as_array_mut().unwrap() {
        fix_route(r.as_object_mut().unwrap());
    }
    let scan: Scan = match serde_json::from_value(scan) {
        Ok(s) => s,
        Err(e) => panic!("scan: {e}"),
    };
    let graph_v = read("graph.json");
    let graph: Graph = match serde_json::from_value(graph_v.clone()) {
        Ok(g) => g,
        Err(e) => panic!("graph: {e}"),
    };
    let arch = read("architecture.json");
    let got = serde_json::to_value(build_health(&graph, &scan, &arch, root)).unwrap();
    let want = graph_v["health"].clone();
    let strip = |v: &Value| -> Value {
        let mut v = v.clone();
        if let Some(o) = v.as_object_mut() {
            o.remove("dismissed");
        }
        v
    };
    let (g, w) = (strip(&got), strip(&want));
    if g == w {
        println!("health matches ({} issues)", w["issues"].as_array().map(|a| a.len()).unwrap_or(0));
        return;
    }
    for k in ["summary", "appWide", "checked"] {
        if g[k] != w[k] {
            println!("DIFF {k}\n  node: {}\n  rust: {}", w[k], g[k]);
        }
    }
    let gi = g["issues"].as_array().cloned().unwrap_or_default();
    let wi = w["issues"].as_array().cloned().unwrap_or_default();
    for i in 0..gi.len().max(wi.len()) {
        let (a, b) = (wi.get(i).cloned().unwrap_or(Value::Null), gi.get(i).cloned().unwrap_or(Value::Null));
        if a != b {
            let (ao, bo) = (a.as_object().cloned().unwrap_or_default(), b.as_object().cloned().unwrap_or_default());
            println!("DIFF issue {i} node={} rust={}", ao.get("id").unwrap_or(&Value::Null), bo.get("id").unwrap_or(&Value::Null));
            for k in ao.keys().chain(bo.keys()).collect::<std::collections::BTreeSet<_>>() {
                if ao.get(k) != bo.get(k) {
                    println!("  {k}:\n    node: {}\n    rust: {}", ao.get(k).unwrap_or(&Value::Null), bo.get(k).unwrap_or(&Value::Null));
                }
            }
        }
    }
}

fn fix_route(r: &mut Map<String, Value>) {
    match r.get("auth") {
        Some(Value::Bool(_)) | None => {}
        Some(Value::Null) => {
            r.remove("auth");
        }
        Some(_) => {
            r.insert("auth".into(), Value::Bool(true));
        }
    }
}
