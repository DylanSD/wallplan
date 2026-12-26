//! The data passed between the stages: what the scan finds (`Scan*`) and what the build draws (`Graph*`).
//!
//! Field names match Floorplan's `scan.json` and `graph.json`, so maps and the viewer stay compatible.
//! Optional fields are left out when empty, as Floorplan does, which keeps large maps small on the wire.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero(n: &u64) -> bool {
    *n == 0
}

// ---------------------------------------------------------------- scan

/// A repo found under the codebase root.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Repo {
    /// Relative to the root, `.` for the root itself.
    pub path: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The origin URL with any credentials removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    pub files: u64,
    /// False when git could not list the repo's files.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub listed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_of: Option<String>,
}
fn yes() -> bool {
    true
}
fn is_true(b: &bool) -> bool {
    *b
}

/// Something skipped during discovery, and why.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skipped {
    pub path: String,
    pub reason: String,
}

/// A name a file defines: a function, class, constant, component.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Symbol {
    pub name: String,
    pub kind: String,
    pub line: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub default: bool,
}

/// One import statement as written, before it is resolved to a file or package.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Import {
    /// What was imported, as written: `./util`, `react`, `app.models`, `crate::store`.
    pub spec: String,
    /// Names pulled in (`{ a, b }`, `from x import a, b`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    pub line: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dynamic: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub reexport: bool,
    /// Python: `from . import x` style level, for relative imports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<u32>,
}

/// A request the code can receive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    pub method: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framework: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler: Option<String>,
    /// Set when the scan saw a sign-in check on this route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<bool>,
    /// Router variable / prefix holder, used to resolve mounts.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "var")]
    pub router: Option<String>,
}

/// A web request the code makes to a path (its own server or another repo's).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Call {
    pub path: String,
    pub method: String,
    pub line: u32,
}

/// A host called from code (`api.stripe.com`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HostRef {
    pub host: String,
    pub line: u32,
}

/// A health finding inside one file, found while scanning it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileIssue {
    pub kind: String,
    pub severity: String,
    pub line: u32,
    /// Never the secret itself: a masked hint such as "starts AKIA…, 20 characters".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One file as the scan saw it.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScanFile {
    pub path: String,
    pub repo: Option<String>,
    pub category: String,
    pub lang: Option<String>,
    pub loc: u64,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    /// Hash of the exact content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h: Option<String>,
    /// Hash of what a description depends on (names it defines, routes, docstring), so edits inside
    /// function bodies do not mark a description stale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<Symbol>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<Import>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<Route>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<Call>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<HostRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<FileIssue>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub too_large: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extract_error: Option<String>,
}

/// A file → file import, after resolving.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanEdge {
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub count: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dynamic: bool,
}
fn one() -> u64 {
    1
}
fn is_one(n: &u64) -> bool {
    *n == 1
}

/// An outside package the code imports: `npm:react`, `pypi:torch`, `cargo:serde`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct External {
    pub id: String,
    pub eco: String,
    pub name: String,
    pub imports: u64,
    pub files: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtEdge {
    pub from: String,
    pub pkg: String,
    pub count: u64,
}

/// A web request matched to the route that answers it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpMatch {
    pub from: String,
    pub to: String,
    /// `METHOD /path` of the route.
    pub route: String,
    pub line: u32,
}

/// A package the code is organised into: a Cargo crate, an npm workspace, a Python package, a Go module,
/// or a plain folder. Packages nest; the viewer draws each one as a box that collapses into one card.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Package {
    /// Stable id: `pkg:<dir>`.
    pub id: String,
    /// The folder, relative to the root (`.` for the root).
    pub dir: String,
    pub name: String,
    /// `cargo`, `npm`, `python`, `go`, `maven`, `gradle`, `dotnet`, `folder`.
    pub kind: String,
    /// The manifest that defines it, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub files: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub loc: u64,
}

/// Header of a scan: everything except the per-file records.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScanMeta {
    pub version: u32,
    pub generated_at: String,
    pub root: String,
    pub root_name: String,
    pub repos: Vec<Repo>,
    pub skipped: Vec<Skipped>,
}

/// A whole scan in memory. Large scans are written and read as NDJSON (see [`crate::ndjson`]), one record
/// per line, so neither side has to hold one giant JSON document as text.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Scan {
    #[serde(flatten)]
    pub meta: ScanMeta,
    pub files: Vec<ScanFile>,
    pub edges: Vec<ScanEdge>,
    pub externals: Vec<External>,
    #[serde(rename = "extEdges")]
    pub ext_edges: Vec<ExtEdge>,
    pub routes: Vec<Route>,
    pub http: Vec<HttpMatch>,
    #[serde(default)]
    pub packages: Vec<Package>,
}

// ---------------------------------------------------------------- architecture.json (written by people / agents)

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Architecture {
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub project: Project,
    #[serde(default)]
    pub nodes: Vec<ArchNode>,
    #[serde(default)]
    pub edges: Vec<ArchEdge>,
    #[serde(default)]
    pub annotations: Vec<Annotation>,
    #[serde(default)]
    pub flows: Vec<Flow>,
    #[serde(default)]
    pub tour: Vec<TourStop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audience: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include: Option<Vec<String>>,
    #[serde(default)]
    pub ignore: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<String>,
    /// wallplan: how packages are grouped. `"auto"` (default) finds them from manifests and folders, `"off"`
    /// turns them off, or list folders to treat as packages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packages: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Project {
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub entrypoints: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ArchNode {
    pub id: String,
    pub label: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub details: String,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub packages: Vec<String>,
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ArchEdge {
    pub from: String,
    pub to: String,
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Annotation {
    pub path: String,
    pub note: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Flow {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub steps: Vec<FlowStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FlowStep {
    /// architecture.json uses `node` (a node id or file path); graph.json uses `ref` (`n:id` / `f:path`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TourStop {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    pub note: String,
}

/// `descriptions/<key>.json`: names and descriptions for files and routes.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Descriptions {
    #[serde(default)]
    pub files: BTreeMap<String, Described>,
    #[serde(default)]
    pub routes: BTreeMap<String, Described>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Described {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
}

// ---------------------------------------------------------------- graph (what the viewer draws)

/// A part of the map: a node from architecture.json, or a package.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GraphNode {
    pub id: String,
    pub parent: Option<String>,
    pub label: String,
    pub kind: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub details: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub paths: Vec<String>,
    /// Files assigned directly to this node (not to a child).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub files: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub loc: u64,
    /// The package this node stands for, when it was made from one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
}

/// A file card. Keys are short because maps can hold hundreds of thousands of these.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GraphFile {
    /// path
    pub p: String,
    /// node id it belongs to
    pub n: String,
    /// repo
    pub r: Option<String>,
    /// language
    pub l: Option<String>,
    pub loc: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// description
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub d: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    /// package id
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pkg: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<Symbol>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GraphRoute {
    /// `METHOD /path`
    pub key: String,
    pub method: String,
    pub path: String,
    pub file: String,
    pub line: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub d: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framework: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<bool>,
}

/// A connection. Ends are refs: `n:<node>`, `f:<path>`, `r:<METHOD /path>`, `pkg:<dir>`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct GraphLink {
    pub a: String,
    pub b: String,
    /// kind: import, http, call, rpc, event, queue, data, config
    pub k: String,
    /// weight: how many underlying connections this one stands for
    pub w: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Turn a node id, file path or route key into a graph ref.
pub fn ref_for(id_or_path: &str, node_ids: &impl Fn(&str) -> bool) -> String {
    if id_or_path.starts_with("n:")
        || id_or_path.starts_with("f:")
        || id_or_path.starts_with("r:")
        || id_or_path.starts_with("pkg:")
    {
        return id_or_path.to_string();
    }
    if node_ids(id_or_path) {
        return format!("n:{id_or_path}");
    }
    let first = id_or_path.split(' ').next().unwrap_or("");
    if !first.is_empty() && first.chars().all(|c| c.is_ascii_uppercase()) && id_or_path.contains(" /") {
        return format!("r:{id_or_path}");
    }
    format!("f:{id_or_path}")
}
