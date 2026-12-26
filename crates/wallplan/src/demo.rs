//! `wallplan demo`: writes a made-up online shop to a folder so the map can be tried without a codebase of
//! your own. It is a real (if hollow) monorepo: a web app, an API with endpoints the web app calls, background
//! jobs in Python and a shared package, with imports between them. The same size always gives the same files,
//! so tests can rely on it.

use anyhow::{bail, Result};
use std::fmt::Write as _;
use std::path::Path;

/// The file that marks a folder as one `wallplan demo` wrote, so it may be rewritten. It also holds the shop's
/// version (`version: demo-<hash>`), which stands in for a git commit when the map is shared through a NAS.
pub const MARKER: &str = ".wallplan-demo";

/// The name the demo's map has on a NAS, apart from real projects.
pub const NAS_PROJECT: &str = "demo-shop";

/// The version a `wallplan demo` folder records in its marker file.
pub fn version(dir: &Path) -> Option<String> {
    let t = std::fs::read_to_string(dir.join(MARKER)).ok()?;
    t.lines().find_map(|l| l.strip_prefix("version: ")).map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

const AREAS: &[&str] = &[
    "cart", "checkout", "catalog", "search", "account", "orders", "admin", "reviews", "support", "promos", "inventory",
    "shipping",
];
const THINGS: &[&str] = &[
    "list", "detail", "form", "summary", "badge", "table", "panel", "filter", "editor", "picker", "banner", "history",
    "chart", "status", "toolbar", "dialog", "row", "empty", "header", "footer",
];

/// A small fixed pseudo-random sequence (no dependency, same numbers everywhere).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn pascal(s: &str) -> String {
    s.split(['-', '_']).map(|w| {
        let mut c = w.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    }).collect()
}

/// Write the shop into `dir`. `scale` is how many components each screen area gets (admin gets four times as
/// many, so it needs grouping); scale 8 makes about 330 files.
pub fn write(dir: &Path, scale: usize) -> Result<usize> {
    if dir.exists() && std::fs::read_dir(dir)?.next().is_some() {
        if !dir.join(MARKER).exists() {
            bail!("{} is not empty and wasn't made by `wallplan demo`; pick another folder with --dir", dir.display());
        }
        for sub in ["web", "api", "worker", "shared"] {
            let p = dir.join(sub);
            if p.exists() {
                std::fs::remove_dir_all(p)?;
            }
        }
    }
    let scale = scale.clamp(1, 200);
    let mut files: Vec<(String, String)> = Vec::new();
    let mut rng = Rng(42);
    let mut put = |path: String, body: String| files.push((path, body));

    put(MARKER.into(), "Written by `wallplan demo`. Safe to delete.\n".into());
    put("README.md".into(), "# Corner Shop\n\nA made-up online shop, written by `wallplan demo` to try the map on.\n".into());
    put("package.json".into(), r#"{ "name": "corner-shop", "private": true, "workspaces": ["web", "api", "shared"] }
"#.into());

    // shared: money, formatting and one types file per area, imported by name ("@shop/shared/...")
    put("shared/package.json".into(), r#"{ "name": "@shop/shared", "version": "1.0.0", "main": "src/index.ts" }
"#.into());
    put("shared/src/money.ts".into(), "/** Prices are kept in cents. */\nexport const toCents = (n: number) => Math.round(n * 100);\nexport const fromCents = (c: number) => c / 100;\n".into());
    put("shared/src/format.ts".into(), "import { fromCents } from \"./money\";\n\nexport const price = (c: number) => `$${fromCents(c).toFixed(2)}`;\nexport const day = (d: Date) => d.toISOString().slice(0, 10);\n".into());
    let mut index = String::from("export * from \"./money\";\nexport * from \"./format\";\n");
    for a in AREAS {
        put(format!("shared/src/types/{a}.ts"), format!("/** What a {a} record looks like, for the web app and the API. */\nexport interface {p} {{\n  id: string;\n  createdAt: string;\n  amountCents?: number;\n}}\n", p = pascal(a)));
        let _ = writeln!(index, "export * from \"./types/{a}\";");
    }
    put("shared/src/index.ts".into(), index);

    // api: one router per area with its endpoints, services that use the database and outside services
    put("api/package.json".into(), r#"{ "name": "@shop/api", "version": "1.0.0", "dependencies": { "express": "^4.19.0", "stripe": "^14.0.0", "pg": "^8.11.0", "@shop/shared": "*" } }
"#.into());
    put("api/src/db.ts".into(), "import { Pool } from \"pg\";\n\n/** The shop's Postgres database. */\nexport const db = new Pool({ connectionString: process.env.DATABASE_URL });\nexport const query = (sql: string, args: unknown[] = []) => db.query(sql, args);\n".into());
    put("api/src/payments.ts".into(), "import Stripe from \"stripe\";\n\n/** Card payments through Stripe. */\nexport const stripe = new Stripe(process.env.STRIPE_KEY ?? \"\");\nexport const charge = (cents: number, card: string) => stripe.paymentIntents.create({ amount: cents, currency: \"usd\", payment_method: card });\n".into());
    put("api/src/auth.ts".into(), "/** Lets a request through only when it carries a session. */\nexport function requireUser(req: any, res: any, next: any) {\n  if (!req.headers.authorization) return res.status(401).end();\n  next();\n}\n".into());
    let mut server = String::from("import express from \"express\";\n");
    for a in AREAS {
        let _ = writeln!(server, "import {a}Routes from \"./routes/{a}\";");
    }
    server.push_str("\nconst app = express();\napp.use(express.json());\n");
    for a in AREAS {
        let _ = writeln!(server, "app.use({a}Routes);");
    }
    server.push_str("app.listen(Number(process.env.PORT ?? 3000));\n");
    put("api/src/server.ts".into(), server);
    for (i, a) in AREAS.iter().enumerate() {
        let n = if *a == "admin" { scale * 2 } else { (scale / 2).max(2) };
        let mut routes = String::from("import { Router } from \"express\";\nimport { requireUser } from \"../auth\";\n");
        for k in 0..n {
            let t = THINGS[k % THINGS.len()];
            let _ = writeln!(routes, "import {{ {t}{k} }} from \"../services/{a}/{t}-{k}\";");
            let mut svc = format!("import {{ query }} from \"../../db\";\nimport type {{ {p} }} from \"@shop/shared\";\n", p = pascal(a));
            if matches!(*a, "checkout" | "orders" | "promos") && k % 2 == 0 {
                svc.push_str("import { charge } from \"../../payments\";\n");
            }
            if k > 0 && rng.below(3) == 0 {
                let j = rng.below(k);
                let _ = writeln!(svc, "import {{ {t2}{j} }} from \"./{t2}-{j}\";", t2 = THINGS[j % THINGS.len()]);
            }
            if rng.below(4) == 0 {
                let b = AREAS[(i + 1 + rng.below(AREAS.len() - 1)) % AREAS.len()];
                let _ = writeln!(svc, "import {{ list0 }} from \"../{b}/list-0\";");
            }
            let _ = write!(svc, "\n/** The {t} step for {a}. */\nexport async function {t}{k}(id: string): Promise<{p}[]> {{\n  const r = await query(\"select * from {a} where id = $1\", [id]);\n  return r.rows;\n}}\n", p = pascal(a));
            put(format!("api/src/services/{a}/{t}-{k}.ts"), svc);
        }
        routes.push_str("\nconst router = Router();\n");
        for k in 0..n.min(6) {
            let t = THINGS[k % THINGS.len()];
            let (m, guard) = if k % 3 == 2 { ("post", "requireUser, ") } else { ("get", "") };
            let _ = writeln!(routes, "router.{m}(\"/api/{a}/{t}\", {guard}async (req, res) => res.json(await {t}{k}(String(req.query.id))));");
        }
        routes.push_str("\nexport default router;\n");
        put(format!("api/src/routes/{a}.ts"), routes);
    }

    // web: per area a page, components, hooks and an api client that calls the endpoints above
    put("web/package.json".into(), r#"{ "name": "@shop/web", "version": "1.0.0", "dependencies": { "react": "^18.3.0", "react-router-dom": "^6.26.0", "@shop/shared": "*" } }
"#.into());
    let mut app = String::from("import { BrowserRouter, Routes, Route } from \"react-router-dom\";\n");
    for a in AREAS {
        let _ = writeln!(app, "import {p}Page from \"./{a}/{p}Page\";", p = pascal(a));
    }
    app.push_str("\nexport default function App() {\n  return (\n    <BrowserRouter>\n      <Routes>\n");
    for a in AREAS {
        let _ = writeln!(app, "        <Route path=\"/{a}\" element={{<{p}Page />}} />", p = pascal(a));
    }
    app.push_str("      </Routes>\n    </BrowserRouter>\n  );\n}\n");
    put("web/src/App.tsx".into(), app);
    put("web/src/main.tsx".into(), "import { createRoot } from \"react-dom/client\";\nimport App from \"./App\";\n\ncreateRoot(document.getElementById(\"root\")!).render(<App />);\n".into());
    for (i, a) in AREAS.iter().enumerate() {
        let p = pascal(a);
        let n = if *a == "admin" { scale * 4 } else { scale };
        let mut client = String::new();
        for k in 0..((if *a == "admin" { scale * 2 } else { (scale / 2).max(2) }).min(6)) {
            let t = THINGS[k % THINGS.len()];
            let m = if k % 3 == 2 { "POST" } else { "GET" };
            let _ = writeln!(client, "export const {t} = (id: string) => fetch(`/api/{a}/{t}?id=${{id}}`, {{ method: \"{m}\" }}).then((r) => r.json());");
        }
        put(format!("web/src/{a}/api.ts"), client);
        put(format!("web/src/{a}/use{p}.ts"), format!("import {{ useEffect, useState }} from \"react\";\nimport * as api from \"./api\";\n\n/** Loads {a} data for a screen. */\nexport function use{p}(id: string) {{\n  const [data, setData] = useState<unknown>(null);\n  useEffect(() => {{ api.list(id).then(setData); }}, [id]);\n  return data;\n}}\n"));
        let mut page = format!("import {{ use{p} }} from \"./use{p}\";\n");
        for k in 0..n {
            let t = THINGS[k % THINGS.len()];
            let c = format!("{}{}", pascal(t), k);
            if k < 7 {
                let _ = writeln!(page, "import {c} from \"./components/{c}\";");
            }
            let mut body = String::from("import { price } from \"@shop/shared\";\nimport * as api from \"../api\";\n");
            // components lean on a few neighbours: groups of five that use each other, so grouping has something to find
            let clique = k / 5 * 5;
            for j in clique..k {
                if rng.below(3) != 0 {
                    let _ = writeln!(body, "import {d} from \"./{d}\";", d = format!("{}{}", pascal(THINGS[j % THINGS.len()]), j));
                }
            }
            if rng.below(6) == 0 {
                let b = AREAS[(i + 1 + rng.below(AREAS.len() - 1)) % AREAS.len()];
                let _ = writeln!(body, "import {{ use{bp} }} from \"../../{b}/use{bp}\";", bp = pascal(b));
            }
            let _ = write!(body, "\n/** The {t} on the {a} screens. */\nexport default function {c}({{ id }}: {{ id: string }}) {{\n  void api;\n  return <div className=\"{a}-{t}\">{{price(0)}} {{id}}</div>;\n}}\n");
            put(format!("web/src/{a}/components/{c}.tsx"), body);
        }
        let _ = write!(page, "\n/** The {a} screen. */\nexport default function {p}Page() {{\n  const data = use{p}(\"\");\n  return <main>{{JSON.stringify(data)}}</main>;\n}}\n");
        put(format!("web/src/{a}/{p}Page.tsx"), page);
    }

    // worker: background jobs in Python
    put("worker/pyproject.toml".into(), "[project]\nname = \"shop-worker\"\nversion = \"1.0.0\"\ndependencies = [\"redis\", \"psycopg\", \"stripe\"]\n".into());
    put("worker/shop_worker/__init__.py".into(), String::new());
    put("worker/shop_worker/lib/__init__.py".into(), String::new());
    put("worker/shop_worker/lib/queue.py".into(), "\"\"\"The job queue, kept in Redis.\"\"\"\nimport redis\n\nr = redis.Redis()\n\n\ndef take(name):\n    \"\"\"Wait for the next job of this kind.\"\"\"\n    return r.blpop(name)\n".into());
    put("worker/shop_worker/lib/db.py".into(), "\"\"\"The shop's Postgres database, for jobs.\"\"\"\nimport psycopg\n\n\ndef connect():\n    return psycopg.connect()\n".into());
    put("worker/shop_worker/jobs/__init__.py".into(), String::new());
    let mut main = String::from("\"\"\"Runs every background job.\"\"\"\n");
    for a in ["orders", "shipping", "inventory", "promos", "reviews", "support"] {
        for k in 0..(scale / 3).max(1) {
            let job = format!("{a}_{}", THINGS[k % THINGS.len()]);
            let _ = writeln!(main, "from shop_worker.jobs import {job}");
            put(format!("worker/shop_worker/jobs/{job}.py"), format!("\"\"\"Background job: {a} {t}.\"\"\"\nfrom shop_worker.lib import queue, db\n\n\ndef run():\n    \"\"\"Handle one {a} job.\"\"\"\n    job = queue.take(\"{job}\")\n    with db.connect() as c:\n        c.execute(\"select 1\")\n    return job\n", t = THINGS[k % THINGS.len()]));
        }
    }
    put("worker/shop_worker/main.py".into(), main);

    // the shop's version (its files are the same everywhere), for sharing its map through a NAS
    let mut sorted: Vec<&(String, String)> = files.iter().filter(|(p, _)| p != MARKER).collect();
    sorted.sort();
    let parts: Vec<&[u8]> = sorted.iter().flat_map(|(p, b)| [p.as_bytes(), b.as_bytes()]).collect();
    let version = format!("demo-{}", &wallplan_nas::version::sha_hex(&parts)[..16]);
    for f in files.iter_mut().filter(|(p, _)| p == MARKER) {
        f.1 = format!("Written by `wallplan demo`. Safe to delete.\nversion: {version}\n");
    }
    let n = files.len();
    for (path, body) in files {
        let p = dir.join(&path);
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(p, body)?;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_size_same_files_and_refuses_other_folders() {
        let base = std::env::temp_dir().join(format!("wallplan-demo-test-{}", std::process::id()));
        let (a, b) = (base.join("a"), base.join("b"));
        let n = write(&a, 8).unwrap();
        assert!(n > 250, "{n} files");
        assert_eq!(write(&b, 8).unwrap(), n);
        let read = |d: &Path| std::fs::read_to_string(d.join("web/src/admin/components/Editor8.tsx")).unwrap();
        assert_eq!(read(&a), read(&b));
        // rewriting its own folder is fine; someone else's is refused
        assert_eq!(write(&a, 8).unwrap(), n);
        let other = base.join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("notes.txt"), "mine").unwrap();
        assert!(write(&other, 8).is_err());
        std::fs::remove_dir_all(base).unwrap();
    }
}
