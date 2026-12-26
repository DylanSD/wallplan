//! Finding the agent CLIs, and the environment they run in. Nothing here runs a program.

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// How to start a CLI: the program, and arguments that go before ours (a `.js` entry point run by node).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cli {
    pub program: PathBuf,
    pub pre_args: Vec<String>,
}

fn home() -> Option<PathBuf> {
    env::var_os("HOME").or_else(|| env::var_os("USERPROFILE")).map(PathBuf::from)
}

fn is_file(p: &Path) -> bool {
    p.is_file()
}

/// Every match for `cmd` on PATH, in order.
pub fn which(cmd: &str) -> Vec<PathBuf> {
    let Some(path) = env::var_os("PATH") else { return vec![] };
    which_in(cmd, &path)
}

pub(crate) fn which_in(cmd: &str, path: &OsString) -> Vec<PathBuf> {
    let exts: Vec<String> = if cfg!(windows) {
        env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".into())
            .split(';')
            .map(|e| e.to_ascii_lowercase())
            .chain(std::iter::once(String::new()))
            .collect()
    } else {
        vec![String::new()]
    };
    let mut out = Vec::new();
    for dir in env::split_paths(path) {
        for ext in &exts {
            let p = dir.join(format!("{cmd}{ext}"));
            if is_file(&p) && executable(&p) && !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

#[cfg(unix)]
fn executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata().map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}
#[cfg(not(unix))]
fn executable(_: &Path) -> bool {
    true
}

/// The first usable candidate. A `.js`/`.mjs` entry point runs with `node`; a Windows npm shim (`.cmd`)
/// is replaced by its JS entry point or the real `.exe`, since spawning `.cmd` files needs a shell.
pub fn resolve(candidates: &[PathBuf], npm_entry: &[&str]) -> Option<Cli> {
    for c in candidates {
        if !is_file(c) {
            continue;
        }
        let ext = c.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if ext == "js" || ext == "mjs" {
            let node = which("node").into_iter().next()?;
            return Some(Cli { program: node, pre_args: vec![c.to_string_lossy().into()] });
        }
        if matches!(ext.as_str(), "cmd" | "bat" | "ps1") {
            let dir = c.parent().unwrap_or(Path::new("."));
            let mut js = dir.join("node_modules");
            for p in npm_entry {
                js.push(p);
            }
            if is_file(&js) {
                if let Some(node) = which("node").into_iter().next() {
                    return Some(Cli { program: node, pre_args: vec![js.to_string_lossy().into()] });
                }
            }
            let exe = c.with_extension("exe");
            if is_file(&exe) {
                return Some(Cli { program: exe, pre_args: vec![] });
            }
            continue;
        }
        return Some(Cli { program: c.clone(), pre_args: vec![] });
    }
    None
}

/// `WALLPLAN_<NAME>` (or Floorplan's `FLOORPLAN_<NAME>`) names the CLI to use.
fn given(name: &str) -> Option<Vec<PathBuf>> {
    let up = name.to_ascii_uppercase();
    env::var_os(format!("WALLPLAN_{up}"))
        .or_else(|| env::var_os(format!("FLOORPLAN_{up}")))
        .filter(|v| !v.is_empty())
        .map(|v| vec![PathBuf::from(v)])
}

/// The Claude Code CLI: PATH, then `~/.local/bin/claude` (the native installer's place).
pub fn claude() -> Option<Cli> {
    let cands = given("claude").unwrap_or_else(|| {
        let mut c = which("claude");
        if let Some(h) = home() {
            c.push(h.join(".local").join("bin").join(if cfg!(windows) { "claude.exe" } else { "claude" }));
        }
        if cfg!(windows) {
            if let Some(a) = env::var_os("APPDATA") {
                c.push(PathBuf::from(a).join("npm").join("claude.cmd"));
            }
        }
        c
    });
    resolve(&cands, &["@anthropic-ai", "claude-code", "cli.js"])
}

/// Codex: PATH, then the CLI bundled with the Codex desktop app.
pub fn codex() -> Option<Cli> {
    let cands = given("codex").unwrap_or_else(|| {
        let mut c = which("codex");
        c.extend(codex_app());
        c
    });
    resolve(&cands, &["@openai", "codex", "bin", "codex.js"])
}

/// The Codex desktop app keeps its CLI in its bundle (macOS) or a versioned folder (Windows), newest first.
pub fn codex_app() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        return vec![PathBuf::from("/Applications/Codex.app/Contents/Resources/codex")];
    }
    if !cfg!(windows) {
        return vec![];
    }
    let Some(base) = env::var_os("LOCALAPPDATA").map(|b| PathBuf::from(b).join("OpenAI").join("Codex").join("bin")) else {
        return vec![];
    };
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(base)
        .into_iter()
        .flatten()
        .flatten()
        .map(|d| d.path().join("codex.exe"))
        .filter(|p| is_file(p))
        .map(|p| (p.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), p))
        .collect();
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    found.into_iter().map(|(_, p)| p).collect()
}

/// pi (`@mariozechner/pi-coding-agent`): PATH, then Homebrew's and npm's usual bin folders.
pub fn pi() -> Option<Cli> {
    let cands = given("pi").unwrap_or_else(|| {
        let mut c = which("pi");
        c.push(PathBuf::from("/opt/homebrew/bin/pi"));
        c.push(PathBuf::from("/usr/local/bin/pi"));
        if let Some(h) = home() {
            c.push(h.join(".local").join("bin").join("pi"));
            c.push(h.join(".npm-global").join("bin").join("pi"));
        }
        if cfg!(windows) {
            if let Some(a) = env::var_os("APPDATA") {
                c.push(PathBuf::from(a).join("npm").join("pi.cmd"));
            }
        }
        c
    });
    resolve(&cands, &["@mariozechner", "pi-coding-agent", "dist", "cli.js"])
}

/// Variables to drop from the agent's environment: started from inside a Claude Code or Codex session,
/// the CLI must not think it's nested in it.
pub fn nested_session_var(k: &str) -> bool {
    if k == "CLAUDECODE" {
        return true;
    }
    let claude_rest = k.strip_prefix("CLAUDE_CODE_").or_else(|| k.strip_prefix("CLAUDECODE_"));
    if let Some(rest) = claude_rest {
        return ["SESSION", "ENTRYPOINT", "CHILD", "MESSAGING", "HOST", "SDK"].iter().any(|p| rest.starts_with(p));
    }
    if let Some(rest) = k.strip_prefix("CODEX_") {
        return rest == "CI" || ["THREAD_ID", "SESSION_ID", "TOOL_CALL_ID", "SANDBOX"].iter().any(|p| rest.starts_with(p));
    }
    false
}

/// The names in this process's environment that [`nested_session_var`] drops.
pub fn env_to_remove() -> Vec<String> {
    env::vars_os().filter_map(|(k, _)| k.into_string().ok()).filter(|k| nested_session_var(k)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_vars() {
        for k in ["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_SSE_PORT_NOT", "CLAUDE_CODE_SESSION_ID", "CODEX_THREAD_ID", "CODEX_CI", "CODEX_SANDBOX_NETWORK_DISABLED"] {
            let want = k != "CLAUDE_CODE_SSE_PORT_NOT";
            assert_eq!(nested_session_var(k), want, "{k}");
        }
        assert!(!nested_session_var("CODEX_CIX"));
        assert!(!nested_session_var("CLAUDE_CONFIG_DIR"));
        assert!(!nested_session_var("PATH"));
    }
    #[test]
    fn which_and_resolve() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("fakecli");
        std::fs::write(&p, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = env::join_paths([dir.path()]).unwrap();
        assert_eq!(which_in("fakecli", &path), vec![p.clone()]);
        assert!(which_in("nope", &path).is_empty());
        let cli = resolve(&[dir.path().join("missing"), p.clone()], &[]).unwrap();
        assert_eq!(cli, Cli { program: p, pre_args: vec![] });
    }
}
