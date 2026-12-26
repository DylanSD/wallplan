use super::*;
use crate::synth::{random_graph, Rng};
use std::collections::{HashMap, HashSet};
use wallplan_core::model::{Graph, GraphFile, GraphLink, GraphNode, Package};


fn node(id: &str, parent: Option<&str>, kind: &str) -> GraphNode {
    GraphNode { id: id.into(), parent: parent.map(String::from), label: id.to_uppercase(), kind: kind.into(), ..Default::default() }
}

fn file(p: &str, n: &str) -> GraphFile {
    GraphFile { p: p.into(), n: n.into(), l: "python".into(), loc: 10, name: p.rsplit('/').next().unwrap().into(), ..Default::default() }
}

fn link(a: &str, b: &str, w: u64) -> GraphLink {
    GraphLink { a: a.into(), b: b.into(), k: "import".into(), w, ..Default::default() }
}

/// Checks every rule of VIEW.md on a tree; returns problems.
pub(crate) fn check(g: &Graph, tree: &[TreeItem], m: usize) -> Vec<String> {
    let mut p = vec![];
    let mut seen: HashSet<&str> = HashSet::new();
    let mut kids: HashMap<&str, u32> = HashMap::new();
    for (i, t) in tree.iter().enumerate() {
        if !seen.insert(&t.reference) {
            p.push(format!("duplicate ref {}", t.reference));
        }
        match &t.parent {
            None if i != 0 => p.push(format!("{} has no parent", t.reference)),
            Some(par) if !seen.contains(par.as_str()) => p.push(format!("{} comes before its parent {par}", t.reference)),
            Some(par) => *kids.entry(par.as_str()).or_default() += 1,
            None => {}
        }
        if t.children as usize > m {
            p.push(format!("{} has {} children", t.reference, t.children));
        }
        if t.kind == "group" && t.children < 2 {
            p.push(format!("group {} holds {} item(s)", t.reference, t.children));
        }
    }
    for t in tree {
        if kids.get(t.reference.as_str()).copied().unwrap_or(0) != t.children {
            p.push(format!("{} says {} children", t.reference, t.children));
        }
    }
    let mut count: HashMap<&str, usize> = HashMap::new();
    for t in tree {
        *count.entry(t.reference.as_str()).or_default() += 1;
    }
    for f in &g.files {
        let n = count.get(format!("f:{}", f.p).as_str()).copied().unwrap_or(0);
        if n != 1 {
            p.push(format!("file {} appears {n} times", f.p));
        }
    }
    let routes: HashSet<String> = tree.iter().filter(|t| t.kind == "route").map(|t| t.reference.clone()).collect();
    for i in 0..g.routes.len() {
        if !routes.contains(&format!("r:{i}")) {
            p.push(format!("route r:{i} missing"));
        }
    }
    if routes.len() != g.routes.len() {
        p.push("extra routes".into());
    }
    let files_root = tree.first().map_or(0, |t| t.files);
    if files_root != g.files.len() as u64 {
        p.push(format!("root counts {files_root} files of {}", g.files.len()));
    }
    p
}

#[test]
fn every_level_within_the_limit_property() {
    for seed in 0..40u64 {
        let files = [5, 30, 120, 600, 2000][seed as usize % 5];
        let g = random_graph(seed, files, files * 3);
        for m in [2, 3, 5, 7, 12] {
            for connections in [true, false] {
                let o = TreeOptions { max_per_level: m, connections };
                let t = build_tree(&g, &o);
                let problems = check(&g, &t, m);
                assert!(problems.is_empty(), "seed {seed} m {m} connections {connections}: {:?}", &problems[..problems.len().min(5)]);
            }
        }
    }
}

#[test]
fn deterministic_and_stable() {
    let g = random_graph(7, 3000, 9000);
    let o = TreeOptions::default();
    let a = serde_json::to_string(&build_tree(&g, &o)).unwrap();
    let b = serde_json::to_string(&build_tree(&g, &o)).unwrap();
    assert_eq!(a, b, "same input, same tree");
    // the same graph with its links in another order: same tree
    let mut g2 = g.clone();
    g2.links.reverse();
    assert_eq!(a, serde_json::to_string(&build_tree(&g2, &o)).unwrap());

    // one file more / one file less in the big flat folder: most group refs survive
    let refs = |t: &[TreeItem]| -> HashSet<String> { t.iter().filter(|x| x.kind == "group").map(|x| x.reference.clone()).collect() };
    let before = refs(&build_tree(&g, &o));
    let mut added = g.clone();
    let owner = g.files.iter().find(|f| f.p.starts_with("wide/flat/")).unwrap().n.clone();
    added.files.push(file("wide/flat/zz_new.py", &owner));
    added.links.push(link("f:wide/flat/zz_new.py", &format!("f:{}", g.files[0].p), 1));
    let mut removed = g.clone();
    let gone = removed.files.iter().position(|f| f.p.starts_with("wide/flat/")).unwrap();
    let gone_p = format!("f:{}", removed.files.remove(gone).p);
    removed.links.retain(|l| l.a != gone_p && l.b != gone_p);
    removed.routes.retain(|r| format!("f:{}", r.f) != gone_p);
    for (what, g3) in [("added", added), ("removed", removed)] {
        let after = refs(&build_tree(&g3, &o));
        let kept = before.intersection(&after).count() as f64 / before.len() as f64;
        println!("one file {what}: {:.1}% of {} group refs kept", kept * 100.0, before.len());
        assert!(kept > 0.6, "{what}: only {:.1}% of group refs kept", kept * 100.0);
    }
}

#[test]
fn connections_group_cliques() {
    // 40 files in one folder, 4 import cliques of 10 (file i belongs to clique i % 4, so the names interleave)
    let mut g = Graph { project: serde_json::json!({ "name": "Cliques" }), ..Default::default() };
    g.nodes.push(node("app", None, "service"));
    g.nodes.push(node("other", None, "ui"));
    g.files.push(file("web/index.js", "other"));
    for i in 0..40 {
        g.files.push(file(&format!("app/m{i:02}.py"), "app"));
    }
    for i in 0..40 {
        for j in 0..40 {
            if i != j && i % 4 == j % 4 {
                g.links.push(link(&format!("f:app/m{i:02}.py"), &format!("f:app/m{j:02}.py"), 1));
            }
        }
    }
    // a few links across cliques, which must not merge them
    g.links.push(link("f:app/m00.py", "f:app/m01.py", 1));
    g.links.push(link("f:app/m02.py", "f:app/m03.py", 1));
    let t = build_tree(&g, &TreeOptions::default());
    assert!(check(&g, &t, 7).is_empty());
    let kids: Vec<&TreeItem> = t.iter().filter(|x| x.parent.as_deref() == Some("n:app")).collect();
    assert_eq!(kids.len(), 4, "{kids:#?}");
    let leaves = |r: &str| -> HashSet<usize> {
        let mut out = HashSet::new();
        let mut stack = vec![r.to_string()];
        while let Some(x) = stack.pop() {
            for c in t.iter().filter(|c| c.parent.as_deref() == Some(x.as_str())) {
                stack.push(c.reference.clone());
            }
            if let Some(p) = x.strip_prefix("f:app/m") {
                out.insert(p[..2].parse().unwrap());
            }
        }
        out
    };
    let mut cliques: Vec<usize> = vec![];
    for k in &kids {
        assert_eq!(k.kind, "group");
        let l = leaves(&k.reference);
        assert_eq!(l.len(), 10, "{}: {l:?}", k.label);
        let c = *l.iter().next().unwrap() % 4;
        assert!(l.iter().all(|i| i % 4 == c), "{} mixes cliques: {l:?}", k.label);
        cliques.push(c);
        assert_eq!(k.style.as_deref(), Some("anchor"), "{}", k.label);
        assert!(k.label.ends_with("and 8 more"), "{}", k.label);
    }
    cliques.sort();
    assert_eq!(cliques, vec![0, 1, 2, 3]);
}

#[test]
fn folders_chains_and_labels() {
    let mut g = Graph { project: serde_json::json!({ "name": "Shop" }), ..Default::default() };
    g.nodes.push(node("api", None, "service"));
    g.packages.push(Package { id: "pkg:api".into(), dir: "api".into(), name: "api".into(), kind: "npm".into(), manifest: None, parent: None, files: 0, loc: 0 });
    for f in ["api/src/app/core/a.ts", "api/src/app/core/b.ts", "api/src/app/core/c.ts", "api/routes/x.ts", "api/routes/y.ts", "api/main.ts"] {
        g.files.push(file(f, "api"));
    }
    let t = build_tree(&g, &TreeOptions::default());
    assert!(check(&g, &t, 7).is_empty());
    let by: HashMap<&str, &TreeItem> = t.iter().map(|x| (x.reference.as_str(), x)).collect();
    // the node is made of one package: the package's contents sit right under the node
    assert!(!by.contains_key("pkg:api"));
    let core = by["d:n:api|api/src/app/core"];
    assert_eq!(core.parent.as_deref(), Some("n:api"));
    assert_eq!(core.label, "src/app/core/");
    assert_eq!(by["d:n:api|api/routes"].label, "routes/");
    assert_eq!(by["f:api/main.ts"].parent.as_deref(), Some("n:api"));
    assert_eq!(t[0].kind, "root");
}

#[test]
fn wide_folder_is_fast_and_bounded() {
    // 50,000 files directly in one folder, sparse imports
    let mut g = Graph { project: serde_json::json!({ "name": "Wide" }), ..Default::default() };
    g.nodes.push(node("big", None, "library"));
    let mut r = Rng::new(3);
    for i in 0..50_000 {
        g.files.push(file(&format!("big/f{i:05}.py"), "big"));
    }
    for i in 0..150_000 {
        let a = i % 50_000;
        let b = (a + 1 + r.below(50)) % 50_000;
        g.links.push(link(&format!("f:big/f{a:05}.py"), &format!("f:big/f{b:05}.py"), 1));
    }
    let t0 = std::time::Instant::now();
    let t = build_tree(&g, &TreeOptions::default());
    let secs = t0.elapsed().as_secs_f64();
    let s = tree_stats(&t);
    println!("50k files in one folder: {secs:.2}s, {} groups, depth {}", s.groups, s.depth);
    // the sizes on the way down the biggest branch
    let mut cur = "n:big".to_string();
    loop {
        let mut kids: Vec<&TreeItem> = t.iter().filter(|x| x.parent.as_deref() == Some(cur.as_str())).collect();
        if kids.is_empty() {
            break;
        }
        kids.sort_by_key(|k| std::cmp::Reverse(k.files));
        println!("  {cur}: {:?}", kids.iter().map(|k| k.files).collect::<Vec<_>>());
        cur = kids[0].reference.clone();
    }
    assert!(check(&g, &t, 7).is_empty());
    assert!(s.max_children <= 7);
}

#[test]
fn roles_at_the_top() {
    let mut g = Graph { project: serde_json::json!({ "name": "Many" }), ..Default::default() };
    for (i, k) in ["ui", "ui", "service", "service", "worker", "library", "test", "script", "external", "external"].iter().enumerate() {
        g.nodes.push(node(&format!("n{i}"), None, k));
        g.files.push(file(&format!("n{i}/a.py"), &format!("n{i}")));
    }
    let t = build_tree(&g, &TreeOptions::default());
    assert!(check(&g, &t, 7).is_empty());
    let top: Vec<&TreeItem> = t.iter().filter(|x| x.parent.as_deref() == Some("root")).collect();
    assert!(top.iter().any(|x| x.reference == "g:root|role:apps" && x.label == "Apps people use"));
    // only as many roles become groups as the level needs (biggest first; here all have two parts)
    assert!(top.iter().any(|x| x.reference == "g:root|role:background"));
    assert!(!top.iter().any(|x| x.reference == "g:root|role:outside"));
    assert!(top.iter().any(|x| x.reference == "n:n8"));
    assert_eq!(top.len(), 7);
    assert_eq!(t.iter().find(|x| x.reference == "n:n8").unwrap().kind, "external");
}

#[test]
fn a_lopsided_top_is_balanced() {
    // like langchain: 9 parts, 7 of them libraries holding nearly all the code
    let mut g = Graph { project: serde_json::json!({ "name": "Mono" }), ..Default::default() };
    let parts = [("community", "library", 40), ("lang", "library", 30), ("core", "library", 8), ("partners", "feature", 8), ("cli", "script", 3), ("docs", "library", 2), ("tests", "test", 2), ("text", "library", 1), ("other", "library", 1)];
    for (id, kind, n) in parts {
        g.nodes.push(node(id, None, kind));
        for j in 0..n {
            g.files.push(file(&format!("{id}/f{j}.py"), id));
        }
    }
    let t = build_tree(&g, &TreeOptions::default());
    assert!(check(&g, &t, 7).is_empty());
    let top: Vec<&TreeItem> = t.iter().filter(|x| x.parent.as_deref() == Some("root")).collect();
    let total: u64 = top.iter().map(|x| x.files).sum();
    assert!(top.len() >= 3 && top.len() <= 7);
    // no role group swallowing the libraries; the biggest card is the biggest part itself
    assert!(top.iter().all(|x| !x.reference.contains("role:")), "{top:#?}");
    assert_eq!(top.iter().map(|x| x.files).max().unwrap(), 40);
    assert!(top.iter().all(|x| x.files * 10 <= total * 6));
    // the smallest parts share one group, named by its members
    let g3: Vec<&&TreeItem> = top.iter().filter(|x| x.kind == "group").collect();
    assert_eq!(g3.len(), 1);
    assert_eq!(g3[0].children, 3);
    assert_eq!(g3[0].style.as_deref(), Some("anchor"));
}

#[test]
fn view_options_are_checked() {
    assert_eq!(view_options(&serde_json::json!({})).unwrap(), TreeOptions::default());
    assert_eq!(view_options(&serde_json::json!({"view": {"maxPerLevel": 5, "grouping": "folders"}})).unwrap(), TreeOptions { max_per_level: 5, connections: false });
    assert!(view_options(&serde_json::json!({"view": {"maxPerLevel": 1}})).is_err());
    assert!(view_options(&serde_json::json!({"view": {"grouping": "magic"}})).is_err());
}

#[test]
fn runs_and_ranges() {
    assert_eq!(runs(&[1, 100], 2), vec![0..1, 1..2]);
    assert_eq!(runs(&[1; 10], 3).len(), 3);
    assert!(runs(&[5, 1, 1, 1, 1, 1, 1, 1, 1], 7).len() <= 7);
    assert_eq!(name_range("alpha.py", "foo.py"), "a–f");
    assert_eq!(name_range("search.py", "setup.py"), "sea–set");
    assert_eq!(name_range("test_abc.py", "test_xyz.py"), "test_a–test_x");
}

#[test]
fn level_sizes() {
    assert_eq!(level_size(8, 7), 7);
    assert_eq!(level_size(49, 7), 7);
    assert_eq!(level_size(50, 7), 49);
    assert_eq!(level_size(50_000, 7), 16_807);
}

#[test]
#[ignore]
fn print_deepest_branch() {
    let g = random_graph(42, 200_000, 1_000_000);
    let t = build_tree(&g, &TreeOptions::default());
    let parent: HashMap<&str, Option<&str>> = t.iter().map(|x| (x.reference.as_str(), x.parent.as_deref())).collect();
    let by: HashMap<&str, &TreeItem> = t.iter().map(|x| (x.reference.as_str(), x)).collect();
    let depth = |r: &str| {
        let mut d = 0;
        let mut x = parent[r];
        while let Some(p) = x {
            d += 1;
            x = parent[p];
        }
        d
    };
    let deepest = t.iter().max_by_key(|x| depth(&x.reference)).unwrap();
    let mut x = Some(deepest.reference.as_str());
    while let Some(r) = x {
        let it = by[r];
        println!("{:>8} files {:>2} kids  {:<8} {}  [{}]", it.files, it.children, it.kind, it.label, &r[..r.len().min(60)]);
        x = parent[r];
    }
}

#[test]
fn labels_read_well() {
    assert!(is_placeholder("__package_name__") && is_placeholder("{{cookiecutter.app}}") && is_placeholder("${name}"));
    assert!(!is_placeholder("__init__") && !is_placeholder("__pycache__") && !is_placeholder("src") && !is_placeholder("____"));
    assert_eq!(dir_label("templates/__app_name__"), "template (templates/__app_name__)");
    assert_eq!(dir_label("routes"), "routes/");
    assert!(is_index_file("__init__.py") && is_index_file("index.ts") && is_index_file("mod.rs") && !is_index_file("indexer.py"));
}
