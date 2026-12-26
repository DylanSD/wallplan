//! `wallplan hub`: one page on a home server for every device on the network.
//!
//! - `/` lists every project with a map on the NAS; "Open" starts `wallplan view <project>` for it (once) and
//!   sends the browser there.
//! - `/wallplan/download.sh` installs wallplan on a Mac or Linux machine: `curl -fsSL http://<hub>/wallplan/download.sh | bash`.
//! - `/wallplan/bin/<target>` (and `.sha256`) are the builds that `wallplan nas publish-binary` put on the NAS.
//!
//! It listens on every address but only answers devices with a private address, and only to a Host that is an
//! IP address or this machine's own name, like `wallplan serve --lan`. It holds no secrets: the NAS key stays on
//! the server, and devices get their own.

use anyhow::{Context, Result};
use axum::extract::{ConnectInfo, Path as UrlPath, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::Router;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

/// The builds the hub knows about: `(target, uname -s, uname -m)`.
pub const TARGETS: &[&str] = &["macos-arm64", "macos-x86_64", "linux-x86_64", "linux-arm64"];

/// The target of this binary, e.g. `macos-arm64`.
pub fn this_target() -> String {
    let os = std::env::consts::OS;
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        other => other,
    };
    format!("{os}-{arch}")
}

struct Hub {
    cfg: wallplan_nas::Config,
    exe: std::path::PathBuf,
    names: Vec<String>,
    /// one project opening at a time
    opening: tokio::sync::Mutex<()>,
}

fn nas(h: &Hub) -> Result<wallplan_nas::Nas> {
    wallplan_nas::Nas::new(&h.cfg)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// `host:port` → `host` (IPv6 brackets kept).
fn host_name(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !h.ends_with(':') => h,
        _ => host,
    }
}

async fn guard(State(h): State<Arc<Hub>>, req: Request, next: Next) -> Response {
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
    if !peer.is_some_and(wallplan_server::is_private) {
        return (StatusCode::FORBIDDEN, "only devices on your own network").into_response();
    }
    let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    let name = host_name(&host);
    let bare = name.trim_start_matches('[').trim_end_matches(']');
    if !(bare.parse::<std::net::IpAddr>().is_ok() || name == "localhost" || h.names.iter().any(|n| n == name)) {
        return (StatusCode::FORBIDDEN, "unknown host").into_response();
    }
    next.run(req).await
}

fn host_of(headers: &HeaderMap) -> String {
    headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("127.0.0.1").to_string()
}

/// Everything the index page shows, read from the NAS.
/// Each project and its branches (name, branch pointer).
type Projects = Vec<(String, Vec<(String, serde_json::Value)>)>;

fn projects(h: &Hub) -> Result<Projects> {
    let n = nas(h)?;
    let mut out = Vec::new();
    for e in n.ls("")?.unwrap_or_default() {
        if !e.dir || e.name.starts_with('_') || e.name.starts_with('.') {
            continue;
        }
        let s = wallplan_nas::Sync::new(nas(h)?, &e.name, "hub", &std::env::temp_dir());
        out.push((e.name.clone(), s.list_branches().unwrap_or_default()));
    }
    Ok(out)
}

async fn index(State(h): State<Arc<Hub>>, headers: HeaderMap) -> Response {
    let hh = h.clone();
    let list = tokio::task::spawn_blocking(move || projects(&hh)).await;
    let host = esc(&host_of(&headers));
    let mut rows = String::new();
    match list {
        Ok(Ok(ps)) if ps.is_empty() => rows.push_str("<tr><td colspan=3 class=dim>No maps on the NAS yet. Run <code>wallplan map</code> in a codebase on any device.</td></tr>"),
        Ok(Ok(ps)) => {
            for (p, branches) in ps {
                let latest = branches.iter().max_by(|a, b| a.1["at"].as_str().cmp(&b.1["at"].as_str()));
                let info = latest
                    .map(|(b, v)| {
                        let ver = v["version"].as_str().unwrap_or("");
                        format!(
                            "{} @ <code>{}</code> · {} · {}",
                            esc(b),
                            esc(&ver[..ver.len().min(10)]),
                            esc(v["device"].as_str().unwrap_or("")),
                            esc(v["at"].as_str().unwrap_or("").get(..16).unwrap_or("").replace('T', " ").as_str())
                        )
                    })
                    .unwrap_or_else(|| "no maps yet".into());
                let open = if branches.is_empty() { String::new() } else { format!("<a class=btn href=\"/open/{0}\">Open</a>", esc(&p)) };
                rows.push_str(&format!("<tr><td><b>{}</b></td><td class=dim>{info}</td><td>{open}</td></tr>", esc(&p)));
            }
        }
        _ => rows.push_str("<tr><td colspan=3 class=dim>The NAS didn't answer; try again in a moment.</td></tr>"),
    }
    Html(format!(
        r#"<!doctype html><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1"><title>wallplan</title>
<style>body{{font:15px/1.5 system-ui,sans-serif;background:#111;color:#ddd;max-width:860px;margin:40px auto;padding:0 20px}}
h1{{font-size:22px}}table{{width:100%;border-collapse:collapse}}td{{padding:10px 8px;border-bottom:1px solid #2a2a2a;vertical-align:middle}}
.dim{{color:#888;font-size:13px}}code,pre{{background:#1c1c1c;border-radius:6px;padding:2px 6px;font-size:13px}}pre{{padding:12px;overflow:auto}}
.btn{{background:#2d5bd7;color:#fff;padding:6px 14px;border-radius:6px;text-decoration:none}}</style>
<h1>wallplan</h1><p class=dim>Maps of your codebases, shared through the NAS.</p>
<table>{rows}</table>
<h2 style="font-size:17px;margin-top:36px">Install on a Mac or Linux machine</h2>
<pre>curl -fsSL http://{host}/wallplan/download.sh | bash</pre>
<p class=dim>Then run <code>wallplan map</code> in any codebase: the map is built once per commit and shared here.</p>"#
    ))
    .into_response()
}

/// Start (or find) `wallplan view <project>` and send the browser to it.
async fn open(State(h): State<Arc<Hub>>, UrlPath(project): UrlPath<String>, headers: HeaderMap) -> Response {
    if project.is_empty() || project.starts_with(['_', '.']) || !project.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
        return (StatusCode::BAD_REQUEST, "bad project name").into_response();
    }
    let host = host_of(&headers);
    let name = host_name(&host).to_string();
    let _one = h.opening.lock().await;
    let map = crate::view::cache_root(&project).join("wallplan");
    let port_of = |url: &str| url.rsplit(':').next().and_then(|p| p.trim_end_matches('/').parse::<u16>().ok());
    if let Some(p) = wallplan_server::running(&map).and_then(|u| port_of(&u)) {
        return Redirect::to(&format!("http://{name}:{p}/")).into_response();
    }
    let log = crate::view::cache_root(&project).with_extension("log");
    let _ = std::fs::create_dir_all(log.parent().unwrap());
    let spawned = std::fs::File::create(&log).and_then(|f| {
        let f2 = f.try_clone()?;
        std::process::Command::new(&h.exe)
            .args(["view", &project, "--lan", "--stay", "--no-open", "--port", "4380"])
            .stdout(f)
            .stderr(f2)
            .spawn()
    });
    if let Err(e) = spawned {
        return (StatusCode::INTERNAL_SERVER_ERROR, format!("couldn't start the map: {e}")).into_response();
    }
    for _ in 0..240 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if let Some(p) = wallplan_server::running(&map).and_then(|u| port_of(&u)) {
            return Redirect::to(&format!("http://{name}:{p}/")).into_response();
        }
    }
    let tail = std::fs::read_to_string(&log).unwrap_or_default();
    (StatusCode::BAD_GATEWAY, format!("the map for {project} didn't start:\n\n{tail}")).into_response()
}

async fn download_sh(State(h): State<Arc<Hub>>, headers: HeaderMap) -> Response {
    let host = host_of(&headers);
    // what devices should use for nasd: this hub's host with nasd's own port and path
    let nas_url = {
        let rest = h.cfg.url.split_once("://").map(|x| x.1).unwrap_or(&h.cfg.url);
        let (hostport, path) = rest.split_once('/').unwrap_or((rest, ""));
        let port = hostport.rsplit_once(':').map(|x| x.1).unwrap_or("80");
        format!("http://{}:{port}/{path}", host_name(&host))
    };
    let script = include_str!("download.sh").replace("@BASE@", &format!("http://{host}")).replace("@NAS_URL@", &nas_url);
    ([(header::CONTENT_TYPE, "text/x-shellscript; charset=utf-8")], script).into_response()
}

async fn binary(State(h): State<Arc<Hub>>, UrlPath(file): UrlPath<String>) -> Response {
    let (target, sha) = match file.strip_suffix(".sha256") {
        Some(t) => (t.to_string(), true),
        None => (file.clone(), false),
    };
    if !TARGETS.contains(&target.as_str()) {
        return (StatusCode::NOT_FOUND, "no such build").into_response();
    }
    let path = format!("_bin/latest/wallplan-{target}{}", if sha { ".sha256" } else { "" });
    let got = tokio::task::spawn_blocking(move || nas(&h)?.get(&path)).await;
    match got {
        Ok(Ok(Some((bytes, _)))) => {
            let ct = if sha { "text/plain" } else { "application/octet-stream" };
            ([(header::CONTENT_TYPE, ct)], bytes).into_response()
        }
        Ok(Ok(None)) => (StatusCode::NOT_FOUND, format!("no {target} build yet: on a {target} machine run `wallplan nas publish-binary`")).into_response(),
        _ => (StatusCode::BAD_GATEWAY, "the NAS didn't answer").into_response(),
    }
}

pub fn run(port: u16) -> Result<()> {
    let cfg = wallplan_nas::Config::from_env().map_err(|o| anyhow::anyhow!("the hub needs the NAS: {o}"))?;
    wallplan_nas::connect(Ok(cfg.clone())).map_err(|e| anyhow::anyhow!("the hub needs the NAS: {e}"))?;
    let hub = Arc::new(Hub {
        cfg,
        exe: std::env::current_exe().context("finding this program")?,
        names: wallplan_server::machine_names(),
        opening: tokio::sync::Mutex::new(()),
    });
    let app = Router::new()
        .route("/", get(index))
        .route("/open/{project}", get(open))
        .route("/wallplan/download.sh", get(download_sh))
        .route("/wallplan/bin/{file}", get(binary))
        .layer(middleware::from_fn_with_state(hub.clone(), guard))
        .with_state(hub);
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await.with_context(|| format!("port {port} is taken"))?;
        match wallplan_server::lan_address() {
            Some(ip) => println!("wallplan hub: http://{ip}:{port}  (devices with a private address only)"),
            None => println!("wallplan hub on port {port}"),
        }
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await?;
        Ok(())
    })
}

/// `wallplan nas publish-binary`: put this program on the NAS as the build for its own target, for the hub.
pub fn publish_binary() -> Result<()> {
    use sha2::Digest;
    let cfg = wallplan_nas::Config::from_env().map_err(|o| anyhow::anyhow!("publishing needs the NAS: {o}"))?;
    let n = wallplan_nas::connect(Ok(cfg)).map_err(|e| anyhow::anyhow!("publishing needs the NAS: {e}"))?;
    let exe = std::env::current_exe()?;
    let bytes = std::fs::read(&exe)?;
    let sha = format!("{:x}", sha2::Sha256::digest(&bytes));
    let target = this_target();
    let version = env!("CARGO_PKG_VERSION");
    let tmp = format!("_bin/.upload-{}", wallplan_nas::sync::random_id());
    for dir in [format!("_bin/{version}"), "_bin/latest".to_string()] {
        n.put(&format!("{tmp}.sha256"), format!("{sha}  wallplan\n").into_bytes(), true)?;
        n.put(&tmp, bytes.clone(), true)?;
        n.mkdir(&dir)?;
        n.mv(&tmp, &format!("{dir}/wallplan-{target}"), true)?;
        n.mv(&format!("{tmp}.sha256"), &format!("{dir}/wallplan-{target}.sha256"), true)?;
    }
    println!("published wallplan {version} for {target} ({:.1} MB, sha256 {})", bytes.len() as f64 / 1e6, &sha[..12]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_names() {
        assert_eq!(host_name("192.168.1.2:4300"), "192.168.1.2");
        assert_eq!(host_name("[fd00::1]:4300"), "[fd00::1]");
        assert_eq!(host_name("strix"), "strix");
        assert!(TARGETS.contains(&this_target().as_str()), "{}", this_target());
    }

    #[test]
    fn download_script_is_valid_shell() {
        let s = include_str!("download.sh").replace("@BASE@", "http://h:1").replace("@NAS_URL@", "http://h:2/nas/v1");
        let out = std::process::Command::new("sh").args(["-n", "-c", &s]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
}
