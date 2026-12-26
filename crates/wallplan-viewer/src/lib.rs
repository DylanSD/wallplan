//! wallplan-viewer: the browser viewer (HTML, JS, CSS, the bundled ELK layout engine and fonts) embedded in the
//! binary, and the function that assembles the page. Used by the server (live page) and the build (a
//! self-contained index.html / export).
//!
//! The page is Floorplan's viewer (MIT, © Hayden Smith), renamed and extended: packages drawn as boxes, and when
//! served, boards loaded one at a time plus comments, edits, positions and undo kept by the server. It is filled
//! in the way Floorplan's `build.mjs` fills its template: code goes in through [`script_code`], data through
//! [`script_json`], the data goes in last, and the finished page gets a Content-Security-Policy that lets only
//! its own inline scripts run (by hash) and lets it talk to nothing but its own server (or, self-contained,
//! nothing at all).

use base64::Engine as _;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

pub struct Page<'a> {
    pub title: &'a str,
    /// JSON object the page boots from. Live: {"server":true,"token":"…","api":"/api"}. Export: {"server":false}.
    pub boot_json: &'a str,
    /// The whole graph inline, for a self-contained file. None when the page loads boards from the server.
    pub inline_graph_json: Option<&'a str>,
}

// ---------------------------------------------------------------- embedded assets

const TEMPLATE: &str = include_str!("../assets/viewer.html");
const GRAPH_QUERY: &str = include_str!("../assets/graph-query.js");
const CLIENT: &str = include_str!("../assets/wallplan-client.js");
const ELK: &str = include_str!("../assets/vendor/elk.bundled.js");
const LOGO: &str = include_str!("../assets/logo.svg");
const FAVICON: &str = include_str!("../assets/favicon.svg");

/// The add-ons, in the order they run (file names sort the way Floorplan's build sorts them).
const UI: &[(&str, &str)] = &[
    ("05-theme.js", include_str!("../assets/ui/05-theme.js")),
    ("06-blueprint.js", include_str!("../assets/ui/06-blueprint.js")),
    ("10-glossary.js", include_str!("../assets/ui/10-glossary.js")),
    ("20-health.js", include_str!("../assets/ui/20-health.js")),
    ("25-recent.js", include_str!("../assets/ui/25-recent.js")),
    ("30-screens.js", include_str!("../assets/ui/30-screens.js")),
    ("40-tour.js", include_str!("../assets/ui/40-tour.js")),
    ("60-export.js", include_str!("../assets/ui/60-export.js")),
    ("70-live.js", include_str!("../assets/ui/70-live.js")),
];

/// (family, file stem): each comes in a latin and a latin-ext subset.
const FONTS: &[(&str, &str, &[u8], &[u8])] = &[
    (
        "Inter",
        "inter",
        include_bytes!("../assets/vendor/fonts/inter-latin-wght-normal.woff2"),
        include_bytes!("../assets/vendor/fonts/inter-latin-ext-wght-normal.woff2"),
    ),
    (
        "JetBrains Mono",
        "jetbrains-mono",
        include_bytes!("../assets/vendor/fonts/jetbrains-mono-latin-wght-normal.woff2"),
        include_bytes!("../assets/vendor/fonts/jetbrains-mono-latin-ext-wght-normal.woff2"),
    ),
];
const RANGE_LATIN: &str = "U+0000-00FF,U+0131,U+0152-0153,U+02BB-02BC,U+02C6,U+02DA,U+02DC,U+0304,U+0308,U+0329,U+2000-206F,U+20AC,U+2122,U+2191,U+2193,U+2212,U+2215,U+FEFF,U+FFFD";
const RANGE_LATIN_EXT: &str = "U+0100-02BA,U+02BD-02C5,U+02C7-02CC,U+02CE-02D7,U+02DD-02FF,U+0304,U+0308,U+0329,U+1D00-1DBF,U+1E00-1E9F,U+1EF2-1EFF,U+2020,U+20A0-20AB,U+20AD-20C0,U+2113,U+2C60-2C7F,U+A720-A7FF";

/// Every file served by [`asset`]: path, bytes, MIME type.
static FILES: &[(&str, &[u8], &str)] = &[
    ("graph-query.js", GRAPH_QUERY.as_bytes(), JS),
    ("wallplan-client.js", CLIENT.as_bytes(), JS),
    ("viewer.html", TEMPLATE.as_bytes(), "text/html; charset=utf-8"),
    ("logo.svg", LOGO.as_bytes(), "image/svg+xml"),
    ("favicon.svg", FAVICON.as_bytes(), "image/svg+xml"),
    ("ui/05-theme.js", include_bytes!("../assets/ui/05-theme.js"), JS),
    ("ui/06-blueprint.js", include_bytes!("../assets/ui/06-blueprint.js"), JS),
    ("ui/10-glossary.js", include_bytes!("../assets/ui/10-glossary.js"), JS),
    ("ui/20-health.js", include_bytes!("../assets/ui/20-health.js"), JS),
    ("ui/25-recent.js", include_bytes!("../assets/ui/25-recent.js"), JS),
    ("ui/30-screens.js", include_bytes!("../assets/ui/30-screens.js"), JS),
    ("ui/40-tour.js", include_bytes!("../assets/ui/40-tour.js"), JS),
    ("ui/60-export.js", include_bytes!("../assets/ui/60-export.js"), JS),
    ("ui/70-live.js", include_bytes!("../assets/ui/70-live.js"), JS),
    ("vendor/elk.bundled.js", ELK.as_bytes(), JS),
    ("vendor/elkjs-LICENSE.md", include_bytes!("../assets/vendor/elkjs-LICENSE.md"), TEXT),
    ("vendor/fonts/inter-latin-wght-normal.woff2", FONTS[0].2, WOFF2),
    ("vendor/fonts/inter-latin-ext-wght-normal.woff2", FONTS[0].3, WOFF2),
    ("vendor/fonts/inter-LICENSE.txt", include_bytes!("../assets/vendor/fonts/inter-LICENSE.txt"), TEXT),
    ("vendor/fonts/jetbrains-mono-latin-wght-normal.woff2", FONTS[1].2, WOFF2),
    ("vendor/fonts/jetbrains-mono-latin-ext-wght-normal.woff2", FONTS[1].3, WOFF2),
    ("vendor/fonts/jetbrains-mono-LICENSE.txt", include_bytes!("../assets/vendor/fonts/jetbrains-mono-LICENSE.txt"), TEXT),
    ("FLOORPLAN-LICENSE", include_bytes!("../assets/FLOORPLAN-LICENSE"), TEXT),
];
const JS: &str = "text/javascript; charset=utf-8";
const TEXT: &str = "text/plain; charset=utf-8";
const WOFF2: &str = "font/woff2";

/// A static asset by path (e.g. "ui/20-health.js"), with its MIME type.
pub fn asset(path: &str) -> Option<(&'static [u8], &'static str)> {
    let path = path.trim_start_matches('/');
    FILES.iter().find(|(p, _, _)| *p == path).map(|(_, b, m)| (*b, *m))
}

// ---------------------------------------------------------------- the page

/// The complete HTML page.
pub fn render(page: &Page) -> String {
    let boot = boot_value(page.boot_json);
    let live = boot.get("server").and_then(|v| v.as_bool()) == Some(true);
    let boot_text = serde_json::to_string(&boot).unwrap_or_else(|_| "{\"server\":false}".into());
    let data = match page.inline_graph_json {
        Some(g) if !g.trim().is_empty() => script_json(g),
        _ => "null".to_string(),
    };

    // Code first (through script_code), then the page's own text, and the data last, so nothing in the data can be
    // taken for one of the page's placeholders.
    let mut html = TEMPLATE
        .replacen("/*__GRAPH_QUERY__*/", &script_code(GRAPH_QUERY), 1)
        .replacen("<!--__ELK_SCRIPT__-->", &format!("<script>{}</script>", script_code(ELK)), 1)
        .replacen("/*__FONTS__*/", font_css(), 1)
        .replace("__FLOORPLAN_TITLE__", &escape_html(page.title))
        .replace("__FLOORPLAN_LOGO__", &svg_data_uri(LOGO))
        .replace("__FLOORPLAN_FAVICON__", &svg_data_uri(FAVICON))
        .replacen("<!--__UI_EXTENSIONS__-->", &ui_scripts(), 1)
        .replacen("/*__WALLPLAN_CLIENT__*/", &script_code(CLIENT), 1)
        .replacen("/*__WALLPLAN_BOOT__*/null", &script_json(&boot_text), 1);
    if let Some(at) = html.find("/*__FLOORPLAN_DATA__*/null") {
        let mut out = String::with_capacity(html.len() + data.len());
        out.push_str(&html[..at]);
        out.push_str(&data);
        out.push_str(&html[at + "/*__FLOORPLAN_DATA__*/null".len()..]);
        html = out;
    }
    with_policy(&html, if live { "'self'" } else { "'none'" })
}

/// The boot object as JSON; anything that isn't a JSON object boots a self-contained page.
fn boot_value(text: &str) -> serde_json::Value {
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(v @ serde_json::Value::Object(_)) => v,
        _ => serde_json::json!({ "server": false }),
    }
}

fn ui_scripts() -> String {
    // Each add-on queues itself; the viewer runs the queue once window.Floorplan exists (after /api/meta when
    // served), in this order.
    UI.iter()
        .map(|(name, src)| {
            format!(
                "<script>/* ui/{name} */\n(window.WALLPLAN_EXT = window.WALLPLAN_EXT || []).push(function () {{\n{}\n}});</script>",
                script_code(src)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn font_css() -> &'static str {
    static CSS: OnceLock<String> = OnceLock::new();
    CSS.get_or_init(|| {
        let b64 = base64::engine::general_purpose::STANDARD;
        FONTS
            .iter()
            .flat_map(|(family, _, latin, ext)| [(family, RANGE_LATIN, latin), (family, RANGE_LATIN_EXT, ext)])
            .map(|(family, range, bytes)| {
                format!(
                    "@font-face{{font-family:\"{family}\";font-style:normal;font-display:swap;font-weight:100 900;unicode-range:{range};src:url(data:font/woff2;base64,{}) format(\"woff2\")}}",
                    b64.encode(bytes)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    })
}

fn svg_data_uri(svg: &str) -> String {
    format!("data:image/svg+xml;base64,{}", base64::engine::general_purpose::STANDARD.encode(svg.trim().as_bytes()))
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// JSON text for inside a `<script>` block: the same value, with every `<`, `>`, `&` and line or paragraph separator
/// written as a `\u` escape, so nothing in it is something the HTML parser reacts to. (Outside strings JSON has none
/// of these characters, so the escape is always inside a string, where it means the same character.)
pub fn script_json(json: &str) -> String {
    let mut out = String::with_capacity(json.len() + json.len() / 64);
    for c in json.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(c),
        }
    }
    out
}

/// JavaScript source for inside a `<script>` block: `</script` would end the block and `<!--` can stop the next
/// `</script>` from ending it, so both are rewritten the way JavaScript reads them the same.
pub fn script_code(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len() + 16);
    let mut last = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'<' {
            if b.len() >= i + 8 && b[i + 1] == b'/' && b[i + 2..i + 8].eq_ignore_ascii_case(b"script") {
                out.push_str(&src[last..i]);
                out.push_str("<\\/");
                last = i + 2;
                i += 2;
                continue;
            }
            if b[i..].starts_with(b"<!--") {
                out.push_str(&src[last..i]);
                out.push_str("\\x3C!--");
                last = i + 4;
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&src[last..]);
    out
}

// ---------------------------------------------------------------- Content-Security-Policy

/// The inline `<script>` blocks of a page as the browser's HTML parser finds them (including the "escaped" states a
/// `<!--` inside a script starts), skipping HTML comments, `<style>`, `<title>` and `<textarea>`: (attrs, body)
/// byte ranges. A port of Floorplan's `scriptBlocks` (page-safety.mjs).
fn script_blocks(html: &str) -> Vec<(std::ops::Range<usize>, std::ops::Range<usize>)> {
    // ASCII-only lowercasing keeps every index the same as in `html`
    let lower: Vec<u8> = html.bytes().map(|c| c.to_ascii_lowercase()).collect();
    let l = &lower[..];
    let is_end = |i: usize| i >= l.len() || matches!(l[i], b'\t' | b'\n' | 0x0c | b'\r' | b' ' | b'/' | b'>');
    let starts = |i: usize, s: &[u8]| l.len() >= i + s.len() && &l[i..i + s.len()] == s;
    let find = |from: usize, s: &[u8]| -> Option<usize> {
        if from >= l.len() {
            return None;
        }
        l[from..].windows(s.len()).position(|w| w == s).map(|p| p + from)
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < l.len() {
        let Some(lt) = l[i..].iter().position(|&c| c == b'<').map(|p| p + i) else { break };
        if starts(lt, b"<!--") {
            i = find(lt + 4, b"-->").map_or(l.len(), |e| e + 3);
            continue;
        }
        let raw = [&b"style"[..], b"title", b"textarea"].into_iter().find(|t| starts(lt + 1, t) && is_end(lt + 1 + t.len()));
        if let Some(t) = raw {
            let mut close = b"</".to_vec();
            close.extend_from_slice(t);
            i = find(lt, &close).map_or(l.len(), |e| e + 2 + t.len());
            continue;
        }
        if !(starts(lt, b"<script") && is_end(lt + 7)) {
            i = lt + 1;
            continue;
        }
        let Some(open) = find(lt, b">") else { break };
        #[derive(PartialEq)]
        enum S {
            Data,
            Escaped,
            Double,
        }
        let mut st = S::Data;
        let mut j = open + 1;
        let mut end = None;
        while j < l.len() {
            let c = l[j];
            if c == b'<' || c == b'-' {
                if st != S::Double && starts(j, b"</script") && is_end(j + 8) {
                    end = Some(j);
                    break;
                }
                if st == S::Data && starts(j, b"<!--") {
                    st = S::Escaped;
                    j += 4;
                    continue;
                }
                if st != S::Data && starts(j, b"-->") {
                    st = S::Data;
                    j += 3;
                    continue;
                }
                if st == S::Escaped && starts(j, b"<script") && is_end(j + 7) {
                    st = S::Double;
                    j += 7;
                    continue;
                }
                if st == S::Double && starts(j, b"</script") && is_end(j + 8) {
                    st = S::Escaped;
                    j += 8;
                    continue;
                }
            }
            j += 1;
        }
        let end = end.unwrap_or(l.len());
        out.push((lt + 7..open, open + 1..end));
        i = find(end, b">").map_or(l.len(), |c| c + 1);
    }
    out
}

/// The CSP source for one inline script, as a browser computes it (over the text with line endings normalised).
fn script_hash(body: &str) -> String {
    let mut h = Sha256::new();
    if body.contains('\r') {
        h.update(body.replace("\r\n", "\n").replace('\r', "\n").as_bytes());
    } else {
        h.update(body.as_bytes());
    }
    format!("'sha256-{}'", base64::engine::general_purpose::STANDARD.encode(h.finalize()))
}

/// The policy for a page: only its own inline scripts run, inline styles (cards are coloured with style attributes),
/// images and fonts only from inside the page, and `connect` as given ('self' when served, 'none' self-contained).
fn policy_for(html: &str, connect: &str) -> String {
    let mut hashes: Vec<String> = Vec::new();
    for (attrs, body) in script_blocks(html) {
        if has_src(&html[attrs]) {
            continue;
        }
        let h = script_hash(&html[body]);
        if !hashes.contains(&h) {
            hashes.push(h);
        }
    }
    let scripts = if hashes.is_empty() { "'none'".to_string() } else { hashes.join(" ") };
    [
        "default-src 'none'".to_string(),
        format!("script-src {scripts}"),
        "style-src 'unsafe-inline'".into(),
        "img-src data:".into(),
        "font-src data:".into(),
        format!("connect-src {connect}"),
        "base-uri 'none'".into(),
        "form-action 'none'".into(),
    ]
    .join("; ")
}

fn has_src(attrs: &str) -> bool {
    let a = attrs.to_ascii_lowercase();
    let b = a.as_bytes();
    a.match_indices("src").any(|(i, _)| {
        i > 0 && b[i - 1].is_ascii_whitespace() && a[i + 3..].trim_start().starts_with('=')
    })
}

/// The page with its policy as early in `<head>` as it can go: right after the charset.
fn with_policy(html: &str, connect: &str) -> String {
    let kind = if connect == "'none'" { "export" } else { "local" };
    let tag = format!(
        "<meta http-equiv=\"Content-Security-Policy\" data-wallplan-policy=\"{kind}\" content=\"{}\">\n",
        policy_for(html, connect)
    );
    let at = find_ci(html, "<meta charset=\"utf-8\">")
        .map(|i| {
            let mut e = i + "<meta charset=\"utf-8\">".len();
            if html[e..].starts_with('\n') {
                e += 1;
            }
            e
        })
        .or_else(|| find_ci(html, "<head>").map(|i| i + "<head>".len()))
        .unwrap_or(0);
    let mut out = String::with_capacity(html.len() + tag.len());
    out.push_str(&html[..at]);
    out.push_str(&tag);
    out.push_str(&html[at..]);
    out
}

fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    let n = needle.as_bytes();
    hay.as_bytes().windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_script_breakers() {
        assert_eq!(script_code("a</SCRIPT>b<!--c"), "a<\\/SCRIPT>b\\x3C!--c");
        assert_eq!(script_json(r#"{"a":"</script><!--&"}"#), r#"{"a":"\u003c/script\u003e\u003c!--\u0026"}"#);
    }

    #[test]
    fn finds_scripts_like_a_browser() {
        let html = "<!-- <script>no</script> --><title><script>no</script></title><script>one</script><script src=x></script><script>a<!--<script>b</script>-->c</script>";
        let bodies: Vec<&str> = script_blocks(html).into_iter().map(|(_, b)| &html[b]).collect();
        assert_eq!(bodies, vec!["one", "", "a<!--<script>b</script>-->c"]);
    }

    #[test]
    fn hash_matches_known_value() {
        // printf 'alert(1)' | openssl dgst -sha256 -binary | base64
        assert_eq!(script_hash("alert(1)"), "'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='");
    }

    #[test]
    fn serves_assets() {
        assert!(asset("/ui/20-health.js").is_some());
        assert_eq!(asset("vendor/fonts/inter-latin-wght-normal.woff2").unwrap().1, "font/woff2");
        assert!(asset("../Cargo.toml").is_none());
    }
}
