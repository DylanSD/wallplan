//! The usual mistakes in apps built on Supabase, Firebase, Stripe, Next.js and Vite: keys in public variables,
//! unsigned Stripe webhooks, CORS open to every site, and the migrations that decide Supabase's table rules.

use crate::re::{self, Re};
use crate::secrets::HASHED_NAME;
use crate::util::{blank, blank_block_comments, obj, LineIndex};
use crate::{csharp, Finding, FileRef};
use serde_json::json;
use std::sync::LazyLock;

re!(pub PUBLIC_PREFIX, r"^(NEXT_PUBLIC|VITE|REACT_APP|EXPO_PUBLIC|NUXT_PUBLIC|GATSBY|PUBLIC)_");
re!(pub CLIENT_ONLY_PREFIX, r"^(VITE|REACT_APP|EXPO_PUBLIC|GATSBY|PUBLIC)_");
re!(PRIVATE_NAME, r"(^|_)(SECRETS?|SERVICE_ROLE|SERVICE_KEY|PRIVATE|PASSWORD|PASSWD|PWD|DATABASE_URL|DB_URL|CONNECTION_STRING|ADMIN_KEY|ADMIN_TOKEN|AUTH_TOKEN|JWT_SECRET)(_|$)");
re!(PRIVATE_SERVICE, r"(^|_)(OPENAI|ANTHROPIC|CLAUDE|GEMINI|GROQ|GROK|XAI|MISTRAL|REPLICATE|ELEVEN_?LABS|SENDGRID|RESEND|POSTMARK|MAILGUN|BREVO|TWILIO|OPENROUTER|DEEPSEEK|PERPLEXITY|COHERE|TOGETHER|FIREWORKS|HUGGING_?FACE|HF|STABILITY|FAL|ASSEMBLY_?AI|DEEPGRAM|PINECONE|SERPAPI|TAVILY|FIRECRAWL|AIRTABLE|NOTION|GITHUB|SLACK|DISCORD|TELEGRAM|STRIPE)(_|$)");
re!(KEYISH, r"(^|_)(KEY|API_?KEY|TOKEN|SECRET)$");
re!(PUBLIC_BY_DESIGN, r"(^|_)(PUBLISHABLE|ANON|PK|PUBLIC|SITE|CLIENT_ID|APP_ID|PROJECT_ID|MEASUREMENT_ID)(_|$)");
re!(SUPABASE_ROLE, r"SERVICE_ROLE|SERVICE_KEY");

fn service_label(svc: &str) -> String {
    let known = match svc {
        "OPENAI" => "OpenAI",
        "ANTHROPIC" | "CLAUDE" => "Anthropic",
        "GEMINI" => "Google Gemini",
        "GROQ" => "Groq",
        "GROK" | "XAI" => "xAI",
        "ELEVENLABS" | "ELEVEN_LABS" => "ElevenLabs",
        "SENDGRID" => "SendGrid",
        "OPENROUTER" => "OpenRouter",
        "DEEPSEEK" => "DeepSeek",
        "HF" | "HUGGINGFACE" | "HUGGING_FACE" => "Hugging Face",
        "ASSEMBLYAI" | "ASSEMBLY_AI" => "AssemblyAI",
        "SERPAPI" => "SerpApi",
        "GITHUB" => "GitHub",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    let mut c = svc.chars();
    match c.next() {
        Some(f) => f.to_string() + &c.as_str().to_lowercase(),
        None => String::new(),
    }
}

/// For a variable like VITE_OPENAI_API_KEY: Some(service) ("" for a generic secret), or None when it's fine.
pub fn leaky_public_var(name: &str) -> Option<String> {
    let m = PUBLIC_PREFIX.exec(name)?;
    let rest = &name[m.end()..];
    if PUBLIC_BY_DESIGN.test(rest) || HASHED_NAME.test(rest) {
        return None;
    }
    if let Some(s) = PRIVATE_SERVICE.exec(rest) {
        if KEYISH.test(rest) {
            return Some(service_label(s.at(2)));
        }
    }
    if PRIVATE_NAME.test(rest) {
        return Some(if SUPABASE_ROLE.test(rest) { "Supabase".into() } else { String::new() });
    }
    None
}

re!(ENV_REF, r#"\b(process\.env\.|process\.env\[\s*['"]|import\.meta\.env\.)([A-Z][A-Z0-9_]*)"#);
re!(IMPORT_OPEN, r"import\s*\{");
re!(ENV_PUBLIC_FROM, r#"^\s*from\s*['"]\$env\/(?:static|dynamic)\/public['"]"#);
re!(UPPER_NAME, r"[A-Z][A-Z0-9_]*");

pub fn find_public_env(src: &str, _f: &FileRef, out: &mut Vec<Finding>) {
    let at = LineIndex::new(src);
    let mut seen = std::collections::HashSet::new();
    let mut add = |out: &mut Vec<Finding>, name: &str, idx: usize| {
        if leaky_public_var(name).is_none() || !seen.insert(name.to_string()) {
            return;
        }
        out.push(obj(vec![("k", json!("public-env")), ("name", json!(name)), ("line", json!(at.at(idx)))]));
    };
    for m in ENV_REF.all(src) {
        if m.at(2).starts_with("PUBLIC_") && m.at(1).starts_with("process") {
            continue;
        }
        add(out, m.at(2), m.idx());
    }
    // import { … } from '$env/static/public'
    let mut end = 0;
    let mut memo: Option<(usize, Option<usize>)> = None;
    for m in IMPORT_OPEN.all(src) {
        if m.idx() < end {
            continue;
        }
        let Some(close) = src[m.end()..].find('}').map(|x| x + m.end()) else { break };
        let after = match memo {
            Some((c, v)) if c == close => v,
            _ => {
                let v = ENV_PUBLIC_FROM.exec(&src[close + 1..]).map(|x| close + 1 + x.end());
                memo = Some((close, v));
                v
            }
        };
        let Some(after) = after else { continue };
        end = after;
        for n in UPPER_NAME.all(&src[m.end()..close]) {
            add(out, n.whole(), m.idx());
        }
    }
}

re!(STRIPE_WORD, r"stripe", "i");
re!(STRIPE_EVENT, r#"(?:\bcase\s*|[!=]==?\s*)["'](checkout\.session\.(?:completed|async_payment_succeeded)|payment_intent\.succeeded|invoice\.(?:paid|payment_succeeded|payment_failed)|customer\.subscription\.(?:created|updated|deleted)|charge\.(?:succeeded|refunded))["']"#);
re!(STRIPE_VERIFIED, r"constructEvent(?:Async)?\s*\(|construct_event\s*\(|verifyHeader|verify_header|events\.retrieve\s*\(|Event\.retrieve\s*\(");

pub fn find_stripe_webhook(src: &str, f: &FileRef, out: &mut Vec<Finding>) {
    if !STRIPE_WORD.test(src) {
        return;
    }
    if STRIPE_VERIFIED.test(src) || (f.lang == "csharp" && csharp::stripe_verified(src)) {
        out.push(obj(vec![("k", json!("stripe-signed"))]));
        return;
    }
    let mut hits: Vec<(usize, String)> = STRIPE_EVENT.all(src).iter().map(|m| (m.idx(), m.at(1).to_string())).collect();
    if f.lang == "csharp" {
        hits.extend(csharp::stripe_events(src));
    }
    if hits.is_empty() {
        return;
    }
    hits.sort_by_key(|h| h.0);
    let mut events: Vec<String> = Vec::new();
    for (_, e) in &hits {
        if !events.contains(e) {
            events.push(e.clone());
        }
    }
    events.truncate(4);
    out.push(obj(vec![("k", json!("stripe-unsigned")), ("line", json!(LineIndex::new(src).at(hits[0].0))), ("events", json!(events))]));
}

re!(CORS_IMPORT, r#"require\(\s*['"]cors['"]\s*\)|from\s+['"]cors['"]"#);
re!(CORS_EMPTY, r"\bcors\(\s*\)");
re!(CORS_OBJ, r"\bcors\(\s*\{([^}]*)\}");
re!(CORS_ORIGIN, r"\borigin\s*:\s*(?:(['`\x22])\*\1|(true)\b)");
re!(CREDENTIALS_TRUE, r"\bcredentials\s*:\s*true");
re!(CRED_HEADER, r#"['"]Access-Control-Allow-Credentials['"]\s*[,:]\s*['"`]?true"#, "i");
re!(ACAO, r#"['"]Access-Control-Allow-Origin['"]\s*[,:]\s*(?:(['"`])\*\1|(req(?:uest)?\.headers(?:\.origin\b|\[\s*['"]origin['"]\s*\]|\.get\(\s*['"]origin['"]\s*\))))"#, "i");
re!(PY_CORS_MW, r"CORSMiddleware\s*,([\s\S]{0,800}?)\)\s*$", "m");
re!(PY_ALLOW_ALL, r#"allow_origins\s*=\s*\[\s*(['"])\*\1\s*\]|allow_origin_regex\s*=\s*r?(['"])\.\*\2"#);
re!(PY_ALLOW_CRED, r"allow_credentials\s*=\s*True");
re!(FLASK_CORS, r"\bCORS\(\s*\w+\s*(?:\)|,([^)]*)\))");
re!(FLASK_ORIGINS, r#"\borigins["']?\s*[:=]\s*(?!(['"])\*\1)"#);
re!(FLASK_CRED, r"supports_credentials\s*=\s*True");
re!(DJANGO_ALL, r"^[ \t]*CORS_(?:ALLOW_ALL_ORIGINS|ORIGIN_ALLOW_ALL)\s*=\s*True\b", "m");
re!(DJANGO_CRED, r"^[ \t]*CORS_ALLOW_CREDENTIALS\s*=\s*True\b", "m");

pub fn find_cors(src: &str, f: &FileRef, out: &mut Vec<Finding>) {
    let at = LineIndex::new(src);
    let mut add = |idx: usize, how: &str, credentials: bool| {
        out.push(obj(vec![("k", json!("cors-any")), ("line", json!(at.at(idx))), ("how", json!(how)), ("credentials", json!(credentials))]));
    };
    match f.lang {
        "typescript" | "javascript" => {
            if CORS_IMPORT.test(src) {
                for m in CORS_EMPTY.all(src) {
                    add(m.idx(), "cors()", false);
                }
                for m in CORS_OBJ.all(src) {
                    if let Some(o) = CORS_ORIGIN.exec(m.at(1)) {
                        let t = o.get(2).is_some();
                        add(m.idx(), if t { "cors({ origin: true })" } else { "cors({ origin: '*' })" }, t && CREDENTIALS_TRUE.test(m.at(1)));
                    }
                }
            }
            let cred = CRED_HEADER.test(src);
            for m in ACAO.all(src) {
                let echo = m.get(2).is_some();
                add(m.idx(), if echo { "Access-Control-Allow-Origin set to the caller’s origin" } else { "Access-Control-Allow-Origin: *" }, echo && cred);
            }
        }
        "python" => {
            for m in PY_CORS_MW.all(src) {
                if PY_ALLOW_ALL.test(m.at(1)) {
                    add(m.idx(), "CORSMiddleware with allow_origins=[\"*\"]", PY_ALLOW_CRED.test(m.at(1)));
                }
            }
            for m in FLASK_CORS.all(src) {
                let opts = m.at(1);
                if FLASK_ORIGINS.test(opts) {
                    continue;
                }
                add(m.idx(), "CORS(app) with every origin allowed", FLASK_CRED.test(opts));
            }
            if let Some(all) = DJANGO_ALL.exec(src) {
                add(all.idx(), "CORS_ALLOW_ALL_ORIGINS = True", DJANGO_CRED.test(src));
            }
        }
        "csharp" => csharp::cors(src, &mut add),
        _ => {}
    }
}

// ---------------------------------------------------------------- SQL migrations

const SQL_ID: &str = r#"(?:"[^"]+"|[A-Za-z_][\w$]*)"#;
fn sql_name_pat() -> String {
    format!(r"(?:{SQL_ID}\s*\.\s*)?{SQL_ID}")
}
re!(SQL_SPLIT_DOT, r#"\s*\.\s*(?=(?:"[^"]*"|[^"])*$)"#);
re!(EDGE_QUOTES, r#"^"|"$"#);
pub fn sql_name(raw: &str) -> String {
    let parts: Vec<String> = SQL_SPLIT_DOT.split(raw).iter().map(|p| EDGE_QUOTES.replace_str(p.trim(), "").to_lowercase()).collect();
    if parts.len() > 1 {
        format!("{}.{}", parts[0], parts[1])
    } else {
        format!("public.{}", parts[0])
    }
}

static CREATE_TABLE: LazyLock<Re> = LazyLock::new(|| {
    Re::new(&format!(r"\bcreate\s+(?:(temp|temporary)\s+|unlogged\s+)?table\s+(?:if\s+not\s+exists\s+)?({})", sql_name_pat()), "i")
});
static ALTER_RLS: LazyLock<Re> = LazyLock::new(|| {
    Re::new(
        &format!(r"\balter\s+table\s+(?:if\s+exists\s+)?(?:only\s+)?({})\s+(enable|disable|force|no\s+force)\s+row\s+level\s+security", sql_name_pat()),
        "i",
    )
});
static RENAME: LazyLock<Re> = LazyLock::new(|| {
    Re::new(&format!(r"\balter\s+table\s+(?:if\s+exists\s+)?(?:only\s+)?({})\s+rename\s+to\s+({SQL_ID})", sql_name_pat()), "i")
});
static DROP: LazyLock<Re> = LazyLock::new(|| {
    let n = sql_name_pat();
    Re::new(&format!(r"\bdrop\s+table\s+(?:if\s+exists\s+)?({n}(?:\s*,\s*{n})*)"), "i")
});
static POLICY: LazyLock<Re> =
    LazyLock::new(|| Re::new(&format!(r"\bcreate\s+policy\s+({SQL_ID})\s+on\s+({})([^;]{{0,4000}})", sql_name_pat()), "i"));
re!(SQL_LINE_COMMENT, r"--[^\n]*");
re!(OFF_WORD, r"^(disable|no)", "i");
re!(COMMA_SPLIT, r"\s*,\s*");
re!(RESTRICTIVE, r"\bas\s+restrictive\b", "i");
re!(POLICY_FOR, r"\bfor\s+(all|select|insert|update|delete)\b", "i");
re!(POLICY_TO, r#"\bto\s+([\w\s,"]{1,300}?)(?=\s+(?:using|with)\b|\s*$)"#, "i");
re!(USING_TRUE, r"\busing\s*\(\s*\(?\s*true\s*\)?\s*\)", "i");
re!(CHECK_TRUE, r"\bwith\s+check\s*\(\s*\(?\s*true\s*\)?\s*\)", "i");

pub fn find_sql(src: &str, out: &mut Vec<Finding>) {
    let s = blank_block_comments(&SQL_LINE_COMMENT.replace(src, |m| blank(m.whole())));
    let at = LineIndex::new(&s);
    let mut found: Vec<(usize, Finding)> = Vec::new();
    for m in CREATE_TABLE.all(&s) {
        if m.get(1).is_none() {
            found.push((m.idx(), obj(vec![("k", json!("sql-table")), ("table", json!(sql_name(m.at(2))))])));
        }
    }
    for m in ALTER_RLS.all(&s) {
        found.push((m.idx(), obj(vec![("k", json!("sql-rls")), ("table", json!(sql_name(m.at(1)))), ("on", json!(!OFF_WORD.test(m.at(2))))])));
    }
    for m in RENAME.all(&s) {
        let from = sql_name(m.at(1));
        let to = format!("{}.{}", from.split('.').next().unwrap_or(""), EDGE_QUOTES.replace_str(m.at(2), "").to_lowercase());
        found.push((m.idx(), obj(vec![("k", json!("sql-rename")), ("table", json!(from)), ("to", json!(to))])));
    }
    for m in DROP.all(&s) {
        for t in COMMA_SPLIT.split(m.at(1)) {
            found.push((m.idx(), obj(vec![("k", json!("sql-drop")), ("table", json!(sql_name(t)))])));
        }
    }
    for m in POLICY.all(&s) {
        let body = m.at(3);
        if RESTRICTIVE.test(body) {
            continue;
        }
        let cmd = POLICY_FOR.exec(body).map(|x| x.at(1).to_lowercase()).unwrap_or_else(|| "all".into());
        if cmd == "select" {
            continue;
        }
        let to = POLICY_TO.exec(body).map(|x| x.at(1).to_string());
        let roles: Vec<String> = match &to {
            Some(t) => COMMA_SPLIT.split(t).iter().map(|r| r.replace('"', "").trim().to_lowercase()).collect(),
            None => vec!["public".into()],
        };
        if !roles.iter().any(|r| r == "anon" || r == "public") {
            continue;
        }
        let open = match cmd.as_str() {
            "insert" => CHECK_TRUE.test(body),
            "all" => USING_TRUE.test(body) || CHECK_TRUE.test(body),
            _ => USING_TRUE.test(body),
        };
        if open {
            found.push((
                m.idx(),
                obj(vec![
                    ("k", json!("sql-open-policy")),
                    ("table", json!(sql_name(m.at(2)))),
                    ("policy", json!(EDGE_QUOTES.replace_str(m.at(1), ""))),
                    ("cmd", json!(cmd)),
                    ("signedOut", json!(roles.iter().any(|r| r == "anon") || to.is_none())),
                ]),
            ));
        }
    }
    dynamic_rls(&s, &mut found);
    found.sort_by_key(|x| x.0);
    for (i, mut rec) in found {
        rec.insert("line".into(), json!(at.at(i)));
        out.push(rec);
    }
}

re!(RLS_WORDS, r"(enable|disable|force|no\s+force)\s+row\s+level\s+security", "i");
re!(EXECUTE_WORD, r"\bexecute\b", "i");
const SQL_ARRAY: &str = r"array\s*\[[^\]]{0,4000}\]|'\{[^}']{0,4000}\}'";
const ARRAY_CAST: &str = r"(?:\s*::\s*\w+(?:\s*\[\s*\])?)?";
static LOOP: LazyLock<Re> = LazyLock::new(|| {
    let list = format!(r"({SQL_ARRAY}|[A-Za-z_]\w*){ARRAY_CAST}");
    Re::new(
        &format!(r"\bforeach\s+([A-Za-z_]\w*)\s+in\s+array\s+{list}\s+loop\b|\bfor\s+([A-Za-z_]\w*)\s+in\s+(?:select\s+(?:\*\s+from\s+)?)?unnest\s*\(\s*{list}\s*\)(?:\s+(?:as\s+)?[A-Za-z_]\w*)?\s+loop\b"),
        "i",
    )
});
re!(ARRAY_OR_QUOTE, r"^(array|')", "i");
re!(LOOP_WORDS, r"\bend\s+loop\b|\bloop\b", "i");
re!(END_WORD, r"^end", "i");
re!(EXECUTE_STMT, r"\bexecute\b(?!\s+(?:function|procedure|on)\b)", "i");
re!(OFF_ROW, r"\b(disable|no\s+force)\s+row", "i");
re!(TARGET, r"\balter\s+table\s+(?:if\s+exists\s+)?(?:only\s+)?(\S+)\s+$", "i");
static PLACEHOLDER_TABLE: LazyLock<Re> = LazyLock::new(|| Re::new(&format!(r"^(?:({SQL_ID})\s*\.\s*)?%[IsL]$"), ""));
re!(PCT_PCT, r"%%");
re!(PCT_ARG, r"%[IsL]");
re!(QUOTE_IDENT, r"^quote_ident\s*\(\s*([^)]*?)\s*\)$", "i");
re!(CAST_END, r"::\s*\w+$");
re!(NAMED_ARG, r"^'((?:[^']|''){1,200})'$");
re!(FORMAT_CALL, r"^\s*format\s*\(\s*'((?:[^']|''){0,1000})'\s*((?:,[^;]{0,500})?)\)\s*$", "i");
re!(LIT_PART, r"^'((?:[^']|''){0,1000})'$");
re!(ARRAY_ITEM, r"'((?:[^']|'')*)'");
re!(IS_ARRAY, r"^array", "i");

fn statement_from(s: &str, from: usize) -> Option<&str> {
    let b = s.as_bytes();
    let mut q = false;
    let mut i = from;
    while i < b.len() && i < from + 2000 {
        if b[i] == b'\'' {
            q = !q;
        } else if b[i] == b';' && !q {
            return Some(&s[from..i]);
        }
        i += 1;
    }
    None
}

fn array_items(lit: &str) -> Vec<String> {
    if IS_ARRAY.test(lit) {
        return ARRAY_ITEM.all(lit).iter().map(|m| m.at(1).replace("''", "'")).collect();
    }
    re::sl(lit, 2, lit.len().saturating_sub(2))
        .split(',')
        .map(|x| EDGE_QUOTES.replace_str(x.trim(), ""))
        .filter(|x| !x.is_empty())
        .collect()
}

fn execute_template(stmt: &str) -> Option<(String, Vec<String>)> {
    if let Some(f) = FORMAT_CALL.exec(stmt) {
        let args: Vec<String> = f.at(2).split(',').skip(1).map(|a| a.trim().to_string()).collect();
        return Some((f.at(1).replace("''", "'"), args));
    }
    let parts: Vec<&str> = stmt.split("||").map(|p| p.trim()).collect();
    if parts.len() < 2 || !parts.iter().any(|p| p.starts_with('\'')) {
        return None;
    }
    let mut tpl = String::new();
    let mut args = Vec::new();
    for p in parts {
        if let Some(l) = LIT_PART.exec(p) {
            tpl.push_str(&l.at(1).replace("''", "'"));
            continue;
        }
        tpl.push_str("%I");
        args.push(p.to_string());
    }
    Some((tpl, args))
}

struct Loop {
    v: String,
    items: Option<Vec<String>>,
    end: usize,
}

fn dynamic_rls(s: &str, found: &mut Vec<(usize, Finding)>) {
    if !EXECUTE_WORD.test(s) || !RLS_WORDS.test(s) {
        return;
    }
    let mut loops: Vec<Loop> = Vec::new();
    for m in LOOP.all(s) {
        let v = m.get(1).or(m.get(3)).unwrap_or("").to_lowercase();
        let mut lit: Option<String> = m.get(2).or(m.get(4)).map(String::from);
        if let Some(l) = lit.clone() {
            if !ARRAY_OR_QUOTE.test(&l) {
                let decl = Re::new(
                    &format!(r"\b{}\s+(?:text|varchar|name|regclass|character\s+varying)\s*\[\s*\]\s*(?::=|=|default)\s*({SQL_ARRAY})", re::escape(&l)),
                    "i",
                );
                lit = decl.all(&s[..m.idx()]).last().map(|d| d.at(1).to_string());
            }
        }
        loops.push(Loop { v, items: lit.map(|l| array_items(&l)), end: m.end() });
    }
    let loop_around = |at: usize| -> Option<&Loop> {
        for lp in loops.iter().rev() {
            if lp.end > at {
                continue;
            }
            let mut depth = 1;
            for t in LOOP_WORDS.all(&s[lp.end..at]) {
                depth += if END_WORD.test(t.whole()) { -1 } else { 1 };
                if depth == 0 {
                    break;
                }
            }
            if depth > 0 {
                return Some(lp);
            }
        }
        None
    };
    for m in EXECUTE_STMT.all(s) {
        let Some(stmt) = statement_from(s, m.end()) else { continue };
        if !RLS_WORDS.test(stmt) {
            continue;
        }
        let unread = |found: &mut Vec<(usize, Finding)>, on: bool| found.push((m.idx(), obj(vec![("k", json!("sql-rls-dynamic")), ("on", json!(on))])));
        let Some((tpl, args)) = execute_template(stmt) else {
            unread(found, !OFF_ROW.test(stmt));
            continue;
        };
        for w in RLS_WORDS.all(&tpl) {
            let on = !OFF_WORD.test(w.at(1));
            let before = &tpl[..w.idx()];
            let target = TARGET.exec(before);
            if let Some(t) = &target {
                if !t.at(1).contains('%') {
                    continue;
                }
            }
            let ph = target.as_ref().and_then(|t| PLACEHOLDER_TABLE.exec(t.at(1)));
            let Some(ph) = ph else {
                unread(found, on);
                continue;
            };
            let nth = PCT_ARG.count(&PCT_PCT.replace_str(before, "")) as isize - 1;
            let arg_raw = if nth >= 0 { args.get(nth as usize).cloned().unwrap_or_default() } else { String::new() };
            let arg = QUOTE_IDENT.replace_first(&arg_raw, |q| q.at(1).to_string());
            let arg = CAST_END.replace_first(&arg, |_| String::new()).trim().to_string();
            let schema = ph.get(1).map(|x| format!("{}.", EDGE_QUOTES.replace_str(x, ""))).unwrap_or_default();
            if let Some(named) = NAMED_ARG.exec(&arg) {
                found.push((m.idx(), obj(vec![("k", json!("sql-rls")), ("table", json!(sql_name(&format!("{schema}{}", named.at(1).replace("''", "'"))))), ("on", json!(on))])));
                continue;
            }
            let lp = if crate::util::is_ident(&arg) { loop_around(m.idx()) } else { None };
            match lp {
                Some(lp) if lp.v == arg.to_lowercase() && lp.items.is_some() => {
                    for name in lp.items.as_ref().unwrap() {
                        found.push((m.idx(), obj(vec![("k", json!("sql-rls")), ("table", json!(sql_name(&format!("{schema}{name}")))), ("on", json!(on))])));
                    }
                }
                _ => unread(found, on),
            }
        }
    }
}
