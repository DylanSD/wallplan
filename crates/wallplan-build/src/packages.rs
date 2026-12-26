//! wallplan's packages: the folders, crates and modules the code is organised into. Each mapped file gets the
//! deepest package that holds it (`pkg`), and links between files add up into links between packages, so the
//! viewer can draw packages as boxes that collapse into one card. Also [`init_architecture`]: a starter
//! architecture.json made from the packages, for a map made without an agent.


use crate::names::humanize;
use crate::util::{js_str, kind_of};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use wallplan_core::model::*;

pub(crate) struct Assigned {
    pub packages: Vec<Package>,
    /// file path → package id
    pub file_pkg: HashMap<String, String>,
    /// aggregated links between packages
    pub links: Vec<GraphLink>,
    pub link_count: usize,
}

fn tidy_dir(d: &str) -> String {
    let d = d.trim().replace('\\', "/");
    let d = d.strip_prefix("./").unwrap_or(&d).trim_end_matches('/').to_string();
    if d.is_empty() {
        ".".into()
    } else {
        d
    }
}

fn parent_dir(d: &str) -> Option<&str> {
    if d == "." {
        return None;
    }
    Some(match d.rfind('/') {
        Some(i) => &d[..i],
        None => ".",
    })
}

/// The packages in play (per architecture.json `packages`), with `pkg` for every included file, counts over
/// the included files, and links between packages.
pub(crate) fn assign(
    arch: &Value,
    scan: &Scan,
    included: &[&ScanFile],
    errors: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> Assigned {
    let none = Assigned { packages: vec![], file_pkg: HashMap::new(), links: vec![], link_count: 0 };
    let mut chosen: Vec<Package> = match arch.get("packages") {
        None | Some(Value::Null) => scan.packages.clone(),
        Some(Value::String(s)) if s == "auto" => scan.packages.clone(),
        Some(Value::String(s)) if s == "off" => return none,
        Some(Value::Array(list)) if list.iter().all(Value::is_string) => {
            let by_dir: HashMap<&str, &Package> = scan.packages.iter().map(|p| (p.dir.as_str(), p)).collect();
            let mut out = vec![];
            for (i, d) in list.iter().enumerate() {
                let dir = tidy_dir(d.as_str().unwrap_or(""));
                let held = included.iter().any(|f| dir == "." || f.path.starts_with(&format!("{dir}/")));
                if !held {
                    warnings.push(format!("packages[{i}] \"{}\" holds no mapped files", js_str(Some(d))));
                }
                out.push(by_dir.get(dir.as_str()).map(|p| (*p).clone()).unwrap_or_else(|| Package {
                    id: format!("pkg:{dir}"),
                    name: if dir == "." { scan.meta.root_name.clone() } else { dir.rsplit('/').next().unwrap_or(&dir).to_string() },
                    dir,
                    kind: "folder".into(),
                    manifest: None,
                    parent: None,
                    files: 0,
                    loc: 0,
                }));
            }
            out
        }
        Some(other) => {
            errors.push(format!("packages must be \"auto\", \"off\" or a list of folders, not {}", kind_of(other)));
            return none;
        }
    };
    chosen.sort_by(|a, b| a.dir.cmp(&b.dir));
    chosen.dedup_by(|a, b| a.dir == b.dir);
    let at: HashMap<String, usize> = chosen.iter().enumerate().map(|(i, p)| (p.dir.clone(), i)).collect();
    // the deepest package whose folder holds each file
    let mut file_pkg_ix: HashMap<String, usize> = HashMap::new();
    let mut counts = vec![(0u64, 0u64); chosen.len()];
    for f in included {
        let mut d = crate::names::dirname(&f.path).to_string();
        loop {
            if let Some(&i) = at.get(&d) {
                file_pkg_ix.insert(f.path.clone(), i);
                break;
            }
            match parent_dir(&d) {
                Some(p) => d = p.to_string(),
                None => break,
            }
        }
    }
    // counts include everything below a package
    let nearest_parent = |dir: &str, keep: &dyn Fn(usize) -> bool| -> Option<usize> {
        let mut d = parent_dir(dir)?.to_string();
        loop {
            if let Some(&i) = at.get(&d) {
                if keep(i) {
                    return Some(i);
                }
            }
            d = parent_dir(&d)?.to_string();
        }
    };
    for f in included {
        let Some(&i) = file_pkg_ix.get(&f.path) else { continue };
        let mut cur = Some(i);
        while let Some(c) = cur {
            counts[c].0 += 1;
            counts[c].1 += f.loc;
            cur = nearest_parent(&chosen[c].dir, &|_| true);
        }
    }
    let kept: HashSet<usize> = (0..chosen.len()).filter(|&i| counts[i].0 > 0).collect();
    let mut packages: Vec<Package> = vec![];
    for (i, p) in chosen.iter().enumerate() {
        if !kept.contains(&i) {
            continue;
        }
        let mut p = p.clone();
        p.files = counts[i].0;
        p.loc = counts[i].1;
        p.parent = nearest_parent(&p.dir, &|j| kept.contains(&j)).map(|j| chosen[j].id.clone());
        packages.push(p);
    }
    let file_pkg: HashMap<String, String> =
        file_pkg_ix.into_iter().map(|(f, i)| (f, chosen[i].id.clone())).collect();

    // ---------- links between packages ----------
    // For a link between files in different packages, a link between each pair of their packages at the same
    // depth below the package they share, so whichever boxes are collapsed, the link is drawn between them.
    let parent_of: HashMap<&str, Option<&str>> = packages.iter().map(|p| (p.id.as_str(), p.parent.as_deref())).collect();
    let chain = |id: &str| {
        let mut out = vec![id.to_string()];
        let mut cur = parent_of.get(id).copied().flatten();
        while let Some(c) = cur {
            if out.len() > 256 {
                break;
            }
            out.push(c.to_string());
            cur = parent_of.get(c).copied().flatten();
        }
        out.reverse();
        out
    };
    let mut chains: HashMap<String, Vec<String>> = HashMap::new();
    let mut agg: BTreeMap<(String, String, String), u64> = BTreeMap::new();
    let mut order: Vec<(String, String, String)> = vec![];
    for l in scan_links(scan, &file_pkg) {
        let (pa, pb, k, w) = l;
        if pa == pb {
            continue;
        }
        let ca = chains.entry(pa.clone()).or_insert_with(|| chain(&pa)).clone();
        let cb = chains.entry(pb.clone()).or_insert_with(|| chain(&pb)).clone();
        let mut d = 0;
        while d < ca.len() && d < cb.len() && ca[d] == cb[d] {
            d += 1;
        }
        for depth in d..ca.len().min(cb.len()) {
            let key = (ca[depth].clone(), cb[depth].clone(), k.clone());
            let e = agg.entry(key.clone()).or_insert_with(|| {
                order.push(key);
                0
            });
            *e += w;
        }
    }
    let links: Vec<GraphLink> = order
        .into_iter()
        .map(|key| {
            let w = agg[&key];
            GraphLink { a: key.0, b: key.1, k: key.2, w, inferred: true, ..Default::default() }
        })
        .collect();
    let link_count = links.len();
    Assigned { packages, file_pkg, links, link_count }
}

/// File-level connections the build draws (imports and matched web requests between included files), as
/// (package a, package b, kind, weight).
fn scan_links(scan: &Scan, file_pkg: &HashMap<String, String>) -> Vec<(String, String, String, u64)> {
    let mut out = vec![];
    for e in &scan.edges {
        if let (Some(a), Some(b)) = (file_pkg.get(&e.from), file_pkg.get(&e.to)) {
            out.push((a.clone(), b.clone(), "import".to_string(), e.count.max(1)));
        }
    }
    for h in &scan.http {
        if let (Some(a), Some(b)) = (file_pkg.get(&h.from), file_pkg.get(&h.to)) {
            out.push((a.clone(), b.clone(), "http".to_string(), 1));
        }
    }
    out
}

/// The package a node stands for: when its paths are exactly one package's folder (`dir` or `dir/**`).
pub(crate) fn node_package(paths: &[String], packages: &[Package]) -> Option<String> {
    let [p] = paths else { return None };
    let dir = p.strip_suffix("/**").unwrap_or(p);
    let dir = tidy_dir(dir);
    packages.iter().find(|k| k.dir == dir).map(|k| k.id.clone())
}

// ---------------------------------------------------------------- wallplan init

fn slug(s: &str) -> String {
    let mut out: String =
        s.chars().map(|c| if c.is_ascii_alphanumeric() || "_-.".contains(c) { c.to_ascii_lowercase() } else { '-' }).collect();
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() || out == "unassigned" {
        "part".into()
    } else {
        out
    }
}

fn guess_kind(dir: &str, name: &str, kind: &str) -> &'static str {
    let words = format!("{}/{}", dir.to_lowercase(), name.to_lowercase());
    let has = |list: &[&str]| words.split(['/', '-', '_', '.']).any(|w| list.contains(&w));
    if has(&["test", "tests", "spec", "specs", "e2e", "__tests__", "testing"]) {
        "test"
    } else if has(&["scripts", "script", "tools", "bin", "cli"]) {
        "script"
    } else if has(&["infra", "deploy", "terraform", "k8s", "helm", "ops", "docker"]) {
        "infra"
    } else if has(&["web", "ui", "frontend", "client", "app", "apps", "pages", "components", "site", "www", "viewer", "mobile"]) {
        "ui"
    } else if has(&["worker", "workers", "jobs", "queue", "tasks", "cron"]) {
        "worker"
    } else if has(&["server", "api", "backend", "service", "services", "svc", "gateway"]) {
        "service"
    } else if has(&["db", "data", "models", "schema", "migrations", "store", "storage"]) {
        "data"
    } else if has(&["config", "configs", "settings"]) {
        "config"
    } else if kind == "folder" {
        "feature"
    } else {
        "library"
    }
}

struct Candidate {
    dir: String,
    name: String,
    kind: String,
    files: u64,
    loc: u64,
    package: bool,
}

/// A starter architecture.json for a map made without any agent: 3–9 top-level parts from the scan's
/// packages (or, when there are none, its top-level folders), each with a glob for its folder.
pub fn init_architecture(scan: &Scan) -> Architecture {
    let code: Vec<&ScanFile> = scan.files.iter().filter(|f| f.category == "code").collect();
    let count = |dir: &str| -> (u64, u64) {
        code.iter()
            .filter(|f| dir == "." || f.path.starts_with(&format!("{dir}/")))
            .fold((0, 0), |(n, l), f| (n + 1, l + f.loc))
    };
    let children_of = |dir: &str| -> Vec<Candidate> {
        // packages directly below `dir` (their nearest package ancestor is `dir`, or none for the root)
        let dirs: HashSet<&str> = scan.packages.iter().map(|p| p.dir.as_str()).collect();
        let mut out: Vec<Candidate> = scan
            .packages
            .iter()
            .filter(|p| p.dir != dir)
            .filter(|p| dir == "." || p.dir.starts_with(&format!("{dir}/")))
            .filter(|p| {
                let mut d = parent_dir(&p.dir);
                while let Some(x) = d {
                    if x == dir {
                        return true;
                    }
                    if dirs.contains(x) {
                        return false;
                    }
                    d = parent_dir(x);
                }
                dir == "."
            })
            .map(|p| {
                let (files, loc) = count(&p.dir);
                Candidate { dir: p.dir.clone(), name: p.name.clone(), kind: p.kind.clone(), files, loc, package: true }
            })
            .filter(|c| c.files > 0)
            .collect();
        if out.len() < 2 {
            // plain top-level folders below `dir`
            let mut by: BTreeMap<String, (u64, u64)> = BTreeMap::new();
            for f in &code {
                let rest = if dir == "." { f.path.as_str() } else { f.path.strip_prefix(&format!("{dir}/")).unwrap_or("") };
                if let Some((first, _)) = rest.split_once('/') {
                    let d = if dir == "." { first.to_string() } else { format!("{dir}/{first}") };
                    let e = by.entry(d).or_default();
                    e.0 += 1;
                    e.1 += f.loc;
                }
            }
            if by.len() > out.len() {
                out = by
                    .into_iter()
                    .map(|(d, (files, loc))| Candidate {
                        name: d.rsplit('/').next().unwrap_or(&d).to_string(),
                        dir: d,
                        kind: "folder".into(),
                        files,
                        loc,
                        package: false,
                    })
                    .collect();
            }
        }
        out
    };
    let mut parts = children_of(".");
    let total = code.len() as u64;
    // too few, or one part holding most of the code (over 60%): open up the biggest part
    for _ in 0..4 {
        parts.sort_by_key(|a| std::cmp::Reverse(a.files));
        let lopsided = parts.first().is_some_and(|b| b.files * 10 > total * 6);
        if parts.len() >= 3 && !lopsided {
            break;
        }
        let Some(big) = parts.first() else { break };
        let inner = children_of(&big.dir);
        if inner.len() < 2 {
            break;
        }
        parts.remove(0);
        parts.extend(inner);
    }
    parts.sort_by(|a, b| b.files.cmp(&a.files).then_with(|| a.dir.cmp(&b.dir)));
    let mut other = false;
    if parts.len() > 9 {
        parts.truncate(8);
        other = true;
    }
    // code outside the parts: its own folders as parts while there's room, then one part for the rest
    let covered = |parts: &[Candidate], p: &str| parts.iter().any(|c| p.starts_with(&format!("{}/", c.dir)));
    let mut extra: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let mut loose = false;
    for f in &code {
        if covered(&parts, &f.path) {
            continue;
        }
        match f.path.split_once('/') {
            Some((first, _)) => {
                let e = extra.entry(first.to_string()).or_default();
                e.0 += 1;
                e.1 += f.loc;
            }
            None => loose = true,
        }
    }
    if parts.len() + extra.len() + usize::from(loose) <= 9 {
        parts.extend(extra.into_iter().map(|(d, (files, loc))| Candidate { name: d.clone(), dir: d, kind: "folder".into(), files, loc, package: false }));
    } else if !extra.is_empty() {
        other = true;
    }
    let mut nodes: Vec<ArchNode> = vec![];
    let mut used: HashSet<String> = HashSet::new();
    let mut id_for = |s: &str| {
        let base = slug(s);
        let mut id = base.clone();
        let mut n = 2;
        while !used.insert(id.clone()) {
            id = format!("{base}-{n}");
            n += 1;
        }
        id
    };
    for c in &parts {
        let label = humanize(&c.name);
        let what = if c.package { format!("the {} package in {}/", c.kind, c.dir) } else { format!("the {}/ folder", c.dir) };
        nodes.push(ArchNode {
            id: id_for(&c.name),
            label,
            kind: guess_kind(&c.dir, &c.name, &c.kind).into(),
            summary: format!("{} files ({} lines of code) in {what}.", c.files, c.loc),
            paths: vec![format!("{}/**", c.dir)],
            ..Default::default()
        });
    }
    if other || loose {
        let (label, summary, paths) = if other {
            ("Everything else", "Code outside the parts above.", vec!["**".to_string()])
        } else {
            ("Top level", "Files at the top of the codebase, outside the folders above.", vec!["*".to_string()])
        };
        nodes.push(ArchNode {
            id: id_for(if other { "other" } else { "top-level" }),
            label: label.into(),
            kind: "library".into(),
            summary: summary.into(),
            paths,
            ..Default::default()
        });
    }
    Architecture {
        schema: None,
        project: Project { name: scan.meta.root_name.clone(), summary: String::new(), entrypoints: vec![] },
        nodes,
        packages: Some(Value::String("auto".into())),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(p: &str, loc: u64) -> ScanFile {
        ScanFile { path: p.into(), category: "code".into(), lang: Some("rust".into()), loc, ..Default::default() }
    }
    fn pkg(dir: &str, parent: Option<&str>) -> Package {
        Package {
            id: format!("pkg:{dir}"),
            dir: dir.into(),
            name: dir.rsplit('/').next().unwrap().into(),
            kind: "cargo".into(),
            manifest: None,
            parent: parent.map(|p| format!("pkg:{p}")),
            files: 0,
            loc: 0,
        }
    }
    fn scan() -> Scan {
        Scan {
            files: vec![
                file("crates/a/src/lib.rs", 10),
                file("crates/a/src/x.rs", 5),
                file("crates/b/src/lib.rs", 20),
                file("crates/c/src/main.rs", 30),
                file("build.rs", 3),
            ],
            edges: vec![
                ScanEdge { from: "crates/b/src/lib.rs".into(), to: "crates/a/src/lib.rs".into(), names: vec![], count: 2, dynamic: false },
                ScanEdge { from: "crates/c/src/main.rs".into(), to: "crates/a/src/x.rs".into(), names: vec![], count: 1, dynamic: false },
                ScanEdge { from: "crates/a/src/x.rs".into(), to: "crates/a/src/lib.rs".into(), names: vec![], count: 1, dynamic: false },
            ],
            packages: vec![pkg(".", None), pkg("crates/a", Some(".")), pkg("crates/b", Some(".")), pkg("crates/c", Some("."))],
            ..Default::default()
        }
    }

    #[test]
    fn files_get_their_deepest_package_and_links_add_up() {
        let s = scan();
        let inc: Vec<&ScanFile> = s.files.iter().collect();
        let (mut e, mut w) = (vec![], vec![]);
        let a = assign(&Value::Null, &s, &inc, &mut e, &mut w);
        assert_eq!(a.file_pkg["crates/a/src/x.rs"], "pkg:crates/a");
        assert_eq!(a.file_pkg["build.rs"], "pkg:.");
        let root = a.packages.iter().find(|p| p.dir == ".").unwrap();
        assert_eq!((root.files, root.loc), (5, 68));
        assert_eq!(a.links.len(), 2);
        assert_eq!(a.links[0].a, "pkg:crates/b");
        assert_eq!(a.links[0].w, 2);
        let off = assign(&serde_json::json!({"packages": "off"}), &s, &inc, &mut e, &mut w);
        assert!(off.packages.is_empty());
        assign(&serde_json::json!({"packages": 7}), &s, &inc, &mut e, &mut w);
        assert!(e[0].contains("packages must be"));
    }

    #[test]
    fn init_proposes_parts() {
        let a = init_architecture(&scan());
        let ids: Vec<&str> = a.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "c", "top-level"]);
        assert_eq!(a.nodes[0].paths, ["crates/a/**"]);
    }

    #[test]
    fn init_opens_a_part_holding_most_of_the_code() {
        // libs/big holds 8 of 10 files: its packages become the parts
        let mut s = scan();
        s.files = vec![
            file("libs/big/core/a.py", 1),
            file("libs/big/core/b.py", 1),
            file("libs/big/core/c.py", 1),
            file("libs/big/community/a.py", 1),
            file("libs/big/community/b.py", 1),
            file("libs/big/community/c.py", 1),
            file("libs/big/text/a.py", 1),
            file("libs/big/text/b.py", 1),
            file("tools/x.py", 1),
            file("web/x.py", 1),
        ];
        s.edges = vec![];
        s.packages = vec![pkg("libs/big", None), pkg("libs/big/core", Some("libs/big")), pkg("libs/big/community", Some("libs/big")), pkg("libs/big/text", Some("libs/big")), pkg("tools", None), pkg("web", None)];
        let a = init_architecture(&s);
        let mut ids: Vec<&str> = a.nodes.iter().map(|n| n.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, ["community", "core", "text", "tools", "web"]);
    }
}
