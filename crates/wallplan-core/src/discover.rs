//! Find every git repo under a codebase root, list their files with git, and collect loose files outside any
//! repo. Repos are not descended into (git lists them). Linked worktrees of a repo already in the codebase are
//! skipped as duplicates.

use crate::model::{Repo, Skipped};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const HARD_IGNORE_DIRS: &[&str] = &[
    "node_modules", ".git", ".pnpm-store", ".yarn", "__pycache__", ".venv", "venv", "site-packages", ".tox",
    ".mypy_cache", ".pytest_cache", ".ruff_cache", ".next", ".nuxt", ".svelte-kit", ".turbo", ".parcel-cache",
    ".gradle", ".idea",
];
pub const WALK_EXTRA_IGNORE: &[&str] =
    &["dist", "build", "out", "target", "coverage", ".cache", "vendor", "bin", "obj", "env", ".vscode", ".claude"];

/// The map's own folder. `floorplan/` is read too, so existing Floorplan maps carry over.
pub const MAP_DIR: &str = "wallplan";
pub const LEGACY_MAP_DIRS: &[&str] = &["floorplan", "show-code"];

pub fn is_map_dir(d: &Path) -> bool {
    ["architecture.json", "plan.json", "graph.json", ".cache", "wallplan.db"].iter().any(|f| d.join(f).exists())
}

/// The map folder for a root: `wallplan/`, or an existing `floorplan/` map when there is one and no wallplan map.
pub fn map_dir(root: &Path) -> PathBuf {
    let own = root.join(MAP_DIR);
    if own.exists() {
        return own;
    }
    for legacy in LEGACY_MAP_DIRS {
        let d = root.join(legacy);
        if is_map_dir(&d) {
            return d;
        }
    }
    own
}

pub fn walk_ignored(name: &str) -> bool {
    HARD_IGNORE_DIRS.contains(&name) || WALK_EXTRA_IGNORE.contains(&name)
}

pub fn path_hard_ignored(p: &str) -> bool {
    p.split('/').any(|seg| HARD_IGNORE_DIRS.contains(&seg))
}

#[derive(Debug, Clone)]
pub struct FoundRepo {
    pub abs: PathBuf,
    pub path: String,
    pub worktree_of: Option<PathBuf>,
}

#[derive(Debug, Default)]
pub struct Found {
    pub repos: Vec<FoundRepo>,
    pub loose: Vec<String>,
    pub skipped: Vec<Skipped>,
}

pub fn to_posix(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

pub fn rel(root: &Path, p: &Path) -> String {
    match p.strip_prefix(root) {
        Ok(r) if r.as_os_str().is_empty() => ".".into(),
        Ok(r) => to_posix(r),
        Err(_) => to_posix(p),
    }
}

fn worktree_main(dir: &Path) -> Option<PathBuf> {
    let dotgit = dir.join(".git");
    if !fs::metadata(&dotgit).ok()?.is_file() {
        return None;
    }
    let text = fs::read_to_string(&dotgit).ok()?;
    let gitdir = text.lines().find_map(|l| l.trim().strip_prefix("gitdir:"))?.trim();
    let gitdir = dir.join(gitdir);
    let s = to_posix(&gitdir);
    let idx = s.rfind("/.git/worktrees/")?;
    Some(PathBuf::from(&s[..idx]))
}

pub fn discover(root: &Path, include_worktrees: bool, max_loose: usize) -> Found {
    let mut found = Found::default();
    walk(root, root, 0, max_loose, &mut found);
    // drop worktree duplicates
    let norm = |p: &Path| to_posix(&p.canonicalize().unwrap_or_else(|_| p.to_path_buf())).to_lowercase();
    let primary: std::collections::HashSet<String> =
        found.repos.iter().filter(|r| r.worktree_of.is_none()).map(|r| norm(&r.abs)).collect();
    let mut seen_mains = std::collections::HashSet::new();
    let mut kept = vec![];
    for r in std::mem::take(&mut found.repos) {
        if let (Some(main), false, false) = (&r.worktree_of, include_worktrees, r.abs == root) {
            let m = norm(main);
            if primary.contains(&m) {
                found.skipped.push(Skipped { path: r.path.clone(), reason: format!("worktree of {}", rel(root, main)) });
                continue;
            }
            if !seen_mains.insert(m) {
                found.skipped.push(Skipped { path: r.path.clone(), reason: format!("another worktree of {}", to_posix(main)) });
                continue;
            }
        }
        kept.push(r);
    }
    found.repos = kept;
    found
}

fn walk(root: &Path, dir: &Path, depth: usize, max_loose: usize, found: &mut Found) {
    if dir.join(".git").exists() {
        found.repos.push(FoundRepo { abs: dir.to_path_buf(), path: rel(root, dir), worktree_of: worktree_main(dir) });
        return;
    }
    if depth > 8 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    let file_count = entries.iter().filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false)).count();
    if file_count > 500 {
        found.skipped.push(Skipped { path: rel(root, dir), reason: "over 500 files outside git (data dump?)".into() });
        return;
    }
    for e in entries {
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        let abs = e.path();
        if ft.is_dir() {
            if walk_ignored(&name) || (name.starts_with('.') && name != ".github") || LEGACY_MAP_DIRS.contains(&name.as_str()) && is_map_dir(&abs) || name == MAP_DIR && is_map_dir(&abs) {
                if ![".git", "node_modules", "__pycache__"].contains(&name.as_str()) && !is_map_dir(&abs) {
                    found.skipped.push(Skipped { path: rel(root, &abs), reason: "ignored directory".into() });
                }
                continue;
            }
            walk(root, &abs, depth + 1, max_loose, found);
        } else if ft.is_file() && found.loose.len() < max_loose {
            found.loose.push(rel(root, &abs));
        }
    }
}

/// Run git in `dir`; `Err` carries git's own message.
pub fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git").args(args).current_dir(dir).output().map_err(|e| format!("git could not run: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_string())
}

/// Tracked files plus untracked files git does not ignore.
pub fn list_git_files(dir: &Path) -> Result<Vec<String>, String> {
    let out = Command::new("git")
        .args(["ls-files", "-co", "--exclude-standard", "-z"])
        .current_dir(dir)
        .output()
        .map_err(|e| format!("git could not run: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let mut seen = std::collections::HashSet::new();
    Ok(String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('\\', "/"))
        .filter(|s| seen.insert(s.clone()))
        .collect())
}

pub fn git_info(dir: &Path, path: &str, name: &str) -> Repo {
    let remote = git(dir, &["config", "--get", "remote.origin.url"]).ok().filter(|s| !s.is_empty()).map(|r| {
        // strip credentials: https://user:token@host/... -> https://host/...
        match (r.find("//"), r.find('@')) {
            (Some(s), Some(a)) if a > s && !r[s + 2..a].contains('/') => format!("{}{}", &r[..s + 2], &r[a + 1..]),
            _ => r,
        }
    });
    Repo {
        path: path.into(),
        name: name.into(),
        head: git(dir, &["rev-parse", "HEAD"]).ok(),
        branch: git(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).ok(),
        remote,
        files: 0,
        listed: true,
        worktree_of: None,
    }
}

/// Make the map folder ignore itself, so nothing the map writes is committed.
pub fn keep_out_of_git(dir: &Path) {
    let gi = dir.join(".gitignore");
    if !gi.exists() {
        let _ = fs::create_dir_all(dir);
        let _ = fs::write(gi, "# wallplan: everything in this folder is generated or personal; keep it out of git\n*\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strips_credentials() {
        let d = std::env::temp_dir();
        let _ = git_info(&d, ".", "x");
    }
    #[test]
    fn rel_paths() {
        assert_eq!(rel(Path::new("/a"), Path::new("/a")), ".");
        assert_eq!(rel(Path::new("/a"), Path::new("/a/b/c")), "b/c");
    }
}
