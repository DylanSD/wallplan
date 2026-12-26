// Runs the grouped-view browser suite against every kind of page:
//
//   node run.mjs [--out <dir>] [--files <n>] [--only mock,export] [--real <url>]
//
//   mock    the live viewer against mock-server.mjs (a stand-in for `wallplan serve`)
//   export  the self-contained page, with a synthetic graph and its tree inlined (lifts links in the page)
//   real    a running `wallplan serve` (pass its URL with the token, e.g. http://127.0.0.1:7777/?t=…)
//
// Pages are written with `cargo run -p wallplan-viewer --example render_page`. Screenshots and a summary.json
// go to --out (default: a fresh folder under the system temp dir). Exits non-zero if any check fails.
import { spawn, execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { runSuite } from './grouped-view.test.mjs';
import { buildTree, synthGraph } from './tree.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const arg = (k, d) => { const i = process.argv.indexOf(k); return i > 0 ? process.argv[i + 1] : d; };
const out = path.resolve(arg('--out', fs.mkdtempSync(path.join(os.tmpdir(), 'wallplan-browser-'))));
const files = +arg('--files', 1500);
const real = arg('--real', null);
const only = new Set((arg('--only', real ? 'mock,export,real' : 'mock,export')).split(','));
if (real) only.add('real');
fs.mkdirSync(out, { recursive: true });

const renderPage = (...a) => execFileSync('cargo', ['run', '-q', '-p', 'wallplan-viewer', '--example', 'render_page', '--', ...a], { cwd: here, stdio: 'inherit' });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const runs = [];

if (only.has('mock')) {
  const token = 't0k-' + Math.random().toString(36).slice(2, 8), port = 8700 + Math.floor(Math.random() * 200);
  const page = path.join(out, 'live.html');
  renderPage('live', page, token);
  const srv = spawn(process.execPath, [path.join(here, 'mock-server.mjs'), page, token, String(port), `synth:${files}`], { stdio: ['ignore', 'pipe', 'inherit'] });
  await new Promise((ok, bad) => { srv.stdout.once('data', ok); srv.once('exit', (c) => bad(new Error('mock server exited ' + c))); });
  try { runs.push(await runSuite({ url: `http://127.0.0.1:${port}/#tour=0`, shots: out, name: 'mock', live: true, tmp: out })); }
  finally { srv.kill(); }
}

if (only.has('export')) {
  const G = synthGraph({ files });
  G.tree = buildTree(G, { maxPerLevel: 7 });
  G.meta = { ...(G.meta || {}), view: { maxPerLevel: 7 } };
  const gj = path.join(out, 'graph.json'), page = path.join(out, 'export.html');
  fs.writeFileSync(gj, JSON.stringify(G));
  renderPage('export', gj, page);
  runs.push(await runSuite({ url: `file://${page}#tour=0`, shots: out, name: 'export', live: false, tmp: out }));
}

if (only.has('real') && real) {
  const u = new URL(real); u.hash = 'tour=0';
  runs.push(await runSuite({ url: u.href, shots: out, name: 'real', live: true, tmp: out }));
}

const summary = runs.map((r) => ({ name: r.name, failed: r.failed, checks: r.results.length, timings: r.timings, notes: r.notes }));
fs.writeFileSync(path.join(out, 'summary.json'), JSON.stringify(summary, null, 1));
for (const r of summary) console.log(`${r.failed ? 'FAIL' : 'ok  '} ${r.name}: ${r.checks - r.failed}/${r.checks} checks passed`);
console.log(`screenshots and summary.json in ${out}`);
await sleep(50);
process.exit(summary.some((r) => r.failed) ? 1 : 0);
