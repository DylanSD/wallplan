//! Codex: `codex exec --json` in its read-only sandbox, ephemeral (nothing lands in the person's Codex
//! history), the prompt on stdin, the answer schema from a file.

use std::path::Path;

use serde_json::Value;
use tokio::sync::mpsc::Sender;

use crate::map_prompt::strict;
use crate::process::{self, json_line, Job, Parser, Step};
use crate::progress::describe_command;
use crate::{find, AskOptions, AskRequest, Event, Outcome};

/// The arguments after the program; `schema_file` holds the (strict) answer schema when there is one.
pub fn args(req: &AskRequest, opts: &AskOptions, schema_file: Option<&Path>) -> Vec<String> {
    let mut a: Vec<String> = ["exec", "--json", "--sandbox", if req.read_only { "read-only" } else { "workspace-write" }, "--skip-git-repo-check", "--ephemeral"]
        .map(String::from)
        .to_vec();
    if let (Some(f), true) = (schema_file, opts.schema.is_some()) {
        a.push("--output-schema".into());
        a.push(f.to_string_lossy().into());
    }
    a.push("-C".into());
    a.push(req.cwd.to_string_lossy().into());
    if let Some(m) = &req.model {
        a.push("--model".into());
        a.push(m.clone());
    }
    a.push("-".into());
    a
}

/// Codex has no separate system prompt in `exec`: the instructions go first in the input.
pub fn input(req: &AskRequest) -> String {
    match &req.system {
        Some(s) => format!("{s}\n\n{}", req.prompt),
        None => req.prompt.clone(),
    }
}

/// Reads `codex exec --json` events.
pub struct CodexParser {
    root: std::path::PathBuf,
    last: String,
    error: String,
}

impl CodexParser {
    pub fn new(root: &Path) -> Self {
        CodexParser { root: root.to_path_buf(), last: String::new(), error: String::new() }
    }
    pub fn feed(&mut self, line: &str, out: &mut Vec<Event>) -> Option<Result<Outcome, String>> {
        let ev = json_line(line)?;
        let item_type = ev.pointer("/item/type").and_then(Value::as_str);
        match ev.get("type").and_then(Value::as_str) {
            Some("thread.started") => out.push(Event::Status("Codex started".into())),
            Some("item.started") if item_type == Some("command_execution") => {
                let cmd = ev.pointer("/item/command").and_then(Value::as_str).unwrap_or("").to_string();
                out.push(Event::Status(describe_command(&cmd, &self.root)));
                out.push(Event::ToolUse { name: "shell".into(), input: process::clip(&cmd, 4000) });
            }
            Some("item.completed") if item_type == Some("agent_message") => {
                self.last = ev.pointer("/item/text").and_then(Value::as_str).unwrap_or("").to_string();
                if !self.last.is_empty() {
                    out.push(Event::Text(self.last.clone()));
                }
            }
            Some("error") => {
                if let Some(m) = ev.get("message").and_then(Value::as_str) {
                    self.error = m.to_string();
                }
            }
            Some("turn.failed") => {
                let m = ev.pointer("/error/message").and_then(Value::as_str).map(str::to_string);
                return Some(Err(m.or_else(|| (!self.error.is_empty()).then(|| self.error.clone())).unwrap_or_else(|| "Codex reported an error".into())));
            }
            Some("turn.completed") => return Some(Ok(Outcome { text: std::mem::take(&mut self.last), session: None })),
            _ => {}
        }
        None
    }
}

impl Parser for CodexParser {
    fn line(&mut self, line: &str, out: &mut Vec<Event>) -> Step {
        match self.feed(line, out) {
            None => Step::Continue,
            Some(Ok(o)) => Step::Done(o),
            Some(Err(m)) => Step::Fail(m),
        }
    }
    fn exit(&mut self, code: Option<i32>, stderr: &str) -> Step {
        Step::Fail(if !self.error.is_empty() {
            self.error.clone()
        } else if !stderr.is_empty() {
            stderr.to_string()
        } else {
            format!("Codex exited with code {} without an answer", code.unwrap_or(-1))
        })
    }
}

pub(crate) async fn run(req: AskRequest, opts: &AskOptions, tx: &Sender<Event>) -> anyhow::Result<Outcome> {
    let cli = match &opts.binary {
        Some(b) => find::Cli { program: b.clone(), pre_args: vec![] },
        None => find::codex().ok_or_else(|| anyhow::anyhow!("Codex was not found on this machine (looked on PATH and for the Codex app)"))?,
    };
    // Codex reads its schema from a file; it lives as long as the run
    let schema_file = match &opts.schema {
        Some(s) => {
            let f = tempfile::Builder::new().prefix("wallplan-schema-").suffix(".json").tempfile()?;
            std::fs::write(f.path(), serde_json::to_vec(&strict(s))?)?;
            Some(f)
        }
        None => None,
    };
    let mut a = cli.pre_args.clone();
    a.extend(args(&req, opts, schema_file.as_ref().map(|f| f.path())));
    let mut parser = CodexParser::new(&req.cwd);
    let job = Job { name: "Codex".into(), program: cli.program, args: a, stdin: Some(input(&req)), cwd: req.cwd, env: vec![] };
    let res = process::run(job, &mut parser, opts, tx).await;
    drop(schema_file);
    res
}
