//! Turn per-file route definitions and mounts into full paths, then match web requests in the code to the
//! routes that answer them. Port of Floorplan's `lib/routes.mjs` (and `phpPages` from `extract.mjs`).

use crate::facts::{Action, CsAuth, Imp, Mount, SFile, Wayfinder};
use crate::util::{dir_of, LineIndex, OrderedMap};
use regex::{NoExpand, Regex};
use serde::Serialize;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// A route once mounts and prefixes are applied: what the scan writes as a `route` record.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ORoute {
    pub method: String,
    pub path: String,
    pub file: String,
    pub line: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub framework: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handler: Option<String>,
    /// A sign-in check guarding it: true, or the authorizer's name (Serverless: an authorizer or "API key").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mount_mw: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub case_insensitive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub def_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub def_line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mw: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// C#: who may call it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrap_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrap_line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrap_name: Option<String>,
}

/// A request matched to the route that answers it.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HttpLink {
    pub from: String,
    pub to: String,
    pub method: String,
    pub path: String,
    pub call: String,
    pub line: u32,
    pub route_line: u32,
}

/// A screen hint (Inertia page opened by an endpoint).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ScreenHint {
    pub fw: String,
    pub url: String,
    pub target: String,
}

struct Re {
    seg_param: Regex,
    seg_interp: Regex,
    test_file: Regex,
    dotnet_test: Regex,
    manifest: Regex,
    pages: Regex,
    page_ext: Regex,
    laravel_param: Regex,
    php_doc_root: Regex,
    php_ext: Regex,
    blade: Regex,
    index_php: Regex,
    cs_authorize: Regex,
    cs_anonymous: Regex,
    area_brace: Regex,
    conv_controller: Regex,
    conv_action: Regex,
    conv_area: Regex,
    cs_tokens: Regex,
    slashes: Regex,
    autoload: Regex,
    bootstrap_or_providers: Regex,
}

fn re() -> &'static Re {
    static R: OnceLock<Re> = OnceLock::new();
    R.get_or_init(|| Re {
        seg_param: Regex::new(r"^(<[^>]*>|\{[^}]*\}|:[A-Za-z0-9_]+|\[\.{0,3}[^\]]*\]|\*{1,2}|\$\{[^}]*\})$").unwrap(),
        seg_interp: Regex::new(r"\$\{|\{[^}]*\}").unwrap(),
        test_file: Regex::new(r"(^|/)(tests?|__tests__|spec|specs|e2e|fixtures?)/|\.(test|spec)\.[a-z]+$|(^|/)test_[^/]*\.py$|_test\.(py|go)$|(^|/)conftest\.py$").unwrap(),
        dotnet_test: Regex::new(r"(^|/)[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)*\.[A-Za-z0-9_]*Tests?/(?:[^/]+/)*[^/]+\.cs$").unwrap(),
        manifest: Regex::new(r"(?:^|/)(?:package\.json|deno\.jsonc?|pubspec\.yaml|pyproject\.toml|setup\.py|go\.mod|Cargo\.toml|composer\.json|Gemfile|pom\.xml|build\.gradle(?:\.kts)?|[^/]+\.csproj)$").unwrap(),
        pages: Regex::new(r"(?i)(?:^|/)pages/(.+)\.(?:tsx|jsx|ts|js|vue|svelte)$").unwrap(),
        page_ext: Regex::new(r"\.(tsx|jsx|vue|svelte)$").unwrap(),
        laravel_param: Regex::new(r"\{([A-Za-z0-9_]+)(\?)?\}").unwrap(),
        php_doc_root: Regex::new(r"^((?:.*/)?(?:public|public_html|www|htdocs))/").unwrap(),
        php_ext: Regex::new(r"(?i)\.php$").unwrap(),
        blade: Regex::new(r"(?i)\.blade\.php$").unwrap(),
        index_php: Regex::new(r"(?i)(^|/)index\.php$").unwrap(),
        cs_authorize: Regex::new(r"\bAuthorize(?:Attribute)?\b(\s*\([^)]{0,300}\))?").unwrap(),
        cs_anonymous: Regex::new(r"\bAllowAnonymous(?:Attribute)?\b").unwrap(),
        area_brace: Regex::new(r"\{area\b").unwrap(),
        conv_controller: Regex::new(r"\{controller(?:=[^}]*)?\}").unwrap(),
        conv_action: Regex::new(r"\{action(?:=[^}]*)?\}").unwrap(),
        conv_area: Regex::new(r"\{area(?::exists)?(?:=[^}]*)?\}").unwrap(),
        cs_tokens: Regex::new(r"(?i)\[(controller|action|area)\]").unwrap(),
        slashes: Regex::new(r"/{2,}").unwrap(),
        autoload: Regex::new(r"(^|/)vendor/autoload\.php$").unwrap(),
        bootstrap_or_providers: Regex::new(r"(^|/)bootstrap/app\.php$|(^|/)Providers/").unwrap(),
    })
}

/// A route path's segments, with parameters and interpolations as `*`.
pub fn route_segments(p: &str) -> Vec<String> {
    p.split('/')
        .filter(|s| !s.is_empty())
        .map(|s| if re().seg_param.is_match(s) || re().seg_interp.is_match(s) { "*".to_string() } else { s.to_string() })
        .collect()
}

pub fn is_test_file(p: &str) -> bool {
    re().test_file.is_match(p) || re().dotnet_test.is_match(p)
}

/// `'/' + parts without their outer slashes, joined`
pub fn join_path(parts: &[&str]) -> String {
    let inner: Vec<&str> = parts.iter().map(|p| p.trim_matches('/')).filter(|p| !p.is_empty()).collect();
    format!("/{}", inner.join("/"))
}

// ---------------------------------------------------------------- C# helpers (from extract.mjs)

#[derive(Debug, Clone, Default)]
struct Access {
    guard: Option<String>,
    anonymous: bool,
}
impl Access {
    fn has(&self) -> bool {
        self.guard.is_some() || self.anonymous
    }
    fn from_value(v: Option<&Value>) -> Access {
        let Some(v) = v else { return Access::default() };
        Access {
            guard: v.get("guard").and_then(|g| g.as_str()).filter(|s| !s.is_empty()).map(String::from),
            anonymous: v.get("anonymous").map(crate::util::truthy).unwrap_or(false),
        }
    }
    fn json(&self) -> serde_json::Map<String, Value> {
        let mut m = serde_json::Map::new();
        if self.anonymous {
            m.insert("anonymous".into(), Value::Bool(true));
        } else {
            m.insert("guard".into(), self.guard.clone().map(Value::String).unwrap_or(Value::Null));
        }
        m
    }
}

fn cs_access(attrs: &str) -> Access {
    if re().cs_anonymous.is_match(attrs) {
        return Access { anonymous: true, guard: None };
    }
    if let Some(m) = re().cs_authorize.captures(attrs) {
        let args = m.get(1).map(|a| a.as_str().split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
        return Access { guard: Some(format!("[Authorize{}]", args.trim())), anonymous: false };
    }
    Access::default()
}

/// `[Feature("x"), HttpGet]` → Feature, HttpGet (the first 50)
pub fn cs_attr_names(attrs: &str) -> Vec<String> {
    let b = attrs.as_bytes();
    let w = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    // a match starts at the beginning or just after a comma
    let starts = std::iter::once(0).chain(b.iter().enumerate().filter(|(_, &c)| c == b',').map(|(i, _)| i + 1));
    let mut out = Vec::new();
    for mut j in starts {
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        let ws = j;
        while j < b.len() && w(b[j]) {
            j += 1;
        }
        if j == ws {
            continue;
        }
        let mut k = j;
        while k < b.len() && b[k].is_ascii_whitespace() {
            k += 1;
        }
        if k == b.len() || b[k] == b'(' || b[k] == b',' {
            let name = &attrs[ws..j];
            out.push(name.strip_suffix("Attribute").unwrap_or(name).to_string());
            if out.len() == 50 {
                break;
            }
        }
    }
    out
}

/// Fill in [controller], [action] and [area], and put an action's template under its controller's.
pub fn cs_route_path(prefix: &str, template: &str, tokens: &HashMap<&str, Option<String>>) -> Option<String> {
    let raw = if template.starts_with('/') || template.starts_with("~/") {
        template.strip_prefix('~').unwrap_or(template).to_string()
    } else {
        [prefix, template].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("/")
    };
    if raw.is_empty() {
        return None;
    }
    let path = re().cs_tokens.replace_all(&raw, |c: &regex::Captures| {
        tokens.get(c[1].to_lowercase().as_str()).cloned().flatten().unwrap_or_else(|| c[0].to_string())
    });
    let trimmed = path.trim_matches('/');
    Some(format!("/{}", re().slashes.replace_all(trimmed, "/")))
}

// ---------------------------------------------------------------- exports and mounts

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Router,
    Function,
    Other,
    Unknown,
}

struct Export {
    file: String,
    v: String,
    kind: Kind,
}

fn export_of(by_path: &HashMap<&str, &SFile>, file: &str, name: Option<&str>, depth: u32) -> Export {
    let unknown = || Export { file: file.to_string(), v: "*".into(), kind: Kind::Unknown };
    let Some(t) = by_path.get(file) else { return unknown() };
    let Some(name) = name.filter(|n| *n != "*") else { return unknown() };
    if depth > 8 {
        return unknown();
    }
    let sym = t.facts.symbols.iter().find(|s| if name == "default" { s.default } else { s.name == name && !s.default });
    if let Some(sym) = sym {
        let local = if sym.default { sym.name.as_str() } else { name };
        if sym.kind == "function" || sym.kind == "class" {
            return Export { file: file.into(), v: "*".into(), kind: Kind::Function };
        }
        if t.facts.router_vars.iter().any(|v| v == local) {
            return Export { file: file.into(), v: local.into(), kind: Kind::Router };
        }
        return Export { file: file.into(), v: "*".into(), kind: Kind::Other };
    }
    let passed: Vec<&Imp> = t.facts.imports.iter().filter(|i| i.reexport && !i.files.is_empty()).collect();
    for imp in &passed {
        if let Some(orig) = imp.exported.as_ref().and_then(|e| e.get(name)) {
            return export_of(by_path, &imp.files[0], Some(orig), depth + 1);
        }
    }
    if name != "default" {
        for imp in passed.iter().filter(|i| i.exported.is_none()) {
            let r = export_of(by_path, &imp.files[0], Some(name), depth + 1);
            if r.kind != Kind::Unknown {
                return r;
            }
        }
    }
    unknown()
}

fn js_mount_target(f: &SFile, mount: &Mount, imports: &[&Imp], by_path: &HashMap<&str, &SFile>) -> Option<(String, String)> {
    let bound = |local: &str| imports.iter().copied().find(|i| i.locals.as_ref().map(|l| l.contains_key(local)).unwrap_or(false));
    let exported = |imp: &Imp, local: &str, rest: &[&str]| {
        let l = imp.locals.as_ref().and_then(|l| l.get(local)).map(String::as_str);
        let name = if l == Some("*") { rest.first().copied() } else { l };
        export_of(by_path, &imp.files[0], name, 0)
    };
    let var = mount.var.as_deref()?;
    let parts: Vec<&str> = var.split('.').collect();
    let (head, rest) = (parts[0], &parts[1..]);
    let imp = bound(head);
    if let (Some(imp), false) = (imp, mount.call) {
        let t = exported(imp, head, rest);
        return if mount.on.is_some() && t.kind == Kind::Function { None } else { Some((t.file, t.v)) };
    }
    if imp.is_none() && !mount.call && rest.is_empty() && f.facts.router_vars.iter().any(|v| v == head) {
        return Some((f.path.clone(), head.to_string()));
    }
    let via = if mount.call { Some(var) } else { mount.via.as_deref() };
    if let Some(via) = via {
        let vp: Vec<&str> = via.split('.').collect();
        if let Some(fimp) = bound(vp[0]) {
            return Some((exported(fimp, vp[0], &vp[1..]).file, "*".into()));
        }
    }
    None
}

fn mount_target(f: &SFile, mount: &Mount, by_path: &HashMap<&str, &SFile>) -> Option<(String, String)> {
    let imports: Vec<&Imp> = f.facts.imports.iter().filter(|i| !i.files.is_empty()).collect();
    if let Some(spec) = &mount.spec {
        let imp = imports.iter().find(|i| &i.spec == spec)?;
        let v = if f.lang() != "python" {
            let t = export_of(by_path, &imp.files[0], Some("default"), 0);
            if t.kind == Kind::Router {
                t.v
            } else {
                "*".into()
            }
        } else {
            "*".into()
        };
        return Some((imp.files[0].clone(), v));
    }
    let var = mount.var.as_deref()?;
    if f.lang() != "python" {
        return js_mount_target(f, mount, &imports, by_path);
    }
    let mut sp = var.split('.');
    let head = sp.next().unwrap_or("");
    let attr = sp.next();
    let index_of = |imp: &Imp, n: &str| imp.names.iter().position(|x| x == n);
    let bound = imports.iter().find(|imp| {
        if imp.from {
            imp.aliases.contains_key(head) || (imp.names.iter().any(|n| n == head) && !imp.aliases.values().any(|v| v == head))
        } else {
            imp.alias.as_deref().filter(|a| !a.is_empty()).unwrap_or_else(|| imp.spec.split('.').next().unwrap_or("")) == head
        }
    });
    if let Some(b) = bound {
        if attr.is_some() || b.from {
            let orig = b.aliases.get(head).map(String::as_str).filter(|s| !s.is_empty()).unwrap_or(head);
            let file = if b.from && b.files.len() > 1 { index_of(b, orig).and_then(|i| b.files.get(i)) } else { None };
            let file = file.unwrap_or(&b.files[0]).clone();
            return Some((file, attr.unwrap_or(orig).to_string()));
        }
    }
    for imp in &imports {
        if let Some(attr) = attr {
            if imp.alias.as_deref() == Some(head) || imp.spec.rsplit('.').next() == Some(head) || imp.names.iter().any(|n| n == head) {
                let file = index_of(imp, head).and_then(|i| imp.files.get(i)).unwrap_or(&imp.files[0]).clone();
                return Some((file, attr.to_string()));
            }
        } else {
            let orig = imp.aliases.get(head).map(String::as_str).filter(|s| !s.is_empty()).unwrap_or(head);
            if imp.names.iter().any(|n| n == orig) {
                let file = if imp.files.len() == 1 { &imp.files[0] } else { index_of(imp, orig).and_then(|i| imp.files.get(i)).unwrap_or(&imp.files[0]) };
                return Some((file.clone(), orig.to_string()));
            }
        }
    }
    Some((f.path.clone(), head.to_string()))
}

#[derive(Clone, Debug)]
struct MountRec {
    from: String,
    on: Option<String>,
    v: String,
    prefix: String,
    line: u32,
    mw: Vec<String>,
    as_name: String,
}

struct Scoped {
    file: String,
    on: String,
    prefix: String,
    line: u32,
    mw: Vec<String>,
}

struct Scope {
    s: Scoped,
    keys: HashSet<String>,
    under: Vec<Vec<String>>,
}

const MAX_PREFIXES: usize = 50;

struct Mounts<'a> {
    mounts_to: OrderedMap<String, Vec<MountRec>>,
    nested: HashSet<String>,
    prefix_memo: RefCell<HashMap<String, Vec<String>>>,
    mw_memo: RefCell<HashMap<String, Vec<String>>>,
    _p: std::marker::PhantomData<&'a ()>,
}

fn key_of(file: &str, v: Option<&str>) -> String {
    format!("{file}|{}", v.unwrap_or(""))
}

impl<'a> Mounts<'a> {
    fn mounts_of(&self, file: &str, v: Option<&str>) -> Vec<&MountRec> {
        let Some(ms) = self.mounts_to.get(&file.to_string()) else { return vec![] };
        ms.iter()
            .filter(|m| match v {
                None => true,
                Some(v) => m.v == v || (m.v == "*" && !self.nested.contains(&format!("{file}|{v}"))),
            })
            .collect()
    }

    fn parent_of(m: &MountRec, file: &str) -> Option<(String, Option<String>)> {
        if m.from == file {
            m.on.as_ref().map(|on| (file.to_string(), Some(on.clone())))
        } else {
            Some((m.from.clone(), m.on.clone()))
        }
    }

    fn outer_prefixes(&self, file: &str, v: Option<&str>, seen: &HashSet<String>) -> Vec<String> {
        let key = key_of(file, v);
        if let Some(m) = self.prefix_memo.borrow().get(&key) {
            return m.clone();
        }
        let ms = self.mounts_of(file, v);
        if ms.is_empty() || seen.contains(&key) {
            return vec![String::new()];
        }
        let mut next = seen.clone();
        next.insert(key.clone());
        let mut out: Vec<String> = Vec::new();
        for m in ms {
            let ups = match Self::parent_of(m, file) {
                Some((f, on)) => self.outer_prefixes(&f, on.as_deref(), &next),
                None => vec![String::new()],
            };
            for p in ups {
                if out.len() < MAX_PREFIXES {
                    let j = join_path(&[&p, &m.prefix]);
                    if !out.contains(&j) {
                        out.push(j);
                    }
                }
            }
        }
        self.prefix_memo.borrow_mut().insert(key, out.clone());
        out
    }

    fn mount_mw(&self, file: &str, v: Option<&str>, seen: &HashSet<String>) -> Vec<String> {
        let key = key_of(file, v);
        if let Some(m) = self.mw_memo.borrow().get(&key) {
            return m.clone();
        }
        let ms = self.mounts_of(file, v);
        if ms.is_empty() || seen.contains(&key) {
            return vec![];
        }
        let mut next = seen.clone();
        next.insert(key.clone());
        let each: Vec<Vec<String>> = ms
            .iter()
            .map(|m| {
                let mut l = m.mw.clone();
                if let Some((f, on)) = Self::parent_of(m, file) {
                    l.extend(self.mount_mw(&f, on.as_deref(), &next));
                }
                l
            })
            .collect();
        let mut acc = each[0].clone();
        for b in &each[1..] {
            acc.retain(|x| b.contains(x));
        }
        self.mw_memo.borrow_mut().insert(key, acc.clone());
        acc
    }

    fn outer_names(&self, file: &str, seen: &HashSet<String>) -> String {
        let m = self.mounts_to.get(&file.to_string()).and_then(|l| l.first());
        match m {
            None => String::new(),
            Some(m) if seen.contains(file) || m.from == file => m.as_name.clone(),
            Some(m) => {
                let mut next = seen.clone();
                next.insert(file.to_string());
                self.outer_names(&m.from, &next) + &m.as_name
            }
        }
    }
}

/// Every route in the codebase, with the prefixes of the routers they're mounted under.
pub fn resolve_routes(files: &[SFile]) -> Vec<ORoute> {
    let by_path: HashMap<&str, &SFile> = files.iter().map(|f| (f.path.as_str(), f)).collect();
    let serves_or_mounts = |p: &str| {
        by_path.get(p).map(|t| !t.facts.routes.is_empty() || t.facts.mounts.iter().any(|m| m.var.is_some() || m.spec.is_some())).unwrap_or(false)
    };
    let mut mounts_to: OrderedMap<String, Vec<MountRec>> = OrderedMap::default();
    let mut scoped: Vec<Scoped> = Vec::new();
    for f in files {
        if is_test_file(&f.path) {
            continue;
        }
        for mount in &f.facts.mounts {
            let t = mount_target(f, mount, &by_path);
            if let Some(on) = &mount.on {
                let is_mw = match &t {
                    None => true,
                    Some((tf, _)) => *tf != f.path && !serves_or_mounts(tf),
                };
                if is_mw {
                    let mut mw = mount.mw.clone();
                    if let Some(v) = &mount.var {
                        mw.push(v.rsplit('.').next().unwrap_or("").to_string());
                    }
                    if !mw.is_empty() && scoped.len() < 1000 {
                        scoped.push(Scoped { file: f.path.clone(), on: on.clone(), prefix: mount.prefix.clone().unwrap_or_default(), line: mount.line, mw });
                    }
                    continue;
                }
            }
            let Some((tf, v)) = t else { continue };
            mounts_to.entry_or(tf, Vec::new).push(MountRec {
                from: f.path.clone(),
                on: mount.on.clone(),
                v,
                prefix: mount.prefix.clone().unwrap_or_default(),
                line: mount.line,
                mw: mount.mw.clone(),
                as_name: mount.as_name.clone().unwrap_or_default(),
            });
        }
    }
    let mut nested = HashSet::new();
    for (to, ms) in mounts_to.iter() {
        for m in ms {
            if m.from == *to && m.v != "*" {
                nested.insert(format!("{to}|{}", m.v));
            }
        }
    }
    let mo = Mounts { mounts_to, nested, prefix_memo: RefCell::default(), mw_memo: RefCell::default(), _p: Default::default() };
    let none = HashSet::new();

    // PHP controllers by class name, and their methods by name
    let mut class_file: HashMap<String, &SFile> = HashMap::new();
    for f in files.iter().filter(|f| f.lang() == "php") {
        for c in &f.facts.classes {
            class_file.entry(c.to_lowercase()).or_insert(f);
        }
    }
    let method_in = |ctrl: &SFile, func: &str| {
        ctrl.facts.methods.iter().find(|m| m.name == func).or_else(|| ctrl.facts.methods.iter().find(|m| m.name.to_lowercase() == func.to_lowercase())).cloned()
    };

    // scoped middleware
    let mut mounts_from: HashMap<String, Vec<(String, String, Option<String>, u32)>> = HashMap::new();
    for (to, ms) in mo.mounts_to.iter() {
        for m in ms {
            mounts_from.entry(m.from.clone()).or_default().push((to.clone(), m.v.clone(), m.on.clone(), m.line));
        }
    }
    let below = |s: &Scoped| {
        let mut keys = HashSet::new();
        let mut queue: Vec<(String, String)> = Vec::new();
        let add = |keys: &mut HashSet<String>, queue: &mut Vec<(String, String)>, file: &str, v: &str| {
            let k = format!("{file}|{v}");
            if !keys.contains(&k) && keys.len() < 5000 {
                keys.insert(k);
                queue.push((file.to_string(), v.to_string()));
            }
        };
        for (to, v, on, line) in mounts_from.get(&s.file).into_iter().flatten() {
            if on.as_deref() == Some(s.on.as_str()) && *line > s.line {
                add(&mut keys, &mut queue, to, v);
            }
        }
        while let Some((file, v)) = queue.pop() {
            for (to, mv, on, _) in mounts_from.get(&file).into_iter().flatten() {
                if v == "*" || on.is_none() || on.as_deref() == Some(v.as_str()) {
                    add(&mut keys, &mut queue, to, mv);
                }
            }
        }
        keys
    };
    let scopes: Vec<Scope> = scoped
        .into_iter()
        .map(|s| {
            let keys = below(&s);
            let under = mo.outer_prefixes(&s.file, Some(&s.on), &none).iter().map(|p| route_segments(&join_path(&[p, &s.prefix]))).collect();
            Scope { s, keys, under }
        })
        .collect();
    let under_path = |segs: &[String], path: &str| {
        let p = route_segments(path);
        segs.len() <= p.len() && segs.iter().enumerate().all(|(i, x)| *x == p[i] || x == "*" || p[i] == "*")
    };
    let scoped_mw = |f: &SFile, var: Option<&str>, line: u32, path: &str| -> Vec<String> {
        let kv = format!("{}|{}", f.path, var.unwrap_or("\0null"));
        let ka = format!("{}|*", f.path);
        scopes
            .iter()
            .filter(|s| {
                ((s.s.file == f.path && Some(s.s.on.as_str()) == var && s.s.line < line) || s.keys.contains(&kv) || s.keys.contains(&ka))
                    && s.under.iter().any(|u| under_path(u, path))
            })
            .flat_map(|s| s.s.mw.clone())
            .collect()
    };

    // Firebase: functions renamed where the entry file re-exports them
    let mut exported_as: HashMap<String, Vec<String>> = HashMap::new();
    for f in files {
        for imp in &f.facts.imports {
            let (Some(ex), false) = (&imp.exported, imp.files.is_empty()) else { continue };
            for (as_name, orig) in ex {
                if as_name != orig {
                    exported_as.entry(format!("{}|{orig}", imp.files[0])).or_default().push(as_name.clone());
                }
            }
        }
    }
    let wraps_app = |file: &str, prefix: &str| {
        mo.mounts_to.iter().any(|(to, ms)| {
            ms.iter().any(|m| m.from == file && m.prefix == prefix)
                && by_path.get(to.as_str()).map(|t| t.facts.routes.iter().any(|r| r.framework.as_deref() != Some("firebase"))).unwrap_or(false)
        })
    };

    // ASP.NET Core project mappers: where each is called
    let mut mappers: HashMap<String, Vec<&crate::facts::MapperCall>> = HashMap::new();
    for f in files {
        for c in &f.facts.mapper_calls {
            if is_test_file(&f.path) {
                continue;
            }
            mappers.entry(format!("{}|{}", f.repo.as_deref().unwrap_or(""), c.name)).or_default().push(c);
        }
    }

    let mut routes: Vec<ORoute> = Vec::new();
    for f in files {
        if f.facts.routes.is_empty() || is_test_file(&f.path) {
            continue;
        }
        for r in &f.facts.routes {
            match r.framework.as_deref() {
                Some("firebase") => {
                    if r.method == "ANY" && wraps_app(&f.path, &r.path) {
                        continue;
                    }
                    let handler = r.handler.clone().unwrap_or_else(|| "undefined".into());
                    let names = exported_as.get(&format!("{}|{handler}", f.path)).cloned().unwrap_or_else(|| vec![handler.clone()]);
                    for name in names {
                        routes.push(ORoute {
                            file: f.path.clone(),
                            method: r.method.clone(),
                            path: format!("/{name}"),
                            line: r.line,
                            handler: Some(name),
                            framework: Some("firebase".into()),
                            doc: r.doc.clone(),
                            ..Default::default()
                        });
                    }
                }
                Some("laravel") => {
                    let ctrl = r.action.as_ref().and_then(|a| class_file.get(&a.cls.to_lowercase())).copied();
                    let func = r.action.as_ref().map(|a| a.func.clone());
                    let meth = ctrl.and_then(|c| method_in(c, func.as_deref().unwrap_or("")));
                    let mw = mo.mount_mw(&f.path, None, &none);
                    let names = if r.route_name.is_some() { mo.outer_names(&f.path, &none) } else { String::new() };
                    for mp in mo.outer_prefixes(&f.path, None, &none) {
                        let line = match ctrl {
                            Some(c) => meth
                                .as_ref()
                                .map(|m| m.line)
                                .filter(|l| *l > 0)
                                .or_else(|| c.facts.symbols.iter().find(|s| s.kind == "class").map(|s| s.line).filter(|l| *l > 0))
                                .unwrap_or(1),
                            None => r.line,
                        };
                        routes.push(ORoute {
                            file: ctrl.map(|c| c.path.clone()).unwrap_or_else(|| f.path.clone()),
                            method: r.method.clone(),
                            path: join_path(&[&mp, &r.path]),
                            line,
                            handler: if ctrl.is_some() { func.clone() } else { None },
                            def_file: ctrl.map(|_| f.path.clone()),
                            def_line: ctrl.map(|_| r.line),
                            doc: meth.as_ref().and_then(|m| m.doc.clone()),
                            framework: Some("laravel".into()),
                            route_name: r.route_name.as_ref().map(|n| format!("{names}{n}")),
                            action: r.action.clone(),
                            mw: r.mw.clone(),
                            mount_mw: mw.clone(),
                            page: r.page.clone(),
                            quiet: r.quiet,
                            ..Default::default()
                        });
                    }
                }
                _ => {
                    let def_prefix = r.router.as_ref().and_then(|v| f.facts.routers.get(v)).cloned().unwrap_or_default();
                    if let Some(calls) = r.mapper.as_ref().and_then(|m| mappers.get(&format!("{}|{m}", f.repo.as_deref().unwrap_or("")))) {
                        for c in calls {
                            let own = Access::from_value(r.auth.as_ref());
                            let call_access = Access::from_value(c.access.as_ref());
                            let access = (!own.has() && call_access.has()).then(|| {
                                let mut m = call_access.json();
                                m.insert("mounted".into(), Value::Bool(true));
                                Value::Object(m)
                            });
                            routes.push(ORoute {
                                file: f.path.clone(),
                                method: r.method.clone(),
                                path: join_path(&[&c.prefix, &def_prefix, &r.path]),
                                line: r.line,
                                handler: r.handler.clone(),
                                doc: r.doc.clone(),
                                case_insensitive: true,
                                access,
                                ..Default::default()
                            });
                        }
                        continue;
                    }
                    let var = r.router.as_deref();
                    let from_mounts = mo.mount_mw(&f.path, var, &none);
                    for mp in mo.outer_prefixes(&f.path, var, &none) {
                        let path = join_path(&[&mp, &def_prefix, &r.path]);
                        let mw = if scopes.is_empty() {
                            from_mounts.clone()
                        } else {
                            let mut all = from_mounts.clone();
                            for x in scoped_mw(f, var, r.line, &path) {
                                if !all.contains(&x) {
                                    all.push(x);
                                }
                            }
                            all
                        };
                        routes.push(ORoute {
                            file: f.path.clone(),
                            method: r.method.clone(),
                            path,
                            line: r.line,
                            handler: r.handler.clone(),
                            doc: r.doc.clone(),
                            mount_mw: mw,
                            case_insensitive: r.case_insensitive,
                            ..Default::default()
                        });
                    }
                }
            }
        }
    }
    routes.extend(conventional_routes(files));
    routes.extend(inherited_routes(files));
    let mut seen = HashSet::new();
    routes.retain(|r| seen.insert(format!("{}|{}|{}", r.file, r.method, r.path)));
    routes
}

/// Actions declared on a base controller with no [Route] of their own, served by each subclass.
fn inherited_routes(files: &[SFile]) -> Vec<ORoute> {
    let mut bases: OrderedMap<String, (Vec<&crate::facts::BaseAction>, String)> = OrderedMap::default();
    for f in files {
        for a in &f.facts.base_actions {
            let k = format!("{}|{}", f.repo.as_deref().unwrap_or(""), a.base);
            let attrs = f.facts.cs_types.iter().find(|t| t.name == a.base).map(|t| t.attrs.clone()).unwrap_or_default();
            bases.entry_or(k, || (Vec::new(), attrs)).0.push(a);
        }
    }
    let mut out = Vec::new();
    if bases.is_empty() {
        return out;
    }
    for f in files {
        if is_test_file(&f.path) {
            continue;
        }
        for t in &f.facts.cs_types {
            if t.is_abstract {
                continue;
            }
            for b in &t.bases {
                let Some((actions, base_attrs)) = bases.get(&format!("{}|{b}", f.repo.as_deref().unwrap_or(""))) else { continue };
                for a in actions {
                    out.extend(inherited_action(f, t, a, base_attrs));
                    if out.len() >= 20000 {
                        return out;
                    }
                }
            }
        }
    }
    out
}

fn inherited_action(f: &SFile, t: &crate::facts::CsType, a: &crate::facts::BaseAction, base_attrs: &str) -> Vec<ORoute> {
    let mut tokens: HashMap<&str, Option<String>> = HashMap::new();
    tokens.insert("controller", Some(t.name.strip_suffix("Controller").unwrap_or(&t.name).to_string()));
    tokens.insert("action", Some(a.action.clone()));
    tokens.insert("area", t.area.clone());
    let own = auth_access(&a.auth);
    let sub = cs_access(&t.attrs);
    let base = cs_access(base_attrs);
    let winner = [own, sub, base].into_iter().find(|x| x.has());
    let mut decos = a.auth.decos.clone();
    decos.extend(cs_attr_names(&t.attrs));
    decos.extend(t.bases.iter().cloned());
    decos.extend(cs_attr_names(base_attrs));
    let mut access = winner.map(|w| w.json()).unwrap_or_default();
    access.insert("decos".into(), json!(decos));
    access.insert("inherited".into(), Value::Bool(true));
    let prefixes: Vec<String> = if t.prefixes.is_empty() { vec![String::new()] } else { t.prefixes.clone() };
    prefixes
        .iter()
        .filter_map(|p| cs_route_path(p, &a.template, &tokens))
        .map(|path| ORoute {
            file: f.path.clone(),
            method: a.method.clone(),
            path,
            line: t.line,
            handler: a.handler.clone(),
            case_insensitive: true,
            access: Some(Value::Object(access.clone())),
            ..Default::default()
        })
        .collect()
}

fn auth_access(a: &CsAuth) -> Access {
    Access { guard: a.guard.clone().filter(|g| !g.is_empty()), anonymous: a.anonymous }
}

/// ASP.NET Core controllers reached through a MapControllerRoute pattern set up elsewhere in the repo.
fn conventional_routes(files: &[SFile]) -> Vec<ORoute> {
    let mut patterns: HashMap<String, Vec<String>> = HashMap::new();
    for f in files {
        for p in &f.facts.controller_conventions {
            if is_test_file(&f.path) {
                continue;
            }
            patterns.entry(f.repo.clone().unwrap_or_default()).or_default().push(p.clone());
        }
    }
    let mut out = Vec::new();
    for f in files {
        let Some(ps) = patterns.get(&f.repo.clone().unwrap_or_default()) else { continue };
        if f.facts.conventional_actions.is_empty() || is_test_file(&f.path) {
            continue;
        }
        for a in &f.facts.conventional_actions {
            let has_area = a.area.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
            let Some(pattern) = ps.iter().find(|p| re().area_brace.is_match(p) == has_area) else { continue };
            let segs: Vec<String> = pattern
                .split('/')
                .map(|seg| {
                    let s = re().conv_controller.replace(seg, NoExpand(&a.controller)).to_string();
                    let s = re().conv_action.replace(&s, NoExpand(&a.action)).to_string();
                    re().conv_area.replace(&s, NoExpand(a.area.as_deref().unwrap_or(""))).to_string()
                })
                .collect();
            let path = join_path(&segs.iter().map(String::as_str).collect::<Vec<_>>());
            for m in &a.methods {
                out.push(ORoute {
                    file: f.path.clone(),
                    method: m.clone(),
                    path: path.clone(),
                    line: a.line,
                    handler: a.handler.clone(),
                    case_insensitive: true,
                    ..Default::default()
                });
            }
        }
    }
    out
}

// ---------------------------------------------------------------- matching requests to routes

#[derive(Clone, Debug)]
struct Hit<'r> {
    r: &'r ORoute,
    s: f64,
    literal: usize,
    prefix: String,
    weak: bool,
}

fn score(c: &[String], r: &[String]) -> Option<(f64, usize, String, bool)> {
    let n = c.len().min(r.len());
    if n == 0 {
        return None;
    }
    let (mut literal, mut wild, mut loose) = (0usize, 0usize, 0usize);
    for i in 1..=n {
        let a = &c[c.len() - i];
        let b = &r[r.len() - i];
        if a == b && a != "*" {
            literal += 1;
        } else if b == "*" {
            wild += 1;
        } else if a == "*" {
            loose += 1;
        } else {
            return None;
        }
    }
    wild += loose;
    let extra = c.len().max(r.len()) - n;
    if literal == 0 {
        return None;
    }
    let weak = (literal == 1 && wild == 0 && extra > 2) || (literal == 1 && wild > 0 && extra > 0);
    let prefix = if r.len() > c.len() { r[..r.len() - n].join("/") } else { String::new() };
    let s = (literal * 3) as f64 + wild as f64 - loose as f64 * 0.8 - extra as f64 * 0.5 + if extra == 0 { 1.0 } else { 0.0 } - if weak { 100.0 } else { 0.0 };
    Some((s, literal, prefix, weak))
}

/// The client a file belongs to, for sharing what its other files taught about the base URL.
fn client_scope(files: &[SFile]) -> impl Fn(&SFile) -> String + '_ {
    let roots: HashSet<String> = files.iter().filter(|f| re().manifest.is_match(&f.path)).map(|f| dir_of(&f.path).to_string()).collect();
    let memo: RefCell<HashMap<String, String>> = RefCell::default();
    move |f: &SFile| {
        let repo = match f.repo.as_deref() {
            None | Some(".") => "",
            Some(r) => r,
        };
        let key = format!("{repo}|{}", dir_of(&f.path));
        if let Some(v) = memo.borrow().get(&key) {
            return v.clone();
        }
        let mut d = dir_of(&f.path);
        while !d.is_empty() && d != repo && !roots.contains(d) {
            d = dir_of(d);
        }
        let v = format!("\0client:{}", if roots.contains(d) { d } else { repo });
        memo.borrow_mut().insert(key, v.clone());
        v
    }
}

/// Match request literals against the resolved routes. Ties are broken by the caller's learned base prefix.
pub fn match_calls(files: &[SFile], routes: &[ORoute]) -> Vec<HttpLink> {
    let rs: Vec<(&ORoute, Vec<String>)> =
        routes.iter().map(|r| (r, route_segments(&if r.case_insensitive { r.path.to_lowercase() } else { r.path.clone() }))).collect();
    let mut learned: HashMap<String, OrderedMap<String, u64>> = HashMap::new();
    let scope = client_scope(files);
    let mut pending: Vec<(&SFile, &wallplan_core::model::Call, Vec<Hit>, Vec<Hit>)> = Vec::new();
    for f in files {
        for call in &f.facts.calls {
            let cs = route_segments(&call.path);
            let cs_lower = route_segments(&call.path.to_lowercase());
            let mut best = f64::NEG_INFINITY;
            let mut hits: Vec<Hit> = Vec::new();
            let mut all: Vec<Hit> = Vec::new();
            for (r, segs) in &rs {
                if r.file == f.path {
                    continue;
                }
                if (call.method == "CALL") != (r.method == "CALL") {
                    continue;
                }
                if !call.method.is_empty() && r.method != "ANY" && r.method != call.method {
                    continue;
                }
                let Some((s, literal, prefix, weak)) = score(if r.case_insensitive { &cs_lower } else { &cs }, segs) else { continue };
                let h = Hit { r, s, literal, prefix, weak };
                all.push(h.clone());
                if s > best {
                    best = s;
                    hits = vec![h];
                } else if s == best {
                    hits.push(h);
                }
            }
            if hits.is_empty() {
                continue;
            }
            let alts: Vec<Hit> = if hits[0].weak { vec![] } else { all.into_iter().filter(|h| h.literal == hits[0].literal).collect() };
            let one_file = hits.iter().map(|h| &h.r.file).collect::<HashSet<_>>().len() == 1;
            let one_prefix = alts.iter().map(|h| &h.prefix).collect::<HashSet<_>>().len() == 1;
            if !hits[0].weak && one_file && one_prefix {
                for k in [f.path.clone(), dir_of(&f.path).to_string(), scope(f)] {
                    *learned.entry(k).or_default().entry_or(hits[0].prefix.clone(), || 0) += 1;
                }
            }
            pending.push((f, call, hits, alts));
        }
    }
    let top = |key: &str| -> Option<String> {
        let m = learned.get(key)?;
        let mut best: Option<(&String, u64)> = None;
        for (k, v) in m.iter() {
            if best.map(|(_, b)| *v > b).unwrap_or(true) {
                best = Some((k, *v));
            }
        }
        best.map(|(k, _)| k.clone())
    };
    let mut out = Vec::new();
    for (f, call, hits, alts) in pending {
        let mut keep = hits.clone();
        let own = top(&f.path);
        let pref = own.clone().or_else(|| top(dir_of(&f.path)));
        let base = pref.clone().or_else(|| top(&scope(f)));
        if let (Some(base), false) = (&base, hits[0].weak) {
            fn under_base<'r>(list: &[Hit<'r>], base: &str, own: &Option<String>) -> Vec<Hit<'r>> {
                list.iter().filter(|h| h.prefix == base && (!h.weak || own.as_deref() == Some(base))).cloned().collect()
            }
            let mut via_base = under_base(&keep, base, &own);
            if via_base.is_empty() {
                let more = under_base(&alts, base, &own);
                let s = more.iter().map(|h| h.s).fold(f64::NEG_INFINITY, f64::max);
                via_base = more.into_iter().filter(|h| h.s == s).collect();
            }
            if !via_base.is_empty() {
                keep = via_base;
            }
        }
        if hits[0].weak {
            keep = match &own {
                None => vec![],
                Some(o) => hits.iter().filter(|h| h.prefix == *o).cloned().collect(),
            };
            if keep.is_empty() {
                continue;
            }
        }
        if call.method.is_empty()
            && keep.iter().any(|h| h.r.method == "GET")
            && keep.iter().map(|h| &h.r.method).collect::<HashSet<_>>().len() > 1
        {
            keep.retain(|h| h.r.method == "GET" || h.r.method == "ANY");
        }
        if keep.iter().map(|h| &h.r.file).collect::<HashSet<_>>().len() > 1 {
            let narrowed: Vec<Hit> = match &pref {
                None => vec![],
                Some(p) => keep.iter().filter(|h| h.prefix == *p).cloned().collect(),
            };
            if !narrowed.is_empty() {
                keep = narrowed;
            }
        }
        if keep.iter().map(|h| &h.r.file).collect::<HashSet<_>>().len() > 3 {
            continue;
        }
        for h in keep {
            out.push(HttpLink {
                from: f.path.clone(),
                to: h.r.file.clone(),
                method: h.r.method.clone(),
                path: h.r.path.clone(),
                call: call.path.clone(),
                line: call.line,
                route_line: h.r.line,
            });
        }
    }
    dedupe_http(out)
}

fn dedupe_http(mut list: Vec<HttpLink>) -> Vec<HttpLink> {
    let mut seen = HashSet::new();
    list.retain(|e| seen.insert(format!("{}|{}|{}|{}", e.from, e.to, e.method, e.path)));
    list
}

// ---------------------------------------------------------------- Laravel: Wayfinder calls and Inertia pages

const WAYFINDER_HELPERS: &[&str] = &["url", "form", "get", "post", "put", "patch", "delete", "head", "options", "definition", "withQuery"];
const JS_RESERVED: &str = "break case catch class const continue debugger default delete do else export extends finally for function if import in instanceof new return super switch this throw try typeof var void while with yield let static enum await implements package protected interface private public";

fn unreserve(s: &str) -> String {
    if let Some(base) = s.strip_suffix("Method") {
        if !base.is_empty() && JS_RESERVED.split(' ').any(|w| w == base) {
            return base.to_string();
        }
    }
    s.to_string()
}
fn squash(s: &str) -> String {
    s.to_lowercase().replace(['-', '_'], "")
}

/// Identifier chains in JS source (`a.b?.c`), with where each starts: `(?<![\w$.])ident(\s*\??\.\s*ident)*`.
fn ident_chains(src: &str) -> Vec<(usize, String, Vec<String>)> {
    let b = src.as_bytes();
    let start = |c: u8| c.is_ascii_alphabetic() || c == b'_' || c == b'$';
    let part = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if !start(b[i]) || (i > 0 && (part(b[i - 1]) || b[i - 1] == b'.')) {
            i += 1;
            continue;
        }
        let s = i;
        while i < b.len() && part(b[i]) {
            i += 1;
        }
        let head = src[s..i].to_string();
        let mut chain = Vec::new();
        loop {
            let mut j = i;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < b.len() && b[j] == b'?' {
                j += 1;
            }
            if j >= b.len() || b[j] != b'.' {
                break;
            }
            j += 1;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j >= b.len() || !start(b[j]) {
                break;
            }
            let ps = j;
            while j < b.len() && part(b[j]) {
                j += 1;
            }
            chain.push(src[ps..j].to_string());
            i = j;
        }
        out.push((s, head, chain));
    }
    out
}

/// Laravel Wayfinder calls matched to endpoints: named routes by name, controller actions by method.
pub fn match_wayfinder(files: &[SFile], routes: &[ORoute], read: &dyn Fn(&str) -> String) -> Vec<HttpLink> {
    let mut by_name: HashMap<String, Vec<&ORoute>> = HashMap::new();
    let mut by_action: HashMap<String, Vec<&ORoute>> = HashMap::new();
    for r in routes {
        if let Some(n) = &r.route_name {
            by_name.entry(squash(n)).or_default().push(r);
        }
        if let Some(a) = r.action.as_ref().filter(|a| !a.cls.is_empty()) {
            by_action.entry(format!("{}@{}", a.cls.to_lowercase(), a.func.to_lowercase())).or_default().push(r);
        }
    }
    let mut out = Vec::new();
    if by_name.is_empty() && by_action.is_empty() {
        return out;
    }
    for f in files {
        let imps: Vec<&Imp> = f.facts.imports.iter().filter(|i| i.wayfinder.is_some()).collect();
        if imps.is_empty() {
            continue;
        }
        let src = read(&f.path);
        let li = LineIndex::new(&src);
        // local -> [(import, original name, uses)]
        let mut bindings: OrderedMap<String, Vec<(&Imp, String, Vec<(Vec<String>, u32)>)>> = OrderedMap::default();
        for imp in &imps {
            for (local, orig) in imp.locals.iter().flatten() {
                bindings.entry_or(local.clone(), Vec::new).push((imp, orig.clone(), Vec::new()));
            }
        }
        for (at, head, chain) in ident_chains(&src) {
            let Some(bs) = bindings.get_mut(&head) else { continue };
            let line = li.line(at);
            let mut chain: Vec<String> = chain.into_iter().filter(|s| !s.is_empty()).collect();
            while chain.last().map(|l| WAYFINDER_HELPERS.contains(&l.as_str())).unwrap_or(false) {
                chain.pop();
            }
            for b in bs.iter_mut() {
                if line != b.0.line {
                    b.2.push((chain.iter().map(|c| unreserve(c)).collect(), line));
                }
            }
        }
        let mut done = HashSet::new();
        for (_, bs) in bindings.entries.iter_mut() {
            for (imp, orig, uses) in bs.iter_mut() {
                let Some(w) = &imp.wayfinder else { continue };
                let whole = orig == "default" || orig == "*";
                if !whole && uses.is_empty() {
                    uses.push((vec![], imp.line));
                }
                for (chain, line) in uses.iter() {
                    let (kind, key, hits): (&str, String, Option<&Vec<&ORoute>>) = match w {
                        Wayfinder::Route { prefix } => {
                            let mut parts: Vec<String> = vec![prefix.clone()];
                            if !whole {
                                parts.push(unreserve(orig));
                            }
                            parts.extend(chain.iter().cloned());
                            let name = parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(".");
                            if name.is_empty() || (whole && chain.is_empty()) || done.contains(&format!("route|{name}")) {
                                continue;
                            }
                            let mut hits = by_name.get(&squash(&name));
                            if hits.map(|h| h.iter().map(|r| &r.file).collect::<HashSet<_>>().len() > 1).unwrap_or(false) {
                                hits = None;
                            }
                            ("route", name, hits)
                        }
                        Wayfinder::Action { cls } => {
                            let func = if whole { chain.first().cloned().unwrap_or_else(|| "__invoke".into()) } else { unreserve(orig) };
                            let key = format!("{cls}@{func}");
                            if done.contains(&format!("action|{key}")) {
                                continue;
                            }
                            let hits = by_action.get(&format!("{}@{}", cls.to_lowercase(), func.to_lowercase()));
                            ("action", key, hits)
                        }
                    };
                    done.insert(format!("{kind}|{key}"));
                    for r in hits.into_iter().flatten() {
                        out.push(HttpLink {
                            from: f.path.clone(),
                            to: r.file.clone(),
                            method: r.method.clone(),
                            path: r.path.clone(),
                            call: key.clone(),
                            line: *line,
                            route_line: r.line,
                        });
                    }
                }
            }
        }
    }
    dedupe_http(out)
}

/// Inertia pages: a Laravel endpoint whose controller renders a page is where that page opens.
pub fn inertia_links(files: &[SFile], routes: &[ORoute]) -> (Vec<(String, ScreenHint)>, Vec<HttpLink>) {
    let by_path: HashMap<&str, &SFile> = files.iter().map(|f| (f.path.as_str(), f)).collect();
    let mut pages: HashMap<String, Vec<String>> = HashMap::new();
    for f in files {
        let Some(m) = re().pages.captures(&f.path) else { continue };
        if f.category != "code" {
            continue;
        }
        pages.entry(m[1].to_lowercase()).or_default().push(f.path.clone());
    }
    let shared = |a: &str, b: &str| a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    let mut hints = Vec::new();
    let mut http = Vec::new();
    for r in routes {
        if r.framework.as_deref() != Some("laravel") || (r.method != "GET" && r.method != "ANY") {
            continue;
        }
        let renders: Vec<String> = match &r.page {
            Some(p) => vec![p.clone()],
            None => by_path
                .get(r.file.as_str())
                .map(|f| {
                    f.facts
                        .inertia
                        .iter()
                        .filter(|x| r.action.as_ref().map(|a| x.func.as_deref() == Some(a.func.as_str())).unwrap_or(false))
                        .map(|x| x.page.clone())
                        .collect()
                })
                .unwrap_or_default(),
        };
        let mut seen = HashSet::new();
        for name in renders {
            if !seen.insert(name.clone()) {
                continue;
            }
            let key = re().page_ext.replace(&name.to_lowercase(), "").to_string();
            let page = pages.get_mut(&key).and_then(|list| {
                list.sort_by_key(|p| std::cmp::Reverse(shared(p, &r.file)));
                list.first().cloned()
            });
            let Some(page) = page else { continue };
            hints.push((r.file.clone(), ScreenHint { fw: "inertia".into(), url: re().laravel_param.replace_all(&r.path, ":$1$2").to_string(), target: page.clone() }));
            http.push(HttpLink {
                from: page,
                to: r.file.clone(),
                method: r.method.clone(),
                path: r.path.clone(),
                call: format!("page {name}"),
                line: 1,
                route_line: r.line,
            });
        }
    }
    (hints, http)
}

/// Plain PHP sites: each script under a document root answers at its own address.
pub fn php_pages(files: &mut [SFile]) -> usize {
    let php: Vec<usize> = files.iter().enumerate().filter(|(_, f)| f.lang() == "php" && f.category == "code" && !f.too_large).map(|(i, _)| i).collect();
    if php.is_empty() {
        return 0;
    }
    let included: HashSet<String> = php.iter().flat_map(|&i| files[i].facts.imports.iter().flat_map(|imp| imp.files.clone())).collect();
    let index_of: HashMap<String, usize> = php.iter().map(|&i| (files[i].path.clone(), i)).collect();
    let mut front: HashMap<String, bool> = HashMap::new();
    let mut added = 0;
    for &i in &php {
        let path = files[i].path.clone();
        let Some(m) = re().php_doc_root.captures(&path) else { continue };
        if !files[i].facts.routes.is_empty() || included.contains(&path) {
            continue;
        }
        let root = m[1].to_string();
        let is_front = *front.entry(root.clone()).or_insert_with(|| {
            index_of
                .get(&format!("{root}/index.php"))
                .map(|&j| files[j].facts.imports.iter().any(|imp| re().autoload.is_match(&imp.spec)))
                .unwrap_or(false)
        });
        if is_front {
            continue;
        }
        let rel = &path[root.len() + 1..];
        if rel.split('/').any(|p| p.starts_with('_') || p.starts_with('.')) || !re().php_ext.is_match(rel) || re().blade.is_match(rel) {
            continue;
        }
        let page = format!("/{}", re().index_php.replace(rel, ""));
        let p = if page.len() > 1 { page.strip_suffix('/').unwrap_or(&page).to_string() } else { "/".into() };
        let line = files[i].facts.php_start.filter(|l| *l > 0).unwrap_or(1);
        files[i].facts.routes.push(crate::facts::RouteDef { method: "ANY".into(), path: p, line, framework: Some("php".into()), ..Default::default() });
        added += 1;
    }
    added
}

/// Route files nothing loads (Laravel): their addresses may be missing a prefix.
pub fn unloaded_route_files(files: &[SFile], route_files: &[String]) -> Vec<String> {
    let mut loaded = HashSet::new();
    for f in files {
        if f.facts.mounts.is_empty() {
            continue;
        }
        let specs: HashSet<&str> = f.facts.mounts.iter().filter_map(|m| m.spec.as_deref()).collect();
        for i in &f.facts.imports {
            if specs.contains(i.spec.as_str()) {
                loaded.extend(i.files.iter().cloned());
            }
        }
    }
    route_files.iter().filter(|p| !loaded.contains(*p) && !re().bootstrap_or_providers.is_match(p)).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::{Facts, RouteDef};
    use std::collections::BTreeMap;
    use wallplan_core::model::{Call, Symbol};

    fn js(path: &str) -> SFile {
        SFile { path: path.into(), lang: Some("javascript".into()), category: "code".into(), repo: Some(".".into()), ..Default::default() }
    }
    fn route(method: &str, path: &str, var: &str, line: u32) -> RouteDef {
        RouteDef { method: method.into(), path: path.into(), router: Some(var.into()), line, ..Default::default() }
    }

    #[test]
    fn segments_and_paths() {
        assert_eq!(route_segments("/api/users/:id/{x}/${y}"), vec!["api", "users", "*", "*", "*"]);
        assert_eq!(join_path(&["/api/", "", "users"]), "/api/users");
        assert_eq!(join_path(&["", ""]), "/");
        assert!(is_test_file("server/__tests__/a.js"));
        assert!(is_test_file("Orders.Api.Tests/Foo.cs"));
        assert!(!is_test_file("server/app.js"));
    }

    #[test]
    fn express_mounts_compose() {
        // app.js: app.use('/api', api) where api is imported from ./api.js; api.js: router.use('/users', users)
        let mut app = js("app.js");
        let mut locals = BTreeMap::new();
        locals.insert("api".to_string(), "default".to_string());
        app.facts.imports = vec![Imp { spec: "./api".into(), locals: Some(locals), files: vec!["api.js".into()], ..Default::default() }];
        app.facts.mounts = vec![Mount { prefix: Some("/api".into()), var: Some("api".into()), on: Some("app".into()), line: 3, ..Default::default() }];
        let mut api = js("api.js");
        let mut l2 = BTreeMap::new();
        l2.insert("users".to_string(), "default".to_string());
        api.facts.imports = vec![Imp { spec: "./users".into(), locals: Some(l2), files: vec!["users.js".into()], ..Default::default() }];
        api.facts.router_vars = vec!["router".into()];
        api.facts.symbols = vec![Symbol { name: "router".into(), kind: "const".into(), line: 1, default: true, ..Default::default() }];
        api.facts.mounts = vec![Mount { prefix: Some("/users".into()), var: Some("users".into()), on: Some("router".into()), line: 2, ..Default::default() }];
        let mut users = js("users.js");
        users.facts.router_vars = vec!["router".into()];
        users.facts.symbols = vec![Symbol { name: "router".into(), kind: "const".into(), line: 1, default: true, ..Default::default() }];
        users.facts.routes = vec![route("GET", "/:id", "router", 4)];
        let mut client = js("web/client.js");
        client.facts.calls = vec![Call { path: "/api/users/${id}".into(), method: "GET".into(), line: 9 }];
        let files = vec![app, api, users, client];
        let routes = resolve_routes(&files);
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].path, "/api/users/:id");
        let http = match_calls(&files, &routes);
        assert_eq!(http.len(), 1);
        assert_eq!(http[0].to, "users.js");
    }

    #[test]
    fn fastapi_include_router() {
        let mut main = SFile { path: "app/main.py".into(), lang: Some("python".into()), category: "code".into(), ..Default::default() };
        main.facts.imports = vec![Imp { spec: "app.routes".into(), names: vec!["orders".into()], from: true, files: vec!["app/routes/orders.py".into()], ..Default::default() }];
        main.facts.mounts = vec![Mount { var: Some("orders.router".into()), prefix: Some("/api".into()), line: 5, mw: vec!["require_admin".into()], ..Default::default() }];
        let mut orders = SFile { path: "app/routes/orders.py".into(), lang: Some("python".into()), category: "code".into(), ..Default::default() };
        orders.facts = Facts {
            routes: vec![route("GET", "/{id}", "router", 3)],
            routers: [("router".to_string(), "/orders".to_string())].into_iter().collect(),
            ..Default::default()
        };
        let routes = resolve_routes(&[main, orders]);
        assert_eq!(routes[0].path, "/api/orders/{id}");
        assert_eq!(routes[0].mount_mw, vec!["require_admin".to_string()]);
    }

    #[test]
    fn scoring_prefers_learned_base() {
        let mk = |file: &str, path: &str| ORoute { file: file.into(), method: "GET".into(), path: path.into(), line: 1, ..Default::default() };
        let routes = vec![mk("store.js", "/api/store/orders"), mk("admin.js", "/api/admin/orders"), mk("store.js", "/api/store/cart")];
        let mut c = js("web/api.js");
        c.facts.calls = vec![
            Call { path: "/cart".into(), method: "GET".into(), line: 1 },
            Call { path: "/orders".into(), method: "GET".into(), line: 2 },
        ];
        let http = match_calls(&[c], &routes);
        let to: Vec<&str> = http.iter().map(|h| h.to.as_str()).collect();
        assert_eq!(to, vec!["store.js", "store.js"]);
    }

    #[test]
    fn cs_helpers() {
        assert_eq!(cs_attr_names("Route(\"api/[controller]\"), Authorize, HttpGetAttribute"), vec!["Route", "Authorize", "HttpGet"]);
        let mut t = HashMap::new();
        t.insert("controller", Some("Orders".to_string()));
        t.insert("action", Some("List".to_string()));
        t.insert("area", None);
        assert_eq!(cs_route_path("api/[controller]", "[action]", &t).as_deref(), Some("/api/Orders/List"));
        assert_eq!(cs_route_path("api", "~/x//y/", &t).as_deref(), Some("/x/y"));
        assert_eq!(cs_route_path("", "", &t), None);
        assert_eq!(cs_access("Authorize(Roles = \"Admin\")").guard.as_deref(), Some("[Authorize(Roles = \"Admin\")]"));
        assert!(cs_access("AllowAnonymous").anonymous);
    }

    #[test]
    fn php_pages_from_document_root() {
        let mut a = SFile { path: "public/orders/save.php".into(), lang: Some("php".into()), category: "code".into(), ..Default::default() };
        a.facts.php_start = Some(2);
        let b = SFile { path: "public/index.php".into(), lang: Some("php".into()), category: "code".into(), ..Default::default() };
        let c = SFile { path: "public/_partials/head.php".into(), lang: Some("php".into()), category: "code".into(), ..Default::default() };
        let mut files = vec![a, b, c];
        assert_eq!(php_pages(&mut files), 2);
        assert_eq!(files[0].facts.routes[0].path, "/orders/save.php");
        assert_eq!(files[1].facts.routes[0].path, "/");
    }

    #[test]
    fn chains() {
        let c = ident_chains("x = posts.show.url(1); a.b?.c\n 9z");
        assert_eq!(c[1].1, "posts");
        assert_eq!(c[1].2, vec!["show", "url"]);
        assert_eq!(c[2].2, vec!["b", "c"]);
        assert_eq!(unreserve("deleteMethod"), "delete");
        assert_eq!(unreserve("showMethod"), "showMethod");
    }
}
