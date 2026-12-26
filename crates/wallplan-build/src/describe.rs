//! Describe: turn the built graph into per-module worksheets that a person, an agent or several agents in
//! parallel use to write a name and a one-line description for every file and route, plus a skeleton
//! `descriptions/<key>.json` for each. Port of Floorplan's describe.mjs.

use crate::build::BuildOptions;
use crate::names::{fallback_file_name, fallback_route_name, route_key};
use crate::util::{fmt_num, line_of, line_starts, read_json};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::LazyLock;
use wallplan_core::model::{Graph, GraphFile, GraphRoute, Scan, ScanFile};

#[derive(Debug, Clone)]
pub struct DescribeOptions {
    /// include entries that already have descriptions
    pub all: bool,
    /// files per worksheet before it is split into parts
    pub max_files: usize,
}
impl Default for DescribeOptions {
    fn default() -> Self {
        DescribeOptions { all: false, max_files: 40 }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Worksheet {
    pub key: String,
    pub node: String,
    pub node_id: String,
    pub part: Option<usize>,
    pub parts: usize,
    pub files: usize,
    pub routes: usize,
    /// groups of the grouped view to name (the `groups` worksheets)
    pub groups: usize,
    pub loc: u64,
    pub worksheet: String,
    pub descriptions: String,
}

#[derive(Debug, Clone, Default)]
pub struct DescribeOutput {
    pub worksheets: Vec<Worksheet>,
    pub report: String,
    /// `floorplan/describe-result@1`
    pub result: Value,
}

const ROUTE_LINES: usize = 12;
const FILE_LINES: usize = 20;
const LINE_CHARS: usize = 160;
const WORKSHEET_LINES: usize = 120;
const PATHS: usize = 4;

static NEVER_QUOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(^|/)\.env(\.|$)|(^|/)\.(npmrc|netrc|pgpass|pypirc)$|\.(pem|key|p12|pfx|jks|keystore|crt|cer|tfvars)$|(^|/)(id_(rsa|dsa|ecdsa|ed25519)|credentials?\.json|client_secret[^/]*\.json|service[-_]?account[^/]*\.json)$|secret").unwrap());
static PY_DECORATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*@").unwrap());
static PY_DEF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(async\s+)?def\s").unwrap());
static PY_COLON_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r":\s*(#.*)?$").unwrap());
static STRINGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`"#).unwrap());
static LINE_COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"//.*$|#.*$").unwrap());
static UPPER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z]+$").unwrap());
static FILE_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_@.\-/]{0,300}[A-Za-z0-9_-]\.(?:py|js|mjs|cjs|ts|tsx|jsx|sh|bash|rb|go|php|ps1|pl|java|kt|rs|sql|swift|dart|cs)(?-u:\b)").unwrap());
static PY_MODULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bpython[\d.]*\s+(?:-\w+\s+)*-m\s+([A-Za-z_][\w.]*)").unwrap());

fn indent(l: &str) -> usize {
    l.len() - l.trim_start().len()
}

/// The declaration that starts on 0-based line `start`: decorators, signature and body, up to `limit`.
fn block_end(lines: &[&str], start: usize, lang: &str, limit: usize) -> usize {
    if lang == "python" && PY_DECORATOR.is_match(lines[start]) {
        let mut d = start;
        while d < limit.min(start + 15) && !PY_DEF.is_match(lines[d]) {
            d += 1;
        }
        if d < limit && d < start + 15 {
            let ind = indent(lines[d]);
            let mut i = d;
            while i < limit && !PY_COLON_END.is_match(lines[i]) {
                i += 1;
            }
            i += 1;
            while i < limit && (lines[i].trim().is_empty() || indent(lines[i]) > ind) {
                i += 1;
            }
            while i > start + 1 && lines[i - 1].trim().is_empty() {
                i -= 1;
            }
            return i;
        }
    }
    let mut depth: i64 = 0;
    let mut opened = false;
    for (i, line) in lines.iter().enumerate().take(limit).skip(start) {
        let code = STRINGS.replace_all(line, "\"\"");
        let code = LINE_COMMENT.replace(&code, "");
        for c in code.chars() {
            match c {
                '(' | '[' | '{' => {
                    depth += 1;
                    if c == '{' {
                        opened = true;
                    }
                }
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            }
        }
        let t = line.trim();
        if depth <= 0 && !t.is_empty() && !t.starts_with('@') && (opened || t.ends_with([';', ')', ','])) {
            return i + 1;
        }
    }
    limit
}

#[derive(Clone)]
struct Excerpt {
    from: usize,
    to: usize,
    lines: Vec<String>,
}

/// Lines start..end (0-based, exclusive) as a quotable excerpt: dedented, long lines cut, at most `max`.
fn excerpt(lines: &[&str], start: usize, end: usize, max: usize) -> Option<Excerpt> {
    let mut body: Vec<&str> = lines[start..end.min(lines.len())].to_vec();
    while body.last().is_some_and(|l| l.trim().is_empty()) {
        body.pop();
    }
    if body.is_empty() || body.iter().any(|l| l.chars().count() > 400) {
        return None; // minified or generated: not worth quoting
    }
    let more = body.len().saturating_sub(max);
    body.truncate(max);
    let ind = body.iter().filter(|l| !l.trim().is_empty()).map(|l| indent(l)).min().unwrap_or(0);
    let mut out: Vec<String> = body
        .iter()
        .map(|l| {
            let l = l.get(ind.min(l.len())..).unwrap_or(l);
            if l.chars().count() > LINE_CHARS {
                format!("{} …", l.chars().take(LINE_CHARS).collect::<String>())
            } else {
                l.to_string()
            }
        })
        .collect();
    if more > 0 {
        out.push(format!("… ({more} more line{})", if more > 1 { "s" } else { "" }));
    }
    Some(Excerpt { from: start + 1, to: start + (end - start).min(max), lines: out })
}

#[derive(Clone)]
struct Quote {
    kind: &'static str,
    key: Option<String>,
    name: Option<String>,
    same: bool,
    skip: bool,
    ex: Option<Excerpt>,
}

fn fence(lines: &[String]) -> Vec<String> {
    let f = if lines.iter().any(|l| l.contains("```")) { "~~~" } else { "```" };
    std::iter::once(f.to_string()).chain(lines.iter().cloned()).chain(std::iter::once(f.to_string())).collect()
}

/// Write worksheets for the files and routes of `graph` still missing descriptions (or all, with `all`).
pub fn describe_worksheets(opts: &BuildOptions, d: &DescribeOptions, graph: &Graph, scan: Option<&Scan>) -> anyhow::Result<DescribeOutput> {
    let map_name = opts.map_dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "wallplan".into());
    let ws_dir = opts.map_dir.join(".cache").join("worksheets");
    let desc_dir = opts.map_dir.join("descriptions");
    fs::create_dir_all(&ws_dir)?;
    fs::create_dir_all(&desc_dir)?;
    for e in fs::read_dir(&ws_dir)?.flatten() {
        let _ = fs::remove_file(e.path());
    }
    let rel = |p: &std::path::Path| p.strip_prefix(&opts.root).unwrap_or(p).to_string_lossy().replace('\\', "/");
    let max_files = d.max_files.max(1);
    let nodes: HashMap<&str, &wallplan_core::model::GraphNode> = graph.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let file_by_path: HashMap<&str, &GraphFile> = graph.files.iter().map(|f| (f.p.as_str(), f)).collect();
    let label = |id: &str| nodes.get(id).map(|n| n.label.clone()).unwrap_or_else(|| id.to_string());
    let audience = if graph.meta.audience == "developers" { "developers" } else { "everyone" };
    let style = if audience == "developers" {
        "technical style for engineers: name the frameworks, patterns and mechanics where they help."
    } else {
        "plain language for a non-technical owner: what it does for the business or its users, in everyday words, still specific. No jargon (endpoint, ORM, blueprint, webhook, worker…): the path and method/URL are already shown next to it. See \"Plain language\" in references/writing-descriptions.md."
    };

    // file -> neighbours, summarised by owning node
    let mut uses_of: HashMap<String, Vec<(String, usize)>> = HashMap::new();
    let mut used_by: HashMap<String, Vec<(String, usize)>> = HashMap::new();
    let bump = |m: &mut HashMap<String, Vec<(String, usize)>>, k: &str, v: String| {
        let e = m.entry(k.to_string()).or_default();
        match e.iter_mut().find(|(x, _)| *x == v) {
            Some((_, c)) => *c += 1,
            None => e.push((v, 1)),
        }
    };
    for l in &graph.links {
        let Some(a) = l.a.strip_prefix("f:") else { continue };
        let b_node = match l.b.strip_prefix("f:") {
            Some(b) => file_by_path.get(b).map(|f| f.n.clone()),
            None => Some(l.b.split_once(':').map(|x| x.1).unwrap_or(&l.b).to_string()),
        };
        if let Some(bn) = b_node {
            bump(&mut uses_of, a, label(&bn));
        }
        if let Some(b) = l.b.strip_prefix("f:") {
            if let Some(af) = file_by_path.get(a) {
                bump(&mut used_by, b, label(&af.n));
            }
        }
    }
    let top = |m: Option<&Vec<(String, usize)>>| -> String {
        let Some(m) = m else { return String::new() };
        let mut v = m.clone();
        v.sort_by_key(|x| std::cmp::Reverse(x.1));
        v.iter().take(5).map(|(k, c)| if *c > 1 { format!("{k} ×{c}") } else { k.clone() }).collect::<Vec<_>>().join(", ")
    };
    let mut routes_by_file: HashMap<&str, Vec<&GraphRoute>> = HashMap::new();
    for r in &graph.routes {
        routes_by_file.entry(&r.f).or_default().push(r);
    }
    let needs = |f: &GraphFile| d.all || f.auto || f.review.is_some();
    let route_needs = |r: &GraphRoute| d.all || r.auto || r.review.is_some();
    let mut by_node: Vec<(String, Vec<&GraphFile>)> = vec![];
    for f in &graph.files {
        let rs = routes_by_file.get(f.p.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        if !needs(f) && !rs.iter().any(|r| route_needs(r)) {
            continue;
        }
        match by_node.iter_mut().find(|(n, _)| *n == f.n) {
            Some((_, v)) => v.push(f),
            None => by_node.push((f.n.clone(), vec![f])),
        }
    }

    let scan_files: Vec<&ScanFile> = scan.map(|s| s.files.iter().collect()).unwrap_or_default();
    let scan_info: HashMap<&str, &ScanFile> = scan_files.iter().map(|f| (f.path.as_str(), *f)).collect();
    let readable = |f: &ScanFile| !f.too_large && !NEVER_QUOTE.is_match(&f.path) && f.bytes <= 512 * 1024;
    let mut sources: HashMap<String, Option<String>> = HashMap::new();
    let mut source = |p: &str| -> Option<String> {
        if let Some(s) = sources.get(p) {
            return s.clone();
        }
        let info = scan_info.get(p);
        let text = info
            .filter(|i| i.category == "code" && readable(i))
            .and_then(|_| fs::read_to_string(opts.root.join(p)).ok())
            .filter(|t| !t.contains('\0'))
            .map(|t| wallplan_health::mask_secrets(&t.replace("\r\n", "\n").replace('\r', "\n"), Some(p)));
        sources.insert(p.to_string(), text.clone());
        text
    };

    // who imports, requests or names each file the worksheets list
    let listed: HashSet<&str> = by_node.iter().flat_map(|(_, v)| v.iter().map(|f| f.p.as_str())).collect();
    let mut importers: HashMap<String, Vec<String>> = HashMap::new();
    let mut requesters: HashMap<String, Vec<(String, Vec<String>)>> = HashMap::new();
    let mut mentions: HashMap<String, Vec<(String, usize)>> = HashMap::new();
    for l in &graph.links {
        let (Some(a), Some(b)) = (l.a.strip_prefix("f:"), l.b.strip_prefix("f:")) else { continue };
        if !listed.contains(b) {
            continue;
        }
        if l.k == "import" {
            let e = importers.entry(b.into()).or_default();
            if !e.iter().any(|x| x == a) {
                e.push(a.into());
            }
        }
        if l.k == "http" {
            let e = requesters.entry(b.into()).or_default();
            if !e.iter().any(|x| x.0 == a) {
                e.push((a.into(), l.labels.clone().unwrap_or_default()));
            }
        }
    }
    if !listed.is_empty() && graph.meta.blueprint.is_none() {
        let mut by_base: HashMap<&str, Vec<&str>> = HashMap::new();
        for f in &scan_files {
            by_base.entry(f.path.rsplit('/').next().unwrap_or(&f.path)).or_default().push(&f.path);
        }
        let resolve = |token: &str, from: &str| -> Option<String> {
            let mut t = token;
            while let Some(r) = t.strip_prefix("./") {
                t = r;
            }
            let cands = by_base.get(t.rsplit('/').next().unwrap_or(t)).cloned().unwrap_or_default();
            let joined = normalize(&format!("{}/{t}", crate::names::dirname(from)));
            if cands.iter().any(|c| *c == joined) {
                return Some(joined);
            }
            let mut tail = t;
            while let Some(r) = tail.strip_prefix("../") {
                tail = r;
            }
            if tail.contains('/') {
                let m: Vec<&&str> = cands.iter().filter(|c| **c == tail || c.ends_with(&format!("/{tail}"))).collect();
                return (m.len() == 1).then(|| m[0].to_string());
            }
            (cands.len() == 1).then(|| cands[0].to_string())
        };
        let in_class = |c: char| c.is_ascii_alphanumeric() || "_@.-/".contains(c);
        for f in &scan_files {
            if (f.category != "code" && f.category != "config") || !readable(f) {
                continue;
            }
            let Ok(text) = fs::read_to_string(opts.root.join(&f.path)) else { continue };
            let mut hits: Vec<(String, usize)> = vec![];
            let mut last_end = 0;
            let mut prev: Option<char> = None;
            for (i, c) in text.char_indices() {
                let start_here = in_class(c) && !prev.is_some_and(in_class) && i >= last_end;
                prev = Some(c);
                if !start_here {
                    continue;
                }
                if let Some(m) = FILE_TOKEN.find(&text[i..]) {
                    hits.push((m.as_str().to_string(), i));
                    last_end = i + m.end();
                }
            }
            for m in PY_MODULE.captures_iter(&text) {
                hits.push((m[1].replace('.', "/") + ".py", m.get(0).unwrap().start()));
            }
            let starts = line_starts(&text);
            for (token, at) in hits {
                let Some(target) = resolve(&token, &f.path) else { continue };
                if target == f.path || !listed.contains(target.as_str()) || importers.get(&target).is_some_and(|v| v.contains(&f.path)) {
                    continue;
                }
                let e = mentions.entry(target).or_default();
                if !e.iter().any(|x| x.0 == f.path) {
                    e.push((f.path.clone(), line_of(&starts, at)));
                }
            }
        }
    }
    fn path_list<T>(v: Option<&Vec<T>>, fmt: impl Fn(&T) -> String) -> String {
        let Some(v) = v else { return String::new() };
        let s = v.iter().take(PATHS).map(fmt).collect::<Vec<_>>().join(", ");
        if v.len() > PATHS {
            format!("{s}, +{} more", v.len() - PATHS)
        } else {
            s
        }
    }

    let mut index: Vec<Worksheet> = vec![];
    for (nid, mut list) in by_node {
        list.sort_by(|a, b| a.p.cmp(&b.p));
        let mut chunks: Vec<Vec<&GraphFile>> = vec![vec![]];
        let mut routes_in_chunk = 0;
        for f in list {
            let nr = routes_by_file.get(f.p.as_str()).map_or(0, Vec::len);
            let cur = chunks.last().unwrap();
            if !cur.is_empty() && (cur.len() >= max_files || routes_in_chunk + nr > 100) {
                chunks.push(vec![]);
                routes_in_chunk = 0;
            }
            chunks.last_mut().unwrap().push(f);
            routes_in_chunk += nr;
        }
        let parts = chunks.len();
        for (i, chunk) in chunks.iter().enumerate() {
            let key = if parts > 1 { format!("{nid}--{}", i + 1) } else { nid.clone() };
            let desc_file = desc_dir.join(format!("{key}.json"));
            let n = nodes.get(nid.as_str());
            let mut out: Vec<String> = vec![];
            out.push(format!("# Worksheet {key}: {}{}", n.map_or(nid.as_str(), |n| n.label.as_str()), if parts > 1 { format!(" (part {}/{parts})", i + 1) } else { String::new() }));
            out.push(format!("Audience: {audience}. Write in {style}"));
            if let Some(s) = n.map(|n| &n.summary).filter(|s| !s.is_empty()) {
                out.push(format!("Module: {s}"));
            }
            out.push(format!("Write to: {map_name}/descriptions/{key}.json (a skeleton is already there; fill in every \"description\", improve every \"name\")."));
            out.push("Entries marked REVIEW already have a description but their code changed: update name/description if the change matters, then delete the \"review\" field. Entries not listed here are fine; leave them alone.".into());

            // the code to quote: endpoints first, then very short files, within the cap
            let mut quotes: Vec<Vec<Quote>> = chunk.iter().map(|f| quotes_for(f, &mut source, &routes_by_file, d.all, needs(f))).collect();
            let mut budget = WORKSHEET_LINES;
            let mut skipped: HashSet<usize> = HashSet::new();
            for kinds in [&["route", "handler"][..], &["file"][..]] {
                for (fi, qs) in quotes.iter_mut().enumerate() {
                    for q in qs.iter_mut() {
                        if !kinds.contains(&q.kind) || q.same {
                            continue;
                        }
                        let n = q.ex.as_ref().map_or(0, |e| e.lines.len());
                        if n <= budget {
                            budget -= n;
                        } else {
                            q.skip = true;
                            skipped.insert(fi);
                        }
                    }
                }
            }
            let any_quoted = quotes.iter().any(|qs| qs.iter().any(|q| q.ex.is_some() && !q.skip));
            out.push(format!("Say what each thing does today (\"Say what it does today\" in references/writing-descriptions.md). Code quoted under an entry is what it really does: describe that, not what its name suggests, and say plainly when it is a placeholder. \"imported by\", \"sent web requests by\" and \"named in\" list every file the scan saw using it; don't say who or what runs or uses something beyond that unless its own code shows it.{}", if any_quoted { " Values that might be secret are shown as «hidden»." } else { "" }));
            out.push(String::new());
            let mut route_count = 0;
            for (fi, f) in chunk.iter().enumerate() {
                let qs = &quotes[fi];
                let show = |q: &Quote, title: String, out: &mut Vec<String>| {
                    if q.same {
                        out.push("  code: the same lines as the endpoint above".into());
                    } else if !q.skip {
                        if let Some(ex) = &q.ex {
                            out.push(format!("  {title}:"));
                            out.extend(fence(&ex.lines));
                        }
                    }
                };
                let mark = if f.review.is_some() { "  REVIEW" } else if !needs(f) { "  (already described; only its routes need work)" } else { "" };
                out.push(format!("## {}  ({} loc, {}){mark}", f.p, fmt_num(f.loc), f.l));
                if let Some(r) = &f.review {
                    out.push(format!("current: {} — {}\nchanged: {r}", f.name, f.d));
                }
                if let Some(doc) = &f.doc {
                    out.push(format!("doc: {doc}"));
                }
                if let Some(s) = f.s.as_ref().filter(|s| !s.is_empty()) {
                    let syms: Vec<String> = s.iter().take(12).map(|s| format!("{}{}{}", s.0, if s.1 == "function" { "()" } else { "" }, if s.4.is_empty() { String::new() } else { format!(" ({})", s.4) })).collect();
                    out.push(format!("defines: {}{}", syms.join("; "), if s.len() > 12 { format!("; … +{}", s.len() - 12) } else { String::new() }));
                }
                let (u, b) = (top(uses_of.get(&f.p)), top(used_by.get(&f.p)));
                if !u.is_empty() {
                    out.push(format!("uses: {u}"));
                }
                if !b.is_empty() {
                    out.push(format!("used by: {b}"));
                }
                let (imp, req, named) = (importers.get(&f.p), requesters.get(&f.p), mentions.get(&f.p));
                if imp.is_some() {
                    out.push(format!("imported by: {}", path_list(imp, |v| v.clone())));
                }
                if req.is_some() {
                    out.push(format!("sent web requests by: {}", path_list(req, |(from, what)| if what.is_empty() { from.clone() } else { format!("{from} ({})", what.iter().take(2).cloned().collect::<Vec<_>>().join(", ")) })));
                }
                if named.is_some() {
                    out.push(format!("named in: {}", path_list(named, |(from, line)| format!("{from} line {line}"))));
                }
                let frs = routes_by_file.get(f.p.as_str()).cloned().unwrap_or_default();
                if imp.is_none() && req.is_none() && named.is_none() && frs.is_empty() && needs(f) {
                    out.push("imported by: nothing (no file imports it, sends it web requests or names it)".into());
                }
                if let Some(q) = qs.iter().find(|q| q.kind == "file") {
                    let n = q.ex.as_ref().map_or(0, |e| e.lines.len());
                    show(q, format!("code (the whole file, {n} line{})", if n > 1 { "s" } else { "" }), &mut out);
                }
                for r in &frs {
                    route_count += 1;
                    let mark = match (&r.review, r.auto) {
                        (Some(rv), _) => format!("  REVIEW ({rv}); current: {} — {}", r.name, r.d),
                        (None, true) => "  NEW".into(),
                        _ => "  (described)".into(),
                    };
                    let key = route_key(&r.m, &r.p);
                    out.push(format!("route: {key}  handler {}{}{mark}", r.h.as_deref().unwrap_or("?"), r.doc.as_ref().map(|d| format!(" ({d})")).unwrap_or_default()));
                    for q in qs.iter().filter(|q| q.key.as_deref() == Some(key.as_str())) {
                        let title = match (&q.ex, q.kind) {
                            (Some(ex), "handler") => format!("its handler {}, line {}", q.name.clone().unwrap_or_default(), ex.from),
                            (Some(ex), _) => format!("code, line {}{}", ex.from, if ex.to > ex.from { format!("-{}", ex.to) } else { String::new() }),
                            (None, _) => String::new(),
                        };
                        show(q, title, &mut out);
                    }
                }
                if skipped.contains(&fi) {
                    out.push("  (code not quoted: this worksheet already quotes as much as it holds. Open the file if the digest leaves it unclear.)".into());
                }
                out.push(String::new());
            }
            let ws_file = ws_dir.join(format!("{key}.md"));
            fs::write(&ws_file, out.join("\n"))?;

            // skeleton: keep anything already written, add missing keys
            let existing = read_json(&desc_file).ok().filter(Value::is_object).unwrap_or_else(|| json!({}));
            let obj = |v: Option<&Value>| v.and_then(Value::as_object).cloned().unwrap_or_default();
            let mut files: Map<String, Value> = obj(existing.get("files"));
            let mut routes: Map<String, Value> = obj(existing.get("routes"));
            for f in chunk {
                if !files.get(&f.p).is_some_and(|v| !v.is_null()) {
                    files.insert(f.p.clone(), json!({ "name": if f.auto { fallback_file_name(&f.p) } else { f.name.clone() }, "description": if f.auto { "" } else { &f.d } }));
                }
                for r in routes_by_file.get(f.p.as_str()).into_iter().flatten() {
                    let k = route_key(&r.m, &r.p);
                    if !routes.get(&k).is_some_and(|v| !v.is_null()) {
                        routes.insert(k, json!({ "name": if r.auto { fallback_route_name(&r.m, &r.p, r.h.as_deref()) } else { r.name.clone() }, "description": if r.auto { "" } else { &r.d } }));
                    }
                }
            }
            let mut skel = Map::new();
            skel.insert("files".into(), Value::Object(files));
            if !routes.is_empty() {
                skel.insert("routes".into(), Value::Object(routes));
            }
            fs::write(&desc_file, serde_json::to_string_pretty(&Value::Object(skel))? + "\n")?;
            index.push(Worksheet {
                key: key.clone(),
                node: n.map_or(nid.clone(), |n| n.label.clone()),
                node_id: nid.clone(),
                part: (parts > 1).then_some(i + 1),
                parts,
                files: chunk.len(),
                routes: route_count,
                groups: 0,
                loc: chunk.iter().map(|f| f.loc).sum(),
                worksheet: rel(&ws_file),
                descriptions: rel(&desc_file),
            });
        }
    }

    // ---------- groups of the grouped view: a name and a sentence each ----------
    {
        let tree = &graph.tree;
        let by_ref: HashMap<&str, &wallplan_core::model::TreeItem> = tree.iter().map(|t| (t.reference.as_str(), t)).collect();
        let mut kids: HashMap<&str, Vec<&wallplan_core::model::TreeItem>> = HashMap::new();
        for t in tree {
            if let Some(p) = &t.parent {
                kids.entry(p.as_str()).or_default().push(t);
            }
        }
        let depth = |t: &wallplan_core::model::TreeItem| {
            let mut d = 0;
            let mut p = t.parent.as_deref();
            while let Some(x) = p {
                d += 1;
                p = by_ref.get(x).and_then(|t| t.parent.as_deref());
            }
            d
        };
        let mut groups: Vec<(usize, &wallplan_core::model::TreeItem)> = tree
            .iter()
            .filter(|t| t.kind == "group" && (d.all || t.style.as_deref() != Some("named")))
            .map(|t| (depth(t), t))
            .collect();
        // the top of the map first: those are seen most
        groups.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.reference.cmp(&b.1.reference)));
        let chunks: Vec<&[(usize, &wallplan_core::model::TreeItem)]> = groups.chunks(max_files).collect();
        let parts = chunks.len();
        for (i, chunk) in chunks.iter().enumerate() {
            let key = if parts > 1 { format!("groups--{}", i + 1) } else { "groups".to_string() };
            let desc_file = desc_dir.join(format!("{key}.json"));
            let mut out: Vec<String> = vec![];
            out.push(format!("# Worksheet {key}: groups on the map{}", if parts > 1 { format!(" (part {}/{parts})", i + 1) } else { String::new() }));
            out.push(format!("Audience: {audience}. Write in {style}"));
            out.push(format!("Write to: {map_name}/descriptions/{key}.json (a skeleton is already there; fill in every \"description\", improve every \"name\")."));
            out.push("The map never shows more than a few things at a time, so it gathers files, folders and parts that belong together into groups. Name each group in 1-4 plain words for what its members do together (not a list of them), and say in one sentence what the group is for. The name is shown on the card instead of the made-up one.".into());
            out.push(String::new());
            for (_, g) in chunk.iter() {
                let mut trail = vec![];
                let mut p = g.parent.as_deref();
                while let Some(x) = p {
                    if let Some(t) = by_ref.get(x) {
                        if t.kind != "root" {
                            trail.push(t.label.clone());
                        }
                        p = t.parent.as_deref();
                    } else {
                        break;
                    }
                }
                trail.reverse();
                out.push(format!("## {}", g.reference));
                out.push(format!("now called: {} ({})", g.label, g.summary));
                if !trail.is_empty() {
                    out.push(format!("inside: {}", trail.join(" › ")));
                }
                out.push("holds:".into());
                let members = kids.get(g.reference.as_str()).cloned().unwrap_or_default();
                for m in members.iter().take(12) {
                    let what = match m.kind.as_str() {
                        "file" => {
                            let f = m.reference.strip_prefix("f:").and_then(|p| file_by_path.get(p));
                            match f {
                                Some(f) if !f.d.is_empty() => format!("{} — {}", f.p, f.d),
                                Some(f) => f.p.clone(),
                                None => m.label.clone(),
                            }
                        }
                        "group" => format!("a group, now called {} ({})", m.label, m.summary),
                        k => format!("{k} {}{}", m.label, if m.summary.is_empty() { String::new() } else { format!(" — {}", m.summary) }),
                    };
                    out.push(format!("  - {what}"));
                }
                if members.len() > 12 {
                    out.push(format!("  - … and {} more", members.len() - 12));
                }
                out.push(String::new());
            }
            let ws_file = ws_dir.join(format!("{key}.md"));
            fs::write(&ws_file, out.join("\n"))?;
            let existing = read_json(&desc_file).ok().filter(Value::is_object).unwrap_or_else(|| json!({}));
            let mut gm: Map<String, Value> = existing.get("groups").and_then(Value::as_object).cloned().unwrap_or_default();
            for (_, g) in chunk.iter() {
                if !gm.get(&g.reference).is_some_and(|v| !v.is_null()) {
                    gm.insert(g.reference.clone(), json!({ "name": g.label, "description": "" }));
                }
            }
            fs::write(&desc_file, serde_json::to_string_pretty(&json!({ "groups": gm }))? + "\n")?;
            index.push(Worksheet {
                key: key.clone(),
                node: "Groups on the map".into(),
                node_id: String::new(),
                part: (parts > 1).then_some(i + 1),
                parts,
                files: 0,
                routes: 0,
                groups: chunk.len(),
                loc: chunk.iter().map(|(_, g)| g.loc).sum(),
                worksheet: rel(&ws_file),
                descriptions: rel(&desc_file),
            });
        }
    }

    index.sort_by(|a, b| b.files.cmp(&a.files).then_with(|| a.key.cmp(&b.key)));
    let (tf, tr) = index.iter().fold((0, 0), |(f, r), w| (f + w.files, r + w.routes));
    let tg: usize = index.iter().map(|w| w.groups).sum();
    let result = json!({
        "schema": "floorplan/describe-result@1", "ok": true, "nothingToDo": index.is_empty(), "audience": audience,
        "style": format!("Audience: {audience}. Write in {style}"),
        "worksheetsDir": rel(&ws_dir), "descriptionsDir": rel(&desc_dir),
        "totals": { "worksheets": index.len(), "files": tf, "routes": tr, "groups": tg },
        "worksheets": index,
    });
    let mut report: Vec<String> = vec![];
    if index.is_empty() {
        report.push("✓ Every file and route already has a description. Use --all to regenerate worksheets for everything.".into());
    } else {
        report.push(format!("{} worksheet(s) in {map_name}/.cache/worksheets/ covering {tf} files, {tr} routes and {tg} groups still to describe.", index.len()));
        report.push(format!("Each has a matching skeleton in {map_name}/descriptions/<key>.json. Fill those in, then run wallplan build."));
        report.push(format!("Audience: {audience}. Write in {style}\n"));
        report.push(format!("{:<34}{:>6}{:>8}{:>8}  module", "key", "files", "routes", "loc"));
        for w in &index {
            report.push(format!("{:<34}{:>6}{:>8}{:>8}  {}", w.key, w.files, w.routes, fmt_num(w.loc), w.node));
        }
    }
    Ok(DescribeOutput { worksheets: index, report: report.join("\n"), result })
}

/// What a worksheet entry quotes: the whole file when it's very short, otherwise each endpoint's code.
fn quotes_for(
    f: &GraphFile,
    source: &mut impl FnMut(&str) -> Option<String>,
    routes_by_file: &HashMap<&str, Vec<&GraphRoute>>,
    all: bool,
    needs: bool,
) -> Vec<Quote> {
    let Some(text) = source(&f.p) else { return vec![] };
    let mut lines: Vec<&str> = text.split('\n').collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let q = |kind, key, name, ex| Quote { kind, key, name, same: false, skip: false, ex };
    if !lines.is_empty() && lines.len() <= FILE_LINES && needs {
        return excerpt(&lines, 0, lines.len(), FILE_LINES).map(|ex| vec![q("file", None, None, Some(ex))]).unwrap_or_default();
    }
    let frs = routes_by_file.get(f.p.as_str()).cloned().unwrap_or_default();
    let mut starts: Vec<usize> = frs.iter().map(|r| (r.l.max(1) - 1) as usize).collect();
    starts.sort();
    starts.dedup();
    let mut out = vec![];
    let mut done: HashSet<usize> = HashSet::new();
    for r in frs.iter().filter(|r| all || r.auto || r.review.is_some()) {
        let mut start = (r.l.max(1) - 1) as usize;
        if start == 0 {
            if let Some(h) = r.h.as_deref().filter(|h| UPPER.is_match(h)) {
                let re = Regex::new(&format!(r"export\s+(?:async\s+)?(?:function|const)\s+{h}\b")).unwrap();
                if let Some(i) = lines.iter().position(|l| re.is_match(l)) {
                    start = i;
                }
            }
        }
        if start >= lines.len() {
            continue;
        }
        let key = route_key(&r.m, &r.p);
        if !done.insert(start) {
            out.push(Quote { same: true, ..q("route", Some(key), None, None) });
            continue;
        }
        let limit = starts.iter().copied().find(|s| *s > start).unwrap_or(lines.len()).min(lines.len());
        let Some(ex) = excerpt(&lines, start, block_end(&lines, start, &f.l, limit), ROUTE_LINES) else { continue };
        let short = ex.lines.len() <= 2;
        out.push(q("route", Some(key.clone()), None, Some(ex)));
        // a one-line route that names a handler defined further down this file: quote the handler too
        if let (true, Some(h)) = (short, r.h.as_deref()) {
            let sym = f.s.iter().flatten().find(|s| s.0 == h && (s.2 as usize).saturating_sub(1) != start);
            if let Some(sym) = sym {
                let hs = (sym.2 as usize).saturating_sub(1);
                if hs < lines.len() && done.insert(hs) {
                    let lim = starts.iter().copied().find(|s| *s > hs).unwrap_or(lines.len()).min(lines.len());
                    if let Some(hex) = excerpt(&lines, hs, block_end(&lines, hs, &f.l, lim), ROUTE_LINES) {
                        out.push(q("handler", Some(key), Some(h.to_string()), Some(hex)));
                    }
                }
            }
        }
    }
    out
}

/// `path.posix.normalize` for relative paths.
fn normalize(p: &str) -> String {
    let mut out: Vec<&str> = vec![];
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|s| *s != "..") {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            s => out.push(s),
        }
    }
    out.join("/")
}
