//! User data: comments, edits, positions, flows, dismissals, settings; every change recorded in `history`
//! (before and after rows), so [`Store::undo`] can put the last one back.

use crate::util::now_iso;
use crate::Store;
use anyhow::{bail, Context, Result};
use rusqlite::types::ValueRef;
use rusqlite::{params, params_from_iter, OptionalExtension, Transaction};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Comment {
    pub id: i64,
    #[serde(rename = "ref")]
    pub r#ref: String,
    pub parent_id: Option<i64>,
    pub author: String,
    pub body: String,
    pub created_at: String,
    pub updated_at: String,
    pub resolved_at: Option<String>,
    /// Replies, oldest first (only filled on thread roots).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub replies: Vec<Comment>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Edit {
    #[serde(rename = "ref")]
    pub r#ref: String,
    pub field: String,
    pub value: String,
    pub updated_at: String,
    /// The ref is no longer in the map (kept until the person clears it).
    pub orphan: bool,
}

/// A health issue marked "not a problem", in Floorplan's shape.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Dismissal {
    pub id: String,
    pub locations: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub at: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HistoryEntry {
    pub id: i64,
    pub at: String,
    pub actor: String,
    pub action: String,
    #[serde(rename = "ref")]
    pub r#ref: Option<String>,
    pub before: Value,
    pub after: Value,
    pub undone_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SearchHit {
    #[serde(rename = "ref")]
    pub r#ref: String,
    #[serde(rename = "type")]
    pub kind_of: &'static str,
    pub label: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The node it belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
}

/// Fields an edit may override.
pub const EDIT_FIELDS: &[&str] = &["label", "summary", "name", "description"];

fn pk(table: &str) -> &'static [&'static str] {
    match table {
        "comments" => &["id"],
        "edits" => &["ref", "field"],
        "positions" => &["board", "ref"],
        "flows_user" => &["id"],
        "dismissals" => &["issue_id"],
        "settings" => &["key"],
        _ => &[],
    }
}

/// Rows of a user table as JSON objects.
fn rows(
    tx: &Transaction,
    table: &str,
    where_sql: &str,
    args: &[&dyn rusqlite::ToSql],
) -> Result<Vec<Value>> {
    let mut st = tx.prepare(&format!("SELECT * FROM {table} WHERE {where_sql}"))?;
    let cols: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let mut q = st.query(args)?;
    while let Some(r) = q.next()? {
        let mut m = Map::new();
        for (i, c) in cols.iter().enumerate() {
            let v = match r.get_ref(i)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(n) => json!(n),
                ValueRef::Real(f) => json!(f),
                ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
                ValueRef::Blob(_) => Value::Null,
            };
            m.insert(c.clone(), v);
        }
        out.push(Value::Object(m));
    }
    Ok(out)
}

fn sql_value(v: &Value) -> rusqlite::types::Value {
    use rusqlite::types::Value as V;
    match v {
        Value::Null => V::Null,
        Value::Bool(b) => V::Integer(*b as i64),
        Value::Number(n) => n
            .as_i64()
            .map(V::Integer)
            .unwrap_or_else(|| V::Real(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => V::Text(s.clone()),
        other => V::Text(other.to_string()),
    }
}

fn delete_rows(tx: &Transaction, table: &str, list: &[Value]) -> Result<()> {
    let keys = pk(table);
    let sql = format!(
        "DELETE FROM {table} WHERE {}",
        keys.iter()
            .map(|k| format!("{k} = ?"))
            .collect::<Vec<_>>()
            .join(" AND ")
    );
    for r in list {
        tx.execute(
            &sql,
            params_from_iter(keys.iter().map(|k| sql_value(&r[*k]))),
        )?;
    }
    Ok(())
}

fn insert_rows(tx: &Transaction, table: &str, list: &[Value]) -> Result<()> {
    for r in list {
        let Some(m) = r.as_object() else { continue };
        let cols: Vec<&String> = m.keys().collect();
        let sql = format!(
            "INSERT OR REPLACE INTO {table} ({}) VALUES ({})",
            cols.iter()
                .map(|c| c.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            vec!["?"; cols.len()].join(", ")
        );
        tx.execute(&sql, params_from_iter(m.values().map(sql_value)))?;
    }
    Ok(())
}

/// The column that says when a user row last changed (newest wins when devices merge).
pub(crate) fn ts_col(table: &str) -> Option<&'static str> {
    match table {
        "comments" | "edits" | "positions" | "flows_user" | "settings" | "view_state" => Some("updated_at"),
        "dismissals" => Some("created_at"),
        _ => None,
    }
}

fn touch_rows(tx: &Transaction, table: &str, list: &[Value]) -> Result<()> {
    let Some(ts) = ts_col(table) else { return Ok(()) };
    let keys = pk(table);
    let sql = format!(
        "UPDATE {table} SET {ts} = ? WHERE {}",
        keys.iter().map(|k| format!("{k} = ?")).collect::<Vec<_>>().join(" AND ")
    );
    let now = now_iso();
    for r in list {
        let mut args = vec![rusqlite::types::Value::Text(now.clone())];
        args.extend(keys.iter().map(|k| sql_value(&r[*k])));
        tx.execute(&sql, params_from_iter(args))?;
    }
    Ok(())
}

fn record(
    tx: &Transaction,
    actor: &str,
    action: &str,
    r: Option<&str>,
    table: &str,
    before: Vec<Value>,
    after: Vec<Value>,
) -> Result<()> {
    if before == after {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO history(at, actor, action, ref, before_json, after_json) VALUES (?1,?2,?3,?4,?5,?6)",
        params![
            now_iso(),
            actor,
            action,
            r,
            json!({ "table": table, "rows": before }).to_string(),
            json!({ "table": table, "rows": after }).to_string()
        ],
    )?;
    Ok(())
}

fn comment_row(r: &rusqlite::Row) -> rusqlite::Result<Comment> {
    Ok(Comment {
        id: r.get(0)?,
        r#ref: r.get(1)?,
        parent_id: r.get(2)?,
        author: r.get(3)?,
        body: r.get(4)?,
        created_at: r.get(5)?,
        updated_at: r.get(6)?,
        resolved_at: r.get(7)?,
        replies: Vec::new(),
    })
}
const COMMENT_COLS: &str = "id, ref, parent_id, author, body, created_at, updated_at, resolved_at";

fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Floorplan's dismissalFor: the same issue, same severity, and every location still listed.
pub(crate) fn dismissal_matches(issue: &Value, d: &Dismissal) -> bool {
    if issue.get("id").and_then(|v| v.as_str()) != Some(d.id.as_str()) {
        return false;
    }
    if let Some(s) = &d.severity {
        if issue.get("severity").and_then(|v| v.as_str()) != Some(s.as_str()) {
            return false;
        }
    }
    let mut left: HashMap<String, i64> = HashMap::new();
    for loc in &d.locations {
        let f = match loc.rfind(':') {
            Some(i) => &loc[..i],
            None => loc.as_str(),
        };
        *left.entry(f.to_string()).or_insert(0) += 1;
    }
    for l in issue
        .get("locations")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        let file = l.get("file").and_then(|v| v.as_str()).unwrap_or("");
        let n = left.get_mut(file);
        match n {
            Some(n) if *n > 0 => *n -= 1,
            _ => return false,
        }
    }
    true
}

impl Store {
    /// `r:<index>` (as Floorplan's viewer names routes) to the stable `r:<METHOD /path>`.
    pub fn canon_ref(&self, r: &str) -> Result<String> {
        if let Some(i) = r
            .strip_prefix("r:")
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            let i: i64 = i.parse().unwrap_or(-1);
            if let Some(key) = self
                .conn
                .query_row(
                    "SELECT key FROM routes ORDER BY id LIMIT 1 OFFSET ?1",
                    [i],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
            {
                return Ok(format!("r:{key}"));
            }
        }
        Ok(r.to_string())
    }

    // ------------------------------------------------------------ comments

    /// Comment threads (roots with their replies), on one ref or all, oldest first.
    pub fn comments(&self, r#ref: Option<&str>, include_resolved: bool) -> Result<Vec<Comment>> {
        let r = r#ref.map(|r| self.canon_ref(r)).transpose()?;
        let mut st = self.conn.prepare_cached(&format!(
            "SELECT {COMMENT_COLS} FROM comments WHERE (?1 IS NULL OR ref = ?1) ORDER BY created_at, id"
        ))?;
        let all: Vec<Comment> = st
            .query_map([r], comment_row)?
            .collect::<rusqlite::Result<_>>()?;
        let mut roots: Vec<Comment> = Vec::new();
        let mut replies: HashMap<i64, Vec<Comment>> = HashMap::new();
        let ids: std::collections::HashSet<i64> = all.iter().map(|c| c.id).collect();
        for c in all {
            match c.parent_id {
                Some(p) if ids.contains(&p) => replies.entry(p).or_default().push(c),
                _ => roots.push(c),
            }
        }
        fn attach(c: &mut Comment, replies: &mut HashMap<i64, Vec<Comment>>) {
            if let Some(mut list) = replies.remove(&c.id) {
                for r in list.iter_mut() {
                    attach(r, replies);
                }
                c.replies = list;
            }
        }
        for c in roots.iter_mut() {
            attach(c, &mut replies);
        }
        if !include_resolved {
            roots.retain(|c| c.resolved_at.is_none());
        }
        Ok(roots)
    }

    pub fn comment(&self, id: i64) -> Result<Option<Comment>> {
        let mut st = self.conn.prepare_cached(&format!(
            "SELECT {COMMENT_COLS} FROM comments WHERE id = ?1"
        ))?;
        Ok(st.query_row([id], comment_row).optional()?)
    }

    /// Add a comment on `ref`, or a reply to `parent_id` (then the parent's ref is used).
    pub fn add_comment(
        &mut self,
        r#ref: &str,
        parent_id: Option<i64>,
        author: &str,
        body: &str,
    ) -> Result<Comment> {
        let body = body.trim();
        if body.is_empty() {
            bail!("a comment needs some text");
        }
        let mut r = self.canon_ref(r#ref)?;
        if let Some(p) = parent_id {
            let parent = self.comment(p)?.context("no such comment to reply to")?;
            r = parent.r#ref;
        }
        if r.is_empty() {
            bail!("a comment needs a ref");
        }
        let actor = self.actor.clone();
        let tx = self.conn.transaction()?;
        let now = now_iso();
        tx.execute(
            "INSERT INTO comments(ref, parent_id, author, body, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?5)",
            params![r, parent_id, clip(author, 200), clip(body, 20_000), now],
        )?;
        let id = tx.last_insert_rowid();
        let after = rows(&tx, "comments", "id = ?1", &[&id])?;
        record(
            &tx,
            &actor,
            if parent_id.is_some() {
                "comment.reply"
            } else {
                "comment.add"
            },
            Some(&r),
            "comments",
            vec![],
            after,
        )?;
        tx.commit()?;
        self.comment(id)?.context("comment vanished")
    }

    /// Change a comment's text and/or resolve (true) / reopen (false) it.
    pub fn update_comment(
        &mut self,
        id: i64,
        body: Option<&str>,
        resolved: Option<bool>,
    ) -> Result<Comment> {
        let old = self.comment(id)?.context("no such comment")?;
        let actor = self.actor.clone();
        let tx = self.conn.transaction()?;
        let before = rows(&tx, "comments", "id = ?1", &[&id])?;
        let now = now_iso();
        if let Some(b) = body {
            let b = b.trim();
            if b.is_empty() {
                bail!("a comment needs some text");
            }
            tx.execute(
                "UPDATE comments SET body = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, clip(b, 20_000), now],
            )?;
        }
        // any change counts as an update (a merge with another device keeps the newest)
        tx.execute("UPDATE comments SET updated_at = ?2 WHERE id = ?1", params![id, now])?;
        let action = match resolved {
            Some(true) => {
                tx.execute(
                    "UPDATE comments SET resolved_at = COALESCE(resolved_at, ?2) WHERE id = ?1",
                    params![id, now],
                )?;
                "comment.resolve"
            }
            Some(false) => {
                tx.execute("UPDATE comments SET resolved_at = NULL WHERE id = ?1", [id])?;
                "comment.reopen"
            }
            None => "comment.edit",
        };
        let after = rows(&tx, "comments", "id = ?1", &[&id])?;
        record(
            &tx,
            &actor,
            action,
            Some(&old.r#ref),
            "comments",
            before,
            after,
        )?;
        tx.commit()?;
        self.comment(id)?.context("comment vanished")
    }

    /// Delete a comment and its replies.
    pub fn delete_comment(&mut self, id: i64) -> Result<bool> {
        let Some(old) = self.comment(id)? else {
            return Ok(false);
        };
        let actor = self.actor.clone();
        let tx = self.conn.transaction()?;
        let sub = "id IN (WITH RECURSIVE t(id) AS (SELECT ?1 UNION SELECT c.id FROM comments c JOIN t ON c.parent_id = t.id) SELECT id FROM t)";
        let before = rows(&tx, "comments", sub, &[&id])?;
        tx.execute(&format!("DELETE FROM comments WHERE {sub}"), [id])?;
        record(
            &tx,
            &actor,
            "comment.delete",
            Some(&old.r#ref),
            "comments",
            before,
            vec![],
        )?;
        tx.commit()?;
        Ok(true)
    }

    // ------------------------------------------------------------ edits

    /// Override a generated `label`, `summary`, `name` or `description` of any ref.
    pub fn set_edit(&mut self, r#ref: &str, field: &str, value: &str) -> Result<()> {
        if !EDIT_FIELDS.contains(&field) {
            bail!("can't edit {field:?}: one of {}", EDIT_FIELDS.join(", "));
        }
        let r = self.canon_ref(r#ref)?;
        let actor = self.actor.clone();
        let tx = self.conn.transaction()?;
        let before = rows(&tx, "edits", "ref = ?1 AND field = ?2", &[&r, &field])?;
        tx.execute(
            "INSERT OR REPLACE INTO edits(ref, field, value, updated_at) VALUES (?1,?2,?3,?4)",
            params![r, field, clip(value, 5000), now_iso()],
        )?;
        let after = rows(&tx, "edits", "ref = ?1 AND field = ?2", &[&r, &field])?;
        record(&tx, &actor, "edit.set", Some(&r), "edits", before, after)?;
        tx.commit()?;
        Ok(())
    }

    /// Clear one field's override on `ref`, or all of them.
    pub fn clear_edit(&mut self, r#ref: &str, field: Option<&str>) -> Result<usize> {
        let r = self.canon_ref(r#ref)?;
        let actor = self.actor.clone();
        let tx = self.conn.transaction()?;
        let before = rows(
            &tx,
            "edits",
            "ref = ?1 AND (?2 IS NULL OR field = ?2)",
            &[&r, &field],
        )?;
        let n = tx.execute(
            "DELETE FROM edits WHERE ref = ?1 AND (?2 IS NULL OR field = ?2)",
            params![r, field],
        )?;
        record(&tx, &actor, "edit.clear", Some(&r), "edits", before, vec![])?;
        tx.commit()?;
        Ok(n)
    }

    /// Every edit, marked orphan when its ref is no longer in the map.
    pub fn edits(&self) -> Result<Vec<Edit>> {
        let has_graph = self.has_graph()?;
        let mut st = self.conn.prepare_cached(
            "SELECT e.ref, e.field, e.value, e.updated_at, CASE
               WHEN e.ref LIKE 'n:%' THEN EXISTS(SELECT 1 FROM nodes WHERE id = substr(e.ref, 3))
               WHEN e.ref LIKE 'f:%' THEN EXISTS(SELECT 1 FROM files WHERE path = substr(e.ref, 3))
               WHEN e.ref LIKE 'r:%' THEN EXISTS(SELECT 1 FROM routes WHERE key = substr(e.ref, 3))
               WHEN e.ref LIKE 'pkg:%' THEN EXISTS(SELECT 1 FROM packages WHERE id = e.ref)
               WHEN e.ref LIKE 'g:%' THEN EXISTS(SELECT 1 FROM tree WHERE ref = e.ref)
               ELSE 1 END
             FROM edits e ORDER BY e.ref, e.field",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Edit {
                r#ref: r.get(0)?,
                field: r.get(1)?,
                value: r.get(2)?,
                updated_at: r.get(3)?,
                orphan: has_graph && !r.get::<_, bool>(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Edits whose ref the latest import no longer has.
    pub fn orphan_edits(&self) -> Result<Vec<Edit>> {
        Ok(self.edits()?.into_iter().filter(|e| e.orphan).collect())
    }

    // ------------------------------------------------------------ positions

    /// Cards the person moved on `board` (a board ref, `root` for the top).
    pub fn positions(&self, board: &str) -> Result<HashMap<String, [f64; 2]>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT ref, x, y FROM positions WHERE board = ?1")?;
        let rows = st.query_map([board], |r| {
            Ok((
                r.get::<_, String>(0)?,
                [r.get::<_, f64>(1)?, r.get::<_, f64>(2)?],
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Save moved cards (one history entry for the whole move).
    pub fn set_positions(&mut self, board: &str, moved: &[(String, f64, f64)]) -> Result<()> {
        if moved.is_empty() {
            return Ok(());
        }
        let board = if board.is_empty() { "root" } else { board };
        let actor = self.actor.clone();
        let tx = self.conn.transaction()?;
        let mut before = Vec::new();
        let mut after = Vec::new();
        for (r, x, y) in moved.iter().take(5000) {
            if !x.is_finite() || !y.is_finite() {
                continue;
            }
            before.extend(rows(
                &tx,
                "positions",
                "board = ?1 AND ref = ?2",
                &[&board, r],
            )?);
            tx.execute(
                "INSERT OR REPLACE INTO positions(board, ref, x, y, updated_at) VALUES (?1,?2,?3,?4,?5)",
                params![board, r, x, y, now_iso()],
            )?;
            after.extend(rows(
                &tx,
                "positions",
                "board = ?1 AND ref = ?2",
                &[&board, r],
            )?);
        }
        record(
            &tx,
            &actor,
            "position.set",
            Some(board),
            "positions",
            before,
            after,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Forget moved cards on a board (all, or only `refs`): the layout engine places them again.
    pub fn clear_positions(&mut self, board: &str, refs: Option<&[String]>) -> Result<()> {
        let actor = self.actor.clone();
        let tx = self.conn.transaction()?;
        let before = match refs {
            None => rows(&tx, "positions", "board = ?1", &[&board])?,
            Some(list) => {
                let mut v = Vec::new();
                for r in list {
                    v.extend(rows(
                        &tx,
                        "positions",
                        "board = ?1 AND ref = ?2",
                        &[&board, r],
                    )?);
                }
                v
            }
        };
        delete_rows(&tx, "positions", &before)?;
        record(
            &tx,
            &actor,
            "position.clear",
            Some(board),
            "positions",
            before,
            vec![],
        )?;
        tx.commit()?;
        Ok(())
    }

    // ------------------------------------------------------------ flows

    /// Flows made from the map, oldest first (Floorplan's custom-flows.json entries).
    pub fn user_flows(&self) -> Result<Vec<Value>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT json, created_at FROM flows_user ORDER BY created_at, id")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (j, at) = row?;
            let mut v: Value = serde_json::from_str(&j).unwrap_or(Value::Null);
            if let Value::Object(m) = &mut v {
                m.entry("createdAt").or_insert(Value::String(at));
                m.insert("custom".into(), Value::Bool(true));
            }
            out.push(v);
        }
        Ok(out)
    }

    /// Save (add or replace) a flow: `{id, title, description, steps: [{ref, note}]}`.
    pub fn save_flow(&mut self, flow: &Value) -> Result<Value> {
        let id = flow
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .context("a flow needs an id")?;
        let steps = flow
            .get("steps")
            .and_then(|v| v.as_array())
            .context("a flow needs steps")?;
        let mut clean_steps = Vec::new();
        for s in steps.iter().take(60) {
            let Some(r) = s
                .get("ref")
                .or_else(|| s.get("node"))
                .and_then(|v| v.as_str())
            else {
                continue;
            };
            clean_steps.push(json!({
                "ref": clip(&self.canon_ref(r)?, 300),
                "note": clip(s.get("note").and_then(|v| v.as_str()).unwrap_or(""), 2000),
            }));
        }
        let id = clip(id, 100);
        let clean = json!({
            "id": id,
            "title": clip(flow.get("title").and_then(|v| v.as_str()).unwrap_or("Flow"), 200),
            "description": clip(flow.get("description").and_then(|v| v.as_str()).unwrap_or(""), 1000),
            "steps": clean_steps,
        });
        let actor = self.actor.clone();
        let tx = self.conn.transaction()?;
        let before = rows(&tx, "flows_user", "id = ?1", &[&id])?;
        let now = now_iso();
        let created: String = before
            .first()
            .and_then(|r| r["created_at"].as_str())
            .map(String::from)
            .unwrap_or_else(|| now.clone());
        tx.execute(
            "INSERT OR REPLACE INTO flows_user(id, json, created_at, updated_at) VALUES (?1,?2,?3,?4)",
            params![id, clean.to_string(), created, now],
        )?;
        let after = rows(&tx, "flows_user", "id = ?1", &[&id])?;
        record(
            &tx,
            &actor,
            "flow.save",
            Some(&id),
            "flows_user",
            before,
            after,
        )?;
        tx.commit()?;
        Ok(clean)
    }

    pub fn delete_flow(&mut self, id: &str) -> Result<bool> {
        let actor = self.actor.clone();
        let tx = self.conn.transaction()?;
        let before = rows(&tx, "flows_user", "id = ?1", &[&id])?;
        let n = tx.execute("DELETE FROM flows_user WHERE id = ?1", [id])?;
        record(
            &tx,
            &actor,
            "flow.delete",
            Some(id),
            "flows_user",
            before,
            vec![],
        )?;
        tx.commit()?;
        Ok(n > 0)
    }

    // ------------------------------------------------------------ dismissals

    pub fn dismissals(&self) -> Result<Vec<Dismissal>> {
        let mut st = self.conn.prepare_cached("SELECT issue_id, reason, created_at, json FROM dismissals ORDER BY created_at, issue_id")?;
        let rows = st.query_map([], |r| {
            let extra: Option<String> = r.get(3)?;
            let extra: Value = extra
                .and_then(|e| serde_json::from_str(&e).ok())
                .unwrap_or(Value::Null);
            Ok(Dismissal {
                id: r.get(0)?,
                reason: r.get(1)?,
                at: r.get(2)?,
                severity: extra
                    .get("severity")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                locations: extra
                    .get("locations")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|l| l.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Mark a health issue "not a problem": `{id, locations?, severity?, reason?}` as Floorplan's page sends.
    pub fn dismiss(&mut self, d: &Value) -> Result<()> {
        let id = d
            .get("id")
            .and_then(|v| v.as_str())
            .context("a dismissal needs the issue id")?;
        let id = clip(id, 2000);
        let locations: Vec<String> = d
            .get("locations")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .take(500)
                    .map(|l| {
                        clip(
                            l.as_str()
                                .map(String::from)
                                .unwrap_or_else(|| l.to_string())
                                .as_str(),
                            1000,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut extra = json!({ "locations": locations });
        if let Some(s) = d.get("severity").and_then(|v| v.as_str()) {
            extra["severity"] = Value::String(clip(s, 20));
        }
        let reason = d
            .get("reason")
            .and_then(|v| v.as_str())
            .map(|r| clip(r, 1000));
        let at = d
            .get("at")
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or_else(now_iso);
        let actor = self.actor.clone();
        let tx = self.conn.transaction()?;
        let before = rows(&tx, "dismissals", "issue_id = ?1", &[&id])?;
        tx.execute(
            "INSERT OR REPLACE INTO dismissals(issue_id, reason, created_at, json) VALUES (?1,?2,?3,?4)",
            params![id, reason, at, extra.to_string()],
        )?;
        let after = rows(&tx, "dismissals", "issue_id = ?1", &[&id])?;
        record(
            &tx,
            &actor,
            "dismiss.add",
            Some(&id),
            "dismissals",
            before,
            after,
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn undismiss(&mut self, id: &str) -> Result<bool> {
        let actor = self.actor.clone();
        let tx = self.conn.transaction()?;
        let before = rows(&tx, "dismissals", "issue_id = ?1", &[&id])?;
        let n = tx.execute("DELETE FROM dismissals WHERE issue_id = ?1", [id])?;
        record(
            &tx,
            &actor,
            "dismiss.remove",
            Some(id),
            "dismissals",
            before,
            vec![],
        )?;
        tx.commit()?;
        Ok(n > 0)
    }

    // ------------------------------------------------------------ settings

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_setting(&mut self, key: &str, value: Option<&str>) -> Result<()> {
        let actor = self.actor.clone();
        let tx = self.conn.transaction()?;
        let before = rows(&tx, "settings", "key = ?1", &[&key])?;
        match value {
            Some(v) => tx.execute(
                "INSERT OR REPLACE INTO settings(key, value, updated_at) VALUES (?1,?2,?3)",
                params![key, v, now_iso()],
            )?,
            None => tx.execute("DELETE FROM settings WHERE key = ?1", [key])?,
        };
        let after = rows(&tx, "settings", "key = ?1", &[&key])?;
        record(
            &tx,
            &actor,
            "setting.set",
            Some(key),
            "settings",
            before,
            after,
        )?;
        tx.commit()?;
        Ok(())
    }

    // ------------------------------------------------------------ history

    /// The most recent user changes, newest first.
    pub fn history(&self, limit: usize) -> Result<Vec<HistoryEntry>> {
        let mut st = self.conn.prepare_cached(
            "SELECT id, at, actor, action, ref, before_json, after_json, undone_at FROM history ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = st.query_map([limit as i64], |r| {
            let parse = |s: Option<String>| {
                s.and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .map(|v| v["rows"].clone())
                    .unwrap_or(Value::Null)
            };
            Ok(HistoryEntry {
                id: r.get(0)?,
                at: r.get(1)?,
                actor: r.get(2)?,
                action: r.get(3)?,
                r#ref: r.get(4)?,
                before: parse(r.get(5)?),
                after: parse(r.get(6)?),
                undone_at: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Revert the most recent change not undone yet. Returns it, or None when there's nothing to undo.
    pub fn undo(&mut self) -> Result<Option<HistoryEntry>> {
        let tx = self.conn.transaction()?;
        let last: Option<(i64, String, String)> = tx
            .query_row(
                "SELECT id, before_json, after_json FROM history WHERE undone_at IS NULL AND origin IS NULL ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((id, before, after)) = last else {
            return Ok(None);
        };
        let before: Value = serde_json::from_str(&before)?;
        let after: Value = serde_json::from_str(&after)?;
        let table = before["table"]
            .as_str()
            .or(after["table"].as_str())
            .unwrap_or("")
            .to_string();
        if pk(&table).is_empty() {
            bail!("history entry {id} names an unknown table {table:?}");
        }
        let empty = Vec::new();
        delete_rows(&tx, &table, after["rows"].as_array().unwrap_or(&empty))?;
        let restored = before["rows"].as_array().unwrap_or(&empty);
        insert_rows(&tx, &table, restored)?;
        // what undo puts back is a change made now: it must win over older copies on other devices
        touch_rows(&tx, &table, restored)?;
        tx.execute(
            "UPDATE history SET undone_at = ?2 WHERE id = ?1",
            params![id, now_iso()],
        )?;
        tx.commit()?;
        Ok(self.history(1_000_000)?.into_iter().find(|h| h.id == id))
    }

    // ------------------------------------------------------------ lookups

    /// Names, paths, descriptions and routes matching `q` (case-insensitive substring), best first.
    pub fn search(&self, q: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let q = q.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let like = format!(
            "%{}%",
            q.replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        let lim = limit.max(1) as i64;
        let edits = self.all_edits()?;
        let mut hits: Vec<(u8, SearchHit)> = Vec::new();
        let lower = q.to_lowercase();
        let rank = |label: &str| -> u8 {
            let l = label.to_lowercase();
            if l == lower {
                0
            } else if l.starts_with(&lower) {
                1
            } else if l.contains(&lower) {
                2
            } else {
                3
            }
        };
        // edits first: a renamed thing is found by its new name
        let mut edited_refs = std::collections::HashSet::new();
        for (r, m) in &edits {
            if m.values().any(|v| v.to_lowercase().contains(&lower)) {
                edited_refs.insert(r.clone());
            }
        }
        let queries: [(&'static str, &str); 4] = [
            ("node", "SELECT 'n:' || id, label, summary, NULL, id FROM nodes WHERE id LIKE ?1 ESCAPE '\\' OR label LIKE ?1 ESCAPE '\\' OR summary LIKE ?1 ESCAPE '\\' ORDER BY ord LIMIT ?2"),
            ("package", "SELECT id, name, kind, dir, NULL FROM packages WHERE name LIKE ?1 ESCAPE '\\' OR dir LIKE ?1 ESCAPE '\\' ORDER BY ord LIMIT ?2"),
            ("route", "SELECT 'r:' || key, CASE WHEN name = '' THEN key ELSE name END, d, file, NULL FROM routes WHERE key LIKE ?1 ESCAPE '\\' OR name LIKE ?1 ESCAPE '\\' OR d LIKE ?1 ESCAPE '\\' ORDER BY id LIMIT ?2"),
            ("file", "SELECT 'f:' || path, CASE WHEN name = '' THEN path ELSE name END, d, path, node FROM files WHERE path LIKE ?1 ESCAPE '\\' OR name LIKE ?1 ESCAPE '\\' OR d LIKE ?1 ESCAPE '\\' LIMIT ?2"),
        ];
        let mut seen = std::collections::HashSet::new();
        for (kind, sql) in queries {
            let mut st = self.conn.prepare_cached(sql)?;
            let rows = st.query_map(params![like, lim], |r| {
                Ok(SearchHit {
                    r#ref: r.get(0)?,
                    kind_of: kind,
                    label: r.get(1)?,
                    summary: r.get(2)?,
                    path: r.get(3)?,
                    node: r.get(4)?,
                })
            })?;
            for h in rows {
                let mut h = h?;
                if let Some(m) = edits.get(&h.r#ref) {
                    if let Some(v) = m.get("label").or(m.get("name")) {
                        h.label = v.clone();
                    }
                    if let Some(v) = m.get("summary").or(m.get("description")) {
                        h.summary = v.clone();
                    }
                }
                seen.insert(h.r#ref.clone());
                hits.push((rank(&h.label), h));
            }
        }
        for r in edited_refs {
            if seen.contains(&r) {
                continue;
            }
            if let Some(c) = self.card_for(&r)? {
                hits.push((
                    rank(&c.label),
                    SearchHit {
                        r#ref: r,
                        kind_of: c.kind_of,
                        label: c.label,
                        summary: c.summary,
                        path: c.path,
                        node: None,
                    },
                ));
            }
        }
        hits.sort_by_key(|(k, _)| *k);
        Ok(hits.into_iter().take(limit).map(|(_, h)| h).collect())
    }

    /// The card of any node, package, file or route ref (edits applied), without board context.
    pub fn card_for(&self, r: &str) -> Result<Option<crate::Card>> {
        let r = self.canon_ref(r)?;
        if r.starts_with("g:") {
            return self.tree_card_for(&r);
        }
        let b = if r.starts_with("n:")
            || r.starts_with("f:")
            || r.starts_with("pkg:")
            || r.starts_with("d:")
        {
            self.board(Some(&r)).ok().and_then(|b| b.node)
        } else if let Some(key) = r.strip_prefix("r:") {
            let file: Option<Option<String>> = self
                .conn
                .query_row("SELECT file FROM routes WHERE key = ?1", [key], |x| {
                    x.get(0)
                })
                .optional()?;
            match file.flatten() {
                Some(f) => self
                    .board(Some(&format!("f:{f}")))?
                    .children
                    .into_iter()
                    .find(|c| c.r#ref == r),
                None => None,
            }
        } else {
            None
        };
        if b.is_none() {
            return self.tree_card_for(&r);
        }
        Ok(b)
    }

    /// One file: its card, its routes and its links in and out (file level, at most 2000 each way).
    pub fn file_detail(&self, path: &str) -> Result<Option<Value>> {
        let b = match self.board(Some(&format!("f:{path}"))) {
            Ok(b) => b,
            Err(_) => return Ok(None),
        };
        let fref = format!("f:{path}");
        let link = |r: &rusqlite::Row| -> rusqlite::Result<Value> {
            let mut v = json!({ "a": r.get::<_, String>(0)?, "b": r.get::<_, String>(1)?, "k": r.get::<_, String>(2)?, "w": r.get::<_, i64>(3)? });
            if let Some(extra) = r
                .get::<_, Option<String>>(4)?
                .and_then(|e| serde_json::from_str::<Value>(&e).ok())
            {
                if let (Value::Object(m), Value::Object(x)) = (&mut v, extra) {
                    m.extend(x);
                }
            }
            Ok(v)
        };
        let mut st = self.conn.prepare_cached(
            "SELECT a, b, k, w, json FROM links WHERE af = ?1 ORDER BY w DESC LIMIT 2000",
        )?;
        let out: Vec<Value> = st
            .query_map([&fref], link)?
            .collect::<rusqlite::Result<_>>()?;
        let mut st = self.conn.prepare_cached(
            "SELECT a, b, k, w, json FROM links WHERE bf = ?1 ORDER BY w DESC LIMIT 2000",
        )?;
        let inn: Vec<Value> = st
            .query_map([&fref], link)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(
            json!({ "card": b.node, "routes": b.children, "crumbs": b.crumbs, "out": out, "in": inn }),
        ))
    }
}
