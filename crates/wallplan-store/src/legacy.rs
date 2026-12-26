//! Copying in what Floorplan's server saved next to a map: `custom-flows.json` (flows made from the map) and
//! `health-dismissed.json` (issues marked "not a problem"). Done once, when the database is new.

use crate::Store;
use anyhow::Result;
use serde_json::Value;
use std::path::{Path, PathBuf};

fn read_json(p: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(p).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

/// Folders Floorplan may have written to: the map folder itself, and a `floorplan/` beside a `wallplan/` one.
fn candidates(map_dir: &Path) -> Vec<PathBuf> {
    let mut v = vec![map_dir.to_path_buf()];
    if let Some(parent) = map_dir.parent() {
        let fp = parent.join("floorplan");
        if fp != map_dir {
            v.push(fp);
        }
    }
    v
}

pub fn import_floorplan(store: &mut Store, map_dir: &Path) -> Result<(usize, usize)> {
    let (mut flows, mut dismissed) = (0, 0);
    let actor = std::mem::replace(&mut store.actor, "floorplan-import".into());
    let res = (|| -> Result<()> {
        for dir in candidates(map_dir) {
            if let Some(v) = read_json(&dir.join("custom-flows.json")) {
                for f in v
                    .get("flows")
                    .and_then(|f| f.as_array())
                    .into_iter()
                    .flatten()
                {
                    if store.save_flow(f).is_ok() {
                        flows += 1;
                    }
                }
            }
            if let Some(v) = read_json(&dir.join("health-dismissed.json")) {
                for d in v
                    .get("dismissed")
                    .and_then(|f| f.as_array())
                    .into_iter()
                    .flatten()
                {
                    if store.dismiss(d).is_ok() {
                        dismissed += 1;
                    }
                }
            }
            if flows + dismissed > 0 {
                break;
            }
        }
        store.set_setting(
            "imported.floorplan",
            Some(&serde_json::json!({ "flows": flows, "dismissed": dismissed }).to_string()),
        )?;
        Ok(())
    })();
    store.actor = actor;
    // copied-in data is where the history starts, not something to undo
    store
        .conn
        .execute("DELETE FROM history WHERE actor = 'floorplan-import'", [])?;
    res?;
    Ok((flows, dismissed))
}
