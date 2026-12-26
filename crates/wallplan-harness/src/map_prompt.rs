//! Asking the map: the instructions an agent gets, the answer schema, and turning its reply into a board.
//! Ported from Floorplan's graph-query.js (`floorplanAskInstructions`, `FLOORPLAN_ANSWER_SCHEMA`, the flow
//! schema) and serve.mjs (`parseAnswer`, `strict`).
//!
//! Map refs: `n:<node>`, `f:<path>`, `r:<METHOD /path>`, `pkg:<dir>` (and `s:<path>#<n>` for exports when
//! the map gives them).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use wallplan_core::model::{GraphFile, GraphNode, GraphRoute};

use crate::{AskOptions, AskRequest, Engine};

/// What an answer looks like (JSON Schema), for every engine.
pub fn answer_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "title": { "type": "string", "description": "Short title for the answer view, at most 6 words." },
            "answer": { "type": "string", "description": "The answer in Markdown, at most ~180 words. Mention map items inline as [[id]]." },
            "items": { "type": "array", "description": "3-14 map items most relevant to the answer, most important first.", "items": { "type": "object", "properties": { "id": { "type": "string" }, "note": { "type": "string", "description": "Why this item matters here, at most 15 words." } }, "required": ["id", "note"] } },
            "steps": { "type": "array", "description": "Optional ordered walkthrough when the answer is a sequence (a request path, a data flow). Empty otherwise.", "items": { "type": "object", "properties": { "id": { "type": "string" }, "note": { "type": "string" } }, "required": ["id", "note"] } },
            "followups": { "type": "array", "description": "2-3 short follow-up questions the person might ask next.", "items": { "type": "string" } }
        },
        "required": ["title", "answer", "items"]
    })
}

/// A requested flow: an ordered walkthrough of map items (JSON Schema).
pub fn flow_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "title": { "type": "string", "description": "Short flow title, at most 6 words, e.g. \"Checkout to Stripe payment\"." },
            "description": { "type": "string", "description": "One sentence on what the flow shows." },
            "steps": { "type": "array", "description": "3-9 steps in the order things happen, each a map item and what happens there.", "items": { "type": "object", "properties": { "id": { "type": "string" }, "note": { "type": "string", "description": "What happens at this step, at most 18 words." } }, "required": ["id", "note"] } }
        },
        "required": ["title", "steps"]
    })
}

/// OpenAI structured outputs (Codex) and Anthropic structured outputs want every property required and
/// nothing extra; optional lists just come back empty.
pub fn strict(s: &Value) -> Value {
    match s {
        Value::Object(o) if o.get("type") == Some(&json!("object")) && o.get("properties").is_some_and(Value::is_object) => {
            let mut out = o.clone();
            let props = o["properties"].as_object().unwrap();
            out.insert("properties".into(), Value::Object(props.iter().map(|(k, v)| (k.clone(), strict(v))).collect()));
            out.insert("required".into(), Value::Array(props.keys().map(|k| json!(k)).collect()));
            out.insert("additionalProperties".into(), json!(false));
            Value::Object(out)
        }
        Value::Object(o) if o.get("type") == Some(&json!("array")) && o.contains_key("items") => {
            let mut out = o.clone();
            out.insert("items".into(), strict(&o["items"]));
            Value::Object(out)
        }
        v => v.clone(),
    }
}

/// What the instructions need to know about the map and the engine.
#[derive(Debug, Clone, Default)]
pub struct MapContext {
    pub project: String,
    /// `Some` for a blueprint (a planned system); the inner value is the document it was planned from.
    pub blueprint: Option<Option<String>>,
    /// The map lookup command the agent may run, e.g. `wallplan query`. None: it can't run one.
    pub query_cmd: Option<String>,
    /// The map in text ([`digest`]), for agents that can't query it.
    pub digest: Option<String>,
    /// The map folder, relative to the root (`wallplan` or `floorplan`).
    pub map_dir: String,
}

fn lookups(ctx: &MapContext, reads_code: bool) -> String {
    match (&ctx.query_cmd, &ctx.digest) {
        (Some(q), _) => format!(
            "Query the map from the shell: `{q} overview`, `{q} find \"<words>\" [--kind module|file|endpoint|symbol]`, `{q} show <id>`, `{q} path <fromId> <toId>`. Every result is JSON with ids. Start with the map; read or grep source files when you need specifics the map does not have."
        ),
        (None, Some(_)) if reads_code => "The map is summarised below. Start there; read, grep or list source files when you need specifics the map does not have.".into(),
        _ => "The map is summarised below. You cannot read source files, so answer from the map's names, descriptions, endpoints and connections, and say so when a question needs the code itself.".into(),
    }
}

fn with_digest(mut lines: Vec<String>, ctx: &MapContext) -> String {
    if ctx.query_cmd.is_none() {
        if let Some(d) = &ctx.digest {
            lines.push(String::new());
            lines.push("The map:".into());
            lines.push(d.clone());
        }
    }
    lines.join("\n")
}

/// Instructions for answering a question about the map.
pub fn ask_instructions(ctx: &MapContext, reads_code: bool) -> String {
    let mut l = vec![
        format!("You answer questions about the codebase \"{}\" for someone exploring an interactive architecture map of it.", ctx.project),
        "The map has cards for packages (ids pkg:<dir>), modules (n:...), files (f:<path>) and HTTP endpoints (r:<METHOD /path>), each with a human-readable name and description, connected by imports and HTTP calls.".into(),
        lookups(ctx, reads_code),
    ];
    if let Some(src) = &ctx.blueprint {
        let mut s = "This map is a blueprint: a plan of a system that hasn't been built yet, so its files don't exist.".to_string();
        if reads_code {
            s.push_str(&format!(" Instead of source files, read {}/plan.json", ctx.map_dir));
            if let Some(src) = src {
                s.push_str(&format!(" and {src} (what it was planned from)"));
            }
            s.push_str(" when you need more than the map.");
        }
        s.push_str(" Answer about what would be built and why, and say plainly when the plan doesn't cover something.");
        l.push(s);
    }
    l.extend(
        [
            "Use a few lookups, not dozens. Then reply with JSON only: {\"title\", \"answer\", \"items\", \"steps\", \"followups\"}.",
            "- answer: Markdown, at most ~180 words, plain and specific. Refer to map items inline as [[id]] (they become clickable).",
            "- items: the 3-14 cards that best show the answer, most important first, each with a note (at most 15 words) on its role.",
            "- steps: an ordered walkthrough when the answer is a sequence (a request path, a data flow); otherwise [].",
            "- followups: 2-3 short follow-up questions.",
            "Only use ids that the map gave you. Do not change any files.",
        ]
        .map(String::from),
    );
    with_digest(l, ctx)
}

/// Instructions for building a guided flow.
pub fn flow_instructions(ctx: &MapContext, reads_code: bool) -> String {
    let find = match &ctx.query_cmd {
        Some(q) => format!("Find the items with `{q} find \"<words>\"`, `{q} show <id>` and `{q} path <fromId> <toId>`; read source files when you need to confirm the order of events."),
        None => lookups(ctx, reads_code),
    };
    let l = vec![
        format!("You build guided flows for an interactive architecture map of the codebase \"{}\". A flow is an ordered walkthrough: each step is one map item (package pkg:..., module n:..., file f:..., endpoint r:...) and a note on what happens there.", ctx.project),
        find,
        "Trace what the person asks for from its trigger (a user action, webhook, cron job) to its final effect (database write, external call, response).".into(),
        "Use 3-9 steps. Prefer the most specific item that tells the story (an endpoint over its file, a file over its module), and make consecutive steps things that really call or import each other.".into(),
        "Reply with JSON only: {\"title\", \"description\", \"steps\": [{\"id\", \"note\"}]}. Only use ids the map gave you. Do not change any files.".into(),
    ];
    with_digest(l, ctx)
}

/// Which kind of request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Ask,
    Flow,
}

/// A ready-to-run request for `engine`: instructions as the system prompt, the schema where the engine can
/// enforce it, and the map query allowed where it can run one.
pub fn request(engine: &Engine, mode: Mode, ctx: &MapContext, question: &str, cwd: impl Into<PathBuf>) -> (AskRequest, AskOptions) {
    let mut ctx = ctx.clone();
    if !engine.runs_query() {
        ctx.query_cmd = None;
    }
    let reads_code = engine.reads_code();
    let (system, schema) = match mode {
        Mode::Ask => (ask_instructions(&ctx, reads_code), answer_schema()),
        Mode::Flow => (flow_instructions(&ctx, reads_code), flow_schema()),
    };
    let question: String = question.chars().take(4000).collect();
    let prompt = if matches!(engine, Engine::Codex) { format!("The question:\n{question}") } else { question };
    let mut req = AskRequest::new(prompt, cwd);
    req.system = Some(system);
    let opts = AskOptions { schema: engine.structured().then_some(schema), query_cmd: ctx.query_cmd.clone(), ..AskOptions::default() };
    (req, opts)
}

/// One card in an answer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Item {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub note: String,
}

/// An answer, ready to draw as a board.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Answer {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub answer: String,
    #[serde(default)]
    pub items: Vec<Item>,
    #[serde(default)]
    pub steps: Vec<Item>,
    #[serde(default)]
    pub followups: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// A flow, as the agent built it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct FlowAnswer {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub steps: Vec<Item>,
}

/// The JSON object in an agent's reply: the whole text, a fenced block, or the outermost braces.
pub fn extract_json(text: &str) -> Option<Value> {
    let t = text.trim();
    let mut cands: Vec<&str> = vec![t];
    if let Some(start) = t.find("```") {
        let after = &t[start + 3..];
        let after = after.strip_prefix("json").unwrap_or(after);
        if let Some(end) = after.find("```") {
            cands.push(&after[..end]);
        }
    }
    if let (Some(a), Some(b)) = (t.find('{'), t.rfind('}')) {
        if a < b {
            cands.push(&t[a..=b]);
        }
    }
    cands.into_iter().find_map(|c| serde_json::from_str::<Value>(c.trim()).ok().filter(Value::is_object))
}

/// An answer from the reply; plain text becomes the answer itself.
pub fn parse_answer(text: &str) -> Answer {
    if let Some(v) = extract_json(text) {
        if let Ok(mut a) = serde_json::from_value::<Answer>(lenient(v)) {
            if a.title.is_empty() {
                a.title = "Answer".into();
            }
            a.items.retain(|i| !i.id.is_empty());
            a.steps.retain(|i| !i.id.is_empty());
            return a;
        }
    }
    Answer { title: "Answer".into(), answer: text.trim().to_string(), ..Answer::default() }
}

/// A flow from the reply, if it has one.
pub fn parse_flow(text: &str) -> Option<FlowAnswer> {
    let mut f: FlowAnswer = serde_json::from_value(lenient(extract_json(text)?)).ok()?;
    f.steps.retain(|s| !s.id.is_empty());
    (!f.steps.is_empty()).then_some(f)
}

/// Drop fields of the wrong type, so one odd field doesn't lose the whole answer.
fn lenient(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        for k in ["title", "answer", "description"] {
            if o.get(k).is_some_and(|x| !x.is_string()) {
                o.remove(k);
            }
        }
        for k in ["items", "steps", "followups"] {
            match o.get_mut(k) {
                Some(Value::Array(a)) => a.retain(|x| if k == "followups" { x.is_string() } else { x.is_object() }),
                Some(_) => {
                    o.remove(k);
                }
                None => {}
            }
        }
        for k in ["items", "steps"] {
            if let Some(Value::Array(a)) = o.get_mut(k) {
                for it in a.iter_mut().filter_map(Value::as_object_mut) {
                    for f in ["id", "note"] {
                        if it.get(f).is_some_and(|x| !x.is_string()) {
                            it.remove(f);
                        }
                    }
                }
            }
        }
    }
    v
}

/// The map in text, for engines that can't query it: systems and modules with their summaries, endpoints,
/// then files with descriptions, until `max_chars`.
pub fn digest(project: &str, summary: &str, nodes: &[GraphNode], routes: &[GraphRoute], files: &[GraphFile], max_chars: usize) -> String {
    let mut out = String::new();
    let mut push = |out: &mut String, line: String| -> bool {
        if out.len() + line.len() + 1 > max_chars {
            return false;
        }
        out.push_str(&line);
        out.push('\n');
        true
    };
    push(&mut out, format!("Project: {project}{}", if summary.is_empty() { String::new() } else { format!(" — {summary}") }));
    push(&mut out, format!("{} files, {} endpoints, {} modules.", files.len(), routes.len(), nodes.len()));
    push(&mut out, "Modules (id kind: name — summary):".into());
    fn walk(nodes: &[GraphNode], parent: Option<&str>, depth: usize, out: &mut String, push: &mut dyn FnMut(&mut String, String) -> bool) -> bool {
        for n in nodes.iter().filter(|n| n.parent.as_deref() == parent) {
            let line = format!("{}- n:{} {}: {}{}", "  ".repeat(depth), n.id, n.kind, n.label, if n.summary.is_empty() { String::new() } else { format!(" — {}", n.summary) });
            if !push(out, line) || (depth < 6 && !walk(nodes, Some(&n.id), depth + 1, out, push)) {
                return false;
            }
        }
        true
    }
    if !walk(nodes, None, 0, &mut out, &mut push) {
        return out;
    }
    if !routes.is_empty() && push(&mut out, "Endpoints (id: name — description):".into()) {
        for r in routes {
            if !push(&mut out, format!("- r:{} {} in f:{}: {}{}", r.m, r.p, r.f, r.name, if r.d.is_empty() { String::new() } else { format!(" — {}", r.d) })) {
                return out;
            }
        }
    }
    if push(&mut out, "Files (id: name — description), largest first:".into()) {
        let mut fs: Vec<&GraphFile> = files.iter().collect();
        fs.sort_by_key(|a| std::cmp::Reverse(a.loc));
        for f in fs {
            if !push(&mut out, format!("- f:{} (n:{}): {}{}", f.p, f.n, f.name, if f.d.is_empty() { String::new() } else { format!(" — {}", f.d) })) {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_schema_requires_everything() {
        let s = strict(&answer_schema());
        assert_eq!(s["additionalProperties"], json!(false));
        assert_eq!(s["required"], json!(["title", "answer", "items", "steps", "followups"]));
        assert_eq!(s["properties"]["items"]["items"]["additionalProperties"], json!(false));
    }

    #[test]
    fn parses_answers() {
        let a = parse_answer(r#"{"title":"Login","answer":"See [[n:auth]]","items":[{"id":"n:auth","note":"does it"}],"followups":["why?"]}"#);
        assert_eq!(a.title, "Login");
        assert_eq!(a.items[0].id, "n:auth");
        let fenced = parse_answer("Here you go:\n```json\n{\"title\":\"T\",\"answer\":\"A\",\"items\":[]}\n```\n");
        assert_eq!(fenced.title, "T");
        let braces = parse_answer("prefix {\"answer\":\"x\",\"items\":[{\"id\":5},{\"id\":\"f:a\",\"note\":\"n\"}],\"steps\":\"bad\"} suffix");
        assert_eq!(braces.title, "Answer");
        assert_eq!(braces.items.len(), 1);
        let plain = parse_answer("just words");
        assert_eq!(plain, Answer { title: "Answer".into(), answer: "just words".into(), ..Answer::default() });
        assert!(parse_flow("{\"title\":\"x\",\"steps\":[]}").is_none());
        assert_eq!(parse_flow("{\"title\":\"x\",\"steps\":[{\"id\":\"n:a\",\"note\":\"b\"}]}").unwrap().steps.len(), 1);
    }

    #[test]
    fn instructions_follow_the_engine() {
        let ctx = MapContext { project: "shop".into(), query_cmd: Some("wallplan query".into()), digest: Some("Project: shop".into()), map_dir: "wallplan".into(), ..Default::default() };
        let (req, opts) = request(&Engine::Claude, Mode::Ask, &ctx, "how does login work?", "/repo");
        let sys = req.system.unwrap();
        assert!(sys.contains("`wallplan query find"));
        assert!(!sys.contains("The map:"));
        assert!(opts.schema.is_some());
        assert_eq!(opts.query_cmd.as_deref(), Some("wallplan query"));

        let (req, opts) = request(&Engine::Pi, Mode::Ask, &ctx, "q", "/repo");
        let sys = req.system.unwrap();
        assert!(sys.contains("The map:\nProject: shop"));
        assert!(sys.contains("read, grep or list source files"));
        assert!(opts.schema.is_none() && opts.query_cmd.is_none());

        let api = Engine::Api { provider: "anthropic".into(), model: "m".into() };
        let (req, _) = request(&api, Mode::Flow, &ctx, "q", "/repo");
        assert!(req.system.unwrap().contains("You cannot read source files"));
        let (req, _) = request(&Engine::Codex, Mode::Ask, &ctx, "q", "/repo");
        assert!(req.prompt.starts_with("The question:\n"));
    }

    #[test]
    fn digest_is_capped() {
        let nodes = vec![
            GraphNode { id: "web".into(), label: "Web".into(), kind: "ui".into(), summary: "The site".into(), ..Default::default() },
            GraphNode { id: "web/auth".into(), parent: Some("web".into()), label: "Auth".into(), kind: "feature".into(), ..Default::default() },
        ];
        let files: Vec<GraphFile> = (0..100).map(|i| GraphFile { p: format!("src/f{i}.ts"), n: "web".into(), loc: i, name: format!("F{i}"), ..Default::default() }).collect();
        let d = digest("shop", "", &nodes, &[], &files, 400);
        assert!(d.len() <= 400);
        assert!(d.contains("- n:web ui: Web — The site\n  - n:web/auth feature: Auth"));
        assert!(d.contains("f:src/f99.ts"));
    }
}
