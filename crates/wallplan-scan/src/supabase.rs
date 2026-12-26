//! Supabase Edge Functions: each folder under supabase/functions/ is one function, served at
//! /functions/v1/<name>. Port of Floorplan's `lib/supabase-functions.mjs`.

use crate::facts::SFile;
use crate::routes::ORoute;
use regex::Regex;
use std::sync::OnceLock;

pub const EDGE_PREFIX: &str = "/functions/v1";

struct Re {
    function_file: Regex,
    deno_serve: Regex,
    serve: Regex,
    export_fetch: Regex,
}
fn re() -> &'static Re {
    static R: OnceLock<Re> = OnceLock::new();
    R.get_or_init(|| Re {
        function_file: Regex::new(r"^((?:.*/)?supabase/functions)/([A-Za-z0-9][A-Za-z0-9_-]*)/index\.(?:ts|js|mts|mjs|tsx|jsx)$").unwrap(),
        deno_serve: Regex::new(r"\bDeno\.serve\s*(?:<[^;()]{0,200}?>\s*)?\(").unwrap(),
        serve: Regex::new(r"serve\s*\(").unwrap(),
        export_fetch: Regex::new(r"(?m)^[ \t]*export\s+default\s*\{[^}]{0,300}?\bfetch\b").unwrap(),
    })
}

/// The function a file is the entry of: (dir, name).
pub fn edge_function_of(p: &str) -> Option<(String, String)> {
    let m = re().function_file.captures(p)?;
    Some((format!("{}/{}", &m[1], &m[2]), m[2].to_string()))
}

/// Where the code starts serving requests, as a byte offset.
fn serves_at(src: &str) -> Option<usize> {
    let a = re().deno_serve.find(src).map(|m| m.start());
    let b = src.as_bytes();
    let mut at = 0;
    let mut bare = None;
    while let Some(m) = re().serve.find_at(src, at) {
        let s = m.start();
        let ok = s == 0 || !(b[s - 1].is_ascii_alphanumeric() || b[s - 1] == b'_' || b[s - 1] == b'$' || b[s - 1] == b'.');
        if ok {
            bare = Some(s);
            break;
        }
        at = s + 1;
    }
    let c = re().export_fetch.find(src).map(|m| m.start());
    [a, bare, c].into_iter().flatten().min()
}

#[derive(Debug, Clone)]
pub struct EdgeFunction {
    pub name: String,
    pub file: String,
    pub routes: usize,
}

/// Put each Edge Function's endpoints on the map: routes its own router declares move under /functions/v1,
/// a function without any gets one endpoint for any method.
pub fn edge_function_routes(files: &[SFile], routes: &mut Vec<ORoute>, read: &dyn Fn(&str) -> String) -> Vec<EdgeFunction> {
    let mut functions = Vec::new();
    for f in files {
        let Some((dir, name)) = edge_function_of(&f.path) else { continue };
        if f.too_large {
            continue;
        }
        let in_dir = format!("{dir}/");
        let own: Vec<usize> = routes.iter().enumerate().filter(|(_, r)| r.file.starts_with(&in_dir)).map(|(i, _)| i).collect();
        if !own.is_empty() {
            for &i in &own {
                let r = &mut routes[i];
                if r.path == format!("/{name}") || r.path.starts_with(&format!("/{name}/")) {
                    r.path = format!("{EDGE_PREFIX}{}", r.path);
                }
            }
            functions.push(EdgeFunction { name, file: f.path.clone(), routes: own.len() });
            continue;
        }
        let src = read(&f.path);
        let Some(at) = serves_at(&src) else { continue };
        let line = src[..at].split('\n').count() as u32;
        routes.push(ORoute {
            file: f.path.clone(),
            method: "ANY".into(),
            path: format!("{EDGE_PREFIX}/{name}"),
            line,
            framework: Some("supabase-edge".into()),
            ..Default::default()
        });
        functions.push(EdgeFunction { name, file: f.path.clone(), routes: 1 });
    }
    functions
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_functions() {
        assert_eq!(edge_function_of("supabase/functions/send-invite/index.ts"), Some(("supabase/functions/send-invite".into(), "send-invite".into())));
        assert!(!edge_function_of("supabase/functions/_shared/index.ts").is_some());
        assert_eq!(serves_at("import x\n\nDeno.serve(async (req) => {})"), Some(10));
        assert_eq!(serves_at("x.serve(1)"), None);
        let files = vec![SFile { path: "supabase/functions/hello/index.ts".into(), ..Default::default() }];
        let mut routes = vec![];
        let fns = edge_function_routes(&files, &mut routes, &|_| "\nserve(() => 1)".into());
        assert_eq!(fns.len(), 1);
        assert_eq!(routes[0].path, "/functions/v1/hello");
        assert_eq!(routes[0].line, 2);
    }
}
