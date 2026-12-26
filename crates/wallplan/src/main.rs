//! wallplan: see how your app fits together. One binary: scan a codebase, build a plain-English map of it,
//! and serve that map locally, with or without an AI coding agent.
//!
//! Based on Floorplan by Hayden Smith (MIT).

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};

mod demo;

#[derive(Parser)]
#[command(name = "wallplan", version, about = "An interactive, plain-English map of a codebase", long_about = None)]
struct Cli {
    /// Keep the map in this folder instead of <root>/wallplan (also WALLPLAN_MAP_DIR), e.g. to map a codebase
    /// without writing into it
    #[arg(long, global = true, value_name = "DIR")]
    map_dir: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

/// `--map-dir` / `WALLPLAN_MAP_DIR`, when given.
static MAP_DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

/// The map folder for `root`: `--map-dir` when given, else `<root>/wallplan` (or an existing Floorplan map).
fn map_of(root: &Path) -> PathBuf {
    match MAP_DIR.get().cloned().flatten() {
        Some(d) => d,
        None => wallplan_core::discover::map_dir(root),
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Find every repo and file, and read imports, endpoints and web requests
    Scan {
        root: Option<PathBuf>,
        /// Read files up to this size (KB)
        #[arg(long, default_value_t = 2048)]
        max_file_kb: u64,
        #[arg(long)]
        include_worktrees: bool,
        /// Print one JSON object instead of the summary
        #[arg(long)]
        json: bool,
    },
    /// Check architecture.json and descriptions, and build the map
    Build {
        root: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Scan again, carry descriptions over to moved files, flag changed ones, and rebuild
    Refresh { root: Option<PathBuf> },
    /// Write a starter architecture.json from the code's packages, with no agent needed
    Init {
        root: Option<PathBuf>,
        #[arg(long)]
        force: bool,
    },
    /// Worksheets for files and endpoints that still need descriptions; --run fills them in with an agent
    Describe {
        root: Option<PathBuf>,
        #[arg(long)]
        run: bool,
        /// claude, codex, pi, api, or a command template
        #[arg(long)]
        engine: Option<String>,
    },
    /// Do everything: scan, init when there's no architecture.json, build, and open the map
    Map {
        root: Option<PathBuf>,
        #[arg(long)]
        no_open: bool,
        /// Scan and build, but don't start the server
        #[arg(long)]
        no_serve: bool,
    },
    /// Try it without a codebase: write a made-up online shop, map it, and open the map
    Demo {
        /// Where to write the shop (default: a wallplan-demo folder in the system's temp folder)
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Components per screen area; 8 makes about 330 files, 60 about 2,500
        #[arg(long, default_value_t = 8)]
        scale: usize,
        #[arg(long, default_value_t = 4378)]
        port: u16,
        #[arg(long)]
        no_open: bool,
        /// Write and map it, but don't start the server
        #[arg(long)]
        no_serve: bool,
    },
    /// Serve the map on 127.0.0.1
    Serve {
        root: Option<PathBuf>,
        #[arg(long, default_value_t = 4378)]
        port: u16,
        #[arg(long)]
        engine: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        no_open: bool,
        /// Stop the server running for this map
        #[arg(long)]
        stop: bool,
        /// Let other devices on your home network open the map (http://<this machine's address>:<port>);
        /// anything from outside your network is refused
        #[arg(long)]
        lan: bool,
        /// Keep running even when nobody uses it (for running as a service)
        #[arg(long)]
        stay: bool,
    },
    /// Write a self-contained HTML copy to send to someone
    Export {
        root: Option<PathBuf>,
        file: Option<PathBuf>,
        /// flows,notes,recent,health
        #[arg(long, default_value = "flows,notes")]
        include: String,
    },
    /// Look things up in the map (for agents and scripts)
    Query { root: Option<PathBuf>, q: Vec<String> },
    /// Which agent harnesses are installed
    Engines,
}

fn root_of(r: Option<PathBuf>) -> Result<PathBuf> {
    let r = r.unwrap_or_else(|| PathBuf::from("."));
    r.canonicalize().with_context(|| format!("no such folder: {}", r.display()))
}

fn scan(root: &Path, max_file_kb: u64, include_worktrees: bool) -> Result<wallplan_scan::ScanResult> {
    wallplan_scan::scan(&wallplan_scan::ScanOptions {
        root: root.to_path_buf(),
        out: MAP_DIR.get().cloned().flatten().map(|d| d.join(".cache").join("scan.ndjson")),
        max_file_kb,
        include_worktrees,
        include: vec!["code".into()],
    })
}

fn opts(root: &Path) -> wallplan_build::BuildOptions {
    wallplan_build::BuildOptions {
        root: root.to_path_buf(),
        map_dir: map_of(root),
        ..Default::default()
    }
}

fn read_scan(root: &Path) -> Result<wallplan_core::model::Scan> {
    let map = map_of(root);
    let scan_file = map.join(".cache").join("scan.ndjson");
    if !scan_file.exists() {
        bail!("No scan yet. Run: wallplan scan {}", root.display());
    }
    wallplan_scan::read_scan(&scan_file)
}

/// Write the map's files and load the graph into the database, keeping every comment and edit.
fn publish(out: &wallplan_build::BuildOutput, map: &Path) -> Result<()> {
    wallplan_build::write_outputs(out, map)?;
    let mut store = wallplan_store::Store::open(&map.join("wallplan.db"))?;
    store.import_graph_file(&map.join("graph.ndjson"))?;
    Ok(())
}

fn build(root: &Path) -> Result<wallplan_build::BuildOutput> {
    let scan = read_scan(root)?;
    let o = opts(root);
    let out = wallplan_build::build(&o, &scan)?;
    if out.ok() {
        publish(&out, &o.map_dir)?;
    }
    Ok(out)
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let dir = cli.map_dir.clone().or_else(|| std::env::var_os("WALLPLAN_MAP_DIR").filter(|v| !v.is_empty()).map(PathBuf::from));
    let dir = match dir {
        Some(d) => {
            std::fs::create_dir_all(&d).with_context(|| format!("creating {}", d.display()))?;
            Some(d.canonicalize()?)
        }
        None => None,
    };
    let _ = MAP_DIR.set(dir);
    match cli.cmd {
        Cmd::Scan { root, max_file_kb, include_worktrees, json } => {
            let root = root_of(root)?;
            let r = scan(&root, max_file_kb, include_worktrees)?;
            if json {
                println!("{}", serde_json::json!({
                    "schema": "wallplan/scan-result@1", "ok": r.problems.is_empty(), "scanFile": r.out_file,
                    "seconds": r.seconds, "files": r.scan.files.len(), "problems": r.problems, "summary": r.summary,
                }));
            } else {
                println!("{}", r.summary);
            }
        }
        Cmd::Build { root, json } => {
            let root = root_of(root)?;
            let out = build(&root)?;
            if json {
                println!("{}", serde_json::json!({ "schema": "wallplan/build-result@1", "ok": out.errors.is_empty(), "errors": out.errors, "warnings": out.warnings, "report": out.report }));
            } else {
                println!("{}", out.report);
            }
            if !out.errors.is_empty() {
                std::process::exit(1);
            }
        }
        Cmd::Refresh { root } => {
            let root = root_of(root)?;
            let o = opts(&root);
            let graph_file = o.map_dir.join("graph.json");
            if !graph_file.exists() {
                bail!("No map yet to refresh. Run: wallplan map {}", root.display());
            }
            let old = wallplan_build::read_graph(&graph_file)?;
            let r = scan(&root, 2048, false)?;
            let out = wallplan_build::refresh(&o, &old, &r.scan)?;
            if out.build.ok() {
                publish(&out.build, &o.map_dir)?;
            }
            println!("{}", out.report);
        }
        Cmd::Init { root, force } => {
            let root = root_of(root)?;
            let map = map_of(&root);
            let arch_file = map.join("architecture.json");
            if arch_file.exists() && !force {
                bail!("{} already exists (pass --force to replace it)", arch_file.display());
            }
            let r = scan(&root, 2048, false)?;
            let arch = wallplan_build::init_architecture(&r.scan);
            std::fs::create_dir_all(&map)?;
            std::fs::write(&arch_file, serde_json::to_string_pretty(&arch)? + "\n")?;
            println!("wrote {} with {} parts. Edit it, or ask your agent to, then run: wallplan build", arch_file.display(), arch.nodes.len());
        }
        Cmd::Describe { root, run, engine } => {
            let root = root_of(root)?;
            let o = opts(&root);
            let graph_file = o.map_dir.join("graph.json");
            if !graph_file.exists() {
                bail!("Build the map first: wallplan build {}", root.display());
            }
            let graph = wallplan_build::read_graph(&graph_file)?;
            let scan = read_scan(&root).ok();
            let d = wallplan_build::describe_worksheets(&o, &wallplan_build::DescribeOptions::default(), &graph, scan.as_ref())?;
            println!("{}", d.report);
            if run && !d.worksheets.is_empty() {
                let engine = pick_engine(engine.as_deref())?;
                let rt = tokio::runtime::Runtime::new()?;
                rt.block_on(describe_all(&engine, &root, &d.worksheets))?;
                let out = build(&root)?;
                println!("{}", out.report);
            }
        }
        Cmd::Map { root, no_open, no_serve } => {
            let root = root_of(root)?;
            map_and_serve(&root, 4378, !no_open, !no_serve)?;
        }
        Cmd::Demo { dir, scale, port, no_open, no_serve } => {
            let dir = dir.unwrap_or_else(|| std::env::temp_dir().join("wallplan-demo"));
            let n = demo::write(&dir, scale)?;
            let root = dir.canonicalize()?;
            println!("DEMO  wrote a made-up shop ({n} files) to {}", root.display());
            map_and_serve(&root, port, !no_open, !no_serve)?;
        }
        Cmd::Serve { root, port, engine, model, no_open, stop, lan, stay } => {
            let root = root_of(root)?;
            if stop {
                wallplan_server::stop(&map_of(&root))?;
                println!("stopped");
                return Ok(());
            }
            serve(&root, port, engine, model, !no_open, lan, stay)?;
        }
        Cmd::Export { root, file, include } => {
            let root = root_of(root)?;
            let map = map_of(&root);
            let store = wallplan_store::Store::open(&map.join("wallplan.db"))?;
            let parts: Vec<String> = include.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            let path = wallplan_server::export(&store, &map, file.as_deref(), &parts)?;
            println!("wrote {}", path.display());
        }
        Cmd::Query { root, q } => {
            let root = root_of(root)?;
            let map = map_of(&root);
            let store = wallplan_store::Store::open(&map.join("wallplan.db"))?;
            let hits = store.search(&q.join(" "), 50)?;
            println!("{}", serde_json::to_string_pretty(&hits)?);
        }
        Cmd::Engines => {
            let found = wallplan_harness::detect();
            if found.is_empty() {
                println!("no agent found (Claude Code, Codex or pi); set ANTHROPIC_API_KEY for map-only answers");
            }
            for e in found {
                println!("{}", e.name());
            }
        }
    }
    Ok(())
}

fn pick_engine(name: Option<&str>) -> Result<wallplan_harness::Engine> {
    use wallplan_harness::Engine;
    Ok(match name {
        Some("claude") => Engine::Claude,
        Some("codex") => Engine::Codex,
        Some("pi") => Engine::Pi,
        Some("api") => Engine::Api { provider: "anthropic".into(), model: "claude-sonnet-5-5".into() },
        Some(cmd) => Engine::Command(cmd.into()),
        None => wallplan_harness::detect().into_iter().next().context("no agent found: install Claude Code, Codex or pi, or pass --engine")?,
    })
}

/// Scan, write a starter architecture.json when there is none, build, then serve.
fn map_and_serve(root: &Path, port: u16, open_browser: bool, serve_it: bool) -> Result<()> {
    let r = scan(root, 2048, false)?;
    let map = map_of(root);
    let arch_file = map.join("architecture.json");
    if !arch_file.exists() {
        let arch = wallplan_build::init_architecture(&r.scan);
        std::fs::create_dir_all(&map)?;
        std::fs::write(&arch_file, serde_json::to_string_pretty(&arch)? + "\n")?;
        println!("no architecture.json yet: wrote a starter one from the code's packages");
    }
    let out = build(root)?;
    println!("{}", out.report);
    if !out.errors.is_empty() {
        std::process::exit(1);
    }
    if serve_it {
        serve(root, port, None, None, open_browser, false, false)?;
    }
    Ok(())
}

fn serve(root: &Path, port: u16, engine: Option<String>, model: Option<String>, open_browser: bool, lan: bool, stay: bool) -> Result<()> {
    let map = map_of(root);
    if let Some(url) = wallplan_server::running(&map) {
        println!("WALLPLAN  {url}  (already running)");
        if open_browser {
            let _ = open::that(&url);
        }
        return Ok(());
    }
    // the agent named with --engine, else the first one installed (Claude Code, Codex, pi, then the API)
    let engine = match engine {
        Some(e) => Some(pick_engine(Some(&e))?),
        None => wallplan_harness::detect().into_iter().next(),
    };
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(wallplan_server::serve(wallplan_server::ServeOptions {
        root: root.to_path_buf(),
        map_dir: map,
        port,
        engine,
        model,
        open_browser,
        lan,
        stay,
    }))
}

/// Fill in every worksheet with an agent, one at a time, writing each descriptions file as it comes back.
async fn describe_all(engine: &wallplan_harness::Engine, root: &Path, sheets: &[wallplan_build::Worksheet]) -> Result<()> {
    use wallplan_core::model::Descriptions;
    for (i, w) in sheets.iter().enumerate() {
        let text = std::fs::read_to_string(root.join(&w.worksheet)).with_context(|| format!("reading {}", w.worksheet))?;
        let desc_path = root.join(&w.descriptions);
        let skeleton: Descriptions = serde_json::from_str(&std::fs::read_to_string(&desc_path)?)?;
        let ws = wallplan_harness::describe::Worksheet { key: w.key.clone(), text, skeleton: skeleton.clone() };
        println!("[{}/{}] {} ({} files, {} endpoints, {} groups) with {}", i + 1, sheets.len(), w.node, w.files, w.routes, w.groups, engine.name());
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let printer = tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                if let wallplan_harness::Event::Status(s) = ev {
                    eprintln!("    {s}");
                }
            }
        });
        let got = wallplan_harness::describe::run(engine, &ws, root, None, tx).await;
        let _ = printer.await;
        match got {
            Ok(d) => {
                let merged = wallplan_harness::describe::merge(&skeleton, &d);
                let missing = wallplan_harness::describe::missing(&skeleton, &merged);
                std::fs::write(&desc_path, serde_json::to_string_pretty(&merged)? + "\n")?;
                if !missing.is_empty() {
                    println!("    still missing {}: {}", missing.len(), missing.iter().take(5).cloned().collect::<Vec<_>>().join(", "));
                }
            }
            Err(e) => println!("    failed: {e}"),
        }
    }
    Ok(())
}
