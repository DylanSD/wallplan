//! Routes, the request guard (Host, Origin, token) and the JSON handlers.

use crate::App;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use futures_util::stream::{self, Stream};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use wallplan_store::{Comment, Store};

pub(crate) type Q = Query<HashMap<String, String>>;

pub(crate) struct ApiError(pub StatusCode, pub String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.0,
            [(header::CACHE_CONTROL, "no-store")],
            axum::Json(json!({ "error": self.1 })),
        )
            .into_response()
    }
}
impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        let msg = format!("{e:#}");
        let code = if msg.starts_with("no ")
            || msg.contains("unknown board ref")
            || msg.contains("bad folder ref")
        {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        };
        ApiError(code, msg)
    }
}
pub(crate) type ApiResult = Result<Response, ApiError>;

pub(crate) fn ok(v: Value) -> ApiResult {
    Ok(([(header::CACHE_CONTROL, "no-store")], axum::Json(v)).into_response())
}

/// A JSON response with route refs as the graph names them (`r:<index>`).
pub(crate) async fn out(app: &Arc<App>, v: Value) -> ApiResult {
    let v = with_store(app, move |s| {
        let mut v = v;
        s.routes_out(&mut v)?;
        Ok(v)
    })
    .await?;
    ok(v)
}

/// Run `f` on the store on a blocking thread.
pub(crate) async fn with_store<T: Send + 'static>(
    app: &Arc<App>,
    f: impl FnOnce(&mut Store) -> anyhow::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    let store = app.store.clone();
    tokio::task::spawn_blocking(move || {
        let mut s = store
            .lock()
            .map_err(|_| anyhow::anyhow!("the store is unavailable"))?;
        f(&mut s)
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(ApiError::from)
}

/// A JSON body, whatever the content type says (Floorplan's page posts text/plain); bad JSON is `{}`.
pub(crate) fn body_json(b: &Bytes) -> Value {
    serde_json::from_slice(b).unwrap_or_else(|_| json!({}))
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).map(String::from)
}

pub(crate) fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/index.html", get(index))
        .route("/api/meta", get(meta))
        .route("/api/status", get(status))
        .route("/api/board", get(board))
        .route("/api/view", post(view))
        .route("/api/view-state", get(view_state_get).post(view_state_set))
        .route("/api/graph.ndjson", get(graph_ndjson))
        .route("/api/file", get(file))
        .route("/api/search", get(search))
        .route(
            "/api/comments",
            get(comments_list)
                .post(comments_add)
                .patch(comments_patch)
                .delete(comments_delete),
        )
        .route(
            "/api/edits",
            get(edits_list).post(edits_set).delete(edits_clear),
        )
        .route(
            "/api/positions",
            get(positions_get)
                .post(positions_set)
                .delete(positions_clear),
        )
        .route(
            "/api/flows",
            get(flows_list).post(flows_save).delete(flows_delete),
        )
        .route(
            "/api/health/dismissed",
            get(dismissed_list)
                .post(dismissed_add)
                .delete(dismissed_remove),
        )
        .route("/api/settings", get(settings_get).post(settings_set))
        .route("/api/undo", post(undo))
        .route("/api/history", get(history))
        .route(
            "/api/ask",
            post(crate::ask::ask).layer(DefaultBodyLimit::max(20_000)),
        )
        .route("/api/cancel", post(cancel))
        .route("/api/export", post(crate::export::export_handler))
        .route("/api/events", get(events))
        .route("/api/shutdown", post(shutdown))
        .fallback(asset)
        .layer(DefaultBodyLimit::max(1 << 20))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

fn forbidden(msg: &'static str) -> Response {
    (StatusCode::FORBIDDEN, msg).into_response()
}

/// The Host header names this server: 127.0.0.1 or localhost, and on the home network also any IP address or
/// this machine's own names. A domain name someone else controls is refused, so a web page can't point its own
/// domain at this server (DNS rebinding) and read the map as if it were the same site.
fn host_allowed(app: &App, host: &str, port: u16) -> bool {
    let Some(name) = host.strip_suffix(&format!(":{port}")) else {
        return false;
    };
    if name == "127.0.0.1" || name == "localhost" {
        return true;
    }
    if !app.lan {
        return false;
    }
    let bare = name.trim_start_matches('[').trim_end_matches(']');
    bare.parse::<std::net::IpAddr>().is_ok() || app.names.iter().any(|n| n == name)
}

/// Host (DNS rebinding), Origin and token checks; marks the server active.
async fn guard(State(app): State<Arc<App>>, req: Request, next: Next) -> Response {
    let port = app.port.load(Ordering::Relaxed);
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if app.lan {
        // on the home network: only devices with a private address get in
        let peer = req
            .extensions()
            .get::<ConnectInfo<std::net::SocketAddr>>()
            .map(|c| c.0.ip());
        if !peer.is_some_and(crate::is_private) {
            return forbidden("only devices on your own network can open this map");
        }
    }
    if !host_allowed(&app, &host, port) {
        return forbidden("unknown host");
    }
    app.touch();
    let path = req.uri().path().to_string();
    if path.starts_with("/api/") {
        if let Some(origin) = req.headers().get(header::ORIGIN) {
            if origin.to_str().ok() != Some(format!("http://{host}").as_str()) {
                return forbidden("cross-origin request");
            }
        }
        let header_token = |name: &str| {
            req.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(String::from)
        };
        let mut given =
            header_token("x-wallplan-token").or_else(|| header_token("x-floorplan-token"));
        if given.is_none() && path == "/api/events" {
            // EventSource can't send headers (the wallplan viewer reads SSE through fetch and doesn't need this)
            given = req.uri().query().and_then(|q| {
                q.split('&')
                    .find_map(|kv| kv.strip_prefix("token=").map(String::from))
            });
        }
        let open = req.method() == Method::GET && path == "/api/meta";
        if !open && given.as_deref() != Some(app.token.as_str()) {
            return forbidden("missing or wrong token");
        }
    }
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    res
}

fn boot(app: &App) -> Value {
    json!({ "server": true, "token": app.token, "api": "/api", "engine": app.engine.as_ref().map(|e| e.key()) })
}

async fn index(State(app): State<Arc<App>>) -> ApiResult {
    let cached = app.page.lock().unwrap().clone();
    let html = match cached {
        Some(h) => h,
        None => {
            let title = with_store(&app, |s| {
                Ok(s.meta_summary()?["project"]["name"]
                    .as_str()
                    .unwrap_or("wallplan")
                    .to_string())
            })
            .await?;
            let boot = boot(&app).to_string();
            let html = wallplan_viewer::render(&wallplan_viewer::Page {
                title: &title,
                boot_json: &boot,
                inline_graph_json: None,
            });
            *app.page.lock().unwrap() = Some(html.clone());
            html
        }
    };
    Ok((
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        html,
    )
        .into_response())
}

async fn asset(req: Request) -> Response {
    let path = req.uri().path();
    if path.starts_with("/api/") {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    match wallplan_viewer::asset(path) {
        Some((bytes, mime)) => (
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            bytes,
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

async fn meta(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    let given = ["x-wallplan-token", "x-floorplan-token"]
        .iter()
        .find_map(|h| {
            headers
                .get(*h)
                .and_then(|v| v.to_str().ok())
                .map(String::from)
        });
    let mut m = with_store(&app, |s| s.meta_summary()).await?;
    m["server"] = json!({
        "wallplan": true,
        "version": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
        "engine": app.engine.as_ref().map(|e| e.key()),
        "engineName": app.engine.as_ref().map(|e| e.name()),
        "structured": app.engine.as_ref().map(|e| e.structured()),
        "model": app.model,
        "ask": app.engine.is_some(),
    });
    m["token"] = json!({ "ok": given.as_deref() == Some(app.token.as_str()) });
    out(&app, m).await
}

async fn status(State(app): State<Arc<App>>) -> ApiResult {
    ok(
        json!({ "tabs": app.tabs.load(Ordering::Relaxed), "asks": app.asks.load(Ordering::Relaxed), "pid": std::process::id(), "root": app.root }),
    )
}

async fn board(State(app): State<Arc<App>>, Query(q): Q) -> ApiResult {
    let r = q.get("ref").cloned().filter(|r| !r.is_empty());
    let b = with_store(&app, move |s| s.board(r.as_deref())).await?;
    let mut v = serde_json::to_value(&b).map_err(anyhow::Error::from)?;
    // also as a list, as the viewer accepts it
    v["positions"] = Value::Array(
        b.children
            .iter()
            .filter_map(|c| c.pos.map(|p| json!({ "ref": c.r#ref, "x": p.x, "y": p.y })))
            .collect(),
    );
    out(&app, v).await
}

fn str_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .take(10_000)
                .collect()
        })
        .unwrap_or_default()
}

/// The grouped view: `{root, open, reveal?}` → `{root, crumbs, items, links, open}` (docs/rust/VIEW.md).
async fn view(State(app): State<Arc<App>>, body: Bytes) -> ApiResult {
    let b = body_json(&body);
    let root = s(&b, "root").filter(|r| !r.is_empty());
    let open = str_list(b.get("open"));
    let reveal = s(&b, "reveal").filter(|r| !r.is_empty());
    let v = with_store(&app, move |s| {
        s.view(root.as_deref(), &open, reveal.as_deref())
    })
    .await?;
    let ms = (v.timings.total_ms * 10.0).round() / 10.0;
    let mut v = serde_json::to_value(&v).map_err(anyhow::Error::from)?;
    v["ms"] = json!(ms); // how long the store took
    out(&app, v).await
}

/// The cards left open on a zoom target: `?root=` (none for the top) → `{root, open}` (`open` null when
/// nothing was saved).
async fn view_state_get(State(app): State<Arc<App>>, Query(q): Q) -> ApiResult {
    let root = q
        .get("root")
        .cloned()
        .filter(|r| !r.is_empty() && r != "root");
    let r2 = root.clone();
    let open = with_store(&app, move |s| s.view_state(r2.as_deref())).await?;
    out(&app, json!({ "root": root, "open": open })).await
}

/// `{root, open}`: save the open cards of a zoom target (an empty list clears it). Not in undo history.
async fn view_state_set(State(app): State<Arc<App>>, body: Bytes) -> ApiResult {
    let b = body_json(&body);
    let root = s(&b, "root").filter(|r| !r.is_empty() && r != "root");
    if !b.get("open").is_some_and(Value::is_array) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "open must be a list of refs".into(),
        ));
    }
    let open = str_list(b.get("open"));
    with_store(&app, move |s| s.set_view_state(root.as_deref(), &open)).await?;
    ok(json!({ "ok": true }))
}

/// Bytes written on a blocking thread, sent on as body chunks of about 64 KB.
struct ChunkWriter {
    buf: Vec<u8>,
    tx: tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>,
}
impl std::io::Write for ChunkWriter {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(b);
        if self.buf.len() >= 64 * 1024 {
            self.flush()?;
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = Bytes::from(std::mem::take(&mut self.buf));
        self.tx.blocking_send(Ok(chunk)).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "the client went away")
        })
    }
}

/// Streams the whole graph from its own database connection, so boards keep answering meanwhile.
async fn graph_ndjson(State(app): State<Arc<App>>) -> ApiResult {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(8);
    let db = app.db_path.clone();
    tokio::task::spawn_blocking(move || {
        let store = match Store::open(&db) {
            Ok(s) => s,
            Err(e) => {
                let _ = tx.blocking_send(Err(std::io::Error::other(e.to_string())));
                return;
            }
        };
        let mut w = ChunkWriter {
            buf: Vec::with_capacity(70 * 1024),
            tx: tx.clone(),
        };
        if let Err(e) = store.write_graph_ndjson(&mut w) {
            let _ = tx.blocking_send(Err(std::io::Error::other(e.to_string())));
        }
    });
    let body = Body::from_stream(stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|c| (c, rx))
    }));
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-ndjson"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response())
}

async fn file(State(app): State<Arc<App>>, Query(q): Q) -> ApiResult {
    let path = q
        .get("path")
        .cloned()
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "path is required".into()))?;
    match with_store(&app, move |s| s.file_detail(&path)).await? {
        Some(v) => out(&app, v).await,
        None => Err(ApiError(
            StatusCode::NOT_FOUND,
            "no such file in the map".into(),
        )),
    }
}

async fn search(State(app): State<Arc<App>>, Query(q): Q) -> ApiResult {
    let text = q.get("q").cloned().unwrap_or_default();
    let limit = q
        .get("limit")
        .and_then(|l| l.parse().ok())
        .unwrap_or(50usize)
        .min(500);
    let hits = with_store(&app, move |s| s.search(&text, limit)).await?;
    let results: Vec<Value> = hits
        .into_iter()
        .map(|h| {
            let parent = h.node.as_ref().map(|n| format!("n:{n}"));
            let mut v = serde_json::to_value(&h).unwrap_or(Value::Null);
            v["parent"] = json!(parent);
            v
        })
        .collect();
    out(&app, json!({ "results": results })).await
}

// ---------------------------------------------------------------- comments

/// Threads as one flat list (roots, each followed by its replies), each with `parent_id`.
fn flatten(list: Vec<Comment>, out: &mut Vec<Comment>) {
    for mut c in list {
        let replies = std::mem::take(&mut c.replies);
        out.push(c);
        flatten(replies, out);
    }
}

async fn comments_list(State(app): State<Arc<App>>, Query(q): Q) -> ApiResult {
    let r = q.get("ref").cloned().filter(|r| !r.is_empty());
    let open_only = q.get("open").is_some_and(|v| v != "0" && v != "false");
    let threads = with_store(&app, move |s| s.comments(r.as_deref(), !open_only)).await?;
    let mut flat = Vec::new();
    flatten(threads, &mut flat);
    out(&app, json!({ "comments": flat })).await
}

async fn comments_add(State(app): State<Arc<App>>, body: Bytes) -> ApiResult {
    let b = body_json(&body);
    let r = s(&b, "ref").unwrap_or_default();
    let parent = b
        .get("parent_id")
        .or(b.get("parentId"))
        .and_then(|v| v.as_i64());
    let author = s(&b, "author").unwrap_or_else(|| "you".into());
    let text = s(&b, "body").unwrap_or_default();
    let c = with_store(&app, move |s| s.add_comment(&r, parent, &author, &text)).await?;
    app.changed("comments");
    out(&app, json!({ "comment": c })).await
}

fn id_of(b: &Value, q: &HashMap<String, String>) -> Option<i64> {
    b.get("id")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .or_else(|| q.get("id").and_then(|i| i.parse().ok()))
}

async fn comments_patch(State(app): State<Arc<App>>, Query(q): Q, body: Bytes) -> ApiResult {
    let b = body_json(&body);
    let id =
        id_of(&b, &q).ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "id is required".into()))?;
    let text = s(&b, "body");
    let resolved = b.get("resolved").and_then(|v| v.as_bool());
    let c = with_store(&app, move |s| {
        s.update_comment(id, text.as_deref(), resolved)
    })
    .await?;
    app.changed("comments");
    out(&app, json!({ "comment": c })).await
}

async fn comments_delete(State(app): State<Arc<App>>, Query(q): Q, body: Bytes) -> ApiResult {
    let b = body_json(&body);
    let id =
        id_of(&b, &q).ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "id is required".into()))?;
    let done = with_store(&app, move |s| s.delete_comment(id)).await?;
    app.changed("comments");
    out(&app, json!({ "ok": done })).await
}

// ---------------------------------------------------------------- edits

async fn edits_list(State(app): State<Arc<App>>) -> ApiResult {
    let e = with_store(&app, |s| s.edits()).await?;
    out(&app, json!({ "edits": e })).await
}

async fn edits_set(State(app): State<Arc<App>>, body: Bytes) -> ApiResult {
    let b = body_json(&body);
    let (Some(r), Some(field)) = (s(&b, "ref"), s(&b, "field")) else {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "ref and field are required".into(),
        ));
    };
    let value = s(&b, "value").unwrap_or_default();
    let card = with_store(&app, move |s| {
        if value.trim().is_empty() {
            s.clear_edit(&r, Some(&field))?;
        } else {
            s.set_edit(&r, &field, &value)?;
        }
        s.card_for(&r)
    })
    .await?;
    app.changed("edits");
    out(&app, json!({ "ok": true, "card": card })).await
}

async fn edits_clear(State(app): State<Arc<App>>, Query(q): Q, body: Bytes) -> ApiResult {
    let b = body_json(&body);
    let r = s(&b, "ref")
        .or_else(|| q.get("ref").cloned())
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "ref is required".into()))?;
    let field = s(&b, "field").or_else(|| q.get("field").cloned());
    let n = with_store(&app, move |s| s.clear_edit(&r, field.as_deref())).await?;
    app.changed("edits");
    out(&app, json!({ "ok": true, "cleared": n })).await
}

// ---------------------------------------------------------------- positions

async fn positions_get(State(app): State<Arc<App>>, Query(q): Q) -> ApiResult {
    let board = q.get("board").cloned().unwrap_or_else(|| "root".into());
    let p = with_store(&app, move |s| s.positions(&board)).await?;
    let list: Vec<Value> = p
        .into_iter()
        .map(|(r, [x, y])| json!({ "ref": r, "x": x, "y": y }))
        .collect();
    out(&app, json!({ "positions": list })).await
}

async fn positions_set(State(app): State<Arc<App>>, body: Bytes) -> ApiResult {
    let b = body_json(&body);
    let board = s(&b, "board")
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| "root".into());
    let one = |v: &Value| -> Option<(String, f64, f64)> {
        Some((s(v, "ref")?, v.get("x")?.as_f64()?, v.get("y")?.as_f64()?))
    };
    let mut moved: Vec<(String, f64, f64)> = one(&b).into_iter().collect();
    match b.get("positions") {
        Some(Value::Array(list)) => moved.extend(list.iter().filter_map(one)),
        Some(Value::Object(m)) => moved.extend(m.iter().filter_map(|(r, p)| {
            let (x, y) = match p {
                Value::Array(a) => (a.first()?.as_f64()?, a.get(1)?.as_f64()?),
                o => (o.get("x")?.as_f64()?, o.get("y")?.as_f64()?),
            };
            Some((r.clone(), x, y))
        })),
        _ => {}
    }
    if moved.is_empty() {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "no positions given".into(),
        ));
    }
    with_store(&app, move |s| s.set_positions(&board, &moved)).await?;
    app.changed("positions");
    out(&app, json!({ "ok": true })).await
}

async fn positions_clear(State(app): State<Arc<App>>, Query(q): Q, body: Bytes) -> ApiResult {
    let b = body_json(&body);
    let board = s(&b, "board")
        .or_else(|| q.get("board").cloned())
        .unwrap_or_else(|| "root".into());
    let refs: Option<Vec<String>> = b.get("refs").and_then(|r| r.as_array()).map(|a| {
        a.iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect()
    });
    with_store(&app, move |s| s.clear_positions(&board, refs.as_deref())).await?;
    app.changed("positions");
    out(&app, json!({ "ok": true })).await
}

// ---------------------------------------------------------------- flows, dismissals, settings (Floorplan's shapes)

async fn flows_list(State(app): State<Arc<App>>, Query(q): Q) -> ApiResult {
    let all = q.contains_key("all");
    let f = with_store(
        &app,
        move |s| if all { s.all_flows() } else { s.user_flows() },
    )
    .await?;
    out(&app, json!({ "flows": f })).await
}

async fn flows_save(State(app): State<Arc<App>>, body: Bytes) -> ApiResult {
    let b = body_json(&body);
    let flow = b.get("flow").cloned().unwrap_or(b);
    let f = with_store(&app, move |s| {
        s.save_flow(&flow)?;
        s.user_flows()
    })
    .await?;
    app.changed("flows");
    out(&app, json!({ "flows": f })).await
}

async fn flows_delete(State(app): State<Arc<App>>, Query(q): Q, body: Bytes) -> ApiResult {
    let b = body_json(&body);
    let id = s(&b, "id")
        .or_else(|| b.get("flow").and_then(|f| s(f, "id")))
        .or_else(|| q.get("id").cloned());
    let id = id.ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "id is required".into()))?;
    let f = with_store(&app, move |s| {
        s.delete_flow(&id)?;
        s.user_flows()
    })
    .await?;
    app.changed("flows");
    out(&app, json!({ "flows": f })).await
}

async fn dismissed_list(State(app): State<Arc<App>>) -> ApiResult {
    let d = with_store(&app, |s| s.dismissals()).await?;
    out(&app, json!({ "dismissed": d })).await
}

async fn dismissed_add(State(app): State<Arc<App>>, body: Bytes) -> ApiResult {
    let b = body_json(&body);
    if s(&b, "id").is_none() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "id is required".into()));
    }
    let d = with_store(&app, move |s| {
        s.dismiss(&b)?;
        s.dismissals()
    })
    .await?;
    app.changed("health");
    out(&app, json!({ "dismissed": d })).await
}

async fn dismissed_remove(State(app): State<Arc<App>>, Query(q): Q, body: Bytes) -> ApiResult {
    let b = body_json(&body);
    let id = s(&b, "id")
        .or_else(|| q.get("id").cloned())
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "id is required".into()))?;
    let d = with_store(&app, move |s| {
        s.undismiss(&id)?;
        s.dismissals()
    })
    .await?;
    app.changed("health");
    out(&app, json!({ "dismissed": d })).await
}

async fn settings_get(State(app): State<Arc<App>>, Query(q): Q) -> ApiResult {
    let key = q
        .get("key")
        .cloned()
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "key is required".into()))?;
    let v = with_store(&app, move |s| s.setting(&key)).await?;
    out(&app, json!({ "value": v })).await
}

async fn settings_set(State(app): State<Arc<App>>, body: Bytes) -> ApiResult {
    let b = body_json(&body);
    let key =
        s(&b, "key").ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "key is required".into()))?;
    if key.len() > 200 {
        return Err(ApiError(StatusCode::BAD_REQUEST, "key is too long".into()));
    }
    let value = match b.get("value") {
        None | Some(Value::Null) => None,
        Some(Value::String(v)) => Some(v.clone()),
        Some(v) => Some(v.to_string()),
    };
    with_store(&app, move |s| s.set_setting(&key, value.as_deref())).await?;
    app.changed("settings");
    out(&app, json!({ "ok": true })).await
}

// ---------------------------------------------------------------- history

async fn undo(State(app): State<Arc<App>>) -> ApiResult {
    let h = with_store(&app, |s| s.undo()).await?;
    if h.is_some() {
        app.changed("undo");
    }
    out(&app, json!({ "ok": h.is_some(), "undone": h })).await
}

async fn history(State(app): State<Arc<App>>, Query(q): Q) -> ApiResult {
    let limit = q
        .get("limit")
        .and_then(|l| l.parse().ok())
        .unwrap_or(50usize)
        .min(1000);
    let h = with_store(&app, move |s| s.history(limit)).await?;
    out(&app, json!({ "history": h })).await
}

async fn cancel(State(app): State<Arc<App>>) -> Response {
    let _ = app.cancel.send(());
    StatusCode::NO_CONTENT.into_response()
}

async fn shutdown(State(app): State<Arc<App>>) -> ApiResult {
    let a = app.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let _ = a.shutdown.send(true);
    });
    out(&app, json!({ "ok": true })).await
}

// ---------------------------------------------------------------- events

struct Tab(Arc<App>);
impl Drop for Tab {
    fn drop(&mut self) {
        self.0.tabs.fetch_sub(1, Ordering::Relaxed);
        self.0.touch();
    }
}

async fn events(
    State(app): State<Arc<App>>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    app.tabs.fetch_add(1, Ordering::Relaxed);
    let rx = app.events.subscribe();
    let shutdown = app.shutdown.subscribe();
    let tab = Tab(app);
    let first = SseEvent::default()
        .retry(Duration::from_millis(1000))
        .event("hello")
        .data("{}");
    let s = stream::unfold(
        (Some(first), rx, shutdown, tab),
        |(first, mut rx, mut shutdown, tab)| async move {
            if let Some(f) = first {
                return Some((Ok(f), (None, rx, shutdown, tab)));
            }
            tokio::select! {
                m = rx.recv() => match m {
                    Ok((event, data)) => {
                        let e = SseEvent::default().event(event).data(data.to_string());
                        Some((Ok(e), (None, rx, shutdown, tab)))
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let e = SseEvent::default().event("changed").data("{\"what\":\"lagged\"}");
                        Some((Ok(e), (None, rx, shutdown, tab)))
                    }
                    Err(_) => None,
                },
                _ = shutdown.changed() => None,
            }
        },
    );
    Sse::new(s).keep_alive(KeepAlive::new().interval(Duration::from_secs(20)))
}
