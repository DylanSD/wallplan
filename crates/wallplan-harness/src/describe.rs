//! `wallplan describe --run`: fill in a describe worksheet with an engine, standalone. The agent stays
//! read-only and replies with the descriptions as JSON; the caller writes `descriptions/<key>.json`.

use std::path::PathBuf;

use anyhow::{bail, Context};
use serde_json::{json, Map, Value};
use tokio::sync::mpsc::Sender;
use wallplan_core::model::{Described, Descriptions};

use crate::map_prompt::extract_json;
use crate::{ask_with, AskOptions, AskRequest, Engine, Event};

/// One worksheet: its key (`<node>` or `<node>--<part>`), its text, and the skeleton of what to fill in
/// (every file and route it covers, with names and descriptions so far).
#[derive(Debug, Clone)]
pub struct Worksheet {
    pub key: String,
    pub text: String,
    pub skeleton: Descriptions,
}

/// The rules the agent works by.
pub fn instructions(reads_code: bool) -> String {
    let mut l = vec![
        "You write the names and descriptions on an architecture map of a codebase: each file and HTTP route gets a short human-readable name (2-5 words, Title Case) and a one-sentence description of what it does today, in plain words for someone new to the code.",
        "The worksheet lists every file and route to describe, with what the scan knows: its doc comment, what it defines, imports, who uses it, and quoted code. Describe what the code really does, not what its name suggests; say plainly when something is a placeholder. Don't claim who runs or uses something beyond what the worksheet or the code shows.",
        "Entries marked REVIEW already have a description but their code changed: update it if the change matters.",
    ];
    if reads_code {
        l.push("Open a source file only when the worksheet leaves it unclear. Do not change any files.");
    } else {
        l.push("Work from the worksheet alone.");
    }
    l.push("Groups (a `groups` section, keyed by group ref) gather several files or folders on the map: name each in 1-4 plain words for what its members do together, and describe it in one sentence.");
    l.push("Reply with JSON only: {\"files\": {\"<path>\": {\"name\", \"description\"}}, \"routes\": {\"<METHOD /path>\": {\"name\", \"description\"}}, \"groups\": {\"<group ref>\": {\"name\", \"description\"}}}, with exactly the keys of the skeleton given.");
    l.join("\n")
}

/// The prompt: the worksheet, then the skeleton to fill in.
pub fn prompt(ws: &Worksheet) -> String {
    let skel = serde_json::to_string_pretty(&strip_review(&ws.skeleton)).unwrap_or_default();
    format!("{}\n\nFill in this skeleton (every \"description\"; improve every \"name\"):\n```json\n{skel}\n```", ws.text.trim())
}

fn strip_review(d: &Descriptions) -> Descriptions {
    let clean = |m: &std::collections::BTreeMap<String, Described>| m.iter().map(|(k, v)| (k.clone(), Described { review: None, ..v.clone() })).collect();
    Descriptions { files: clean(&d.files), routes: clean(&d.routes), groups: clean(&d.groups) }
}

/// A JSON Schema with exactly the skeleton's keys, so structured engines can't skip or invent entries.
pub fn schema(skel: &Descriptions) -> Value {
    let entry = json!({ "type": "object", "properties": { "name": { "type": "string" }, "description": { "type": "string" } }, "required": ["name", "description"] });
    let obj = |keys: Vec<&String>| {
        let props: Map<String, Value> = keys.iter().map(|k| (k.to_string(), entry.clone())).collect();
        json!({ "type": "object", "properties": props, "required": keys })
    };
    let mut props = Map::new();
    if !skel.files.is_empty() || (skel.routes.is_empty() && skel.groups.is_empty()) {
        props.insert("files".into(), obj(skel.files.keys().collect()));
    }
    if !skel.routes.is_empty() {
        props.insert("routes".into(), obj(skel.routes.keys().collect()));
    }
    if !skel.groups.is_empty() {
        props.insert("groups".into(), obj(skel.groups.keys().collect()));
    }
    let req: Vec<&String> = props.keys().collect();
    json!({ "type": "object", "properties": props, "required": req })
}

/// The descriptions in a reply: only the skeleton's keys, entries with a description, names kept from the
/// skeleton when the reply has none, and no `review` marks (the entry was looked at again).
pub fn parse(text: &str, skel: &Descriptions) -> anyhow::Result<Descriptions> {
    let v = extract_json(text).context("the reply has no JSON object")?;
    let pick = |section: &str, want: &std::collections::BTreeMap<String, Described>| {
        let mut out = std::collections::BTreeMap::new();
        let Some(got) = v.get(section).and_then(Value::as_object) else { return out };
        for (k, old) in want {
            let Some(e) = got.get(k) else { continue };
            let s = |f: &str| e.get(f).and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
            let description = s("description");
            if description.is_empty() {
                continue;
            }
            let name = Some(s("name")).filter(|n| !n.is_empty()).unwrap_or_else(|| old.name.clone());
            out.insert(k.clone(), Described { name, description, review: None });
        }
        out
    };
    let d = Descriptions { files: pick("files", &skel.files), routes: pick("routes", &skel.routes), groups: pick("groups", &skel.groups) };
    if d.files.is_empty() && d.routes.is_empty() && d.groups.is_empty() && !(skel.files.is_empty() && skel.routes.is_empty() && skel.groups.is_empty()) {
        bail!("the reply described none of the worksheet's files, routes or groups");
    }
    Ok(d)
}

/// `new` written over `existing`: entries the run filled in replace the old ones; the rest stay.
pub fn merge(existing: &Descriptions, new: &Descriptions) -> Descriptions {
    let mut d = existing.clone();
    d.files.extend(new.files.clone());
    d.routes.extend(new.routes.clone());
    d.groups.extend(new.groups.clone());
    d
}

/// Which skeleton entries the descriptions still leave empty.
pub fn missing(skel: &Descriptions, got: &Descriptions) -> Vec<String> {
    let f = skel.files.keys().filter(|k| got.files.get(*k).is_none_or(|e| e.description.is_empty()));
    let r = skel.routes.keys().filter(|k| got.routes.get(*k).is_none_or(|e| e.description.is_empty()));
    let g = skel.groups.keys().filter(|k| got.groups.get(*k).is_none_or(|e| e.description.is_empty()));
    f.chain(r).chain(g).cloned().collect()
}

/// Run one worksheet through `engine` (read-only, in `cwd`), streaming events to `tx`.
pub async fn run(engine: &Engine, ws: &Worksheet, cwd: impl Into<PathBuf>, model: Option<String>, tx: Sender<Event>) -> anyhow::Result<Descriptions> {
    let mut req = AskRequest::new(prompt(ws), cwd);
    req.system = Some(instructions(engine.reads_code()));
    req.model = model;
    let opts = AskOptions { schema: engine.structured().then(|| schema(&ws.skeleton)), ..AskOptions::default() };
    let out = ask_with(engine, req, &opts, tx).await?;
    parse(&out.text, &ws.skeleton)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skel() -> Descriptions {
        let mut d = Descriptions::default();
        d.files.insert("src/a.ts".into(), Described { name: "A".into(), description: String::new(), review: None });
        d.files.insert("src/b.ts".into(), Described { name: "B File".into(), description: "old".into(), review: Some("changed".into()) });
        d.routes.insert("GET /x".into(), Described::default());
        d
    }

    #[test]
    fn schema_has_exactly_the_keys() {
        let s = schema(&skel());
        assert_eq!(s["properties"]["files"]["required"], json!(["src/a.ts", "src/b.ts"]));
        assert_eq!(s["properties"]["routes"]["required"], json!(["GET /x"]));
        let strict = crate::map_prompt::strict(&s);
        assert_eq!(strict["properties"]["files"]["properties"]["src/a.ts"]["additionalProperties"], json!(false));
    }

    #[test]
    fn parse_keeps_only_the_skeleton() {
        let reply = r#"```json
{"files":{"src/a.ts":{"name":"Auth Helpers","description":"Signs users in."},"src/b.ts":{"description":"Now does B."},"src/evil.ts":{"name":"x","description":"y"}},
 "routes":{"GET /x":{"name":"List X","description":""}}}
```"#;
        let d = parse(reply, &skel()).unwrap();
        assert_eq!(d.files.len(), 2);
        assert_eq!(d.files["src/a.ts"].name, "Auth Helpers");
        assert_eq!(d.files["src/b.ts"].name, "B File");
        assert_eq!(d.files["src/b.ts"].review, None);
        assert!(d.routes.is_empty());
        assert_eq!(missing(&skel(), &d), vec!["GET /x".to_string()]);
        assert!(parse("{\"files\":{}}", &skel()).is_err());
        let p = prompt(&Worksheet { key: "web".into(), text: "# Worksheet web".into(), skeleton: skel() });
        assert!(p.starts_with("# Worksheet web") && !p.contains("review"));
    }
}
