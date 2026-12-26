//! What an agent is doing, in words: map lookups by name, then searches, file reads and listings.
//! Ported from Floorplan's serve.mjs (`describeCommand`, `describeTool`).

use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("valid regex"))
}

/// `p` relative to `root` when it's inside it, with forward slashes.
pub fn rel(p: &str, root: &Path) -> String {
    let p = p.replace('\\', "/");
    let r = root.to_string_lossy().replace('\\', "/");
    let r = r.trim_end_matches('/');
    p.strip_prefix(&format!("{r}/")).map(str::to_string).unwrap_or(p)
}

/// A shell command, in words.
pub fn describe_command(command: &str, root: &Path) -> String {
    static WRAPPED: OnceLock<Regex> = OnceLock::new();
    static SPLIT: OnceLock<Regex> = OnceLock::new();
    static QUERY: OnceLock<Regex> = OnceLock::new();
    static FLAGS: OnceLock<Regex> = OnceLock::new();
    static SEARCH: OnceLock<Regex> = OnceLock::new();
    static FILES: OnceLock<Regex> = OnceLock::new();
    static LIST: OnceLock<Regex> = OnceLock::new();
    static READ: OnceLock<Regex> = OnceLock::new();
    static QUOTED: OnceLock<Regex> = OnceLock::new();
    static FILE: OnceLock<Regex> = OnceLock::new();

    let mut c = command.to_string();
    // Codex wraps each command in a shell: bash -lc '…' or powershell.exe -Command "…"
    if let Some(m) = re(&WRAPPED, r#"(?is)\s-(?:l?c|Command)\s+(["'])(.*)(["'])\s*$"#).captures(&c) {
        if m[1] == m[3] {
            c = m[2].replace("\\\"", "\"").replace("\\'", "'");
        }
    }
    let cmds: Vec<&str> = re(&SPLIT, r"\s*(?:&&|;|\|\|?)\s*").split(&c).filter(|s| !s.is_empty()).collect();
    // agents often chain several lookups in one command; describe each one
    let q = re(&QUERY, r"(?:wallplan(?:\.exe)?\s+query|query\.mjs)\s+(?:\S+\s+)??(overview|find|show|path)\b\s*(.*)$");
    let parts: Vec<String> = cmds
        .iter()
        .filter_map(|x| q.captures(x))
        .map(|m| {
            let rest = re(&FLAGS, r"--\w+\s+\S+").replace_all(&m[2], "").replace(['"', '\''], "");
            let a = rest.trim();
            match &m[1] {
                "overview" => "Reading the map overview".to_string(),
                "find" if a.is_empty() => "Searching the map".to_string(),
                "find" => format!("Searching the map for \"{a}\""),
                "show" => format!("Looking at {}", a.split_whitespace().collect::<Vec<_>>().join(", ")),
                "path" => format!("Tracing a path {}", a.split_whitespace().collect::<Vec<_>>().join(" → ")),
                _ => "Querying the map".to_string(),
            }
        })
        .collect();
    if !parts.is_empty() {
        let mut s = parts.iter().take(2).cloned().collect::<Vec<_>>().join(" · ");
        if parts.len() > 2 {
            s.push_str(&format!(" (+{} more)", parts.len() - 2));
        }
        return s;
    }
    let first = cmds.first().copied().unwrap_or("");
    if re(&SEARCH, r"(?i)^(rg|grep|git grep|Select-String|findstr)\b").is_match(first) && !re(&FILES, r"\s--files\b").is_match(first) {
        let pat = re(&QUOTED, r#"\s(["'])(.+?)["']"#).captures(first).map(|m| m[2].to_string()).or_else(|| {
            first.split_whitespace().skip(1).find(|w| !w.starts_with('-')).map(str::to_string)
        });
        return match pat {
            Some(p) => format!("Searching code for \"{p}\""),
            None => "Searching code".into(),
        };
    }
    if re(&LIST, r"(?i)^(rg\s.*--files|ls|dir|Get-ChildItem|gci|find|tree)\b").is_match(first) {
        return "Listing files".into();
    }
    if re(&READ, r"(?i)^(cat|type|Get-Content|gc|sed|head|tail|nl|more|less)\b").is_match(first) {
        let file = re(&FILE, r"[\w@.\\/-]+\.\w{1,6}\b").find_iter(first).last().map(|m| m.as_str().to_string());
        return match file {
            Some(f) => format!("Reading {}", rel(&f, root)),
            None => "Reading a file".into(),
        };
    }
    "Running a command".into()
}

/// A tool call (Claude Code's or pi's tool names), in words.
pub fn describe_tool(name: &str, input: &serde_json::Value, root: &Path) -> String {
    let s = |k: &str| input.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    match name {
        "Bash" | "bash" => describe_command(&s("command"), root),
        "Read" | "read" => {
            let p = if input.get("file_path").is_some() { s("file_path") } else { s("path") };
            if p.contains("/tool-results/") || p.contains("\\tool-results\\") {
                "Reading the rest of a long file".into()
            } else {
                format!("Reading {}", rel(&p, root))
            }
        }
        "Grep" | "grep" => format!("Searching code for \"{}\"", s("pattern")),
        "Glob" | "find" => format!("Listing {}", s("pattern")),
        "ls" => {
            let p = s("path");
            if p.is_empty() { "Listing files".into() } else { format!("Listing {}", rel(&p, root)) }
        }
        "StructuredOutput" => "Writing the answer".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn commands() {
        let root = Path::new("/repo");
        assert_eq!(describe_command("wallplan query find \"login flow\" --kind file", root), "Searching the map for \"login flow\"");
        assert_eq!(describe_command("wallplan query /repo overview", root), "Reading the map overview");
        assert_eq!(
            describe_command("node floorplan/query.mjs show n:api && node floorplan/query.mjs path n:web n:api && wallplan query overview", root),
            "Looking at n:api · Tracing a path n:web → n:api (+1 more)"
        );
        assert_eq!(describe_command("/bin/zsh -lc 'rg -n \"useAuth\" src'", root), "Searching code for \"useAuth\"");
        assert_eq!(describe_command("rg --files src", root), "Listing files");
        assert_eq!(describe_command("sed -n 1,80p /repo/src/app.ts", root), "Reading src/app.ts");
        assert_eq!(describe_command("make build", root), "Running a command");
    }
    #[test]
    fn tools() {
        let root = Path::new("/repo");
        assert_eq!(describe_tool("Read", &json!({"file_path": "/repo/src/a.rs"}), root), "Reading src/a.rs");
        assert_eq!(describe_tool("read", &json!({"path": "src/a.rs"}), root), "Reading src/a.rs");
        assert_eq!(describe_tool("Grep", &json!({"pattern": "fn main"}), root), "Searching code for \"fn main\"");
        assert_eq!(describe_tool("Bash", &json!({"command": "wallplan query find auth"}), root), "Searching the map for \"auth\"");
    }
}
