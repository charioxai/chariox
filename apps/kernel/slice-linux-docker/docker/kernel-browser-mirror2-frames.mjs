// MP-08/MP-10/MP-11: cross-origin child frames (plan 2.4). The same v2 observer
// runs in each child frame's own isolated world, reached through the page's
// CDP session (in-process frames) or the frame's flat OOPIF session. Child ids
// and resource keys are rebased per frame slot; a frame that cannot be
// attached stays an opaque region, painted only from masked captures. A child
// can host further cross-origin frames (an ad slot's safeframe and its creative):
// each is attached from its host's world, down to MAX_DEPTH levels.
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';

export const FRAME_SLOT = 1e9, KEY_SLOT = 1e6;
const MAX_FRAMES = 16, MAX_DEPTH = 4, WORLD = 'chariox-mirror-frame';
// How long a packet waits for a child frame. The frame's document often has a main thread of its own that is busy for seconds
// while it starts (a video player, an ad): what it has not answered by then joins a later packet, and the page goes on.
const FRAME_PATIENCE_MS = 150;
// How long a page's first copy counts as incomplete while a frame that shows is missing from it.
const FIRST_FRAME_HOLD_MS = 3000;
// A frame joins the page once Chrome would paint it, or after this long.
const FRAME_PAINT_MS = 8000;
const FRAME_DOCUMENTS = 4; // a frame that moves on more often than this meanwhile is copied as it is
export const rebaseId = (id, slot) => slot ? `n${slot * FRAME_SLOT + Number(id.slice(1))}` : id;
export const rebaseKey = (key, slot) => slot ? `r${slot * KEY_SLOT + Number(key.slice(1))}` : key;
export const slotOf = id => Math.floor(Number(id.slice(1)) / FRAME_SLOT);
export const localId = id => `n${Number(id.slice(1)) % FRAME_SLOT}`;
const rebaseCss = (text, slot) => text.replace(/mr:r([0-9]{1,6})(?![0-9])/g, (_, n) => `mr:${rebaseKey(`r${n}`, slot)}`);

// Schema-driven rebasing (audit 2026-10-10 step 5): every field of a child record, op and delta is
// named here with how it carries ids, resource keys or CSS; an unnamed field is refused, so a new
// field cannot travel from a child frame un-rebased.
const same = value => value;
const id = slot => value => rebaseId(value, slot);
const RECORD = slot => ({ id: id(slot), parent: value => value === null ? null : rebaseId(value, slot), kind: same, tag: same, ns: same, text: same, form: same, scroll: same, fragment: same, document_mode: same, size: same, display: same, reason: same, state: same, foreign: same,
  attrs: attrs => attrs.style ? { ...attrs, style: rebaseCss(attrs.style, slot) } : attrs, res: key => rebaseKey(key, slot), css: text => rebaseCss(text, slot), adopted: list => list.map(text => rebaseCss(text, slot)) });
const OPS = {
  children: slot => ({ children: list => list.map(id(slot)), nodes: list => list.map(record => rebaseRecord(record, slot)) }),
  attr: slot => ({ name: same, value: same }), text: () => ({ text: same }), form: () => ({ form: same }), scroll: () => ({ scroll: same }), size: () => ({ size: same }), state: () => ({ state: same }),
  css: slot => ({ css: text => rebaseCss(text, slot) }), adopted: slot => ({ sheets: list => list.map(text => rebaseCss(text, slot)) }), res: slot => ({ res: key => key && rebaseKey(key, slot) }), fragment: () => ({ fragment: same }),
  fonts: () => ({ required: same, absent: same }),
};
const DELTA = slot => ({ ops: list => list.map(op => rebaseOp(op, slot)), changed: list => list.map(id(slot)), resources: list => list.map(d => ({ ...d, key: rebaseKey(d.key, slot), slot })),
  focused: value => value ? rebaseId(value, slot) : null, selection: value => value ? { ...value, anchor_id: rebaseId(value.anchor_id, slot), focus_id: rebaseId(value.focus_id, slot) } : null,
  focus_visible: same, snapshot_complete: same, font_failures: same, sheets: same, scroll: same, fragment: same, revision: same, pressed: same, opaque: same, loaded: same, title: same }); // sheets: frame-local ids, read through the child's own CDP session first
const apply = (value, schema, what) => Object.fromEntries(Object.entries(value).map(([name, field]) => { if (!Object.hasOwn(schema, name)) throw new Error(`MP-11: unrebased mirror ${what} field`); return [name, field === undefined ? field : schema[name](field)]; }));
export function rebaseRecord(record, slot) {
  if (!slot) return record;
  return apply(record, RECORD(slot), 'record');
}
export function rebaseOp(op, slot) {
  if (!slot) return op;
  const schema = OPS[op.op]; if (!schema) throw new Error('MP-11: unrebased mirror op');
  const out = apply(op, { op: same, id: id(slot), ...schema(slot) }, 'op');
  if (op.op === 'attr' && op.name === 'style' && op.value) out.value = rebaseCss(op.value, slot);
  return out;
}
export const rebaseDelta = (delta, slot) => apply(delta, DELTA(slot), 'delta');

// A child's focused leaf and selection in viewer ids (its page sees only the owner focused).
const rebaseFocus = (header, slot) => { const { focused, selection } = rebaseDelta({ focused: header.focused, selection: header.selection }, slot); return { focused, focus_visible: header.focus_visible === true, selection }; };

// A frame that takes room on the page.
const shows = record => record.size?.[0] > 0 && record.size?.[1] > 0;

export class MirrorFrames {
  constructor(mirror) { this.mirror = mirror; this.failures = []; }
  // Private diagnostics (fixed CDP step labels only), bounded.
  failed(step, error) { this.failures.push({ step, error: String(error?.message ?? error).slice(0, 120) }); if (this.failures.length > 64) this.failures.shift(); }
  // Child frames below this world's document by owner element mirror id (the world's own ids).
  async owners(world) {
    const { frameTree } = await world.connection.send('Page.getFrameTree', {}, world.sessionId);
    // In-process descendants are in the session's frame tree (an in-process child's session is its page's: start at the
    // child's own subtree); out-of-process ones are iframe targets whose frame id is the target id (owned by this world or not).
    const find = node => node.frame.id === world.frame?.id ? node : (node.childFrames ?? []).map(find).find(Boolean);
    const below = node => (node.childFrames ?? []).flatMap(child => [child.frame, ...below(child)]);
    const { targetInfos = [] } = await world.connection.send('Target.getTargets');
    const seen = new Set();
    const unique = list => list.filter(frame => frame?.id && !seen.has(frame.id) && (seen.add(frame.id), true));
    const inProcess = unique(below(find(frameTree) ?? frameTree));
    const browser = this.mirror?.host?.browser;
    const tabTargetId = browser?.targetsBySession?.get?.(world.sessionId)
      ?? browser?.frameSessions?.sessions?.get?.(world.sessionId)?.targetId ?? null;
    const sameTabOopif = [], otherOopif = [];
    for (const target of targetInfos) {
      if (target?.type !== 'iframe' || !target.targetId || seen.has(target.targetId)) continue;
      seen.add(target.targetId);
      const entry = { id: target.targetId, url: target.url, oopif: true };
      const ownerTarget = tabTargetId ? browser?.targetsByFrame?.get?.(target.targetId) : null;
      if (tabTargetId && ownerTarget === tabTargetId) sameTabOopif.push(entry);
      else if (tabTargetId && ownerTarget && ownerTarget !== tabTargetId) continue;
      else otherOopif.push(entry);
    }
    const candidates = [...inProcess, ...sameTabOopif, ...otherOopif];
    const owners = new Map();
    for (const frame of candidates.slice(0, 256)) {
      if (owners.size >= 64) break;
      try {
        const { backendNodeId } = await world.connection.send('DOM.getFrameOwner', { frameId: frame.id }, world.sessionId);
        const { object } = await world.connection.send('DOM.resolveNode', { backendNodeId, executionContextId: world.contextId }, world.sessionId);
        if (!object?.objectId) continue;
        let reply;
        try {
          reply = await world.connection.send('Runtime.callFunctionOn', { objectId: object.objectId, functionDeclaration: `function(){return ${world.ref}.idOfNode.call(this)}`, returnByValue: true }, world.sessionId, { timeoutMs: world.patience?.() });
        } finally {
          await world.connection.send('Runtime.releaseObject', { objectId: object.objectId }, world.sessionId).catch(() => {});
        }
        const id = reply.result?.value;
        if (typeof id === 'string' && /^n[1-9][0-9]*$/.test(id)) owners.set(id, frame); else this.failed('owner_id', id);
      } catch (error) { if (!frame.oopif) this.failed('owner', error); }
    }
    return owners;
  }
  // A child world: the OOPIF's own flat session if it has one, else the page session.
  async world(world, frame, streamId) {
    const sessionId = this.mirror.host.browser.frameSession?.(frame.id, world.connection) ?? world.sessionId;
    const { executionContextId } = await world.connection.send('Page.createIsolatedWorld', { frameId: frame.id, worldName: WORLD, grantUniveralAccess: false }, sessionId);
    const child = { connection: world.connection, sessionId, contextId: executionContextId, frame, ref: world.ref };
    const installed = await world.connection.send('Runtime.evaluate', { expression: mirror2ObserverExpression(), contextId: executionContextId, returnByValue: true }, sessionId);
    if (installed.exceptionDetails || installed.result?.value !== true) throw new Error('MP-11: frame observer unavailable');
    await this.mirror.watchCss(child, frame.id, streamId);
    return child;
  }
  // Until Chrome would paint the frame. Its box is empty in Chrome too, so the page's first copy does not wait for it.
  async painted(child, job, until) {
    const ask = ms => this.mirror.evaluate(child, `${child.ref}.whenPainted(${ms})`, true, ms + 5000);
    if (await ask(0) !== false) return;
    if (job) job.unpainted = true;
    await ask(Math.max(0, until - Date.now()));
  }
  async loaderId(child) {
    const { frameTree } = await child.connection.send('Page.getFrameTree', {}, child.sessionId);
    const find = node => node.frame.id === child.frame.id ? node.frame : (node.childFrames ?? []).map(find).find(Boolean);
    return find(frameTree)?.loaderId ?? null;
  }
  // Attach every foreign frame named in this packet's records; others become
  // opaque regions. Returns rebased child snapshot records (document under owner).
  // Child snapshot with the frame's Vault fill targets protected by identity.
  async snapshot(child, loaderId, policy, tab, slot, stream, holdBulk = false) {
    child.documentId = loaderId;
    await this.mirror.protectTargets(child, tab, policy, `frame:${child.frame.id}:${loaderId}:`);
    const density = this.mirror.viewerDensity(stream);
    const snap = await this.mirror.evaluate(child, `${child.ref}.snapshot(${density ? `[],${JSON.stringify({ density })}` : ''})`, false, undefined, true);
    delete snap.full_pending; // a child frame sends its sheets whole
    await this.mirror.markClosedHosts(child, snap);
    if (holdBulk) return { ...snap, sheetOps: [], deferredRawSheets: [...(snap.sheets ?? [])] };
    return { ...snap, sheetOps: await this.sheetOps(child, slot, snap.sheets), deferredRawSheets: [] };
  }
  // Stylesheets the child's CSSOM cannot read: CDP reads them in the child's own
  // session; the CSS op is rebased into the frame slot like its records.
  async sheetOps(child, slot, sheets = []) {
    const ops = [], reads = new Map();
    const read = url => {
      if (!reads.has(url)) {
        reads.set(url, this.mirror.crossOriginSheet(child, url).catch(error => {
          if (error?.mirrorReason === 'css_incomplete') throw error;
          this.failed('sheet', error);
          return null;
        }));
      }
      return reads.get(url);
    };
    for (let at = 0; at < sheets.length; at += 4) {
      const batch = await Promise.all(sheets.slice(at, at + 4).map(async ({ id, url }) => {
        // An incomplete copy is never published: the verdict reaches the caller, which shows the frame as video.
        const text = await read(url);
        return text !== null ? [rebaseOp({ op: 'css', id, css: text }, slot)] : [];
      }));
      ops.push(...batch.flat());
    }
    return ops;
  }
  // Work in child frames that no packet carries yet, by the credit that began it (`round`): a frame's first copy (`mount`) or its changes (`drain`), a host's before
  // that of the frames it announces (`within`).
  jobs(stream) { return stream.frameJobs ??= new Set(); }
  // Work in one frame runs one after the other: its observer serves one copy at a time, and a dropped job may still be running.
  start(stream, job, run) {
    const running = stream.frameWork ??= new Map(), before = running.get(job.frameId);
    Object.assign(job, { round: stream.frameRound ?? 0, startedAt: Date.now(), until: Date.now() + FRAME_PATIENCE_MS });
    job.settled = (async () => {
      await before;
      if (job.dropped) return;
      try { job.out = await run(job); } catch (error) { job.error = error; }
      job.done = true;
      if (!job.dropped && !stream.framesAwaited && (job.error || job.kind === 'mount' || job.out.news)) this.mirror.wake?.(stream);
    })();
    running.set(job.frameId, job.settled);
    void job.settled.then(() => { if (running.get(job.frameId) === job.settled) running.delete(job.frameId); });
    this.jobs(stream).add(job);
  }
  drop(stream, job) {
    job.dropped = true; this.jobs(stream).delete(job);
    for (const nested of [...this.jobs(stream)]) if (nested.within === job) this.drop(stream, nested);
  }
  // A new copy of the page starts without any frame.
  clear(stream) {
    for (const job of [...this.jobs(stream)]) this.drop(stream, job);
    stream.frames.clear(); stream.frameSlots.clear(); stream.frameSlot = 0;
  }
  // Waits for the frames that still have patience left.
  async patience(stream) {
    for (;;) {
      const now = Date.now(), open = [...this.jobs(stream)].filter(job => !job.done && job.until > now);
      if (!open.length) return;
      let timer;
      stream.framesAwaited = true;
      await Promise.race([...open.map(job => job.settled), new Promise(resolve => { timer = setTimeout(resolve, Math.max(...open.map(job => job.until)) - now); })]);
      clearTimeout(timer); stream.framesAwaited = false;
    }
  }
  // A child whose document has not answered within its patience: nothing else asks it anything until it has.
  busy(stream, entry) {
    for (const job of this.jobs(stream)) if (job.entry === entry && !job.done && Date.now() >= job.until) return true;
    return false;
  }
  holding(stream) {
    for (const job of this.jobs(stream)) if (job.first && !job.unpainted && Date.now() - job.startedAt < FIRST_FRAME_HOLD_MS) return true;
    return false;
  }
  // A child document for its owner (an element of `host`, at slot `hostSlot`): its records, ops and resources in viewer ids. The
  // cross-origin frames it hosts are mounted on their own, below it.
  async mount(host, hostSlot, stream, owner, frame, policy, tab, depth, holdBulk = false, slot = ++stream.frameSlot, job = null) {
    const current = () => { if (job?.dropped) throw new Error('MP-11: retired frame copy'); };
    let child = await this.world(host, frame, stream.id); current();
    const until = Date.now() + FRAME_PAINT_MS;
    for (let documents = 0; documents < FRAME_DOCUMENTS; documents++) {
      try { await this.painted(child, job, until); break; } catch { current(); child = await this.world(host, frame, stream.id); current(); } // the frame went to another document: that one is copied
    }
    current();
    if (job) job.child = child;
    const loaderId = await this.loaderId(child); current();
    const snap = await this.snapshot(child, loaderId, policy, tab, slot, stream, holdBulk); current();
    const entry = { slot, owner, child, loaderId, hostSlot, depth, documentId: rebaseId(snap.nodes[0].id, slot), scroll: JSON.stringify(snap.scroll), fragment: snap.fragment ?? null, focus: rebaseFocus(snap, slot), playing: snap.media_playing === true, pendingSheets: [...(snap.deferredRawSheets ?? [])] };
    const records = snap.nodes.map(r => rebaseRecord(r, slot));
    // The child's own fragment (its header) is its document record's (protocol 503).
    records[0] = { ...records[0], parent: owner, ...(entry.fragment ? { fragment: entry.fragment } : {}) };
    const out = { entry, records, ops: [], sheetOps: [...snap.sheetOps], resources: snap.resources.map(d => ({ ...d, key: rebaseKey(d.key, slot), slot })) };
    if (snap.scroll[0] || snap.scroll[1]) out.ops.push({ op: 'scroll', id: records[0].id, scroll: snap.scroll });
    out.ops.push(...(snap.ops ?? []).map(op => rebaseOp(op, slot)));
    await this.nest(stream, entry, records, policy, tab, holdBulk, job);
    return out;
  }
  // The frames a child's records announce: mounted from the child's world, or opaque regions. A nested frame with no
  // area (a tracking pixel, an unfilled slot) stays opaque so it cannot use the stream's frame budget before a visible one.
  async nest(stream, entry, records, policy, tab, holdBulk = false, job = null) {
    const foreign = records.filter(r => r.foreign), visible = foreign.filter(shows);
    const hidden = foreign.filter(r => !shows(r)).map(r => r.id);
    const opaque = await this.attach(entry.child, stream, visible, policy, tab, { hostSlot: entry.slot, depth: entry.depth + 1, holdBulk, within: job }).catch(error => { this.failed('nest', error); return visible.map(r => r.id); });
    this.mirror.opaque(records, [...opaque, ...hidden]);
  }
  // Starts a mount for every foreign frame among this packet's records (of `hostSlot`'s document); take() hands each out when it
  // is ready. Returns the ids of those that stay opaque regions. `first`: the page's own first copy waits for them.
  async attach(host, stream, foreign, policy, tab, { hostSlot = 0, depth = 1, holdBulk = false, within = null, first = false } = {}) {
    const opaque = [];
    if (!foreign.length) return opaque;
    const owners = depth > MAX_DEPTH ? new Map() : await this.owners(host);
    if (within?.dropped) return opaque;
    for (const record of foreign) {
      const owner = record.id, frame = owners.get(hostSlot ? localId(owner) : owner);
      const mounts = [...this.jobs(stream)].filter(job => job.kind === 'mount').length;
      if (!frame || stream.refusedFrames?.delete(frame.id) || stream.frames.size + mounts >= MAX_FRAMES) { this.failed('unowned', `${owners.size} owners`); opaque.push(owner); continue; }
      this.mountLater(host, stream, owner, frame, policy, tab, { hostSlot, depth, holdBulk, within, first: first && shows(record) });
    }
    return opaque;
  }
  // The frames of a page's first copy: those that are ready in time are part of it, the others follow as changes.
  async first(host, stream, foreign, policy, tab) {
    const opaque = await this.attach(host, stream, foreign, policy, tab, { first: true });
    await this.patience(stream);
    const { ops, sheetOps, resources, opaque: failed } = await this.take(stream, policy, tab);
    stream.frameRound = (stream.frameRound ?? 0) + 1;
    return { opaque: [...opaque, ...failed], records: ops.filter(op => op.op === 'children').flatMap(op => op.nodes), ops: ops.filter(op => op.op !== 'children'), sheetOps, resources };
  }
  mountLater(host, stream, owner, frame, policy, tab, { hostSlot, depth, holdBulk, within = null, first = false, again = false }) {
    // A src mutation can replace the mirror owner while Chrome keeps its frame.
    // Its observer belongs to this subscription: only the new owner may drain it.
    for (const previous of [...stream.frames.values()]) if (previous.child.frame.id === frame.id) this.forget(stream, previous);
    for (const job of [...this.jobs(stream)]) if (job.kind === 'mount' && job.frameId === frame.id) this.drop(stream, job);
    const slot = ++stream.frameSlot;
    this.start(stream, { kind: 'mount', frameId: frame.id, owner, hostSlot, within, first, again }, job => this.mount(host, hostSlot, stream, owner, frame, policy, tab, depth, holdBulk, slot, job));
  }
  // Whether the element a late copy belongs to is still on the page (null: its document does not answer now).
  async owned(stream, job) {
    const host = this.hostWorld(stream, job);
    if (!host) return false;
    let timer;
    const answer = this.mirror.evaluate(host, `${host.ref}.hasFrame(${JSON.stringify(job.hostSlot ? localId(job.owner) : job.owner)})`).then(value => value === true, () => false);
    const late = new Promise(resolve => { timer = setTimeout(() => resolve(null), FRAME_PATIENCE_MS); });
    try { return await (job.hostSlot ? Promise.race([answer, late]) : answer); } finally { clearTimeout(timer); }
  }
  // Everything the frames have ready, in viewer ids; their host's records are in this packet or an earlier one. `opaque`: elements of
  // this packet whose frame could not be copied.
  async take(stream, policy, tab, holdBulk = false) {
    const out = { ops: [], sheetOps: [], resources: [], changed: [], opaque: [] };
    for (const job of [...this.jobs(stream)]) {
      if (!job.done || job.dropped || job.within && !job.within.taken) continue;
      if (job.kind === 'mount' && job.round !== (stream.frameRound ?? 0)) {
        const owned = await this.owned(stream, job);
        if (owned === null) continue;
        if (!owned) { this.drop(stream, job); continue; }
      }
      this.jobs(stream).delete(job); job.taken = true;
      if (job.error) {
        if (job.kind === 'mount' && !job.again && !job.hostSlot && job.round === (stream.frameRound ?? 0)) { this.failed('attach', job.error); out.opaque.push(job.owner); }
        else await this.failedJob(stream, job, policy, tab, holdBulk);
        continue;
      }
      const { entry } = job.out;
      if (job.kind === 'mount') {
        stream.frames.set(job.owner, entry); stream.frameSlots.set(entry.slot, entry);
        out.ops.push({ op: 'children', id: job.owner, children: [job.out.records[0].id], nodes: job.out.records });
      } else Object.assign(entry, job.out.header);
      out.ops.push(...job.out.ops); out.sheetOps.push(...job.out.sheetOps); out.resources.push(...job.out.resources); out.changed.push(...(job.out.changed ?? []));
    }
    return out;
  }
  async failedJob(stream, job, policy, tab, holdBulk) {
    this.failed(job.kind, job.error);
    if (job.kind === 'drain') {
      if (job.error?.mirrorReason === 'css_incomplete') throw job.error; // the page falls back to video
      // New child document (or lost world): a fresh copy replaces the owner's child.
      const { entry } = job;
      this.forget(stream, entry);
      const host = this.hostWorld(stream, entry), frame = host && (await this.owners(host).catch(() => null))?.get(entry.hostSlot ? localId(entry.owner) : entry.owner);
      if (frame) this.mountLater(host, stream, entry.owner, frame, policy, tab, { hostSlot: entry.hostSlot, depth: entry.depth, holdBulk, again: true });
      return;
    }
    if (job.again) { if (job.error?.mirrorReason === 'css_incomplete') throw job.error; return; }
    // The page sends the element once more, and attach() then leaves it an opaque region.
    const host = this.hostWorld(stream, job);
    (stream.refusedFrames ??= new Set()).add(job.frameId);
    if (host) void this.mirror.evaluate(host, `${host.ref}.resendFrame(${JSON.stringify(job.hostSlot ? localId(job.owner) : job.owner)})`).catch(() => {});
  }
  // The entry and everything mounted below it are gone (navigated child, lost world).
  forget(stream, entry) {
    stream.frames.delete(entry.owner); stream.frameSlots.delete(entry.slot);
    for (const job of [...this.jobs(stream)]) if (job.entry === entry || job.hostSlot === entry.slot) this.drop(stream, job);
    if (stream.deferredSheets?.length) stream.deferredSheets = stream.deferredSheets.filter(op => slotOf(op.id) !== entry.slot);
    for (const nested of [...stream.frames.values()]) if (nested.hostSlot === entry.slot) this.forget(stream, nested);
  }
  hasPendingSheets(stream) {
    for (const entry of stream.frames?.values() ?? []) if (entry.pendingSheets?.length && !this.busy(stream, entry)) return true;
    return false;
  }
  async dueSheets(stream, budget) {
    const out = []; let remaining = budget;
    for (const entry of [...stream.frames?.values() ?? []]) {
      if (!entry.pendingSheets?.length || remaining <= 0 || this.busy(stream, entry)) continue;
      if (stream.frames.get(entry.owner) !== entry) { entry.pendingSheets.length = 0; continue; }
      if (await this.loaderId(entry.child).catch(() => null) !== entry.loaderId) { entry.pendingSheets.length = 0; continue; }
      // Resolve before clearing entry.pendingSheets so an incomplete-sheet error never discards queued sheets.
      const pending = [...entry.pendingSheets];
      const resolved = await this.sheetOps(entry.child, entry.slot, pending);
      entry.pendingSheets.splice(0, pending.length);
      for (const op of resolved) {
        if (out.length && remaining <= 0) (stream.deferredSheets ??= []).push({ op: 'css', id: op.id, css: op.css });
        else { out.push(op); remaining -= op.css.length; }
      }
    }
    return out;
  }
  // The world an entry's owner element lives in.
  hostWorld(stream, entry) { return entry.hostSlot ? stream.frameSlots.get(entry.hostSlot)?.child : this.mirror.parentWorld(stream); }
  // What the attached children have to add to this packet; a navigated child is copied again under its owner. Each child attached
  // when the credit began is asked once: a child mounted again re-enters the map and is asked by the next credit.
  async drain(stream, policy, tab, holdBulk = false) {
    const asked = new Set([...this.jobs(stream)].map(job => job.entry));
    for (const entry of stream.frames.values()) if (!asked.has(entry)) this.start(stream, { kind: 'drain', frameId: entry.child.frame?.id ?? entry.slot, owner: entry.owner, entry }, job => this.drainChild(stream, entry, policy, tab, holdBulk, job));
    await this.patience(stream);
    const out = await this.take(stream, policy, tab, holdBulk);
    if ([...this.jobs(stream)].some(job => job.again && job.round === (stream.frameRound ?? 0))) {
      await this.patience(stream);
      for (const [name, list] of Object.entries(await this.take(stream, policy, tab, holdBulk))) out[name].push(...list);
    }
    stream.frameRound = (stream.frameRound ?? 0) + 1;
    return out;
  }
  async drainChild(stream, entry, policy, tab, holdBulk, job) {
    const loaderId = await this.loaderId(entry.child);
    if (loaderId !== entry.loaderId) throw new Error('navigated');
    const drainExpr = holdBulk ? `${entry.child.ref}.drain(true)` : `${entry.child.ref}.drain()`;
    let raw = await this.mirror.evaluate(entry.child, drainExpr, false, undefined, true);
    if (raw.closed_candidates && await this.mirror.markClosedHosts(entry.child, raw)) { raw = this.mirror.merge(raw, await this.mirror.evaluate(entry.child, drainExpr, false, undefined, true)); }
    if (raw.resync) throw new Error('resync');
    delete raw.closed_candidates; delete raw.full_pending; // Controller-private discovery signal never enters the strict rebased delta schema.
    // Row 486: a child frame's media playing joins the page's header (a player in a cross-origin frame plays for its Tab).
    const playing = raw.media_playing === true; delete raw.media_playing;
    const delta = rebaseDelta(raw, entry.slot), ops = delta.ops;
    // A frame the child added is mounted from the child's world, like the page's own.
    for (const op of ops) if (op.op === 'children') await this.nest(stream, entry, op.nodes, policy, tab, holdBulk, job);
    if (raw.sheets?.length) {
      const pending = (entry.pendingSheets ??= []);
      for (const sheet of raw.sheets) {
        const idx = pending.findIndex(item => item.id === sheet.id);
        if (idx >= 0) pending[idx] = sheet; else pending.push(sheet);
      }
    }
    let sheetOps = [];
    if (!holdBulk && entry.pendingSheets?.length) {
      const pending = [...entry.pendingSheets];
      sheetOps = await this.sheetOps(entry.child, entry.slot, pending);
      entry.pendingSheets.splice(0, pending.length);
    }
    const header = { playing, loaded: delta.loaded ?? 0, focus: { focused: delta.focused, focus_visible: delta.focus_visible === true, selection: delta.selection }, scroll: JSON.stringify(delta.scroll), fragment: delta.fragment ?? null };
    // The child's window position is its header, not an op: forward its changes.
    if (header.scroll !== entry.scroll) ops.push({ op: 'scroll', id: entry.documentId, scroll: delta.scroll });
    if (header.fragment !== entry.fragment) ops.push({ op: 'fragment', id: entry.documentId, fragment: header.fragment });
    // Morphed child nodes (a new page node under a viewer id) are changed input targets too.
    return { entry, header, ops, sheetOps, resources: delta.resources, changed: delta.changed, news: ops.length > 0 || sheetOps.length > 0 || delta.resources.length > 0 || header.playing !== entry.playing || JSON.stringify(header.focus) !== JSON.stringify(entry.focus) };
  }
  // Whether an element's frame is copied, or its copy is on its way: no opaque region then.
  has(stream, owner) { return stream.frames.has(owner) || [...this.jobs(stream)].some(job => job.kind === 'mount' && job.owner === owner); }
  // Focus inside an attached child (the page's focus is its owner): the child's leaf and selection, through nested children.
  project(stream, source) {
    if (!source || source.resync) return source;
    if (this.holding(stream)) source = { ...source, snapshot_complete: false, snapshot_viewport_complete: false };
    let view = source, at = source.focused;
    for (let depth = 0; at && depth <= MAX_DEPTH; depth++) {
      const entry = stream.frames.get(at); if (!entry) break;
      view = { ...view, focused: entry.focus.focused ?? view.focused, focus_visible: entry.focus.focused ? entry.focus.focus_visible : view.focus_visible, selection: entry.focus.selection ?? view.selection }; at = entry.focus.focused;
    }
    return view;
  }
  // §2a: child crop bounds are clipped to the current frame content viewport (a nested child's, to every host's too).
  async regionBoxes(stream, parent, tab, policy) {
    const out=[], placed=new Map(); // slot => the child's content box and visible clip in top-level coordinates
    const intersect=(a,b)=>{const x=Math.max(a[0],b[0]),y=Math.max(a[1],b[1]);return [x,y,Math.max(0,Math.min(a[0]+a[2],b[0]+b[2])-x),Math.max(0,Math.min(a[1]+a[3],b[1]+b[3])-y)];};
    const mergeOrigin=(base,extra)=>{
      if(!base)return null;
      if(!Number.isSafeInteger(base.scroll_gen)&&!Number.isSafeInteger(extra?.scroll_gen))return base;
      return {...base,scroll_gen:(Number.isSafeInteger(base.scroll_gen)?base.scroll_gen:0)+(Number.isSafeInteger(extra?.scroll_gen)?extra.scroll_gen:0)};
    };
    const currentChild = async entry => await this.loaderId(entry.child).catch(() => null) === entry.loaderId;
    for(const [owner,entry] of [...stream.frames]){
      if(stream.frames.get(owner)!==entry)continue;
      const host=this.hostWorld(stream,entry),at=entry.hostSlot?placed.get(entry.hostSlot):{offset:[0,0],distorted:false,page_origin:null};
      if(!host||!at)continue;
      if(!await currentChild(entry)) continue;
      try {
        await this.mirror.protectTargets(entry.child,tab,policy,`frame:${entry.child.frame.id}:${entry.loaderId}:`);
        // A frame owner with no visible box (a 0x0 iframe in a closed dialog) holds no region; it must not fail the page's others.
        const geometry=await this.mirror.evaluate(host,`${host.ref}.regionShape(${JSON.stringify(entry.hostSlot?localId(owner):owner)})`).catch(error=>{if(error?.message==='MP-11: mirror observation unavailable')return null;throw error;});
        if(!geometry||geometry.moved)continue;
        const [hx,hy]=at.offset,distorted=geometry.distorted||at.distorted,content=[geometry.contentBox[0]+hx,geometry.contentBox[1]+hy,geometry.contentBox[2],geometry.contentBox[3]];
        let clip=[geometry.clip[0]+hx,geometry.clip[1]+hy,geometry.clip[2],geometry.clip[3]];
        if(at.clip)clip=intersect(clip,at.clip);
        const page_origin=entry.hostSlot?mergeOrigin(at.page_origin,geometry.page_origin):(geometry.page_origin??null);
        const boxes=(await this.mirror.evaluate(entry.child,`${entry.child.ref}.regionBoxes()`)).filter(b=>!this.has(stream,rebaseId(b.id,entry.slot)));
        if(!await currentChild(entry)) continue;
        placed.set(entry.slot,{offset:[content[0],content[1]],clip:intersect(content,clip),distorted,page_origin});
        const [ox,oy,w,h]=content;
        for(const b of boxes){
          const [x,y,bw,bh]=b.clip,left=Math.max(x+ox,ox,clip[0]),top=Math.max(y+oy,oy,clip[1]);
          const right=Math.min(x+ox+bw,ox+w,clip[0]+clip[2]),bottom=Math.min(y+oy+bh,oy+h,clip[1]+clip[3]);
          const boxOrigin=mergeOrigin(page_origin,b.page_origin);
          if(right>left&&bottom>top)out.push({id:rebaseId(b.id,entry.slot),box:[b.box[0]+ox,b.box[1]+oy,b.box[2],b.box[3]],clip:[left,top,right-left,bottom-top],distorted:b.distorted||distorted,media:b.media===true,...(boxOrigin?{page_origin:boxOrigin}:{})});
        }
      } catch (error) {
        const hostEntry = entry.hostSlot ? stream.frameSlots.get(entry.hostSlot) : null;
        if (await currentChild(entry) && (!entry.hostSlot || hostEntry && await currentChild(hostEntry))) throw error;
      }
    }
    return out;
  }
  // A child's content origin and scale in top-level coordinates: its owner in the host's world, then the host's own.
  async origin(stream, entry, top) {
    const host = this.hostWorld(stream, entry) ?? top, own = await this.mirror.evaluate(host, `${host.ref}.frameOrigin(${JSON.stringify(entry.hostSlot ? localId(entry.owner) : entry.owner)})`);
    if (!entry.hostSlot) return own;
    const up = await this.origin(stream, stream.frameSlots.get(entry.hostSlot), top), [sx, sy] = [up[2] ?? 1, up[3] ?? 1];
    return [up[0] + sx * own[0], up[1] + sy * own[1], sx * (own[2] ?? 1), sy * (own[3] ?? 1)];
  }
  // Viewport boxes of child opaque regions, in top-level coordinates.
  async opaqueBoxes(stream, parent) {
    const out = [];
    for (const entry of stream.frames.values()) {
      if (this.busy(stream, entry)) continue;
      try {
        const origin = await this.origin(stream, entry, parent);
        const boxes = await this.mirror.evaluate(entry.child, `${entry.child.ref}.opaqueBoxes()`);
        const place = box => [origin[0] + (origin[2] ?? 1) * box[0], origin[1] + (origin[3] ?? 1) * box[1], (origin[2] ?? 1) * box[2], (origin[3] ?? 1) * box[3]];
        for (const { id, box, ink, distorted, tag, foreign, posterOnly } of boxes) if (!foreign || !this.has(stream, rebaseId(id, entry.slot))) out.push({ id: rebaseId(id, entry.slot), box: place(box), ...(ink ? { ink: place(ink) } : {}), ...(foreign ? { foreign: true } : {}), ...(posterOnly ? { posterOnly: true } : {}), ...(distorted ? { distorted, tag } : {}) });
      } catch {}
    }
    return out;
  }
}
