// A stand-in for wallplan-server's grouped view, for driving the live viewer in a headless browser.
//
//   node mock-server.mjs <live-page.html> <token> <port> [graph.json | synth:<files>]
//
// Serves the page at / and, under /api: meta, view (POST, docs/rust/VIEW.md), view-state, search, comments, edits,
// positions, undo, flows, events. GET /__log shows what the page sent (for the tests). Everything is in memory.
import http from 'node:http';
import fs from 'node:fs';
import { buildTree, synthGraph } from './tree.mjs';

const [pageFile, TOKEN, portArg, graphArg = 'synth:1500'] = process.argv.slice(2);
const port = +portArg || 8787;
const G = graphArg.startsWith('synth:') ? synthGraph({ files: +graphArg.slice(6) || 1500 }) : JSON.parse(fs.readFileSync(graphArg, 'utf8'));
const MAX = 7;
const T = buildTree(G, { maxPerLevel: MAX });
const rec = new Map(T.map((r) => [r.ref, r]));
const kidsOf = new Map();
for (const r of T) if (r.parent) { if (!kidsOf.has(r.parent)) kidsOf.set(r.parent, []); kidsOf.get(r.parent).push(r.ref); }
const parent = (ref) => rec.get(ref)?.parent || null;
const ancestors = (ref) => { const out = []; for (let p = ref; p && p !== 'root'; p = parent(p)) out.push(p); return out; }; // ref first
const edits = new Map(), comments = [], positions = new Map(), viewState = new Map(), history = [], log = { views: [], viewStates: [], bad: [] };
let cid = 1;
const tabs = new Set();
const ed = (ref, f, v) => (edits.has(ref + '|' + f) ? edits.get(ref + '|' + f) : v);
const nameField = (r) => (r.type === 'file' || r.type === 'route' ? ['name', 'description'] : ['label', 'summary']);
function card(ref, board) {
  const r = rec.get(ref);
  if (!r) return null;
  const [nf, df] = nameField(r);
  const edited = [nf, df].filter((f) => edits.has(ref + '|' + f));
  const c = { ref, type: r.type, label: ed(ref, nf, r.label), summary: ed(ref, df, r.summary), files: r.files, loc: r.loc, children: r.children, expandable: r.children > 0,
    comments: comments.filter((x) => x.ref === ref && !x.parent_id && !x.resolved_at).length, ...(edited.length ? { edited } : {}) };
  if (r.kind) c.kind = r.kind;
  if (r.path) c.path = r.path;
  if (r.type === 'route') { const rt = G.routes[+ref.slice(2)]; Object.assign(c, { m: rt.m, p: rt.p, f: rt.f, l: rt.l }); }
  if (r.type === 'file') { const f = G.files.find((x) => x.p === ref.slice(2)); c.n = f?.n; }
  const pos = positions.get((board || 'root') + '|' + ref);
  if (pos) c.pos = pos;
  return c;
}
function view(rootRef, open) {
  const root = rootRef || 'root';
  if (!rec.has(root)) return null;
  const openSet = new Set(open || []);
  const items = [], vis = new Set();
  const walk = (c, depth) => {
    for (const k of kidsOf.get(c) || []) {
      const isOpen = openSet.has(k) && (kidsOf.get(k) || []).length > 0;
      items.push({ ...card(k, c), parent: c === root ? null : c, depth, isOpen });
      vis.add(k);
      if (isOpen) walk(k, depth + 1);
    }
  };
  walk(root, 0);
  const up = (x) => { for (let y = x; y; y = parent(y)) { if (vis.has(y)) return y; if (y === root) return null; } return null; };
  const agg = new Map();
  const add = (a, b, k, w) => {
    if (!a || !b || a === b) return;
    const key = a + '>' + b + '>' + k, o = agg.get(key);
    if (o) { o.w += w; o.n += 1; } else agg.set(key, { a, b, k, w, n: 1 });
  };
  for (const l of G.links) {
    const a = up(l.a);
    if (!a) continue;
    if (l.calls?.length) { for (const [ri] of l.calls) add(a, up('r:' + ri) || up(l.b), l.k, 1); }
    else add(a, up(l.b), l.k, l.w || 1);
  }
  // a link between a box and something inside it isn't drawn
  const inside = (a, b) => ancestors(b).slice(1).includes(a);
  const links = [...agg.values()].filter((l) => !inside(l.a, l.b) && !inside(l.b, l.a));
  const crumbs = [{ ref: null, label: G.project.name }, ...ancestors(root).reverse().map((r) => ({ ref: r, label: card(r).label, type: rec.get(r).type }))];
  return { root: root === 'root' ? null : card(root, parent(root)), crumbs, items, links };
}
const json = (res, v, code = 200) => { res.writeHead(code, { 'content-type': 'application/json' }); res.end(JSON.stringify(v)); };
const changed = (d) => { for (const t of tabs) t.write(`event: changed\ndata: ${JSON.stringify(d)}\n\n`); };
const body = (req) => new Promise((r) => { let s = ''; req.on('data', (c) => (s += c)); req.on('end', () => { try { r(JSON.parse(s || '{}')); } catch { r({}); } }); });
const delay = +(process.env.MOCK_DELAY_MS || 0);
http.createServer(async (req, res) => {
  const u = new URL(req.url, 'http://x');
  if (u.pathname === '/') { res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }); return res.end(fs.readFileSync(pageFile)); }
  if (u.pathname === '/__log') return json(res, { ...log, viewState: [...viewState], edits: [...edits], comments });
  if (u.pathname === '/__tree') return json(res, T);
  if (!u.pathname.startsWith('/api/')) { res.writeHead(404); return res.end(); }
  if (u.pathname !== '/api/meta' && req.headers['x-wallplan-token'] !== TOKEN) { log.bad.push(req.method + ' ' + u.pathname); return json(res, { error: 'bad token' }, 403); }
  if (delay) await new Promise((r) => setTimeout(r, delay));
  const p = u.pathname.slice(4);
  if (p === '/meta') return json(res, { hasGraph: true, schema: 'wallplan/graph@1', meta: { ...G.meta, view: { maxPerLevel: MAX } }, project: G.project, counts: { ...G.meta.counts, routes: G.routes.length, links: G.links.length },
    health: G.health || null, tour: G.tour || [], flows: G.flows || [], server: { wallplan: true, version: 'mock', engine: null, ask: false } });
  if (p === '/view' && req.method === 'POST') {
    const b = await body(req);
    const t0 = performance.now();
    const v = view(b.root || null, b.open || []);
    log.views.push({ root: b.root || null, open: (b.open || []).length, items: v?.items.length, links: v?.links.length, ms: +(performance.now() - t0).toFixed(1) });
    return v ? json(res, v) : json(res, { error: 'no such ref' }, 404);
  }
  if (p === '/view-state') {
    if (req.method === 'GET') { const r = u.searchParams.get('root') || null; return json(res, { root: r, open: viewState.get(r || 'root') || [] }); }
    const b = await body(req);
    viewState.set(b.root || 'root', (b.open || []).map(String));
    log.viewStates.push({ root: b.root || null, open: b.open });
    return json(res, { ok: true });
  }
  if (p === '/search') {
    const q = (u.searchParams.get('q') || '').toLowerCase();
    const out = [];
    for (const r of T) {
      if (r.type === 'root' || out.length >= 30) continue;
      const c = card(r.ref);
      if ((c.label + ' ' + c.summary + ' ' + (r.path || '')).toLowerCase().includes(q)) out.push({ ...c, parent: parent(r.ref) === 'root' ? null : parent(r.ref) });
    }
    return json(res, { results: out });
  }
  if (p === '/comments') {
    if (req.method === 'GET') return json(res, { comments: comments.filter((c) => !u.searchParams.get('ref') || c.ref === u.searchParams.get('ref')) });
    const b = await body(req);
    if (req.method === 'POST') { const c = { id: cid++, ref: b.ref, parent_id: b.parent_id ?? null, author: 'you', body: b.body, created_at: new Date().toISOString(), resolved_at: null }; comments.push(c); history.push(() => comments.splice(comments.indexOf(c), 1)); changed({ what: 'comments' }); return json(res, { comment: c }); }
    if (req.method === 'PATCH') { const c = comments.find((x) => x.id === b.id); c.resolved_at = b.resolved ? new Date().toISOString() : null; changed({}); return json(res, { comment: c }); }
    if (req.method === 'DELETE') { comments.splice(comments.findIndex((x) => x.id === b.id), 1); changed({}); return json(res, { ok: true }); }
  }
  if (p === '/edits') {
    if (req.method === 'GET') return json(res, { edits: [...edits].map(([k, value]) => ({ ref: k.split('|')[0], field: k.split('|').pop(), value })) });
    const b = await body(req);
    if (!rec.has(b.ref)) return json(res, { error: 'no such ref' }, 404);
    if (req.method === 'DELETE' && !b.field) { for (const k of [...edits.keys()]) if (k.startsWith(b.ref + '|')) edits.delete(k); changed({ what: 'edits' }); return json(res, { ok: true }); }
    const k = b.ref + '|' + b.field, before = edits.get(k);
    if (req.method === 'POST' && b.value) edits.set(k, b.value); else edits.delete(k);
    history.push(() => (before === undefined ? edits.delete(k) : edits.set(k, before)));
    changed({ what: 'edits' });
    return json(res, { ok: true, card: card(b.ref) });
  }
  if (p === '/positions') { const b = await body(req); positions.set(b.board + '|' + b.ref, { x: b.x, y: b.y }); history.push(() => positions.delete(b.board + '|' + b.ref)); changed({ what: 'positions' }); return json(res, { ok: true }); }
  if (p === '/undo') { const f = history.pop(); if (!f) return json(res, { ok: false, error: 'Nothing to undo' }); f(); changed({}); return json(res, { ok: true, undone: { action: 'edit.set' } }); }
  if (p === '/flows') return json(res, { flows: [] });
  if (p === '/health/dismissed') return json(res, { dismissed: [] });
  if (p === '/settings') return json(res, { value: null });
  if (p === '/history') return json(res, { history: [] });
  if (p === '/events') { res.writeHead(200, { 'content-type': 'text/event-stream' }); res.write('event: hello\ndata: {}\n\n'); tabs.add(res); req.on('close', () => tabs.delete(res)); return; }
  json(res, { error: 'unknown endpoint' }, 404);
}).listen(port, '127.0.0.1', () => console.log(`mock wallplan on http://127.0.0.1:${port} · ${G.files.length} files · ${T.length} tree items`));
