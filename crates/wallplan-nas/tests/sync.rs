//! Two "devices" (two map folders) syncing through the mock nasd: user data both ways, the lock (contention, a
//! stale lock), maps built once and fetched, inputs with a conflict, and a NAS that's down.

mod mock;

use std::path::Path;
use std::time::Duration;
use wallplan_nas::{DbPull, DbPush, InputChange, MapKey, Sync};
use wallplan_store::Store;

fn device(m: &mock::Mock, dir: &Path, name: &str) -> Sync {
    let mut s = Sync::new(m.nas(), "shop", name, &dir.join(name).join("wallplan"));
    s.lock_wait = Duration::from_secs(20);
    s
}

fn store(s: &Sync) -> Store {
    Store::open(&s.map_dir.join("wallplan.db")).unwrap()
}

fn bodies(s: &Sync) -> Vec<String> {
    fn walk(c: &wallplan_store::Comment, out: &mut Vec<String>) {
        out.push(c.body.clone());
        for r in &c.replies {
            walk(r, out);
        }
    }
    let mut out = Vec::new();
    for c in store(s).comments(None, true).unwrap() {
        walk(&c, &mut out);
    }
    out.sort();
    out
}

#[test]
fn user_data_syncs_both_ways_and_the_lock_is_released() {
    let m = mock::start();
    let t = tempfile::tempdir().unwrap();
    let (a, b) = (device(&m, t.path(), "a"), device(&m, t.path(), "b"));
    let c = store(&a).add_comment("n:web", None, "ann", "from A").unwrap();
    assert_eq!(a.pull_db().unwrap(), DbPull::NoRemote);
    assert!(matches!(a.push().unwrap().1, DbPush::Pushed(None)));
    assert!(m.read("shop/wallplan.db").is_some(), "the project folder is made on the first upload");
    assert!(m.read("shop/wallplan.db.lock").is_none(), "lock released");
    assert_eq!(a.push().unwrap().1, DbPush::UpToDate, "nothing new: nothing uploaded");

    assert!(matches!(b.pull_db().unwrap(), DbPull::Merged(s) if s.added == 1));
    assert_eq!(bodies(&b), ["from A"]);
    assert_eq!(b.pull_db().unwrap(), DbPull::Unchanged);
    assert!(!b.db_dirty().unwrap(), "B holds exactly the NAS's data");

    // both change things offline; each push merges the other's first
    let pid = store(&b).comments(None, true).unwrap()[0].id;
    store(&b).add_comment("", Some(pid), "bob", "B replies").unwrap();
    store(&a).add_comment("n:api", None, "ann", "A again").unwrap();
    store(&a).delete_comment(c.id).unwrap_or_default();
    store(&b).add_comment("n:db", None, "bob", "B's own").unwrap();
    b.push().unwrap();
    assert!(matches!(a.push().unwrap().1, DbPush::Pushed(Some(_))), "A merged B's copy before uploading");
    b.pull_db().unwrap();
    assert_eq!(bodies(&a), bodies(&b));
    // A deleted the thread B replied to: the reply stays, as a thread of its own
    assert_eq!(bodies(&a), ["A again", "B replies", "B's own"]);
    assert_eq!(store(&a).user_data_digest().unwrap(), store(&b).user_data_digest().unwrap());
    assert!(!m.paths().iter().any(|p| p.contains(".tmp-") || p.ends_with(".lock")), "{:?}", m.paths());
}

#[test]
fn concurrent_pushes_wait_for_the_lock_and_lose_nothing() {
    let m = mock::start();
    let t = tempfile::tempdir().unwrap();
    let devs: Vec<Sync> = (0..3).map(|i| device(&m, t.path(), &format!("d{i}"))).collect();
    std::thread::scope(|sc| {
        for d in &devs {
            sc.spawn(move || {
                for k in 0..4 {
                    store(d).add_comment("n:x", None, &d.device, &format!("{} #{k}", d.device)).unwrap();
                    d.push().unwrap();
                }
            });
        }
    });
    for d in &devs {
        d.pull_db().unwrap();
    }
    let all = bodies(&devs[0]);
    assert_eq!(all.len(), 12, "{all:?}");
    for d in &devs[1..] {
        assert_eq!(bodies(d), all);
    }
    assert!(m.read("shop/wallplan.db.lock").is_none());
}

#[test]
fn a_held_lock_makes_others_wait_and_a_stale_one_is_taken_over() {
    let m = mock::start();
    let t = tempfile::tempdir().unwrap();
    let a = device(&m, t.path(), "a");
    let mut b = device(&m, t.path(), "b");
    b.lock_wait = Duration::from_millis(800);
    store(&b).add_comment("n:x", None, "", "b").unwrap();
    let held = a.lock().unwrap();
    assert_eq!(b.lock_holder().unwrap().unwrap().device, "a");
    let e = b.push().unwrap_err().to_string();
    assert!(e.contains("being written by a"), "{e}");
    held.release().unwrap();
    b.push().unwrap();

    // a lock left by a device that died: expired, so it's taken over
    m.write(
        "shop/wallplan.db.lock",
        br#"{"device":"gone","pid":1,"at":"2026-01-01T00:00:00.000Z","expires":"2026-01-01T00:01:00.000Z"}"#,
    );
    store(&b).add_comment("n:x", None, "", "b2").unwrap();
    assert!(matches!(b.push().unwrap().1, DbPush::Pushed(_)));
    assert!(m.read("shop/wallplan.db.lock").is_none());
}

fn key(v: &str, branch: Option<&str>) -> MapKey {
    MapKey {
        code: wallplan_nas::CodeVersion { version: v.into(), commit: Some(v.into()), branch: branch.map(String::from), dirty: false },
        inputs: "abcd1234".into(),
    }
}

#[test]
fn a_map_is_uploaded_once_and_fetched_by_others() {
    let m = mock::start();
    let t = tempfile::tempdir().unwrap();
    let (a, b) = (device(&m, t.path(), "a"), device(&m, t.path(), "b"));
    std::fs::create_dir_all(a.map_dir.join(".cache")).unwrap();
    std::fs::write(a.map_dir.join("graph.json"), "{\"g\":1}").unwrap();
    std::fs::write(a.map_dir.join("graph.ndjson"), "{\"t\":\"end\"}\n".repeat(1000)).unwrap();
    std::fs::write(a.map_dir.join(".cache/scan.ndjson"), "scan").unwrap();
    let k = key("c0ffee", Some("feature/x"));
    assert!(b.fetch_map(&k).unwrap().is_none());
    assert!(a.upload_map(&k, "the report").unwrap());
    a.set_branch(&k).unwrap();
    assert!(!a.upload_map(&k, "again").unwrap(), "already there: kept as it is");
    assert!(m.read("shop/maps/c0ffee/abcd1234/graph.ndjson.gz").unwrap().len() < 1000, "gzipped");
    assert!(!m.paths().iter().any(|p| p.contains(".tmp-")));

    let info = b.fetch_map(&k).unwrap().unwrap();
    assert_eq!(info["device"], "a");
    assert_eq!(info["report"], "the report");
    for f in ["graph.json", "graph.ndjson", ".cache/scan.ndjson"] {
        assert_eq!(std::fs::read(a.map_dir.join(f)).unwrap(), std::fs::read(b.map_dir.join(f)).unwrap(), "{f}");
    }
    assert!(!b.map_dir.join("index.html").exists(), "A had none");
    let br = b.list_branches().unwrap();
    assert_eq!(br.len(), 1);
    assert_eq!(br[0].0, "feature/x");
    assert_eq!(br[0].1["version"], "c0ffee");
    assert_eq!(b.list_maps().unwrap().len(), 1);
    assert!(b.fetch_map(&key("other", None)).unwrap().is_none());
}

#[test]
fn two_devices_racing_to_upload_the_same_map() {
    let m = mock::start();
    let t = tempfile::tempdir().unwrap();
    let devs: Vec<Sync> = (0..4).map(|i| device(&m, t.path(), &format!("d{i}"))).collect();
    for d in &devs {
        std::fs::create_dir_all(&d.map_dir).unwrap();
        std::fs::write(d.map_dir.join("graph.json"), format!("from {}", d.device)).unwrap();
    }
    let k = key("feed", None);
    let won: Vec<bool> = std::thread::scope(|sc| {
        let hs: Vec<_> = devs.iter().map(|d| sc.spawn(|| d.upload_map(&k, "").unwrap())).collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert!(won.iter().filter(|w| **w).count() >= 1);
    let info = devs[0].map_info(&k).unwrap().unwrap();
    let body = m.read("shop/maps/feed/abcd1234/graph.json.gz").unwrap();
    assert!(!body.is_empty() && info["device"].as_str().unwrap().starts_with('d'));
    assert!(!m.paths().iter().any(|p| p.contains(".tmp-")), "{:?}", m.paths());
}

#[test]
fn inputs_sync_and_a_conflict_keeps_both() {
    let m = mock::start();
    let t = tempfile::tempdir().unwrap();
    let (a, b) = (device(&m, t.path(), "a"), device(&m, t.path(), "b"));
    std::fs::create_dir_all(a.map_dir.join("descriptions")).unwrap();
    std::fs::write(a.map_dir.join("architecture.json"), "{\"v\":1}").unwrap();
    std::fs::write(a.map_dir.join("descriptions/web.json"), "{\"d\":1}").unwrap();
    let (up, _) = a.push().unwrap();
    assert_eq!(up.len(), 2, "{up:?}");
    let got = b.pull_inputs().unwrap();
    assert_eq!(got, [InputChange::Downloaded("architecture.json".into()), InputChange::Downloaded("descriptions/web.json".into())]);
    assert_eq!(std::fs::read_to_string(b.map_dir.join("descriptions/web.json")).unwrap(), "{\"d\":1}");
    assert!(b.pull_inputs().unwrap().is_empty());

    // A changes architecture.json and pushes; B changed it too without pulling
    std::fs::write(a.map_dir.join("architecture.json"), "{\"v\":\"A\"}").unwrap();
    a.push().unwrap();
    std::fs::write(b.map_dir.join("architecture.json"), "{\"v\":\"B\"}").unwrap();
    let got = b.push().unwrap().0;
    let InputChange::Conflict { name, saved_as } = &got[0] else { panic!("{got:?}") };
    assert_eq!(name, "architecture.json");
    assert_eq!(std::fs::read_to_string(saved_as).unwrap(), "{\"v\":\"B\"}");
    assert!(saved_as.ends_with("conflicts/architecture.conflict-b.json"));
    assert_eq!(std::fs::read_to_string(b.map_dir.join("architecture.json")).unwrap(), "{\"v\":\"A\"}", "the NAS's copy kept");
    assert_eq!(m.read("shop/shared/architecture.json").unwrap(), b"{\"v\":\"A\"}");
    // a change only B made goes up
    std::fs::write(b.map_dir.join("descriptions/web.json"), "{\"d\":\"B\"}").unwrap();
    assert!(b.push().unwrap().0.contains(&InputChange::Uploaded("descriptions/web.json".into())));
    assert_eq!(a.pull_inputs().unwrap(), [InputChange::Downloaded("descriptions/web.json".into())]);
}

#[test]
fn a_nas_that_is_down_fails_softly_and_says_nothing_secret() {
    let m = mock::start();
    let t = tempfile::tempdir().unwrap();
    let a = device(&m, t.path(), "a");
    store(&a).add_comment("n:x", None, "", "offline").unwrap();
    m.inner.down.store(true, std::sync::atomic::Ordering::SeqCst);
    let e = a.push().unwrap_err();
    assert!(wallplan_nas::Nas::is_unreachable(&e), "{e}");
    a.note_result(Some(&e));
    assert!(a.load_state().last_error.is_some());
    m.inner.down.store(false, std::sync::atomic::Ordering::SeqCst);
    a.push().unwrap();
    a.note_result(None);
    assert!(a.load_state().last_error.is_none());

    // nothing listening: an error without the address or the key
    let cfg = wallplan_nas::Config { url: "http://127.0.0.1:9/nas/v1".into(), key: "sekrit".into() };
    let e = wallplan_nas::connect(Ok(cfg)).unwrap_err();
    assert!(!e.contains("127.0.0.1") && !e.contains("sekrit"), "{e}");
    assert!(wallplan_nas::connect(Err(wallplan_nas::Off::NoKey)).unwrap_err().contains("no nasd key"));
}
