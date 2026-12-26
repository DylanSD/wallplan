//! Refresh: bring a map up to date after a re-scan without redoing it. Compares the new scan with the last
//! graph, carries descriptions over to moved and renamed files (same content, or same name and digest),
//! removes the ones for deleted files and routes, flags the ones whose exports or routes changed with
//! `review`, then rebuilds. Port of Floorplan's refresh.mjs (the re-scan itself is the caller's).

use crate::build::{build, BuildOptions, BuildOutput};
use crate::util::{now_iso, read_json, str_arr};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use wallplan_core::glob::{self, Glob};
use wallplan_core::model::{Graph, GraphFile, Scan, ScanFile};

#[derive(Debug, Clone, Default)]
pub struct RefreshOutput {
    /// The rebuilt map (not written yet: pass it to [`crate::write_outputs`]).
    pub build: BuildOutput,
    pub report: String,
    /// Change counts and NEXT items (`floorplan/refresh-result@1`).
    pub result: Value,
}

fn base(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// Reconcile `descriptions/` with `scan` (compared against the previous graph `old`), write
/// `.cache/changes.json`, and rebuild.
pub fn refresh(opts: &BuildOptions, old: &Graph, scan: &Scan) -> anyhow::Result<RefreshOutput> {
    let out_dir = &opts.map_dir;
    let arch = read_json(&opts.arch.clone().unwrap_or_else(|| out_dir.join("architecture.json"))).unwrap_or(Value::Null);
    let include = match arch.get("include") {
        Some(Value::Array(_)) => str_arr(arch.get("include")),
        _ => vec!["code".to_string()],
    };
    // a pattern that isn't valid is left out here; the build reports it by name
    let ignore: Vec<Glob> =
        str_arr(arch.get("ignore")).iter().filter(|g| glob::problem(g).is_none()).filter_map(|g| Glob::new(g).ok()).collect();
    let now: Vec<&ScanFile> = scan
        .files
        .iter()
        .filter(|f| include.contains(&f.category) && !ignore.iter().any(|g| g.is_match(&f.path)))
        .collect();
    let now_at: HashMap<&str, &ScanFile> = now.iter().map(|f| (f.path.as_str(), *f)).collect();
    let before: HashMap<&str, &GraphFile> = old.files.iter().map(|f| (f.p.as_str(), f)).collect();

    // ---------- files ----------
    let added: Vec<&str> = now.iter().map(|f| f.path.as_str()).filter(|p| !before.contains_key(p)).collect();
    let removed: Vec<&str> = old.files.iter().map(|f| f.p.as_str()).filter(|p| !now_at.contains_key(p)).collect();
    let edited: Vec<&str> = now
        .iter()
        .map(|f| f.path.as_str())
        .filter(|p| before.get(p).is_some_and(|o| o.h.is_some() && now_at[p].h != o.h))
        .collect();
    let digest_changed: Vec<&str> =
        edited.iter().copied().filter(|p| before[p].sig.is_some() && now_at[p].sig != before[p].sig).collect();

    // renames: same content, or same file name + same digest
    let mut renames: Vec<(&str, &str)> = vec![];
    let mut added_left: Vec<&str> = added.clone();
    for r in &removed {
        let o = before[r];
        let mut m = o.h.as_ref().and_then(|h| added_left.iter().copied().find(|a| now_at[a].h.as_ref() == Some(h)));
        if m.is_none() {
            let cands: Vec<&str> = added_left
                .iter()
                .copied()
                .filter(|a| base(a) == base(r) && (o.sig.is_none() || now_at[a].sig == o.sig))
                .collect();
            if cands.len() == 1 {
                m = Some(cands[0]);
            }
        }
        if let Some(m) = m {
            renames.push((r, m));
            added_left.retain(|a| *a != m);
        }
    }
    let renamed: HashMap<&str, &str> = renames.iter().copied().collect();
    let deleted: Vec<&str> = removed.iter().copied().filter(|r| !renamed.contains_key(r)).collect();
    let created = added_left;

    let mut old_routes_by_file: HashMap<&str, Vec<String>> = HashMap::new();
    for r in &old.routes {
        old_routes_by_file.entry(&r.f).or_default().push(format!("{} {}", r.m, r.p));
    }
    let mut new_routes_by_file: HashMap<&str, Vec<String>> = HashMap::new();
    for r in &scan.routes {
        new_routes_by_file.entry(r.file.as_deref().unwrap_or("")).or_default().push(format!("{} {}", r.method, r.path));
    }
    let change_note = |p: &str, prev: &str| -> String {
        let o = before[prev];
        let n = now_at[p];
        let os: Vec<&str> = o.s.iter().flatten().map(|s| s.0.as_str()).collect();
        let mut ns: Vec<&str> = vec![];
        for s in &n.symbols {
            if !ns.contains(&s.name.as_str()) {
                ns.push(&s.name);
            }
        }
        let plus: Vec<&str> = ns.iter().copied().filter(|x| !os.contains(x)).collect();
        let mut minus: Vec<&str> = vec![];
        for x in &os {
            if !ns.contains(x) && !minus.contains(x) {
                minus.push(x);
            }
        }
        let orr: HashSet<&String> = old_routes_by_file.get(prev).map(|v| v.iter().collect()).unwrap_or_default();
        let nr: HashSet<&String> = new_routes_by_file.get(p).map(|v| v.iter().collect()).unwrap_or_default();
        let r_plus = nr.iter().filter(|x| !orr.contains(*x)).count();
        let r_minus = orr.iter().filter(|x| !nr.contains(*x)).count();
        let list = |v: &[&str]| format!("{}{}", v.iter().take(6).copied().collect::<Vec<_>>().join(", "), if v.len() > 6 { "…" } else { "" });
        let mut parts = vec![];
        if !plus.is_empty() {
            parts.push(format!("new exports: {}", list(&plus)));
        }
        if !minus.is_empty() {
            parts.push(format!("removed exports: {}", list(&minus)));
        }
        if r_plus > 0 {
            parts.push(format!("{r_plus} new route(s)"));
        }
        if r_minus > 0 {
            parts.push(format!("{r_minus} removed route(s)"));
        }
        if parts.is_empty() {
            parts.push("docstring or structure changed".into());
        }
        parts.join("; ")
    };

    // ---------- routes ----------
    let mut old_route_keys: Vec<String> = vec![];
    let mut old_route: HashMap<String, &wallplan_core::model::GraphRoute> = HashMap::new();
    for r in &old.routes {
        let k = format!("{} {}", r.m, r.p);
        if !old_route.contains_key(&k) {
            old_route_keys.push(k.clone());
        }
        old_route.insert(k, r);
    }
    let mut new_route: HashMap<String, &wallplan_core::model::Route> = HashMap::new();
    let mut new_keys: Vec<String> = vec![];
    for r in &scan.routes {
        let k = format!("{} {}", r.method, r.path);
        if !new_route.contains_key(&k) {
            new_keys.push(k.clone());
        }
        new_route.insert(k, r);
    }
    let gone_routes: Vec<String> = old_route_keys.iter().filter(|k| !new_route.contains_key(*k)).cloned().collect();
    let mut new_routes: Vec<String> = new_keys.iter().filter(|k| !old_route.contains_key(*k)).cloned().collect();
    let mut route_moves: Vec<(String, String)> = vec![];
    for k in &gone_routes {
        let o = old_route[k];
        let file = renamed.get(o.f.as_str()).copied().unwrap_or(&o.f);
        let m = new_routes.iter().find(|nk| {
            let n = new_route[*nk];
            n.file.as_deref() == Some(file) && o.h.is_some() && n.handler == o.h
        });
        if let Some(m) = m.cloned() {
            new_routes.retain(|x| *x != m);
            route_moves.push((k.clone(), m));
        }
    }
    let moved_route: HashMap<&str, &str> = route_moves.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();

    // ---------- reconcile descriptions ----------
    let desc_dir = out_dir.join("descriptions");
    let (mut carried, mut pruned, mut flagged, mut route_carried, mut route_pruned) = (0, 0, 0, 0, 0);
    let digest_set: HashSet<&str> = digest_changed.iter().copied().collect();
    let deleted_set: HashSet<&str> = deleted.iter().copied().collect();
    if let Ok(rd) = fs::read_dir(&desc_dir) {
        let mut names: Vec<String> =
            rd.filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| n.ends_with(".json")).collect();
        names.sort();
        for name in names {
            let fp = desc_dir.join(&name);
            let Ok(d) = read_json(&fp) else { continue };
            // a file that isn't an object, or whose files or routes aren't, is left as it is: the build names it
            let not_obj = |k: &str| d.get(k).is_some_and(|v| !v.is_object());
            if !d.is_object() || not_obj("files") || not_obj("routes") {
                continue;
            }
            let mut changed = false;
            let mut files_out = Map::new();
            for (p, v) in d.get("files").and_then(Value::as_object).into_iter().flatten() {
                if let Some(np) = renamed.get(p.as_str()) {
                    let mut v = v.clone();
                    if now_at[np].sig != before[p.as_str()].sig {
                        if let Some(o) = v.as_object_mut() {
                            o.insert("review".into(), Value::String(format!("moved from {p}; {}", change_note(np, p))));
                        }
                    }
                    files_out.insert(np.to_string(), v);
                    carried += 1;
                    changed = true;
                } else if deleted_set.contains(p.as_str()) {
                    pruned += 1;
                    changed = true;
                } else if digest_set.contains(p.as_str()) && v.get("description").is_some_and(|x| x.as_str().is_some_and(|s| !s.is_empty())) {
                    let mut v = v.clone();
                    if let Some(o) = v.as_object_mut() {
                        o.insert("review".into(), Value::String(change_note(p, p)));
                    }
                    files_out.insert(p.clone(), v);
                    flagged += 1;
                    changed = true;
                } else {
                    files_out.insert(p.clone(), v.clone());
                }
            }
            let mut routes_out = Map::new();
            for (k, v) in d.get("routes").and_then(Value::as_object).into_iter().flatten() {
                if let Some(nk) = moved_route.get(k.as_str()) {
                    let mut v = v.clone();
                    if let Some(o) = v.as_object_mut() {
                        o.insert("review".into(), Value::String(format!("path changed from {k}")));
                    }
                    routes_out.insert(nk.to_string(), v);
                    route_carried += 1;
                    changed = true;
                } else if !new_route.contains_key(k) && old_route.contains_key(k) {
                    route_pruned += 1;
                    changed = true;
                } else {
                    routes_out.insert(k.clone(), v.clone());
                }
            }
            if changed {
                if files_out.is_empty() && routes_out.is_empty() {
                    fs::remove_file(&fp)?;
                } else {
                    let mut o = Map::new();
                    o.insert("files".into(), Value::Object(files_out));
                    if !routes_out.is_empty() {
                        o.insert("routes".into(), Value::Object(routes_out));
                    }
                    fs::write(&fp, serde_json::to_string_pretty(&Value::Object(o))? + "\n")?;
                }
            }
        }
    }

    // what changed since the last build
    fs::create_dir_all(out_dir.join(".cache"))?;
    let created_set: HashSet<&str> = created.iter().copied().collect();
    let removed_routes: Vec<&String> = gone_routes.iter().filter(|k| !moved_route.contains_key(k.as_str())).collect();
    fs::write(
        out_dir.join(".cache").join("changes.json"),
        serde_json::to_string_pretty(&json!({
            "since": old.meta.generated_at, "at": now_iso(),
            "files": { "new": created, "edited": edited.iter().filter(|p| !created_set.contains(*p)).collect::<Vec<_>>(),
                "moved": renames.iter().map(|(a, b)| json!({"from": a, "to": b})).collect::<Vec<_>>(), "deleted": deleted },
            "routes": { "new": new_routes, "removed": removed_routes,
                "moved": route_moves.iter().map(|(a, b)| json!({"from": a, "to": b})).collect::<Vec<_>>() },
        }))?,
    )?;

    // ---------- rebuild ----------
    let b = build(opts, scan)?;

    // ---------- report ----------
    let mut l: Vec<String> = vec![];
    l.push(format!("wallplan refresh — last map {}", old.meta.generated_at));
    l.push(format!(
        "  files   +{} new · −{} deleted · {} moved/renamed (descriptions carried over) · {} edited, {} with changed exports/routes",
        created.len(), deleted.len(), renames.len(), edited.len(), digest_changed.len()
    ));
    l.push(format!(
        "  routes  +{} new · −{} removed · {} re-pathed (descriptions carried over)",
        new_routes.len(), gone_routes.len() - route_moves.len(), route_moves.len()
    ));
    l.push(format!(
        "  descriptions: {} carried over, {} removed, {flagged} flagged for review",
        carried + route_carried,
        pruned + route_pruned
    ));
    let fingerprints = old.files.first().is_some_and(|f| f.h.is_some());
    if !fingerprints {
        l.push("  (the previous map predates content fingerprints, so edits since then could not be detected; future refreshes will)".into());
    }
    let mut by_dir: Vec<(String, usize)> = vec![];
    for p in &created {
        let d = p.rfind('/').map(|i| p[..i].to_string()).unwrap_or_default();
        match by_dir.iter_mut().find(|(x, _)| *x == d) {
            Some((_, c)) => *c += 1,
            None => by_dir.push((d, 1)),
        }
    }
    by_dir.sort_by_key(|a| std::cmp::Reverse(a.1));
    if !by_dir.is_empty() {
        l.push("  new files by directory:".into());
        for (d, c) in by_dir.iter().take(12) {
            l.push(format!("    {c:>4}  {d}/"));
        }
    }
    l.push(String::new());
    l.push("BUILD".into());
    let keep = |s: &&str| ["✗", "!", "  - ", "ASSIGNMENT", "  unassigned", "    ", "DESCRIPTIONS", "  Run ", "✓"].iter().any(|p| s.starts_with(p));
    l.push(b.report.lines().filter(keep).take(40).collect::<Vec<_>>().join("\n"));
    l.push(String::new());
    let mut todo: Vec<Value> = vec![];
    let large = created.len() + deleted.len() > 20usize.max((before.len() as f64 * 0.15) as usize);
    let r = &b.result;
    if !b.ok() {
        todo.push(json!({ "code": "fix_build", "text": "Fix the build errors above in architecture.json (usually a flow step or annotation pointing at a deleted file), then run wallplan build.", "errors": b.errors }));
    }
    if r["files"]["unassigned"].as_u64().unwrap_or(0) > 0 {
        todo.push(json!({ "code": "assign_new_files", "text": "New files landed outside every node: add globs (or a node) in architecture.json for the directories listed under \"unassigned\".", "directories": r["unassignedByDirectory"] }));
    }
    if !r["descriptions"]["complete"].as_bool().unwrap_or(true) {
        let d = &r["descriptions"];
        todo.push(json!({ "code": "describe", "text": "Run wallplan describe: it writes worksheets for only the new and flagged items. Fill them in (drop each \"review\" field once the entry is accurate), then run wallplan build.",
            "missing": { "files": d["files"]["total"].as_u64().unwrap_or(0) - d["files"]["described"].as_u64().unwrap_or(0), "routes": d["routes"]["total"].as_u64().unwrap_or(0) - d["routes"]["described"].as_u64().unwrap_or(0) },
            "review": d["review"] }));
    }
    if large {
        todo.push(json!({ "code": "review_structure", "text": "This is a large change: re-read the summaries of the modules that gained or lost many files, and check the flows still hold." }));
    }
    l.push("NEXT".into());
    for (i, t) in todo.iter().enumerate() {
        l.push(format!("  {}. {}", i + 1, t["text"].as_str().unwrap_or("")));
    }
    if todo.is_empty() {
        l.push("  nothing: the map is up to date".into());
    }
    let report = l.join("\n");
    let result = json!({
        "schema": "floorplan/refresh-result@1", "ok": b.ok(), "map": true, "blueprint": false,
        "since": old.meta.generated_at,
        "errors": if b.ok() { vec![] } else { b.errors.clone() },
        "changes": {
            "files": { "new": created.len(), "deleted": deleted.len(), "moved": renames.len(), "edited": edited.len(), "digestChanged": digest_changed.len() },
            "routes": { "new": new_routes.len(), "removed": gone_routes.len() - route_moves.len(), "repathed": route_moves.len() },
            "descriptions": { "carried": carried + route_carried, "removed": pruned + route_pruned, "flagged": flagged },
            "large": large, "fingerprints": fingerprints,
        },
        "newFilesByDirectory": by_dir.iter().map(|(dir, files)| json!({"dir": dir, "files": files})).collect::<Vec<_>>(),
        "build": b.result, "next": todo, "report": report,
    });
    Ok(RefreshOutput { build: b, report, result })
}
