//! Importing a built graph (graph NDJSON records) into the generated tables.

use crate::schema::{GENERATED, GENERATED_INDEXES};
use crate::util::{canon_route_ref, canon_steps, dirname, json_text, route_key, str_of, u64_of};
use crate::Store;
use anyhow::{Context, Result};
use rusqlite::{params, Transaction};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::io::{self, BufRead};
use std::path::Path;
use std::time::Instant;
use wallplan_core::ndjson::{self, Record};

#[derive(Debug, Clone, Default, Serialize)]
pub struct ImportStats {
    pub nodes: u64,
    pub packages: u64,
    pub files: u64,
    pub routes: u64,
    pub links: u64,
    /// Items of the grouped view's tree.
    pub tree: u64,
    pub flows: u64,
    pub tour: u64,
    pub issues: u64,
    pub screens: u64,
    /// Records of a type this store doesn't know (kept nowhere).
    pub skipped: u64,
    /// Link ends that name no node, file, route or package in the graph.
    pub unresolved: u64,
    /// User edits whose ref is no longer in the graph (kept, reported).
    pub orphan_edits: u64,
    pub seconds: f64,
}

/// Strings seen many times (node ids, package ids, folders), stored once.
#[derive(Default)]
struct Interner {
    ids: HashMap<String, u32>,
    names: Vec<String>,
}
impl Interner {
    fn id(&mut self, s: &str) -> u32 {
        if let Some(&i) = self.ids.get(s) {
            return i;
        }
        let i = self.names.len() as u32;
        self.names.push(s.to_string());
        self.ids.insert(s.to_string(), i);
        i
    }
    fn get(&self, i: u32) -> &str {
        &self.names[i as usize]
    }
}

const NONE: u32 = u32::MAX;

struct Resolver {
    strings: Interner,
    /// path → (node, pkg, dir)
    files: HashMap<String, (u32, u32, u32)>,
    /// route key → file path
    route_file: HashMap<String, String>,
    route_keys: Vec<String>,
    /// package id → the node made from it
    node_of_pkg: HashMap<String, String>,
    /// route key → how many routes have it (a tree ref is `r:<key>` only when it's one)
    key_count: HashMap<String, u32>,
    /// tree ref → its seq (routes also under `r:<key>`, the first one with that key)
    tree_seq: HashMap<String, u32>,
}

type End = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

impl Resolver {
    fn file_end(&self, path: &str) -> Option<End> {
        let &(n, p, d) = self.files.get(path)?;
        let node = (n != NONE).then(|| self.strings.get(n).to_string());
        Some((
            node,
            Some(self.strings.get(p).to_string()),
            Some(self.strings.get(d).to_string()),
            Some(format!("f:{path}")),
        ))
    }
    /// (node, package, folder, file ref) of a link end; None when the ref names nothing known.
    fn end(&self, r: &str) -> Option<End> {
        if let Some(p) = r.strip_prefix("f:") {
            return self.file_end(p);
        }
        if let Some(k) = r.strip_prefix("r:") {
            return self.file_end(self.route_file.get(k)?);
        }
        if let Some(id) = r.strip_prefix("n:") {
            return Some((Some(id.to_string()), None, None, None));
        }
        if r.starts_with("pkg:") {
            return Some((
                self.node_of_pkg.get(r).cloned(),
                Some(r.to_string()),
                None,
                None,
            ));
        }
        None
    }
}

fn pkg_id(s: &str) -> String {
    if s.starts_with("pkg:") {
        s.to_string()
    } else {
        format!("pkg:{s}")
    }
}

impl Store {
    /// Import graph NDJSON from a file (see [`Store::import_graph`]).
    pub fn import_graph_file(&mut self, path: &Path) -> Result<ImportStats> {
        let f = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
        self.import_graph(io::BufReader::with_capacity(1 << 20, f))
    }

    /// Import a graph streamed as NDJSON records (`meta`, `node`, `package`, `file`, `route`, `link`, `flow`,
    /// `tour`, `health`, `screen`, `end`), replacing every generated table in one transaction. User tables
    /// are not touched. The input is read one line at a time.
    pub fn import_graph<R: BufRead>(&mut self, r: R) -> Result<ImportStats> {
        self.import_records(ndjson::read(r))
    }

    /// Import already-parsed records (e.g. straight from the build, without writing a file first).
    pub fn import_records<I: Iterator<Item = io::Result<Record>>>(
        &mut self,
        records: I,
    ) -> Result<ImportStats> {
        let start = Instant::now();
        let mut stats = ImportStats::default();
        // sorting for the indexes goes much faster with room to work in
        self.conn.execute_batch("PRAGMA cache_size=-524288")?;
        let result = self.import_inner(records, start, &mut stats);
        self.conn.execute_batch("PRAGMA cache_size=-65536")?;
        result?;
        stats.orphan_edits = self.orphan_edits()?.len() as u64;
        let _ = self.conn.execute_batch("PRAGMA optimize");
        stats.seconds = start.elapsed().as_secs_f64();
        Ok(stats)
    }

    fn import_inner<I: Iterator<Item = io::Result<Record>>>(
        &mut self,
        records: I,
        start: Instant,
        stats: &mut ImportStats,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        for t in GENERATED {
            tx.execute(&format!("DELETE FROM {t}"), [])?;
        }
        for (name, _) in GENERATED_INDEXES {
            tx.execute(&format!("DROP INDEX IF EXISTS {name}"), [])?;
        }
        let mut res = Resolver {
            strings: Interner::default(),
            files: HashMap::new(),
            route_file: HashMap::new(),
            route_keys: Vec::new(),
            node_of_pkg: HashMap::new(),
            key_count: HashMap::new(),
            tree_seq: HashMap::new(),
        };
        let empty = res.strings.id("");
        let mut screens: Vec<Value> = Vec::new();
        let mut extra: Map<String, Value> = Map::new();
        {
            let mut ins_meta =
                tx.prepare("INSERT OR REPLACE INTO meta(key, json) VALUES (?1, ?2)")?;
            let mut ins_node = tx.prepare(
                "INSERT OR REPLACE INTO nodes(id, parent, label, kind, summary, package, ord, files, loc, json) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            )?;
            let mut ins_pkg = tx.prepare(
                "INSERT OR REPLACE INTO packages(id, dir, name, kind, parent, ord, files, loc, json) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            )?;
            let mut ins_file = tx.prepare(
                "INSERT OR REPLACE INTO files(path, node, pkg, dir, repo, lang, loc, name, d, json) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            )?;
            let mut ins_route =
                tx.prepare("INSERT INTO routes(key, method, path, file, line, name, d, json) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)")?;
            let mut ins_link = tx.prepare(
                "INSERT INTO links(a, b, k, w, an, ap, ad, af, bn, bp, bd, bf, json, ai, bi) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
            )?;
            let mut ins_tree = tx.prepare(
                "INSERT INTO tree(seq, ref, parent, type, label, summary, ord, files, loc, children, path, style) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            )?;
            let mut ins_flow =
                tx.prepare("INSERT INTO flows_gen(id, ord, json) VALUES (?1,?2,?3)")?;
            let mut ins_tour = tx.prepare("INSERT INTO tour(ord, json) VALUES (?1,?2)")?;
            let mut ins_issue = tx.prepare(
                "INSERT INTO health_issues(id, ord, severity, kind, json) VALUES (?1,?2,?3,?4,?5)",
            )?;

            for rec in records {
                let Record { t, mut value } = rec?;
                match t.as_str() {
                    "meta" => {
                        ins_meta.execute(params!["header", json_text(&value)])?;
                    }
                    "node" => {
                        let id = str_of(&value, &["id"]).unwrap_or_default().to_string();
                        let package = str_of(&value, &["package"]).map(pkg_id);
                        if let Some(p) = &package {
                            res.node_of_pkg
                                .entry(p.clone())
                                .or_insert_with(|| id.clone());
                        }
                        let files = u64_of(&value, &["files"])
                            .or_else(|| value.get("stats").and_then(|s| u64_of(s, &["files"])));
                        let loc = u64_of(&value, &["loc"])
                            .or_else(|| value.get("stats").and_then(|s| u64_of(s, &["loc"])));
                        ins_node.execute(params![
                            id,
                            str_of(&value, &["parent"]).filter(|p| !p.is_empty()),
                            str_of(&value, &["label"]).unwrap_or(&id),
                            str_of(&value, &["kind"]).unwrap_or(""),
                            str_of(&value, &["summary"]).unwrap_or(""),
                            package,
                            stats.nodes as i64,
                            files.unwrap_or(0) as i64,
                            loc.unwrap_or(0) as i64,
                            json_text(&value)
                        ])?;
                        stats.nodes += 1;
                    }
                    "package" => {
                        let id = pkg_id(str_of(&value, &["id", "dir"]).unwrap_or("."));
                        let dir = str_of(&value, &["dir"])
                            .map(String::from)
                            .unwrap_or_else(|| id[4..].to_string());
                        ins_pkg.execute(params![
                            id,
                            dir,
                            str_of(&value, &["name"]).unwrap_or(&dir),
                            str_of(&value, &["kind"]).unwrap_or("folder"),
                            str_of(&value, &["parent"])
                                .filter(|p| !p.is_empty())
                                .map(pkg_id),
                            stats.packages as i64,
                            u64_of(&value, &["files"]).unwrap_or(0) as i64,
                            u64_of(&value, &["loc"]).unwrap_or(0) as i64,
                            json_text(&value)
                        ])?;
                        stats.packages += 1;
                    }
                    "file" => {
                        let path = str_of(&value, &["p", "path"])
                            .unwrap_or_default()
                            .to_string();
                        let node = str_of(&value, &["n", "node"]).filter(|n| !n.is_empty());
                        let pkg = str_of(&value, &["pkg"])
                            .filter(|p| !p.is_empty())
                            .map(pkg_id)
                            .unwrap_or_default();
                        let dir = dirname(&path).to_string();
                        ins_file.execute(params![
                            path,
                            node,
                            pkg,
                            dir,
                            str_of(&value, &["r", "repo"]),
                            str_of(&value, &["l", "lang"]),
                            u64_of(&value, &["loc"]).unwrap_or(0) as i64,
                            str_of(&value, &["name"]).unwrap_or(""),
                            str_of(&value, &["d", "description"]).unwrap_or(""),
                            json_text(&value)
                        ])?;
                        let n = node.map(|n| res.strings.id(n)).unwrap_or(NONE);
                        let p = if pkg.is_empty() {
                            empty
                        } else {
                            res.strings.id(&pkg)
                        };
                        let d = res.strings.id(&dir);
                        res.files.insert(path, (n, p, d));
                        stats.files += 1;
                    }
                    "route" => {
                        let (key, method, path) = route_key(&value);
                        let file = str_of(&value, &["file", "f"]).map(String::from);
                        if let Some(f) = &file {
                            res.route_file
                                .entry(key.clone())
                                .or_insert_with(|| f.clone());
                        }
                        res.route_keys.push(key.clone());
                        *res.key_count.entry(key.clone()).or_default() += 1;
                        ins_route.execute(params![
                            key,
                            method,
                            path,
                            file,
                            u64_of(&value, &["line", "l"]).unwrap_or(0) as i64,
                            str_of(&value, &["name"]).unwrap_or(""),
                            str_of(&value, &["d", "description"]).unwrap_or(""),
                            json_text(&value)
                        ])?;
                        stats.routes += 1;
                    }
                    "link" => {
                        let Value::Object(mut m) = value else {
                            continue;
                        };
                        let take = |m: &mut Map<String, Value>, k: &str| match m.remove(k) {
                            Some(Value::String(s)) => s,
                            _ => String::new(),
                        };
                        let mut a = take(&mut m, "a");
                        let mut b = take(&mut m, "b");
                        // the tree items the ends stand for (package rollups repeat file links: none)
                        let seq_of = |r: &str| -> Option<i64> {
                            if !(r.starts_with("f:") || r.starts_with("r:") || r.starts_with("n:")) {
                                return None;
                            }
                            res.tree_seq.get(r).map(|&s| s as i64)
                        };
                        let (mut ai, mut bi) = (seq_of(&a), seq_of(&b));
                        let k = take(&mut m, "k");
                        let w = m.remove("w").and_then(|w| w.as_u64()).unwrap_or(1);
                        if let Some(c) = canon_route_ref(&a, &res.route_keys) {
                            a = c;
                        }
                        if let Some(c) = canon_route_ref(&b, &res.route_keys) {
                            b = c;
                        }
                        if ai.is_none() {
                            ai = seq_of(&a);
                        }
                        if bi.is_none() {
                            bi = seq_of(&b);
                        }
                        let ea = res.end(&a);
                        let eb = res.end(&b);
                        if ea.is_none() || eb.is_none() {
                            stats.unresolved += 1;
                        }
                        let (an, ap, ad, af) = ea.unwrap_or_default();
                        let (bn, bp, bd, bf) = eb.unwrap_or_default();
                        let extra = if m.is_empty() {
                            None
                        } else {
                            Some(json_text(&Value::Object(m)))
                        };
                        ins_link.execute(params![
                            a, b, k, w as i64, an, ap, ad, af, bn, bp, bd, bf, extra, ai, bi
                        ])?;
                        stats.links += 1;
                    }
                    "tree" => {
                        let mut r = str_of(&value, &["ref"]).unwrap_or_default().to_string();
                        if r.is_empty() {
                            stats.skipped += 1;
                            continue;
                        }
                        let original = r.clone();
                        // routes by their stable key when it names one route
                        if let Some(c) = canon_route_ref(&r, &res.route_keys) {
                            if res.key_count.get(&c[2..]).copied() == Some(1) {
                                r = c;
                            }
                        }
                        if res.tree_seq.contains_key(&r) {
                            stats.skipped += 1;
                            continue;
                        }
                        let seq = stats.tree as u32;
                        res.tree_seq.insert(r.clone(), seq);
                        if original != r {
                            res.tree_seq.entry(original).or_insert(seq);
                        }
                        if let Some(c) = canon_route_ref(&r, &res.route_keys) {
                            res.tree_seq.entry(c).or_insert(seq);
                        }
                        let parent = str_of(&value, &["parent"]).filter(|p| !p.is_empty()).map(|p| {
                            canon_route_ref(p, &res.route_keys)
                                .filter(|c| res.key_count.get(&c[2..]).copied() == Some(1))
                                .unwrap_or_else(|| p.to_string())
                        });
                        ins_tree.execute(params![
                            seq as i64,
                            r,
                            parent,
                            str_of(&value, &["type"]).unwrap_or("group"),
                            str_of(&value, &["label"]).unwrap_or(""),
                            str_of(&value, &["summary"]).unwrap_or(""),
                            u64_of(&value, &["order"]).unwrap_or(0) as i64,
                            u64_of(&value, &["files"]).unwrap_or(0) as i64,
                            u64_of(&value, &["loc"]).unwrap_or(0) as i64,
                            u64_of(&value, &["children"]).unwrap_or(0) as i64,
                            str_of(&value, &["path"]),
                            str_of(&value, &["style"]),
                        ])?;
                        stats.tree += 1;
                    }
                    "flow" => {
                        canon_steps(&mut value, &res.route_keys);
                        ins_flow.execute(params![
                            str_of(&value, &["id"]),
                            stats.flows as i64,
                            json_text(&value)
                        ])?;
                        stats.flows += 1;
                    }
                    "tour" => {
                        canon_steps(&mut value, &res.route_keys);
                        ins_tour.execute(params![stats.tour as i64, json_text(&value)])?;
                        stats.tour += 1;
                    }
                    "health" => {
                        let issues = match value.as_object_mut().and_then(|m| m.remove("issues")) {
                            Some(Value::Array(a)) => a,
                            _ => Vec::new(),
                        };
                        for i in issues {
                            ins_issue.execute(params![
                                str_of(&i, &["id"]),
                                stats.issues as i64,
                                str_of(&i, &["severity"]),
                                str_of(&i, &["kind"]),
                                json_text(&i)
                            ])?;
                            stats.issues += 1;
                        }
                        ins_meta.execute(params!["health", json_text(&value)])?;
                    }
                    "screen" => {
                        screens.push(value);
                        stats.screens += 1;
                    }
                    "end" => {}
                    other => {
                        stats.skipped += 1;
                        if let Value::Array(a) = extra
                            .entry(other.to_string())
                            .or_insert_with(|| Value::Array(Vec::new()))
                        {
                            if a.len() < 10_000 {
                                a.push(value);
                            }
                        }
                    }
                }
            }
            ins_meta.execute(params!["screens", json_text(&Value::Array(screens))])?;
            if !extra.is_empty() {
                ins_meta.execute(params!["extra", json_text(&Value::Object(extra))])?;
            }
            ins_meta.execute(params![
                "imported_at",
                json_text(&Value::String(crate::util::now_iso()))
            ])?;
        }
        drop(res);
        if std::env::var_os("WALLPLAN_TIMING").is_some() {
            eprintln!("records: {:.2}s", start.elapsed().as_secs_f64());
        }
        finish(&tx, stats)?;
        if std::env::var_os("WALLPLAN_TIMING").is_some() {
            eprintln!("finish: {:.2}s", start.elapsed().as_secs_f64());
        }
        tx.commit()?;
        Ok(())
    }
}

/// After the records: resolve what streaming couldn't, then the derived tables and indexes.
fn finish(tx: &Transaction, stats: &mut ImportStats) -> Result<()> {
    // link ends whose file came after the link in the stream
    for (end, file) in [("a", "af"), ("b", "bf")] {
        let (n, p, d) = (format!("{end}n"), format!("{end}p"), format!("{end}d"));
        tx.execute(
            &format!(
                "UPDATE links SET {n}=f.node, {p}=f.pkg, {d}=f.dir, {file}=links.{end} FROM files f
                 WHERE links.{file} IS NULL AND links.{end} LIKE 'f:%' AND f.path = substr(links.{end}, 3)"
            ),
            [],
        )?;
    }

    // nodes: ancestors, and totals with descendants
    let nodes: Vec<(String, Option<String>, i64, i64)> = {
        let mut st = tx.prepare("SELECT id, parent FROM nodes")?;
        let rows = st.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?;
        let mut v = Vec::new();
        for row in rows {
            let (id, parent) = row?;
            v.push((id, parent, 0, 0));
        }
        v
    };
    let mut direct: HashMap<String, (i64, i64)> = HashMap::new();
    {
        let mut st = tx.prepare("SELECT node, COUNT(*), COALESCE(SUM(loc),0) FROM files WHERE node IS NOT NULL GROUP BY node")?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        for row in rows {
            let (n, c, l) = row?;
            direct.insert(n, (c, l));
        }
    }
    let parent: HashMap<&str, Option<&str>> = nodes
        .iter()
        .map(|(id, p, ..)| (id.as_str(), p.as_deref()))
        .collect();
    let mut totals: HashMap<&str, (i64, i64)> = HashMap::new();
    {
        let mut ins = tx.prepare(
            "INSERT OR REPLACE INTO node_anc(node, anc, parent, depth) VALUES (?1,?2,?3,?4)",
        )?;
        for (id, ..) in &nodes {
            let (c, l) = direct.get(id).copied().unwrap_or((0, 0));
            let mut cur: Option<&str> = Some(id.as_str());
            let mut depth = 0;
            let mut seen = 0;
            while let Some(a) = cur {
                let p = parent
                    .get(a)
                    .copied()
                    .flatten()
                    .filter(|p| parent.contains_key(p));
                ins.execute(params![id, a, p.unwrap_or(""), depth])?;
                let t = totals.entry(a).or_insert((0, 0));
                t.0 += c;
                t.1 += l;
                depth += 1;
                seen += 1;
                cur = p;
                if seen > 1000 {
                    break; // a cycle in parents; the build reports those
                }
            }
        }
        let mut up = tx.prepare("UPDATE nodes SET tfiles=?2, tloc=?3, files=CASE WHEN files=0 THEN ?4 ELSE files END, loc=CASE WHEN loc=0 THEN ?5 ELSE loc END WHERE id=?1")?;
        for (id, ..) in &nodes {
            let (tf, tl) = totals.get(id.as_str()).copied().unwrap_or((0, 0));
            let (df, dl) = direct.get(id).copied().unwrap_or((0, 0));
            up.execute(params![id, tf, tl, df, dl])?;
        }
    }

    // packages: ancestors
    {
        let pkgs: HashMap<String, Option<String>> = {
            let mut st = tx.prepare("SELECT id, parent FROM packages")?;
            let rows = st.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut ins =
            tx.prepare("INSERT OR REPLACE INTO pkg_anc(pkg, anc, depth) VALUES (?1,?2,?3)")?;
        for id in pkgs.keys() {
            let mut cur = Some(id.as_str());
            let mut depth = 0;
            while let Some(a) = cur {
                ins.execute(params![id, a, depth])?;
                depth += 1;
                cur = pkgs
                    .get(a)
                    .and_then(|p| p.as_deref())
                    .filter(|p| pkgs.contains_key(*p));
                if depth > 1000 {
                    break;
                }
            }
        }
    }

    tree_intervals(tx)?;

    tx.execute(
        "INSERT INTO links_nn(an, bn, k, w, n) SELECT an, bn, k, SUM(w), COUNT(*) FROM links
         WHERE an IS NOT NULL AND bn IS NOT NULL AND an <> bn GROUP BY an, bn, k",
        [],
    )?;
    for (name, create) in GENERATED_INDEXES {
        let t = Instant::now();
        tx.execute_batch(create)?;
        if std::env::var_os("WALLPLAN_TIMING").is_some() {
            eprintln!("  index {name}: {:.2}s", t.elapsed().as_secs_f64());
        }
    }
    let _ = stats;
    Ok(())
}

/// The tree's pre-order numbers, subtree ends and depths (`pre`, `hi`, `depth`); items whose parent is missing
/// hang off the root.
fn tree_intervals(tx: &Transaction) -> Result<()> {
    let rows: Vec<(i64, String, Option<String>, i64)> = {
        let mut st = tx.prepare("SELECT seq, ref, parent, ord FROM tree ORDER BY seq")?;
        let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        r.collect::<rusqlite::Result<_>>()?
    };
    if rows.is_empty() {
        return Ok(());
    }
    let at: HashMap<&str, usize> = rows.iter().enumerate().map(|(i, r)| (r.1.as_str(), i)).collect();
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); rows.len()];
    let mut roots: Vec<usize> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        match r.2.as_deref().and_then(|p| at.get(p)).filter(|&&p| p != i) {
            Some(&p) => kids[p].push(i),
            None => roots.push(i),
        }
    }
    for k in kids.iter_mut() {
        k.sort_by_key(|&i| (rows[i].3, i));
    }
    let mut pre = vec![i64::MAX; rows.len()];
    let mut hi = vec![0i64; rows.len()];
    let mut depth = vec![0i64; rows.len()];
    let mut n = 0i64;
    // the first root is the tree's root; any other parentless items go under it
    let top = roots[0];
    let extra: Vec<usize> = roots[1..].to_vec();
    kids[top].extend(extra);
    let mut stack: Vec<(usize, bool)> = vec![(top, false)];
    while let Some((i, done)) = stack.pop() {
        if done {
            hi[i] = n;
            continue;
        }
        if pre[i] != i64::MAX {
            continue; // a cycle
        }
        pre[i] = n;
        n += 1;
        stack.push((i, true));
        for &c in kids[i].iter().rev() {
            if pre[c] == i64::MAX {
                depth[c] = depth[i] + 1;
                stack.push((c, false));
            }
        }
    }
    let mut up = tx.prepare("UPDATE tree SET pre=?2, hi=?3, depth=?4 WHERE seq=?1")?;
    for (i, r) in rows.iter().enumerate() {
        if pre[i] != i64::MAX {
            up.execute(params![r.0, pre[i], hi[i], depth[i]])?;
        }
    }
    Ok(())
}

impl Store {
    /// Import a Floorplan `graph.json` (one document, as Floorplan's build writes it), so a Floorplan map can be
    /// served in place. Floorplan maps are small enough to read whole; wallplan's own builds write NDJSON.
    pub fn import_graph_json_file(&mut self, path: &Path) -> Result<ImportStats> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let g: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .with_context(|| format!("parsing {}", path.display()))?;
        self.import_records(graph_json_records(g).into_iter().map(Ok))
    }
}

/// The records of a graph.json document, in graph.ndjson order.
pub fn graph_json_records(g: Value) -> Vec<Record> {
    let Value::Object(mut g) = g else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut header = Map::new();
    for k in ["schema", "compat", "meta", "project"] {
        if let Some(v) = g.remove(k) {
            header.insert(k.into(), v);
        }
    }
    out.push(Record {
        t: "meta".into(),
        value: Value::Object(header),
    });
    for (key, t) in [
        ("nodes", "node"),
        ("packages", "package"),
        ("files", "file"),
        ("routes", "route"),
        ("tree", "tree"),
        ("links", "link"),
        ("flows", "flow"),
        ("tour", "tour"),
    ] {
        if let Some(Value::Array(list)) = g.remove(key) {
            out.extend(list.into_iter().map(|value| Record { t: t.into(), value }));
        }
    }
    if let Some(h) = g.remove("health") {
        out.push(Record {
            t: "health".into(),
            value: h,
        });
    }
    if let Some(Value::Array(list)) = g.remove("screens") {
        out.extend(list.into_iter().map(|value| Record {
            t: "screen".into(),
            value,
        }));
    }
    out
}
