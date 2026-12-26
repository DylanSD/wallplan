// Builds a parity corpus (NDJSON of { file, lang, path }) from directories, at most N files per language.
//   node corpus.mjs N dir... > corpus.ndjson
import fs from 'node:fs';
import path from 'node:path';
const EXT = { py: 'python', js: 'javascript', jsx: 'javascript', mjs: 'javascript', cjs: 'javascript', ts: 'typescript', tsx: 'typescript', mts: 'typescript',
  go: 'go', rs: 'rust', java: 'java', kt: 'kotlin', kts: 'kotlin', scala: 'scala', groovy: 'groovy', cs: 'csharp', swift: 'swift', rb: 'ruby', php: 'php',
  liquid: 'liquid', c: 'c', h: 'c', cpp: 'cpp', cc: 'cpp', hpp: 'cpp', css: 'css', scss: 'css', dart: 'dart', vue: 'vue', svelte: 'svelte' };
const SKIP = /^(node_modules|target|\.git|dist|build|vendor|\.venv|venv|__pycache__|\.next|out|bin|obj)$/;
const [n, ...dirs] = process.argv.slice(2);
const max = Number(n) || 200;
const count = {};
function* walk(dir, depth = 0) {
  if (depth > 12) return;
  let ents = [];
  try { ents = fs.readdirSync(dir, { withFileTypes: true }); } catch { return; }
  for (const e of ents) {
    if (e.isSymbolicLink()) continue;
    const p = path.join(dir, e.name);
    if (e.isDirectory()) { if (!SKIP.test(e.name)) yield* walk(p, depth + 1); }
    else yield p;
  }
}
for (const d of dirs) for (const f of walk(d)) {
  const lang = EXT[path.extname(f).slice(1).toLowerCase()];
  if (!lang || (count[lang] || 0) >= max) continue;
  let size = 0;
  try { size = fs.statSync(f).size; } catch { continue; }
  if (size > 1_000_000) continue;
  count[lang] = (count[lang] || 0) + 1;
  process.stdout.write(JSON.stringify({ file: f, lang, path: path.relative(d, f) }) + '\n');
}
process.stderr.write(JSON.stringify(count) + '\n');
