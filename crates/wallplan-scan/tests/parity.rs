//! Parity with Floorplan's Node scanner (`skills/floorplan/scripts/scan.mjs`).
//!
//! Two comparisons per codebase:
//!
//! - **js facts**: the Rust scan is run on the facts Floorplan's own `extract.mjs` gives for every file
//!   (dumped by `tests/js_facts.mjs`), so resolving imports, routes, mounts, requests and the counts are
//!   compared with nothing else differing. These must match exactly on the fixtures.
//! - **builtin**: the Rust scan as shipped, with `wallplan_extract`. Files and categories must match; the
//!   import / route / request numbers are printed, and only checked when `WALLPLAN_PARITY_STRICT=1` (they
//!   depend on wallplan-extract, written separately).
//!
//! Extra codebases can be compared with `WALLPLAN_PARITY_ROOTS=/a:/b`. Skipped when node isn't installed.
//! Run with `cargo test -p wallplan-scan --test parity -- --nocapture` to see the table.

use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use wallplan_scan::facts::Facts;
use wallplan_scan::{scan_with, BuiltinExtractor, Extractor, ScanOptions};

#[derive(Debug, PartialEq, Clone, Default)]
struct Counts {
    files: u64,
    by_category: BTreeMap<String, u64>,
    edges: u64,
    unresolved: u64,
    externals: u64,
    routes: u64,
    http: u64,
    /// `from>to`, `METHOD path @file`, `from>METHOD path@to`, `path h sig` lines, sorted
    sets: BTreeMap<&'static str, Vec<String>>,
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

fn repo_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("wallplan-parity-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn have_node() -> bool {
    Command::new("node").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

fn node_counts(root: &Path, work: &Path) -> Option<Counts> {
    let out = work.join("node/floorplan/.cache/scan.json");
    let o = Command::new("node")
        .arg(repo_dir().join("skills/floorplan/scripts/scan.mjs"))
        .arg(root)
        .arg("--json")
        .arg("--out")
        .arg(&out)
        .output()
        .ok()?;
    let v: Value = serde_json::from_slice(&o.stdout).ok()?;
    let full: Value = serde_json::from_str(&std::fs::read_to_string(&out).ok()?).ok()?;
    let arr = |k: &str| full[k].as_array().cloned().unwrap_or_default();
    let st = |x: &Value, k: &str| x[k].as_str().unwrap_or("").to_string();
    let mut sets = BTreeMap::new();
    sets.insert("edges", sorted(arr("edges").iter().map(|e| format!("{}>{}", st(e, "from"), st(e, "to"))).collect()));
    sets.insert("routes", sorted(arr("routes").iter().map(|r| format!("{} {} @{}", st(r, "method"), st(r, "path"), st(r, "file"))).collect()));
    sets.insert("http", sorted(arr("http").iter().map(|h| format!("{}>{} {}@{}", st(h, "from"), st(h, "method"), st(h, "path"), st(h, "to"))).collect()));
    sets.insert("hashes", sorted(arr("files").iter().filter(|f| f.get("h").is_some()).map(|f| format!("{} {} {}", st(f, "path"), st(f, "h"), st(f, "sig"))).collect()));
    let c = &v["counts"];
    let n = |k: &str| c[k].as_u64().unwrap_or(0);
    Some(Counts {
        files: n("files"),
        by_category: c["byCategory"].as_object()?.iter().map(|(k, v)| (k.clone(), v.as_u64().unwrap_or(0))).collect(),
        edges: n("importEdges"),
        unresolved: n("unresolvedImports"),
        externals: n("externalPackages"),
        routes: n("routes"),
        http: n("httpMatches"),
        sets,
    })
}

fn rust_counts(root: &Path, work: &Path, ex: &dyn Extractor) -> Counts {
    let out = work.join("rust/floorplan/.cache/scan.ndjson");
    let r = scan_with(&ScanOptions { root: root.to_path_buf(), out: Some(out), ..Default::default() }, ex).unwrap();
    let mut by_category = BTreeMap::new();
    for f in &r.scan.files {
        *by_category.entry(f.category.clone()).or_insert(0) += 1;
    }
    let unresolved = r
        .summary
        .lines()
        .find_map(|l| l.strip_prefix("IMPORT EDGES  "))
        .and_then(|l| l.split(", ").nth(1))
        .and_then(|l| l.split(' ').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    let mut sets = BTreeMap::new();
    sets.insert("edges", sorted(r.scan.edges.iter().map(|e| format!("{}>{}", e.from, e.to)).collect()));
    sets.insert("routes", sorted(r.scan.routes.iter().map(|x| format!("{} {} @{}", x.method, x.path, x.file.clone().unwrap_or_default())).collect()));
    sets.insert("http", sorted(r.scan.http.iter().map(|h| format!("{}>{}@{}", h.from, h.route, h.to)).collect()));
    sets.insert(
        "hashes",
        sorted(r.scan.files.iter().filter(|f| f.h.is_some()).map(|f| format!("{} {} {}", f.path, f.h.clone().unwrap(), f.sig.clone().unwrap_or_default())).collect()),
    );
    Counts {
        sets,
        files: r.scan.files.len() as u64,
        by_category,
        edges: r.scan.edges.len() as u64,
        unresolved,
        externals: r.scan.externals.len() as u64,
        routes: r.scan.routes.len() as u64,
        http: r.scan.http.len() as u64,
    }
}

/// Records which files the scan would extract, without extracting anything.
#[derive(Default)]
struct Recorder(Mutex<Vec<(String, String)>>);
impl Extractor for Recorder {
    fn extract(&self, _src: &str, lang: &str, path: &str) -> Facts {
        self.0.lock().unwrap().push((path.to_string(), lang.to_string()));
        Facts::default()
    }
}

/// Answers with what Floorplan's extract.mjs said about each file.
struct JsFacts(HashMap<String, Value>);
impl Extractor for JsFacts {
    fn extract(&self, _src: &str, _lang: &str, path: &str) -> Facts {
        self.0.get(path).map(Facts::from_json).unwrap_or_default()
    }
    // (extract.mjs's callableCallsVia, as ported in wallplan-extract)
    fn callable_calls_via(&self, src: &str, local: &str) -> Vec<wallplan_core::model::Call> {
        wallplan_extract::callable_calls_via(src, local)
    }
}

fn js_facts(root: &Path, work: &Path) -> JsFacts {
    let rec = Recorder::default();
    let _ = scan_with(&ScanOptions { root: root.to_path_buf(), out: Some(work.join("rec/floorplan/.cache/scan.ndjson")), ..Default::default() }, &rec).unwrap();
    let list = rec.0.into_inner().unwrap();
    let list_file = work.join("list.json");
    std::fs::write(&list_file, serde_json::to_string(&list).unwrap()).unwrap();
    let out = work.join("facts.ndjson");
    let st = Command::new("node")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/js_facts.mjs"))
        .arg(root)
        .arg(&list_file)
        .arg(repo_dir().join("skills/floorplan/scripts/lib/extract.mjs"))
        .arg(&out)
        .status()
        .unwrap();
    assert!(st.success(), "js_facts.mjs failed");
    let text = std::fs::read_to_string(&out).unwrap();
    JsFacts(
        text.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .map(|v| (v["p"].as_str().unwrap_or("").to_string(), v["f"].clone()))
            .collect(),
    )
}

fn roots() -> Vec<(PathBuf, bool)> {
    let mut out = Vec::new();
    let fixtures = repo_dir().join("tests/fixtures");
    if let Ok(rd) = std::fs::read_dir(&fixtures) {
        let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        out.extend(dirs.into_iter().map(|d| (d, true)));
    }
    for extra in std::iter::once(repo_dir()) {
        if extra.exists() {
            out.push((extra, false));
        }
    }
    if let Ok(more) = std::env::var("WALLPLAN_PARITY_ROOTS") {
        out.extend(more.split(':').filter(|s| !s.is_empty()).map(|s| (PathBuf::from(s), false)));
    }
    out
}

fn show(c: &Counts) -> String {
    format!("files {} edges {} unresolved {} externals {} routes {} http {}", c.files, c.edges, c.unresolved, c.externals, c.routes, c.http)
}

#[test]
fn parity_with_node() {
    if !have_node() {
        eprintln!("node not installed: parity skipped");
        return;
    }
    let strict = std::env::var("WALLPLAN_PARITY_STRICT").map(|v| v == "1").unwrap_or(false);
    let mut failures = Vec::new();
    for (i, (root, fixture)) in roots().into_iter().enumerate() {
        let work = scratch(&i.to_string());
        let Some(node) = node_counts(&root, &work) else {
            failures.push(format!("{}: node scan failed", root.display()));
            continue;
        };
        let facts = js_facts(&root, &work);
        let with_js = rust_counts(&root, &work, &facts);
        let builtin = rust_counts(&root, &work, &BuiltinExtractor);
        let name = root.file_name().unwrap().to_string_lossy().to_string();
        println!("{name}\n  node      {}\n  js facts  {}\n  builtin   {}", show(&node), show(&with_js), show(&builtin));
        if with_js != node {
            let mut why = String::new();
            for (k, a) in &node.sets {
                let b = &with_js.sets[k];
                let only_node: Vec<&String> = a.iter().filter(|x| !b.contains(x)).take(5).collect();
                let only_rust: Vec<&String> = b.iter().filter(|x| !a.contains(x)).take(5).collect();
                if !only_node.is_empty() || !only_rust.is_empty() {
                    why += &format!("\n  {k}: only node {only_node:?}\n  {k}: only rust {only_rust:?}");
                }
            }
            let msg = format!("{name}: js-facts scan differs\n  node {}\n  rust {}{why}", show(&node), show(&with_js));
            if fixture {
                failures.push(msg);
            } else {
                println!("  ! {msg}");
            }
        }
        if builtin.files != node.files || builtin.by_category != node.by_category {
            failures.push(format!("{name}: files differ: node {:?} rust {:?}", node.by_category, builtin.by_category));
        }
        if strict && (builtin.files, builtin.edges, builtin.unresolved, builtin.externals, builtin.routes, builtin.http) != (node.files, node.edges, node.unresolved, node.externals, node.routes, node.http) {
            failures.push(format!("{name}: builtin scan differs\n  node {node:?}\n  rust {builtin:?}"));
        }
        let _ = std::fs::remove_dir_all(&work);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
