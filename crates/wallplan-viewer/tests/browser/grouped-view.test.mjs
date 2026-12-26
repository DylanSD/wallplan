// Browser tests for the grouped view (docs/rust/VIEW.md), driven over the DevTools protocol.
//
//   node grouped-view.test.mjs <page url> <screenshot dir> <name> [--live]
//
// Runs one suite against one page (the mock server, a self-contained export, or a real `wallplan serve`), saves
// screenshots as <dir>/<name>-*.png, prints a line per check and a JSON summary (with timings) at the end, and exits
// non-zero when a check fails. run.mjs runs it against every kind of page.
import { launch } from './cdp.mjs';

const MAX = 7;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export async function runSuite({ url, shots, name, live, tmp }) {
  const page = await launch({ tmp });
  const results = [], timings = {}, notes = [];
  const check = (label, ok, detail = '') => { results.push({ label, ok: !!ok, detail }); console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}: ${label}${detail ? ' · ' + detail : ''}`); };
  const shot = async (what) => { const f = `${shots}/${name}-${what}.png`; await page.screenshot(f); return f; };
  const E = (expr) => page.eval(expr);
  // a hook in the page: counts finished layouts (after their animation) and remembers when input arrived
  const HOOK = `(() => { if (window.__T) return true; const T = window.__T = { n: 0, marks: [], t0: 0 };
    Floorplan.on('layout', (p) => { T.n++; T.marks.push({ p, at: performance.now(), t0: T.t0 }); });
    for (const k of ['pointerdown', 'keydown']) addEventListener(k, () => { T.t0 = performance.now(); }, true);
    T.rects = () => Floorplan.state.layout.children.map((c) => ({ id: c.id, x: c.x, y: c.y, w: c.width, h: c.height, box: !!c.box, depth: c.depth, parent: c.parent }));
    T.el = (id) => { const g = Floorplan.state.chipEls.get(id); return g && (g.querySelector('.tbh') || g.querySelector('.card')); };
    T.center = (sel, id) => { const g = Floorplan.state.chipEls.get(id); const e = g && (sel ? g.querySelector(sel) : (g.querySelector('.tbh') || g.querySelector('.card'))); if (!e) return null; const r = e.getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2, w: r.width, h: r.height }; };
    T.onScreen = (id) => { const e = T.el(id); if (!e) return false; const r = e.getBoundingClientRect(); return r.width > 4 && r.right > 0 && r.bottom > 0 && r.left < innerWidth && r.top < innerHeight; };
    return true; })()`;
  const ready = async () => {
    await page.waitFor(`window.Floorplan && Floorplan.tree && Floorplan.state.layout && Floorplan.state.perf && Floorplan.state.perf.settled != null`, { timeout: 30000 });
    await E(HOOK);
  };
  /** Does something, waits for the layout it causes to finish, returns that layout's timing (from the input). */
  const act = async (fn, what) => {
    const n = await E('__T.n');
    await fn();
    await page.waitFor(`__T.n > ${n}`, { timeout: 20000 });
    await sleep(60);
    const m = await E('__T.marks[__T.marks.length - 1]');
    const t = { settled: +(m.at - m.t0).toFixed(1), drawn: +(m.at - m.p.settled + m.p.drawn - m.t0).toFixed(1), fetch: m.p.fetch, layout: m.p.layout, cards: m.p.cards, edges: m.p.edges };
    if (what) (timings[what] ||= []).push(t);
    return t;
  };
  const clickXp = async (id) => {
    let c = await E(`__T.center('[data-xp]', ${JSON.stringify(id)})`);
    if (!c) throw new Error('no open toggle on ' + id);
    // somewhere a person can click: not under the details panel or off the screen (they would pan to it)
    if (!(await freeAt(c))) {
      await E(`Floorplan.tree.show(${JSON.stringify(id)})`); await sleep(700);
      c = await E(`__T.center('[data-xp]', ${JSON.stringify(id)})`);
    }
    await page.click(c.x, c.y);
  };
  const freeAt = (c) => E(`(() => { const a = Floorplan.freeArea(), r = document.getElementById('svg').getBoundingClientRect(); return ${c.x} > a.x + r.left && ${c.x} < a.x + a.w + r.left && ${c.y} > a.y + r.top && ${c.y} < a.y + a.h + r.top; })()`);
  const view = () => E(`(() => { const v = Floorplan.state.view; return { root: v.container, items: v.items, boxes: [...v.boxes], edges: v.edges.map((e) => ({ a: e.a, b: e.b, k: e.k, w: e.w, n: e.n })) }; })()`);
  const perBox = (v) => { const m = new Map(); for (const it of v.items) m.set(it.parent, (m.get(it.parent) || 0) + 1); return Math.max(0, ...m.values()); };
  const moved = (before, after, ids) => Math.max(0, ...ids.map((id) => { const a = before.find((r) => r.id === id), b = after.find((r) => r.id === id); return a && b ? Math.hypot(a.x - b.x, a.y - b.y) : 1e9; }));
  const expandableTop = async (v, prefer) => E(`(() => { const ids = ${JSON.stringify(v.items.filter((x) => x.depth === 0).map((x) => x.id))}.filter((id) => Floorplan.tree.expandable(id));
    const want = ${JSON.stringify(prefer || null)}; return (want && ids.find((id) => Floorplan.info(id).type === want)) || ids[0] || null; })()`);
  const childOf = (id, prefer) => E(`(() => { const ids = Floorplan.state.view.items.filter((x) => x.parent === ${JSON.stringify(id)}).map((x) => x.id).filter((x) => Floorplan.tree.expandable(x));
    const want = ${JSON.stringify(prefer || null)}; return (want && ids.find((x) => Floorplan.info(x).type !== want)) || ids[0] || null; })()`);

  try {
    await page.navigate(url);
    await ready();
    // start from nothing open, at the top
    if (await E(`Floorplan.state.container !== 'root'`)) { await act(() => E(`Floorplan.go('root')`)); }
    if (await E(`Floorplan.state.open.size > 0`)) { await act(() => E(`Floorplan.tree.setOpen([])`)); await E('Floorplan.tree.flush()'); }
    await E(`Floorplan.select(null)`);
    await sleep(300);

    // 1. the top level: a few cards
    let v = await view();
    const top = v.items.filter((x) => x.depth === 0);
    const domCards = await E(`document.querySelectorAll('#viewport g.node:not(.leaving)').length`);
    check('top level shows at most 7 cards', top.length >= 2 && top.length <= MAX && domCards <= MAX, `${top.length} cards (${domCards} drawn), ${v.edges.length} lines`);
    const groups = await E(`[...document.querySelectorAll('#viewport .card.group')].map((c) => c.querySelector('.foot .meta')?.textContent || '')`);
    check('groups look distinct and show their count', groups.length === 0 || groups.every((t) => /inside/.test(t)), groups.length ? `${groups.length} group cards, e.g. “${groups[0]}”` : 'no group on the top level');
    notes.push(`top level: ${top.map((x) => x.id).join(', ')}`);
    await shot('1-top');

    // 2. zoom in (double click) and out (Backspace), with crumbs
    const Z = await expandableTop(v);
    const zc = await E(`__T.center(null, ${JSON.stringify(Z)})`);
    await act(() => page.dblclick(zc.x, zc.y), 'zoom in');
    let crumbs = await E(`[...document.querySelectorAll('#crumbs button')].map((b) => b.textContent)`);
    v = await view();
    check('double click zooms into a card', (await E('Floorplan.state.container')) === Z && v.items.every((x) => x.depth === 0) && v.items.length <= MAX, `${Z}: ${v.items.length} cards inside`);
    check('crumbs show where you are', crumbs.length >= 2 && crumbs[crumbs.length - 1] === (await E(`Floorplan.info(${JSON.stringify(Z)}).name`)), crumbs.join(' / '));
    await shot('2-zoomed-in');
    await act(() => page.key('Backspace'), 'zoom out');
    crumbs = await E(`[...document.querySelectorAll('#crumbs button')].map((b) => b.textContent)`);
    check('Backspace zooms back out', (await E('Floorplan.state.container')) === 'root' && crumbs.length === 1, crumbs.join(' / '));
    await E(`Floorplan.select(null)`);

    // 3. expand in place, three levels deep; lines re-lift; the rest of the board stays put and on screen
    v = await view();
    const before = await E('__T.rects()');
    const A = await expandableTop(v, 'node') || Z;
    const topIds = v.items.filter((x) => x.depth === 0).map((x) => x.id);
    const others = topIds.filter((x) => x !== A);
    const touching = v.edges.filter((e) => e.a === A || e.b === A);
    const tA = await act(() => clickXp(A), 'expand');
    let v1 = await view();
    const inA = (id) => { for (let p = v1.items.find((x) => x.id === id)?.parent; p; p = v1.items.find((x) => x.id === p)?.parent) if (p === A) return true; return false; };
    // every line that touched A now ends on what's inside A, with the same weight in all
    let relifted = 0, conserved = true;
    const others1 = new Set(touching.map((e) => (e.a === A ? e.b : e.a)));
    for (const X of others1) {
      const w0 = touching.filter((e) => e.a === X || e.b === X).reduce((s, e) => s + e.w, 0);
      const now = v1.edges.filter((e) => (e.a === X && inA(e.b)) || (e.b === X && inA(e.a)));
      const w1 = now.reduce((s, e) => s + e.w, 0);
      if (now.length) relifted++;
      if (w0 !== w1) conserved = false;
    }
    const stillA = v1.edges.filter((e) => (e.a === A || e.b === A)).length;
    check('a line to a closed card goes to its child once the card opens', touching.length === 0 || (relifted > 0 && conserved), touching.length ? `${touching.length} lines touched ${A}; ${relifted}/${others1.size} neighbours now reach inside it, weights kept: ${conserved}; ${stillA} still end on the box itself` : `${A} had no lines (nothing to re-lift)`);
    const B = await childOf(A);
    let tB = null, tC = null, C = null;
    if (B) { tB = await act(() => clickXp(B), 'expand'); C = await childOf(B); if (C) tC = await act(() => clickXp(C), 'expand'); }
    v1 = await view();
    const depth = Math.max(...v1.items.map((x) => x.depth));
    const after = await E('__T.rects()');
    const visibleOthers = await E(`${JSON.stringify(others)}.filter((id) => __T.onScreen(id)).length`);
    check('expand in place goes three levels deep', depth >= 2 && v1.boxes.includes(A) && (!B || v1.boxes.includes(B)) && (!C || v1.boxes.includes(C)), `opened ${[A, B, C].filter(Boolean).join(' > ')}; deepest card at depth ${depth}`);
    check('no box holds more than 7 cards', perBox(v1) <= MAX, `largest: ${perBox(v1)}; ${v1.items.length} cards on screen, ${v1.edges.length} lines`);
    const overlap = await E(`(() => { const L = Floorplan.state.layout.children.filter((c) => c.depth === 0); let n = 0; for (let i = 0; i < L.length; i++) for (let j = i + 1; j < L.length; j++) { const a = L[i], b = L[j]; if (a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height) n++; } return n; })()`);
    const onBoard = await E(`${JSON.stringify(others)}.filter((id) => Floorplan.state.layout.children.some((c) => c.id === id)).length`);
    check('the rest of the board stays on the board, out of the way', onBoard === others.length && overlap === 0, `${onBoard}/${others.length} other top-level cards still there, ${overlap} overlaps; ${visibleOthers} on screen at a readable zoom`);
    // names stay readable: the camera doesn't zoom out past about 11 px names to show everything
    const label = await E(`(() => { const k = Floorplan.state.t.k, r = document.getElementById('svg').getBoundingClientRect(); const ts = [...document.querySelectorAll('#svg .node .title, #svg .tbh b')].filter((t) => { const b = t.getBoundingClientRect(); return b.width > 0 && b.right > r.left && b.left < r.right && b.bottom > r.top && b.top < r.bottom; }); return { n: ts.length, min: Math.min(...ts.map((t) => parseFloat(getComputedStyle(t).fontSize) * k)), k }; })()`);
    check('names stay readable three deep (at least 10.5 px)', label.n > 0 && label.min >= 10.5, `smallest name on screen ${label.min.toFixed(1)} px at zoom ${label.k.toFixed(2)}, ${label.n} names on screen`);
    const deepOnScreen = await E(`__T.onScreen(${JSON.stringify(C || B || A)})`);
    check('the card just opened is on screen', deepOnScreen, C || B || A);
    // lines stay quiet: a crowded board draws its strongest lines; the rest on hover or with "show all"
    await E('Floorplan.select(null)'); await E('Floorplan.tree.hover(null)'); await sleep(50);
    const ln = await E('Floorplan.tree.lines()');
    const drawn = await E(`[...document.querySelectorAll('#svg .edges g.edge')].filter((g) => g.querySelector('path.trace') && getComputedStyle(g).display !== 'none').length`);
    const noteText = await E(`(() => { const n = document.getElementById('morelines'); return n.hidden ? null : n.textContent; })()`);
    check('a crowded board draws only its strongest lines', ln.total <= 25 ? drawn === ln.total : drawn <= 15 && noteText && noteText.includes(String(ln.hidden)), `${drawn} of ${ln.total} lines drawn${noteText ? `; note: “${noteText}”` : ''}`);
    if (ln.hidden) {
      const hv = await E(`(() => { const ids = Floorplan.state.layout.children.filter((c) => !c.box).map((c) => c.id); let best = null, n = 0; for (const id of ids) { const m = [...Floorplan.state.edgeEls.values()].filter((x) => x.g.classList.contains('minor') && (x.e.a === id || x.e.b === id)).length; if (m > n) { n = m; best = id; } } return best; })()`);
      await E(`Floorplan.tree.hover(${JSON.stringify(hv)})`);
      const lit = await E(`[...Floorplan.state.edgeEls.values()].filter((x) => (x.e.a === ${JSON.stringify(hv)} || x.e.b === ${JSON.stringify(hv)}) && getComputedStyle(x.g).display !== 'none').length`);
      const want = await E(`[...Floorplan.state.edgeEls.values()].filter((x) => x.e.a === ${JSON.stringify(hv)} || x.e.b === ${JSON.stringify(hv)}).length`);
      await E('Floorplan.tree.hover(null)');
      check('hovering a card brings all its lines forward', lit === want && want > 0, `${hv}: ${lit}/${want} of its lines shown`);
      await E('Floorplan.tree.showAllLines(true)');
      const all = await E(`[...document.querySelectorAll('#svg .edges g.edge')].filter((g) => g.querySelector('path.trace') && getComputedStyle(g).display !== 'none').length`);
      await shot('3b-all-lines');
      await E('Floorplan.tree.showAllLines(false)');
      check('“show all” shows every connection, and back', all === ln.total && (await E('Floorplan.tree.lines().all')) === false, `${all}/${ln.total} with show all`);
    }
    const pushed = others.filter((id) => moved(before, after, [id]) > 0.5).length;
    notes.push(`opening ${A} three deep: ${others.length - pushed} of the other ${others.length} top-level cards didn't move, ${pushed} slid right/down out of its way (${Math.round(moved(before, after, others))} px at most, order kept)`);
    await shot('3-expanded-3-deep');

    // 4. collapse restores the previous positions
    for (const id of [C, B, A].filter(Boolean)) {
      const c = await E(`__T.center('.tbh [data-xp]', ${JSON.stringify(id)})`);
      // its − button, or (when that's off screen at this zoom) select it and press Space, as a person would
      if (await freeAt(c)) await act(() => page.click(c.x, c.y), 'collapse');
      else { await E(`Floorplan.select(${JSON.stringify(id)})`); await act(() => page.key(' '), 'collapse (key)'); }
    }
    const back = await E('__T.rects()');
    const drift = moved(before, back, topIds);
    check('closing them again puts every card back (< 40 px)', drift < 40, `largest move after open + close: ${drift.toFixed(1)} px`);
    await shot('4-collapsed');

    // 5. the open cards survive a reload
    await act(() => clickXp(A));
    if (B) await act(() => clickXp(B));
    const keptOpen = await E('[...Floorplan.state.open].sort()');
    const keptRects = await E('__T.rects()');
    await E('Floorplan.tree.flush()');
    await sleep(250);
    await page.reload();
    await ready();
    const reOpen = await E('[...Floorplan.state.open].sort()');
    const reRects = await E('__T.rects()');
    const reDrift = moved(keptRects, reRects, keptRects.map((r) => r.id));
    check('open cards survive a reload, in the same places', JSON.stringify(reOpen) === JSON.stringify(keptOpen) && reDrift < 1, `open ${reOpen.join(', ')}; largest move ${reDrift.toFixed(1)} px`);
    await shot('5-after-reload');

    // 6. keyboard: arrows, Space, Enter, Backspace, /
    await act(() => E(`Floorplan.tree.setOpen([])`));
    await E(`Floorplan.select(null)`);
    await page.key('ArrowRight');
    const s0 = await E('Floorplan.state.selected');
    await page.key('ArrowRight'); await page.key('ArrowDown');
    const s1 = await E('Floorplan.state.selected');
    check('arrow keys move between cards', !!s0 && !!s1 && s0 !== s1, `${s0} → ${s1}`);
    const K = await expandableTop(await view());
    await E(`Floorplan.select(${JSON.stringify(K)})`);
    await act(() => page.key(' '), 'expand (key)');
    const kOpen = (await view()).boxes.includes(K);
    await act(() => page.key(' '));
    const kClosed = !(await view()).boxes.includes(K);
    check('Space opens and closes the selected card in place', kOpen && kClosed, K);
    await E(`Floorplan.select(${JSON.stringify(K)})`);
    await act(() => page.key('Enter'), 'zoom in (key)');
    const kIn = (await E('Floorplan.state.container')) === K;
    await act(() => page.key('Backspace'));
    check('Enter zooms in, Backspace zooms out', kIn && (await E('Floorplan.state.container')) === 'root', K);
    // search for something deep: it shows where it is, its boxes opened in place
    // something deep to look for: a file at the bottom of the tree
    const deepFile = await E(`(async () => {
      if (!Floorplan.live) { const f = Floorplan.graph.files.filter((x) => x.name && x.name.length > 5 && Floorplan.chain('f:' + x.p).length > 4).sort((a, b) => Floorplan.chain('f:' + b.p).length - Floorplan.chain('f:' + a.p).length)[0]; return f && { ref: 'f:' + f.p, name: Floorplan.info('f:' + f.p).name }; }
      let root = null;
      for (let i = 0; i < 12; i++) {
        const v = await Floorplan.live.api('POST', '/view', { root, open: [] });
        const f = (v.items || []).find((x) => x.type === 'file' && x.label && x.label.length > 5);
        if (f && i >= 2) return { ref: f.ref, name: f.label };
        const next = (v.items || []).filter((x) => x.expandable && x.type !== 'file' && (x.files || 0) > 1).sort((a, b) => (b.files || 0) - (a.files || 0))[0] || (v.items || []).find((x) => x.expandable);
        if (!next) return f ? { ref: f.ref, name: f.label } : null;
        root = next.ref;
      }
      return null;
    })()`);
    const q = deepFile.name;
    await page.key('/');
    await page.waitFor(`document.getElementById('palette').classList.contains('open') && document.activeElement === document.getElementById('search')`);
    await E(`(() => { const i = document.getElementById('search'); i.value = ${JSON.stringify(q)}; i.dispatchEvent(new Event('input', { bubbles: true })); })()`);
    await page.waitFor(`[...document.querySelectorAll('#results .r .rn')].some((x) => x.textContent === ${JSON.stringify(q)})`);
    await page.eval(`(() => { const rs = [...document.querySelectorAll('#results .r')]; const i = rs.findIndex((r) => r.querySelector('.rn').textContent === ${JSON.stringify(q)}); for (let k = 0; k < i; k++) document.getElementById('search').dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true })); return i; })()`);
    const picked = await E(`(() => { const r = document.querySelector('#results .r.active'); return r ? r.querySelector('.rn').textContent : null; })()`);
    await act(() => page.key('Enter'), 'search reveal');
    await sleep(400);
    const sel = await E('Floorplan.state.selected');
    const rv = await view();
    const ancestorsOpen = await E(`(() => { const s = Floorplan.state.selected; const ch = Floorplan.chain(s).slice(1, -1); return ch.every((a) => Floorplan.state.view.boxes.has(a) || a === Floorplan.state.container); })()`);
    check('/ search reveals a result by opening its boxes in place', picked === q && sel === deepFile.ref && rv.items.some((x) => x.id === sel) && ancestorsOpen && (await E(`__T.onScreen(${JSON.stringify(sel)})`)), `“${q}” → ${sel}, ${rv.boxes.length} boxes open, at ${(await E('Floorplan.state.container'))}`);
    await sleep(900); // let the revealed cards finish rising in before the picture
    await shot('6-search-reveal');

    // 7. a flow shows its steps where they are
    const flow = await E(`(Floorplan.graph.flows || []).find((f) => f.steps && f.steps.length >= 2)?.id || null`);
    if (flow) {
      await act(() => E(`Floorplan.startFlow(${JSON.stringify(flow)})`), 'flow step');
      await sleep(300);
      const steps = await E(`(() => { const f = Floorplan.graph.flows.find((x) => x.id === ${JSON.stringify(flow)}); return [f.steps[0].ref, f.steps[1].ref]; })()`);
      await sleep(500); // the camera glides to them
      const shown = await E(`${JSON.stringify(steps)}.filter((r) => Floorplan.state.view.parentIn.has(r)).length`);
      const seen = await E(`${JSON.stringify(steps)}.filter((r) => __T.onScreen(r)).length`);
      check('a flow step opens the boxes its files sit in', shown === 2 && seen >= 1 && (await E(`__T.onScreen(${JSON.stringify(steps[0])})`)), `${steps.join(' → ')}: ${shown}/2 on the board, ${seen}/2 on screen, root ${await E('Floorplan.state.container')}`);
      await sleep(900); await shot('7-flow');
      await E('Floorplan.stopFlow()');
    }

    // 8. renaming a group (served)
    if (live) {
      await act(() => E(`Floorplan.tree.setOpen([])`));
      const g = await E(`Floorplan.state.view.items.map((x) => x.id).find((id) => Floorplan.info(id).type === 'group') || null`);
      if (g) {
        await E(`Floorplan.select(${JSON.stringify(g)})`);
        await page.waitFor(`document.querySelector('#panel [data-wp-edit]')`);
        await E(`document.querySelector('#panel [data-wp-edit]').click()`);
        await page.waitFor(`document.querySelector('#panel form.wp-edit input[name=n]')`);
        await act(async () => { await E(`(() => { const f = document.querySelector('#panel form.wp-edit'); f.n.value = 'Renamed by the test'; f.requestSubmit(); })()`); });
        await page.waitFor(`Floorplan.state.chipEls.get(${JSON.stringify(g)})?.querySelector('.title')?.textContent === 'Renamed by the test'`, { timeout: 8000 }).catch(() => null);
        const t = await E(`Floorplan.state.chipEls.get(${JSON.stringify(g)})?.querySelector('.title')?.textContent`);
        check('a group can be renamed like any card', t === 'Renamed by the test', `${g}: “${t}”`);
        await shot('8-renamed-group');
        await E(`Floorplan.live.api('DELETE', '/edits', { ref: ${JSON.stringify(g)} })`).catch(() => null);
      } else check('a group can be renamed like any card', true, 'no group on the top level to rename');
    }
  } catch (e) {
    check('suite ran to the end', false, e.stack || String(e));
    try { await shot('error'); } catch {}
  }
  const errs = page.errors.filter((t) => !/favicon/i.test(t));
  check('no console errors', errs.length === 0, errs.slice(0, 5).join(' | '));
  if (process.env.VERBOSE) console.log(page.logs.join('\n'));
  await page.close();
  return { name, results, timings, notes, failed: results.filter((r) => !r.ok).length };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const [url, shots, name = 'page'] = process.argv.slice(2);
  const live = process.argv.includes('--live');
  const r = await runSuite({ url, shots, name, live, tmp: shots });
  console.log(JSON.stringify({ name: r.name, failed: r.failed, timings: r.timings, notes: r.notes }, null, 1));
  process.exit(r.failed ? 1 : 0);
}
