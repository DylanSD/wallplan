/* wallplan: the page's link to its own local server (live mode, window.WALLPLAN_BOOT.server === true).
 * Every /api request carries the token header x-wallplan-token, including the ones the add-ons make with plain
 * fetch(). Server-Sent Events are read with fetch() too (EventSource can't send a header), so the token never
 * goes in an address. Self-contained pages (server false) make no requests at all: their policy forbids it. */
(() => {
  'use strict';
  const BOOT = window.WALLPLAN_BOOT && typeof window.WALLPLAN_BOOT === 'object' ? window.WALLPLAN_BOOT : { server: false };
  const LIVE = BOOT.server === true;
  // the API's base path: only a plain local path is accepted
  const BASE = typeof BOOT.api === 'string' && /^\/[A-Za-z0-9/_-]*$/.test(BOOT.api) ? BOOT.api.replace(/\/+$/, '') || '/api' : '/api';
  const TOKEN = LIVE && typeof BOOT.token === 'string' ? BOOT.token : '';
  const isApi = (u) => {
    try { const x = new URL(u, location.href); return x.origin === location.origin && (x.pathname === BASE || x.pathname.startsWith(BASE + '/')); } catch { return false; }
  };

  if (LIVE && typeof window.fetch === 'function') {
    const raw = window.fetch.bind(window);
    window.fetch = (input, init) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input && input.url;
      if (!url || !isApi(url)) return raw(input, init);
      const opts = { ...(init || {}) };
      const h = new Headers(opts.headers || (input instanceof Request ? input.headers : undefined) || undefined);
      if (TOKEN) h.set('x-wallplan-token', TOKEN);
      opts.headers = h;
      return raw(input, opts);
    };
    // the add-ons written for Floorplan (health dismissals, export, flows) look for this
    window.FLOORPLAN_SERVER = Object.freeze({ token: TOKEN, cli: !!BOOT.engine, engine: BOOT.engine || null, model: BOOT.model || null, editor: BOOT.editor || null, version: BOOT.version || null, change: false });
  }

  class ApiError extends Error {
    constructor(message, status, data) { super(message); this.status = status; this.data = data; }
  }
  /** JSON in, JSON out. Throws ApiError with the server's message when it says no. */
  async function api(method, path, body, { signal } = {}) {
    if (!LIVE) throw new ApiError('This copy of the map is not connected to a wallplan server.', 0, null);
    const hasBody = body !== undefined && method !== 'GET';
    const res = await fetch(BASE + path, {
      method, signal, cache: 'no-store',
      headers: { accept: 'application/json', ...(hasBody ? { 'content-type': 'application/json' } : {}) },
      ...(hasBody ? { body: JSON.stringify(body) } : {}),
    });
    const text = await res.text();
    let data = null;
    if (text) { try { data = JSON.parse(text); } catch { data = { error: text.slice(0, 300) }; } }
    if (!res.ok) {
      const msg = data && (typeof data.error === 'string' ? data.error : data.error?.message || data.message);
      throw new ApiError(msg || `the server answered ${res.status}`, res.status, data);
    }
    return data;
  }

  /** Reads a text/event-stream response, calling onEvent(name, data) per event (data parsed as JSON when it is). */
  async function sse(path, { method = 'GET', body, signal, onEvent } = {}) {
    if (!LIVE) throw new ApiError('This copy of the map is not connected to a wallplan server.', 0, null);
    const hasBody = body !== undefined && method !== 'GET';
    const res = await fetch(BASE + path, {
      method, signal, cache: 'no-store',
      headers: { accept: 'text/event-stream', ...(hasBody ? { 'content-type': 'application/json' } : {}) },
      ...(hasBody ? { body: JSON.stringify(body) } : {}),
    });
    if (!res.ok || !res.body) {
      let msg = '';
      try { const t = await res.text(); try { const j = JSON.parse(t); msg = typeof j.error === 'string' ? j.error : j.error?.message || j.message || ''; } catch { msg = t.slice(0, 200); } } catch {}
      throw new ApiError(msg || `the server answered ${res.status}`, res.status, null);
    }
    const reader = res.body.getReader(), dec = new TextDecoder();
    let buf = '';
    const flush = (block) => {
      let ev = 'message';
      const data = [];
      for (const line of block.split('\n')) {
        if (!line || line.startsWith(':')) continue;
        const c = line.indexOf(':');
        const k = c < 0 ? line : line.slice(0, c);
        let v = c < 0 ? '' : line.slice(c + 1);
        if (v.startsWith(' ')) v = v.slice(1);
        if (k === 'event') ev = v; else if (k === 'data') data.push(v);
      }
      if (!data.length) return;
      const text = data.join('\n');
      let parsed = text;
      try { parsed = JSON.parse(text); } catch {}
      try { onEvent?.(ev, parsed); } catch (e) { console.error('wallplan event handler', e); }
    };
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buf += dec.decode(value, { stream: true });
      if (buf.includes('\r')) buf = buf.replace(/\r\n?/g, '\n');
      let i;
      while ((i = buf.indexOf('\n\n')) >= 0) { const block = buf.slice(0, i); buf = buf.slice(i + 2); flush(block); }
    }
    buf += dec.decode();
    if (buf.trim()) flush(buf);
  }

  /** GET /api/events for as long as the page is open: reconnects after a drop, slowing down while the server is away. */
  function events(onEvent) {
    if (!LIVE) return () => {};
    let stopped = false, ctl = null, wait = 1000;
    const loop = async () => {
      while (!stopped) {
        ctl = new AbortController();
        const t0 = Date.now();
        try { await sse('/events', { signal: ctl.signal, onEvent }); } catch (e) {
          if (stopped) return;
          // a server that restarted has a new token: this tab can't talk to it any more, so reload once it answers
          if (e && (e.status === 401 || e.status === 403)) {
            try { const r = await fetch(location.href, { cache: 'no-store' }); if (r.ok) { location.reload(); return; } } catch {}
          }
        }
        if (stopped) return;
        wait = Date.now() - t0 > 30000 ? 1000 : Math.min(wait * 2, 15000);
        await new Promise((ok) => setTimeout(ok, wait));
      }
    };
    loop();
    return () => { stopped = true; ctl?.abort(); };
  }

  window.Wallplan = Object.freeze({ BOOT: Object.freeze({ ...BOOT, token: undefined }), LIVE, base: BASE, api, sse, events, ApiError });
})();
