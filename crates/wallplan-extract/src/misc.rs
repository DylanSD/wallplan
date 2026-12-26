//! The smaller readers: Swift, Shopify Liquid themes, and the simple ones (Ruby, C/C++/Objective-C includes,
//! CSS imports, PHP requires, Dart). Ports of Floorplan's extractSwift, extractLiquid and extractSimple.

use crate::calls::{extract_calls, lazy_re};
use crate::jvm::{mentions, strip_jvm_strings};
use crate::util::*;
use crate::{Imp, Out, Sym};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

lazy_re!(RUBY_REQ, r#"\brequire_relative\s*\(?\s*["']([^"']+)["']"#);
lazy_re!(C_INCLUDE, r#"^[ \t]*#\s*(?:include|import)\s+"([^"]+)""#, "m");
lazy_re!(PHP_REQ, r#"\b(?:require|include)(?:_once)?\s*\(?\s*(?:__DIR__\s*\.\s*)?["']([^"']+)["']"#);
lazy_re!(CSS_IMPORT, r#"@(?:import|use|forward)\s+(?:url\()?["']([^"']+)["']"#);
lazy_re!(RUBY_CLASS, r#"^[ \t]*(class|module)\s+([A-Z][\w:]*)"#, "m");

pub fn extract_simple(src: &str, lang: &str) -> Out {
    let code = if lang == "ruby" { strip_hash(src) } else { strip_cstyle(src) };
    let code = code.as_str();
    let at = Lines::new(code);
    let mut imports = Vec::new();
    match lang {
        "ruby" => {
            for m in RUBY_REQ.captures_iter(code) {
                let s = gs(&m, 1);
                imports.push(Imp::new(format!("./{}", s.strip_prefix("./").unwrap_or(s)), at.at(start(&m))));
            }
        }
        "c" | "cpp" | "objc" => {
            for m in C_INCLUDE.captures_iter(code) {
                imports.push(Imp::new(gs(&m, 1), at.at(start(&m))).with("kind", "include"));
            }
        }
        "php" => {
            for m in PHP_REQ.captures_iter(code) {
                let s = gs(&m, 1);
                imports.push(Imp::new(if s.starts_with('/') { format!(".{s}") } else { s.to_string() }, at.at(start(&m))));
            }
        }
        "css" => {
            for m in CSS_IMPORT.captures_iter(code) {
                let s = gs(&m, 1);
                imports.push(Imp::new(if s.starts_with('.') { s.to_string() } else { format!("./{s}") }, at.at(start(&m))));
            }
        }
        _ => {}
    }
    let mut symbols = Vec::new();
    if lang == "ruby" {
        symbols.extend(RUBY_CLASS.captures_iter(code).map(|m| Sym::new(gs(&m, 2), gs(&m, 1), at.at(start(&m)))));
    }
    let (calls, hosts) = if matches!(lang, "ruby" | "php" | "dart" | "kotlin") { extract_calls(code, &at, None) } else { (vec![], vec![]) };
    let mut extra = Map::new();
    extra.insert("mounts".into(), Value::Array(vec![]));
    Out { imports, symbols, routes: vec![], calls, hosts, extra, ..Default::default() }
}

// ---------------------------------------------------------------- Swift

const SWIFT_ATTRS: &str = r#"(?:@\w+(?:\([^)\n]{0,300}\))?[ \t]+){0,10}"#;
const SWIFT_MODS: &str = r#"(?:(?:public|open|internal|package|fileprivate|private|final|indirect|nonisolated|static|(?:private|fileprivate|internal|public)\(set\))[ \t]+){0,10}"#;
static SWIFT_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    re_flags(&format!(r#"^[ \t]*{SWIFT_ATTRS}import[ \t]+(?:(?:typealias|struct|class|enum|protocol|let|var|func|actor)[ \t]+)?([A-Za-z_]\w*)"#), "m")
});
static SWIFT_TYPE: LazyLock<Regex> =
    LazyLock::new(|| re_flags(&format!(r#"^[ \t]*{SWIFT_ATTRS}{SWIFT_MODS}(class|struct|enum|protocol|actor)[ \t]+([A-Za-z_]\w*)"#), "m"));
static SWIFT_TOP: LazyLock<Regex> = LazyLock::new(|| {
    re_flags(&format!(r#"^{SWIFT_ATTRS}({SWIFT_MODS})(class|struct|enum|protocol|actor|typealias|func|let|var)[ \t]+([A-Za-z_]\w*)"#), "m")
});
lazy_re!(SWIFT_PRIVATE, r#"\b(?:private|fileprivate)[ \t]"#);
lazy_re!(SWIFT_IMPORT_LINE, r#"^[ \t]*(?:@\w+[ \t]+)*import[ \t][^\n]*"#, "m");
lazy_re!(SWIFT_OWN, r#"\b(?:class|struct|enum|protocol|actor|typealias|associatedtype|func|let|var|case)[ \t]+`?([A-Za-z_]\w*)"#);

pub fn extract_swift(src: &str) -> Out {
    let code = strip_cstyle(src);
    let code = code.as_str();
    let at = Lines::new(code);
    let mut imports: Vec<Imp> = SWIFT_IMPORT.captures_iter(code).map(|m| Imp::new(gs(&m, 1), at.at(start(&m)))).collect();
    imports.push(Imp::new(".", 1).with("implicit", true));
    let mut symbols = Vec::new();
    for m in SWIFT_TYPE.captures_iter(code) {
        if gs(&m, 1) == "class" && matches!(gs(&m, 2), "func" | "var" | "let") {
            continue;
        }
        symbols.push(Sym::new(gs(&m, 2), gs(&m, 1), at.at(start(&m))));
    }
    let mut decls: Vec<String> = Vec::new();
    for m in SWIFT_TOP.captures_iter(code) {
        if SWIFT_PRIVATE.is_match(gs(&m, 1)) {
            continue;
        }
        if !decls.iter().any(|d| d == gs(&m, 3)) {
            decls.push(gs(&m, 3).into());
        }
    }
    let (calls, hosts) = extract_calls(code, &at, None);
    let text = SWIFT_IMPORT_LINE.replace_all(&strip_jvm_strings(code), "").into_owned();
    let mut extra = Map::new();
    extra.insert("mounts".into(), Value::Array(vec![]));
    extra.insert("decls".into(), json!(decls));
    extra.insert("mentions".into(), mentions(&text, &SWIFT_OWN).into());
    Out { imports, symbols, routes: vec![], calls, hosts, extra, ..Default::default() }
}

// ---------------------------------------------------------------- Liquid

lazy_re!(THEME_ROOT, r#"^((?:.*/)?)(?:layout|templates|sections|snippets|blocks|assets|config|locales)/"#);
lazy_re!(LIQ_OPEN, r#"\{%-?\s*(?:(comment|raw|doc)\s*-?%\}|#)"#);
lazy_re!(LIQ_END_COMMENT, r#"\{%-?\s*endcomment\s*-?%\}"#);
lazy_re!(LIQ_END_RAW, r#"\{%-?\s*endraw\s*-?%\}"#);
lazy_re!(LIQ_END_DOC, r#"\{%-?\s*enddoc\s*-?%\}"#);
lazy_re!(LIQUID_TAG, r#"(?:\{%-?\s*|\n[ \t]*)(render|include|section|sections|content_for)\s+(?:'([^'"\n]+)'|"([^'"\n]+)")(?:\s*,\s*type:\s*(?:'([^'"\n]+)'|"([^'"\n]+)"))?"#);
lazy_re!(LIQUID_ASSET, r#"(?:'([^'"\n{}]+\.(?:js|css|scss)(?:\.liquid)?)'|"([^'"\n{}]+\.(?:js|css|scss)(?:\.liquid)?)")\s*\|\s*asset_url"#);
lazy_re!(LIQUID_REQUEST, r#"\bfetch\s*\(|\$\.(ajax|get|post|getJSON)\s*\(|\bXMLHttp\w+|\baxios\b"#);
lazy_re!(APP_BLOCK, r#"shopify:(?:\\?/){2}apps(?:\\?/)([\w-]+)"#);
lazy_re!(LEAD_BLOCK_COMMENT, r#"^\s*/\*[\s\S]*?\*/"#);
lazy_re!(TYPE_VALUE, r#""type"[ \t\r\n]*:[ \t\r\n]*("(?:[^"\\\n]|\\.){0,500}")"#);
lazy_re!(CONFIG_DIR, r#"(^|/)config/"#);
lazy_re!(APP_TYPE, r#"^shopify://apps/([\w-]+)"#);
lazy_re!(SCHEMA_OPEN, r#"\{%-?\s*schema\s*-?%\}"#);
lazy_re!(SCHEMA_CLOSE, r#"\{%-?\s*endschema\s*-?%\}"#);
lazy_re!(PARAM, r#"@param[ \t]+(?:\{[^}\n]{0,200}\}[ \t]+)?\[?([\w-]+)"#);
lazy_re!(ACCEPTS, r#"(?i)\b(?:Accepts|Arguments|Receives|Parameters|Params):?[ \t]*\r?\n"#);
lazy_re!(LIST_ITEM, r#"^[ \t]*-[ \t]*([\w-]+)[ \t]*:"#, "m");
lazy_re!(W3_HOST, r#"(^|\.)(w3|schema)\.org$"#);

type AddFn<'a> = dyn FnMut(&mut Vec<Imp>, String, u32, Option<&str>) + 'a;

pub struct LiquidBlock {
    pub kind: String,
    pub start: usize,
    pub body: usize,
    pub close: usize,
    pub end: usize,
}

pub fn liquid_blocks(src: &str) -> Vec<LiquidBlock> {
    let mut out = Vec::new();
    let mut unclosed: HashSet<String> = HashSet::new();
    let mut pos = 0;
    while let Some(m) = LIQ_OPEN.captures_at(src, pos) {
        let kind = g(&m, 1).unwrap_or("#").to_string();
        pos = end(&m);
        if unclosed.contains(&kind) {
            continue;
        }
        let body = end(&m);
        let (close, e) = if kind == "#" {
            match find_bytes(src.as_bytes(), b"%}", body) {
                Some(c) => (Some(c), c + 2),
                None => (None, 0),
            }
        } else {
            let r: &Regex = match kind.as_str() {
                "comment" => &LIQ_END_COMMENT,
                "raw" => &LIQ_END_RAW,
                _ => &LIQ_END_DOC,
            };
            match r.find_at(src, body) {
                Some(c) => (Some(c.start()), c.end()),
                None => (None, 0),
            }
        };
        let Some(close) = close else {
            unclosed.insert(kind);
            continue;
        };
        out.push(LiquidBlock { kind, start: start(&m), body, close, end: e });
        pos = e;
    }
    out
}

fn skip_liquid(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut from = 0;
    for b in liquid_blocks(src) {
        out.push_str(slice(src, from, b.start));
        out.push_str(&blank(slice(src, b.start, b.end)));
        from = b.end;
    }
    out.push_str(slice(src, from, src.len()));
    out
}

fn posix_normalize(p: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for s in p.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| l != "..") {
                    parts.pop();
                } else {
                    parts.push("..".into());
                }
            }
            s => parts.push(s.into()),
        }
    }
    parts
}

fn posix_relative(from: &str, to: &str) -> String {
    let a = posix_normalize(from);
    let b = posix_normalize(to);
    let mut i = 0;
    while i < a.len() && i < b.len() && a[i] == b[i] {
        i += 1;
    }
    let mut out: Vec<String> = vec!["..".into(); a.len() - i];
    out.extend(b[i..].iter().cloned());
    out.join("/")
}

fn dirname(p: &str) -> &str {
    match p.rfind('/') {
        Some(0) => "/",
        Some(i) => &p[..i],
        None => ".",
    }
}

pub fn extract_liquid(src: &str, file_path: &str) -> Out {
    let root = THEME_ROOT.captures(file_path).map(|c| gs(&c, 1).to_string()).unwrap_or_default();
    let dir = dirname(file_path).to_string();
    let rel = |target: &str| {
        let r = posix_relative(&dir, &format!("{root}{target}"));
        if r.starts_with('.') {
            r
        } else {
            format!("./{r}")
        }
    };
    let mut imports: Vec<Imp> = Vec::new();
    let mut symbols: Vec<Sym> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |imports: &mut Vec<Imp>, spec: String, line: u32, kind: Option<&str>| {
        if !seen.insert(spec.clone()) {
            return;
        }
        let mut i = Imp::new(spec, line);
        if let Some(k) = kind {
            i.x.insert("kind".into(), k.into());
        }
        imports.push(i);
    };
    let at = Lines::new(src);
    let add_tags = |imports: &mut Vec<Imp>, add: &mut AddFn, code: &str, at: &Lines| {
        for m in LIQUID_TAG.captures_iter(code) {
            let tag = gs(&m, 1);
            let name = g(&m, 2).or(g(&m, 3)).unwrap_or("");
            let typ = g(&m, 4).or(g(&m, 5));
            let line = at.at(start(&m) + if gs(&m, 0).starts_with('\n') { 1 } else { 0 });
            match tag {
                "render" | "include" => add(imports, rel(&format!("snippets/{name}.liquid")), line, None),
                "section" => add(imports, rel(&format!("sections/{name}.liquid")), line, None),
                "sections" => add(imports, rel(&format!("sections/{name}.json")), line, None),
                _ => {
                    if let (true, Some(t)) = (name == "block", typ) {
                        add(imports, rel(&format!("blocks/{t}.liquid")), line, None);
                    }
                }
            }
        }
    };
    let empty = |imports, symbols| {
        let mut extra = Map::new();
        extra.insert("mounts".into(), Value::Array(vec![]));
        Out { imports, symbols, extra, ..Default::default() }
    };

    if file_path.ends_with(".json") {
        for m in APP_BLOCK.captures_iter(src) {
            add(&mut imports, format!("shopify://apps/{}", gs(&m, 1)), at.at(start(&m)), None);
        }
        if CONFIG_DIR.is_match(file_path) {
            return empty(imports, symbols);
        }
        let data: Option<Value> = serde_json::from_str(&LEAD_BLOCK_COMMENT.replace(src, "")).ok();
        let mut type_at: HashMap<String, u32> = HashMap::new();
        for m in TYPE_VALUE.captures_iter(src) {
            if let Ok(Value::String(v)) = serde_json::from_str::<Value>(gs(&m, 1)) {
                type_at.entry(v).or_insert_with(|| at.at(start(&m)));
            }
        }
        let line_of = |t: &str| type_at.get(t).copied().unwrap_or(1);
        let add_block = |imports: &mut Vec<Imp>, add: &mut AddFn, t: Option<&str>, line: u32| {
            let Some(t) = t else { return };
            if t.is_empty() || t.starts_with('@') {
                return;
            }
            if let Some(a) = APP_TYPE.captures(t) {
                add(imports, format!("shopify://apps/{}", gs(&a, 1)), line, None);
            } else {
                add(imports, rel(&format!("blocks/{t}.liquid")), line, Some("theme-block"));
            }
        };
        fn values(v: &Value) -> Vec<&Value> {
            match v {
                Value::Object(o) => o.values().collect(),
                Value::Array(a) => a.iter().collect(),
                _ => vec![],
            }
        }
        fn walk(
            blocks: Option<&Value>,
            depth: usize,
            imports: &mut Vec<Imp>,
            f: &mut dyn FnMut(&mut Vec<Imp>, Option<&str>),
        ) {
            let Some(b) = blocks else { return };
            if depth > 20 {
                return;
            }
            for x in values(b) {
                f(imports, x.get("type").and_then(|t| t.as_str()));
                walk(x.get("blocks"), depth + 1, imports, f);
            }
        }
        if let Some(sections) = data.as_ref().and_then(|d| d.get("sections")) {
            for s in values(sections) {
                let Some(t) = s.get("type").and_then(|t| t.as_str()) else { continue };
                if t.starts_with("shopify://") {
                    add_block(&mut imports, &mut add, Some(t), 1);
                    continue;
                }
                let line = line_of(t);
                add(&mut imports, rel(&format!("sections/{t}.liquid")), line, if t.starts_with('_') { Some("theme-block") } else { None });
                if !symbols.iter().any(|x| x.name == t) {
                    symbols.push(Sym::new(t, "section", line));
                }
                let mut f = |imports: &mut Vec<Imp>, t: Option<&str>| add_block(imports, &mut add, t, line_of(t.unwrap_or("")));
                walk(s.get("blocks"), 0, &mut imports, &mut f);
            }
        }
        let settings = skip_liquid(&src.replace("\\\"", "\""));
        add_tags(&mut imports, &mut add, &settings, &Lines::new(&settings));
        return empty(imports, symbols);
    }

    let code = skip_liquid(src);
    add_tags(&mut imports, &mut add, &code, &at);
    for m in LIQUID_ASSET.captures_iter(&code) {
        add(&mut imports, rel(&format!("assets/{}", g(&m, 1).or(g(&m, 2)).unwrap_or(""))), at.at(start(&m)), None);
    }
    for m in APP_BLOCK.captures_iter(&code) {
        add(&mut imports, format!("shopify://apps/{}", gs(&m, 1)), at.at(start(&m)), None);
    }
    if let Some(open) = SCHEMA_OPEN.find(&code) {
        if let Some(close) = SCHEMA_CLOSE.find_at(&code, open.end()) {
            let s: Option<Value> = serde_json::from_str(&code[open.end()..close.start()]).ok();
            let line = at.at(open.start());
            if let Some(n) = s.as_ref().and_then(|s| s.get("name")).and_then(|n| n.as_str()) {
                if !n.starts_with("t:") {
                    symbols.push(Sym::new(n, "section", line));
                }
            }
            if let Some(bs) = s.as_ref().and_then(|s| s.get("blocks")).and_then(|b| b.as_array()) {
                for b in bs {
                    if let Some(t) = b.get("type").and_then(|t| t.as_str()) {
                        if !t.starts_with('@') {
                            symbols.push(Sym::new(t, "block", line));
                        }
                    }
                }
            }
        }
    }
    for m in PARAM.captures_iter(src) {
        symbols.push(Sym::new(gs(&m, 1), "param", at.at(start(&m))));
    }
    for b in liquid_blocks(src) {
        if b.kind != "comment" {
            continue;
        }
        let body = slice(src, b.body, b.close);
        let Some(h) = ACCEPTS.find(body) else { continue };
        for m in LIST_ITEM.captures_iter(&body[h.end()..]) {
            symbols.push(Sym::new(gs(&m, 1), "param", at.at(b.start)));
        }
        break;
    }
    let lines: Vec<&str> = code.split('\n').collect();
    let mut request_line: HashMap<u32, bool> = HashMap::new();
    let (calls, hosts) = extract_calls(&code, &at, None);
    let calls = calls
        .into_iter()
        .filter(|c| {
            !c.path.contains("{{")
                && *request_line.entry(c.line).or_insert_with(|| LIQUID_REQUEST.is_match(lines.get(c.line as usize - 1).copied().unwrap_or("")))
        })
        .collect();
    let hosts = hosts.into_iter().filter(|h| !W3_HOST.is_match(&h.host)).collect();
    let mut o = empty(imports, symbols);
    o.calls = calls;
    o.hosts = hosts;
    o
}
