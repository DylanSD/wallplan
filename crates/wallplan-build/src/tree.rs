//! The grouped view's tree: everything on the map as one tree in which no item has more than `maxPerLevel`
//! children (docs/rust/VIEW.md).
//!
//! # How it is built
//!
//! 1. **Structure.** The root holds the top-level parts (architecture.json nodes, nested by `parent`; outside
//!    services are `external`). A node holds its child nodes, then its own files arranged by package and folder:
//!    a folder with a single child is replaced by that child (so a chain `src/app/core` is one step), a package
//!    whose only child is a folder takes that folder's children, and a node whose only content is one package or
//!    folder takes that one's children. Files hold their endpoints (routes).
//! 2. **Groups.** Wherever an item still has more than `maxPerLevel` children, its children are split into at
//!    most `maxPerLevel` parts; a part of one item is that item, a bigger part becomes a `group`; a group with
//!    more than `maxPerLevel` members is split the same way, recursively. A level groups no more than it needs:
//!    the smallest parts are shown as their members while the level still fits. At the root, the biggest roles
//!    (apps people use, servers, behind the scenes, developer tools, outside services) become groups one after
//!    another until the level fits, when that leaves at least 3 cards; else the root splits like any level.
//!
//! # How a level is split (`"grouping": "connections"`, the default)
//!
//! The members are the units; two units are connected by the file-level links (imports, web requests, links to
//! outside services) between anything inside them, weights summed. With `n` units and `m` = maxPerLevel, the
//! *level size* is `m^(d-1)` where `m^d` is the smallest power of `m` ≥ `n` (what one part may hold for the
//! tree under it to stay `d` levels deep).
//!
//! - Units with no connection inside the level are *loose*; the rest are clustered by **weighted label
//!   propagation** on the induced subgraph: units in ref order, each starts with its own label; in each sweep
//!   (at most 20, stopping when nothing changes) a unit takes the label with the highest total weight among
//!   its neighbours, each weight divided by `sqrt(strength(a) * strength(b))` so a hub everything imports does
//!   not swallow the level; ties go to the smallest label (= smallest ref); a label may not grow past a cap.
//!   The cap is first `max(2·n/m, level size)`; a resulting cluster over the level size is kept whole only if
//!   it is tight (≥ 70% of its link weight inside) and only one per level, else it is re-split with the level
//!   size as the cap.
//! - Clusters are then merged greedily (strongest connection per size first) while a merge stays under ¾ of
//!   the level size, and what is still too many is packed into contiguous runs, in ref order, of about equal
//!   size. Loose units get slots in proportion to their number.
//! - Loose units, and levels where clustering finds a single cluster, are split by **folder** (the first folder
//!   below the folder they share; runs of folders when there are too many), else by **name**, in alphabetical
//!   runs of equal size ("a–f", "test_a–test_k"). `"grouping": "folders"` uses this for every level.
//!
//! Everything is ordered by ref or path, never by hash order, so the same graph gives byte-identical trees.
//!
//! # Refs and labels
//!
//! A group's ref is `g:<parent ref>|<anchor ref>`, the anchor being its most connected member (most link weight
//! touching it anywhere in the map; ties: smallest ref; endpoints are named `r:<METHOD /path>` here so the ref
//! survives renumbering). Top-level role groups are `g:root|role:<role>`. A few files changing doesn't move
//! the anchor of most groups, so renames, comments and open state stay with them. Labels: the folder the
//! members share below the parent's (`routes/`), else the anchor's name (`search.py and 6 more`), else a name
//! range; names written in descriptions/*.json `"groups"` replace them.

use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use wallplan_core::model::{Graph, TreeItem, ViewConfig};

/// Options of the tree (architecture.json `view`).
#[derive(Debug, Clone, PartialEq)]
pub struct TreeOptions {
    pub max_per_level: usize,
    /// Split levels by connections first (true) or only by folder and name (false).
    pub connections: bool,
}

impl Default for TreeOptions {
    fn default() -> Self {
        TreeOptions { max_per_level: 7, connections: true }
    }
}

impl From<&ViewConfig> for TreeOptions {
    fn from(v: &ViewConfig) -> Self {
        TreeOptions { max_per_level: v.max_per_level.clamp(2, 50), connections: v.grouping != "folders" }
    }
}

/// Read architecture.json's `view`: the options, or an error message naming what's wrong.
pub fn view_options(arch: &Value) -> Result<TreeOptions, Vec<String>> {
    let Some(v) = arch.get("view").filter(|v| !v.is_null()) else { return Ok(TreeOptions::default()) };
    let mut errors = vec![];
    let Some(m) = v.as_object() else {
        return Err(vec!["view must be an object like { \"maxPerLevel\": 7, \"grouping\": \"connections\" }".into()]);
    };
    let mut o = TreeOptions::default();
    match m.get("maxPerLevel") {
        None | Some(Value::Null) => {}
        Some(n) => match n.as_u64() {
            Some(n) if (2..=50).contains(&n) => o.max_per_level = n as usize,
            _ => errors.push(format!("view.maxPerLevel must be a whole number from 2 to 50, not {n}")),
        },
    }
    match m.get("grouping") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if s == "connections" => o.connections = true,
        Some(Value::String(s)) if s == "folders" => o.connections = false,
        Some(g) => errors.push(format!("view.grouping must be \"connections\" or \"folders\", not {g}")),
    }
    if errors.is_empty() {
        Ok(o)
    } else {
        Err(errors)
    }
}

/// Facts about a tree, for the build report and tests.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeStats {
    pub items: usize,
    pub groups: usize,
    /// Levels below the root to the deepest item.
    pub depth: usize,
    pub max_children: usize,
    /// Groups by label style (`folder`, `anchor`, `range`, `role`, `named`).
    pub styles: BTreeMap<String, usize>,
}

pub fn tree_stats(tree: &[TreeItem]) -> TreeStats {
    let mut s = TreeStats { items: tree.len(), ..Default::default() };
    let mut depth: HashMap<&str, usize> = HashMap::new();
    for t in tree {
        let d = t.parent.as_deref().and_then(|p| depth.get(p)).map_or(0, |d| d + 1);
        depth.insert(&t.reference, d);
        s.depth = s.depth.max(d);
        s.max_children = s.max_children.max(t.children as usize);
        if t.kind == "group" {
            s.groups += 1;
            *s.styles.entry(t.style.clone().unwrap_or_default()).or_default() += 1;
        }
    }
    s
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Root,
    Node,
    External,
    Package,
    Folder,
    Group,
    File,
    Route,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Root => "root",
            Kind::Node => "node",
            Kind::External => "external",
            Kind::Package => "package",
            Kind::Folder => "folder",
            Kind::Group => "group",
            Kind::File => "file",
            Kind::Route => "route",
        }
    }
}

/// How a part was made, which decides its label when it has no shared folder.
#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    Connections,
    Folder,
    Name,
}

#[derive(Debug, Clone)]
struct It {
    kind: Kind,
    /// the ref (structural items; groups get theirs when made)
    r: String,
    /// the ref anchors use (`r:<METHOD /path>` for routes)
    anchor_ref: String,
    label: String,
    summary: String,
    /// folder / package dir, file path
    path: Option<String>,
    /// the folder child labels and group labels are relative to
    base: String,
    /// owning node index for folders and packages (ref suffixes)
    node: Option<usize>,
    children: Vec<u32>,
    files: u64,
    loc: u64,
    /// position range (pre-order over the structural tree)
    lo: u32,
    hi: u32,
    style: Option<&'static str>,
    /// structural order, used to order parts
    ord: u32,
}

impl It {
    fn new(kind: Kind, r: String, label: String) -> It {
        It {
            kind,
            anchor_ref: r.clone(),
            r,
            label,
            summary: String::new(),
            path: None,
            base: String::new(),
            node: None,
            children: vec![],
            files: 0,
            loc: 0,
            lo: 0,
            hi: 0,
            style: None,
            ord: 0,
        }
    }
}

#[derive(Default)]
struct Dir {
    subdirs: BTreeMap<String, Dir>,
    files: Vec<usize>,
}

fn dir_of(p: &str) -> &str {
    p.rfind('/').map_or("", |i| &p[..i])
}

fn base_name(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// A template placeholder used as a folder name: `__package_name__`, `{{cookiecutter.x}}`, `{{ name }}`,
/// `${name}`, `%name%`; Python's own dunder folders (`__pycache__`, `__tests__`, `__init__`…) are not.
fn is_placeholder(seg: &str) -> bool {
    if seg.contains("{{") || (seg.starts_with("${") && seg.ends_with('}')) || (seg.len() > 2 && seg.starts_with('%') && seg.ends_with('%')) {
        return true;
    }
    const DUNDER: [&str; 6] = ["__pycache__", "__tests__", "__mocks__", "__init__", "__snapshots__", "__fixtures__"];
    seg.len() > 4 && seg.starts_with("__") && seg.ends_with("__") && !DUNDER.contains(&seg) && seg[2..seg.len() - 2].chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A folder's label from its path relative to the container: `routes/`, or `template (__app_name__)` for a
/// template placeholder.
fn dir_label(rel: &str) -> String {
    if rel.split('/').any(is_placeholder) {
        format!("template ({rel})")
    } else {
        format!("{rel}/")
    }
}

/// Files that stand for their folder (`__init__.py`, `index.ts`, `mod.rs`): a poor name for a group.
fn is_index_file(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    matches!(stem, "__init__" | "index" | "mod" | "lib" | "package-info" | "__main__" | "main" | "_index")
}

fn rel<'a>(path: &'a str, base: &str) -> &'a str {
    if base.is_empty() {
        return path;
    }
    match path.strip_prefix(base) {
        Some(r) if r.starts_with('/') => &r[1..],
        Some("") => "",
        _ => path,
    }
}

/// The longest folder all `dirs` sit in (segment-wise).
fn common_dir<'a>(dirs: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut common: Option<Vec<&str>> = None;
    for d in dirs {
        let segs: Vec<&str> = if d.is_empty() { vec![] } else { d.split('/').collect() };
        common = Some(match common {
            None => segs,
            Some(c) => {
                let n = c.iter().zip(segs.iter()).take_while(|(a, b)| a == b).count();
                c[..n].to_vec()
            }
        });
        if common.as_ref().is_some_and(|c| c.is_empty()) {
            return Some(String::new());
        }
    }
    common.map(|c| c.join("/"))
}

/// How many times one branch may keep a tightly knit cluster whole at the cost of an extra level.
const SLACK: u8 = 1;

/// Roles for the top level, as the overview panel names them.
const ROLES: [(&str, &str, &[&str]); 5] = [
    ("apps", "Apps people use", &["ui"]),
    ("servers", "Servers", &["service"]),
    ("background", "Behind the scenes", &["worker", "library", "feature", "data", "config", "misc"]),
    ("tools", "Developer tools", &["script", "test", "infra"]),
    ("outside", "Outside services", &["external"]),
];

struct Builder<'g> {
    g: &'g Graph,
    o: &'g TreeOptions,
    items: Vec<It>,
    /// symmetric adjacency over positions: (other position, weight)
    adj_off: Vec<u32>,
    adj: Vec<(u32, u64)>,
    /// prefix sums of link weight per position (for "most connected")
    strength_prefix: Vec<u64>,
    /// scratch for induced graphs
    owner: Vec<u32>,
    stamp: Vec<u32>,
    gen: u32,
}

/// Build the tree for `g`. Deterministic: the same graph gives the same records in the same order.
pub fn build_tree(g: &Graph, o: &TreeOptions) -> Vec<TreeItem> {
    let mut b = Builder {
        g,
        o,
        items: vec![],
        adj_off: vec![],
        adj: vec![],
        strength_prefix: vec![],
        owner: vec![],
        stamp: vec![],
        gen: 0,
    };
    let root = b.structure();
    b.positions(root);
    b.links();
    b.group_all(root);
    b.emit(root)
}

impl<'g> Builder<'g> {
    fn add(&mut self, it: It) -> u32 {
        self.items.push(it);
        (self.items.len() - 1) as u32
    }

    // ------------------------------------------------------------------ structure

    fn structure(&mut self) -> u32 {
        let g = self.g;
        let mut root_it = It::new(Kind::Root, "root".into(), g.project.get("name").and_then(Value::as_str).unwrap_or(&g.meta.root_name).to_string());
        root_it.label = if root_it.label.is_empty() { "Map".into() } else { root_it.label };
        let root = self.add(root_it);

        let node_ix: HashMap<&str, usize> = g.nodes.iter().enumerate().map(|(i, n)| (n.id.as_str(), i)).collect();
        let mut kids_of: Vec<Vec<usize>> = vec![vec![]; g.nodes.len()];
        let mut tops: Vec<usize> = vec![];
        for (i, n) in g.nodes.iter().enumerate() {
            match n.parent.as_deref().and_then(|p| node_ix.get(p)).filter(|&&p| p != i) {
                Some(&p) => kids_of[p].push(i),
                None => tops.push(i),
            }
        }
        // parent cycles: nodes not reachable from a top-level one go to the top
        let mut reach = vec![false; g.nodes.len()];
        let mut stack: Vec<usize> = tops.clone();
        while let Some(i) = stack.pop() {
            if !std::mem::replace(&mut reach[i], true) {
                stack.extend(kids_of[i].iter().copied());
            }
        }
        for (i, r) in reach.iter().enumerate() {
            if !r {
                tops.push(i);
                kids_of.iter_mut().for_each(|k| k.retain(|&c| c != i));
            }
        }
        let mut files_of: Vec<Vec<usize>> = vec![vec![]; g.nodes.len()];
        let mut orphans: Vec<usize> = vec![];
        for (i, f) in g.files.iter().enumerate() {
            match node_ix.get(f.n.as_str()) {
                Some(&n) => files_of[n].push(i),
                None => orphans.push(i),
            }
        }
        let mut routes_of: HashMap<&str, Vec<usize>> = HashMap::new();
        let file_paths: HashSet<&str> = g.files.iter().map(|f| f.p.as_str()).collect();
        let mut orphan_routes: Vec<usize> = vec![];
        for (i, r) in g.routes.iter().enumerate() {
            if file_paths.contains(r.f.as_str()) {
                routes_of.entry(r.f.as_str()).or_default().push(i);
            } else {
                orphan_routes.push(i);
            }
        }
        let pkg_dirs: HashMap<String, usize> = g.packages.iter().enumerate().map(|(i, p)| (p.dir.clone(), i)).collect();

        // which nodes hold files of each package dir (for unique package refs)
        let mut pkg_nodes: HashMap<String, HashSet<usize>> = HashMap::new();

        fn node_item(b: &mut Builder, i: usize, kids_of: &[Vec<usize>], files_of: &[Vec<usize>], routes_of: &HashMap<&str, Vec<usize>>, pkg_dirs: &HashMap<String, usize>, pkg_nodes: &mut HashMap<String, HashSet<usize>>) -> u32 {
            let g = b.g;
            let n = &g.nodes[i];
            let kind = if n.kind == "external" { Kind::External } else { Kind::Node };
            let mut it = It::new(kind, format!("n:{}", n.id), n.label.clone());
            it.summary = n.summary.clone();
            let me = b.add(it);
            let mut children: Vec<u32> = kids_of[i].iter().map(|&c| node_item(b, c, kids_of, files_of, routes_of, pkg_dirs, pkg_nodes)).collect();
            let own = b.content(&files_of[i], Some(i), routes_of, pkg_dirs, pkg_nodes);
            let mut base = common_dir(files_of[i].iter().map(|&f| dir_of(&b.g.files[f].p))).unwrap_or_default();
            if children.is_empty() && own.len() == 1 && matches!(b.items[own[0] as usize].kind, Kind::Folder | Kind::Package) {
                let only = own[0] as usize;
                base = b.items[only].path.clone().unwrap_or_default();
                let cs = std::mem::take(&mut b.items[only].children);
                b.items[only].kind = Kind::Group; // dropped: never emitted (not reachable)
                children.extend(cs);
            } else {
                children.extend(own);
            }
            b.items[me as usize].children = children;
            b.items[me as usize].base = base;
            me
        }

        let mut root_children: Vec<u32> = vec![];
        for &t in &tops {
            let id = node_item(self, t, &kids_of, &files_of, &routes_of, &pkg_dirs, &mut pkg_nodes);
            root_children.push(id);
        }
        let orphan_items = self.content(&orphans, None, &routes_of, &pkg_dirs, &mut pkg_nodes);
        root_children.extend(orphan_items);
        for &r in &orphan_routes {
            let it = self.route_item(r);
            root_children.push(it);
        }
        self.items[root as usize].children = root_children;

        // package refs: `pkg:<dir>` unless the package's files sit in more than one node
        for it in self.items.iter_mut() {
            if it.kind == Kind::Package {
                let dir = it.path.clone().unwrap_or_default();
                let shared = pkg_nodes.get(&dir).is_some_and(|s| s.len() > 1);
                let id = pkg_dirs.get(&dir).map(|&p| self.g.packages[p].id.clone()).unwrap_or_else(|| format!("pkg:{dir}"));
                it.r = match (shared, it.node) {
                    (true, Some(n)) => format!("{id}@n:{}", self.g.nodes[n].id),
                    _ => id,
                };
                it.anchor_ref = it.r.clone();
            }
        }
        self.finish_structure(root);
        root
    }

    fn route_item(&mut self, r: usize) -> u32 {
        let rt = &self.g.routes[r];
        let label = if rt.name.is_empty() { format!("{} {}", rt.m, rt.p) } else { rt.name.clone() };
        let mut it = It::new(Kind::Route, format!("r:{r}"), label);
        it.anchor_ref = format!("r:{} {}", rt.m, rt.p);
        it.path = Some(rt.p.clone());
        self.add(it)
    }

    fn file_item(&mut self, f: usize, routes_of: &HashMap<&str, Vec<usize>>) -> u32 {
        let gf = &self.g.files[f];
        let label = if gf.name.is_empty() { base_name(&gf.p).to_string() } else { gf.name.clone() };
        let mut it = It::new(Kind::File, format!("f:{}", gf.p), label);
        it.path = Some(gf.p.clone());
        it.base = dir_of(&gf.p).to_string();
        it.files = 1;
        it.loc = gf.loc;
        let me = self.add(it);
        if let Some(rs) = routes_of.get(gf.p.as_str()) {
            let mut rs = rs.clone();
            rs.sort_by_key(|&r| (self.g.routes[r].l, r));
            let kids: Vec<u32> = rs.into_iter().map(|r| self.route_item(r)).collect();
            self.items[me as usize].children = kids;
        }
        me
    }

    /// A node's own files (or files no node holds) as packages, folders and files.
    fn content(&mut self, files: &[usize], node: Option<usize>, routes_of: &HashMap<&str, Vec<usize>>, pkg_dirs: &HashMap<String, usize>, pkg_nodes: &mut HashMap<String, HashSet<usize>>) -> Vec<u32> {
        let mut top = Dir::default();
        for &f in files {
            let d = dir_of(&self.g.files[f].p);
            let mut cur = &mut top;
            if !d.is_empty() {
                for seg in d.split('/') {
                    cur = cur.subdirs.entry(seg.to_string()).or_default();
                }
            }
            cur.files.push(f);
        }
        self.emit_dir(&top, "", node, routes_of, pkg_dirs, pkg_nodes)
    }

    fn emit_dir(&mut self, d: &Dir, path: &str, node: Option<usize>, routes_of: &HashMap<&str, Vec<usize>>, pkg_dirs: &HashMap<String, usize>, pkg_nodes: &mut HashMap<String, HashSet<usize>>) -> Vec<u32> {
        let mut kids: Vec<u32> = vec![];
        for (name, sub) in &d.subdirs {
            let p = if path.is_empty() { name.clone() } else { format!("{path}/{name}") };
            kids.extend(self.emit_dir(sub, &p, node, routes_of, pkg_dirs, pkg_nodes));
        }
        let mut fs = d.files.clone();
        fs.sort_by(|a, b| self.g.files[*a].p.cmp(&self.g.files[*b].p));
        for f in fs {
            let it = self.file_item(f, routes_of);
            kids.push(it);
        }
        let dir_key = if path.is_empty() { "." } else { path };
        if let Some(&pi) = pkg_dirs.get(dir_key) {
            if kids.is_empty() {
                return kids;
            }
            if kids.len() == 1 && self.items[kids[0] as usize].kind == Kind::Package {
                return kids;
            }
            if kids.len() == 1 && self.items[kids[0] as usize].kind == Kind::Folder {
                let only = kids[0] as usize;
                kids = std::mem::take(&mut self.items[only].children);
                self.items[only].kind = Kind::Group; // dropped
            }
            let g = self.g;
            let p = &g.packages[pi];
            pkg_nodes.entry(p.dir.clone()).or_default().insert(node.unwrap_or(usize::MAX));
            let name = if p.name.is_empty() { base_name(dir_key).to_string() } else { p.name.clone() };
            let name = if is_placeholder(&name) || dir_key.split('/').any(is_placeholder) { format!("template ({name})") } else { name };
            let mut it = It::new(Kind::Package, p.id.clone(), name);
            it.path = Some(p.dir.clone());
            it.base = path.to_string();
            it.node = node;
            it.children = kids;
            return vec![self.add(it)];
        }
        if kids.len() <= 1 {
            return kids;
        }
        let scope = node.map_or("root".to_string(), |n| format!("n:{}", self.g.nodes[n].id));
        let mut it = It::new(Kind::Folder, format!("d:{scope}|{path}"), String::new());
        it.path = Some(path.to_string());
        it.base = path.to_string();
        it.node = node;
        it.children = kids;
        vec![self.add(it)]
    }

    /// Folder labels relative to their container; structural order of children.
    fn finish_structure(&mut self, root: u32) {
        let mut stack = vec![root];
        while let Some(i) = stack.pop() {
            let base = self.items[i as usize].base.clone();
            let kids = self.items[i as usize].children.clone();
            for &c in &kids {
                let it = &mut self.items[c as usize];
                if it.kind == Kind::Folder {
                    let p = it.path.clone().unwrap_or_default();
                    let r = rel(&p, &base);
                    it.label = dir_label(if r.is_empty() { p.as_str() } else { r });
                }
                stack.push(c);
            }
        }
    }

    // ------------------------------------------------------------------ positions and links

    fn positions(&mut self, root: u32) {
        let mut pos = 0u32;
        // iterative pre-order with exit handling
        let mut stack: Vec<(u32, bool)> = vec![(root, false)];
        while let Some((i, done)) = stack.pop() {
            if done {
                self.items[i as usize].hi = pos;
                let (mut f, mut l) = (0, 0);
                for &c in &self.items[i as usize].children {
                    f += self.items[c as usize].files;
                    l += self.items[c as usize].loc;
                }
                let it = &mut self.items[i as usize];
                if it.kind != Kind::File {
                    it.files = f;
                    it.loc = l;
                }
                continue;
            }
            self.items[i as usize].lo = pos;
            self.items[i as usize].ord = pos;
            pos += 1;
            stack.push((i, true));
            for &c in self.items[i as usize].children.iter().rev() {
                stack.push((c, false));
            }
        }
        let n = pos as usize;
        self.owner = vec![0; n];
        self.stamp = vec![0; n];
    }

    fn links(&mut self) {
        let g = self.g;
        let n = self.owner.len();
        let mut at: HashMap<&str, u32> = HashMap::with_capacity(g.files.len() + g.nodes.len());
        for it in &self.items {
            if matches!(it.kind, Kind::File | Kind::Node | Kind::External | Kind::Route) && it.hi > it.lo {
                at.insert(&it.r, it.lo);
            }
        }
        // SAFETY of lifetimes: `at` borrows self.items immutably; collect first
        let mut pairs: Vec<(u32, u32, u64)> = Vec::with_capacity(g.links.len() * 2);
        for l in &g.links {
            let (Some(&a), Some(&b)) = (at.get(l.a.as_str()), at.get(l.b.as_str())) else { continue };
            if a == b {
                continue;
            }
            let w = l.w.max(1);
            pairs.push((a, b, w));
            pairs.push((b, a, w));
        }
        drop(at);
        pairs.sort_unstable();
        let mut off = vec![0u32; n + 1];
        let mut adj: Vec<(u32, u64)> = Vec::with_capacity(pairs.len());
        let mut strength = vec![0u64; n];
        let mut i = 0;
        while i < pairs.len() {
            let (a, b, mut w) = pairs[i];
            let mut j = i + 1;
            while j < pairs.len() && pairs[j].0 == a && pairs[j].1 == b {
                w += pairs[j].2;
                j += 1;
            }
            adj.push((b, w));
            off[a as usize + 1] += 1;
            strength[a as usize] += w;
            i = j;
        }
        for k in 0..n {
            off[k + 1] += off[k];
        }
        let mut prefix = vec![0u64; n + 1];
        for k in 0..n {
            prefix[k + 1] = prefix[k] + strength[k];
        }
        self.adj_off = off;
        self.adj = adj;
        self.strength_prefix = prefix;
    }

    /// Total link weight touching anything inside item `i`.
    fn degree(&self, i: u32) -> u64 {
        let it = &self.items[i as usize];
        if it.kind == Kind::Group {
            return it.children.iter().map(|&c| self.degree(c)).sum();
        }
        self.strength_prefix[it.hi as usize] - self.strength_prefix[it.lo as usize]
    }

    /// The graph between `units` (indices into `units`): CSR offsets, (neighbour, weight) and strengths.
    fn induced(&mut self, units: &[u32]) -> (Vec<u32>, Vec<(u32, u64)>) {
        self.gen = self.gen.wrapping_add(1);
        if self.gen == 0 {
            self.stamp.iter_mut().for_each(|s| *s = 0);
            self.gen = 1;
        }
        let gen = self.gen;
        for (li, &u) in units.iter().enumerate() {
            let (lo, hi) = (self.items[u as usize].lo, self.items[u as usize].hi);
            for p in lo..hi {
                self.owner[p as usize] = li as u32;
                self.stamp[p as usize] = gen;
            }
        }
        let mut edges: Vec<(u32, u32, u64)> = vec![];
        for (li, &u) in units.iter().enumerate() {
            let (lo, hi) = (self.items[u as usize].lo, self.items[u as usize].hi);
            for p in lo..hi {
                let (s, e) = (self.adj_off[p as usize] as usize, self.adj_off[p as usize + 1] as usize);
                for &(q, w) in &self.adj[s..e] {
                    if self.stamp[q as usize] == gen {
                        let o = self.owner[q as usize];
                        if o != li as u32 {
                            edges.push((li as u32, o, w));
                        }
                    }
                }
            }
        }
        csr(units.len(), edges)
    }

    // ------------------------------------------------------------------ groups

    fn group_all(&mut self, root: u32) {
        let mut stack = vec![root];
        while let Some(i) = stack.pop() {
            let kids = self.items[i as usize].children.clone();
            stack.extend(kids.iter().copied());
            if kids.len() <= self.o.max_per_level {
                continue;
            }
            let pref = self.items[i as usize].r.clone();
            let base = self.items[i as usize].base.clone();
            let new_kids = if self.items[i as usize].kind == Kind::Root { self.split_roles(&pref, kids) } else { self.split(&pref, &base, kids) };
            self.items[i as usize].children = new_kids;
        }
    }

    fn role_of(&self, u: u32) -> usize {
        let it = &self.items[u as usize];
        let kind = match it.kind {
            Kind::Node | Kind::External => it.r.strip_prefix("n:").and_then(|id| self.g.nodes.iter().find(|n| n.id == id)).map(|n| n.kind.as_str()).unwrap_or(""),
            _ => "misc",
        };
        ROLES.iter().position(|(_, _, kinds)| kinds.contains(&kind)).unwrap_or(2)
    }

    /// The top level by role: the biggest roles become groups, one after another, until the level fits; the
    /// parts of the other roles stay as they are. Falls back to [`Builder::split`] when roles don't make it fit.
    fn split_roles(&mut self, pref: &str, kids: Vec<u32>) -> Vec<u32> {
        let m = self.o.max_per_level;
        let mut by: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
        for &k in &kids {
            by.entry(self.role_of(k)).or_default().push(k);
        }
        let mut order: Vec<usize> = by.keys().copied().filter(|r| by[r].len() > 1).collect();
        order.sort_by_key(|r| (std::cmp::Reverse(by[r].len()), *r));
        let mut count = kids.len();
        let mut grouped: Vec<usize> = vec![];
        for r in order {
            if count <= m {
                break;
            }
            count -= by[&r].len() - 1;
            grouped.push(r);
        }
        let total: u64 = kids.iter().map(|&k| self.items[k as usize].files).sum();
        let biggest_unit = kids.iter().map(|&k| self.items[k as usize].files).max().unwrap_or(0);
        let heavy = |f: u64| f * 10 > total * 6 && f > biggest_unit;
        let role_files = |r: usize| by[&r].iter().map(|&k| self.items[k as usize].files).sum::<u64>();
        // roles that leave the top with fewer than 3 cards, or put most of the code (over 60%) in one of them,
        // say little: balance the top instead
        if by.len() < 2 || count > m || count < 3.min(m) || grouped.iter().any(|&r| heavy(role_files(r))) {
            return self.split_balanced(pref, kids);
        }
        let mut out = vec![];
        for (role, members) in by {
            if !grouped.contains(&role) {
                out.extend(members);
                continue;
            }
            let (key, label, _) = ROLES[role];
            let r = format!("g:{pref}|role:{key}");
            let children = self.split(&r, "", members.clone());
            let mut it = It::new(Kind::Group, r, label.to_string());
            it.style = Some("role");
            it.children = children;
            it.ord = members.iter().map(|&m| self.items[m as usize].ord).min().unwrap_or(0);
            let id = self.add(it);
            self.fill_group(id, &members);
            out.push(id);
        }
        out.sort_by_key(|&i| self.items[i as usize].ord);
        out
    }

    /// The top level when roles don't fit it well: the biggest parts stay cards of their own and the smallest
    /// are gathered into one group (split further if needed), so no card holds more of the code than the biggest
    /// part already does. Falls back to [`Builder::split`] when even that group would hold most of the code.
    fn split_balanced(&mut self, pref: &str, mut kids: Vec<u32>) -> Vec<u32> {
        let m = self.o.max_per_level;
        if kids.len() <= m {
            kids.sort_by_key(|&i| self.items[i as usize].ord);
            return kids;
        }
        let files = |b: &Self, k: u32| b.items[k as usize].files;
        let total: u64 = kids.iter().map(|&k| files(self, k)).sum();
        kids.sort_by(|a, b| files(self, *b).cmp(&files(self, *a)).then_with(|| self.items[*a as usize].anchor_ref.cmp(&self.items[*b as usize].anchor_ref)));
        let rest: Vec<u32> = kids.split_off(m - 1);
        let rest_files: u64 = rest.iter().map(|&k| files(self, k)).sum();
        if rest_files * 10 > total * 6 {
            kids.extend(rest);
            return self.split(pref, "", kids);
        }
        let id = self.group_part(pref, "", rest, How::Connections, SLACK);
        kids.push(id);
        kids.sort_by_key(|&i| self.items[i as usize].ord);
        kids
    }

    /// Split `units` (more than maxPerLevel) under `pref` into at most maxPerLevel children.
    fn split(&mut self, pref: &str, base: &str, units: Vec<u32>) -> Vec<u32> {
        self.split_with(pref, base, units, SLACK)
    }

    fn split_with(&mut self, pref: &str, base: &str, mut units: Vec<u32>, slack: u8) -> Vec<u32> {
        let m = self.o.max_per_level;
        if units.len() <= m {
            units.sort_by_key(|&u| self.items[u as usize].ord);
            return units;
        }
        units.sort_by(|a, b| self.items[*a as usize].anchor_ref.cmp(&self.items[*b as usize].anchor_ref));
        let limit = level_size(units.len(), m);
        let parts = if self.o.connections { self.partition_connections(&units, m, slack) } else { self.partition_fallback(&units, m) };
        debug_assert!(parts.len() >= 2 && parts.len() <= m, "{} parts", parts.len());
        // group no more than the level needs: the smallest parts are shown as their members while the level
        // still fits (8 things: one group of 2 and 6 cards, not two groups of 4)
        let mut count = parts.len();
        let mut by_size: Vec<usize> = (0..parts.len()).filter(|&i| parts[i].0.len() > 1).collect();
        by_size.sort_by_key(|&i| (parts[i].0.len(), i));
        let mut loose = vec![false; parts.len()];
        for i in by_size {
            if count - 1 + parts[i].0.len() <= m {
                count += parts[i].0.len() - 1;
                loose[i] = true;
            }
        }
        let parts: Vec<(Vec<u32>, How)> = parts
            .into_iter()
            .enumerate()
            .flat_map(|(i, (p, how))| if loose[i] { p.into_iter().map(|u| (vec![u], how)).collect::<Vec<_>>() } else { vec![(p, how)] })
            .collect();
        let mut out = vec![];
        for (part, how) in parts {
            if part.len() == 1 {
                out.push(part[0]);
                continue;
            }
            let sl = if part.len() > limit { slack.saturating_sub(1) } else { slack };
            let id = self.group_part(pref, base, part, how, sl);
            out.push(id);
        }
        out.sort_by_key(|&i| self.items[i as usize].ord);
        out
    }

    /// One group of `part` (2 or more units) under `pref`, split further (with `slack`) when it holds more than
    /// maxPerLevel.
    fn group_part(&mut self, pref: &str, base: &str, part: Vec<u32>, how: How, slack: u8) -> u32 {
        // anchor: most connected member, ties by smallest ref
        let anchor = *part
            .iter()
            .max_by(|a, b| self.degree(**a).cmp(&self.degree(**b)).then_with(|| self.items[**b as usize].anchor_ref.cmp(&self.items[**a as usize].anchor_ref)))
            .unwrap();
        let r = format!("g:{pref}|{}", self.items[anchor as usize].anchor_ref);
        let children = self.split_with(&r, base, part.clone(), slack);
        let mut it = It::new(Kind::Group, r, String::new());
        it.base = base.to_string();
        it.children = children;
        it.ord = part.iter().map(|&u| self.items[u as usize].ord).min().unwrap_or(0);
        let id = self.add(it);
        self.label_group(id, &part, anchor, how, base);
        self.fill_group(id, &part);
        id
    }

    fn fill_group(&mut self, id: u32, members: &[u32]) {
        let (mut f, mut l) = (0, 0);
        for &u in members {
            f += self.items[u as usize].files;
            l += self.items[u as usize].loc;
        }
        let mut top: Vec<u32> = members.to_vec();
        top.sort_by(|a, b| self.degree(*b).cmp(&self.degree(*a)).then_with(|| self.items[*a as usize].anchor_ref.cmp(&self.items[*b as usize].anchor_ref)));
        let names: Vec<String> = top.iter().take(3).map(|&u| self.short_name(u)).collect();
        let what = if f > 0 { format!("{f} file{}, {} line{}", if f == 1 { "" } else { "s" }, l, if l == 1 { "" } else { "s" }) } else { format!("{} endpoint{}", members.len(), if members.len() == 1 { "" } else { "s" }) };
        let it = &mut self.items[id as usize];
        it.files = f;
        it.loc = l;
        it.summary = format!("{what}: {}{}", names.join(", "), if members.len() > 3 { ", …" } else { "" });
    }

    fn short_name(&self, u: u32) -> String {
        let it = &self.items[u as usize];
        match it.kind {
            Kind::File => base_name(it.path.as_deref().unwrap_or(&it.label)).to_string(),
            _ => it.label.clone(),
        }
    }

    /// The folder a unit sits in, for shared-folder labels and folder splits (None: not in a folder).
    fn unit_dir(&self, u: u32) -> Option<String> {
        let it = &self.items[u as usize];
        match it.kind {
            Kind::File => Some(dir_of(it.path.as_deref().unwrap_or("")).to_string()),
            Kind::Folder | Kind::Package => it.path.clone().map(|p| if p == "." { String::new() } else { p }),
            _ => None,
        }
    }

    fn label_group(&mut self, id: u32, part: &[u32], anchor: u32, how: How, base: &str) {
        let dirs: Option<Vec<String>> = part.iter().map(|&u| self.unit_dir(u)).collect();
        if let Some(dirs) = dirs {
            if let Some(c) = common_dir(dirs.iter().map(String::as_str)) {
                let deeper = c.len() > base.len() && (base.is_empty() || c.starts_with(&format!("{base}/")));
                // a shared folder that is one of the members isn't a good name for all of them
                let is_member = part.iter().any(|&u| self.items[u as usize].kind != Kind::File && self.unit_dir(u).as_deref() == Some(c.as_str()));
                if deeper && !is_member {
                    let it = &mut self.items[id as usize];
                    it.label = dir_label(rel(&c, base));
                    it.style = Some("folder");
                    return;
                }
            }
        }
        if how == How::Name || (how == How::Folder && part.len() > 1 && part.iter().all(|&u| self.items[u as usize].kind == Kind::Folder)) {
            // named after its two biggest members, which says more than a letter range ("v–y"); the range
            // still orders the groups and is kept in the summary
            let mut names: Vec<String> = part.iter().map(|&u| self.short_name(u).to_lowercase()).collect();
            names.sort();
            let (a, z) = (names.first().cloned().unwrap_or_default(), names.last().cloned().unwrap_or_default());
            let mut by_size: Vec<u32> = part.to_vec();
            by_size.sort_by(|x, y| {
                let (ix, iy) = (&self.items[*x as usize], &self.items[*y as usize]);
                iy.loc.cmp(&ix.loc).then_with(|| ix.anchor_ref.cmp(&iy.anchor_ref))
            });
            let name = |u: u32| -> String {
                let it = &self.items[u as usize];
                if it.kind == Kind::File && !it.label.is_empty() { it.label.clone() } else { self.short_name(u) }
            };
            let label = match part.len() {
                0 | 1 => name_range(&a, &z),
                2 => format!("{} and {}", name(by_size[0]), name(by_size[1])),
                n => format!("{}, {} and {} more", name(by_size[0]), name(by_size[1]), n - 2),
            };
            let range = name_range(&a, &z);
            let it = &mut self.items[id as usize];
            it.label = label;
            it.summary = format!("{} ({range})", it.summary);
            it.style = Some("range");
            return;
        }
        // the two most connected members, by their names on the map; files that stand for their folder last
        let mut by_deg: Vec<u32> = part.to_vec();
        by_deg.sort_by(|a, b| {
            let ia = self.items[*a as usize].kind == Kind::File && is_index_file(&self.short_name(*a));
            let ib = self.items[*b as usize].kind == Kind::File && is_index_file(&self.short_name(*b));
            ia.cmp(&ib)
                .then_with(|| (*b == anchor).cmp(&(*a == anchor)))
                .then_with(|| self.degree(*b).cmp(&self.degree(*a)))
                .then_with(|| self.items[*a as usize].anchor_ref.cmp(&self.items[*b as usize].anchor_ref))
        });
        let name = |u: u32| -> String {
            let it = &self.items[u as usize];
            match it.kind {
                Kind::File if !it.label.is_empty() => it.label.clone(),
                _ => self.short_name(u),
            }
        };
        let label = match part.len() {
            2 => format!("{} and {}", name(by_deg[0]), name(by_deg[1])),
            n => format!("{}, {} and {} more", name(by_deg[0]), name(by_deg[1]), n - 2),
        };
        let it = &mut self.items[id as usize];
        it.label = label;
        it.style = Some("anchor");
    }

    /// Connection clustering, then folder / name for what has no connections (see the module docs). `slack`:
    /// how many more times this branch may keep a tightly knit cluster whole although it is bigger than a part
    /// needs to be (each time costs the branch one extra level).
    fn partition_connections(&mut self, units: &[u32], m: usize, slack: u8) -> Vec<(Vec<u32>, How)> {
        let n = units.len();
        let (off, nbrs) = self.induced(units);
        if nbrs.is_empty() {
            return self.partition_fallback(units, m);
        }
        let strength: Vec<u64> = (0..n).map(|u| nbrs[off[u] as usize..off[u + 1] as usize].iter().map(|x| x.1).sum()).collect();
        let connected: Vec<usize> = (0..n).filter(|&u| strength[u] > 0).collect();
        let loose: Vec<u32> = (0..n).filter(|&u| strength[u] == 0).map(|u| units[u]).collect();
        let sizes = vec![1u64; n];
        // limit: the most one part can hold without the branch needing an extra level; cap: the most a tightly
        // knit cluster kept whole may hold (twice an even share, never the whole level)
        let limit = level_size(n, m).clamp(2, n - 1) as u64;
        let cap = (2 * n.div_ceil(m) as u64).max(limit).min(n as u64 - 1);
        let communities = |labels: &[u32], of: &[usize]| -> Vec<Vec<usize>> {
            let mut by: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
            for &u in of {
                by.entry(labels[u]).or_default().push(u);
            }
            by.into_values().collect()
        };
        let mut comms: Vec<Vec<usize>> = if slack > 0 {
            let natural = communities(&lpa(n, &off, &nbrs, &strength, &sizes, cap), &connected);
            let mut fine: Option<Vec<u32>> = None;
            let mut out = vec![];
            for c in natural {
                if c.len() as u64 <= limit || tightness(&c, &off, &nbrs) >= 0.7 {
                    out.push(c);
                    continue;
                }
                let labels = fine.get_or_insert_with(|| lpa(n, &off, &nbrs, &strength, &sizes, limit));
                out.extend(communities(labels, &c));
            }
            out
        } else {
            communities(&lpa(n, &off, &nbrs, &strength, &sizes, limit), &connected)
        };
        comms.sort_by_key(|c| c[0]);
        if comms.len() + usize::from(!loose.is_empty()) <= 1 {
            return self.partition_fallback(units, m);
        }
        // slots shared between clusters and loose units by how many each has
        let slots = if loose.is_empty() { m } else { m - (m * loose.len()).div_ceil(n).clamp(1, m - 1) };
        let merged = self.merge_communities(comms, &off, &nbrs, units, slots, limit);
        let mut parts: Vec<(Vec<u32>, How)> = merged.into_iter().map(|c| (c.into_iter().map(|u| units[u]).collect(), How::Connections)).collect();
        if !loose.is_empty() {
            let left = m - parts.len();
            if loose.len() <= 1 || left <= 1 {
                parts.push((loose, How::Folder));
            } else {
                parts.extend(self.partition_fallback(&loose, left));
            }
        }
        parts
    }

    /// Merge communities along the strongest connections first (link weight divided by the product of their
    /// sizes; ties by smallest pair) as long as a part stays within ¾ of `limit` units (room left for packing);
    /// if more than `k` are left,
    /// cut them into contiguous runs in path order, about equal in size.
    fn merge_communities(&mut self, comms: Vec<Vec<usize>>, off: &[u32], nbrs: &[(u32, u64)], units: &[u32], k: usize, limit: u64) -> Vec<Vec<usize>> {
        let mut comms = merge_pass(comms, off, nbrs, (limit * 3).div_ceil(4).max(2));
        if comms.len() <= k {
            return comms;
        }
        comms.sort_by_key(|c| c.iter().map(|&u| self.items[units[u] as usize].ord).min().unwrap_or(0));
        let sizes: Vec<usize> = comms.iter().map(Vec::len).collect();
        packed_runs(&sizes, k, limit as usize)
            .into_iter()
            .map(|r| {
                let mut v: Vec<usize> = comms[r].iter().flatten().copied().collect();
                v.sort_unstable();
                v
            })
            .collect()
    }

    /// By the first folder below the one the units share, else by name in alphabetical runs.
    fn partition_fallback(&mut self, units: &[u32], k: usize) -> Vec<(Vec<u32>, How)> {
        let k = k.max(2).min(units.len());
        let dirs: Vec<Option<String>> = units.iter().map(|&u| self.unit_dir(u)).collect();
        let common = common_dir(dirs.iter().flatten().map(String::as_str)).unwrap_or_default();
        let mut buckets: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        for (i, &u) in units.iter().enumerate() {
            let key = match &dirs[i] {
                Some(d) => {
                    let r = rel(d, &common);
                    if r == d.as_str() && !common.is_empty() { String::new() } else { r.split('/').next().unwrap_or("").to_string() }
                }
                None => String::new(),
            };
            buckets.entry(key).or_default().push(u);
        }
        if buckets.len() >= 2 {
            let list: Vec<Vec<u32>> = buckets.into_values().collect();
            if list.len() <= k {
                return list.into_iter().map(|b| (b, How::Folder)).collect();
            }
            let sizes: Vec<usize> = list.iter().map(Vec::len).collect();
            return runs(&sizes, k).into_iter().map(|r| (list[r].iter().flatten().copied().collect(), How::Name)).collect();
        }
        // one folder: by name
        let mut sorted: Vec<(String, u32)> = units.iter().map(|&u| (self.short_name(u).to_lowercase(), u)).collect();
        sorted.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| self.items[a.1 as usize].anchor_ref.cmp(&self.items[b.1 as usize].anchor_ref)));
        let ones = vec![1usize; sorted.len()];
        let p = sorted.len().div_ceil(level_size(sorted.len(), self.o.max_per_level)).clamp(2, k);
        runs(&ones, p).into_iter().map(|r| (sorted[r].iter().map(|x| x.1).collect(), How::Name)).collect()
    }

    // ------------------------------------------------------------------ records

    fn emit(&self, root: u32) -> Vec<TreeItem> {
        let mut out = Vec::with_capacity(self.items.len());
        let mut stack: Vec<(u32, Option<u32>, u32)> = vec![(root, None, 0)];
        while let Some((i, parent, order)) = stack.pop() {
            let it = &self.items[i as usize];
            out.push(TreeItem {
                reference: it.r.clone(),
                parent: parent.map(|p| self.items[p as usize].r.clone()),
                kind: it.kind.name().to_string(),
                label: it.label.clone(),
                summary: it.summary.clone(),
                order,
                files: it.files,
                loc: it.loc,
                children: it.children.len() as u32,
                path: match it.kind {
                    Kind::Folder | Kind::Package => it.path.clone(),
                    _ => None,
                },
                style: it.style.map(String::from),
            });
            for (o, &c) in it.children.iter().enumerate().rev() {
                stack.push((c, Some(i), o as u32));
            }
        }
        out
    }
}

/// The most items one part of a level of `n` may hold so the level needs no more depth than it must:
/// `m^(d-1)` where `m^d` is the smallest power of `m` that is at least `n`.
fn level_size(n: usize, m: usize) -> usize {
    let m = m.max(2);
    let mut p = 1usize;
    while p < n {
        p = p.saturating_mul(m);
    }
    (p / m).max(1)
}

/// `a`–`z` with just enough letters to tell the ends apart ("a–f", "sea–set").
fn name_range(a: &str, z: &str) -> String {
    let (ac, zc): (Vec<char>, Vec<char>) = (a.chars().collect(), z.chars().collect());
    let same = ac.iter().zip(zc.iter()).take_while(|(x, y)| x == y).count();
    if same >= ac.len().min(zc.len()) {
        return a.to_string();
    }
    let n = (same + 1).min(16);
    let cut = |c: &[char]| c.iter().take(n).collect::<String>();
    format!("{}–{}", cut(&ac), cut(&zc))
}

/// The share of a cluster's link weight that stays inside it.
fn tightness(c: &[usize], off: &[u32], nbrs: &[(u32, u64)]) -> f64 {
    let inside: HashSet<usize> = c.iter().copied().collect();
    let (mut all, mut within) = (0u64, 0u64);
    for &u in c {
        for &(v, w) in &nbrs[off[u] as usize..off[u + 1] as usize] {
            all += w;
            if inside.contains(&(v as usize)) {
                within += w;
            }
        }
    }
    if all == 0 {
        0.0
    } else {
        within as f64 / all as f64
    }
}

/// One merge pass of [`Builder::merge_communities`]: communities (sets of unit indices) joined along the
/// strongest connections while the result holds at most `limit` units.
fn merge_pass(comms: Vec<Vec<usize>>, off: &[u32], nbrs: &[(u32, u64)], limit: u64) -> Vec<Vec<usize>> {
    let n_units = off.len() - 1;
    let nc = comms.len();
    if nc < 2 {
        return comms;
    }
    let mut cid = vec![u32::MAX; n_units];
    for (c, members) in comms.iter().enumerate() {
        for &u in members {
            cid[u] = c as u32;
        }
    }
    let mut edges: Vec<(u32, u32, u64)> = vec![];
    for u in 0..n_units {
        if cid[u] == u32::MAX {
            continue;
        }
        for &(v, w) in &nbrs[off[u] as usize..off[u + 1] as usize] {
            let (a, b) = (cid[u], cid[v as usize]);
            if b != u32::MAX && a < b {
                edges.push((a, b, w));
            }
        }
    }
    edges.sort_unstable();
    let mut pairs: Vec<(f64, u32, u32)> = vec![];
    let mut i = 0;
    while i < edges.len() {
        let (a, b, mut w) = edges[i];
        let mut j = i + 1;
        while j < edges.len() && edges[j].0 == a && edges[j].1 == b {
            w += edges[j].2;
            j += 1;
        }
        pairs.push((w as f64 / (comms[a as usize].len() as f64 * comms[b as usize].len() as f64), a, b));
        i = j;
    }
    pairs.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| (x.1, x.2).cmp(&(y.1, y.2))));
    let mut parent: Vec<u32> = (0..nc as u32).collect();
    let mut size: Vec<u64> = comms.iter().map(|c| c.len() as u64).collect();
    fn find(p: &mut [u32], mut x: u32) -> u32 {
        while p[x as usize] != x {
            p[x as usize] = p[p[x as usize] as usize];
            x = p[x as usize];
        }
        x
    }
    for &(_, a, b) in &pairs {
        let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
        if ra == rb || size[ra as usize] + size[rb as usize] > limit {
            continue;
        }
        let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
        parent[hi as usize] = lo;
        size[lo as usize] += size[hi as usize];
    }
    let mut by: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (c, members) in comms.iter().enumerate() {
        let r = find(&mut parent, c as u32);
        by.entry(r).or_default().extend(members.iter().copied());
    }
    let mut out: Vec<Vec<usize>> = by
        .into_values()
        .map(|mut v| {
            v.sort_unstable();
            v
        })
        .collect();
    out.sort_by_key(|c| c[0]);
    out
}

/// Undirected weighted graph as CSR from (a, b, w) entries (both directions present), summed per pair.
fn csr(n: usize, mut edges: Vec<(u32, u32, u64)>) -> (Vec<u32>, Vec<(u32, u64)>) {
    edges.sort_unstable();
    let mut off = vec![0u32; n + 1];
    let mut out: Vec<(u32, u64)> = Vec::with_capacity(edges.len());
    let mut i = 0;
    while i < edges.len() {
        let (a, b, mut w) = edges[i];
        let mut j = i + 1;
        while j < edges.len() && edges[j].0 == a && edges[j].1 == b {
            w += edges[j].2;
            j += 1;
        }
        out.push((b, w));
        off[a as usize + 1] += 1;
        i = j;
    }
    for k in 0..n {
        off[k + 1] += off[k];
    }
    (off, out)
}

/// Weighted label propagation (see the module docs): returns each vertex's label (a vertex index).
fn lpa(n: usize, off: &[u32], nbrs: &[(u32, u64)], strength: &[u64], sizes: &[u64], cap: u64) -> Vec<u32> {
    let mut label: Vec<u32> = (0..n as u32).collect();
    let mut size: Vec<u64> = sizes.to_vec();
    let mut score: Vec<f64> = vec![0.0; n];
    let mut touched: Vec<u32> = vec![];
    for _ in 0..20 {
        let mut changed = 0;
        for u in 0..n {
            let (s, e) = (off[u] as usize, off[u + 1] as usize);
            if s == e {
                continue;
            }
            for &(v, w) in &nbrs[s..e] {
                let l = label[v as usize];
                if score[l as usize] == 0.0 {
                    touched.push(l);
                }
                score[l as usize] += w as f64 / ((strength[u] as f64) * (strength[v as usize] as f64)).sqrt();
            }
            let cur = label[u];
            let mut best = cur;
            let mut best_score = score[cur as usize];
            touched.sort_unstable();
            for &l in &touched {
                let sc = score[l as usize];
                if l != cur && size[l as usize] + sizes[u] > cap {
                    continue;
                }
                if sc > best_score + 1e-12 || ((sc - best_score).abs() <= 1e-12 && l < best) {
                    best = l;
                    best_score = sc;
                }
            }
            for &l in &touched {
                score[l as usize] = 0.0;
            }
            touched.clear();
            if best != cur {
                size[cur as usize] -= sizes[u];
                size[best as usize] += sizes[u];
                label[u] = best;
                changed += 1;
            }
        }
        if changed == 0 {
            break;
        }
    }
    label
}

/// Contiguous runs of at most `max` in total (longest first-fit in order) when that makes at most `k` runs,
/// else [`runs`].
fn packed_runs(sizes: &[usize], k: usize, max: usize) -> Vec<std::ops::Range<usize>> {
    let mut out = vec![];
    let (mut start, mut acc) = (0, 0);
    for (i, &s) in sizes.iter().enumerate() {
        if acc > 0 && acc + s > max {
            out.push(start..i);
            start = i;
            acc = 0;
        }
        acc += s;
    }
    if start < sizes.len() {
        out.push(start..sizes.len());
    }
    if out.len() <= k && out.len() >= 2 {
        out
    } else {
        runs(sizes, k)
    }
}

/// Cut items with `sizes` into at most `k` contiguous runs of about equal total size (at least 2 runs when
/// there are at least 2 items and k ≥ 2).
fn runs(sizes: &[usize], k: usize) -> Vec<std::ops::Range<usize>> {
    let n = sizes.len();
    let mut out = vec![];
    let mut remaining: usize = sizes.iter().sum();
    let mut runs_left = k.max(1);
    let mut start = 0;
    let mut acc = 0;
    for (i, &size) in sizes.iter().enumerate() {
        acc += size;
        let items_left = n - i - 1;
        let target = remaining as f64 / runs_left as f64;
        if runs_left > 1 && items_left > 0 && (acc as f64 >= target - 1e-9 || items_left < runs_left) {
            out.push(start..i + 1);
            remaining -= acc;
            runs_left -= 1;
            start = i + 1;
            acc = 0;
        }
    }
    if start < n {
        out.push(start..n);
    }
    out
}

/// Names from descriptions/*.json `"groups"` over the generated labels.
pub fn apply_group_names(tree: &mut [TreeItem], names: &HashMap<String, (Option<String>, Option<String>)>) -> usize {
    let mut n = 0;
    for t in tree.iter_mut().filter(|t| t.kind == "group") {
        if let Some((name, desc)) = names.get(&t.reference) {
            if let Some(name) = name.as_ref().filter(|s| !s.is_empty()) {
                t.label = name.clone();
                t.style = Some("named".into());
                n += 1;
            }
            if let Some(d) = desc.as_ref().filter(|s| !s.is_empty()) {
                t.summary = d.clone();
            }
        }
    }
    n
}

#[cfg(test)]
mod tests;
