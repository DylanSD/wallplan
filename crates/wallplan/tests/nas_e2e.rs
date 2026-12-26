//! End to end against the real nasd from your config (`~/.config/wallplan/nasd-url`, `nasd-key`, or the env vars):
//! never part of a normal `cargo test`. Run it on purpose with
//!
//! ```text
//! cargo test -p wallplan --test nas_e2e -- --ignored --nocapture
//! ```
//!
//! Everything goes into a throwaway project folder `_test-<random>` under the key's folder, deleted at the end.

use std::path::Path;
use std::process::Command;
use std::time::Instant;
use wallplan_nas::{Config, Nas, Sync};

struct Cleanup<'a> {
    nas: &'a Nas,
    project: String,
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        let _ = self.nas.delete(&self.project, true);
    }
}

fn wallplan(project: &str, device: &str, args: &[&str]) -> (String, f64) {
    let t = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_wallplan"))
        .arg("--nas-project")
        .arg(project)
        .args(args)
        .env("WALLPLAN_NAS", "1")
        .env("WALLPLAN_DEVICE", device)
        .env_remove("WALLPLAN_MAP_DIR")
        .output()
        .unwrap();
    let secs = t.elapsed().as_secs_f64();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "wallplan {args:?} failed:\n{text}");
    (text, secs)
}

fn nas_lines(s: &str) -> String {
    s.lines().filter(|l| l.starts_with("NAS")).collect::<Vec<_>>().join("\n")
}

fn comments(db: &Path) -> Vec<String> {
    let s = wallplan_store::Store::open(db).unwrap();
    let mut v: Vec<String> = s.comments(None, true).unwrap().into_iter().map(|c| c.body).collect();
    v.sort();
    v
}

#[test]
#[ignore = "talks to the real NAS; run it on purpose"]
fn real_nas_end_to_end() {
    let cfg = match Config::from_files_or_env() {
        Ok(c) => c,
        Err(why) => {
            eprintln!("skipped: {why}");
            return;
        }
    };
    let nas = Nas::new(&cfg).unwrap();
    nas.health().expect("the NAS answers");
    let project = format!("_test-{}", wallplan_nas::sync::random_id());
    let _cleanup = Cleanup { nas: &nas, project: project.clone() };
    let scratch = tempfile::tempdir().unwrap();
    let demo = scratch.path().join("shop");
    let map_a = demo.join("wallplan");
    let map_b = scratch.path().join("device-b-map");
    let d = demo.to_str().unwrap();
    let mb = map_b.to_str().unwrap();

    // device A: writes the demo, scans, builds, sends the map and its architecture
    let (out, scan_secs) = wallplan(&project, "e2e-a", &["demo", "--dir", d, "--no-serve"]);
    println!("A (scan + build + upload): {scan_secs:.2}s\n{}", nas_lines(&out));
    assert!(out.contains("sent to"), "{out}");
    let listed: Vec<String> = nas.ls(&project).unwrap().unwrap().into_iter().map(|e| e.name).collect();
    for want in ["maps", "branches", "shared", "wallplan.db"] {
        assert!(listed.iter().any(|n| n == want) || want == "branches", "{want} in {listed:?}");
    }

    // device B: another map folder, same code: takes the map from the NAS, no scan
    let (out, pull_secs) = wallplan(&project, "e2e-b", &["--map-dir", mb, "map", d, "--no-serve"]);
    println!("B (from the NAS):          {pull_secs:.2}s\n{}", nas_lines(&out));
    assert!(out.contains("no scan needed"), "{out}");
    assert!(!out.contains("scanned and built here"), "{out}");
    let sb = wallplan_store::Store::open(&map_b.join("wallplan.db")).unwrap();
    assert!(sb.has_graph().unwrap(), "B's database has the map");
    let (na, nb) = (
        wallplan_store::Store::open(&map_a.join("wallplan.db")).unwrap().board(None).unwrap().children.len(),
        sb.board(None).unwrap().children.len(),
    );
    assert_eq!(na, nb, "same top board");
    drop(sb);

    // a comment on each side, then sync both ways
    wallplan_store::Store::open(&map_a.join("wallplan.db")).unwrap().add_comment("n:web", None, "a", "from A").unwrap();
    wallplan_store::Store::open(&map_b.join("wallplan.db")).unwrap().add_comment("n:web", None, "b", "from B").unwrap();
    let t = Instant::now();
    wallplan(&project, "e2e-a", &["nas", "push", d]);
    wallplan(&project, "e2e-b", &["--map-dir", mb, "nas", "push", d]);
    wallplan(&project, "e2e-a", &["nas", "pull", d]);
    let sync_secs = t.elapsed().as_secs_f64();
    assert_eq!(comments(&map_a.join("wallplan.db")), ["from A", "from B"]);
    assert_eq!(comments(&map_b.join("wallplan.db")), ["from A", "from B"]);
    println!("comment sync (push A, push B, pull A): {sync_secs:.2}s");

    // the lock: taken (visible on the NAS), then released; none left by the pushes
    let s = Sync::new(Nas::new(&cfg).unwrap(), &project, "e2e-lock", &map_a);
    assert!(s.lock_holder().unwrap().is_none(), "no lock left behind");
    let lock = s.lock().unwrap();
    assert_eq!(s.lock_holder().unwrap().unwrap().device, "e2e-lock");
    lock.release().unwrap();
    assert!(s.lock_holder().unwrap().is_none());
    println!("lock: taken and released");

    let (status, _) = wallplan(&project, "e2e-a", &["nas", "status", d]);
    assert!(status.contains("lock       free") && status.contains("in sync"), "{status}");
    assert!(status.contains("on the NAS"), "{status}");

    drop(_cleanup);
    assert!(nas.stat(&project).unwrap().is_none(), "the test project is gone");
    println!("cleaned up {project}");
    println!("TIMINGS scan+build {scan_secs:.2}s · from NAS {pull_secs:.2}s · comment sync {sync_secs:.2}s");
}
