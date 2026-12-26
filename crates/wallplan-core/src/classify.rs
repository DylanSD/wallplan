//! What kind of file something is (code, config, docs, data, log…) and its language.

use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq)]
pub struct Class {
    pub category: &'static str,
    pub lang: Option<String>,
}

pub fn lang_by_ext(ext: &str) -> Option<&'static str> {
    Some(match ext {
        ".ts" | ".tsx" | ".mts" | ".cts" => "typescript",
        ".js" | ".jsx" | ".mjs" | ".cjs" => "javascript",
        ".vue" => "vue",
        ".svelte" => "svelte",
        ".astro" => "astro",
        ".py" | ".pyi" => "python",
        ".go" => "go",
        ".rs" => "rust",
        ".java" => "java",
        ".kt" | ".kts" => "kotlin",
        ".scala" => "scala",
        ".cs" => "csharp",
        ".fs" => "fsharp",
        ".rb" => "ruby",
        ".php" => "php",
        ".swift" => "swift",
        ".dart" => "dart",
        ".c" | ".h" => "c",
        ".cc" | ".cpp" | ".cxx" | ".hpp" | ".hh" => "cpp",
        ".m" | ".mm" => "objc",
        ".ex" | ".exs" => "elixir",
        ".erl" => "erlang",
        ".clj" => "clojure",
        ".lua" => "lua",
        ".r" => "r",
        ".jl" => "julia",
        ".zig" => "zig",
        ".elm" => "elm",
        ".hs" => "haskell",
        ".ml" => "ocaml",
        ".groovy" => "groovy",
        ".sh" | ".bash" | ".zsh" => "shell",
        ".ps1" | ".psm1" => "powershell",
        ".sql" => "sql",
        ".tf" => "terraform",
        ".proto" => "protobuf",
        ".graphql" | ".gql" => "graphql",
        ".css" | ".scss" | ".sass" | ".less" => "css",
        ".html" | ".htm" | ".ejs" | ".hbs" | ".jinja" | ".j2" | ".njk" => "html",
        _ => return None,
    })
}

const CONFIG_EXT: &[&str] =
    &[".json", ".yaml", ".yml", ".toml", ".ini", ".cfg", ".conf", ".xml", ".gradle", ".properties", ".env"];
const DOC_EXT: &[&str] = &[".md", ".mdx", ".rst", ".adoc", ".txt"];
const DATA_EXT: &[&str] = &[".csv", ".tsv", ".jsonl", ".ndjson", ".parquet", ".sqlite", ".db", ".xlsx", ".xls", ".avro"];
const ASSET_EXT: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".gif", ".svg", ".ico", ".webp", ".avif", ".bmp", ".woff", ".woff2", ".ttf", ".otf", ".eot",
    ".mp3", ".mp4", ".wav", ".webm", ".mov", ".pdf", ".zip", ".gz", ".tar", ".tgz", ".7z", ".jar", ".wasm", ".exe", ".dll",
    ".so", ".dylib", ".bin",
];

struct Res {
    config_names: Regex,
    json_config: Regex,
    lock: Regex,
    generated: Regex,
    theme_json: Regex,
}

fn res() -> &'static Res {
    static R: OnceLock<Res> = OnceLock::new();
    R.get_or_init(|| Res {
        config_names: Regex::new(r"(?i)^(dockerfile.*|makefile|procfile|justfile|\.env\..*|\.?[\w-]*rc|gemfile|rakefile|cargo\.toml|go\.mod|pyproject\.toml|setup\.cfg|requirements.*\.txt)$").unwrap(),
        json_config: Regex::new(r"(?i)^(package|tsconfig.*|jsconfig|composer|manifest|app|components|turbo|nx|lerna|angular|firebase|vercel|now|renovate|tslint|.?eslintrc|.?babelrc|.?prettierrc|.*.config|.*rc|settings|launch|tasks|deno|biome|project|workspace|devcontainer|cdk|serverless|appsettings.*|openapi|swagger).json$").unwrap(),
        lock: Regex::new(r"(?i)^(package-lock\.json|yarn\.lock|pnpm-lock\.yaml|bun\.lockb|poetry\.lock|pipfile\.lock|cargo\.lock|go\.sum|composer\.lock|gemfile\.lock|.*\.lock)$").unwrap(),
        generated: Regex::new(r"(?i)(\.min\.(js|css)$|\.map$|\.tsbuildinfo$|\.pyc$|\.pyo$|\.class$|\.o$|(^|/)next-env\.d\.ts$)").unwrap(),
        theme_json: Regex::new(r"^(templates/(customers/|metaobject/)?[^/]+|sections/[^/]+|config/settings_data)\.json$").unwrap(),
    })
}

pub const THEME_FILE: &str = "layout/theme.liquid";

/// Shopify theme folders as path prefixes (`""` for the root).
pub fn theme_roots<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    paths
        .into_iter()
        .filter(|p| *p == THEME_FILE || p.ends_with(&format!("/{THEME_FILE}")))
        .map(|p| p[..p.len() - THEME_FILE.len()].to_string())
        .collect()
}

fn ext_of(base: &str) -> &str {
    match base.rfind('.') {
        Some(0) | None => "",
        Some(i) => &base[i..],
    }
}

pub fn classify(rel_path: &str, bytes: u64, themes: &[String]) -> Class {
    let base = rel_path.rsplit('/').next().unwrap_or(rel_path).to_lowercase();
    let ext = ext_of(&base).to_string();
    let r = res();
    let c = |category: &'static str, lang: Option<&str>| Class { category, lang: lang.map(String::from) };
    if let Some(theme) = themes.iter().find(|t| rel_path.starts_with(t.as_str())) {
        if ext == ".liquid" || (ext == ".json" && r.theme_json.is_match(&rel_path[theme.len()..])) {
            return c("code", Some("liquid"));
        }
    }
    if r.generated.is_match(rel_path) {
        return c("generated", None);
    }
    if r.lock.is_match(&base) {
        return c("lock", None);
    }
    if ext == ".log" || base.ends_with(".log") {
        return c("log", None);
    }
    if ASSET_EXT.contains(&ext.as_str()) {
        return c("asset", None);
    }
    if DATA_EXT.contains(&ext.as_str()) {
        return c("data", None);
    }
    if let Some(lang) = lang_by_ext(&ext) {
        return c("code", Some(lang));
    }
    if ext == ".json" && (bytes > 100_000 || !r.json_config.is_match(&base)) {
        return c("data", None);
    }
    if CONFIG_EXT.contains(&ext.as_str()) || r.config_names.is_match(&base) {
        let lang = if ext.is_empty() { base.clone() } else { ext[1..].to_string() };
        return Class { category: "config", lang: Some(lang) };
    }
    if DOC_EXT.contains(&ext.as_str()) {
        return c("docs", None);
    }
    c("other", None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn basics() {
        assert_eq!(classify("a/b.py", 10, &[]).lang.as_deref(), Some("python"));
        assert_eq!(classify("x.log", 10, &[]).category, "log");
        assert_eq!(classify("Cargo.lock", 10, &[]).category, "lock");
        assert_eq!(classify("package.json", 10, &[]).category, "config");
        assert_eq!(classify("results.json", 10, &[]).category, "data");
        assert_eq!(classify("README.md", 10, &[]).category, "docs");
        assert_eq!(classify("Dockerfile", 10, &[]).category, "config");
        assert_eq!(classify("logo.svg", 10, &[]).category, "asset");
        assert_eq!(classify("app.min.js", 10, &[]).category, "generated");
    }
    #[test]
    fn themes() {
        let t = theme_roots(["shop/layout/theme.liquid"]);
        assert_eq!(t, vec!["shop/".to_string()]);
        assert_eq!(classify("shop/sections/x.json", 10, &t).lang.as_deref(), Some("liquid"));
    }
}
