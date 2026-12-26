//! Writing the map: graph.json (Floorplan's shape, for the existing viewer), graph.ndjson (streamed, one
//! record per line) and index.html (self-contained when the graph is small enough to inline).

use crate::build::{BuildOutput, INLINE_LIMIT};
use crate::util::fmt_num;
use anyhow::Context;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use wallplan_core::model::Graph;
use wallplan_core::ndjson::Writer;

/// What [`write_outputs`] wrote, and the report lines that say so.
#[derive(Debug, Clone, Default)]
pub struct Written {
    pub files: Vec<PathBuf>,
    /// True when index.html holds the whole graph; false when it says to run `wallplan serve`.
    pub inline: bool,
    pub report: Vec<String>,
}

const GITIGNORE: &str = "# wallplan keeps its map out of git: this ignores everything in this folder, this file included.\n*\n";

/// Keeps the map folder out of git: its own .gitignore ignores everything in it. Returns a warning when git
/// already tracks files there.
fn keep_out_of_git(dir: &Path) -> Option<String> {
    let gi = dir.join(".gitignore");
    let current = fs::read_to_string(&gi).unwrap_or_default();
    // an existing Floorplan .gitignore does the same job
    if !current.lines().any(|l| l.trim() == "*") {
        let _ = fs::write(&gi, GITIGNORE);
    }
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(["ls-files", "--", "."]).output().ok()?;
    let tracked = String::from_utf8_lossy(&out.stdout).lines().filter(|l| !l.is_empty()).count();
    if tracked == 0 {
        return None;
    }
    let rel = dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    Some(format!("{tracked} file(s) in {rel}/ were committed to git before; they stay tracked until you run: git rm -r --cached {rel}  (this keeps the files on disk)"))
}

/// The graph as NDJSON records: `meta`, then `node`, `package`, `file`, `route`, `tree`, `link`, `flow`,
/// `tour`, `health`, `screen`, `end`. Streams: no record is held as text longer than its own line.
pub fn write_graph_ndjson<W: Write>(g: &Graph, w: W) -> std::io::Result<W> {
    let mut out = Writer::new(w);
    let meta = serde_json::json!({ "schema": g.schema, "compat": g.compat, "meta": g.meta, "project": g.project, "recent": g.recent });
    out.record("meta", &meta)?;
    for n in &g.nodes {
        out.record("node", n)?;
    }
    for p in &g.packages {
        out.record("package", p)?;
    }
    for f in &g.files {
        out.record("file", f)?;
    }
    for r in &g.routes {
        out.record("route", r)?;
    }
    for t in &g.tree {
        out.record("tree", t)?;
    }
    for l in &g.links {
        out.record("link", l)?;
    }
    for f in &g.flows {
        out.record("flow", f)?;
    }
    for t in &g.tour {
        out.record("tour", t)?;
    }
    if let Some(h) = &g.health {
        out.record("health", h)?;
    }
    for s in &g.screens {
        out.record("screen", &serde_json::json!({ "screen": s }))?;
    }
    out.record("end", &serde_json::json!({ "nodes": g.nodes.len(), "files": g.files.len(), "routes": g.routes.len(), "tree": g.tree.len(), "links": g.links.len() }))?;
    out.flush()?;
    out.into_inner()
}

/// Read a graph.json written by wallplan or by Floorplan.
pub fn read_graph(path: &Path) -> anyhow::Result<Graph> {
    let f = fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(serde_json::from_reader(std::io::BufReader::new(f))?)
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Write graph.json, graph.ndjson and index.html into `map_dir`. Refuses a build that has errors.
pub fn write_outputs(out: &BuildOutput, map_dir: &Path) -> anyhow::Result<Written> {
    anyhow::ensure!(out.errors.is_empty(), "the build has {} error(s); fix them before writing the map", out.errors.len());
    fs::create_dir_all(map_dir)?;
    let git = keep_out_of_git(map_dir);
    let mut w = Written::default();

    let tmp = map_dir.join(".graph.json.tmp");
    {
        let mut f = BufWriter::with_capacity(1 << 16, fs::File::create(&tmp)?);
        serde_json::to_writer(&mut f, &out.graph)?;
        f.flush()?;
    }
    let graph_json = map_dir.join("graph.json");
    let size = fs::metadata(&tmp)?.len() as usize;
    fs::rename(&tmp, &graph_json)?;
    w.files.push(graph_json.clone());

    let nd = map_dir.join("graph.ndjson");
    let tmp = map_dir.join(".graph.ndjson.tmp");
    write_graph_ndjson(&out.graph, fs::File::create(&tmp)?)?;
    fs::rename(&tmp, &nd)?;
    w.files.push(nd);

    let name = out.graph.project.get("name").and_then(|v| v.as_str()).unwrap_or("wallplan");
    let title = format!("{name} map");
    w.inline = size <= INLINE_LIMIT;
    let html = if w.inline {
        let json = fs::read_to_string(&graph_json)?;
        wallplan_viewer::render(&wallplan_viewer::Page { title: &title, boot_json: r#"{"server":false}"#, inline_graph_json: Some(&json) })
    } else {
        too_big_page(&title, size)
    };
    let index = map_dir.join("index.html");
    fs::write(&index, &html)?;
    w.files.push(index);

    w.report.push(match git {
        Some(g) => format!("GIT  ! {g}"),
        None => format!("GIT  {}/ is kept out of git (it ignores itself)", map_dir.file_name().map(|s| s.to_string_lossy()).unwrap_or_default()),
    });
    w.report.push(String::new());
    let kb = fmt_num((html.len() as f64 / 1024.0).round() as u64);
    w.report.push(if w.inline {
        format!("✓ wrote index.html ({kb} KB), graph.json and graph.ndjson")
    } else {
        format!("✓ wrote graph.json and graph.ndjson; the map is too big to put in one page ({} MB), so open it with: wallplan serve", size / (1024 * 1024))
    });
    Ok(w)
}

fn too_big_page(title: &str, size: usize) -> String {
    let title = escape_html(title);
    format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{title}</title>\
<style>body{{font:16px/1.5 system-ui,sans-serif;max-width:40em;margin:4em auto;padding:0 1em;color:#222}}code{{background:#f2f2f2;padding:.1em .3em;border-radius:3px}}</style></head>\
<body><h1>{title}</h1><p>This map is too big to open as one file ({} MB of data). Open it with the map's own server, which loads one part of the map at a time:</p>\
<p><code>wallplan serve</code></p><p>Run it in the codebase's folder; it opens the map in your browser.</p></body></html>",
        size / (1024 * 1024)
    )
}
