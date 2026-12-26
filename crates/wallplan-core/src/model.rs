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
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Symbol {
    pub name: String,
    pub kind: String,
    pub line: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub default: bool,
    /// Fields this type has no slot for (framework details such as middleware, sign-in rules, handler refs),
    /// kept as they are so nothing a stage finds is lost on the way to the next.
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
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
    /// Fields this type has no slot for (framework details such as middleware, sign-in rules, handler refs),
    /// kept as they are so nothing a stage finds is lost on the way to the next.
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// A request the code can receive.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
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
    /// Fields this type has no slot for (framework details such as middleware, sign-in rules, handler refs),
    /// kept as they are so nothing a stage finds is lost on the way to the next.
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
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
    /// Fields this type has no slot for (framework details such as middleware, sign-in rules, handler refs),
    /// kept as they are so nothing a stage finds is lost on the way to the next.
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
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
    /// wallplan: how the grouped view is drawn: `{ "maxPerLevel": 7, "grouping": "connections" }`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<ViewConfig>,
}

/// architecture.json `view`: at most `max_per_level` things on any level of the map; when something holds
/// more, its contents are shown as groups made by `grouping` (`connections` or `folders`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ViewConfig {
    #[serde(default = "default_max_per_level")]
    pub max_per_level: usize,
    #[serde(default = "default_grouping")]
    pub grouping: String,
}
fn default_max_per_level() -> usize {
    7
}
fn default_grouping() -> String {
    "connections".into()
}
impl Default for ViewConfig {
    fn default() -> Self {
        ViewConfig { max_per_level: default_max_per_level(), grouping: default_grouping() }
    }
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
    /// wallplan: names for the grouped view's groups, by group ref (`g:<parent>|<anchor>`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, Described>,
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
//
// These match what Floorplan's build.mjs writes to graph.json field for field (the viewer reads them), plus
// wallplan's packages: `packages` on the graph, `pkg` on files, `package` on nodes, `pkg:<dir>` link refs.

/// The whole built map. `schema` is `wallplan/graph@1`, `compat` is `floorplan/graph@1`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Graph {
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compat: Option<String>,
    pub meta: GraphMeta,
    /// architecture.json's `project`, as written (masked).
    pub project: serde_json::Value,
    pub nodes: Vec<GraphNode>,
    pub files: Vec<GraphFile>,
    pub routes: Vec<GraphRoute>,
    pub links: Vec<GraphLink>,
    pub flows: Vec<GraphFlow>,
    pub tour: Vec<GraphTourStop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent: Option<GraphRecent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<GraphHealth>,
    #[serde(default)]
    pub screens: Vec<serde_json::Value>,
    /// wallplan: the packages files are grouped into (empty when architecture.json says `"packages": "off"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<Package>,
    /// wallplan: the grouped view, one record per item, parents before children (depth-first). Empty in
    /// graphs written before it existed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tree: Vec<TreeItem>,
}

/// One item of the grouped view's tree. Every graph file and route appears exactly once; no item has more
/// than `maxPerLevel` children (architecture.json `view`), so groups are put in between where needed.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct TreeItem {
    /// `root`, `n:<id>`, `pkg:<dir>` (or `pkg:<dir>@n:<id>` when the package is split across nodes),
    /// `d:n:<id>|<folder>`, `g:<parent ref>|<anchor ref>`, `f:<path>`, `r:<index>`.
    #[serde(rename = "ref")]
    pub reference: String,
    /// The containing item's ref; `None` for the root.
    pub parent: Option<String>,
    /// `root`, `node`, `package`, `folder`, `group`, `file`, `route`, `external`.
    #[serde(rename = "type")]
    pub kind: String,
    pub label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub summary: String,
    /// Position among its siblings (0-based).
    pub order: u32,
    /// Files inside (with descendants) and their lines of code.
    pub files: u64,
    pub loc: u64,
    /// Direct children (at most maxPerLevel).
    pub children: u32,
    /// Folder or package dir.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Groups: how the label was made: `folder` (their common folder), `anchor` ("x.py and 6 more"),
    /// `range` ("a–f"), `role` (top-level parts by role), `named` (descriptions/*.json `groups`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct GraphMeta {
    pub generated_at: String,
    pub scan_at: String,
    pub root_name: String,
    /// Absolute path of the codebase; `None` in shared copies.
    pub root: Option<String>,
    pub audience: String,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blueprint: Option<serde_json::Value>,
    pub repos: Vec<GraphRepo>,
    pub counts: GraphCounts,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GraphRepo {
    pub path: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GraphCounts {
    pub files: u64,
    pub loc: u64,
    pub unassigned: u64,
}

/// Files under a node, counting its children.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct NodeStats {
    pub files: u64,
    pub loc: u64,
    /// lines by language (or category, for files with no language)
    pub langs: serde_json::Map<String, serde_json::Value>,
    pub repos: Vec<String>,
}

/// A part of the map: a node from architecture.json (or `unassigned`).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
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
    /// Outside packages (npm, pypi…) this node stands for, as globs.
    #[serde(default)]
    pub packages: Vec<String>,
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default)]
    pub stats: NodeStats,
    /// wallplan: the package this node was made from, when it was (`pkg:<dir>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
}

/// A symbol on a file card: `[name, kind, line, default (0/1), doc]`.
pub type GraphSymbol = (String, String, u32, u8, String);

/// A file card. Keys are short because maps can hold hundreds of thousands of these.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct GraphFile {
    /// path
    pub p: String,
    /// node id it belongs to
    pub n: String,
    /// repo
    pub r: Option<String>,
    /// language, or category when it has none
    pub l: String,
    pub loc: u64,
    pub name: String,
    /// description
    pub d: String,
    /// true when the name and description were made up, not written by a person or agent
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub too_large: bool,
    /// why the description needs another look (the code changed)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s: Option<Vec<GraphSymbol>>,
    /// annotation from architecture.json
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    /// wallplan: the deepest package that holds this file (`pkg:<dir>`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pkg: Option<String>,
}

/// A route card. Flows and recent work refer to routes by index (`r:<i>`).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct GraphRoute {
    /// file
    pub f: String,
    /// method
    pub m: String,
    /// path
    pub p: String,
    /// line
    pub l: u32,
    /// handler
    pub h: Option<String>,
    pub name: String,
    pub d: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub who: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_because: Option<String>,
}

/// A connection. Ends are refs: `n:<node>`, `f:<path>`, `pkg:<dir>`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct GraphLink {
    pub a: String,
    pub b: String,
    /// kind: import, http, call, rpc, event, queue, data, config
    pub k: String,
    /// weight: how many underlying connections this one stands for
    pub w: u64,
    /// imported names (at most 40)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub names: Option<Vec<String>>,
    /// `METHOD /path` of http calls, hosts, or the label from architecture.json (at most 40)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    /// found by matching, not declared
    #[serde(default, skip_serializing_if = "is_false")]
    pub inferred: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    /// http calls: `[route index or null, line of the call]` (at most 80)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calls: Option<Vec<(Option<u64>, u32)>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct GraphStep {
    /// `n:`, `f:`, `r:<i>`, `s:<file>#<i>`
    #[serde(rename = "ref")]
    pub reference: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GraphFlow {
    pub id: String,
    pub title: String,
    pub description: String,
    pub steps: Vec<GraphStep>,
    /// made from the map (custom-flows.json / the store), not architecture.json
    #[serde(default, skip_serializing_if = "is_false")]
    pub custom: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GraphTourStop {
    #[serde(rename = "ref")]
    pub reference: String,
    pub title: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct GraphRecent {
    pub updated_at: String,
    pub tasks: Vec<serde_json::Value>,
    pub items: Vec<serde_json::Value>,
}

/// The Health panel: issues found across the map, and what each check had to look at.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct GraphHealth {
    pub summary: HealthSummary,
    pub issues: Vec<HealthIssue>,
    /// app-wide checks that some endpoints count as protected by alone
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_wide: Vec<serde_json::Value>,
    #[serde(default)]
    pub checked: Vec<HealthChecked>,
    /// issues people marked "not a problem": `{ id, locations: ["file:line"], severity?, reason?, at? }`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed: Option<Vec<serde_json::Value>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct HealthSummary {
    pub high: u64,
    pub medium: u64,
    pub low: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct HealthLocation {
    pub file: String,
    pub line: u32,
}

/// One issue on the Health panel. Never holds a secret's value.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct HealthIssue {
    pub id: String,
    pub kind: String,
    /// high, medium, low
    pub severity: String,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    /// refs of the cards it concerns
    #[serde(default)]
    pub items: Vec<String>,
    /// a note per ref
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub notes: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    pub locations: Vec<HealthLocation>,
    /// a prompt to hand an assistant to fix it
    #[serde(default)]
    pub fix: String,
    /// anything else a check adds (steps, verify, …), kept as written
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct HealthChecked {
    pub check: String,
    pub label: String,
    pub checked: bool,
    pub text: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub loud: bool,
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
