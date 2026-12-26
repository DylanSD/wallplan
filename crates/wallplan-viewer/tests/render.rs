//! Renders both kinds of page and checks every placeholder was filled and the policy is in place.
//! The rendered pages are also written to CARGO_TARGET_TMPDIR, for checking them in a browser or with node.

use wallplan_viewer::{asset, render, Page};

const SAMPLE: &str = include_str!("fixtures/sample-graph.json");

fn csp(html: &str) -> &str {
    let at = html.find("http-equiv=\"Content-Security-Policy\"").expect("a Content-Security-Policy meta tag");
    let c = html[at..].find("content=\"").unwrap() + at + 9;
    let e = html[c..].find('"').unwrap() + c;
    &html[c..e]
}

fn no_placeholders(html: &str) {
    for p in ["__FLOORPLAN_", "/*__", "<!--__", "__WALLPLAN_"] {
        assert!(!html.contains(p), "placeholder {p} left in the page");
    }
}

fn save(name: &str, html: &str) {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("wallplan-viewer");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(name), html).unwrap();
}

#[test]
fn self_contained_page() {
    let html = render(&Page { title: "Fastify sample app map", boot_json: r#"{"server":false}"#, inline_graph_json: Some(SAMPLE) });
    no_placeholders(&html);
    let policy = csp(&html);
    assert!(policy.contains("script-src 'sha256-"), "{policy}");
    assert!(policy.contains("connect-src 'none'"), "{policy}");
    assert!(policy.contains("default-src 'none'"));
    // the CSP sits right after the charset, before any script
    assert!(html.find("Content-Security-Policy").unwrap() < html.find("<script").unwrap());
    assert!(html.contains("window.FLOORPLAN = {\"schema\""));
    assert!(html.contains("window.WALLPLAN_BOOT = {\"server\":false}"));
    assert!(html.contains("<title>Fastify sample app map</title>"));
    assert!(html.contains("@font-face{font-family:\"Inter\""));
    assert!(html.contains("(window.WALLPLAN_EXT = window.WALLPLAN_EXT || []).push(function () {"));
    // every inline script is in the policy (one hash per distinct body)
    let scripts = html.matches("<script>").count();
    assert!(policy.matches("'sha256-").count() >= scripts - 1 && scripts > 10, "{scripts} scripts");
    assert!(!html.contains("haydenschmitty/floorplan#install"));
    assert!(html.contains("Based on <a href=\"https://github.com/haydenschmitty/floorplan\""));
    save("self-contained.html", &html);
}

#[test]
fn live_page() {
    let html = render(&Page { title: "x <map>", boot_json: r#"{"server":true,"token":"t0k</script>","api":"/api","engine":"pi"}"#, inline_graph_json: None });
    no_placeholders(&html);
    let policy = csp(&html);
    assert!(policy.contains("connect-src 'self'"), "{policy}");
    assert!(html.contains("window.FLOORPLAN = null;"));
    assert!(html.contains("<title>x &lt;map&gt;</title>"));
    // data can't end its script block
    assert!(html.contains(r#""token":"t0k\u003c/script\u003e""#));
    save("live.html", &html);
}

#[test]
fn bad_boot_json_is_self_contained() {
    let html = render(&Page { title: "t", boot_json: "not json", inline_graph_json: None });
    assert!(csp(&html).contains("connect-src 'none'"));
}

#[test]
fn licenses_ship_with_the_vendored_files() {
    assert!(std::str::from_utf8(asset("vendor/elkjs-LICENSE.md").unwrap().0).unwrap().contains("Eclipse Public License"));
    assert!(std::str::from_utf8(asset("vendor/fonts/inter-LICENSE.txt").unwrap().0).unwrap().contains("SIL Open Font License"));
    assert!(std::str::from_utf8(asset("FLOORPLAN-LICENSE").unwrap().0).unwrap().contains("Hayden Smith"));
}

/// The sample with nested packages added: api > routes > buildings, and a web package that a part is made from.
#[test]
fn page_with_packages() {
    let mut g: serde_json::Value = serde_json::from_str(SAMPLE).unwrap();
    let pk = |id: &str, name: &str, parent: Option<&str>| serde_json::json!({ "id": id, "dir": &id[4..], "name": name, "kind": "python", "parent": parent });
    g["packages"] = serde_json::json!([
        pk("pkg:api", "api", None), pk("pkg:api/src/routes", "routes", Some("pkg:api")), pk("pkg:api/src/routes/buildings", "buildings", Some("pkg:api/src/routes")),
        pk("pkg:web", "web", None),
    ]);
    for n in g["nodes"].as_array_mut().unwrap() {
        if n["id"] == "web" {
            n["package"] = "pkg:web".into();
        }
    }
    for f in g["files"].as_array_mut().unwrap() {
        let p = f["p"].as_str().unwrap().to_string();
        f["pkg"] = if p.starts_with("api/src/routes/buildings/") { "pkg:api/src/routes/buildings" } else if p.starts_with("api/src/routes/") { "pkg:api/src/routes" } else if p.starts_with("api/") { "pkg:api" } else { "pkg:web" }.into();
    }
    let json = serde_json::to_string(&g).unwrap();
    let html = render(&Page { title: "packages", boot_json: r#"{"server":false}"#, inline_graph_json: Some(&json) });
    no_placeholders(&html);
    assert!(html.contains("\"pkg:api/src/routes/buildings\""));
    save("packages.html", &html);
}
