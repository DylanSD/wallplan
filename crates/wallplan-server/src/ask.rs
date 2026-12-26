//! `POST /api/ask`: one question (or a flow request) through the harness, streamed back as Server-Sent Events.
//!
//! Events: `start {id}`, `status {text}`, `text {text}`, `tool {name, input}`, then for a question
//! `board {title, answer, items, steps, followups, session?}` and `done {text, session?}`; for a flow
//! `flow {id, title, description, steps}` and `done`; on failure `error {code, message}`.
//! Closing the response (a closed tab, Stop) or `POST /api/cancel` stops the agent.

use crate::api::{body_json, with_store, ApiError};
use crate::App;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::stream;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use wallplan_harness::map_prompt::{self, MapContext, Mode};
use wallplan_harness::{Engine, Event};

fn ev(name: &str, data: Value) -> SseEvent {
    SseEvent::default().event(name).data(data.to_string())
}

struct Asking(Arc<App>);
impl Drop for Asking {
    fn drop(&mut self) {
        self.0.asks.fetch_sub(1, Ordering::Relaxed);
        self.0.touch();
    }
}

fn random_id() -> String {
    let mut b = [0u8; 8];
    let _ = getrandom::fill(&mut b);
    hex::encode(b)
}

/// What the instructions need: the project, the query command, and a digest for engines that can't query.
fn context(
    store: &wallplan_store::Store,
    engine: &Engine,
    app: &App,
) -> anyhow::Result<MapContext> {
    let meta = store.meta_summary()?;
    let project = meta["project"]["name"]
        .as_str()
        .unwrap_or("this project")
        .to_string();
    let summary = meta["project"]["summary"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let blueprint = meta["meta"]["blueprint"]
        .as_bool()
        .unwrap_or(false)
        .then(|| meta["meta"]["source"].as_str().map(String::from));
    let query_cmd = std::env::current_exe()
        .ok()
        .map(|exe| format!("{} query {}", exe.display(), app.root.display()));
    let digest = if engine.runs_query() {
        None
    } else {
        fn parse<T: serde::de::DeserializeOwned>(v: Vec<Value>) -> Vec<T> {
            v.into_iter()
                .filter_map(|x| serde_json::from_value(x).ok())
                .collect()
        }
        let nodes = parse(store.records("node", 5_000)?);
        let routes = parse(store.records("route", 5_000)?);
        let files = parse(store.records("file", 20_000)?);
        Some(map_prompt::digest(
            &project, &summary, &nodes, &routes, &files, 120_000,
        ))
    };
    let map_dir = app
        .map_dir
        .strip_prefix(&app.root)
        .unwrap_or(&app.map_dir)
        .display()
        .to_string();
    Ok(MapContext {
        project,
        blueprint,
        query_cmd,
        digest,
        map_dir,
    })
}

pub(crate) async fn ask(State(app): State<Arc<App>>, body: Bytes) -> Result<Response, ApiError> {
    let b = body_json(&body);
    let question: String = b
        .get("question")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(4000)
        .collect();
    let mode = match b.get("mode").and_then(|v| v.as_str()) {
        Some("flow") => Mode::Flow,
        _ => Mode::Ask,
    };
    let session = b.get("session").and_then(|v| v.as_str()).map(String::from);
    let where_ = b.get("board").and_then(|v| v.as_str()).map(String::from);
    let extra = b.get("context").map(|v| match v {
        Value::String(s) => s.clone(),
        v => v.to_string(),
    });

    let (tx, rx) = mpsc::channel::<SseEvent>(64);
    let Some(engine) = app.engine.clone() else {
        let _ = tx.try_send(ev("error", json!({ "code": "cli_missing", "message": "No agent to answer with: install Claude Code, Codex or pi, set ANTHROPIC_API_KEY, or pass --engine." })));
        drop(tx);
        return Ok(sse(rx));
    };
    if question.trim().is_empty() {
        let _ = tx.try_send(ev(
            "error",
            json!({ "code": "cli_error", "message": "Ask a question first." }),
        ));
        drop(tx);
        return Ok(sse(rx));
    }

    let e2 = engine.clone();
    let a2 = app.clone();
    let ctx = with_store(&app, move |s| context(s, &e2, &a2)).await?;
    let (mut req, mut opts) = map_prompt::request(&engine, mode, &ctx, &question, app.root.clone());
    req.model = app.model.clone();
    let mut prompt_extra = String::new();
    if let Some(w) = &where_ {
        prompt_extra.push_str(&format!(
            "\n\n(The person is looking at the map board {w}.)"
        ));
    }
    if let Some(c) = extra.filter(|c| !c.trim().is_empty()) {
        prompt_extra.push_str(&format!(
            "\n\nContext from the map: {}",
            c.chars().take(4000).collect::<String>()
        ));
    }
    // follow-ups: Claude resumes its own session; the others get the last few turns, as serve.mjs does for Codex
    let session_id = match (&engine, &session) {
        (Engine::Claude, Some(s)) => {
            opts.session = Some(s.clone());
            Some(s.clone())
        }
        (Engine::Claude, None) => None,
        (_, s) => {
            let id = s
                .clone()
                .filter(|s| app.convos.lock().unwrap().contains_key(s))
                .unwrap_or_else(random_id);
            let turns = app
                .convos
                .lock()
                .unwrap()
                .get(&id)
                .cloned()
                .unwrap_or_default();
            if !turns.is_empty() {
                let earlier: Vec<String> = turns
                    .iter()
                    .map(|(q, a)| format!("Q: {q}\nA: {a}"))
                    .collect();
                req.prompt = format!(
                    "Earlier in this conversation:\n{}\n\n{}",
                    earlier.join("\n\n"),
                    req.prompt
                );
            }
            Some(id)
        }
    };
    req.prompt.push_str(&prompt_extra);

    app.asks.fetch_add(1, Ordering::Relaxed);
    let guard = Asking(app.clone());
    let mut cancel = app.cancel.subscribe();
    let id = random_id();
    let _ = tx.send(ev("start", json!({ "id": id }))).await;
    tokio::spawn(async move {
        let _guard = guard;
        let (etx, mut erx) = mpsc::channel::<Event>(64);
        let run = wallplan_harness::ask_with(&engine, req, &opts, etx);
        tokio::pin!(run);
        let mut outcome = None;
        let mut final_event: Option<Event> = None;
        loop {
            tokio::select! {
                r = &mut run, if outcome.is_none() => { outcome = Some(r); }
                e = erx.recv() => match e {
                    Some(Event::Status(t)) => { if tx.send(ev("status", json!({ "text": t }))).await.is_err() { return; } }
                    Some(Event::Text(t)) => { if tx.send(ev("text", json!({ "text": t }))).await.is_err() { return; } }
                    Some(Event::ToolUse { name, input }) => {
                        let input: String = input.chars().take(500).collect();
                        if tx.send(ev("tool", json!({ "name": name, "input": input }))).await.is_err() { return; }
                    }
                    Some(e @ (Event::Done { .. } | Event::Error(_))) => final_event = Some(e),
                    None => break,
                },
                _ = cancel.recv() => {
                    let _ = tx.send(ev("error", json!({ "code": "cancelled", "message": "Stopped." }))).await;
                    return;
                }
                _ = tx.closed() => return, // the browser went away: dropping `run` stops the agent
            }
            if outcome.is_some() && final_event.is_some() {
                break;
            }
        }
        if outcome.is_none() {
            outcome = Some(run.await);
        }
        let claude_session = outcome.and_then(|o| o.ok()).and_then(|o| o.session);
        let session = claude_session.or(session_id);
        match final_event {
            Some(Event::Done { text }) => {
                if mode == Mode::Flow {
                    match map_prompt::parse_flow(&text) {
                        Some(f) => {
                            let steps: Vec<Value> = f
                                .steps
                                .iter()
                                .map(|s| json!({ "ref": s.id, "note": s.note }))
                                .collect();
                            let flow = json!({ "id": format!("ask-{}", random_id()), "title": f.title, "description": f.description, "steps": steps });
                            let _ = tx.send(ev("flow", flow)).await;
                        }
                        None => {
                            let _ = tx.send(ev("error", json!({ "code": "cli_error", "message": "The answer had no flow in it." }))).await;
                            return;
                        }
                    }
                } else {
                    let a = map_prompt::parse_answer(&text);
                    if !matches!(engine, Engine::Claude) {
                        if let Some(s) = &session {
                            let mut c = app.convos.lock().unwrap();
                            let turns = c.entry(s.clone()).or_default();
                            turns.push((
                                question.chars().take(500).collect(),
                                a.answer.chars().take(1500).collect(),
                            ));
                            let n = turns.len();
                            if n > 4 {
                                turns.drain(..n - 4);
                            }
                        }
                    }
                    let board = answer_board(&app, &a).await;
                    let mut board = board;
                    if let Some(s) = &session {
                        board["session"] = json!(s);
                    }
                    let _ = tx.send(ev("board", board)).await;
                }
                let _ = tx
                    .send(ev("done", json!({ "text": text, "session": session })))
                    .await;
            }
            Some(Event::Error(msg)) => {
                let _ = tx
                    .send(ev(
                        "error",
                        json!({ "code": wallplan_harness::fail_code(&msg), "message": msg }),
                    ))
                    .await;
            }
            _ => {
                let _ = tx.send(ev("error", json!({ "code": "cli_error", "message": "The agent stopped without answering." }))).await;
            }
        }
    });
    Ok(sse(rx))
}

/// The answer's items and steps with their cards (edits applied), and the links among them.
async fn answer_board(app: &Arc<App>, a: &map_prompt::Answer) -> Value {
    let a = a.clone();
    let res = with_store(app, move |s| {
        let mut refs = Vec::new();
        let mut items = Vec::new();
        for i in &a.items {
            let r = s.canon_ref(&i.id)?;
            let card = s.card_for(&r)?;
            refs.push(r.clone());
            items.push(json!({ "id": i.id, "ref": r, "note": i.note, "card": card }));
        }
        let mut steps = Vec::new();
        for i in &a.steps {
            let r = s.canon_ref(&i.id)?;
            steps.push(json!({ "id": i.id, "ref": r, "note": i.note }));
        }
        let links = s.links_among(&refs)?;
        let mut v = json!({ "title": a.title, "answer": a.answer, "items": items, "steps": steps, "followups": a.followups, "links": links });
        s.routes_out(&mut v)?;
        Ok(v)
    })
    .await;
    res.unwrap_or_else(
        |e| json!({ "title": "Answer", "answer": e.1, "items": [], "steps": [], "followups": [] }),
    )
}

fn sse(rx: mpsc::Receiver<SseEvent>) -> Response {
    let s = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|e| (Ok::<_, Infallible>(e), rx))
    });
    Sse::new(s)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}
