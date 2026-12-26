//! Java, Kotlin, Scala, Groovy: imports (plus the file's own package), classes, top-level declarations,
//! names the code mentions, Spring routes. Port of Floorplan's extractJvm.

use crate::calls::{extract_calls, lazy_re};
use crate::util::*;
use crate::{Imp, Out, Rt, Sym};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::LazyLock;

lazy_re!(PACKAGE, r#"^[ \t]*package\s+([\w.]+)"#, "m");
lazy_re!(IMPORT, r#"^[ \t]*import\s+(?:static\s+)?([\w.*]+)"#, "m");
lazy_re!(CLASS, r#"^[ \t]*(?:public\s+|internal\s+)?(?:abstract\s+|final\s+|data\s+|sealed\s+|open\s+)*(class|interface|enum|record|object)\s+(\w+)"#, "m");
lazy_re!(JVM_TOP, r#"^(?:@[\w.]+(?:\([^)\n]{0,300}\))?[ \t]+){0,10}((?:(?:public|internal|protected|private|abstract|final|open|sealed|data|enum|annotation|value|inline|inner|const|lateinit|suspend|tailrec|operator|infix|external|expect|actual|static|strictfp|non-sealed|case|implicit)[ \t]+){0,10})(fun[ \t]+interface|@interface|class|interface|object|trait|record|enum|typealias|fun|val|var)[ \t]+([^\n]{1,400})"#, "m");
lazy_re!(ANGLES, r#"<[^<>\n]{0,200}>"#);
lazy_re!(PRIVATE, r#"\bprivate\b"#);
lazy_re!(VAL_SPLIT, r#"[:=]|[ \t]by[ \t]"#);
lazy_re!(BACKTICK_NAME, r#"^`?(\w+)"#);
lazy_re!(IDENT_FULL, r#"^[A-Za-z_]\w*$"#);
lazy_re!(CLASS_PREFIX, r#"@RequestMapping\(\s*(?:value\s*=\s*|path\s*=\s*)?"([^"]*)"[^)]{0,500}\)\s*(?:@\w+(?:\([^)]{0,500}\))?\s*){0,20}(?:public\s+)?class"#);
lazy_re!(MAPPING, r#"@(Get|Post|Put|Patch|Delete|Request)Mapping\(\s*(?:value\s*=\s*|path\s*=\s*)?"([^"]*)""#);
lazy_re!(SKIP, r#"@\w+Mapping"#);
lazy_re!(PKG_IMPORT_LINE, r#"^[ \t]*(?:package|import)[ \t][^\n]*"#, "m");
lazy_re!(OWN_DECL, r#"\b(?:val|var|fun|class|interface|object|enum|record|typealias)[ \t]+`?(\w+)"#);
lazy_re!(NAME, r#"[A-Za-z_]\w{0,99}"#);

fn jvm_top_name(kind: &str, rest: &str) -> Option<String> {
    let mut head: String = match kind {
        "fun" => rest.split('(').next().unwrap_or("").to_string(),
        "val" | "var" => VAL_SPLIT.split(rest).next().unwrap_or("").to_string(),
        _ => return BACKTICK_NAME.captures(rest).map(|c| gs(&c, 1).to_string()),
    };
    let mut i = 0;
    while i < 4 && head.contains('<') {
        head = ANGLES.replace_all(&head, "").into_owned();
        i += 1;
    }
    let first = trim(&head).split([' ', '\t']).next().unwrap_or("");
    let name = last_dot(first).replace('`', "");
    if IDENT_FULL.is_match(&name) {
        Some(name)
    } else {
        None
    }
}

/// String and character literals blanked (Kotlin raw strings too); an unclosed quote ends at its line's end.
pub fn strip_jvm_strings(code: &str) -> String {
    let c = code.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(c.len());
    let mut from = 0;
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch != b'"' && ch != b'\'' {
            i += 1;
            continue;
        }
        let j = if ch == b'"' && c[i..].starts_with(b"\"\"\"") {
            find_bytes(c, b"\"\"\"", i + 3).map(|j| j + 3).unwrap_or(c.len())
        } else {
            let mut j = i + 1;
            while j < c.len() && c[j] != ch && c[j] != b'\n' {
                j += if c[j] == b'\\' { 2 } else { 1 };
            }
            (j + 1).min(c.len())
        };
        out.extend_from_slice(&c[from..i]);
        out.extend(c[i..j].iter().map(|&b| if b == b'\n' { b'\n' } else { b' ' }));
        from = j;
        i = j;
    }
    out.extend_from_slice(&c[from.min(c.len())..]);
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Every name the text mentions, minus those `own` matches, space-separated, at most 20,000.
pub fn mentions(text: &str, own_re: &Regex) -> String {
    let own: HashSet<&str> = own_re.captures_iter(text).map(|c| gs(&c, 1)).collect();
    let mut seen: Vec<&str> = Vec::new();
    let mut set: HashSet<&str> = HashSet::new();
    for m in NAME.find_iter(text) {
        if set.len() >= 20000 {
            break;
        }
        // a name preceded by a word character is a part of a longer one, as /[A-Za-z_]\w{0,99}/g reads it
        let n = m.as_str();
        if !own.contains(n) && set.insert(n) {
            seen.push(n);
        }
    }
    seen.join(" ")
}

pub fn extract_jvm(src: &str) -> Out {
    let code = strip_cstyle(src);
    let code = code.as_str();
    let at = Lines::new(code);
    let pkg_m = PACKAGE.captures(code);
    let pkg = pkg_m.as_ref().map(|m| gs(m, 1).to_string());
    let mut imports: Vec<Imp> = IMPORT.captures_iter(code).map(|m| Imp::new(gs(&m, 1), at.at(start(&m))).stmt()).collect();
    if let (Some(p), Some(m)) = (&pkg, &pkg_m) {
        imports.push(Imp::new(format!("{p}.*"), at.at(start(m))).with("implicit", true));
    }
    let symbols: Vec<Sym> = CLASS.captures_iter(code).map(|m| Sym::new(gs(&m, 2), gs(&m, 1), at.at(start(&m)))).collect();
    let mut decls: Vec<String> = Vec::new();
    if pkg.is_some() {
        for m in JVM_TOP.captures_iter(code) {
            if PRIVATE.is_match(gs(&m, 1)) {
                continue;
            }
            let k = gs(&m, 2);
            let kind = if k.starts_with("fun") && k != "fun" { "interface".to_string() } else { k.replace('@', "") };
            if let Some(name) = jvm_top_name(&kind, gs(&m, 3)) {
                if !decls.contains(&name) {
                    decls.push(name);
                }
            }
        }
    }
    let class_prefix = CLASS_PREFIX.captures(code).map(|c| gs(&c, 1).to_string()).unwrap_or_default();
    let mut routes = Vec::new();
    for m in MAPPING.captures_iter(code) {
        if gs(&m, 1) == "Request" && gs(&m, 2) == class_prefix {
            continue;
        }
        let method = if gs(&m, 1) == "Request" { "ANY".to_string() } else { gs(&m, 1).to_uppercase() };
        routes.push(Rt { method, path: format!("{class_prefix}{}", gs(&m, 2)), line: at.at(start(&m)), ..Default::default() });
    }
    let skip = |l: &str| SKIP.is_match(l);
    let (calls, hosts) = extract_calls(code, &at, Some(&skip));
    let mut extra = Map::new();
    extra.insert("mounts".into(), Value::Array(vec![]));
    extra.insert("pkg".into(), pkg.clone().map(Value::from).unwrap_or(Value::Null));
    if pkg.is_some() {
        extra.insert("decls".into(), json!(decls));
        let text = PKG_IMPORT_LINE.replace_all(&strip_jvm_strings(code), "").into_owned();
        extra.insert("mentions".into(), mentions(&text, &OWN_DECL).into());
    }
    Out { imports, symbols, routes, calls, hosts, extra, ..Default::default() }
}
