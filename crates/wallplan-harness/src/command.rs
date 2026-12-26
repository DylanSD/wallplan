//! Any program, from a template: `mytool --prompt {prompt}`, `llm -f {prompt_file}`, `agent --cwd {cwd}`.
//! The template is split into arguments like a shell would (quotes respected) once, before anything is
//! substituted, and the program runs without a shell: a question can't inject shell syntax. With neither
//! `{prompt}` nor `{prompt_file}` in the template the prompt goes to stdin. Stdout is the answer.

use std::path::Path;

use anyhow::bail;
use tokio::sync::mpsc::Sender;

use crate::process::{self, Job, Parser, Step};
use crate::{AskOptions, AskRequest, Event, Outcome};

/// The whole prompt: instructions first, then the question.
pub fn full_prompt(req: &AskRequest) -> String {
    match &req.system {
        Some(s) => format!("{s}\n\n{}", req.prompt),
        None => req.prompt.clone(),
    }
}

/// Program and arguments for `template`; `prompt_file` is where `{prompt_file}` points.
/// Returns (program, args, prompt_goes_on_stdin).
pub fn build(template: &str, prompt: &str, prompt_file: &Path, cwd: &Path) -> anyhow::Result<(String, Vec<String>, bool)> {
    let Some(words) = shlex::split(template) else { bail!("the command template has an unclosed quote: {template}") };
    if words.is_empty() {
        bail!("the command template is empty");
    }
    let uses_prompt = words.iter().any(|w| w.contains("{prompt}") || w.contains("{prompt_file}"));
    let pf = prompt_file.to_string_lossy();
    let cw = cwd.to_string_lossy();
    // one pass per word, so text substituted in is never scanned for placeholders again
    let fill = |w: &str| {
        let mut out = String::with_capacity(w.len());
        let mut rest = w;
        while let Some(i) = rest.find('{') {
            out.push_str(&rest[..i]);
            let tail = &rest[i..];
            let (with, len) = if tail.starts_with("{prompt_file}") {
                (pf.as_ref(), "{prompt_file}".len())
            } else if tail.starts_with("{prompt}") {
                (prompt, "{prompt}".len())
            } else if tail.starts_with("{cwd}") {
                (cw.as_ref(), "{cwd}".len())
            } else {
                ("{", 1)
            };
            out.push_str(with);
            rest = &tail[len..];
        }
        out.push_str(rest);
        out
    };
    let program = fill(&words[0]);
    if program.is_empty() {
        bail!("the command template names no program");
    }
    let args = words[1..].iter().map(|w| fill(w)).collect();
    Ok((program, args, !uses_prompt))
}

/// Every stdout line is answer text.
struct StdoutParser {
    text: String,
}

impl Parser for StdoutParser {
    fn raw(&self) -> bool {
        true
    }
    fn line(&mut self, line: &str, out: &mut Vec<Event>) -> Step {
        out.push(Event::Text(format!("{line}\n")));
        self.text.push_str(line);
        self.text.push('\n');
        Step::Continue
    }
    fn exit(&mut self, code: Option<i32>, stderr: &str) -> Step {
        if code == Some(0) {
            Step::Done(Outcome { text: self.text.trim().to_string(), session: None })
        } else {
            Step::Fail(if stderr.is_empty() { format!("the command exited with code {}", code.unwrap_or(-1)) } else { stderr.to_string() })
        }
    }
}

pub(crate) async fn run(template: &str, req: AskRequest, opts: &AskOptions, tx: &Sender<Event>) -> anyhow::Result<Outcome> {
    let prompt = full_prompt(&req);
    let file = tempfile::Builder::new().prefix("wallplan-prompt-").suffix(".md").tempfile()?;
    std::fs::write(file.path(), &prompt)?;
    let (program, args, stdin) = build(template, &prompt, file.path(), &req.cwd)?;
    let _ = tx.send(Event::Status(format!("Running {program}"))).await;
    let mut parser = StdoutParser { text: String::new() };
    let job = Job { name: program.clone(), program: program.into(), args, stdin: stdin.then_some(prompt), cwd: req.cwd, env: vec![] };
    let res = process::run(job, &mut parser, opts, tx).await;
    drop(file);
    res
}
