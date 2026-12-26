//! Boards: one level of the map at a time, with links between its cards aggregated in SQL.
//!
//! Board refs:
//!
//! | ref | board |
//! |---|---|
//! | none / `root` | the top-level nodes |
//! | `n:<id>` | a node: its child nodes, then its own files grouped into packages and folders |
//! | `pkg:<dir>` / `pkg:<dir>@n:<id>` | a package (optionally only the files of one node in it): sub-packages and files |
//! | `d:<scope>\|<folder>` | a folder chip inside the board `<scope>` (`n:<id>`, `pkg:…`, `root`) |
//! | `f:<path>` | a file: its routes |
//!
//! Inside a node board, a node's files are drawn as package cards when they sit in packages below the
//! package that holds them all; files left over are drawn one by one, or, when there are more than
//! [`GROUP_AT`] of them, gathered into folder chips by the first folder they don't share (as Floorplan does).

use crate::Store;
use anyhow::{bail, Result};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// More files than this directly on one board are gathered into folder chips.
pub const GROUP_AT: u64 = 24;

/// One card on a board.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Card {
    /// The thing's ref: `n:<id>`, `pkg:<dir>`, `d:<scope>|<folder>`, `f:<path>`, `r:<METHOD /path>`.
    #[serde(rename = "ref")]
    pub r#ref: String,
    /// `node`, `package`, `folder`, `file`, `route`.
    #[serde(rename = "type")]
    pub kind_of: &'static str,
    /// Name to show (edits applied).
    pub label: String,
    /// One-line description (edits applied).
    pub summary: String,
    /// Node kind (`ui`, `service`, …), package kind (`cargo`, `npm`, …), file language, or route method.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Folder / file path, package dir, route path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Files inside (with descendants) and their lines of code.
    pub files: u64,
    pub loc: u64,
    /// The board to open when the card is expanded, if it has anything inside.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open: Option<String>,
    /// How many things are directly inside (child nodes + files, sub-packages + files, routes).
    #[serde(rename = "children")]
    pub inside: u64,
    /// The package a file card sits in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pkg: Option<String>,
    /// Open comment threads on this ref.
    pub comments: u64,
    /// Fields with a user edit applied (`label`, `summary`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub edited: Vec<String>,
    /// Where the person put the card on this board, if they moved it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pos: Option<Pos>,
    /// The generated record as in graph.json (node, package, file or route), with edits applied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Where a card was moved to.
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
pub struct Pos {
    pub x: f64,
    pub y: f64,
}

/// Links between two cards of a board: every file-level link underneath, summed by kind.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BoardLink {
    pub a: String,
    pub b: String,
    pub k: String,
    /// Sum of the underlying links' weights.
    pub w: u64,
    /// How many underlying links.
    pub n: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Crumb {
    /// The thing's ref (None for the top).
    #[serde(rename = "ref")]
    pub r#ref: Option<String>,
    /// The board ref to open (None for the top).
    pub open: Option<String>,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Board {
    /// The board ref asked for (None for the top).
    #[serde(rename = "ref")]
    pub r#ref: Option<String>,
    /// The card of the thing this board is inside (None for the top).
    pub node: Option<Card>,
    /// From the top down to this board (this board last).
    pub crumbs: Vec<Crumb>,
    pub children: Vec<Card>,
    pub links: Vec<BoardLink>,
}

#[derive(Debug, Clone, PartialEq)]
enum Scope {
    Root,
    Node(String),
    Package { pkg: String, node: Option<String> },
    Folder { scope: Box<Scope>, key: String },
    File(String),
}

impl Scope {
    fn parse(r: Option<&str>) -> Result<Scope> {
        let r = r.unwrap_or("").trim();
        if r.is_empty() || r == "root" {
            return Ok(Scope::Root);
        }
        if let Some(id) = r.strip_prefix("n:") {
            return Ok(Scope::Node(id.to_string()));
        }
        if r.starts_with("pkg:") {
            return Ok(match r.rsplit_once("@n:") {
                Some((pkg, node)) => Scope::Package {
                    pkg: pkg.to_string(),
                    node: Some(node.to_string()),
                },
                None => Scope::Package {
                    pkg: r.to_string(),
                    node: None,
                },
            });
        }
        if let Some(rest) = r.strip_prefix("d:") {
            let Some((scope, key)) = rest.rsplit_once('|') else {
                bail!("bad folder ref {r}")
            };
            let scope = Scope::parse(Some(scope))?;
            if matches!(scope, Scope::Folder { .. } | Scope::File(_)) {
                bail!("bad folder ref {r}");
            }
            return Ok(Scope::Folder {
                scope: Box::new(scope),
                key: key.to_string(),
            });
        }
        if let Some(p) = r.strip_prefix("f:") {
            return Ok(Scope::File(p.to_string()));
        }
        bail!("unknown board ref {r}")
    }
    fn key(&self) -> String {
        match self {
            Scope::Root => "root".into(),
            Scope::Node(n) => format!("n:{n}"),
            Scope::Package { pkg, node: Some(n) } => format!("{pkg}@n:{n}"),
            Scope::Package { pkg, node: None } => pkg.clone(),
            Scope::Folder { scope, key } => format!("d:{}|{key}", scope.key()),
            Scope::File(p) => format!("f:{p}"),
        }
    }
}

/// Files of one node in one package in one folder: the unit boards are built from.
#[derive(Debug, Clone)]
struct Group {
    node: Option<String>,
    pkg: String,
    dir: String,
    files: u64,
    loc: u64,
}

/// What each group is drawn as.
#[derive(Default)]
struct Layout {
    /// card ref per group, None = its files are drawn one by one
    assign: Vec<Option<String>>,
    /// package cards in order: id → (files, loc)
    pkgs: BTreeMap<String, (u64, u64)>,
    /// folder chips: ref → (folder, files, loc)
    chips: BTreeMap<String, (String, u64, u64)>,
}

pub(crate) type Edits = HashMap<String, HashMap<String, String>>;

fn segs(dir: &str) -> Vec<&str> {
    if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    }
}

/// Gather the groups at `idx` into folder chips when they hold more than GROUP_AT files.
fn chip(scope_key: &str, groups: &[Group], idx: &[usize], lay: &mut Layout) {
    let total: u64 = idx.iter().map(|&i| groups[i].files).sum();
    if total <= GROUP_AT || idx.is_empty() {
        return;
    }
    let mut common: Vec<&str> = segs(&groups[idx[0]].dir);
    for &i in idx {
        let d = segs(&groups[i].dir);
        let n = common
            .iter()
            .zip(d.iter())
            .take_while(|(a, b)| a == b)
            .count();
        common.truncate(n);
    }
    let mut by_key: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for &i in idx {
        let d = segs(&groups[i].dir);
        if d.len() > common.len() {
            by_key
                .entry(d[..=common.len()].join("/"))
                .or_default()
                .push(i);
        }
    }
    for (key, members) in by_key {
        let files: u64 = members.iter().map(|&i| groups[i].files).sum();
        if files < 2 {
            continue;
        }
        let loc = members.iter().map(|&i| groups[i].loc).sum();
        let r = format!("d:{scope_key}|{key}");
        for &i in &members {
            lay.assign[i] = Some(r.clone());
        }
        lay.chips.insert(r, (key, files, loc));
    }
}

pub(crate) fn apply_edits(card: &mut Card, edits: &Edits) {
    let Some(m) = edits.get(&card.r#ref) else {
        return;
    };
    if let Some(v) = m.get("label").or_else(|| m.get("name")) {
        card.label = v.clone();
        card.edited.push("label".into());
    }
    if let Some(v) = m.get("summary").or_else(|| m.get("description")) {
        card.summary = v.clone();
        card.edited.push("summary".into());
    }
    if let Some(Value::Object(d)) = card.data.as_mut() {
        for (field, v) in m {
            let key = match (card.kind_of, field.as_str()) {
                ("file" | "route", "label" | "name") => "name",
                ("file" | "route", "summary" | "description") => "d",
                (_, "label" | "name") => "label",
                (_, "summary" | "description") => "summary",
                _ => continue,
            };
            d.insert(key.into(), Value::String(v.clone()));
        }
    }
}

pub(crate) fn parse_json(s: &str) -> Option<Value> {
    serde_json::from_str(s).ok()
}

impl Store {
    pub(crate) fn all_edits(&self) -> Result<Edits> {
        let mut st = self
            .conn
            .prepare_cached("SELECT ref, field, value FROM edits")?;
        let mut out: Edits = HashMap::new();
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (r, f, v) = row?;
            out.entry(r).or_default().insert(f, v);
        }
        Ok(out)
    }

    pub(crate) fn open_threads(&self) -> Result<HashMap<String, u64>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT ref, COUNT(*) FROM comments WHERE parent_id IS NULL AND resolved_at IS NULL GROUP BY ref")?;
        let rows = st.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Package chain from the outermost package down to `pkg` (empty when `pkg` is unknown or '').
    fn chain(&self, pkg: &str, cache: &mut HashMap<String, Vec<String>>) -> Result<Vec<String>> {
        if pkg.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(c) = cache.get(pkg) {
            return Ok(c.clone());
        }
        let mut st = self
            .conn
            .prepare_cached("SELECT anc FROM pkg_anc WHERE pkg=?1 ORDER BY depth DESC")?;
        let c: Vec<String> = st
            .query_map([pkg], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        cache.insert(pkg.to_string(), c.clone());
        Ok(c)
    }

    fn groups(&self, scope: &Scope) -> Result<Vec<Group>> {
        let map = |r: &rusqlite::Row| -> rusqlite::Result<Group> {
            Ok(Group {
                node: r.get(0)?,
                pkg: r.get(1)?,
                dir: r.get(2)?,
                files: r.get::<_, i64>(3)? as u64,
                loc: r.get::<_, i64>(4)? as u64,
            })
        };
        const COLS: &str = "SELECT node, pkg, dir, COUNT(*), COALESCE(SUM(loc),0) FROM files";
        const GROUP: &str = "GROUP BY node, pkg, dir ORDER BY dir, pkg";
        Ok(match scope {
            Scope::Root => {
                let mut st = self
                    .conn
                    .prepare_cached(&format!("{COLS} WHERE node IS NULL {GROUP}"))?;
                let v = st.query_map([], map)?.collect::<rusqlite::Result<_>>()?;
                v
            }
            Scope::Node(n) => {
                let mut st = self
                    .conn
                    .prepare_cached(&format!("{COLS} WHERE node = ?1 {GROUP}"))?;
                let v = st.query_map([n], map)?.collect::<rusqlite::Result<_>>()?;
                v
            }
            Scope::Package { pkg, node } => {
                let mut st = self.conn.prepare_cached(&format!(
                    "{COLS} WHERE pkg IN (SELECT pkg FROM pkg_anc WHERE anc = ?1) AND (?2 IS NULL OR node = ?2) {GROUP}"
                ))?;
                let v = st
                    .query_map(params![pkg, node], map)?
                    .collect::<rusqlite::Result<_>>()?;
                v
            }
            Scope::Folder { .. } | Scope::File(_) => Vec::new(),
        })
    }

    /// The package that holds every file of the scope (nothing to draw for it), if any.
    fn base(
        &self,
        scope: &Scope,
        groups: &[Group],
        cache: &mut HashMap<String, Vec<String>>,
    ) -> Result<Option<String>> {
        if let Scope::Package { pkg, .. } = scope {
            return Ok(Some(pkg.clone()));
        }
        let total: u64 = groups.iter().map(|g| g.files).sum();
        let mut count: HashMap<String, (u64, usize)> = HashMap::new();
        for g in groups {
            for (depth, p) in self.chain(&g.pkg, cache)?.into_iter().enumerate() {
                count.entry(p).or_insert((0, depth)).0 += g.files;
            }
        }
        Ok(count
            .into_iter()
            .filter(|(_, (c, _))| *c == total && total > 0)
            .max_by_key(|(_, (_, d))| *d)
            .map(|(p, _)| p))
    }

    fn layout(
        &self,
        scope: &Scope,
        groups: &[Group],
        cache: &mut HashMap<String, Vec<String>>,
    ) -> Result<Layout> {
        let mut lay = Layout {
            assign: vec![None; groups.len()],
            ..Default::default()
        };
        let base = self.base(scope, groups, cache)?;
        let mut single = Vec::new();
        for (i, g) in groups.iter().enumerate() {
            let chain = self.chain(&g.pkg, cache)?;
            let below = match &base {
                Some(b) => chain.iter().position(|p| p == b).map(|at| at + 1),
                None => Some(0),
            };
            match below.and_then(|at| chain.get(at)) {
                Some(p) => {
                    let e = lay.pkgs.entry(p.clone()).or_insert((0, 0));
                    e.0 += g.files;
                    e.1 += g.loc;
                    lay.assign[i] = Some(p.clone());
                }
                None => single.push(i),
            }
        }
        chip(&scope.key(), groups, &single, &mut lay);
        Ok(lay)
    }

    /// The groups of a folder chip, and the scope they were found in.
    fn folder_groups(
        &self,
        scope: &Scope,
        key: &str,
        cache: &mut HashMap<String, Vec<String>>,
    ) -> Result<Vec<Group>> {
        let groups = self.groups(scope)?;
        let lay = self.layout(scope, &groups, cache)?;
        let skey = scope.key();
        let target = format!("d:{skey}|{key}");
        let mut lay = lay;
        let mut current: Vec<usize> = (0..groups.len()).collect();
        loop {
            // the chip that is, or holds, the target
            let found = lay.chips.keys().find(|r| {
                **r == target || {
                    let k = &r[skey.len() + 3..];
                    key.starts_with(k) && key.as_bytes().get(k.len()) == Some(&b'/')
                }
            });
            let Some(found) = found.cloned() else {
                return Ok(Vec::new());
            };
            current.retain(|&i| lay.assign[i].as_deref() == Some(found.as_str()));
            if found == target {
                return Ok(current.iter().map(|&i| groups[i].clone()).collect());
            }
            let mut next = Layout {
                assign: vec![None; groups.len()],
                ..Default::default()
            };
            chip(&skey, &groups, &current, &mut next);
            if next.chips.is_empty() {
                return Ok(Vec::new());
            }
            lay = next;
        }
    }

    pub(crate) fn node_card(&self, id: &str) -> Result<Option<Card>> {
        let mut st = self.conn.prepare_cached(
            "SELECT id, label, kind, summary, tfiles, tloc, json, files, (SELECT COUNT(*) FROM nodes c WHERE c.parent = n.id) FROM nodes n WHERE id = ?1",
        )?;
        Ok(st.query_row([id], node_row).optional()?)
    }

    pub(crate) fn file_card(&self, path: &str) -> Result<Option<Card>> {
        let mut st = self.conn.prepare_cached(
            "SELECT path, name, d, lang, loc, json, (SELECT COUNT(*) FROM routes r WHERE r.file = f.path) FROM files f WHERE path = ?1",
        )?;
        Ok(st.query_row([path], file_row).optional()?)
    }

    pub(crate) fn package_card(&self, id: &str, files: u64, loc: u64, open: String) -> Result<Card> {
        let mut st = self.conn.prepare_cached(
            "SELECT dir, name, kind, json, (SELECT COUNT(*) FROM packages c WHERE c.parent = p.id) FROM packages p WHERE id = ?1",
        )?;
        let row = st
            .query_row([id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })
            .optional()?;
        let (dir, name, kind, json, subs) = row.unwrap_or_else(|| {
            (
                id.trim_start_matches("pkg:").to_string(),
                id.trim_start_matches("pkg:").to_string(),
                "folder".into(),
                "null".into(),
                0,
            )
        });
        let data = parse_json(&json);
        let summary = data
            .as_ref()
            .and_then(|d| d.get("summary").or(d.get("description")))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        Ok(Card {
            r#ref: id.to_string(),
            kind_of: "package",
            label: name,
            summary,
            kind: Some(kind),
            path: Some(dir),
            files,
            loc,
            open: Some(open),
            inside: files + subs as u64,
            comments: 0,
            edited: Vec::new(),
            pkg: None,
            pos: None,
            data: data.filter(|d| !d.is_null()),
        })
    }

    pub(crate) fn folder_card(r: &str, key: &str, base: &str, files: u64, loc: u64) -> Card {
        let rel = key
            .strip_prefix(base)
            .map(|k| k.trim_start_matches('/'))
            .filter(|k| !k.is_empty())
            .unwrap_or(key);
        Card {
            r#ref: r.to_string(),
            kind_of: "folder",
            label: format!("{rel}/"),
            summary: String::new(),
            kind: None,
            path: Some(key.to_string()),
            files,
            loc,
            open: Some(r.to_string()),
            inside: files,
            comments: 0,
            edited: Vec::new(),
            pkg: None,
            pos: None,
            data: None,
        }
    }

    fn crumbs(
        &self,
        scope: &Scope,
        edits: &Edits,
        cache: &mut HashMap<String, Vec<String>>,
    ) -> Result<Vec<Crumb>> {
        let mut out = vec![Crumb {
            r#ref: None,
            open: None,
            label: self.project_name()?,
        }];
        let node_crumbs = |out: &mut Vec<Crumb>, n: &str| -> Result<()> {
            let mut st = self.conn.prepare_cached(
                "SELECT a.anc, n.label FROM node_anc a JOIN nodes n ON n.id = a.anc WHERE a.node = ?1 ORDER BY a.depth DESC",
            )?;
            let rows = st.query_map([n], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (id, label) = row?;
                let r = format!("n:{id}");
                let label = edits
                    .get(&r)
                    .and_then(|m| m.get("label").or(m.get("name")))
                    .cloned()
                    .unwrap_or(label);
                out.push(Crumb {
                    r#ref: Some(r.clone()),
                    open: Some(r),
                    label,
                });
            }
            Ok(())
        };
        match scope {
            Scope::Root => {}
            Scope::Node(n) => node_crumbs(&mut out, n)?,
            Scope::Package { pkg, node } => {
                let base = match node {
                    Some(n) => {
                        node_crumbs(&mut out, n)?;
                        let s = Scope::Node(n.clone());
                        let g = self.groups(&s)?;
                        self.base(&s, &g, cache)?
                    }
                    None => None,
                };
                let chain = self.chain(pkg, cache)?;
                let from = base
                    .and_then(|b| chain.iter().position(|p| *p == b))
                    .map(|i| i + 1)
                    .unwrap_or(chain.len().saturating_sub(1));
                for p in chain.iter().skip(from) {
                    let name: String = self
                        .conn
                        .query_row("SELECT name FROM packages WHERE id=?1", [p], |r| r.get(0))
                        .optional()?
                        .unwrap_or_else(|| p.trim_start_matches("pkg:").to_string());
                    let label = edits
                        .get(p)
                        .and_then(|m| m.get("label").or(m.get("name")))
                        .cloned()
                        .unwrap_or(name);
                    let open = match node {
                        Some(n) => format!("{p}@n:{n}"),
                        None => p.clone(),
                    };
                    out.push(Crumb {
                        r#ref: Some(p.clone()),
                        open: Some(open),
                        label,
                    });
                }
            }
            Scope::Folder { scope: inner, key } => {
                out = self.crumbs(inner, edits, cache)?;
                let r = scope.key();
                out.push(Crumb {
                    r#ref: Some(r.clone()),
                    open: Some(r),
                    label: format!("{key}/"),
                });
            }
            Scope::File(p) => {
                let node: Option<Option<String>> = self
                    .conn
                    .query_row("SELECT node FROM files WHERE path=?1", [p], |r| r.get(0))
                    .optional()?;
                if let Some(Some(n)) = node {
                    node_crumbs(&mut out, &n)?;
                }
                let r = format!("f:{p}");
                let label = self.file_card(p)?.map(|mut c| {
                    apply_edits(&mut c, edits);
                    c.label
                });
                out.push(Crumb {
                    r#ref: Some(r.clone()),
                    open: Some(r),
                    label: label.unwrap_or_else(|| p.clone()),
                });
            }
        }
        Ok(out)
    }

    pub(crate) fn project_name(&self) -> Result<String> {
        let header: Option<String> = self
            .conn
            .query_row("SELECT json FROM meta WHERE key='header'", [], |r| r.get(0))
            .optional()?;
        let v = header.and_then(|h| parse_json(&h));
        Ok(v.as_ref()
            .and_then(|v| {
                v.pointer("/project/name")
                    .or_else(|| v.pointer("/meta/rootName"))
            })
            .and_then(|n| n.as_str())
            .unwrap_or("Map")
            .to_string())
    }

    /// One board: `ref` as in the module docs (None for the top level).
    pub fn board(&self, r#ref: Option<&str>) -> Result<Board> {
        let scope = Scope::parse(r#ref)?;
        let mut cache = HashMap::new();
        let edits = self.all_edits()?;
        let threads = self.open_threads()?;
        let skey = scope.key();
        let mut children: Vec<Card> = Vec::new();

        // the node whose children are child-node cards on this board
        let parent_node: Option<String> = match &scope {
            Scope::Root => Some(String::new()),
            Scope::Node(n) => Some(n.clone()),
            _ => None,
        };
        if let Some(pn) = &parent_node {
            let mut st = self.conn.prepare_cached(
                "SELECT id, label, kind, summary, tfiles, tloc, json, files, (SELECT COUNT(*) FROM nodes c WHERE c.parent = n.id)
                 FROM nodes n WHERE id IN (SELECT node FROM node_anc WHERE node = anc AND parent = ?1) ORDER BY ord",
            )?;
            let rows = st.query_map([pn], node_row)?;
            for row in rows {
                children.push(row?);
            }
        }

        // the board's own card
        let mut node = match &scope {
            Scope::Root => None,
            Scope::Node(n) => match self.node_card(n)? {
                Some(c) => Some(c),
                None => bail!("no node {n} in the map"),
            },
            Scope::Package { pkg, .. } => {
                let g = self.groups(&scope)?;
                let (f, l) = g.iter().fold((0, 0), |(f, l), g| (f + g.files, l + g.loc));
                Some(self.package_card(pkg, f, l, skey.clone())?)
            }
            Scope::Folder { key, .. } => Some(Self::folder_card(&skey, key, "", 0, 0)),
            Scope::File(p) => match self.file_card(p)? {
                Some(c) => Some(c),
                None => bail!("no file {p} in the map"),
            },
        };

        // groups of files drawn on this board, and what each is drawn as
        let (groups, lay) = match &scope {
            Scope::Root | Scope::Node(_) | Scope::Package { .. } => {
                let g = self.groups(&scope)?;
                let l = self.layout(&scope, &g, &mut cache)?;
                (g, l)
            }
            Scope::Folder { scope: inner, key } => {
                let g = self.folder_groups(inner, key, &mut cache)?;
                let mut l = Layout {
                    assign: vec![None; g.len()],
                    ..Default::default()
                };
                let all: Vec<usize> = (0..g.len()).collect();
                chip(&inner.key(), &g, &all, &mut l);
                if let Some(c) = node.as_mut() {
                    c.files = g.iter().map(|g| g.files).sum();
                    c.loc = g.iter().map(|g| g.loc).sum();
                    c.inside = c.files;
                }
                (g, l)
            }
            Scope::File(_) => (Vec::new(), Layout::default()),
        };

        let pkg_open = |p: &str| match &scope {
            Scope::Node(n) => format!("{p}@n:{n}"),
            Scope::Package { node: Some(n), .. } => format!("{p}@n:{n}"),
            Scope::Folder { scope: inner, .. } => match inner.as_ref() {
                Scope::Node(n) | Scope::Package { node: Some(n), .. } => format!("{p}@n:{n}"),
                _ => p.to_string(),
            },
            _ => p.to_string(),
        };
        for (p, (f, l)) in &lay.pkgs {
            children.push(self.package_card(p, *f, *l, pkg_open(p))?);
        }
        let folder_base = match &scope {
            Scope::Folder { key, .. } => key.clone(),
            _ => String::new(),
        };
        for (r, (key, f, l)) in &lay.chips {
            children.push(Self::folder_card(r, key, &folder_base, *f, *l));
        }
        {
            let mut st = self.conn.prepare_cached(
                "SELECT path, name, d, lang, loc, json, (SELECT COUNT(*) FROM routes r WHERE r.file = f.path)
                 FROM files f WHERE node IS ?1 AND pkg = ?2 AND dir = ?3 ORDER BY path",
            )?;
            for (i, g) in groups.iter().enumerate() {
                if lay.assign[i].is_some() {
                    continue;
                }
                let rows = st.query_map(params![g.node, g.pkg, g.dir], file_row)?;
                for row in rows {
                    children.push(row?);
                }
            }
        }
        if let Scope::File(p) = &scope {
            let mut st = self.conn.prepare_cached("SELECT key, method, path, name, d, json FROM routes WHERE file = ?1 ORDER BY line, id")?;
            let rows = st.query_map([p], route_row)?;
            for row in rows {
                children.push(row?);
            }
        }

        // user data over generated values
        let positions = self.positions(&skey)?;
        for c in children.iter_mut().chain(node.iter_mut()) {
            apply_edits(c, &edits);
            c.comments = threads.get(&c.r#ref).copied().unwrap_or(0);
        }
        for c in children.iter_mut() {
            c.pos = positions.get(&c.r#ref).map(|p| Pos { x: p[0], y: p[1] });
        }

        let links = self.board_links(&scope, &groups, &lay, &children, &mut cache)?;
        let crumbs = self.crumbs(&scope, &edits, &mut cache)?;
        Ok(Board {
            r#ref: r#ref
                .filter(|r| !r.is_empty() && *r != "root")
                .map(String::from),
            node,
            crumbs,
            children,
            links,
        })
    }

    fn board_links(
        &self,
        scope: &Scope,
        groups: &[Group],
        lay: &Layout,
        cards: &[Card],
        cache: &mut HashMap<String, Vec<String>>,
    ) -> Result<Vec<BoardLink>> {
        let _ = cache;
        let root_scope = match scope {
            Scope::Folder { scope, .. } => scope.as_ref(),
            s => s,
        };
        if matches!(scope, Scope::File(_)) {
            return Ok(Vec::new());
        }
        let mut acc: HashMap<(String, String, String), (u64, u64)> = HashMap::new();
        let mut add = |a: String, b: String, k: String, w: i64, n: i64| {
            let e = acc.entry((a, b, k)).or_insert((0, 0));
            e.0 += w as u64;
            e.1 += n as u64;
        };
        let parent_node: String = match scope {
            Scope::Root => String::new(),
            Scope::Node(n) => n.clone(),
            _ => "\u{0}".into(), // no child-node cards
        };

        // node-level rollup: links between two child nodes' subtrees
        if matches!(scope, Scope::Root | Scope::Node(_)) {
            let mut st = self.conn.prepare_cached(
                "SELECT 'n:' || ca.anc, 'n:' || cb.anc, x.k, SUM(x.w), SUM(x.n) FROM links_nn x
                 JOIN node_anc ca ON ca.node = x.an AND ca.parent = ?1
                 JOIN node_anc cb ON cb.node = x.bn AND cb.parent = ?1
                 WHERE x.an <> ?1 AND x.bn <> ?1 AND ca.anc <> cb.anc GROUP BY 1, 2, 3",
            )?;
            let rows = st.query_map([&parent_node], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
            for row in rows {
                let (a, b, k, w, n) = row?;
                add(a, b, k, w, n);
            }
        }

        // file-level links touching this board's own files
        if !groups.is_empty() {
            self.conn.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS lmap (node TEXT, pkg TEXT, dir TEXT, card TEXT, PRIMARY KEY (node, pkg, dir)) WITHOUT ROWID;
                 CREATE TEMP TABLE IF NOT EXISTS cmap (ref TEXT PRIMARY KEY, card TEXT) WITHOUT ROWID;
                 DELETE FROM temp.lmap; DELETE FROM temp.cmap;",
            )?;
            {
                let mut ins = self.conn.prepare_cached(
                    "INSERT OR REPLACE INTO temp.lmap(node, pkg, dir, card) VALUES (?1,?2,?3,?4)",
                )?;
                for (i, g) in groups.iter().enumerate() {
                    ins.execute(params![
                        g.node.as_deref().unwrap_or(""),
                        g.pkg,
                        g.dir,
                        lay.assign[i]
                    ])?;
                }
                let mut ins = self.conn.prepare_cached(
                    "INSERT OR REPLACE INTO temp.cmap(ref, card) SELECT pkg, ?1 FROM pkg_anc WHERE anc = ?1",
                )?;
                for p in lay.pkgs.keys() {
                    ins.execute([p])?;
                }
            }
            let select = "SELECT ka, kb, k, SUM(w), COUNT(*) FROM (SELECT
                   CASE WHEN la.dir IS NOT NULL THEN COALESCE(la.card, l.af) WHEN ca.anc IS NOT NULL THEN 'n:' || ca.anc ELSE xa.card END AS ka,
                   CASE WHEN lb.dir IS NOT NULL THEN COALESCE(lb.card, l.bf) WHEN cb.anc IS NOT NULL THEN 'n:' || cb.anc ELSE xb.card END AS kb,
                   l.k AS k, l.w AS w
                 FROM l
                 LEFT JOIN temp.lmap la ON la.node = l.an AND la.pkg = l.ap AND la.dir = l.ad
                 LEFT JOIN node_anc ca ON ca.node = l.an AND ca.parent = ?2
                 LEFT JOIN temp.cmap xa ON xa.ref = l.ap AND l.ad IS NULL
                 LEFT JOIN temp.lmap lb ON lb.node = l.bn AND lb.pkg = l.bp AND lb.dir = l.bd
                 LEFT JOIN node_anc cb ON cb.node = l.bn AND cb.parent = ?2
                 LEFT JOIN temp.cmap xb ON xb.ref = l.bp AND l.bd IS NULL
               ) WHERE ka IS NOT NULL AND kb IS NOT NULL AND ka <> kb GROUP BY 1, 2, 3";
            let (with, p1): (&str, String) = match root_scope {
                Scope::Root => ("WITH l AS (SELECT * FROM links WHERE an IS NULL AND ?1 = ?1)", String::new()),
                Scope::Node(n) => (
                    "WITH l AS (SELECT * FROM links WHERE an = ?1 UNION ALL SELECT * FROM links WHERE bn = ?1 AND an IS NOT ?1)",
                    n.clone(),
                ),
                Scope::Package { pkg, .. } => (
                    "WITH sub AS (SELECT pkg FROM pkg_anc WHERE anc = ?1),
                     l AS (SELECT * FROM links WHERE ap IN sub UNION ALL SELECT * FROM links WHERE bp IN sub AND (ap IS NULL OR ap NOT IN sub))",
                    pkg.clone(),
                ),
                _ => unreachable!(),
            };
            let mut st = self.conn.prepare_cached(&format!("{with} {select}"))?;
            let rows = st.query_map(params![p1, parent_node], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
            for row in rows {
                let (a, b, k, w, n) = row?;
                add(a, b, k, w, n);
            }
        }

        let on_board: std::collections::HashSet<&str> =
            cards.iter().map(|c| c.r#ref.as_str()).collect();
        let mut out: Vec<BoardLink> = acc
            .into_iter()
            .filter(|((a, b, _), _)| on_board.contains(a.as_str()) && on_board.contains(b.as_str()))
            .map(|((a, b, k), (w, n))| BoardLink { a, b, k, w, n })
            .collect();
        out.sort_by(|x, y| {
            y.w.cmp(&x.w)
                .then_with(|| (&x.a, &x.b, &x.k).cmp(&(&y.a, &y.b, &y.k)))
        });
        Ok(out)
    }
}

fn node_row(r: &rusqlite::Row) -> rusqlite::Result<Card> {
    let id: String = r.get(0)?;
    let json: String = r.get(6)?;
    let direct: i64 = r.get(7)?;
    let kids: i64 = r.get(8)?;
    let inside = (direct + kids) as u64;
    let rf = format!("n:{id}");
    Ok(Card {
        r#ref: rf.clone(),
        kind_of: "node",
        label: r.get(1)?,
        summary: r.get(3)?,
        kind: Some(r.get(2)?),
        path: None,
        files: r.get::<_, i64>(4)? as u64,
        loc: r.get::<_, i64>(5)? as u64,
        open: (inside > 0).then_some(rf),
        inside,
        comments: 0,
        edited: Vec::new(),
        pkg: None,
        pos: None,
        data: parse_json(&json),
    })
}

fn file_row(r: &rusqlite::Row) -> rusqlite::Result<Card> {
    let path: String = r.get(0)?;
    let name: String = r.get(1)?;
    let json: String = r.get(5)?;
    let routes = r.get::<_, i64>(6)? as u64;
    let rf = format!("f:{path}");
    let data = parse_json(&json);
    Ok(Card {
        r#ref: rf.clone(),
        kind_of: "file",
        label: if name.is_empty() {
            path.rsplit('/').next().unwrap_or(&path).to_string()
        } else {
            name
        },
        summary: r.get(2)?,
        kind: r.get(3)?,
        path: Some(path),
        files: 1,
        loc: r.get::<_, i64>(4)? as u64,
        open: (routes > 0).then_some(rf),
        inside: routes,
        comments: 0,
        edited: Vec::new(),
        pkg: data
            .as_ref()
            .and_then(|d| d.get("pkg"))
            .and_then(|v| v.as_str())
            .map(String::from),
        pos: None,
        data,
    })
}

pub(crate) fn route_row(r: &rusqlite::Row) -> rusqlite::Result<Card> {
    let key: String = r.get(0)?;
    let name: String = r.get(3)?;
    let json: String = r.get(5)?;
    Ok(Card {
        r#ref: format!("r:{key}"),
        kind_of: "route",
        label: if name.is_empty() { key.clone() } else { name },
        summary: r.get(4)?,
        kind: Some(r.get(1)?),
        path: Some(r.get(2)?),
        files: 0,
        loc: 0,
        open: None,
        inside: 0,
        comments: 0,
        edited: Vec::new(),
        pkg: None,
        pos: None,
        data: parse_json(&json),
    })
}

impl Store {
    /// Links directly between any two of `refs` (file and route refs by their links, node refs by the node
    /// rollup), summed by kind. Used to draw an answer's cards.
    pub fn links_among(&self, refs: &[String]) -> Result<Vec<BoardLink>> {
        let set: std::collections::HashSet<&str> = refs.iter().map(|s| s.as_str()).collect();
        let mut acc: HashMap<(String, String, String), (u64, u64)> = HashMap::new();
        let mut st = self.conn.prepare_cached(
            "SELECT a, b, k, w FROM links WHERE af = ?1 OR (a = ?1 AND af IS NULL)",
        )?;
        for r in refs.iter().filter(|r| !r.starts_with("n:")) {
            let rows = st.query_map([r], |x| {
                Ok((
                    x.get::<_, String>(0)?,
                    x.get::<_, String>(1)?,
                    x.get::<_, String>(2)?,
                    x.get::<_, i64>(3)?,
                ))
            })?;
            for row in rows {
                let (a, b, k, w) = row?;
                if set.contains(a.as_str()) && set.contains(b.as_str()) && a != b {
                    let e = acc.entry((a, b, k)).or_insert((0, 0));
                    e.0 += w as u64;
                    e.1 += 1;
                }
            }
        }
        let nodes: Vec<&str> = refs.iter().filter_map(|r| r.strip_prefix("n:")).collect();
        if nodes.len() > 1 {
            let mut st = self
                .conn
                .prepare_cached("SELECT bn, k, w, n FROM links_nn WHERE an = ?1")?;
            for a in &nodes {
                let rows = st.query_map([a], |x| {
                    Ok((
                        x.get::<_, String>(0)?,
                        x.get::<_, String>(1)?,
                        x.get::<_, i64>(2)?,
                        x.get::<_, i64>(3)?,
                    ))
                })?;
                for row in rows {
                    let (b, k, w, n) = row?;
                    if nodes.contains(&b.as_str()) {
                        let e = acc
                            .entry((format!("n:{a}"), format!("n:{b}"), k))
                            .or_insert((0, 0));
                        e.0 += w as u64;
                        e.1 += n as u64;
                    }
                }
            }
        }
        let mut out: Vec<BoardLink> = acc
            .into_iter()
            .map(|((a, b, k), (w, n))| BoardLink { a, b, k, w, n })
            .collect();
        out.sort_by(|x, y| y.w.cmp(&x.w).then_with(|| (&x.a, &x.b).cmp(&(&y.a, &y.b))));
        Ok(out)
    }
}
