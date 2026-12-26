//! What a map was built from: the code's version (git), the inputs people write (architecture.json and
//! descriptions/), and which project on the NAS it belongs to.

use sha2::{Digest, Sha256};
use std::path::Path;
use wallplan_core::discover::git;

/// The code a map is built from.
#[derive(Debug, Clone, PartialEq)]
pub struct CodeVersion {
    /// `<commit>`, `<commit>+<12 hex of the uncommitted changes>`, `multi-<16 hex>` for a folder of repos, or
    /// whatever the caller set (the demo's `demo-<hash>`).
    pub version: String,
    pub commit: Option<String>,
    pub branch: Option<String>,
    pub dirty: bool,
}

pub fn sha_hex(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p);
    }
    hex::encode(h.finalize())
}

/// The version of one git repo: HEAD, plus a hash of `git diff HEAD` and the untracked files (names and, up to
/// 1 MB each, contents) when there are uncommitted changes. None when `dir` isn't a git repo with a commit.
pub fn repo_version(dir: &Path) -> Option<CodeVersion> {
    let commit = git(dir, &["rev-parse", "HEAD"]).ok().filter(|s| s.len() >= 7)?;
    let branch = git(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).ok().filter(|b| !b.is_empty() && b != "HEAD");
    let diff = git(dir, &["diff", "HEAD", "--no-color", "--no-ext-diff", "--binary"]).unwrap_or_default();
    let untracked = git(dir, &["ls-files", "-o", "--exclude-standard"]).unwrap_or_default();
    if diff.is_empty() && untracked.is_empty() {
        return Some(CodeVersion { version: commit.clone(), commit: Some(commit), branch, dirty: false });
    }
    let mut parts: Vec<Vec<u8>> = vec![diff.into_bytes()];
    for f in untracked.lines() {
        parts.push(f.as_bytes().to_vec());
        let p = dir.join(f);
        if std::fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() <= 1 << 20) {
            parts.push(std::fs::read(&p).unwrap_or_default());
        }
    }
    let refs: Vec<&[u8]> = parts.iter().map(|p| p.as_slice()).collect();
    let h = sha_hex(&refs);
    Some(CodeVersion { version: format!("{commit}+{}", &h[..12]), commit: Some(commit), branch, dirty: true })
}

/// The version of `root`: its repo's, or for a folder holding several repos a hash of every repo's version.
/// None when there's no git repo (no map caching then).
pub fn code_version(root: &Path) -> Option<CodeVersion> {
    if root.join(".git").exists() {
        return repo_version(root);
    }
    let found = wallplan_core::discover::discover(root, false, 0);
    if found.repos.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    let mut dirty = false;
    for r in &found.repos {
        let v = repo_version(&r.abs)?;
        dirty |= v.dirty;
        parts.push(format!("{}={}", r.path, v.version));
    }
    parts.sort();
    let joined = parts.join("\n");
    let h = sha_hex(&[joined.as_bytes()]);
    Some(CodeVersion { version: format!("multi-{}", &h[..16]), commit: None, branch: None, dirty })
}

/// The inputs people (or agents) write: `architecture.json` and `descriptions/*.json`, relative to the map folder,
/// sorted.
pub fn input_files(map_dir: &Path) -> Vec<String> {
    let mut v = Vec::new();
    if map_dir.join("architecture.json").is_file() {
        v.push("architecture.json".to_string());
    }
    if let Ok(rd) = std::fs::read_dir(map_dir.join("descriptions")) {
        let mut d: Vec<String> = rd
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(".json") && !n.starts_with('.'))
            .map(|n| format!("descriptions/{n}"))
            .collect();
        d.sort();
        v.extend(d);
    }
    v
}

/// 8 hex of the inputs and the wallplan version: a map is only reused when it was built from the same ones.
pub fn inputs_hash(map_dir: &Path, wallplan_version: &str) -> String {
    let mut parts: Vec<Vec<u8>> = vec![wallplan_version.as_bytes().to_vec()];
    for f in input_files(map_dir) {
        parts.push(f.as_bytes().to_vec());
        parts.push(std::fs::read(map_dir.join(&f)).unwrap_or_default());
    }
    let refs: Vec<&[u8]> = parts.iter().map(|p| p.as_slice()).collect();
    sha_hex(&refs)[..8].to_string()
}

/// A name safe as one NAS folder: letters, digits, `.`, `_`, `-` (others become `-`), not starting with a dot.
pub fn slug(s: &str) -> String {
    let mut out: String =
        s.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '-' }).collect();
    while out.starts_with('.') {
        out.remove(0);
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() || out == "." || out == ".." {
        "project".into()
    } else {
        out.chars().take(80).collect()
    }
}

/// The project's folder on the NAS: the git remote `origin`'s repo name, else the folder's name.
pub fn project_slug(root: &Path) -> String {
    if root.join(".git").exists() {
        if let Ok(url) = git(root, &["config", "--get", "remote.origin.url"]) {
            let url = url.trim().trim_end_matches('/');
            let last = url.rsplit(['/', ':']).next().unwrap_or("");
            let name = last.strip_suffix(".git").unwrap_or(last);
            if !name.is_empty() {
                return slug(name);
            }
        }
    }
    slug(&root.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default())
}

/// This device's name (`WALLPLAN_DEVICE`, else the host name).
pub fn device_name() -> String {
    if let Ok(d) = std::env::var("WALLPLAN_DEVICE") {
        if !d.trim().is_empty() {
            return slug(d.trim());
        }
    }
    let name = std::process::Command::new("hostname")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    slug(name.split('.').next().unwrap_or("device"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn sh(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn versions_follow_commits_and_changes() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        assert_eq!(code_version(r), None, "no repo: no version");
        sh(r, &["init", "-q", "-b", "main"]);
        std::fs::write(r.join("a.rs"), "fn a() {}\n").unwrap();
        sh(r, &["add", "."]);
        sh(r, &["commit", "-qm", "one"]);
        let v1 = code_version(r).unwrap();
        assert!(!v1.dirty);
        assert_eq!(v1.version.len(), 40);
        assert_eq!(v1.branch.as_deref(), Some("main"));
        // a change to a tracked file: commit+hash; the same change gives the same version
        std::fs::write(r.join("a.rs"), "fn a() { 1; }\n").unwrap();
        let v2 = code_version(r).unwrap();
        assert!(v2.dirty && v2.version.starts_with(&format!("{}+", v1.version)), "{}", v2.version);
        assert_eq!(code_version(r).unwrap(), v2);
        // an untracked file changes it again, and so does its content
        std::fs::write(r.join("b.rs"), "x").unwrap();
        let v3 = code_version(r).unwrap();
        assert_ne!(v3.version, v2.version);
        std::fs::write(r.join("b.rs"), "y").unwrap();
        assert_ne!(code_version(r).unwrap().version, v3.version);
        // ignored files don't count
        std::fs::remove_file(r.join("b.rs")).unwrap();
        std::fs::write(r.join(".gitignore"), "wallplan/\n").unwrap();
        sh(r, &["add", "."]);
        sh(r, &["commit", "-qm", "two"]);
        let clean = code_version(r).unwrap();
        std::fs::create_dir_all(r.join("wallplan")).unwrap();
        std::fs::write(r.join("wallplan/graph.json"), "{}").unwrap();
        assert_eq!(code_version(r).unwrap(), clean);
    }

    #[test]
    fn folder_of_repos_hashes_every_repo() {
        let d = tempfile::tempdir().unwrap();
        for name in ["web", "api"] {
            let r = d.path().join(name);
            std::fs::create_dir_all(&r).unwrap();
            sh(&r, &["init", "-q"]);
            std::fs::write(r.join("x"), name).unwrap();
            sh(&r, &["add", "."]);
            sh(&r, &["commit", "-qm", "c"]);
        }
        let v = code_version(d.path()).unwrap();
        assert!(v.version.starts_with("multi-") && !v.dirty && v.commit.is_none());
        std::fs::write(d.path().join("api/x"), "changed").unwrap();
        let v2 = code_version(d.path()).unwrap();
        assert!(v2.dirty);
        assert_ne!(v2.version, v.version);
    }

    #[test]
    fn inputs_hash_tracks_architecture_and_descriptions() {
        let d = tempfile::tempdir().unwrap();
        let m = d.path();
        let h0 = inputs_hash(m, "1");
        std::fs::write(m.join("architecture.json"), "{}").unwrap();
        let h1 = inputs_hash(m, "1");
        assert_ne!(h0, h1);
        std::fs::create_dir_all(m.join("descriptions")).unwrap();
        std::fs::write(m.join("descriptions/web.json"), "{}").unwrap();
        let h2 = inputs_hash(m, "1");
        assert_ne!(h1, h2);
        assert_eq!(input_files(m), ["architecture.json", "descriptions/web.json"]);
        assert_ne!(inputs_hash(m, "2"), h2, "another wallplan version builds another map");
        assert_eq!(h2.len(), 8);
    }

    #[test]
    fn project_names() {
        assert_eq!(slug("my app!"), "my-app");
        assert_eq!(slug("../.."), "project");
        assert_eq!(slug(".hidden"), "hidden");
        let d = tempfile::tempdir().unwrap();
        let r = d.path().join("shop");
        std::fs::create_dir_all(&r).unwrap();
        assert_eq!(project_slug(&r), "shop");
        sh(&r, &["init", "-q"]);
        sh(&r, &["remote", "add", "origin", "git@github.com:someone/the-shop.git"]);
        assert_eq!(project_slug(&r), "the-shop");
    }
}
