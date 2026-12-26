//! wallplan-extract: what one file defines, imports, serves and calls. See docs/rust/CONTRACT.md.
//!
//! A port of Floorplan's `extract.mjs`. Structure (imports, definitions, docstrings) comes from tree-sitter
//! for Python, JavaScript, TypeScript/TSX, Rust, Go, Java and C#, with the regex reading of the original as
//! the fallback (other languages, files too large to parse, parses that time out). Routes, web requests and
//! hosts follow the original's regex logic, so their output matches Floorplan's.
//!
//! Never panics on any input, holds no global mutable state, and can be called from many threads at once.

use serde_json::{Map, Value};
use wallplan_core::model::{Call, HostRef, Import, Route, Symbol};

mod calls;
mod csharp;
mod docs;
mod golang;
mod js;
mod jvm;
mod misc;
mod php;
mod python;
mod rustlang;
mod tables;
mod ts;
mod util;

pub use docs::clean_doc;
pub use js::callable_calls_via;
pub use util::flatten_templates;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Extracted {
    pub doc: Option<String>,
    pub symbols: Vec<Symbol>,
    pub imports: Vec<Import>,
    pub routes: Vec<Route>,
    pub calls: Vec<Call>,
    pub hosts: Vec<HostRef>,
    /// File-level facts under Floorplan's names (for `ScanFile::extra`): `mounts`, `routers`, `routerVars`, `triggers`,
    /// `callableWrappers`, `pkg`, `decls`, `mentions`, `namespaces`, `typeRefs`, `csTypes`, …
    pub extra: Map<String, Value>,
    /// Where imports and symbols came from: "tree-sitter" or "regex".
    pub parser: &'static str,
}

impl Extracted {
    /// The same facts in the shape Floorplan's `extract()` returns (for parity checks and JSON consumers).
    pub fn to_floorplan_json(&self) -> Value {
        let mut o = Map::new();
        let imports: Vec<Value> = self
            .imports
            .iter()
            .map(|im| {
                let mut m = Map::new();
                m.insert("spec".into(), im.spec.clone().into());
                m.insert("names".into(), im.names.clone().into());
                for (k, v) in &im.extra {
                    m.insert(k.clone(), v.clone());
                }
                m.insert("line".into(), im.line.into());
                if im.dynamic {
                    m.insert("dynamic".into(), true.into());
                }
                if im.reexport {
                    m.insert("reexport".into(), true.into());
                }
                Value::Object(m)
            })
            .collect();
        o.insert("imports".into(), imports.into());
        let symbols: Vec<Value> = self
            .symbols
            .iter()
            .map(|s| {
                let mut m = Map::new();
                m.insert("name".into(), s.name.clone().into());
                m.insert("kind".into(), s.kind.clone().into());
                m.insert("line".into(), s.line.into());
                if s.default {
                    m.insert("default".into(), true.into());
                }
                for (k, v) in &s.extra {
                    m.insert(k.clone(), v.clone());
                }
                Value::Object(m)
            })
            .collect();
        o.insert("symbols".into(), symbols.into());
        let routes: Vec<Value> = self
            .routes
            .iter()
            .map(|r| {
                let mut m = Map::new();
                m.insert("method".into(), r.method.clone().into());
                m.insert("path".into(), r.path.clone().into());
                m.insert("var".into(), r.router.clone().map(Value::from).unwrap_or(Value::Null));
                m.insert("line".into(), r.line.into());
                if let Some(f) = &r.framework {
                    m.insert("framework".into(), f.clone().into());
                }
                if let Some(h) = &r.handler {
                    m.insert("handler".into(), h.clone().into());
                }
                if let Some(a) = r.auth {
                    m.insert("auth".into(), a.into());
                }
                for (k, v) in &r.extra {
                    m.insert(k.clone(), v.clone());
                }
                Value::Object(m)
            })
            .collect();
        o.insert("routes".into(), routes.into());
        let calls: Vec<Value> = self
            .calls
            .iter()
            .map(|c| {
                serde_json::json!({ "path": c.path, "method": if c.method.is_empty() { Value::Null } else { c.method.clone().into() }, "line": c.line })
            })
            .collect();
        o.insert("calls".into(), calls.into());
        o.insert("hosts".into(), serde_json::to_value(&self.hosts).unwrap_or_default());
        for (k, v) in &self.extra {
            o.insert(k.clone(), v.clone());
        }
        o.insert("doc".into(), self.doc.clone().map(Value::from).unwrap_or(Value::Null));
        Value::Object(o)
    }
}

// ---------------------------------------------------------------- internal records

#[derive(Debug, Clone, Default)]
pub(crate) struct Imp {
    pub spec: String,
    pub names: Vec<String>,
    pub line: u32,
    pub dynamic: bool,
    pub reexport: bool,
    pub level: Option<u32>,
    pub x: Map<String, Value>,
    /// Read from an import statement (tree-sitter may replace it), not made up from other code.
    pub stmt: bool,
}
impl Imp {
    pub fn new(spec: impl Into<String>, line: u32) -> Self {
        Imp { spec: spec.into(), line, ..Default::default() }
    }
    pub fn stmt(mut self) -> Self {
        self.stmt = true;
        self
    }
    pub fn with(mut self, k: &str, v: impl Into<Value>) -> Self {
        self.x.insert(k.into(), v.into());
        self
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Sym {
    pub name: String,
    pub kind: String,
    pub line: u32,
    pub default: bool,
    pub doc: Option<String>,
}
impl Sym {
    pub fn new(name: impl Into<String>, kind: impl Into<String>, line: u32) -> Self {
        Sym { name: name.into(), kind: kind.into(), line, ..Default::default() }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Rt {
    pub method: String,
    pub path: String,
    pub line: u32,
    pub framework: Option<String>,
    pub handler: Option<String>,
    pub var: Option<String>,
    pub doc: Option<String>,
    pub x: Map<String, Value>,
}

#[derive(Debug, Default)]
pub(crate) struct Out {
    pub imports: Vec<Imp>,
    pub symbols: Vec<Sym>,
    pub routes: Vec<Rt>,
    pub calls: Vec<Call>,
    pub hosts: Vec<HostRef>,
    pub extra: Map<String, Value>,
    pub doc: Option<String>,
    /// The file doc was settled already (by tree-sitter), so add_docs leaves it.
    pub doc_done: bool,
    pub parser: &'static str,
}

/// Files bigger than this aren't read at all (as Floorplan's scan skips them); the caller may still list them.
pub const MAX_BYTES: usize = 8 << 20;

/// How to read a file.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// Read imports, definitions and Python docstrings from a tree-sitter syntax tree where a grammar exists
    /// (on by default); off gives exactly the regex reading of the original.
    pub tree_sitter: bool,
}
impl Default for Options {
    fn default() -> Self {
        Options { tree_sitter: true }
    }
}

/// Facts for one file. Never panics; unknown languages give an empty result.
pub fn extract(src: &str, lang: &str, path: &str) -> Extracted {
    extract_with(src, lang, path, Options::default())
}

/// [`extract`] with options.
pub fn extract_with(src: &str, lang: &str, path: &str, opts: Options) -> Extracted {
    if src.len() > MAX_BYTES {
        return Extracted { parser: "none", ..Default::default() };
    }
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let run = || {
        let mut out = by_lang(src, lang, path);
        if opts.tree_sitter {
            ts::refine(src, lang, path, &mut out);
        }
        docs::add_docs(src, lang, &mut out);
        out
    };
    // a bug in a port must not take the scan down with it
    let out = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(o) => o,
        Err(_) => Out { parser: "failed", ..Default::default() },
    };
    finish(out)
}

fn by_lang(src: &str, lang: &str, path: &str) -> Out {
    match lang {
        "typescript" | "javascript" | "vue" | "svelte" | "astro" => js::extract_js(src, path),
        "python" => python::extract_py(src),
        "go" => golang::extract_go(src),
        "rust" => rustlang::extract_rust(src),
        "swift" => misc::extract_swift(src),
        "java" | "kotlin" | "scala" | "groovy" => jvm::extract_jvm(src),
        "csharp" => csharp::extract_csharp(src),
        "php" if !path.to_ascii_lowercase().ends_with(".blade.php") => php::extract_php(src),
        "liquid" => misc::extract_liquid(src, path),
        _ => misc::extract_simple(src, lang),
    }
}

fn finish(o: Out) -> Extracted {
    let mut e = Extracted { doc: o.doc, extra: o.extra, parser: if o.parser.is_empty() { "regex" } else { o.parser }, ..Default::default() };
    for i in o.imports {
        e.imports.push(Import { spec: i.spec, names: i.names, line: i.line, dynamic: i.dynamic, reexport: i.reexport, level: i.level, extra: i.x });
    }
    for s in o.symbols {
        let mut extra = Map::new();
        if let Some(d) = s.doc {
            extra.insert("doc".into(), d.into());
        }
        e.symbols.push(Symbol { name: s.name, kind: s.kind, line: s.line, default: s.default, extra });
    }
    for r in o.routes {
        let mut x = r.x;
        if let Some(d) = r.doc {
            x.insert("doc".into(), d.into());
        }
        // a bool `auth` has a typed slot; Floorplan's objects ({ guard, anonymous, decos }) stay in extra
        let auth = match x.get("auth") {
            Some(Value::Bool(b)) => Some(*b),
            _ => None,
        };
        if auth.is_some() {
            x.remove("auth");
        }
        e.routes.push(Route { method: r.method, path: r.path, file: None, line: r.line, framework: r.framework, handler: r.handler, auth, router: r.var, extra: x });
    }
    e.calls = o.calls;
    e.hosts = o.hosts;
    e
}

#[cfg(test)]
mod tests;
