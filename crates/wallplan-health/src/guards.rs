//! 2. Who may call each endpoint: the names and code that say "this checks the caller".

use crate::re::{self, Re};
use crate::util::snake;
use std::sync::LazyLock;

re!(pub GUARD_NAME, r"(^|_)(login|auth|authenticated|authorized?|jwt|token|permission|permissions|perm|role|roles|staff|admin|superuser|owner|scope|scopes|session|api_?key|signature|signed|hmac|device|member|user)(_|$)|_required$|^requires?_|^ensure_|^verify_|^guard(?:_|$)|_guard$|^check_(auth|token|user|session|permission|role|api)|protect|^is_?authenticated|^is_?admin", "i");
re!(pub NOT_GUARD, r"^(route|get|post|put|patch|delete|cached?|limit|limiter|rate_?limit\w*|cross_origin|wraps|staticmethod|classmethod|property|retry|timed|log(?!in(?:_|$)|ged_?in(?:_|$))\w*|swag_from|validate(?!_(?:\w+_)?(?:login|auth|authenticated|authorized?|jwt|tokens?|permissions?|perms?|roles?|staff|admin|superuser|owner|scopes?|session|api_?key|signature|signed|hmac|device|member|user|credentials?|bearer)$)\w*|expects|marshal\w*|doc|json_required|fields?_required|params?_required|body_required|transaction\w*|csrf\w*|exempt)$", "i");
re!(AUTH_WORD, r"^(authenticate|authorize)$");
re!(JS_GUARD_NAME, r"(^|_)authenticate(_|$)|^express_?jwt$|(^|_)logged_in(_|$)");
re!(pub NOT_GUARD_MIDDLEWARE, r"^(cors|helmet|compression|morgan|cookie_parser|body_parser|json|urlencoded|raw|text|static|serve_static|favicon|method_override|response_time|timeout|express_session|session|cookie_session|rate_limit|slow_down|hpp|csurf|nocache|pino_http|request_id|logger|secure_headers|etag|pretty_json|initialize)$");
re!(pub NOT_A_CHECK, r"(^|_)(optional|maybe|soft|load|loads|attach|attaches|populate|parse|parser|extract|deserialize|current|context|with|init|setup|xss|ddos|csrf|xsrf|brute|spam|clickjacking)(_|$)");
re!(FILLER, r"(^|_)(guard|guards|middleware|middlewares|mw|handler|create|make|build|get|use|express|hono|koa|fastify|plugin|global|app)(?=_|$)");
re!(NOT_ENOUGH, r"^(session|sessions|cookie|cookies|user|users|store|device|member|members)(_(session|sessions|cookie|cookies|user|users|store))*$");
re!(ROUTERISH, r"(^|_)(router|routes|route|routing|controller|controllers|endpoints|api|server)$");
re!(MULTI_US, r"__+");
re!(EDGE_US, r"^_|_$");

pub fn is_guard_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let s = snake(name);
    !NOT_GUARD.test(&s) && (GUARD_NAME.test(&s) || AUTH_WORD.test(&s))
}

pub fn is_js_guard_name(name: &str) -> bool {
    is_guard_name(name) || (!name.is_empty() && !NOT_GUARD.test(&snake(name)) && JS_GUARD_NAME.test(&snake(name)))
}

/// Middleware handed to app.use() that checks the caller (stricter than a per-route check).
pub fn is_use_guard(name: &str) -> bool {
    if name.is_empty() || NOT_GUARD.test(&snake(name)) {
        return false;
    }
    let s = snake(name);
    if NOT_GUARD_MIDDLEWARE.test(&s) || NOT_A_CHECK.test(&s) || ROUTERISH.test(&s) {
        return false;
    }
    let core = FILLER.replace_str(&s, "");
    let core = MULTI_US.replace_str(&core, "_");
    let core = EDGE_US.replace_str(&core, "");
    !core.is_empty() && !NOT_ENOUGH.test(&core) && (GUARD_NAME.test(&core) || JS_GUARD_NAME.test(&core))
}

re!(pub JS_STRING, r#"(['"`])(?:\\[\s\S]|(?!\1)[^\\])*\1"#);
re!(BLOCK_C, r"\/\*[\s\S]*?\*\/");
re!(LINE_C, r"\/\/[^\n]*");
re!(USE_ARG, r"^(?:await\s+)?([A-Za-z_$][\w$]*(?:\s*\.\s*[A-Za-z_$][\w$]*)*)\s*(\(|<|$)");
re!(NOT_NAME, r"^(async|function|new|class)$");
re!(SPACES, r"\s+");

/// The name to judge for one argument of app.use(…), or None.
pub fn use_arg_name(arg: &str) -> Option<String> {
    let code = JS_STRING.replace_str(arg, "\"\"");
    let code = BLOCK_C.replace_str(&code, " ");
    let code = LINE_C.replace_str(&code, " ");
    let code = code.trim();
    let m = USE_ARG.exec(code)?;
    if NOT_NAME.test(m.at(1)) {
        return None;
    }
    let joined = SPACES.replace_str(m.at(1), "");
    let segs: Vec<&str> = joined.split('.').collect();
    let last = segs.last().copied().unwrap_or("");
    if NOT_GUARD_MIDDLEWARE.test(&snake(last)) || NOT_A_CHECK.test(&snake(last)) {
        return None;
    }
    segs.iter().rev().find(|s| is_use_guard(s)).map(|s| s.to_string())
}

re!(THROTTLE, r"rate_?limit|throttl|quota|limiter", "i");
pub fn is_nest_auth_guard(name: &str) -> bool {
    is_guard_name(name) && !THROTTLE.test(&snake(name))
}
pub fn is_nest_global_guard(name: &str) -> bool {
    is_nest_auth_guard(name) && is_use_guard(name)
}
re!(pub NEST_PUBLIC, r"@(?:Public|IsPublic|SkipAuth|NoAuth|AllowAnonymous|Anonymous)\s*\(");

re!(DB_DEPENDENCY, r"^(get_|new_|create_)?(async_)?(db|database|session|db_session|sessionmaker)$|(^|_)(db|database|sql\w*|engine|conn|connection|cursor|uow|unit_of_work)(_|$)|session_?(local|maker|factory)", "i");
pub fn is_db_dep(name: &str) -> bool {
    DB_DEPENDENCY.test(&snake(name))
}
pub fn is_guard_dep(name: &str) -> bool {
    is_guard_name(name) && !is_db_dep(name)
}

/// The same pattern with every open-ended \w* and [\w-]* capped at 60 characters.
fn bounded(pat: &str, flags: &str) -> Re {
    Re::new(&pat.replace(r"\w*", r"\w{0,60}").replace(r"[\w-]*", r"[\w-]{0,60}"), flags)
}

pub static INLINE_CHECK: LazyLock<Re> = LazyLock::new(|| {
    bounded(
        r#"request\.headers(?:\.get)?\(?\s*\[?\s*['"](authorization|x-api-key|x-[\w-]*(token|key|secret|signature)[\w-]*)['"]|req\.headers(?:\.|\[\s*['"])(authorization|x-api-key)|\b(verify|check|require|validate|authenticate|authorize)_?\w*(auth|token|session|user|key|signature|webhook|hmac|jwt|device|staff|admin|permission|role|request|caller)\w*\s*\(|\bcurrent_user\b|get_jwt_identity|verify_jwt_in_request|compare_digest|abort\(\s*40[13]\b|,\s*40[13]\s*\)?\s*$|status(?:Code)?\s*[:=(]\s*40[13]\b|\.status\(\s*40[13]\s*\)|req\.user\b|req\.session\.user|req\.auth\b|jwt\.verify|jwtVerify|getServerSession|auth\(\)|currentUser\(|getAuth\(|auth\.getUser|getSession\(|verifyIdToken|getToken\(|\b(?:verify|check|require|validate|authenticate|authorize)\w*(?:Auth|Token|Session|Signature|Webhook|Hmac|Jwt|Secret|Permission|Role)\w*\s*\(|\bis_?(?:[Vv]alid_?)?(?:[Aa]uthorized|[Aa]uthenticated|[Ss]ignature|[Tt]oken|[Ss]ecret|[Aa]pi_?[Kk]ey)\w*\s*\(|timingSafeEqual|safeCompare|[!=]==?\s*(?:[`'"]Bearer\s+\$\{\s*)?process\.env\.\w*(?:SECRET|TOKEN|KEY|PASSWORD)|process\.env\.\w*(?:SECRET|TOKEN|KEY|PASSWORD)\w*\s*[!=]==?"#,
        "m",
    )
});
pub static SIGNATURE_CHECK: LazyLock<Re> = LazyLock::new(|| {
    bounded(r"hmac|signature|verify_?webhook|construct_?event|x-hub-signature|compare_digest|svix|webhooks?\.verify|jwt\.decode|oidc|id_token|authenticated|verify_\w*(token|request|push)", "i")
});
re!(pub FIREBASE_CHECK, r#"\b\w+\.auth\b(?!\s*\()|HttpsError\(\s*["'](unauthenticated|permission-denied)["']|enforceAppCheck\s*:\s*true|\b\w+\.app\b\s*(==|!=|===|!==)\s*(undefined|null)|!\s*\w+\.app\b"#);
re!(pub NEXT_GUARD, r#"getServerSession|\bauth\(\)|currentUser\(|getAuth\(|auth\.getUser|supabase\.auth\.get(User|Session)|getSession\(|verifyIdToken|jwt\.verify|jwtVerify|getToken\(|clerkClient|requireAuth|requireUser|withAuth|validateRequest|headers\(\)\.get\(\s*['"]authorization|status:\s*40[13]\b"#);
re!(pub PUBLIC_RESPONSE, r#"cache-control['"]?\]?\s*[:,=]\s*[`'"f]*[^`'"\n]{0,200}\b(?:public|s-maxage)\b"#, "i");
re!(pub PRIVATE_RESPONSE, r#"cache-control['"]?\]?\s*[:,=]\s*[`'"f]*[^`'"\n]{0,200}\b(?:private|no-store)\b"#, "i");
re!(pub NEXT_STATIC, r#"\bdynamic\s*=\s*['"]force-static['"]|export\s+const\s+revalidate\s*=\s*[1-9]"#);
re!(pub SELF_CHECKING_ROUTES, r#"from\s+['"]@payloadcms\/next\/routes['"]"#);
re!(pub READS_PRIVATE, r"\b(?:prisma\w*|drizzle\w*|mongoose|mongodb|sequelize|typeorm|knex|kysely|supabase|firestore|firebase-admin|firebase\/\w+|dynamodb|redis|upstash|postgres|pg|mysql2?|sqlite3?|payload\w*|neon|turso|libsql)\b|\bdb\s*[.(]|\bdatabase\s*\.|\.(?:findMany|findUnique|findFirst|findOne|findAll|query|execute)\s*\(|\bcookies\s*\(|\bgetServerSession\b|\.session\b|\breq(?:uest)?\.(?:user|auth)\b|process\.env\.(?!NEXT_PUBLIC_|NODE_ENV\b|VERCEL|PUBLIC_|SITE_URL\b|BASE_URL\b|APP_URL\b)\w+", "i");
re!(pub READS_FILES, r"\b(?:readFile(?:Sync)?|createReadStream|readdir(?:Sync)?)\b");
re!(pub NOT_ITS_DATA, r"(^|\/)[^/]*(rate-?limit|limiter|logger|logging|metrics|telemetry|sentry|analytics)[^/]*$", "i");
re!(pub METHOD_NOT_ALLOWED, r"status(?:Code)?\s*[:=(]\s*405\b|\.status\(\s*405\b|\bmethodNotAllowed\b", "i");
re!(pub NEXT_MIDDLEWARE_GUARD, r"getToken|withAuth|clerkMiddleware|authMiddleware|auth\(|supabase|getSession|jwtVerify|jwt\.verify|cookies\.get\([^)]*(session|token|auth)|redirect\([^)]*login", "i");

/// The code of one exported handler in a Next.js route file.
pub fn next_handler(src: &str, method: &str) -> String {
    let r = Re::new(&format!(r"^[ \t]*export\s+(?:async\s+)?(?:function|const)\s+{}\b", re::escape(method)), "m");
    let Some(m) = r.exec(src) else { return String::new() };
    let rest = &src[m.end()..];
    re!(EXPORT_LINE, r"^[ \t]*export\s", "m");
    match EXPORT_LINE.search(rest) {
        Some(e) => rest[..e].to_string(),
        None => rest.to_string(),
    }
}
