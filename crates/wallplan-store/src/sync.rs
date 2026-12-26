//! Sharing user data between devices: merge another copy of the database into this one, and write a copy that
//! holds only user data (what goes to the NAS).
//!
//! Merge rules (the same result whichever device merges first, and merging twice changes nothing):
//!
//! - rows are matched by their natural key: `edits(ref, field)`, `positions(board, ref)`, `flows_user(id)`,
//!   `dismissals(issue_id)`, `settings(key)`, `view_state(root)`; comments by their `uid` (their integer ids
//!   differ between devices), with `parent_id` mapped through the parent's uid;
//! - for each key, the newest of {this row, that row, this tombstone, that tombstone} wins (`updated_at`, or
//!   `created_at` for dismissals; on a tie a deletion wins, then the larger row, so both sides agree);
//! - a winning tombstone deletes the row and is kept, so a deletion survives later merges;
//! - history is a union by `(at, actor, action, ref)`; rows that came from the other copy are marked
//!   `origin = 'sync'` and are not undone by this device's undo; an undo done on either side is kept.
//!
//! Settings named `imported.*` stay on their device. Generated tables are never touched: they come from the map (graph.ndjson).

use crate::schema::USER_KEYS;
use crate::user::ts_col;
use crate::Store;
use anyhow::{Context, Result};
use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{params_from_iter, Connection};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// User tables, in the order they're copied (comments by uid, the rest by natural key).
pub const USER_TABLES: &[&str] =
    &["comments", "edits", "positions", "flows_user", "dismissals", "settings", "view_state", "history", "tombstones"];

/// What a merge changed in this database.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct MergeStats {
    pub added: u64,
    pub updated: u64,
    pub deleted: u64,
    pub history: u64,
}

impl MergeStats {
    pub fn changed(&self) -> bool {
        self.added + self.updated + self.deleted + self.history > 0
    }
}

type Row = BTreeMap<String, SqlValue>;

fn natural_keys(table: &str) -> &'static [&'static str] {
    match table {
        "comments" => &["uid"],
        "edits" => &["ref", "field"],
        "positions" => &["board", "ref"],
        "flows_user" => &["id"],
        "dismissals" => &["issue_id"],
        "settings" => &["key"],
        "view_state" => &["root"],
        _ => &[],
    }
}

fn text(v: &SqlValue) -> String {
    match v {
        SqlValue::Null => String::new(),
        SqlValue::Integer(n) => n.to_string(),
        SqlValue::Real(f) => f.to_string(),
        SqlValue::Text(s) => s.clone(),
        SqlValue::Blob(b) => String::from_utf8_lossy(b).into_owned(),
    }
}

/// A row as a comparable string (columns in name order).
fn canon(r: &Row) -> String {
    let mut s = String::new();
    for (k, v) in r {
        s.push_str(k);
        s.push('=');
        match v {
            SqlValue::Null => s.push_str("\u{0}null"),
            SqlValue::Real(f) => s.push_str(&format!("{f:?}")),
            other => s.push_str(&text(other)),
        }
        s.push('\u{1e}');
    }
    s
}

fn key_of(table: &str, r: &Row) -> String {
    natural_keys(table).iter().map(|k| r.get(*k).map(text).unwrap_or_default()).collect::<Vec<_>>().join("\u{1f}")
}

fn read_rows(conn: &Connection, sql: &str) -> Result<Vec<Row>> {
    let mut st = conn.prepare(sql)?;
    let cols: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
    let mut q = st.query([])?;
    let mut out = Vec::new();
    while let Some(r) = q.next()? {
        let mut m = Row::new();
        for (i, c) in cols.iter().enumerate() {
            let v = match r.get_ref(i)? {
                ValueRef::Null => SqlValue::Null,
                ValueRef::Integer(n) => SqlValue::Integer(n),
                ValueRef::Real(f) => SqlValue::Real(f),
                ValueRef::Text(t) => SqlValue::Text(String::from_utf8_lossy(t).into_owned()),
                ValueRef::Blob(b) => SqlValue::Blob(b.to_vec()),
            };
            m.insert(c.clone(), v);
        }
        out.push(m);
    }
    Ok(out)
}

/// A table's rows keyed by natural key; comments without their local ids, with `parent_uid` instead.
fn keyed(conn: &Connection, schema: &str, table: &str) -> Result<HashMap<String, Row>> {
    let sql = if table == "comments" {
        format!(
            "SELECT c.uid, c.ref, c.author, c.body, c.created_at, c.updated_at, c.resolved_at, p.uid AS parent_uid \
             FROM {schema}.comments c LEFT JOIN {schema}.comments p ON p.id = c.parent_id"
        )
    } else if table == "settings" {
        // `imported.*` records what this device's first open copied in: its own business
        format!("SELECT * FROM {schema}.settings WHERE key NOT LIKE 'imported.%'")
    } else {
        format!("SELECT * FROM {schema}.{table}")
    };
    Ok(read_rows(conn, &sql)?.into_iter().map(|r| (key_of(table, &r), r)).collect())
}

fn tombs(conn: &Connection, schema: &str, table: &str) -> Result<HashMap<String, String>> {
    let mut st = conn.prepare(&format!("SELECT key, at FROM {schema}.tombstones WHERE tbl = ?1"))?;
    let rows = st.query_map([table], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn columns(conn: &Connection, schema: &str, table: &str) -> Result<Vec<String>> {
    let mut st = conn.prepare(&format!("PRAGMA {schema}.table_info({table})"))?;
    let rows = st.query_map([], |r| r.get::<_, String>(1))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Event {
    Row(String),
    Tomb,
}

impl Store {
    /// Merge the user data of the database at `other` (another device's copy) into this one; see the module docs
    /// for the rules. `other` is migrated to this schema first.
    pub fn merge_user_data_from(&mut self, other: &Path) -> Result<MergeStats> {
        drop(Store::open(other).with_context(|| format!("opening {}", other.display()))?);
        let path = other.to_string_lossy().to_string();
        self.conn.execute("ATTACH DATABASE ?1 AS r", [&path])?;
        let res = self.merge_attached();
        let _ = self.conn.execute_batch("DETACH DATABASE r");
        let stats = res?;
        if stats.changed() {
            *self.view_index.borrow_mut() = None;
        }
        Ok(stats)
    }

    fn merge_attached(&mut self) -> Result<MergeStats> {
        let tx = self.conn.transaction()?;
        let mut stats = MergeStats::default();
        for (table, _) in USER_KEYS {
            let ts = ts_col(table).unwrap_or("updated_at");
            let local = keyed(&tx, "main", table)?;
            let remote = keyed(&tx, "r", table)?;
            let lt = tombs(&tx, "main", table)?;
            let rt = tombs(&tx, "r", table)?;
            let keys: BTreeSet<&String> = local.keys().chain(remote.keys()).chain(lt.keys()).chain(rt.keys()).collect();
            let cols = columns(&tx, "main", table)?;
            let mut parents: Vec<(String, Option<String>)> = Vec::new();
            for key in keys {
                // (time, deletion beats row, content) → the newest event
                let mut best: Option<(String, Event, bool)> = None;
                let mut offer = |at: String, ev: Event, remote: bool| {
                    let better = match &best {
                        None => true,
                        Some((bat, bev, _)) => (&at, &ev) > (bat, bev),
                    };
                    if better {
                        best = Some((at, ev, remote));
                    }
                };
                let stamp = |r: &Row| r.get(ts).map(text).unwrap_or_default();
                if let Some(r) = local.get(key) {
                    offer(stamp(r), Event::Row(canon(r)), false);
                }
                if let Some(r) = remote.get(key) {
                    offer(stamp(r), Event::Row(canon(r)), true);
                }
                if let Some(at) = lt.get(key) {
                    offer(at.clone(), Event::Tomb, false);
                }
                if let Some(at) = rt.get(key) {
                    offer(at.clone(), Event::Tomb, true);
                }
                let Some((at, ev, from_remote)) = best else { continue };
                match ev {
                    Event::Tomb => {
                        if local.contains_key(key) {
                            let (w, args) = where_key(table, key);
                            tx.execute(&format!("DELETE FROM main.{table} WHERE {w}"), params_from_iter(args))?;
                            stats.deleted += 1;
                        }
                        if local.contains_key(key) || lt.get(key) != Some(&at) {
                            tx.execute(
                                "INSERT OR REPLACE INTO main.tombstones(tbl, key, at) VALUES (?1, ?2, ?3)",
                                rusqlite::params![table, key, at],
                            )?;
                        }
                    }
                    Event::Row(_) if from_remote => {
                        let r = &remote[key];
                        let same = local.get(key).map(canon) == Some(canon(r));
                        if same {
                            continue;
                        }
                        if local.contains_key(key) {
                            stats.updated += 1;
                        } else {
                            stats.added += 1;
                        }
                        if *table == "comments" {
                            upsert_comment(&tx, r)?;
                            parents.push((key.clone(), r.get("parent_uid").map(text).filter(|s| !s.is_empty())));
                        } else {
                            let use_cols: Vec<&String> = cols.iter().filter(|c| r.contains_key(*c)).collect();
                            tx.execute(
                                &format!(
                                    "INSERT OR REPLACE INTO main.{table} ({}) VALUES ({})",
                                    use_cols.iter().map(|c| c.as_str()).collect::<Vec<_>>().join(", "),
                                    vec!["?"; use_cols.len()].join(", ")
                                ),
                                params_from_iter(use_cols.iter().map(|c| r[*c].clone())),
                            )?;
                        }
                    }
                    Event::Row(_) => {}
                }
            }
            if *table == "comments" {
                for (uid, parent) in parents {
                    tx.execute(
                        "UPDATE main.comments SET parent_id = (SELECT id FROM main.comments WHERE uid = ?2) WHERE uid = ?1",
                        rusqlite::params![uid, parent],
                    )?;
                }
                // replies whose parent was deleted become threads of their own (ids are reused, so don't point
                // at one that's gone)
                tx.execute(
                    "UPDATE main.comments SET parent_id = NULL WHERE parent_id IS NOT NULL AND parent_id NOT IN (SELECT id FROM main.comments)",
                    [],
                )?;
            }
        }
        stats.history = merge_history(&tx)?;
        tx.commit()?;
        Ok(stats)
    }

    /// Write a new database at `dest` with this one's user data only (no generated tables' rows), as one file
    /// (no WAL), safe to copy while this database is in use.
    pub fn export_user_data(&self, dest: &Path) -> Result<()> {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", dest.display()));
        }
        drop(Store::open(dest)?);
        self.conn.execute("ATTACH DATABASE ?1 AS x", [dest.to_string_lossy().to_string()])?;
        let res = (|| -> Result<()> {
            let tx = self.conn.unchecked_transaction()?;
            for table in USER_TABLES {
                let cols = columns(&tx, "main", table)?.join(", ");
                tx.execute(&format!("DELETE FROM x.{table}"), [])?;
                tx.execute(&format!("INSERT INTO x.{table} ({cols}) SELECT {cols} FROM main.{table}"), [])?;
            }
            // the triggers of the copy cleared tombstones as rows went in; copy them again exactly
            tx.execute("DELETE FROM x.tombstones", [])?;
            tx.execute("INSERT INTO x.tombstones SELECT * FROM main.tombstones", [])?;
            tx.commit()?;
            Ok(())
        })();
        let _ = self.conn.execute_batch("DETACH DATABASE x");
        res?;
        let c = Connection::open(dest)?;
        let _: String = c.query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))?;
        c.execute_batch("VACUUM")?;
        Ok(())
    }

    /// A fingerprint of all user data (changes when anything a person did changes, view state included).
    pub fn user_data_digest(&self) -> Result<String> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for (table, _) in USER_KEYS {
            let mut rows: Vec<String> = keyed(&self.conn, "main", table)?.values().map(canon).collect();
            rows.sort();
            table.hash(&mut h);
            rows.hash(&mut h);
        }
        let marks: (i64, i64, Option<String>) = self.conn.query_row(
            "SELECT COUNT(*), (SELECT COUNT(*) FROM history WHERE undone_at IS NOT NULL), MAX(at) FROM history",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        marks.hash(&mut h);
        let mut t: Vec<String> = read_rows(&self.conn, "SELECT * FROM tombstones")?.iter().map(canon).collect();
        t.sort();
        t.hash(&mut h);
        Ok(format!("{:016x}", h.finish()))
    }

    /// Comment uids by local id (tests, sync tools).
    pub fn comment_uid(&self, id: i64) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        Ok(self.conn.query_row("SELECT uid FROM comments WHERE id = ?1", [id], |r| r.get(0)).optional()?.flatten())
    }
}

fn where_key(table: &str, key: &str) -> (String, Vec<SqlValue>) {
    let cols = natural_keys(table);
    let parts: Vec<&str> = if cols.len() == 1 { vec![key] } else { key.splitn(cols.len(), '\u{1f}').collect() };
    (
        cols.iter().map(|c| format!("{c} = ?")).collect::<Vec<_>>().join(" AND "),
        parts.into_iter().map(|p| SqlValue::Text(p.to_string())).collect(),
    )
}

fn upsert_comment(tx: &Connection, r: &Row) -> Result<()> {
    let g = |k: &str| r.get(k).cloned().unwrap_or(SqlValue::Null);
    let n = tx.execute(
        "UPDATE main.comments SET ref = ?2, author = ?3, body = ?4, created_at = ?5, updated_at = ?6, resolved_at = ?7 WHERE uid = ?1",
        params_from_iter([g("uid"), g("ref"), g("author"), g("body"), g("created_at"), g("updated_at"), g("resolved_at")]),
    )?;
    if n == 0 {
        tx.execute(
            "INSERT INTO main.comments(uid, ref, author, body, created_at, updated_at, resolved_at) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params_from_iter([g("uid"), g("ref"), g("author"), g("body"), g("created_at"), g("updated_at"), g("resolved_at")]),
        )?;
    }
    Ok(())
}

/// Union of history by (at, actor, action, ref). Returns rows added or changed.
fn merge_history(tx: &Connection) -> Result<u64> {
    let key = |r: &Row| {
        ["at", "actor", "action", "ref"].iter().map(|k| r.get(*k).map(text).unwrap_or_default()).collect::<Vec<_>>().join("\u{1f}")
    };
    let local: HashMap<String, Row> =
        read_rows(tx, "SELECT at, actor, action, ref, undone_at FROM main.history")?.into_iter().map(|r| (key(&r), r)).collect();
    let mut n = 0;
    for r in read_rows(tx, "SELECT at, actor, action, ref, before_json, after_json, undone_at FROM r.history ORDER BY id")? {
        let g = |k: &str| r.get(k).cloned().unwrap_or(SqlValue::Null);
        match local.get(&key(&r)) {
            None => {
                tx.execute(
                    "INSERT INTO main.history(at, actor, action, ref, before_json, after_json, undone_at, origin) VALUES (?1,?2,?3,?4,?5,?6,?7,'sync')",
                    params_from_iter([g("at"), g("actor"), g("action"), g("ref"), g("before_json"), g("after_json"), g("undone_at")]),
                )?;
                n += 1;
            }
            Some(l) if matches!(l.get("undone_at"), Some(SqlValue::Null) | None) && !matches!(g("undone_at"), SqlValue::Null) => {
                tx.execute(
                    "UPDATE main.history SET undone_at = ?5 WHERE at = ?1 AND actor = ?2 AND action = ?3 AND ref IS ?4 AND undone_at IS NULL",
                    params_from_iter([g("at"), g("actor"), g("action"), g("ref"), g("undone_at")]),
                )?;
                n += 1;
            }
            _ => {}
        }
    }
    Ok(n)
}
