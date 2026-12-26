//! `wallplan view <project>`: open a project's map from the NAS on a device that doesn't have its code. The
//! latest map of a branch is downloaded into a cache folder and served as usual, with comments and edits synced
//! through the NAS. Asking questions needs the code, so it is off here.

use anyhow::{bail, Context, Result};
use std::path::PathBuf;
use wallplan_nas::{CodeVersion, MapKey, Sync};

/// Where viewed projects are kept on this device: `~/.cache/wallplan/view/<project>`. The folder is named after
/// the project, so the NAS sync finds the same project again.
pub fn cache_root(project: &str) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    home.join(".cache/wallplan/view").join(wallplan_nas::version::slug(project))
}

/// The branch to show: the one asked for, else main, master, else the most recently mapped one.
fn pick(branches: &[(String, serde_json::Value)], want: Option<&str>) -> Option<(String, serde_json::Value)> {
    if let Some(w) = want {
        return branches.iter().find(|(b, _)| b == w).cloned();
    }
    for b in ["main", "master"] {
        if let Some(x) = branches.iter().find(|(n, _)| n == b) {
            return Some(x.clone());
        }
    }
    branches.iter().max_by(|a, b| a.1["at"].as_str().cmp(&b.1["at"].as_str())).cloned()
}

/// Download the project's latest map into its cache folder and get the shared user data. Returns the folder to
/// serve (its map is `<folder>/wallplan`) and the sync to keep running while it's served.
pub fn prepare(project: &str, branch: Option<&str>) -> Result<(PathBuf, Sync, String)> {
    let nas = wallplan_nas::connect(wallplan_nas::Config::from_env())
        .map_err(|why| anyhow::anyhow!("viewing a project needs the NAS: {why}"))?;
    let root = cache_root(project);
    let map = root.join("wallplan");
    std::fs::create_dir_all(&map).with_context(|| format!("creating {}", map.display()))?;
    let slug = wallplan_nas::version::slug(project);
    let sync = Sync::new(nas, &slug, &wallplan_nas::device_name(), &map);
    let branches = sync.list_branches()?;
    if branches.is_empty() {
        bail!("the NAS has no maps for \"{slug}\" yet: run `wallplan map` in its code on any device first");
    }
    let Some((name, b)) = pick(&branches, branch) else {
        let names: Vec<&str> = branches.iter().map(|(n, _)| n.as_str()).collect();
        bail!("no branch \"{}\" for {slug}; it has: {}", branch.unwrap_or(""), names.join(", "));
    };
    let key = MapKey {
        code: CodeVersion {
            version: b["version"].as_str().unwrap_or_default().to_string(),
            commit: b["commit"].as_str().map(String::from),
            branch: Some(name.clone()),
            dirty: false,
        },
        inputs: b["inputs"].as_str().unwrap_or_default().to_string(),
    };
    // user data first, then this map over it (importing a map keeps the user data)
    crate::nas::pull(&sync);
    if sync.fetch_map(&key)?.is_none() {
        bail!("the NAS's pointer for {slug} {name} names a map that isn't there ({})", key.dir());
    }
    let mut store = wallplan_store::Store::open(&map.join("wallplan.db"))?;
    store.import_graph_file(&map.join("graph.ndjson"))?;
    let label = format!("{slug} · {name} @ {}", &key.code.version[..key.code.version.len().min(10)]);
    Ok((root, sync, label))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picks_main_then_master_then_latest() {
        let b = |n: &str, at: &str| (n.to_string(), json!({ "at": at }));
        assert_eq!(pick(&[b("dev", "2"), b("main", "1")], None).unwrap().0, "main");
        assert_eq!(pick(&[b("dev", "2"), b("master", "1")], None).unwrap().0, "master");
        assert_eq!(pick(&[b("a", "1"), b("b", "3"), b("c", "2")], None).unwrap().0, "b");
        assert_eq!(pick(&[b("a", "1"), b("b", "3")], Some("a")).unwrap().0, "a");
        assert!(pick(&[b("a", "1")], Some("zzz")).is_none());
    }
}
