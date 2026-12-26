# The grouped view: few things at a time, at every level

Owner's goal: the map must be easy on the brain, not only the CPU. Start at a high level (A, B, C). Any card can be

1. **zoomed into**: the screen becomes that card and what's inside it, again grouped; or
2. **expanded in place**: the card opens where it sits, showing its own few children (b1, b2, b3) while A and C
   stay; any child can open the same way, to any depth.

**The rule:** no level ever shows more than `maxPerLevel` items (default **7**). When something holds more, its
contents are shown as a few named groups.

## One tree

Everything on the map is one tree, built once by `wallplan-build` and stored by `wallplan-store`:

```
root
├─ parts from architecture.json (nodes, nested by parent)
│  ├─ packages inside them (nested)
│  │  ├─ folders
│  │  │  └─ files
│  │  │     └─ endpoints (routes) defined in the file
├─ outside services (external nodes)
```

Every file sits at exactly one leaf position. When a tree item has more than `maxPerLevel` children, synthetic
**groups** are inserted between it and its children until every level is within the limit.

### How children are grouped (in this order)

1. **Structure that exists**: parts, then packages, then folders. A folder chain with a single child is
   collapsed (`src/app/core` shown as one step, not three).
2. **Connections** (default, `"grouping": "connections"`): when a level still has too many items, cluster them
   by the imports/requests between them (weighted label propagation or Louvain-style modularity on the induced
   subgraph, deterministic: sort by ref, fixed iteration order, ties broken by ref). Items with no connections
   are grouped by folder / name prefix.
3. **Fallback** (`"grouping": "folders"`, or when clustering yields one cluster): split by folder, then by name
   in alphabetical runs ("a–f", "g–m").
4. Recurse until every level ≤ `maxPerLevel`. Groups never hold exactly one item (that item is lifted up).

Top level with more than `maxPerLevel` parts: grouped by role, as the overview panel already does (apps people
use, servers, behind-the-scenes, developer tools, outside services).

### Group identity and names

- Ref: `g:<parent ref>|<anchor ref>` where the anchor is the group's most connected member (ties: smallest ref).
  This keeps ids stable when a few files change, so renames, comments, positions and open state survive rebuilds.
- Label without an agent: the common folder (`routes/`), else the anchor's name ("search.py and 6 more"), else a
  name range. `summary`: "N files, M lines" plus the top 2-3 member names.
- People and agents can rename groups like any card (`/api/edits` on the `g:` ref). `wallplan describe` includes
  groups in its worksheets so an agent can name them in plain English (`descriptions/*.json` → `"groups"`).

### Configuration (architecture.json)

```json
"view": { "maxPerLevel": 7, "grouping": "connections" }
```

## Data

graph.json / graph.ndjson gain `tree`: one record per tree item, parents before children.

```json
{ "t": "tree", "ref": "g:n:api|f:api/routes/orders.ts", "parent": "n:api", "type": "group",
  "label": "routes/", "summary": "...", "order": 2, "files": 12, "loc": 940, "children": 4 }
```

`type`: `root`, `node`, `package`, `folder`, `group`, `file`, `route`, `external`. Every graph file and route ref
appears exactly once. `children` is the count of direct children (≤ maxPerLevel).

## API (live server)

### `POST /api/view`

What's on screen for a zoom target and the set of opened cards.

Request: `{ "root": "<ref or null>", "open": ["<ref>", ...] }`

Response:

```json
{
  "root": Card | null,
  "crumbs": [ { "ref": null, "label": "Shop" }, { "ref": "n:api", "label": "API" } ],
  "items": [ Card & { "parent": "<ref of the visible container or null>", "depth": 0, "isOpen": false } ],
  "links": [ { "a": "<visible ref>", "b": "<visible ref>", "k": "import", "w": 12, "n": 3 } ]
}
```

- `items`: the root's children, plus, for each opened card that is visible, its children (recursively). Cards
  the request asks to open that aren't visible are ignored.
- **Links are lifted**: every underlying file/route-level link is drawn between the deepest *visible* items that
  contain its two ends. Links whose ends land on the same item, or outside the root, are dropped. `w` sums
  weights; `n` counts underlying links; one entry per (a, b, kind).
- Cards are the same shape as `/api/board` cards (edits, comments, `edited`, `pos`), plus `parent`, `depth`,
  `isOpen`, and `expandable` (has children).
- Must answer in < 50 ms for 200k files with a dozen opened cards (lift via precomputed ancestor tables).

### `GET /api/view-state?root=<ref>` / `POST /api/view-state {root, open}`

The open set per zoom target, persisted in `wallplan.db` (user table `view_state(root, open_json, updated_at)`), so
the map opens the way it was left. Not in undo history.

`/api/board` stays for compatibility.

## Viewer

- Single click: select (side panel). Double click or Enter: **zoom in**. A small **expand toggle** on each
  expandable card (and `Space`): **expand in place**; again to collapse. Breadcrumb / Backspace: zoom out.
- Opened cards are drawn as containers (ELK compound nodes) holding their children; any depth.
- Lines follow the lifted links: thickness by `w`, a count on hover.
- **Stable layout**: opening or closing a card moves the rest as little as possible: keep the relative order and
  positions of untouched cards (ELK interactive / layered with position constraints from the previous layout),
  animate the change.
- Never more than `maxPerLevel` cards per container, guaranteed by the data.
- Self-contained export (no server): the same behaviour using `graph.tree` and lifting links in JS from the
  graph's file-level links; open state kept in localStorage.
- Live: `/api/view` per change; debounce; keep the previous frame on screen until the next one is laid out.
- Keyboard: arrows move between cards, Space expands, Enter zooms, Backspace zooms out, `/` search. Search results
  reveal a card by opening its ancestors in place.
