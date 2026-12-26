//! Parity with Floorplan: runs its extract() under node on the repo's test fixtures and compares with the
//! regex reading of this port (imports, symbols, routes, calls, hosts, docs, mounts). Skipped without node.
//! The wider comparison (Floorplan's test inputs, real repos) is parity/compare.mjs (inputs from parity/capture-hook.mjs or parity/corpus.mjs).

use serde_json::Value;
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn lang_of(p: &Path) -> Option<&'static str> {
    Some(match p.extension()?.to_str()? {
        "py" => "python",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "ts" | "tsx" => "typescript",
        "go" => "go",
        "rs" => "rust",
        "java" => "java",
        "kt" => "kotlin",
        "cs" => "csharp",
        "swift" => "swift",
        "liquid" => "liquid",
        _ => return None,
    })
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n != "node_modules") {
                files(&p, out);
            }
        } else if lang_of(&p).is_some() {
            out.push(p);
        }
    }
}

fn norm(v: &Value) -> Value {
    let arr = |k: &str| v.get(k).and_then(|x| x.as_array()).cloned().unwrap_or_default();
    let pick = |x: &Value, keys: &[&str]| -> String { keys.iter().map(|k| x.get(*k).map(|v| v.to_string()).unwrap_or("null".into())).collect::<Vec<_>>().join("|") };
    let mut imports: Vec<String> = arr("imports").iter().filter(|i| i.get("implicit").is_none()).map(|i| pick(i, &["spec", "names", "dynamic", "reexport"])).collect();
    let mut symbols: Vec<String> = arr("symbols").iter().map(|s| pick(s, &["name", "kind", "line", "default", "doc"])).collect();
    let mut routes: Vec<String> = arr("routes").iter().map(|r| pick(r, &["method", "path", "line", "handler", "var", "framework", "doc"])).collect();
    let mut calls: Vec<String> = arr("calls").iter().map(|c| pick(c, &["method", "path", "line"])).collect();
    let mut hosts: Vec<String> = arr("hosts").iter().map(|h| pick(h, &["host", "line"])).collect();
    let mut mounts: Vec<String> = arr("mounts").iter().map(|m| pick(m, &["prefix", "spec", "var", "on", "line", "mw", "call", "via"])).collect();
    for v in [&mut imports, &mut symbols, &mut routes, &mut calls, &mut hosts, &mut mounts] {
        v.sort();
    }
    serde_json::json!({ "imports": imports, "symbols": symbols, "routes": routes, "calls": calls, "hosts": hosts, "mounts": mounts, "doc": v.get("doc") })
}

#[test]
fn fixtures_match_floorplan() {
    if std::process::Command::new("node").arg("--version").output().is_err() {
        eprintln!("node not found: parity skipped");
        return;
    }
    let root = repo();
    let mut list = Vec::new();
    files(&root.join("tests/fixtures"), &mut list);
    files(&root.join("skills/floorplan/scripts"), &mut list);
    list.sort();
    let inputs: Vec<String> = list
        .iter()
        .map(|p| {
            let rel = p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            serde_json::json!({ "file": p, "lang": lang_of(p).unwrap(), "path": rel }).to_string()
        })
        .collect();
    let tmp = std::env::temp_dir().join(format!("wallplan-parity-{}.ndjson", std::process::id()));
    std::fs::write(&tmp, inputs.join("\n") + "\n").unwrap();
    let out = std::process::Command::new("node").arg(root.join("crates/wallplan-extract/parity/js-extract.mjs")).arg(&tmp).output().expect("node");
    let _ = std::fs::remove_file(&tmp);
    let js: Vec<Value> = String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    assert_eq!(js.len(), list.len(), "node: {}", String::from_utf8_lossy(&out.stderr));
    let mut bad = Vec::new();
    for (p, j) in list.iter().zip(&js) {
        let src = std::fs::read_to_string(p).unwrap_or_default();
        let rel = p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
        let r = wallplan_extract::extract_with(&src, lang_of(p).unwrap(), &rel, wallplan_extract::Options { tree_sitter: false });
        if norm(j) != norm(&r.to_floorplan_json()) {
            bad.push(rel);
        }
    }
    eprintln!("{} of {} fixture files match Floorplan", list.len() - bad.len(), list.len());
    assert!(bad.is_empty(), "differ from Floorplan: {bad:?}");
}
