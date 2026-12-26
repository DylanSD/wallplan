//! Compare find_issues with Floorplan's JS on a scan.json the Node scanner wrote:
//! `cargo run -p wallplan-health --example parity -- <root> <scan.json>`
use serde_json::Value;
use std::path::Path;
use wallplan_core::model::Route;
use wallplan_health::{find_findings, FileRef};

fn route(v: &Value) -> Option<Route> {
    Some(Route {
        method: v.get("method")?.as_str()?.to_string(),
        path: v.get("path")?.as_str()?.to_string(),
        file: v.get("file").and_then(|x| x.as_str()).map(String::from),
        line: v.get("line")?.as_u64()? as u32,
        framework: v.get("framework").and_then(|x| x.as_str()).map(String::from),
        handler: v.get("handler").and_then(|x| x.as_str()).map(String::from),
        auth: v.get("auth").and_then(|x| x.as_bool()),
        router: v.get("var").and_then(|x| x.as_str()).map(String::from),
        ..Default::default()
    })
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let root = Path::new(&a[1]);
    let dump: Value = serde_json::from_str(&std::fs::read_to_string(&a[2]).unwrap()).unwrap();
    let (mut same, mut diff) = (0, 0);
    for f in dump.as_array().unwrap() {
        let p = f["path"].as_str().unwrap();
        let cat = f["category"].as_str().unwrap();
        let Ok(src) = std::fs::read_to_string(root.join(p)) else { continue };
        let lang = f["lang"].as_str().unwrap_or("");
        let routes: Vec<Route> = f["routes"].as_array().unwrap().iter().filter_map(route).collect();
        let got = Value::Array(find_findings(&src, FileRef { path: p, lang, category: cat }, &routes).into_iter().map(Value::Object).collect());
        let want = f["issues"].clone();
        if got == want {
            same += 1;
        } else {
            diff += 1;
            println!("DIFF {p}\n  node: {want}\n  rust: {got}");
        }
    }
    println!("{same} files match, {diff} differ");
}
