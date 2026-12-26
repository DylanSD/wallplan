//! wallplan-store: the map's SQLite database (`<map>/wallplan.db`).
//!
//! Two kinds of tables live here:
//!
//! - **generated** (`meta`, `nodes`, `packages`, `files`, `routes`, `links`, `flows_gen`, `tour`,
//!   `health_issues`, plus the derived `node_anc`, `pkg_anc`, `links_nn`): replaced as a whole, in one
//!   transaction, every time a graph is imported ([`Store::import_graph`]).
//! - **user** (`comments`, `edits`, `positions`, `flows_user`, `dismissals`, `history`, `settings`,
//!   `view_state`): what
//!   people do on the map. Never touched by an import. Every change is written to `history` so it can be undone.
//!
//! User data can be shared between devices: [`Store::merge_user_data_from`] merges another copy in (newest
//! change wins, deletions kept as tombstones), [`Store::export_user_data`] writes a user-data-only copy.
//!
//! Boards ([`Store::board`]) are what the viewer draws one level at a time: the cards inside a node, package
//! or folder, and the links between them, aggregated in SQL from the file-level links.

mod board;
mod graph_out;
mod import;
mod legacy;
mod schema;
mod sync;
mod user;
mod util;
mod view;

pub use view::{View, ViewItem, ViewLink, ViewTimings};
pub use board::{Board, BoardLink, Card, Crumb, Pos};
pub use import::{graph_json_records, ImportStats};
pub use sync::{MergeStats, USER_TABLES};
pub use user::{Comment, Dismissal, Edit, HistoryEntry, SearchHit};

use anyhow::{Context, Result};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

/// An open map database.
pub struct Store {
    pub(crate) conn: Connection,
    path: PathBuf,
    /// Who user changes are recorded as in `history` (default `"user"`; the server sets `"browser"`, agents
    /// may set their name).
    pub actor: String,
    /// The tree and link ends in memory for [`Store::view`], loaded on first use and again after an import.
    pub(crate) view_index: std::cell::RefCell<Option<std::sync::Arc<view::ViewIndex>>>,
}

impl Store {
    /// Open (creating if needed) the database at `path`, in WAL mode, migrating its schema. On the first open
    /// of a new database, flows and health dismissals saved by Floorplan next to it are copied in.
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("creating {}", dir.display()))?;
            }
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        let mut store = Store {
            conn,
            path: path.to_path_buf(),
            actor: "user".into(),
            view_index: Default::default(),
        };
        let fresh = store.setup()?;
        if fresh {
            if let Some(dir) = path.parent() {
                if let Err(e) = legacy::import_floorplan(&mut store, dir) {
                    eprintln!("wallplan: couldn't copy Floorplan's flows and dismissals: {e:#}");
                }
            }
        }
        Ok(store)
    }

    /// An in-memory database (tests, scratch work).
    pub fn open_in_memory() -> Result<Store> {
        let conn = Connection::open_in_memory()?;
        let mut store = Store {
            conn,
            path: PathBuf::from(":memory:"),
            actor: "user".into(),
            view_index: Default::default(),
        };
        store.setup()?;
        Ok(store)
    }

    /// The database file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns true when the database was new (schema version 0 before this open).
    fn setup(&mut self) -> Result<bool> {
        self.conn.busy_timeout(std::time::Duration::from_secs(10))?;
        // journal_mode returns a row; in-memory databases answer "memory"
        let _: String = self
            .conn
            .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        self.conn.execute_batch(
            "PRAGMA synchronous=NORMAL; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-65536;",
        )?;
        schema::migrate(&mut self.conn)
    }

    /// The schema version (`PRAGMA user_version`).
    pub fn schema_version(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    /// Whether a graph has been imported.
    pub fn has_graph(&self) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM meta WHERE key='header')",
            [],
            |r| r.get(0),
        )?)
    }

    /// When the graph was last imported (changes on every import), or None before the first.
    pub fn imported_at(&self) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .conn
            .query_row("SELECT json FROM meta WHERE key='imported_at'", [], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// SQLite's `data_version`: changes when another connection (another process) commits to the database.
    pub fn data_version(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("PRAGMA data_version", [], |r| r.get(0))?)
    }

    /// A number that changes whenever user data changes (the last history id), for cheap polling.
    pub fn user_version_mark(&self) -> Result<i64> {
        Ok(self.conn.query_row("SELECT COALESCE(MAX(id),0) + (SELECT COUNT(*) FROM history WHERE undone_at IS NOT NULL) FROM history", [], |r| r.get(0))?)
    }
}

#[cfg(test)]
mod tests;
