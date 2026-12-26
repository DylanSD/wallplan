//! Nuxt auto-imports: components and composables a file uses with no import line. Port of Floorplan's
//! `lib/nuxt.mjs`. The name → file lists come from `.nuxt/components.d.ts` and `.nuxt/imports.d.ts` when the
//! app has been built, else from Nuxt's folder conventions.

use crate::facts::SFile;
use crate::util::{basename, dirname, join, normalize};
use regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

const MAX_LIST_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
const TRY_EXT: &[&str] = &["", ".ts", ".js", ".mjs", ".mts", ".tsx", ".jsx", ".vue", "/index.ts", "/index.js", "/index.mjs"];

struct Re {
    config: Regex,
    component_ext: Regex,
    script_ext: Regex,
    client_server: Regex,
    src_dir: Regex,
    app_folders: Regex,
    rel_spec: Regex,
    ignored_base: Regex,
    comp_list: Regex,
    export_list: Regex,
    const_list: Regex,
    type_prefix: Regex,
    as_split: Regex,
    ident: Regex,
    not_component: Regex,
    top_script: Regex,
    not_script: Regex,
    line_comment: Regex,
    own_decl: Regex,
    own_import: Regex,
    ident_g: Regex,
    template: Regex,
    tsx: Regex,
    tag: Regex,
    lazy: Regex,
    call: Regex,
    server: Regex,
    dts: Regex,
}
fn re() -> &'static Re {
    static R: OnceLock<Re> = OnceLock::new();
    R.get_or_init(|| Re {
        config: Regex::new(r"(^|/)nuxt\.config\.(ts|js|mjs|cjs|mts)$").unwrap(),
        component_ext: Regex::new(r"\.(vue|tsx|jsx|ts|js)$").unwrap(),
        script_ext: Regex::new(r"\.(ts|js|mjs|mts|tsx|jsx)$").unwrap(),
        client_server: Regex::new(r"\.(client|server)$").unwrap(),
        src_dir: Regex::new(r#"\bsrcDir\s*:\s*['"]([^'"\n]{1,200})['"]"#).unwrap(),
        app_folders: Regex::new(r"^(pages|components|composables|layouts)/").unwrap(),
        rel_spec: Regex::new(r"^\.{1,2}/").unwrap(),
        ignored_base: Regex::new(r"(^|/)(node_modules|\.nuxt)(/|$)").unwrap(),
        comp_list: Regex::new(r#"['"]?([A-Z][A-Za-z0-9_$]{0,200})['"]?\s*:\s*(?:[A-Za-z0-9_]{1,60}<\s*)?typeof\s+import\(\s*["']([^"'\n]{1,500})["']\s*\)"#).unwrap(),
        export_list: Regex::new(r#"\bexport\s*\{([^}]*)\}\s*from\s*['"]([^'"\n]{1,500})['"]"#).unwrap(),
        const_list: Regex::new(r#"\bconst\s+([A-Za-z_$][A-Za-z0-9_$]{0,200})\s*:\s*typeof\s+import\(\s*['"]([^'"\n]{1,500})['"]\s*\)"#).unwrap(),
        type_prefix: Regex::new(r"^type\s+").unwrap(),
        as_split: Regex::new(r"\s+as\s+").unwrap(),
        ident: Regex::new(r"^[A-Za-z_$][A-Za-z0-9_$]*$").unwrap(),
        not_component: Regex::new(r"\.d\.ts$|\.(test|spec|stories)\.").unwrap(),
        top_script: Regex::new(r"^(composables|utils)/([^/]+|[^/]+/index\.[a-z]+)$").unwrap(),
        not_script: Regex::new(r"\.d\.ts$|\.(test|spec)\.").unwrap(),
        line_comment: Regex::new(r#"(^|[^:\\'"`])//[^\n]*"#).unwrap(),
        own_decl: Regex::new(r"\b(?:function\*?|class|const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)").unwrap(),
        own_import: Regex::new(r#"\bimport\s+(?:type\s+)?([^'";]*?)\s+from\s+['"]"#).unwrap(),
        ident_g: Regex::new(r"[A-Za-z_$][A-Za-z0-9_$]*").unwrap(),
        template: Regex::new(r"(?s)<template\b.*</template>").unwrap(),
        tsx: Regex::new(r"\.(tsx|jsx)$").unwrap(),
        tag: Regex::new(r"<([A-Za-z][A-Za-z0-9_-]{0,200})[\s/>]").unwrap(),
        lazy: Regex::new(r"^Lazy[A-Z]").unwrap(),
        call: Regex::new(r"([A-Za-z_$][A-Za-z0-9_$]{0,200})\s*\(").unwrap(),
        server: Regex::new(r"^server/").unwrap(),
        dts: Regex::new(r"\.d\.ts$").unwrap(),
    })
}

/// `[A-Z]?[a-z0-9]+|[A-Z]+(?![a-z])` over the text.
fn words(s: &str) -> Vec<String> {
    let b = s.as_bytes();
    let low = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_uppercase() && i + 1 < b.len() && low(b[i + 1]) {
            let s0 = i;
            i += 1;
            while i < b.len() && low(b[i]) {
                i += 1;
            }
            out.push(s[s0..i].to_string());
        } else if low(c) {
            let s0 = i;
            while i < b.len() && low(b[i]) {
                i += 1;
            }
            out.push(s[s0..i].to_string());
        } else if c.is_ascii_uppercase() {
            let s0 = i;
            while i < b.len() && b[i].is_ascii_uppercase() {
                i += 1;
            }
            if i < b.len() && b[i].is_ascii_lowercase() {
                i -= 1;
            }
            out.push(s[s0..i].to_string());
        } else {
            i += 1;
        }
    }
    out
}

fn cap(p: &str) -> String {
    let mut c = p.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}
fn pascal(parts: &[String]) -> String {
    parts.iter().map(|p| cap(p)).collect()
}

/// A component's name from its place under components/, the way Nuxt names it.
pub fn component_name(rel_path: &str) -> Option<String> {
    let mut segs: Vec<&str> = rel_path.split('/').collect();
    let last = segs.pop().unwrap_or("");
    let file = re().client_server.replace(&re().component_ext.replace(last, ""), "").to_string();
    let file_parts = if file.to_lowercase() == "index" { vec![] } else { words(&file) };
    let file_content = file_parts.join("/").to_lowercase();
    let mut name_parts: Vec<String> = segs.iter().flat_map(|s| words(s)).collect();
    let mut suffix: Vec<String> = Vec::new();
    for i in (0..segs.len()).rev() {
        let mut w: Vec<String> = words(segs[i]).into_iter().map(|p| p.to_lowercase()).collect();
        w.extend(suffix);
        suffix = w;
        let s = suffix.join("/");
        if file_content == s || file_content.starts_with(&format!("{s}/")) {
            let n = segs[..i].iter().flat_map(|s| words(s)).count();
            name_parts.truncate(n);
        }
    }
    let parts: Vec<String> = name_parts.into_iter().chain(file_parts).collect();
    (!parts.is_empty()).then(|| pascal(&parts))
}

struct App {
    dir: String,
    src: String,
}

fn nuxt_apps(root: &Path, files: &[SFile]) -> Vec<App> {
    let mut apps = Vec::new();
    for f in files {
        if !re().config.is_match(&f.path) {
            continue;
        }
        let d = dirname(&f.path);
        let dir = if d == "." { String::new() } else { d };
        let under = |d: &str| if d.is_empty() { String::new() } else { format!("{d}/") };
        let config: String = std::fs::read_to_string(root.join(&f.path)).unwrap_or_default().chars().take(200_000).collect();
        let mut src = dir.clone();
        if let Some(m) = re().src_dir.captures(&config) {
            let s = normalize(&join(&[&dir, m[1].strip_prefix("./").unwrap_or(&m[1])]));
            let s = s.strip_suffix('/').unwrap_or(&s).to_string();
            src = if s == "." { String::new() } else { s };
        } else {
            let base = format!("{}app/", under(&dir));
            if files.iter().any(|x| x.path.starts_with(&base) && re().app_folders.is_match(&x.path[base.len()..])) {
                src = format!("{}app", under(&dir));
            }
        }
        apps.push(App { dir, src });
    }
    apps.sort_by_key(|a| std::cmp::Reverse(a.dir.len()));
    apps
}

fn read_list(file: &Path) -> Option<String> {
    let m = std::fs::metadata(file).ok()?;
    if !m.is_file() || m.len() > MAX_LIST_BYTES {
        return None;
    }
    std::fs::read_to_string(file).ok()
}

fn target(app: &App, spec: &str, known: &HashSet<&str>) -> Option<String> {
    if !re().rel_spec.is_match(spec) {
        return None;
    }
    let base = normalize(&join(&[&app.dir, ".nuxt", spec]));
    if base.starts_with("..") || re().ignored_base.is_match(&base) {
        return None;
    }
    TRY_EXT.iter().map(|e| format!("{base}{e}")).find(|c| known.contains(c.as_str()))
}

type Names = Vec<(String, String)>;

fn insert_first(list: &mut Names, k: String, v: String) {
    if !list.iter().any(|(x, _)| *x == k) {
        list.push((k, v));
    }
}

fn generated_lists(root: &Path, app: &App, known: &HashSet<&str>) -> (Option<Names>, Option<Names>) {
    let base = root.join(&app.dir).join(".nuxt");
    let comps = read_list(&base.join("components.d.ts"));
    let imps = read_list(&base.join("imports.d.ts"));
    let components = comps.map(|c| {
        let mut out = Names::new();
        for m in re().comp_list.captures_iter(&c) {
            if let Some(to) = target(app, &m[2], known) {
                insert_first(&mut out, m[1].to_string(), to);
            }
        }
        out
    });
    let functions = imps.map(|t| {
        let mut out = Names::new();
        for m in re().export_list.captures_iter(&t) {
            if m[1].chars().count() > 20000 {
                continue;
            }
            let Some(to) = target(app, &m[2], known) else { continue };
            for part in m[1].split(',') {
                let p = re().type_prefix.replace(part.trim(), "").to_string();
                let name = re().as_split.split(&p).last().unwrap_or("").trim().to_string();
                if !name.is_empty() && re().ident.is_match(&name) {
                    insert_first(&mut out, name, to.clone());
                }
            }
        }
        for m in re().const_list.captures_iter(&t) {
            if let Some(to) = target(app, &m[2], known) {
                insert_first(&mut out, m[1].to_string(), to);
            }
        }
        out
    });
    (components, functions)
}

fn convention_lists(app: &App, files: &[SFile]) -> (Names, Names) {
    let src = if app.src.is_empty() { String::new() } else { format!("{}/", app.src) };
    let (mut components, mut functions) = (Names::new(), Names::new());
    for f in files {
        let Some(rest) = f.path.strip_prefix(&src) else { continue };
        if let Some(c) = rest.strip_prefix("components/") {
            if re().component_ext.is_match(rest) && !re().not_component.is_match(rest) {
                if let Some(name) = component_name(c) {
                    insert_first(&mut components, name, f.path.clone());
                }
            }
        }
        if re().top_script.is_match(rest) && re().script_ext.is_match(rest) && !re().not_script.is_match(rest) {
            for s in &f.facts.symbols {
                if s.default {
                    let b = basename(rest);
                    let stem = b.rfind('.').map(|i| &b[..i]).unwrap_or(b);
                    let name = if stem == "index" { basename(&dirname(rest)).to_string() } else { stem.to_string() };
                    let camel: String = words(&name)
                        .iter()
                        .enumerate()
                        .map(|(i, p)| if i > 0 { cap(p) } else { p.to_lowercase() })
                        .collect();
                    if !camel.is_empty() {
                        insert_first(&mut functions, camel, f.path.clone());
                    }
                } else if s.kind == "function" || s.kind == "const" {
                    insert_first(&mut functions, s.name.clone(), f.path.clone());
                }
            }
        }
    }
    (components, functions)
}

fn blank(s: &str) -> String {
    s.chars().map(|c| if c == '\n' { '\n' } else { ' ' }).collect()
}

fn uncomment(src: &str) -> String {
    // <!-- … --> (each at most 100,000 characters long)
    let mut no_html = String::with_capacity(src.len());
    let mut from = 0;
    while let Some(i) = src[from..].find("<!--").map(|i| i + from) {
        let limit = src.len().min(i + 4 + 100_003);
        let limit = (limit..=src.len()).find(|&k| src.is_char_boundary(k)).unwrap_or(src.len());
        match src[i + 4..limit].find("-->") {
            Some(e) => {
                let end = i + 4 + e + 3;
                no_html.push_str(&src[from..i]);
                no_html.push_str(&blank(&src[i..end]));
                from = end;
            }
            None => {
                no_html.push_str(&src[from..i + 4]);
                from = i + 4;
            }
        }
    }
    no_html.push_str(&src[from..]);
    // block comments, in one pass
    let mut out = String::with_capacity(no_html.len());
    let mut from = 0;
    while let Some(i) = no_html[from..].find("/*").map(|i| i + from) {
        let end = no_html[i + 2..].find("*/").map(|e| i + 2 + e + 2).unwrap_or(no_html.len());
        out.push_str(&no_html[from..i]);
        out.push_str(&blank(&no_html[i..end]));
        from = end;
    }
    out.push_str(&no_html[from..]);
    re().line_comment.replace_all(&out, |c: &regex::Captures| format!("{}{}", &c[1], " ".repeat(c[0].len() - c[1].len()))).to_string()
}

fn own_names(code: &str) -> HashSet<String> {
    let mut own = HashSet::new();
    for m in re().own_decl.captures_iter(code) {
        own.insert(m[1].to_string());
    }
    for m in re().own_import.captures_iter(code) {
        if m[1].chars().count() > 5000 {
            continue;
        }
        for n in re().ident_g.find_iter(&m[1]) {
            own.insert(n.as_str().to_string());
        }
    }
    own
}

#[derive(Debug, Clone)]
pub struct NuxtApp {
    pub dir: String,
    pub source: String,
    pub components: usize,
    pub functions: usize,
    pub files: usize,
    pub links: usize,
}

#[derive(Debug, Clone)]
pub struct NuxtEdge {
    pub from: String,
    pub to: String,
    pub names: Vec<String>,
}

/// Links from files in Nuxt apps to the components their templates use and the composables they call.
pub fn nuxt_auto_imports(root: &Path, files: &[SFile]) -> (Vec<NuxtEdge>, Vec<NuxtApp>) {
    let apps = nuxt_apps(root, files);
    if apps.is_empty() {
        return (vec![], vec![]);
    }
    let known: HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let mut edges = Vec::new();
    let mut report = Vec::new();
    for (ai, app) in apps.iter().enumerate() {
        let (gc, gf) = generated_lists(root, app, &known);
        let conv = if gc.is_some() && gf.is_some() { None } else { Some(convention_lists(app, files)) };
        let source = if gc.is_some() && gf.is_some() {
            ".nuxt"
        } else if gc.is_some() || gf.is_some() {
            "mixed"
        } else {
            "conventions"
        };
        let both = gc.is_some() && gf.is_some();
        let components: HashMap<String, String> = gc.unwrap_or_else(|| conv.as_ref().unwrap().0.clone()).into_iter().collect();
        let functions: HashMap<String, String> = gf.unwrap_or_else(|| conv.as_ref().unwrap().1.clone()).into_iter().collect();
        let _ = both;
        let mut info = NuxtApp {
            dir: if app.dir.is_empty() { ".".into() } else { app.dir.clone() },
            source: source.into(),
            components: components.len(),
            functions: functions.len(),
            files: 0,
            links: 0,
        };
        if components.is_empty() && functions.is_empty() {
            report.push(info);
            continue;
        }
        let in_app = if app.dir.is_empty() { String::new() } else { format!("{}/", app.dir) };
        let owner = |p: &str| apps.iter().position(|a| a.dir.is_empty() || p.starts_with(&format!("{}/", a.dir)));
        for f in files {
            if !f.path.starts_with(&in_app) || owner(&f.path) != Some(ai) {
                continue;
            }
            if f.category != "code" || f.too_large || !["vue", "typescript", "javascript"].contains(&f.lang()) {
                continue;
            }
            if re().server.is_match(&f.path[in_app.len()..]) || re().dts.is_match(&f.path) || re().config.is_match(&f.path) {
                continue;
            }
            if f.bytes == 0 || f.bytes > MAX_SOURCE_BYTES {
                continue;
            }
            let Ok(raw) = std::fs::read(root.join(&f.path)) else { continue };
            let src = String::from_utf8_lossy(&raw);
            let code = uncomment(&src);
            let own = own_names(&code);
            let mut uses: Vec<(String, BTreeSet<String>)> = Vec::new();
            let mut use_ = |name: String, to: Option<&String>| {
                let Some(to) = to else { return };
                if *to == f.path {
                    return;
                }
                match uses.iter_mut().find(|(t, _)| t == to) {
                    Some((_, s)) => {
                        s.insert(name);
                    }
                    None => uses.push((to.clone(), [name].into_iter().collect())),
                }
            };
            let template: &str = if f.lang() == "vue" {
                re().template.find(&code).map(|m| m.as_str()).unwrap_or("")
            } else if re().tsx.is_match(&f.path) {
                &code
            } else {
                ""
            };
            for m in re().tag.captures_iter(template) {
                let tag = &m[1];
                let first = tag.as_bytes()[0];
                if !first.is_ascii_uppercase() && !tag.contains('-') {
                    continue;
                }
                let name = if tag.contains('-') { pascal(&tag.split('-').filter(|s| !s.is_empty()).map(String::from).collect::<Vec<_>>()) } else { tag.to_string() };
                if own.contains(&name) {
                    continue;
                }
                let to = components.get(&name).or_else(|| if re().lazy.is_match(&name) { components.get(&name[4..]) } else { None });
                let short = if re().lazy.is_match(&name) { name[4..].to_string() } else { name.clone() };
                use_(short, to);
            }
            let cb = code.as_bytes();
            for m in re().call.captures_iter(&code) {
                let s = m.get(1).unwrap().start();
                if s > 0 && (cb[s - 1].is_ascii_alphanumeric() || cb[s - 1] == b'_' || cb[s - 1] == b'$' || cb[s - 1] == b'.') {
                    continue;
                }
                let name = &m[1];
                if own.contains(name) || !functions.contains_key(name) {
                    continue;
                }
                use_(name.to_string(), functions.get(name));
            }
            if !uses.is_empty() {
                info.files += 1;
            }
            for (to, names) in uses {
                edges.push(NuxtEdge { from: f.path.clone(), to, names: names.into_iter().collect() });
                info.links += 1;
            }
        }
        report.push(info);
    }
    (edges, report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        assert_eq!(words("HTMLParser2x"), vec!["HTML", "Parser2x"]);
        assert_eq!(component_name("base/BaseButton.vue").as_deref(), Some("BaseButton"));
        assert_eq!(component_name("workspace/Team.vue").as_deref(), Some("WorkspaceTeam"));
        assert_eq!(component_name("form/index.vue").as_deref(), Some("Form"));
        assert_eq!(component_name("app-header.vue").as_deref(), Some("AppHeader"));
    }
    #[test]
    fn comments() {
        let c = uncomment("a // x\nb /* y */ c <!-- z --> 'http://x'");
        assert!(!c.contains('x') || c.contains("http://x"));
        assert!(!c.contains('y'));
        assert!(!c.contains('z'));
    }
}
