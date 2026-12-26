//! The server with a real listener on 127.0.0.1.

use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;
use wallplan_server::{start, Running, ServeOptions};

const GRAPH: &str = r#"{"t":"meta","schema":"wallplan/graph@1","compat":"floorplan/graph@1","meta":{"rootName":"shop"},"project":{"name":"Shop","summary":"a shop"}}
{"t":"node","id":"web","parent":null,"label":"Website","kind":"ui","summary":"the site"}
{"t":"node","id":"api","parent":null,"label":"API","kind":"service","summary":"the server"}
{"t":"package","id":"pkg:api","dir":"api","name":"api","kind":"cargo"}
{"t":"package","id":"pkg:api/db","dir":"api/db","name":"db","kind":"folder","parent":"pkg:api"}
{"t":"file","p":"web/app.js","n":"web","r":null,"l":"javascript","loc":10,"name":"App","d":"the app"}
{"t":"file","p":"api/main.rs","n":"api","r":null,"l":"rust","loc":20,"name":"Main","d":"starts","pkg":"pkg:api"}
{"t":"file","p":"api/db/a.rs","n":"api","r":null,"l":"rust","loc":7,"name":"A","d":"","pkg":"pkg:api/db"}
{"t":"route","f":"api/main.rs","m":"GET","p":"/items","l":4,"h":"items","name":"List items","d":"lists"}
{"t":"tree","ref":"root","parent":null,"type":"root","label":"Shop","order":0,"files":3,"loc":37,"children":2}
{"t":"tree","ref":"n:web","parent":"root","type":"node","label":"Website","order":0,"files":1,"loc":10,"children":1}
{"t":"tree","ref":"f:web/app.js","parent":"n:web","type":"file","label":"App","order":0,"files":1,"loc":10,"children":0}
{"t":"tree","ref":"n:api","parent":"root","type":"node","label":"API","order":1,"files":2,"loc":27,"children":1}
{"t":"tree","ref":"g:n:api|f:api/main.rs","parent":"n:api","type":"group","label":"main.rs and 1 more","summary":"2 files, 27 lines","order":0,"files":2,"loc":27,"children":2,"style":"anchor"}
{"t":"tree","ref":"f:api/main.rs","parent":"g:n:api|f:api/main.rs","type":"file","label":"Main","order":0,"files":1,"loc":20,"children":1}
{"t":"tree","ref":"r:0","parent":"f:api/main.rs","type":"route","label":"List items","order":0,"files":0,"loc":0,"children":0}
{"t":"tree","ref":"pkg:api/db","parent":"g:n:api|f:api/main.rs","type":"package","label":"db","order":1,"files":1,"loc":7,"children":1,"path":"api/db"}
{"t":"tree","ref":"f:api/db/a.rs","parent":"pkg:api/db","type":"file","label":"A","order":0,"files":1,"loc":7,"children":0}
{"t":"link","a":"f:web/app.js","b":"r:0","k":"http","w":1}
{"t":"link","a":"f:web/app.js","b":"f:api/main.rs","k":"http","w":2}
{"t":"link","a":"f:api/main.rs","b":"f:api/db/a.rs","k":"import","w":1}
{"t":"flow","id":"buy","title":"Buying","description":"","steps":[{"ref":"n:web","note":"click"},{"ref":"r:0","note":"list"}]}
{"t":"health","summary":{"high":1,"medium":0,"low":0},"issues":[{"id":"secret:1","kind":"secret","severity":"high","title":"A key","locations":[{"file":"api/main.rs","line":3}]}]}
{"t":"end"}
"#;

struct T {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
    map: std::path::PathBuf,
    srv: Running,
    c: reqwest::Client,
}

async fn setup(engine: Option<wallplan_harness::Engine>) -> T {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let map = root.join("wallplan");
    std::fs::create_dir_all(&map).unwrap();
    std::fs::write(map.join("graph.ndjson"), GRAPH).unwrap();
    let srv = start(ServeOptions {
        root: root.clone(),
        map_dir: map.clone(),
        port: 0,
        engine,
        model: None,
        open_browser: false,
        lan: false,
        stay: false,
    })
    .await
    .unwrap();
    let mut h = HeaderMap::new();
    h.insert(
        "x-wallplan-token",
        HeaderValue::from_str(&srv.token).unwrap(),
    );
    let c = reqwest::Client::builder()
        .default_headers(h)
        .build()
        .unwrap();
    T {
        _dir: dir,
        root,
        map,
        srv,
        c,
    }
}

impl T {
    fn url(&self, p: &str) -> String {
        format!("{}{p}", self.srv.url)
    }
    async fn get(&self, p: &str) -> Value {
        let r = self.c.get(self.url(p)).send().await.unwrap();
        assert_eq!(r.status(), 200, "GET {p}");
        r.json().await.unwrap()
    }
    async fn send(&self, m: reqwest::Method, p: &str, body: Value) -> Value {
        let r = self
            .c
            .request(m.clone(), self.url(p))
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200, "{m} {p}");
        r.json().await.unwrap()
    }
}

/// A raw request, to send headers reqwest won't (a foreign Host).
fn raw(port: u16, host: &str, path: &str, token: &str) -> String {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: {host}\r\nx-wallplan-token: {token}\r\nConnection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

#[tokio::test]
async fn token_host_and_origin_are_checked() {
    let t = setup(None).await;
    let plain = reqwest::Client::new();
    assert_eq!(
        plain
            .get(t.url("/api/board"))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let wrong = plain
        .get(t.url("/api/board"))
        .header("x-wallplan-token", "nope")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 403);
    // Floorplan's header name works too
    let fp = plain
        .get(t.url("/api/board"))
        .header("x-floorplan-token", &t.srv.token)
        .send()
        .await
        .unwrap();
    assert_eq!(fp.status(), 200);
    // meta is open, and says whether the token was right
    let m: Value = plain
        .get(t.url("/api/meta"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(m["token"]["ok"], false);
    assert_eq!(t.get("/api/meta").await["token"]["ok"], true);

    let port = t.srv.port;
    let tok = t.srv.token.clone();
    let (evil, local, good) = tokio::task::spawn_blocking(move || {
        (
            raw(port, &format!("evil.example:{port}"), "/api/board", &tok),
            raw(port, &format!("localhost:{port}"), "/api/board", &tok),
            raw(port, &format!("127.0.0.1:{port}"), "/", ""),
        )
    })
    .await
    .unwrap();
    assert!(evil.starts_with("HTTP/1.1 403"), "{evil}");
    assert!(local.starts_with("HTTP/1.1 200"), "{local}");
    assert!(good.starts_with("HTTP/1.1 200"));
    assert!(
        good.contains("WALLPLAN_BOOT") || good.contains(&t.srv.token),
        "the page carries the boot token"
    );

    let cross =
        t.c.get(t.url("/api/board"))
            .header("origin", "http://evil.example")
            .send()
            .await
            .unwrap();
    assert_eq!(cross.status(), 403);
    let same =
        t.c.get(t.url("/api/board"))
            .header("origin", format!("http://127.0.0.1:{port}"))
            .send()
            .await
            .unwrap();
    assert_eq!(same.status(), 200);
    t.srv.stop().await.unwrap();
}

#[tokio::test]
async fn meta_board_and_file() {
    let t = setup(None).await;
    let m = t.get("/api/meta").await;
    assert_eq!(m["project"]["name"], "Shop");
    assert_eq!(m["counts"]["files"], 3);
    assert_eq!(m["counts"]["routes"], 1);
    assert_eq!(m["health"]["summary"]["high"], 1);
    assert_eq!(m["flows"][0]["steps"][1]["ref"], "r:0");
    assert_eq!(m["server"]["ask"], false);

    let b = t.get("/api/board").await;
    assert_eq!(b["children"].as_array().unwrap().len(), 2);
    assert_eq!(b["children"][0]["ref"], "n:web");
    assert_eq!(b["children"][0]["type"], "node");
    assert_eq!(
        b["links"][0],
        json!({ "a": "n:web", "b": "n:api", "k": "http", "w": 3, "n": 2 })
    );
    let b = t.get("/api/board?ref=n:api").await;
    let refs: Vec<&str> = b["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["ref"].as_str().unwrap())
        .collect();
    assert_eq!(refs, vec!["pkg:api/db", "f:api/main.rs"]);
    assert_eq!(b["crumbs"][1]["label"], "API");
    let r =
        t.c.get(t.url("/api/board?ref=n:nope"))
            .send()
            .await
            .unwrap();
    assert_eq!(r.status(), 404);

    t.send(
        reqwest::Method::POST,
        "/api/edits",
        json!({ "ref": "r:0", "field": "name", "value": "Item list" }),
    )
    .await;
    let edits = t.get("/api/edits").await;
    assert_eq!(edits["edits"][0]["ref"], "r:0");
    assert_eq!(edits["edits"][0]["key"], "GET /items");
    let f = t.get("/api/file?path=api/main.rs").await;
    assert_eq!(f["routes"][0]["label"], "Item list");
    assert_eq!(f["routes"][0]["ref"], "r:0");
    assert_eq!(f["routes"][0]["key"], "GET /items");
    assert_eq!(f["in"].as_array().unwrap().len(), 2);
    let s = t.get("/api/search?q=items").await;
    assert_eq!(s["results"][0]["ref"], "r:0");
    t.srv.stop().await.unwrap();
}

#[tokio::test]
async fn graph_streams_as_ndjson() {
    let t = setup(None).await;
    let r = t.c.get(t.url("/api/graph.ndjson")).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "application/x-ndjson");
    let text = r.text().await.unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines[0]["t"], "meta");
    assert_eq!(lines.last().unwrap()["t"], "end");
    assert_eq!(lines.iter().filter(|l| l["t"] == "file").count(), 3);
    assert!(lines.iter().any(|l| l["t"] == "link" && l["b"] == "r:0"));
    t.srv.stop().await.unwrap();
}

#[tokio::test]
async fn comments_edits_undo_and_events() {
    let t = setup(None).await;
    // listen for changes (the viewer reads SSE through fetch)
    let mut ev = t.c.get(t.url("/api/events")).send().await.unwrap();
    assert_eq!(ev.headers()["content-type"], "text/event-stream");
    let first = ev.chunk().await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&first).contains("hello"));

    let c = t
        .send(
            reqwest::Method::POST,
            "/api/comments",
            json!({ "ref": "n:api", "body": "why?", "author": "ann" }),
        )
        .await;
    let id = c["comment"]["id"].as_i64().unwrap();
    let got = tokio::time::timeout(Duration::from_secs(5), ev.chunk())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(String::from_utf8_lossy(&got).contains("event: changed"));
    t.send(
        reqwest::Method::POST,
        "/api/comments",
        json!({ "ref": "n:api", "body": "legacy", "parent_id": id }),
    )
    .await;
    let list = t.get("/api/comments?ref=n:api").await;
    let list = list["comments"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[1]["parent_id"], id);
    assert_eq!(t.get("/api/board").await["children"][1]["comments"], 1);
    let p = t
        .send(
            reqwest::Method::PATCH,
            "/api/comments",
            json!({ "id": id, "resolved": true }),
        )
        .await;
    assert!(p["comment"]["resolved_at"].is_string());
    t.send(
        reqwest::Method::DELETE,
        "/api/comments",
        json!({ "id": id }),
    )
    .await;
    assert!(t.get("/api/comments?ref=n:api").await["comments"]
        .as_array()
        .unwrap()
        .is_empty());
    let u = t.send(reqwest::Method::POST, "/api/undo", json!({})).await;
    assert_eq!(u["undone"]["action"], "comment.delete");
    assert_eq!(
        t.get("/api/comments?ref=n:api").await["comments"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let e = t
        .send(
            reqwest::Method::POST,
            "/api/edits",
            json!({ "ref": "n:web", "field": "label", "value": "Storefront" }),
        )
        .await;
    assert_eq!(e["card"]["label"], "Storefront");
    assert_eq!(
        t.get("/api/board").await["children"][0]["label"],
        "Storefront"
    );
    t.send(
        reqwest::Method::POST,
        "/api/positions",
        json!({ "board": "root", "ref": "n:web", "x": 5, "y": 6 }),
    )
    .await;
    let b = t.get("/api/board").await;
    assert_eq!(b["children"][0]["pos"], json!({ "x": 5.0, "y": 6.0 }));
    assert_eq!(b["positions"][0]["ref"], "n:web");
    t.send(
        reqwest::Method::DELETE,
        "/api/edits",
        json!({ "ref": "n:web", "field": "label" }),
    )
    .await;
    assert_eq!(t.get("/api/board").await["children"][0]["label"], "Website");
    assert!(
        t.get("/api/history").await["history"]
            .as_array()
            .unwrap()
            .len()
            >= 5
    );

    // Floorplan-shaped flows and dismissals
    let f = t.send(reqwest::Method::POST, "/api/flows", json!({ "flow": { "id": "mine", "title": "Mine", "steps": [{ "ref": "n:web", "note": "" }, { "ref": "n:api", "note": "" }] } })).await;
    assert_eq!(f["flows"][0]["id"], "mine");
    let d = t
        .send(
            reqwest::Method::POST,
            "/api/health/dismissed",
            json!({ "id": "secret:1", "locations": ["api/main.rs:3"], "reason": "test" }),
        )
        .await;
    assert_eq!(d["dismissed"][0]["id"], "secret:1");
    assert_eq!(t.get("/api/meta").await["health"]["summary"]["high"], 0);
    let x =
        t.c.post(t.url("/api/export"))
            .body("{}")
            .send()
            .await
            .unwrap();
    assert_eq!(x.status(), 200);
    assert!(x.headers()["content-disposition"]
        .to_str()
        .unwrap()
        .contains("shop-map.html"));
    drop(ev);
    t.srv.stop().await.unwrap();
}

#[tokio::test]
async fn ask_streams_an_answer_board() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agent.sh");
    std::fs::write(&script, "#!/bin/sh\ncat >/dev/null\necho '{\"title\":\"Items\",\"answer\":\"See [[r:GET /items]]\",\"items\":[{\"id\":\"r:GET /items\",\"note\":\"lists\"},{\"id\":\"f:web/app.js\",\"note\":\"calls it\"}],\"steps\":[],\"followups\":[\"why?\"]}'\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let t = setup(Some(wallplan_harness::Engine::Command(
        script.display().to_string(),
    )))
    .await;
    let r =
        t.c.post(t.url("/api/ask"))
            .body(json!({ "question": "where are items listed?" }).to_string())
            .send()
            .await
            .unwrap();
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    let text = tokio::time::timeout(Duration::from_secs(30), r.text())
        .await
        .unwrap()
        .unwrap();
    assert!(text.contains("event: board"), "{text}");
    let board_line = text
        .lines()
        .skip_while(|l| *l != "event: board")
        .nth(1)
        .unwrap();
    let board: Value = serde_json::from_str(board_line.strip_prefix("data: ").unwrap()).unwrap();
    assert_eq!(board["title"], "Items");
    assert_eq!(board["items"][0]["card"]["label"], "List items");
    assert_eq!(board["items"][0]["ref"], "r:0");
    assert_eq!(board["links"][0]["a"], "f:web/app.js");
    assert!(
        board["session"].is_string(),
        "non-Claude engines get a server-side session"
    );
    assert!(text.contains("event: done"));
    t.srv.stop().await.unwrap();
}

#[tokio::test]
async fn ask_without_engine_says_so() {
    let t = setup(None).await;
    let text =
        t.c.post(t.url("/api/ask"))
            .body(r#"{"question":"hi"}"#)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
    assert!(text.contains("event: error") && text.contains("cli_missing"));
    t.srv.stop().await.unwrap();
}

#[tokio::test]
async fn state_file_running_and_stop() {
    let t = setup(None).await;
    let map = t.map.clone();
    assert!(Path::new(&map.join(".cache/server.json")).exists());
    let m2 = map.clone();
    let url = tokio::task::spawn_blocking(move || wallplan_server::running(&m2))
        .await
        .unwrap();
    assert_eq!(url.as_deref(), Some(t.srv.url.as_str()));
    let m3 = map.clone();
    assert!(
        tokio::task::spawn_blocking(move || wallplan_server::stop(&m3))
            .await
            .unwrap()
            .unwrap()
    );
    tokio::time::timeout(Duration::from_secs(10), t.srv.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(!map.join(".cache/server.json").exists());
    assert!(wallplan_server::running(&map).is_none());
    let _ = t.root;
}

#[tokio::test]
async fn idle_server_stops_itself() {
    let dir = tempfile::tempdir().unwrap();
    let map = dir.path().join("wallplan");
    std::fs::create_dir_all(&map).unwrap();
    std::fs::write(map.join("graph.ndjson"), GRAPH).unwrap();
    let srv = wallplan_server::start_with_idle(
        ServeOptions {
            root: dir.path().into(),
            map_dir: map,
            port: 0,
            engine: None,
            model: None,
            open_browser: false,
            lan: false,
            stay: false,
        },
        Duration::from_millis(300),
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(10), srv.wait())
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn view_and_view_state() {
    let t = setup(None).await;
    let view = |root: Value, open: Vec<&str>| json!({ "root": root, "open": open });
    // the token is required
    let plain = reqwest::Client::new();
    let r = plain
        .post(t.url("/api/view"))
        .body(view(Value::Null, vec![]).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let r = plain.get(t.url("/api/view-state")).send().await.unwrap();
    assert_eq!(r.status(), 403);

    let links = |v: &Value| -> Vec<(String, String, String, u64, u64)> {
        let mut l: Vec<_> = v["links"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| {
                (
                    l["a"].as_str().unwrap().to_string(),
                    l["b"].as_str().unwrap().to_string(),
                    l["k"].as_str().unwrap().to_string(),
                    l["w"].as_u64().unwrap(),
                    l["n"].as_u64().unwrap(),
                )
            })
            .collect();
        l.sort();
        l
    };
    let items = |v: &Value| -> Vec<String> {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["ref"].as_str().unwrap().to_string())
            .collect()
    };

    let top = t
        .send(
            reqwest::Method::POST,
            "/api/view",
            view(Value::Null, vec![]),
        )
        .await;
    assert_eq!(top["root"], Value::Null);
    assert_eq!(top["crumbs"][0]["label"], "Shop");
    assert_eq!(items(&top), vec!["n:web", "n:api"]);
    assert_eq!(top["items"][1]["expandable"], true);
    assert_eq!(top["items"][1]["isOpen"], false);
    assert_eq!(top["items"][1]["depth"], 0);
    assert_eq!(
        links(&top),
        vec![("n:web".into(), "n:api".into(), "http".into(), 3, 2)]
    );

    // opened in place, all the way down to the endpoint
    let v = t
        .send(
            reqwest::Method::POST,
            "/api/view",
            view(
                Value::Null,
                vec![
                    "n:api",
                    "g:n:api|f:api/main.rs",
                    "f:api/main.rs",
                    "f:web/app.js",
                ],
            ),
        )
        .await;
    // (f:web/app.js isn't visible, n:web being closed: ignored)
    assert_eq!(
        items(&v),
        vec![
            "n:web",
            "n:api",
            "g:n:api|f:api/main.rs",
            "f:api/main.rs",
            "r:0",
            "pkg:api/db"
        ]
    );
    let route = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["ref"] == "r:0")
        .unwrap();
    assert_eq!(route["key"], "GET /items");
    assert_eq!(route["parent"], "f:api/main.rs");
    assert_eq!(route["depth"], 3);
    assert_eq!(
        v["open"],
        json!(["n:api", "g:n:api|f:api/main.rs", "f:api/main.rs"])
    );
    assert_eq!(
        links(&v),
        vec![
            (
                "f:api/main.rs".into(),
                "pkg:api/db".into(),
                "import".into(),
                1,
                1
            ),
            ("n:web".into(), "f:api/main.rs".into(), "http".into(), 2, 1),
            ("n:web".into(), "r:0".into(), "http".into(), 1, 1),
        ]
    );

    // zoomed into the API: crumbs, and links leaving it are dropped
    let z = t
        .send(
            reqwest::Method::POST,
            "/api/view",
            view(json!("n:api"), vec!["g:n:api|f:api/main.rs"]),
        )
        .await;
    assert_eq!(z["root"]["ref"], "n:api");
    assert_eq!(z["crumbs"].as_array().unwrap().len(), 2);
    assert_eq!(
        links(&z),
        vec![(
            "f:api/main.rs".into(),
            "pkg:api/db".into(),
            "import".into(),
            1,
            1
        )]
    );
    // reveal: opens the way down to a card
    let rv = t
        .send(
            reqwest::Method::POST,
            "/api/view",
            json!({ "root": null, "open": [], "reveal": "f:api/db/a.rs" }),
        )
        .await;
    assert!(items(&rv).contains(&"f:api/db/a.rs".to_string()));
    // an unknown zoom target is a 404
    let r =
        t.c.post(t.url("/api/view"))
            .body(view(json!("n:nope"), vec![]).to_string())
            .send()
            .await
            .unwrap();
    assert_eq!(r.status(), 404);

    // groups take edits and comments like any card
    let e = t
        .send(
            reqwest::Method::POST,
            "/api/edits",
            json!({ "ref": "g:n:api|f:api/main.rs", "field": "label", "value": "Server code" }),
        )
        .await;
    assert_eq!(e["card"]["label"], "Server code");
    t.send(
        reqwest::Method::POST,
        "/api/comments",
        json!({ "ref": "g:n:api|f:api/main.rs", "body": "split this?" }),
    )
    .await;
    let v = t
        .send(
            reqwest::Method::POST,
            "/api/view",
            view(Value::Null, vec!["n:api"]),
        )
        .await;
    let g = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "group")
        .unwrap();
    assert_eq!(g["label"], "Server code");
    assert_eq!(g["edited"], json!(["label"]));
    assert_eq!(g["comments"], 1);

    // view state: saved per zoom target, read back
    let none = t.get("/api/view-state").await;
    assert_eq!(none["open"], Value::Null);
    let ok = t
        .send(
            reqwest::Method::POST,
            "/api/view-state",
            json!({ "root": null, "open": ["n:api", "g:n:api|f:api/main.rs"] }),
        )
        .await;
    assert_eq!(ok["ok"], true);
    t.send(
        reqwest::Method::POST,
        "/api/view-state",
        json!({ "root": "n:api", "open": ["f:api/main.rs"] }),
    )
    .await;
    assert_eq!(
        t.get("/api/view-state").await["open"],
        json!(["n:api", "g:n:api|f:api/main.rs"])
    );
    assert_eq!(
        t.get("/api/view-state?root=n:api").await["open"],
        json!(["f:api/main.rs"])
    );
    let r =
        t.c.post(t.url("/api/view-state"))
            .body(json!({ "root": null }).to_string())
            .send()
            .await
            .unwrap();
    assert_eq!(r.status(), 400);
    // not in undo history
    let h = t.get("/api/history").await;
    assert!(h["history"]
        .as_array()
        .unwrap()
        .iter()
        .all(|x| !x["action"].as_str().unwrap().starts_with("view")));
    t.srv.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn home_network_mode_takes_addresses_but_not_other_domains() {
    let dir = tempfile::tempdir().unwrap();
    let map = dir.path().join("wallplan");
    std::fs::create_dir_all(&map).unwrap();
    std::fs::write(map.join("graph.ndjson"), GRAPH).unwrap();
    let opts = |lan| ServeOptions {
        root: dir.path().to_path_buf(),
        map_dir: map.clone(),
        port: 0,
        engine: None,
        model: None,
        open_browser: false,
        lan,
        stay: true,
    };
    let srv = start(opts(true)).await.unwrap();
    let ok = |r: &str| r.starts_with("HTTP/1.1 200");
    // another device opens it by the machine's address (here the request comes over loopback, which is private)
    assert!(ok(&raw(
        srv.port,
        &format!("192.168.1.20:{}", srv.port),
        "/api/board",
        &srv.token
    )));
    assert!(ok(&raw(
        srv.port,
        &format!("[fd00::5]:{}", srv.port),
        "/api/board",
        &srv.token
    )));
    assert!(ok(&raw(
        srv.port,
        &format!("127.0.0.1:{}", srv.port),
        "/api/board",
        &srv.token
    )));
    // a domain someone else controls (DNS rebinding) and a wrong port are still refused
    assert!(raw(
        srv.port,
        &format!("evil.example:{}", srv.port),
        "/api/board",
        &srv.token
    )
    .starts_with("HTTP/1.1 403"));
    assert!(raw(srv.port, "192.168.1.20:1", "/api/board", &srv.token).starts_with("HTTP/1.1 403"));
    srv.stop().await.unwrap();

    // without --lan, an address in the Host header is refused as before
    let srv = start(opts(false)).await.unwrap();
    assert!(raw(
        srv.port,
        &format!("192.168.1.20:{}", srv.port),
        "/api/board",
        &srv.token
    )
    .starts_with("HTTP/1.1 403"));
    srv.stop().await.unwrap();
}

#[test]
fn private_addresses() {
    use wallplan_server::is_private;
    for ip in [
        "127.0.0.1",
        "10.0.0.8",
        "172.16.4.1",
        "172.31.255.1",
        "192.168.1.20",
        "169.254.3.3",
        "100.101.102.103",
        "::1",
        "fd12::1",
        "fe80::1",
        "::ffff:192.168.0.9",
    ] {
        assert!(is_private(ip.parse().unwrap()), "{ip}");
    }
    for ip in [
        "8.8.8.8",
        "172.32.0.1",
        "100.128.0.1",
        "1.1.1.1",
        "2606:4700::1111",
        "::ffff:8.8.8.8",
    ] {
        assert!(!is_private(ip.parse().unwrap()), "{ip}");
    }
}
