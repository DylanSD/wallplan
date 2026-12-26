// wallplan, served: what people add to the map is kept in the map's SQLite file (wallplan.db) by the server.
// - comments on any card: a thread in the details panel (add, reply, resolve, delete)
// - inline edits of a card's name and description, marked "edited", with a way back to the generated text
// - Undo (the header button, or Ctrl/Cmd+Z): reverts the last change, whatever it was
// Card positions are saved by the viewer itself when a card is dragged. Talks to the viewer only through
// window.Floorplan (SC.live is the server's API). Nothing here runs in a self-contained copy.
(() => {
  const SC = window.Floorplan;
  if (!SC || !SC.live) return;
  const { h, hk, iconI, plural, toast } = SC;
  const L = SC.live;

  // which fields a card's name and description are, by kind of card
  const FIELDS = {
    node: [['label', 'Name'], ['summary', 'Description']],
    package: [['label', 'Name'], ['summary', 'Description']],
    group: [['label', 'Name'], ['summary', 'Description']],
    folder: [['label', 'Name'], ['summary', 'Description']],
    file: [['name', 'Name'], ['description', 'Description']],
    module: [['name', 'Name'], ['description', 'Description']],
    route: [['name', 'Name'], ['description', 'Description']],
  };
  const editable = (i) => !!FIELDS[i.type];
  const realId = (id) => (id.startsWith('m:') ? 'f:' + id.slice(2) : id);
  /** The fields edited by hand on a card, and the generated text of each when the server says it. */
  function editedOf(id) {
    const e = L.meta(id)?.edited;
    if (!e) return new Map();
    if (Array.isArray(e)) return new Map(e.map((x) => (typeof x === 'string' ? [x, null] : [String(x.field), x.generated ?? x.original ?? null])));
    if (typeof e === 'object') return new Map(Object.entries(e).map(([k, v]) => [k, v && typeof v === 'object' ? v.generated ?? v.original ?? null : typeof v === 'string' ? v : null]));
    return new Map();
  }
  const when = (t) => {
    if (!t) return '';
    const d = typeof t === 'number' ? new Date(t < 1e12 ? t * 1000 : t) : new Date(t);
    if (isNaN(d)) return '';
    const s = (Date.now() - d) / 1000;
    if (s < 60) return 'just now';
    if (s < 3600) return `${Math.round(s / 60)} min ago`;
    if (s < 86400) return `${Math.round(s / 3600)} h ago`;
    return d.toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: d.getFullYear() === new Date().getFullYear() ? undefined : 'numeric' });
  };
  const fail = (what) => (e) => toast(`Couldn’t ${what}: ${e?.message || e}`);

  // ---------- edits ----------
  function editSection(id, i) {
    const ed = editedOf(id);
    const rows = FIELDS[i.type].filter(([f]) => ed.has(f)).map(([f, label]) => {
      const gen = ed.get(f);
      return `<div class="wp-edit"><label><span>${h(label)} <span class="wp-ed">edited</span></span><button type="button" class="wp-link" data-revert="${hk(f)}">Use the generated text</button></label>${gen ? `<div class="gen">Generated: ${h(gen)}</div>` : ''}</div>`;
    }).join('');
    return `<div class="sec wp-edits"><h3>Name and description</h3>${rows}<div class="actions" style="margin-top:8px"><button type="button" class="btn soft" data-wp-edit>${iconI('edit')}Edit</button></div><div data-wp-form></div></div>`;
  }
  function bindEdits(root, id, i) {
    const box = root.querySelector('.wp-edits');
    if (!box) return;
    const ref = L.serverRef(realId(id));
    box.querySelectorAll('[data-revert]').forEach((b) => b.addEventListener('click', async () => {
      b.disabled = true;
      try { await L.api('DELETE', '/edits', { ref, field: b.dataset.revert }); toast('Back to the generated text'); await L.refresh(); } catch (e) { b.disabled = false; fail('undo that edit')(e); }
    }));
    box.querySelector('[data-wp-edit]')?.addEventListener('click', (ev) => {
      ev.currentTarget.hidden = true;
      const [[nf, nl], [df, dl]] = FIELDS[i.type];
      const slot = box.querySelector('[data-wp-form]');
      slot.innerHTML = `<form class="wp-edit"><label>${h(nl)}</label><input name="n" maxlength="200" value="${h(i.name || '')}"><label>${h(dl)}</label><textarea name="d" rows="4" maxlength="2000">${h(i.desc || '')}</textarea>
        <div class="actions"><button type="button" class="btn" data-cancel>Cancel</button><button type="submit" class="btn primary">Save</button></div></form>`;
      const form = slot.querySelector('form');
      form.n.focus(); form.n.select();
      form.querySelector('[data-cancel]').onclick = () => { slot.innerHTML = ''; box.querySelector('[data-wp-edit]').hidden = false; };
      form.addEventListener('keydown', (e) => { if (e.key === 'Escape') { e.stopPropagation(); form.querySelector('[data-cancel]').click(); } });
      form.onsubmit = async (e) => {
        e.preventDefault();
        const name = form.n.value.trim(), desc = form.d.value.trim();
        const changes = [];
        if (name && name !== (i.name || '')) changes.push([nf, name]);
        if (desc !== (i.desc || '')) changes.push([df, desc]);
        if (!changes.length) { form.querySelector('[data-cancel]').click(); return; }
        form.querySelectorAll('button').forEach((b) => { b.disabled = true; });
        try {
          for (const [field, value] of changes) await L.api('POST', '/edits', { ref, field, value });
          toast('Saved');
          await L.refresh();
        } catch (err) { form.querySelectorAll('button').forEach((b) => { b.disabled = false; }); fail('save that')(err); }
      };
    });
  }

  // ---------- comments ----------
  const listOf = (r) => (Array.isArray(r) ? r : r?.comments || r?.items || []);
  function threadHTML(list) {
    const top = list.filter((c) => c.parent_id == null && c.parentId == null);
    const repliesTo = (id) => list.filter((c) => (c.parent_id ?? c.parentId) === id);
    const one = (c, reply) => {
      const resolved = !!(c.resolved_at ?? c.resolvedAt ?? c.resolved);
      const rs = reply ? [] : repliesTo(c.id);
      return `<div class="cmt${resolved ? ' resolved' : ''}" data-cid="${hk(String(c.id))}"><div class="ch"><b>${h(c.author || 'you')}</b><span>${h(when(c.created_at ?? c.createdAt))}${(c.updated_at ?? c.updatedAt) && (c.updated_at ?? c.updatedAt) !== (c.created_at ?? c.createdAt) ? ' · edited' : ''}${resolved ? ' · resolved' : ''}</span></div>
        <div class="cb">${h(c.body || '')}</div>
        <div class="ca">${reply ? '' : `<button type="button" class="wp-link" data-reply>Reply</button><button type="button" class="wp-link" data-resolve="${resolved ? '0' : '1'}">${resolved ? 'Reopen' : 'Resolve'}</button>`}<button type="button" class="wp-link" data-del>Delete</button></div>
        ${rs.length ? `<div class="replies">${rs.map((x) => one(x, true)).join('')}</div>` : ''}<div data-reply-slot></div></div>`;
    };
    const open = top.filter((c) => !(c.resolved_at ?? c.resolvedAt ?? c.resolved)), done = top.filter((c) => c.resolved_at ?? c.resolvedAt ?? c.resolved);
    return open.map((c) => one(c)).join('') + (done.length ? `<details><summary class="wp-link" style="margin:4px 0 8px;display:block">${plural(done.length, 'resolved comment')}</summary>${done.map((c) => one(c)).join('')}</details>` : '');
  }
  const composer = (ph, label) => `<form><textarea rows="2" maxlength="5000" placeholder="${h(ph)}"></textarea><div class="row2"><button type="submit" class="btn soft">${h(label)}</button></div></form>`;
  async function loadThread(box, id) {
    const ref = L.serverRef(realId(id));
    let list;
    try { list = listOf(await L.api('GET', '/comments?ref=' + encodeURIComponent(ref))); }
    catch (e) { box.querySelector('[data-thread]').innerHTML = `<p class="pd empty">Couldn’t load comments: ${h(e.message)}</p>`; return; }
    if (!box.isConnected) return;
    box.querySelector('h3 .c').textContent = list.length ? String(list.length) : '';
    const t = box.querySelector('[data-thread]');
    t.innerHTML = threadHTML(list);
    const reload = () => L.refresh();
    t.querySelectorAll('.cmt').forEach((el) => {
      const cid = el.dataset.cid, idv = /^\d+$/.test(cid) ? +cid : cid;
      el.querySelector(':scope > .ca [data-del]')?.addEventListener('click', async () => {
        try { await L.api('DELETE', '/comments', { id: idv }); await reload(); } catch (e) { fail('delete that comment')(e); }
      });
      el.querySelector(':scope > .ca [data-resolve]')?.addEventListener('click', async (ev) => {
        try { await L.api('PATCH', '/comments', { id: idv, resolved: ev.currentTarget.dataset.resolve === '1' }); await reload(); } catch (e) { fail('change that comment')(e); }
      });
      el.querySelector(':scope > .ca [data-reply]')?.addEventListener('click', () => {
        const slot = el.querySelector(':scope > [data-reply-slot]');
        if (slot.firstChild) return;
        slot.innerHTML = composer('Reply…', 'Reply');
        bindComposer(slot.querySelector('form'), ref, idv);
        slot.querySelector('textarea').focus();
      });
    });
  }
  function bindComposer(form, ref, parent) {
    const ta = form.querySelector('textarea');
    ta.addEventListener('keydown', (e) => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); form.requestSubmit(); } });
    form.onsubmit = async (e) => {
      e.preventDefault();
      const body = ta.value.trim();
      if (!body) return;
      form.querySelector('button').disabled = true;
      try { await L.api('POST', '/comments', { ref, body, ...(parent != null ? { parent_id: parent } : {}) }); ta.value = ''; await L.refresh(); }
      catch (err) { form.querySelector('button').disabled = false; fail('save that comment')(err); }
    };
  }

  SC.addPanelSection('item', (target) => {
    if (!target || target === 'root' || target.startsWith('q:') || target.startsWith('x:')) return null;
    const id = realId(target);
    const i = SC.info(id);
    if (i.type === 'unknown' || i.type === 'symbol') return null;
    return {
      html: `${editable(i) ? editSection(id, i) : ''}<div class="sec wp-thread"><h3>Comments <span class="c"></span></h3><div data-thread><p class="pd empty">Loading…</p></div>${composer('Add a comment for the team, or a note to self…', 'Comment')}</div>`,
      bind(root) {
        if (!root) return;
        if (editable(i)) bindEdits(root, id, i);
        const box = root.querySelector('.wp-thread');
        bindComposer(box.querySelector(':scope > form'), L.serverRef(id), null);
        loadThread(box, id);
      },
    };
  });

  // ---------- undo ----------
  async function undo() {
    try {
      const r = await L.api('POST', '/undo', {});
      const what = r && (r.undone?.action || r.action);
      toast(r && r.ok === false ? r.error || 'Nothing to undo' : what ? `Undone: ${String(what).replace(/_/g, ' ')}` : 'Undone');
      await L.refresh();
    } catch (e) { toast(e?.status === 404 || e?.status === 409 ? 'Nothing to undo' : `Couldn’t undo: ${e.message}`); }
  }
  SC.addHeaderButton({ id: 'wp-undo', icon: 'undo', title: 'Undo the last change (comments, edits, moved cards) · Ctrl/Cmd+Z', onClick: undo });
  window.addEventListener('keydown', (ev) => {
    if (!(ev.key === 'z' || ev.key === 'Z') || !(ev.metaKey || ev.ctrlKey) || ev.shiftKey) return;
    const t = ev.target;
    if (t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.isContentEditable)) return;
    ev.preventDefault();
    undo();
  });
})();
