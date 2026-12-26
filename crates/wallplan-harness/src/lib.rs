//! wallplan-harness: run one question through an agent harness, read-only, and stream what it does.
//!
//! Engines:
//! - [`Engine::Claude`]: `claude -p --output-format stream-json --verbose` with a read-only tool allowlist
//! - [`Engine::Codex`]: `codex exec --json --sandbox read-only --ephemeral`
//! - [`Engine::Pi`]: `pi -p --mode json --no-session --tools read,grep,find,ls`
//! - [`Engine::Command`]: any program, from a template with `{prompt}`, `{prompt_file}`, `{cwd}`; run without a shell
//! - [`Engine::Api`]: the Anthropic Messages API, streamed, no tools (answers from a map digest in the system prompt)
//!
//! Every run ends with exactly one [`Event::Done`] or [`Event::Error`] on the channel. Dropping the future
//! returned by [`ask`] (or closing the receiver) kills the agent's process; so does the timeout.
//! Prompts can quote file contents, so they are only ever logged at `trace` level.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::mpsc::Sender;

pub mod api;
pub mod claude;
pub mod codex;
pub mod command;
pub mod describe;
pub mod find;
pub mod map_prompt;
pub mod pi;
mod process;
pub mod progress;

/// Which harness answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Engine {
    Claude,
    Codex,
    Pi,
    /// A command template, e.g. `mytool --prompt {prompt}`.
    Command(String),
    /// A model API called directly. Only `provider = "anthropic"` is supported.
    Api { provider: String, model: String },
}

/// The default model for [`Engine::Api`].
pub const DEFAULT_API_MODEL: &str = "claude-sonnet-5-5";

impl Engine {
    /// The short key: `claude`, `codex`, `pi`, `command`, `api` (what the page's boot `engine` carries).
    pub fn key(&self) -> &'static str {
        match self {
            Engine::Claude => "claude",
            Engine::Codex => "codex",
            Engine::Pi => "pi",
            Engine::Command(_) => "command",
            Engine::Api { .. } => "api",
        }
    }
    /// What it's called, for people.
    pub fn name(&self) -> String {
        match self {
            Engine::Claude => "Claude Code CLI".into(),
            Engine::Codex => "Codex".into(),
            Engine::Pi => "pi".into(),
            Engine::Command(t) => format!("command `{}`", t.split_whitespace().next().unwrap_or("")),
            Engine::Api { provider, model } => format!("{provider} API ({model})"),
        }
    }
    /// Whether answers can be held to a JSON schema by the harness itself.
    pub fn structured(&self) -> bool {
        matches!(self, Engine::Claude | Engine::Codex | Engine::Api { .. })
    }
    /// Whether the agent can read the codebase (otherwise it answers from the map digest alone).
    pub fn reads_code(&self) -> bool {
        matches!(self, Engine::Claude | Engine::Codex | Engine::Pi)
    }
    /// Whether the agent can run `wallplan query` itself. pi has no shell in read-only mode, so it gets the
    /// map digest in its system prompt and reads files with its own tools.
    pub fn runs_query(&self) -> bool {
        matches!(self, Engine::Claude | Engine::Codex)
    }
}

impl fmt::Display for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Engine::Command(t) => write!(f, "command:{t}"),
            Engine::Api { provider, model } => write!(f, "api:{provider}/{model}"),
            e => f.write_str(e.key()),
        }
    }
}

impl FromStr for Engine {
    type Err = anyhow::Error;
    /// `claude`, `codex`, `pi`, `api`, `api:<model>`, `api:<provider>/<model>`, `command:<template>`.
    fn from_str(s: &str) -> anyhow::Result<Engine> {
        let s = s.trim();
        let (head, rest) = s.split_once(':').map(|(a, b)| (a, Some(b))).unwrap_or((s, None));
        Ok(match (head.to_ascii_lowercase().as_str(), rest) {
            ("claude", None) => Engine::Claude,
            ("codex", None) => Engine::Codex,
            ("pi", None) => Engine::Pi,
            ("api", None) => Engine::Api { provider: "anthropic".into(), model: DEFAULT_API_MODEL.into() },
            ("api", Some(m)) => {
                let (provider, model) = m.split_once('/').unwrap_or(("anthropic", m));
                let model = if model.is_empty() { DEFAULT_API_MODEL } else { model };
                Engine::Api { provider: provider.into(), model: model.into() }
            }
            ("command", Some(t)) if !t.trim().is_empty() => Engine::Command(t.trim().into()),
            _ => anyhow::bail!("unknown engine {s:?}: use claude, codex, pi, api[:<model>] or command:<template>"),
        })
    }
}

/// One question for an engine.
#[derive(Debug, Clone)]
pub struct AskRequest {
    /// The question (or the whole task, for describe).
    pub prompt: String,
    /// Where the agent runs: the codebase root.
    pub cwd: PathBuf,
    /// Read-only (the default everywhere in wallplan). When false the agent may also edit files in `cwd`
    /// (Claude: Edit/Write, Codex: workspace-write sandbox, pi: edit/write). Never a shell beyond the map query.
    pub read_only: bool,
    pub model: Option<String>,
    /// Instructions appended to the harness's own system prompt (or sent before the prompt where it has none).
    pub system: Option<String>,
}

impl AskRequest {
    pub fn new(prompt: impl Into<String>, cwd: impl Into<PathBuf>) -> Self {
        AskRequest { prompt: prompt.into(), cwd: cwd.into(), read_only: true, model: None, system: None }
    }
}

/// What a run reports as it goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "lowercase")]
pub enum Event {
    /// Progress in words ("Searching code for \"login\"").
    Status(String),
    /// Answer text as it streams (a delta for pi and the API, a whole message for Claude and Codex).
    Text(String),
    /// A tool call; `input` is its JSON arguments (or the command line).
    ToolUse { name: String, input: String },
    /// The final answer: the structured JSON as text when a schema was given, else the reply.
    Done { text: String },
    Error(String),
}

/// Knobs beyond [`AskRequest`]; [`ask`] uses the defaults.
#[derive(Debug, Clone)]
pub struct AskOptions {
    /// Hold the answer to this JSON Schema (Claude `--json-schema`, Codex `--output-schema`, API structured
    /// output). Other engines get it described in the prompt by [`map_prompt`].
    pub schema: Option<serde_json::Value>,
    /// Wall-clock limit for the whole run.
    pub timeout: Duration,
    /// Most bytes read from the agent's stdout (or the API stream) before it is stopped.
    pub max_output: usize,
    /// Claude: resume this session (`--resume`) for a follow-up.
    pub session: Option<String>,
    /// The map lookup command the agent may run, e.g. `wallplan query /path/to/root`. Claude gets
    /// `Bash(<this>:*)` allowed; nothing else in a shell.
    pub query_cmd: Option<String>,
    /// Extra `Read(...)` patterns Claude may not read (the map's generated files are always excluded).
    pub disallowed_reads: Vec<String>,
    /// Use this program instead of looking the CLI up (`--claude <path>` and friends).
    pub binary: Option<PathBuf>,
    /// API: base URL (default `https://api.anthropic.com`, or `ANTHROPIC_BASE_URL`).
    pub api_base: Option<String>,
    /// API: key (default `ANTHROPIC_API_KEY`).
    pub api_key: Option<String>,
    pub max_tokens: u32,
    /// API: ask for server-side refusal fallbacks (beta `server-side-fallback-2026-07-01`, `fallbacks: "default"`).
    pub api_fallbacks: bool,
}

impl Default for AskOptions {
    fn default() -> Self {
        AskOptions {
            schema: None,
            timeout: Duration::from_secs(10 * 60),
            max_output: 16 << 20,
            session: None,
            query_cmd: None,
            disallowed_reads: Vec::new(),
            binary: None,
            api_base: None,
            api_key: None,
            max_tokens: 64_000,
            api_fallbacks: true,
        }
    }
}

/// How a run ended well.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Same as the [`Event::Done`] text.
    pub text: String,
    /// A session id for a follow-up (Claude only).
    pub session: Option<String>,
}

/// What's installed, best first: Claude Code, Codex, pi, then the API when `ANTHROPIC_API_KEY` is set.
/// Only looks for files; runs nothing.
pub fn detect() -> Vec<Engine> {
    let mut out = Vec::new();
    if find::claude().is_some() {
        out.push(Engine::Claude);
    }
    if find::codex().is_some() {
        out.push(Engine::Codex);
    }
    if find::pi().is_some() {
        out.push(Engine::Pi);
    }
    if std::env::var("ANTHROPIC_API_KEY").map(|k| !k.is_empty()).unwrap_or(false) {
        out.push(Engine::Api { provider: "anthropic".into(), model: DEFAULT_API_MODEL.into() });
    }
    out
}

/// Run `req` through `engine` with default options. See [`ask_with`].
pub async fn ask(engine: &Engine, req: AskRequest, tx: Sender<Event>) -> anyhow::Result<()> {
    ask_with(engine, req, &AskOptions::default(), tx).await.map(|_| ())
}

/// Run `req` through `engine`, streaming events to `tx`. Ends with one `Done` or `Error` event; on error the
/// returned `Err` carries the same message.
pub async fn ask_with(engine: &Engine, req: AskRequest, opts: &AskOptions, tx: Sender<Event>) -> anyhow::Result<Outcome> {
    tracing::debug!(engine = %engine.key(), cwd = %req.cwd.display(), read_only = req.read_only, "ask");
    tracing::trace!(prompt = %req.prompt, "ask prompt");
    let res = match engine {
        Engine::Claude => claude::run(req, opts, &tx).await,
        Engine::Codex => codex::run(req, opts, &tx).await,
        Engine::Pi => pi::run(req, opts, &tx).await,
        Engine::Command(t) => command::run(t, req, opts, &tx).await,
        Engine::Api { provider, model } => api::run(provider, model, req, opts, &tx).await,
    };
    match res {
        Ok(o) => {
            let _ = tx.send(Event::Done { text: o.text.clone() }).await;
            Ok(o)
        }
        Err(e) => {
            let msg = format!("{e:#}");
            let _ = tx.send(Event::Error(msg.clone())).await;
            Err(anyhow::anyhow!(msg))
        }
    }
}

/// A failure, sorted: `not_logged_in`, `rate_limited`, `cli_missing`, `timeout`, `cli_error` (as Floorplan's page expects).
pub fn fail_code(msg: &str) -> &'static str {
    let m = msg.to_ascii_lowercase();
    let any = |ws: &[&str]| ws.iter().any(|w| m.contains(w));
    if any(&["not logged in", "logged out", "/login", "log in again", "login again", "sign in", "authenticat", "unauthorized", "unauthorised", " 401", "api key", "no credits", "credit balance"]) {
        "not_logged_in"
    } else if any(&["usage limit", "rate limit", "too many requests", " 429", "overloaded"]) {
        "rate_limited"
    } else if any(&["not found on this machine", "not installed"]) {
        "cli_missing"
    } else if m.contains("timed out") {
        "timeout"
    } else {
        "cli_error"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn engine_parse_roundtrip() {
        assert_eq!("claude".parse::<Engine>().unwrap(), Engine::Claude);
        assert_eq!("PI".parse::<Engine>().unwrap(), Engine::Pi);
        assert_eq!(
            "api".parse::<Engine>().unwrap(),
            Engine::Api { provider: "anthropic".into(), model: DEFAULT_API_MODEL.into() }
        );
        assert_eq!(
            "api:claude-opus-5-5".parse::<Engine>().unwrap(),
            Engine::Api { provider: "anthropic".into(), model: "claude-opus-5-5".into() }
        );
        let c: Engine = "command:mytool --prompt {prompt}".parse().unwrap();
        assert_eq!(c, Engine::Command("mytool --prompt {prompt}".into()));
        assert_eq!(c.to_string().parse::<Engine>().unwrap(), c);
        assert!("bogus".parse::<Engine>().is_err());
        assert!("command:".parse::<Engine>().is_err());
    }
    #[test]
    fn fail_codes() {
        assert_eq!(fail_code("Invalid API key · Please run /login"), "not_logged_in");
        assert_eq!(fail_code("You have no credits remaining."), "not_logged_in");
        assert_eq!(fail_code("Claude AI usage limit reached"), "rate_limited");
        assert_eq!(fail_code("the agent timed out after 600s"), "timeout");
        assert_eq!(fail_code("boom"), "cli_error");
    }
    #[test]
    fn event_json() {
        let e = serde_json::to_string(&Event::ToolUse { name: "Read".into(), input: "{}".into() }).unwrap();
        assert_eq!(e, r#"{"type":"tooluse","data":{"name":"Read","input":"{}"}}"#);
    }
}
