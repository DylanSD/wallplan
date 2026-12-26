//! Argument building, event parsing from recorded output, command templates, the process runner (with fake
//! agents), and the API engine against a mock server. Nothing here calls a real agent or API.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use wallplan_harness::claude::ClaudeParser;
use wallplan_harness::codex::CodexParser;
use wallplan_harness::pi::PiParser;
use wallplan_harness::{api, ask, ask_with, claude, codex, command, map_prompt, pi, AskOptions, AskRequest, Engine, Event, Outcome};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap()
}

type Feed<'a> = dyn FnMut(&str, &mut Vec<Event>) -> Option<Result<Outcome, String>> + 'a;

fn replay(text: &str, feed: &mut Feed) -> (Vec<Event>, Option<Result<Outcome, String>>) {
    let mut events = Vec::new();
    for line in text.lines() {
        if let Some(end) = feed(line.trim(), &mut events) {
            return (events, Some(end));
        }
    }
    (events, None)
}

fn no_dangerous(args: &[String]) {
    assert!(!args.iter().any(|a| a.contains("dangerously") || a == "--yolo" || a.contains("bypass")), "{args:?}");
}

fn req(prompt: &str) -> AskRequest {
    let mut r = AskRequest::new(prompt, "/repo");
    r.system = Some("SYSTEM".into());
    r
}

// ---------------------------------------------------------------- claude

#[test]
fn claude_args_read_only() {
    let opts = AskOptions { query_cmd: Some("wallplan query".into()), schema: Some(map_prompt::answer_schema()), session: Some("s1".into()), ..Default::default() };
    let mut r = req("q");
    r.model = Some("sonnet".into());
    let a = claude::args(&r, &opts);
    no_dangerous(&a);
    let at = |flag: &str| a.iter().position(|x| x == flag).unwrap_or_else(|| panic!("{flag} missing: {a:?}"));
    assert_eq!(&a[..4], ["-p", "--output-format", "stream-json", "--verbose"]);
    assert_eq!(a[at("--tools") + 1], "Read,Grep,Glob,Bash");
    let allowed = at("--allowedTools");
    assert_eq!(&a[allowed + 1..allowed + 5], ["Bash(wallplan query:*)", "Read", "Grep", "Glob"]);
    assert_eq!(a[at("--append-system-prompt") + 1], "SYSTEM");
    assert_eq!(a[at("--mcp-config") + 1], r#"{"mcpServers":{}}"#);
    assert!(a.contains(&"Read(wallplan/index.html)".to_string()));
    assert_eq!(a[at("--resume") + 1], "s1");
    assert_eq!(a[at("--model") + 1], "sonnet");
    let schema: Value = serde_json::from_str(&a[at("--json-schema") + 1]).unwrap();
    assert_eq!(schema["required"], json!(["title", "answer", "items"]));
    assert!(!a.iter().any(|x| x == "Edit" || x == "Write" || x == "--permission-mode"));

    // no query command: no shell at all
    let a = claude::args(&req("q"), &AskOptions::default());
    assert_eq!(a[a.iter().position(|x| x == "--tools").unwrap() + 1], "Read,Grep,Glob");
    assert!(!a.iter().any(|x| x.starts_with("Bash")));
    // the prompt never goes on the command line
    assert!(!claude::args(&req("SECRET QUESTION"), &AskOptions::default()).iter().any(|x| x.contains("SECRET")));
}

#[test]
fn claude_parses_recorded_output() {
    // recorded from `claude -p --output-format stream-json --verbose "reply with the word ok"`
    let mut p = ClaudeParser::new(Path::new("/repo"));
    let (events, end) = replay(&fixture("claude-ok.ndjson"), &mut |l, o| p.feed(l, o));
    assert_eq!(events, vec![Event::Status("Claude Code started (claude-opus-5-5)".into()), Event::Text("ok".into())]);
    let o = end.unwrap().unwrap();
    assert_eq!(o.text, "ok");
    assert_eq!(o.session.as_deref(), Some("00000000-0000-4000-8000-000000000001"));
}

#[test]
fn claude_parses_tools_and_structured_output() {
    let mut p = ClaudeParser::new(Path::new("/repo"));
    let (events, end) = replay(&fixture("claude-tools.ndjson"), &mut |l, o| p.feed(l, o));
    let statuses: Vec<&str> = events.iter().filter_map(|e| if let Event::Status(s) = e { Some(s.as_str()) } else { None }).collect();
    assert_eq!(statuses, ["Claude Code started (claude-opus-5-5)", "Searching the map for \"login\"", "Reading src/auth.ts", "Writing the answer"]);
    assert!(events.contains(&Event::ToolUse { name: "Read".into(), input: r#"{"file_path":"/repo/src/auth.ts"}"#.into() }));
    assert!(events.contains(&Event::Text("Looking at the auth module.".into())));
    let o = end.unwrap().unwrap();
    let a = map_prompt::parse_answer(&o.text);
    assert_eq!(a.title, "Login");
    assert_eq!(a.items[0].id, "n:auth");
    assert_eq!(o.session.as_deref(), Some("sess-1"));

    let mut p = ClaudeParser::new(Path::new("/repo"));
    let (_, end) = replay(&fixture("claude-error.ndjson"), &mut |l, o| p.feed(l, o));
    let e = end.unwrap().unwrap_err();
    assert_eq!(wallplan_harness::fail_code(&e), "not_logged_in");
}

// ---------------------------------------------------------------- codex (never run: arguments and hand-written events only)

#[test]
fn codex_args_read_only() {
    let opts = AskOptions { schema: Some(map_prompt::answer_schema()), ..Default::default() };
    let a = codex::args(&req("q"), &opts, Some(Path::new("/tmp/s.json")));
    no_dangerous(&a);
    assert_eq!(a, ["exec", "--json", "--sandbox", "read-only", "--skip-git-repo-check", "--ephemeral", "--output-schema", "/tmp/s.json", "-C", "/repo", "-"]);
    assert_eq!(codex::input(&req("The question:\nq")), "SYSTEM\n\nThe question:\nq");
    let mut w = req("q");
    w.read_only = false;
    w.model = Some("gpt-5".into());
    let a = codex::args(&w, &AskOptions::default(), None);
    assert_eq!(a, ["exec", "--json", "--sandbox", "workspace-write", "--skip-git-repo-check", "--ephemeral", "-C", "/repo", "--model", "gpt-5", "-"]);
}

#[test]
fn codex_parses_events() {
    let mut p = CodexParser::new(Path::new("/repo"));
    let (events, end) = replay(&fixture("codex.ndjson"), &mut |l, o| p.feed(l, o));
    let statuses: Vec<&str> = events.iter().filter_map(|e| if let Event::Status(s) = e { Some(s.as_str()) } else { None }).collect();
    assert_eq!(statuses, ["Codex started", "Searching the map for \"login\"", "Reading src/auth.ts"]);
    let a = map_prompt::parse_answer(&end.unwrap().unwrap().text);
    assert_eq!(a.items[0].note, "signs in");

    let mut p = CodexParser::new(Path::new("/repo"));
    let (_, end) = replay(&fixture("codex-failed.ndjson"), &mut |l, o| p.feed(l, o));
    assert_eq!(end.unwrap().unwrap_err(), "You've hit your usage limit.");
}

// ---------------------------------------------------------------- pi

#[test]
fn pi_args_read_only() {
    let mut r = req("q");
    r.model = Some("anthropic/claude-sonnet-5-5".into());
    let a = pi::args(&r);
    no_dangerous(&a);
    assert_eq!(
        a,
        [
            "-p", "--mode", "json", "--no-session", "--no-extensions", "--no-skills", "--no-prompt-templates", "--no-themes", "--offline",
            "--tools", "read,grep,find,ls", "--append-system-prompt", "SYSTEM", "--model", "anthropic/claude-sonnet-5-5"
        ]
    );
    assert!(!a.iter().any(|x| x.contains("bash")));
    let mut w = req("q");
    w.read_only = false;
    assert!(pi::args(&w).contains(&"read,grep,find,ls,edit,write".to_string()));
}

#[test]
fn pi_parses_events() {
    let mut p = PiParser::new(Path::new("/repo"));
    let (events, end) = replay(&fixture("pi-ok.ndjson"), &mut |l, o| p.feed(l, o));
    assert_eq!(events[0], Event::Status("pi started".into()));
    assert!(events.contains(&Event::Status("Reading src/auth.ts".into())));
    assert!(events.contains(&Event::ToolUse { name: "read".into(), input: r#"{"path":"src/auth.ts"}"#.into() }));
    let text: String = events.iter().filter_map(|e| if let Event::Text(t) = e { Some(t.as_str()) } else { None }).collect();
    assert_eq!(text, r#"{"title":"Login","answer":"x","items":[]}"#, "streamed once, not again at message_end");
    assert_eq!(map_prompt::parse_answer(&end.unwrap().unwrap().text).title, "Login");

    // recorded from a real `pi -p --mode json --no-session --tools read "say hi"` with an out-of-credit key
    let mut p = PiParser::new(Path::new("/repo"));
    let (_, end) = replay(&fixture("pi-no-credits.ndjson"), &mut |l, o| p.feed(l, o));
    let e = end.unwrap().unwrap_err();
    assert!(e.starts_with("You have no credits remaining."), "{e}");
    assert_eq!(wallplan_harness::fail_code(&e), "not_logged_in");
}

// ---------------------------------------------------------------- command templates

#[test]
fn command_templates_never_reach_a_shell() {
    let pf = Path::new("/tmp/p.md");
    let evil = "hi\"; rm -rf ~; echo $(whoami) `id` {cwd}";
    let (prog, args, stdin) = command::build("mytool --prompt {prompt} --cwd={cwd}", evil, pf, Path::new("/my repo")).unwrap();
    assert_eq!(prog, "mytool");
    assert_eq!(args, vec!["--prompt".to_string(), evil.to_string(), "--cwd=/my repo".to_string()]);
    assert!(!stdin);
    let (_, args, _) = command::build("llm -f '{prompt_file}' --system \"be brief\"", "x", pf, Path::new("/r")).unwrap();
    assert_eq!(args, ["-f", "/tmp/p.md", "--system", "be brief"]);
    let (_, args, stdin) = command::build("llm chat", "x", pf, Path::new("/r")).unwrap();
    assert!(args == ["chat"] && stdin);
    assert!(command::build("llm 'unclosed", "x", pf, Path::new("/r")).is_err());
    assert!(command::build("   ", "x", pf, Path::new("/r")).is_err());
    assert!(command::build("{prompt}", "", pf, Path::new("/r")).is_err());
}

async fn collect(engine: Engine, r: AskRequest, opts: AskOptions) -> (Vec<Event>, anyhow::Result<Outcome>) {
    let (tx, mut rx) = mpsc::channel(64);
    let h = tokio::spawn(async move { ask_with(&engine, r, &opts, tx).await });
    let mut events = Vec::new();
    while let Some(e) = rx.recv().await {
        events.push(e);
    }
    (events, h.await.unwrap())
}

#[cfg(unix)]
#[tokio::test]
async fn command_engine_runs_without_a_shell() {
    let dir = tempfile::tempdir().unwrap();
    let q = "what's $(touch pwned) `touch pwned2`; touch pwned3";
    // the question is one argument to printf: printed, never run
    let (events, res) = collect(Engine::Command("printf %s {prompt}".into()), AskRequest::new(q, dir.path()), AskOptions::default()).await;
    assert_eq!(res.unwrap().text, q);
    assert_eq!(events.last(), Some(&Event::Done { text: q.into() }));
    assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none(), "nothing was created");

    // no placeholder: the prompt (with its system part) on stdin, multi-line output kept
    let mut r = AskRequest::new("line one\n\n  line two", dir.path());
    r.system = Some("SYS".into());
    let (_, res) = collect(Engine::Command("cat".into()), r, AskOptions::default()).await;
    assert_eq!(res.unwrap().text, "SYS\n\nline one\n\n  line two");

    // {prompt_file} holds the prompt while it runs
    let (_, res) = collect(Engine::Command("cat {prompt_file}".into()), AskRequest::new("from a file", dir.path()), AskOptions::default()).await;
    assert_eq!(res.unwrap().text, "from a file");

    // a failing command reports its stderr
    let (events, res) = collect(Engine::Command("ls /definitely/not/here".into()), AskRequest::new("x", dir.path()), AskOptions::default()).await;
    assert!(res.is_err());
    assert!(matches!(events.last(), Some(Event::Error(m)) if m.contains("not/here")));
}

#[cfg(unix)]
#[tokio::test]
async fn timeouts_and_output_caps_stop_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let t = Instant::now();
    let opts = AskOptions { timeout: Duration::from_millis(500), ..Default::default() };
    let (_, res) = collect(Engine::Command("sleep 30".into()), AskRequest::new("x", dir.path()), opts).await;
    assert!(res.unwrap_err().to_string().contains("timed out"));
    assert!(t.elapsed() < Duration::from_secs(5));

    let opts = AskOptions { max_output: 1000, ..Default::default() };
    let (_, res) = collect(Engine::Command("yes".into()), AskRequest::new("x", dir.path()), opts).await;
    assert!(res.unwrap_err().to_string().contains("more than 1000 bytes"));
}

#[cfg(unix)]
#[tokio::test]
async fn dropping_the_receiver_cancels() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel(4);
    let h = tokio::spawn(async move { ask(&Engine::Command("sleep 30".into()), AskRequest::new("x", dir.path()), tx).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(rx);
    let t = Instant::now();
    let res = tokio::time::timeout(Duration::from_secs(5), h).await.expect("stopped promptly").unwrap();
    assert!(res.unwrap_err().to_string().contains("cancelled"));
    assert!(t.elapsed() < Duration::from_secs(5));
}

/// A fake `claude` that replays a recording and checks it got the prompt on stdin.
#[cfg(unix)]
fn fake_cli(dir: &Path, fixture_name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let rec = dir.join("rec.ndjson");
    std::fs::write(&rec, fixture(fixture_name)).unwrap();
    let p = dir.join("fake-agent");
    std::fs::write(&p, format!("#!/bin/sh\nread first\n[ \"$first\" = \"hello agent\" ] || {{ echo \"bad stdin: $first\" >&2; exit 3; }}\n[ -z \"$CLAUDECODE\" ] || {{ echo nested >&2; exit 4; }}\ncat '{}'\n", rec.display())).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[cfg(unix)]
#[tokio::test]
async fn full_runs_with_fake_agents() {
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("CLAUDECODE", "1"); // must not reach the child
    for (engine, fx, want) in [
        (Engine::Claude, "claude-ok.ndjson", "ok"),
        (Engine::Codex, "codex.ndjson", "{\"title\":\"Login\""),
        (Engine::Pi, "pi-ok.ndjson", "{\"title\":\"Login\""),
    ] {
        let opts = AskOptions { binary: Some(fake_cli(dir.path(), fx)), schema: Some(map_prompt::answer_schema()), ..Default::default() };
        let (events, res) = collect(engine.clone(), AskRequest::new("hello agent", dir.path()), opts).await;
        let out = res.unwrap_or_else(|e| panic!("{engine}: {e}"));
        assert!(out.text.starts_with(want), "{engine}: {}", out.text);
        assert!(matches!(events.last(), Some(Event::Done { .. })));
    }
    let opts = AskOptions { binary: Some(fake_cli(dir.path(), "claude-error.ndjson")), ..Default::default() };
    let (events, res) = collect(Engine::Claude, AskRequest::new("hello agent", dir.path()), opts).await;
    assert!(res.is_err());
    assert_eq!(events.last(), Some(&Event::Error("Invalid API key · Please run /login".into())));
}

// ---------------------------------------------------------------- API (mock server)

const SSE: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-sonnet-5-5\"}}\n\n\
event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n\
event: ping\ndata: {\"type\":\"ping\"}\n\n\
event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"{\\\"title\\\":\\\"Hi\\\",\"}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"\\\"answer\\\":\\\"yo\\\",\\\"items\\\":[]}\"}}\n\n\
event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n\
event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n\
event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

/// One-shot HTTP server: answers with `status` and `body` (as SSE when 200, in two chunks), returns the request.
async fn mock(status: u16, body: &'static str) -> (String, tokio::task::JoinHandle<String>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let h = tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let mut req = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = s.read(&mut buf).await.unwrap();
            req.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&req).to_string();
            if let Some(i) = text.find("\r\n\r\n") {
                let len: usize = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                if req.len() >= i + 4 + len {
                    break;
                }
            }
        }
        let ctype = if status == 200 { "text/event-stream" } else { "application/json" };
        let head = format!("HTTP/1.1 {status} X\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
        s.write_all(head.as_bytes()).await.unwrap();
        let (a, b) = body.split_at(body.len() / 2);
        s.write_all(a.as_bytes()).await.unwrap();
        s.flush().await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        s.write_all(b.as_bytes()).await.unwrap();
        String::from_utf8_lossy(&req).to_string()
    });
    (base, h)
}

#[tokio::test]
async fn api_streams_from_a_mock_server() {
    let (base, server) = mock(200, SSE).await;
    let opts = AskOptions { api_base: Some(base), api_key: Some("test-key".into()), schema: Some(map_prompt::answer_schema()), ..Default::default() };
    let engine: Engine = "api".parse().unwrap();
    let (events, res) = collect(engine, req("how?"), opts).await;
    let out = res.unwrap();
    assert_eq!(out.text, r#"{"title":"Hi","answer":"yo","items":[]}"#);
    assert_eq!(events[0], Event::Status("Asking claude-sonnet-5-5".into()));
    assert_eq!(events[1], Event::Status("Thinking".into()));
    assert_eq!(events.iter().filter(|e| matches!(e, Event::Text(_))).count(), 2);

    let raw = server.await.unwrap();
    let lower = raw.to_ascii_lowercase();
    assert!(raw.starts_with("POST /v1/messages HTTP/1.1"));
    assert!(lower.contains("x-api-key: test-key"));
    assert!(lower.contains("anthropic-version: 2023-06-01"));
    assert!(lower.contains(&format!("anthropic-beta: {}", api::FALLBACK_BETA)));
    let body: Value = serde_json::from_str(&raw[raw.find("\r\n\r\n").unwrap() + 4..]).unwrap();
    assert_eq!(body["model"], "claude-sonnet-5-5");
    assert_eq!(body["stream"], true);
    assert_eq!(body["system"], "SYSTEM");
    assert_eq!(body["messages"][0]["content"], "how?");
    assert_eq!(body["fallbacks"], "default");
    assert_eq!(body["output_config"]["format"]["type"], "json_schema");
    assert_eq!(body["output_config"]["format"]["schema"]["additionalProperties"], false);
    assert!(body.get("tools").is_none());
}

#[tokio::test]
async fn api_reports_http_errors() {
    let (base, _server) = mock(401, r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#).await;
    let opts = AskOptions { api_base: Some(base), api_key: Some("bad".into()), ..Default::default() };
    let (events, res) = collect("api:claude-opus-5-5".parse().unwrap(), req("q"), opts).await;
    let e = res.unwrap_err().to_string();
    assert_eq!(e, "the API answered 401: invalid x-api-key");
    assert_eq!(wallplan_harness::fail_code(&e), "not_logged_in");
    assert!(matches!(events.last(), Some(Event::Error(_))));
}

#[test]
fn sse_parser_handles_split_chunks_and_refusals() {
    let mut p = api::SseParser::default();
    let mut st = api::StreamState::default();
    let mut out = Vec::new();
    let stream = "event: message_delta\r\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\"}}\r\n\r\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    let mut end = None;
    for chunk in stream.as_bytes().chunks(7) {
        for (ev, data) in p.feed(chunk) {
            if let Some(e) = st.feed(&ev, &data, &mut out) {
                end = Some(e);
            }
        }
    }
    assert!(end.unwrap().unwrap_err().contains("declined"));
    let b = api::body("claude-sonnet-5-5", &AskRequest::new("q", "/r"), &AskOptions { api_fallbacks: false, ..Default::default() });
    assert!(b.get("fallbacks").is_none() && b.get("system").is_none() && b.get("output_config").is_none());
}
