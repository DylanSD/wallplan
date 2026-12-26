// Runs Floorplan's extract() over an NDJSON file of inputs and prints one result per line (parity/compare.mjs).
//   node js-extract.mjs inputs.ndjson > js.ndjson
import fs from 'node:fs';
const lib = new URL('../../../skills/floorplan/scripts/lib/extract.mjs', import.meta.url);
const { extract } = await import(lib);
let i = 0;
for (const line of fs.readFileSync(process.argv[2], 'utf8').split('\n')) {
  if (!line) continue;
  const v = JSON.parse(line);
  const src = v.src ?? (() => { try { return fs.readFileSync(v.file, 'utf8'); } catch { return ''; } })();
  const t = performance.now();
  let r;
  try { r = extract(src, v.lang, v.path); } catch (e) { r = { error: String(e) }; }
  r._ms = performance.now() - t;
  r._i = i++;
  if (r.typeRefs instanceof Set) r.typeRefs = [...r.typeRefs];
  process.stdout.write(JSON.stringify(r) + '\n');
}
