// Dump Floorplan's own extract() output for a list of files, one JSON line each, so the Rust scan can be run
// on exactly the facts the Node original works from (tests/parity.rs).
// usage: node js_facts.mjs <root> <list.json: [[path, lang], ...]> <extract.mjs> <out.ndjson>
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const [, , root, listFile, extractPath, outFile] = process.argv;
const { extract } = await import(pathToFileURL(extractPath).href);
const list = JSON.parse(fs.readFileSync(listFile, 'utf8'));
const fd = fs.openSync(outFile, 'w');
const plain = (k, v) => (v instanceof Set ? [...v] : v);
for (const [p, lang] of list) {
  let r;
  try {
    r = extract(fs.readFileSync(path.join(root, p), 'utf8'), lang, p);
  } catch (e) {
    r = { error: String(e?.message || e) };
  }
  fs.writeSync(fd, JSON.stringify({ p, f: r }, plain) + '\n');
}
fs.closeSync(fd);
