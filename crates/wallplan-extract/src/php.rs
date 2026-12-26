//! PHP (not Blade templates): namespaces and `use` imports, traits, every class the code names (new X, X::y,
//! extends, types, attributes), classes and functions, methods with their docs and parameter types, files
//! loaded by path, Inertia pages, requests. Port of Floorplan's extractPhp and its php* helpers, except
//! laravelRoutes (Laravel's route files are not read yet).

use crate::calls::{extract_calls, lazy_re};
use crate::docs::comment_before;
use crate::util::*;
use crate::{Imp, Out, Sym};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

fn php_string_end(s: &[u8], i: usize) -> usize {
    let q = s[i];
    let mut j = i + 1;
    while j < s.len() && s[j] != q {
        j += if s[j] == b'\\' { 2 } else { 1 };
    }
    (j + 1).min(s.len())
}

lazy_re!(OPEN_TAG, r#"(?i)^<\?(?:php\b|=)?"#);
lazy_re!(HEREDOC, r#"^<<<[ \t]*(?:"([A-Za-z_]\w*)"|'([A-Za-z_]\w*)'|([A-Za-z_]\w*))\r?\n"#);

/// PHP with comments blanked and the text outside `<?php … ?>` blanked, offsets kept.
pub fn strip_php(src: &str) -> String {
    let s = src.as_bytes();
    let n = s.len();
    let mut out: Vec<u8> = Vec::with_capacity(n);
    let blank_to = |out: &mut Vec<u8>, a: usize, b: usize| out.extend(s[a..b].iter().map(|&c| if c == b'\n' { b'\n' } else { b' ' }));
    let mut php = false;
    let mut i = 0;
    while i < n {
        if !php {
            let j = find_bytes(s, b"<?", i);
            blank_to(&mut out, i, j.unwrap_or(n));
            let Some(j) = j else { break };
            let tag = OPEN_TAG.find(slice(src, j, j + 5)).map(|m| m.len()).unwrap_or(2);
            out.extend_from_slice(&s[j..j + tag]);
            i = j + tag;
            php = true;
            continue;
        }
        let c = s[i];
        if c == b'\'' || c == b'"' || c == b'`' {
            let j = php_string_end(s, i);
            out.extend_from_slice(&s[i..j]);
            i = j;
            continue;
        }
        if c == b'<' && s[i..].starts_with(b"<<<") {
            if let Some(m) = HEREDOC.captures(slice(src, i, i + 100)) {
                let id = g(&m, 1).or(g(&m, 2)).or(g(&m, 3)).unwrap_or("");
                let close = re(&format!(r"\n[ \t]*{}\b", regex::escape(id)));
                let from = i + end(&m) - 1;
                let e = close.find_at(src, floor_char(src, from)).map(|c| c.end()).unwrap_or(n);
                out.push(b'\'');
                blank_to(&mut out, i + 1, e.saturating_sub(1).max(i + 1));
                out.push(b'\'');
                i = e.max(i + 2);
                continue;
            }
        }
        if c == b'?' && i + 1 < n && s[i + 1] == b'>' {
            out.extend_from_slice(b"?>");
            i += 2;
            php = false;
            continue;
        }
        let mut e: Option<usize> = None;
        if c == b'/' && i + 1 < n && s[i + 1] == b'*' {
            e = Some(find_bytes(s, b"*/", i + 2).map(|x| x + 2).unwrap_or(n));
        } else if (c == b'/' && i + 1 < n && s[i + 1] == b'/') || (c == b'#' && (i + 1 >= n || s[i + 1] != b'[')) {
            let mut k = i;
            while k < n && s[k] != b'\n' && !(s[k] == b'?' && k + 1 < n && s[k + 1] == b'>') {
                k += 1;
            }
            e = Some(k);
        }
        if let Some(e) = e {
            blank_to(&mut out, i, e);
            i = e;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out.truncate(n);
    while out.len() < n {
        out.push(b' ');
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// stripPhp's output with the inside of every string blanked too (quotes and offsets kept).
fn php_bare(code: &str) -> String {
    let s = code.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c == b'\'' || c == b'"' || c == b'`' {
            let j = php_string_end(s, i);
            out.push(c);
            out.extend(s[(i + 1).min(j.saturating_sub(1))..j.saturating_sub(1).max(i + 1).min(s.len())].iter().map(|&b| if b == b'\n' { b'\n' } else { b' ' }));
            if j - i > 1 {
                out.push(c);
            }
            i = j;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out.resize(s.len(), b' ');
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Where each bracket closes (just past it), or the text's end.
struct Close(Vec<u32>);
impl Close {
    fn new(bare: &str) -> Self {
        let b = bare.as_bytes();
        let mut ends = vec![0u32; b.len()];
        let mut open = Vec::new();
        for (i, &c) in b.iter().enumerate() {
            match c {
                b'(' | b'[' | b'{' => open.push(i),
                b')' | b']' | b'}' => {
                    if let Some(o) = open.pop() {
                        ends[o] = i as u32 + 1;
                    }
                }
                _ => {}
            }
        }
        Close(ends)
    }
    fn at(&self, i: usize) -> usize {
        match self.0.get(i) {
            Some(&e) if e > 0 => e as usize,
            _ => self.0.len(),
        }
    }
}

fn php_parts(code: &str, bare: &str, close: &Close, from: usize, to: usize) -> Vec<String> {
    let b = bare.as_bytes();
    let mut out = Vec::new();
    let mut st = from;
    let mut i = from;
    let to = to.min(b.len());
    while i < to {
        match b[i] {
            b'(' | b'[' | b'{' => i = close.at(i).saturating_sub(1).max(i),
            b',' => {
                out.push(trim(slice(code, st, i)).to_string());
                st = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let last = trim(slice(code, st, to.min(code.len()))).to_string();
    if !last.is_empty() {
        out.push(last);
    }
    out
}

lazy_re!(PHP_STR, r#"(?s)^(?:'((?:\\.|[^\\'])*)'|"((?:\\.|[^\\"])*)")$"#);
lazy_re!(DQ_VAR, r#"\$[{A-Za-z_]"#);
lazy_re!(UNESCAPE, r#"\\(['"\\$])"#);

fn php_str(t: &str) -> Option<String> {
    let c = PHP_STR.captures(trim(t))?;
    if let Some(d) = g(&c, 2) {
        if DQ_VAR.is_match(d) {
            return None;
        }
    }
    Some(UNESCAPE.replace_all(g(&c, 1).or(g(&c, 2)).unwrap_or(""), "$1").into_owned())
}

lazy_re!(VAR_NAME, r#"^\$\w+$"#);
lazy_re!(DIR_BASE, r#"^(__DIR__|dirname\(\s*__FILE__\s*\))$"#);
lazy_re!(DIRNAME_UP, r#"^dirname\(\s*__DIR__\s*(?:,\s*(\d+)\s*)?\)$"#);
lazy_re!(BASE_PATH, r#"^(base|app)_path\(\s*(?:'([^'"]*)'|"([^'"]*)")?\s*\)$"#);

fn php_path(text: &str) -> Option<String> {
    let t = text.as_bytes();
    let mut parts = Vec::new();
    let (mut depth, mut from) = (0i32, 0usize);
    let mut i = 0;
    while i < t.len() {
        let c = t[i];
        if c == b'\'' || c == b'"' {
            i = php_string_end(t, i);
            continue;
        }
        if c == b'(' || c == b'[' {
            depth += 1;
        } else if c == b')' || c == b']' {
            depth -= 1;
        } else if c == b'.' && depth == 0 && t.get(i + 1) != Some(&b'.') && (i == 0 || t[i - 1] != b'.') {
            parts.push(trim(slice(text, from, i)).to_string());
            from = i + 1;
        }
        i += 1;
    }
    parts.push(trim(slice(text, from, text.len())).to_string());
    let mut base: Option<String> = None;
    let mut out = String::new();
    for (k, p) in parts.iter().enumerate() {
        if let Some(s) = php_str(p) {
            out.push_str(&s);
            continue;
        }
        if VAR_NAME.is_match(p) {
            return None; // no loop variables known here
        }
        if k > 0 {
            return None;
        }
        if DIR_BASE.is_match(p) {
            base = Some(".".into());
        } else if let Some(m) = DIRNAME_UP.captures(p) {
            let n: usize = g(&m, 1).and_then(|x| x.parse().ok()).unwrap_or(1).min(64);
            base = Some(vec![".."; n].join("/"));
        } else {
            let m = BASE_PATH.captures(p)?;
            let sub = g(&m, 2).or(g(&m, 3)).unwrap_or("");
            base = Some(format!("@base{}{}", if gs(&m, 1) == "app" { "/app" } else { "" }, if sub.is_empty() { String::new() } else { format!("/{}", sub.trim_start_matches('/')) }));
        }
    }
    match base {
        None => {
            if out.is_empty() {
                None
            } else if out.starts_with('/') {
                Some(format!(".{out}"))
            } else {
                Some(out)
            }
        }
        Some(b) => Some(format!("{b}/{}", out.trim_start_matches('/')).trim_end_matches('/').to_string()),
    }
}

lazy_re!(REQUIRE_KW, r#"\b(?:require|include)(?:_once)?\b"#);

fn php_requires(code: &str, bare: &str, close: &Close) -> Vec<(usize, String)> {
    let b = bare.as_bytes();
    let mut out = Vec::new();
    let mut semi = Forward::new(bare, b';');
    for m in REQUIRE_KW.find_iter(bare) {
        let mut from = m.end();
        let Some(e) = semi.next(from) else { continue };
        if e - from > 2000 {
            continue;
        }
        while from < e && is_space(b[from]) {
            from += 1;
        }
        let mut to = e;
        while to > from && is_space(b[to - 1]) {
            to -= 1;
        }
        if from < b.len() && b[from] == b'(' && close.at(from) == to {
            from += 1;
            to -= 1;
        }
        if let Some(spec) = php_path(slice(code, from, to)) {
            out.push((m.start(), spec));
        }
    }
    out
}

const PHP_NOT_CLASS: &str = "self static parent array string int integer float double bool boolean void mixed never null false true iterable callable object resource fn function new return use namespace class interface trait enum extends implements instanceof insteadof as list print echo yield match case default if else elseif while for foreach do switch try catch finally throw clone include require include_once require_once global const var isset unset empty eval exit die declare abstract final readonly public protected private";
static NOT_CLASS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| PHP_NOT_CLASS.split(' ').collect());

const PHP_NAME: &str = r"\\?[A-Za-z_]\w*(?:\\[A-Za-z_]\w*)*";
static PHP_REFS: LazyLock<Vec<(Regex, bool)>> = LazyLock::new(|| {
    let n = PHP_NAME;
    vec![
        (re(&format!(r"\bnew\s+({n})")), false),
        (re(&format!(r"({n})\s*::")), true),
        (re(&format!(r"\binstanceof\s+({n})")), false),
        (re(&format!(r"\b(?:implements|extends)\s+({n}(?:\s*,\s*{n})*)")), false),
        (re(&format!(r"\bcatch\s*\(\s*({n}(?:\s*\|\s*{n})*)")), false),
        (re(&format!(r"[(,]\s*(?:(?:public|protected|private|readonly)\s+)*\??({n}(?:\s*[|&]\s*\??{n})*)\s+&?(?:\.\.\.)?\$")), false),
        (re(&format!(r"\)\s*:\s*\??({n}(?:\s*[|&]\s*\??{n})*)")), false),
        (re(&format!(r"\b(?:public|protected|private|var)\s+(?:(?:static|readonly)\s+)*\??({n})\s+\$")), false),
        (re(&format!(r"#\[\s*({n})")), false),
    ]
});
lazy_re!(NAME_SPLIT, r#"\s*[|&,]\s*"#);
lazy_re!(NAMESPACE, r#"^[ \t]*namespace\s+([\w\\]+)\s*[;{]"#, "m");
lazy_re!(CLASS_LIKE, r#"^[ \t]*(?:(?:abstract|final|readonly)\s+)*(class|interface|trait|enum)\s+([A-Za-z_]\w*)"#, "m");
lazy_re!(FUNCTION, r#"^function\s+&?([A-Za-z_]\w*)\s*\("#, "m");
lazy_re!(USE_KW, r#"(?i)\buse\s+"#);
lazy_re!(USE_FN, r#"(?i)^(?:function|const)\s+"#);
lazy_re!(USE_GROUP, r#"^([\w\\]+)\\\{([^}]*)\}$"#);
lazy_re!(AS_SPLIT, r#"(?i)\s+as\s+"#);
lazy_re!(METHOD, r#"^[ \t]+((?:(?:public|protected|private|static|final|abstract)\s+)*)function\s+&?([A-Za-z_]\w*)\s*\("#, "m");
lazy_re!(HIDDEN, r#"\b(protected|private)\b"#);
lazy_re!(PHP_ATTR_LINE, r#"^\s*#\["#);
lazy_re!(PARAM_TYPE, r#"^(?:#\[[^\]]{0,500}\]\s*)*(?:(?:public|protected|private|readonly)\s+)*\??([\\\w]+)\s+&?(?:\.\.\.)?\$"#);
lazy_re!(INERTIA_RENDER, r#"\bInertia\s*::\s*render\s*\(\s*(?:component\s*:\s*)?(?:'([^'"]+)'|"([^'"]+)")"#);
lazy_re!(INERTIA_FN, r#"inertia\s*\(\s*(?:component\s*:\s*)?(?:'([^'"]+)'|"([^'"]+)")"#);
lazy_re!(SKIP, r#"\bRoute\s*::|->(?:prefix|group|middleware)\("#);
lazy_re!(PHP_START, r#"(?i)<\?(?:php\b|=)"#);

/// The `use` statements of bare PHP: (offset of `use`, function/const?, what).
fn use_statements(bare: &str) -> Vec<(usize, bool, String)> {
    let b = bare.as_bytes();
    let mut out = Vec::new();
    let mut resume = 0;
    for m in USE_KW.find_iter(bare) {
        let u = m.start();
        if u < resume {
            continue;
        }
        // (?<=^|[;{}]|<\?php)\s*use
        let mut k = u;
        while k > 0 && is_space(b[k - 1]) {
            k -= 1;
        }
        let ok = k == 0 || matches!(b[k - 1], b';' | b'{' | b'}') || (k >= 5 && bare[k - 5..k].eq_ignore_ascii_case("<?php"));
        if !ok {
            continue;
        }
        let mut p = m.end();
        if b.get(p) == Some(&b'(') {
            continue;
        }
        let func = USE_FN.find(&bare[p..]).map(|f| f.end());
        if let Some(f) = func {
            p += f;
        }
        // [^;{}(?\s][^;{}(?]* ending right before ; or {, then an optional {…} group, then \s*;
        let first = match b.get(p) {
            Some(&c) if !matches!(c, b';' | b'{' | b'}' | b'(' | b'?') && !is_space(c) => c,
            _ => continue,
        };
        let _ = first;
        let mut q = p + 1;
        while q < b.len() && !matches!(b[q], b';' | b'{' | b'}' | b'(' | b'?') {
            q += 1;
        }
        if q >= b.len() || !(b[q] == b';' || b[q] == b'{') {
            continue;
        }
        let mut e = q;
        if b[q] == b'{' {
            let mut r = q + 1;
            while r < b.len() && !matches!(b[r], b';' | b'{' | b'}' | b'?') {
                r += 1;
            }
            if r >= b.len() || b[r] != b'}' {
                continue;
            }
            e = r + 1;
        }
        let mut s = e;
        while s < b.len() && is_space(b[s]) {
            s += 1;
        }
        if s >= b.len() || b[s] != b';' {
            continue;
        }
        out.push((u, func.is_some(), bare[p..e].to_string()));
        resume = s + 1;
    }
    out
}

pub fn extract_php(src: &str) -> Out {
    let code = strip_php(src);
    let code = code.as_str();
    let at = Lines::new(code);
    let lines: Vec<&str> = src.split('\n').collect();
    let bare = php_bare(code);
    let bare = bare.as_str();
    let close = Close::new(bare);
    let ns = NAMESPACE.captures(bare).map(|c| gs(&c, 1).to_string());

    let mut symbols = Vec::new();
    let mut bodies: Vec<(usize, usize)> = Vec::new();
    let mut next_brace = Forward::new(bare, b'{');
    let mut next_semi = Forward::new(bare, b';');
    for m in CLASS_LIKE.captures_iter(bare) {
        let from = end(&m);
        let (Some(brace), semi) = (next_brace.next(from), next_semi.next(from)) else { continue };
        if semi.is_some_and(|s| s < brace) {
            continue;
        }
        symbols.push(Sym::new(gs(&m, 2), gs(&m, 1), at.at(start(&m))));
        bodies.push((brace + 1, close.at(brace)));
    }
    for m in FUNCTION.captures_iter(bare) {
        symbols.push(Sym::new(gs(&m, 1), "function", at.at(start(&m))));
    }
    bodies.sort();
    let mut outer: Vec<(usize, usize)> = Vec::new();
    for b in bodies {
        if outer.last().is_none_or(|l| b.0 >= l.1) {
            outer.push(b);
        }
    }
    let in_body = |pos: usize| {
        let k = outer.partition_point(|o| o.0 <= pos);
        k > 0 && pos < outer[k - 1].1
    };

    let mut uses: HashMap<String, String> = HashMap::new();
    let mut imports: Vec<Imp> = Vec::new();
    let mut traits: Vec<(String, u32)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let add = |imports: &mut Vec<Imp>, seen: &mut HashSet<String>, spec: Option<String>, line: u32, kind: &str| {
        let Some(spec) = spec.filter(|s| !s.is_empty()) else { return };
        if !seen.insert(spec.clone()) {
            return;
        }
        imports.push(Imp::new(spec, line).stmt().with("kind", kind));
    };
    for (pos, func, what) in use_statements(bare) {
        if func {
            continue;
        }
        let line = at.at(pos);
        if in_body(pos) {
            for t in what.split(',') {
                if !trim(t).is_empty() {
                    traits.push((trim(t).to_string(), line));
                }
            }
            continue;
        }
        let w = trim(&what);
        let items: Vec<String> = match USE_GROUP.captures(w) {
            Some(gm) => gs(&gm, 2).split(',').filter(|x| !trim(x).is_empty()).map(|x| format!("{}\\{}", gs(&gm, 1), trim(x))).collect(),
            None => w.split(',').map(String::from).collect(),
        };
        for item in items {
            let it = trim(&item);
            let it = it.strip_prefix('\\').unwrap_or(it);
            let mut sp = AS_SPLIT.split(it);
            let full = sp.next().unwrap_or("");
            let alias = sp.next();
            if full.is_empty() {
                continue;
            }
            let key = alias.unwrap_or_else(|| full.rsplit('\\').next().unwrap_or(full)).to_lowercase();
            uses.insert(key, full.to_string());
            add(&mut imports, &mut seen, Some(full.to_string()), line, "class");
        }
    }
    let cls = |name: &str| -> Option<String> {
        let name = trim(name);
        if name.is_empty() {
            return None;
        }
        if let Some(r) = name.strip_prefix('\\') {
            return Some(r.to_string());
        }
        let mut parts = name.split('\\');
        let head = parts.next().unwrap_or("");
        let rest: Vec<&str> = parts.collect();
        if NOT_CLASS.contains(head.to_lowercase().as_str()) && rest.is_empty() {
            return None;
        }
        if let Some(a) = uses.get(&head.to_lowercase()) {
            let mut v = vec![a.as_str()];
            v.extend(rest.iter());
            return Some(v.join("\\"));
        }
        if head.eq_ignore_ascii_case("namespace") {
            let mut v: Vec<&str> = ns.iter().map(|s| s.as_str()).collect();
            v.extend(rest.iter());
            return Some(v.join("\\"));
        }
        Some(match &ns {
            Some(n) => format!("{n}\\{name}"),
            None => name.to_string(),
        })
    };
    for (t, line) in traits.iter().rev() {
        add(&mut imports, &mut seen, cls(t), *line, "class");
    }
    for (r, lb) in PHP_REFS.iter() {
        let hits: Vec<regex::Captures> = if *lb {
            find_lb(r, bare, |i| {
                let p = prev(bare, i);
                !(is_ident(p) || p == b'\\' || p == b'>' || p == b':')
            })
            .collect()
        } else {
            r.captures_iter(bare).collect()
        };
        for m in hits {
            for name in NAME_SPLIT.split(gs(&m, 1)) {
                let n = trim(name.strip_prefix('?').unwrap_or(name));
                if n.is_empty() || (NOT_CLASS.contains(n.to_lowercase().as_str()) && !n.contains('\\')) {
                    continue;
                }
                add(&mut imports, &mut seen, cls(n), at.at(start(&m)), "class");
            }
        }
    }

    let mut methods = Vec::new();
    let mut method_lines: Vec<(u32, String)> = Vec::new();
    for m in METHOD.captures_iter(bare) {
        let line = at.at(start(&m));
        let mut k = line as usize - 1;
        while k > 0 && PHP_ATTR_LINE.is_match(lines.get(k - 1).copied().unwrap_or("")) {
            k -= 1;
        }
        let doc = comment_before(&lines, k, "");
        let open = end(&m) - 1;
        let mut types: Vec<String> = Vec::new();
        for p in php_parts(bare, bare, &close, open + 1, close.at(open).saturating_sub(1)) {
            if let Some(t) = PARAM_TYPE.captures(&p).map(|c| gs(&c, 1).to_string()) {
                if !NOT_CLASS.contains(t.to_lowercase().as_str()) {
                    if let Some(c) = cls(&t) {
                        if !types.contains(&c) {
                            types.push(c);
                        }
                    }
                }
            }
        }
        let mut o = Map::new();
        o.insert("name".into(), gs(&m, 2).into());
        o.insert("line".into(), line.into());
        if HIDDEN.is_match(gs(&m, 1)) {
            o.insert("hidden".into(), true.into());
        }
        if let Some(d) = doc {
            o.insert("doc".into(), d.into());
        }
        if !types.is_empty() {
            o.insert("types".into(), json!(types));
        }
        method_lines.push((line, gs(&m, 2).to_string()));
        methods.push(Value::Object(o));
    }
    let method_at = |line: u32| -> Option<String> {
        let k = method_lines.partition_point(|m| m.0 <= line);
        if k > 0 {
            Some(method_lines[k - 1].1.clone())
        } else {
            None
        }
    };
    for (pos, spec) in php_requires(code, bare, &close) {
        add(&mut imports, &mut seen, Some(spec), at.at(pos), "include");
    }

    let mut inertia = Vec::new();
    let mut hits: Vec<(usize, String)> = INERTIA_RENDER.captures_iter(code).map(|c| (start(&c), g(&c, 1).or(g(&c, 2)).unwrap_or("").to_string())).collect();
    hits.extend(
        find_lb(&INERTIA_FN, code, |i| {
            let p = prev(code, i);
            !(is_ident(p) || p == b'>' || p == b':' || p == b'\\')
        })
        .map(|c| (start(&c), g(&c, 1).or(g(&c, 2)).unwrap_or("").to_string())),
    );
    hits.sort();
    for (pos, page) in hits {
        let line = at.at(pos);
        let mut o = Map::new();
        o.insert("page".into(), page.into());
        o.insert("line".into(), line.into());
        if let Some(f) = method_at(line) {
            o.insert("fn".into(), f.into());
        }
        inertia.push(Value::Object(o));
    }

    let skip = |l: &str| SKIP.is_match(l);
    let (calls, hosts) = extract_calls(code, &at, Some(&skip));
    let classes: Vec<String> = symbols
        .iter()
        .filter(|s: &&Sym| s.kind != "function")
        .map(|s| match &ns {
            Some(n) => format!("{n}\\{}", s.name),
            None => s.name.clone(),
        })
        .collect();
    let mut extra = Map::new();
    extra.insert("mounts".into(), Value::Array(vec![]));
    if !classes.is_empty() {
        extra.insert("classes".into(), json!(classes));
    }
    if !methods.is_empty() {
        extra.insert("methods".into(), Value::Array(methods));
    }
    if !inertia.is_empty() {
        extra.insert("inertia".into(), Value::Array(inertia));
    }
    if let Some(m) = PHP_START.find(src) {
        extra.insert("phpStart".into(), at.at(m.start()).into());
    }
    Out { imports, symbols, routes: vec![], calls, hosts, extra, ..Default::default() }
}
