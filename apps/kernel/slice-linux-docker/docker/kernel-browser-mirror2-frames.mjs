// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: cross-origin child frames (plan 2.4). The same v2 observer
// runs in each child frame's own isolated world, reached through the page's
// CDP session (in-process frames) or the frame's flat OOPIF session. Child ids
// and resource keys are rebased per frame slot; a frame that cannot be
// attached stays an opaque region, painted only from masked captures. A child
// can host further cross-origin frames (an ad slot's safeframe and its creative):
// each is attached from its host's world, down to MAX_DEPTH levels.
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';

export const FRAME_SLOT = 1e9, KEY_SLOT = 1e6;
const MAX_FRAMES = 16, MAX_DEPTH = 4, WORLD = 'chariox-mirror-frame', NEAR_VIDEO_VIEWPORTS = 1.25, MAX_NEAR_VIDEO_FRAMES = 4;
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
  fonts: () => ({ required: same, absent: same }), gutter: () => ({ width: same, hidden: same }),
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

const intersectRect = (a, b) => {
  const x = Math.max(a[0], b[0]), y = Math.max(a[1], b[1]);
  const w = Math.max(0, Math.min(a[0] + a[2], b[0] + b[2]) - x);
  const h = Math.max(0, Math.min(a[1] + a[3], b[1] + b[3]) - y);
  return [x, y, w, h];
};
const rectVisibleArea = (rect, viewport) => {
  if (!Array.isArray(rect) || rect.length !== 4 || !viewport || !(viewport.width > 0 && viewport.height > 0)) return 0;
  const [, , w, h] = intersectRect(rect, [0, 0, viewport.width, viewport.height]);
  return w * h;
};
// Row 3058: near-viewport band for off-screen cross-origin frames so embedded <video> players
// pre-capture their decoded start frame before scrolling into view, matching top-document videos.
const nearFrameDistance = (rect, viewport) => {
  if (!Array.isArray(rect) || rect.length !== 4 || !viewport || !(viewport.width > 0 && viewport.height > 0)) return -1;
  const [x, y, width, height] = rect;
  if (!(width >= 2 && height >= 2)) return -1;
  const marginY = Math.max(240, Math.ceil(viewport.height * NEAR_VIDEO_VIEWPORTS));
  const marginX = Math.max(160, Math.ceil(viewport.width * 0.5));
  if (x + width <= -marginX || x >= viewport.width + marginX || y + height <= -marginY || y >= viewport.height + marginY) return -1;
  const dx = x + width <= 0 ? -(x + width) : x >= viewport.width ? x - viewport.width : 0;
  const dy = y + height <= 0 ? -(y + height) : y >= viewport.height ? y - viewport.height : 0;
  return dy * 10000 + dx;
};
// Prioritize visible frames first, then frames ahead in the scroll direction (attached before entering view),
// then nearby frames behind, then far off-screen frames, and hidden/0x0 frames last.
function framePriority(rect, viewport, scrollDirY = 0, scrollDirX = 0) {
  if (!Array.isArray(rect) || rect.length !== 4 || !(rect[2] > 0 && rect[3] > 0)) {
    return { tier: 3, visible: 0, distance: Infinity, rawDistance: Infinity };
  }
  if (!viewport || !(viewport.width > 0 && viewport.height > 0)) {
    return { tier: 1, visible: 0, distance: 0, rawDistance: 0 };
  }
  const visible = rectVisibleArea(rect, viewport);
  if (visible > 0) return { tier: 0, visible, distance: 0, rawDistance: 0 };
  const dyBelow = Math.max(0, rect[1] - viewport.height);
  const dyAbove = Math.max(0, -(rect[1] + rect[3]));
  const dxRight = Math.max(0, rect[0] - viewport.width);
  const dxLeft = Math.max(0, -(rect[0] + rect[2]));
  const aheadY = Math.max(viewport.height * 2, 1200);
  const behindY = Math.max(viewport.height * 0.75, 450);
  const aheadX = Math.max(viewport.width * 1.5, 600);
  const behindX = Math.max(viewport.width * 0.5, 300);
  const yLimit = scrollDirY < 0 ? (dyAbove > 0 ? aheadY : behindY) : (dyBelow > 0 ? aheadY : behindY);
  const xLimit = scrollDirX < 0 ? (dxLeft > 0 ? aheadX : behindX) : (dxRight > 0 ? aheadX : behindX);
  const dy = dyBelow + dyAbove, dx = dxRight + dxLeft;
  const rawDistance = Math.hypot(dy, dx);
  const inLookAhead = dy <= yLimit && dx <= xLimit;
  const yAhead = scrollDirY < 0 ? dyAbove : dyBelow;
  const yBehind = scrollDirY < 0 ? dyBelow : dyAbove;
  const xAhead = scrollDirX < 0 ? dxLeft : dxRight;
  const xBehind = scrollDirX < 0 ? dxRight : dxLeft;
  const weighted = (yAhead * 0.5) + yBehind + (xAhead * 0.5) + xBehind;
  return { tier: inLookAhead ? 1 : 2, visible: 0, distance: inLookAhead ? weighted : rawDistance, rawDistance };
}
const comparePriority = (a, b) =>
  (a.tier - b.tier)
  || (a.tier === 0 ? b.visible - a.visible : a.distance - b.distance)
  || (a.rawDistance - b.rawDistance);
const canEvictVictim = (incoming, victim, viewport) => {
  if (!victim || victim.tier === 0) return false;
  if (incoming.tier === 0) return true;
  if (incoming.tier > 1) return false;
  const keepMargin = Math.max((viewport?.height ?? 800) * 0.75, 500);
  if (victim.rawDistance <= keepMargin) return false;
  return comparePriority(incoming, victim) < 0;
};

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
    const read = sheet => {
      const key = `${sheet.url}\0${sheet.text ?? ''}`; // an inline sheet's address is its document's: its imports start there
      if (!reads.has(key)) {
        reads.set(key, this.mirror.crossOriginSheet(child, sheet.url, null, false, sheet.text).catch(error => {
          if (error?.mirrorReason === 'css_incomplete') throw error;
          this.failed('sheet', error);
          return null;
        }));
      }
      return reads.get(key);
    };
    for (let at = 0; at < sheets.length; at += 4) {
      const batch = await Promise.all(sheets.slice(at, at + 4).map(async sheet => {
        // An incomplete copy is never published: the verdict reaches the caller, which shows the frame as video.
        const text = await read(sheet);
        return text !== null ? [rebaseOp({ op: 'css', id: sheet.id, css: text }, slot)] : [];
      }));
      ops.push(...batch.flat());
    }
    return ops;
  }
  // Allocate monotonic frame slots within 1..999 so rebased resource keys (`r<slot*1e6+k>`) stay within the viewer's
  // 9-digit schema without ever reusing an evicted slot on the same viewer document (the next credit resets at >= 900).
  nextSlot(stream) {
    if ((stream.frameSlot ?? 0) >= 999) return null;
    return ++stream.frameSlot;
  }
  disposeChild(stream, entry) {
    const child = entry?.child;
    if (!child?.connection?.send || !stream?.id) return;
    const drop = `globalThis.__charioxMirror2?.drop?.(${JSON.stringify(String(stream.id))})`;
    const params = { expression: drop, ...(Number.isSafeInteger(child.contextId) ? { contextId: child.contextId } : {}), returnByValue: true };
    Promise.resolve(child.connection.send('Runtime.evaluate', params, child.sessionId)).catch(() => {});
  }
  // Evict a far-off-screen attached frame without touching Chrome's live iframe DOM (so playing media never restarts).
  evict(stream, entry, ops) {
    const slots = [];
    const collect = target => {
      slots.push(target.slot);
      this.disposeChild(stream, target);
      for (const nested of [...stream.frames.values()]) if (nested.hostSlot === target.slot) collect(nested);
    };
    collect(entry);
    for (const slot of slots) {
      this.mirror.regions?.retireSlot?.(stream, slot);
      if (stream.tileHashes) for (const id of [...stream.tileHashes.keys()]) if (slotOf(id) === slot) stream.tileHashes.delete(id);
      if (stream.opaqueStills) for (const id of [...stream.opaqueStills]) if (slotOf(id) === slot) stream.opaqueStills.delete(id);
      if (stream.realStills) for (const id of [...stream.realStills]) if (slotOf(id) === slot) stream.realStills.delete(id);
      if (stream.resources) for (const [key, res] of [...stream.resources]) if (res?.slot === slot) stream.resources.delete(key);
    }
    this.forget(stream, entry, { evicting: true });
    if (entry.hostSlot === 0) {
      const pendingPublish = Boolean(stream.regionRecords && !stream.regionRecords.has(entry.owner));
      (stream.deferredFrames ??= new Map()).set(entry.owner, { hostSlot: entry.hostSlot, depth: entry.depth, ...(pendingPublish ? { pendingPublish: true } : {}) });
    }
    ops.push({ op: 'children', id: entry.owner, children: [], nodes: [] });
  }
  async measureRects(host, ids) {
    if (!ids.length || typeof this.mirror?.evaluate !== 'function') return null;
    const raw = await this.mirror.evaluate(host, `${host.ref}.frameRects(${JSON.stringify(ids)})`).catch(() => null);
    return raw && typeof raw === 'object' ? raw : null;
  }
  // A child document mounted under its owner (an element of `host`, at slot `hostSlot`): its records, ops and resources in
  // viewer ids, with the cross-origin frames it hosts attached below it.
  async mount(host, hostSlot, stream, owner, frame, policy, tab, depth, holdBulk = false) {
    // A src mutation can replace the mirror owner while Chrome keeps its frame.
    // Its observer belongs to this subscription: only the new owner may drain it.
    for (const previous of [...stream.frames.values()]) if (previous.child.frame.id === frame.id) this.forget(stream, previous);
    const slot = this.nextSlot(stream);
    if (!slot) throw new Error('MP-11: frame slot budget exhausted');
    const child = await this.world(host, frame, stream.id);
    const loaderId = await this.loaderId(child);
    const snap = await this.snapshot(child, loaderId, policy, tab, slot, stream, holdBulk);
    const entry = { slot, owner, child, loaderId, hostSlot, depth, documentId: rebaseId(snap.nodes[0].id, slot), scroll: JSON.stringify(snap.scroll), fragment: snap.fragment ?? null, focus: rebaseFocus(snap, slot), playing: snap.media_playing === true, opaqueCount: Number.isInteger(snap.opaque_count) ? snap.opaque_count : 0, videoReadyGen: Number.isInteger(snap.video_ready_gen) ? snap.video_ready_gen : 0, pendingSheets: [...(snap.deferredRawSheets ?? [])] };
    stream.frames.set(owner, entry); stream.frameSlots.set(slot, entry);
    stream.deferredFrames?.delete(owner);
    const records = snap.nodes.map(r => rebaseRecord(r, slot));
    // The child's own fragment (its header) is its document record's (protocol 503).
    records[0] = { ...records[0], parent: owner, ...(entry.fragment ? { fragment: entry.fragment } : {}) };
    const out = { records, ops: [], sheetOps: [...snap.sheetOps], resources: snap.resources.map(d => ({ ...d, key: rebaseKey(d.key, slot), slot })) };
    if (snap.scroll[0] || snap.scroll[1]) out.ops.push({ op: 'scroll', id: records[0].id, scroll: snap.scroll });
    out.ops.push(...(snap.ops ?? []).map(op => rebaseOp(op, slot)));
    await this.nest(stream, entry, out, records, policy, tab, holdBulk);
    return out;
  }
  // The frames a child's records announce: attached from the child's world, or opaque regions. A nested frame with no
  // area (a tracking pixel, an unfilled slot) stays opaque so it cannot use the stream's frame budget before a visible one.
  async nest(stream, entry, out, records, policy, tab, holdBulk = false) {
    const foreign = records.filter(r => r.foreign), visible = foreign.filter(r => r.size?.[0] > 0 && r.size?.[1] > 0).map(r => r.id);
    const hidden = foreign.map(r => r.id).filter(id => !visible.includes(id));
    const nested = await this.attach(entry.child, stream, visible, policy, tab, entry.slot, entry.depth + 1, holdBulk).catch(error => { this.failed('nest', error); return { records: [], ops: [], sheetOps: [], opaque: visible }; });
    this.mirror.opaque(records, [...nested.opaque, ...hidden]);
    out.records.push(...nested.records); out.ops.push(...nested.ops); if (nested.sheetOps?.length) (out.sheetOps ??= []).push(...nested.sheetOps); out.resources.push(...(nested.resources ?? []));
  }
  // Attach every foreign frame named in this packet's records (ids of `hostSlot`'s document); frames that cannot be
  // attached become opaque regions, while top-level frames deferred solely by MAX_FRAMES stay kind:'frame' so scroll
  // rebalancing can attach them ahead of the viewport without reloading Chrome's live iframe.
  async attach(host, stream, foreignIds, policy, tab, hostSlot = 0, depth = 1, holdBulk = false) {
    const out = { records: [], ops: [], sheetOps: [], opaque: [] };
    if (!foreignIds.length) return out;
    const owners = depth > MAX_DEPTH ? new Map() : await this.owners(host);
    const candidates = [];
    for (const id of foreignIds) {
      const frame = owners.get(hostSlot ? localId(id) : id);
      if (!frame) { this.failed('unowned', `${owners.size} owners`); out.opaque.push(id); continue; }
      candidates.push({ id, frame });
    }
    if (!candidates.length) return out;
    const viewport = this.mirror?.host?.pageSize?.(tab?.tab_id ?? stream.tab_id) ?? null;
    const scrollDirY = stream.scrollDirY ?? 0, scrollDirX = stream.scrollDirX ?? 0;
    let rects = null;
    if (hostSlot === 0 && (stream.frames.size + candidates.length > MAX_FRAMES || candidates.length > 1)) {
      const topAttached = [...stream.frames.values()].filter(entry => entry.hostSlot === 0).map(entry => entry.owner);
      rects = await this.measureRects(host, [...new Set([...candidates.map(c => c.id), ...topAttached])]);
      if (rects) {
        for (const item of candidates) item.score = framePriority(rects[item.id], viewport, scrollDirY, scrollDirX);
        candidates.sort((a, b) => comparePriority(a.score, b.score));
      }
    }
    for (const item of candidates) {
      if ((stream.frameSlot ?? 0) >= 999) {
        if (hostSlot === 0) (stream.deferredFrames ??= new Map()).set(item.id, { hostSlot, depth, pendingPublish: true });
        else out.opaque.push(item.id);
        continue;
      }
      if (stream.frames.size >= MAX_FRAMES) {
        if (hostSlot === 0) {
          let victim = null;
          if (rects && item.score) {
            for (const entry of stream.frames.values()) {
              if (entry.hostSlot !== 0) continue;
              const score = framePriority(rects[entry.owner], viewport, scrollDirY, scrollDirX);
              if (canEvictVictim(item.score, score, viewport) && (!victim || comparePriority(score, victim.score) > 0)) {
                victim = { entry, score };
              }
            }
          }
          if (victim) {
            this.evict(stream, victim.entry, out.ops);
          } else {
            (stream.deferredFrames ??= new Map()).set(item.id, { hostSlot, depth, pendingPublish: true });
            continue;
          }
        } else {
          this.failed('unowned', `${owners.size} owners`);
          out.opaque.push(item.id);
          continue;
        }
      }
      try {
        const mounted = await this.mount(host, hostSlot, stream, item.id, item.frame, policy, tab, depth, holdBulk);
        out.records.push(...mounted.records); out.ops.push(...mounted.ops); if (mounted.sheetOps?.length) out.sheetOps.push(...mounted.sheetOps); out.resources = [...(out.resources ?? []), ...mounted.resources];
      } catch (error) { this.failed('attach', error); out.opaque.push(item.id); }
    }
    return out;
  }
  // Rebalance top-level cross-origin frames across scroll: evict far-off-screen observers and mount
  // visible or scroll-direction look-ahead frames BEFORE they enter the viewport.
  async rebalance(stream, policy, tab, holdBulk = false) {
    const out = { ops: [], sheetOps: [], resources: [], changed: [], opaqueGrew: false };
    if (!stream.deferredFrames?.size) return out;
    for (const [owner, meta] of [...stream.deferredFrames]) {
      if (stream.frames.has(owner) || (!meta?.pendingPublish && stream.regionRecords && !stream.regionRecords.has(owner))) {
        stream.deferredFrames.delete(owner);
      }
    }
    if (!stream.deferredFrames.size) return out;
    const parent = this.mirror.parentWorld?.(stream) ?? stream.world;
    if (!parent) return out;
    const deferredIds = [...stream.deferredFrames.keys()];
    const topAttached = [...stream.frames.values()].filter(entry => entry.hostSlot === 0);
    const rects = await this.measureRects(parent, [...new Set([...deferredIds, ...topAttached.map(e => e.owner)])]);
    if (!rects) return out;
    const viewport = this.mirror?.host?.pageSize?.(tab?.tab_id ?? stream.tab_id) ?? null;
    const scrollDirY = stream.scrollDirY ?? 0, scrollDirX = stream.scrollDirX ?? 0;
    const freeSlots = Math.max(0, MAX_FRAMES - stream.frames.size);
    const wanting = deferredIds
      .map(owner => ({ owner, meta: stream.deferredFrames.get(owner), score: framePriority(rects[owner], viewport, scrollDirY, scrollDirX) }))
      .filter(item => item.score.tier <= 1 || (freeSlots > 0 && item.score.tier <= 2))
      .sort((a, b) => comparePriority(a.score, b.score));
    if (!wanting.length) return out;
    const victims = topAttached
      .map(entry => ({ entry, score: framePriority(rects[entry.owner], viewport, scrollDirY, scrollDirX) }))
      .sort((a, b) => comparePriority(b.score, a.score));
    const plan = [];
    let available = freeSlots;
    const usedVictims = new Set();
    for (const item of wanting) {
      if (available > 0) {
        plan.push({ item, victim: null });
        available--;
      } else {
        const victim = victims.find(v => !usedVictims.has(v.entry.owner) && canEvictVictim(item.score, v.score, viewport));
        if (!victim) continue;
        usedVictims.add(victim.entry.owner);
        plan.push({ item, victim: victim.entry });
      }
    }
    if (!plan.length) return out;
    const owners = await this.owners(parent);
    for (const { item, victim } of plan) {
      if ((stream.frameSlot ?? 0) >= 999) break;
      const frame = owners.get(item.owner);
      if (!frame) { stream.deferredFrames.delete(item.owner); continue; }
      if (stream.frames.size >= MAX_FRAMES) {
        if (!victim || stream.frames.get(victim.owner) !== victim) continue;
        this.evict(stream, victim, out.ops);
      }
      try {
        const mounted = await this.mount(parent, 0, stream, item.owner, frame, policy, tab, item.meta?.depth ?? 1, holdBulk);
        out.ops.push({ op: 'children', id: item.owner, children: [mounted.records[0].id], nodes: mounted.records }, ...mounted.ops);
        if (mounted.sheetOps?.length) out.sheetOps.push(...mounted.sheetOps);
        out.resources.push(...mounted.resources);
        if ((stream.frames.get(item.owner)?.opaqueCount ?? 0) > 0 || mounted.records.some(r => r.kind === 'tile' || r.foreign)) out.opaqueGrew = true;
      } catch (error) {
        if (error?.mirrorReason === 'css_incomplete') throw error;
        stream.deferredFrames.delete(item.owner);
        this.failed('rebalance', error);
      }
    }
    return out;
  }
  // The entry and everything mounted below it are gone (navigated child, lost world).
  forget(stream, entry, { evicting = false } = {}) {
    stream.frames.delete(entry.owner); stream.frameSlots.delete(entry.slot);
    if (!evicting && stream.deferredFrames?.size > 0) stream.scrollRebalancePending = true;
    if (stream.deferredSheets?.length) stream.deferredSheets = stream.deferredSheets.filter(op => slotOf(op.id) !== entry.slot);
    for (const nested of [...stream.frames.values()]) if (nested.hostSlot === entry.slot) this.forget(stream, nested, { evicting });
  }
  hasPendingSheets(stream) {
    for (const entry of stream.frames?.values() ?? []) if (entry.pendingSheets?.length) return true;
    return false;
  }
  async dueSheets(stream, budget) {
    const out = []; let remaining = budget;
    for (const entry of [...stream.frames?.values() ?? []]) {
      if (!entry.pendingSheets?.length || remaining <= 0) continue;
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
  hostWorld(stream, entry) { return entry.hostSlot ? stream.frameSlots.get(entry.hostSlot)?.child : this.mirror.parentWorld?.(stream); }
  // Deltas of attached children; a navigated child is re-snapshotted under its owner.
  async drain(stream, policy, tab, holdBulk = false) {
    const out = { ops: [], sheetOps: [], resources: [], changed: [], opaqueGrew: false, videoReadyGrew: false };
    // Each child attached when the credit began, once: a re-mounted child re-enters the map and is drained next credit.
    for (const [owner, entry] of [...stream.frames]) {
      if (stream.frames.get(owner) !== entry) continue; // forgotten with the child that hosted it
      try {
        const loaderId = await this.loaderId(entry.child);
        if (loaderId !== entry.loaderId) throw new Error('navigated');
        const drainExpr = holdBulk ? `${entry.child.ref}.drain(true)` : `${entry.child.ref}.drain()`;
        let raw = await this.mirror.evaluate(entry.child, drainExpr, false, undefined, true);
        if (raw.closed_candidates && await this.mirror.markClosedHosts(entry.child, raw)) { raw = this.mirror.merge(raw, await this.mirror.evaluate(entry.child, drainExpr, false, undefined, true)); }
        if (raw.resync) throw new Error('resync');
        delete raw.closed_candidates; delete raw.full_pending; delete raw.turn; // Controller-private discovery signal never enters the strict rebased delta schema.
        // Row 486: a child frame's media playing joins the page's header (a player in a cross-origin frame plays for its Tab).
        entry.playing = raw.media_playing === true; delete raw.media_playing;
        if (Number.isInteger(raw.opaque_count)) {
          if (raw.opaque_count > (entry.opaqueCount ?? 0)) out.opaqueGrew = true;
          entry.opaqueCount = raw.opaque_count;
        }
        delete raw.opaque_count;
        const nextVideoReadyGen = Number.isInteger(raw.video_ready_gen) ? raw.video_ready_gen : 0;
        if (nextVideoReadyGen > (entry.videoReadyGen ?? 0)) out.videoReadyGrew = true;
        entry.videoReadyGen = nextVideoReadyGen;
        delete raw.video_ready_gen;
        const delta = rebaseDelta(raw, entry.slot), ops = [], resources = [...delta.resources];
        // A frame the child added is attached from the child's world, like the page's own.
        for (const op of delta.ops) {
          if (op.op !== 'children') { ops.push(op); continue; }
          const added = { records: op.nodes, ops: [], sheetOps: [], resources: [] };
          await this.nest(stream, entry, added, op.nodes, policy, tab, holdBulk);
          ops.push({ ...op, nodes: added.records }, ...added.ops);
          if (added.sheetOps.length) out.sheetOps.push(...added.sheetOps);
          resources.push(...added.resources);
        }
        if (raw.sheets?.length) {
          const pending = (entry.pendingSheets ??= []);
          for (const sheet of raw.sheets) {
            const idx = pending.findIndex(item => item.id === sheet.id);
            if (idx >= 0) pending[idx] = sheet; else pending.push(sheet);
          }
        }
        let resolvedSheets = [];
        if (!holdBulk && entry.pendingSheets?.length) {
          const pending = [...entry.pendingSheets];
          resolvedSheets = await this.sheetOps(entry.child, entry.slot, pending);
          entry.pendingSheets.splice(0, pending.length);
        }
        // Morphed child nodes (a new page node under a viewer id) are changed input targets too.
        out.ops.push(...ops); out.sheetOps.push(...resolvedSheets); out.changed.push(...delta.changed); out.resources.push(...resources);
        entry.focus = { focused: delta.focused, focus_visible: delta.focus_visible === true, selection: delta.selection };
        // The child's window position is its header, not an op: forward its changes.
        if (JSON.stringify(delta.scroll) !== entry.scroll) { entry.scroll = JSON.stringify(delta.scroll); out.ops.push({ op: 'scroll', id: entry.documentId, scroll: delta.scroll }); }
        if ((delta.fragment ?? null) !== entry.fragment) { entry.fragment = delta.fragment ?? null; out.ops.push({ op: 'fragment', id: entry.documentId, fragment: entry.fragment }); }
      } catch (error) {
        if (error?.mirrorReason === 'css_incomplete') throw error; // the page falls back to video
        // New child document (or lost world): fresh snapshot replaces the owner's child.
        this.forget(stream, entry);
        try {
          const host = this.hostWorld(stream, entry); if (!host) continue;
          const frame = (await this.owners(host)).get(entry.hostSlot ? localId(owner) : owner); if (!frame) continue;
          const mounted = await this.mount(host, entry.hostSlot, stream, owner, frame, policy, tab, entry.depth, holdBulk);
          out.ops.push({ op: 'children', id: owner, children: [mounted.records[0].id], nodes: mounted.records }, ...mounted.ops);
          if (mounted.sheetOps?.length) out.sheetOps.push(...mounted.sheetOps);
          out.resources.push(...mounted.resources);
        } catch (error) { if (error?.mirrorReason === 'css_incomplete') throw error; }
      }
    }
    return out;
  }
  // Focus inside an attached child (the page's focus is its owner): the child's leaf and selection, through nested children.
  project(stream, source) {
    if (!source || source.resync) return source;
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
    const viewport = this.mirror?.host?.pageSize?.(tab?.tab_id ?? stream.tab_id) ?? null;
    const topOwners = [...stream.frames.values()].filter(e => !e.hostSlot).map(e => e.owner);
    const topRects = viewport && topOwners.length ? await this.measureRects(parent, topOwners) : null;
    for(const [owner,entry] of [...stream.frames]){
      if(stream.frames.get(owner)!==entry)continue;
      if(!entry.hostSlot&&topRects&&Object.hasOwn(topRects,owner)&&rectVisibleArea(topRects[owner],viewport)<=0)continue;
      const host=this.hostWorld(stream,entry),at=entry.hostSlot?placed.get(entry.hostSlot):{offset:[0,0],distorted:false,page_origin:null};
      if(!host||!at)continue;
      try {
        // Check host visibility before paying child CDP calls (loaderId, protectTargets, child.regionBoxes).
        const geometry=await this.mirror.evaluate(host,`${host.ref}.regionShape(${JSON.stringify(entry.hostSlot?localId(owner):owner)})`).catch(error=>{if(error?.message==='MP-11: mirror observation unavailable')return null;throw error;});
        if(!geometry||geometry.moved)continue;
        if(!await currentChild(entry)) continue;
        await this.mirror.protectTargets(entry.child,tab,policy,`frame:${entry.child.frame.id}:${entry.loaderId}:`);
        const [hx,hy]=at.offset,distorted=geometry.distorted||at.distorted,content=[geometry.contentBox[0]+hx,geometry.contentBox[1]+hy,geometry.contentBox[2],geometry.contentBox[3]];
        let clip=[geometry.clip[0]+hx,geometry.clip[1]+hy,geometry.clip[2],geometry.clip[3]];
        if(at.clip)clip=intersect(clip,at.clip);
        if(viewport)clip=intersect(clip,[0,0,viewport.width,viewport.height]);
        if(!(clip[2]>0&&clip[3]>0))continue;
        const page_origin=entry.hostSlot?mergeOrigin(at.page_origin,geometry.page_origin):(geometry.page_origin??null);
        const boxes=(await this.mirror.evaluate(entry.child,`${entry.child.ref}.regionBoxes()`)).filter(b=>!stream.frames.has(rebaseId(b.id,entry.slot)));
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
  // Viewport boxes of child opaque regions, in top-level coordinates, clipped to the visible top-level page so far
  // off-screen frames cost no bytes or CDP calls. Also inspects at most MAX_NEAR_VIDEO_FRAMES closest near-viewport
  // off-screen media frames so embedded cross-origin <video> players pre-capture their start picture before scroll.
  async opaqueBoxes(stream, parent, viewport = this.mirror?.host?.pageSize?.(stream.tab_id) ?? null) {
    const out = [];
    if (!stream.frames?.size) return out;
    const vp = viewport && viewport.width > 0 && viewport.height > 0 ? [0, 0, viewport.width, viewport.height] : null;
    const topOwners = [...stream.frames.values()].filter(e => !e.hostSlot).map(e => e.owner);
    const topRects = vp && topOwners.length ? await this.measureRects(parent, topOwners) : null;
    const topClip = new Map();
    const nearSlots = new Map();
    if (topRects && vp) {
      const nearCandidates = [];
      for (const [owner, entry] of stream.frames) {
        if (entry.hostSlot) continue;
        if (!Object.hasOwn(topRects, owner)) continue;
        const rect = topRects[owner];
        if (!rect || rectVisibleArea(rect, viewport) > 0) continue;
        if (entry.opaqueCount === 0) continue;
        const dist = nearFrameDistance(rect, viewport);
        if (dist >= 0) nearCandidates.push({ slot: entry.slot, dist });
      }
      nearCandidates.sort((a, b) => a.dist - b.dist);
      for (const item of nearCandidates.slice(0, MAX_NEAR_VIDEO_FRAMES)) nearSlots.set(item.slot, item.dist);
    }
    for (const [owner, entry] of stream.frames) {
      let isNearFrame = false;
      if (!entry.hostSlot) {
        if (topRects && Object.hasOwn(topRects, owner)) {
          const rect = topRects[owner];
          if (rect && rectVisibleArea(rect, viewport) > 0) {
            topClip.set(entry.slot, intersectRect(rect, vp));
          } else if (nearSlots.has(entry.slot)) {
            isNearFrame = true;
          } else {
            continue;
          }
        } else if (vp) {
          topClip.set(entry.slot, vp);
        }
      } else {
        const hostClip = topClip.get(entry.hostSlot);
        if (hostClip) {
          topClip.set(entry.slot, hostClip);
        } else if (nearSlots.has(entry.hostSlot)) {
          nearSlots.set(entry.slot, nearSlots.get(entry.hostSlot));
          isNearFrame = true;
        } else if (topRects) {
          continue;
        }
      }
      try {
        const origin = await this.origin(stream, entry, parent);
        const boxes = await this.mirror.evaluate(entry.child, `${entry.child.ref}.opaqueBoxes()`);
        const place = box => [origin[0] + (origin[2] ?? 1) * box[0], origin[1] + (origin[3] ?? 1) * box[1], (origin[2] ?? 1) * box[2], (origin[3] ?? 1) * box[3]];
        const clip = isNearFrame ? null : (topClip.get(entry.slot) ?? vp);
        for (const { id, box, ink, distorted, tag, foreign, posterOnly, video, readyVideo } of boxes) {
          if (foreign && stream.frames.has(rebaseId(id, entry.slot))) continue;
          const placedBox = place(box);
          const placedInk = ink ? place(ink) : null;
          if (isNearFrame) {
            if (foreign || !readyVideo) continue;
            out.push({ id: rebaseId(id, entry.slot), box: placedBox, video: true, nearVideo: true, nearDist: nearSlots.get(entry.slot), ...(distorted ? { distorted, tag } : {}) });
            continue;
          }
          if (clip) {
            const [, , vw, vh] = intersectRect(placedInk ?? placedBox, clip);
            if (!(vw > 0 && vh > 0)) continue;
          }
          out.push({ id: rebaseId(id, entry.slot), box: placedBox, ...(placedInk ? { ink: placedInk } : {}), ...(foreign ? { foreign: true } : {}), ...(posterOnly ? { posterOnly: true } : {}), ...(video ? { video: true } : {}), ...(distorted ? { distorted, tag } : {}) });
        }
      } catch {}
    }
    return out;
  }
}
