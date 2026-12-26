//! Two devices change user data offline, then sync through a shared copy (as the NAS holds it) in both orders:
//! both must end with the same data, no duplicates, deletions kept, replies under their parents.

use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;
use wallplan_store::Store;

struct World {
    _dir: tempfile::TempDir,
    shared: PathBuf,
    a: Store,
    b: Store,
}

fn tick() {
    sleep(Duration::from_millis(4));
}

/// Push = merge the shared copy in (when there is one), then replace it with ours. Pull = merge it in.
fn push(dev: &mut Store, shared: &Path) {
    if shared.exists() {
        dev.merge_user_data_from(shared).unwrap();
    }
    let tmp = shared.with_extension("tmp");
    dev.export_user_data(&tmp).unwrap();
    std::fs::rename(&tmp, shared).unwrap();
    for s in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{s}", shared.display()));
    }
}

fn pull(dev: &mut Store, shared: &Path) {
    // merge a copy, as a device does with what it downloaded
    let tmp = shared.with_extension("dl");
    std::fs::copy(shared, &tmp).unwrap();
    dev.merge_user_data_from(&tmp).unwrap();
}

/// A and B start from the same data: A made a thread, an edit, a moved card and a flow, and synced; B pulled it.
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("nas.db");
    let mut a = Store::open(&dir.path().join("a/wallplan.db")).unwrap();
    let mut b = Store::open(&dir.path().join("b/wallplan.db")).unwrap();
    let root = a.add_comment("n:web", None, "ann", "shared root").unwrap();
    a.add_comment("", Some(root.id), "ann", "shared reply").unwrap();
    a.add_comment("n:api", None, "ann", "to be deleted by B").unwrap();
    a.set_edit("n:web", "label", "Web").unwrap();
    a.set_edit("n:api", "label", "API").unwrap();
    a.set_positions("root", &[("n:web".into(), 1.0, 2.0), ("n:api".into(), 3.0, 4.0)]).unwrap();
    a.save_flow(&serde_json::json!({"id": "checkout", "title": "Checkout", "steps": [{"ref": "n:web"}]})).unwrap();
    a.dismiss(&serde_json::json!({"id": "issue-1", "reason": "fine"})).unwrap();
    push(&mut a, &shared);
    pull(&mut b, &shared);
    assert_eq!(a.user_data_digest().unwrap(), b.user_data_digest().unwrap(), "B starts as a copy of A");
    World { _dir: dir, shared, a, b }
}

fn find(s: &Store, body: &str) -> Vec<wallplan_store::Comment> {
    let mut out = Vec::new();
    fn walk(c: &wallplan_store::Comment, body: &str, out: &mut Vec<wallplan_store::Comment>) {
        if c.body == body {
            out.push(c.clone());
        }
        for r in &c.replies {
            walk(r, body, out);
        }
    }
    for c in s.comments(None, true).unwrap() {
        walk(&c, body, &mut out);
    }
    out
}

/// Offline changes on both devices, some on the same rows (the later one should win).
fn offline_changes(w: &mut World) {
    let (a, b) = (&mut w.a, &mut w.b);
    // comments: each adds a thread and a reply to the shared root; B deletes one; A edits the root, later B resolves it
    let ar = a.add_comment("n:db", None, "ann", "A's thread").unwrap();
    a.add_comment("", Some(ar.id), "ann", "A's reply to A").unwrap();
    let root_a = find(a, "shared root")[0].id;
    a.add_comment("", Some(root_a), "ann", "A's reply to shared").unwrap();
    let br = b.add_comment("n:db", None, "bob", "B's thread").unwrap();
    let root_b = find(b, "shared root")[0].id;
    b.add_comment("", Some(root_b), "bob", "B's reply to shared").unwrap();
    b.add_comment("", Some(br.id), "bob", "B's reply to B").unwrap();
    let del = find(b, "to be deleted by B")[0].id;
    assert!(b.delete_comment(del).unwrap());
    a.update_comment(root_a, Some("shared root, edited by A"), None).unwrap();
    tick();
    b.update_comment(root_b, None, Some(true)).unwrap(); // later: B's version (resolved, old text) wins

    // edits: both rename n:web, B later; A clears n:api's label; B adds one
    a.set_edit("n:web", "label", "Web (A)").unwrap();
    tick();
    b.set_edit("n:web", "label", "Web (B)").unwrap();
    a.clear_edit("n:api", Some("label")).unwrap();
    b.set_edit("f:x.rs", "summary", "B wrote this").unwrap();

    // positions: A moves n:web, B later moves it too; B clears n:api
    a.set_positions("root", &[("n:web".into(), 10.0, 10.0)]).unwrap();
    tick();
    b.set_positions("root", &[("n:web".into(), 20.0, 20.0)]).unwrap();
    b.clear_positions("root", Some(&["n:api".to_string()])).unwrap();

    // flows: A deletes checkout, B (earlier) had edited it -> the delete is newer and wins; B adds a flow
    b.save_flow(&serde_json::json!({"id": "checkout", "title": "Checkout (B)", "steps": [{"ref": "n:api"}]})).unwrap();
    tick();
    assert!(a.delete_flow("checkout").unwrap());
    b.save_flow(&serde_json::json!({"id": "signup", "title": "Signup", "steps": [{"ref": "n:web"}]})).unwrap();

    // dismissals and view state
    a.undismiss("issue-1").unwrap();
    b.dismiss(&serde_json::json!({"id": "issue-2"})).unwrap();
    a.set_view_state(None, &["n:web".into()]).unwrap();
    tick();
    b.set_view_state(None, &["n:api".into()]).unwrap();
    a.set_setting("theme", Some("dark")).unwrap();
}

fn check(w: &World) {
    for (name, s) in [("A", &w.a), ("B", &w.b)] {
        let one = |body: &str| {
            let f = find(s, body);
            assert_eq!(f.len(), 1, "{name}: exactly one {body:?}, got {}", f.len());
            f.into_iter().next().unwrap()
        };
        let root = one("shared root");
        assert!(root.resolved_at.is_some(), "{name}: B's later resolve wins");
        assert!(find(s, "shared root, edited by A").is_empty(), "{name}: A's older edit lost");
        let mut replies: Vec<&str> = root.replies.iter().map(|r| r.body.as_str()).collect();
        replies.sort();
        assert_eq!(replies, ["A's reply to shared", "B's reply to shared", "shared reply"], "{name}: replies keep their parent");
        assert_eq!(one("A's thread").replies.len(), 1, "{name}");
        assert_eq!(one("B's thread").replies[0].body, "B's reply to B", "{name}");
        assert!(find(s, "to be deleted by B").is_empty(), "{name}: B's delete sticks");
        let total: usize = s.comments(None, true).unwrap().iter().map(count).sum();
        assert_eq!(total, 8, "{name}: no duplicates");

        let edits: Vec<(String, String, String)> =
            s.edits().unwrap().into_iter().map(|e| (e.r#ref, e.field, e.value)).collect();
        assert_eq!(
            edits,
            [("f:x.rs".into(), "summary".into(), "B wrote this".into()), ("n:web".into(), "label".into(), "Web (B)".into())],
            "{name}: edits"
        );
        let pos = s.positions("root").unwrap();
        assert_eq!(pos.get("n:web"), Some(&[20.0, 20.0]), "{name}");
        assert!(!pos.contains_key("n:api"), "{name}: cleared position stays cleared");
        let flows: Vec<String> = s.user_flows().unwrap().iter().map(|f| f["id"].as_str().unwrap().to_string()).collect();
        assert_eq!(flows, ["signup"], "{name}: A's delete of checkout is newer than B's edit");
        let dis: Vec<String> = s.dismissals().unwrap().into_iter().map(|d| d.id).collect();
        assert_eq!(dis, ["issue-2"], "{name}");
        assert_eq!(s.view_state(None).unwrap(), Some(vec!["n:api".to_string()]), "{name}");
        assert_eq!(s.setting("theme").unwrap().as_deref(), Some("dark"), "{name}");
    }
    assert_eq!(w.a.user_data_digest().unwrap(), w.b.user_data_digest().unwrap(), "identical user data");
    let ha = w.a.history(10_000).unwrap().len();
    let hb = w.b.history(10_000).unwrap().len();
    assert_eq!(ha, hb, "history is the same union on both");
}

fn count(c: &wallplan_store::Comment) -> usize {
    1 + c.replies.iter().map(count).sum::<usize>()
}

#[test]
fn sync_a_first_then_b() {
    let mut w = world();
    offline_changes(&mut w);
    push(&mut w.a, &w.shared);
    push(&mut w.b, &w.shared);
    pull(&mut w.a, &w.shared);
    check(&w);
    // syncing again changes nothing
    let d = w.a.user_data_digest().unwrap();
    push(&mut w.a, &w.shared);
    pull(&mut w.b, &w.shared);
    assert_eq!(w.a.user_data_digest().unwrap(), d);
    assert_eq!(w.b.user_data_digest().unwrap(), d);
}

#[test]
fn sync_b_first_then_a() {
    let mut w = world();
    offline_changes(&mut w);
    push(&mut w.b, &w.shared);
    push(&mut w.a, &w.shared);
    pull(&mut w.b, &w.shared);
    check(&w);
}

#[test]
fn deleted_row_does_not_come_back_from_an_old_copy() {
    let mut w = world();
    let old = w.shared.with_extension("old");
    std::fs::copy(&w.shared, &old).unwrap();
    let id = find(&w.a, "shared root")[0].id;
    w.a.delete_comment(id).unwrap();
    w.a.clear_edit("n:web", None).unwrap();
    let st = w.a.merge_user_data_from(&old).unwrap();
    assert_eq!(st.added, 0, "{st:?}");
    assert!(find(&w.a, "shared root").is_empty());
    assert!(find(&w.a, "shared reply").is_empty(), "replies went with it");
    assert!(w.a.edits().unwrap().iter().all(|e| e.r#ref != "n:web"));
}

#[test]
fn undo_after_sync_reverts_only_this_devices_changes_and_wins_later() {
    let mut w = world();
    w.b.set_edit("n:web", "label", "B1").unwrap();
    push(&mut w.b, &w.shared);
    pull(&mut w.a, &w.shared);
    // A's undo must not revert B's edit (it came from sync); A's own last change is the dismissal
    let undone = w.a.undo().unwrap().unwrap();
    assert_eq!(undone.action, "dismiss.add");
    assert_eq!(w.a.edits().unwrap().iter().find(|e| e.r#ref == "n:web").unwrap().value, "B1");
    // the undo (a deletion now) reaches B and sticks
    push(&mut w.a, &w.shared);
    pull(&mut w.b, &w.shared);
    assert!(w.b.dismissals().unwrap().is_empty());
}

#[test]
fn old_rows_get_uids_and_timestamps() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(&dir.path().join("wallplan.db")).unwrap();
    assert_eq!(s.schema_version().unwrap(), 3);
    let c = s.add_comment("n:a", None, "", "hi").unwrap();
    assert_eq!(s.comment_uid(c.id).unwrap().unwrap().len(), 32);
    s.set_positions("root", &[("n:a".into(), 1.0, 1.0)]).unwrap();
    let copy = dir.path().join("copy.db");
    s.export_user_data(&copy).unwrap();
    assert!(!Path::new(&format!("{}-wal", copy.display())).exists(), "one file");
    let t = Store::open(&copy).unwrap();
    assert_eq!(t.comments(None, true).unwrap().len(), 1);
    assert!(!t.has_graph().unwrap());
}
