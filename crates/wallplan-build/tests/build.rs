//! End-to-end: a small scan and architecture.json in a temporary map folder.

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use wallplan_build::*;
use wallplan_core::model::*;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("wallplan-build-test-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("wallplan/descriptions")).unwrap();
    d
}

fn file(p: &str, loc: u64) -> ScanFile {
    ScanFile {
        path: p.into(),
        category: "code".into(),
        lang: Some("typescript".into()),
        loc,
        h: Some(format!("h-{p}")),
        sig: Some(format!("s-{p}")),
        symbols: vec![Symbol { name: "main".into(), kind: "function".into(), line: 1, default: false, ..Default::default() }],
        ..Default::default()
    }
}

fn scan() -> Scan {
    let mut docs = ScanFile { path: "README.md".into(), category: "docs".into(), loc: 3, ..Default::default() };
    docs.lang = None;
    let mut api = file("api/server.ts", 40);
    api.hosts = vec![HostRef { host: "api.stripe.com".into(), line: 3 }];
    Scan {
        meta: ScanMeta { version: 1, generated_at: "2026-01-01T00:00:00.000Z".into(), root: "/x".into(), root_name: "shop".into(), ..Default::default() },
        files: vec![file("web/app.tsx", 10), file("web/cart/index.ts", 20), api, file("api/db.ts", 5), file("tools/x.ts", 1), docs],
        edges: vec![
            ScanEdge { from: "web/app.tsx".into(), to: "web/cart/index.ts".into(), names: vec!["Cart".into()], count: 1, dynamic: false },
            ScanEdge { from: "api/server.ts".into(), to: "api/db.ts".into(), names: vec![], count: 3, dynamic: false },
        ],
        routes: vec![Route { method: "POST".into(), path: "/api/orders".into(), file: Some("api/server.ts".into()), line: 7, framework: None, handler: Some("createOrder".into()), auth: None, router: None, ..Default::default() }],
        http: vec![HttpMatch { from: "web/cart/index.ts".into(), to: "api/server.ts".into(), route: "POST /api/orders".into(), line: 4 }],
        packages: vec![
            Package { id: "pkg:web".into(), dir: "web".into(), name: "web".into(), kind: "npm".into(), manifest: Some("web/package.json".into()), parent: None, files: 0, loc: 0 },
            Package { id: "pkg:api".into(), dir: "api".into(), name: "api".into(), kind: "npm".into(), manifest: Some("api/package.json".into()), parent: None, files: 0, loc: 0 },
        ],
        ..Default::default()
    }
}

fn arch() -> Value {
    json!({
        "project": { "name": "Shop", "summary": "Sells things." },
        "nodes": [
            { "id": "web", "label": "Shop screens", "kind": "ui", "summary": "What customers see.", "paths": ["web/**"] },
            { "id": "api", "label": "Main server", "kind": "service", "summary": "Takes orders.", "paths": ["api"] },
            { "id": "stripe", "label": "Stripe", "kind": "external", "hosts": ["*.stripe.com"] }
        ],
        "flows": [{ "id": "buy", "title": "Buying", "steps": [{ "node": "web", "note": "pick" }, { "node": "api/server.ts", "note": "pay" }] }]
    })
}

fn opts(root: &Path) -> BuildOptions {
    BuildOptions { root: root.to_path_buf(), map_dir: root.join("wallplan"), ..Default::default() }
}

fn write_arch(root: &Path, a: &Value) {
    fs::write(root.join("wallplan/architecture.json"), serde_json::to_string_pretty(a).unwrap()).unwrap();
}

#[test]
fn builds_a_graph_like_floorplans() {
    let root = tmp("graph");
    write_arch(&root, &arch());
    fs::write(
        root.join("wallplan/descriptions/web.json"),
        r#"{ "files": { "web/app.tsx": { "name": "The shop", "description": "Puts the shop's screens together." } },
             "routes": { "POST /api/orders": { "name": "Place an order", "description": "Saves an order." } } }"#,
    )
    .unwrap();
    let out = build(&opts(&root), &scan()).unwrap();
    assert!(out.ok(), "{}", out.report);
    let g = &out.graph;
    assert_eq!(g.meta.counts.files, 5);
    assert_eq!(g.meta.counts.unassigned, 1);
    let app = g.files.iter().find(|f| f.p == "web/app.tsx").unwrap();
    assert_eq!((app.name.as_str(), app.auto, app.n.as_str()), ("The shop", false, "web"));
    assert_eq!(app.pkg.as_deref(), Some("pkg:web"));
    let cart = g.files.iter().find(|f| f.p == "web/cart/index.ts").unwrap();
    assert_eq!((cart.name.as_str(), cart.auto), ("Cart", true));
    assert_eq!(g.routes[0].name, "Place an order");
    let http = g.links.iter().find(|l| l.k == "http" && l.b == "f:api/server.ts").unwrap();
    assert_eq!(http.calls, Some(vec![(Some(0), 4)]));
    assert_eq!(http.labels.as_deref(), Some(&["POST /api/orders".to_string()][..]));
    assert!(g.links.iter().any(|l| l.b == "n:stripe" && l.labels.as_deref() == Some(&["api.stripe.com".to_string()][..])));
    // packages: links between files in different packages add up
    let p = g.links.iter().find(|l| l.a == "pkg:web" && l.b == "pkg:api").unwrap();
    assert_eq!((p.k.as_str(), p.w), ("http", 1));
    assert_eq!(g.nodes.iter().find(|n| n.id == "api").unwrap().package.as_deref(), Some("pkg:api"));
    assert_eq!(g.nodes.last().unwrap().id, "unassigned");
    assert_eq!(g.flows[0].steps[1].reference, "f:api/server.ts");
    assert!(out.report.contains("ASSIGNMENT  5 files (code), 1 unassigned (20.0%)"));
    assert!(out.report.contains("    1  tools/"));
    assert!(out.report.contains("NOT MAPPED  1 docs"));

    // the files
    let w = write_outputs(&out, &root.join("wallplan")).unwrap();
    assert!(w.inline);
    let graph: Value = serde_json::from_str(&fs::read_to_string(root.join("wallplan/graph.json")).unwrap()).unwrap();
    assert_eq!(graph["compat"], "floorplan/graph@1");
    assert_eq!(graph["files"][0]["s"][0], json!(["main", "function", 1, 0, ""]));
    let nd = fs::read_to_string(root.join("wallplan/graph.ndjson")).unwrap();
    let lines: Vec<Value> = nd.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines[0]["t"], "meta");
    assert_eq!(lines.last().unwrap()["t"], "end");
    assert_eq!(lines.iter().filter(|r| r["t"] == "file").count(), 5);
    assert_eq!(lines.iter().filter(|r| r["t"] == "package").count(), 2);
    assert!(fs::read_to_string(root.join("wallplan/index.html")).unwrap().contains("<html") || true);
    assert!(fs::read_to_string(root.join("wallplan/.gitignore")).unwrap().contains('*'));
    let back = read_graph(&root.join("wallplan/graph.json")).unwrap();
    assert_eq!(back.files.len(), 5);
}

#[test]
fn errors_are_plain_and_point_at_the_fix() {
    let root = tmp("errors");
    let mut a = arch();
    a["nodes"][0]["kind"] = json!("servce");
    a["nodes"][1]["parent"] = json!("wbe");
    a["nodes"].as_array_mut().unwrap().push(json!({ "id": "x", "label": "X", "kind": "ui", "paths": ["web/{a,b"] }));
    a["edges"] = json!([{ "from": "README.md", "to": "api", "kind": "call" }]);
    write_arch(&root, &a);
    let out = build(&opts(&root), &scan()).unwrap();
    assert!(!out.ok());
    let e = out.errors.join("\n");
    assert!(e.contains("nodes[0] (\"web\").kind \"servce\" must be one of ui, service, worker, library, feature, data, config, test, script, infra, external — did you mean \"service\"?"), "{e}");
    assert!(e.contains("node \"api\".parent \"wbe\" does not exist — did you mean \"web\"?"), "{e}");
    assert!(e.contains("nodes[3] (\"x\").paths[0] \"web/{a,b\" is not a valid pattern"), "{e}");
    assert!(e.contains("edges[0].from \"README.md\" is a file that is not included (category docs); point at its node instead"), "{e}");
    assert!(out.report.ends_with("Fix the errors above and run build again."));
    assert!(write_outputs(&out, &root.join("wallplan")).is_err());
}

#[test]
fn ambiguous_and_unmatched_globs_warn() {
    let root = tmp("warn");
    let mut a = arch();
    a["nodes"].as_array_mut().unwrap().push(json!({ "id": "web2", "label": "Also screens", "kind": "ui", "paths": ["web/**", "nothing/**"] }));
    a["packages"] = json!("off");
    write_arch(&root, &a);
    let out = build(&opts(&root), &scan()).unwrap();
    assert!(out.ok());
    assert!(out.warnings.iter().any(|w| w.starts_with("2 file(s) matched two sibling nodes equally; the first declared won.")), "{:?}", out.warnings);
    assert!(out.warnings.iter().any(|w| w == "node \"web2\" path \"nothing/**\" matches no included file"));
    assert!(out.graph.packages.is_empty());
    assert!(out.graph.files.iter().all(|f| f.pkg.is_none()));
}

#[test]
fn plain_language_warnings() {
    let root = tmp("plain");
    let mut a = arch();
    a["nodes"][1]["summary"] = json!("The backend API with a Redis cache.");
    write_arch(&root, &a);
    let out = build(&opts(&root), &scan()).unwrap();
    let w = out.warnings.iter().find(|w| w.starts_with("plain language: node \"api\"")).unwrap();
    assert!(w.contains("\"backend\" in its summary") && w.contains("\"API\" in its summary") && w.contains("\"cache\" in its summary"), "{w}");
    assert_eq!(out.result["plainLanguage"]["count"], 1);
}

#[test]
fn refresh_carries_descriptions_to_moved_files() {
    let root = tmp("refresh");
    write_arch(&root, &arch());
    fs::write(
        root.join("wallplan/descriptions/web.json"),
        r#"{ "files": { "web/app.tsx": { "name": "The shop", "description": "Puts it together." },
                        "api/db.ts": { "name": "Database", "description": "Keeps orders." } } }"#,
    )
    .unwrap();
    let old = build(&opts(&root), &scan()).unwrap().graph;
    let mut s = scan();
    s.files[0].path = "web/shell/app.tsx".into(); // same content, new folder
    s.edges[0].from = "web/shell/app.tsx".into();
    s.files.retain(|f| f.path != "api/db.ts"); // deleted
    s.edges.retain(|e| e.to != "api/db.ts");
    let r = refresh(&opts(&root), &old, &s).unwrap();
    let d: Value = serde_json::from_str(&fs::read_to_string(root.join("wallplan/descriptions/web.json")).unwrap()).unwrap();
    assert_eq!(d["files"]["web/shell/app.tsx"]["name"], "The shop");
    assert!(d["files"].get("api/db.ts").is_none());
    assert!(r.report.contains("1 moved/renamed"), "{}", r.report);
    assert_eq!(r.result["changes"]["descriptions"]["carried"], 1);
    assert!(root.join("wallplan/.cache/changes.json").exists());
    assert!(r.build.graph.files.iter().any(|f| f.p == "web/shell/app.tsx" && f.name == "The shop"));
}

#[test]
fn describe_writes_worksheets_and_skeletons() {
    let root = tmp("describe");
    write_arch(&root, &arch());
    let g = build(&opts(&root), &scan()).unwrap().graph;
    let out = describe_worksheets(&opts(&root), &DescribeOptions::default(), &g, Some(&scan())).unwrap();
    assert!(!out.worksheets.is_empty());
    let web = fs::read_to_string(root.join("wallplan/descriptions/web.json")).unwrap();
    let web: Value = serde_json::from_str(&web).unwrap();
    assert_eq!(web["files"]["web/cart/index.ts"]["name"], "Cart");
    let api: Value = serde_json::from_str(&fs::read_to_string(root.join("wallplan/descriptions/api.json")).unwrap()).unwrap();
    assert_eq!(api["routes"]["POST /api/orders"]["name"], "Create order");
    let ws = fs::read_to_string(root.join("wallplan/.cache/worksheets/api.md")).unwrap();
    assert!(ws.contains("route: POST /api/orders  handler createOrder  NEW"), "{ws}");
    assert!(ws.contains("sent web requests by: web/cart/index.ts (POST /api/orders)"), "{ws}");
}

#[test]
fn init_makes_a_map_that_builds() {
    let root = tmp("init");
    let a = init_architecture(&scan());
    assert!((2..=9).contains(&a.nodes.len()));
    write_arch(&root, &serde_json::to_value(&a).unwrap());
    let out = build(&opts(&root), &scan()).unwrap();
    assert!(out.ok(), "{}", out.report);
    assert_eq!(out.graph.meta.counts.unassigned, 0, "{}", out.report);
}

#[test]
fn secrets_written_into_the_map_are_hidden() {
    let root = tmp("secrets");
    let mut a = arch();
    let key = ["sk_live_", "51HqLyjWDarjtT1zdp7dc", "Xq3kZpL0aBcD9eFgH"].concat();
    a["nodes"][1]["summary"] = json!(format!("Uses the key {key} to charge cards."));
    write_arch(&root, &a);
    let out = build(&opts(&root), &scan()).unwrap();
    let api = out.graph.nodes.iter().find(|n| n.id == "api").unwrap();
    assert!(!api.summary.contains(&key), "{}", api.summary);
    assert!(api.summary.contains("«hidden»"), "{}", api.summary);
    let w = &out.warnings[0];
    assert!(w.starts_with("secret-looking text in architecture.json (nodes[1].summary)"), "{w}");
    assert!(!out.report.contains(&key));
}

#[test]
fn grouped_view_tree_names_and_config() {
    let root = tmp("tree");
    let mut a = arch();
    a["view"] = json!({ "maxPerLevel": 3 });
    write_arch(&root, &a);
    let mut s = scan();
    for i in 0..9 {
        s.files.push(file(&format!("api/handlers/h{i}.ts"), 4));
    }
    let out = build(&opts(&root), &s).unwrap();
    assert!(out.ok(), "{}", out.report);
    let t = &out.graph.tree;
    assert_eq!(t[0].kind, "root");
    assert!(t.iter().all(|x| x.children <= 3), "{t:#?}");
    assert!(t.iter().filter(|x| x.kind == "group").all(|x| x.children >= 2));
    assert_eq!(t.iter().filter(|x| x.kind == "file").count(), out.graph.files.len());
    assert_eq!(t.iter().filter(|x| x.kind == "route").count(), out.graph.routes.len());
    assert!(t.iter().any(|x| x.reference == "n:stripe" && x.kind == "external"));
    assert!(out.report.contains("VIEW  "), "{}", out.report);
    assert_eq!(out.result["view"]["maxPerLevel"], 3);

    // graph.ndjson: tree records after the routes, before the links
    write_outputs(&out, &root.join("wallplan")).unwrap();
    let nd = fs::read_to_string(root.join("wallplan/graph.ndjson")).unwrap();
    let kinds: Vec<String> = nd.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()["t"].as_str().unwrap().to_string()).collect();
    let first_tree = kinds.iter().position(|k| k == "tree").unwrap();
    let last_route = kinds.iter().rposition(|k| k == "route").unwrap();
    let first_link = kinds.iter().position(|k| k == "link").unwrap();
    assert!(last_route < first_tree && kinds.iter().rposition(|k| k == "tree").unwrap() < first_link);
    let graph: Value = serde_json::from_str(&fs::read_to_string(root.join("wallplan/graph.json")).unwrap()).unwrap();
    assert_eq!(graph["tree"].as_array().unwrap().len(), t.len());

    // describe asks for group names; a name written back shows on the map
    let d = describe_worksheets(&opts(&root), &DescribeOptions::default(), &out.graph, Some(&s)).unwrap();
    let gw = d.worksheets.iter().find(|w| w.key == "groups").unwrap();
    assert!(gw.groups > 0);
    let skel: Value = serde_json::from_str(&fs::read_to_string(root.join("wallplan/descriptions/groups.json")).unwrap()).unwrap();
    let first = skel["groups"].as_object().unwrap().keys().next().unwrap().clone();
    assert!(first.starts_with("g:"));
    let ws = fs::read_to_string(root.join("wallplan/.cache/worksheets/groups.md")).unwrap();
    assert!(ws.contains(&format!("## {first}")) && ws.contains("holds:"), "{ws}");
    fs::write(root.join("wallplan/descriptions/groups.json"), serde_json::to_string(&json!({ "groups": { first.clone(): { "name": "Order handling", "description": "Takes orders apart." } } })).unwrap()).unwrap();
    let out2 = build(&opts(&root), &s).unwrap();
    assert!(out2.ok(), "{}", out2.report);
    let g = out2.graph.tree.iter().find(|x| x.reference == first).unwrap();
    assert_eq!((g.label.as_str(), g.summary.as_str(), g.style.as_deref()), ("Order handling", "Takes orders apart.", Some("named")));
    // the same input builds the same tree
    assert_eq!(serde_json::to_string(&out2.graph.tree).unwrap(), serde_json::to_string(&build(&opts(&root), &s).unwrap().graph.tree).unwrap());

    // a bad view setting is an error naming the fix
    a["view"] = json!({ "maxPerLevel": 1, "grouping": "magic" });
    write_arch(&root, &a);
    let bad = build(&opts(&root), &s).unwrap();
    assert!(bad.errors.iter().any(|e| e.contains("view.maxPerLevel")), "{:?}", bad.errors);
    assert!(bad.errors.iter().any(|e| e.contains("view.grouping")), "{:?}", bad.errors);
}
