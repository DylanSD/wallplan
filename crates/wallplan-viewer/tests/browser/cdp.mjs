// A tiny Chrome DevTools Protocol driver: headless Chrome, one page, no npm packages (Node's own fetch and WebSocket).
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

export const CHROME = process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export async function launch({ width = 1500, height = 950, tmp = os.tmpdir() } = {}) {
  const port = 9300 + Math.floor(Math.random() * 600);
  const dir = fs.mkdtempSync(path.join(tmp, 'chrome-'));
  const chrome = spawn(CHROME, ['--headless=new', `--remote-debugging-port=${port}`, `--user-data-dir=${dir}`, '--no-first-run', '--no-default-browser-check',
    `--window-size=${width},${height}`, '--allow-file-access-from-files', 'about:blank'], { stdio: 'ignore' });
  let ws;
  for (let i = 0; i < 80 && !ws; i++) {
    try { const t = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json(); const p = t.find((x) => x.type === 'page'); if (p) ws = new WebSocket(p.webSocketDebuggerUrl); } catch {}
    if (!ws) await sleep(150);
  }
  if (!ws) throw new Error('Chrome did not start');
  await new Promise((r, j) => { ws.addEventListener('open', r); ws.addEventListener('error', j); });
  let id = 0;
  const pending = new Map(), logs = [], errors = [];
  ws.addEventListener('message', (m) => {
    const d = JSON.parse(m.data);
    if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); }
    if (d.method === 'Runtime.consoleAPICalled') {
      const text = d.params.args.map((a) => a.value ?? a.description).join(' ');
      logs.push(`console.${d.params.type}: ${text}`);
      if (d.params.type === 'error' || d.params.type === 'assert') errors.push(text);
    }
    if (d.method === 'Runtime.exceptionThrown') { const t = d.params.exceptionDetails.exception?.description || d.params.exceptionDetails.text; logs.push('EXCEPTION: ' + t); errors.push(t); }
    if (d.method === 'Log.entryAdded') { logs.push(`log.${d.params.entry.level}: ${d.params.entry.text} ${d.params.entry.url || ''}`); if (d.params.entry.level === 'error') errors.push(d.params.entry.text); }
  });
  const send = (method, params = {}) => new Promise((r) => { const i = ++id; pending.set(i, r); ws.send(JSON.stringify({ id: i, method, params })); });
  await send('Runtime.enable'); await send('Log.enable'); await send('Page.enable');
  await send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false });
  const page = {
    logs, errors, send,
    async navigate(url) { await send('Page.navigate', { url }); },
    async reload() { await send('Page.reload', { ignoreCache: true }); },
    /** Evaluates an expression (awaiting a promise); throws when the page throws. */
    async eval(expr) {
      const r = await send('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true });
      if (r.result?.exceptionDetails) throw new Error('page: ' + (r.result.exceptionDetails.exception?.description || r.result.exceptionDetails.text));
      return r.result?.result?.value;
    },
    async waitFor(expr, { timeout = 15000, every = 50 } = {}) {
      const t0 = Date.now();
      for (;;) {
        let v; try { v = await page.eval(expr); } catch { v = null; }
        if (v) return v;
        if (Date.now() - t0 > timeout) throw new Error('timed out waiting for: ' + expr);
        await sleep(every);
      }
    },
    async mouse(type, x, y, clickCount = 1) {
      const moving = type === 'mouseMoved';
      await send('Input.dispatchMouseEvent', { type, x, y, button: moving ? 'none' : 'left', buttons: type === 'mousePressed' ? 1 : 0, clickCount: moving ? 0 : clickCount });
    },
    async click(x, y) { await page.mouse('mouseMoved', x, y); await page.mouse('mousePressed', x, y, 1); await page.mouse('mouseReleased', x, y, 1); },
    async dblclick(x, y) { await page.click(x, y); await page.mouse('mousePressed', x, y, 2); await page.mouse('mouseReleased', x, y, 2); },
    async key(key) {
      const K = { ' ': ['Space', 32, ' '], Enter: ['Enter', 13, '\r'], Backspace: ['Backspace', 8, ''], Escape: ['Escape', 27, ''], '/': ['Slash', 191, '/'],
        ArrowLeft: ['ArrowLeft', 37, ''], ArrowUp: ['ArrowUp', 38, ''], ArrowRight: ['ArrowRight', 39, ''], ArrowDown: ['ArrowDown', 40, ''] }[key];
      const [code, vk, text] = K || [key.length === 1 ? 'Key' + key.toUpperCase() : key, key.toUpperCase().charCodeAt(0), key.length === 1 ? key : ''];
      await send('Input.dispatchKeyEvent', { type: text ? 'keyDown' : 'rawKeyDown', key, code, windowsVirtualKeyCode: vk, ...(text ? { text } : {}) });
      await send('Input.dispatchKeyEvent', { type: 'keyUp', key, code, windowsVirtualKeyCode: vk });
    },
    async type(text) { for (const ch of text) await send('Input.insertText', { text: ch }); },
    async screenshot(file) { const r = await send('Page.captureScreenshot', { format: 'png' }); fs.mkdirSync(path.dirname(file), { recursive: true }); fs.writeFileSync(file, Buffer.from(r.result.data, 'base64')); return file; },
    async close() { try { ws.close(); } catch {} chrome.kill(); await sleep(300); try { fs.rmSync(dir, { recursive: true, force: true }); } catch {} },
  };
  return page;
}
