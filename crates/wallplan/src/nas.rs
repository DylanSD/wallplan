//! Sharing through a NAS from the command line: on by itself whenever a nasd key is configured (`--no-nas` or
//! `WALLPLAN_NAS=0` turn it off for a run). Commands pull first and push after; `serve` keeps syncing while it
//! runs. When the NAS can't be used, everything works locally and one line says why.

use crate::demo;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wallplan_nas::{DbPull, DbPush, InputChange, MapKey, Sync};

/// `--no-nas`, `--nas-project`.
pub static NO_NAS: AtomicBool = AtomicBool::new(false);
pub static PROJECT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

fn say(msg: &str) {
    eprintln!("NAS   {msg}");
}

/// The project's name on the NAS: `--nas-project`, `demo-shop` for the demo, else from the repo.
pub fn project_for(root: &Path) -> String {
    if let Some(Some(p)) = PROJECT.get() {
        return wallplan_nas::version::slug(p);
    }
    if demo::version(root).is_some() {
        return demo::NAS_PROJECT.into();
    }
    wallplan_nas::project_slug(root)
}

/// The NAS for this run, or None (saying why, in one line).
pub fn start(root: &Path, map_dir: &Path) -> Option<Sync> {
    let cfg = if NO_NAS.load(Ordering::Relaxed) { Err(wallplan_nas::Off::Disabled) } else { wallplan_nas::Config::from_env() };
    match wallplan_nas::connect(cfg) {
        Ok(nas) => Some(Sync::new(nas, &project_for(root), &wallplan_nas::device_name(), map_dir)),
        Err(why) => {
            say(&format!("sync skipped: {why}; working locally"));
            None
        }
    }
}

/// The code version of `root` (the demo's own, a git commit, or None).
pub fn code_version(root: &Path) -> Option<wallplan_nas::CodeVersion> {
    if let Some(v) = demo::version(root) {
        return Some(wallplan_nas::CodeVersion { version: v, commit: None, branch: None, dirty: false });
    }
    wallplan_nas::code_version(root)
}

pub fn key(root: &Path, map_dir: &Path) -> Option<MapKey> {
    Some(MapKey { code: code_version(root)?, inputs: wallplan_nas::inputs_hash(map_dir, env!("CARGO_PKG_VERSION")) })
}

fn short(v: &str) -> String {
    match v.split_once('+') {
        Some((c, d)) => format!("{}+{d}", &c[..c.len().min(10)]),
        None if v.len() == 40 => v[..10].to_string(),
        None => v.to_string(),
    }
}

fn input_lines(changes: &[InputChange]) {
    for c in changes {
        match c {
            InputChange::Downloaded(n) => say(&format!("got {n} from the NAS")),
            InputChange::Uploaded(n) => say(&format!("sent {n}")),
            InputChange::Conflict { name, saved_as } => say(&format!(
                "{name} was changed here and on the NAS: kept the NAS's copy, yours is in {}",
                saved_as.display()
            )),
        }
    }
}

fn failed(s: &Sync, what: &str, e: &anyhow::Error) {
    s.note_result(Some(e));
    say(&format!("{what} failed: {e}; working locally, will sync next time"));
}

/// Pull inputs and user data. Returns false when the NAS failed (the rest of the run stays local).
pub fn pull(s: &Sync) -> bool {
    let t = Instant::now();
    match s.pull() {
        Ok((inputs, db)) => {
            input_lines(&inputs);
            if let DbPull::Merged(st) = db {
                if st.changed() {
                    say(&format!(
                        "merged user data from the NAS: {} added, {} changed, {} deleted, {} history ({:.1}s)",
                        st.added, st.updated, st.deleted, st.history, t.elapsed().as_secs_f64()
                    ));
                }
            }
            true
        }
        Err(e) => {
            failed(s, "pull", &e);
            false
        }
    }
}

/// Push inputs and user data under the NAS's lock.
pub fn push(s: &Sync) -> bool {
    match s.push() {
        Ok((inputs, db)) => {
            input_lines(&inputs);
            if let DbPush::Pushed(_) = db {
                say(&format!("user data sent to {}/", s.project));
            }
            s.note_result(None);
            true
        }
        Err(e) => {
            failed(s, "push", &e);
            false
        }
    }
}

/// Download the map for `key` when the NAS has one, and load it into the database. Returns its map.json.
pub fn fetch(s: &Sync, key: &MapKey) -> Option<serde_json::Value> {
    let t = Instant::now();
    match s.fetch_map(key) {
        Ok(Some(info)) => {
            let map = &s.map_dir;
            let imported = wallplan_store::Store::open(&map.join("wallplan.db"))
                .and_then(|mut st| st.import_graph_file(&map.join("graph.ndjson")));
            if let Err(e) = imported {
                say(&format!("the NAS's map didn't load ({e:#}); building it here"));
                return None;
            }
            let _ = std::fs::write(map.join(".cache").join("scan.version"), &key.code.version);
            say(&format!(
                "map for {} from the NAS (built on {} at {}): no scan needed, {:.1}s",
                short(&key.code.version),
                info["device"].as_str().unwrap_or("?"),
                info["at"].as_str().unwrap_or("?"),
                t.elapsed().as_secs_f64()
            ));
            Some(info)
        }
        Ok(None) => None,
        Err(e) => {
            say(&format!("couldn't get the map from the NAS ({e}); building it here"));
            None
        }
    }
}

/// Upload a freshly built map and point its branch at it.
pub fn share(s: &Sync, key: &MapKey, report: &str) {
    let t = Instant::now();
    match s.upload_map(key, report) {
        Ok(true) => say(&format!("map for {} sent to {}/ ({:.1}s)", short(&key.code.version), s.project, t.elapsed().as_secs_f64())),
        Ok(false) => say(&format!("the NAS already has the map for {}", short(&key.code.version))),
        Err(e) => return failed(s, "sending the map", &e),
    }
    if let Err(e) = s.set_branch(key) {
        failed(s, "updating the branch", &e);
    }
}

/// Keeps a served map in sync: pushes user data 10 s after the last change, pulls every 30 s. Never in the way
/// of the server: its own thread and database connection; when the NAS is down it retries later.
pub struct Background {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Background {
    pub fn start(s: Sync) -> Background {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = std::thread::spawn(move || run(s, flag));
        Background { stop, handle: Some(handle) }
    }

    /// Stop, sending what's left.
    pub fn finish(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

const QUIET: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(30);

fn run(s: Sync, stop: Arc<AtomicBool>) {
    let db = s.map_dir.join("wallplan.db");
    let Ok(store) = wallplan_store::Store::open(&db) else { return };
    let mut seen = (store.data_version().unwrap_or(0), store.user_data_digest().unwrap_or_default());
    let mut changed_at: Option<Instant> = None;
    let mut last_poll = Instant::now();
    let mut retry_at = Instant::now();
    let mut down = false;
    let attempt = |s: &Sync, down: &mut bool, retry_at: &mut Instant| -> bool {
        match s.push() {
            Ok(_) => {
                if *down {
                    say("the NAS is back: synced");
                }
                *down = false;
                s.note_result(None);
                true
            }
            Err(e) => {
                if !*down {
                    say(&format!("sync failed ({e}); changes are kept here and sent when the NAS answers"));
                }
                *down = true;
                s.note_result(Some(&e));
                *retry_at = Instant::now() + RETRY;
                false
            }
        }
    };
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(500));
        let dv = store.data_version().unwrap_or(0);
        if dv != seen.0 {
            let d = store.user_data_digest().unwrap_or_default();
            if d != seen.1 {
                changed_at = Some(Instant::now());
            }
            seen = (dv, d);
        }
        if changed_at.is_some_and(|t| t.elapsed() >= QUIET) && Instant::now() >= retry_at {
            if s.db_dirty().unwrap_or(true) && !attempt(&s, &mut down, &mut retry_at) {
                continue;
            }
            changed_at = None;
        }
        if last_poll.elapsed() >= POLL && Instant::now() >= retry_at {
            last_poll = Instant::now();
            match s.pull_db() {
                Ok(DbPull::Merged(st)) if st.changed() => {
                    say(&format!("merged changes from another device ({} added, {} changed, {} deleted)", st.added, st.updated, st.deleted));
                    seen = (store.data_version().unwrap_or(0), store.user_data_digest().unwrap_or_default());
                    // ours had changes of our own too: send the union
                    if s.db_dirty().unwrap_or(false) {
                        changed_at = Some(Instant::now() - QUIET);
                    }
                    if down {
                        say("the NAS is back");
                        down = false;
                    }
                }
                Ok(_) => {
                    if down {
                        say("the NAS is back");
                        down = false;
                        changed_at = changed_at.or(Some(Instant::now() - QUIET));
                    }
                }
                Err(e) => {
                    if !down {
                        say(&format!("couldn't check the NAS ({e}); will try again"));
                    }
                    down = true;
                    s.note_result(Some(&e));
                    retry_at = Instant::now() + RETRY;
                }
            }
        }
    }
    if s.db_dirty().unwrap_or(false) {
        attempt(&s, &mut down, &mut retry_at);
    }
}

/// `wallplan nas status`.
pub fn status(root: &Path, map_dir: &Path) {
    let project = project_for(root);
    let cfg = if NO_NAS.load(Ordering::Relaxed) { Err(wallplan_nas::Off::Disabled) } else { wallplan_nas::Config::from_env() };
    let line = |k: &str, v: String| println!("{k:<11}{v}");
    line("project", format!("{project}  (device {})", wallplan_nas::device_name()));
    let key = key(root, map_dir);
    match &key {
        Some(k) => line(
            "version",
            format!(
                "{}{}{}  inputs {}",
                short(&k.code.version),
                k.code.branch.as_deref().map(|b| format!("  on {b}")).unwrap_or_default(),
                if k.code.dirty { "  (uncommitted changes)" } else { "" },
                k.inputs
            ),
        ),
        None => line("version", "not a git repo: maps aren't shared, user data is".into()),
    }
    let nas = match wallplan_nas::connect(cfg) {
        Ok(n) => n,
        Err(why) => {
            line("NAS", format!("not used: {why}"));
            local_state(map_dir, &line);
            return;
        }
    };
    line("NAS", "reachable".into());
    match nas.me() {
        Ok(me) => line("key", format!("{} · {} · folder {}", me.name, if me.write { "read-write" } else { "read-only" }, me.root)),
        Err(e) => line("key", format!("refused: {e}")),
    }
    let s = Sync::new(nas, &project, &wallplan_nas::device_name(), map_dir);
    if let Some(k) = &key {
        match s.map_info(k) {
            Ok(Some(i)) => line("map", format!("on the NAS (built on {} at {})", i["device"].as_str().unwrap_or("?"), i["at"].as_str().unwrap_or("?"))),
            Ok(None) => line("map", "not on the NAS yet (the next map or build sends it)".into()),
            Err(e) => line("map", format!("couldn't check: {e}")),
        }
    }
    match s.list_branches() {
        Ok(b) if b.is_empty() => line("branches", "none yet".into()),
        Ok(b) => {
            for (i, (name, v)) in b.iter().enumerate() {
                line(
                    if i == 0 { "branches" } else { "" },
                    format!("{name} → {}  ({}, {})", short(v["version"].as_str().unwrap_or("?")), v["device"].as_str().unwrap_or("?"), v["at"].as_str().unwrap_or("?")),
                );
            }
        }
        Err(e) => line("branches", format!("couldn't list: {e}")),
    }
    let st = s.load_state();
    let remote = s.nas.etag(&s.path("wallplan.db"));
    let dirty = s.db_dirty().unwrap_or(true);
    line(
        "user data",
        format!(
            "NAS {} · last synced {} · here: {}",
            match &remote {
                Ok(Some(t)) => t.clone(),
                Ok(None) => "none yet".into(),
                Err(e) => format!("? ({e})"),
            },
            st.db_etag.as_deref().unwrap_or("never"),
            if dirty { "changes not sent yet" } else { "in sync" }
        ),
    );
    match s.lock_holder() {
        Ok(None) => line("lock", "free".into()),
        Ok(Some(l)) => line("lock", format!("held by {} (pid {}) since {}{}", l.device, l.pid, l.at, if l.expired() { ", expired" } else { "" })),
        Err(e) => line("lock", format!("? ({e})")),
    }
    local_state(map_dir, &line);
}

fn local_state(map_dir: &Path, line: &dyn Fn(&str, String)) {
    let st: wallplan_nas::State = std::fs::read_to_string(map_dir.join(".cache").join("nas.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    line("last sync", st.last_sync.unwrap_or_else(|| "never".into()));
    if let Some(e) = st.last_error {
        line("last error", format!("{e} (local changes wait for the next sync)"));
    }
}

/// `wallplan nas ls`.
pub fn ls(s: &Sync) -> anyhow::Result<()> {
    println!("{}/", s.project);
    for (v, i, info) in s.list_maps()? {
        println!(
            "  maps/{}/{}  {} at {}{}",
            v,
            i,
            info["device"].as_str().unwrap_or("?"),
            info["at"].as_str().unwrap_or("?"),
            info["branch"].as_str().map(|b| format!("  ({b})")).unwrap_or_default()
        );
    }
    for (b, v) in s.list_branches()? {
        println!("  branches/{b}.json → {}", short(v["version"].as_str().unwrap_or("?")));
    }
    for dir in ["shared", "shared/descriptions"] {
        for e in s.nas.ls(&s.path(dir))?.unwrap_or_default().into_iter().filter(|e| !e.dir) {
            println!("  {dir}/{}  {} bytes", e.name, e.size);
        }
    }
    if let Some(st) = s.nas.stat(&s.path("wallplan.db"))? {
        println!("  wallplan.db  {} bytes, {}", st.size, st.modified);
    }
    Ok(())
}

/// What `wallplan map` does when the NAS has no map of this exact checkout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Choice {
    /// Show the newest map there is and ask (in a terminal; elsewhere, build).
    Ask,
    /// Build a map of this checkout without asking (`--rebuild`).
    Rebuild,
    /// Use the newest earlier map without asking (`--use-latest`).
    UseLatest,
}

/// A map on the NAS of an earlier state of this checkout.
pub struct Older {
    pub key: MapKey,
    pub info: serde_json::Value,
    /// how many commits older than this checkout (0: the same commit, built from other descriptions or without
    /// this checkout's uncommitted changes)
    pub behind: usize,
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let o = std::process::Command::new("git").arg("-C").arg(root).args(args).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// A commit's date, `2026-12-20 14:02`, when this checkout knows it.
pub fn commit_date(root: &Path, commit: &str) -> Option<String> {
    git(root, &["show", "-s", "--format=%cd", "--date=format:%Y-%m-%d %H:%M", commit]).filter(|s| !s.is_empty())
}

fn at(info: &serde_json::Value) -> String {
    info["at"].as_str().unwrap_or("").get(..16).unwrap_or("?").replace('T', " ")
}

/// The NAS's map closest to this checkout among its earlier commits (or the same commit built from other inputs).
/// Reads the NAS's list of maps once and this repo's history once.
pub fn closest_older(s: &Sync, root: &Path, head: &MapKey) -> Option<Older> {
    let commit = head.code.commit.as_deref()?;
    let history = git(root, &["rev-list", "-n", "5000", commit])?;
    let behind: std::collections::HashMap<&str, usize> = history.lines().enumerate().map(|(i, c)| (c, i)).collect();
    let versions = s.nas.ls(&s.path("maps")).ok()??;
    let (version, n) = versions
        .iter()
        .filter(|e| e.dir && !e.name.contains('+') && !e.name.contains(".tmp-"))
        .filter_map(|e| behind.get(e.name.as_str()).map(|n| (e.name.clone(), *n)))
        .min_by_key(|(_, n)| *n)?;
    // the newest map of that commit (usually there's one)
    let mut best: Option<(String, serde_json::Value)> = None;
    for i in s.nas.ls(&s.path(&format!("maps/{version}"))).ok()??.into_iter().filter(|e| e.dir && !e.name.contains(".tmp-")) {
        let info: serde_json::Value = s
            .nas
            .get(&s.path(&format!("maps/{version}/{}/map.json", i.name)))
            .ok()
            .flatten()
            .and_then(|(b, _)| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if best.as_ref().is_none_or(|(_, b)| info["at"].as_str() > b["at"].as_str()) {
            best = Some((i.name, info));
        }
    }
    let (inputs, info) = best?;
    let code = wallplan_nas::CodeVersion { version: version.clone(), commit: Some(version), branch: head.code.branch.clone(), dirty: false };
    Some(Older { key: MapKey { code, inputs }, info, behind: n })
}

/// When the branch's newest map on the NAS is of a commit this checkout doesn't have yet, say so.
pub fn newer_elsewhere(s: &Sync, root: &Path, head: &MapKey) {
    let (Some(branch), Some(commit)) = (head.code.branch.as_deref(), head.code.commit.as_deref()) else { return };
    let Ok(Some((b, _))) = s.nas.get(&s.path(&format!("branches/{branch}.json"))) else { return };
    let Ok(p) = serde_json::from_slice::<serde_json::Value>(&b) else { return };
    let Some(theirs) = p["commit"].as_str() else { return };
    if theirs == commit || git(root, &["merge-base", "--is-ancestor", theirs, commit]).is_some() {
        return;
    }
    say(&format!(
        "the NAS has a newer map of {branch}: {} (built on {} at {}), which this checkout doesn't have; git pull to get it",
        short(theirs),
        p["device"].as_str().unwrap_or("?"),
        at(&p)
    ));
}

/// Show the newest earlier map against this checkout and decide whether to build. Returns true to build.
pub fn decide(root: &Path, head: &MapKey, older: &Older, choice: Choice) -> bool {
    let theirs = older.key.code.version.as_str();
    let what = match (older.behind, head.code.dirty) {
        (0, true) => "of the same commit, but without your uncommitted changes".to_string(),
        (0, false) => "of the same commit, but built from older descriptions".to_string(),
        (1, _) => "1 commit older".to_string(),
        (n, _) => format!("{n} commits older"),
    };
    let ours = head.code.commit.as_deref().unwrap_or(&head.code.version);
    say(&format!(
        "newest map on the NAS: {} (commit {}; built on {} at {})",
        short(theirs),
        commit_date(root, theirs).unwrap_or_else(|| "?".into()),
        older.info["device"].as_str().unwrap_or("?"),
        at(&older.info)
    ));
    say(&format!(
        "this checkout:         {}{} (commit {}): the map above is {what}",
        short(ours),
        if head.code.dirty { " + uncommitted changes" } else { "" },
        commit_date(root, ours).unwrap_or_else(|| "?".into())
    ));
    match choice {
        Choice::Rebuild => true,
        Choice::UseLatest => false,
        Choice::Ask => {
            use std::io::{BufRead, IsTerminal, Write};
            if !std::io::stdin().is_terminal() {
                say("building a new map (not a terminal; --use-latest to use the one above instead)");
                return true;
            }
            eprint!("NAS   build a new map of this checkout? [Y/n] (n: use the one above) ");
            let _ = std::io::stderr().flush();
            let mut line = String::new();
            let _ = std::io::stdin().lock().read_line(&mut line);
            !matches!(line.trim().to_ascii_lowercase().as_str(), "n" | "no")
        }
    }
}
