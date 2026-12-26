//! The build: validate architecture.json against the scan, assign every file to a node, attach import, web
//! request and outside-service links, read descriptions/, and assemble the [`Graph`] the viewer draws.
//! Port of Floorplan's scripts/build.mjs; the messages are Floorplan's, word for word where it can be.

use crate::names::{fallback_file_name, fallback_route_name, jargon_in, route_key};
use crate::packages;
use crate::util::*;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use wallplan_core::glob::{self, Glob};
use wallplan_core::model::*;

pub const NODE_KINDS: [&str; 11] =
    ["ui", "service", "worker", "library", "feature", "data", "config", "test", "script", "infra", "external"];
pub const EDGE_KINDS: [&str; 8] = ["import", "call", "http", "rpc", "event", "queue", "data", "config"];
const AUDIENCES: [&str; 2] = ["everyone", "developers"];
const MAX_PATTERNS: usize = 500;
/// Graphs bigger than this as JSON aren't inlined into index.html; the page says to run `wallplan serve`.
pub const INLINE_LIMIT: usize = 20 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct BuildOptions {
    /// The codebase root.
    pub root: PathBuf,
    /// The map folder (`<root>/wallplan` or an existing `<root>/floorplan`).
    pub map_dir: PathBuf,
    /// The agent the map's prompts name (`claude`, `codex`, `pi`…); `None` for a map made without one.
    pub engine: Option<String>,
    /// architecture.json somewhere other than the map folder.
    pub arch: Option<PathBuf>,
    /// Flows people made from the map (the store's `flows_user`); `None` reads `custom-flows.json` if present.
    pub custom_flows: Option<Vec<Value>>,
    /// Health issues people dismissed (the store's `dismissals`); `None` reads `health-dismissed.json` if present.
    pub dismissed: Option<Vec<Value>>,
    /// Validate and report only (`--check`).
    pub check: bool,
}

#[derive(Debug, Clone, Default)]
pub struct BuildOutput {
    pub graph: Graph,
    /// The report, as Floorplan prints it.
    pub report: String,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    /// The same facts as data (`floorplan/build-result@1`), for `--json`.
    pub result: Value,
}

impl BuildOutput {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Secret-looking text masked in what people and agents wrote, remembered by file and field (never the value).
#[derive(Default)]
pub(crate) struct Scrubber {
    hidden: Vec<(String, String)>,
    warned: usize,
}

impl Scrubber {
    pub fn scrub(&mut self, text: &str, file: &str, field: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let out = wallplan_health::mask_secrets(text, None);
        if out != text {
            self.hidden.push((file.to_string(), field.to_string()));
        }
        out
    }
    /// Masks the string (or list-of-strings) fields `keys` of `obj` in place.
    pub fn fields(&mut self, obj: &mut Value, keys: &[&str], file: &str, at: &str) {
        let Some(map) = obj.as_object_mut() else { return };
        let dot = if at.is_empty() { "" } else { "." };
        for k in keys {
            match map.get_mut(*k) {
                Some(Value::String(s)) => *s = self.scrub(s, file, &format!("{at}{dot}{k}")),
                Some(Value::Array(a)) => {
                    for (i, v) in a.iter_mut().enumerate() {
                        if let Value::String(s) = v {
                            *s = self.scrub(s, file, &format!("{at}{dot}{k}[{i}]"));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    pub fn opt(&mut self, text: &mut Option<String>, file: &str, field: &str) {
        if let Some(t) = text {
            *t = self.scrub(t, file, field);
        }
    }
    /// Secrets hidden since the last call, by file, naming each field but never the value.
    pub fn warnings(&mut self) -> Vec<String> {
        let mut by_file: Vec<(String, Vec<String>)> = vec![];
        for (file, field) in &self.hidden[self.warned..] {
            match by_file.iter_mut().find(|(f, _)| f == file) {
                Some((_, v)) => v.push(field.clone()),
                None => by_file.push((file.clone(), vec![field.clone()])),
            }
        }
        self.warned = self.hidden.len();
        by_file
            .into_iter()
            .map(|(file, fields)| {
                let more = if fields.len() > 5 { format!(" and {} more", fields.len() - 5) } else { String::new() };
                format!("secret-looking text in {file} ({}{more}) is shown on the map as «hidden». The value isn't repeated here; take it out of that file and name the secret instead (e.g. \"the Stripe key in .env\").", fields.iter().take(5).cloned().collect::<Vec<_>>().join(", "))
            })
            .collect()
    }
    pub fn hidden_json(&self) -> Value {
        Value::Array(self.hidden.iter().map(|(file, field)| json!({ "file": file, "field": field })).collect())
    }
}

/// Patterns at `where`: one that isn't valid is an error naming where it is, and matches nothing.
fn globs_at(list: &[String], at: &str, prep: impl Fn(&str) -> String, errors: &mut Vec<String>) -> Vec<Option<Glob>> {
    if list.len() > MAX_PATTERNS {
        errors.push(format!("{at} has {} patterns; at most {MAX_PATTERNS} are allowed", list.len()));
    }
    list.iter()
        .take(MAX_PATTERNS)
        .enumerate()
        .map(|(i, g)| {
            let p = prep(g);
            let problem = glob::problem(&p);
            match problem.map(Err).unwrap_or_else(|| Glob::new(&p).map_err(|e| e.problem)) {
                Ok(g) => Some(g),
                Err(problem) => {
                    errors.push(format!("{at}[{i}] {} is not a valid pattern: {problem}", json_str(&shown(g))));
                    None
                }
            }
        })
        .collect()
}

fn any_match(globs: &[Option<Glob>], p: &str) -> bool {
    globs.iter().flatten().any(|g| g.is_match(p))
}

#[derive(Default)]
struct LinkExtra<'a> {
    w: u64,
    names: &'a [String],
    label: Option<String>,
    inferred: bool,
    desc: Option<String>,
    route: Option<u64>,
    call_line: u32,
}

#[derive(Default)]
pub(crate) struct Links {
    at: HashMap<String, usize>,
    pub list: Vec<GraphLink>,
}

impl Links {
    fn add(&mut self, a: &str, b: &str, k: &str, x: LinkExtra) {
        if a.is_empty() || b.is_empty() || a == b {
            return;
        }
        let key = format!("{a}|{b}|{k}");
        let i = *self.at.entry(key).or_insert_with(|| {
            self.list.push(GraphLink { a: a.into(), b: b.into(), k: k.into(), ..Default::default() });
            self.list.len() - 1
        });
        let l = &mut self.list[i];
        l.w += if x.w > 0 { x.w } else { 1 };
        if !x.names.is_empty() {
            let mut names = l.names.take().unwrap_or_default();
            for n in x.names {
                if !names.contains(n) {
                    names.push(n.clone());
                }
            }
            names.truncate(40);
            l.names = Some(names);
        }
        if let Some(label) = x.label.filter(|s| !s.is_empty()) {
            let labels = l.labels.get_or_insert_with(Vec::new);
            if !labels.contains(&label) && labels.len() < 40 {
                labels.push(label);
            }
        }
        if x.inferred {
            l.inferred = true;
        }
        if let Some(d) = x.desc.filter(|s| !s.is_empty()) {
            l.desc = Some(d);
        }
        if let Some(r) = x.route {
            let calls = l.calls.get_or_insert_with(Vec::new);
            if calls.len() < 80 {
                calls.push((Some(r), x.call_line));
            }
        }
    }
}

#[derive(Default, Clone)]
struct Stats {
    files: u64,
    loc: u64,
    langs: Map<String, Value>,
    repos: Vec<String>,
}

#[derive(Clone)]
struct Desc {
    name: Option<String>,
    d: Option<String>,
    review: Option<String>,
}

fn desc_of(v: &Value) -> Desc {
    let t = |k: &str| as_str(v.get(k)).map(|s| s.trim().to_string());
    Desc { name: t("name"), d: t("description"), review: as_str(v.get("review")).map(String::from) }
}

/// Validate architecture.json (and descriptions/) against `scan` and assemble the graph. Writes nothing.
pub fn build(opts: &BuildOptions, scan: &Scan) -> anyhow::Result<BuildOutput> {
    let arch_file = opts.arch.clone().unwrap_or_else(|| opts.map_dir.join("architecture.json"));
    if !arch_file.exists() {
        return Ok(stopped(format!(
            "No architecture file at {}. Write it first (see references/schema.md), or run: wallplan init",
            arch_file.display()
        )));
    }
    let arch = match read_json(&arch_file) {
        Ok(v) => v,
        Err(e) => return Ok(stopped(format!("architecture.json is not valid JSON: {e}"))),
    };
    if !arch.is_object() {
        return Ok(stopped("architecture.json must be an object".into()));
    }
    build_from(opts, scan, arch, &arch_file)
}

fn stopped(msg: String) -> BuildOutput {
    BuildOutput {
        report: format!("✗ {msg}"),
        result: json!({ "schema": "floorplan/build-result@1", "ok": false, "errors": [msg], "warnings": [], "report": format!("✗ {msg}") }),
        errors: vec![msg],
        ..Default::default()
    }
}

/// [`build`] with architecture.json already read (`arch` must be an object).
pub fn build_from(opts: &BuildOptions, scan: &Scan, mut arch: Value, arch_file: &Path) -> anyhow::Result<BuildOutput> {
    let mut errors: Vec<String> = vec![];
    let mut warnings: Vec<String> = vec![];
    let out_dir = &opts.map_dir;
    let mut scrub = Scrubber::default();

    // ---------- secrets in written text ----------
    {
        let a = "architecture.json";
        if let Some(p) = arch.get_mut("project") {
            scrub.fields(p, &["name", "summary", "description"], a, "project");
        }
        for (key, keys) in [
            ("nodes", &["label", "summary", "details", "tags"][..]),
            ("edges", &["label", "description"][..]),
            ("flows", &["title", "description"][..]),
            ("tour", &["title", "note"][..]),
            ("annotations", &["note", "tags"][..]),
        ] {
            if let Some(Value::Array(list)) = arch.get_mut(key) {
                for (i, n) in list.iter_mut().enumerate() {
                    scrub.fields(n, keys, a, &format!("{key}[{i}]"));
                    if key == "flows" {
                        if let Some(Value::Array(steps)) = n.get_mut("steps") {
                            for (j, s) in steps.iter_mut().enumerate() {
                                scrub.fields(s, &["note"], a, &format!("flows[{i}].steps[{j}]"));
                            }
                        }
                    }
                }
            }
        }
    }
    // what the scan read from the code: comments and docstrings
    let mut docs: HashMap<&str, String> = HashMap::new();
    for f in &scan.files {
        let mut d = f.doc.clone();
        scrub.opt(&mut d, &f.path, "comment");
        if let Some(d) = d {
            docs.insert(f.path.as_str(), d);
        }
    }

    // ---------- shape ----------
    let project_ok = arch.get("project").map(|p| is_str(p.get("name"))).unwrap_or(false);
    if !project_ok {
        errors.push("project.name is required".into());
    }
    let nodes: Vec<Value> = match arch.get("nodes") {
        Some(Value::Array(a)) if !a.is_empty() => a.clone(),
        other => {
            errors.push("nodes must be a non-empty array".into());
            other.and_then(Value::as_array).cloned().unwrap_or_default()
        }
    };
    let arch_edges: Vec<Value> = arch.get("edges").and_then(Value::as_array).cloned().unwrap_or_default();
    let flows: Vec<Value> = arch.get("flows").and_then(Value::as_array).cloned().unwrap_or_default();
    let annotations: Vec<Value> = arch.get("annotations").and_then(Value::as_array).cloned().unwrap_or_default();
    let include: Vec<String> =
        if is_str_arr(arch.get("include")) { str_arr(arch.get("include")) } else { vec!["code".into()] };
    let ignore_list = str_arr(arch.get("ignore"));
    let ignore_globs = globs_at(&ignore_list, "ignore", |g| g.to_string(), &mut errors);
    let audience = match arch.get("audience") {
        None => "everyone",
        Some(Value::String(s)) if AUDIENCES.contains(&s.as_str()) => {
            if s == "developers" {
                "developers"
            } else {
                "everyone"
            }
        }
        Some(v) => {
            let s = js_str(Some(v));
            errors.push(format!(
                "audience \"{s}\" must be one of {}{}",
                AUDIENCES.join(", "),
                did_you_mean(&s, AUDIENCES)
            ));
            "everyone"
        }
    };
    let view_opts = match crate::tree::view_options(&arch) {
        Ok(o) => o,
        Err(e) => {
            errors.extend(e);
            crate::tree::TreeOptions::default()
        }
    };
    let editor = match crate::editor::editor_template(arch.get("editor")) {
        Ok(t) => t,
        Err(e) => {
            errors.push(format!("editor {e}"));
            None
        }
    };

    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut ids: Vec<String> = vec![];
    let where_of = |i: usize, n: &Value| match as_str(n.get("id")) {
        Some(id) => format!("nodes[{i}] (\"{id}\")"),
        None => format!("nodes[{i}]"),
    };
    static ID_OK: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^[A-Za-z0-9_.\-]+$").unwrap());
    for (i, n) in nodes.iter().enumerate() {
        let at = where_of(i, n);
        if !n.is_object() {
            errors.push(format!("{at} must be an object"));
            continue;
        }
        let Some(id) = as_str(n.get("id")) else {
            errors.push(format!("{at}.id is required"));
            continue;
        };
        if !ID_OK.is_match(id) {
            errors.push(format!("{at}.id may only use letters, digits, \"_\", \"-\" and \".\""));
        }
        if id == "unassigned" {
            errors.push(format!("{at}.id \"unassigned\" is reserved"));
        }
        if by_id.contains_key(id) {
            errors.push(format!("{at}.id duplicates an earlier node"));
        } else {
            ids.push(id.to_string());
        }
        by_id.insert(id.to_string(), i);
        if !is_str(n.get("label")) {
            errors.push(format!("{at}.label is required"));
        }
        let kind = n.get("kind");
        if !matches!(kind, Some(Value::String(k)) if NODE_KINDS.contains(&k.as_str())) {
            let k = js_str(kind);
            errors.push(format!(
                "{at}.kind \"{k}\" must be one of {}{}",
                NODE_KINDS.join(", "),
                did_you_mean(&k, NODE_KINDS)
            ));
        }
        for k in ["paths", "exclude", "packages", "hosts", "tags"] {
            if n.get(k).is_some() && !is_str_arr(n.get(k)) {
                errors.push(format!("{at}.{k} must be an array of strings"));
            }
        }
        if as_str(n.get("kind")) == Some("external") && n.get("paths").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
            warnings.push(format!("{at} is external but has paths; external nodes normally own no files"));
        }
    }
    let node_of = |id: &str| by_id.get(id).map(|&i| &nodes[i]);
    let parent_of = |id: &str| node_of(id).and_then(|n| as_str(n.get("parent"))).filter(|p| by_id.contains_key(*p));
    for n in &nodes {
        let Some(p) = n.get("parent") else { continue };
        let ok = matches!(p, Value::String(s) if by_id.contains_key(s));
        if !ok {
            let ps = js_str(Some(p));
            let hint = if p.is_string() { did_you_mean(&ps, ids.iter().map(String::as_str)) } else { String::new() };
            errors.push(format!("node \"{}\".parent \"{ps}\" does not exist{hint}", js_str(n.get("id"))));
        }
    }
    // cycles + depth
    let mut depth_of: HashMap<String, usize> = HashMap::new();
    fn depth(
        id: &str,
        seen: &mut HashSet<String>,
        memo: &mut HashMap<String, usize>,
        parent_of: &dyn Fn(&str) -> Option<String>,
        errors: &mut Vec<String>,
    ) -> usize {
        if let Some(d) = memo.get(id) {
            return *d;
        }
        if !seen.insert(id.to_string()) {
            errors.push(format!("node \"{id}\" is part of a parent cycle"));
            return 0;
        }
        let d = match parent_of(id) {
            Some(p) => depth(&p, seen, memo, parent_of, errors) + 1,
            None => 0,
        };
        memo.insert(id.to_string(), d);
        d
    }
    let parent_owned = |id: &str| parent_of(id).map(String::from);
    for id in &ids {
        depth(id, &mut HashSet::new(), &mut depth_of, &parent_owned, &mut errors);
    }

    // ---------- files ----------
    let file_by_path: HashMap<&str, &ScanFile> = scan.files.iter().map(|f| (f.path.as_str(), f)).collect();
    let mut ignored_count = 0;
    let included: Vec<&ScanFile> = scan
        .files
        .iter()
        .filter(|f| include.contains(&f.category))
        .filter(|f| {
            let ign = any_match(&ignore_globs, &f.path);
            ignored_count += usize::from(ign);
            !ign
        })
        .collect();
    let included_set: HashSet<&str> = included.iter().map(|f| f.path.as_str()).collect();
    let left_out = not_mapped(&scan.files, &include, Some(ignored_count));

    // ---------- assign files to nodes ----------
    struct Own {
        paths: Vec<Option<Glob>>,
        exclude: Vec<Option<Glob>>,
    }
    let mut own: HashMap<usize, Own> = HashMap::new();
    for (i, n) in nodes.iter().enumerate() {
        if as_str(n.get("id")).is_none() {
            continue;
        }
        let at = where_of(i, n);
        let paths = globs_at(&str_arr(n.get("paths")), &format!("{at}.paths"), |g| g.to_string(), &mut errors);
        let exclude = globs_at(&str_arr(n.get("exclude")), &format!("{at}.exclude"), |g| g.to_string(), &mut errors);
        own.insert(i, Own { paths, exclude });
    }
    let inherited_excludes = |i: usize| {
        let mut out: Vec<Glob> = vec![];
        let mut seen = HashSet::new();
        let mut cur = Some(i);
        while let Some(ix) = cur {
            let id = as_str(nodes[ix].get("id")).unwrap_or("");
            if !seen.insert(id.to_string()) {
                break;
            }
            if let Some(o) = own.get(&ix) {
                out.extend(o.exclude.iter().flatten().cloned());
            }
            cur = as_str(nodes[ix].get("parent")).and_then(|p| by_id.get(p).copied());
        }
        out
    };
    struct Matcher {
        id: String,
        depth: usize,
        paths: Vec<Option<Glob>>,
        exclude: Vec<Glob>,
        hits: Vec<u64>,
    }
    let mut matchers: Vec<Matcher> = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| as_str(n.get("id")).is_some() && (n.get("paths").is_none() || is_str_arr(n.get("paths"))))
        .map(|(i, n)| {
            let id = as_str(n.get("id")).unwrap().to_string();
            let paths = own.get(&i).map(|o| o.paths.clone()).unwrap_or_default();
            Matcher {
                depth: depth_of.get(&id).copied().unwrap_or(0),
                hits: vec![0; paths.len()],
                paths,
                exclude: inherited_excludes(i),
                id,
            }
        })
        .collect();
    let mut owner: HashMap<&str, String> = HashMap::new();
    let mut ambiguous = 0;
    let mut ambiguous_ex: Vec<String> = vec![];
    for f in &included {
        let mut best: Option<(usize, (usize, usize))> = None;
        let mut tie: Option<usize> = None;
        for (mi, m) in matchers.iter_mut().enumerate() {
            if m.exclude.iter().any(|g| g.is_match(&f.path)) {
                continue;
            }
            let mut spec: i64 = -1;
            for (gi, g) in m.paths.iter().enumerate() {
                if let Some(g) = g {
                    if g.is_match(&f.path) {
                        m.hits[gi] += 1;
                        spec = spec.max(g.specificity as i64);
                    }
                }
            }
            if spec < 0 {
                continue;
            }
            let key = (m.depth, spec as usize);
            match best {
                None => {
                    best = Some((mi, key));
                    tie = None;
                }
                Some((_, bk)) if key > bk => {
                    best = Some((mi, key));
                    tie = None;
                }
                Some((_, bk)) if key == bk => tie = Some(mi),
                _ => {}
            }
        }
        if let (Some(t), Some((b, _))) = (tie, best) {
            ambiguous += 1;
            if ambiguous_ex.len() < 3 {
                ambiguous_ex.push(format!("{} ({} vs {})", f.path, matchers[b].id, matchers[t].id));
            }
        }
        owner.insert(&f.path, best.map(|(b, _)| matchers[b].id.clone()).unwrap_or_else(|| "unassigned".into()));
    }
    for m in &matchers {
        for (gi, g) in m.paths.iter().enumerate() {
            if let Some(g) = g {
                if m.hits[gi] == 0 {
                    warnings.push(format!("node \"{}\" path \"{}\" matches no included file", m.id, g.glob));
                }
            }
        }
    }
    if ambiguous > 0 {
        warnings.push(format!("{ambiguous} file(s) matched two sibling nodes equally; the first declared won. Make globs more specific or add an exclude. e.g. {}", ambiguous_ex.join("; ")));
    }

    // ---------- endpoints ----------
    let resolve_endpoint = |r: Option<&Value>, at: &str, errors: &mut Vec<String>| -> Option<String> {
        let Some(r) = as_str(r) else {
            errors.push(format!("{at} must be a node id or file path"));
            return None;
        };
        if by_id.contains_key(r) {
            return Some(format!("n:{r}"));
        }
        let p = r.strip_prefix("file:").unwrap_or(r);
        if included_set.contains(p) {
            return Some(format!("f:{p}"));
        }
        if let Some(f) = file_by_path.get(p) {
            errors.push(format!("{at} \"{r}\" is a file that is not included (category {}); point at its node instead", f.category));
            return None;
        }
        errors.push(format!("{at} \"{r}\" is neither a node id nor a scanned file{}", did_you_mean(r, ids.iter().map(String::as_str))));
        None
    };

    // ---------- links ----------
    let mut links = Links::default();
    let routes_in: Vec<&Route> =
        scan.routes.iter().filter(|r| r.file.as_deref().is_some_and(|f| included_set.contains(f))).collect();
    let mut route_idx: HashMap<String, u64> = HashMap::new();
    for (i, r) in routes_in.iter().enumerate() {
        route_idx.insert(format!("{}|{}|{}", r.file.as_deref().unwrap_or(""), r.method, r.path), i as u64);
    }
    for e in &scan.edges {
        if included_set.contains(e.from.as_str()) && included_set.contains(e.to.as_str()) {
            links.add(&format!("f:{}", e.from), &format!("f:{}", e.to), "import", LinkExtra { w: e.count.max(1), names: &e.names, ..Default::default() });
        }
    }
    for h in &scan.http {
        if included_set.contains(h.from.as_str()) && included_set.contains(h.to.as_str()) {
            let (method, path) = h.route.split_once(' ').unwrap_or((h.route.as_str(), ""));
            links.add(
                &format!("f:{}", h.from),
                &format!("f:{}", h.to),
                "http",
                LinkExtra {
                    label: Some(format!("{method} {path}")),
                    inferred: true,
                    route: route_idx.get(&format!("{}|{method}|{path}", h.to)).copied(),
                    call_line: h.line,
                    ..Default::default()
                },
            );
        }
    }
    // externals: packages / hosts claimed by nodes
    struct Claim {
        id: String,
        globs: Vec<Option<Glob>>,
        hits: u64,
    }
    let claims = |key: &str, prep: &dyn Fn(&str) -> String, errors: &mut Vec<String>| -> Vec<Claim> {
        nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| as_str(n.get("id")).is_some() && is_str_arr(n.get(key)) && !str_arr(n.get(key)).is_empty())
            .map(|(i, n)| Claim {
                id: as_str(n.get("id")).unwrap().into(),
                globs: globs_at(&str_arr(n.get(key)), &format!("{}.{key}", where_of(i, n)), prep, errors),
                hits: 0,
            })
            .collect()
    };
    let mut pkg_claims = claims("packages", &|p: &str| if p.contains(':') { p.to_string() } else { format!("*:{p}") }, &mut errors);
    let mut host_claims = claims("hosts", &|h: &str| h.to_lowercase(), &mut errors);
    for e in &scan.ext_edges {
        if !included_set.contains(e.from.as_str()) {
            continue;
        }
        if let Some(m) = pkg_claims.iter_mut().find(|m| any_match(&m.globs, &e.pkg)) {
            m.hits += 1;
            let name = vec![e.pkg.split(':').nth(1).unwrap_or("").to_string()];
            links.add(&format!("f:{}", e.from), &format!("n:{}", m.id), "import", LinkExtra { w: e.count.max(1), names: &name, ..Default::default() });
        }
    }
    for f in &scan.files {
        if !included_set.contains(f.path.as_str()) {
            continue;
        }
        for h in &f.hosts {
            if let Some(m) = host_claims.iter_mut().find(|m| any_match(&m.globs, &h.host)) {
                m.hits += 1;
                links.add(&format!("f:{}", f.path), &format!("n:{}", m.id), "http", LinkExtra { label: Some(h.host.clone()), inferred: true, ..Default::default() });
            }
        }
    }
    for m in &pkg_claims {
        if m.hits == 0 {
            let known: Vec<&str> = scan.externals.iter().take(8).map(|e| e.id.as_str()).collect();
            warnings.push(format!("node \"{}\" packages match nothing imported. Known: {}…", m.id, known.join(", ")));
        }
    }
    for m in &host_claims {
        if m.hits == 0 {
            warnings.push(format!("node \"{}\" hosts match no host called from code", m.id));
        }
    }
    for (i, e) in arch_edges.iter().enumerate() {
        let at = format!("edges[{i}]");
        let kind = e.get("kind");
        let kind_ok = matches!(kind, Some(Value::String(k)) if EDGE_KINDS.contains(&k.as_str()));
        if !kind_ok {
            let k = js_str(kind);
            errors.push(format!("{at}.kind \"{k}\" must be one of {}{}", EDGE_KINDS.join(", "), did_you_mean(&k, EDGE_KINDS)));
        }
        let a = resolve_endpoint(e.get("from"), &format!("{at}.from"), &mut errors);
        let b = resolve_endpoint(e.get("to"), &format!("{at}.to"), &mut errors);
        if let (Some(a), Some(b), true) = (a, b, kind_ok) {
            links.add(&a, &b, as_str(kind).unwrap(), LinkExtra {
                label: as_str(e.get("label")).map(String::from),
                desc: as_str(e.get("description")).map(String::from),
                w: 1,
                ..Default::default()
            });
        }
    }

    // ---------- flows ----------
    let mut out_flows: Vec<GraphFlow> = vec![];
    for (i, fl) in flows.iter().enumerate() {
        let at = format!("flows[{i}]");
        if !is_str(fl.get("id")) || !is_str(fl.get("title")) {
            errors.push(format!("{at} needs id and title"));
        }
        let steps = match fl.get("steps") {
            Some(Value::Array(s)) if s.len() >= 2 => s,
            _ => {
                errors.push(format!("{at}.steps needs at least 2 steps"));
                continue;
            }
        };
        let steps = steps
            .iter()
            .enumerate()
            .map(|(j, s)| GraphStep {
                reference: resolve_endpoint(s.get("node"), &format!("{at}.steps[{j}].node"), &mut errors).unwrap_or_default(),
                note: as_str(s.get("note")).unwrap_or("").into(),
            })
            .collect();
        out_flows.push(GraphFlow {
            id: as_str(fl.get("id")).unwrap_or("").into(),
            title: as_str(fl.get("title")).unwrap_or("").into(),
            description: as_str(fl.get("description")).unwrap_or("").into(),
            steps,
            custom: false,
        });
    }
    // Flows people requested from the map. Steps use stable refs ("route:METHOD /path", "sym:<file>#<name>")
    // so they survive rebuilds; stale steps are dropped.
    let custom: Option<Vec<Value>> = match &opts.custom_flows {
        Some(list) => Some(list.clone()),
        None => {
            let f = out_dir.join("custom-flows.json");
            if f.exists() {
                match read_json(&f) {
                    Ok(v) => Some(v.get("flows").and_then(Value::as_array).cloned().unwrap_or_default()),
                    Err(e) => {
                        warnings.push(format!("custom-flows.json is not valid JSON: {e}"));
                        Some(vec![])
                    }
                }
            } else {
                None
            }
        }
    };
    let mut route_at: HashMap<String, usize> = HashMap::new();
    for (i, r) in routes_in.iter().enumerate() {
        route_at.insert(route_key(&r.method, &r.path), i);
    }
    if let Some(mut custom) = custom {
        let resolve_step = |r: Option<&Value>| -> Option<String> {
            let r = r?.as_str()?;
            if let Some(k) = r.strip_prefix("route:") {
                return route_at.get(k).map(|i| format!("r:{i}"));
            }
            if let Some(s) = r.strip_prefix("sym:") {
                let hash = s.rfind('#')?;
                let (p, name) = (&s[..hash], &s[hash + 1..]);
                let i = file_by_path.get(p)?.symbols.iter().position(|x| x.name == name)?;
                return included_set.contains(p).then(|| format!("s:{p}#{i}"));
            }
            if let Some(id) = r.strip_prefix("n:") {
                return by_id.contains_key(id).then(|| r.to_string());
            }
            if let Some(p) = r.strip_prefix("f:") {
                return included_set.contains(p).then(|| r.to_string());
            }
            None
        };
        let mut dropped = 0;
        for (i, fl) in custom.iter_mut().enumerate() {
            scrub.fields(fl, &["title", "description"], "custom-flows.json", &format!("flows[{i}]"));
            if let Some(Value::Array(steps)) = fl.get_mut("steps") {
                for (j, s) in steps.iter_mut().enumerate() {
                    scrub.fields(s, &["note"], "custom-flows.json", &format!("flows[{i}].steps[{j}]"));
                }
            }
        }
        for fl in &custom {
            let raw = fl.get("steps").and_then(Value::as_array).cloned().unwrap_or_default();
            let steps: Vec<GraphStep> = raw
                .iter()
                .filter_map(|s| {
                    resolve_step(s.get("ref")).map(|r| GraphStep { reference: r, note: as_str(s.get("note")).unwrap_or("").into() })
                })
                .collect();
            dropped += raw.len() - steps.len();
            if let Some(id) = as_str(fl.get("id")) {
                if steps.len() >= 2 && !out_flows.iter().any(|x| x.id == id) {
                    out_flows.push(GraphFlow {
                        id: id.into(),
                        title: as_str(fl.get("title")).unwrap_or("Flow").into(),
                        description: as_str(fl.get("description")).unwrap_or("").into(),
                        steps,
                        custom: true,
                    });
                }
            }
        }
        if dropped > 0 {
            warnings.push(format!("{dropped} step(s) in custom-flows.json point at code that no longer exists and were left out."));
        }
    }
    // "Start here" tour
    let mut out_tour: Vec<GraphTourStop> = vec![];
    match arch.get("tour") {
        None => {}
        Some(Value::Array(t)) => {
            for (i, s) in t.iter().enumerate() {
                if let Some(r) = resolve_endpoint(s.get("node"), &format!("tour[{i}].node"), &mut errors) {
                    out_tour.push(GraphTourStop {
                        reference: r,
                        title: as_str(s.get("title")).unwrap_or("").into(),
                        note: as_str(s.get("note")).unwrap_or("").into(),
                    });
                }
            }
        }
        Some(_) => errors.push("tour must be an array of { node, title, note }".into()),
    }
    // "Recent work": what was just changed, per task (recent-work.json). Stale refs are warnings, never errors.
    let recent_file = out_dir.join("recent-work.json");
    let mut out_recent: Option<GraphRecent> = None;
    if recent_file.exists() {
        match read_json(&recent_file) {
            Err(e) => warnings.push(format!("recent-work.json is not valid JSON: {e}")),
            Ok(mut rw) if !matches!(rw.get("tasks"), Some(Value::Array(_))) => {
                let _ = &mut rw;
                warnings.push("recent-work.json needs a \"tasks\" array (an empty one clears the highlights)".into());
            }
            Ok(mut rw) => {
                let resolve_recent = |r: Option<&Value>| -> Option<String> {
                    let s = as_str(r)?.trim();
                    let s = s.strip_prefix("./").unwrap_or(s);
                    let s = s.strip_prefix("route:").or_else(|| s.strip_prefix("file:")).unwrap_or(s);
                    if let Some(id) = s.strip_prefix("n:") {
                        return by_id.contains_key(id).then(|| s.to_string());
                    }
                    if let Some(p) = s.strip_prefix("f:") {
                        return included_set.contains(p).then(|| s.to_string());
                    }
                    if by_id.contains_key(s) {
                        return Some(format!("n:{s}"));
                    }
                    if included_set.contains(s) {
                        return Some(format!("f:{s}"));
                    }
                    let (m, p) = s.split_once(char::is_whitespace)?;
                    let p = p.trim_start();
                    if m.chars().all(|c| c.is_ascii_alphabetic()) && !m.is_empty() && p.starts_with('/') && !p.contains(char::is_whitespace) {
                        return route_at.get(&format!("{} {p}", m.to_uppercase())).map(|i| format!("r:{i}"));
                    }
                    None
                };
                let mut tasks = vec![];
                let mut items = vec![];
                let mut missing: Vec<String> = vec![];
                let list = rw.get_mut("tasks").and_then(Value::as_array_mut).unwrap();
                for (ti, t) in list.iter_mut().enumerate() {
                    scrub.fields(t, &["title", "request", "summary", "status"], "recent-work.json", &format!("tasks[{ti}]"));
                    if let Some(Value::Array(its)) = t.get_mut("items") {
                        for (ii, it) in its.iter_mut().enumerate() {
                            scrub.fields(it, &["note"], "recent-work.json", &format!("tasks[{ti}].items[{ii}]"));
                        }
                    }
                    let Some(title) = as_str(t.get("title")) else {
                        warnings.push(format!("recent-work.json tasks[{ti}] needs a title"));
                        continue;
                    };
                    let mut task = json!({ "title": title, "request": as_str(t.get("request")).unwrap_or(""), "summary": as_str(t.get("summary")).unwrap_or("") });
                    if let Some(st) = as_str(t.get("status")) {
                        task["status"] = st.into();
                    }
                    tasks.push(task);
                    for it in t.get("items").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
                        match resolve_recent(it.get("ref")) {
                            None => missing.push(js_str(it.get("ref"))),
                            Some(id) => items.push(json!({
                                "id": id, "task": tasks.len() - 1,
                                "change": if as_str(it.get("change")) == Some("new") { "new" } else { "changed" },
                                "note": as_str(it.get("note")).unwrap_or(""),
                            })),
                        }
                    }
                }
                if !missing.is_empty() {
                    warnings.push(format!("recent-work.json: {} ref(s) aren't on the map and were left out (use a file path, a node id or \"METHOD /path\"): {}{}", missing.len(), missing.iter().take(5).cloned().collect::<Vec<_>>().join(", "), if missing.len() > 5 { "…" } else { "" }));
                }
                let updated_at = as_str(rw.get("updatedAt")).map(String::from).unwrap_or_else(|| {
                    std::fs::metadata(&recent_file).and_then(|m| m.modified()).map(iso).unwrap_or_default()
                });
                out_recent = Some(GraphRecent { updated_at, tasks, items });
            }
        }
    }
    let mut notes: HashMap<String, (String, Option<Vec<String>>)> = HashMap::new();
    for (i, a) in annotations.iter().enumerate() {
        let (Some(p), Some(note)) = (as_str(a.get("path")), as_str(a.get("note"))) else {
            errors.push(format!("annotations[{i}] needs path and note"));
            continue;
        };
        if !included_set.contains(p) {
            errors.push(format!("annotations[{i}].path \"{p}\" is not an included file"));
            continue;
        }
        notes.insert(p.into(), (note.into(), is_str_arr(a.get("tags")).then(|| str_arr(a.get("tags")))));
    }
    if let Some(Value::Array(eps)) = arch.get("project").and_then(|p| p.get("entrypoints")) {
        for ep in eps {
            if !ep.as_str().is_some_and(|s| included_set.contains(s)) {
                warnings.push(format!("project.entrypoints \"{}\" is not an included file", js_str(Some(ep))));
            }
        }
    }

    // ---------- names + descriptions (descriptions/*.json) ----------
    let desc_dir = out_dir.join("descriptions");
    let mut file_desc: HashMap<String, Desc> = HashMap::new();
    let mut route_desc: HashMap<String, Desc> = HashMap::new();
    let mut group_desc: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
    let route_keys: HashSet<String> = routes_in.iter().map(|r| route_key(&r.method, &r.path)).collect();
    let (mut stale_files, mut stale_routes) = (0, 0);
    let mut stale_ex: Vec<String> = vec![];
    let mut names: Vec<String> = std::fs::read_dir(&desc_dir)
        .map(|rd| rd.filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| n.ends_with(".json")).collect())
        .unwrap_or_default();
    names.sort();
    for name in &names {
        let mut d = match read_json(&desc_dir.join(name)) {
            Ok(d) => d,
            Err(e) => {
                errors.push(format!("descriptions/{name} is not valid JSON: {e}"));
                continue;
            }
        };
        if !d.is_object() {
            errors.push(format!("descriptions/{name} must be an object like {{ \"files\": {{ … }}, \"routes\": {{ … }} }}, not {}", kind_of(&d)));
            continue;
        }
        let wrong: Vec<&str> =
            ["files", "routes", "groups"].into_iter().filter(|k| d.get(*k).is_some_and(|v| !v.is_null() && !v.is_object())).collect();
        for k in &wrong {
            errors.push(format!("descriptions/{name}: \"{k}\" must be an object, not {}", kind_of(&d[*k])));
        }
        if !wrong.is_empty() {
            continue;
        }
        let file = format!("descriptions/{name}");
        if let Some(Value::Object(files)) = d.get_mut("files") {
            for (p, v) in files.iter_mut() {
                if !(v.is_object() || v.is_array()) {
                    errors.push(format!("descriptions/{name}: files[\"{p}\"] must be {{ name, description }}"));
                    continue;
                }
                if !included_set.contains(p.as_str()) {
                    stale_files += 1;
                    if stale_ex.len() < 3 {
                        stale_ex.push(p.clone());
                    }
                    continue;
                }
                scrub.fields(v, &["name", "description", "review"], &file, &format!("files[{}]", json_str(p)));
                file_desc.insert(p.clone(), desc_of(v));
            }
        }
        if let Some(Value::Object(routes)) = d.get_mut("routes") {
            for (k, v) in routes.iter_mut() {
                if !(v.is_object() || v.is_array()) {
                    errors.push(format!("descriptions/{name}: routes[\"{k}\"] must be {{ name, description }}"));
                    continue;
                }
                if !route_keys.contains(k) {
                    stale_routes += 1;
                    continue;
                }
                scrub.fields(v, &["name", "description", "review"], &file, &format!("routes[{}]", json_str(k)));
                route_desc.insert(k.clone(), desc_of(v));
            }
        }
        if let Some(Value::Object(groups)) = d.get_mut("groups") {
            for (k, v) in groups.iter_mut() {
                if !v.is_object() {
                    errors.push(format!("descriptions/{name}: groups[\"{k}\"] must be {{ name, description }}"));
                    continue;
                }
                scrub.fields(v, &["name", "description"], &file, &format!("groups[{}]", json_str(k)));
                let dd = desc_of(v);
                group_desc.insert(k.clone(), (dd.name, dd.d));
            }
        }
    }
    if stale_files > 0 {
        warnings.push(format!("{stale_files} described file(s) no longer exist or aren't included (e.g. {}). Remove them from descriptions/.", stale_ex.join(", ")));
    }
    if stale_routes > 0 {
        warnings.push(format!("{stale_routes} described route(s) no longer match a route in the scan; remove or re-key them."));
    }

    // ---------- stats ----------
    let owner_of = |p: &str| owner.get(p).map(String::as_str).unwrap_or("unassigned");
    let unassigned: Vec<&&ScanFile> = included.iter().filter(|f| owner_of(&f.path) == "unassigned").collect();
    let mut stats: HashMap<String, Stats> =
        ids.iter().cloned().chain(["unassigned".to_string()]).map(|id| (id, Stats::default())).collect();
    for f in &included {
        let mut id = Some(owner_of(&f.path).to_string());
        let mut steps = 0;
        while let Some(cur) = id {
            let Some(s) = stats.get_mut(&cur) else { break };
            s.files += 1;
            s.loc += f.loc;
            let lang = f.lang.clone().unwrap_or_else(|| f.category.clone());
            let prev = s.langs.get(&lang).and_then(Value::as_u64).unwrap_or(0);
            s.langs.insert(lang, Value::from(prev + f.loc));
            if let Some(r) = &f.repo {
                if !s.repos.contains(r) {
                    s.repos.push(r.clone());
                }
            }
            steps += 1;
            id = if cur == "unassigned" || steps > nodes.len() { None } else { parent_of(&cur).map(String::from) };
        }
    }

    // ---------- plain language (maps for everyone) ----------
    let mut plain_items: Vec<Value> = vec![];
    if audience == "everyone" {
        for n in &nodes {
            let Some(id) = as_str(n.get("id")) else { continue };
            let kind = as_str(n.get("kind")).unwrap_or("");
            let mut found: Vec<(String, crate::names::JargonHit)> = vec![];
            for field in ["label", "summary"] {
                let text = as_str(n.get(field)).unwrap_or("");
                for h in jargon_in(text, kind != "external", kind == "ui" || kind == "feature") {
                    found.push((field.to_string(), h));
                }
            }
            if found.is_empty() {
                continue;
            }
            for (field, h) in &found {
                plain_items.push(json!({ "node": id, "field": field, "term": h.term, "say": h.say }));
            }
            let list: Vec<String> = found.iter().map(|(field, h)| format!("\"{}\" in its {field} ({})", h.term, h.say)).collect();
            warnings.push(format!("plain language: node \"{id}\" uses developer words: {}. This map is for everyone, so reword them (\"Jargon → plain\" in references/writing-descriptions.md).", list.join("; ")));
        }
    }
    let plain_nodes: HashSet<&str> = plain_items.iter().filter_map(|i| i["node"].as_str()).collect();
    let plain_language = json!({ "checked": audience == "everyone", "count": plain_nodes.len(), "items": plain_items });

    // ---------- parts that hold many files in folders of their own ----------
    const PART_FILES: usize = 24;
    const FOLDER_FILES: usize = 3;
    let has_children: HashSet<&str> = nodes.iter().filter_map(|n| as_str(n.get("parent"))).collect();
    let mut parts_to_split: Vec<Value> = vec![];
    for n in &nodes {
        let Some(id) = as_str(n.get("id")) else { continue };
        if has_children.contains(id) || ["external", "test", "data"].contains(&as_str(n.get("kind")).unwrap_or("")) {
            continue;
        }
        let mine: Vec<Vec<&str>> = included
            .iter()
            .filter(|f| owner_of(&f.path) == id)
            .map(|f| {
                let mut v: Vec<&str> = f.path.split('/').collect();
                v.pop();
                v
            })
            .collect();
        if mine.len() <= PART_FILES {
            continue;
        }
        let mut common: Vec<&str> = mine[0].clone();
        for d in &mine {
            let mut i = 0;
            while i < common.len() && i < d.len() && common[i] == d[i] {
                i += 1;
            }
            common.truncate(i);
        }
        let mut folders: Vec<(String, usize)> = vec![];
        for d in &mine {
            if d.len() > common.len() {
                let k = d[..=common.len()].join("/");
                match folders.iter_mut().find(|(f, _)| *f == k) {
                    Some((_, c)) => *c += 1,
                    None => folders.push((k, 1)),
                }
            }
        }
        let mut big: Vec<(String, usize)> = folders.into_iter().filter(|(_, c)| *c >= FOLDER_FILES).collect();
        big.sort_by_key(|a| std::cmp::Reverse(a.1));
        if big.len() < 2 || (big.iter().map(|(_, c)| c).sum::<usize>() as f64) < mine.len() as f64 / 2.0 {
            continue;
        }
        parts_to_split.push(json!({ "id": id, "files": mine.len(), "folders": big.iter().map(|(dir, files)| json!({"dir": dir, "files": files})).collect::<Vec<_>>() }));
        let shown: Vec<String> = big.iter().take(6).map(|(d, c)| format!("{d}/ ({c})")).collect();
        warnings.push(format!("node \"{id}\" holds {} files and no smaller parts, and they sit in folders that could each be one: {}{}. Consider children by feature area (\"Second level\" in references/choosing-boundaries.md).", mine.len(), shown.join(", "), if big.len() > 6 { "…" } else { "" }));
    }

    // ---------- packages (wallplan) ----------
    let pkgs = packages::assign(&arch, scan, &included, &mut errors, &mut warnings);

    // secrets hidden from the map: first among the warnings
    let mut first = scrub.warnings();
    first.append(&mut warnings);
    warnings = first;

    // ---------- report ----------
    let pct = if included.is_empty() { 0.0 } else { unassigned.len() as f64 / included.len() as f64 * 100.0 };
    let mut report: Vec<String> = vec![];
    let arch_rel = arch_file.strip_prefix(&opts.root).unwrap_or(arch_file).display().to_string();
    if !errors.is_empty() {
        report.push(format!("✗ {} error(s) in {arch_rel}:", errors.len()));
        report.extend(errors.iter().map(|e| format!("  - {e}")));
    }
    if !warnings.is_empty() {
        report.push(format!("! {} warning(s):", warnings.len()));
        report.extend(warnings.iter().take(40).map(|w| format!("  - {w}")));
    }
    report.push(String::new());
    report.push(format!("ASSIGNMENT  {} files ({}), {} unassigned ({pct:.1}%)", included.len(), include.join("+"), unassigned.len()));
    let top_nodes: Vec<&Value> = nodes.iter().filter(|n| as_str(n.get("id")).is_some() && n.get("parent").is_none_or(Value::is_null)).collect();
    for n in &top_nodes {
        let id = as_str(n.get("id")).unwrap();
        let s = stats.get(id).cloned().unwrap_or_default();
        report.push(format!(
            "  {} {} files {} loc  [{}]",
            pad_end(id, 28),
            pad_start(&s.files.to_string(), 5),
            pad_start(&fmt_num(s.loc), 6),
            js_str(n.get("kind"))
        ));
    }
    let mut unassigned_dirs: Vec<(String, usize)> = vec![];
    for f in &unassigned {
        let d = match f.path.rfind('/') {
            Some(i) => f.path[..i].to_string(),
            None => ".".into(),
        };
        match unassigned_dirs.iter_mut().find(|(x, _)| *x == d) {
            Some((_, c)) => *c += 1,
            None => unassigned_dirs.push((d, 1)),
        }
    }
    unassigned_dirs.sort_by_key(|a| std::cmp::Reverse(a.1));
    if !unassigned.is_empty() {
        report.push("  unassigned, by directory:".into());
        for (d, c) in unassigned_dirs.iter().take(15) {
            report.push(format!("    {}  {d}/", pad_start(&c.to_string(), 4)));
        }
    }
    let mut by_kind = Map::new();
    for l in &links.list {
        let c = by_kind.get(&l.k).and_then(Value::as_u64).unwrap_or(0);
        by_kind.insert(l.k.clone(), Value::from(c + 1));
    }
    if let Some(line) = &left_out.line {
        report.push(line.clone());
    }
    report.push(format!(
        "LINKS  {} ({})",
        links.list.len(),
        by_kind.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ")
    ));
    if !pkgs.packages.is_empty() {
        report.push(format!("PACKAGES  {} ({} links between them)", pkgs.packages.len(), pkgs.link_count));
    }
    let described_files = included.iter().filter(|f| file_desc.get(&f.path).is_some_and(|d| d.d.is_some())).count();
    let described_routes =
        routes_in.iter().filter(|r| route_desc.get(&route_key(&r.method, &r.path)).is_some_and(|d| d.d.is_some())).count();
    let no_summary: Vec<String> = nodes
        .iter()
        .filter(|n| as_str(n.get("id")).is_some() && !is_str(n.get("summary")))
        .map(|n| as_str(n.get("id")).unwrap().to_string())
        .collect();
    let review_count = file_desc.values().chain(route_desc.values()).filter(|d| d.review.is_some()).count();
    report.push(format!(
        "DESCRIPTIONS  files {described_files}/{} · routes {described_routes}/{} · modules {}/{}{}",
        included.len(),
        routes_in.len(),
        nodes.len() - no_summary.len(),
        nodes.len(),
        if review_count > 0 { format!(" · {review_count} need review (code changed)") } else { String::new() }
    ));
    if !no_summary.is_empty() {
        report.push(format!("  modules without a summary: {}{}", no_summary.iter().take(12).cloned().collect::<Vec<_>>().join(", "), if no_summary.len() > 12 { "…" } else { "" }));
    }
    if described_files < included.len() || described_routes < routes_in.len() || review_count > 0 {
        report.push(format!("  Run `wallplan describe` to get worksheets for the {} file(s) and {} route(s) still missing descriptions.", included.len() - described_files, routes_in.len() - described_routes));
    }

    let agent = opts.engine.clone().unwrap_or_else(|| "none".into());
    let mut result = json!({
        "schema": "floorplan/build-result@1",
        "ok": errors.is_empty(),
        "check": opts.check,
        "errors": errors, "warnings": warnings,
        "agent": agent, "audience": audience, "blueprint": false, "unattended": true,
        "files": { "total": included.len(), "unassigned": unassigned.len(), "unassignedPercent": (pct * 10.0).round() / 10.0, "include": include },
        "notMapped": { "byCategory": left_out.by_category, "ignored": ignored_count },
        "unassignedByDirectory": unassigned_dirs.iter().map(|(dir, files)| json!({"dir": dir, "files": files})).collect::<Vec<_>>(),
        "nodes": top_nodes.iter().map(|n| { let id = as_str(n.get("id")).unwrap(); let s = stats.get(id).cloned().unwrap_or_default(); json!({"id": id, "kind": n.get("kind"), "files": s.files, "loc": s.loc}) }).collect::<Vec<_>>(),
        "links": { "total": links.list.len(), "byKind": by_kind },
        "packages": { "total": pkgs.packages.len(), "links": pkgs.link_count },
        "descriptions": {
            "files": { "described": described_files, "total": included.len() },
            "routes": { "described": described_routes, "total": routes_in.len() },
            "modules": { "withSummary": nodes.len() - no_summary.len(), "total": nodes.len(), "missing": no_summary },
            "review": review_count,
            "complete": described_files == included.len() && described_routes == routes_in.len() && review_count == 0,
        },
        "plainLanguage": plain_language,
        "secretsHidden": scrub.hidden_json(),
        "partsToSplit": parts_to_split,
    });

    // ---------- the graph ----------
    let stats_of = |id: &str| {
        let s = stats.get(id).cloned().unwrap_or_default();
        NodeStats { files: s.files, loc: s.loc, langs: s.langs, repos: s.repos }
    };
    let mut graph_nodes: Vec<GraphNode> = nodes
        .iter()
        .filter(|n| as_str(n.get("id")).is_some())
        .map(|n| {
            let id = as_str(n.get("id")).unwrap();
            let paths = str_arr(n.get("paths"));
            GraphNode {
                id: id.into(),
                parent: as_str(n.get("parent")).map(String::from),
                label: as_str(n.get("label")).unwrap_or("").into(),
                kind: as_str(n.get("kind")).unwrap_or("").into(),
                summary: as_str(n.get("summary")).unwrap_or("").into(),
                details: as_str(n.get("details")).unwrap_or("").into(),
                tags: str_arr(n.get("tags")),
                package: packages::node_package(&paths, &pkgs.packages),
                paths,
                packages: str_arr(n.get("packages")),
                hosts: str_arr(n.get("hosts")),
                stats: stats_of(id),
            }
        })
        .collect();
    if !unassigned.is_empty() {
        graph_nodes.push(GraphNode {
            id: "unassigned".into(),
            parent: None,
            label: "Unassigned".into(),
            kind: "misc".into(),
            summary: "Files no node claims. Add globs in architecture.json to place them.".into(),
            stats: stats_of("unassigned"),
            ..Default::default()
        });
    }
    let files: Vec<GraphFile> = included
        .iter()
        .map(|f| {
            let d = file_desc.get(&f.path);
            let doc = docs.get(f.path.as_str()).cloned();
            let written = d.and_then(|d| d.d.clone());
            let (note, tags) = notes.get(&f.path).cloned().map(|(n, t)| (Some(n), t)).unwrap_or((None, None));
            GraphFile {
                p: f.path.clone(),
                n: owner_of(&f.path).into(),
                r: f.repo.clone(),
                l: f.lang.clone().unwrap_or_else(|| f.category.clone()),
                loc: f.loc,
                name: d.and_then(|d| d.name.clone()).unwrap_or_else(|| fallback_file_name(&f.path)),
                auto: written.is_none(),
                d: written.or_else(|| doc.clone()).unwrap_or_default(),
                doc,
                too_large: f.too_large,
                review: d.and_then(|d| d.review.clone()),
                h: f.h.clone(),
                sig: if f.h.is_some() { f.sig.clone() } else { None },
                s: (!f.symbols.is_empty()).then(|| {
                    f.symbols.iter().map(|s| (s.name.clone(), s.kind.clone(), s.line, u8::from(s.default), s.extra.get("doc").and_then(|d| d.as_str()).unwrap_or_default().to_string())).collect()
                }),
                note,
                tags,
                pkg: pkgs.file_pkg.get(f.path.as_str()).cloned(),
            }
        })
        .collect();
    let routes: Vec<GraphRoute> = routes_in
        .iter()
        .map(|r| {
            let d = route_desc.get(&route_key(&r.method, &r.path));
            let written = d.and_then(|d| d.d.clone());
            GraphRoute {
                f: r.file.clone().unwrap_or_default(),
                m: r.method.clone(),
                p: r.path.clone(),
                l: r.line,
                h: r.handler.clone().filter(|h| !h.is_empty()),
                name: d.and_then(|d| d.name.clone()).unwrap_or_else(|| fallback_route_name(&r.method, &r.path, r.handler.as_deref())),
                auto: written.is_none(),
                d: written.unwrap_or_default(),
                review: d.and_then(|d| d.review.clone()),
                ..Default::default()
            }
        })
        .collect();
    let mut all_links = links.list;
    all_links.extend(pkgs.links.iter().cloned());
    let mut graph = Graph {
        schema: "wallplan/graph@1".into(),
        compat: Some("floorplan/graph@1".into()),
        meta: GraphMeta {
            generated_at: now_iso(),
            scan_at: scan.meta.generated_at.clone(),
            root_name: scan.meta.root_name.clone(),
            root: Some(scan.meta.root.clone()),
            audience: audience.into(),
            agent,
            editor,
            blueprint: None,
            repos: scan
                .meta
                .repos
                .iter()
                .map(|r| GraphRepo { path: r.path.clone(), name: r.name.clone(), branch: r.branch.clone(), head: r.head.clone(), remote: r.remote.clone() })
                .collect(),
            counts: GraphCounts { files: included.len() as u64, loc: included.iter().map(|f| f.loc).sum(), unassigned: unassigned.len() as u64 },
        },
        project: arch.get("project").cloned().unwrap_or(Value::Null),
        nodes: graph_nodes,
        files,
        routes,
        links: all_links,
        flows: out_flows,
        tour: out_tour,
        recent: out_recent.filter(|r| !r.items.is_empty()),
        health: None,
        screens: vec![],
        packages: pkgs.packages,
        tree: vec![],
    };

    // ---------- the grouped view (VIEW.md) ----------
    let t_tree = std::time::Instant::now();
    graph.tree = crate::tree::build_tree(&graph, &view_opts);
    let named = crate::tree::apply_group_names(&mut graph.tree, &group_desc);
    let ts = crate::tree::tree_stats(&graph.tree);
    let stale_groups = {
        let refs: HashSet<&str> = graph.tree.iter().filter(|t| t.kind == "group").map(|t| t.reference.as_str()).collect();
        group_desc.keys().filter(|k| !refs.contains(k.as_str())).count()
    };
    report.push(format!(
        "VIEW  {} groups, {} levels deep, at most {} per level ({} named; {:.2}s)",
        ts.groups,
        ts.depth,
        ts.max_children,
        named,
        t_tree.elapsed().as_secs_f64()
    ));
    if stale_groups > 0 {
        warnings.push(format!("{stale_groups} named group(s) in descriptions/ no longer match a group on the map (their members changed); run wallplan describe to name the new ones."));
    }
    result["view"] = json!({ "maxPerLevel": view_opts.max_per_level, "grouping": if view_opts.connections { "connections" } else { "folders" }, "groups": ts.groups, "depth": ts.depth, "maxChildren": ts.max_children, "styles": ts.styles, "named": named, "seconds": t_tree.elapsed().as_secs_f64() });

    if !errors.is_empty() || opts.check {
        if !errors.is_empty() {
            report.push(String::new());
            report.push("Fix the errors above and run build again.".into());
        }
        let report = report.join("\n");
        result["wrote"] = json!([]);
        result["report"] = Value::String(report.clone());
        return Ok(BuildOutput { graph, report, errors, warnings, result });
    }

    // ---------- health ----------
    let health = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wallplan_health::build_health(&graph, scan, &arch, &opts.root)));
    let mut health = match health {
        Ok(h) => h,
        Err(_) => {
            warnings.push("health check failed".into());
            GraphHealth::default()
        }
    };
    // issues people marked "not a problem" stay listed, set apart, and leave the counts
    let dismissed: Option<Vec<Value>> = match &opts.dismissed {
        Some(d) => Some(d.clone()),
        None => {
            let f = out_dir.join("health-dismissed.json");
            if f.exists() {
                match read_json(&f) {
                    Ok(v) => v.get("dismissed").and_then(Value::as_array).cloned(),
                    Err(e) => {
                        warnings.push(format!("health-dismissed.json is not valid JSON: {e}"));
                        None
                    }
                }
            } else {
                None
            }
        }
    };
    if let Some(mut list) = dismissed {
        for (i, d) in list.iter_mut().enumerate() {
            scrub.fields(d, &["reason"], "health-dismissed.json", &format!("dismissed[{i}]"));
        }
        health = wallplan_health::with_dismissed(health, &list);
        for w in scrub.warnings() {
            report.push(format!("! {w}"));
            warnings.push(w);
        }
    }
    let hs = health.summary;
    if hs.high + hs.medium + hs.low > 0 {
        report.push(format!("HEALTH  {} important · {} worth fixing · {} minor", hs.high, hs.medium, hs.low));
        let list = health.dismissed.clone().unwrap_or_default();
        for i in health.issues.iter().filter(|x| x.severity != "low" && wallplan_health::dismissal_for(x, &list).is_none()).take(8) {
            report.push(format!("  [{}] {}", i.severity, i.title));
        }
    } else {
        report.push("HEALTH  nothing found".into());
    }
    if !health.checked.is_empty() {
        report.push("  what was checked:".into());
        for c in &health.checked {
            report.push(format!("  {} {}: {}", if c.loud { "!" } else if c.checked { "✓" } else { "·" }, c.label, c.text));
        }
    }
    for g in &health.app_wide {
        let n = g["endpoints"].as_u64().unwrap_or(0);
        report.push(format!(
            "APP-WIDE CHECK  {} ({}:{}) is the only login check Health saw on {n} endpoint{}",
            js_str(g.get("name")),
            js_str(g.get("file")),
            js_str(g.get("line")),
            if n == 1 { "" } else { "s" }
        ));
    }
    let important: Vec<Value> = {
        let list = health.dismissed.clone().unwrap_or_default();
        health
            .issues
            .iter()
            .filter(|x| x.severity != "low" && wallplan_health::dismissal_for(x, &list).is_none())
            .map(|i| json!({ "severity": i.severity, "kind": i.kind, "title": i.title }))
            .collect()
    };
    result["health"] = json!({ "kind": "health", "high": hs.high, "medium": hs.medium, "low": hs.low, "important": important, "checked": health.checked });
    graph.health = Some(health);
    // screens: not ported yet (Floorplan's lib/screens.mjs); the list stays empty
    result["screens"] = json!(graph.screens.len());
    report.push(match &graph.recent {
        Some(r) => format!("RECENT WORK  {} card(s) highlighted across {} task(s)", r.items.len(), r.tasks.len()),
        None => format!("RECENT WORK  none highlighted{}", if recent_file.exists() { "" } else { " (no recent-work.json)" }),
    });
    result["recentWork"] = json!({ "cards": graph.recent.as_ref().map_or(0, |r| r.items.len()), "tasks": graph.recent.as_ref().map_or(0, |r| r.tasks.len()), "file": recent_file.exists() });
    match graph.meta.agent.as_str() {
        "none" => report.push("AGENT  none: made without an agent session, so the map's prompts don't name one".into()),
        "claude" => {}
        other => report.push(format!("AGENT  {other}: questions on the map run through {other}")),
    }
    if pct > 10.0 {
        report.push(format!("  Unassigned is {pct:.0}%: add nodes or globs for the directories above (or \"ignore\" them) and rebuild."));
    }
    result["errors"] = json!(errors);
    result["warnings"] = json!(warnings);
    let report = report.join("\n");
    result["report"] = Value::String(report.clone());
    Ok(BuildOutput { graph, report, errors, warnings, result })
}

pub(crate) struct LeftOut {
    pub by_category: Map<String, Value>,
    pub line: Option<String>,
}

/// The files a map leaves out because of their kind, and the report line saying so.
pub(crate) fn not_mapped(files: &[ScanFile], include: &[String], ignored: Option<usize>) -> LeftOut {
    let mut counts: Vec<(String, u64)> = vec![];
    for f in files.iter().filter(|f| !include.contains(&f.category)) {
        match counts.iter_mut().find(|(c, _)| *c == f.category) {
            Some((_, n)) => *n += 1,
            None => counts.push((f.category.clone(), 1)),
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut parts: Vec<String> = counts.iter().map(|(k, v)| format!("{v} {k}")).collect();
    if let Some(n) = ignored.filter(|n| *n > 0) {
        parts.push(format!("{n} left out by \"ignore\""));
    }
    let example = ["docs", "config"]
        .into_iter()
        .find(|k| counts.iter().any(|(c, _)| c == k))
        .map(String::from)
        .or_else(|| counts.first().map(|(c, _)| c.clone()));
    let hint = match example {
        Some(ex) => {
            let mut with: Vec<String> = include.to_vec();
            with.push(ex);
            format!(
                " (the map shows {} files; to add a kind, list it in \"include\" in architecture.json, e.g. \"include\": {})",
                if include.is_empty() { "no".to_string() } else { include.join(" + ") },
                serde_json::to_string(&with).unwrap_or_default().replace(',', ", ")
            )
        }
        None => String::new(),
    };
    LeftOut {
        by_category: counts.into_iter().map(|(k, v)| (k, Value::from(v))).collect(),
        line: (!parts.is_empty()).then(|| format!("NOT MAPPED  {}{hint}", parts.join(" · "))),
    }
}
