//! What the scan knows about one file while it resolves imports and routes.
//!
//! `wallplan_extract::Extracted` carries the facts every stage needs (doc, symbols, imports, routes, calls,
//! hosts). Resolving imports and routes the way Floorplan does needs more: mounts, router prefixes, JVM
//! packages, C# namespaces, PHP classes… Floorplan's `extract.mjs` returns those as extra fields on the same
//! object. [`Facts`] holds all of them, with the same camelCase names, so it can be read from the core types
//! today (the extra fields stay empty) and from a richer extract result, or from `extract.mjs` itself (the
//! parity tests do that), without code changes here.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use wallplan_core::model::{Call, HostRef, Symbol};

/// One import as `extract.mjs` writes it, plus what the scan learns about it (`files`, `wayfinder`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Imp {
    pub spec: String,
    pub names: Vec<String>,
    pub line: u32,
    pub dynamic: bool,
    pub reexport: bool,
    pub level: Option<u32>,
    /// `mod` / `use` (Rust), `class` / `include` (PHP), `include` (C), `theme-block` (Liquid)
    pub kind: Option<String>,
    /// Python `from x import …`
    pub from: bool,
    /// C# `global using`
    pub global: bool,
    /// Added by the scan or extract, not written in the file (C# own namespaces, JVM own package)
    pub implicit: bool,
    /// Python `import x as y`
    pub alias: Option<String>,
    /// Python `from x import a as b`: { b: a }
    pub aliases: BTreeMap<String, String>,
    /// JS local bindings: { local: imported name | "default" | "*" }
    pub locals: Option<BTreeMap<String, String>>,
    /// JS `export { a as b } from`: { b: a }
    pub exported: Option<BTreeMap<String, String>>,
    // ---- filled by the scan
    #[serde(skip)]
    pub files: Vec<String>,
    #[serde(skip)]
    pub wayfinder: Option<Wayfinder>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Wayfinder {
    Action { cls: String },
    Route { prefix: String },
}

/// A route as one file declares it, before mounts and prefixes.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RouteDef {
    pub method: String,
    pub path: String,
    #[serde(rename = "var")]
    pub router: Option<String>,
    pub line: u32,
    pub framework: Option<String>,
    pub handler: Option<String>,
    pub doc: Option<String>,
    pub mapper: Option<String>,
    pub case_insensitive: bool,
    /// bool (core) or an access object (C#)
    pub auth: Option<Value>,
    pub action: Option<Action>,
    pub route_name: Option<String>,
    pub mw: Vec<String>,
    pub page: Option<String>,
    pub quiet: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Action {
    pub cls: String,
    #[serde(rename = "fn")]
    pub func: String,
}

/// `app.use('/api', router)`, `include_router(x, prefix=…)`, `Route::prefix()->group(base_path(…))`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Mount {
    pub prefix: Option<String>,
    pub spec: Option<String>,
    #[serde(rename = "var")]
    pub var: Option<String>,
    pub call: bool,
    pub via: Option<String>,
    pub on: Option<String>,
    pub mw: Vec<String>,
    pub line: u32,
    #[serde(rename = "as")]
    pub as_name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PhpMethod {
    pub name: String,
    pub line: u32,
    pub doc: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct InertiaRender {
    pub page: String,
    pub line: u32,
    #[serde(rename = "fn")]
    pub func: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MapperCall {
    pub name: String,
    pub prefix: String,
    pub line: u32,
    pub access: Option<Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CsType {
    pub name: String,
    pub line: u32,
    pub bases: Vec<String>,
    pub attrs: String,
    pub prefixes: Vec<String>,
    pub area: Option<String>,
    #[serde(rename = "abstract")]
    pub is_abstract: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CsAuth {
    pub guard: Option<String>,
    pub anonymous: bool,
    pub decos: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BaseAction {
    pub base: String,
    pub action: String,
    pub template: String,
    pub method: String,
    pub handler: Option<String>,
    pub auth: CsAuth,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ConventionalAction {
    pub controller: String,
    pub action: String,
    pub area: Option<String>,
    pub methods: Vec<String>,
    pub line: u32,
    pub handler: Option<String>,
}

/// Everything extract can say about one file, under the names Floorplan's extract.mjs uses.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub doc: Option<String>,
    pub symbols: Vec<Symbol>,
    pub imports: Vec<Imp>,
    pub routes: Vec<RouteDef>,
    pub mounts: Vec<Mount>,
    pub calls: Vec<Call>,
    pub hosts: Vec<HostRef>,
    /// JS: variables holding routers made in this file
    pub router_vars: Vec<String>,
    /// Python / C#: router variable → its own prefix
    pub routers: BTreeMap<String, String>,
    pub triggers: Vec<Value>,
    pub callable_wrappers: Vec<String>,
    /// JVM package (C#: first namespace)
    pub pkg: Option<String>,
    /// JVM / Swift top-level declarations
    pub decls: Vec<String>,
    /// JVM / Swift names mentioned, space-separated
    pub mentions: Option<String>,
    pub namespaces: Vec<String>,
    /// C# type names mentioned
    pub type_refs: HashSet<String>,
    pub cs_types: Vec<CsType>,
    pub base_actions: Vec<BaseAction>,
    pub conventional_actions: Vec<ConventionalAction>,
    pub controller_conventions: Vec<String>,
    pub mapper_calls: Vec<MapperCall>,
    /// PHP classes declared (full names)
    pub classes: Vec<String>,
    pub methods: Vec<PhpMethod>,
    pub inertia: Vec<InertiaRender>,
    pub php_start: Option<u32>,
    /// Facts kept on the file record as extract gave them (`methods`, `classes`, `csTypes`, …)
    pub raw: Map<String, Value>,
}

/// File-level facts written on the scan's file records under their Floorplan names.
pub const RAW_FILE_KEYS: &[&str] = &["triggers", "methods", "classes", "csTypes", "conventionalActions", "mounts"];

/// One field, or its default when it's missing or not the expected shape.
fn field<T: for<'de> Deserialize<'de> + Default>(o: &Map<String, Value>, k: &str) -> T {
    o.get(k).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
}

/// A list field read item by item, so one odd item doesn't lose the rest.
fn list<T: for<'de> Deserialize<'de>>(o: &Map<String, Value>, k: &str) -> Vec<T> {
    match o.get(k) {
        Some(Value::Array(a)) => a.iter().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect(),
        _ => Vec::new(),
    }
}

fn strings(o: &Map<String, Value>, k: &str) -> Vec<String> {
    match o.get(k) {
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        _ => Vec::new(),
    }
}

impl Facts {
    /// Read the object Floorplan's `extract()` returns (or `Extracted::to_floorplan_json`).
    pub fn from_json(v: &Value) -> Facts {
        let Some(o) = v.as_object() else { return Facts::default() };
        let calls = match o.get("calls") {
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|c| {
                    Some(Call {
                        path: c.get("path")?.as_str()?.to_string(),
                        method: c.get("method").and_then(|m| m.as_str()).unwrap_or("").to_string(),
                        line: c.get("line").and_then(|l| l.as_u64()).unwrap_or(0) as u32,
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
        let routers = match o.get("routers") {
            Some(Value::Object(m)) => m.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect(),
            _ => BTreeMap::new(),
        };
        let mentions = match o.get("mentions") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Array(a)) => Some(a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" ")),
            _ => None,
        };
        Facts {
            doc: o.get("doc").and_then(|d| d.as_str()).filter(|d| !d.is_empty()).map(String::from),
            symbols: list(o, "symbols"),
            imports: list(o, "imports"),
            routes: list(o, "routes"),
            mounts: list(o, "mounts"),
            calls,
            hosts: list(o, "hosts"),
            router_vars: strings(o, "routerVars"),
            routers,
            triggers: match o.get("triggers") {
                Some(Value::Array(a)) => a.clone(),
                _ => Vec::new(),
            },
            callable_wrappers: strings(o, "callableWrappers"),
            pkg: o.get("pkg").and_then(|p| p.as_str()).map(String::from),
            decls: strings(o, "decls"),
            mentions,
            namespaces: strings(o, "namespaces"),
            type_refs: strings(o, "typeRefs").into_iter().collect(),
            cs_types: list(o, "csTypes"),
            base_actions: list(o, "baseActions"),
            conventional_actions: list(o, "conventionalActions"),
            controller_conventions: strings(o, "controllerConventions"),
            mapper_calls: list(o, "mapperCalls"),
            classes: strings(o, "classes"),
            methods: list(o, "methods"),
            inertia: list(o, "inertia"),
            php_start: field::<Option<u32>>(o, "phpStart"),
            raw: RAW_FILE_KEYS.iter().filter_map(|k| o.get(*k).filter(|v| !matches!(v, Value::Array(a) if a.is_empty())).map(|v| (k.to_string(), v.clone()))).collect(),
        }
    }
}

impl From<wallplan_extract::Extracted> for Facts {
    fn from(e: wallplan_extract::Extracted) -> Self {
        Facts::from_json(&e.to_floorplan_json())
    }
}

impl Facts {
    /// Fill in what an extractor that only speaks the core types leaves out but can be inferred.
    pub fn normalise(&mut self, lang: &str) {
        if lang != "python" {
            return;
        }
        for imp in &mut self.imports {
            // a relative import given as a level
            if let Some(level) = imp.level {
                if level > 0 && !imp.spec.starts_with('.') {
                    imp.spec = format!("{}{}", ".".repeat(level as usize), imp.spec);
                }
            }
        }
    }
}

/// One file while the scan works on it.
#[derive(Debug, Clone, Default)]
pub struct SFile {
    pub path: String,
    pub repo: Option<String>,
    pub category: String,
    pub lang: Option<String>,
    pub bytes: u64,
    pub loc: u64,
    pub too_large: bool,
    pub h: Option<String>,
    pub sig: Option<String>,
    pub issues: Vec<wallplan_core::model::FileIssue>,
    pub extract_error: Option<String>,
    pub facts: Facts,
}

impl SFile {
    pub fn lang(&self) -> &str {
        self.lang.as_deref().unwrap_or("")
    }
}
