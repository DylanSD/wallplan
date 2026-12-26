//! Tree-sitter structure for Python, JavaScript, TypeScript/TSX, Rust, Go, Java and C#: import statements,
//! definitions and Python docstrings, read from a syntax tree instead of patterns, so code inside strings and
//! comments is never mistaken for an import and multi-line forms read right.
//!
//! The regex readers run first; this replaces their statement imports and their definitions. A parse is
//! bounded (file size, and a deadline checked while parsing); when it gives up, the regex results stand. When
//! the tree has syntax errors, what the regex found and the tree did not is kept as well.

use crate::calls::lazy_re;
use crate::docs::clean_doc;
use crate::js::parse_import_clause;
use crate::python::py_level;
use crate::util::*;
use crate::{Imp, Out, Sym};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::ops::ControlFlow;
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tree_sitter::{Language, Node, ParseOptions, Parser, Tree};

/// Files larger than this are left to the regex readers.
pub const TS_MAX_BYTES: usize = 3 << 19;
/// A parse that takes longer than this (plus a millisecond per 2 KB) is abandoned: real code parses at
/// tens of megabytes a second, so only text built to confuse the grammar comes near it.
pub const TS_DEADLINE: Duration = Duration::from_millis(100);
/// `<` nested deeper than this within one statement reads as hostile for the TypeScript grammar.
const MAX_ANGLE_DEPTH: u32 = 48;

/// Tree-sitter's TypeScript grammar treats each unclosed `<` after a name as a possible type argument list,
/// and a run of them (`.get<.get<.get<…`) makes its parse take time and memory that grow faster than the
/// text, without reaching the progress check. Real code closes its generics within a statement.
/// Brackets nested deeper than this make trees deep enough to overflow a thread's stack inside tree-sitter.
const MAX_BRACKET_DEPTH: u32 = 400;

fn brackets_plausible(src: &str) -> bool {
    let mut depth = 0u32;
    for &b in src.as_bytes() {
        match b {
            b'(' | b'[' | b'{' => {
                depth += 1;
                if depth > MAX_BRACKET_DEPTH {
                    return false;
                }
            }
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    true
}

fn angles_plausible(src: &str) -> bool {
    let mut depth = 0u32;
    for &b in src.as_bytes() {
        match b {
            b'<' => {
                depth += 1;
                if depth > MAX_ANGLE_DEPTH {
                    return false;
                }
            }
            b'>' => depth = depth.saturating_sub(1),
            b';' | b'{' | b'}' => depth = 0,
            _ => {}
        }
    }
    true
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum G {
    Python,
    Js,
    Ts,
    Tsx,
    Rust,
    Go,
    Java,
    CSharp,
}

fn grammar(lang: &str, path: &str) -> Option<G> {
    let p = path.to_ascii_lowercase();
    Some(match lang {
        "python" => G::Python,
        "javascript" | "typescript" => {
            if p.ends_with(".tsx") {
                G::Tsx
            } else if p.ends_with(".ts") || p.ends_with(".mts") || p.ends_with(".cts") {
                G::Ts
            } else if p.ends_with(".js") || p.ends_with(".jsx") || p.ends_with(".mjs") || p.ends_with(".cjs") {
                G::Js
            } else if lang == "typescript" {
                G::Ts
            } else {
                G::Js
            }
        }
        "rust" => G::Rust,
        "go" => G::Go,
        "java" => G::Java,
        "csharp" => G::CSharp,
        _ => return None,
    })
}

fn language(g: G) -> Language {
    match g {
        G::Python => tree_sitter_python::LANGUAGE.into(),
        G::Js => tree_sitter_javascript::LANGUAGE.into(),
        G::Ts => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        G::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        G::Rust => tree_sitter_rust::LANGUAGE.into(),
        G::Go => tree_sitter_go::LANGUAGE.into(),
        G::Java => tree_sitter_java::LANGUAGE.into(),
        G::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
    }
}

fn parse(src: &str, g: G) -> Option<Tree> {
    let mut parser = Parser::new();
    parser.set_language(&language(g)).ok()?;
    let started = Instant::now();
    let deadline = TS_DEADLINE + Duration::from_micros(src.len() as u64 / 2);
    let mut progress = |_: &tree_sitter::ParseState| if started.elapsed() > deadline { ControlFlow::Break(()) } else { ControlFlow::Continue(()) };
    let bytes = src.as_bytes();
    let mut read = |i: usize, _| if i < bytes.len() { &bytes[i..] } else { &[][..] };
    parser.parse_with_options(&mut read, None, Some(ParseOptions::new().progress_callback(&mut progress)))
}

/// Read imports and definitions from a syntax tree when the language has a grammar here.
pub fn refine(src: &str, lang: &str, path: &str, out: &mut Out) {
    let Some(g) = grammar(lang, path) else { return };
    if src.len() > TS_MAX_BYTES {
        return;
    }
    if !brackets_plausible(src) {
        return;
    }
    if matches!(g, G::Js | G::Ts | G::Tsx | G::CSharp | G::Java | G::Rust) && !angles_plausible(src) {
        return;
    }
    let Some(tree) = parse(src, g) else { return };
    let root = tree.root_node();
    let cx = Cx { src, lines: Lines::new(src) };
    let (imports, symbols) = match g {
        G::Python => python(&cx, root, out),
        G::Js | G::Ts | G::Tsx => js(&cx, root),
        G::Rust => rust(&cx, root),
        G::Go => go(&cx, root),
        G::Java => java(&cx, root),
        G::CSharp => csharp(&cx, root),
    };
    let broken = root.has_error();
    // statement imports and definitions come from the tree; the rest (Django include(), a file's own
    // package or namespace) stays as the regex reader made it
    let old_imports = std::mem::take(&mut out.imports);
    let specs: HashSet<String> = imports.iter().map(|i| i.spec.clone()).collect();
    let mut merged = imports;
    for i in old_imports {
        if !i.stmt || (broken && !specs.contains(&i.spec)) {
            merged.push(i);
        }
    }
    out.imports = merged;
    {
        let names: HashSet<String> = symbols.iter().map(|s| s.name.clone()).collect();
        let old = std::mem::take(&mut out.symbols);
        let mut syms = symbols;
        if broken {
            syms.extend(old.into_iter().filter(|s| !names.contains(&s.name)));
        }
        if g == G::Python {
            syms.sort_by_key(|s| s.line);
        }
        out.symbols = syms;
    }
    out.parser = "tree-sitter";
}

struct Cx<'a> {
    src: &'a str,
    lines: Lines,
}
impl<'a> Cx<'a> {
    fn text(&self, n: Node) -> &'a str {
        slice(self.src, n.start_byte(), n.end_byte())
    }
    fn line(&self, n: Node) -> u32 {
        self.lines.at(n.start_byte())
    }
}

/// Every node, depth first, without recursion; `f` answers whether to go inside.
fn walk(root: Node, mut f: impl FnMut(Node) -> bool) {
    let mut c = root.walk();
    loop {
        let n = c.node();
        if f(n) && c.goto_first_child() {
            continue;
        }
        loop {
            if c.goto_next_sibling() {
                break;
            }
            if !c.goto_parent() {
                return;
            }
        }
    }
}

fn named_children(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.named_children(&mut c).collect()
}
fn children(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.children(&mut c).collect()
}

// ---------------------------------------------------------------- Python

lazy_re!(PY_STR_OPEN, r#"^[rRbBuUfF]{0,2}("""|''')"#);

fn py_docstring(cx: &Cx, block: Option<Node>) -> Option<Option<String>> {
    let first = block.and_then(|b| named_children(b).into_iter().find(|c| c.kind() != "comment"))?;
    if first.kind() != "expression_statement" {
        return Some(None);
    }
    let s = named_children(first).into_iter().next()?;
    if s.kind() != "string" {
        return Some(None);
    }
    let t = cx.text(s);
    let Some(m) = PY_STR_OPEN.captures(t) else { return Some(None) };
    let q = gs(&m, 1);
    let body = &t[end(&m)..];
    let body = body.strip_suffix(q).unwrap_or(body);
    // as Floorplan reads it: the first 40 lines of a long one
    let body: String = body.split('\n').take(41).collect::<Vec<_>>().join("\n");
    Some(clean_doc(&body))
}

fn python(cx: &Cx, root: Node, out: &mut Out) -> (Vec<Imp>, Vec<Sym>) {
    let mut imports = Vec::new();
    let mut symbols = Vec::new();
    walk(root, |n| {
        match n.kind() {
            "import_statement" => {
                for c in named_children(n) {
                    let (module, alias) = match c.kind() {
                        "aliased_import" => (c.child_by_field_name("name").map(|x| cx.text(x)), c.child_by_field_name("alias").map(|x| cx.text(x))),
                        "dotted_name" => (Some(cx.text(c)), None),
                        _ => (None, None),
                    };
                    if let Some(m) = module {
                        let mut i = Imp::new(m, cx.line(n)).stmt();
                        if let Some(a) = alias {
                            i.x.insert("alias".into(), a.into());
                        }
                        imports.push(i);
                    }
                }
                false
            }
            "import_from_statement" | "future_import_statement" => {
                let spec: String = if n.kind() == "future_import_statement" {
                    "__future__".into()
                } else {
                    n.child_by_field_name("module_name").map(|m| cx.text(m).chars().filter(|c| !c.is_whitespace()).collect()).unwrap_or_default()
                };
                let mut names = Vec::new();
                let mut aliases = Map::new();
                let mut cur = n.walk();
                for c in n.children_by_field_name("name", &mut cur) {
                    match c.kind() {
                        "aliased_import" => {
                            let orig = c.child_by_field_name("name").map(|x| cx.text(x)).unwrap_or("");
                            let alias = c.child_by_field_name("alias").map(|x| cx.text(x)).unwrap_or("");
                            names.push(orig.to_string());
                            aliases.insert(alias.to_string(), orig.into());
                        }
                        _ => names.push(cx.text(c).to_string()),
                    }
                }
                let mut i = Imp::new(spec.clone(), cx.line(n)).stmt().with("aliases", Value::Object(aliases)).with("from", true);
                i.names = names;
                i.level = py_level(&spec);
                imports.push(i);
                false
            }
            "function_definition" | "class_definition" => {
                // module level only, as `^def` / `^class` read it
                let top = n.parent().is_some_and(|p| p.kind() == "module" || (p.kind() == "decorated_definition" && p.parent().is_some_and(|pp| pp.kind() == "module")));
                if top && n.start_position().column == 0 {
                    // `^def[ \t]+([A-Za-z]\w*)`: names starting with `_` are the module's own
                    if let Some(name) = n.child_by_field_name("name").filter(|x| cx.text(*x).as_bytes().first().is_some_and(|c| c.is_ascii_alphabetic())) {
                        let kind = if n.kind() == "class_definition" { "class" } else { "function" };
                        let mut s = Sym::new(cx.text(name), kind, cx.line(n));
                        if let Some(d) = py_docstring(cx, n.child_by_field_name("body")) {
                            s.doc = d;
                        }
                        symbols.push(s);
                    }
                }
                true
            }
            _ => true,
        }
    });
    // the module docstring, else the comment block at the top (pyDocAfter's fallback)
    match py_docstring(cx, Some(root)) {
        Some(Some(d)) => {
            out.doc = Some(d);
            out.doc_done = true;
        }
        Some(None) => {
            let first = named_children(root).into_iter().find(|c| c.kind() != "comment");
            let future = first.is_some_and(|f| f.kind() == "future_import_statement");
            if !future {
                let lines: Vec<&str> = cx.src.split('\n').collect();
                out.doc = crate::docs::hash_header(&lines);
                out.doc_done = true;
            }
        }
        None => {}
    }
    (imports, symbols)
}

// ---------------------------------------------------------------- JavaScript / TypeScript

fn string_value<'a>(cx: &Cx<'a>, n: Node) -> Option<&'a str> {
    if n.kind() != "string" {
        return None;
    }
    let t = cx.text(n);
    if t.len() >= 2 {
        Some(&t[1..t.len() - 1])
    } else {
        None
    }
}

fn first_string_arg<'a>(cx: &Cx<'a>, call: Node) -> Option<&'a str> {
    let args = call.child_by_field_name("arguments")?;
    let first = named_children(args).into_iter().next()?;
    if named_children(args).len() != 1 {
        return None;
    }
    string_value(cx, first).filter(|s| !s.is_empty() && !s.contains('\n'))
}

fn is_ident_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty() && (b[0].is_ascii_alphabetic() || b[0] == b'_' || b[0] == b'$') && b.iter().all(|&c| is_ident(c))
}

fn require_locals(cx: &Cx, call: Node) -> Map<String, Value> {
    let mut locals = Map::new();
    // const x = require(…) / const { a, b: c } = await require(…); as Floorplan reads it, also when the
    // require starts a longer expression (`const router = require('./routes')(app)`, `require('x').Router()`)
    let mut cur = call;
    let mut p = call.parent();
    while let Some(x) = p {
        let leftmost = match x.kind() {
            "await_expression" | "parenthesized_expression" => true,
            "member_expression" | "subscript_expression" => x.child_by_field_name("object").is_some_and(|o| o.id() == cur.id()),
            "call_expression" => x.child_by_field_name("function").is_some_and(|o| o.id() == cur.id()),
            _ => false,
        };
        if !leftmost {
            break;
        }
        cur = x;
        p = x.parent();
    }
    let Some(decl) = p.filter(|x| x.kind() == "variable_declarator") else { return locals };
    if decl.parent().is_none_or(|d| !matches!(d.kind(), "lexical_declaration" | "variable_declaration")) {
        return locals;
    }
    let Some(name) = decl.child_by_field_name("name") else { return locals };
    match name.kind() {
        "identifier" => {
            locals.insert(cx.text(name).into(), "default".into());
        }
        "object_pattern" => {
            for c in named_children(name) {
                match c.kind() {
                    "shorthand_property_identifier_pattern" => {
                        locals.insert(cx.text(c).into(), cx.text(c).into());
                    }
                    "pair_pattern" => {
                        let k = c.child_by_field_name("key").map(|x| cx.text(x)).unwrap_or("");
                        let v = c.child_by_field_name("value").map(|x| cx.text(x)).unwrap_or("");
                        if is_ident_name(k) && is_ident_name(v) {
                            locals.insert(v.into(), k.into());
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    locals
}

fn js(cx: &Cx, root: Node) -> (Vec<Imp>, Vec<Sym>) {
    let mut imports = Vec::new();
    let mut symbols: Vec<Sym> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |symbols: &mut Vec<Sym>, name: &str, kind: &str, line: u32, def: bool| {
        if name.is_empty() || !seen.insert(format!("{name}{}", if def { "#d" } else { "" })) {
            return;
        }
        let mut s = Sym::new(name, kind, line);
        s.default = def;
        symbols.push(s);
    };
    walk(root, |n| {
        match n.kind() {
            "import_statement" => {
                let Some(spec) = n.child_by_field_name("source").and_then(|s| string_value(cx, s)) else { return false };
                if spec.is_empty() || spec.contains('\n') {
                    return false;
                }
                let clause = children(n).into_iter().find(|c| c.kind() == "import_clause");
                let require = children(n).into_iter().any(|c| c.kind() == "import_require_clause");
                let mut i = Imp::new(spec, cx.line(n)).stmt();
                if let Some(c) = clause {
                    let (names, locals) = parse_import_clause(cx.text(c));
                    i.names = names;
                    i.x.insert("locals".into(), Value::Object(locals));
                } else if require {
                    i.x.insert("locals".into(), Value::Object(Map::new()));
                }
                imports.push(i);
                false
            }
            "export_statement" => {
                // decorators (`@Controller() export class …`) are part of the statement; its line is the keyword's
                let line = children(n).into_iter().find(|c| c.kind() == "export").map(|c| cx.line(c)).unwrap_or_else(|| cx.line(n));
                let def = children(n).iter().any(|c| c.kind() == "default");
                if let Some(src) = n.child_by_field_name("source").and_then(|s| string_value(cx, s)) {
                    let mut i = Imp::new(src, line).stmt();
                    if let Some(c) = children(n).into_iter().find(|c| c.kind() == "export_clause") {
                        let (names, locals) = parse_import_clause(cx.text(c));
                        i.names = names;
                        i.x.insert("exported".into(), Value::Object(locals));
                    }
                    i.reexport = true;
                    imports.push(i);
                    return false;
                }
                if let Some(d) = n.child_by_field_name("declaration") {
                    let d = if d.kind() == "ambient_declaration" { named_children(d).into_iter().next().unwrap_or(d) } else { d };
                    let kind = match d.kind() {
                        "function_declaration" | "generator_function_declaration" | "function_signature" | "function_expression" => Some("function"),
                        "class_declaration" | "abstract_class_declaration" | "class" => Some("class"),
                        "interface_declaration" => Some("interface"),
                        "type_alias_declaration" => Some("type"),
                        "enum_declaration" => Some("enum"),
                        "lexical_declaration" | "variable_declaration" => {
                            for v in named_children(d).into_iter().filter(|v| v.kind() == "variable_declarator") {
                                if let Some(name) = v.child_by_field_name("name").filter(|x| x.kind() == "identifier") {
                                    add(&mut symbols, cx.text(name), "const", line, def);
                                }
                            }
                            None
                        }
                        _ => None,
                    };
                    if let (Some(k), Some(name)) = (kind, d.child_by_field_name("name")) {
                        add(&mut symbols, cx.text(name), k, line, def);
                    }
                    return true;
                }
                if def {
                    if let Some(v) = n.child_by_field_name("value") {
                        match v.kind() {
                            "identifier" => add(&mut symbols, cx.text(v), "default", line, true),
                            "function_expression" | "generator_function" | "class" | "function" => {
                                if let Some(name) = v.child_by_field_name("name") {
                                    add(&mut symbols, cx.text(name), if v.kind() == "class" { "class" } else { "function" }, line, true);
                                }
                            }
                            _ => {}
                        }
                    }
                    // `export default function Foo() {}` parses as a declaration in some grammars
                    for c in named_children(n) {
                        if matches!(c.kind(), "function_declaration" | "generator_function_declaration" | "class_declaration" | "abstract_class_declaration") {
                            if let Some(name) = c.child_by_field_name("name") {
                                add(&mut symbols, cx.text(name), if c.kind().contains("class") { "class" } else { "function" }, line, true);
                            }
                        }
                    }
                    return true;
                }
                if let Some(c) = children(n).into_iter().find(|c| c.kind() == "export_clause") {
                    for s in named_children(c).into_iter().filter(|s| s.kind() == "export_specifier") {
                        let name = s.child_by_field_name("name").map(|x| cx.text(x)).unwrap_or("");
                        let alias = s.child_by_field_name("alias").map(|x| cx.text(x));
                        add(&mut symbols, alias.unwrap_or(name), "export", line, alias == Some("default"));
                    }
                }
                true
            }
            "call_expression" => {
                let Some(f) = n.child_by_field_name("function") else { return true };
                if f.kind() == "import" {
                    if let Some(spec) = first_string_arg(cx, n) {
                        let mut i = Imp::new(spec, cx.line(n)).stmt();
                        i.dynamic = true;
                        imports.push(i);
                    }
                } else if f.kind() == "identifier" && cx.text(f) == "require" {
                    if let Some(spec) = first_string_arg(cx, n) {
                        let locals = require_locals(cx, n);
                        let names: Vec<String> = locals.values().filter_map(|v| v.as_str().map(String::from)).collect();
                        let mut i = Imp::new(spec, cx.line(n)).stmt().with("locals", Value::Object(locals));
                        i.names = names;
                        imports.push(i);
                    }
                }
                true
            }
            "expression_statement" => {
                // module.exports = X
                if let Some(a) = named_children(n).into_iter().next().filter(|a| a.kind() == "assignment_expression") {
                    let left = a.child_by_field_name("left").map(|l| cx.text(l));
                    if left == Some("module.exports") {
                        let right = a.child_by_field_name("right");
                        let name = right.filter(|r| r.kind() == "identifier").map(|r| cx.text(r)).unwrap_or("module.exports");
                        add(&mut symbols, name, "default", cx.line(n), true);
                    }
                }
                true
            }
            _ => true,
        }
    });
    (imports, symbols)
}

// ---------------------------------------------------------------- Rust

lazy_re!(USE_PATH, r#"^[\w:]+"#);

fn rust(cx: &Cx, root: Node) -> (Vec<Imp>, Vec<Sym>) {
    let mut imports = Vec::new();
    let mut symbols = Vec::new();
    walk(root, |n| {
        let vis = || children(n).into_iter().find(|c| c.kind() == "visibility_modifier").map(|v| cx.text(v));
        match n.kind() {
            "mod_item" => {
                if n.child_by_field_name("body").is_none() {
                    if let Some(name) = n.child_by_field_name("name") {
                        imports.push(Imp::new(cx.text(name), cx.line(n)).stmt().with("kind", "mod"));
                    }
                }
                true
            }
            "use_declaration" => {
                if let Some(arg) = n.child_by_field_name("argument") {
                    if let Some(m) = USE_PATH.find(cx.text(arg)) {
                        imports.push(Imp::new(m.as_str(), cx.line(n)).stmt().with("kind", "use"));
                    }
                }
                false
            }
            "function_item" | "struct_item" | "enum_item" | "trait_item" | "type_item" | "const_item" | "static_item" | "function_signature_item" => {
                if vis() == Some("pub") {
                    if let Some(name) = n.child_by_field_name("name") {
                        let kind = match n.kind() {
                            "function_item" | "function_signature_item" => "function",
                            "struct_item" => "struct",
                            "enum_item" => "enum",
                            "trait_item" => "trait",
                            "type_item" => "type",
                            "const_item" => "const",
                            _ => "static",
                        };
                        symbols.push(Sym::new(cx.text(name), kind, cx.line(n)));
                    }
                }
                true
            }
            _ => true,
        }
    });
    (imports, symbols)
}

// ---------------------------------------------------------------- Go

fn go(cx: &Cx, root: Node) -> (Vec<Imp>, Vec<Sym>) {
    let mut imports = Vec::new();
    let mut symbols = Vec::new();
    let exported = |s: &str| s.as_bytes().first().is_some_and(|c| c.is_ascii_uppercase());
    walk(root, |n| {
        match n.kind() {
            "import_spec" => {
                if let Some(p) = n.child_by_field_name("path") {
                    let t = cx.text(p);
                    if t.len() >= 2 {
                        imports.push(Imp::new(&t[1..t.len() - 1], cx.line(n)).stmt());
                    }
                }
                false
            }
            "function_declaration" | "method_declaration" => {
                if let Some(name) = n.child_by_field_name("name").map(|x| cx.text(x)).filter(|s| exported(s)) {
                    symbols.push(Sym::new(name, "function", cx.line(n)));
                }
                false
            }
            "type_spec" | "type_alias" => {
                if let Some(name) = n.child_by_field_name("name").map(|x| cx.text(x)).filter(|s| exported(s)) {
                    let kind = match n.child_by_field_name("type").map(|t| t.kind()) {
                        Some("struct_type") if n.kind() == "type_spec" => "struct",
                        Some("interface_type") if n.kind() == "type_spec" => "interface",
                        _ => "type",
                    };
                    symbols.push(Sym::new(name, kind, cx.line(n)));
                }
                false
            }
            "function_literal" | "block" => false,
            _ => true,
        }
    });
    (imports, symbols)
}

// ---------------------------------------------------------------- Java

fn java(cx: &Cx, root: Node) -> (Vec<Imp>, Vec<Sym>) {
    let mut imports = Vec::new();
    let mut symbols = Vec::new();
    walk(root, |n| {
        match n.kind() {
            "import_declaration" => {
                let mut spec = String::new();
                for c in children(n) {
                    match c.kind() {
                        "scoped_identifier" | "identifier" => spec = cx.text(c).chars().filter(|c| !c.is_whitespace()).collect(),
                        "asterisk" => spec.push_str(".*"),
                        _ => {}
                    }
                }
                if !spec.is_empty() {
                    imports.push(Imp::new(spec, cx.line(n)).stmt());
                }
                false
            }
            "class_declaration" | "interface_declaration" | "enum_declaration" | "record_declaration" => {
                let mods = children(n).into_iter().find(|c| c.kind() == "modifiers").map(|m| cx.text(m)).unwrap_or("");
                let hidden = mods.split_whitespace().any(|w| matches!(w, "private" | "protected" | "static"));
                if !hidden {
                    if let Some(name) = n.child_by_field_name("name") {
                        let kind = n.kind().trim_end_matches("_declaration");
                        symbols.push(Sym::new(cx.text(name), kind, cx.line(name)));
                    }
                }
                true
            }
            "block" | "method_declaration" | "constructor_declaration" => false,
            _ => true,
        }
    });
    (imports, symbols)
}

// ---------------------------------------------------------------- C#

lazy_re!(CS_USING, r#"^(global\s+)?using\s+(?:static\s+)?(?:\w+\s*=\s*)?([\w.]+)\s*;"#);

fn csharp(cx: &Cx, root: Node) -> (Vec<Imp>, Vec<Sym>) {
    let mut imports = Vec::new();
    let mut symbols = Vec::new();
    walk(root, |n| {
        match n.kind() {
            "using_directive" => {
                if let Some(m) = CS_USING.captures(cx.text(n)) {
                    let i = Imp::new(gs(&m, 2), cx.line(n)).stmt();
                    imports.push(if g(&m, 1).is_some() { i.with("global", true) } else { i });
                }
                false
            }
            "class_declaration" | "interface_declaration" | "enum_declaration" | "record_declaration" | "struct_declaration" | "record_struct_declaration" => {
                let hidden = children(n).into_iter().filter(|c| c.kind() == "modifier").any(|m| matches!(cx.text(m), "private" | "protected"));
                if !hidden {
                    if let Some(name) = n.child_by_field_name("name") {
                        let kind = match n.kind() {
                            "record_struct_declaration" => "record",
                            k => k.trim_end_matches("_declaration"),
                        };
                        symbols.push(Sym::new(cx.text(name), kind, cx.line(name)));
                    }
                }
                true
            }
            "block" | "method_declaration" | "constructor_declaration" | "property_declaration" => false,
            _ => true,
        }
    });
    (imports, symbols)
}
