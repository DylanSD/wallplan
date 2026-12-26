# wallplan: Rust rewrite contract

wallplan is a fork of Floorplan (MIT, © Hayden Smith) rewritten as one Rust binary. This file fixes the
interfaces between crates so they can be built in parallel. Change it only with the owner of the other side.

The JavaScript original stays in `skills/floorplan/` as the reference implementation. When in doubt about
behaviour, do what it does, and check by running it (`node skills/floorplan/scripts/scan.mjs <root>`, `build.mjs`).

## Goals (from the owner)

1. Rust, one standalone binary `wallplan`, usable outside any agent harness.
2. Huge maps: stream JSON (NDJSON), never hold one giant document as text; the viewer loads a board at a time.
3. **Packages**: folders/manifests (Cargo crates, npm workspaces, Python packages, Go modules, Maven/Gradle
   modules, .csproj, plain folders) group components; drawn as collapsible boxes; links between them aggregated.
4. More harnesses: Claude Code, Codex, **pi**, any command, and a direct API mode.
5. Everything persistent in **SQLite** (`<map>/wallplan.db`): comments, edits, flows, positions, dismissals, history.
6. Compatible with existing Floorplan maps: reads `floorplan/architecture.json` and `descriptions/*.json`.

## Crates

| crate | owns | depends on |
|---|---|---|
| `wallplan-core` | data model (`model.rs`), globs, classify, discover, ndjson | – |
| `wallplan-extract` | per-file facts: `extract(src, lang, path) -> Extracted` | core |
| `wallplan-health` | health check: `find_issues(src, &ScanFile) -> Vec<FileIssue>` per file (used by scan) and map-wide checks (used by build) | core |
| `wallplan-viewer` | the browser viewer assets embedded in the binary; `render(&Page) -> String`, `asset(path)` | core |
| `wallplan-scan` | discovery driver, read files in parallel, resolve imports, routes, http matching, packages, summary text, writes scan NDJSON | core, extract, health |
| `wallplan-build` | architecture.json + descriptions + scan → validated `Graph`; report; writes `graph.json` / `graph.ndjson` / self-contained `index.html` (via wallplan-viewer) | core, health, viewer |
| `wallplan-store` | SQLite: import a `Graph`; board queries; user data (comments, edits, positions, flows, dismissals, history, undo) | core |
| `wallplan-harness` | adapters that run an agent: claude, codex, pi, command, api | core |
| `wallplan-server` | axum HTTP server on 127.0.0.1, token, API below; serves wallplan-viewer's page and assets | core, store, harness, viewer |
| `wallplan-nas` | nasd client, map versions (git), syncing a map folder with its project folder on a NAS | core, store |
| `wallplan` | the CLI binary | all |

## Map folder

`<root>/wallplan/` (or an existing `<root>/floorplan/` map, read in place). Contents:

```
architecture.json        written by people/agents (Floorplan schema + optional "packages")
descriptions/*.json      written by people/agents (Floorplan schema)
wallplan.db              SQLite: generated graph + all user data (comments, edits, …)
.cache/scan.ndjson       the scan, one record per line
graph.ndjson             the built graph, one record per line
index.html               a self-contained copy for opening without the server (small maps) or export
.gitignore               "*": nothing here is committed
```

## Scan NDJSON (`.cache/scan.ndjson`)

Records in this order, each one object with `"t"` first (`wallplan_core::ndjson::Writer`):

| t | body |
|---|---|
| `meta` | `ScanMeta` |
| `repo` | (inside meta.repos already; no separate records) |
| `file` | `ScanFile` (with `imports`, `routes`, `calls`, `hosts`, `issues`, `symbols`) |
| `edge` | `ScanEdge` |
| `external` | `External` |
| `extEdge` | `ExtEdge` |
| `route` | `Route` (resolved, with `file`) |
| `http` | `HttpMatch` |
| `package` | `Package` |
| `end` | `{ "files": n, "seconds": f }` |

`wallplan_scan::read_scan(path) -> Scan` reads it back. The writer streams; the reader may collect.

## Extract API (`wallplan-extract`)

```rust
pub struct Extracted {
    pub doc: Option<String>,          // first sentence of the file header/docstring (cleanDoc rules)
    pub symbols: Vec<Symbol>,
    pub imports: Vec<Import>,
    pub routes: Vec<Route>,           // file = None here; scan fills it
    pub calls: Vec<Call>,
    pub hosts: Vec<HostRef>,
}
pub fn extract(src: &str, lang: &str, path: &str) -> Extracted;
```

Must never panic on hostile input; bounded time on huge files.

## Graph (built by `wallplan-build`, consumed by store, server, viewer)

`graph.json` keeps **exactly** the shape Floorplan's `build.mjs` writes (`schema: "floorplan/graph@1"`), so the
existing viewer works. wallplan adds:

- `packages: [Package]` and `pkg` on each file (package id), and `package` on nodes made from packages.
- link refs may be `pkg:<dir>`.
- `schema: "wallplan/graph@1"` with `"compat": "floorplan/graph@1"`.

`graph.ndjson` carries the same content as records: `meta` (schema, meta, project), `node`, `package`, `file`,
`route`, `link`, `flow`, `tour`, `health` (one record: summary, issues, checked), `screen`, `end`.

The Rust types for these live in `wallplan_core::model` (`Graph*`); `wallplan-build` owns them and may change
them to match the viewer exactly, keeping serde field names identical to graph.json.

## Store (`wallplan-store`)

`Store::open(path)`; schema migrations by `PRAGMA user_version`. WAL mode.

Generated tables (replaced on every import, inside one transaction): `nodes`, `packages`, `files`, `routes`,
`links`, `flows_gen`, `tour`, `health_issues`, `meta`.

User tables (never touched by import):

- `comments(id, ref, parent_id, author, body, created_at, updated_at, resolved_at, uid)` (ref = `n:`/`f:`/`r:`/`pkg:`;
  `uid`: random, stable across devices; any change, resolving included, sets `updated_at`)
- `edits(ref, field, value, updated_at)`: overrides for `label`, `summary`, `name`, `description`
  on any ref; applied over generated values when served; kept when the scan changes (orphans reported, not deleted)
- `positions(board, ref, x, y, updated_at)`: cards the person moved
- `flows_user(id, json, created_at, updated_at)`: flows made from the map (Floorplan's custom-flows.json)
- `dismissals(issue_id, reason, created_at)`
- `history(id, at, actor, action, ref, before_json, after_json, undone_at, origin)`: every user-data change;
  `undo()` reverts the last one made on this device (`origin` NULL; rows merged in from another are `'sync'`) and
  stamps what it puts back with the current time
- `settings(key, value, updated_at)` (`imported.*` keys stay on their device)
- `view_state(root, open_json, updated_at)`
- `tombstones(tbl, key, at)`: deleted rows by natural key, kept by triggers (every way of deleting, undo included)

Sharing between devices (schema 3): `merge_user_data_from(path)` merges another copy's user data in (natural keys:
`edits(ref, field)`, `positions(board, ref)`, `flows_user(id)`, `dismissals(issue_id)`, `settings(key)`,
`view_state(root)`, comments by `uid` with `parent_id` mapped through uids; the newest of row/row/tombstone/tombstone
wins, a deletion on a tie; history is a union by `(at, actor, action, ref)`); `export_user_data(path)` writes a
one-file copy with user tables only; `user_data_digest()` fingerprints user data.

Board query: `board(ref) -> Board { node, children: [card], links: [aggregated link between children], crumbs }`
where a card is a child node, package, folder chip, file or route, with edits applied. Links between two cards
are the sum of the underlying file-level links (weight `w`).

Import from Floorplan: on first open, `floorplan/custom-flows.json` and health dismissals are copied in.

## Server API (`wallplan-server`)

Binds 127.0.0.1 only; rejects Host headers other than `127.0.0.1:<port>` / `localhost:<port>`. A random token per
start, given only to the page it serves; every `/api` request except GET `/api/meta` needs header
`x-wallplan-token` (also accept `x-floorplan-token`).

| method + path | does |
|---|---|
| GET `/` | the viewer (embedded assets) |
| GET `/api/meta` | meta, project, counts, packages summary, health summary, tour, flows, token check |
| GET `/api/board?ref=<ref>` | one board (top level when ref is absent) |
| GET `/api/graph.ndjson` | the whole graph, streamed record by record |
| GET `/api/file?path=` | one file's card + its links in and out |
| GET `/api/search?q=` | names, paths, descriptions, routes |
| GET/POST/PATCH/DELETE `/api/comments` | comments, threaded |
| POST `/api/edits` `{ref, field, value}`; DELETE to clear | overrides |
| POST `/api/positions` | moved cards |
| GET/POST/DELETE `/api/flows` | user flows |
| POST `/api/health/dismissed`, DELETE | dismissals |
| POST `/api/undo` | revert the last user change |
| GET `/api/history` | recent changes |
| POST `/api/ask` | ask the map; streams Server-Sent Events from the harness: `status`, `text`, `board`, `done`, `error` |
| POST `/api/export` | writes a self-contained HTML copy |
| GET `/api/events` | SSE: `reload` when the graph is rebuilt, `changed` when user data changes |

## Harness (`wallplan-harness`)

```rust
pub enum Engine { Claude, Codex, Pi, Command(String), Api { provider: String, model: String } }
pub struct AskRequest { pub prompt: String, pub cwd: PathBuf, pub read_only: bool, pub model: Option<String>, pub system: Option<String> }
pub enum Event { Status(String), Text(String), ToolUse { name: String, input: String }, Done { text: String }, Error(String) }
pub fn detect() -> Vec<Engine>;                     // what's installed, best first
pub async fn ask(engine: &Engine, req: AskRequest, tx: tokio::sync::mpsc::Sender<Event>) -> anyhow::Result<()>;
```

- Claude: `claude -p --output-format stream-json --verbose --allowedTools Read,Grep,Glob,Bash(node …query…)` read-only.
- Codex: `codex exec --sandbox read-only --json --ephemeral` (or as the JS does).
- pi: `pi -p --mode json --no-session --tools read,grep,find,ls` (check the real tool names with `pi --help`).
- Command: a template like `mytool --prompt {prompt}`; stdout is the answer.
- Api: Anthropic Messages API with `ANTHROPIC_API_KEY`, streaming, no tools (map-only answers).

Read-only is enforced by the tool allowlist / sandbox of each harness. Never pass `--dangerously-*` flags.

## CLI (`wallplan`)

```
wallplan scan [root]            scan → .cache/scan.ndjson, prints the summary (--json for one object)
wallplan build [root]           validate + build → wallplan.db, graph.ndjson, index.html; prints the report
wallplan refresh [root]         re-scan, carry descriptions over, rebuild
wallplan describe [root]        worksheets for files/routes still missing descriptions
wallplan describe --run [root]  fill them in with a harness (standalone mode)
wallplan serve [root]           the map's server; --port, --engine, --no-open, --stop
wallplan open [root]            serve in the background + open the browser
wallplan export [root] [file]   self-contained HTML copy
wallplan query [root] <q>       look things up in the map (for agents)
wallplan init [root]            write a starter architecture.json from packages (no agent needed)
wallplan nas status|pull|push|ls [root]   the NAS (see below)
--no-nas (WALLPLAN_NAS=0)       don't sync this run;  --nas-project NAME   the project's folder on the NAS
```

## Sharing through a NAS (`wallplan-nas`)

On whenever a nasd key is configured: `NASD_KEY` / `WALLPLAN_NAS_URL`, else `~/.config/wallplan/nasd-key` /
`nasd-url` (never in the repo). `map`, `build`, `refresh`, `serve` and `demo` pull first and push after; with no key
or no answer they work locally and print one `NAS   sync skipped: <why>` line on stderr. Every nasd call has a
timeout; errors never include the address or the key. Paths are relative to the key's folder:

```
<project>/maps/<version>/<inputs>/   graph.json.gz, graph.ndjson.gz, scan.ndjson.gz, index.html.gz, map.json
<project>/branches/<branch>.json     {"version","commit","inputs","map","at","device"}
<project>/shared/architecture.json, shared/descriptions/*.json
<project>/wallplan.db                user tables only
<project>/wallplan.db.lock           {"device","pid","at","expires","expires_ms","id"}, good for 60 s
```

- `<project>`: `--nas-project`, `demo-shop` for `wallplan demo`, else the git remote origin's repo name, else the
  folder's name.
- `<version>`: `git rev-parse HEAD`; with uncommitted changes `<commit>+<12 hex of git diff HEAD and the untracked
  files>`; a folder of repos `multi-<16 hex of every repo's version>`; the demo `demo-<16 hex>` (in its
  `.wallplan-demo` file). No git: no map sharing (user data still syncs). `<inputs>`: 8 hex of architecture.json,
  descriptions/*.json and the wallplan version, so a map is only reused when built from the same ones.
  `map.json` records version, commit, branch, dirty, inputs, device, time, wallplan version, files, build report.
- Maps: when `maps/<version>/<inputs>/map.json` exists, the files are downloaded and graph.ndjson imported (no scan,
  no build). Else the map built here is uploaded to `<inputs>.tmp-<random>/` and moved into place without overwrite
  (409: another device was first, fine). `build` only uploads when its scan (`.cache/scan.version`) is of this code.
- User data and inputs: pulled when the NAS's copy changed since the last sync (`.cache/nas.json`: db ETag, our
  digest when it matched, inputs by `size@modified` and sha256), merged into ours. Push: take the lock (PUT without
  overwrite; an expired lock is taken over, a live one waited for up to 20 s), merge the NAS's copy in first if it
  changed, upload to a temporary name, move it over, release. An input changed on both sides keeps the NAS's copy;
  ours goes to `<map>/conflicts/<name>.conflict-<device>.json`.
- `serve`: its own thread and connection; pushes 10 s after the last change, polls every 30 s (a merge shows up in
  open tabs through the `changed` event), retries every 30 s while the NAS is down, pushes what's left on exit.
- Tests never use a real NAS (`scripts/test.sh` sets `WALLPLAN_NAS=0`; `crates/wallplan-nas/tests` run against an
  in-process stand-in). `crates/wallplan/tests/nas_e2e.rs` (ignored) is the one run against the real one, in a
  throwaway `_test-<random>` folder it deletes.

## Testing

Each crate has unit tests. Parity: `tests/parity/` compares wallplan's scan/build against the Node original
on `tests/fixtures/*` and a few real repos (counts of files, edges, routes, http matches, unassigned).

## Viewer page boot

The page reads `window.WALLPLAN_BOOT`:
- live (served): `{"server": true, "token": "<random>", "api": "/api", "engine": "claude"|"codex"|"pi"|null}`;
  the page fetches `/api/meta`, then `/api/board?ref=…` as the person opens boards, and listens on `/api/events`.
- self-contained (export, or index.html opened from disk): `{"server": false}` and `window.FLOORPLAN` holds the
  whole graph, exactly as in Floorplan, read-only (no comments/edits, no Ask).
