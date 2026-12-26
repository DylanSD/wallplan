# wallplan server API (as built)

Owned by `wallplan-server` / `wallplan-store`. Every path is under `/api`. The server listens on 127.0.0.1 only and
rejects any Host other than `127.0.0.1:<port>` / `localhost:<port>` (403 `unknown host`), and any `Origin` that
isn't `http://<that host>` (403). Every `/api` request except `GET /api/meta` needs the header `x-wallplan-token`
(`x-floorplan-token` also works); `/api/events` also takes `?token=` for EventSource. Request bodies are JSON
whatever the content type says. Errors are `{"error": "<message>"}` with 400 or 404.

## Refs

| ref | what |
|---|---|
| `n:<id>` | node |
| `pkg:<dir>` | package (its id). Board ref `pkg:<dir>@n:<node>` = only that node's files in the package |
| `d:<scope>\|<folder>` | folder chip on board `<scope>` (`n:<id>`, `pkg:…`, `root`), e.g. `d:n:big\|big/a` |
| `f:<path>` | file |
| `g:<parent ref>\|<anchor ref>` | group of the grouped view (`g:root\|role:<role>` for the top-level role groups). Takes comments, edits (`label`, `summary`) and positions like any card |
| `root` | the top of the grouped view's tree |
| `r:<index>` | route, by its index in the graph's routes (as Floorplan and the viewer name them). Every response uses `r:<index>`; a translated object also carries `"key": "METHOD /path"`. The store keeps user data (comments, edits, flows, positions) under the stable `r:<METHOD /path>`, so it survives rebuilds that renumber routes; both forms are accepted on input |

## GET /api/meta

```json
{
  "hasGraph": true,
  "schema": "wallplan/graph@1", "compat": "floorplan/graph@1",
  "meta": { ...graph meta as built... },
  "project": { "name": "Shop", "summary": "...", "entrypoints": [] },
  "counts": { "nodes": 4, "packages": 2, "files": 38, "loc": 1234, "routes": 1, "links": 10,
              "comments": 0, "edits": 0, "orphanEdits": 0, "flows": 1, "history": 0 },
  "packages": { "count": 2, "byKind": { "cargo": 1, "folder": 1 },
                "top": [ { "id": "pkg:api", "name": "api", "kind": "cargo", "dir": "api", "files": 5, "packages": 1 } ] },
  "health": { "summary": { "high": 0, "medium": 0, "low": 1 }, "count": 2, "checked": [...],
              "dismissed": [ { "id": "...", "locations": ["file:line"], "severity": "high", "reason": "...", "at": "..." } ] },
  "tour": [ { "ref": "n:web", "title": "...", "note": "..." } ],
  "flows": [ { "id": "...", "title": "...", "description": "...", "steps": [ { "ref": "n:web", "note": "..." } ], "custom": true? } ],
  "server": { "wallplan": true, "version": "0.1.0", "pid": 123, "engine": "claude"|null, "engineName": "...",
              "structured": true, "model": null, "ask": true },
  "token": { "ok": true }
}
```

`nodes` is not in meta (boards carry them); the whole graph is `GET /api/graph.ndjson`.

## GET /api/board?ref=<board ref>

No ref (or `root`) = top level.

```json
{
  "ref": "n:api",
  "node": Card,                              // the board's own card; null at the top
  "crumbs": [ { "ref": null, "open": null, "label": "Shop" }, { "ref": "n:api", "open": "n:api", "label": "API" } ],
  "children": [Card],                        // child nodes, then packages, folder chips, files (routes on a file board)
  "links": [ { "a": "n:handlers", "b": "pkg:api/db", "k": "import", "w": 3, "n": 1 } ],
  "positions": [ { "ref": "n:web", "x": 5.0, "y": 6.0 } ]
}
```

Card:

```json
{
  "ref": "pkg:api/db",
  "type": "node" | "package" | "folder" | "file" | "route",
  "label": "db", "summary": "...",           // edits applied
  "kind": "cargo",                           // node kind / package kind / file language / route method; absent on folders
  "path": "api/db",                          // folder, file path, package dir, route path; absent on nodes
  "files": 2, "loc": 15,                     // with descendants
  "children": 2,                             // things directly inside (a count)
  "open": "pkg:api/db@n:api",                // board ref to expand into; absent when nothing is inside
  "pkg": "pkg:api",                          // file cards: their package
  "comments": 0,                             // open threads
  "edited": ["label"],                       // fields overridden by the person (absent when none)
  "pos": { "x": 1, "y": 2 },                 // absent unless moved
  "data": { ...the generated record (node/package/file/route as in graph.json), edits applied... }
}
```

Links: `w` = sum of the underlying file-level weights, `n` = how many links; one entry per kind. Links leaving
the board are not included. Boards: a node's own files are drawn as package cards when they sit in packages below
the package that holds all of them; the rest one by one, or in folder chips when more than 24 (Floorplan's rule).

## The grouped view (docs/rust/VIEW.md)

### Tree records (graph.ndjson `t:"tree"`, graph.json `tree:[…]`)

DFS pre-order, parents before children, after the routes and before the links; `end` counts them as `tree`.

```json
{"t":"tree","ref":"g:n:api|f:api/main.rs","parent":"n:api","type":"group","label":"main.rs and 6 more",
 "summary":"7 files, 420 lines: Main, Db, …","order":0,"files":7,"loc":420,"children":3,"style":"anchor"}
```

`type`: `root` (one, ref `root`), `node`, `external`, `package`, `folder`, `group`, `file`, `route`. `parent` is null only
for the root. `order` is the place among siblings; `files`/`loc` count everything below; `children` the direct ones
(never more than `view.maxPerLevel`, default 7; a group has at least 2). `path` on packages and folders; `style` on groups
(and folders): `folder` (members share a folder), `anchor` ("X and N more"), `range` ("a–f"), `role` (top-level role
group), `named` (from descriptions/*.json `"groups"`). Ref forms: `n:<id>`, `pkg:<dir>` (or `pkg:<dir>@n:<id>` when a
package is spread over nodes), `d:<n:id or root>|<folder>`, `f:<path>`, `r:<index>`, `g:…`. Graphs without tree
records (older builds) import fine; `/api/view` then answers 400 "no tree in this map yet: rebuild it…".

### POST /api/view

Request `{root: ref|null, open: [ref], reveal?: ref}`: `root` is the zoom target (null = the top); `open` the cards
expanded in place; `reveal` opens every ancestor of that ref below `root` so it is on screen.

```json
{"root": Card|null,
 "crumbs": [{"ref": null, "open": null, "label": "Shop"}, {"ref": "n:api", "open": "n:api", "label": "API"}],
 "items": [Card + {"parent": "n:api"|null, "depth": 0, "isOpen": true, "expandable": true}],
 "links": [{"a": ref, "b": ref, "k": "import"|"http"|…, "w": 12, "n": 3}],
 "open": [ref], "ms": 4.2}
```

`items` are the root's children, each followed (in tree order) by its own children when it is open, recursively;
`parent` is the open card it is drawn inside (null at the top level). Card is the `/api/board` card: `type` is the tree
type, `children` the tree's direct children, `open` = its ref when expandable, edits/comments/`pos` (positions of board
`root` when zoomed out, else of the root ref) applied; a group's `kind` is its `style`. `links` are all file-level links
with both ends inside the root, each end lifted to its deepest visible card; links within one card are dropped; direction is kept
(a → b as in the graph); `w` sums the weights, `n` counts the file-level links, per (a, b, k). Package roll-up links
are not used (they'd count twice). `open` echoes the opened cards actually on screen (unknown, hidden or leaf refs dropped).
404 for an unknown `root`. Typical: < 5 ms for 200k files / 1M links once the index is in memory (loaded at start and
after each re-import, ~0.5 s at that size).

### GET/POST /api/view-state

GET `?root=<ref>` (none or `root` = the top) → `{root, open: [ref]|null}` (null when nothing was saved; refs the tree no
longer has are dropped). POST `{root, open: [ref]}` saves the cards left open on that zoom target (an empty list clears
it) → `{ok}`; 400 if `open` is not a list. Kept in the store's `view_state` table, survives rebuilds, not in undo history.

## Other endpoints

| endpoint | request | response |
|---|---|---|
| GET `/graph.ndjson` | | `application/x-ndjson`, streamed: `meta`, `node`, `package`, `file`, `route`, `tree`, `link`, `flow` (incl. the person's, `custom:true`), `tour`, `health` (with `dismissed`), `screen`, `end` |
| GET `/file?path=` | | `{card, routes:[Card], crumbs, out:[link], in:[link]}` (file-level links with their extra fields, ≤2000 each) |
| GET `/search?q=&limit=` | | `{results:[{ref, type, label, summary, path?, node?, parent, key? (routes)}]}` |
| GET `/comments?ref=&open=1` | | `{comments:[{id, ref, parent_id, author, body, created_at, updated_at, resolved_at}]}` flat, each root followed by its replies; all refs when no ref |
| POST `/comments` | `{ref, body, parent_id?, author?}` | `{comment}` |
| PATCH `/comments` | `{id, body?, resolved?}` | `{comment}` |
| DELETE `/comments` | `{id}` (or `?id=`) | `{ok}`; replies go too |
| GET `/edits` | | `{edits:[{ref, field, value, updated_at, orphan}]}` |
| POST `/edits` | `{ref, field, value}` (empty value clears) | `{ok, card}` |
| DELETE `/edits` | `{ref, field?}` | `{ok, cleared}` |
| GET `/positions?board=` | | `{positions:[{ref,x,y}]}` |
| POST `/positions` | `{board, ref, x, y}` and/or `positions:[{ref,x,y}]` | `{ok}` (one undo step) |
| DELETE `/positions` | `{board, refs?}` | `{ok}` |
| GET/POST/DELETE `/flows` | Floorplan's: POST `{flow}`, DELETE `{id}` | `{flows}` (the person's; `?all` adds generated) |
| GET/POST/DELETE `/health/dismissed` | Floorplan's: POST `{id, locations, severity?, reason?}`, DELETE `{id}` | `{dismissed}` |
| GET/POST `/settings` | `?key=` / `{key, value}` | `{value}` / `{ok}` |
| POST `/undo` | | `{ok, undone: {id, at, actor, action, ref, before, after, undone_at} \| null}` |
| GET `/history?limit=` | | `{history:[same]}` newest first |
| POST `/ask` | `{question, mode: "ask"\|"flow", session?, board?, context?}` | SSE, below |
| POST `/cancel` | | 204; stops running questions |
| POST `/export` | Floorplan's: `{include?: [flows,notes,recent,health], flows?}` | the self-contained page as an attachment |
| GET `/events` | | SSE: `hello`, `reload` (graph re-imported), `changed {what}` |
| GET `/status` | | `{tabs, asks, pid, root}` |
| POST `/shutdown` | | `{ok}`, then the server stops |

History actions: `comment.add`, `comment.reply`, `comment.edit`, `comment.resolve`, `comment.reopen`,
`comment.delete`, `edit.set`, `edit.clear`, `position.set`, `position.clear`, `flow.save`, `flow.delete`,
`dismiss.add`, `dismiss.remove`, `setting.set`.

## /api/ask events

`start {id}`, `status {text}`, `text {text}`, `tool {name, input}`, then

- ask: `board {title, answer, items:[{id, ref, note, card}], steps:[{id, ref, note}], followups, links:[{a,b,k,w,n}], session?}`,
  `done {text, session}`
- flow: `flow {id, title, description, steps:[{ref, note}]}` (POST it to `/api/flows` to keep it), `done {text, session}`
- failure: `error {code, message}`; codes from `wallplan_harness::fail_code` plus `cli_missing`, `cancelled`.

`session` is Claude's session id (resumed with `--resume`); for other engines a server-side id under which the last
4 turns are kept and prepended to follow-ups.

## Differences from what the viewer asked for

- Board links carry an extra `n`; cards carry extra `path`, `open`, `data`; boards carry `ref` and crumbs carry `open`.
- `edited` is a list of field names (not `{field: generatedText}`); the generated value is in neither (it's lost in `data`, which has edits applied).
- No `refs` or `truncated` on boards; `meta` has no `nodes`.
- Ask also sends `start` and `tool`; flows come as a `flow` event.
