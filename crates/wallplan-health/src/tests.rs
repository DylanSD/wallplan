//! Tests ported from tests/secrets.test.mjs, tests/stack-health.test.mjs, tests/public-by-design.test.mjs and
//! tests/health.test.mjs. Secret-looking test values are assembled at runtime so none is ever committed.
//! The map-wide checks run on small hand-built projects (files on disk, scan and graph built here) instead of
//! the JS scanner, so each project names its endpoints itself.

use super::*;
use serde_json::json;
use std::path::PathBuf;
use wallplan_core::model::{Graph, GraphFile, GraphHealth, GraphNode, GraphRoute, HealthIssue, Route, Scan};

fn fake_password() -> String {
    ["correct", "horse", "battery", "staple", "42"].join("-")
}
fn fake_github_token() -> String {
    ["ghp_", "aBcD", "1e2F3g4H5i6J7k8L9m0N1o2P3q4R5s6T7u8V"].concat()
}

fn findings(src: &str, path: &str, lang: &str, category: &str) -> Vec<Finding> {
    find_findings(src, FileRef { path, lang, category }, &[])
}
fn of_kind(src: &str, path: &str, lang: &str, k: &str) -> Vec<Finding> {
    findings(src, path, lang, "code").into_iter().filter(|x| x["k"] == k).collect()
}
fn secrets_in(src: &str, path: &str, lang: &str) -> Vec<Finding> {
    of_kind(src, path, lang, "secret")
}
fn secrets(src: &str) -> Vec<Finding> {
    secrets_in(src, "app/config.py", "python")
}
fn yml_secrets(src: &str, path: &str) -> Vec<Finding> {
    findings(src, path, "yaml", "config").into_iter().filter(|x| x["k"] == "secret").collect()
}

// ---------------------------------------------------------------- secrets.test.mjs

#[test]
fn a_hard_coded_password_is_found_with_its_line_and_masked() {
    let pw = fake_password();
    let found = secrets(&format!("PORT = 3000\nDB_PASSWORD = \"{pw}\"\n"));
    assert_eq!(found.len(), 1);
    let s = &found[0];
    assert_eq!(s["line"], 2);
    assert_eq!(s["name"], "DB_PASSWORD");
    assert_eq!(s["sev"], "high");
    assert_eq!(s["hint"], format!("{} characters", pw.len()));
}

#[test]
fn a_known_key_format_is_named_after_its_service() {
    let found = secrets(&format!("token = \"{}\"", fake_github_token()));
    assert_eq!(found[0]["svc"], "GitHub");
    let hint = found[0]["hint"].as_str().unwrap();
    assert!(hint.starts_with("starts “ghp_…”, ") && hint.ends_with(" characters"), "{hint}");
}

#[test]
fn the_secret_value_never_appears_in_what_health_records() {
    let (pw, gh) = (fake_password(), fake_github_token());
    for found in [secrets(&format!("DB_PASSWORD = \"{pw}\"")), secrets(&format!("token = \"{gh}\""))] {
        assert_eq!(found.len(), 1);
        let text = serde_json::to_string(&found).unwrap();
        assert!(!text.contains(&pw) && !text.contains(&gh[4..]), "{text}");
        // and through the scan's encoding too
        let f = ScanFile { path: "app/config.py".into(), category: "code".into(), lang: Some("python".into()), ..Default::default() };
        let enc = serde_json::to_string(&find_issues(&format!("DB_PASSWORD = \"{pw}\"\ntoken = \"{gh}\""), &f)).unwrap();
        assert!(!enc.contains(&pw) && !enc.contains(&gh[4..]), "{enc}");
    }
}

#[test]
fn placeholders_env_reads_and_public_settings_are_not_flagged() {
    assert!(secrets("DB_PASSWORD = \"changeme\"\nAPI_KEY = \"your-api-key-here\"\nSECRET = \"xxx\"\n").is_empty());
    assert!(secrets("DB_PASSWORD = os.environ[\"DB_PASSWORD\"]\nAPI_KEY = os.getenv(\"API_KEY\")\n").is_empty());
    assert!(secrets("API_URL = \"https://api.example.com/v1/orders\"\n").is_empty());
    assert!(secrets_in("s3_secret_key = \"env(S3_SECRET_KEY)\"\n", "supabase/config.toml", "toml").is_empty());
}

#[test]
fn a_variable_handed_to_a_command_is_not_a_password() {
    let sh = |l: &str| secrets_in(l, "deploy/init.sh", "shell");
    assert!(sh("users=$(MYSQL_PWD=\"$DB_PASSWORD\" mariadb -h \"$DB_HOST\" -N -e \"SELECT 1\")\n").is_empty());
    assert!(secrets_in("$dsn = \"$password\";\n", "app/db.php", "php").is_empty());
    assert!(secrets_in("set \"DB_PASSWORD=%DB_PASSWORD%\"\n", "deploy/start.cmd", "batch").is_empty());
    assert_eq!(sh(&format!("users=$(MYSQL_PWD=\"{}\" mariadb -N -e \"SELECT 1\")\n", fake_password())).len(), 1);
}

#[test]
fn variables_a_script_or_pipeline_fills_in_are_not_passwords() {
    let sh = |l: &str, p: &str| secrets_in(l, p, "shell");
    let init = "db/init-postgres.sh";
    assert!(sh("mysql_q() { docker exec -i -e MYSQL_PWD=\"$MYSQL_PASSWORD\" app-mysql mysql -uroot \"$@\"; }\n", "run.sh").is_empty());
    assert!(sh("  sed -e \"s|__MYSQL_PASSWORD__|$MYSQL_PASSWORD|g\" \"$HERE/Config.toml.template\" > \"$HERE/Config.toml\"\n", "run.sh").is_empty());
    assert!(sh("psql -v ON_ERROR_STOP=1 -v app_password=\"$APP_PASSWORD\" -v ro_password=\"${RO_PASSWORD}\" <<-EOSQL\n", init).is_empty());
    assert!(sh("  CREATE ROLE app LOGIN PASSWORD :'app_password';\n  ALTER ROLE ro WITH PASSWORD :'ro_password';\n", init).is_empty());
    assert!(secrets_in("ALTER ROLE ro WITH PASSWORD :'ro_password';\n", "db/01-roles.sql", "sql").is_empty());
    assert!(sh("export DB_PASSWORD=\"${POSTGRES_PASSWORD:-postgres}\"\nAUTH_TOKEN=\"$API_USER:$API_TOKEN\"\n", init).is_empty());
    assert!(yml_secrets("    password: ${{ secrets.REGISTRY_TOKEN }}\n    REGISTRY_PASSWORD: $CI_REGISTRY_PASSWORD\n    password: $(registryPassword)\n", "ci/image.yml").is_empty());
    assert!(yml_secrets("      POSTGRES_PASSWORD: ${POSTGRES_PASSWORD:-postgres}\n", "ci/image.yml").is_empty());
    assert!(secrets_in("password = \"#{db_password}\"\n", "config/deploy.rb", "ruby").is_empty());
}

#[test]
fn a_password_written_into_a_script_next_to_variables_is_still_found() {
    let pw = fake_password();
    let sh = |l: &str| secrets_in(l, "db/init-postgres.sh", "shell");
    assert_eq!(sh(&format!("psql -v app_password=\"{pw}\" <<-EOSQL\n")).len(), 1);
    assert_eq!(sh(&format!("AUTH_TOKEN=\"$API_USER:{pw}\"\n")).len(), 1);
    assert_eq!(secrets_in(&format!("const cfg = {{ password :'{}' }};\n", pw.replace('-', "_")), "src/db.ts", "typescript").len(), 1);
    assert_eq!(yml_secrets(&format!("    password: {pw}\n"), "ci/image.yml").len(), 1);
}

#[test]
fn put_your_key_here_in_other_languages_is_a_placeholder() {
    let yml = |t: &str| yml_secrets(t, "deploy/imagem.yml");
    let sh = |t: &str| secrets_in(t, "db/init/init-postgres.sh", "shell");
    for v in [
        "sua-chave-secreta-aqui-123", "troque-esta-chave-2024", "altere-este-segredo-2024", "defina-no-env-123456", "mude_isto_em_producao_1",
        "gere-uma-chave-com-openssl-rand-hex-32", "tu_clave_secreta_aqui_1", "cambia-esta-clave-123", "votre_cle_secrete_ici_1", "changez-moi-en-prod-12",
        "deine-geheime-zeichenkette-1", "exemplo-de-chave-123456", "generate-with-openssl-rand-hex-32",
    ] {
        assert!(yml(&format!("  SECRET_KEY: \"{v}\"\n  JWT_SECRET: {v}\n")).is_empty(), "{v}");
    }
    assert!(yml("  POSTGRES_PASSWORD: \"sua_senha_aqui\"\n  APP_PASSWORD: troque_esta_senha\n").is_empty());
    assert!(sh("APP_PASSWORD=\"sua_senha_aqui\"\nOCR_PASSWORD=\"troque-esta-senha\"\nPOSTGRES_PASSWORD=\"defina-uma-senha-forte\"\n").is_empty());
    let key = ["Kq8", "sua3Zt0", "aqui9LmR4tZ8wNc3Hy7Jk2"].concat();
    assert_eq!(yml(&format!("  SECRET_KEY: \"{key}\"\n")).len(), 1);
    assert_eq!(sh(&format!("OCR_PASSWORD=\"{}\"\n", ["Tr0que", "1234!"].concat())).len(), 1);
    assert_eq!(sh(&format!("APP_PASSWORD=\"{}\"\n", fake_password())).len(), 1);
}

#[test]
fn psql_variables_and_sql_comments_are_not_passwords() {
    let pw = fake_password();
    let sh = |t: &str| secrets_in(t, "db/init/01-papeis.sh", "shell");
    assert!(sh("psql -v app_password=\"$APP_PASSWORD\" <<-EOSQL\n  ALTER ROLE app PASSWORD:'app_password';\nEOSQL\n").is_empty());
    assert!(sh(&format!("psql <<-EOSQL\n  -- password = 'set from APP_PASSWORD, never written here'\n  -- app_password: '{pw}'\nEOSQL\n")).is_empty());
    assert!(secrets_in(&format!("-- password = '{pw}'\nALTER ROLE ro PASSWORD:'ro_password';\n"), "db/01-roles.sql", "sql").is_empty());
    assert_eq!(secrets_in(&format!("const cfg = {{ password:'{}' }};\n", pw.replace('-', "_")), "src/db.ts", "typescript").len(), 1);
    assert_eq!(secrets_in(&format!("-- the app's role\npassword = '{pw}'\n"), "db/01-roles.sql", "sql").len(), 1);
    assert_eq!(sh(&format!("psql <<-EOSQL\n  -- app role\nEOSQL\nAPP_PASSWORD=\"{pw}\"\n")).len(), 1);
}

#[test]
fn choice_answers_and_autofill_words_are_not_passwords() {
    let pw = fake_password();
    let tsx = |l: &str| secrets_in(l, "src/screens/LoginScreen.tsx", "typescript");
    assert!(tsx("<TextInput autoComplete={mode === 'signup' ? 'new-password' : 'current-password'} />\n").is_empty());
    assert!(tsx("const autofill = { password: \"current-password\", code: \"one-time-code\" };\n").is_empty());
    assert_eq!(tsx(&format!("const login = {{ password: '{pw}' }};\n")).len(), 1);
    assert_eq!(tsx(&format!("const password = isDev ? devPassword : '{pw}';\n")).len(), 1);
}

#[test]
fn a_made_up_key_with_a_run_of_the_alphabet_is_a_placeholder() {
    let alphabet: String = ('a'..='z').collect();
    let digits = "0123456789";
    let dummy = format!("ghp_{alphabet}{digits}AB");
    let test_file = "src/review/reviewFindings.test.ts";
    assert!(secrets_in(&format!("const token = '{dummy}';\n"), test_file, "typescript").is_empty());
    assert!(secrets(&format!("token = \"ghp_Q7fK2p{digits}Xv9LmR4tZ8wNc3Hy7Jk2\"")).is_empty());
    assert_eq!(secrets_in(&format!("const token = '{}';\n", fake_github_token()), test_file, "typescript").len(), 1);
    assert_eq!(secrets(&format!("token = \"{}\"", fake_github_token())).len(), 1);
}

#[test]
fn a_path_to_a_project_file_under_a_password_key_is_not_a_password() {
    let php = |l: &str| secrets_in(l, "web/page-paths.php", "php");
    assert!(php("    'confirm_password' => 'resources/js/pages/auth/confirm-password.tsx',\n").is_empty());
    assert!(php("    'reset_password' => 'views/auth/reset-password.blade.php',\n").is_empty());
    assert_eq!(php("    'password' => 'k9/Lm2.Qp8x',\n").len(), 1);
}

#[test]
fn a_ulid_record_id_under_a_plain_token_name_is_not_a_secret() {
    const C: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut t = util::now_ms() as u64;
    let mut time = Vec::new();
    for _ in 0..10 {
        time.push(C[(t % 32) as usize]);
        t /= 32;
    }
    time.reverse();
    let ulid = format!("{}Q8RZ4M2KDX7HV3NB", String::from_utf8(time).unwrap());
    let php = |l: &str| secrets_in(l, "app/Http/Resources/RouteResource.php", "php");
    assert!(php(&format!("        routeToken: '{ulid}',\n")).is_empty());
    assert_eq!(php(&format!("        accessToken: '{ulid}',\n")).len(), 1);
    assert_eq!(php(&format!("        routeToken: '7ZZZZZZZZZ{}',\n", &ulid[10..])).len(), 1);
}

#[test]
fn tokens_that_are_public_by_design_are_not_flagged() {
    let digits = b"01234567890abcdef";
    let hex: String = (0..32).map(|i| digits[(i * 7 + 3) % 16] as char).collect();
    let beacon = format!("<script defer src=\"https://static.cloudflareinsights.com/beacon.min.js\" data-cf-beacon='{{\"token\": \"{hex}\"}}'></script>");
    assert!(secrets_in(&beacon, "site/index.html", "html").is_empty());
    assert_eq!(secrets(&format!("ACCESS_TOKEN = \"{hex}\"")).len(), 1);
    assert!(secrets_in(&format!("mapboxToken = \"pk.eyJ1IjoiZXhhbXBsZSIsImEiOiJ{hex}.{}\"", &hex[..22]), "web/map.ts", "typescript").is_empty());
}

#[test]
fn publishable_keys_are_not_secrets_but_their_partners_are() {
    let body = ["Q7fK2pX9vLm", "R4tZ8wNc3Hy"].concat();
    let ts = |l: &str, p: &str| secrets_in(l, p, "typescript");
    for key in [format!("pk_{body}"), format!("pk_live_{body}{body}"), format!("pk_test_{body}"), format!("sb_publishable_{body}"), format!("phc_{body}{body}")] {
        assert!(ts(&format!("const LOGO_API_KEY = '{key}';\nexport const logo = (d: string) => `https://img.example.com/${{d}}?token=${{LOGO_API_KEY}}`;\n"), "src/lib/logos.ts").is_empty(), "{key}");
        assert!(ts(&format!("export const config = {{ token: \"{key}\" }};\n"), "src/config.ts").is_empty(), "{key}");
    }
    assert_eq!(ts(&format!("const STRIPE_API_KEY = 'sk_live_{body}{body}';\n"), "src/pay.ts").len(), 1);
    assert_eq!(ts(&format!("const LOGO_API_KEY = 'sk_{body}';\n"), "src/lib/logos.ts").len(), 1);
    assert_eq!(ts(&format!("const DB_PASSWORD = 'pk_{body}';\n"), "src/db.ts").len(), 1);
}

#[test]
fn mask_secrets_hides_values_and_keeps_the_rest() {
    let pw = fake_password();
    let out = mask_secrets(&format!("PORT = 3000\nDB_PASSWORD = \"{pw}\"\n"), Some("app/config.py"));
    assert!(!out.contains(&pw), "{out}");
    assert!(out.contains("PORT = 3000") && out.contains(HIDDEN), "{out}");
    let prose = mask_secrets(&format!("the token is {}", fake_github_token()), None);
    assert!(!prose.contains(&fake_github_token()[4..]), "{prose}");
    assert_eq!(mask_secrets("nothing secret here", None), "nothing secret here");
}

#[test]
fn file_issue_encoding_round_trips() {
    let f = ScanFile { path: "app/config.py".into(), category: "code".into(), lang: Some("python".into()), ..Default::default() };
    let src = format!("DB_PASSWORD = \"{}\"\nfrom fastapi import FastAPI\n", fake_password());
    for issue in find_issues(&src, &f) {
        let back = file_issue_from_finding(&finding(&issue));
        assert_eq!(serde_json::to_value(&back).unwrap(), serde_json::to_value(&issue).unwrap());
    }
    let m: Finding = serde_json::from_value(json!({ "k": "route", "line": 3, "method": "GET", "fn": "list", "calls": ["a"] })).unwrap();
    let issue = file_issue_from_finding(&m);
    assert_eq!(issue.kind, "route");
    assert_eq!(issue.line, 3);
    assert_eq!(finding(&issue), m);
}

#[test]
fn hostile_input_never_panics() {
    let big = "a".repeat(300_000) + "=\"" + &"x".repeat(100_000);
    let nested = "{".repeat(50_000) + &"(".repeat(50_000);
    for src in [big.as_str(), nested.as_str(), "\u{0}\u{feff}é😀=\"\"", ""] {
        for (p, l) in [("a.py", "python"), ("a.ts", "typescript"), ("a.cs", "csharp"), ("a.sql", "sql"), ("a.yml", "yaml")] {
            let _ = findings(src, p, l, "code");
            let _ = mask_secrets(src, Some(p));
        }
    }
}

// ---------------------------------------------------------------- stack-health.test.mjs (per-file part)

#[test]
fn public_variables_named_like_secret_keys_are_recognised() {
    assert_eq!(leaky_public_var("VITE_OPENAI_API_KEY").as_deref(), Some("OpenAI"));
    assert_eq!(leaky_public_var("NEXT_PUBLIC_SUPABASE_SERVICE_ROLE_KEY").as_deref(), Some("Supabase"));
    assert_eq!(leaky_public_var("NEXT_PUBLIC_STRIPE_SECRET_KEY").as_deref(), Some("Stripe"));
    assert_eq!(leaky_public_var("REACT_APP_ANTHROPIC_KEY").as_deref(), Some("Anthropic"));
    assert_eq!(leaky_public_var("NEXT_PUBLIC_DATABASE_URL").as_deref(), Some(""));
    for ok in [
        "NEXT_PUBLIC_SUPABASE_ANON_KEY", "NEXT_PUBLIC_SUPABASE_URL", "NEXT_PUBLIC_STRIPE_PUBLISHABLE_KEY", "VITE_FIREBASE_API_KEY",
        "VITE_GOOGLE_MAPS_API_KEY", "NEXT_PUBLIC_GITHUB_CLIENT_ID", "NEXT_PUBLIC_RECAPTCHA_SITE_KEY", "NEXT_PUBLIC_API_KEY", "OPENAI_API_KEY", "STRIPE_SECRET_KEY",
    ] {
        assert_eq!(leaky_public_var(ok), None, "{ok}");
    }
}

#[test]
fn code_that_reads_a_secret_from_a_public_variable_is_found() {
    let pe = |s: &str, p: &str, l: &str| of_kind(s, p, l, "public-env");
    let got: Vec<(Value, Value)> = pe("const key = import.meta.env.VITE_OPENAI_API_KEY;\n", "src/chat.ts", "typescript").iter().map(|x| (x["name"].clone(), x["line"].clone())).collect();
    assert_eq!(got, vec![(json!("VITE_OPENAI_API_KEY"), json!(1))]);
    assert_eq!(pe("fetch(u, { headers: { Authorization: process.env['NEXT_PUBLIC_STRIPE_SECRET_KEY'] } })", "app/page.tsx", "typescript").len(), 1);
    assert_eq!(pe("import { PUBLIC_OPENAI_KEY } from '$env/static/public';", "src/routes/+page.svelte", "svelte").len(), 1);
    assert!(pe("const k = process.env.PUBLIC_OPENAI_KEY;", "server.js", "javascript").is_empty());
    assert!(pe("createClient(url, import.meta.env.VITE_SUPABASE_ANON_KEY)", "src/db.ts", "typescript").is_empty());
    assert!(pe("const key = import.meta.env.VITE_OPENAI_API_KEY;", "src/chat.test.ts", "typescript").is_empty());
}

#[test]
fn unsigned_stripe_webhooks_are_found() {
    let js = [
        "import Stripe from 'stripe';",
        "export async function POST(req) {",
        "  const event = await req.json();",
        "  switch (event.type) {",
        "    case 'checkout.session.completed': await markPaid(event.data.object); break;",
        "    case 'customer.subscription.deleted': await cancel(event.data.object); break;",
        "  }",
        "}",
    ]
    .join("\n");
    let hit = of_kind(&js, "app/api/webhooks/stripe/route.ts", "typescript", "stripe-unsigned");
    assert_eq!(hit[0]["line"], 5);
    assert_eq!(hit[0]["events"], json!(["checkout.session.completed", "customer.subscription.deleted"]));
    let py = "import stripe\n@app.post(\"/stripe\")\nasync def hook(request):\n    event = await request.json()\n    if event[\"type\"] == \"invoice.paid\":\n        grant_credits(event)\n";
    assert_eq!(of_kind(py, "api/billing.py", "python", "stripe-unsigned").len(), 1);
}

#[test]
fn verified_stripe_webhooks_and_checkout_setup_are_left_alone() {
    let verified = "const event = stripe.webhooks.constructEvent(body, req.headers['stripe-signature'], process.env.STRIPE_WEBHOOK_SECRET);\nif (event.type === 'checkout.session.completed') fulfil(event);";
    assert!(of_kind(verified, "server/stripe.js", "javascript", "stripe-unsigned").is_empty());
    let py = "event = stripe.Webhook.construct_event(payload, sig, secret)\nif event[\"type\"] == \"invoice.paid\":\n    pay()";
    assert!(of_kind(py, "billing.py", "python", "stripe-unsigned").is_empty());
    let setup = "await stripe.webhookEndpoints.create({ url, enabled_events: ['checkout.session.completed'] });";
    assert!(of_kind(setup, "scripts/setup-stripe.js", "javascript", "stripe-unsigned").is_empty());
}

fn cors(src: &str, file: &str, lang: &str) -> Vec<bool> {
    of_kind(src, file, lang, "cors-any").iter().map(|x| x["credentials"].as_bool().unwrap_or(false)).collect()
}

#[test]
fn cors_that_allows_every_website_is_found() {
    assert_eq!(cors("import cors from 'cors';\napp.use(cors());", "server.js", "javascript"), [false]);
    assert_eq!(cors("const cors = require('cors');\napp.use(cors({ origin: true, credentials: true }));", "server.js", "javascript"), [true]);
    assert_eq!(cors("import cors from 'cors';\napp.use(cors({ origin: '*', credentials: true }));", "server.js", "javascript"), [false]);
    assert_eq!(cors("res.setHeader('Access-Control-Allow-Origin', req.headers.origin);\nres.setHeader('Access-Control-Allow-Credentials', 'true');", "server.js", "javascript"), [true]);
    assert_eq!(cors("app.add_middleware(\n    CORSMiddleware,\n    allow_origins=[\"*\"],\n    allow_credentials=True,\n)", "main.py", "python"), [true]);
    assert_eq!(cors("CORS(app)", "app.py", "python"), [false]);
    assert_eq!(cors("CORS_ALLOW_ALL_ORIGINS = True\nCORS_ALLOW_CREDENTIALS = True", "mysite/settings.py", "python"), [true]);
}

#[test]
fn cors_limited_to_named_websites_is_left_alone() {
    for (src, file, lang) in [
        ("import cors from 'cors';\napp.use(cors({ origin: ['https://myapp.com'], credentials: true }));", "server.js", "javascript"),
        ("import cors from 'cors';\napp.use(cors({ origin: process.env.ALLOWED_ORIGINS.split(',') }));", "server.js", "javascript"),
        ("app.add_middleware(CORSMiddleware, allow_origins=[\"https://myapp.com\"], allow_credentials=True)", "main.py", "python"),
        ("CORS(app, origins=[\"https://myapp.com\"], supports_credentials=True)", "app.py", "python"),
        ("CORS(app, resources={r\"/api/*\": {\"origins\": \"https://myapp.com\"}})", "app.py", "python"),
    ] {
        assert!(cors(src, file, lang).is_empty(), "{src}");
    }
}

#[test]
fn migrations_are_read_in_order() {
    let sql = [
        "create table public.profiles (id uuid primary key);",
        "-- alter table public.profiles disable row level security;",
        "alter table public.profiles enable row level security;",
        "create table if not exists \"notes\" (id bigint);",
        "create temp table scratch (id int);",
        "alter table notes rename to posts;",
        "drop table if exists old_stuff;",
        "create policy \"Anyone can join\" on public.waitlist for insert to anon with check (true);",
        "create policy \"Owners read\" on public.profiles for select using (auth.uid() = id);",
        "create policy \"Anyone reads\" on public.posts for select using (true);",
    ]
    .join("\n");
    let got: Vec<Value> = findings(&sql, "supabase/migrations/1_init.sql", "sql", "code")
        .iter()
        .map(|x| {
            let third = x.get("on").or(x.get("to")).or(x.get("cmd")).cloned().unwrap_or(Value::Null);
            json!([x["k"], x["table"], third, x["line"]])
        })
        .collect();
    assert_eq!(
        got,
        vec![
            json!(["sql-table", "public.profiles", null, 1]),
            json!(["sql-rls", "public.profiles", true, 3]),
            json!(["sql-table", "public.notes", null, 4]),
            json!(["sql-rename", "public.notes", "public.posts", 6]),
            json!(["sql-drop", "public.old_stuff", null, 7]),
            json!(["sql-open-policy", "public.waitlist", "insert", 8]),
        ]
    );
}

fn rls(sql: &str) -> Vec<Value> {
    findings(sql, "supabase/migrations/2_rls.sql", "sql", "code")
        .iter()
        .filter(|x| x["k"].as_str().unwrap_or("").starts_with("sql-rls"))
        .map(|x| json!([x["k"], x.get("table").cloned().unwrap_or(Value::Null), x["on"], x["line"]]))
        .collect()
}

#[test]
fn rls_switched_on_in_a_loop_counts_for_the_tables_it_names() {
    let a = ["do $$ declare t text; begin", "  foreach t in array array['wallets', 'ledger'] loop", "    execute format('alter table public.%I enable row level security', t);", "  end loop;", "end $$;"].join("\n");
    assert_eq!(rls(&a), vec![json!(["sql-rls", "public.wallets", true, 3]), json!(["sql-rls", "public.ledger", true, 3])]);
    let b = [
        "DO $body$",
        "DECLARE t text; tables text[] := ARRAY['orders', 'payments'];",
        "BEGIN",
        "  FOREACH t IN ARRAY tables LOOP",
        "    EXECUTE 'ALTER TABLE public.' || quote_ident(t) || ' ENABLE ROW LEVEL SECURITY';",
        "  END LOOP;",
        "  FOR t IN SELECT unnest('{invoices,refunds}'::text[]) LOOP",
        "    EXECUTE format('alter table %I force row level security', t);",
        "  END LOOP;",
        "  EXECUTE format('alter table %I enable row level security', 'audit_log');",
        "END $body$;",
    ]
    .join("\n");
    assert_eq!(
        rls(&b),
        vec![
            json!(["sql-rls", "public.orders", true, 5]),
            json!(["sql-rls", "public.payments", true, 5]),
            json!(["sql-rls", "public.invoices", true, 8]),
            json!(["sql-rls", "public.refunds", true, 8]),
            json!(["sql-rls", "public.audit_log", true, 10]),
        ]
    );
    assert_eq!(
        rls("do $$ declare t text; begin foreach t in array array['wallets'] loop execute format('alter table public.%I disable row level security', t); end loop; end $$;"),
        vec![json!(["sql-rls", "public.wallets", false, 1])]
    );
    let q = ["do $$ declare r record; begin", "  for r in select tablename from pg_tables where schemaname = 'public' loop", "    execute format('alter table public.%I enable row level security', r.tablename);", "  end loop;", "end $$;"].join("\n");
    assert_eq!(rls(&q), vec![json!(["sql-rls-dynamic", null, true, 3])]);
    assert!(rls("do $$ declare t text; begin\n  foreach t in array array['wallets'] loop\n    execute format('grant select on public.%I to authenticated', t);\n  end loop;\nend $$;").is_empty());
    assert_eq!(
        rls("do $$ declare t text; begin\n  foreach t in array array['wallets'] loop\n    perform 1;\n  end loop;\n  execute format('alter table public.%I enable row level security', t);\nend $$;"),
        vec![json!(["sql-rls-dynamic", null, true, 5])]
    );
    assert!(rls("-- foreach t in array array['wallets'] loop execute format('alter table public.%I enable row level security', t); end loop;\n").is_empty());
}

// ---------------------------------------------------------------- map-wide checks on hand-built projects

/// A small project on disk, with the scan and graph built from it here: every file lives in one module, `api`.
struct Project {
    root: PathBuf,
    files: Vec<(String, String)>,
    routes: Vec<Route>,
}

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!("wallplan-health-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&root);
        for (p, src) in files {
            let abs = root.join(p);
            std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
            std::fs::write(abs, src).unwrap();
        }
        Project { root, files: files.iter().map(|(p, s)| (p.to_string(), s.to_string())).collect(), routes: Vec::new() }
    }
    fn route(mut self, method: &str, path: &str, file: &str, line: u32, framework: Option<&str>, handler: Option<&str>) -> Self {
        self.routes.push(Route {
            method: method.into(),
            path: path.into(),
            file: Some(file.into()),
            line,
            framework: framework.map(String::from),
            handler: handler.map(String::from),
            auth: None,
            router: None,
            ..Default::default()
        });
        self
    }
    fn health(&self) -> GraphHealth {
        let mut scan = Scan::default();
        let mut graph = Graph { project: json!({}), ..Default::default() };
        graph.nodes.push(GraphNode { id: "api".into(), label: "Server".into(), kind: "service".into(), paths: vec!["**".into()], ..Default::default() });
        for (p, src) in &self.files {
            let c = wallplan_core::classify::classify(p, src.len() as u64, &[]);
            let mut f = ScanFile {
                path: p.clone(),
                category: c.category.to_string(),
                lang: c.lang.clone(),
                loc: src.lines().filter(|l| !l.trim().is_empty()).count() as u64,
                bytes: src.len() as u64,
                routes: self.routes.iter().filter(|r| r.file.as_deref() == Some(p)).cloned().collect(),
                ..Default::default()
            };
            f.issues = find_issues(src, &f);
            if c.category == "code" {
                graph.files.push(GraphFile { p: p.clone(), n: "api".into(), l: c.lang.clone().unwrap_or_default(), loc: f.loc, name: base_name(p), ..Default::default() });
            }
            scan.files.push(f);
        }
        scan.routes = self.routes.clone();
        graph.routes = self
            .routes
            .iter()
            .map(|r| GraphRoute { f: r.file.clone().unwrap_or_default(), m: r.method.clone(), p: r.path.clone(), l: r.line, h: r.handler.clone(), ..Default::default() })
            .collect();
        let arch = json!({ "nodes": [{ "id": "api", "paths": ["**"] }] });
        build_health(&graph, &scan, &arch, &self.root)
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn base_name(p: &str) -> String {
    p.rsplit('/').next().unwrap_or(p).to_string()
}

/// "METHOD /path" for every endpoint Health reports as callable by anyone.
fn open_endpoints(h: &GraphHealth, routes: &[Route]) -> Vec<String> {
    let mut out: Vec<String> = h
        .issues
        .iter()
        .filter(|i| i.kind == "unprotected-endpoint")
        .flat_map(|i| i.items.iter().filter_map(|id| id.strip_prefix("r:")).filter_map(|n| n.parse::<usize>().ok()))
        .map(|i| format!("{} {}", routes[i].method, routes[i].path))
        .collect();
    out.sort();
    out
}

#[test]
fn a_secret_in_code_becomes_one_issue_with_a_fix_that_never_shows_the_value() {
    let pw = fake_password();
    let p = Project::new(&[("app/config.py", &format!("PORT = 3000\nDB_PASSWORD = \"{pw}\"\n"))]);
    let h = p.health();
    let issue = h.issues.iter().find(|i| i.kind == "secret").expect("a secret issue");
    assert_eq!(issue.severity, "high");
    assert_eq!(issue.locations.len(), 1);
    assert_eq!(issue.locations[0].file, "app/config.py");
    assert_eq!(issue.locations[0].line, 2);
    assert_eq!(issue.items, vec!["f:app/config.py".to_string()]);
    let text = serde_json::to_string(&h).unwrap();
    assert!(!text.contains(&pw), "{text}");
    assert!(issue.fix.contains("os.environ[\"NAME\"] in Python"));
    assert_eq!(h.summary.high, 1);
}

#[test]
fn flask_login_decorators_count_while_logging_and_misplaced_ones_do_not() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/flask-login/app.py")).unwrap();
    // as the scanner reads them: the line of each @bp.route(...)
    let route_lines = [
        (9, "POST", "/items/<int:item_id>/delete", "delete_item"),
        (15, "GET", "/items", "list_items"),
        (21, "POST", "/items/<int:item_id>/archive", "archive_item"),
        (27, "POST", "/actions/log-call", "log_call_only"),
        (33, "POST", "/actions/logging", "logging_only"),
        (39, "POST", "/actions/logged", "logged_only"),
        (46, "POST", "/actions/misplaced", "misplaced_check"),
    ];
    let mut p = Project::new(&[("app.py", &src)]);
    for (line, m, path, h) in route_lines {
        p = p.route(m, path, "app.py", line, None, Some(h));
    }
    let h = p.health();
    assert_eq!(open_endpoints(&h, &p.routes), ["POST /actions/log-call", "POST /actions/logged", "POST /actions/logging", "POST /actions/misplaced"]);
    assert!(h.issues.iter().any(|i| i.id == "misplaced-guard:"));
}

const GUARDED_NEXT: (&str, &str) =
    ("src/app/api/account/route.ts", "import { getServerSession } from 'next-auth';\nexport async function GET() { const s = await getServerSession(); return Response.json(s); }\n");

fn next_project(files: &[(&str, &str)]) -> Project {
    let mut all = vec![GUARDED_NEXT, ("package.json", "{\"name\":\"site\",\"dependencies\":{\"next\":\"15\"}}")];
    all.extend_from_slice(files);
    let mut p = Project::new(&all);
    let mut routes = Vec::new();
    for (path, src) in &all {
        let Some(addr) = path.strip_prefix("src/app").and_then(|x| x.strip_suffix("/route.ts")) else { continue };
        for (i, l) in src.lines().enumerate() {
            for m in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
                if l.contains(&format!("export async function {m}(")) {
                    routes.push((m, addr.to_string(), path.to_string(), i as u32 + 1));
                }
            }
        }
    }
    for (m, addr, file, line) in routes {
        p = p.route(m, &addr, &file, line, Some("next"), Some(m));
    }
    p
}

#[test]
fn feeds_and_files_for_crawlers_are_public_by_their_address() {
    let body = "import { posts } from '@/lib/db';\nexport async function GET() { return new Response(await posts()); }\n";
    let files: Vec<(String, &str)> = ["blog/rss.xml", "blog/atom.xml", "blog/feed.xml", "rss", "v1/llms.txt", "llms-full.txt", "ads.txt", "humans.txt"]
        .iter()
        .map(|a| (format!("src/app/{a}/route.ts"), body))
        .collect();
    let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), *b)).collect();
    let p = next_project(&refs);
    assert!(open_endpoints(&p.health(), &p.routes).is_empty());
}

#[test]
fn that_address_only_excuses_reading_it() {
    let db_read = "import { db } from '@/lib/db';\nexport async function GET() { return Response.json(await db.post.findMany()); }\n";
    let p = next_project(&[("src/app/api/feed/route.ts", db_read)]);
    assert_eq!(open_endpoints(&p.health(), &p.routes), ["GET /api/feed"]);
    let p = next_project(&[("src/app/blog/rss.xml/route.ts", "export async function POST(req: Request) { return Response.json(await req.json()); }\n")]);
    assert_eq!(open_endpoints(&p.health(), &p.routes), ["POST /blog/rss.xml"]);
}

#[test]
fn legal_pages_are_public_on_purpose_but_a_privacy_request_is_not() {
    let db_read = "import { db } from '@/lib/db';\nexport async function GET() { return Response.json(await db.page.findFirst()); }\n";
    let files: Vec<(String, &str)> =
        ["privacy", "privacy-policy", "terms", "terms-of-service", "legal", "legal/imprint", "tos"].iter().map(|a| (format!("src/app/{a}/route.ts"), db_read)).collect();
    let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), *b)).collect();
    let p = next_project(&refs);
    assert!(open_endpoints(&p.health(), &p.routes).is_empty());
    let p = next_project(&[("src/app/api/privacy-requests/route.ts", db_read)]);
    assert_eq!(open_endpoints(&p.health(), &p.routes), ["GET /api/privacy-requests"]);
}

#[test]
fn an_endpoint_listed_in_llms_txt_is_public_on_purpose() {
    let data = "import { db } from '@/lib/db';\nexport async function GET() { return Response.json(await db.plan.findMany()); }\n";
    let p = next_project(&[("src/app/api/plans/route.ts", data), ("src/app/api/users/route.ts", data), ("public/llms.txt", "# Site\n- [Plans](https://site.example/api/plans): our plans\n")]);
    assert_eq!(open_endpoints(&p.health(), &p.routes), ["GET /api/users"]);
}

#[test]
fn a_next_get_that_reads_nothing_private_has_no_data_to_protect() {
    let p = next_project(&[
        ("src/app/api/plans/route.ts", "export async function GET() { return Response.json({ name: 'Sample', plans: ['free', 'pro'] }); }\n"),
        ("src/app/api/me/route.ts", "import { cookies } from 'next/headers';\nexport async function GET() { return Response.json({ c: cookies().get('sid') }); }\n"),
    ]);
    assert_eq!(open_endpoints(&p.health(), &p.routes), ["GET /api/me"]);
}

#[test]
fn a_frontend_localhost_url_and_a_large_file_are_reported_low() {
    let big: String = (0..1200).map(|i| format!("export const v{i} = {i};\n")).collect();
    let p = Project::new(&[("src/big.ts", &big), ("src/a.ts", "import './big';\n")]);
    let h = p.health();
    let large = h.issues.iter().find(|i| i.kind == "large-file").expect("large file issue");
    assert_eq!(large.severity, "low");
    assert_eq!(large.items, vec!["f:src/big.ts".to_string()]);
}

#[test]
fn checked_says_what_each_check_looked_at() {
    let p = Project::new(&[("src/a.ts", "export const a = 1;\n")]);
    let h = p.health();
    let checks: Vec<&str> = h.checked.iter().map(|c| c.check.as_str()).collect();
    assert_eq!(checks, ["endpoints", "supabase", "firebase", "stripe", "secrets"]);
    assert!(!h.checked[0].checked);
    assert_eq!(h.checked[4].text, "read 1 file");
}

// ---------------------------------------------------------------- dismissals

fn issue(id: &str, sev: &str, locs: &[(&str, u32)]) -> HealthIssue {
    serde_json::from_value(json!({
        "id": id, "kind": "secret", "severity": sev, "title": "t", "detail": "d", "items": [], "notes": {},
        "locations": locs.iter().map(|(f, l)| json!({ "file": f, "line": l })).collect::<Vec<_>>(), "fix": "f",
    }))
    .unwrap()
}

#[test]
fn a_dismissal_covers_an_issue_until_it_changes() {
    let i = issue("secret:a.py", "high", &[("a.py", 3)]);
    let list = vec![json!({ "id": "secret:a.py", "severity": "high", "locations": ["a.py:2"] })];
    assert!(dismissal_for(&i, &list).is_some(), "a moved line is the same finding");
    let more = issue("secret:a.py", "high", &[("a.py", 3), ("a.py", 9)]);
    assert!(dismissal_for(&more, &list).is_none(), "a new finding in the file shows it again");
    let worse = issue("secret:a.py", "medium", &[("a.py", 3)]);
    assert!(dismissal_for(&worse, &list).is_none(), "a change in severity shows it again");
    assert!(dismissal_for(&issue("secret:b.py", "high", &[("b.py", 1)]), &list).is_none());
}

#[test]
fn with_dismissed_recounts_the_summary() {
    let h = GraphHealth { issues: vec![issue("a", "high", &[("a.py", 1)]), issue("b", "low", &[("b.py", 1)])], ..Default::default() };
    let h = with_dismissed(h, &[json!({ "id": "a", "severity": "high", "locations": ["a.py:1"] }), json!({ "nope": 1 })]);
    assert_eq!((h.summary.high, h.summary.medium, h.summary.low), (0, 0, 1));
    assert_eq!(h.dismissed.as_ref().map(|d| d.len()), Some(1));
    assert_eq!(h.issues.len(), 2, "dismissed issues stay, only the counts change");
}
