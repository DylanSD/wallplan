//! The graph back out of the database: NDJSON records (streamed, for `/api/graph.ndjson`), one graph.json
//! document (for a self-contained export), and the summary `/api/meta` serves. User edits, flows and
//! dismissals are applied. Route refs are written as Floorplan writes them (`r:<index>`), so the output reads
//! exactly like Floorplan's graph.json.

use crate::user::dismissal_matches;
use crate::Store;
use anyhow::Result;
use rusqlite::OptionalExtension;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::Write;

/// One record's body: a stored JSON object as text, or a value made here.
enum Body {
    Raw(String),
    Val(Value),
}

impl Store {
    fn meta_json(&self, key: &str) -> Result<Option<Value>> {
        let j: Option<String> = self
            .conn
            .query_row("SELECT json FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?;
        Ok(j.and_then(|j| serde_json::from_str(&j).ok()))
    }

    /// Route key → its first index (`r:<index>` as Floorplan names routes).
    fn route_index(&self) -> Result<HashMap<String, usize>> {
        let mut st = self.conn.prepare("SELECT key FROM routes ORDER BY id")?;
        let mut m = HashMap::new();
        for (i, k) in st.query_map([], |r| r.get::<_, String>(0))?.enumerate() {
            m.entry(k?).or_insert(i);
        }
        Ok(m)
    }

    /// Route refs in a response, from the stable `r:<METHOD /path>` the store keeps to the `r:<index>` the
    /// graph (and the viewer) use. Strings under `ref`, `a`, `b`, `open`, `parent` and `id` are translated; a
    /// translated object also gets `"key": "<METHOD /path>"`.
    pub fn routes_out(&self, v: &mut Value) -> Result<()> {
        let idx = self.route_index()?;
        if idx.is_empty() {
            return Ok(());
        }
        fn walk(v: &mut Value, idx: &HashMap<String, usize>) {
            match v {
                Value::Array(a) => a.iter_mut().for_each(|x| walk(x, idx)),
                Value::Object(m) => {
                    let mut key = None;
                    for (k, x) in m.iter_mut() {
                        if let (true, Value::String(s)) = (
                            matches!(k.as_str(), "ref" | "a" | "b" | "open" | "parent" | "id"),
                            &*x,
                        ) {
                            if let Some(rk) = s.strip_prefix("r:") {
                                if let Some(i) = idx.get(rk) {
                                    if k == "ref" {
                                        key = Some(rk.to_string());
                                    }
                                    *x = Value::String(format!("r:{i}"));
                                }
                            }
                        } else {
                            walk(x, idx);
                        }
                    }
                    if let Some(k) = key {
                        m.entry("key").or_insert(Value::String(k));
                    }
                }
                _ => {}
            }
        }
        walk(v, &idx);
        Ok(())
    }

    /// Health with the dismissals folded in, as Floorplan's `withDismissed` does.
    fn health_value(&self, with_issues: bool) -> Result<Value> {
        let mut h = match self.meta_json("health")? {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        let dismissed = self.dismissals()?;
        let mut summary = json!({ "high": 0, "medium": 0, "low": 0 });
        let mut issues = Vec::new();
        let mut st = self
            .conn
            .prepare_cached("SELECT json FROM health_issues ORDER BY ord")?;
        let mut count = 0u64;
        for j in st.query_map([], |r| r.get::<_, String>(0))? {
            let issue: Value = serde_json::from_str(&j?).unwrap_or(Value::Null);
            count += 1;
            if !dismissed.iter().any(|d| dismissal_matches(&issue, d)) {
                if let Some(s) = issue.get("severity").and_then(|s| s.as_str()) {
                    let n = summary.get(s).and_then(|v| v.as_u64()).unwrap_or(0);
                    summary[s] = json!(n + 1);
                }
            }
            if with_issues {
                issues.push(issue);
            }
        }
        h.insert("summary".into(), summary);
        if with_issues {
            h.insert("issues".into(), Value::Array(issues));
        }
        h.insert("count".into(), json!(count));
        if !dismissed.is_empty() {
            h.insert("dismissed".into(), serde_json::to_value(&dismissed)?);
        }
        Ok(Value::Object(h))
    }

    /// Generated flows, then the person's own (an own flow with a generated flow's id replaces it).
    pub fn all_flows(&self) -> Result<Vec<Value>> {
        let user = self.user_flows()?;
        let ids: std::collections::HashSet<String> = user
            .iter()
            .filter_map(|f| f.get("id").and_then(|v| v.as_str()).map(String::from))
            .collect();
        let mut out = Vec::new();
        let mut st = self
            .conn
            .prepare_cached("SELECT id, json FROM flows_gen ORDER BY ord")?;
        for row in st.query_map([], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
        })? {
            let (id, j) = row?;
            if id.as_ref().is_some_and(|id| ids.contains(id)) {
                continue;
            }
            out.push(serde_json::from_str(&j).unwrap_or(Value::Null));
        }
        out.extend(user);
        Ok(out)
    }

    pub fn tour(&self) -> Result<Vec<Value>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT json FROM tour ORDER BY ord")?;
        let v = st
            .query_map([], |r| r.get::<_, String>(0))?
            .map(|j| Ok(serde_json::from_str(&j?).unwrap_or(Value::Null)))
            .collect();
        v
    }

    /// Every record of the graph, in graph.ndjson order, to `f(type, body)`.
    fn each_record(&self, mut f: impl FnMut(&str, Body) -> Result<()>) -> Result<()> {
        let edits = self.all_edits()?;
        let ridx = self.route_index()?;
        let to_idx = |r: &str| -> Option<String> {
            r.strip_prefix("r:")
                .and_then(|k| ridx.get(k))
                .map(|i| format!("r:{i}"))
        };
        let fix_steps = |mut v: Value| -> Value {
            let fix = |m: &mut Map<String, Value>| {
                if let Some(Value::String(r)) = m.get("ref") {
                    if let Some(c) = to_idx(r) {
                        m.insert("ref".into(), Value::String(c));
                    }
                }
            };
            if let Some(Value::Array(steps)) = v.get_mut("steps") {
                for s in steps.iter_mut() {
                    if let Value::Object(m) = s {
                        fix(m);
                    }
                }
            }
            if let Value::Object(m) = &mut v {
                fix(m);
            }
            v
        };
        let patch = |raw: String, r: &str, fields: &[(&str, &str)]| -> Body {
            let Some(m) = edits.get(r) else {
                return Body::Raw(raw);
            };
            let mut v: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            if let Value::Object(o) = &mut v {
                for (edit_field, rec_field) in fields {
                    if let Some(val) = m.get(*edit_field) {
                        o.insert((*rec_field).into(), Value::String(val.clone()));
                    }
                }
            }
            Body::Val(v)
        };

        if let Some(h) = self.meta_json("header")? {
            f("meta", Body::Val(h))?;
        }
        let mut st = self
            .conn
            .prepare("SELECT id, json FROM nodes ORDER BY ord")?;
        let mut q = st.query([])?;
        while let Some(r) = q.next()? {
            let id: String = r.get(0)?;
            f(
                "node",
                patch(
                    r.get(1)?,
                    &format!("n:{id}"),
                    &[
                        ("name", "label"),
                        ("label", "label"),
                        ("description", "summary"),
                        ("summary", "summary"),
                    ],
                ),
            )?;
        }
        let mut st = self
            .conn
            .prepare("SELECT id, json FROM packages ORDER BY ord")?;
        let mut q = st.query([])?;
        while let Some(r) = q.next()? {
            let id: String = r.get(0)?;
            f(
                "package",
                patch(
                    r.get(1)?,
                    &id,
                    &[
                        ("label", "name"),
                        ("name", "name"),
                        ("summary", "summary"),
                        ("description", "summary"),
                    ],
                ),
            )?;
        }
        let file_fields: &[(&str, &str)] = &[
            ("label", "name"),
            ("name", "name"),
            ("summary", "d"),
            ("description", "d"),
        ];
        let mut st = self
            .conn
            .prepare("SELECT path, json FROM files ORDER BY id")?;
        let mut q = st.query([])?;
        while let Some(r) = q.next()? {
            let p: String = r.get(0)?;
            f("file", patch(r.get(1)?, &format!("f:{p}"), file_fields))?;
        }
        let mut st = self
            .conn
            .prepare("SELECT key, json FROM routes ORDER BY id")?;
        let mut q = st.query([])?;
        while let Some(r) = q.next()? {
            let k: String = r.get(0)?;
            f("route", patch(r.get(1)?, &format!("r:{k}"), file_fields))?;
        }
        let mut st = self.conn.prepare(
            "SELECT ref, parent, type, label, summary, ord, files, loc, children, path, style FROM tree ORDER BY seq",
        )?;
        let mut q = st.query([])?;
        while let Some(r) = q.next()? {
            let rf: String = r.get(0)?;
            let parent: Option<String> = r.get(1)?;
            let e = edits.get(&rf);
            let pick = |keys: [&str; 2], dflt: String| -> String {
                e.and_then(|m| keys.iter().find_map(|k| m.get(*k)).cloned()).unwrap_or(dflt)
            };
            let mut m = Map::new();
            m.insert("ref".into(), Value::String(to_idx(&rf).unwrap_or(rf.clone())));
            m.insert("parent".into(), parent.map(|p| Value::String(to_idx(&p).unwrap_or(p))).unwrap_or(Value::Null));
            m.insert("type".into(), Value::String(r.get(2)?));
            m.insert("label".into(), Value::String(pick(["label", "name"], r.get(3)?)));
            let summary = pick(["summary", "description"], r.get(4)?);
            if !summary.is_empty() {
                m.insert("summary".into(), Value::String(summary));
            }
            for (i, k) in [(5, "order"), (6, "files"), (7, "loc"), (8, "children")] {
                m.insert(k.into(), json!(r.get::<_, i64>(i)?));
            }
            if let Some(p) = r.get::<_, Option<String>>(9)? {
                m.insert("path".into(), Value::String(p));
            }
            if let Some(st) = r.get::<_, Option<String>>(10)? {
                m.insert("style".into(), Value::String(st));
            }
            f("tree", Body::Val(Value::Object(m)))?;
        }
        let mut st = self
            .conn
            .prepare("SELECT a, b, k, w, json FROM links ORDER BY id")?;
        let mut q = st.query([])?;
        while let Some(r) = q.next()? {
            let a: String = r.get(0)?;
            let b: String = r.get(1)?;
            let mut m = Map::new();
            m.insert("a".into(), Value::String(to_idx(&a).unwrap_or(a)));
            m.insert("b".into(), Value::String(to_idx(&b).unwrap_or(b)));
            m.insert("k".into(), Value::String(r.get(2)?));
            m.insert("w".into(), json!(r.get::<_, i64>(3)?));
            if let Some(Value::Object(x)) = r
                .get::<_, Option<String>>(4)?
                .and_then(|e| serde_json::from_str(&e).ok())
            {
                m.extend(x);
            }
            f("link", Body::Val(Value::Object(m)))?;
        }
        for fl in self.all_flows()? {
            f("flow", Body::Val(fix_steps(fl)))?;
        }
        for t in self.tour()? {
            f("tour", Body::Val(fix_steps(t)))?;
        }
        if self.meta_json("health")?.is_some()
            || self
                .conn
                .query_row("SELECT EXISTS(SELECT 1 FROM health_issues)", [], |r| {
                    r.get::<_, bool>(0)
                })?
        {
            f("health", Body::Val(self.health_value(true)?))?;
        }
        if let Some(Value::Array(screens)) = self.meta_json("screens")? {
            for s in screens {
                f("screen", Body::Val(s))?;
            }
        }
        Ok(())
    }

    /// The graph as NDJSON records, one per line, `"t"` first. Streams: nothing is held whole.
    pub fn write_graph_ndjson<W: Write>(&self, out: &mut W) -> Result<u64> {
        let mut n = 0u64;
        self.each_record(|t, body| {
            let text = match body {
                Body::Raw(s) => s,
                Body::Val(v) => serde_json::to_string(&v)?,
            };
            let rest = text
                .trim_start()
                .strip_prefix('{')
                .unwrap_or("}")
                .trim_start();
            write!(out, "{{\"t\":\"{t}\"")?;
            if rest != "}" {
                out.write_all(b",")?;
            }
            out.write_all(rest.as_bytes())?;
            out.write_all(b"\n")?;
            n += 1;
            Ok(())
        })?;
        writeln!(out, "{{\"t\":\"end\",\"records\":{n}}}")?;
        out.flush()?;
        Ok(n + 1)
    }

    /// The graph as one graph.json document (Floorplan's shape), written as it is read.
    pub fn write_graph_json<W: Write>(&self, out: &mut W) -> Result<()> {
        let mut section = String::new();
        let mut first_in_section = true;
        let mut wrote_health = false;
        let plural = |t: &str| match t {
            "node" => "nodes",
            "package" => "packages",
            "file" => "files",
            "route" => "routes",
            "link" => "links",
            "tree" => "tree",
            "flow" => "flows",
            "tour" => "tour",
            "screen" => "screens",
            _ => "",
        };
        out.write_all(b"{")?;
        let mut header_done = false;
        let mut sections_seen: Vec<&'static str> = Vec::new();
        self.each_record(|t, body| {
            if t == "meta" {
                if let Body::Val(Value::Object(m)) = body {
                    let mut first = true;
                    for (k, v) in m {
                        if !first {
                            out.write_all(b",")?;
                        }
                        first = false;
                        write!(
                            out,
                            "{}:{}",
                            serde_json::to_string(&k)?,
                            serde_json::to_string(&v)?
                        )?;
                    }
                    header_done = !first;
                }
                return Ok(());
            }
            if t == "health" {
                if !section.is_empty() {
                    out.write_all(b"]")?;
                    section.clear();
                }
                if header_done || !sections_seen.is_empty() {
                    out.write_all(b",")?;
                }
                let text = match body {
                    Body::Raw(s) => s,
                    Body::Val(v) => serde_json::to_string(&v)?,
                };
                write!(out, "\"health\":{text}")?;
                wrote_health = true;
                sections_seen.push("health");
                return Ok(());
            }
            let name = plural(t);
            if name.is_empty() {
                return Ok(());
            }
            if section != name {
                if !section.is_empty() {
                    out.write_all(b"]")?;
                }
                if header_done || !sections_seen.is_empty() {
                    out.write_all(b",")?;
                }
                write!(out, "\"{name}\":[")?;
                section = name.to_string();
                sections_seen.push(name);
                first_in_section = true;
            }
            if !first_in_section {
                out.write_all(b",")?;
            }
            first_in_section = false;
            match body {
                Body::Raw(s) => out.write_all(s.as_bytes())?,
                Body::Val(v) => serde_json::to_writer(&mut *out, &v)?,
            }
            Ok(())
        })?;
        if !section.is_empty() {
            out.write_all(b"]")?;
        }
        // the viewer expects every list, even empty ones
        for name in [
            "nodes", "packages", "files", "routes", "links", "flows", "tour", "screens",
        ] {
            if !sections_seen.contains(&name) {
                if header_done || !sections_seen.is_empty() {
                    out.write_all(b",")?;
                }
                write!(out, "\"{name}\":[]")?;
                sections_seen.push(name);
            }
        }
        let _ = wrote_health;
        out.write_all(b"}")?;
        out.flush()?;
        Ok(())
    }

    /// The first `limit` generated records of one kind (`node`, `package`, `file`, `route`) as stored, without
    /// edits (for prompts and digests).
    pub fn records(&self, kind: &str, limit: usize) -> Result<Vec<Value>> {
        let table = match kind {
            "node" => "nodes",
            "package" => "packages",
            "file" => "files",
            "route" => "routes",
            _ => anyhow::bail!("unknown record kind {kind}"),
        };
        let mut st = self.conn.prepare(&format!(
            "SELECT json FROM {table} ORDER BY {} LIMIT ?1",
            if kind == "node" || kind == "package" {
                "ord"
            } else {
                "id"
            }
        ))?;
        let v = st
            .query_map([limit as i64], |r| r.get::<_, String>(0))?
            .filter_map(|j| j.ok().and_then(|j| serde_json::from_str(&j).ok()))
            .collect();
        Ok(v)
    }

    /// What `/api/meta` serves: the header, counts, packages summary, health summary, tour and flows.
    pub fn meta_summary(&self) -> Result<Value> {
        let header = self.meta_json("header")?.unwrap_or(Value::Null);
        let count = |sql: &str| -> Result<i64> { Ok(self.conn.query_row(sql, [], |r| r.get(0))?) };
        let edits = self.edits()?;
        let mut by_kind: Map<String, Value> = Map::new();
        {
            let mut st = self
                .conn
                .prepare("SELECT kind, COUNT(*) FROM packages GROUP BY kind ORDER BY kind")?;
            for row in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
                let (k, n) = row?;
                by_kind.insert(k, json!(n));
            }
        }
        let top: Vec<Value> = {
            let mut st = self.conn.prepare(
                "SELECT id, name, kind, dir, (SELECT COUNT(*) FROM files f WHERE f.pkg IN (SELECT pkg FROM pkg_anc WHERE anc = p.id)),
                        (SELECT COUNT(*) FROM packages c WHERE c.parent = p.id)
                 FROM packages p WHERE parent IS NULL OR parent NOT IN (SELECT id FROM packages) ORDER BY ord LIMIT 200",
            )?;
            let v = st
                .query_map([], |r| {
                    Ok(json!({ "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?,
                               "dir": r.get::<_, String>(3)?, "files": r.get::<_, i64>(4)?, "packages": r.get::<_, i64>(5)? }))
                })?
                .collect::<rusqlite::Result<_>>()?;
            v
        };
        let g = |k: &str| header.get(k).cloned().unwrap_or(Value::Null);
        Ok(json!({
            "hasGraph": self.has_graph()?,
            "schema": g("schema"),
            "compat": g("compat"),
            "meta": g("meta"),
            "project": g("project"),
            "counts": {
                "nodes": count("SELECT COUNT(*) FROM nodes")?,
                "packages": count("SELECT COUNT(*) FROM packages")?,
                "files": count("SELECT COUNT(*) FROM files")?,
                "loc": count("SELECT COALESCE(SUM(loc),0) FROM files")?,
                "routes": count("SELECT COUNT(*) FROM routes")?,
                "links": count("SELECT COUNT(*) FROM links")?,
                "tree": count("SELECT COUNT(*) FROM tree")?,
                "groups": count("SELECT COUNT(*) FROM tree WHERE type = 'group'")?,
                "comments": count("SELECT COUNT(*) FROM comments WHERE parent_id IS NULL AND resolved_at IS NULL")?,
                "edits": edits.len(),
                "orphanEdits": edits.iter().filter(|e| e.orphan).count(),
                "flows": count("SELECT COUNT(*) FROM flows_gen")? + count("SELECT COUNT(*) FROM flows_user")?,
                "history": count("SELECT COUNT(*) FROM history WHERE undone_at IS NULL")?,
            },
            "packages": { "count": count("SELECT COUNT(*) FROM packages")?, "byKind": by_kind, "top": top },
            // the findings themselves, not only counts: the Health panel lists them, and they are small
            "health": self.health_value(true)?,
            "tour": self.tour()?,
            "flows": self.all_flows()?,
            // the grouped view: whether `/api/view` can answer, and the most children any item has
            "view": { "tree": count("SELECT COUNT(*) FROM tree")? > 0, "maxChildren": count("SELECT COALESCE(MAX(children),0) FROM tree")? },
        }))
    }
}
