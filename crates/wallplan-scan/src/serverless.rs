//! Serverless Framework: endpoints declared in serverless.yml rather than in code, placed in the file whose
//! export answers them. Port of Floorplan's `lib/serverless.mjs`, including its small YAML reader.

use crate::facts::SFile;
use crate::routes::ORoute;
use crate::util::{dirname, join2, normalize, truthy};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

const HANDLER_EXT: &[&str] = &[".ts", ".js", ".mjs", ".cjs", ".tsx", ".jsx", ".mts", ".cts", ".py"];
const BACKGROUND: &[&str] =
    &["schedule", "eventBridge", "stream", "sqs", "s3", "sns", "cloudwatchEvent", "cloudwatchLog", "cognitoUserPool", "websocket", "kafka", "alb", "iot"];
const MAX_INCLUDE_DEPTH: u32 = 8;

struct Re {
    config: Regex,
    test_dir: Regex,
    doc_marker: Regex,
    quoted_key: Regex,
    key_bad: Regex,
    anchor: Regex,
    type_tag: Regex,
    alias: Regex,
    number: Regex,
    block_scalar: Regex,
    head_tags: Regex,
    head_anchor: Regex,
    file_ref: Regex,
    yaml_ext: Regex,
    http_str: Regex,
    none_false: Regex,
    var: Regex,
    plain_name: Regex,
    trigger_text: Regex,
    trigger_var: Regex,
    handler: Regex,
    pick: Regex,
    next_export: Regex,
    call_arrow: Regex,
    call_plain: Regex,
    upper: Regex,
}

fn re() -> &'static Re {
    static R: OnceLock<Re> = OnceLock::new();
    R.get_or_init(|| Re {
        config: Regex::new(r"(?i)(^|/)serverless[A-Za-z0-9_.-]*\.ya?ml$").unwrap(),
        test_dir: Regex::new(r"(^|/)(tests?|__tests__|spec|specs|e2e|fixtures?)/").unwrap(),
        doc_marker: Regex::new(r"^(---|\.\.\.)\s*$").unwrap(),
        quoted_key: Regex::new(r#"^"(?:[^"\\]|\\.)*"|^'(?:[^']|'')*'"#).unwrap(),
        key_bad: Regex::new(r"^[\s{\[\]#&*!|>:]|^-(?:[\s:]|$)").unwrap(),
        anchor: Regex::new(r"^&([^\s,\[\]{}]+)\s*").unwrap(),
        type_tag: Regex::new(r"^!![A-Za-z0-9_]+\s*").unwrap(),
        alias: Regex::new(r"^\*([^\s,\[\]{}]+)$").unwrap(),
        number: Regex::new(r"^-?[0-9]+(\.[0-9]+)?$").unwrap(),
        block_scalar: Regex::new(r"^[|>][-+0-9]*$").unwrap(),
        head_tags: Regex::new(r"^((?:&[^\s]+|![^\s]+)\s*)*$").unwrap(),
        head_anchor: Regex::new(r"&([^\s]+)").unwrap(),
        file_ref: Regex::new(r#"^\$\{file\(\s*['"]?([^'")]+?)['"]?\s*\)(?::([A-Za-z0-9_.-]+))?(?:\s*,[^}]*)?\}$"#).unwrap(),
        yaml_ext: Regex::new(r"(?i)\.ya?ml$").unwrap(),
        http_str: Regex::new(r"^\s*(\S+)(?:\s+(\S+))?\s*$").unwrap(),
        none_false: Regex::new(r"(?i)^(none|false)$").unwrap(),
        var: Regex::new(r"\$\{(?:[^{}]|\{[^{}]*\})*\}").unwrap(),
        plain_name: Regex::new(r"^[A-Za-z0-9_-]{1,60}$").unwrap(),
        trigger_text: Regex::new(r"^[A-Za-z0-9_ ().,*?/:-]{1,80}$").unwrap(),
        trigger_var: Regex::new(r"^\$\{|^!").unwrap(),
        handler: Regex::new(r"^(.+)\.([A-Za-z_$][A-Za-z0-9_$]*)$").unwrap(),
        pick: Regex::new(r"^([A-Za-z_$][A-Za-z0-9_$]*)(?:\.([A-Za-z_$][A-Za-z0-9_$]*))?$").unwrap(),
        next_export: Regex::new(r"\n\s*(?:export\b|module\.exports|exports\.)").unwrap(),
        call_arrow: Regex::new(r"^[^=(]*=\s*(?:async\s*)?(?:\([^()]*\)|[A-Za-z_$][A-Za-z0-9_$]*)\s*(?::[^=]{0,200})?=>\s*(?:await\s+)?[A-Za-z_$][A-Za-z0-9_$.]*\s*\(").unwrap(),
        call_plain: Regex::new(r"^[^=(]*=\s*[A-Za-z_$][A-Za-z0-9_$.]*\s*\(").unwrap(),
        upper: Regex::new(r"^[A-Z]+$").unwrap(),
    })
}

pub fn is_serverless_config(p: &str) -> bool {
    re().config.is_match(p)
}

// ---------------------------------------------------------------- a small YAML reader

fn strip_comment(s: &str) -> &str {
    let cs: Vec<(usize, char)> = s.char_indices().collect();
    let mut q: Option<char> = None;
    for (k, &(i, c)) in cs.iter().enumerate() {
        if let Some(qc) = q {
            if c == qc {
                q = None;
            }
            continue;
        }
        let prev = if k == 0 { None } else { Some(cs[k - 1].1) };
        if c == '"' || c == '\'' {
            if prev.map(|p| p.is_whitespace() || ":[{,-".contains(p)).unwrap_or(true) {
                q = Some(c);
            }
            continue;
        }
        if c == '#' && prev.map(|p| p.is_whitespace()).unwrap_or(true) {
            return &s[..i];
        }
    }
    s
}

struct Line {
    indent: i64,
    text: String,
}

fn yaml_lines(src: &str) -> Vec<Line> {
    let mut out = Vec::new();
    for raw in src.replace('\r', "").split('\n') {
        if re().doc_marker.is_match(raw) {
            continue;
        }
        let tabbed = raw.replace('\t', "  ");
        let t = strip_comment(&tabbed).trim_end();
        if t.trim().is_empty() {
            out.push(Line { indent: -1, text: String::new() });
            continue;
        }
        let mut indent = (t.len() - t.trim_start().len()) as i64;
        let mut text = t.trim_start().to_string();
        while text == "-" || text.starts_with("- ") || (text.starts_with('-') && text[1..].starts_with(char::is_whitespace)) {
            out.push(Line { indent, text: "-".into() });
            let rest = text[1..].to_string();
            let pad = rest.len() - rest.trim_start().len();
            if rest.trim().is_empty() {
                text = String::new();
                break;
            }
            indent += 1 + pad as i64;
            text = rest.trim_start().to_string();
        }
        if !text.is_empty() {
            out.push(Line { indent, text });
        }
    }
    out
}

fn split_key(text: &str) -> Option<(String, String)> {
    
    let b = text.as_bytes();
    let end = if b.first() == Some(&b'"') || b.first() == Some(&b'\'') {
        let close = re().quoted_key.find(text)?;
        let mut e = close.end();
        while b.get(e) == Some(&b' ') {
            e += 1;
        }
        if b.get(e) != Some(&b':') {
            return None;
        }
        e
    } else {
        if re().key_bad.is_match(text) {
            return None;
        }
        (0..b.len()).find(|&i| b[i] == b':' && (i + 1 == b.len() || b[i + 1] == b' '))?
    };
    let after = &text[end + 1..];
    if !after.is_empty() && !after.starts_with(' ') {
        return None;
    }
    Some((text[..end].trim_end().to_string(), after.trim().to_string()))
}

fn unquote(s: &str) -> String {
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') && !s.contains('\n') {
        return s[1..s.len() - 1].replace("\\\"", "\"");
    }
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') && !s.contains('\n') {
        return s[1..s.len() - 1].replace("''", "'");
    }
    s.to_string()
}

struct Yaml {
    lines: Vec<Line>,
    i: usize,
    anchors: HashMap<String, Value>,
}

impl Yaml {
    fn skip_blank(&mut self) {
        while self.i < self.lines.len() && self.lines[self.i].indent < 0 {
            self.i += 1;
        }
    }

    fn scalar(&mut self, text: &str) -> Value {
        let mut s = text.trim().to_string();
        let mut anchor = None;
        loop {
            if let Some(a) = re().anchor.captures(&s) {
                anchor = Some(a[1].to_string());
                s = s[a.get(0).unwrap().end()..].to_string();
                continue;
            }
            if let Some(t) = re().type_tag.find(&s) {
                s = s[t.end()..].to_string();
                continue;
            }
            break;
        }
        let v = if let Some(a) = re().alias.captures(&s) {
            self.anchors.get(&a[1]).cloned().unwrap_or(Value::Null)
        } else if s.starts_with('[') || s.starts_with('{') {
            self.flow(&s)
        } else if s.is_empty() || s == "~" || s == "null" {
            Value::Null
        } else if s == "true" || s == "false" {
            Value::Bool(s == "true")
        } else if re().number.is_match(&s) {
            s.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(Value::Number).unwrap_or(Value::String(s.clone()))
        } else {
            Value::String(unquote(&s))
        };
        if let Some(a) = anchor {
            self.anchors.insert(a, v.clone());
        }
        v
    }

    fn flow(&mut self, s: &str) -> Value {
        let cs: Vec<char> = s.chars().collect();
        let mut p = 0usize;
        self.flow_item(&cs, &mut p)
    }

    fn ws(cs: &[char], p: &mut usize) {
        while *p < cs.len() && cs[*p].is_whitespace() {
            *p += 1;
        }
    }

    fn flow_item(&mut self, cs: &[char], p: &mut usize) -> Value {
        Self::ws(cs, p);
        if cs.get(*p) == Some(&'[') {
            *p += 1;
            let mut arr = Vec::new();
            Self::ws(cs, p);
            while *p < cs.len() && cs[*p] != ']' {
                let at = *p;
                arr.push(self.flow_item(cs, p));
                Self::ws(cs, p);
                if cs.get(*p) == Some(&',') {
                    *p += 1;
                }
                if *p == at {
                    *p += 1;
                }
                Self::ws(cs, p);
            }
            *p += 1;
            return Value::Array(arr);
        }
        if cs.get(*p) == Some(&'{') {
            *p += 1;
            let mut obj = Map::new();
            Self::ws(cs, p);
            while *p < cs.len() && cs[*p] != '}' {
                let at = *p;
                let k = Self::atom(cs, p, true);
                Self::ws(cs, p);
                let mut v = Value::Null;
                if cs.get(*p) == Some(&':') {
                    *p += 1;
                    v = self.flow_item(cs, p);
                }
                obj.insert(k, v);
                Self::ws(cs, p);
                if cs.get(*p) == Some(&',') {
                    *p += 1;
                }
                if *p == at {
                    *p += 1;
                }
                Self::ws(cs, p);
            }
            *p += 1;
            return Value::Object(obj);
        }
        let a = Self::atom(cs, p, false);
        self.scalar(&a)
    }

    fn atom(cs: &[char], p: &mut usize, key: bool) -> String {
        Self::ws(cs, p);
        if let Some(&q) = cs.get(*p).filter(|c| **c == '"' || **c == '\'') {
            let end = (*p + 1..cs.len()).find(|&j| cs[j] == q);
            let stop = end.map(|e| e + 1).unwrap_or(cs.len());
            let t: String = cs[*p..stop].iter().collect();
            *p = stop;
            return if key { unquote(&t) } else { t };
        }
        let start = *p;
        let mut depth = 0;
        while *p < cs.len() {
            let c = cs[*p];
            if c == '$' && cs.get(*p + 1) == Some(&'{') {
                depth += 1;
                *p += 2;
                continue;
            }
            if c == '}' && depth > 0 {
                depth -= 1;
                *p += 1;
                continue;
            }
            if depth == 0 && (c == ',' || c == ']' || c == '}' || (key && c == ':')) {
                break;
            }
            *p += 1;
        }
        cs[start..*p].iter().collect::<String>().trim().to_string()
    }

    fn continued(&mut self, first: &str, indent: i64) -> String {
        let mut text = first.to_string();
        while self.i < self.lines.len() && (self.lines[self.i].indent < 0 || self.lines[self.i].indent > indent) {
            if self.lines[self.i].indent >= 0 {
                text.push(' ');
                text.push_str(&self.lines[self.i].text);
            }
            self.i += 1;
        }
        text
    }

    fn block(&mut self, indent: i64) -> Value {
        self.skip_blank();
        if self.i >= self.lines.len() || self.lines[self.i].indent < indent {
            return Value::Null;
        }
        let at = self.lines[self.i].indent;
        if self.lines[self.i].text == "-" {
            return self.list(at);
        }
        if split_key(&self.lines[self.i].text).is_some() {
            return self.map(at);
        }
        let first = self.lines[self.i].text.clone();
        self.i += 1;
        let t = self.continued(&first, at);
        self.scalar(&t)
    }

    fn list(&mut self, indent: i64) -> Value {
        let mut arr = Vec::new();
        self.skip_blank();
        while self.i < self.lines.len() && self.lines[self.i].indent == indent && self.lines[self.i].text == "-" {
            self.i += 1;
            self.skip_blank();
            let v = if self.i < self.lines.len() && self.lines[self.i].indent > indent { self.block(indent + 1) } else { Value::Null };
            arr.push(v);
            self.skip_blank();
        }
        Value::Array(arr)
    }

    fn map(&mut self, indent: i64) -> Value {
        let mut obj = Map::new();
        self.skip_blank();
        while self.i < self.lines.len() && self.lines[self.i].indent == indent {
            let Some((k, rest)) = split_key(&self.lines[self.i].text) else {
                self.i += 1;
                while self.i < self.lines.len() && (self.lines[self.i].indent < 0 || self.lines[self.i].indent > indent) {
                    self.i += 1;
                }
                self.skip_blank();
                continue;
            };
            self.i += 1;
            let key = unquote(&k);
            let v;
            if re().block_scalar.is_match(&rest) {
                while self.i < self.lines.len() && (self.lines[self.i].indent < 0 || self.lines[self.i].indent > indent) {
                    self.i += 1;
                }
                v = Value::String(String::new());
            } else {
                let head = re().head_tags.is_match(&rest).then(|| rest.clone());
                self.skip_blank();
                let nested = self.i < self.lines.len()
                    && (self.lines[self.i].indent > indent || (self.lines[self.i].indent == indent && self.lines[self.i].text == "-"));
                if let (Some(head), true) = (&head, nested) {
                    v = if self.lines[self.i].indent == indent { self.list(indent) } else { self.block(indent + 1) };
                    if let Some(a) = re().head_anchor.captures(head) {
                        self.anchors.insert(a[1].to_string(), v.clone());
                    }
                } else {
                    let t = self.continued(&rest, indent);
                    v = self.scalar(&t);
                }
            }
            if key == "<<" {
                let srcs = match &v {
                    Value::Array(a) => a.clone(),
                    x => vec![x.clone()],
                };
                for src in srcs {
                    if let Value::Object(o) = src {
                        for (k, x) in o {
                            if !obj.contains_key(&k) {
                                obj.insert(k, x);
                            }
                        }
                    }
                }
            } else {
                obj.insert(key, v);
            }
            self.skip_blank();
        }
        Value::Object(obj)
    }
}

/// Read one YAML document; anything it can't make sense of becomes text rather than an error.
pub fn parse_yaml(src: &str) -> Value {
    let mut y = Yaml { lines: yaml_lines(src), i: 0, anchors: HashMap::new() };
    y.block(0)
}

// ---------------------------------------------------------------- Serverless configs

#[derive(Debug, Default)]
pub struct Serverless {
    pub routes: Vec<ORoute>,
    pub triggers: Vec<Value>,
    pub configs: Vec<String>,
    pub unresolved: Vec<(String, String, String)>,
}

fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(_) => String::new(),
        Value::Object(_) => "[object Object]".into(),
    }
}

pub fn serverless_routes(files: &[SFile], read: &dyn Fn(&str) -> String) -> Serverless {
    let by_path: HashMap<&str, &SFile> = files.iter().map(|f| (f.path.as_str(), f)).collect();
    let configs: Vec<&SFile> = files.iter().filter(|f| is_serverless_config(&f.path) && !re().test_dir.is_match(&f.path) && !f.too_large).collect();
    let mut out = Serverless::default();
    if configs.is_empty() {
        return out;
    }
    let mut ctx = Ctx { by_path: &by_path, read, parsed: HashMap::new(), included: HashSet::new() };
    let docs: Vec<(String, Value)> = configs.iter().map(|f| (f.path.clone(), ctx.load(&f.path))).collect();
    for (p, doc) in &docs {
        if let Some(fns) = doc.as_object().and_then(|o| o.get("functions")) {
            let fns = fns.clone();
            ctx.expand(&fns, p, 0, &[p.clone()].into_iter().collect());
        }
    }
    for (p, doc) in &docs {
        let Some(obj) = doc.as_object() else { continue };
        if ctx.included.contains(p) || !obj.contains_key("functions") {
            continue;
        }
        let service_dir = dirname(p);
        let expanded = ctx.expand(&obj["functions"], p, 0, &[p.clone()].into_iter().collect());
        let mut fns = Vec::new();
        functions_of(&expanded, &mut fns);
        if fns.is_empty() {
            continue;
        }
        out.configs.push(p.clone());
        for (name, func) in fns {
            let events: Vec<Value> = func.get("events").and_then(|e| e.as_array()).cloned().unwrap_or_default();
            let handler_v = func.get("handler").filter(|h| truthy(h)).map(js_string).unwrap_or_default();
            let Some(target) = handler_target(&handler_v, &service_dir, &by_path, read) else {
                if !handler_v.is_empty() && !events.is_empty() {
                    out.unresolved.push((name.clone(), handler_v.clone(), p.clone()));
                }
                continue;
            };
            for ev in &events {
                let Some(ev) = ev.as_object() else { continue };
                let Some((kind, spec)) = ev.iter().next() else { continue };
                if kind == "http" || kind == "httpApi" {
                    let Some((method, path, auth)) = http_event(kind, spec) else { continue };
                    out.routes.push(ORoute {
                        file: target.file.clone(),
                        method,
                        path,
                        line: target.line,
                        handler: Some(target.handler.clone()),
                        framework: Some("serverless".into()),
                        auth: auth.map(Value::String),
                        wrap_file: target.wrap.as_ref().map(|w| w.0.clone()),
                        wrap_line: target.wrap.as_ref().map(|w| w.1),
                        wrap_name: target.wrap.as_ref().map(|w| w.2.clone()),
                        config: Some(p.clone()),
                        ..Default::default()
                    });
                } else if BACKGROUND.contains(&kind.as_str()) {
                    let mut t = Map::new();
                    t.insert("name".into(), Value::String(name.clone()));
                    t.insert("on".into(), Value::String(kind.clone()));
                    if let Some(w) = describe_trigger(spec) {
                        t.insert("what".into(), Value::String(w));
                    }
                    t.insert("file".into(), Value::String(target.file.clone()));
                    t.insert("line".into(), Value::from(target.line));
                    out.triggers.push(Value::Object(t));
                }
            }
        }
    }
    let mut seen = HashSet::new();
    out.routes.retain(|r| seen.insert(format!("{}|{}|{}", r.file, r.method, r.path)));
    out
}

struct Ctx<'a> {
    by_path: &'a HashMap<&'a str, &'a SFile>,
    read: &'a dyn Fn(&str) -> String,
    parsed: HashMap<String, Value>,
    included: HashSet<String>,
}

impl Ctx<'_> {
    fn load(&mut self, p: &str) -> Value {
        if let Some(v) = self.parsed.get(p) {
            return v.clone();
        }
        let v = match self.by_path.get(p) {
            Some(f) if !f.too_large => parse_yaml(&(self.read)(p)),
            _ => Value::Null,
        };
        self.parsed.insert(p.to_string(), v.clone());
        v
    }

    fn expand(&mut self, v: &Value, from: &str, depth: u32, seen: &HashSet<String>) -> Value {
        match v {
            Value::String(s) => {
                let Some(m) = re().file_ref.captures(s.trim()) else { return v.clone() };
                if !re().yaml_ext.is_match(&m[1]) || depth >= MAX_INCLUDE_DEPTH {
                    return v.clone();
                }
                let target = normalize(&join2(&dirname(from), &m[1].replace('\\', "/")));
                if seen.contains(&target) {
                    return Value::Null;
                }
                self.included.insert(target.clone());
                let mut doc = self.load(&target);
                if let Some(path) = m.get(2) {
                    for k in path.as_str().split('.') {
                        doc = doc.as_object().and_then(|o| o.get(k)).cloned().unwrap_or(Value::Null);
                    }
                }
                let mut next = seen.clone();
                next.insert(target.clone());
                self.expand(&doc, &target, depth + 1, &next)
            }
            Value::Array(a) => Value::Array(a.iter().map(|x| self.expand(x, from, depth, seen)).collect()),
            Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (k.clone(), self.expand(x, from, depth, seen))).collect()),
            _ => v.clone(),
        }
    }
}

fn functions_of(v: &Value, out: &mut Vec<(String, Map<String, Value>)>) {
    match v {
        Value::Array(a) => a.iter().for_each(|x| functions_of(x, out)),
        Value::Object(o) => {
            for (name, f) in o {
                if let Value::Object(fo) = f {
                    out.push((name.clone(), fo.clone()));
                }
            }
        }
        _ => {}
    }
}

/// An `http:` or `httpApi:` event as (method, path, authorizer name).
fn http_event(kind: &str, spec: &Value) -> Option<(String, String, Option<String>)> {
    let mut auth = None;
    let (method, p): (Value, Option<String>) = match spec {
        Value::String(s) => {
            let m = re().http_str.captures(s)?;
            if let Some(p) = m.get(2) {
                (Value::String(m[1].to_string()), Some(p.as_str().to_string()))
            } else if &m[1] == "*" {
                (Value::String("*".into()), Some("/{proxy+}".into()))
            } else {
                return None;
            }
        }
        Value::Object(o) => {
            let a = o.get("authorizer");
            if let Some(a) = a.filter(|a| truthy(a) && !a.as_str().map(|s| re().none_false.is_match(s)).unwrap_or(false)) {
                auth = Some(auth_name(a));
            } else if o.get("private") == Some(&Value::Bool(true)) {
                auth = Some("API key".into());
            }
            (o.get("method").cloned().unwrap_or(Value::Null), o.get("path").and_then(|p| p.as_str()).map(String::from))
        }
        _ => return None,
    };
    let p = match p {
        Some(p) => p,
        None if kind == "httpApi" && method.as_str() == Some("*") => "/{proxy+}".into(),
        None => return None,
    };
    let mut method = if truthy(&method) { js_string(&method) } else if kind == "httpApi" { "*".into() } else { String::new() }.to_uppercase();
    if method.is_empty() {
        return None;
    }
    if method == "*" {
        method = "ANY".into();
    }
    if !re().upper.is_match(&method) {
        return None;
    }
    let path = format!("/{}", re().var.replace_all(p.trim().trim_start_matches('/'), "{var}"));
    let path = path.trim_end_matches('/');
    Some((method, if path.is_empty() { "/".into() } else { path.to_string() }, auth))
}

fn auth_name(a: &Value) -> String {
    let plain = |s: &str| re().plain_name.is_match(s).then(|| s.to_string());
    match a {
        Value::String(s) => plain(s).or_else(|| plain(s.rsplit(':').next().unwrap_or(""))).unwrap_or_else(|| "authorizer".into()),
        Value::Object(o) => o
            .get("name")
            .and_then(|n| n.as_str())
            .and_then(plain)
            .or_else(|| o.get("type").filter(|t| truthy(t)).map(js_string).and_then(|t| plain(&t)))
            .unwrap_or_else(|| "authorizer".into()),
        _ => "authorizer".into(),
    }
}

fn describe_trigger(spec: &Value) -> Option<String> {
    match spec {
        Value::String(s) => re().trigger_text.is_match(s).then(|| s.clone()),
        Value::Object(o) => {
            let v = ["rate", "bucket", "queue", "arn", "topicName"]
                .iter()
                .find_map(|k| o.get(*k).filter(|v| truthy(v)))
                .or_else(|| o.get("pattern").and_then(|p| p.get("source")).filter(|v| truthy(v)))
                .or_else(|| o.get("eventBus").filter(|v| truthy(v)))?;
            let s = match v {
                Value::Array(a) => a.first()?,
                x => x,
            };
            s.as_str().filter(|s| s.chars().count() <= 80 && !re().trigger_var.is_match(s)).map(String::from)
        }
        _ => None,
    }
}

struct Target {
    file: String,
    line: u32,
    handler: String,
    wrap: Option<(String, u32, String)>,
}

fn line_of(f: &SFile, n: &str) -> u32 {
    f.facts.symbols.iter().find(|s| s.name == n).map(|s| s.line).filter(|l| *l > 0).unwrap_or(1)
}

fn handler_target(handler: &str, service_dir: &str, by_path: &HashMap<&str, &SFile>, read: &dyn Fn(&str) -> String) -> Option<Target> {
    let m = re().handler.captures(handler.trim())?;
    let base = normalize(&join2(service_dir, m[1].strip_prefix("./").unwrap_or(&m[1])));
    let mut file = *HANDLER_EXT.iter().find_map(|e| by_path.get(format!("{base}{e}").as_str()))?;
    let mut name = m[2].to_string();
    if !file.facts.symbols.iter().any(|s| s.name == name) {
        for imp in &file.facts.imports {
            if !imp.reexport || imp.files.len() != 1 {
                continue;
            }
            let Some(to) = by_path.get(imp.files[0].as_str()) else { continue };
            let orig = match &imp.exported {
                Some(ex) => ex.get(&name).cloned(),
                None => to.facts.symbols.iter().any(|s| s.name == name).then(|| name.clone()),
            };
            if let Some(o) = orig.filter(|o| !o.is_empty()) {
                file = to;
                name = o;
                break;
            }
        }
    }
    let own = Target { file: file.path.clone(), line: line_of(file, &name), handler: name.clone(), wrap: None };
    if file.path.ends_with(".py") {
        return Some(own);
    }
    match wrapped_handler(&read(&file.path), &name, file, by_path) {
        Some((hf, hn)) => Some(Target { file: hf.path.clone(), line: line_of(hf, &hn), handler: hn, wrap: Some((own.file, own.line, name)) }),
        None => Some(own),
    }
}

fn floor_char(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// The function an export passes the request on to, when it's clearly one function from another project file.
fn wrapped_handler<'a>(src: &str, name: &str, file: &SFile, by_path: &HashMap<&str, &'a SFile>) -> Option<(&'a SFile, String)> {
    if src.is_empty() {
        return None;
    }
    let esc = regex::escape(name);
    let def = Regex::new(&format!(r"(?:\bexport\s+(?:const|let|var)\s+|\bexport\s+(?:async\s+)?function\s+|\b(?:module\.)?exports\.){esc}\b")).ok()?;
    let d = def.find(src)?;
    let after = &src[d.end()..floor_char(src, d.end() + 1500)];
    let body = &after[..re().next_export.find(after).map(|m| m.start()).unwrap_or(after.len())];
    let mut local: HashMap<String, (&SFile, String)> = HashMap::new();
    for imp in &file.facts.imports {
        if imp.files.len() != 1 {
            continue;
        }
        let Some(to) = by_path.get(imp.files[0].as_str()) else { continue };
        for (l, orig) in imp.locals.iter().flatten() {
            local.insert(l.clone(), (to, orig.clone()));
        }
    }
    if local.is_empty() {
        return None;
    }
    let pick = |r: &str| -> Option<(&'a SFile, String)> {
        let c = re().pick.captures(r.trim())?;
        let (to, orig) = local.get(&c[1])?;
        let whole = orig == "*" || orig == "default";
        let func = match c.get(2) {
            Some(m) => whole.then(|| m.as_str().to_string()),
            None => (!whole).then(|| orig.clone()),
        }?;
        Some((*to, func))
    };
    // 1. something.<same name> from an imported file
    let same = Regex::new(&format!(r"([A-Za-z_$][A-Za-z0-9_$]*)\.{esc}\b")).ok()?;
    let bytes = body.as_bytes();
    let mut at = 0;
    while let Some(m) = same.find_at(body, at) {
        let ok = m.start() == 0 || !{
            let c = bytes[m.start() - 1];
            c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c == b'.'
        };
        if ok {
            if let Some(t) = pick(m.as_str()) {
                return Some(t);
            }
            at = m.end();
        } else {
            at = m.start() + 1;
        }
        if at > body.len() {
            break;
        }
    }
    // 2. the last argument of the call the export makes
    let call = re().call_arrow.find(body).or_else(|| re().call_plain.find(body))?;
    let b = body.as_bytes();
    let (mut depth, mut j, mut last) = (1, call.end(), call.end());
    while j < b.len() && depth > 0 {
        let c = b[j];
        if b"([{".contains(&c) {
            depth += 1;
        } else if b")]}".contains(&c) {
            depth -= 1;
        } else if c == b',' && depth == 1 {
            last = j + 1;
        }
        j += 1;
    }
    if depth > 0 {
        return None;
    }
    pick(&body[last..j - 1])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn yaml_basics() {
        let v = parse_yaml(
            "service: shop # comment\nprovider:\n  name: aws\ncustom: &c\n  a: 1\nfunctions:\n  create:\n    handler: src/orders.create\n    events:\n      - http:\n          method: post\n          path: /orders\n          authorizer: aws_iam\n      - httpApi: 'GET /orders/{id}'\n      - schedule: rate(5 minutes)\n  list: { handler: src/orders.list, events: [ { http: GET orders } ] }\nother:\n  <<: *c\n  b: [x, y]\n",
        );
        assert_eq!(v["service"], json!("shop"));
        assert_eq!(v["functions"]["create"]["events"][0]["http"]["path"], json!("/orders"));
        assert_eq!(v["functions"]["create"]["events"][1]["httpApi"], json!("GET /orders/{id}"));
        assert_eq!(v["functions"]["list"]["events"][0]["http"], json!("GET orders"));
        assert_eq!(v["other"]["a"], json!(1.0));
        assert_eq!(v["other"]["b"], json!(["x", "y"]));
    }

    #[test]
    fn http_events() {
        assert_eq!(http_event("http", &json!("GET users/${opt:stage}/x/")), Some(("GET".into(), "/users/{var}/x".into(), None)));
        assert_eq!(http_event("httpApi", &json!("*")), Some(("ANY".into(), "/{proxy+}".into(), None)));
        assert_eq!(
            http_event("http", &json!({"method": "post", "path": "a", "authorizer": {"name": "jwt"}})),
            Some(("POST".into(), "/a".into(), Some("jwt".into())))
        );
        assert_eq!(http_event("http", &json!({"method": "get", "path": "", "private": true})), Some(("GET".into(), "/".into(), Some("API key".into()))));
    }

    #[test]
    fn routes_in_handler_file() {
        let dir = std::env::temp_dir().join(format!("wallplan-sls-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("serverless.yml"), "functions:\n  create:\n    handler: src/orders.create\n    events:\n      - http: POST /orders\n      - sqs: arn:aws:sqs:x\n").unwrap();
        let mut f = SFile { path: "src/orders.js".into(), lang: Some("javascript".into()), category: "code".into(), ..Default::default() };
        f.facts.symbols = vec![wallplan_core::model::Symbol { name: "create".into(), kind: "const".into(), line: 4, default: false, ..Default::default() }];
        let cfg = SFile { path: "serverless.yml".into(), category: "config".into(), ..Default::default() };
        let read = |p: &str| std::fs::read_to_string(dir.join(p)).unwrap_or_default();
        let s = serverless_routes(&[cfg, f], &read);
        assert_eq!(s.routes.len(), 1);
        assert_eq!(s.routes[0].path, "/orders");
        assert_eq!(s.routes[0].line, 4);
        assert_eq!(s.triggers.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
