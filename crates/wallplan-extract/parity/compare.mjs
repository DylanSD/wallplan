// Compares Floorplan's extract() with wallplan's on the same inputs, per language / framework.
//   node compare.mjs inputs.ndjson js.ndjson rust.ndjson [details.ndjson]
// Imports compare spec, names, dynamic and reexport (not lines: Floorplan reports an import's line as the
// line before it whenever the statement follows a line break, and a Go import block's line for each spec).
import fs from 'node:fs';
const [inp, jsf, rsf, det] = process.argv.slice(2);
const read = (f) => fs.readFileSync(f, 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l));
const inputs = read(inp), js = read(jsf), rs = read(rsf);
const byI = (a) => { const m = new Map(); for (const x of a) m.set(x._i, x); return m; };
const J = byI(js), R = byI(rs);
const ms = (arr) => arr.map((x) => JSON.stringify(x)).sort();
const key = {
  imports: (r) => ms((r.imports || []).filter((i) => !i.implicit).map((i) => [i.spec, [...(i.names || [])].sort(), !!i.dynamic, !!i.reexport])),
  symbols: (r) => ms((r.symbols || []).map((s) => [s.name, s.kind, s.line, !!s.default])),
  routes: (r) => ms((r.routes || []).map((x) => [x.method, x.path, x.line, x.handler ?? null, x.var ?? null, x.framework ?? null])),
  calls: (r) => ms([...(r.calls || []).map((c) => [c.method ?? null, c.path, c.line]), ...(r.hosts || []).map((h) => ['host', h.host, h.line])]),
  docs: (r) => ms([r.doc ?? null, ...(r.symbols || []).map((s) => s.doc ?? null), ...(r.routes || []).map((x) => x.doc ?? null)].filter(Boolean)),
  mounts: (r) => ms((r.mounts || []).map((m) => [m.prefix, m.spec ?? null, m.var ?? null, m.on ?? null, m.line, m.mw ?? [], !!m.call, m.via ?? null])),
};
const FW_DEFAULT = { javascript: 'express/koa/hono/fastify', typescript: 'express/koa/hono/fastify', python: 'flask/fastapi', go: 'go-http/gin/echo/chi', rust: 'axum/actix', java: 'spring', kotlin: 'spring' };
const rows = new Map();
const details = [];
let worstMs = { js: 0, rs: 0 };
for (const [i, inv] of inputs.entries()) {
  const a = J.get(i), b = R.get(i);
  if (!a || !b || a.error) continue;
  const fws = [...new Set((a.routes || []).map((r) => r.framework || FW_DEFAULT[inv.lang] || 'routes'))];
  const cats = [`${inv.lang}`, ...fws.map((f) => `${inv.lang} / ${f}`)];
  worstMs.js = Math.max(worstMs.js, a._ms); worstMs.rs = Math.max(worstMs.rs, b._ms);
  const res = {};
  for (const [k, f] of Object.entries(key)) res[k] = JSON.stringify(f(a)) === JSON.stringify(f(b));
  for (const c of cats) {
    const row = rows.get(c) || { files: 0, ...Object.fromEntries(Object.keys(key).map((k) => [k, 0])) };
    row.files++;
    for (const k of Object.keys(key)) if (res[k]) row[k]++;
    rows.set(c, row);
  }
  const bad = Object.keys(key).filter((k) => !res[k]);
  if (bad.length && det) details.push({ i, lang: inv.lang, path: inv.path, file: inv.file, bad, ...Object.fromEntries(bad.map((k) => [k, { js: key[k](a), rs: key[k](b) }])) });
}
const cols = Object.keys(key);
console.log(`| language / framework | files | ${cols.join(' | ')} |`);
console.log(`|---|---|${cols.map(() => '---').join('|')}|`);
for (const [c, r] of [...rows.entries()].sort()) console.log(`| ${c} | ${r.files} | ${cols.map((k) => r[k]).join(' | ')} |`);
console.log(`\nslowest file: js ${worstMs.js.toFixed(0)} ms, rust ${worstMs.rs.toFixed(0)} ms`);
if (det) fs.writeFileSync(det, details.map((d) => JSON.stringify(d)).join('\n') + '\n');
