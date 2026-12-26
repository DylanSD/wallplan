//! pi (`@mariozechner/pi-coding-agent`): `pi -p --mode json --no-session`, only its read-only tools, the
//! prompt on stdin (so a question starting with `-` or `@` is never taken for an option or a file include).
//!
//! pi's built-in tools: `read`, `bash`, `edit`, `write`, and the read-only `grep`, `find`, `ls` (off by
//! default). wallplan allows `read,grep,find,ls` and never `bash`. Extensions, skills, prompt templates and
//! themes are not loaded (an extension runs code and can add tools), and startup network checks are off.

use std::path::Path;

use serde_json::Value;
use tokio::sync::mpsc::Sender;

use crate::process::{self, json_line, Job, Parser, Step};
use crate::progress::describe_tool;
use crate::{find, AskOptions, AskRequest, Event, Outcome};

pub const READ_TOOLS: &str = "read,grep,find,ls";

pub fn args(req: &AskRequest) -> Vec<String> {
    let mut a: Vec<String> = [
        "-p",
        "--mode",
        "json",
        "--no-session",
        "--no-extensions",
        "--no-skills",
        "--no-prompt-templates",
        "--no-themes",
        "--offline",
        "--tools",
    ]
    .map(String::from)
    .to_vec();
    a.push(if req.read_only { READ_TOOLS.into() } else { format!("{READ_TOOLS},edit,write") });
    if let Some(s) = &req.system {
        a.push("--append-system-prompt".into());
        a.push(s.clone());
    }
    if let Some(m) = &req.model {
        a.push("--model".into());
        a.push(m.clone());
    }
    a
}

/// Reads `pi --mode json` events (AgentSessionEvent, one per line).
pub struct PiParser {
    root: std::path::PathBuf,
    /// The last assistant message's text and how it stopped.
    last_text: String,
    last_error: Option<String>,
    streamed: bool,
}

fn text_of(msg: &Value) -> String {
    msg.get("content")
        .and_then(Value::as_array)
        .map(|c| c.iter().filter(|b| b.get("type").and_then(Value::as_str) == Some("text")).filter_map(|b| b.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join(""))
        .unwrap_or_default()
}

impl PiParser {
    pub fn new(root: &Path) -> Self {
        PiParser { root: root.to_path_buf(), last_text: String::new(), last_error: None, streamed: false }
    }

    fn assistant_done(&mut self, msg: &Value, out: &mut Vec<Event>) {
        if msg.get("role").and_then(Value::as_str) != Some("assistant") {
            return;
        }
        let stop = msg.get("stopReason").and_then(Value::as_str).unwrap_or("");
        self.last_error = match stop {
            "error" | "aborted" => Some(msg.get("errorMessage").and_then(Value::as_str).unwrap_or(if stop == "aborted" { "pi stopped (aborted)" } else { "pi reported an error" }).to_string()),
            _ => None,
        };
        let t = text_of(msg);
        if !t.is_empty() {
            if !self.streamed {
                out.push(Event::Text(t.clone()));
            }
            self.last_text = t;
        }
        self.streamed = false;
    }

    pub fn feed(&mut self, line: &str, out: &mut Vec<Event>) -> Option<Result<Outcome, String>> {
        let ev = json_line(line)?;
        match ev.get("type").and_then(Value::as_str) {
            Some("agent_start") => out.push(Event::Status("pi started".into())),
            Some("message_update") => {
                let d = ev.get("assistantMessageEvent").cloned().unwrap_or(Value::Null);
                if d.get("type").and_then(Value::as_str) == Some("text_delta") {
                    if let Some(t) = d.get("delta").and_then(Value::as_str).filter(|t| !t.is_empty()) {
                        self.streamed = true;
                        out.push(Event::Text(t.to_string()));
                    }
                }
            }
            Some("message_end") => {
                if let Some(m) = ev.get("message") {
                    self.assistant_done(m, out);
                }
            }
            Some("tool_execution_start") => {
                let name = ev.get("toolName").and_then(Value::as_str).unwrap_or("").to_string();
                let input = ev.get("args").cloned().unwrap_or(Value::Null);
                out.push(Event::Status(describe_tool(&name, &input, &self.root)));
                out.push(Event::ToolUse { name, input: process::clip(&input.to_string(), 4000) });
            }
            Some("auto_retry_start") => {
                let n = ev.get("attempt").and_then(Value::as_u64).unwrap_or(0);
                out.push(Event::Status(format!("Retrying (attempt {n})")));
            }
            Some("compaction_start") => out.push(Event::Status("Compacting the conversation".into())),
            Some("agent_end") => {
                // the final word: the last assistant message in the run
                if let Some(m) = ev.get("messages").and_then(Value::as_array).and_then(|ms| ms.iter().rev().find(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))) {
                    let mut sink = Vec::new();
                    self.streamed = true; // already reported
                    self.assistant_done(m, &mut sink);
                }
                return Some(match self.last_error.take() {
                    Some(e) => Err(e),
                    None => Ok(Outcome { text: std::mem::take(&mut self.last_text), session: None }),
                });
            }
            _ => {}
        }
        None
    }
}

impl Parser for PiParser {
    fn line(&mut self, line: &str, out: &mut Vec<Event>) -> Step {
        match self.feed(line, out) {
            None => Step::Continue,
            Some(Ok(o)) => Step::Done(o),
            Some(Err(m)) => Step::Fail(m),
        }
    }
    fn exit(&mut self, code: Option<i32>, stderr: &str) -> Step {
        if let Some(e) = self.last_error.take() {
            return Step::Fail(e);
        }
        if code == Some(0) && !self.last_text.is_empty() {
            return Step::Done(Outcome { text: std::mem::take(&mut self.last_text), session: None });
        }
        Step::Fail(if stderr.is_empty() { format!("pi exited with code {} without an answer", code.unwrap_or(-1)) } else { stderr.to_string() })
    }
}

pub(crate) async fn run(req: AskRequest, opts: &AskOptions, tx: &Sender<Event>) -> anyhow::Result<Outcome> {
    let cli = match &opts.binary {
        Some(b) => find::Cli { program: b.clone(), pre_args: vec![] },
        None => find::pi().ok_or_else(|| anyhow::anyhow!("pi was not found on this machine (looked on PATH)"))?,
    };
    let mut a = cli.pre_args.clone();
    a.extend(args(&req));
    let mut parser = PiParser::new(&req.cwd);
    let job = Job { name: "pi".into(), program: cli.program, args: a, stdin: Some(req.prompt), cwd: req.cwd, env: vec![("PI_OFFLINE".into(), "1".into())] };
    process::run(job, &mut parser, opts, tx).await
}
