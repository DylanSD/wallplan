export async function load(url, context, next) {
  const r = await next(url, context);
  if (!url.endsWith('/scripts/lib/extract.mjs')) return r;
  let src = String(r.source);
  src = src.replace('export function extract(src, lang, filePath) {', 'function __extract(src, lang, filePath) {');
  src += `
import { appendFileSync as __append } from 'node:fs';
export function extract(src, lang, filePath) {
  if (process.env.CAPTURE) try { __append(process.env.CAPTURE, JSON.stringify({ src, lang, path: filePath }) + '\\n'); } catch {}
  return __extract(src, lang, filePath);
}
`;
  return { ...r, source: src, shortCircuit: true };
}
