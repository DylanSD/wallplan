//! Synthetic graphs for tests and benchmarks (not part of the map format).

use wallplan_core::model::{Graph, GraphFile, GraphLink, GraphNode, GraphRoute, Package};

/// A small deterministic random number generator (xorshift), so property tests are reproducible.
pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407) | 1)
    }
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn node(id: &str, parent: Option<&str>, kind: &str) -> GraphNode {
    GraphNode { id: id.into(), parent: parent.map(String::from), label: id.to_uppercase(), kind: kind.into(), ..Default::default() }
}

fn file(p: &str, n: &str) -> GraphFile {
    GraphFile { p: p.into(), n: n.into(), l: "python".into(), loc: 10, name: p.rsplit('/').next().unwrap().into(), ..Default::default() }
}

fn link(a: &str, b: &str, w: u64) -> GraphLink {
    GraphLink { a: a.into(), b: b.into(), k: "import".into(), w, ..Default::default() }
}

/// A random graph: nested nodes (some external), packages, deep and wide folders (one flat folder holds about
/// a fifth of the files), routes, mostly-local import links and links to outside services.
pub fn random_graph(seed: u64, files: usize, links: usize) -> Graph {
    let mut r = Rng::new(seed);
    let kinds = ["ui", "service", "worker", "library", "test", "external", "data", "script"];
    let mut g = Graph { project: serde_json::json!({ "name": "Rand" }), ..Default::default() };
    let tops = 3 + r.below(9);
    for t in 0..tops {
        g.nodes.push(node(&format!("t{t}"), None, kinds[r.below(kinds.len())]));
        for c in 0..r.below(12) {
            g.nodes.push(node(&format!("t{t}c{c}"), Some(&format!("t{t}")), "library"));
        }
    }
    let ids: Vec<String> = g.nodes.iter().filter(|n| n.kind != "external").map(|n| n.id.clone()).collect();
    for p in 0..(files / 50).max(2) {
        g.packages.push(Package { id: format!("pkg:pk{p}"), dir: format!("pk{p}"), name: format!("pk{p}"), kind: "cargo".into(), manifest: None, parent: None, files: 0, loc: 0 });
        if r.below(2) == 0 {
            g.packages.push(Package { id: format!("pkg:pk{p}/sub"), dir: format!("pk{p}/sub"), name: "sub".into(), kind: "folder".into(), manifest: None, parent: Some(format!("pkg:pk{p}")), files: 0, loc: 0 });
        }
    }
    let npk = (files / 50).max(2);
    for i in 0..files {
        let depth = r.below(4);
        let mut path = if r.below(3) == 0 { format!("pk{}", r.below(npk)) } else { format!("d{}", r.below(6)) };
        for _ in 0..depth {
            let width = if r.below(5) == 0 { 40 } else { 3 };
            path.push_str(&format!("/s{}", r.below(width)));
        }
        if r.below(4) == 0 {
            path = format!("pk{}/sub", r.below(npk));
        }
        // a few wide folders
        if r.below(5) == 0 {
            path = "wide/flat".into();
        }
        let n = &ids[r.below(ids.len())];
        g.files.push(file(&format!("{path}/f{i}.py"), n));
    }
    for i in 0..files / 4 {
        let f = g.files[r.below(files)].p.clone();
        g.routes.push(GraphRoute { f, m: "GET".into(), p: format!("/r{i}"), l: r.below(300) as u32, name: format!("Route {i}"), ..Default::default() });
    }
    let ext: Vec<String> = g.nodes.iter().filter(|n| n.kind == "external").map(|n| n.id.clone()).collect();
    for _ in 0..links {
        let a = r.below(files);
        // mostly local links, so there is structure to find
        let b = if r.below(3) == 0 { r.below(files) } else { (a + 1 + r.below(20)) % files };
        if a == b {
            continue;
        }
        g.links.push(link(&format!("f:{}", g.files[a].p), &format!("f:{}", g.files[b].p), 1 + r.below(3) as u64));
        if !ext.is_empty() && r.below(30) == 0 {
            g.links.push(link(&format!("f:{}", g.files[a].p), &format!("n:{}", ext[r.below(ext.len())]), 1));
        }
    }
    g
}

