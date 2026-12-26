//! The scan's plain-text report, meant to be read by a person or an agent before writing architecture.json.
//! Same sections as Floorplan's scan.mjs, plus PACKAGES.

use crate::util::{pad_end, pad_start, OrderedMap};
use crate::Ctx;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use wallplan_core::fmt_num;

fn entry_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?i)(^|/)(main|index|app|server|cli|manage|wsgi|asgi|__main__|program|lib)\.(py|ts|tsx|js|mjs|go|rs|java|kt|cs|rb)$|(^|/)app/(page|layout)\.(t|j)sx?$|(^|/)cmd/[^/]+/main\.go$|(^|/)Dockerfile[^/]*$|(^|/)(docker-compose|compose)\.ya?ml$|(^|/)(cloudbuild|serverless|vercel|netlify|fly|render|app)\.(ya?ml|json|toml)$").unwrap()
    })
}

/// Entries sorted by value, biggest first, ties in insertion order (JavaScript's stable sort).
fn by_count<K: Clone + std::hash::Hash + Eq>(m: &OrderedMap<K, u64>) -> Vec<(K, u64)> {
    let mut v: Vec<(K, u64)> = m.iter().map(|(k, c)| (k.clone(), *c)).collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.1));
    v
}

/// `NOT MAPPED …`: the files the map leaves out because of their kind.
pub fn not_mapped(categories: &[&str], include: &[String]) -> (Vec<(String, u64)>, Option<String>) {
    let mut counts: OrderedMap<String, u64> = OrderedMap::default();
    for c in categories {
        if !include.iter().any(|i| i == c) {
            *counts.entry_or(c.to_string(), || 0) += 1;
        }
    }
    let mut by: Vec<(String, u64)> = counts.iter().cloned().collect();
    by.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    if by.is_empty() {
        return (by, None);
    }
    let parts: Vec<String> = by.iter().map(|(k, v)| format!("{v} {k}")).collect();
    let example = ["docs", "config"].iter().find(|k| by.iter().any(|(c, _)| c == *k)).map(|s| s.to_string()).unwrap_or_else(|| by[0].0.clone());
    let mut list: Vec<String> = include.to_vec();
    list.push(example);
    let shows = if include.is_empty() { "no".to_string() } else { include.join(" + ") };
    let hint = format!(
        " (the map shows {shows} files; to add a kind, list it in \"include\" in architecture.json, e.g. \"include\": {})",
        serde_json::to_string(&list).unwrap_or_default().replace(',', ", ")
    );
    let line = format!("NOT MAPPED  {}{hint}", parts.join(" · "));
    (by, Some(line))
}

#[derive(Default)]
struct Tree {
    children: OrderedMap<String, Tree>,
    files: u64,
    loc: u64,
}

pub(crate) fn summary(c: &Ctx) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut line = |s: String| out.push(s);
    let code: Vec<&wallplan_core::model::ScanFile> = c.scan_files.iter().filter(|f| f.category == "code").collect();
    line(format!("wallplan scan of {}  ({:.1}s) -> {}", c.root_name, c.seconds, c.out_rel));
    line(String::new());
    line(format!("REPOS ({})", c.repos.len()));
    for r in c.repos {
        let head: String = r.head.as_deref().unwrap_or("").chars().take(8).collect();
        line(format!(
            "  {} {} files  {}@{}{}{}",
            pad_end(&r.path, 40),
            pad_start(&r.files.to_string(), 6),
            r.branch.as_deref().filter(|b| !b.is_empty()).unwrap_or("-"),
            head,
            if r.worktree_of.is_some() { "  (worktree)" } else { "" },
            if !r.listed { "  ! git could not list its files" } else { "" }
        ));
    }
    let loose = c.scan_files.iter().filter(|f| f.repo.is_none()).count();
    if loose > 0 {
        line(format!("  (outside any repo){} {} files", " ".repeat(22), pad_start(&loose.to_string(), 6)));
    }
    let wts: Vec<&str> = c.skipped.iter().filter(|s| s.reason.contains("worktree")).map(|s| s.path.as_str()).collect();
    if !wts.is_empty() {
        line(format!("  skipped {} duplicate worktree(s), e.g. {}", wts.len(), wts.iter().take(3).copied().collect::<Vec<_>>().join(", ")));
    }
    let dumps: Vec<&str> = c.skipped.iter().filter(|s| s.reason.contains("data dump")).map(|s| s.path.as_str()).collect();
    if !dumps.is_empty() {
        line(format!("  skipped {} large non-git dir(s), e.g. {}", dumps.len(), dumps.iter().take(2).copied().collect::<Vec<_>>().join(", ")));
    }
    let big_configs: Vec<&str> = c.skipped.iter().filter(|s| s.reason.starts_with("config file over")).map(|s| s.path.as_str()).collect();
    if !big_configs.is_empty() {
        line(format!(
            "  didn't read {} config file(s) over 1 MB (import aliases in them aren't followed): {}",
            big_configs.len(),
            big_configs.iter().take(3).copied().collect::<Vec<_>>().join(", ")
        ));
    }
    line(String::new());
    if !c.problems.is_empty() {
        line(format!("! PROBLEMS ({}): the map will be missing files until these are fixed", c.problems.len()));
        for p in c.problems {
            line(format!("  ! {p}"));
        }
        line(String::new());
    }

    let mut by_cat: OrderedMap<String, u64> = OrderedMap::default();
    for f in c.scan_files {
        *by_cat.entry_or(f.category.clone(), || 0) += 1;
    }
    line(format!("FILES  {}", by_count(&by_cat).iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(" · ")));
    let cats: Vec<&str> = c.scan_files.iter().map(|f| f.category.as_str()).collect();
    if let (_, Some(l)) = not_mapped(&cats, &c.include) {
        line(l);
    }
    let mut by_lang: OrderedMap<String, (u64, u64)> = OrderedMap::default();
    for f in &code {
        let e = by_lang.entry_or(f.lang.clone().unwrap_or_else(|| "null".into()), || (0, 0));
        e.0 += 1;
        e.1 += f.loc;
    }
    let mut langs: Vec<(String, (u64, u64))> = by_lang.iter().cloned().collect();
    langs.sort_by_key(|a| std::cmp::Reverse(a.1 .1));
    line(format!(
        "CODE   {}",
        langs.iter().take(10).map(|(k, (n, l))| format!("{k} {n} files/{} loc", fmt_num(*l))).collect::<Vec<_>>().join(" · ")
    ));
    line(String::new());

    // directory tree of code, collapsing small dirs
    line("CODE TREE (files / loc; dirs under 2% of code collapsed)".into());
    let mut tree = Tree::default();
    for f in &code {
        let mut node = &mut tree;
        node.files += 1;
        node.loc += f.loc;
        let parts: Vec<&str> = f.path.split('/').collect();
        for part in &parts[..parts.len() - 1] {
            node = node.children.entry_or(part.to_string(), Tree::default);
            node.files += 1;
            node.loc += f.loc;
        }
    }
    let min_loc = 50f64.max(tree.loc as f64 * 0.02);
    fn print_tree(node: &Tree, prefix: &str, depth: usize, min_loc: f64, out: &mut Vec<String>) {
        let mut kids: Vec<&(String, Tree)> = node.children.iter().collect();
        kids.sort_by_key(|a| std::cmp::Reverse(a.1.loc));
        let shown: Vec<&&(String, Tree)> = kids.iter().filter(|(_, n)| n.loc as f64 >= min_loc).collect();
        for (name, n) in shown.iter().map(|x| (&x.0, &x.1)) {
            out.push(format!("{}{}  {}", pad_end(&format!("{prefix}{name}/"), 64), pad_start(&n.files.to_string(), 5), pad_start(&fmt_num(n.loc), 6)));
            if depth < 5 {
                print_tree(n, &format!("{prefix}  "), depth + 1, min_loc, out);
            }
        }
        let rest = kids.len() - shown.len();
        if rest > 0 {
            let rf: u64 = kids[shown.len()..].iter().map(|(_, n)| n.files).sum();
            out.push(format!("{prefix}… {rest} smaller dir(s), {rf} files"));
        }
    }
    print_tree(&tree, "  ", 0, min_loc, &mut out);
    let mut line = |s: String| out.push(s);
    line(String::new());

    // entrypoint candidates
    let entries: Vec<&str> =
        c.scan_files.iter().filter(|f| entry_re().is_match(&f.path) && f.path.split('/').count() <= 5).map(|f| f.path.as_str()).collect();
    line(format!("ENTRYPOINT / DEPLOY CANDIDATES ({})", entries.len()));
    for e in entries.iter().take(30) {
        line(format!("  {e}"));
    }
    if entries.len() > 30 {
        line(format!("  … {} more", entries.len() - 30));
    }
    line(String::new());

    // packages
    if !c.packages.is_empty() {
        let mut kinds: OrderedMap<String, u64> = OrderedMap::default();
        for p in c.packages {
            *kinds.entry_or(p.kind.clone(), || 0) += 1;
        }
        line(format!(
            "PACKAGES  {} ({}); files / loc include sub-packages",
            c.packages.len(),
            by_count(&kinds).iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(" · ")
        ));
        let depth_of = |p: &wallplan_core::model::Package| {
            let mut d = 0;
            let mut cur = p.parent.clone();
            while let Some(id) = cur {
                d += 1;
                cur = c.packages.iter().find(|x| x.id == id).and_then(|x| x.parent.clone());
                if d > 50 {
                    break;
                }
            }
            d
        };
        // biggest first under each parent, as a tree, at most 40 lines
        fn walk<'a>(
            pkgs: &'a [wallplan_core::model::Package],
            parent: Option<&str>,
            out: &mut Vec<&'a wallplan_core::model::Package>,
            subtotal: &HashMap<&str, u64>,
        ) {
            let mut kids: Vec<&wallplan_core::model::Package> = pkgs.iter().filter(|p| p.parent.as_deref() == parent).collect();
            kids.sort_by(|a, b| subtotal[b.id.as_str()].cmp(&subtotal[a.id.as_str()]).then(a.dir.cmp(&b.dir)));
            for k in kids {
                out.push(k);
                walk(pkgs, Some(&k.id), out, subtotal);
            }
        }
        let mut subtotal: HashMap<&str, u64> = c.packages.iter().map(|p| (p.id.as_str(), 0)).collect();
        let mut subloc: HashMap<&str, u64> = c.packages.iter().map(|p| (p.id.as_str(), 0)).collect();
        for p in c.packages {
            let mut cur = Some(p.id.as_str());
            let mut guard = 0;
            while let Some(id) = cur {
                *subtotal.get_mut(id).unwrap() += p.files;
                *subloc.get_mut(id).unwrap() += p.loc;
                cur = c.packages.iter().find(|x| x.id == id).and_then(|x| x.parent.as_deref());
                guard += 1;
                if guard > 50 {
                    break;
                }
            }
        }
        let mut ordered = Vec::new();
        walk(c.packages, None, &mut ordered, &subtotal);
        for p in ordered.iter().take(40) {
            let indent = "  ".repeat(depth_of(p) + 1);
            line(format!(
                "{}{}  {}",
                pad_end(&format!("{indent}{} [{}] {}", p.dir, p.kind, if p.name != crate::util::basename(&p.dir) { p.name.as_str() } else { "" }), 64),
                pad_start(&subtotal[p.id.as_str()].to_string(), 5),
            pad_start(&fmt_num(subloc[p.id.as_str()]), 6)
            ));
        }
        if ordered.len() > 40 {
            line(format!("  … {} more", ordered.len() - 40));
        }
        line(String::new());
    }

    // directory-level dependency clusters
    let multi = if c.repos.len() > 1 { 1 } else { 0 };
    let dir_of = |p: &str| {
        let parts: Vec<&str> = p.split('/').collect();
        let depth = (parts.len() - 1).min(3 + multi);
        let d = parts[..parts.len() - 1].iter().take(depth).copied().collect::<Vec<_>>().join("/");
        if d.is_empty() {
            ".".to_string()
        } else {
            d
        }
    };
    let mut dir_edges: OrderedMap<String, u64> = OrderedMap::default();
    for e in c.edges {
        let (a, b) = (dir_of(&e.from), dir_of(&e.to));
        if a == b {
            continue;
        }
        *dir_edges.entry_or(format!("{a} -> {b}"), || 0) += e.count;
    }
    line(format!("IMPORT EDGES  {} file->file resolved, {} unresolved. Heaviest directory->directory:", c.edges.len(), c.unresolved));
    for (k, v) in by_count(&dir_edges).iter().take(25) {
        line(format!("  {}  {k}", pad_start(&v.to_string(), 5)));
    }
    line(String::new());
    for a in c.nuxt {
        let how = if a.source == ".nuxt" {
            "from .nuxt/components.d.ts and .nuxt/imports.d.ts".to_string()
        } else {
            format!(
                "{}from Nuxt's folder conventions (components/, composables/, utils/), since .nuxt/ has no {}name lists until the app has been built or started once",
                if a.source == "mixed" { "partly " } else { "" },
                if a.source == "mixed" { "complete " } else { "" }
            )
        };
        line(format!("NUXT  {}: {} file(s) linked to the components and composables they use without importing them ({} links), {how}", a.dir, a.files, a.links));
        line(String::new());
    }

    line(format!("HTTP  {} route definitions, {} call->route matches (cross-file links not visible to imports)", c.routes.len(), c.http.len()));
    let mut http_dir: OrderedMap<String, u64> = OrderedMap::default();
    for h in c.http {
        *http_dir.entry_or(format!("{} -> {}", dir_of(&h.from), dir_of(&h.to)), || 0) += 1;
    }
    for (k, v) in by_count(&http_dir).iter().take(12) {
        line(format!("  {}  {k}", pad_start(&v.to_string(), 5)));
    }
    line(String::new());

    let laravel: Vec<&crate::routes::ORoute> = c.routes.iter().filter(|r| r.framework.as_deref() == Some("laravel")).collect();
    if !laravel.is_empty() {
        let mut route_files: Vec<String> = Vec::new();
        for r in &laravel {
            let f = r.def_file.clone().unwrap_or_else(|| r.file.clone());
            if !route_files.contains(&f) {
                route_files.push(f);
            }
        }
        line(format!(
            "LARAVEL  {} endpoints from {} route file(s), {} answered by controller methods (their endpoints sit in the controller's file)",
            laravel.len(),
            route_files.len(),
            laravel.iter().filter(|r| r.def_file.is_some()).count()
        ));
        line(format!("  {} Wayfinder call(s) matched to endpoints · {} Inertia page(s) linked to the endpoint that opens them", c.wayfinder_links, c.inertia_pages));
        let loose = crate::routes::unloaded_route_files(c.files, &route_files);
        if !loose.is_empty() {
            line(format!(
                "  route files nothing loads (their addresses may be missing a prefix): {}{}",
                loose.iter().take(6).cloned().collect::<Vec<_>>().join(", "),
                if loose.len() > 6 { " …" } else { "" }
            ));
        }
        line(String::new());
    }

    // Firebase Cloud Functions
    let fb: Vec<&crate::facts::RouteDef> = c.files.iter().flat_map(|f| f.facts.routes.iter().filter(|r| r.framework.as_deref() == Some("firebase"))).collect();
    let triggers: Vec<(&serde_json::Value, &str)> = c.files.iter().flat_map(|f| f.facts.triggers.iter().map(move |t| (t, f.path.as_str()))).collect();
    if !fb.is_empty() || !triggers.is_empty() {
        let callable = fb.iter().filter(|r| r.method == "CALL").count();
        line(format!("FIREBASE FUNCTIONS  {callable} callable, {} onRequest, {} background", fb.len() - callable, triggers.len()));
        if !triggers.is_empty() {
            line("  background (schedules and triggers; place them in a worker node):".into());
            for (t, file) in triggers.iter().take(20) {
                line(trigger_line(t, Some(file)));
            }
            if triggers.len() > 20 {
                line(format!("    … {} more", triggers.len() - 20));
            }
        }
        line(String::new());
    }

    if !c.edge_functions.is_empty() {
        let n: usize = c.edge_functions.iter().map(|x| x.routes).sum();
        line(format!(
            "SUPABASE EDGE FUNCTIONS  {} function(s), {n} endpoint(s) under /functions/v1: {}{}",
            c.edge_functions.len(),
            c.edge_functions.iter().take(8).map(|x| x.name.clone()).collect::<Vec<_>>().join(", "),
            if c.edge_functions.len() > 8 { " …" } else { "" }
        ));
        line(String::new());
    }

    let s = c.serverless;
    if !s.configs.is_empty() {
        let signed_in = s.routes.iter().filter(|r| r.auth.as_ref().map(crate::util::truthy).unwrap_or(false)).count();
        line(format!(
            "SERVERLESS  {} endpoints from {} config file(s) ({}{}), {signed_in} behind an authorizer or API key, {} background",
            s.routes.len(),
            s.configs.len(),
            s.configs.iter().take(4).cloned().collect::<Vec<_>>().join(", "),
            if s.configs.len() > 4 { " …" } else { "" },
            s.triggers.len()
        ));
        if !s.unresolved.is_empty() {
            line(format!(
                "  {} function(s) whose handler file wasn't found, so their endpoints aren't on the map: {}{}",
                s.unresolved.len(),
                s.unresolved.iter().take(5).map(|(n, h, _)| format!("{n} ({h})")).collect::<Vec<_>>().join(", "),
                if s.unresolved.len() > 5 { " …" } else { "" }
            ));
        }
        if !s.triggers.is_empty() {
            line("  background (schedules, queues, streams, buckets; place them in a worker node):".into());
            for t in s.triggers.iter().take(20) {
                line(trigger_line(t, None));
            }
            if s.triggers.len() > 20 {
                line(format!("    … {} more", s.triggers.len() - 20));
            }
        }
        line(String::new());
    }

    let mut top_ext: Vec<&wallplan_core::model::External> = c.externals.iter().collect();
    top_ext.sort_by_key(|a| std::cmp::Reverse(a.files));
    top_ext.truncate(25);
    line(format!("EXTERNAL PACKAGES (top {} by importing files)", top_ext.len()));
    line(format!("  {}", top_ext.iter().map(|e| format!("{}({})", e.id, e.files)).collect::<Vec<_>>().join("  ")));
    let mut hosts: OrderedMap<String, u64> = OrderedMap::default();
    for f in c.files {
        for h in &f.facts.hosts {
            *hosts.entry_or(h.host.clone(), || 0) += 1;
        }
    }
    if !hosts.is_empty() {
        line("EXTERNAL HOSTS called from code".into());
        line(format!("  {}", by_count(&hosts).iter().take(20).map(|(h, n)| format!("{h}({n})")).collect::<Vec<_>>().join("  ")));
    }
    line(String::new());
    let mut big: Vec<&&wallplan_core::model::ScanFile> = code.iter().filter(|f| f.loc > 1500).collect();
    big.sort_by_key(|a| std::cmp::Reverse(a.loc));
    if !big.is_empty() {
        line("LARGEST FILES".into());
        for f in big.iter().take(10) {
            line(format!("  {}  {}", pad_start(&fmt_num(f.loc), 6), f.path));
        }
        line(String::new());
    }
    let mut unread: Vec<&crate::facts::SFile> = c.files.iter().filter(|f| f.too_large).collect();
    unread.sort_by_key(|a| std::cmp::Reverse(a.bytes));
    if !unread.is_empty() {
        line(format!(
            "NOT READ  {} file(s) over {} KB: on the map, but their imports, endpoints, requests and secrets weren't checked. Re-run the scan with --max-file-kb <bigger> to read them.",
            unread.len(),
            fmt_num(c.max_bytes / 1024)
        ));
        for f in unread.iter().take(15) {
            line(format!("  {} KB  {}", pad_start(&fmt_num((f.bytes as f64 / 1024.0).round() as u64), 6), f.path));
        }
        if unread.len() > 15 {
            line(format!("  … {} more", unread.len() - 15));
        }
        line(String::new());
    }
    line("Next: explore the entrypoints, then write architecture.json in the map folder (or run `wallplan init`) and run `wallplan build`.".into());
    let _ = HashSet::<()>::new();
    let _ = c.root;
    out.join("\n")
}

fn trigger_line(t: &serde_json::Value, file: Option<&str>) -> String {
    let s = |k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let what = t.get("what").and_then(|v| v.as_str()).map(|w| format!(" \"{w}\"")).unwrap_or_default();
    let file = file.map(String::from).unwrap_or_else(|| s("file"));
    let ln = t.get("line").and_then(|v| v.as_u64()).unwrap_or(0);
    format!("    {}  {}{what}  {file}:{ln}", s("name"), s("on"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn not_mapped_line() {
        let (by, l) = not_mapped(&["code", "docs", "log", "log"], &["code".to_string()]);
        assert_eq!(by[0], ("log".to_string(), 2));
        assert_eq!(
            l.unwrap(),
            "NOT MAPPED  2 log · 1 docs (the map shows code files; to add a kind, list it in \"include\" in architecture.json, e.g. \"include\": [\"code\", \"docs\"])"
        );
    }
}
