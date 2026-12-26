//! wallplan-scan: find every repo under a codebase root, read its files in parallel, resolve imports, routes
//! and the web requests between them, group the code into packages, and stream the result to
//! `<map>/.cache/scan.ndjson`. Port of Floorplan's `scan.mjs` and the `lib/` parts it uses.
//!
//! The scan is written record by record (`wallplan_core::ndjson`), so a huge codebase never becomes one giant
//! JSON string; [`read_scan`] reads it back.

#![allow(clippy::type_complexity)]

pub mod facts;
pub mod nuxt;
pub mod packages;
pub mod resolve;
pub mod routes;
pub mod serverless;
mod summary;
pub mod supabase;
pub mod util;

use anyhow::{Context, Result};
use facts::{Facts, SFile};
use rayon::prelude::*;
use resolve::{Res, Resolver};
use routes::{HttpLink, ORoute};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::time::Instant;
use util::OrderedMap;
use wallplan_core::classify::{classify, theme_roots};
use wallplan_core::discover::{self, rel, to_posix};
use wallplan_core::model::{Call, ExtEdge, External, HttpMatch, Import, Package, Repo, Route, Scan, ScanEdge, ScanFile, ScanMeta, Skipped};
use wallplan_core::ndjson;

pub use packages::detect_packages;

pub struct ScanOptions {
    pub root: PathBuf,
    /// Where to write the scan; default `<map>/.cache/scan.ndjson`.
    pub out: Option<PathBuf>,
    pub max_file_kb: u64,
    pub include_worktrees: bool,
    /// File kinds the map shows (architecture.json's "include"); empty: read it from there, else code alone.
    pub include: Vec<String>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        ScanOptions { root: PathBuf::from("."), out: None, max_file_kb: 2048, include_worktrees: false, include: vec![] }
    }
}

pub struct ScanResult {
    pub scan: Scan,
    pub summary: String,
    pub problems: Vec<String>,
    pub out_file: PathBuf,
    pub seconds: f64,
}

/// What reads one file. The default is `wallplan_extract`; tests plug in Floorplan's own extract.mjs output.
pub trait Extractor: Sync {
    fn extract(&self, src: &str, lang: &str, path: &str) -> Facts;
    /// Firebase: the callable functions `src` calls through the imported helper `local`.
    fn callable_calls_via(&self, _src: &str, _local: &str) -> Vec<Call> {
        Vec::new()
    }
}

/// `wallplan_extract`, the built-in extractor.
pub struct BuiltinExtractor;
impl Extractor for BuiltinExtractor {
    fn extract(&self, src: &str, lang: &str, path: &str) -> Facts {
        wallplan_extract::extract(src, lang, path).into()
    }
    fn callable_calls_via(&self, src: &str, local: &str) -> Vec<Call> {
        wallplan_extract::callable_calls_via(src, local)
    }
}

/// Scan a codebase with the built-in extractor.
pub fn scan(opts: &ScanOptions) -> Result<ScanResult> {
    scan_with(opts, &BuiltinExtractor)
}

/// Lines in a file, read in chunks so a huge file is never held in memory at once.
fn count_lines(abs: &Path) -> u64 {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(abs) else { return 0 };
    let mut buf = vec![0u8; 1 << 20];
    let (mut n, mut last) = (0u64, b'\n');
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(got) => {
                n += buf[..got].iter().filter(|&&b| b == b'\n').count() as u64;
                last = buf[got - 1];
            }
            Err(_) => return 0,
        }
    }
    n + if last == b'\n' { 0 } else { 1 }
}

fn explain_git_error(error: &str, dir: &Path) -> String {
    if error.contains("not installed") || error.contains("not on PATH") || error.contains("could not run") {
        return "git is not installed here, or not on PATH. Install git, then scan again.".into();
    }
    if error.contains("dubious ownership") || error.contains("safe.directory") {
        return format!(
            "git refuses this checkout because a different user owns the folder (\"dubious ownership\"), which is common in containers. Mark it safe, then scan again: git config --global --add safe.directory \"{}\"",
            to_posix(dir)
        );
    }
    format!("git could not read this repo ({error}).")
}

/// ISO 8601 UTC time, as JavaScript's toISOString writes it.
fn iso_now() -> String {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z", rem / 3600, rem % 3600 / 60, rem % 60, d.subsec_millis())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HttpRecord<'a> {
    from: &'a str,
    to: &'a str,
    route: String,
    line: u32,
    method: &'a str,
    path: &'a str,
    call: &'a str,
    route_line: u32,
}

#[derive(Serialize)]
struct End {
    files: usize,
    seconds: f64,
}

/// The JSON fields of `v` other than `typed`, for a core type's `extra`.
fn extras(v: Value, typed: &[&str]) -> serde_json::Map<String, Value> {
    match v {
        Value::Object(o) => o
            .into_iter()
            .filter(|(k, v)| !typed.contains(&k.as_str()) && !v.is_null() && v != &Value::Bool(false) && !matches!(v, Value::Array(a) if a.is_empty()))
            .collect(),
        _ => Default::default(),
    }
}

fn core_import(i: &facts::Imp) -> Import {
    let mut extra = extras(serde_json::to_value(i).unwrap_or_default(), &["spec", "names", "line", "dynamic", "reexport", "level"]);
    extra.retain(|_, v| !matches!(v, Value::Object(o) if o.is_empty()));
    Import { spec: i.spec.clone(), names: i.names.clone(), line: i.line, dynamic: i.dynamic, reexport: i.reexport, level: i.level, extra }
}

const ROUTE_TYPED: &[&str] = &["method", "path", "file", "line", "framework", "handler", "var"];

fn core_route_def(r: &facts::RouteDef) -> Route {
    let mut extra = extras(serde_json::to_value(r).unwrap_or_default(), ROUTE_TYPED);
    let auth = r.auth.as_ref().and_then(|a| a.as_bool());
    if auth.is_some() {
        extra.remove("auth");
    }
    Route {
        method: r.method.clone(),
        path: r.path.clone(),
        file: None,
        line: r.line,
        framework: r.framework.clone(),
        handler: r.handler.clone(),
        auth,
        router: r.router.clone(),
        extra,
    }
}

fn core_route(r: &ORoute) -> Route {
    let mut extra = extras(serde_json::to_value(r).unwrap_or_default(), ROUTE_TYPED);
    let auth = r.auth.as_ref().and_then(|a| a.as_bool());
    if auth.is_some() {
        extra.remove("auth");
    }
    Route {
        method: r.method.clone(),
        path: r.path.clone(),
        file: Some(r.file.clone()),
        line: r.line,
        framework: r.framework.clone(),
        handler: r.handler.clone(),
        auth,
        router: None,
        extra,
    }
}

fn to_scan_file(f: &SFile, screens: &[&routes::ScreenHint]) -> ScanFile {
    let mut extra = f.facts.raw.clone();
    if !screens.is_empty() {
        extra.insert("screens".into(), serde_json::to_value(screens).unwrap_or_default());
    }
    ScanFile {
        path: f.path.clone(),
        repo: f.repo.clone(),
        category: f.category.clone(),
        lang: f.lang.clone(),
        loc: f.loc,
        bytes: f.bytes,
        doc: f.facts.doc.clone().filter(|d| !d.is_empty()),
        h: f.h.clone(),
        sig: f.sig.clone(),
        symbols: f.facts.symbols.clone(),
        imports: f.facts.imports.iter().map(core_import).collect(),
        routes: f.facts.routes.iter().map(core_route_def).collect(),
        calls: f.facts.calls.clone(),
        hosts: f.facts.hosts.clone(),
        issues: f.issues.clone(),
        too_large: f.too_large,
        extract_error: f.extract_error.clone(),
        extra,
    }
}

/// Is `p` inside a map folder (ours or Floorplan's)? Those are output, not code.
struct MapDirs {
    root: PathBuf,
    cache: HashMap<String, bool>,
}
impl MapDirs {
    fn inside(&mut self, p: &str) -> bool {
        let segs: Vec<&str> = p.split('/').collect();
        for i in 0..segs.len().saturating_sub(1) {
            if segs[i] != discover::MAP_DIR && !discover::LEGACY_MAP_DIRS.contains(&segs[i]) {
                continue;
            }
            let d = segs[..=i].join("/");
            let root = &self.root;
            let is = *self.cache.entry(d.clone()).or_insert_with(|| discover::is_map_dir(&root.join(&d)));
            if is {
                return true;
            }
        }
        false
    }
}

pub(crate) struct Ctx<'a> {
    pub root: &'a Path,
    pub root_name: String,
    pub out_rel: String,
    pub seconds: f64,
    pub repos: &'a [Repo],
    pub skipped: &'a [Skipped],
    pub problems: &'a [String],
    pub files: &'a [SFile],
    pub scan_files: &'a [ScanFile],
    pub edges: &'a [ScanEdge],
    pub unresolved: u64,
    pub externals: &'a [External],
    pub routes: &'a [ORoute],
    pub http: &'a [HttpLink],
    pub wayfinder_links: usize,
    pub inertia_pages: usize,
    pub nuxt: &'a [nuxt::NuxtApp],
    pub serverless: &'a serverless::Serverless,
    pub edge_functions: &'a [supabase::EdgeFunction],
    pub packages: &'a [Package],
    pub include: Vec<String>,
    pub max_bytes: u64,
}

/// Scan with a given extractor.
pub fn scan_with(opts: &ScanOptions, extractor: &dyn Extractor) -> Result<ScanResult> {
    let t0 = Instant::now();
    let root = std::fs::canonicalize(&opts.root).with_context(|| format!("no such folder: {}", opts.root.display()))?;
    let out_dir = match &opts.out {
        Some(o) => o.parent().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_else(|| root.clone()),
        None => discover::map_dir(&root),
    };
    let out_file = opts.out.clone().unwrap_or_else(|| out_dir.join(".cache").join("scan.ndjson"));
    let max_bytes = opts.max_file_kb.max(1) * 1024;

    // ---- 1. discover repos and files
    let mut found = discover::discover(&root, opts.include_worktrees, 5000);
    let mut repos: Vec<Repo> = Vec::new();
    let mut file_list: Vec<(String, Option<String>)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut maps = MapDirs { root: root.clone(), cache: HashMap::new() };
    let mut problems: Vec<String> = Vec::new();
    let root_base = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| to_posix(&root));
    for r in &found.repos {
        let listed = discover::list_git_files(&r.abs);
        if let Err(e) = &listed {
            let who = if r.path == "." { root_base.clone() } else { r.path.clone() };
            problems.push(format!("{who} adds no files to the map: {}", explain_git_error(e, &r.abs)));
        }
        let name = r.abs.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let mut info = discover::git_info(&r.abs, &r.path, &name);
        let prefix = if r.path == "." { String::new() } else { format!("{}/", r.path) };
        let mut count = 0;
        for f in listed.as_deref().unwrap_or(&[]) {
            let p = format!("{prefix}{f}");
            if seen.contains(&p) || discover::path_hard_ignored(&p) || maps.inside(&p) {
                continue;
            }
            seen.insert(p.clone());
            file_list.push((p, Some(r.path.clone())));
            count += 1;
        }
        info.files = count;
        info.listed = listed.is_ok();
        info.worktree_of = r.worktree_of.as_ref().map(|w| to_posix(w));
        repos.push(info);
    }
    for p in std::mem::take(&mut found.loose) {
        if !seen.contains(&p) && !maps.inside(&p) {
            seen.insert(p.clone());
            file_list.push((p, None));
        }
    }
    if file_list.is_empty() {
        problems.push(format!(
            "No files found under {}{}, so the map would be empty. Check the path{}.",
            to_posix(&root),
            if found.repos.is_empty() { " (no git repos, and no loose files)" } else { "" },
            if problems.is_empty() { "" } else { " and the git problems above" }
        ));
    }

    // ---- 2. classify, read, extract (in parallel; order kept)
    let themes = theme_roots(file_list.iter().map(|(p, _)| p.as_str()));
    let mut files: Vec<SFile> = file_list
        .par_iter()
        .filter_map(|(p, repo)| read_file(&root, p, repo.clone(), &themes, max_bytes, extractor))
        .collect();

    // ---- 3. resolve imports
    resolve::apply_global_usings(&mut files);
    let mut edges_raw: Vec<(String, String, Vec<String>, bool)> = Vec::new();
    let mut externals: OrderedMap<String, (String, String, u64, HashSet<String>)> = OrderedMap::default();
    let mut ext_edges: OrderedMap<(String, String), u64> = OrderedMap::default();
    let mut unresolved = 0u64;
    let skipped_configs;
    {
        let resolver = Resolver::new(&root, &files);
        let results: Vec<Vec<Res>> = files.iter().map(|f| f.facts.imports.iter().map(|imp| resolver.resolve(f, imp)).collect()).collect();
        skipped_configs = resolver.skipped_configs.take();
        drop(resolver);
        for (f, res) in files.iter_mut().zip(results) {
            for (imp, r) in f.facts.imports.iter_mut().zip(res) {
                match r {
                    Res::File(t) => {
                        imp.files = vec![t.clone()];
                        if t != f.path {
                            edges_raw.push((f.path.clone(), t, imp.names.clone(), imp.dynamic));
                        }
                    }
                    Res::Files { files: ts, names } => {
                        imp.files = ts.clone();
                        for (i, t) in ts.into_iter().enumerate() {
                            if t == f.path {
                                continue;
                            }
                            let sub = names.as_ref().and_then(|n| n.get(i)).map(|s| !s.is_empty()).unwrap_or(false);
                            edges_raw.push((f.path.clone(), t, if sub { vec![] } else { imp.names.clone() }, imp.dynamic));
                        }
                    }
                    Res::External { name, eco } => {
                        let key = format!("{eco}:{name}");
                        let e = externals.entry_or(key.clone(), || (eco.clone(), name.clone(), 0, HashSet::new()));
                        e.2 += 1;
                        e.3.insert(f.path.clone());
                        *ext_edges.entry_or((f.path.clone(), key), || 0) += 1;
                    }
                    Res::Wayfinder(w) => imp.wayfinder = Some(w),
                    Res::Unresolved => unresolved += 1,
                    Res::Builtin | Res::Internal | Res::Unused => {}
                }
            }
        }
    }
    let (nuxt_edges, nuxt_apps) = nuxt::nuxt_auto_imports(&root, &files);
    let auto_import_links = nuxt_edges.len();
    for e in nuxt_edges {
        edges_raw.push((e.from, e.to, e.names, false));
    }
    let mut edge_map: OrderedMap<(String, String), ScanEdge> = OrderedMap::default();
    for (from, to, names, dynamic) in edges_raw {
        let k = (from.clone(), to.clone());
        match edge_map.get_mut(&k) {
            Some(prev) => {
                for n in names {
                    if !prev.names.contains(&n) {
                        prev.names.push(n);
                    }
                }
                prev.count += 1;
            }
            None => edge_map.set(k, ScanEdge { from, to, names, count: 1, dynamic }),
        }
    }

    // Firebase callable helpers used from other files
    let wrappers: HashMap<String, HashSet<String>> =
        files.iter().filter(|f| !f.facts.callable_wrappers.is_empty()).map(|f| (f.path.clone(), f.facts.callable_wrappers.iter().cloned().collect())).collect();
    if !wrappers.is_empty() {
        for f in files.iter_mut() {
            let via: Vec<String> = f
                .facts
                .imports
                .iter()
                .flat_map(|imp| {
                    imp.locals
                        .iter()
                        .flatten()
                        .filter(|(_, orig)| imp.files.iter().any(|t| wrappers.get(t).map(|w| w.contains(*orig)).unwrap_or(false)))
                        .map(|(l, _)| l.clone())
                        .collect::<Vec<_>>()
                })
                .collect();
            if via.is_empty() {
                continue;
            }
            let Ok(src) = std::fs::read_to_string(root.join(&f.path)) else { continue };
            for local in via {
                f.facts.calls.extend(extractor.callable_calls_via(&src, &local));
            }
        }
    }

    // ---- 4. routes and requests
    let read = |p: &str| std::fs::read(root.join(p)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    routes::php_pages(&mut files);
    let mut routes = routes::resolve_routes(&files);
    let sls = serverless::serverless_routes(&files, &read);
    routes.extend(sls.routes.iter().cloned());
    let edge_functions = supabase::edge_function_routes(&files, &mut routes, &read);
    let mut http = routes::match_calls(&files, &routes);
    let wayfinder_links = routes::match_wayfinder(&files, &routes, &read);
    let (hints, inertia_http) = routes::inertia_links(&files, &routes);
    let n_wayfinder = wayfinder_links.len();
    http.extend(wayfinder_links);
    http.extend(inertia_http);
    let mut screens: HashMap<&str, Vec<&routes::ScreenHint>> = HashMap::new();
    for (file, hint) in &hints {
        screens.entry(file.as_str()).or_default().push(hint);
    }

    for (p, bytes) in skipped_configs {
        found.skipped.push(Skipped {
            path: rel(&root, &p),
            reason: format!("config file over {} MB, not read ({} KB)", resolve::MAX_CONFIG_BYTES / 1024 / 1024, (bytes as f64 / 1024.0).round()),
        });
    }

    // ---- 5. packages
    let arch = read_architecture(&out_dir);
    let pkg_setting = arch.as_ref().and_then(|a| a.get("packages")).cloned();
    let mut packages = match &pkg_setting {
        Some(Value::String(s)) if s == "off" => vec![],
        Some(Value::Array(list)) => {
            let forced: Vec<String> = list.iter().filter_map(|x| x.as_str().map(String::from)).collect();
            packages::detect_from(&root, &files, &forced, false)
        }
        _ => packages::detect_from(&root, &files, &[], true),
    };
    packages::add_loc(&mut packages, &files);

    // ---- 6. write the scan, record by record
    let meta = ScanMeta { version: 1, generated_at: iso_now(), root: to_posix(&root), root_name: root_base.clone(), repos: repos.clone(), skipped: found.skipped.clone() };
    let scan_files: Vec<ScanFile> = files.par_iter().map(|f| to_scan_file(f, screens.get(f.path.as_str()).map(Vec::as_slice).unwrap_or(&[]))).collect();
    let edges: Vec<ScanEdge> = edge_map.entries.into_iter().map(|(_, e)| e).collect();
    let externals: Vec<External> = externals
        .entries
        .into_iter()
        .map(|(id, (eco, name, count, fs))| External { id, eco, name, imports: count, files: fs.len() as u64 })
        .collect();
    let ext_edges: Vec<ExtEdge> = ext_edges.entries.into_iter().map(|((from, pkg), count)| ExtEdge { from, pkg, count }).collect();
    if let Some(dir) = out_file.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    }
    let tmp = out_file.with_extension("ndjson.tmp");
    {
        let fh = std::fs::File::create(&tmp).with_context(|| format!("could not write {}", tmp.display()))?;
        let mut w = ndjson::Writer::new(fh);
        w.record("meta", &meta)?;
        for sf in &scan_files {
            w.record("file", sf)?;
        }
        for e in &edges {
            w.record("edge", e)?;
        }
        for e in &externals {
            w.record("external", e)?;
        }
        for e in &ext_edges {
            w.record("extEdge", e)?;
        }
        for r in &routes {
            w.record("route", r)?;
        }
        for h in &http {
            w.record(
                "http",
                &HttpRecord {
                    from: &h.from,
                    to: &h.to,
                    route: format!("{} {}", h.method, h.path),
                    line: h.line,
                    method: &h.method,
                    path: &h.path,
                    call: &h.call,
                    route_line: h.route_line,
                },
            )?;
        }
        for p in &packages {
            w.record("package", p)?;
        }
        w.record("end", &End { files: files.len(), seconds: t0.elapsed().as_secs_f64() })?;
        w.flush()?;
    }
    std::fs::rename(&tmp, &out_file).with_context(|| format!("could not write {}", out_file.display()))?;
    if opts.out.is_none() {
        discover::keep_out_of_git(&out_dir);
    }

    // ---- 7. summary
    let include = if !opts.include.is_empty() {
        opts.include.clone()
    } else {
        arch.as_ref()
            .and_then(|a| a.get("include"))
            .and_then(|i| i.as_array())
            .filter(|l| l.iter().all(|x| x.is_string()))
            .map(|l| l.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_else(|| vec!["code".to_string()])
    };
    let seconds = (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    let out_rel = out_file.strip_prefix(&root).map(to_posix).unwrap_or_else(|_| to_posix(&out_file));
    let summary = summary::summary(&Ctx {
        root: &root,
        root_name: root_base.clone(),
        out_rel,
        seconds,
        repos: &repos,
        skipped: &found.skipped,
        problems: &problems,
        files: &files,
        scan_files: &scan_files,
        edges: &edges,
        unresolved,
        externals: &externals,
        routes: &routes,
        http: &http,
        wayfinder_links: n_wayfinder,
        inertia_pages: hints.len(),
        nuxt: &nuxt_apps,
        serverless: &sls,
        edge_functions: &edge_functions,
        packages: &packages,
        include,
        max_bytes,
    });
    let _ = auto_import_links;

    let scan = Scan {
        meta,
        files: scan_files,
        edges,
        externals,
        ext_edges,
        routes: routes.iter().map(core_route).collect(),
        http: http.iter().map(|h| HttpMatch { from: h.from.clone(), to: h.to.clone(), route: format!("{} {}", h.method, h.path), line: h.line }).collect(),
        packages,
    };
    Ok(ScanResult { scan, summary, problems, out_file, seconds })
}

fn read_architecture(map: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(map.join("architecture.json")).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

fn read_file(root: &Path, p: &str, repo: Option<String>, themes: &[String], max_bytes: u64, extractor: &dyn Extractor) -> Option<SFile> {
    let abs = root.join(p);
    let st = std::fs::metadata(&abs).ok()?;
    if !st.is_file() {
        return None;
    }
    let class = classify(p, st.len(), themes);
    let mut f = SFile { path: p.to_string(), repo, category: class.category.to_string(), lang: class.lang, bytes: st.len(), ..Default::default() };
    let readable = matches!(class.category, "code" | "config" | "docs");
    if readable && st.len() <= max_bytes {
        let src = std::fs::read(&abs).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        if src.contains('\0') {
            f.category = "asset".into();
            return Some(f);
        }
        f.loc = src.split('\n').filter(|l| !l.trim().is_empty()).count() as u64;
        if class.category == "code" && !src.is_empty() {
            let lang = f.lang.clone().unwrap_or_default();
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| extractor.extract(&src, &lang, p))) {
                Ok(mut facts) => {
                    facts.normalise(&lang);
                    f.facts = facts;
                }
                Err(e) => {
                    f.extract_error = Some(e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_else(|| "extract failed".into()));
                }
            }
            f.h = Some(wallplan_core::short_hash(&src));
            let mut names: Vec<&str> = f.facts.symbols.iter().map(|s| s.name.as_str()).collect();
            names.sort_by(|a, b| js_cmp(a, b));
            let mut routes: Vec<String> = f.facts.routes.iter().map(|r| format!("{} {}", r.method, r.path)).collect();
            routes.sort_by(|a, b| js_cmp(a, b));
            let sig = serde_json::to_string(&(names, routes, f.facts.doc.clone().unwrap_or_default())).unwrap_or_default();
            f.sig = Some(wallplan_core::short_hash(sig));
        }
        if !src.is_empty() {
            // health reads the file as extract left it (its routes and their guards included)
            let probe = to_scan_file(&f, &[]);
            if let Ok(iss) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wallplan_health::find_issues(&src, &probe))) {
                f.issues = iss;
            }
        }
    } else if readable {
        f.too_large = true;
        f.loc = count_lines(&abs);
    }
    Some(f)
}

/// JavaScript's default sort order: by UTF-16 code units.
fn js_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// Read a scan back: `.cache/scan.ndjson` (or a Floorplan `scan.json`).
pub fn read_scan(path: &Path) -> Result<Scan> {
    let fh = std::fs::File::open(path).with_context(|| format!("could not open {}", path.display()))?;
    if path.extension().map(|e| e == "json").unwrap_or(false) {
        let v: Value = serde_json::from_reader(BufReader::new(fh))?;
        return Ok(scan_from_json(v));
    }
    let mut scan = Scan::default();
    for rec in ndjson::read(BufReader::new(fh)) {
        let rec = rec?;
        let t = rec.t.clone();
        let line_err = |e: serde_json::Error| anyhow::anyhow!("{}: bad {t} record: {e}", path.display());
        match t.as_str() {
            "meta" => scan.meta = rec.into().map_err(line_err)?,
            "file" => scan.files.push(rec.into().map_err(line_err)?),
            "edge" => scan.edges.push(rec.into().map_err(line_err)?),
            "external" => scan.externals.push(rec.into().map_err(line_err)?),
            "extEdge" => scan.ext_edges.push(rec.into().map_err(line_err)?),
            "route" => scan.routes.push(route_from(rec.value)),
            "http" => scan.http.push(rec.into().map_err(line_err)?),
            "package" => scan.packages.push(rec.into().map_err(line_err)?),
            _ => {}
        }
    }
    Ok(scan)
}

/// A route record, whatever its `auth` holds (Floorplan writes an authorizer's name there).
fn route_from(mut v: Value) -> Route {
    let mut odd = serde_json::Map::new();
    if let Some(o) = v.as_object_mut() {
        if o.get("auth").map(|a| !a.is_boolean() && !a.is_null()).unwrap_or(false) {
            odd.insert("auth".into(), o.remove("auth").unwrap());
        }
        if o.get("var").map(|x| !x.is_string()).unwrap_or(false) {
            o.remove("var");
        }
    }
    let mut r: Route = serde_json::from_value(v).unwrap_or_default();
    r.extra.extend(odd);
    r
}

fn scan_from_json(mut v: Value) -> Scan {
    let routes: Vec<Route> = v.get_mut("routes").and_then(|r| r.as_array_mut()).map(std::mem::take).unwrap_or_default().into_iter().map(route_from).collect();
    let http: Vec<HttpMatch> = v
        .get_mut("http")
        .and_then(|r| r.as_array_mut())
        .map(std::mem::take)
        .unwrap_or_default()
        .into_iter()
        .map(|h| HttpMatch {
            from: h["from"].as_str().unwrap_or("").into(),
            to: h["to"].as_str().unwrap_or("").into(),
            route: h.get("route").and_then(|r| r.as_str()).map(String::from).unwrap_or_else(|| format!("{} {}", h["method"].as_str().unwrap_or(""), h["path"].as_str().unwrap_or(""))),
            line: h["line"].as_u64().unwrap_or(0) as u32,
        })
        .collect();
    if let Some(o) = v.as_object_mut() {
        o.insert("routes".into(), Value::Array(vec![]));
        o.insert("http".into(), Value::Array(vec![]));
    }
    let mut scan: Scan = serde_json::from_value(v).unwrap_or_default();
    scan.routes = routes;
    scan.http = http;
    scan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_time_shape() {
        let t = iso_now();
        assert_eq!(t.len(), 24);
        assert!(t.ends_with('Z'));
    }

    #[test]
    fn sig_matches_javascript() {
        // JSON.stringify([["a","b"],["GET /x"],""]) hashed, as scan.mjs does
        let s = serde_json::to_string(&(vec!["a", "b"], vec!["GET /x"], "")).unwrap();
        assert_eq!(s, r#"[["a","b"],["GET /x"],""]"#);
    }

    #[test]
    fn scan_round_trip() {
        let dir = std::env::temp_dir().join(format!("wallplan-scan-rt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.py"), "import os\n\nx = 1\n").unwrap();
        std::fs::write(dir.join("README.md"), "# hi\n").unwrap();
        let out = dir.join("out/floorplan/.cache/scan.ndjson");
        let r = scan(&ScanOptions { root: dir.clone(), out: Some(out.clone()), ..Default::default() }).unwrap();
        assert_eq!(r.scan.files.len(), 2);
        let back = read_scan(&out).unwrap();
        assert_eq!(back.files.len(), 2);
        assert_eq!(back.meta.root_name, r.scan.meta.root_name);
        let a = back.files.iter().find(|f| f.path == "src/a.py").unwrap();
        assert_eq!(a.loc, 2);
        assert_eq!(a.h.as_deref(), Some(wallplan_core::short_hash("import os\n\nx = 1\n").as_str()));
        assert!(r.summary.contains("FILES"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
