//! Fallback human-readable names, used until someone writes real ones in descriptions/, and the list of
//! developer words a map written for everyone shouldn't use. Port of Floorplan's lib/names.mjs.

use regex::Regex;
use std::sync::LazyLock;

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

re!(EXT, r"(?i)\.[a-z0-9]+$");
re!(CAMEL, r"([a-z0-9])([A-Z])");
re!(CAPS, r"([A-Z]+)([A-Z][a-z])");
re!(SEP, r"[_\-.\s]+");
re!(ACRONYMS, r"\b(api|ui|ux|id|ids|sku|skus|csv|url|urls|http|db|sql|bc|mcp|pos|gcs|s3|aws|gcp|jwt|pdf|ai|llm|cli|css|html|json|xml|oauth|sso|cdn|dns|ip|io|qa|ci|cd|crud|rpc|grpc|sdk|ttl|uuid|mtg)\b");
re!(GENERIC, r"(?i)^(index|page|layout|route|routes|__init__|__main__|main|mod|lib|app|server|loading|error|not-found|template|default|handler|handlers|views?|urls|models?|schemas?|types?|constants?|utils?|helpers?|config|settings)$");
re!(SKIP_DIR, r"^(src|app|lib|pkg|internal)$");
re!(PAREN_SEG, r"^\((.*)\)$");
re!(BRACKET_SEG, r"^\[\.{0,3}(.*)\]$");
re!(TEST_BASE, r"(?i)\.(test|spec)\.[a-z]+$");
re!(GO_PY_TEST, r"_test\.(py|go)$");
re!(LAST_EXT, r"\.[^.]+$");
re!(METHOD_ONLY, r"^(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS|ANY)$");
re!(PARAM_SEG, r"[<{:\[*]");

/// `userProfile_page.tsx` → `User profile page`.
pub fn humanize(id: &str) -> String {
    let s = EXT.replace(id, "");
    let s = CAMEL.replace_all(&s, "$1 $2");
    let s = CAPS.replace_all(&s, "$1 $2");
    let s = SEP.replace_all(&s, " ");
    let s = s.trim().to_lowercase();
    let s = ACRONYMS.replace_all(&s, |c: &regex::Captures| c[0].to_uppercase()).into_owned();
    let mut ch = s.chars();
    match ch.next() {
        Some(first) => first.to_uppercase().collect::<String>() + ch.as_str(),
        None => id.to_string(),
    }
}

fn clean_seg(seg: &str) -> String {
    let s = PAREN_SEG.replace(seg, "$1");
    BRACKET_SEG.replace(&s, "$1 detail").into_owned()
}

fn basename(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// `path.posix.dirname`: `.` for a file at the root.
pub(crate) fn dirname(p: &str) -> &str {
    match p.rfind('/') {
        Some(0) => "/",
        Some(i) => &p[..i],
        None => ".",
    }
}

/// A file's name until someone writes one: `src/cart/index.ts` → `Cart`, `api/users_test.go` → `Users tests`.
pub fn fallback_file_name(p: &str) -> String {
    let base = basename(p);
    // first ".test" / ".spec" that another "." follows
    let mut stem = base.to_string();
    let mut cut = None;
    for (i, _) in base.match_indices('.') {
        let rest = &base[i..];
        for w in [".test.", ".spec."] {
            if rest.starts_with(w) {
                cut = Some((i, 5));
                break;
            }
        }
        if cut.is_some() {
            break;
        }
    }
    if let Some((i, n)) = cut {
        stem = format!("{}{}", &base[..i], &base[i + n..]);
    }
    let stem = LAST_EXT.replace(&stem, "").into_owned();
    let is_test = TEST_BASE.is_match(base) || base.starts_with("test_") || GO_PY_TEST.is_match(base);
    let core = stem.strip_prefix("test_").unwrap_or(&stem);
    let core = core.strip_suffix("_test").unwrap_or(core).to_string();
    let name = if GENERIC.is_match(&core) {
        let dirs: Vec<String> =
            dirname(p).split('/').filter(|d| !d.is_empty() && !SKIP_DIR.is_match(d)).map(clean_seg).collect();
        let parent = dirs.last().cloned().unwrap_or_default();
        let role: Option<&str> = match core.to_lowercase().as_str() {
            "page" => Some("page"),
            "layout" => Some("layout"),
            "route" => Some("route handler"),
            "__init__" => Some("package"),
            "index" => Some(""),
            "loading" => Some("loading state"),
            "error" => Some("error state"),
            _ => None,
        };
        if !parent.is_empty() {
            let tail = match role {
                Some("") => String::new(),
                Some(r) => format!(" {r}"),
                None => format!(" {}", humanize(&core).to_lowercase()),
            };
            format!("{}{}", humanize(&parent), tail)
        } else {
            humanize(&core)
        }
    } else {
        humanize(&core)
    };
    if is_test {
        format!("{name} tests")
    } else {
        name
    }
}

/// A route's name until someone writes one: its handler's name, or `Create order items`.
pub fn fallback_route_name(method: &str, path: &str, handler: Option<&str>) -> String {
    if let Some(h) = handler {
        if !h.is_empty() && !METHOD_ONLY.is_match(h) {
            return humanize(h);
        }
    }
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty() && !PARAM_SEG.is_match(s)).collect();
    let verb = match method {
        "GET" => "Get",
        "POST" => "Create",
        "PUT" => "Replace",
        "PATCH" => "Update",
        "DELETE" => "Delete",
        m => m,
    };
    let last = segs[segs.len().saturating_sub(2)..].join(" ");
    let last = if last.is_empty() { "root".to_string() } else { last };
    format!("{verb} {}", humanize(&last).to_lowercase())
}

/// `METHOD /path`, the key routes are described under.
pub fn route_key(method: &str, path: &str) -> String {
    format!("{method} {path}")
}

// ---------- plain language ----------

pub struct Jargon {
    pub re: Regex,
    /// only jargon on a part that is screens
    pub screens: bool,
    pub row: &'static str,
    pub say: &'static str,
}

const SDK: &str = "SDK, client library, API client";
const COMPONENT: &str = "component, UI kit, primitives";
const SCREEN_PARTS: &str = "building blocks of the screens (buttons, tables, dialogs)";
const SCHEMA_ROW: &str = "ORM model, schema, entity";
const STORED: &str = "how a kind of record is stored";
const DEPLOY_ROW: &str = "deploy, CI/CD";

pub static JARGON: LazyLock<Vec<Jargon>> = LazyLock::new(|| {
    let j = |pat: &str, screens: bool, row: &'static str, say: &'static str| Jargon { re: Regex::new(pat).unwrap(), screens, row, say };
    vec![
        j(r"\bAPI clients?\b|\bclient librar(?:y|ies)\b|\bSDKs?\b", false, SDK, r#"ready-made code for talking to a service ("talks to Stripe", "server connection")"#),
        j(r"\bAPI keys?\b|\baccess tokens?\b|\bJWTs?\b", false, "secret, API key, token", "a password for a service, or a sign-in pass"),
        j(r"\bAPIs?\b", false, "API", r#""the main server", or what it asks another service for"#),
        j(r"(?i)\bUI (?:kit|components?|primitives)\b|\b(?:React|Vue|Svelte|Angular) components?\b", false, COMPONENT, SCREEN_PARTS),
        j(r"(?i)\bprimitives\b|\bcomponents?\b", true, COMPONENT, SCREEN_PARTS),
        j(r"(?i)\b(?:app|UI) shell\b", false, "shell, app shell", "the frame around the screens (menu, header)"),
        j(r"(?i)\btoast (?:messages?|notifications?)\b|\btoasts\b|\bmodals?\b|\bpopovers?\b", false, "toast, modal, popover", "a pop-up message, or a pop-up window"),
        j(r"(?i)\bendpoints?\b|\broute handlers?\b|\bAPI routes?\b", false, "endpoint, route (backend)", "a request the app can receive"),
        j(r"(?i)\brouters?\b", false, "blueprint, router, controller", r#"a group of related requests ("order requests")"#),
        j(r"(?i)\bwebhooks?\b", false, "webhook", "a message another service sends when something happens"),
        j(r"\bREST\b|\bHTTPS?\b", false, "REST, HTTP, GET/POST", "leave it out: the method and address are already on the card"),
        j(r"(?i)\bfront[- ]?ends?\b", false, "frontend / client", "the app people use, or the screens"),
        j(r"(?i)\bback[- ]?ends?\b", false, "backend / server / service", "the main server"),
        j(r"(?i)\bmonoliths?\b", false, "monolith", "one main server that does everything"),
        j(r"(?i)\bmiddlewares?\b", false, "middleware", r#"a check every request passes through ("makes sure you're signed in")"#),
        j(r"\bORMs?\b", false, SCHEMA_ROW, STORED),
        j(r"(?i)\bschemas?\b", false, SCHEMA_ROW, STORED),
        j(r"(?i)\bmigrations?\b", false, "migration", "changes to how records are stored"),
        j(r"(?i)\bseed (?:data|scripts?)\b", false, "seed, fixture", "sample data for testing"),
        j(r"(?i)\bPub/?Sub\b|\bmessage bus\b", false, "queue, outbox, Pub/Sub, message bus", "a way to hand work to background tasks"),
        j(r"(?i)\bcron(?: jobs?)?\b", false, "cron, scheduler, scheduled job", "runs automatically on a timetable"),
        j(r"(?i)\bcach(?:e|es|ed|ing)\b", false, "cache, snapshot", "a saved copy kept so things load faster"),
        j(r"(?i)\benv(?:ironment)? var(?:iable)?s?\b|\bconfigs?\b", false, "env var, config", "settings"),
        j(r"(?i)\bauth\b|\bauthentication\b", false, "auth, authentication", "sign-in"),
        j(r"(?i)\bauthorization\b|\bRBAC\b", false, "authorization, roles, permissions, RBAC", "who is allowed to do what"),
        j(r"\b(?:React|[Cc]ustom|[Ss]hared) [Hh]ooks?\b|\buse[A-Z][A-Za-z0-9]* [Hh]ooks?\b|\b[Cc]ontext [Pp]roviders?\b|\bReact [Cc]ontext\b", false, "hook, context, provider (React)", "shared screen logic"),
        j(r"(?i)\bstate management\b", false, "state", "what the screen currently remembers"),
        j(r"\bCI(?:/CD)?\b", false, DEPLOY_ROW, "automatic checks, or putting a new version live"),
        j(r"(?i)\bdeploy(?:s|ed|ing|ments?)?\b", false, DEPLOY_ROW, "putting a new version live"),
        j(r"(?i)\bDocker(?: Compose|file)?\b|\bcompose files?\b|\bKubernetes\b|\bk8s\b|\bserverless\b", false, "container, Docker, Docker Compose, Cloud Run, serverless", "where the server runs, or how it's started"),
        j(r"\bCDNs?\b", false, "CDN", "a fast delivery network for images and files"),
        j(r"(?i)\bidempoten(?:t|cy)\b", false, "idempotent", "safe to run twice"),
        j(r"(?i)\brate[- ]limit(?:s|ed|ing|er)?\b", false, "rate limit", "a cap on how often something can be asked"),
        j(r"(?i)\brefactor(?:s|ed|ing)?\b|\btech(?:nical)? debt\b", false, "refactor, tech debt", "leave it out"),
        j(r"\bMCP\b", false, "MCP server", "a connection that lets AI assistants look things up in your app"),
        j(r"(?i)\bunit tests?\b|\btest suites?\b|\be2e\b|\bend-to-end tests?\b", false, "unit tests, test suite", "automatic checks that the code still works"),
    ]
});

pub static FRAMEWORKS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bReact(?: Native| Query| Router)?\b|\bNext\.?js\b|\bVue(?:\.js)?\b|\bNuxt\b|\bSvelte(?:Kit)?\b|\bAngular\b|\bExpress(?:\.js|JS)\b|\bExpress (?:server|app|API|backend|router)\b|\bFastify\b|\bNestJS\b|\bFlask\b|\bFastAPI\b|\bDjango\b|\bRuby on Rails\b|\bLaravel\b|\bSpring Boot\b|\bSQLAlchemy\b|\bPydantic\b|\bPrisma\b|\bSequelize\b|\bTypeORM\b|\bAlembic\b|\bRedux\b|\bZustand\b|\bTailwind(?: CSS)?\b|\bRadix\b|\bshadcn(?:/ui)?\b|\bMaterial UI\b|\bVite\b|\bWebpack\b|\bjQuery\b|\bVitest\b|\bpytest\b|\bPlaywright\b|\bCypress\b|\btRPC\b|\bAxios\b|\bTanStack\b|\bGraphQL\b|\bFlutter\b").unwrap()
});
pub const FRAMEWORK_SAY: &str = "a framework or library's name: say what the part does instead (it may appear once, in project.summary)";

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct JargonHit {
    pub term: String,
    pub say: &'static str,
}

/// The developer words in a label or summary, each once, in the order they appear. `frameworks: false` allows
/// framework names (an outside service's own node); `screens: false` allows words that are jargon only about
/// screens ("component").
pub fn jargon_in(text: &str, frameworks: bool, screens: bool) -> Vec<JargonHit> {
    if text.is_empty() {
        return vec![];
    }
    let mut rest = text.to_string();
    let mut out: Vec<(String, &'static str, usize)> = vec![];
    let mut take = |re: &Regex, say: &'static str, rest: &mut String| {
        let mut spans = vec![];
        for m in re.find_iter(rest) {
            let term = m.as_str();
            if !out.iter().any(|o| o.0.to_lowercase() == term.to_lowercase()) {
                out.push((term.to_string(), say, m.start()));
            }
            spans.push(m.range());
        }
        // a longer phrase ("API client") is reported once, not again as its parts ("API")
        let mut bytes = std::mem::take(rest).into_bytes();
        for r in spans {
            for b in &mut bytes[r] {
                *b = b' ';
            }
        }
        // blanking whole matches keeps the text valid UTF-8
        *rest = String::from_utf8(bytes).unwrap_or_default();
    };
    if frameworks {
        take(&FRAMEWORKS, FRAMEWORK_SAY, &mut rest);
    }
    for j in JARGON.iter() {
        if screens || !j.screens {
            take(&j.re, j.say, &mut rest);
        }
    }
    out.sort_by_key(|o| o.2);
    out.into_iter().map(|(term, say, _)| JargonHit { term, say }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names() {
        assert_eq!(fallback_file_name("src/components/UserProfile.tsx"), "User profile");
        assert_eq!(fallback_file_name("app/cart/page.tsx"), "Cart page");
        assert_eq!(fallback_file_name("src/cart/index.ts"), "Cart");
        assert_eq!(fallback_file_name("api/users_test.go"), "Users tests");
        assert_eq!(fallback_file_name("web/Button.test.tsx"), "Button tests");
        assert_eq!(fallback_file_name("pkg/api/__init__.py"), "API package");
        assert_eq!(fallback_file_name("app/[id]/page.tsx"), "ID detail page");
        assert_eq!(fallback_file_name("main.py"), ". main");
    }

    #[test]
    fn route_names() {
        assert_eq!(fallback_route_name("POST", "/api/orders/:id/items", None), "Create orders items");
        assert_eq!(fallback_route_name("GET", "/", None), "Get root");
        assert_eq!(fallback_route_name("GET", "/x", Some("listUsers")), "List users");
        assert_eq!(fallback_route_name("GET", "/x", Some("GET")), "Get x");
    }

    #[test]
    fn jargon() {
        let hits = jargon_in("The React API client for the backend", true, true);
        let terms: Vec<_> = hits.iter().map(|h| h.term.as_str()).collect();
        assert_eq!(terms, ["React", "API client", "backend"]);
        assert!(jargon_in("billing component", true, false).is_empty());
        assert_eq!(jargon_in("billing component", true, true).len(), 1);
        assert!(jargon_in("Stripe", false, true).is_empty());
    }
}
