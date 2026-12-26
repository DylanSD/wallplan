//! Tables and migrations (by `PRAGMA user_version`).

use anyhow::Result;
use rusqlite::Connection;

/// Generated tables: emptied and refilled by every import.
pub const GENERATED: &[&str] = &[
    "meta",
    "nodes",
    "node_anc",
    "packages",
    "pkg_anc",
    "files",
    "routes",
    "links",
    "links_nn",
    "tree",
    "flows_gen",
    "tour",
    "health_issues",
];

/// Indexes on generated tables, dropped during a bulk import and made again after it (much faster).
pub const GENERATED_INDEXES: &[(&str, &str)] = &[
    (
        "files_node",
        "CREATE INDEX files_node ON files(node, pkg, dir)",
    ),
    ("files_pkg", "CREATE INDEX files_pkg ON files(pkg)"),
    ("routes_file", "CREATE INDEX routes_file ON routes(file)"),
    ("routes_key", "CREATE INDEX routes_key ON routes(key)"),
    ("links_an", "CREATE INDEX links_an ON links(an)"),
    ("links_bn", "CREATE INDEX links_bn ON links(bn)"),
    ("links_ap", "CREATE INDEX links_ap ON links(ap)"),
    ("links_bp", "CREATE INDEX links_bp ON links(bp)"),
    ("links_af", "CREATE INDEX links_af ON links(af)"),
    ("links_bf", "CREATE INDEX links_bf ON links(bf)"),
    (
        "node_anc_parent",
        "CREATE INDEX node_anc_parent ON node_anc(node, parent)",
    ),
    ("node_anc_anc", "CREATE INDEX node_anc_anc ON node_anc(anc)"),
    ("pkg_anc_anc", "CREATE INDEX pkg_anc_anc ON pkg_anc(anc)"),
    (
        "nodes_package",
        "CREATE INDEX nodes_package ON nodes(package)",
    ),
    ("tree_parent", "CREATE INDEX tree_parent ON tree(parent, ord)"),
    ("tree_ref", "CREATE UNIQUE INDEX tree_ref ON tree(ref)"),
];

const V1: &str = r#"
-- generated ------------------------------------------------------------
CREATE TABLE meta (key TEXT PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE nodes (
  id TEXT PRIMARY KEY, parent TEXT, label TEXT NOT NULL DEFAULT '', kind TEXT NOT NULL DEFAULT '',
  summary TEXT NOT NULL DEFAULT '', package TEXT, ord INTEGER NOT NULL,
  files INTEGER NOT NULL DEFAULT 0, loc INTEGER NOT NULL DEFAULT 0,      -- files assigned directly
  tfiles INTEGER NOT NULL DEFAULT 0, tloc INTEGER NOT NULL DEFAULT 0,    -- with all descendants
  json TEXT NOT NULL
);
-- every (node, ancestor-or-self) pair; parent = the ancestor's parent ('' at the top), so the child of a
-- board containing a node is one indexed lookup
CREATE TABLE node_anc (node TEXT NOT NULL, anc TEXT NOT NULL, parent TEXT NOT NULL, depth INTEGER NOT NULL, PRIMARY KEY (node, anc)) WITHOUT ROWID;
CREATE TABLE packages (
  id TEXT PRIMARY KEY, dir TEXT NOT NULL, name TEXT NOT NULL DEFAULT '', kind TEXT NOT NULL DEFAULT '',
  parent TEXT, ord INTEGER NOT NULL, files INTEGER NOT NULL DEFAULT 0, loc INTEGER NOT NULL DEFAULT 0, json TEXT NOT NULL
);
CREATE TABLE pkg_anc (pkg TEXT NOT NULL, anc TEXT NOT NULL, depth INTEGER NOT NULL, PRIMARY KEY (pkg, anc)) WITHOUT ROWID;
CREATE TABLE files (
  id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, node TEXT, pkg TEXT NOT NULL DEFAULT '', dir TEXT NOT NULL DEFAULT '',
  repo TEXT, lang TEXT, loc INTEGER NOT NULL DEFAULT 0, name TEXT NOT NULL DEFAULT '', d TEXT NOT NULL DEFAULT '', json TEXT NOT NULL
);
CREATE TABLE routes (
  id INTEGER PRIMARY KEY, key TEXT NOT NULL, method TEXT NOT NULL, path TEXT NOT NULL, file TEXT, line INTEGER,
  name TEXT NOT NULL DEFAULT '', d TEXT NOT NULL DEFAULT '', json TEXT NOT NULL
);
-- a, b: refs as in graph.json (route refs r:<index> are stored as r:<METHOD /path>).
-- an/ap/ad/af: the a end's node, package ('' if none), folder and file ref, resolved at import (same for b).
CREATE TABLE links (
  id INTEGER PRIMARY KEY, a TEXT NOT NULL, b TEXT NOT NULL, k TEXT NOT NULL, w INTEGER NOT NULL DEFAULT 1,
  an TEXT, ap TEXT, ad TEXT, af TEXT, bn TEXT, bp TEXT, bd TEXT, bf TEXT,
  json TEXT  -- extra fields (names, labels, calls, …) or NULL
);
-- links rolled up to node pairs (an <> bn), for boards above the file level
CREATE TABLE links_nn (an TEXT NOT NULL, bn TEXT NOT NULL, k TEXT NOT NULL, w INTEGER NOT NULL, n INTEGER NOT NULL, PRIMARY KEY (an, bn, k)) WITHOUT ROWID;
CREATE TABLE flows_gen (id TEXT, ord INTEGER NOT NULL, json TEXT NOT NULL);
CREATE TABLE tour (ord INTEGER PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE health_issues (id TEXT, ord INTEGER NOT NULL, severity TEXT, kind TEXT, json TEXT NOT NULL);

-- user -----------------------------------------------------------------
CREATE TABLE comments (
  id INTEGER PRIMARY KEY, ref TEXT NOT NULL, parent_id INTEGER, author TEXT NOT NULL DEFAULT '', body TEXT NOT NULL,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL, resolved_at TEXT
);
CREATE INDEX comments_ref ON comments(ref);
CREATE INDEX comments_parent ON comments(parent_id);
CREATE TABLE edits (ref TEXT NOT NULL, field TEXT NOT NULL, value TEXT NOT NULL, updated_at TEXT NOT NULL, PRIMARY KEY (ref, field));
CREATE TABLE positions (board TEXT NOT NULL, ref TEXT NOT NULL, x REAL NOT NULL, y REAL NOT NULL, PRIMARY KEY (board, ref));
CREATE TABLE flows_user (id TEXT PRIMARY KEY, json TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
-- json: the rest of a dismissal as Floorplan keeps it (locations, severity), used to match an issue again
CREATE TABLE dismissals (issue_id TEXT PRIMARY KEY, reason TEXT, created_at TEXT NOT NULL, json TEXT);
CREATE TABLE history (
  id INTEGER PRIMARY KEY, at TEXT NOT NULL, actor TEXT NOT NULL, action TEXT NOT NULL, ref TEXT,
  before_json TEXT, after_json TEXT, undone_at TEXT
);
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
"#;

/// V2: the grouped view (docs/rust/VIEW.md): the tree, tree positions of link ends, and the open cards per
/// zoom target.
const V2: &str = r#"
-- generated: one row per tree item, in the order the graph lists them (parents first). pre/hi: the item's
-- pre-order number and the end of its subtree, so `x` is inside `y` exactly when y.pre <= x.pre < y.hi (the
-- ancestor table, as intervals); depth below the root.
CREATE TABLE tree (
  seq INTEGER PRIMARY KEY, ref TEXT NOT NULL, parent TEXT, type TEXT NOT NULL, label TEXT NOT NULL DEFAULT '',
  summary TEXT NOT NULL DEFAULT '', ord INTEGER NOT NULL DEFAULT 0, files INTEGER NOT NULL DEFAULT 0,
  loc INTEGER NOT NULL DEFAULT 0, children INTEGER NOT NULL DEFAULT 0, path TEXT, style TEXT,
  pre INTEGER, hi INTEGER, depth INTEGER
);
-- the tree item (seq) each link end stands for: files, routes and nodes; NULL for package rollups
ALTER TABLE links ADD COLUMN ai INTEGER;
ALTER TABLE links ADD COLUMN bi INTEGER;
-- user: which cards are open, per zoom target ('root' for the top). Not in undo history.
CREATE TABLE view_state (root TEXT PRIMARY KEY, open_json TEXT NOT NULL, updated_at TEXT NOT NULL);
"#;

const MIGRATIONS: &[&str] = &[V1, V2];

/// Bring the schema up to date. Returns true when the database was new.
pub fn migrate(conn: &mut Connection) -> Result<bool> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version as usize > MIGRATIONS.len() {
        anyhow::bail!(
            "this map's database (schema {version}) is newer than this wallplan; update wallplan"
        );
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        if i + 1 == MIGRATIONS.len() {
            // indexes of every generated table, made once the tables exist (imports drop and remake them)
            for (_, create) in GENERATED_INDEXES {
                tx.execute_batch(&create.replacen("INDEX ", "INDEX IF NOT EXISTS ", 1))?;
            }
        }
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(version == 0)
}
