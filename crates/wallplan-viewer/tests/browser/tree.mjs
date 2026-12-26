// A small stand-in for wallplan-build's tree (docs/rust/VIEW.md), for the browser tests: it builds the same shape of
// tree (parts > folders > files > endpoints, groups wherever a level holds more than maxPerLevel) from a graph, and
// makes up big graphs to test with. It is not the real grouping (that clusters by connections); only the shape matters.

/** A seeded random number generator, so a made-up map is the same every run. */
export function rng(seed = 1) {
  let s = seed >>> 0 || 1;
  return () => { s ^= s << 13; s >>>= 0; s ^= s >>> 17; s ^= s << 5; s >>>= 0; return s / 4294967296; };
}

const ROLES = [
  ['Apps people use', ['ui']],
  ['Behind the scenes', ['service', 'worker', 'library', 'feature', 'data', 'config']],
  ['Developer tools', ['script', 'test', 'infra']],
  ['Outside services', ['external']],
];

/** The tree records for a graph: [{ ref, parent, type, label, summary, order, files, loc, children }], parents first. */
export function buildTree(G, { maxPerLevel = 7 } = {}) {
  const max = maxPerLevel;
  const kids = new Map(); // ref -> [ref]
  const rec = new Map();  // ref -> record
  const add = (parent, r) => { rec.set(r.ref, { ...r, parent }); if (!kids.has(parent)) kids.set(parent, []); kids.get(parent).push(r.ref); };
  rec.set('root', { ref: 'root', type: 'root', parent: null, label: G.project?.name || 'Map' });
  const nodes = new Map(G.nodes.map((n) => [n.id, n]));
  for (const n of G.nodes) add(n.parent && nodes.has(n.parent) ? 'n:' + n.parent : 'root', { ref: 'n:' + n.id, type: n.kind === 'external' ? 'external' : 'node', label: n.label, summary: n.summary || '', kind: n.kind });
  const routesBy = new Map();
  (G.routes || []).forEach((r, i) => { if (!routesBy.has(r.f)) routesBy.set(r.f, []); routesBy.get(r.f).push(i); });
  const byNode = new Map();
  for (const f of G.files) { if (!byNode.has(f.n)) byNode.set(f.n, []); byNode.get(f.n).push(f); }
  for (const [nid, list] of byNode) {
    if (!nodes.has(nid)) continue;
    const owner = 'n:' + nid;
    // a folder trie of the part's files, single-child chains folded into one step
    const trie = { dirs: new Map(), files: [] };
    for (const f of list) {
      const segs = f.p.split('/'); segs.pop();
      let t = trie;
      for (const s of segs) { if (!t.dirs.has(s)) t.dirs.set(s, { dirs: new Map(), files: [] }); t = t.dirs.get(s); }
      t.files.push(f);
    }
    // skip the folders every file shares
    let top = trie, prefix = [];
    while (!top.files.length && top.dirs.size === 1) { const [k, v] = [...top.dirs][0]; prefix.push(k); top = v; }
    const emit = (t, parent, path) => {
      for (const [name, sub] of [...t.dirs].sort((a, b) => a[0].localeCompare(b[0]))) {
        let p = path ? path + '/' + name : name, s = sub;
        while (!s.files.length && s.dirs.size === 1) { const [k, v] = [...s.dirs][0]; p += '/' + k; s = v; }
        const ref = `d:${owner}|${p}`;
        add(parent, { ref, type: 'folder', label: p.split('/').slice(-2).join('/') + '/', summary: '', path: p });
        emit(s, ref, p);
      }
      for (const f of t.files.sort((a, b) => a.p.localeCompare(b.p))) {
        add(parent, { ref: 'f:' + f.p, type: 'file', label: f.name, summary: f.d || '', path: f.p, kind: f.l, loc: f.loc || 0 });
        for (const i of routesBy.get(f.p) || []) { const r = G.routes[i]; add('f:' + f.p, { ref: 'r:' + i, type: 'route', label: r.name || `${r.m} ${r.p}`, summary: r.d || '', path: r.p, kind: r.m }); }
      }
    };
    emit(top, owner, prefix.join('/'));
  }
  // top level: by role when there are too many parts
  const top = kids.get('root') || [];
  if (top.length > max) {
    const byRole = new Map();
    for (const r of top) {
      const kind = rec.get(r).kind || 'feature';
      const role = (ROLES.find(([, ks]) => ks.includes(kind)) || ['Other'])[0];
      if (!byRole.has(role)) byRole.set(role, []);
      byRole.get(role).push(r);
    }
    if (byRole.size > 1) {
      kids.set('root', []);
      for (const [role, list] of byRole) {
        if (list.length === 1) { kids.get('root').push(list[0]); continue; }
        const ref = `g:root|${list[0]}`;
        rec.set(ref, { ref, type: 'group', parent: 'root', label: role, summary: '' });
        kids.get('root').push(ref);
        kids.set(ref, list);
        for (const r of list) rec.get(r).parent = ref;
      }
    }
  }
  // any level with too many things: split into at most `max` groups of neighbours (by name), again inside as needed
  const fit = (parent) => {
    let list = kids.get(parent) || [];
    if (list.length > max) {
      const per = Math.ceil(list.length / max);
      const out = [];
      for (let i = 0; i < list.length; i += per) {
        const chunk = list.slice(i, i + per);
        if (chunk.length === 1) { out.push(chunk[0]); continue; }
        const ref = `g:${parent}|${chunk[0]}`;
        const a = rec.get(chunk[0]).label, b = rec.get(chunk[chunk.length - 1]).label;
        rec.set(ref, { ref, type: 'group', parent, label: `${a} … ${b}`.slice(0, 60), summary: `${chunk.length} things, from ${a} to ${b}` });
        kids.set(ref, chunk);
        for (const r of chunk) rec.get(r).parent = ref;
        out.push(ref);
      }
      kids.set(parent, out);
      list = out;
    }
    for (const k of list) fit(k);
  };
  fit('root');
  // sizes, bottom up
  const size = (ref) => {
    const r = rec.get(ref);
    let files = r.type === 'file' ? 1 : 0, loc = r.type === 'file' ? r.loc || 0 : 0;
    for (const k of kids.get(ref) || []) { const s = size(k); files += s.files; loc += s.loc; }
    r.files = files; r.loc = loc; r.children = (kids.get(ref) || []).length;
    if (r.type === 'group' && !r.summary) r.summary = `${files} files, ${loc} lines`;
    return { files, loc };
  };
  size('root');
  const out = [];
  const walk = (ref, order) => { const r = rec.get(ref); out.push({ ...r, order }); (kids.get(ref) || []).forEach((k, i) => walk(k, i)); };
  walk('root', 0);
  return out;
}

/** A made-up codebase: `files` files in nested folders across a few parts, imports mostly near each other, a web
 *  front end calling the API's endpoints. */
export function synthGraph({ files: nFiles = 3000, seed = 7, name = 'Synthetic shop' } = {}) {
  const R = rng(seed);
  const pick = (a) => a[Math.floor(R() * a.length)];
  const parts = [
    { id: 'web', label: 'Web app', kind: 'ui', share: 0.22 },
    { id: 'admin', label: 'Admin console', kind: 'ui', share: 0.08 },
    { id: 'api', label: 'API server', kind: 'service', share: 0.3 },
    { id: 'worker', label: 'Background jobs', kind: 'worker', share: 0.12 },
    { id: 'core', label: 'Shared core', kind: 'library', share: 0.16 },
    { id: 'db', label: 'Database layer', kind: 'data', share: 0.07 },
    { id: 'tools', label: 'Build scripts', kind: 'script', share: 0.03 },
    { id: 'tests', label: 'End-to-end tests', kind: 'test', share: 0.02 },
  ];
  const ext = [{ id: 'stripe', label: 'Stripe', kind: 'external' }, { id: 'sendgrid', label: 'SendGrid', kind: 'external' }];
  const words = ['orders', 'cart', 'billing', 'users', 'auth', 'search', 'catalog', 'reviews', 'shipping', 'tax', 'email', 'reports', 'admin', 'inventory', 'pricing', 'promos', 'gifts', 'returns', 'support', 'chat'];
  const kinds = ['components', 'hooks', 'routes', 'models', 'services', 'utils', 'views', 'handlers', 'jobs', 'schemas'];
  const nodes = [...parts.map((p) => ({ id: p.id, parent: null, label: p.label, kind: p.kind, summary: `The ${p.label.toLowerCase()}.`, paths: [p.id + '/**'] })), ...ext.map((e) => ({ id: e.id, parent: null, label: e.label, kind: e.kind, summary: `${e.label}, an outside service.` }))];
  const files = [], routes = [], links = [], paths = new Set();
  for (const p of parts) {
    const n = Math.max(3, Math.round(nFiles * p.share));
    for (let i = 0; i < n; i++) {
      const depth = 1 + Math.floor(R() * 3);
      const segs = [p.id, 'src'];
      for (let d = 0; d < depth; d++) segs.push(d === 0 ? pick(words) : d === 1 ? pick(kinds) : pick(words) + (Math.floor(R() * 3) || ''));
      const base = pick(words) + '-' + pick(kinds).replace(/s$/, '') + (i % 7);
      const path = segs.join('/') + '/' + base + '.ts';
      if (paths.has(path)) continue;
      paths.add(path);
      files.push({ p: path, n: p.id, l: 'typescript', loc: 20 + Math.floor(R() * 400), name: base.replace(/-/g, ' '), d: `Handles ${base.replace(/-/g, ' ')}.`, s: [] });
    }
  }
  const byPart = new Map();
  for (const f of files) { if (!byPart.has(f.n)) byPart.set(f.n, []); byPart.get(f.n).push(f); }
  for (const f of byPart.get('api') || []) if (f.p.includes('/routes/') && R() < 0.8) {
    const w = f.p.split('/')[2];
    for (const m of ['GET', 'POST']) routes.push({ f: f.p, m, p: `/api/${w}/${f.name.split(' ')[0]}${m === 'POST' ? '' : '/:id'}`, l: 3, h: null, name: `${m === 'GET' ? 'Get' : 'Create'} ${w}`, d: '' });
  }
  const dirOf = (p) => p.slice(0, p.lastIndexOf('/'));
  const near = new Map();
  for (const f of files) { const d = dirOf(dirOf(f.p)); if (!near.has(d)) near.set(d, []); near.get(d).push(f); }
  const seen = new Set();
  const link = (a, b, k, extra = {}) => { const key = a + '>' + b + '>' + k; if (a === b || seen.has(key)) return; seen.add(key); links.push({ a, b, k, w: 1, ...extra }); };
  const order = { web: ['core'], admin: ['core', 'web'], api: ['core', 'db'], worker: ['core', 'db', 'api'], core: [], db: ['core'], tools: ['core'], tests: ['web', 'api'] };
  for (const f of files) {
    const k = 2 + Math.floor(R() * 3);
    for (let i = 0; i < k; i++) {
      const r = R();
      const pool = r < 0.6 ? near.get(dirOf(dirOf(f.p))) : r < 0.85 ? byPart.get(f.n) : byPart.get(pick(order[f.n].length ? order[f.n] : [f.n]));
      const t = pool && pick(pool);
      if (t) link('f:' + f.p, 'f:' + t.p, 'import', { names: ['x'] });
    }
  }
  // the web app calls the API
  for (const f of (byPart.get('web') || []).filter(() => R() < 0.25)) {
    const ri = Math.floor(R() * routes.length);
    if (routes[ri]) link('f:' + f.p, 'f:' + routes[ri].f, 'http', { calls: [[ri, 10]] });
  }
  for (const f of (byPart.get('api') || []).filter((f) => f.p.includes('billing'))) link('f:' + f.p, 'n:stripe', 'http');
  for (const f of (byPart.get('worker') || []).filter((f) => f.p.includes('email'))) link('f:' + f.p, 'n:sendgrid', 'http');
  const loc = files.reduce((s, f) => s + f.loc, 0);
  const flowFiles = [byPart.get('web')?.[0], byPart.get('api')?.find((f) => f.p.includes('/routes/')), byPart.get('db')?.[0]].filter(Boolean);
  return {
    schema: 'wallplan/graph@1', compat: 'floorplan/graph@1',
    meta: { generatedAt: '2026-12-26T00:00:00Z', rootName: 'synthetic', root: '/code/synthetic', agent: 'none', repos: [], counts: { files: files.length, loc } },
    project: { name, summary: 'A made-up shop, for testing the map.', entrypoints: [] },
    nodes, files, routes, links,
    flows: [{ id: 'checkout', title: 'Checkout', description: 'From the cart to the database.', steps: flowFiles.map((f, i) => ({ ref: 'f:' + f.p, note: `step ${i + 1}` })) }],
    tour: [], screens: [],
  };
}
