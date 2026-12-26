//! Claude Code: `claude -p --output-format stream-json --verbose`, read-only tools, the prompt on stdin.

use std::path::Path;

use serde_json::Value;
use tokio::sync::mpsc::Sender;

use crate::process::{self, json_line, Job, Parser, Step};
use crate::progress::describe_tool;
use crate::{find, AskOptions, AskRequest, Event, Outcome};

/// Generated files of the map that the agent shouldn't read: `index.html` inlines the viewer (megabytes on
/// one line, enough to push a question past the context limit), the database and caches are binary or huge.
pub const MAP_FILES: &[&str] = &[
    "Read(wallplan/index.html)",
    "Read(wallplan/wallplan.db*)",
    "Read(wallplan/graph.ndjson)",
    "Read(wallplan/.cache/**)",
    "Read(floorplan/index.html)",
    "Read(floorplan/serve.mjs)",
    "Read(floorplan/page-safety.mjs)",
    "Read(floorplan/wallplan.db*)",
    "Read(floorplan/.cache/**)",
];

/// The arguments after the program (and its pre-args).
pub fn args(req: &AskRequest, opts: &AskOptions) -> Vec<String> {
    let mut a: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose"].map(String::from).to_vec();
    if let Some(schema) = &opts.schema {
        a.push("--json-schema".into());
        a.push(schema.to_string());
    }
    if let Some(sys) = &req.system {
        a.push("--append-system-prompt".into());
        a.push(sys.clone());
    }
    a.push("--disallowedTools".into());
    a.extend(MAP_FILES.iter().map(|s| s.to_string()));
    a.extend(opts.disallowed_reads.iter().map(|p| if p.starts_with("Read(") { p.clone() } else { format!("Read({p})") }));
    // No MCP servers: answers only read files and query the map, and the person's own servers would load
    // every tool's description into each question. The empty config is one argument: no shell involved.
    a.extend(["--strict-mcp-config", "--mcp-config", r#"{"mcpServers":{}}"#].map(String::from));
    let mut tools = vec!["Read", "Grep", "Glob"];
    if !req.read_only {
        tools.extend(["Edit", "Write"]);
    }
    let query = opts.query_cmd.as_deref().map(str::trim).filter(|q| !q.is_empty());
    if query.is_some() {
        tools.push("Bash");
    }
    a.push("--tools".into());
    a.push(tools.join(","));
    a.push("--allowedTools".into());
    if let Some(q) = query {
        a.push(format!("Bash({q}:*)"));
    }
    a.extend(tools.iter().filter(|t| **t != "Bash").map(|t| t.to_string()));
    if !req.read_only {
        a.extend(["--permission-mode", "acceptEdits"].map(String::from));
    }
    if let Some(s) = &opts.session {
        a.push("--resume".into());
        a.push(s.clone());
    }
    if let Some(m) = &req.model {
        a.push("--model".into());
        a.push(m.clone());
    }
    a
}

/// Reads `claude -p --output-format stream-json --verbose` events.
pub struct ClaudeParser {
    root: std::path::PathBuf,
    session: Option<String>,
}

impl ClaudeParser {
    pub fn new(root: &Path) -> Self {
        ClaudeParser { root: root.to_path_buf(), session: None }
    }
    /// Feed one line; events go to `out`. `Some(Ok(outcome))` / `Some(Err(message))` when the run ended.
    pub fn feed(&mut self, line: &str, out: &mut Vec<Event>) -> Option<Result<Outcome, String>> {
        let ev = json_line(line)?;
        let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        match ev.get("type").and_then(Value::as_str) {
            Some("system") if s(&ev, "subtype").as_deref() == Some("init") => {
                self.session = s(&ev, "session_id");
                out.push(Event::Status(match s(&ev, "model") {
                    Some(m) => format!("Claude Code started ({m})"),
                    None => "Claude Code started".into(),
                }));
            }
            Some("assistant") => {
                let content = ev.pointer("/message/content").and_then(Value::as_array).cloned().unwrap_or_default();
                for c in content {
                    match c.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(t) = s(&c, "text").filter(|t| !t.is_empty()) {
                                out.push(Event::Text(t));
                            }
                        }
                        Some("tool_use") => {
                            let name = s(&c, "name").unwrap_or_default();
                            let input = c.get("input").cloned().unwrap_or(Value::Null);
                            out.push(Event::Status(describe_tool(&name, &input, &self.root)));
                            out.push(Event::ToolUse { name, input: process::clip(&input.to_string(), 4000) });
                        }
                        _ => {}
                    }
                }
            }
            Some("result") => {
                let session = s(&ev, "session_id").or(self.session.take());
                if ev.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
                    let msg = s(&ev, "result")
                        .filter(|r| !r.is_empty())
                        .or_else(|| ev.get("errors").and_then(|e| e.as_array()).and_then(|a| a.first()).map(|e| e.as_str().map(str::to_string).unwrap_or_else(|| e.to_string())))
                        .or_else(|| s(&ev, "subtype"))
                        .unwrap_or_else(|| "Claude Code reported an error".into());
                    return Some(Err(msg));
                }
                let text = match ev.get("structured_output") {
                    Some(v) if v.is_object() => v.to_string(),
                    _ => s(&ev, "result").unwrap_or_default(),
                };
                return Some(Ok(Outcome { text, session }));
            }
            _ => {}
        }
        None
    }
}

impl Parser for ClaudeParser {
    fn line(&mut self, line: &str, out: &mut Vec<Event>) -> Step {
        match self.feed(line, out) {
            None => Step::Continue,
            Some(Ok(o)) => Step::Done(o),
            Some(Err(m)) => Step::Fail(m),
        }
    }
    fn exit(&mut self, code: Option<i32>, stderr: &str) -> Step {
        Step::Fail(if stderr.is_empty() { format!("Claude Code exited with code {} without an answer", code.unwrap_or(-1)) } else { stderr.to_string() })
    }
}

pub(crate) async fn run(req: AskRequest, opts: &AskOptions, tx: &Sender<Event>) -> anyhow::Result<Outcome> {
    let cli = match &opts.binary {
        Some(b) => find::Cli { program: b.clone(), pre_args: vec![] },
        None => find::claude().ok_or_else(|| anyhow::anyhow!("The Claude Code CLI was not found on this machine (looked on PATH and in ~/.local/bin)"))?,
    };
    let mut a = cli.pre_args.clone();
    a.extend(args(&req, opts));
    let mut parser = ClaudeParser::new(&req.cwd);
    let job = Job { name: "Claude Code".into(), program: cli.program, args: a, stdin: Some(req.prompt), cwd: req.cwd, env: vec![] };
    process::run(job, &mut parser, opts, tx).await
}
