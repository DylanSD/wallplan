//! Resolve import specifiers to files in the codebase, or to named outside packages. Port of
//! Floorplan's `lib/resolve.mjs`: tsconfig/jsconfig paths and baseUrl (with `extends`), package.json
//! `imports` and workspace packages, Python packages and relative levels, Go modules, Rust `crate::` and
//! `mod`, JVM packages, Swift modules, C# namespaces, PHP classes and PSR-4, Liquid, CSS and plain relative
//! paths.

use crate::facts::{Imp, SFile, Wayfinder};
use crate::util::{basename, basename_ext, dirname, join, join2, normalize, truthy, OrderedMap};
use regex::Regex;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Config files bigger than this aren't read: no real tsconfig.json or package.json comes close.
pub const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// What an import points at.
#[derive(Debug, Clone, PartialEq)]
pub enum Res {
    File(String),
    /// Several files; `names[i]`, when there, is the name taken from `files[i]`.
    Files { files: Vec<String>, names: Option<Vec<String>> },
    External { name: String, eco: String },
    Builtin,
    Unresolved,
    /// The project's own package or module, nothing used from it
    Internal,
    /// A C# using nothing in this file needs
    Unused,
    Wayfinder(Wayfinder),
}

const NODE_BUILTINS: &[&str] = &[
    "assert", "async_hooks", "buffer", "child_process", "cluster", "console", "constants", "crypto", "dgram", "dns",
    "domain", "events", "fs", "http", "http2", "https", "inspector", "module", "net", "os", "path", "perf_hooks",
    "process", "punycode", "querystring", "readline", "repl", "stream", "string_decoder", "timers", "tls", "tty", "url",
    "util", "v8", "vm", "wasi", "worker_threads", "zlib", "test",
];
const PY_STDLIB: &str = "__future__ abc argparse array ast asyncio atexit base64 bisect builtins bz2 calendar cgi cmath codecs collections colorsys concurrent configparser contextlib contextvars copy csv ctypes curses dataclasses datetime decimal difflib dis email encodings enum errno faulthandler fcntl filecmp fileinput fnmatch fractions ftplib functools gc getopt getpass gettext glob graphlib gzip hashlib heapq hmac html http imaplib importlib inspect io ipaddress itertools json keyword linecache locale logging lzma mailbox math mimetypes mmap multiprocessing netrc numbers operator optparse os pathlib pdb pickle pkgutil platform plistlib poplib posixpath pprint profile pstats pty queue quopri random re readline reprlib resource rlcompleter runpy sched secrets select selectors shelve shlex shutil signal site smtplib socket socketserver sqlite3 ssl stat statistics string stringprep struct subprocess sys sysconfig syslog tarfile tempfile termios textwrap threading time timeit tkinter token tokenize tomllib trace traceback tracemalloc tty turtle types typing typing_extensions unicodedata unittest urllib uuid venv warnings wave weakref webbrowser winreg wsgiref xml xmlrpc zipfile zipimport zlib zoneinfo";
const RUST_STD: &[&str] = &["std", "core", "alloc", "crate", "self", "super"];
const SWIFT_SYSTEM: &str = "Swift Foundation FoundationEssentials FoundationNetworking Dispatch Darwin Glibc Musl WinSDK ObjectiveC os OSLog Observation Synchronization \
RegexBuilder Distributed Cxx CxxStdlib System MachO XCTest Testing PackageDescription PackagePlugin SwiftUI SwiftData UIKit AppKit Cocoa Carbon WatchKit \
Combine CoreGraphics CoreFoundation CoreData CoreImage CoreText CoreML CoreLocation CoreMedia CoreVideo CoreAudio CoreAudioKit CoreAudioTypes CoreBluetooth \
CoreServices CoreSpotlight CoreTransferable CoreWLAN CoreMotion CoreMIDI CoreHaptics CoreNFC CoreTelephony QuartzCore Quartz ApplicationServices ColorSync \
AVFoundation AVFAudio AVKit AudioToolbox AudioUnit Accelerate Accessibility AppIntents AuthenticationServices BackgroundTasks Charts CloudKit Contacts ContactsUI \
CryptoKit CommonCrypto DeveloperToolsSupport DiskArbitration EventKit EventKitUI ExtensionFoundation ExtensionKit FileProvider FoundationModels GameController \
GameKit GameplayKit HealthKit HomeKit Hypervisor IOKit IOBluetooth IOSurface ImageIO ImageCaptureCore InputMethodKit Intents IntentsUI LinkPresentation \
LocalAuthentication MapKit MediaPlayer MessageUI Metal MetalKit MetalPerformanceShaders MultipeerConnectivity MusicKit NaturalLanguage Network NetworkExtension \
NotificationCenter OpenDirectory OSAKit PDFKit Photos PhotosUI QuickLook QuickLookThumbnailing QuickLookUI RealityKit ReplayKit SafariServices SceneKit \
ScreenCaptureKit ScriptingBridge Security SecurityFoundation SecurityInterface ServiceManagement ShazamKit SoundAnalysis Speech SpriteKit StoreKit \
SystemConfiguration SystemExtensions TipKit Translation UniformTypeIdentifiers UserNotifications UserNotificationsUI VideoToolbox Virtualization Vision \
VisionKit WebKit WidgetKit ARKit Automator zlib SQLite3 simd MetricKit CoreMediaIO";

const JS_EXTS: &[&str] = &[".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".mts", ".cts", ".vue", ".svelte", ".d.ts", ".json"];

struct Res_ {
    js_to_ts: Regex,
    wayfinder_spec: Regex,
    npm_name: Regex,
    go_module: Regex,
    jvm_test: Regex,
    jvm_builtin: Regex,
    swift_target: Regex,
    swift_name: Regex,
    swift_path: Regex,
    xcode: Regex,
    swift_test: Regex,
    cs_builtin: Regex,
    shopify_app: Regex,
    php_vendor: Regex,
    wayfinder_path: Regex,
    index_tail: Regex,
}

fn re() -> &'static Res_ {
    static R: OnceLock<Res_> = OnceLock::new();
    R.get_or_init(|| Res_ {
        js_to_ts: Regex::new(r"\.(m|c)?jsx?$").unwrap(),
        wayfinder_spec: Regex::new(r"^[@~#]/(actions|routes|wayfinder)(/|$)").unwrap(),
        npm_name: Regex::new(r"(?i)^[@a-z0-9]").unwrap(),
        go_module: Regex::new(r"(?m)^module\s+(\S+)").unwrap(),
        jvm_test: Regex::new(r"(^|/)(src/(test|androidTest|testFixtures|[A-Za-z0-9_]+Test)|tests?)/").unwrap(),
        jvm_builtin: Regex::new(r"^(java|javax|kotlin|scala|jdk|sun)\.").unwrap(),
        swift_target: Regex::new(r"\.(target|executableTarget|testTarget|macro|plugin|systemLibrary|binaryTarget)\s*\(").unwrap(),
        swift_name: Regex::new(r#"\bname\s*:\s*"([^"]+)""#).unwrap(),
        swift_path: Regex::new(r#"\bpath\s*:\s*"([^"]+)""#).unwrap(),
        xcode: Regex::new(r"^(?:(.*)/)?[^/]+\.xcodeproj/project\.pbxproj$").unwrap(),
        swift_test: Regex::new(r"(^|/)(Tests|[A-Za-z0-9_]+Tests)/|Tests?\.swift$").unwrap(),
        cs_builtin: Regex::new(r"^(System|Microsoft\.(AspNetCore|Extensions|CSharp|VisualBasic|Win32|NET))(\.|$)").unwrap(),
        shopify_app: Regex::new(r"^shopify://apps/([A-Za-z0-9_-]+)").unwrap(),
        php_vendor: Regex::new(r"^(Laravel|Spatie|League|Symfony)$").unwrap(),
        wayfinder_path: Regex::new(r"(?:^|/)(actions|routes|wayfinder)(?:/(.*))?$").unwrap(),
        index_tail: Regex::new(r"(^|/)index$").unwrap(),
    })
}

/// What `*` stands for when `spec` matches `pattern` (`""` for an exact match), or None.
pub fn match_star_pattern(pattern: &str, spec: &str) -> Option<String> {
    let Some(star) = pattern.find('*') else {
        return (spec == pattern).then(String::new);
    };
    let prefix = &pattern[..star];
    let suffix = &pattern[star + 1..];
    if spec.len() < prefix.len() + suffix.len() || !spec.starts_with(prefix) || !spec.ends_with(suffix) {
        return None;
    }
    Some(spec[star..spec.len() - suffix.len()].to_string())
}

/// The package.json "imports" entry Node would use for `spec`: (target, what `*` matched).
fn best_subpath_import<'a>(entries: &'a [(String, Value)], spec: &str) -> Option<(&'a Value, String)> {
    if let Some((_, t)) = entries.iter().find(|(k, _)| k == spec) {
        return Some((t, String::new()));
    }
    let mut best: Option<(&String, &Value, String, usize)> = None;
    for (key, target) in entries {
        if !key.contains('*') {
            continue;
        }
        let Some(matched) = match_star_pattern(key, spec) else { continue };
        if matched.is_empty() {
            continue;
        }
        let pl = key.find('*').unwrap();
        let better = match &best {
            None => true,
            Some((bk, _, _, bpl)) => pl > *bpl || (pl == *bpl && key.len() > bk.len()),
        };
        if better {
            best = Some((key, target, matched, pl));
        }
    }
    best.map(|(_, t, m, _)| (t, m))
}

/// Every path an "imports" target can point to, in order ("types" last).
fn subpath_targets(target: &Value, depth: u32, out: &mut Vec<String>) {
    match target {
        Value::String(s) => out.push(s.clone()),
        _ if depth > 16 => {}
        Value::Array(a) => {
            for t in a {
                subpath_targets(t, depth + 1, out);
            }
        }
        Value::Object(o) => {
            for (c, t) in o.iter().filter(|(c, _)| *c != "types") {
                let _ = c;
                subpath_targets(t, depth + 1, out);
            }
            for (_, t) in o.iter().filter(|(c, _)| *c == "types") {
                subpath_targets(t, depth + 1, out);
            }
        }
        _ => {}
    }
}

/// The folder of the nearest .csproj above each path.
pub fn cs_project_of<'a>(projects: &'a HashSet<String>, p: &str) -> Option<&'a str> {
    let mut d = dirname(p);
    loop {
        if let Some(x) = projects.get(&d) {
            return Some(x.as_str());
        }
        let up = dirname(&d);
        if d == "." || d == "/" || d == up {
            return None;
        }
        d = up;
    }
}

/// A C# `global using` puts its namespace in scope for every file of the same project.
pub fn apply_global_usings(files: &mut [SFile]) {
    let any = files.iter().any(|f| f.lang() == "csharp" && f.facts.imports.iter().any(|i| i.global));
    if !any {
        return;
    }
    let projects: HashSet<String> = files.iter().filter(|f| f.path.ends_with(".csproj")).map(|f| dirname(&f.path)).collect();
    let mut globals: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for f in files.iter().filter(|f| f.lang() == "csharp") {
        for imp in f.facts.imports.iter().filter(|i| i.global) {
            let k = cs_project_of(&projects, &f.path).unwrap_or("").to_string();
            globals.entry(k).or_default().push((imp.spec.clone(), f.path.clone()));
        }
    }
    for f in files.iter_mut().filter(|f| f.lang == Some("csharp".into())) {
        let mut own: HashSet<String> = f.facts.imports.iter().map(|i| i.spec.clone()).collect();
        let k = cs_project_of(&projects, &f.path).unwrap_or("").to_string();
        for (spec, from) in globals.get(&k).cloned().unwrap_or_default() {
            if from == f.path || own.contains(&spec) {
                continue;
            }
            own.insert(spec.clone());
            f.facts.imports.push(Imp { spec, line: 1, implicit: true, ..Default::default() });
        }
    }
}

/// Read a JSON config the way Floorplan's readJsonLoose does: comments and trailing commas allowed, a BOM
/// skipped, files over [`MAX_CONFIG_BYTES`] left unread (and noted).
pub fn read_json_loose(file: &Path, skipped: &RefCell<Vec<(PathBuf, u64)>>) -> Option<Value> {
    let bytes = std::fs::metadata(file).ok()?.len();
    if bytes > MAX_CONFIG_BYTES {
        skipped.borrow_mut().push((file.to_path_buf(), bytes));
        return None;
    }
    let text = std::fs::read_to_string(file).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str(&wallplan_core::strip_json_comments(text)).ok()
}

#[derive(Clone, Debug)]
struct TsConfig {
    paths: Vec<(String, Value)>,
    paths_dir: String,
    has_paths: bool,
    base_dir: String,
    has_base_url: bool,
}

struct Composer {
    dir: String,
    psr4: Vec<(String, String)>,
    laravel: bool,
}

struct WsPkg {
    dir: String,
    pj: Value,
}

/// The resolver for one scan. Caches are filled as imports are looked up.
pub struct Resolver<'a> {
    root: PathBuf,
    files: &'a [SFile],
    file_set: HashSet<&'a str>,
    pub skipped_configs: RefCell<Vec<(PathBuf, u64)>>,
    ts_cache: RefCell<HashMap<String, Option<TsConfig>>>,
    nearest_cache: RefCell<HashMap<String, Option<TsConfig>>>,
    package_jsons: HashMap<String, Option<Value>>,
    workspace_pkgs: HashMap<String, WsPkg>,
    scope_cache: RefCell<HashMap<String, Option<(String, Vec<(String, Value)>)>>>,
    py_roots_cache: RefCell<HashMap<String, Vec<String>>>,
    go_mods: Vec<(String, String)>,
    go_dir_files: HashMap<String, Vec<String>>,
    crate_roots: Vec<String>,
    /// Crates in this codebase by the name code imports them with (`wallplan_core`), to their `src` folder,
    /// so `use wallplan_core::model` links to that crate's file instead of counting as an outside package.
    local_crates: HashMap<String, String>,
    /// Python packages defined in this codebase (a folder with pyproject.toml / setup.py / setup.cfg) by their
    /// importable top-level module (`langchain_core`), to the folders that hold that module (`libs/core`), so
    /// `import langchain_core.x` from another package of a monorepo links to its files instead of pypi.
    local_py: HashMap<String, Vec<String>>,
    jvm_index: HashMap<String, Vec<String>>,
    jvm_packages: HashMap<String, HashMap<String, Vec<String>>>,
    swift_modules: HashMap<String, String>,
    swift_files: Vec<usize>,
    swift_dir_by_name: HashMap<String, Option<String>>,
    target_dirs: Vec<String>,
    is_target: HashSet<String>,
    xcode_roots: Vec<String>,
    swift_names: RefCell<HashMap<String, HashMap<String, Vec<String>>>>,
    cs_types: HashMap<String, OrderedMap<String, Vec<String>>>,
    cs_roots: HashSet<String>,
    by_basename: HashMap<String, Option<String>>,
    php_index: HashMap<String, String>,
    composer_roots: Vec<Composer>,
}

fn dirs_with(files: &[SFile], name: &str) -> Vec<String> {
    files.iter().filter(|f| basename(&f.path) == name).map(|f| dirname(&f.path)).collect()
}

impl<'a> Resolver<'a> {
    pub fn new(root: &Path, files: &'a [SFile]) -> Self {
        let skipped_configs = RefCell::new(Vec::new());
        let file_set: HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();

        let mut package_jsons = HashMap::new();
        let mut workspace_pkgs = HashMap::new();
        for dir in dirs_with(files, "package.json") {
            let pj = read_json_loose(&root.join(&dir).join("package.json"), &skipped_configs);
            if let Some(name) = pj.as_ref().and_then(|p| p.get("name")).filter(|n| truthy(n)) {
                if let Some(n) = name.as_str() {
                    workspace_pkgs.insert(n.to_string(), WsPkg { dir: dir.clone(), pj: pj.clone().unwrap() });
                }
            }
            package_jsons.insert(dir, pj);
        }

        // Go
        let mut go_mods: Vec<(String, String)> = dirs_with(files, "go.mod")
            .into_iter()
            .filter_map(|dir| {
                let txt = std::fs::read_to_string(root.join(&dir).join("go.mod")).ok()?;
                let m = re().go_module.captures(&txt)?.get(1)?.as_str().to_string();
                Some((dir, m))
            })
            .collect();
        go_mods.sort_by_key(|a| std::cmp::Reverse(a.1.len()));
        let mut go_dir_files: HashMap<String, Vec<String>> = HashMap::new();
        for f in files {
            if f.path.ends_with(".go") && !f.path.ends_with("_test.go") {
                go_dir_files.entry(dirname(&f.path)).or_default().push(f.path.clone());
            }
        }

        // Rust
        let mut crate_roots: Vec<String> =
            dirs_with(files, "Cargo.toml").into_iter().map(|d| if d == "." { "src".into() } else { format!("{d}/src") }).collect();
        crate_roots.sort_by_key(|a| std::cmp::Reverse(a.len()));
        let local_crates = local_crates(root, &dirs_with(files, "Cargo.toml"));
        let local_py = local_py(root, files);

        // JVM
        let mut jvm_index: HashMap<String, Vec<String>> = HashMap::new();
        let mut jvm_packages: HashMap<String, HashMap<String, Vec<String>>> = HashMap::new();
        let add_jvm = |idx: &mut HashMap<String, Vec<String>>, key: String, file: &str| {
            let l = idx.entry(key).or_default();
            if !l.iter().any(|x| x == file) {
                l.push(file.to_string());
            }
        };
        for f in files {
            let Some(pkg) = f.facts.pkg.as_deref().filter(|p| !p.is_empty()) else { continue };
            let b = basename(&f.path);
            let stem = match b.rfind('.') {
                Some(i) if b[i + 1..].chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && i + 1 < b.len() => &b[..i],
                _ => b,
            };
            add_jvm(&mut jvm_index, format!("{pkg}.{stem}"), &f.path);
            let names = jvm_packages.entry(pkg.to_string()).or_default();
            for d in &f.facts.decls {
                add_jvm(&mut jvm_index, format!("{pkg}.{d}"), &f.path);
                names.entry(d.clone()).or_default().push(f.path.clone());
            }
        }

        // Swift
        let mut swift_modules: HashMap<String, String> = HashMap::new();
        for dir in dirs_with(files, "Package.swift") {
            let file = root.join(&dir).join("Package.swift");
            let Ok(meta) = std::fs::metadata(&file) else { continue };
            if meta.len() > MAX_CONFIG_BYTES {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&file) else { continue };
            let txt = wallplan_core::strip_json_comments(&raw);
            let mut skip_until = 0usize;
            let mut first = true;
            for m in re().swift_target.captures_iter(&txt) {
                let whole = m.get(0).unwrap();
                if !first && whole.start() < skip_until {
                    continue;
                }
                first = false;
                let body = balanced_args(&txt, whole.end() - 1);
                skip_until = whole.end() + body.len();
                let Some(name) = re().swift_name.captures(body).map(|c| c[1].to_string()) else { continue };
                if swift_modules.contains_key(&name) {
                    continue;
                }
                let given = re().swift_path.captures(body).map(|c| c[1].to_string());
                let kind = &m[1];
                let base = if kind == "testTarget" {
                    "Tests"
                } else if kind == "plugin" {
                    "Plugins"
                } else {
                    "Sources"
                };
                let rel = given.unwrap_or_else(|| format!("{base}/{name}"));
                swift_modules.insert(name, normalize(&join2(&dir, &rel)));
            }
        }
        let swift_files: Vec<usize> = files.iter().enumerate().filter(|(_, f)| f.lang() == "swift").map(|(i, _)| i).collect();
        let mut swift_dir_by_name: HashMap<String, Option<String>> = HashMap::new();
        for &i in &swift_files {
            let mut d = dirname(&files[i].path);
            while !d.is_empty() && d != "." {
                let b = basename(&d).to_string();
                match swift_dir_by_name.get(&b) {
                    None => {
                        swift_dir_by_name.insert(b, Some(d.clone()));
                    }
                    Some(Some(x)) if *x != d => {
                        swift_dir_by_name.insert(b, None);
                    }
                    _ => {}
                }
                d = dirname(&d);
            }
        }
        let mut target_dirs: Vec<String> = swift_modules.values().cloned().collect::<BTreeSet<_>>().into_iter().collect();
        // insertion order is not kept by HashMap; sort by length (desc), then name, for a stable answer
        target_dirs.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        let is_target: HashSet<String> = target_dirs.iter().cloned().collect();
        let mut xcode_roots: Vec<String> = files
            .iter()
            .filter_map(|f| re().xcode.captures(&f.path))
            .map(|c| c.get(1).map(|m| m.as_str().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| ".".into()))
            .collect();
        xcode_roots.sort_by_key(|a| std::cmp::Reverse(a.len()));

        // C#
        let mut cs_types: HashMap<String, OrderedMap<String, Vec<String>>> = HashMap::new();
        for f in files.iter().filter(|f| f.lang() == "csharp") {
            for ns in &f.facts.namespaces {
                let by_name = cs_types.entry(ns.clone()).or_default();
                for s in &f.facts.symbols {
                    by_name.entry_or(s.name.clone(), Vec::new).push(f.path.clone());
                }
            }
        }
        let cs_roots: HashSet<String> = cs_types.keys().map(|ns| ns.split('.').next().unwrap_or("").to_string()).collect();

        let mut by_basename: HashMap<String, Option<String>> = HashMap::new();
        for f in files {
            let b = basename(&f.path).to_string();
            match by_basename.entry(b) {
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    e.insert(None);
                }
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(Some(f.path.clone()));
                }
            }
        }

        // PHP
        let mut php_index = HashMap::new();
        for f in files.iter().filter(|f| f.lang() == "php") {
            for c in &f.facts.classes {
                php_index.entry(c.to_lowercase()).or_insert_with(|| f.path.clone());
            }
        }
        let mut composer_roots: Vec<Composer> = dirs_with(files, "composer.json")
            .into_iter()
            .map(|dir| {
                let j = read_json_loose(&root.join(&dir).join("composer.json"), &skipped_configs).unwrap_or(Value::Null);
                let mut psr4 = Vec::new();
                for key in ["autoload", "autoload-dev"] {
                    if let Some(o) = j.get(key).and_then(|a| a.get("psr-4")).and_then(|p| p.as_object()) {
                        for (ns, d) in o {
                            let ns = ns.trim_end_matches('\\').to_string();
                            match d {
                                Value::Array(a) => {
                                    for x in a.iter().filter_map(|x| x.as_str()) {
                                        psr4.push((ns.clone(), x.to_string()));
                                    }
                                }
                                Value::String(s) => psr4.push((ns.clone(), s.clone())),
                                _ => {}
                            }
                        }
                    }
                }
                psr4.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
                let has = |k: &str| j.get(k).and_then(|r| r.get("laravel/framework")).map(truthy).unwrap_or(false);
                Composer { dir, psr4, laravel: has("require") || has("require-dev") }
            })
            .collect();
        composer_roots.sort_by_key(|a| std::cmp::Reverse(a.dir.len()));

        Resolver {
            root: root.to_path_buf(),
            files,
            file_set,
            skipped_configs,
            ts_cache: RefCell::default(),
            nearest_cache: RefCell::default(),
            package_jsons,
            workspace_pkgs,
            scope_cache: RefCell::default(),
            py_roots_cache: RefCell::default(),
            go_mods,
            go_dir_files,
            crate_roots,
            local_crates,
            local_py,
            jvm_index,
            jvm_packages,
            swift_modules,
            swift_files,
            swift_dir_by_name,
            target_dirs,
            is_target,
            xcode_roots,
            swift_names: RefCell::default(),
            cs_types,
            cs_roots,
            by_basename,
            php_index,
            composer_roots,
        }
    }

    fn has(&self, p: &str) -> bool {
        self.file_set.contains(p)
    }

    /// Resolve one import of `file`.
    pub fn resolve(&self, file: &SFile, imp: &Imp) -> Res {
        match file.lang() {
            "typescript" | "javascript" | "vue" | "svelte" | "astro" => self.resolve_js(&file.path, &imp.spec),
            "python" => self.resolve_py(&file.path, imp, file.repo.as_deref()),
            "go" => self.resolve_go(&imp.spec),
            "rust" => self.resolve_rust(&file.path, imp),
            "java" | "kotlin" | "scala" | "groovy" => self.resolve_jvm(file, imp),
            "swift" => self.resolve_swift(file, imp),
            "csharp" => self.resolve_cs(file, imp),
            "ruby" => self.resolve_relative(&file.path, &imp.spec, &[".rb"]),
            "php" => self.resolve_php(&file.path, imp, file.repo.as_deref()),
            "liquid" => self.resolve_liquid(&file.path, imp),
            "css" => {
                if matches!(self.resolve_relative(&file.path, &imp.spec, &[".css", ".scss", ".sass", ".less"]), Res::File(_)) {
                    self.resolve_relative(&file.path, &imp.spec, &[".css", ".scss"])
                } else {
                    let alt = join2(&dirname(&imp.spec), &format!("_{}", basename(&imp.spec)));
                    self.resolve_relative(&file.path, &alt, &[".scss", ".sass"])
                }
            }
            _ => self.resolve_relative(&file.path, &imp.spec, &[]),
        }
    }

    // ---------------------------------------------------------------- JS

    fn load_tsconfig(&self, file: &str) -> Option<TsConfig> {
        if let Some(c) = self.ts_cache.borrow().get(file) {
            return c.clone();
        }
        // "nothing" while it's read, so an `extends` cycle ends
        self.ts_cache.borrow_mut().insert(file.to_string(), None);
        let mut cfg = None;
        if let Some(json) = read_json_loose(&self.root.join(file), &self.skipped_configs) {
            let dir = dirname(file);
            let opts = json.get("compilerOptions");
            let mut paths: Option<Vec<(String, Value)>> = None;
            let mut paths_dir = dir.clone();
            let mut base_url: Option<String> = None;
            let bases: Vec<Value> = match json.get("extends") {
                Some(Value::Array(a)) => a.clone(),
                Some(v) => vec![v.clone()],
                None => vec![],
            };
            for ext in bases {
                let Some(ext) = ext.as_str().filter(|e| e.starts_with('.')) else { continue };
                let ext_file = normalize(&join2(&dir, &if ext.ends_with(".json") { ext.to_string() } else { format!("{ext}.json") }));
                let base = if self.has(&ext_file) { self.load_tsconfig(&ext_file) } else { None };
                if let Some(b) = &base {
                    if b.has_paths {
                        paths = Some(b.paths.clone());
                        paths_dir = b.paths_dir.clone();
                    }
                    if b.has_base_url {
                        base_url = Some(b.base_dir.clone());
                    }
                }
            }
            if let Some(p) = opts.and_then(|o| o.get("paths")).filter(|p| truthy(p)) {
                paths = Some(p.as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default());
                paths_dir = dir.clone();
            }
            if let Some(b) = opts.and_then(|o| o.get("baseUrl")).and_then(|b| b.as_str()) {
                base_url = Some(normalize(&join2(&dir, b)));
            }
            cfg = Some(TsConfig {
                has_paths: paths.is_some(),
                paths: paths.unwrap_or_default(),
                base_dir: base_url.clone().unwrap_or_else(|| paths_dir.clone()),
                paths_dir,
                has_base_url: base_url.is_some(),
            });
        }
        self.ts_cache.borrow_mut().insert(file.to_string(), cfg.clone());
        cfg
    }

    fn nearest_tsconfig(&self, dir: &str) -> Option<TsConfig> {
        if let Some(c) = self.nearest_cache.borrow().get(dir) {
            return c.clone();
        }
        let mut found = None;
        for name in ["tsconfig.json", "jsconfig.json"] {
            let f = if dir == "." { name.to_string() } else { format!("{dir}/{name}") };
            if self.has(&f) {
                found = self.load_tsconfig(&f);
                if found.is_some() {
                    break;
                }
            }
        }
        if found.is_none() && dir != "." && !dir.is_empty() {
            found = self.nearest_tsconfig(&dirname(dir));
        }
        self.nearest_cache.borrow_mut().insert(dir.to_string(), found.clone());
        found
    }

    pub fn try_js_file(&self, p: &str) -> Option<String> {
        let p = normalize(p);
        if self.has(&p) && !p.ends_with('/') {
            return Some(p);
        }
        for ext in JS_EXTS {
            let c = format!("{p}{ext}");
            if self.has(&c) {
                return Some(c);
            }
        }
        let js_to_ts = re().js_to_ts.replace(&p, "").to_string();
        if js_to_ts != p {
            for ext in [".ts", ".tsx", ".mts", ".cts"] {
                let c = format!("{js_to_ts}{ext}");
                if self.has(&c) {
                    return Some(c);
                }
            }
        }
        for ext in JS_EXTS {
            let c = format!("{p}/index{ext}");
            if self.has(&c) {
                return Some(c);
            }
        }
        None
    }

    fn nearest_package_scope(&self, dir: &str) -> Option<(String, Vec<(String, Value)>)> {
        if let Some(c) = self.scope_cache.borrow().get(dir) {
            return c.clone();
        }
        let scope = if let Some(pj) = self.package_jsons.get(dir) {
            let imports = pj.as_ref().and_then(|p| p.get("imports")).and_then(|i| i.as_object());
            Some((dir.to_string(), imports.map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default()))
        } else if dir != "." && !dir.is_empty() {
            self.nearest_package_scope(&dirname(dir))
        } else {
            None
        };
        self.scope_cache.borrow_mut().insert(dir.to_string(), scope.clone());
        scope
    }

    fn resolve_subpath_import(&self, from: &str, spec: &str) -> Option<String> {
        let (dir, imports) = self.nearest_package_scope(&dirname(from))?;
        let (target, matched) = best_subpath_import(&imports, spec)?;
        let mut ts = Vec::new();
        subpath_targets(target, 0, &mut ts);
        ts.iter().find_map(|t| self.try_js_file(&join2(&dir, &t.replace('*', &matched))))
    }

    fn resolve_js(&self, from: &str, spec: &str) -> Res {
        if spec.starts_with('.') {
            return self.try_js_file(&join2(&dirname(from), spec)).map(Res::File).unwrap_or(Res::Unresolved);
        }
        if spec.starts_with('#') {
            if let Some(hit) = self.resolve_subpath_import(from, spec) {
                return Res::File(hit);
            }
        }
        let mut mapped = Vec::new();
        if let Some(cfg) = self.nearest_tsconfig(&dirname(from)) {
            for (pattern, targets) in &cfg.paths {
                let Some(matched) = match_star_pattern(pattern, spec) else { continue };
                let Some(targets) = targets.as_array() else { continue };
                for t in targets.iter().filter_map(|t| t.as_str()) {
                    let cand = join2(&cfg.base_dir, &t.replace('*', &matched));
                    if let Some(hit) = self.try_js_file(&cand) {
                        return Res::File(hit);
                    }
                    mapped.push(normalize(&cand));
                }
            }
            if cfg.has_base_url {
                if let Some(hit) = self.try_js_file(&join2(&cfg.base_dir, spec)) {
                    return Res::File(hit);
                }
            }
        }
        let wf_in = if !mapped.is_empty() {
            mapped
        } else if re().wayfinder_spec.is_match(spec) {
            vec![spec[2..].to_string()]
        } else {
            vec![]
        };
        if let Some(wf) = self.wayfinder(from, &wf_in) {
            return wf;
        }
        if spec.starts_with("node:") {
            return Res::Builtin;
        }
        let parts: Vec<&str> = spec.split('/').collect();
        let scoped = spec.starts_with('@');
        let pkg_name = if scoped { parts.iter().take(2).copied().collect::<Vec<_>>().join("/") } else { parts[0].to_string() };
        let sub = parts.iter().skip(if scoped { 2 } else { 1 }).copied().collect::<Vec<_>>().join("/");
        if let Some(ws) = self.workspace_pkgs.get(&pkg_name) {
            if !sub.is_empty() {
                if let Some(hit) = self.try_js_file(&join2(&ws.dir, &sub)).or_else(|| self.try_js_file(&join(&[&ws.dir, "src", &sub]))) {
                    return Res::File(hit);
                }
            }
            let exp = ws.pj.get("exports");
            let exp_entry = match exp {
                Some(Value::String(s)) => Some(Value::String(s.clone())),
                Some(e) => {
                    let dot = e.get(".");
                    let first = dot.and_then(|d| d.get("import")).filter(|v| truthy(v)).or_else(|| dot.and_then(|d| d.get("default")).filter(|v| truthy(v)));
                    match first {
                        Some(v) => Some(v.clone()),
                        None => dot.filter(|d| d.is_string()).cloned(),
                    }
                }
                None => None,
            };
            let entries = [
                ws.pj.get("source").cloned(),
                exp_entry,
                ws.pj.get("module").cloned(),
                ws.pj.get("main").cloned(),
                Some(Value::String("src/index".into())),
                Some(Value::String("index".into())),
            ];
            for e in entries.iter().flatten() {
                let Some(e) = e.as_str() else { continue };
                if let Some(hit) = self.try_js_file(&join2(&ws.dir, e)) {
                    return Res::File(hit);
                }
            }
        }
        if NODE_BUILTINS.contains(&pkg_name.as_str()) {
            return Res::Builtin;
        }
        if re().npm_name.is_match(&pkg_name) {
            return Res::External { name: pkg_name, eco: "npm".into() };
        }
        Res::Unresolved
    }

    /// Laravel Wayfinder: generated route helpers stand for named routes and controller actions.
    fn wayfinder(&self, from: &str, mapped: &[String]) -> Option<Res> {
        self.composer_roots.iter().find(|c| c.laravel && (c.dir == "." || from.starts_with(&format!("{}/", c.dir))))?;
        for m in mapped {
            let Some(w) = re().wayfinder_path.captures(m) else { continue };
            let rest = re().index_tail.replace(w.get(2).map(|x| x.as_str()).unwrap_or(""), "").to_string();
            match &w[1] {
                "wayfinder" => return Some(Res::Builtin),
                "actions" if !rest.is_empty() => return Some(Res::Wayfinder(Wayfinder::Action { cls: rest.replace('/', "\\") })),
                "routes" => return Some(Res::Wayfinder(Wayfinder::Route { prefix: rest.replace('/', ".") })),
                _ => {}
            }
        }
        None
    }

    // ---------------------------------------------------------------- Python

    fn py_roots_for(&self, from: &str, repo: Option<&str>) -> Vec<String> {
        let dir = dirname(from);
        let key = format!("{dir}|{}", repo.unwrap_or("\0null"));
        if let Some(r) = self.py_roots_cache.borrow().get(&key) {
            return r.clone();
        }
        let repo_root: Option<String> = repo.map(|r| if r == "." { String::new() } else { r.to_string() });
        let mut roots = Vec::new();
        let mut d = dir;
        loop {
            roots.push(if d == "." { String::new() } else { d.clone() });
            if repo_root.as_deref() == Some(d.as_str()) || d == "." || d.is_empty() {
                break;
            }
            d = dirname(&d);
        }
        roots.push(match repo_root.as_deref() {
            Some(r) if !r.is_empty() => format!("{r}/src"),
            _ => "src".into(),
        });
        self.py_roots_cache.borrow_mut().insert(key, roots.clone());
        roots
    }

    fn try_py_module(&self, base: &str) -> Option<String> {
        let b = base.trim_start_matches('/');
        [format!("{b}.py"), format!("{b}/__init__.py"), format!("{b}.pyi")].into_iter().find(|c| self.has(c))
    }

    /// `mod_path` (`a/b/c`) under one of `roots`: the exact module (or the names imported from it) in any root
    /// first, then its longest existing prefix.
    fn py_in_roots(&self, roots: &[String], imp: &Imp, mod_path: &str) -> Option<Res> {
        let at = |r: &str, p: &str| if r.is_empty() { p.to_string() } else { format!("{r}/{p}") };
        for r in roots {
            let base = at(r, mod_path);
            if imp.from && !imp.names.is_empty() {
                let subs: Vec<String> = imp.names.iter().filter_map(|n| self.try_py_module(&format!("{base}/{n}"))).collect();
                if !subs.is_empty() {
                    return Some(Res::Files { files: subs, names: Some(imp.names.clone()) });
                }
            }
            if let Some(hit) = self.try_py_module(&base) {
                return Some(Res::File(hit));
            }
        }
        let parts: Vec<&str> = mod_path.split('/').take(20).collect();
        for k in (1..parts.len()).rev() {
            let prefix = parts[..k].join("/");
            for r in roots {
                if let Some(h) = self.try_py_module(&at(r, &prefix)) {
                    return Some(Res::File(h));
                }
            }
        }
        None
    }

    fn resolve_py(&self, from: &str, imp: &Imp, repo: Option<&str>) -> Res {
        let spec = imp.spec.as_str();
        if spec.starts_with('.') {
            let dots = spec.chars().take_while(|&c| c == '.').count();
            let mut base = dirname(from);
            for _ in 1..dots {
                base = dirname(&base);
            }
            let rest = spec[dots..].replace('.', "/");
            let mod_base = if rest.is_empty() { base.clone() } else { join2(&base, &rest) };
            let module = if rest.is_empty() { None } else { self.try_py_module(&mod_base) };
            let subs: Vec<String> = imp.names.iter().filter_map(|n| self.try_py_module(&join2(&mod_base, n))).collect();
            if !subs.is_empty() {
                return Res::Files { files: subs, names: Some(imp.names.clone()) };
            }
            if let Some(m) = module {
                return Res::File(m);
            }
            if rest.is_empty() {
                if let Some(init) = self.try_py_module(&base) {
                    return Res::File(init);
                }
            }
            return Res::Unresolved;
        }
        let top = spec.split('.').next().unwrap_or("");
        let mod_path = spec.replace('.', "/");
        let roots = self.py_roots_for(from, repo);
        if let Some(hit) = self.py_in_roots(&roots, imp, &mod_path) {
            return hit;
        }
        // another package of this codebase, imported by its distribution's module name
        if let Some(local) = self.local_py.get(top) {
            if let Some(hit) = self.py_in_roots(local, imp, &mod_path) {
                return hit;
            }
        }
        if PY_STDLIB.split(' ').any(|s| s == top) {
            return Res::Builtin;
        }
        Res::External { name: top.to_string(), eco: "pypi".into() }
    }

    // ---------------------------------------------------------------- Go

    fn resolve_go(&self, spec: &str) -> Res {
        for (dir, module) in &self.go_mods {
            if spec == module || spec.starts_with(&format!("{module}/")) {
                let d = normalize(&join2(dir, &spec[module.len()..]));
                let key = if d.is_empty() { ".".to_string() } else { d.clone() };
                if let Some(list) = self.go_dir_files.get(&key).filter(|l| !l.is_empty()) {
                    let want = basename(&d);
                    let pref = list
                        .iter()
                        .find(|p| basename_ext(p, ".go") == want)
                        .cloned()
                        .unwrap_or_else(|| list.iter().min().unwrap().clone());
                    return Res::File(pref);
                }
                return Res::Unresolved;
            }
        }
        if !spec.split('/').next().unwrap_or("").contains('.') {
            return Res::Builtin;
        }
        Res::External { name: spec.split('/').take(3).collect::<Vec<_>>().join("/"), eco: "go".into() }
    }

    // ---------------------------------------------------------------- Rust

    fn resolve_rust(&self, from: &str, imp: &Imp) -> Res {
        let dir = dirname(from);
        let stem = basename_ext(from, ".rs");
        if imp.kind.as_deref() == Some("mod") {
            let base = if ["mod", "lib", "main"].contains(&stem) { dir.clone() } else { format!("{dir}/{stem}") };
            for c in [format!("{base}/{}.rs", imp.spec), format!("{base}/{}/mod.rs", imp.spec)] {
                if self.has(&c) {
                    return Res::File(c);
                }
            }
            return Res::Unresolved;
        }
        let segs: Vec<&str> = imp.spec.split("::").collect();
        if segs[0] == "crate" {
            let Some(cr) = self.crate_roots.iter().find(|r| from.starts_with(&format!("{r}/"))) else {
                return Res::Unresolved;
            };
            let rest: Vec<&str> = segs.iter().skip(1).take(20).copied().collect();
            for k in (1..=rest.len()).rev() {
                let b = format!("{cr}/{}", rest[..k].join("/"));
                for c in [format!("{b}.rs"), format!("{b}/mod.rs")] {
                    if self.has(&c) {
                        return Res::File(c);
                    }
                }
            }
            return Res::Unresolved;
        }
        if RUST_STD.contains(&segs[0]) {
            return Res::Builtin;
        }
        if let Some(src) = self.local_crates.get(segs[0]) {
            let rest: Vec<&str> = segs.iter().skip(1).take(20).copied().collect();
            for k in (1..=rest.len()).rev() {
                let b = format!("{src}/{}", rest[..k].join("/"));
                for c in [format!("{b}.rs"), format!("{b}/mod.rs")] {
                    if self.has(&c) {
                        return Res::File(c);
                    }
                }
            }
            for c in [format!("{src}/lib.rs"), format!("{src}/main.rs")] {
                if self.has(&c) {
                    return Res::File(c);
                }
            }
        }
        Res::External { name: segs[0].to_string(), eco: "cargo".into() }
    }

    // ---------------------------------------------------------------- JVM

    fn jvm_hit(list: &[String]) -> Res {
        if list.len() == 1 {
            Res::File(list[0].clone())
        } else {
            Res::Files { files: list.to_vec(), names: None }
        }
    }

    fn jvm_mentioned(&self, file: &SFile, pkg: &str, shadowed_by: Option<&str>) -> Vec<String> {
        let Some(names) = self.jvm_packages.get(pkg).filter(|n| !n.is_empty()) else { return vec![] };
        let Some(mentions) = file.facts.mentions.as_deref().filter(|m| !m.is_empty()) else { return vec![] };
        let imported: HashSet<&str> =
            file.facts.imports.iter().filter(|i| !i.spec.ends_with('*')).map(|i| i.spec.rsplit('.').next().unwrap_or("")).collect();
        let own = shadowed_by.and_then(|s| self.jvm_packages.get(s));
        let from_test = re().jvm_test.is_match(&file.path);
        let mut out = BTreeSet::new();
        for n in mentions.split(' ') {
            let Some(hits) = names.get(n) else { continue };
            if imported.contains(n) || own.map(|o| o.contains_key(n)).unwrap_or(false) {
                continue;
            }
            for h in hits {
                if *h != file.path && (from_test || !re().jvm_test.is_match(h)) {
                    out.insert(h.clone());
                }
            }
        }
        out.into_iter().collect()
    }

    fn resolve_jvm(&self, file: &SFile, imp: &Imp) -> Res {
        let spec = imp.spec.as_str();
        if let Some(pkg) = spec.strip_suffix(".*").filter(|p| self.jvm_packages.contains_key(*p)) {
            let shadow = if imp.implicit || Some(pkg) == file.facts.pkg.as_deref() { None } else { file.facts.pkg.as_deref() };
            let hits = self.jvm_mentioned(file, pkg, shadow);
            return if hits.is_empty() { Res::Internal } else { Self::jvm_hit(&hits) };
        }
        if imp.implicit {
            return Res::Internal;
        }
        if let Some(l) = self.jvm_index.get(spec) {
            return Self::jvm_hit(l);
        }
        if re().jvm_builtin.is_match(spec) {
            return Res::Builtin;
        }
        let parts: Vec<&str> = spec.split('.').take(20).collect();
        for k in (1..parts.len()).rev() {
            let prefix = parts[..k].join(".");
            if self.jvm_packages.contains_key(&prefix) {
                return Res::Unresolved;
            }
            if k >= 2 {
                if let Some(l) = self.jvm_index.get(&prefix) {
                    return Self::jvm_hit(l);
                }
            }
        }
        let n = 3.min(parts.len().saturating_sub(1));
        Res::External { name: parts[..n].join("."), eco: "maven".into() }
    }

    // ---------------------------------------------------------------- Swift

    fn under(p: &str, dir: &str) -> bool {
        dir == "." || p.starts_with(&format!("{dir}/"))
    }

    fn own_module(&self, file: &SFile) -> String {
        self.target_dirs
            .iter()
            .find(|d| Self::under(&file.path, d))
            .or_else(|| self.xcode_roots.iter().find(|d| Self::under(&file.path, d)))
            .cloned()
            .or_else(|| file.repo.clone().filter(|r| !r.is_empty()))
            .unwrap_or_else(|| ".".into())
    }

    fn names_in(&self, dir: &str) -> HashMap<String, Vec<String>> {
        if let Some(n) = self.swift_names.borrow().get(dir) {
            return n.clone();
        }
        let mut names: HashMap<String, Vec<String>> = HashMap::new();
        for &i in &self.swift_files {
            let f = &self.files[i];
            if Self::under(&f.path, dir) && (self.is_target.contains(dir) || !self.target_dirs.iter().any(|d| Self::under(&f.path, d))) {
                for n in &f.facts.decls {
                    names.entry(n.clone()).or_default().push(f.path.clone());
                }
            }
        }
        self.swift_names.borrow_mut().insert(dir.to_string(), names.clone());
        names
    }

    fn swift_mentioned(&self, file: &SFile, dir: &str, shadow: Option<&str>) -> Vec<String> {
        let names = self.names_in(dir);
        let Some(mentions) = file.facts.mentions.as_deref().filter(|m| !m.is_empty()) else { return vec![] };
        if names.is_empty() {
            return vec![];
        }
        let own = shadow.map(|s| self.names_in(s));
        let from_test = re().swift_test.is_match(&file.path);
        let mut out = BTreeSet::new();
        for n in mentions.split(' ') {
            let Some(hits) = names.get(n) else { continue };
            if own.as_ref().map(|o| o.contains_key(n)).unwrap_or(false) {
                continue;
            }
            for h in hits {
                if *h != file.path && (from_test || !re().swift_test.is_match(h)) {
                    out.insert(h.clone());
                }
            }
        }
        out.into_iter().collect()
    }

    fn resolve_swift(&self, file: &SFile, imp: &Imp) -> Res {
        let own = self.own_module(file);
        let link = |dir: &str| {
            let hits = self.swift_mentioned(file, dir, if dir == own { None } else { Some(&own) });
            if hits.is_empty() {
                Res::Internal
            } else {
                Res::Files { files: hits, names: None }
            }
        };
        if imp.implicit {
            return link(&own);
        }
        if let Some(d) = self.swift_modules.get(&imp.spec) {
            return link(d);
        }
        if SWIFT_SYSTEM.split(' ').any(|s| s == imp.spec) || imp.spec.starts_with('_') {
            return Res::Builtin;
        }
        if let Some(Some(d)) = self.swift_dir_by_name.get(&imp.spec) {
            return link(d);
        }
        Res::External { name: imp.spec.clone(), eco: "swiftpm".into() }
    }

    // ---------------------------------------------------------------- C#

    fn resolve_cs(&self, file: &SFile, imp: &Imp) -> Res {
        if let Some(by_name) = self.cs_types.get(&imp.spec) {
            let mut targets: OrderedMap<String, String> = OrderedMap::default();
            for (name, paths) in by_name.iter() {
                if file.facts.type_refs.contains(name) {
                    for p in paths {
                        if *p != file.path && !targets.contains(p) {
                            targets.set(p.clone(), name.clone());
                        }
                    }
                }
            }
            return if targets.is_empty() {
                Res::Unused
            } else {
                Res::Files {
                    files: targets.iter().map(|(k, _)| k.clone()).collect(),
                    names: Some(targets.iter().map(|(_, v)| v.clone()).collect()),
                }
            };
        }
        let spec = imp.spec.as_str();
        let (ns, ty) = match spec.rfind('.') {
            Some(d) => (&spec[..d], &spec[d + 1..]),
            // JavaScript's slice(0, -1) and slice(0)
            None => (spec.get(..spec.len().saturating_sub(spec.chars().last().map(|c| c.len_utf8()).unwrap_or(0))).unwrap_or(""), spec),
        };
        let declaring: Vec<String> = self
            .cs_types
            .get(ns)
            .and_then(|m| m.get(&ty.to_string()))
            .map(|l| l.iter().filter(|p| **p != file.path).cloned().collect())
            .unwrap_or_default();
        if !declaring.is_empty() {
            return Res::Files { files: declaring, names: None };
        }
        if imp.implicit || self.cs_roots.contains(spec.split('.').next().unwrap_or("")) {
            return Res::Unused;
        }
        if re().cs_builtin.is_match(spec) {
            return Res::Builtin;
        }
        Res::External { name: spec.split('.').take(2).collect::<Vec<_>>().join("."), eco: "nuget".into() }
    }

    // ---------------------------------------------------------------- generic relative

    fn resolve_relative(&self, from: &str, spec: &str, exts: &[&str]) -> Res {
        let base = normalize(&join2(&dirname(from), spec));
        for e in std::iter::once("").chain(exts.iter().copied()) {
            let c = format!("{base}{e}");
            if self.has(&c) {
                return Res::File(c);
            }
        }
        if let Some(Some(u)) = self.by_basename.get(basename(spec)) {
            return Res::File(u.clone());
        }
        Res::Unresolved
    }

    fn resolve_liquid(&self, from: &str, imp: &Imp) -> Res {
        if let Some(app) = re().shopify_app.captures(&imp.spec) {
            return Res::External { name: app[1].to_string(), eco: "shopify-app".into() };
        }
        let p = normalize(&join2(&dirname(from), &imp.spec));
        for c in [p.clone(), format!("{p}.liquid")] {
            if self.has(&c) {
                return Res::File(c);
            }
        }
        if imp.kind.as_deref() == Some("theme-block") {
            Res::Builtin
        } else {
            Res::Unresolved
        }
    }

    // ---------------------------------------------------------------- PHP

    fn composer_for(&self, p: &str) -> Option<&Composer> {
        self.composer_roots.iter().find(|c| c.dir == "." || p.starts_with(&format!("{}/", c.dir)))
    }

    fn resolve_php(&self, from: &str, imp: &Imp, repo: Option<&str>) -> Res {
        let spec = imp.spec.as_str();
        if imp.kind.as_deref() == Some("class") {
            if let Some(hit) = self.php_index.get(&spec.to_lowercase()) {
                return Res::File(hit.clone());
            }
            let c = self.composer_for(from);
            for (ns, d) in c.map(|c| c.psr4.as_slice()).unwrap_or(&[]) {
                if !ns.is_empty() && !spec.starts_with(&format!("{ns}\\")) {
                    continue;
                }
                let rest = if ns.is_empty() { spec } else { &spec[ns.len() + 1..] };
                let p = normalize(&join(&[&c.unwrap().dir, d, &format!("{}.php", rest.replace('\\', "/"))]));
                if self.has(&p) {
                    return Res::File(p);
                }
            }
            if !spec.contains('\\') || c.map(|c| c.psr4.iter().any(|(ns, _)| !ns.is_empty() && spec.starts_with(&format!("{ns}\\")))).unwrap_or(false) {
                return Res::Builtin;
            }
            let segs: Vec<&str> = spec.split('\\').collect();
            let n = if re().php_vendor.is_match(segs[0]) && segs.len() > 2 { 2 } else { 1 };
            return Res::External { name: segs[..n].join("\\"), eco: "composer".into() };
        }
        if let Some(rest) = spec.strip_prefix("@base/") {
            let base = self.composer_for(from).map(|c| c.dir.clone()).unwrap_or_else(|| match repo {
                Some(r) if !r.is_empty() && r != "." => r.to_string(),
                _ => ".".into(),
            });
            let p = normalize(&join2(&base, rest));
            return if self.has(&p) { Res::File(p) } else { Res::Unresolved };
        }
        self.resolve_relative(from, spec, &[".php"])
    }
}

/// The text between the parenthesis at `open` and its match, skipping strings.
pub fn balanced_args(src: &str, open: usize) -> &str {
    let b = src.as_bytes();
    let mut depth = 0;
    let mut i = open;
    while i < b.len() {
        let c = b[i];
        if c == b'"' {
            i += 1;
            while i < b.len() && b[i] != b'"' && b[i] != b'\n' {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            i += 1;
            continue;
        }
        if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth -= 1;
            if depth == 0 {
                return src.get(open + 1..i).unwrap_or("");
            }
        }
        i += 1;
    }
    src.get(open + 1..).unwrap_or("")
}

/// Crates defined in the codebase: the name code imports each with (its `[lib] name`, or its package name with
/// `-` read as `_`) mapped to its `src` folder. Only `[package]` manifests count; workspace roots have none.
fn local_crates(root: &Path, dirs: &[String]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for d in dirs {
        let manifest = if d == "." { root.join("Cargo.toml") } else { root.join(d).join("Cargo.toml") };
        let Ok(text) = std::fs::read_to_string(&manifest) else { continue };
        if text.len() > 1 << 20 {
            continue;
        }
        let (mut section, mut pkg, mut lib) = (String::new(), None, None);
        for line in text.lines() {
            let t = line.trim();
            if t.starts_with('[') {
                section = t.trim_matches(|c| c == '[' || c == ']').trim().to_string();
                continue;
            }
            let Some((k, v)) = t.split_once('=') else { continue };
            if k.trim() != "name" {
                continue;
            }
            let v = v.trim().trim_matches('"').to_string();
            match section.as_str() {
                "package" => pkg = Some(v),
                "lib" => lib = Some(v),
                _ => {}
            }
        }
        let Some(name) = lib.or(pkg.map(|p| p.replace('-', "_"))) else { continue };
        let src = if d == "." { "src".to_string() } else { format!("{d}/src") };
        out.entry(name).or_insert(src);
    }
    out
}

/// Python packages defined in the codebase: every folder with a `pyproject.toml`, `setup.py` or `setup.cfg` is a
/// distribution; its importable top-level modules are the folders right under it or under its `src/` that have
/// an `__init__.py`, plus the project's name with `-` read as `_` (`[project] name`, `[tool.poetry] name`,
/// `[metadata] name`, `setup(name=…)`) when such a folder holds Python files (namespace packages). Returns module →
/// the folders holding it, in path order. Test, doc and example folders are left out: every package has them.
fn local_py(root: &Path, files: &[SFile]) -> HashMap<String, Vec<String>> {
    const SKIP: [&str; 8] = ["tests", "test", "docs", "doc", "examples", "scripts", "benchmarks", "src"];
    let mut dists: Vec<String> = ["pyproject.toml", "setup.py", "setup.cfg"]
        .iter()
        .flat_map(|m| dirs_with(files, m))
        .map(|d| if d == "." { String::new() } else { d })
        .collect();
    dists.sort();
    dists.dedup();
    if dists.is_empty() {
        return HashMap::new();
    }
    let mut roots: HashSet<String> = HashSet::new();
    for d in &dists {
        roots.insert(d.clone());
        roots.insert(if d.is_empty() { "src".into() } else { format!("{d}/src") });
    }
    let parent = |p: &str| -> String {
        match p.rfind('/') {
            Some(i) => p[..i].to_string(),
            None => String::new(),
        }
    };
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let mut py_dirs: HashSet<String> = HashSet::new();
    for f in files {
        if !f.path.ends_with(".py") {
            continue;
        }
        let d = parent(&f.path);
        if basename(&f.path) == "__init__.py" {
            let up = parent(&d);
            let name = basename(&d).to_string();
            if roots.contains(&up) && !SKIP.contains(&name.as_str()) && !name.is_empty() {
                out.entry(name).or_default().push(up);
            }
        }
        py_dirs.insert(d);
    }
    let name_re = Regex::new(r#"(?m)^\s*name\s*=\s*["']([A-Za-z0-9_.\-]+)["']|setup\([^)]*?\bname\s*=\s*["']([A-Za-z0-9_.\-]+)["']"#).unwrap();
    for d in &dists {
        for m in ["pyproject.toml", "setup.cfg", "setup.py"] {
            let file = if d.is_empty() { root.join(m) } else { root.join(d).join(m) };
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            if text.len() > 1 << 20 {
                continue;
            }
            let Some(c) = name_re.captures(&text) else { continue };
            let Some(name) = c.get(1).or(c.get(2)) else { continue };
            let module = name.as_str().replace(['-', '.'], "_");
            for r in [d.clone(), if d.is_empty() { "src".into() } else { format!("{d}/src") }] {
                let at = if r.is_empty() { module.clone() } else { format!("{r}/{module}") };
                if py_dirs.contains(&at) && !SKIP.contains(&module.as_str()) {
                    out.entry(module.clone()).or_default().push(r);
                }
            }
            break;
        }
    }
    for v in out.values_mut() {
        v.sort();
        v.dedup();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, lang: &str) -> SFile {
        SFile { path: path.into(), lang: Some(lang.into()), category: "code".into(), repo: Some(".".into()), ..Default::default() }
    }
    fn imp(spec: &str) -> Imp {
        Imp { spec: spec.into(), line: 1, ..Default::default() }
    }

    #[test]
    fn star_patterns() {
        assert_eq!(match_star_pattern("@/*", "@/lib/x").as_deref(), Some("lib/x"));
        assert_eq!(match_star_pattern("exact", "exact").as_deref(), Some(""));
        assert_eq!(match_star_pattern("a/*.js", "a/b.ts"), None);
    }

    #[test]
    fn js_relative_and_external() {
        let files = vec![file("src/a.ts", "typescript"), file("src/util/index.ts", "typescript"), file("src/b.tsx", "typescript")];
        let r = Resolver::new(Path::new("/nonexistent"), &files);
        assert_eq!(r.resolve(&files[0], &imp("./util")), Res::File("src/util/index.ts".into()));
        assert_eq!(r.resolve(&files[0], &imp("./b.js")), Res::File("src/b.tsx".into()));
        assert_eq!(r.resolve(&files[0], &imp("./missing")), Res::Unresolved);
        assert_eq!(r.resolve(&files[0], &imp("react/jsx-runtime")), Res::External { name: "react".into(), eco: "npm".into() });
        assert_eq!(r.resolve(&files[0], &imp("@scope/pkg/x")), Res::External { name: "@scope/pkg".into(), eco: "npm".into() });
        assert_eq!(r.resolve(&files[0], &imp("node:fs")), Res::Builtin);
        assert_eq!(r.resolve(&files[0], &imp("path")), Res::Builtin);
    }

    #[test]
    fn tsconfig_paths_with_extends() {
        let dir = std::env::temp_dir().join(format!("wallplan-scan-ts-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("app")).unwrap();
        std::fs::write(dir.join("tsconfig.base.json"), r#"{ "compilerOptions": { "baseUrl": ".", "paths": { "@lib/*": ["lib/*"] } } }"#).unwrap();
        std::fs::write(dir.join("app/tsconfig.json"), "{ // c\n \"extends\": \"../tsconfig.base\", }").unwrap();
        let files = vec![file("tsconfig.base.json", "json"), file("app/tsconfig.json", "json"), file("app/main.ts", "typescript"), file("lib/x.ts", "typescript")];
        let r = Resolver::new(&dir, &files);
        assert_eq!(r.resolve(&files[2], &imp("@lib/x")), Res::File("lib/x.ts".into()));
        // baseUrl from the base config
        assert_eq!(r.resolve(&files[2], &imp("lib/x")), Res::File("lib/x.ts".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn package_json_imports_and_workspaces() {
        let dir = std::env::temp_dir().join(format!("wallplan-scan-pj-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("packages/ui/src")).unwrap();
        std::fs::write(dir.join("package.json"), r##"{ "name": "root", "imports": { "#lib/*": { "types": "./types/*.d.ts", "default": "./src/lib/*.js" } } }"##).unwrap();
        std::fs::write(dir.join("packages/ui/package.json"), r#"{ "name": "@acme/ui", "exports": { ".": { "import": "./src/index.ts" } } }"#).unwrap();
        let files = vec![
            file("package.json", "json"),
            file("packages/ui/package.json", "json"),
            file("src/main.ts", "typescript"),
            file("src/lib/db.ts", "typescript"),
            file("packages/ui/src/index.ts", "typescript"),
            file("packages/ui/src/button.ts", "typescript"),
        ];
        let r = Resolver::new(&dir, &files);
        assert_eq!(r.resolve(&files[2], &imp("#lib/db")), Res::File("src/lib/db.ts".into()));
        assert_eq!(r.resolve(&files[2], &imp("@acme/ui")), Res::File("packages/ui/src/index.ts".into()));
        assert_eq!(r.resolve(&files[2], &imp("@acme/ui/button")), Res::File("packages/ui/src/button.ts".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn python() {
        let files = vec![
            file("app/main.py", "python"),
            file("app/models/__init__.py", "python"),
            file("app/models/user.py", "python"),
            file("app/db.py", "python"),
        ];
        let r = Resolver::new(Path::new("/nonexistent"), &files);
        assert_eq!(r.resolve(&files[0], &Imp { from: true, names: vec!["db".into()], ..imp(".") }), Res::Files { files: vec!["app/db.py".into()], names: Some(vec!["db".into()]) });
        assert_eq!(r.resolve(&files[2], &imp("..db")), Res::File("app/db.py".into()));
        assert_eq!(r.resolve(&files[0], &imp("app.models.user")), Res::File("app/models/user.py".into()));
        assert_eq!(r.resolve(&files[0], &imp("app.models.user.Thing")), Res::File("app/models/user.py".into()));
        assert_eq!(
            r.resolve(&files[0], &Imp { from: true, names: vec!["user".into()], ..imp("app.models") }),
            Res::Files { files: vec!["app/models/user.py".into()], names: Some(vec!["user".into()]) }
        );
        assert_eq!(r.resolve(&files[0], &imp("os.path")), Res::Builtin);
        assert_eq!(r.resolve(&files[0], &imp("numpy.linalg")), Res::External { name: "numpy".into(), eco: "pypi".into() });
    }

    #[test]
    fn rust_workspace_crates_are_local() {
        let dir = std::env::temp_dir().join(format!("wallplan-scan-ws-{}", std::process::id()));
        for (p, t) in [
            ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
            ("crates/core/Cargo.toml", "[package]\nname = \"my-core\"\nversion = \"0.1.0\"\n"),
            ("crates/cli/Cargo.toml", "[package]\nname = \"my-cli\"\n\n[lib]\nname = \"clilib\"\n"),
        ] {
            std::fs::create_dir_all(dir.join(p).parent().unwrap()).unwrap();
            std::fs::write(dir.join(p), t).unwrap();
        }
        let files = vec![
            file("Cargo.toml", "toml"),
            file("crates/core/Cargo.toml", "toml"),
            file("crates/core/src/lib.rs", "rust"),
            file("crates/core/src/model.rs", "rust"),
            file("crates/cli/Cargo.toml", "toml"),
            file("crates/cli/src/lib.rs", "rust"),
        ];
        let r = Resolver::new(&dir, &files);
        assert_eq!(r.resolve(&files[5], &imp("my_core::model::Scan")), Res::File("crates/core/src/model.rs".into()));
        assert_eq!(r.resolve(&files[5], &imp("my_core::short_hash")), Res::File("crates/core/src/lib.rs".into()));
        assert_eq!(r.resolve(&files[2], &imp("clilib::run")), Res::File("crates/cli/src/lib.rs".into()));
        assert_eq!(r.resolve(&files[2], &imp("my_cli::run")), Res::External { name: "my_cli".into(), eco: "cargo".into() });
        assert_eq!(r.resolve(&files[2], &imp("serde::Serialize")), Res::External { name: "serde".into(), eco: "cargo".into() });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn python_monorepo_packages_are_local() {
        let dir = std::env::temp_dir().join(format!("wallplan-scan-py-{}", std::process::id()));
        for (p, t) in [
            ("libs/core/pyproject.toml", "[project]\nname = \"acme-core\"\n"),
            ("libs/text/pyproject.toml", "[tool.poetry]\nname = \"acme-text\"\n"),
            ("libs/ns/setup.py", "from setuptools import setup\nsetup(\n  name='acme-ns', version='1')\n"),
            ("libs/app/setup.cfg", "[metadata]\nname = acme-app\n"),
        ] {
            std::fs::create_dir_all(dir.join(p).parent().unwrap()).unwrap();
            std::fs::write(dir.join(p), t).unwrap();
        }
        let files = vec![
            file("libs/core/pyproject.toml", "toml"),
            file("libs/core/acme_core/__init__.py", "python"),
            file("libs/core/acme_core/models/base.py", "python"),
            file("libs/core/tests/__init__.py", "python"),
            file("libs/text/pyproject.toml", "toml"),
            file("libs/text/src/acme_text/__init__.py", "python"),
            file("libs/text/src/acme_text/split.py", "python"),
            file("libs/ns/setup.py", "python"),
            file("libs/ns/acme_ns/thing.py", "python"),
            file("libs/app/setup.cfg", "config"),
            file("libs/app/acme_app/__init__.py", "python"),
            file("libs/app/acme_app/main.py", "python"),
        ];
        let r = Resolver::new(&dir, &files);
        let main = &files[11];
        assert_eq!(r.resolve(main, &imp("acme_core.models.base")), Res::File("libs/core/acme_core/models/base.py".into()));
        assert_eq!(r.resolve(main, &imp("acme_core.models.base.Model")), Res::File("libs/core/acme_core/models/base.py".into()));
        assert_eq!(r.resolve(main, &imp("acme_core")), Res::File("libs/core/acme_core/__init__.py".into()));
        assert_eq!(
            r.resolve(main, &Imp { from: true, names: vec!["split".into()], ..imp("acme_text") }),
            Res::Files { files: vec!["libs/text/src/acme_text/split.py".into()], names: Some(vec!["split".into()]) }
        );
        // a namespace package (no __init__.py), found by the name in setup.py
        assert_eq!(r.resolve(main, &imp("acme_ns.thing")), Res::File("libs/ns/acme_ns/thing.py".into()));
        // tests folders aren't packages to import across the codebase; outside packages stay outside
        assert_eq!(r.resolve(main, &imp("tests.x")), Res::External { name: "tests".into(), eco: "pypi".into() });
        assert_eq!(r.resolve(main, &imp("numpy")), Res::External { name: "numpy".into(), eco: "pypi".into() });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rust_and_go() {
        let dir = std::env::temp_dir().join(format!("wallplan-scan-go-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("svc")).unwrap();
        std::fs::write(dir.join("svc/go.mod"), "module example.com/svc\n\ngo 1.22\n").unwrap();
        let files = vec![
            file("Cargo.toml", "toml"),
            file("src/lib.rs", "rust"),
            file("src/store.rs", "rust"),
            file("src/store/sqlite.rs", "rust"),
            file("svc/go.mod", "mod"),
            file("svc/main.go", "go"),
            file("svc/db/db.go", "go"),
            file("svc/db/other.go", "go"),
        ];
        let r = Resolver::new(&dir, &files);
        assert_eq!(r.resolve(&files[1], &Imp { kind: Some("mod".into()), ..imp("store") }), Res::File("src/store.rs".into()));
        assert_eq!(r.resolve(&files[2], &Imp { kind: Some("mod".into()), ..imp("sqlite") }), Res::File("src/store/sqlite.rs".into()));
        assert_eq!(r.resolve(&files[1], &imp("crate::store::sqlite::Db")), Res::File("src/store/sqlite.rs".into()));
        assert_eq!(r.resolve(&files[1], &imp("std::fs")), Res::Builtin);
        assert_eq!(r.resolve(&files[1], &imp("serde::Serialize")), Res::External { name: "serde".into(), eco: "cargo".into() });
        assert_eq!(r.resolve(&files[5], &imp("example.com/svc/db")), Res::File("svc/db/db.go".into()));
        assert_eq!(r.resolve(&files[5], &imp("fmt")), Res::Builtin);
        assert_eq!(r.resolve(&files[5], &imp("github.com/a/b/c")), Res::External { name: "github.com/a/b".into(), eco: "go".into() });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn jvm_and_csharp() {
        let mut a = file("src/main/java/com/acme/App.java", "java");
        a.facts.pkg = Some("com.acme".into());
        a.facts.mentions = Some("Repo String".into());
        let mut b = file("src/main/java/com/acme/Repo.java", "java");
        b.facts.pkg = Some("com.acme".into());
        b.facts.decls = vec!["Repo".into()];
        let mut c = file("Orders/Api.cs", "csharp");
        c.facts.namespaces = vec!["Orders.Api".into()];
        c.facts.type_refs = ["OrderService".to_string()].into_iter().collect();
        let mut d = file("Orders/Service.cs", "csharp");
        d.facts.namespaces = vec!["Orders.Domain".into()];
        d.facts.symbols = vec![wallplan_core::model::Symbol { name: "OrderService".into(), kind: "class".into(), line: 1, default: false, ..Default::default() }];
        let files = vec![a, b, c, d];
        let r = Resolver::new(Path::new("/nonexistent"), &files);
        assert_eq!(r.resolve(&files[0], &Imp { implicit: true, ..imp("com.acme.*") }), Res::File("src/main/java/com/acme/Repo.java".into()));
        assert_eq!(r.resolve(&files[0], &imp("com.acme.Repo")), Res::File("src/main/java/com/acme/Repo.java".into()));
        assert_eq!(r.resolve(&files[0], &imp("java.util.List")), Res::Builtin);
        assert_eq!(r.resolve(&files[0], &imp("org.springframework.web.Thing")), Res::External { name: "org.springframework.web".into(), eco: "maven".into() });
        assert_eq!(
            r.resolve(&files[2], &imp("Orders.Domain")),
            Res::Files { files: vec!["Orders/Service.cs".into()], names: Some(vec!["OrderService".into()]) }
        );
        assert_eq!(r.resolve(&files[2], &imp("System.Linq")), Res::Builtin);
        assert_eq!(r.resolve(&files[2], &imp("Orders.Other")), Res::Unused);
        assert_eq!(r.resolve(&files[2], &imp("Newtonsoft.Json.Linq")), Res::External { name: "Newtonsoft.Json".into(), eco: "nuget".into() });
    }

    #[test]
    fn global_usings() {
        let mut a = file("App/Globals.cs", "csharp");
        a.facts.imports = vec![Imp { global: true, ..imp("App.Shared") }];
        let b = file("App/Thing.cs", "csharp");
        let mut files = vec![file("App/App.csproj", "xml"), a, b];
        apply_global_usings(&mut files);
        assert_eq!(files[2].facts.imports.len(), 1);
        assert!(files[2].facts.imports[0].implicit);
        assert_eq!(files[1].facts.imports.len(), 1);
    }

    #[test]
    fn relative_and_css() {
        let files = vec![file("styles/main.scss", "css"), file("styles/_vars.scss", "css"), file("lib/x.rb", "ruby"), file("lib/y.rb", "ruby")];
        let r = Resolver::new(Path::new("/nonexistent"), &files);
        assert_eq!(r.resolve(&files[0], &imp("./vars")), Res::File("styles/_vars.scss".into()));
        assert_eq!(r.resolve(&files[2], &imp("./y")), Res::File("lib/y.rb".into()));
    }

    #[test]
    fn php_classes() {
        let mut ctrl = file("app/Http/Controllers/PostController.php", "php");
        ctrl.facts.classes = vec!["App\\Http\\Controllers\\PostController".into()];
        let files = vec![ctrl, file("routes/web.php", "php")];
        let r = Resolver::new(Path::new("/nonexistent"), &files);
        let k = |s: &str| Imp { kind: Some("class".into()), ..imp(s) };
        assert_eq!(r.resolve(&files[1], &k("App\\Http\\Controllers\\PostController")), Res::File(files[0].path.clone()));
        assert_eq!(r.resolve(&files[1], &k("Illuminate\\Support\\Facades\\Route")), Res::External { name: "Illuminate".into(), eco: "composer".into() });
        assert_eq!(r.resolve(&files[1], &k("Laravel\\Sanctum\\HasApiTokens")), Res::External { name: "Laravel\\Sanctum".into(), eco: "composer".into() });
        assert_eq!(r.resolve(&files[1], &k("DateTime")), Res::Builtin);
    }
}
