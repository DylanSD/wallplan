//! An in-process stand-in for nasd (the endpoints wallplan uses), for tests: files in memory, the same status
//! codes, an ETag per write, and a switch that makes it fail like a NAS that's down.

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const KEY: &str = "test-key-not-real";

#[derive(Clone)]
pub struct MockFile {
    pub data: Vec<u8>,
    pub etag: String,
    pub modified: String,
}

#[derive(Default)]
pub struct Inner {
    pub files: Mutex<BTreeMap<String, MockFile>>,
    pub dirs: Mutex<BTreeSet<String>>,
    pub down: AtomicBool,
    pub writes: AtomicU64,
    pub requests: AtomicU64,
}

pub struct Mock {
    pub url: String,
    pub inner: Arc<Inner>,
}

impl Mock {
    pub fn config(&self) -> wallplan_nas::Config {
        wallplan_nas::Config { url: self.url.clone(), key: KEY.into() }
    }
    pub fn nas(&self) -> wallplan_nas::Nas {
        wallplan_nas::Nas::new(&self.config()).unwrap()
    }
    pub fn paths(&self) -> Vec<String> {
        self.inner.files.lock().unwrap().keys().cloned().collect()
    }
    pub fn read(&self, p: &str) -> Option<Vec<u8>> {
        self.inner.files.lock().unwrap().get(p).map(|f| f.data.clone())
    }
    pub fn write(&self, p: &str, data: &[u8]) {
        put_file(&self.inner, p, data.to_vec());
    }
}

fn err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "error": msg }))).into_response()
}

fn clean(p: &str) -> Result<String, Response> {
    let p = p.trim_matches('/');
    if p.split('/').any(|s| s == "..") {
        return Err(err(StatusCode::BAD_REQUEST, "bad path"));
    }
    Ok(p.to_string())
}

fn parents(p: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let parts: Vec<&str> = p.split('/').collect();
    for s in &parts[..parts.len().saturating_sub(1)] {
        if !cur.is_empty() {
            cur.push('/');
        }
        cur.push_str(s);
        out.push(cur.clone());
    }
    out
}

fn put_file(inner: &Inner, p: &str, data: Vec<u8>) {
    let n = inner.writes.fetch_add(1, Ordering::SeqCst);
    let mut dirs = inner.dirs.lock().unwrap();
    for d in parents(p) {
        dirs.insert(d);
    }
    inner.files.lock().unwrap().insert(
        p.to_string(),
        MockFile { etag: format!("{:x}-{}", data.len(), n), modified: format!("write {n}"), data },
    );
}

type Q = Query<HashMap<String, String>>;
type S = State<Arc<Inner>>;

fn gate(inner: &Inner, h: &HeaderMap) -> Result<(), Response> {
    inner.requests.fetch_add(1, Ordering::Relaxed);
    if inner.down.load(Ordering::SeqCst) {
        return Err(err(StatusCode::BAD_GATEWAY, "NAS problem"));
    }
    let ok = h.get("authorization").and_then(|v| v.to_str().ok()) == Some(&format!("Bearer {KEY}"));
    if !ok {
        return Err(err(StatusCode::UNAUTHORIZED, "missing or unknown key"));
    }
    Ok(())
}

fn exists_dir(inner: &Inner, p: &str) -> bool {
    p.is_empty() || inner.dirs.lock().unwrap().contains(p)
}

async fn ls(State(s): S, h: HeaderMap, Query(q): Q) -> Response {
    if let Err(r) = gate(&s, &h) {
        return r;
    }
    let p = match clean(q.get("path").map(String::as_str).unwrap_or("")) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !exists_dir(&s, &p) {
        return err(StatusCode::NOT_FOUND, "not found");
    }
    let prefix = if p.is_empty() { String::new() } else { format!("{p}/") };
    let direct = |k: &String| k.strip_prefix(&prefix).filter(|r| !r.is_empty() && !r.contains('/')).map(String::from);
    let mut out = Vec::new();
    for d in s.dirs.lock().unwrap().iter() {
        if let Some(n) = direct(d) {
            out.push(json!({ "name": n, "dir": true, "size": null, "modified": "" }));
        }
    }
    for (k, f) in s.files.lock().unwrap().iter() {
        if let Some(n) = direct(k) {
            out.push(json!({ "name": n, "dir": false, "size": f.data.len(), "modified": f.modified }));
        }
    }
    Json(out).into_response()
}

async fn stat(State(s): S, h: HeaderMap, Query(q): Q) -> Response {
    if let Err(r) = gate(&s, &h) {
        return r;
    }
    let p = match clean(q.get("path").map(String::as_str).unwrap_or("")) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Some(f) = s.files.lock().unwrap().get(&p) {
        return Json(json!({ "path": format!("/{p}"), "dir": false, "size": f.data.len(), "modified": f.modified })).into_response();
    }
    if exists_dir(&s, &p) {
        return Json(json!({ "path": format!("/{p}"), "dir": true, "size": null, "modified": "" })).into_response();
    }
    err(StatusCode::NOT_FOUND, "not found")
}

async fn file_get(State(s): S, h: HeaderMap, Query(q): Q) -> Response {
    if let Err(r) = gate(&s, &h) {
        return r;
    }
    let p = match clean(q.get("path").map(String::as_str).unwrap_or("")) {
        Ok(p) => p,
        Err(r) => return r,
    };
    match s.files.lock().unwrap().get(&p) {
        Some(f) => ([("etag", format!("\"{}\"", f.etag)), ("last-modified", f.modified.clone())], f.data.clone()).into_response(),
        None => err(StatusCode::NOT_FOUND, "not found"),
    }
}

async fn file_put(State(s): S, h: HeaderMap, Query(q): Q, body: Bytes) -> Response {
    if let Err(r) = gate(&s, &h) {
        return r;
    }
    let p = match clean(q.get("path").map(String::as_str).unwrap_or("")) {
        Ok(p) => p,
        Err(r) => return r,
    };
    // check-and-write as one step, as a real file system's exclusive create
    let mut files = s.files.lock().unwrap();
    if q.get("overwrite").map(String::as_str) == Some("false") && files.contains_key(&p) {
        return err(StatusCode::CONFLICT, "already exists");
    }
    let n = s.writes.fetch_add(1, Ordering::SeqCst);
    let size = body.len();
    files.insert(p.clone(), MockFile { etag: format!("{size:x}-{n}"), modified: format!("write {n}"), data: body.to_vec() });
    drop(files);
    let mut dirs = s.dirs.lock().unwrap();
    for d in parents(&p) {
        dirs.insert(d);
    }
    Json(json!({ "ok": true, "path": format!("/{p}"), "size": size })).into_response()
}

async fn file_delete(State(s): S, h: HeaderMap, Query(q): Q) -> Response {
    if let Err(r) = gate(&s, &h) {
        return r;
    }
    let p = match clean(q.get("path").map(String::as_str).unwrap_or("")) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let mut files = s.files.lock().unwrap();
    if files.remove(&p).is_some() {
        return Json(json!({ "ok": true })).into_response();
    }
    let mut dirs = s.dirs.lock().unwrap();
    if p.is_empty() || !dirs.contains(&p) {
        return err(StatusCode::NOT_FOUND, "not found");
    }
    let prefix = format!("{p}/");
    let has_children = files.keys().any(|k| k.starts_with(&prefix)) || dirs.iter().any(|d| d.starts_with(&prefix));
    if has_children && q.get("recursive").map(String::as_str) != Some("true") {
        return err(StatusCode::CONFLICT, "folder not empty");
    }
    files.retain(|k, _| !k.starts_with(&prefix));
    dirs.retain(|d| d != &p && !d.starts_with(&prefix));
    Json(json!({ "ok": true })).into_response()
}

async fn mkdir(State(s): S, h: HeaderMap, Query(q): Q) -> Response {
    if let Err(r) = gate(&s, &h) {
        return r;
    }
    let p = match clean(q.get("path").map(String::as_str).unwrap_or("")) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let mut dirs = s.dirs.lock().unwrap();
    for d in parents(&format!("{p}/x")) {
        dirs.insert(d);
    }
    Json(json!({ "ok": true })).into_response()
}

async fn mv(State(s): S, h: HeaderMap, Query(q): Q) -> Response {
    if let Err(r) = gate(&s, &h) {
        return r;
    }
    let (from, to) = match (clean(q.get("from").map(String::as_str).unwrap_or("")), clean(q.get("to").map(String::as_str).unwrap_or(""))) {
        (Ok(a), Ok(b)) if !a.is_empty() && !b.is_empty() => (a, b),
        _ => return err(StatusCode::BAD_REQUEST, "bad path"),
    };
    let overwrite = q.get("overwrite").map(String::as_str) == Some("true");
    let mut files = s.files.lock().unwrap();
    let mut dirs = s.dirs.lock().unwrap();
    let to_exists = files.contains_key(&to) || dirs.contains(&to);
    if let Some(f) = files.get(&from).cloned() {
        if to_exists && !overwrite {
            return err(StatusCode::CONFLICT, "already exists");
        }
        files.remove(&from);
        let n = s.writes.fetch_add(1, Ordering::SeqCst);
        files.insert(to.clone(), MockFile { etag: format!("{:x}-{n}", f.data.len()), ..f });
        for d in parents(&to) {
            dirs.insert(d);
        }
        return Json(json!({ "ok": true })).into_response();
    }
    if !dirs.contains(&from) {
        return err(StatusCode::NOT_FOUND, "not found");
    }
    if to_exists && !overwrite {
        return err(StatusCode::CONFLICT, "already exists");
    }
    let (pf, pt) = (format!("{from}/"), format!("{to}/"));
    let moved: Vec<(String, MockFile)> =
        files.iter().filter(|(k, _)| k.starts_with(&pf)).map(|(k, f)| (format!("{pt}{}", &k[pf.len()..]), f.clone())).collect();
    files.retain(|k, _| !k.starts_with(&pf));
    files.extend(moved);
    let moved_dirs: Vec<String> = dirs.iter().filter(|d| d.starts_with(&pf)).map(|d| format!("{pt}{}", &d[pf.len()..])).collect();
    dirs.retain(|d| d != &from && !d.starts_with(&pf));
    dirs.insert(to.clone());
    dirs.extend(moved_dirs);
    for d in parents(&to) {
        dirs.insert(d);
    }
    Json(json!({ "ok": true })).into_response()
}

/// Start a mock nasd on 127.0.0.1 (a random port) in a background thread.
pub fn start() -> Mock {
    let inner = Arc::new(Inner::default());
    let state = inner.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let app = Router::new()
                .route("/nas/v1/health", get(|| async { Json(json!({ "ok": true, "service": "nasd" })) }))
                .route(
                    "/nas/v1/me",
                    get(|State(s): S, h: HeaderMap| async move {
                        match gate(&s, &h) {
                            Err(r) => r,
                            Ok(()) => Json(json!({ "name": "mock", "root": "/projects/wallplan", "write": true })).into_response(),
                        }
                    }),
                )
                .route("/nas/v1/ls", get(ls))
                .route("/nas/v1/stat", get(stat))
                .route("/nas/v1/file", get(file_get).put(file_put).delete(file_delete))
                .route("/nas/v1/mkdir", post(mkdir))
                .route("/nas/v1/move", post(mv))
                .with_state(state);
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(l.local_addr().unwrap().port()).unwrap();
            axum::serve(l, app).await.unwrap();
        });
    });
    let port = rx.recv().unwrap();
    Mock { url: format!("http://127.0.0.1:{port}/nas/v1"), inner }
}
