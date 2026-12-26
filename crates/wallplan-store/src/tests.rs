use crate::Store;

/// A small graph: two top nodes, a child node, packages, a big node with folder chips, a route.
pub(crate) fn fixture() -> String {
    let mut s = String::new();
    let mut line = |l: &str| {
        s.push_str(l);
        s.push('\n');
    };
    line(
        r#"{"t":"meta","schema":"wallplan/graph@1","compat":"floorplan/graph@1","meta":{"rootName":"shop"},"project":{"name":"Shop","summary":"a shop"}}"#,
    );
    line(
        r#"{"t":"node","id":"web","parent":null,"label":"Website","kind":"ui","summary":"the site"}"#,
    );
    line(
        r#"{"t":"node","id":"api","parent":null,"label":"API","kind":"service","summary":"the server"}"#,
    );
    line(
        r#"{"t":"node","id":"handlers","parent":"api","label":"Handlers","kind":"module","summary":"requests"}"#,
    );
    line(
        r#"{"t":"node","id":"big","parent":null,"label":"Big","kind":"module","summary":"many files"}"#,
    );
    line(r#"{"t":"package","id":"pkg:api","dir":"api","name":"api","kind":"cargo"}"#);
    line(
        r#"{"t":"package","id":"pkg:api/db","dir":"api/db","name":"db","kind":"folder","parent":"pkg:api"}"#,
    );
    line(
        r#"{"t":"file","p":"web/app.js","n":"web","r":null,"l":"javascript","loc":10,"name":"App","d":"the app"}"#,
    );
    line(
        r#"{"t":"file","p":"web/util.js","n":"web","r":null,"l":"javascript","loc":5,"name":"Util","d":"helpers"}"#,
    );
    line(
        r#"{"t":"file","p":"api/main.rs","n":"api","r":null,"l":"rust","loc":20,"name":"Main","d":"starts","pkg":"pkg:api"}"#,
    );
    line(
        r#"{"t":"file","p":"api/db/a.rs","n":"api","r":null,"l":"rust","loc":7,"name":"A","d":"","pkg":"pkg:api/db"}"#,
    );
    line(
        r#"{"t":"file","p":"api/db/b.rs","n":"api","r":null,"l":"rust","loc":8,"name":"B","d":"","pkg":"pkg:api/db"}"#,
    );
    line(
        r#"{"t":"file","p":"api/handlers/h1.rs","n":"handlers","r":null,"l":"rust","loc":30,"name":"H1","d":"","pkg":"pkg:api"}"#,
    );
    line(
        r#"{"t":"file","p":"api/handlers/h2.rs","n":"handlers","r":null,"l":"rust","loc":3,"name":"H2","d":"","pkg":"pkg:api"}"#,
    );
    for d in ["a", "b"] {
        for i in 0..15 {
            line(&format!(
                r#"{{"t":"file","p":"big/{d}/f{i}.js","n":"big","r":null,"l":"javascript","loc":1}}"#
            ));
        }
    }
    line(r#"{"t":"file","p":"big/x.js","n":"big","r":null,"l":"javascript","loc":1}"#);
    line(
        r#"{"t":"route","f":"api/handlers/h1.rs","m":"GET","p":"/items","l":4,"h":"items","name":"List items","d":"lists"}"#,
    );
    line(
        r#"{"t":"link","a":"f:web/app.js","b":"f:api/handlers/h1.rs","k":"http","w":1,"labels":["GET /items"]}"#,
    );
    line(r#"{"t":"link","a":"f:web/app.js","b":"r:0","k":"http","w":1}"#);
    line(r#"{"t":"link","a":"f:web/app.js","b":"f:web/util.js","k":"import","w":2}"#);
    line(r#"{"t":"link","a":"f:api/main.rs","b":"f:api/db/a.rs","k":"import","w":1}"#);
    line(r#"{"t":"link","a":"f:api/main.rs","b":"f:api/db/b.rs","k":"import","w":1}"#);
    line(r#"{"t":"link","a":"f:api/handlers/h1.rs","b":"f:api/db/a.rs","k":"import","w":3}"#);
    line(r#"{"t":"link","a":"f:big/a/f0.js","b":"f:big/b/f0.js","k":"import","w":1}"#);
    line(r#"{"t":"link","a":"f:big/a/f1.js","b":"f:big/b/f1.js","k":"import","w":1}"#);
    line(r#"{"t":"link","a":"f:big/x.js","b":"f:big/a/f1.js","k":"import","w":1}"#);
    line(r#"{"t":"link","a":"n:web","b":"n:api","k":"http","w":1,"label":"calls"}"#);
    line(
        r#"{"t":"flow","id":"buy","title":"Buying","description":"","steps":[{"ref":"n:web","note":"click"},{"ref":"r:0","note":"list"}]}"#,
    );
    line(r#"{"t":"tour","ref":"n:web","title":"Site","note":"start here"}"#);
    line(
        r#"{"t":"health","summary":{"high":1,"medium":0,"low":1},"issues":[{"id":"secret:1","kind":"secret","severity":"high","title":"A key","locations":[{"file":"api/main.rs","line":3}]},{"id":"unused:big","kind":"unused-file","severity":"low","title":"unused","locations":[{"file":"big/x.js","line":1}]}],"checked":["secrets"]}"#,
    );
    line(r#"{"t":"end"}"#);
    s
}

fn store() -> Store {
    let mut s = Store::open_in_memory().unwrap();
    s.import_graph(fixture().as_bytes()).unwrap();
    s
}

fn refs(b: &crate::Board) -> Vec<&str> {
    b.children.iter().map(|c| c.r#ref.as_str()).collect()
}

fn link<'a>(b: &'a crate::Board, a: &str, bb: &str, k: &str) -> Option<&'a crate::BoardLink> {
    b.links.iter().find(|l| l.a == a && l.b == bb && l.k == k)
}

#[test]
fn import_counts() {
    let mut s = Store::open_in_memory().unwrap();
    let st = s.import_graph(fixture().as_bytes()).unwrap();
    assert_eq!(
        (st.nodes, st.packages, st.files, st.routes, st.links),
        (4, 2, 38, 1, 10)
    );
    assert_eq!(st.unresolved, 0);
    assert!(s.has_graph().unwrap());
    assert_eq!(s.schema_version().unwrap(), 3);
}

#[test]
fn top_board_aggregates_child_subtrees() {
    let s = store();
    let b = s.board(None).unwrap();
    assert_eq!(refs(&b), vec!["n:web", "n:api", "n:big"]);
    // app.js -> h1.rs, app.js -> GET /items (in h1.rs), and the drawn node edge web -> api
    let l = link(&b, "n:web", "n:api", "http").expect("web -> api");
    assert_eq!((l.w, l.n), (3, 3));
    assert!(link(&b, "n:web", "n:web", "import").is_none());
    let api = &b.children[1];
    assert_eq!((api.files, api.loc), (5, 68));
    assert_eq!(b.crumbs.len(), 1);
    assert_eq!(b.crumbs[0].label, "Shop");
}

#[test]
fn node_board_with_packages() {
    let s = store();
    let b = s.board(Some("n:api")).unwrap();
    // pkg:api holds all of api's own files, so it isn't drawn; pkg:api/db is
    assert_eq!(refs(&b), vec!["n:handlers", "pkg:api/db", "f:api/main.rs"]);
    let db = b.children.iter().find(|c| c.r#ref == "pkg:api/db").unwrap();
    assert_eq!((db.files, db.loc, db.kind_of), (2, 15, "package"));
    assert_eq!(db.open.as_deref(), Some("pkg:api/db@n:api"));
    let l = link(&b, "f:api/main.rs", "pkg:api/db", "import").unwrap();
    assert_eq!((l.w, l.n), (2, 2));
    let l = link(&b, "n:handlers", "pkg:api/db", "import").unwrap();
    assert_eq!(l.w, 3);
    assert_eq!(
        b.crumbs
            .iter()
            .map(|c| c.label.as_str())
            .collect::<Vec<_>>(),
        vec!["Shop", "API"]
    );

    let p = s.board(Some("pkg:api/db@n:api")).unwrap();
    assert_eq!(refs(&p), vec!["f:api/db/a.rs", "f:api/db/b.rs"]);
    assert_eq!(p.node.as_ref().unwrap().files, 2);
    assert_eq!(p.crumbs.last().unwrap().label, "db");

    let h = s.board(Some("n:handlers")).unwrap();
    let h1 = h
        .children
        .iter()
        .find(|c| c.r#ref == "f:api/handlers/h1.rs")
        .unwrap();
    assert_eq!(h1.open.as_deref(), Some("f:api/handlers/h1.rs"));
    let f = s.board(Some("f:api/handlers/h1.rs")).unwrap();
    assert_eq!(refs(&f), vec!["r:GET /items"]);
    assert_eq!(f.children[0].label, "List items");
}

#[test]
fn folder_chips() {
    let s = store();
    let b = s.board(Some("n:big")).unwrap();
    assert_eq!(
        refs(&b),
        vec!["d:n:big|big/a", "d:n:big|big/b", "f:big/x.js"]
    );
    assert_eq!(b.children[0].files, 15);
    assert_eq!(b.children[0].label, "big/a/");
    let l = link(&b, "d:n:big|big/a", "d:n:big|big/b", "import").unwrap();
    assert_eq!(l.w, 2);
    assert!(link(&b, "f:big/x.js", "d:n:big|big/a", "import").is_some());
    let d = s.board(Some("d:n:big|big/a")).unwrap();
    assert_eq!(d.children.len(), 15);
    assert_eq!(d.node.as_ref().unwrap().files, 15);
    assert!(d.links.is_empty());
    assert_eq!(d.crumbs.last().unwrap().label, "big/a/");
}

#[test]
fn edits_apply_and_survive_reimport() {
    let mut s = store();
    s.set_edit("n:web", "label", "Storefront").unwrap();
    s.set_edit("f:web/app.js", "description", "boots the storefront")
        .unwrap();
    s.set_edit("r:0", "name", "Items").unwrap(); // index refs become stable keys
    s.set_edit("f:gone.js", "name", "Gone").unwrap();
    assert!(s.set_edit("n:web", "colour", "red").is_err());
    s.import_graph(fixture().as_bytes()).unwrap();
    let b = s.board(None).unwrap();
    assert_eq!(b.children[0].label, "Storefront");
    assert_eq!(b.children[0].edited, vec!["label"]);
    assert_eq!(b.children[0].data.as_ref().unwrap()["label"], "Storefront");
    let w = s.board(Some("n:web")).unwrap();
    assert_eq!(w.children[0].summary, "boots the storefront");
    assert_eq!(w.crumbs[1].label, "Storefront");
    let f = s.board(Some("f:api/handlers/h1.rs")).unwrap();
    assert_eq!(f.children[0].label, "Items");
    let orphans = s.orphan_edits().unwrap();
    assert_eq!(orphans.len(), 1);
    assert_eq!(orphans[0].r#ref, "f:gone.js");
    // and in the streamed graph
    let mut out = Vec::new();
    s.write_graph_ndjson(&mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains(r#""label":"Storefront""#));
    assert!(text.contains(r#""d":"boots the storefront""#));
}

#[test]
fn undo_reverts_last_change() {
    let mut s = store();
    s.set_edit("n:web", "label", "One").unwrap();
    s.set_edit("n:web", "label", "Two").unwrap();
    s.set_positions("root", &[("n:web".into(), 10.0, 20.0)])
        .unwrap();
    assert_eq!(
        s.board(None).unwrap().children[0].pos,
        Some(crate::board::Pos { x: 10.0, y: 20.0 })
    );
    let h = s.undo().unwrap().unwrap();
    assert_eq!(h.action, "position.set");
    assert_eq!(s.board(None).unwrap().children[0].pos, None);
    s.undo().unwrap();
    assert_eq!(s.board(None).unwrap().children[0].label, "One");
    s.undo().unwrap();
    assert_eq!(s.board(None).unwrap().children[0].label, "Website");
    assert!(s.undo().unwrap().is_none());
    let hist = s.history(10).unwrap();
    assert_eq!(hist.len(), 3);
    assert!(hist.iter().all(|h| h.undone_at.is_some()));
}

#[test]
fn comment_threads() {
    let mut s = store();
    let c = s
        .add_comment("n:api", None, "ann", "why is this here?")
        .unwrap();
    let r = s
        .add_comment("ignored", Some(c.id), "bob", "legacy")
        .unwrap();
    assert_eq!(r.r#ref, "n:api");
    s.add_comment("n:web", None, "ann", "nice").unwrap();
    assert!(s.add_comment("n:web", None, "ann", "  ").is_err());
    let threads = s.comments(Some("n:api"), false).unwrap();
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].replies.len(), 1);
    assert_eq!(s.board(None).unwrap().children[1].comments, 1);

    s.update_comment(c.id, None, Some(true)).unwrap();
    assert!(s.comments(Some("n:api"), false).unwrap().is_empty());
    assert_eq!(s.comments(Some("n:api"), true).unwrap().len(), 1);
    assert_eq!(s.board(None).unwrap().children[1].comments, 0);
    s.update_comment(c.id, Some("why?"), Some(false)).unwrap();
    assert_eq!(s.comments(Some("n:api"), false).unwrap()[0].body, "why?");

    s.delete_comment(c.id).unwrap();
    assert!(
        s.comment(r.id).unwrap().is_none(),
        "replies go with their thread"
    );
    s.undo().unwrap();
    let threads = s.comments(Some("n:api"), true).unwrap();
    assert_eq!(threads[0].replies.len(), 1);
    // survives a re-import
    s.import_graph(fixture().as_bytes()).unwrap();
    assert_eq!(s.comments(None, true).unwrap().len(), 2);
}

#[test]
fn flows_dismissals_and_meta() {
    let mut s = store();
    s.save_flow(&serde_json::json!({"id":"mine","title":"Mine","steps":[{"ref":"n:web","note":"a"},{"ref":"r:0","note":"b"}]})).unwrap();
    assert_eq!(
        s.user_flows().unwrap()[0]["steps"][1]["ref"],
        "r:GET /items"
    );
    s.dismiss(&serde_json::json!({"id":"secret:1","severity":"high","locations":["api/main.rs:3"],"reason":"test key"})).unwrap();
    let m = s.meta_summary().unwrap();
    assert_eq!(m["project"]["name"], "Shop");
    assert_eq!(m["counts"]["files"], 38);
    assert_eq!(m["health"]["summary"]["high"], 0);
    assert_eq!(m["health"]["summary"]["low"], 1);
    assert_eq!(m["flows"].as_array().unwrap().len(), 2);
    assert_eq!(m["packages"]["top"][0]["files"], 5);
    s.undismiss("secret:1").unwrap();
    assert_eq!(s.meta_summary().unwrap()["health"]["summary"]["high"], 1);
    s.delete_flow("mine").unwrap();
    assert_eq!(s.user_flows().unwrap().len(), 0);
}

#[test]
fn graph_round_trips() {
    let s = store();
    let mut out = Vec::new();
    s.write_graph_ndjson(&mut out).unwrap();
    let text = String::from_utf8(out.clone()).unwrap();
    // route refs back in Floorplan's form
    assert!(text.contains(r#""b":"r:0""#));
    assert!(text.lines().next().unwrap().starts_with(r#"{"t":"meta""#));
    let mut s2 = Store::open_in_memory().unwrap();
    let st = s2.import_graph(&out[..]).unwrap();
    assert_eq!(
        (st.nodes, st.files, st.links, st.routes, st.issues),
        (4, 38, 10, 1, 2)
    );
    assert_eq!(s2.board(None).unwrap(), s.board(None).unwrap());

    let mut doc = Vec::new();
    s.write_graph_json(&mut doc).unwrap();
    let g: serde_json::Value = serde_json::from_slice(&doc).unwrap();
    assert_eq!(g["schema"], "wallplan/graph@1");
    assert_eq!(g["files"].as_array().unwrap().len(), 38);
    assert_eq!(g["health"]["issues"].as_array().unwrap().len(), 2);
    assert_eq!(g["screens"].as_array().unwrap().len(), 0);
}

#[test]
fn search_and_file_detail() {
    let mut s = store();
    let hits = s.search("items", 10).unwrap();
    assert_eq!(hits[0].r#ref, "r:GET /items");
    s.set_edit("n:big", "label", "Warehouse").unwrap();
    assert!(s
        .search("warehouse", 10)
        .unwrap()
        .iter()
        .any(|h| h.r#ref == "n:big"));
    let d = s.file_detail("web/app.js").unwrap().unwrap();
    assert_eq!(d["out"].as_array().unwrap().len(), 3);
    let d = s.file_detail("api/handlers/h1.rs").unwrap().unwrap();
    assert_eq!(
        d["in"].as_array().unwrap().len(),
        2,
        "the call to its route counts"
    );
    assert!(s.file_detail("nope").unwrap().is_none());
}

#[test]
fn floorplan_data_copied_on_first_open() {
    let dir = tempfile::tempdir().unwrap();
    let fp = dir.path().join("floorplan");
    std::fs::create_dir_all(&fp).unwrap();
    std::fs::write(fp.join("custom-flows.json"), r#"{"flows":[{"id":"f1","title":"T","steps":[{"ref":"n:web","note":""},{"ref":"n:api","note":""}],"createdAt":"2026-01-01T00:00:00.000Z"}]}"#).unwrap();
    std::fs::write(fp.join("health-dismissed.json"), "\u{feff}{\"dismissed\":[{\"id\":\"secret:1\",\"locations\":[\"api/main.rs:3\"],\"reason\":\"ok\",\"at\":\"2026-01-02T00:00:00.000Z\"}]}").unwrap();
    let s = Store::open(&dir.path().join("wallplan").join("wallplan.db")).unwrap();
    assert_eq!(s.user_flows().unwrap().len(), 1);
    assert_eq!(s.dismissals().unwrap()[0].at, "2026-01-02T00:00:00.000Z");
    assert!(
        s.history(10).unwrap().is_empty(),
        "copying in is not an undoable change"
    );
    drop(s);
    // a second open doesn't copy again
    let mut s = Store::open(&dir.path().join("wallplan").join("wallplan.db")).unwrap();
    s.delete_flow("f1").unwrap();
    drop(s);
    let s = Store::open(&dir.path().join("wallplan").join("wallplan.db")).unwrap();
    assert!(s.user_flows().unwrap().is_empty());
}
