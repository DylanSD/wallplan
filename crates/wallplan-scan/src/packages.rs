//! Packages: the units a codebase is organised into, so a big map can be drawn as nested boxes.
//!
//! Two sources:
//!
//! 1. **Manifests** (always packages, when there is code under them): `Cargo.toml` with `[package]` or
//!    `[workspace]`, `package.json` (npm packages and workspace roots), `pyproject.toml` / `setup.py`,
//!    `go.mod`, `pom.xml`, `build.gradle(.kts)`, `*.csproj` / `*.fsproj`, `Package.swift`, `composer.json`,
//!    `pubspec.yaml`, `*.gemspec`; also each repo's own folder in a multi-repo codebase.
//! 2. **Folders** without a manifest (`folder`, or `python` when it has an `__init__.py`), chosen by size so a big repo gets a useful hierarchy rather than one
//!    package per folder. A folder (or a Python sub-package) becomes a package when
//!    - it holds at least [`MIN_FILES`] code files (all levels below it), or at least 4 spread over 3 or more
//!      sub-folders, **and**
//!    - it holds at least 1/[`FAN_OUT`] of the code of the package around it, so no package gets more than
//!      about 40 folder packages directly inside it, however big it is, **and**
//!    - the package around it holds more than [`SPLIT_ABOVE`] code files (a smaller one already fits on one
//!      board, so it isn't split further), **and**
//!    - it doesn't hold (nearly) all of the code of the package around it, 90% or more (`crates/x/src/`
//!      under the crate `crates/x`, or `src/main/java/com/acme` chains: those levels add a box and no
//!      information).
//!
//! Packages nest: `parent` is the nearest enclosing package. Each code file belongs to the deepest package
//! holding it; `files` / `loc` count those.

use crate::facts::SFile;
use crate::util::{basename, dirname};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::OnceLock;
use wallplan_core::model::{Package, ScanFile};

/// The least code a folder package holds.
pub const MIN_FILES: u64 = 8;
/// A folder package holds at least 1/FAN_OUT of the code of the package around it.
pub const FAN_OUT: u64 = 40;
/// A package is only split into folder packages when it holds more code files than this: a smaller one
/// already fits on one board.
pub const SPLIT_ABOVE: u64 = 30;

struct Re {
    toml_name: Regex,
    setup_name: Regex,
    go_module: Regex,
    pom_parent: Regex,
    pom_artifact: Regex,
    swift_name: Regex,
    gradle_root: Regex,
    pubspec_name: Regex,
}
fn re() -> &'static Re {
    static R: OnceLock<Re> = OnceLock::new();
    R.get_or_init(|| Re {
        toml_name: Regex::new(r#"(?m)^\s*name\s*=\s*["']([^"']+)["']"#).unwrap(),
        setup_name: Regex::new(r#"\bname\s*=\s*["']([^"']+)["']"#).unwrap(),
        go_module: Regex::new(r"(?m)^module\s+(\S+)").unwrap(),
        pom_parent: Regex::new(r"(?s)<parent>.*?</parent>").unwrap(),
        pom_artifact: Regex::new(r"<artifactId>\s*([^<\s]+)\s*</artifactId>").unwrap(),
        swift_name: Regex::new(r#"Package\s*\(\s*name\s*:\s*"([^"]+)""#).unwrap(),
        gradle_root: Regex::new(r#"rootProject\.name\s*=\s*["']([^"']+)["']"#).unwrap(),
        pubspec_name: Regex::new(r"(?m)^name:\s*([A-Za-z0-9_]+)").unwrap(),
    })
}

/// Manifest kinds, strongest first: when one folder has several, the first wins.
const PRIORITY: &[&str] = &["cargo", "go", "maven", "gradle", "dotnet", "swift", "python", "composer", "dart", "npm", "ruby"];

fn manifest_kind(base: &str) -> Option<&'static str> {
    Some(match base {
        "Cargo.toml" => "cargo",
        "package.json" => "npm",
        "pyproject.toml" | "setup.py" => "python",
        "go.mod" => "go",
        "pom.xml" => "maven",
        "build.gradle" | "build.gradle.kts" => "gradle",
        "Package.swift" => "swift",
        "composer.json" => "composer",
        "pubspec.yaml" => "dart",
        b if b.ends_with(".csproj") || b.ends_with(".fsproj") || b.ends_with(".vbproj") => "dotnet",
        b if b.ends_with(".gemspec") => "ruby",
        _ => return None,
    })
}

fn read_small(root: &Path, rel: &str) -> String {
    let p = root.join(rel);
    match std::fs::metadata(&p) {
        Ok(m) if m.len() <= crate::resolve::MAX_CONFIG_BYTES => std::fs::read_to_string(&p).unwrap_or_default(),
        _ => String::new(),
    }
}

/// The section of a TOML file under `[header]`, up to the next header.
fn toml_section<'a>(text: &'a str, header: &str) -> Option<&'a str> {
    let mut start = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let t = line.trim();
        if t.starts_with('[') {
            if let Some(st) = start {
                return Some(&text[st..offset]);
            }
            if t.trim_end_matches(|c: char| c != ']') == format!("[{header}]") {
                start = Some(offset + line.len());
            }
        }
        offset += line.len();
    }
    start.map(|s| &text[s..])
}

/// (kind, name) from one manifest, or None when the file isn't a package manifest after all.
fn read_manifest(root: &Path, path: &str, kind: &str) -> Option<(String, Option<String>)> {
    let name_from = |re: &Regex, t: &str| re.captures(t).map(|c| c[1].to_string());
    match kind {
        "cargo" => {
            let t = read_small(root, path);
            if let Some(sec) = toml_section(&t, "package") {
                return Some(("cargo".into(), name_from(&re().toml_name, sec)));
            }
            toml_section(&t, "workspace").map(|_| ("cargo".into(), None))
        }
        "npm" => {
            let t = read_small(root, path);
            let v: serde_json::Value = serde_json::from_str(&wallplan_core::strip_json_comments(t.trim_start_matches('\u{feff}'))).ok()?;
            if !v.is_object() {
                return None;
            }
            Some(("npm".into(), v.get("name").and_then(|n| n.as_str()).filter(|n| !n.is_empty()).map(String::from)))
        }
        "python" => {
            let t = read_small(root, path);
            let name = if path.ends_with(".toml") {
                toml_section(&t, "project").or_else(|| toml_section(&t, "tool.poetry")).and_then(|s| name_from(&re().toml_name, s))
            } else {
                name_from(&re().setup_name, &t)
            };
            Some(("python".into(), name))
        }
        "go" => {
            let t = read_small(root, path);
            let m = name_from(&re().go_module, &t)?;
            Some(("go".into(), Some(m)))
        }
        "maven" => {
            let t = read_small(root, path);
            let t = re().pom_parent.replace(&t, "");
            Some(("maven".into(), name_from(&re().pom_artifact, &t)))
        }
        "gradle" => {
            let dir = dirname(path);
            let at = |f: &str| if dir == "." { f.to_string() } else { format!("{dir}/{f}") };
            let settings = read_small(root, &at("settings.gradle")) + &read_small(root, &at("settings.gradle.kts"));
            Some(("gradle".into(), name_from(&re().gradle_root, &settings)))
        }
        "dotnet" => {
            let b = basename(path);
            Some(("dotnet".into(), Some(b[..b.rfind('.').unwrap_or(b.len())].to_string())))
        }
        "swift" => Some(("swift".into(), name_from(&re().swift_name, &read_small(root, path)))),
        "composer" => {
            let t = read_small(root, path);
            let v: serde_json::Value = serde_json::from_str(t.trim_start_matches('\u{feff}')).unwrap_or_default();
            Some(("composer".into(), v.get("name").and_then(|n| n.as_str()).map(String::from)))
        }
        "dart" => Some(("dart".into(), name_from(&re().pubspec_name, &read_small(root, path)))),
        "ruby" => {
            let b = basename(path);
            Some(("ruby".into(), Some(b.trim_end_matches(".gemspec").to_string())))
        }
        _ => None,
    }
}

/// Is `p` inside folder `dir` (`.` holds everything)?
fn inside(p: &str, dir: &str) -> bool {
    dir == "." || p.starts_with(dir) && p.as_bytes().get(dir.len()) == Some(&b'/')
}

#[derive(Default, Clone)]
struct DirStat {
    code: u64,
    kids_with_code: BTreeSet<String>,
}

struct Candidate {
    kind: String,
    name: Option<String>,
    manifest: Option<String>,
}

/// Find the packages of a codebase. `files` are the scan's files (code, config and the rest: manifests are
/// found among them, so only files git lists count).
pub fn detect_packages(root: &Path, files: &[ScanFile]) -> Vec<Package> {
    let paths: Vec<(&str, &str, Option<&str>)> = files.iter().map(|f| (f.path.as_str(), f.category.as_str(), f.repo.as_deref())).collect();
    let repos: BTreeSet<String> = files.iter().filter_map(|f| f.repo.clone()).filter(|r| r != ".").collect();
    detect(root, &paths, &repos, &[], true)
}

pub(crate) fn detect_from(root: &Path, files: &[SFile], forced: &[String], folders: bool) -> Vec<Package> {
    let paths: Vec<(&str, &str, Option<&str>)> = files.iter().map(|f| (f.path.as_str(), f.category.as_str(), f.repo.as_deref())).collect();
    let repos: BTreeSet<String> = files.iter().filter_map(|f| f.repo.clone()).filter(|r| r != ".").collect();
    detect(root, &paths, &repos, forced, folders)
}

fn detect(root: &Path, files: &[(&str, &str, Option<&str>)], repos: &BTreeSet<String>, forced: &[String], folders: bool) -> Vec<Package> {
    // code per folder, all levels below it
    let mut stats: HashMap<String, DirStat> = HashMap::new();
    for (p, cat, _) in files {
        if *cat != "code" {
            continue;
        }
        let mut d = dirname(p);
        let mut child: Option<String> = None;
        loop {
            let s = stats.entry(d.clone()).or_default();
            s.code += 1;
            if let Some(c) = child.take() {
                s.kids_with_code.insert(c);
            }
            if d == "." {
                break;
            }
            child = Some(d.clone());
            d = dirname(&d);
        }
    }
    let has_code = |d: &str| stats.get(d).map(|s| s.code > 0).unwrap_or(false);

    // 1. manifests
    let mut strong: BTreeMap<String, Candidate> = BTreeMap::new();
    for (p, _, _) in files {
        let Some(kind) = manifest_kind(basename(p)) else { continue };
        let dir = dirname(p);
        if !has_code(&dir) {
            continue;
        }
        if let Some(existing) = strong.get(&dir) {
            let rank = |k: &str| PRIORITY.iter().position(|x| *x == k).unwrap_or(99);
            if rank(&existing.kind) <= rank(kind) {
                continue;
            }
        }
        let Some((kind, name)) = read_manifest(root, p, kind) else { continue };
        strong.insert(dir, Candidate { kind, name, manifest: Some(p.to_string()) });
    }
    for r in repos {
        if has_code(r) && !strong.contains_key(r) {
            strong.insert(r.clone(), Candidate { kind: "folder".into(), name: None, manifest: None });
        }
    }
    // Python import packages (folders with an __init__.py) are grouped by the folder rule below, as `python`
    let mut py_dirs: BTreeSet<String> = BTreeSet::new();
    for (p, _, _) in files {
        if basename(p) == "__init__.py" {
            py_dirs.insert(dirname(p));
        }
    }
    for d in forced {
        let d = d.trim_matches('/').to_string();
        let d = if d.is_empty() { ".".to_string() } else { d };
        if has_code(&d) && !strong.contains_key(&d) {
            strong.insert(d, Candidate { kind: "folder".into(), name: None, manifest: None });
        }
    }

    // 2. folders, top down, so the package around each one is known when it's considered
    let mut chosen: BTreeMap<String, Candidate> = BTreeMap::new();
    let mut dirs: Vec<&String> = stats.keys().collect();
    dirs.sort_by(|a, b| depth(a).cmp(&depth(b)).then(a.cmp(b)));
    let enclosing = |chosen: &BTreeMap<String, Candidate>, d: &str| -> Option<String> {
        let mut x = d.to_string();
        while x != "." {
            x = dirname(&x);
            if chosen.contains_key(&x) {
                return Some(x);
            }
        }
        None
    };
    for d in dirs {
        if let Some(c) = strong.remove(d) {
            chosen.insert(d.clone(), c);
            continue;
        }
        if !folders || d == "." {
            continue;
        }
        let s = &stats[d];
        let around = enclosing(&chosen, d).map(|e| stats[&e].code).unwrap_or_else(|| stats.get(".").map(|s| s.code).unwrap_or(0));
        let big = s.code >= MIN_FILES || (s.kids_with_code.len() >= 3 && s.code >= 4);
        let share = s.code * FAN_OUT >= around;
        // (nearly) all of it: 90% or more
        let whole = s.code * 10 >= around * 9;
        if big && share && !whole && around > SPLIT_ABOVE {
            let kind = if py_dirs.contains(d) { "python" } else { "folder" };
            chosen.insert(d.clone(), Candidate { kind: kind.into(), name: None, manifest: None });
        }
    }

    // 3. parents, and the code each package holds directly
    let mut counts: HashMap<String, (u64, u64)> = HashMap::new();
    for (p, cat, _) in files {
        if *cat != "code" {
            continue;
        }
        let mut d = dirname(p);
        loop {
            if chosen.contains_key(&d) {
                counts.entry(d.clone()).or_default().0 += 1;
                break;
            }
            if d == "." {
                break;
            }
            d = dirname(&d);
        }
    }
    let root_name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| ".".into());
    chosen
        .iter()
        .map(|(dir, c)| {
            let parent = if dir == "." { None } else { enclosing(&chosen, dir).map(|e| format!("pkg:{e}")) };
            let (n, _) = counts.get(dir).copied().unwrap_or_default();
            let fallback = if dir == "." { root_name.clone() } else { basename(dir).to_string() };
            Package {
                id: format!("pkg:{dir}"),
                dir: dir.clone(),
                name: c.name.clone().unwrap_or(fallback),
                kind: c.kind.clone(),
                manifest: c.manifest.clone(),
                parent,
                files: n,
                loc: 0,
            }
        })
        .collect()
}

fn depth(d: &str) -> usize {
    if d == "." {
        0
    } else {
        d.matches('/').count() + 1
    }
}

/// Fill in each package's lines of code from the files it holds directly.
pub fn add_loc(packages: &mut [Package], files: &[SFile]) {
    let index: HashMap<String, usize> = packages.iter().enumerate().map(|(i, p)| (p.dir.clone(), i)).collect();
    for f in files.iter().filter(|f| f.category == "code") {
        let mut d = dirname(&f.path);
        loop {
            if let Some(&i) = index.get(&d) {
                packages[i].loc += f.loc;
                break;
            }
            if d == "." {
                break;
            }
            d = dirname(&d);
        }
    }
}

/// The package a file belongs to: the deepest one holding it.
pub fn package_of<'a>(packages: &'a [Package], path: &str) -> Option<&'a Package> {
    packages.iter().filter(|p| inside(path, &p.dir)).max_by_key(|p| if p.dir == "." { 0 } else { p.dir.len() + 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sf(path: &str, cat: &str) -> ScanFile {
        ScanFile { path: path.into(), category: cat.into(), repo: Some(".".into()), ..Default::default() }
    }

    #[test]
    fn manifests_and_folders() {
        let dir = std::env::temp_dir().join(format!("wallplan-pkgs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("crates/core")).unwrap();
        std::fs::create_dir_all(dir.join("web")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[workspace]\nmembers = [\"crates/*\"]\n").unwrap();
        std::fs::write(dir.join("crates/core/Cargo.toml"), "[package]\nname = \"core-lib\"\n\n[dependencies]\nname = \"no\"\n").unwrap();
        std::fs::write(dir.join("web/package.json"), r#"{ "name": "@acme/web" }"#).unwrap();
        let mut files = vec![sf("Cargo.toml", "config"), sf("crates/core/Cargo.toml", "config"), sf("web/package.json", "config")];
        for i in 0..5 {
            files.push(sf(&format!("crates/core/src/m{i}.rs"), "code"));
        }
        // a big plain folder inside web, and a small one
        for i in 0..30 {
            files.push(sf(&format!("web/src/components/c{i}.tsx"), "code"));
        }
        for i in 0..3 {
            files.push(sf(&format!("web/src/lib/l{i}.ts"), "code"));
        }
        files.push(sf("web/src/main.ts", "code"));
        let pkgs = detect_packages(&dir, &files);
        let by: HashMap<&str, &Package> = pkgs.iter().map(|p| (p.dir.as_str(), p)).collect();
        assert_eq!(by["."].kind, "cargo");
        assert_eq!(by["crates/core"].name, "core-lib");
        assert_eq!(by["crates/core"].parent.as_deref(), Some("pkg:."));
        assert_eq!(by["crates/core"].files, 5);
        assert_eq!(by["web"].name, "@acme/web");
        // web/src holds all of web's code: no box of its own; components is big enough, lib isn't
        assert!(!by.contains_key("web/src"));
        assert!(!by.contains_key("crates/core/src"));
        assert_eq!(by["web/src/components"].parent.as_deref(), Some("pkg:web"));
        assert_eq!(by["web/src/components"].files, 30);
        assert!(!by.contains_key("web/src/lib"));
        assert_eq!(by["web"].files, 4);
        assert_eq!(package_of(&pkgs, "web/src/lib/l0.ts").unwrap().dir, "web");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn python_packages_and_fan_out() {
        let root = Path::new("/nonexistent");
        let mut files = vec![sf("app/__init__.py", "code"), sf("app/models/__init__.py", "code")];
        let mut add = |dir: &str, n: usize| {
            for i in 0..n {
                files.push(sf(&format!("{dir}/f{i}.py"), "code"));
            }
        };
        add("app/models", 380);
        add("app/views", 100);
        add("app/utils", 9); // big enough, but 9 * 40 < the 497 files of app around it
        add("app/api", 6); // too small
        add("other", 100);
        let pkgs = detect_packages(root, &files);
        let kind = |d: &str| pkgs.iter().find(|p| p.dir == d).map(|p| p.kind.as_str());
        assert_eq!(kind("app"), Some("python"));
        assert_eq!(kind("app/models"), Some("python"));
        assert_eq!(kind("app/views"), Some("folder"));
        assert_eq!(kind("other"), Some("folder"));
        assert_eq!(kind("app/utils"), None);
        assert_eq!(kind("app/api"), None);
        assert_eq!(pkgs.iter().find(|p| p.dir == "app").unwrap().files, 1 + 9 + 6);
    }

    #[test]
    fn toml_sections() {
        let t = "[workspace]\nx=1\n[package]\nname = \"a\"\n[deps]\nname=\"b\"\n";
        assert_eq!(toml_section(t, "package"), Some("name = \"a\"\n"));
        assert!(toml_section(t, "nope").is_none());
    }
}
