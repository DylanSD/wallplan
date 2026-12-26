//! Secrets: keys and passwords written into code, found by format and by name. Only the line, the kind and a
//! masked hint are ever kept, never the value.

use crate::re::{self, Re};
use crate::util::{chars, entropy, snake, LineIndex};
use crate::{Finding, FileRef};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::LazyLock;

re!(pub TEST_FILE, r"(^|\/)(tests?|__tests__|__mocks__|spec|specs|e2e|fixtures?|testdata|mocks?)\/|\.(test|spec|stories)\.[a-z]+$|(^|\/)test_[^/]*\.py$|_test\.(py|go)$|(^|\/)conftest\.py$", "i");
re!(pub EXAMPLE_FILE, r"(^|\/)(examples?|samples?|docs?|demo)\/|\.(example|sample|template|dist|tmpl)(\.|$)|(^|\/)[^/]*example[^/]*$", "i");

const PLACEHOLDER_WORDS: &str = "generate|sua|seu|aqui|aquí|troque|trocar|altere|alterar|mude|mudar|substitua|substituir|defina|definir|coloque|insira|gere|gerar|exemplo|tu|cambia|cambiar|cambiame|cámbiame|reemplaza|reemplazar|genera|generar|ejemplo|votre|ici|changez|changer|remplacez|remplacer|modifiez|générez|generez|exemple|dein|deine|hier|ändern|aendern|ersetzen|beispiel";
pub static PLACEHOLDER: LazyLock<Re> = LazyLock::new(|| {
    Re::new(
        &format!(
            r"your|xxxx|example|changeme|change[-_]?me|placeholder|replace|dummy|fake|sample|redacted|insert|<[^>]*>|\$\{{|\{{\{{|%\(|\*\*\*|0{{8,}}|1234567|abcdef|_here\b|-here\b|(?<![\p{{L}}\d])(?:{PLACEHOLDER_WORDS})(?![\p{{L}}\d])"
        ),
        "iu",
    )
});

pub struct Format {
    pub re: Re,
    pub what: &'static str,
    pub svc: Option<&'static str>,
    pub live: bool,
    pub sev: &'static str,
    pub whole: bool,
    pub skip_if: Option<Re>,
}

fn fm(pat: &str, what: &'static str, svc: Option<&'static str>, live: bool, sev: &'static str) -> Format {
    // a key starts where a run of key characters starts (see the JS: avoids quadratic retries)
    let pat = match pat.strip_prefix(r"\b") {
        Some(rest) => format!(r"(?<![A-Za-z0-9_\-.]){rest}"),
        None => pat.to_string(),
    };
    Format { re: Re::new(&pat, ""), what, svc, live, sev, whole: false, skip_if: None }
}

pub static FORMATS: LazyLock<Vec<Format>> = LazyLock::new(|| {
    let mut v = vec![
        fm(r"\bAKIA[0-9A-Z]{16}\b", "an Amazon Web Services (AWS) access key", Some("AWS"), true, "high"),
        fm(r"\b(?:sk|rk)_live_[0-9a-zA-Z]{20,}", "a Stripe live secret key", Some("Stripe"), true, "high"),
        fm(r"\b(?:sk|rk)_test_[0-9a-zA-Z]{20,}", "a Stripe test key", Some("Stripe"), false, "medium"),
        fm(r"\bwhsec_[A-Za-z0-9]{24,}", "a Stripe webhook signing secret", Some("Stripe"), false, "high"),
        fm(r"\bgh[pousr]_[A-Za-z0-9]{36,}\b", "a GitHub access token", Some("GitHub"), true, "high"),
        fm(r"\bgithub_pat_[A-Za-z0-9_]{50,}", "a GitHub access token", Some("GitHub"), true, "high"),
        fm(r"\bglpat-[A-Za-z0-9_-]{20,}", "a GitLab access token", Some("GitLab"), true, "high"),
        fm(r"\bxox[abposr]-[A-Za-z0-9-]{10,}", "a Slack token", Some("Slack"), true, "high"),
        fm(r"https:\/\/hooks\.slack\.com\/services\/T[A-Z0-9]+\/B[A-Z0-9]+\/[A-Za-z0-9]{20,}", "a Slack webhook address (anyone with it can post to your Slack)", Some("Slack"), false, "medium"),
        fm(r"\bAIza[0-9A-Za-z_\-]{35}\b", "a Google API key", Some("Google Cloud"), false, "medium"),
        fm(r"\bGOCSPX-[A-Za-z0-9_\-]{20,}", "a Google sign-in client secret", Some("Google Cloud"), false, "high"),
        fm(r"\bsk-ant-[a-z]+\d*-[A-Za-z0-9_\-]{40,}", "an Anthropic (Claude) API key", Some("Anthropic"), true, "high"),
        fm(r"\bsk-(?:proj-|svcacct-|admin-)?[A-Za-z0-9_\-]{16,}T3BlbkFJ[A-Za-z0-9_\-]{16,}", "an OpenAI API key", Some("OpenAI"), true, "high"),
        fm(r"\bsk-(?:proj|svcacct|admin)-[A-Za-z0-9_\-]{40,}", "an OpenAI API key", Some("OpenAI"), true, "high"),
        fm(r"-----BEGIN (?:RSA |EC |DSA |OPENSSH |PGP )?PRIVATE KEY(?: BLOCK)?-----", "a private key", None, false, "high"),
        fm(r"\bSG\.[A-Za-z0-9_\-]{22}\.[A-Za-z0-9_\-]{43}\b", "a SendGrid email API key", Some("SendGrid"), true, "high"),
        fm(r"\bsq0csp-[0-9A-Za-z_\-]{40,}", "a Square app secret", Some("Square"), true, "high"),
        fm(r"\bsq0atp-[0-9A-Za-z_\-]{20,}", "a Square access token", Some("Square"), true, "high"),
        fm(r"\bEAAA[A-Za-z0-9_\-]{60,}", "a Square access token", Some("Square"), true, "high"),
        fm(r"\bshp(?:at|ss|ca|pa)_[a-fA-F0-9]{32}\b", "a Shopify access token", Some("Shopify"), true, "high"),
        fm(r"\bhf_[A-Za-z0-9]{30,}\b", "a Hugging Face token", Some("Hugging Face"), true, "high"),
        fm(r"\bnpm_[A-Za-z0-9]{36}\b", "an npm publishing token", Some("npm"), true, "high"),
        fm(r"\bsbp_[a-f0-9]{40}\b", "a Supabase account token", Some("Supabase"), true, "high"),
        fm(r"\bsb_secret_[A-Za-z0-9_\-]{20,}", "a Supabase secret key", Some("Supabase"), true, "high"),
        fm(r"\b\d{8,10}:AA[0-9A-Za-z_\-]{33}\b", "a Telegram bot token", Some("Telegram"), true, "high"),
        fm(r"\bdop_v1_[a-f0-9]{64}\b", "a DigitalOcean token", Some("DigitalOcean"), true, "high"),
        fm(r"\bpat[A-Za-z0-9]{14}\.[a-f0-9]{64}\b", "an Airtable token", Some("Airtable"), true, "high"),
    ];
    v[9].skip_if = Some(Re::new(r"firebase|authDomain|messagingSenderId", "i"));
    v[14].whole = true;
    v
});

re!(JWT, r"(?<![A-Za-z0-9_\-.])eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{20,}");
re!(pub DB_URL, r#"\b(?:postgres(?:ql)?|mysql|mariadb|mongodb(?:\+srv)?|rediss?|amqps?)(?:\+\w+)?:\/\/([^:\s\/'"@]{1,200}):([^@\s'"]{1,200})@([^\/\s'":?,]+)"#);
re!(ADO_CONN, r#"\b(?:Server|Host|Data Source|Address|Addr)\s*=[^"'\n;]{0,200};(?:[^"'\n;]{0,200};){0,10}?[ \t]*(?:Password|Pwd)\s*=\s*([^;"'\n]{1,200})"#, "i");
re!(ADO_HOST, r#"(?:Server|Host|Data Source|Address|Addr)\s*=\s*(?:tcp:)?([^;,"'\s]+)"#, "i");
re!(ADO_LOCAL_HOST, r"^(\(localdb\)|\(local\)|\.)$", "i");
re!(LOCAL_HOST, r"^(localhost|127\.0\.0\.1|0\.0\.0\.0|db|postgres|mysql|redis|mongo|database|host\.docker\.internal)$", "i");

re!(pub SECRET_NAME, r"(?:^|[_.-])(api_?key|apikey|secret(?:_?key)?|client_?secret|app_?secret|token|access_?token|refresh_?token|auth_?token|authtoken|bearer_?token|passw(?:or)?d|passwd|pwd|private_?key|secret_?access_?key|signing_?(?:key|secret)|signature_?key|webhook_?secret|encryption_?key|auth(?:orization)?_?key|master_?key|credentials?)$", "i");
re!(pub PUBLIC_NAME, r"(^|_)(public|publishable|anon|site_?key|example|sample|test|dummy|fake|mock|placeholder|default|field|label|header|name|type|url|uri|endpoint|path|file|env|var|prefix|length|len|min|max|regex|pattern|format|expires?|ttl)(_|$)|^(next_public|vite|react_app|expo_public|nuxt_public|gatsby)_", "i");
re!(ENV_LOOKUP, r#"Environment\.GetEnvironmentVariable|GetConnectionString\(|Configuration\[|os\.environ|os\.getenv|getenv\(|process\.env|import\.meta\.env|ENV\[|ENV\.fetch|System\.getenv|Deno\.env|secrets\.|config\(\s*['"]|env\(\s*['"]|\$\{\{"#);
re!(pub PASSWORD_NAME, r"pass|pwd", "i");
const CONFIG_LANGS: [&str; 8] = ["yaml", "yml", "ini", "cfg", "conf", "properties", "env", "toml"];

re!(K_PASS, r"pass|pwd");
re!(K_PRIV, r"private_?key");
re!(K_TOKEN, r"token");
re!(K_API, r"api_?key|apikey");
re!(K_CRED, r"credential");
pub fn kind_from_name(name: &str) -> &'static str {
    let n = snake(name);
    if K_PASS.test(&n) {
        "a password"
    } else if K_PRIV.test(&n) {
        "a private key"
    } else if K_TOKEN.test(&n) {
        "an access token"
    } else if K_API.test(&n) {
        "an API key"
    } else if K_CRED.test(&n) {
        "login credentials"
    } else {
        "a secret key"
    }
}

/// A masked hint: the length, and for longer non-passwords the first four characters.
pub fn mask(v: &str, password: bool) -> String {
    let n = chars(v);
    if password || n < 12 {
        format!("{n} characters")
    } else {
        let head: String = v.chars().take(4).collect();
        format!("starts “{head}…”, {n} characters")
    }
}

re!(HASHED_VALUE, r"^\$(2[abxy]?|argon2(id|i|d)|scrypt|pbkdf2[\w-]*|[156]|y|7|sha\d*|md5)\$|^(pbkdf2_sha\d+|bcrypt(_sha256)?|argon2|scrypt|sha1|md5)\$|^\{(S?SHA\d*|SMD5|CRYPT|PBKDF2[\w-]*)\}", "i");
re!(pub HASHED_NAME, r"(^|_)(hash|hashed|hashes|digest|bcrypt|argon2?|scrypt|pbkdf2)(_(?!.*(secret|key|salt|pepper|token))|$)", "i");
re!(ENCRYPTED_VALUE, r"^encrypted:[A-Za-z0-9+/=_-]{20,}|^ENC\[[A-Z0-9_]+,data:|^\$ANSIBLE_VAULT;|^!vault\b|^AQICAH[A-Za-z0-9+/=]{40,}$|^vault:v\d+:|^-----BEGIN (AGE ENCRYPTED FILE|PGP MESSAGE)-----|^U2FsdGVkX1[A-Za-z0-9+/=]{10,}|^gAAAAA[A-Za-z0-9_=-]{40,}");

/// A value that's a password hash or ciphertext rather than the secret itself.
pub fn protected_value(v: &str, name: &str) -> bool {
    ENCRYPTED_VALUE.test(v) || HASHED_VALUE.test(v) || HASHED_NAME.test(&snake(name))
}

const VARIABLE_REF: &str = r"(?:\$[A-Za-z_]\w*|\$\{[A-Za-z_][\w.:-]*\}|\$\([A-Za-z_][\w.]*\)|#\{[A-Za-z_][\w.]*\}|%[A-Za-z_]\w*%|\$env:[A-Za-z_]\w*)";
static VARIABLE_VALUE: LazyLock<Re> =
    LazyLock::new(|| Re::new(&format!("^{VARIABLE_REF}(?:[:@/._-]{{1,3}}{VARIABLE_REF})*$"), "i"));
re!(AUTOFILL_VALUE, r"^(new-password|current-password|one-time-code)$", "i");
re!(FILE_PATH_VALUE, r"^[\w@.-]+(?:\/[\w@.-]+)+\.(?:[cm]?[jt]sx?|vue|svelte|astro|php|py|rb|go|rs|java|kts?|swift|dart|html?|css|scss|less|md|txt|json|ya?ml|png|jpe?g|gif|svg|webp|ico)$", "i");
const CROCKFORD: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
re!(ULID, r"^[0-7][0-9A-HJKMNP-TV-Z]{25}$", "i");

/// A ULID whose time part decodes to a date between 2016 and a few years from now.
pub fn is_ulid(v: &str) -> bool {
    if !ULID.test(v) {
        return false;
    }
    let mut ms: f64 = 0.0;
    for c in v.chars().take(10).map(|c| c.to_ascii_uppercase()) {
        ms = ms * 32.0 + CROCKFORD.find(c).map(|x| x as f64).unwrap_or(-1.0);
    }
    let start = crate::util::days_from_civil(2016, 1, 1) as f64 * 864e5;
    ms >= start && ms <= crate::util::now_ms() as f64 + 5.0 * 365.0 * 864e5
}

re!(WS, r"\s");
re!(TOKEN_END, r"token$", "i");
re!(BORING_VALUE, r"^(none|null|nil|undefined|true|false|string|number|text|required|optional|bearer|basic|secret|token|password|test|dev|development|local|admin)$", "i");
re!(ENV_NAME_VALUE, r"^[A-Z][A-Z0-9_]+$");
re!(ENV_CALL_VALUE, r"^env\([A-Za-z_][\w]*\)$");
re!(DOTTED_VALUE, r"^[a-z_]+(\.[a-z_]+)+$", "i");
re!(PATH_URL_VALUE, r"^(\.{0,2}\/|~\/|https?:\/\/|[a-z]:\\)", "i");
re!(FILE_NAME_VALUE, r"\.(json|pem|key|txt|ya?ml|env|crt|p12)$", "i");
re!(HEADER_VALUE, r"^x-[\w-]+$", "i");
re!(MIME_VALUE, r"^(application|text)\/");
re!(REPEATED_VALUE, r"^(.)\1+$");
re!(WEAK_VALUE, r"^(pass(word)?|secret|admin|test|user|changeit|letmein|qwerty|demo|guest|root|welcome)[\d!@#$._-]*$", "i");
re!(LOWER_WORD, r"^[a-z]+$");
re!(DIGIT, r"\d");
re!(LETTER, r"[a-zA-Z]");

pub fn value_looks_real(v: &str, name: &str) -> bool {
    if WS.test(v) || PLACEHOLDER.test(v) {
        return false;
    }
    if protected_value(v, name) {
        return false;
    }
    if VARIABLE_VALUE.test(v) || FILE_PATH_VALUE.test(v) || AUTOFILL_VALUE.test(v) {
        return false;
    }
    if TOKEN_END.test(name) && !NOT_SITE_TOKEN.test(name) && is_ulid(v) {
        return false;
    }
    if BORING_VALUE.test(v)
        || ENV_NAME_VALUE.test(v)
        || ENV_CALL_VALUE.test(v)
        || DOTTED_VALUE.test(v)
        || PATH_URL_VALUE.test(v)
        || FILE_NAME_VALUE.test(v)
        || HEADER_VALUE.test(v)
        || MIME_VALUE.test(v)
        || REPEATED_VALUE.test(v)
        || WEAK_VALUE.test(v)
    {
        return false;
    }
    if PASSWORD_NAME.test(name) {
        return chars(v) >= 6 && !LOWER_WORD.test(v);
    }
    chars(v) >= 16 && entropy(v) >= 3.2 && DIGIT.test(v) && LETTER.test(v)
}

re!(PUBLIC_TOKEN_LINE, r"data-cf-beacon|cloudflareinsights\.com", "i");
re!(PUBLIC_TOKEN_VALUE, r"^pk\.[\w-]{20,}\.[\w-]{10,}$|^pk_(?:live_|test_)?[A-Za-z0-9_-]{10,}$|^sb_publishable_[A-Za-z0-9_-]{10,}$|^phc_[A-Za-z0-9]{20,}$|^FLWPUBK(?:_TEST)?-[A-Za-z0-9-]{20,}$");
fn public_by_design(value: &str, name: &str) -> bool {
    PUBLIC_TOKEN_VALUE.test(value) && !PASSWORD_NAME.test(name)
}

fn char_class(c: u32) -> u8 {
    match c {
        48..=57 => 1,
        65..=90 => 2,
        97..=122 => 3,
        _ => 0,
    }
}
/// A long run of the alphabet or the digits (…abcdef…, …012345…), up or down.
pub fn has_sequence(v: &str, min: usize) -> bool {
    // JS works on UTF-16 code units; for the ASCII this looks at, chars are the same
    let cs: Vec<u32> = v.chars().map(|c| c as u32).collect();
    let mut run = 1;
    let mut dir: i64 = 0;
    for i in 1..cs.len() {
        let (a, b) = (cs[i - 1], cs[i]);
        let step: i64 = if (a as i64 - b as i64).abs() == 1 && char_class(a) != 0 && char_class(a) == char_class(b) {
            b as i64 - a as i64
        } else {
            0
        };
        if step != 0 && step == dir {
            run += 1;
        } else {
            dir = step;
            run = if step != 0 { 2 } else { 1 };
        }
        if run >= min {
            return true;
        }
    }
    false
}

re!(SCRIPT_TAG, r#"<script\b|createElement\(\s*['"]script['"]\s*\)"#, "i");
re!(TRACKER_FILE, r"analytics|tracker|tracking|beacon|pixel|telemetry", "i");
re!(pub NOT_SITE_TOKEN, r"secret|passw|private|access|refresh|auth|bearer|api_?key|signing", "i");
re!(TOKEN_END_LC, r"token$");

fn tracker_token(name: &str, value: &str, src: &str, file: &str) -> bool {
    let n = snake(name);
    if !TOKEN_END_LC.test(&n) || NOT_SITE_TOKEN.test(&n) || !SCRIPT_TAG.test(src) {
        return false;
    }
    if TRACKER_FILE.test(crate::util::base(file)) {
        return true;
    }
    let id = re::escape(name);
    let val = re::escape(value);
    Re::new(&format!(r#"<script\b[^>]*\bdata-[\w-]+\s*=\s*(?:\{{\s*{id}\s*\}}|["'`]{val})"#), "i").test(src)
        || Re::new(&format!(r#"dataset\.\w+\s*=\s*{id}\b|setAttribute\(\s*['"]data-[\w-]+['"]\s*,\s*{id}\b"#), "").test(src)
}

re!(PY_DOC, r#"("""|''')[\s\S]*?\1"#);
/// 1-based lines inside docstrings or block comments.
fn doc_lines(src: &str, lang: &str) -> HashSet<u32> {
    let mut set = HashSet::new();
    if !["python", "typescript", "javascript", "java", "kotlin", "go", "csharp", "php", "rust", "swift"].contains(&lang) {
        return set;
    }
    let at = LineIndex::new(src);
    let spans: Vec<(usize, usize)> = if lang == "python" {
        PY_DOC.all(src).iter().map(|m| (m.idx(), m.end())).collect()
    } else {
        crate::util::block_comments(src)
    };
    for (s, e) in spans {
        for l in at.at(s)..=at.at(e) {
            set.insert(l);
        }
    }
    set
}

re!(ENCRYPTED_KEY_AT, r"^[^\n]*\n(?:[^\n]*\n)?\s*Proc-Type:\s*4,\s*ENCRYPTED");
fn encrypted_key_at(src: &str, idx: usize) -> bool {
    ENCRYPTED_KEY_AT.test(re::sl(src, idx, idx + 300))
}
re!(PLAIN_KEY, r"-----BEGIN ([A-Z ]*)PRIVATE KEY(?: BLOCK)?-----");
re!(ENCRYPTED_WORD, r"ENCRYPTED");
/// A key file's head holds a private key that isn't passphrase-protected.
pub fn plain_key_in(head: &str) -> bool {
    PLAIN_KEY.all(head).iter().any(|m| !ENCRYPTED_WORD.test(m.at(1)) && !encrypted_key_at(head, m.idx()))
}

re!(OP, r"^\s*(:=|=>|=|:)");
re!(QMARK_END, r"\?\s*$");
re!(PASSWORD_WORD, r"^password$", "i");
re!(IDENT, r"^[A-Za-z_]\w*$");
re!(COLON_QUOTE, r#"^\s*:["']"#);
fn not_an_assignment(m: &re::M, text: &str, sqlish: bool) -> bool {
    let whole = m.whole();
    let q = m.at(1);
    let name = m.at(2);
    let value = m.at(4);
    let op = OP.exec(re::sl(whole, q.len() * 2 + name.len(), whole.len())).map(|x| x.at(1).to_string());
    if op.as_deref() != Some(":") {
        return false;
    }
    if !q.is_empty() && QMARK_END.test(&text[..m.idx()]) {
        return true;
    }
    sqlish && q.is_empty() && PASSWORD_WORD.test(name) && IDENT.test(value) && COLON_QUOTE.test(re::sl(whole, name.len(), whole.len()))
}

re!(LIVE_KEY_JUNK, r"EXAMPLE|xxxx|XXXX|0{10,}");
re!(THROWAWAY_DB_FILE, r"(^|\/)\.github\/|(^|\/)(docker-)?compose[\w.-]*\.ya?ml$", "i");
re!(QUOTED, r#"(["']?)([A-Za-z_][\w.-]*)\1\s*(?::=|=>|=|:)\s*(?:[rbuRBU]{1,2})?(["'`])([^"'`\n]{6,200})\3"#);
re!(UNQUOTED, r#"^\s*(?:export\s+)?([A-Za-z_][\w.-]*)\s*[:=]\s*([^\s#'"]{6,200})\s*(?:#.*)?$"#);
re!(SQLISH_FILE, r"\.(sh|bash|sql|psql)$", "i");
re!(COMMENT_LINE, r"^\s*(#|\/\/|\*|\/\*|<!--)");
re!(SQL_COMMENT_LINE, r"^\s*--\s");
re!(THROWAWAY_DB_NAME, r"^(postgres|mysql|mariadb|mongo(_initdb_root)?|redis|pg|rabbitmq_default|db|database)_(root_)?(password|pass|pwd)$");
re!(PH_START, r"^[:$%{<]");
re!(WEAK_DB_PW, r"^(password|pass|postgres|root|secret|admin|user)$", "i");
re!(SPLIT_HOST, r"[:\\]");

pub fn find_secrets(src: &str, f: &FileRef, out: &mut Vec<Finding>) {
    let at = LineIndex::new(src);
    let is_test = TEST_FILE.test(f.path) || EXAMPLE_FILE.test(f.path);
    let mut seen = HashSet::new();
    let mut add = |out: &mut Vec<Finding>, line: u32, rec: Value| {
        if !seen.insert(line) {
            return;
        }
        let mut m = crate::util::obj(vec![("k", json!("secret")), ("line", json!(line))]);
        if let Value::Object(r) = rec {
            for (k, v) in r {
                m.insert(k, v);
            }
        }
        out.push(m);
    };

    for fm in FORMATS.iter() {
        if fm.skip_if.as_ref().is_some_and(|s| s.test(src)) {
            continue;
        }
        for m in fm.re.all(src) {
            let v = m.whole();
            if is_test && (!fm.live || fm.whole) {
                continue;
            }
            if !fm.whole && (LIVE_KEY_JUNK.test(v) || entropy(v) < 3.0 || has_sequence(v, 6)) {
                continue;
            }
            if fm.whole && encrypted_key_at(src, m.idx()) {
                continue;
            }
            let hint = if fm.whole { "private key block".to_string() } else { mask(v, false) };
            add(out, at.at(m.idx()), json!({ "what": fm.what, "svc": fm.svc, "sev": fm.sev, "hint": hint }));
        }
    }
    if !is_test {
        for m in JWT.all(src) {
            let part = m.whole().split('.').nth(1).unwrap_or("");
            let bytes = crate::util::base64_decode(part);
            let Ok(payload) = serde_json::from_slice::<Value>(&bytes) else { continue };
            if payload.get("role").and_then(|r| r.as_str()) != Some("service_role") {
                continue;
            }
            add(
                out,
                at.at(m.idx()),
                json!({ "what": "a Supabase service-role key (full access to your database, skipping all security rules)", "svc": "Supabase", "sev": "high", "hint": mask(m.whole(), false) }),
            );
        }
        for m in ADO_CONN.all(src) {
            let host_raw = ADO_HOST.exec(m.whole()).map(|h| h.at(1).to_string()).unwrap_or_default();
            let host = SPLIT_HOST.split(&host_raw)[0].to_string();
            let pw = m.at(1).trim();
            if LOCAL_HOST.test(&host) || ADO_LOCAL_HOST.test(&host) || PLACEHOLDER.test(pw) || PH_START.test(pw) || !value_looks_real(pw, "password") {
                continue;
            }
            add(out, at.at(m.idx()), json!({ "what": "a database password inside a connection string", "svc": "your database", "sev": "high", "hint": mask(pw, true) }));
        }
        for m in DB_URL.all(src) {
            let (pw, host) = (m.at(2), m.at(3));
            if LOCAL_HOST.test(host) || PLACEHOLDER.test(pw) || PH_START.test(pw) || chars(pw) < 4 || WEAK_DB_PW.test(pw) {
                continue;
            }
            add(out, at.at(m.idx()), json!({ "what": "a database password inside a connection address", "svc": "your database", "sev": "high", "hint": mask(pw, true) }));
        }
    }
    if is_test || f.category == "docs" {
        return;
    }
    let in_doc = doc_lines(src, f.lang);
    let throwaway_db = THROWAWAY_DB_FILE.test(f.path);
    let sqlish = f.lang == "shell" || f.lang == "sql" || SQLISH_FILE.test(f.path);
    for (i, text) in src.split('\n').enumerate() {
        if text.encode_utf16().count() > 400
            || ENV_LOOKUP.test(text)
            || PUBLIC_TOKEN_LINE.test(text)
            || in_doc.contains(&(i as u32 + 1))
            || COMMENT_LINE.test(text)
            || (sqlish && SQL_COMMENT_LINE.test(text))
        {
            continue;
        }
        let mut pairs: Vec<(String, String)> = QUOTED
            .all(text)
            .iter()
            .filter(|m| !not_an_assignment(m, text, sqlish))
            .map(|m| (m.at(2).to_string(), m.at(4).to_string()))
            .collect();
        if pairs.is_empty() && f.category == "config" && CONFIG_LANGS.contains(&f.lang) {
            if let Some(u) = UNQUOTED.exec(text) {
                pairs.push((u.at(1).to_string(), u.at(2).to_string()));
            }
        }
        for (name, value) in pairs {
            let last = name.rsplit('.').next().unwrap_or(&name).to_string();
            let n = snake(&last);
            if !SECRET_NAME.test(&n) || PUBLIC_NAME.test(&n) || public_by_design(&value, &n) || !value_looks_real(&value, &n) {
                continue;
            }
            if tracker_token(&last, &value, src, f.path) {
                continue;
            }
            if throwaway_db && THROWAWAY_DB_NAME.test(&n) {
                continue;
            }
            add(
                out,
                i as u32 + 1,
                json!({ "what": kind_from_name(&name), "name": last, "sev": "high", "hint": mask(&value, PASSWORD_NAME.test(&n)), "generic": true }),
            );
        }
    }
}

// ---------------------------------------------------------------- maskSecrets

pub const HIDDEN: &str = "«hidden»";
re!(QUOTED_ASSIGN, r#"(["']?)(?<![\w.-])([A-Za-z_][\w.-]{0,100})\1(\s*(?::=|=>|=|:)\s*(?:[rbuRBU]{1,2})?)(["'`])([^"'`\n]{0,2000})\4"#);
re!(RANDOM_LOOKING, r#"(["'`])([A-Za-z0-9+/=_\-]{32,1000})\1"#);
re!(BARE_RANDOM, r"(?<![A-Za-z0-9+/=_\-])[A-Za-z0-9+/_\-]{32,1000}={0,2}(?![A-Za-z0-9+/=_\-])");
re!(PRIVATE_BLOCK, r"-----BEGIN [A-Z ]*PRIVATE KEY(?: BLOCK)?-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY(?: BLOCK)?-----|$)");
re!(DIGITS, r"\d+");
re!(UPPER, r"[A-Z]");
re!(LOWER, r"[a-z]");
re!(WORDISH, r"[A-Z][a-z]{3,}");
re!(QUOTED_ANY, r#"(["'`])[^"'`\n]*\1"#);
re!(SETTING_LINE, r#"^(\s*(?:export\s+)?[A-Za-z_][\w.-]*\s*[:=]\s*)([^\s#'"`].*)$"#);

fn looks_generated(v: &str) -> bool {
    DIGITS.count(v) >= 3 && DIGIT.count(v) >= 4 && UPPER.count(v) >= 4 && LOWER.count(v) >= 4 && WORDISH.count(v) < 3 && entropy(v) >= 4.0
}

/// Text that is safe to show or store: every value that is or might be a secret becomes «hidden». `file` says
/// the text is a file's source; without it the text is prose (NAME=value lines count as settings, and long
/// generated-looking strings are hidden even unquoted).
pub fn mask_secrets(src: &str, file: Option<&FileRef>) -> String {
    let prose = file.is_none();
    let where_ = file.cloned().unwrap_or(FileRef { path: "", lang: "env", category: "config" });
    let mut out = PRIVATE_BLOCK.replace_str(src, &format!("{HIDDEN} (a private key)"));
    for fm in FORMATS.iter() {
        out = fm.re.replace_str(&out, HIDDEN);
    }
    out = JWT.replace_str(&out, HIDDEN);
    out = DB_URL.replace(&out, |m| m.whole().replacen(&format!(":{}@", m.at(2)), &format!(":{HIDDEN}@"), 1));
    out = QUOTED_ASSIGN.replace(&out, |m| {
        let (q, name, op, q2, value) = (m.at(1), m.at(2), m.at(3), m.at(4), m.at(5));
        if !value.is_empty() && SECRET_NAME.test(&snake(name.rsplit('.').next().unwrap_or(name))) {
            format!("{q}{name}{q}{op}{q2}{HIDDEN}{q2}")
        } else {
            m.whole().to_string()
        }
    });
    out = RANDOM_LOOKING.replace(&out, |m| {
        let v = m.at(2);
        if DIGIT.test(v) && LETTER.test(v) && entropy(v) >= 4.0 {
            format!("{0}{HIDDEN}{0}", m.at(1))
        } else {
            m.whole().to_string()
        }
    });
    if prose {
        out = BARE_RANDOM.replace(&out, |m| if looks_generated(m.whole()) { HIDDEN.to_string() } else { m.whole().to_string() });
    }
    let mut flagged = Vec::new();
    find_secrets(&out, &where_, &mut flagged);
    if flagged.is_empty() {
        return out;
    }
    let mut lines: Vec<String> = out.split('\n').map(String::from).collect();
    for x in flagged {
        let Some(line) = x.get("line").and_then(|v| v.as_u64()) else { continue };
        let i = line as usize - 1;
        let Some(l) = lines.get(i) else { continue };
        if l.contains(HIDDEN) {
            continue;
        }
        let a = QUOTED_ANY.replace(l, |m| format!("{0}{HIDDEN}{0}", m.at(1)));
        let b = SETTING_LINE.replace_first(&a, |m| format!("{}{HIDDEN}", m.at(1)));
        lines[i] = b;
    }
    lines.join("\n")
}
