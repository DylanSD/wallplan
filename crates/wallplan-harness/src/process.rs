//! Running an agent's process: stdin in, stdout read line by line into a parser, stderr kept for errors.
//! The child is killed when the run is dropped, times out, outgrows its output cap, or nobody listens anymore.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, Context};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::Sender;

use crate::{find, AskOptions, Event, Outcome};

/// What the parser makes of a line.
pub(crate) enum Step {
    Continue,
    Done(Outcome),
    Fail(String),
}

pub(crate) trait Parser: Send {
    /// One line of stdout (trimmed, never empty).
    fn line(&mut self, line: &str, out: &mut Vec<Event>) -> Step;
    /// stdout ended without Done or Fail. `code` is the exit code when it exited.
    fn exit(&mut self, code: Option<i32>, stderr: &str) -> Step;
    /// Lines as they are (only the line ending removed), blank ones included.
    fn raw(&self) -> bool {
        false
    }
}

pub(crate) struct Job {
    /// For messages: "Claude Code", "codex", …
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub stdin: Option<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

const STDERR_KEEP: usize = 4000;

pub(crate) async fn run(job: Job, parser: &mut dyn Parser, opts: &AskOptions, tx: &Sender<Event>) -> anyhow::Result<Outcome> {
    let mut cmd = tokio::process::Command::new(&job.program);
    cmd.args(&job.args)
        .current_dir(&job.cwd)
        .stdin(if job.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for k in find::env_to_remove() {
        cmd.env_remove(k);
    }
    for (k, v) in &job.env {
        cmd.env(k, v);
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    tracing::debug!(program = %job.program.display(), args = job.args.len(), "spawn agent");
    let mut child = cmd.spawn().with_context(|| format!("couldn't start {} ({})", job.name, job.program.display()))?;

    if let (Some(input), Some(mut si)) = (job.stdin, child.stdin.take()) {
        tokio::spawn(async move {
            let _ = si.write_all(input.as_bytes()).await;
            let _ = si.shutdown().await;
        });
    }
    let stderr = child.stderr.take().map(|mut se| {
        tokio::spawn(async move {
            let mut keep: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 4096];
            while let Ok(n) = se.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                keep.extend_from_slice(&chunk[..n]);
                if keep.len() > STDERR_KEEP * 2 {
                    keep.drain(..keep.len() - STDERR_KEEP);
                }
            }
            let start = keep.len().saturating_sub(STDERR_KEEP);
            String::from_utf8_lossy(&keep[start..]).trim().to_string()
        })
    });
    let stdout = child.stdout.take().context("no stdout")?;
    let name = job.name.clone();

    let work = async {
        let mut reader = BufReader::new(stdout);
        let mut total = 0usize;
        let mut buf = Vec::new();
        let mut events = Vec::new();
        loop {
            buf.clear();
            let remaining = opts.max_output.saturating_sub(total);
            if remaining == 0 {
                bail!("{name} wrote more than {} bytes; stopped it", opts.max_output);
            }
            let mut limited = (&mut reader).take(remaining as u64);
            let n = tokio::select! {
                r = limited.read_until(b'\n', &mut buf) => r?,
                _ = tx.closed() => bail!("cancelled"),
            };
            if n == 0 {
                break;
            }
            total += n;
            let text = String::from_utf8_lossy(&buf);
            let line = if parser.raw() { text.trim_end_matches(['\n', '\r']) } else { text.trim() };
            if line.is_empty() && !parser.raw() {
                continue;
            }
            let step = parser.line(line, &mut events);
            for e in events.drain(..) {
                if tx.send(e).await.is_err() {
                    bail!("cancelled");
                }
            }
            match step {
                Step::Continue => {}
                Step::Done(o) => {
                    // let it finish writing its session, briefly
                    let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
                    return Ok(o);
                }
                Step::Fail(m) => bail!(m),
            }
        }
        let code = tokio::select! {
            s = child.wait() => s.ok().and_then(|s| s.code()),
            _ = tx.closed() => bail!("cancelled"),
        };
        let err = match stderr {
            Some(h) => h.await.unwrap_or_default(),
            None => String::new(),
        };
        match parser.exit(code, &err) {
            Step::Done(o) => Ok(o),
            Step::Fail(m) => bail!(m),
            Step::Continue => bail!(if err.is_empty() { format!("{name} exited with code {}", code.unwrap_or(-1)) } else { err }),
        }
    };
    let res = match tokio::time::timeout(opts.timeout, work).await {
        Ok(r) => r,
        Err(_) => Err(anyhow::anyhow!("{} timed out after {}s", job.name, opts.timeout.as_secs())),
    };
    if res.is_err() {
        let _ = child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }
    res
}

/// Lines of JSON: a parser that ignores lines that aren't JSON objects.
pub(crate) fn json_line(line: &str) -> Option<serde_json::Value> {
    serde_json::from_str::<serde_json::Value>(line).ok().filter(|v| v.is_object())
}

/// At most `n` characters of `s`, on a char boundary.
pub(crate) fn clip(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    let mut end = n;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}
