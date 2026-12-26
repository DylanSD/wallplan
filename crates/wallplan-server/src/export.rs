//! A self-contained copy of the map to share (Floorplan's `exportMap`): the whole graph inline, no server,
//! no Ask bar, and only the extras asked for (`flows`, `notes`, `recent`, `health`; default flows and notes).

use crate::api::{body_json, with_store, ApiError};
use crate::App;
use anyhow::Result;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wallplan_store::Store;

pub const EXPORT_PARTS: &[&str] = &["flows", "notes", "recent", "health"];
pub const EXPORT_DEFAULT: &[&str] = &["flows", "notes"];

/// The page and its file name.
pub fn export_html(
    store: &Store,
    include: &[String],
    extra_flows: &[Value],
) -> Result<(String, String)> {
    let mut doc = Vec::new();
    store.write_graph_json(&mut doc)?;
    let mut g: Value = serde_json::from_slice(&doc)?;
    let on: Vec<&str> = EXPORT_PARTS
        .iter()
        .copied()
        .filter(|p| include.iter().any(|i| i.eq_ignore_ascii_case(p)))
        .collect();
    if let Some(m) = g.get_mut("meta").and_then(|m| m.as_object_mut()) {
        // the folder path is this computer's; a remote can carry a sign-in token
        m.insert("root".into(), Value::Null);
        if let Some(Value::Array(repos)) = m.get_mut("repos") {
            for r in repos.iter_mut().filter_map(|r| r.as_object_mut()) {
                r.remove("remote");
            }
        }
        m.insert("exported".into(), json!({ "at": now(), "include": on }));
    }
    if on.contains(&"flows") {
        if let Some(Value::Array(flows)) = g.get_mut("flows") {
            for f in extra_flows {
                if !flows.iter().any(|x| x.get("id") == f.get("id")) {
                    flows.push(f.clone());
                }
            }
        }
    } else {
        g["flows"] = json!([]);
        g["tour"] = json!([]);
    }
    if !on.contains(&"notes") {
        if let Some(Value::Array(files)) = g.get_mut("files") {
            for f in files.iter_mut().filter_map(|f| f.as_object_mut()) {
                f.remove("note");
            }
        }
    }
    if let Some(o) = g.as_object_mut() {
        if !on.contains(&"recent") {
            o.remove("recent");
        }
        if !on.contains(&"health") {
            o.remove("health");
        } else if let Some(Value::Array(d)) =
            o.get_mut("health").and_then(|h| h.get_mut("dismissed"))
        {
            // reasons are notes to self
            for x in d.iter_mut().filter_map(|x| x.as_object_mut()) {
                x.remove("reason");
            }
        }
    }
    let name = g["project"]["name"].as_str().unwrap_or("").to_string();
    let mut slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let slug = slug.trim_matches('-');
    let file = format!(
        "{}-map.html",
        if slug.is_empty() { "wallplan" } else { slug }
    );
    let graph = serde_json::to_string(&g)?;
    let title = if name.is_empty() {
        "wallplan".to_string()
    } else {
        name
    };
    let html = wallplan_viewer::render(&wallplan_viewer::Page {
        title: &title,
        boot_json: r#"{"server":false}"#,
        inline_graph_json: Some(&graph),
    });
    Ok((html, file))
}

fn now() -> String {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    d.as_secs().to_string()
}

/// Write a self-contained copy: to `file`, or `<map>/<project>-map.html`. Returns where it went.
pub fn export(
    store: &Store,
    map_dir: &Path,
    file: Option<&Path>,
    include: &[String],
) -> Result<PathBuf> {
    let include: Vec<String> = if include.is_empty() {
        EXPORT_DEFAULT.iter().map(|s| s.to_string()).collect()
    } else {
        include.to_vec()
    };
    let (html, name) = export_html(store, &include, &[])?;
    let dest = file
        .map(Path::to_path_buf)
        .unwrap_or_else(|| map_dir.join(name));
    std::fs::write(&dest, html)?;
    Ok(dest)
}

/// `POST /api/export {include?, flows?}`: the page, as a download (as Floorplan's server answers).
pub(crate) async fn export_handler(
    State(app): State<Arc<App>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let b = body_json(&body);
    let include: Vec<String> = match b.get("include").and_then(|v| v.as_array()) {
        Some(a) => a
            .iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect(),
        None => EXPORT_DEFAULT.iter().map(|s| s.to_string()).collect(),
    };
    let flows: Vec<Value> = b
        .get("flows")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .take(50)
        .collect();
    let (html, name) = with_store(&app, move |s| export_html(s, &include, &flows)).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        html,
    )
        .into_response())
}
