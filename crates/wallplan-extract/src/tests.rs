//! Per-language checks, mostly the cases Floorplan's own tests (tests/parsing.test.mjs and friends) pin down.

use super::*;

fn routes(src: &str, lang: &str, path: &str) -> Vec<String> {
    extract(src, lang, path).routes.iter().map(|r| format!("{} {}", r.method, r.path)).collect()
}
fn calls(src: &str, lang: &str, path: &str) -> Vec<String> {
    extract(src, lang, path).calls.iter().map(|c| format!("{} {}", if c.method.is_empty() { "null" } else { &c.method }, c.path)).collect()
}
fn specs(r: &Extracted) -> Vec<&str> {
    r.imports.iter().map(|i| i.spec.as_str()).collect()
}
fn both(src: &str, lang: &str, path: &str) -> [Extracted; 2] {
    [extract(src, lang, path), extract_with(src, lang, path, Options { tree_sitter: false })]
}

#[test]
fn js_imports_and_express_routes() {
    let src = "import express from 'express';\nimport { db, cache as c } from './db.js';\nconst router = express.Router();\nrouter.get('/orders', list);\nrouter.post('/orders/:id/refund', refund);";
    for r in both(src, "javascript", "api/orders.js") {
        assert_eq!(specs(&r), vec!["express", "./db.js"]);
        assert_eq!(r.imports[1].names, vec!["db", "cache"]);
        assert_eq!(r.imports[1].extra["locals"], serde_json::json!({ "db": "db", "c": "cache" }));
        assert_eq!(r.routes.iter().map(|x| format!("{} {}", x.method, x.path)).collect::<Vec<_>>(), vec!["GET /orders", "POST /orders/:id/refund"]);
        assert_eq!(r.routes[0].router.as_deref(), Some("router"));
    }
}

#[test]
fn js_requires_reexports_dynamic() {
    let src = "const x = require('./e')\nconst {f, g: h} = require('./f')\nconst r = require('./routes')(app)\nexport * from './d'\nexport { a as b } from './a'\nimport('./g')\n";
    for r in both(src, "javascript", "src/x.js") {
        let by = |s: &str| r.imports.iter().find(|i| i.spec == s).unwrap().clone();
        assert_eq!(by("./e").names, vec!["default"]);
        assert_eq!(by("./f").extra["locals"], serde_json::json!({ "f": "f", "h": "g" }));
        assert_eq!(by("./routes").extra["locals"], serde_json::json!({ "r": "default" }));
        assert!(by("./d").reexport && by("./a").reexport);
        assert_eq!(by("./a").extra["exported"], serde_json::json!({ "b": "a" }));
        assert!(by("./g").dynamic);
    }
}

#[test]
fn js_import_text_inside_a_template_is_not_an_import_with_tree_sitter() {
    let src = "const doc = `\nimport x from 'not-real';\n`;\nimport y from './real';\n";
    assert_eq!(specs(&extract(src, "typescript", "a.ts")), vec!["./real"]);
}

#[test]
fn js_exports() {
    let src = "export default function Foo() {}\nexport const a = 1;\nexport interface I {}\nexport { a as default, c };\nmodule.exports = Bar\n@Controller()\nexport class C {}\n";
    for r in both(src, "typescript", "src/x.ts") {
        let has = |n: &str, k: &str, d: bool| r.symbols.iter().any(|s| s.name == n && s.kind == k && s.default == d);
        assert!(has("Foo", "function", true) && has("a", "const", false) && has("I", "interface", false));
        assert!(has("default", "export", true) && has("c", "export", false) && has("Bar", "default", true));
        assert_eq!(r.symbols.iter().find(|s| s.name == "C").unwrap().line, 7);
    }
}

#[test]
fn js_api_helpers_and_template_calls() {
    let src = "import { apiGet, apiSend, httpPost } from '../client';\nexport const list = () => apiGet<Task[], Meta>('/tasks', filters);\nexport const edit = (id) => apiSend<Task>('PATCH', `/tasks/${id}`, body);\nexport const note = () => httpPost('/notes', body);\nexport const close = (id) => apiSend('patch', `/tasks/${id}/close`);\nsession.log(requestedBy('DELETE', '/audit'));\nrequestAnimationFrame(() => draw('/static/x'));";
    assert_eq!(calls(src, "typescript", "app/api/tasks.ts"), vec!["GET /tasks", "PATCH /tasks/${x}", "POST /notes", "PATCH /tasks/${x}/close", "null /audit"]);
}

#[test]
fn next_route_files() {
    let src = "export async function GET(req) {}\nexport const ORDERS_ROUTES = [];\n";
    assert_eq!(routes(src, "typescript", "web/app/api/orders/route.ts"), vec!["GET /api/orders"]);
    assert_eq!(routes(src, "typescript", "web/app/route.ts"), vec!["GET /"]);
    assert!(routes(src, "typescript", "src/app/features/orders/orders.route.ts").is_empty());
    assert_eq!(extract(src, "typescript", "web/app/route.ts").routes[0].handler.as_deref(), Some("GET"));
}

#[test]
fn hono_comment_inside_string() {
    let src = "import { Hono } from 'hono';\nconst app = new Hono();\napp.use('/api/*', cors());\napp.get('/api/items', list);\napp.post('/api/items', create);\n/** Health check. */\napp.get('/health', ok); // for the load balancer";
    let r = extract(src, "typescript", "server/src/index.ts");
    let v: Vec<String> = r.routes.iter().map(|x| format!("{} {} :{}", x.method, x.path, x.line)).collect();
    assert_eq!(v, vec!["GET /api/items :4", "POST /api/items :5", "GET /health :7"]);
}

#[test]
fn express_mounts() {
    let src = "const express = require('express');\nconst app = express();\nconst users = require('./users');\napp.use('/api/users', requireAuth, users);\napp.use('/billing', createBilling());\n";
    let r = extract(src, "javascript", "app.js");
    let m = r.extra["mounts"].as_array().unwrap();
    assert_eq!(m[0]["prefix"], "/api/users");
    assert_eq!(m[0]["var"], "users");
    assert_eq!(m[0]["mw"], serde_json::json!(["requireAuth"]));
    assert_eq!(m[1]["call"], true);
}

#[test]
fn fastify_route_objects_and_register() {
    let src = "import Fastify from 'fastify';\nimport tickets from './tickets.js';\nconst app = Fastify();\napp.register(tickets, { prefix: '/api/tickets' });\napp.route({ method: ['GET', 'HEAD'], url: '/health', preHandler: [auth], handler: h });\n";
    let r = extract(src, "typescript", "server.ts");
    assert_eq!(r.routes.iter().map(|x| format!("{} {}", x.method, x.path)).collect::<Vec<_>>(), vec!["GET /health", "HEAD /health"]);
    assert_eq!(r.routes[0].extra["guardOptions"], serde_json::json!(["[auth]"]));
    assert_eq!(r.extra["mounts"][0]["prefix"], "/api/tickets");
    assert!(r.calls.is_empty());
}

#[test]
fn nest_controllers() {
    let src = "import { Controller, Get, Post } from '@nestjs/common';\n@Controller('api/crm')\nexport class CrmController {\n  /** One wallet. */\n  @Get('wallet/:id')\n  async wallet() {}\n  @Post()\n  create() {}\n}\n";
    let r = extract(src, "typescript", "crm.controller.ts");
    assert_eq!(r.routes.iter().map(|x| format!("{} {} {}", x.method, x.path, x.handler.clone().unwrap_or_default())).collect::<Vec<_>>(), vec!["GET /api/crm/wallet/:id wallet", "POST /api/crm create"]);
    assert_eq!(r.routes[0].extra["doc"], "One wallet.");
}

#[test]
fn route_tables_and_bun() {
    let src = "const routes = {\n  \"GET /api/orders\": listOrders,\n  \"POST /api/orders\": requireAuth(createOrder),\n};\n";
    assert_eq!(routes(src, "javascript", "server.js"), vec!["GET /api/orders", "POST /api/orders"]);
    let bun = "Bun.serve({ routes: { \"/api/x\": { GET: listX, POST: makeX }, \"/y\": handler } });";
    assert_eq!(routes(bun, "typescript", "server.ts"), vec!["GET /api/x", "POST /api/x", "ANY /y"]);
}

#[test]
fn flask_blueprint_docstrings() {
    let src = "\"\"\"Order endpoints.\"\"\"\nfrom flask import Blueprint\nbp = Blueprint('orders', __name__, url_prefix='/api')\n\n@bp.route('/orders', methods=['GET', 'POST'])\ndef list_orders():\n    \"\"\"List them.\"\"\"\n    return []";
    for r in both(src, "python", "api/orders.py") {
        assert_eq!(r.routes.iter().map(|x| format!("{} {}", x.method, x.path)).collect::<Vec<_>>(), vec!["GET /orders", "POST /orders"]);
        assert_eq!(r.routes[0].handler.as_deref(), Some("list_orders"));
        assert_eq!(r.routes[0].extra["doc"], "List them.");
        assert_eq!(r.extra["routers"], serde_json::json!({ "bp": "/api" }));
        assert_eq!(r.doc.as_deref(), Some("Order endpoints."));
    }
}

#[test]
fn python_imports_relative_levels() {
    let src = "import os, json as j\nfrom ..models import (\n    Order,\n    Item as It,\n)\nfrom . import views\n";
    for r in both(src, "python", "app/api/x.py") {
        assert_eq!(specs(&r), vec!["os", "json", "..models", "."]);
        assert_eq!(r.imports[2].names, vec!["Order", "Item"]);
        assert_eq!(r.imports[2].level, Some(2));
        assert_eq!(r.imports[3].level, Some(1));
        assert_eq!(r.imports[1].extra["alias"], "j");
    }
    // an import written inside a docstring is text, not an import
    let doc = "\"\"\"Usage:\nimport secret_thing\n\"\"\"\nimport real\n";
    assert_eq!(specs(&extract(doc, "python", "a.py")), vec!["real"]);
}

#[test]
fn fastapi_and_django() {
    let src = "from fastapi import APIRouter\nrouter = APIRouter(prefix=\"/items\")\n@router.get(\"/{item_id}\")\nasync def read_item(item_id: int):\n    return {}";
    let r = extract(src, "python", "api/items.py");
    assert_eq!(routes(src, "python", "api/items.py"), vec!["GET /{item_id}"]);
    assert_eq!(r.routes[0].handler.as_deref(), Some("read_item"));
    let urls = "from django.urls import path, include\nurlpatterns = [\n    path('orders/<int:pk>/', views.detail),\n    path('api/', include('shop.urls')),\n]\napp.include_router(admin.router, prefix='/admin', dependencies=[Depends(require_admin)])\n";
    let r = extract(urls, "python", "shop/urls.py");
    assert_eq!(routes(urls, "python", "shop/urls.py"), vec!["ANY /orders/<int:pk>/"]);
    assert!(specs(&r).contains(&"shop.urls"));
    let m = r.extra["mounts"].as_array().unwrap();
    assert_eq!(m[0]["prefix"], "api/");
    assert_eq!(m[1]["mw"], serde_json::json!(["require_admin"]));
}

#[test]
fn python_requests() {
    let src = "import requests\nBASE = 'https://api.stripe.com'\nurl = f\"{BASE}/v1/charges\"\nresp = requests.post(url, json=body)\nr = httpx.get('/api/health')\n";
    let r = extract(src, "python", "pay.py");
    assert!(r.hosts.iter().any(|h| h.host == "api.stripe.com"));
    assert_eq!(calls(src, "python", "pay.py"), vec!["POST /v1/charges", "GET /api/health"]);
}

#[test]
fn go_imports_symbols_routes() {
    let src = "package main\nimport (\n  \"net/http\"\n  st \"example.com/app/store\"\n)\ntype (\n  Server struct{}\n  hidden int\n)\nfunc main() { http.HandleFunc(\"/health\", h); r.GET(\"/users/:id\", get) }\nfunc (s *Server) Start() {}\n";
    let [ts, rx] = both(src, "go", "cmd/main.go");
    for r in [&ts, &rx] {
        assert_eq!(specs(r), vec!["net/http", "example.com/app/store"]);
        assert_eq!(r.routes.iter().map(|x| format!("{} {}", x.method, x.path)).collect::<Vec<_>>(), vec!["ANY /health", "GET /users/:id"]);
        assert!(r.symbols.iter().any(|s| s.name == "Start"));
    }
    // a grouped type block is only seen in the syntax tree; each import has its own line there
    assert!(ts.symbols.iter().any(|s| s.name == "Server" && s.kind == "struct"));
    assert_eq!(ts.imports[1].line, 4);
}

#[test]
fn rust_mods_uses_routes() {
    let src = "mod store;\npub(crate) use crate::store::{Db, Pool};\nuse std::io::Read as _;\npub fn handler() {}\npub const fn k() -> u8 { 1 }\npub(crate) fn hidden() {}\n#[get(\"/users/{id}\")]\nasync fn user() {}\nfn app() -> Router { Router::new().route(\"/orders\", post(create)) }\n";
    let [ts, rx] = both(src, "rust", "src/lib.rs");
    for r in [&ts, &rx] {
        assert_eq!(specs(r), vec!["store", "crate::store::", "std::io::Read"]);
        assert_eq!(r.routes.iter().map(|x| format!("{} {}", x.method, x.path)).collect::<Vec<_>>(), vec!["GET /users/{id}", "POST /orders"]);
        assert!(r.symbols.iter().any(|s| s.name == "handler" && s.kind == "function"));
        assert!(!r.symbols.iter().any(|s| s.name == "hidden"));
    }
    assert!(ts.symbols.iter().any(|s| s.name == "k" && s.kind == "function"));
}

#[test]
fn spring_controllers() {
    let src = "package com.shop.api;\nimport org.springframework.web.bind.annotation.*;\n@RestController\n@RequestMapping(\"/api/orders\")\npublic class OrderController {\n  @GetMapping(\"/{id}\")\n  public Order get() { return null; }\n  @PostMapping(\"\")\n  public Order create() { return null; }\n}\n";
    for r in both(src, "java", "src/main/java/com/shop/api/OrderController.java") {
        assert_eq!(r.routes.iter().map(|x| format!("{} {}", x.method, x.path)).collect::<Vec<_>>(), vec!["GET /api/orders/{id}", "POST /api/orders"]);
        assert!(specs(&r).contains(&"org.springframework.web.bind.annotation.*"));
        assert!(specs(&r).contains(&"com.shop.api.*"));
        assert_eq!(r.symbols[0].name, "OrderController");
        assert_eq!(r.extra["pkg"], "com.shop.api");
    }
}

#[test]
fn kotlin_decls_and_mentions() {
    let src = "package app.core\nimport app.util.Clock\nfun <T> List<T>.second(): T = this[1]\nprivate val secret = 1\nval timeout: Int = 5\nclass Store(val clock: Clock)\n";
    let r = extract(src, "kotlin", "core/Store.kt");
    assert_eq!(r.extra["decls"], serde_json::json!(["second", "timeout", "Store"]));
    assert!(r.extra["mentions"].as_str().unwrap().split(' ').any(|m| m == "Clock"));
}

#[test]
fn aspnet_controllers_and_minimal_apis() {
    let src = "using Microsoft.AspNetCore.Mvc;\nnamespace Shop.Api.Controllers;\n\n[ApiController]\n[Route(\"api/[controller]\")]\n[Authorize]\npublic class OrdersController : ControllerBase\n{\n    /// <summary>Lists the orders.</summary>\n    [HttpGet]\n    public IActionResult List() => Ok();\n    [HttpPost(\"{id}/refund\"), AllowAnonymous]\n    public IActionResult Refund(int id) => Ok();\n}\n";
    for r in both(src, "csharp", "Controllers/OrdersController.cs") {
        assert_eq!(r.routes.iter().map(|x| format!("{} {} {}", x.method, x.path, x.handler.clone().unwrap_or_default())).collect::<Vec<_>>(), vec!["GET /api/Orders List", "POST /api/Orders/{id}/refund Refund"]);
        assert_eq!(r.routes[0].extra["auth"]["guard"], "[Authorize]");
        assert_eq!(r.routes[1].extra["auth"]["anonymous"], true);
        assert_eq!(r.routes[0].extra["doc"], "Lists the orders.");
        assert!(specs(&r).contains(&"Shop.Api"));
    }
    let min = "var app = builder.Build();\nvar api = app.MapGroup(\"/api\").RequireAuthorization();\napi.MapGet(\"/orders/{id}\", Orders.Get);\napp.MapHub<ChatHub>(\"/hubs/chat\");\n";
    let r = extract(min, "csharp", "Program.cs");
    assert_eq!(r.routes.iter().map(|x| format!("{} {} {}", x.method, x.path, x.router.clone().unwrap_or_default())).collect::<Vec<_>>(), vec!["GET /orders/{id} api", "ANY /hubs/chat app"]);
    assert_eq!(r.routes[0].extra["handlerRef"], "Orders.Get");
    assert_eq!(r.extra["routers"], serde_json::json!({ "api": "/api" }));
}

#[test]
fn php_uses_and_class_references() {
    let src = "<?php\nnamespace App\\Http\\Controllers;\n\nuse App\\Models\\Order;\nuse Illuminate\\Http\\{Request, Response as Res};\n\n/** Orders, as the shop sees them. */\nclass OrderController extends Controller\n{\n    use HasEvents;\n    public function show(Request $request, Order $order): Res { return new OrderResource($order); }\n}\n";
    let r = extract(src, "php", "app/Http/Controllers/OrderController.php");
    for s in ["App\\Models\\Order", "Illuminate\\Http\\Request", "Illuminate\\Http\\Response", "App\\Http\\Controllers\\HasEvents", "App\\Http\\Controllers\\Controller", "App\\Http\\Controllers\\OrderResource"] {
        assert!(specs(&r).contains(&s), "{s} in {:?}", specs(&r));
    }
    assert_eq!(r.extra["classes"], serde_json::json!(["App\\Http\\Controllers\\OrderController"]));
    assert_eq!(r.extra["methods"][0]["types"], serde_json::json!(["Illuminate\\Http\\Request", "App\\Models\\Order"]));
    assert_eq!(r.doc.as_deref(), Some("Orders, as the shop sees them."));
}

#[test]
fn liquid_theme_references() {
    let src = "{% comment %}\n  Renders a product card with its price and badges.\n  Accepts:\n  - product: {Object}\n{% endcomment %}\n{% render 'price', product: product %}\n{{ 'card.css' | asset_url | stylesheet_tag }}\n";
    let r = extract(src, "liquid", "snippets/card.liquid");
    assert_eq!(specs(&r), vec!["./price.liquid", "../assets/card.css"]);
    assert!(r.symbols.iter().any(|s| s.name == "product" && s.kind == "param"));
    assert_eq!(r.doc.as_deref(), Some("Renders a product card with its price and badges."));
}

#[test]
fn simple_languages() {
    assert_eq!(specs(&extract("require_relative 'lib/x'\nclass Foo::Bar\nend\n", "ruby", "a.rb")), vec!["./lib/x"]);
    assert_eq!(specs(&extract("#include \"util.h\"\n#include <stdio.h>\n", "c", "a.c")), vec!["util.h"]);
    assert_eq!(specs(&extract("@import 'base';\n", "css", "a.css")), vec!["./base"]);
    let sw = extract("import Foundation\n@testable import Core\npublic struct Settings {}\n", "swift", "a.swift");
    assert_eq!(specs(&sw), vec!["Foundation", "Core", "."]);
    assert_eq!(sw.symbols[0].name, "Settings");
}

#[test]
fn docs_cleaning() {
    assert_eq!(clean_doc("/**\n * Lists orders.\n * @param x\n */").as_deref(), Some("Lists orders."));
    assert_eq!(clean_doc("# Copyright 2020 Example Corp"), None);
    let r = extract("// Talks to the payments provider for refunds.\nexport function refund() {}\n", "typescript", "pay.ts");
    assert_eq!(r.doc.as_deref(), Some("Talks to the payments provider for refunds."));
}

#[test]
fn flatten_templates_nested() {
    assert_eq!(flatten_templates("fetch(`${API}/users/${id}`)"), "fetch(`${x}/users/${x}`)");
    assert_eq!(flatten_templates("`/orders${q ? `?${q}` : ''}`"), "`/orders${x}`");
}

const LANGS: [(&str, &str); 17] = [
    ("javascript", "a.js"),
    ("typescript", "a.ts"),
    ("typescript", "a.tsx"),
    ("vue", "a.vue"),
    ("python", "a.py"),
    ("go", "a.go"),
    ("rust", "a.rs"),
    ("java", "A.java"),
    ("kotlin", "A.kt"),
    ("csharp", "A.cs"),
    ("swift", "a.swift"),
    ("php", "a.php"),
    ("ruby", "a.rb"),
    ("liquid", "snippets/a.liquid"),
    ("liquid", "templates/a.json"),
    ("c", "a.c"),
    ("css", "a.css"),
];

#[test]
fn hostile_input_never_panics() {
    let mut inputs: Vec<String> = vec![
        String::new(),
        "\u{feff}".into(),
        "'".into(),
        "\"unterminated".into(),
        "`${`${`${".into(),
        "/*".into(),
        "\"\"\"".into(),
        "<?php /*".into(),
        "{% comment %}".into(),
        "\0\u{1}\u{2}\u{fffd}\u{7f}".into(),
        "é\u{2028}ü\r\n\r".into(),
        "import".into(),
        "from . import".into(),
        "app.use(".into(),
        "@Controller(".into(),
        "[Route(\"".into(),
        "x".repeat(100_000),
    ];
    let bytes: Vec<u8> = (0..20_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    inputs.push(String::from_utf8_lossy(&bytes).into_owned());
    for unit in [".get<", "([{", "'\"`", "${", "\\", "/*", "<<<EOT\n", "{% raw %}", "#[", "@app.route('", "app.get('/a',"] {
        inputs.push(unit.repeat(20_000));
    }
    for src in &inputs {
        for (lang, path) in LANGS {
            let r = extract(src, lang, path);
            let _ = r.to_floorplan_json();
        }
    }
}

#[test]
fn big_files_take_bounded_time() {
    let line = "export const a = () => fetch(`/api/items/${id}`, { method: 'POST' }); app.get('/x', h);\n";
    let big = line.repeat(5_000_000 / line.len());
    for (lang, path) in LANGS {
        let t = std::time::Instant::now();
        let _ = extract(&big, lang, path);
        assert!(t.elapsed() < std::time::Duration::from_secs(30), "{lang} took {:?}", t.elapsed());
    }
    for unit in [".get<", "{(", "[<", "a<b>(", "f(<T>(x)=>"] {
        let src = unit.repeat(1_000_000 / unit.len());
        for (lang, path) in LANGS {
            let t = std::time::Instant::now();
            let _ = extract(&src, lang, path);
            assert!(t.elapsed() < std::time::Duration::from_secs(30), "{lang} {unit} took {:?}", t.elapsed());
        }
    }
}

#[test]
fn many_threads_at_once() {
    use rayon::prelude::*;
    let src = "import x from './x';\nconst app = express();\napp.get('/a', h);\nfetch('/api/b');\n";
    let all: Vec<Extracted> = (0..2000).into_par_iter().map(|i| extract(src, LANGS[i % LANGS.len()].0, LANGS[i % LANGS.len()].1)).collect();
    assert_eq!(all.len(), 2000);
    assert!(all.iter().filter(|r| r.routes.len() == 1).count() >= 2000 / LANGS.len());
}
