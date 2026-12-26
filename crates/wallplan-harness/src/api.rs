//! The Anthropic Messages API, called directly over HTTPS (rustls) and streamed as Server-Sent Events.
//! No tools: the model answers from what the prompt carries (the map digest in the system prompt).

use std::time::Duration;

use anyhow::{bail, Context};
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc::Sender;

use crate::map_prompt::strict;
use crate::{AskOptions, AskRequest, Event, Outcome};

pub const DEFAULT_BASE: &str = "https://api.anthropic.com";
pub const API_VERSION: &str = "2023-06-01";
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

/// The request body.
pub fn body(model: &str, req: &AskRequest, opts: &AskOptions) -> Value {
    let mut b = json!({
        "model": req.model.as_deref().unwrap_or(model),
        "max_tokens": opts.max_tokens,
        "stream": true,
        "messages": [{ "role": "user", "content": req.prompt }],
    });
    if let Some(s) = &req.system {
        b["system"] = json!(s);
    }
    if let Some(schema) = &opts.schema {
        b["output_config"] = json!({ "format": { "type": "json_schema", "schema": strict(schema) } });
    }
    if opts.api_fallbacks {
        b["fallbacks"] = json!("default");
    }
    b
}

/// Splits a byte stream into SSE events: (event name, data).
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
    event: String,
    data: String,
}

impl SseParser {
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<(String, String)> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
            let raw: Vec<u8> = self.buf.drain(..=i).collect();
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !self.data.is_empty() || !self.event.is_empty() {
                    out.push((std::mem::take(&mut self.event), std::mem::take(&mut self.data)));
                }
            } else if let Some(v) = line.strip_prefix("event:") {
                self.event = v.trim().to_string();
            } else if let Some(v) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(v.strip_prefix(' ').unwrap_or(v));
            }
        }
        out
    }
}

/// Turns Messages API stream events into wallplan events.
#[derive(Default)]
pub struct StreamState {
    pub text: String,
    stop_reason: Option<String>,
    thinking_said: bool,
}

impl StreamState {
    /// One SSE event. `Some` when the stream is over.
    pub fn feed(&mut self, event: &str, data: &str, out: &mut Vec<Event>) -> Option<Result<String, String>> {
        let v: Value = serde_json::from_str(data).unwrap_or(Value::Null);
        let kind = v.get("type").and_then(Value::as_str).unwrap_or(event);
        match kind {
            "message_start" => {
                let m = v.pointer("/message/model").and_then(Value::as_str).unwrap_or("");
                out.push(Event::Status(format!("Asking {m}")));
            }
            "content_block_start" => match v.pointer("/content_block/type").and_then(Value::as_str) {
                Some("thinking") | Some("redacted_thinking") if !self.thinking_said => {
                    self.thinking_said = true;
                    out.push(Event::Status("Thinking".into()));
                }
                Some("fallback") => {
                    // another model takes over from here; what came before was declined
                    self.text.clear();
                    out.push(Event::Status("Switching to a fallback model".into()));
                }
                _ => {}
            },
            "content_block_delta" => {
                if v.pointer("/delta/type").and_then(Value::as_str) == Some("text_delta") {
                    if let Some(t) = v.pointer("/delta/text").and_then(Value::as_str).filter(|t| !t.is_empty()) {
                        self.text.push_str(t);
                        out.push(Event::Text(t.to_string()));
                    }
                }
            }
            "message_delta" => {
                if let Some(r) = v.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.stop_reason = Some(r.to_string());
                }
            }
            "message_stop" => {
                return Some(match self.stop_reason.as_deref() {
                    Some("refusal") => Err("The model declined to answer this question".into()),
                    Some("max_tokens") if self.text.trim().is_empty() => Err("The answer ran past max_tokens before any text".into()),
                    _ => Ok(std::mem::take(&mut self.text)),
                });
            }
            "error" => {
                let m = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("the API reported an error");
                let t = v.pointer("/error/type").and_then(Value::as_str).unwrap_or("error");
                return Some(Err(format!("{t}: {m}")));
            }
            _ => {}
        }
        None
    }
}

pub(crate) async fn run(provider: &str, model: &str, req: AskRequest, opts: &AskOptions, tx: &Sender<Event>) -> anyhow::Result<Outcome> {
    if !provider.eq_ignore_ascii_case("anthropic") {
        bail!("API provider {provider:?} isn't supported (only anthropic)");
    }
    let key = opts
        .api_key
        .clone()
        .or_else(|| std::env::var("ANTHROPIC_API_KEY").ok())
        .filter(|k| !k.is_empty())
        .context("ANTHROPIC_API_KEY is not set (needed for the API engine)")?;
    let base = opts
        .api_base
        .clone()
        .or_else(|| std::env::var("ANTHROPIC_BASE_URL").ok())
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| DEFAULT_BASE.into());
    let url = format!("{}/v1/messages", base.trim_end_matches('/'));
    let body = body(model, &req, opts);
    let work = async {
        let client = reqwest::Client::builder().connect_timeout(Duration::from_secs(30)).build()?;
        let mut rb = client
            .post(&url)
            .header("x-api-key", key)
            .header("anthropic-version", API_VERSION)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream");
        if opts.api_fallbacks {
            rb = rb.header("anthropic-beta", FALLBACK_BETA);
        }
        let resp = rb.json(&body).send().await.with_context(|| format!("couldn't reach {base}"))?;
        let status = resp.status();
        if !status.is_success() {
            let mut bytes = Vec::new();
            let mut s = resp.bytes_stream();
            while let Some(c) = s.next().await {
                bytes.extend_from_slice(&c?);
                if bytes.len() > 64 << 10 {
                    break;
                }
            }
            let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            let msg = v.pointer("/error/message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| String::from_utf8_lossy(&bytes).chars().take(500).collect());
            bail!("the API answered {}: {msg}", status.as_u16());
        }
        let mut stream = resp.bytes_stream();
        let mut sse = SseParser::default();
        let mut state = StreamState::default();
        let mut total = 0usize;
        let mut events = Vec::new();
        loop {
            let chunk = tokio::select! {
                c = stream.next() => c,
                _ = tx.closed() => bail!("cancelled"),
            };
            let Some(chunk) = chunk else { bail!("the API stream ended before the answer was complete") };
            let chunk = chunk?;
            total += chunk.len();
            if total > opts.max_output {
                bail!("the API sent more than {} bytes; stopped", opts.max_output);
            }
            for (ev, data) in sse.feed(&chunk) {
                let end = state.feed(&ev, &data, &mut events);
                for e in events.drain(..) {
                    if tx.send(e).await.is_err() {
                        bail!("cancelled");
                    }
                }
                match end {
                    Some(Ok(text)) => return Ok(Outcome { text, session: None }),
                    Some(Err(m)) => bail!(m),
                    None => {}
                }
            }
        }
    };
    match tokio::time::timeout(opts.timeout, work).await {
        Ok(r) => r,
        Err(_) => bail!("the API timed out after {}s", opts.timeout.as_secs()),
    }
}
