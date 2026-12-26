//! wallplan-server: the map's local HTTP server (a port of Floorplan's `serve.mjs`).
//!
//! Security, as in Floorplan:
//! - listens on 127.0.0.1 only;
//! - a random token per start, given only to the page it serves; every `/api` request except `GET /api/meta`
//!   must carry it (`x-wallplan-token`, or Floorplan's `x-floorplan-token`; `/api/events` may take `?token=`,
//!   since EventSource can't send headers);
//! - the Host header must be `127.0.0.1:<port>` or `localhost:<port>` (a site that points its own domain at
//!   127.0.0.1, DNS rebinding, would otherwise count as the same origin and could read the token from the page);
//! - an `Origin` header, when present, must be this server's;
//! - stops itself after two hours with no requests, no open tabs and no question running.
//!
//! The running server is recorded in `<map>/.cache/server.json` so `wallplan open` can reuse it and
//! `wallplan serve --stop` can stop it.

mod api;
mod ask;
mod export;

pub use export::export;

use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::future::IntoFuture;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch};
use wallplan_harness::Engine;
use wallplan_store::Store;

/// How the server runs.
#[derive(Debug, Clone)]
pub struct ServeOptions {
    /// The codebase root (where questions run).
    pub root: PathBuf,
    /// The map folder (`<root>/wallplan` or a Floorplan `<root>/floorplan`).
    pub map_dir: PathBuf,
    /// The port to try first; the next free one up to 20 above is taken when it's busy. 0: any free port.
    pub port: u16,
    /// Who answers questions (None: the map works, Ask doesn't).
    pub engine: Option<Engine>,
    pub model: Option<String>,
    pub open_browser: bool,
    /// Listen on the home network too (every address of this machine), not just on 127.0.0.1. Only devices with
    /// a private address (home or office network, VPN) are let in; anything from the internet is refused.
    pub lan: bool,
    /// Keep running however long nobody uses it (for running as a service), instead of stopping after two hours.
    pub stay: bool,
}

/// Stop this long after the last request when no tab is open and no question is running.
pub const IDLE_EXIT: Duration = Duration::from_secs(2 * 60 * 60);

pub(crate) struct App {
    pub store: Arc<Mutex<Store>>,
    pub db_path: PathBuf,
    pub root: PathBuf,
    pub map_dir: PathBuf,
    pub port: AtomicU16,
    pub token: String,
    pub engine: Option<Engine>,
    pub model: Option<String>,
    pub page: Mutex<Option<String>>,
    /// (event, data) to every open tab
    pub events: broadcast::Sender<(String, Value)>,
    pub tabs: AtomicUsize,
    pub asks: AtomicUsize,
    pub last_active: Mutex<Instant>,
    /// stop every running question
    pub cancel: broadcast::Sender<()>,
    pub shutdown: watch::Sender<bool>,
    /// earlier turns of conversations, for engines without sessions of their own
    pub convos: Mutex<std::collections::HashMap<String, Vec<(String, String)>>>,
    pub started_at: String,
    /// listening on the home network (see [`ServeOptions::lan`])
    pub lan: bool,
    /// names this machine answers to besides its addresses (its host name, `<name>.local`)
    pub names: Vec<String>,
}

impl App {
    pub fn touch(&self) {
        *self.last_active.lock().unwrap() = Instant::now();
    }
    pub fn changed(&self, what: &str) {
        let _ = self
            .events
            .send(("changed".into(), json!({ "what": what })));
    }
}

/// A started server.
pub struct Running {
    pub url: String,
    pub port: u16,
    pub token: String,
    shutdown: watch::Sender<bool>,
    done: tokio::task::JoinHandle<Result<()>>,
}

impl Running {
    /// Ask the server to stop, and wait for it.
    pub async fn stop(self) -> Result<()> {
        let _ = self.shutdown.send(true);
        self.done.await?
    }
    /// Wait until the server stops by itself (idle, `--stop`, Ctrl-C).
    pub async fn wait(self) -> Result<()> {
        self.done.await?
    }
}

fn random_token() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("the system's random number source");
    hex::encode(b)
}

pub(crate) fn state_file(map_dir: &Path) -> PathBuf {
    map_dir.join(".cache").join("server.json")
}

fn read_state(map_dir: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(state_file(map_dir)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Open the database, and fill it from the map folder's graph when it has none yet (or an older one).
fn open_store(map_dir: &Path) -> Result<(Store, PathBuf)> {
    let db = map_dir.join("wallplan.db");
    let mut store = Store::open(&db)?;
    let ndjson = map_dir.join("graph.ndjson");
    let json = map_dir.join("graph.json");
    let newer = |f: &Path| -> bool {
        let Ok(m) = std::fs::metadata(f).and_then(|m| m.modified()) else {
            return false;
        };
        match std::fs::metadata(&db).and_then(|m| m.modified()) {
            Ok(d) => !store.has_graph().unwrap_or(false) || m > d,
            Err(_) => true,
        }
    };
    if !store.has_graph()? || newer(&ndjson) {
        if ndjson.exists() {
            store.import_graph_file(&ndjson)?;
        } else if json.exists() {
            // a Floorplan map, read in place
            store.import_graph_json_file(&json)?;
        }
    }
    Ok((store, db))
}

/// Bind 127.0.0.1 (or every address, on the home network) at `port`, or the next free port up to 20 above it.
async fn bind(port: u16, lan: bool) -> Result<tokio::net::TcpListener> {
    let ip = if lan { "0.0.0.0" } else { "127.0.0.1" };
    if port == 0 {
        return Ok(tokio::net::TcpListener::bind((ip, 0)).await?);
    }
    let mut last = None;
    for p in port..=port.saturating_add(20) {
        match tokio::net::TcpListener::bind((ip, p)).await {
            Ok(l) => return Ok(l),
            Err(e) => last = Some(e),
        }
    }
    Err(last
        .map(anyhow::Error::from)
        .unwrap_or_else(|| anyhow::anyhow!("no free port")))
    .with_context(|| {
        format!(
            "couldn't start the map server on ports {port}-{}",
            port.saturating_add(20)
        )
    })
}

/// Start the server in the background and return its address (used by [`serve`] and by tests).
pub async fn start(opts: ServeOptions) -> Result<Running> {
    start_with_idle(opts, IDLE_EXIT).await
}

pub async fn start_with_idle(opts: ServeOptions, idle: Duration) -> Result<Running> {
    let map_dir = opts.map_dir.clone();
    let (store, db_path) = tokio::task::spawn_blocking(move || open_store(&map_dir)).await??;
    let mut store = store;
    store.actor = "browser".into();
    let listener = bind(opts.port, opts.lan).await?;
    let port = listener.local_addr()?.port();
    let (shutdown, mut shutdown_rx) = watch::channel(false);
    let shutdown_late = shutdown.subscribe();
    let app = Arc::new(App {
        store: Arc::new(Mutex::new(store)),
        db_path,
        root: opts.root.clone(),
        map_dir: opts.map_dir.clone(),
        port: AtomicU16::new(port),
        token: random_token(),
        engine: opts.engine.clone(),
        model: opts.model.clone(),
        page: Mutex::new(None),
        events: broadcast::channel(64).0,
        tabs: AtomicUsize::new(0),
        asks: AtomicUsize::new(0),
        last_active: Mutex::new(Instant::now()),
        cancel: broadcast::channel(4).0,
        shutdown: shutdown.clone(),
        convos: Mutex::new(Default::default()),
        started_at: wallplan_store_now(),
        lan: opts.lan,
        names: if opts.lan {
            machine_names()
        } else {
            Vec::new()
        },
    });
    let url = format!("http://127.0.0.1:{port}");
    write_state(&app, &url)?;

    tokio::spawn(watch_changes(app.clone()));
    if !opts.stay {
        tokio::spawn(idle_watch(app.clone(), idle));
    }
    // the grouped view's index in memory before the page asks for it
    {
        let a = app.clone();
        tokio::task::spawn_blocking(move || {
            if let Ok(s) = a.store.lock() {
                let _ = s.warm_view();
            }
        });
    }

    let router = api::router(app.clone());
    let token = app.token.clone();
    let map_dir = opts.map_dir.clone();
    let done = tokio::spawn(async move {
        let signal = async move {
            loop {
                if *shutdown_rx.borrow() {
                    break;
                }
                if shutdown_rx.changed().await.is_err() {
                    break;
                }
            }
        };
        let mut late = shutdown_late;
        let serve = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(signal)
        .into_future();
        // open connections (event streams, a client's idle keep-alive) get a moment to finish, not forever
        let res = tokio::select! {
            r = serve => r.map_err(anyhow::Error::from),
            _ = async move {
                while !*late.borrow() {
                    if late.changed().await.is_err() { break; }
                }
                tokio::time::sleep(Duration::from_millis(1500)).await;
            } => Ok(()),
        };
        forget_state(&map_dir, std::process::id());
        res
    });
    Ok(Running {
        url,
        port,
        token,
        shutdown,
        done,
    })
}

fn wallplan_store_now() -> String {
    // seconds since the epoch are enough for "started at"; the store formats times for user data
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    d.as_secs().to_string()
}

fn write_state(app: &App, url: &str) -> Result<()> {
    let f = state_file(&app.map_dir);
    if let Some(dir) = f.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let state = json!({
        "pid": std::process::id(), "port": app.port.load(Ordering::Relaxed), "url": url, "token": app.token,
        "root": app.root, "startedAt": app.started_at, "server": "wallplan",
    });
    let tmp = f.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&state)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, &f)?;
    Ok(())
}

fn forget_state(map_dir: &Path, pid: u32) {
    if read_state(map_dir).and_then(|s| s["pid"].as_u64()) == Some(pid as u64) {
        let _ = std::fs::remove_file(state_file(map_dir));
    }
}

/// `reload` when the graph is rebuilt (by `wallplan build` in another process), `changed` when another
/// process changes user data. Our own changes are announced by the handlers.
async fn watch_changes(app: Arc<App>) {
    let mut shutdown = app.shutdown.subscribe();
    let read = |app: &App| -> Option<(i64, Option<String>, i64)> {
        let s = app.store.lock().ok()?;
        Some((
            s.data_version().ok()?,
            s.imported_at().ok()?,
            s.user_version_mark().ok()?,
        ))
    };
    let a = app.clone();
    let Ok(Some((mut dv, mut imported, mut mark))) =
        tokio::task::spawn_blocking(move || read(&a)).await
    else {
        return;
    };
    let ndjson = app.map_dir.join("graph.ndjson");
    let mtime = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let mut file_seen = mtime(&ndjson);
    loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(1000)) => {}
            _ = shutdown.changed() => return,
        }
        // a graph.ndjson written without importing it (an older wallplan, or by hand): import it here
        let now = mtime(&ndjson);
        if now != file_seen {
            tokio::time::sleep(Duration::from_millis(800)).await; // let the writer finish
            file_seen = mtime(&ndjson);
            let a = app.clone();
            let p = ndjson.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let mut s = a.store.lock().unwrap();
                // the build imports into the database itself; only import when it didn't
                let db_m = std::fs::metadata(&a.db_path)
                    .and_then(|m| m.modified())
                    .ok();
                if db_m.is_some_and(|d| Some(d) < mtime(&p)) {
                    let _ = s.import_graph_file(&p);
                }
            })
            .await;
        }
        let a = app.clone();
        let Ok(Some((dv2, imported2, mark2))) = tokio::task::spawn_blocking(move || read(&a)).await
        else {
            continue;
        };
        if imported2 != imported {
            *app.page.lock().unwrap() = None; // the title may have changed
            let _ = app.events.send(("reload".into(), json!({})));
        } else if dv2 != dv && mark2 != mark {
            app.changed("external");
        }
        (dv, imported, mark) = (dv2, imported2, mark2);
    }
}

async fn idle_watch(app: Arc<App>, idle: Duration) {
    let mut shutdown = app.shutdown.subscribe();
    let every = (idle / 4).clamp(Duration::from_millis(50), Duration::from_secs(60));
    loop {
        tokio::select! {
            _ = tokio::time::sleep(every) => {}
            _ = shutdown.changed() => return,
        }
        let quiet = app.last_active.lock().unwrap().elapsed() >= idle;
        if quiet && app.tabs.load(Ordering::Relaxed) == 0 && app.asks.load(Ordering::Relaxed) == 0 {
            eprintln!("wallplan: no one has used the map for a while; stopping the server");
            let _ = app.shutdown.send(true);
            return;
        }
    }
}

/// Run the map's server until it stops (Ctrl-C, idle for two hours, `wallplan serve --stop`).
pub async fn serve(opts: ServeOptions) -> Result<()> {
    let open_browser = opts.open_browser;
    let engine = opts.engine.clone();
    let model = opts.model.clone();
    let lan = opts.lan;
    let running = start(opts).await?;
    println!("wallplan: {}", running.url);
    if lan {
        match lan_address() {
            Some(ip) => println!("on your network: http://{ip}:{}  (devices with a private address only)", running.port),
            None => println!("on your network: http://<this machine's address>:{}  (devices with a private address only)", running.port),
        }
    }
    match &engine {
        Some(e) => println!("asking via {}{}", e.name(), model.as_deref().map(|m| format!(", model {m}")).unwrap_or_default()),
        None => println!("no agent found: the map works, but asking questions needs Claude Code, Codex, pi or ANTHROPIC_API_KEY (--engine)"),
    }
    if open_browser {
        let _ = open::that_detached(&running.url);
    }
    let stop = running.shutdown.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = stop.send(true);
    });
    #[cfg(unix)]
    {
        let stop = running.shutdown.clone();
        tokio::spawn(async move {
            if let Ok(mut s) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                s.recv().await;
                let _ = stop.send(true);
            }
        });
    }
    running.wait().await
}

/// Whether `ip` is on a private network: this machine, a home or office network (10/8, 172.16/12, 192.168/16),
/// link-local, carrier-grade NAT and VPN ranges (100.64/10), and their IPv6 counterparts. The internet isn't.
pub fn is_private(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            v.is_loopback()
                || v.is_private()
                || v.is_link_local()
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
        }
        IpAddr::V6(v) => match v.to_ipv4_mapped() {
            Some(v4) => is_private(IpAddr::V4(v4)),
            None => {
                let s = v.segments()[0];
                v.is_loopback() || (s & 0xfe00) == 0xfc00 || (s & 0xffc0) == 0xfe80
            }
        },
    }
}

/// This machine's address on its network (the one it would use to reach other devices). Sends nothing.
pub fn lan_address() -> Option<std::net::IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("10.255.255.255:1").ok()?;
    s.local_addr()
        .ok()
        .map(|a| a.ip())
        .filter(|ip| !ip.is_unspecified())
}

/// The names other devices may use for this machine: its host name and `<name>.local`.
pub fn machine_names() -> Vec<String> {
    let name = std::process::Command::new("hostname")
        .output()
        .ok()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    let short = name.split('.').next().unwrap_or("").to_string();
    let mut v: Vec<String> = [name, short.clone(), format!("{short}.local")]
        .into_iter()
        .filter(|n| !n.is_empty() && n != ".local")
        .collect();
    v.dedup();
    v
}

/// A tiny blocking HTTP request to a server on this machine (for `running` and `stop`).
fn local_request(
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
) -> Option<(u16, String)> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(800)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    let tok = token
        .map(|t| format!("x-wallplan-token: {t}\r\n"))
        .unwrap_or_default();
    write!(s, "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{tok}Content-Length: 0\r\nConnection: close\r\n\r\n").ok()?;
    let mut buf = String::new();
    s.read_to_string(&mut buf).ok()?;
    let status = buf.split_whitespace().nth(1)?.parse().ok()?;
    let body = buf
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    Some((status, body))
}

/// The URL of this map's server, when one is running.
pub fn running(map_dir: &Path) -> Option<String> {
    let s = read_state(map_dir)?;
    let port = s["port"].as_u64()? as u16;
    let pid = s["pid"].as_u64()?;
    let (status, body) = local_request(port, "GET", "/api/status", s["token"].as_str())?;
    let v: Value = serde_json::from_str(body.trim()).ok().or_else(|| {
        // chunked bodies: the JSON is on the line after the chunk size
        body.lines()
            .find(|l| l.starts_with('{'))
            .and_then(|l| serde_json::from_str(l).ok())
    })?;
    (status == 200 && v["pid"].as_u64() == Some(pid))
        .then(|| s["url"].as_str().map(String::from))
        .flatten()
}

/// Stop this map's server. Returns whether one was running.
pub fn stop(map_dir: &Path) -> Result<bool> {
    let Some(s) = read_state(map_dir) else {
        return Ok(false);
    };
    let mut stopped = false;
    if let (Some(port), Some(token)) = (s["port"].as_u64(), s["token"].as_str()) {
        if let Some((status, _)) = local_request(port as u16, "POST", "/api/shutdown", Some(token))
        {
            stopped = status == 200;
        }
    }
    if !stopped {
        if let Some(pid) = s["pid"].as_u64() {
            #[cfg(unix)]
            {
                stopped = std::process::Command::new("kill")
                    .arg(pid.to_string())
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
            }
            #[cfg(windows)]
            {
                stopped = std::process::Command::new("taskkill")
                    .args(["/PID", &pid.to_string()])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
            }
        }
    }
    let _ = std::fs::remove_file(state_file(map_dir));
    Ok(stopped)
}
