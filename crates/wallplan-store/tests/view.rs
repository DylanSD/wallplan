//! The grouped view: link lifting against a brute-force lifting, view state across rebuilds, user data on
//! group refs, and (ignored by default; `cargo test --release -p wallplan-store --test view -- --ignored
//! --nocapture`) the 200k-file / 1M-link timings.

use std::collections::{HashMap, HashSet};
use wallplan_build::synth::{random_graph, Rng};
use wallplan_build::{build_tree, TreeOptions};
use wallplan_core::model::{Graph, GraphLink};
use wallplan_store::Store;

fn with_tree(mut g: Graph) -> Graph {
    g.tree = build_tree(&g, &TreeOptions::default());
    g
}

fn import(s: &mut Store, g: &Graph) {
    let bytes = wallplan_build::write_graph_ndjson(g, Vec::new()).unwrap();
    let st = s.import_graph(std::io::Cursor::new(bytes)).unwrap();
    assert_eq!(st.tree as usize, g.tree.len());
}

/// Graph refs as the store names them (`r:<index>` → `r:<METHOD /path>`; route paths are unique here).
fn canon(g: &Graph, r: &str) -> String {
    if let Some(i) = r.strip_prefix("r:").and_then(|i| i.parse::<usize>().ok()) {
        let rt = &g.routes[i];
        return format!("r:{} {}", rt.m, rt.p);
    }
    r.to_string()
}

type Agg = HashMap<(String, String, String), (u64, u64)>;

/// Lifting by walking up from each link end to the first visible card.
fn brute(g: &Graph, root: Option<&str>, open: &[String]) -> (HashSet<String>, Agg) {
    let parent: HashMap<String, Option<String>> = g.tree.iter().map(|t| (canon(g, &t.reference), t.parent.clone())).collect();
    let mut kids: HashMap<String, Vec<String>> = HashMap::new();
    for t in &g.tree {
        if let Some(p) = &t.parent {
            kids.entry(p.clone()).or_default().push(canon(g, &t.reference));
        }
    }
    let root = root.unwrap_or("root").to_string();
    let open: HashSet<&String> = open.iter().collect();
    let mut visible: HashSet<String> = HashSet::new();
    let mut stack: Vec<String> = kids.get(&root).cloned().unwrap_or_default();
    while let Some(x) = stack.pop() {
        if open.contains(&x) {
            stack.extend(kids.get(&x).cloned().unwrap_or_default());
        }
        visible.insert(x);
    }
    let lift = |r: &str| -> Option<String> {
        let mut x = Some(r.to_string());
        while let Some(c) = x {
            if c == root {
                return None;
            }
            if visible.contains(&c) {
                return Some(c);
            }
            x = parent.get(&c).cloned().flatten();
        }
        None
    };
    let mut agg: Agg = HashMap::new();
    for l in &g.links {
        if !(l.a.starts_with("f:") || l.a.starts_with("r:") || l.a.starts_with("n:")) || !(l.b.starts_with("f:") || l.b.starts_with("r:") || l.b.starts_with("n:")) {
            continue; // package rollups repeat file links
        }
        let (Some(a), Some(b)) = (lift(&canon(g, &l.a)), lift(&canon(g, &l.b))) else { continue };
        if a == b {
            continue;
        }
        let e = agg.entry((a, b, l.k.clone())).or_default();
        e.0 += l.w;
        e.1 += 1;
    }
    (visible, agg)
}

fn graph_for_lifting(seed: u64) -> Graph {
    let mut g = random_graph(seed, 1500, 6000);
    let mut r = Rng::new(seed + 100);
    // links to routes, self links, http links, and package rollups (which the view must not count twice)
    for i in 0..200 {
        let f = g.files[r.below(g.files.len())].p.clone();
        let rt = r.below(g.routes.len());
        g.links.push(GraphLink { a: format!("f:{f}"), b: format!("r:{rt}"), k: "http".into(), w: 1 + (i % 3), ..Default::default() });
    }
    let f0 = g.files[0].p.clone();
    g.links.push(GraphLink { a: format!("f:{f0}"), b: format!("f:{f0}"), k: "import".into(), w: 5, ..Default::default() });
    g.links.push(GraphLink { a: "pkg:pk0".into(), b: "pkg:pk1".into(), k: "import".into(), w: 99, inferred: true, ..Default::default() });
    with_tree(g)
}

#[test]
fn lifting_matches_brute_force() {
    for seed in [1u64, 2, 3] {
        let g = graph_for_lifting(seed);
        let mut s = Store::open_in_memory().unwrap();
        import(&mut s, &g);
        let mut r = Rng::new(seed);
        // zoom targets: the top, a node, a group
        let mut roots: Vec<Option<String>> = vec![None];
        roots.extend(g.tree.iter().filter(|t| t.kind == "node" && t.children > 2).take(1).map(|t| Some(t.reference.clone())));
        roots.extend(g.tree.iter().filter(|t| t.kind == "group" && t.children > 2).take(1).map(|t| Some(t.reference.clone())));
        for root in roots {
            let mut open: Vec<String> = vec![];
            // a card that isn't visible: ignored
            open.push(canon(&g, &g.tree[g.tree.len() / 2].reference));
            for step in 0..14 {
                let v = s.view(root.as_deref(), &open, None).unwrap();
                let (visible, want) = brute(&g, root.as_deref(), &open);
                let got_vis: HashSet<String> = v.items.iter().map(|i| i.card.r#ref.clone()).collect();
                assert_eq!(got_vis, visible, "seed {seed} root {root:?} step {step}");
                let got: Agg = v.links.iter().map(|l| ((l.a.clone(), l.b.clone(), l.k.clone()), (l.w, l.n))).collect();
                assert_eq!(got.len(), v.links.len(), "one entry per (a, b, kind)");
                assert_eq!(got, want, "seed {seed} root {root:?} step {step}, open {open:?}");
                assert!(v.links.iter().all(|l| l.a != l.b), "no self links");
                for it in &v.items {
                    assert_eq!(it.is_open, v.open.contains(&it.card.r#ref));
                    if let Some(p) = &it.parent {
                        assert!(v.open.contains(p), "{} drawn inside {p}, which isn't open", it.card.r#ref);
                    }
                }
                // open one more expandable visible card
                let cands: Vec<&String> = v.items.iter().filter(|i| i.expandable && !i.is_open).map(|i| &i.card.r#ref).collect();
                if cands.is_empty() {
                    break;
                }
                open.push(cands[r.below(cands.len())].clone());
            }
        }
    }
}

#[test]
fn reveal_opens_the_way_down() {
    let g = graph_for_lifting(9);
    let mut s = Store::open_in_memory().unwrap();
    import(&mut s, &g);
    let deep = g.tree.iter().filter(|t| t.kind == "file").max_by_key(|t| t.reference.len()).unwrap();
    let path = s.tree_path(&deep.reference).unwrap().unwrap();
    let v = s.view(None, &[], Some(&deep.reference)).unwrap();
    assert!(v.items.iter().any(|i| i.card.r#ref == deep.reference), "revealed card is on screen");
    assert_eq!(v.open, path);
}

#[test]
fn view_state_and_names_survive_rebuild() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("wallplan.db");
    let g = graph_for_lifting(4);
    let groups: Vec<String> = g.tree.iter().filter(|t| t.kind == "group").map(|t| t.reference.clone()).take(5).collect();
    let node = g.tree.iter().find(|t| t.kind == "node" && t.children > 0).unwrap().reference.clone();
    {
        let mut s = Store::open(&db).unwrap();
        import(&mut s, &g);
        s.set_edit(&groups[0], "label", "Checkout").unwrap();
        s.add_comment(&groups[1], None, "me", "what is this?").unwrap();
        s.set_positions("root", &[(groups[0].clone(), 3.0, 4.0)]).unwrap();
        s.set_view_state(None, &[node.clone(), groups[0].clone()]).unwrap();
        s.set_view_state(Some(&node), &groups[..2]).unwrap();
        assert!(s.edits().unwrap().iter().all(|e| !e.orphan));
    }
    // rebuild: one file added; the store is opened again, as a new build does
    let mut g2 = g.clone();
    let owner = g2.files[0].n.clone();
    g2.files.push(wallplan_core::model::GraphFile { p: "wide/flat/zz_new.py".into(), n: owner, l: "python".into(), loc: 3, name: "zz_new.py".into(), ..Default::default() });
    let g2 = with_tree(g2);
    let refs2: HashSet<&str> = g2.tree.iter().map(|t| t.reference.as_str()).collect();
    let kept: Vec<&String> = groups.iter().filter(|r| refs2.contains(r.as_str())).collect();
    println!("{} of {} group refs kept across the rebuild", kept.len(), groups.len());
    let mut s = Store::open(&db).unwrap();
    import(&mut s, &g2);
    let want_top: Vec<String> = [node.clone(), groups[0].clone()].into_iter().filter(|r| refs2.contains(r.as_str())).collect();
    assert_eq!(s.view_state(None).unwrap().unwrap(), want_top);
    let want_node: Vec<String> = groups[..2].iter().filter(|r| refs2.contains(r.as_str())).cloned().collect();
    assert_eq!(s.view_state(Some(&node)).unwrap().unwrap(), want_node);
    assert_eq!(s.view_state(Some("n:nothing-here")).unwrap(), None);
    if refs2.contains(groups[0].as_str()) {
        let c = s.card_for(&groups[0]).unwrap().unwrap();
        assert_eq!(c.label, "Checkout");
        assert_eq!(c.edited, vec!["label".to_string()]);
        // shown with the name wherever it is on screen
        let v = s.view(None, &s.tree_path(&groups[0]).unwrap().unwrap(), None).unwrap();
        let it = v.items.iter().find(|i| i.card.r#ref == groups[0]).unwrap();
        assert_eq!(it.card.label, "Checkout");
    }
    if refs2.contains(groups[1].as_str()) {
        assert_eq!(s.card_for(&groups[1]).unwrap().unwrap().comments, 1);
    }
    // the open set comes back as the view's open set
    let v = s.view(None, &s.view_state(None).unwrap().unwrap(), None).unwrap();
    assert!(v.open.contains(&node));
    // clearing
    s.set_view_state(None, &[]).unwrap();
    assert_eq!(s.view_state(None).unwrap(), None);
    // the graph streamed back out carries the tree with the edit applied, route refs by index
    let mut out = Vec::new();
    s.write_graph_ndjson(&mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let trees: Vec<serde_json::Value> = text.lines().filter(|l| l.starts_with("{\"t\":\"tree\"")).map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(trees.len(), g2.tree.len());
    assert!(trees.iter().any(|t| t["type"] == "route" && t["ref"].as_str().unwrap().starts_with("r:") && t["ref"].as_str().unwrap()[2..].parse::<u64>().is_ok()));
    if refs2.contains(groups[0].as_str()) {
        assert!(trees.iter().any(|t| t["ref"] == groups[0].as_str() && t["label"] == "Checkout"));
    }
}

#[test]
fn old_graphs_without_a_tree() {
    let mut g = random_graph(5, 50, 100);
    g.tree.clear();
    let mut s = Store::open_in_memory().unwrap();
    import(&mut s, &g);
    let e = s.view(None, &[], None).unwrap_err().to_string();
    assert!(e.contains("no tree"), "{e}");
    // boards still work
    assert!(!s.board(None).unwrap().children.is_empty());
}

#[test]
#[ignore]
fn perf_200k_files_1m_links() {
    let t = std::time::Instant::now();
    let g = random_graph(42, 200_000, 1_000_000);
    println!("synthetic graph: {} files, {} links, {} routes ({:.2}s)", g.files.len(), g.links.len(), g.routes.len(), t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    let tree = build_tree(&g, &TreeOptions::default());
    let tree_s = t.elapsed().as_secs_f64();
    let st = wallplan_build::tree_stats(&tree);
    println!("tree: {:.2}s, {} items, {} groups, depth {}, max children {}", tree_s, st.items, st.groups, st.depth, st.max_children);
    let mut g = g;
    g.tree = tree;
    let dir = tempfile::tempdir().unwrap();
    let nd = dir.path().join("graph.ndjson");
    wallplan_build::write_graph_ndjson(&g, std::io::BufWriter::new(std::fs::File::create(&nd).unwrap())).unwrap();
    let mut s = Store::open(&dir.path().join("wallplan.db")).unwrap();
    let t = std::time::Instant::now();
    let stats = s.import_graph_file(&nd).unwrap();
    println!("import: {:.2}s ({} tree items, {} links)", t.elapsed().as_secs_f64(), stats.tree, stats.links);
    let first = s.view(None, &[], None).unwrap();
    println!("first view (loads the index): {:.1} ms (load {:.1} ms)", first.timings.total_ms, first.timings.load_ms);
    // open cards: biggest expandable visible ones, level by level
    let mut open: Vec<String> = vec![];
    let mut results = vec![];
    for want in [0usize, 3, 12] {
        while open.len() < want {
            let v = s.view(None, &open, None).unwrap();
            let mut c: Vec<_> = v.items.iter().filter(|i| i.expandable && !i.is_open).collect();
            c.sort_by_key(|i| std::cmp::Reverse(i.card.files));
            open.push(c[0].card.r#ref.clone());
        }
        let mut best = f64::MAX;
        let mut last = None;
        for _ in 0..5 {
            let v = s.view(None, &open, None).unwrap();
            best = best.min(v.timings.total_ms);
            last = Some(v);
        }
        let v = last.unwrap();
        println!("view, {want:>2} opened: {best:.1} ms ({} cards, {} links; lift {:.1} ms, cards {:.1} ms)", v.items.len(), v.links.len(), v.timings.lift_ms, v.timings.cards_ms);
        results.push(best);
    }
    // zoomed into the biggest top-level card
    let v = s.view(None, &[], None).unwrap();
    let big = v.items.iter().max_by_key(|i| i.card.files).unwrap().card.r#ref.clone();
    let z = s.view(Some(&big), &[], None).unwrap();
    println!("zoomed into {big}: {:.1} ms", z.timings.total_ms);
    for (i, ms) in results.iter().enumerate() {
        assert!(*ms < 50.0, "view {i} took {ms:.1} ms");
    }
}
