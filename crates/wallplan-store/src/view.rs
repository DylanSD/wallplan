//! The grouped view (docs/rust/VIEW.md): what is on screen for a zoom target and a set of opened cards, with
//! every file-level link lifted to the deepest visible cards that hold its two ends.
//!
//! The tree is imported with each item's pre-order number `pre` and subtree end `hi` (an item `x` lies inside
//! `y` exactly when `y.pre <= x.pre < y.hi`), and every link end with the tree item it stands for. A view keeps
//! those in memory ([`ViewIndex`], loaded once per import): it marks, for the visible cards from the outside
//! in, the positions each one covers, then reads each link's two ends from that array. No SQL runs per link,
//! so a view of a map with a million links answers in a few milliseconds.

use crate::board::{apply_edits, Card, Crumb, Edits};
use crate::util::now_iso;
use crate::{BoardLink, Pos, Store};
use anyhow::{bail, Result};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

const NONE: u32 = u32::MAX;

/// A link between two visible cards (the sum of the file-level links underneath).
pub type ViewLink = BoardLink;

/// One card on screen.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ViewItem {
    #[serde(flatten)]
    pub card: Card,
    /// The visible card it is drawn inside (an opened card), or None at the zoom target's level.
    pub parent: Option<String>,
    /// 0 for the zoom target's children, 1 inside one of them, …
    pub depth: u32,
    /// Opened in place: its children are in `items`.
    #[serde(rename = "isOpen")]
    pub is_open: bool,
    /// Has children (can be opened or zoomed into).
    pub expandable: bool,
}

/// How long the parts of a view took (not serialised).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ViewTimings {
    /// Loading the tree and links into memory (0 when already loaded).
    pub load_ms: f64,
    pub lift_ms: f64,
    pub cards_ms: f64,
    pub total_ms: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct View {
    /// The zoom target's card (None at the top).
    pub root: Option<Card>,
    pub crumbs: Vec<Crumb>,
    pub items: Vec<ViewItem>,
    pub links: Vec<ViewLink>,
    /// The opened cards that are on screen (the request's, less those not visible, plus `reveal`'s ancestors).
    pub open: Vec<String>,
    #[serde(skip)]
    pub timings: ViewTimings,
}

/// The tree and link ends in memory, by pre-order number.
pub(crate) struct ViewIndex {
    stamp: Option<String>,
    refs: Vec<String>,
    at: HashMap<String, u32>,
    parent: Vec<u32>,
    hi: Vec<u32>,
    kind: Vec<&'static str>,
    label: Vec<String>,
    summary: Vec<String>,
    path: Vec<Option<String>>,
    /// How a group got its label: folder, anchor, range, role, named.
    style: Vec<Option<String>>,
    files: Vec<u64>,
    loc: Vec<u64>,
    kids_off: Vec<u32>,
    kids: Vec<u32>,
    la: Vec<u32>,
    lb: Vec<u32>,
    lk: Vec<u8>,
    lw: Vec<u32>,
    kinds: Vec<String>,
}

fn type_name(t: &str) -> &'static str {
    match t {
        "root" => "root",
        "node" => "node",
        "external" => "external",
        "package" => "package",
        "folder" => "folder",
        "file" => "file",
        "route" => "route",
        _ => "group",
    }
}

impl ViewIndex {
    fn children(&self, p: u32) -> &[u32] {
        &self.kids[self.kids_off[p as usize] as usize..self.kids_off[p as usize + 1] as usize]
    }
    fn inside(&self, x: u32, y: u32) -> bool {
        y <= x && x < self.hi[y as usize]
    }
}

impl Store {
    /// The in-memory view index, (re)loaded when the graph was imported since.
    pub(crate) fn view_index(&self) -> Result<(Arc<ViewIndex>, f64)> {
        let stamp = self.imported_at()?;
        if let Some(ix) = self.view_index.borrow().as_ref() {
            if ix.stamp == stamp {
                return Ok((ix.clone(), 0.0));
            }
        }
        let t = Instant::now();
        let ix = Arc::new(self.load_view_index(stamp)?);
        *self.view_index.borrow_mut() = Some(ix.clone());
        Ok((ix, t.elapsed().as_secs_f64() * 1000.0))
    }

    /// Load what [`Store::view`] needs into memory now (a server does this at start).
    pub fn warm_view(&self) -> Result<()> {
        self.view_index().map(|_| ())
    }

    fn load_view_index(&self, stamp: Option<String>) -> Result<ViewIndex> {
        let mut ix = ViewIndex {
            stamp,
            refs: vec![],
            at: HashMap::new(),
            parent: vec![],
            hi: vec![],
            kind: vec![],
            label: vec![],
            summary: vec![],
            path: vec![],
            style: vec![],
            files: vec![],
            loc: vec![],
            kids_off: vec![],
            kids: vec![],
            la: vec![],
            lb: vec![],
            lk: vec![],
            lw: vec![],
            kinds: vec![],
        };
        let mut seq_pre: Vec<u32> = vec![];
        let mut parent_ref: Vec<Option<String>> = vec![];
        {
            let mut st = self.conn.prepare(
                "SELECT seq, ref, parent, type, label, summary, files, loc, path, hi, style FROM tree WHERE pre IS NOT NULL ORDER BY pre",
            )?;
            let mut q = st.query([])?;
            while let Some(r) = q.next()? {
                let seq: i64 = r.get(0)?;
                let pre = ix.refs.len() as u32;
                if seq as usize >= seq_pre.len() {
                    seq_pre.resize(seq as usize + 1, NONE);
                }
                seq_pre[seq as usize] = pre;
                let rf: String = r.get(1)?;
                ix.at.insert(rf.clone(), pre);
                ix.refs.push(rf);
                parent_ref.push(r.get(2)?);
                ix.kind.push(type_name(&r.get::<_, String>(3)?));
                ix.label.push(r.get(4)?);
                ix.summary.push(r.get(5)?);
                ix.files.push(r.get::<_, i64>(6)? as u64);
                ix.loc.push(r.get::<_, i64>(7)? as u64);
                ix.path.push(r.get(8)?);
                ix.hi.push(r.get::<_, i64>(9)? as u32);
                ix.style.push(r.get(10)?);
            }
        }
        let n = ix.refs.len();
        ix.parent = parent_ref.iter().map(|p| p.as_deref().and_then(|p| ix.at.get(p)).copied().unwrap_or(NONE)).collect();
        // children in pre-order are in sibling order
        let mut count = vec![0u32; n + 1];
        for &p in &ix.parent {
            if p != NONE {
                count[p as usize + 1] += 1;
            }
        }
        for i in 0..n {
            count[i + 1] += count[i];
        }
        let mut fill = count.clone();
        ix.kids = vec![0; n];
        for (i, &p) in ix.parent.iter().enumerate() {
            if p != NONE {
                ix.kids[fill[p as usize] as usize] = i as u32;
                fill[p as usize] += 1;
            }
        }
        ix.kids_off = count;
        // routes also under their key (input refs are canonicalised to it)
        let keys: Vec<String> = {
            let mut st = self.conn.prepare("SELECT key FROM routes ORDER BY id")?;
            let r = st.query_map([], |r| r.get::<_, String>(0))?;
            r.collect::<rusqlite::Result<_>>()?
        };
        for (i, k) in keys.iter().enumerate() {
            if let Some(&p) = ix.at.get(&format!("r:{i}")) {
                ix.at.entry(format!("r:{k}")).or_insert(p);
            }
        }
        let mut kind_ix: HashMap<String, u8> = HashMap::new();
        let mut st = self.conn.prepare("SELECT ai, bi, k, w FROM links WHERE ai IS NOT NULL AND bi IS NOT NULL")?;
        let mut q = st.query([])?;
        while let Some(r) = q.next()? {
            let (a, b): (i64, i64) = (r.get(0)?, r.get(1)?);
            let (Some(&pa), Some(&pb)) = (seq_pre.get(a as usize), seq_pre.get(b as usize)) else { continue };
            if pa == NONE || pb == NONE || pa == pb {
                continue;
            }
            let k: String = r.get(2)?;
            let next = ix.kinds.len();
            let ki = *kind_ix.entry(k.clone()).or_insert_with(|| {
                ix.kinds.push(k);
                next as u8
            });
            ix.la.push(pa);
            ix.lb.push(pb);
            ix.lk.push(ki);
            ix.lw.push(r.get::<_, i64>(3)?.clamp(0, u32::MAX as i64) as u32);
        }
        Ok(ix)
    }

    fn view_pre(&self, ix: &ViewIndex, r: &str) -> Result<Option<u32>> {
        if let Some(&p) = ix.at.get(r) {
            return Ok(Some(p));
        }
        Ok(ix.at.get(&self.canon_ref(r)?).copied())
    }

    /// What's on screen with `root` zoomed into (None: the top) and the cards in `open` opened in place
    /// (opened cards that aren't visible are ignored). `reveal` opens the cards between the zoom target and that
    /// ref (zooming out to the top when the ref isn't inside the target), as search does.
    pub fn view(&self, root: Option<&str>, open: &[String], reveal: Option<&str>) -> Result<View> {
        let t0 = Instant::now();
        let (ix, load_ms) = self.view_index()?;
        if ix.refs.is_empty() {
            bail!("no tree in this map yet: rebuild it with this wallplan (wallplan build)");
        }
        let n = ix.refs.len();
        let root_ref = root.map(str::trim).filter(|r| !r.is_empty() && *r != "root");
        let mut rp: u32 = match root_ref {
            None => 0,
            Some(r) => match self.view_pre(&ix, r)? {
                Some(p) => p,
                None => bail!("no {r} in the map"),
            },
        };
        let mut opened: HashSet<u32> = HashSet::new();
        for r in open {
            if let Some(p) = self.view_pre(&ix, r)? {
                opened.insert(p);
            }
        }
        if let Some(r) = reveal {
            if let Some(p) = self.view_pre(&ix, r)? {
                if !ix.inside(p, rp) || p == rp {
                    rp = 0;
                }
                let mut a = ix.parent[p as usize];
                while a != NONE && a != rp && ix.inside(a, rp) {
                    opened.insert(a);
                    a = ix.parent[a as usize];
                }
            }
        }

        // visible cards, parents first (depth-first in sibling order)
        let mut vis: Vec<(u32, Option<u32>, u32)> = vec![]; // (pre, visible parent index, depth)
        let mut is_open: Vec<bool> = vec![];
        let mut stack: Vec<(u32, Option<u32>, u32)> = ix.children(rp).iter().rev().map(|&c| (c, None, 0)).collect();
        while let Some((p, parent, depth)) = stack.pop() {
            let me = vis.len() as u32;
            vis.push((p, parent, depth));
            let kids = ix.children(p);
            let open_here = !kids.is_empty() && opened.contains(&p);
            is_open.push(open_here);
            if open_here {
                for &c in kids.iter().rev() {
                    stack.push((c, Some(me), depth + 1));
                }
            }
        }

        // lift: each position to the deepest visible card holding it
        let t_lift = Instant::now();
        let mut slot = vec![NONE; n];
        for (vi, &(p, _, _)) in vis.iter().enumerate() {
            slot[p as usize..ix.hi[p as usize] as usize].fill(vi as u32);
        }
        let v = vis.len();
        let nk = ix.kinds.len().max(1);
        let mut links: Vec<ViewLink> = vec![];
        if v > 0 {
            let dense = v.checked_mul(v).and_then(|x| x.checked_mul(nk)).filter(|&x| x <= 1 << 22);
            let mut add_out = |a: usize, b: usize, k: usize, w: u64, c: u64| {
                links.push(ViewLink { a: ix.refs[vis[a].0 as usize].clone(), b: ix.refs[vis[b].0 as usize].clone(), k: ix.kinds[k].clone(), w, n: c });
            };
            if let Some(size) = dense {
                let mut acc: Vec<(u64, u32)> = vec![(0, 0); size];
                for i in 0..ix.la.len() {
                    let (sa, sb) = (slot[ix.la[i] as usize], slot[ix.lb[i] as usize]);
                    if sa == NONE || sb == NONE || sa == sb {
                        continue;
                    }
                    let e = &mut acc[(sa as usize * v + sb as usize) * nk + ix.lk[i] as usize];
                    e.0 += ix.lw[i] as u64;
                    e.1 += 1;
                }
                for (key, &(w, c)) in acc.iter().enumerate() {
                    if c > 0 {
                        let k = key % nk;
                        let ab = key / nk;
                        add_out(ab / v, ab % v, k, w, c as u64);
                    }
                }
            } else {
                let mut acc: HashMap<(u32, u32, u8), (u64, u64)> = HashMap::new();
                for i in 0..ix.la.len() {
                    let (sa, sb) = (slot[ix.la[i] as usize], slot[ix.lb[i] as usize]);
                    if sa == NONE || sb == NONE || sa == sb {
                        continue;
                    }
                    let e = acc.entry((sa, sb, ix.lk[i])).or_default();
                    e.0 += ix.lw[i] as u64;
                    e.1 += 1;
                }
                let mut keys: Vec<_> = acc.into_iter().collect();
                keys.sort_unstable_by_key(|x| x.0);
                for ((a, b, k), (w, c)) in keys {
                    add_out(a as usize, b as usize, k as usize, w, c);
                }
            }
        }
        links.sort_by(|x, y| y.w.cmp(&x.w).then_with(|| (&x.a, &x.b, &x.k).cmp(&(&y.a, &y.b, &y.k))));
        let lift_ms = t_lift.elapsed().as_secs_f64() * 1000.0;

        // cards
        let t_cards = Instant::now();
        let edits = self.all_edits()?;
        let threads = self.open_threads()?;
        let board = if rp == 0 { "root".to_string() } else { ix.refs[rp as usize].clone() };
        let positions = self.positions(&board)?;
        let mut items = Vec::with_capacity(v);
        for (vi, &(p, parent, depth)) in vis.iter().enumerate() {
            let mut card = self.tree_card(&ix, p, &edits)?;
            card.comments = threads.get(&card.r#ref).copied().unwrap_or(0);
            card.pos = positions.get(&card.r#ref).map(|x| Pos { x: x[0], y: x[1] });
            items.push(ViewItem {
                expandable: !ix.children(p).is_empty(),
                card,
                parent: parent.map(|q| ix.refs[vis[q as usize].0 as usize].clone()),
                depth,
                is_open: is_open[vi],
            });
        }
        let root_card = if rp == 0 {
            None
        } else {
            let mut c = self.tree_card(&ix, rp, &edits)?;
            c.comments = threads.get(&c.r#ref).copied().unwrap_or(0);
            Some(c)
        };
        let mut crumbs = vec![Crumb { r#ref: None, open: None, label: self.project_name()? }];
        let mut chain = vec![];
        let mut a = rp;
        while a != NONE && a != 0 {
            chain.push(a);
            a = ix.parent[a as usize];
        }
        for &c in chain.iter().rev() {
            let r = ix.refs[c as usize].clone();
            let label = edits.get(&r).and_then(|m| m.get("label").or(m.get("name"))).cloned().unwrap_or_else(|| ix.label[c as usize].clone());
            crumbs.push(Crumb { r#ref: Some(r.clone()), open: Some(r), label });
        }
        let open_out: Vec<String> = vis.iter().zip(&is_open).filter(|(_, o)| **o).map(|(x, _)| ix.refs[x.0 as usize].clone()).collect();
        let cards_ms = t_cards.elapsed().as_secs_f64() * 1000.0;
        Ok(View {
            root: root_card,
            crumbs,
            items,
            links,
            open: open_out,
            timings: ViewTimings { load_ms, lift_ms, cards_ms, total_ms: t0.elapsed().as_secs_f64() * 1000.0 },
        })
    }

    /// The card of tree item `p`: the node / package / file / route card with the tree's counts, or a folder /
    /// group card made from the tree; edits applied.
    fn tree_card(&self, ix: &ViewIndex, p: u32, edits: &Edits) -> Result<Card> {
        let i = p as usize;
        let r = &ix.refs[i];
        let kids = ix.children(p).len() as u64;
        let generic = |kind: &'static str| Card {
            r#ref: r.clone(),
            kind_of: kind,
            label: ix.label[i].clone(),
            summary: ix.summary[i].clone(),
            kind: None,
            path: ix.path[i].clone(),
            files: ix.files[i],
            loc: ix.loc[i],
            open: None,
            inside: kids,
            pkg: None,
            comments: 0,
            edited: vec![],
            pos: None,
            data: None,
        };
        let mut card = match ix.kind[i] {
            "node" | "external" => {
                let mut c = r.strip_prefix("n:").map(|id| self.node_card(id)).transpose()?.flatten().unwrap_or_else(|| generic("node"));
                c.kind_of = ix.kind[i];
                c
            }
            "package" => {
                let id = r.split("@n:").next().unwrap_or(r);
                let mut c = self.package_card(id, ix.files[i], ix.loc[i], r.clone())?;
                c.r#ref = r.clone();
                c
            }
            "file" => r.strip_prefix("f:").map(|f| self.file_card(f)).transpose()?.flatten().unwrap_or_else(|| generic("file")),
            "route" => self.route_card(r)?.unwrap_or_else(|| generic("route")),
            "folder" => {
                let mut c = generic("folder");
                c.summary = String::new();
                c
            }
            "root" => generic("root"),
            _ => {
                // a group's `kind` says how its label was made: folder, anchor, range, role or named
                let mut c = generic("group");
                c.kind = ix.style[i].clone();
                c
            }
        };
        if matches!(card.kind_of, "node" | "external" | "package") {
            card.files = ix.files[i];
            card.loc = ix.loc[i];
        }
        card.inside = kids;
        card.open = (kids > 0).then(|| r.clone());
        apply_edits(&mut card, edits);
        Ok(card)
    }

    fn route_card(&self, r: &str) -> Result<Option<Card>> {
        let Some(k) = r.strip_prefix("r:") else { return Ok(None) };
        let sql = if !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()) {
            "SELECT key, method, path, name, d, json FROM routes ORDER BY id LIMIT 1 OFFSET ?1"
        } else {
            "SELECT key, method, path, name, d, json FROM routes WHERE key = ?1 ORDER BY id LIMIT 1"
        };
        let mut st = self.conn.prepare_cached(sql)?;
        let mut c = st.query_row([k], crate::board::route_row).optional()?;
        if let Some(c) = c.as_mut() {
            c.r#ref = r.to_string();
        }
        Ok(c)
    }

    /// A card for any tree ref (groups and folders included), without view context.
    pub(crate) fn tree_card_for(&self, r: &str) -> Result<Option<Card>> {
        let (ix, _) = self.view_index()?;
        let Some(p) = self.view_pre(&ix, r)? else { return Ok(None) };
        let edits = self.all_edits()?;
        let mut c = self.tree_card(&ix, p, &edits)?;
        c.comments = self.open_threads()?.get(&c.r#ref).copied().unwrap_or(0);
        Ok(Some(c))
    }

    /// The refs from the top down to `r`'s parent (for revealing a card), or None when `r` isn't in the tree.
    pub fn tree_path(&self, r: &str) -> Result<Option<Vec<String>>> {
        let (ix, _) = self.view_index()?;
        let Some(p) = self.view_pre(&ix, r)? else { return Ok(None) };
        let mut out = vec![];
        let mut a = ix.parent[p as usize];
        while a != NONE && a != 0 {
            out.push(ix.refs[a as usize].clone());
            a = ix.parent[a as usize];
        }
        out.reverse();
        Ok(Some(out))
    }

    // ------------------------------------------------------------ view state (user data, no history)

    fn view_key(&self, root: Option<&str>) -> Result<String> {
        Ok(match root.map(str::trim).filter(|r| !r.is_empty() && *r != "root") {
            Some(r) => self.canon_ref(r)?,
            None => "root".into(),
        })
    }

    /// The cards left open on zoom target `root` (None: the top), as saved; refs the map no longer has are left
    /// out. None when nothing was saved.
    pub fn view_state(&self, root: Option<&str>) -> Result<Option<Vec<String>>> {
        let key = self.view_key(root)?;
        let j: Option<String> = self
            .conn
            .query_row("SELECT open_json FROM view_state WHERE root = ?1", [&key], |r| r.get(0))
            .optional()?;
        let Some(j) = j else { return Ok(None) };
        let list: Vec<String> = serde_json::from_str(&j).unwrap_or_default();
        let known = self.view_index().map(|(ix, _)| ix).ok();
        Ok(Some(match known {
            Some(ix) if !ix.refs.is_empty() => list.into_iter().filter(|r| ix.at.contains_key(r) || self.canon_ref(r).is_ok_and(|c| ix.at.contains_key(&c))).collect(),
            _ => list,
        }))
    }

    /// Save the open cards of zoom target `root`. An empty list clears it. Not recorded in history.
    pub fn set_view_state(&mut self, root: Option<&str>, open: &[String]) -> Result<()> {
        let key = self.view_key(root)?;
        let mut list: Vec<String> = vec![];
        for r in open.iter().take(10_000) {
            let c = self.canon_ref(r)?;
            if !c.is_empty() && !list.contains(&c) {
                list.push(c);
            }
        }
        if list.is_empty() {
            self.conn.execute("DELETE FROM view_state WHERE root = ?1", [&key])?;
        } else {
            self.conn.execute(
                "INSERT OR REPLACE INTO view_state(root, open_json, updated_at) VALUES (?1, ?2, ?3)",
                params![key, serde_json::to_string(&list)?, now_iso()],
            )?;
        }
        Ok(())
    }
}
