// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: §2a kernel-private opaque-region leases.
// Public subscribe/input wiring belongs to 519. No client crop or OS handle.
import { randomUUID } from 'node:crypto';
import { assertNotCancelled, assertCurrentDocument } from './browser-controller-actions.mjs';
import { slotOf } from './kernel-browser-mirror2-frames.mjs';
import {mediaLayerEvidence} from './kernel-browser-media-layers.mjs';

const FLUSH_SCROLL_EXPR = 'typeof requestAnimationFrame==="function"?new Promise(r=>requestAnimationFrame(()=>r(true))):true';

const refuse = (reason, missingReason, extra) => { const error = new Error(`MP-11: ${reason}`); error.mirrorReason = reason; if (missingReason) error.missingReason = missingReason; if (extra) Object.assign(error, extra); throw error; };
const fields = new Set(['mirror_subscription_id', 'generation', 'document_id', 'sequence', 'region_id']);
const id = value => typeof value === 'string' && /^n[1-9][0-9]{0,15}$/.test(value);
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const pageOriginOf = origin => origin && Number.isFinite(origin.pageX) && Number.isFinite(origin.pageY) && Number.isFinite(origin.scale)
  ? Object.freeze({ pageX: origin.pageX, pageY: origin.pageY, scale: origin.scale, ...(Number.isSafeInteger(origin.scroll_gen) ? { scroll_gen: origin.scroll_gen } : {}) })
  : null;
const subpixelSame = (a, b, scale) => {
  if (!a || !b || a.composited !== b.composited || !same(a.viewport, b.viewport)) return false;
  const eps = 1 / Math.max(1, scale) - 1e-6;
  return a.box.every((v, i) => Math.abs(v - b.box[i]) < eps) &&
    ['x', 'y', 'width', 'height'].every(k => Math.abs(a.rect[k] - b.rect[k]) < eps);
};
function regionInSubtree(stream, scrollerId, regionId) {
  if (!scrollerId) return true;
  const records = stream.regionRecords;
  const target = records?.get(scrollerId);
  if (!target || target.kind === 'document' && target.parent === null) return true;
  // A scroller inside a ShadowRoot can scroll light-DOM regions (and their nested shadow regions)
  // projected from any enclosing Shadow host, without affecting sibling regions in the same ShadowRoot.
  let shadowOfHost = null;
  for (let at = scrollerId, depth = 0; at && depth < 4096; depth++) {
    const rec = records.get(at);
    if (!rec) break;
    if (rec.kind === 'shadow' && rec.parent) {
      shadowOfHost ??= new Map();
      if (!shadowOfHost.has(rec.parent)) shadowOfHost.set(rec.parent, at);
    }
    at = rec.parent;
  }
  for (let at = regionId, prev = null, depth = 0; at && depth < 4096; depth++) {
    if (at === scrollerId) return true;
    if (shadowOfHost && shadowOfHost.has(at) && shadowOfHost.get(at) !== prev) return true;
    const rec = records.get(at);
    if (!rec) break;
    prev = at;
    at = rec.parent;
  }
  return false;
}
const LAYOUT_REGION_ATTRS = new Set(['style', 'class', 'hidden', 'open', 'width', 'height', 'dir']);
// Layout-affecting DOM/style mutations (including sibling banner collapses or CSS edits) can shift an active region's
// on-screen crop box without mutating the region node itself or scrolling the page.
export function packetAffectsRegionLayout(ops) {
  return Array.isArray(ops) && ops.some(op => op.op === 'children' || op.op === 'css' || op.op === 'adopted' || (op.op === 'attr' && LAYOUT_REGION_ATTRS.has(op.name)));
}
function clipped(box, {width,height}) {
  if (!Array.isArray(box) || box.length !== 4 || !box.every(Number.isFinite)) refuse('region_geometry');
  const [x,y,w,h] = box, left = Math.max(0,x), top = Math.max(0,y), right = Math.min(width,x+w), bottom = Math.min(height,y+h);
  if (w <= 0 || h <= 0 || right <= left || bottom <= top) refuse('region_geometry');
  return {x:left,y:top,width:right-left,height:bottom-top};
}
function nodeAffectsAncestors(stream, nodeId, ancestorIds) {
  if (ancestorIds.has(nodeId)) return true;
  const records = stream.regionRecords;
  if (!records) return false;
  for (let at = nodeId, depth = 0; at && depth < 1024; depth++) {
    const record = records.get(at);
    if (!record) return false;
    if (record.kind === 'shadow' && record.parent && ancestorIds.has(record.parent) && !ancestorIds.has(at)) return true;
    at = record.parent;
  }
  return false;
}
export class Mirror2Regions {
  constructor(mirror) { this.mirror = mirror; this.host = mirror.host; this.leases = new Map(); }
  hasActiveDisplay(stream, regionId) {
    for (const lease of this.leases.values()) {
      if (lease.mirror_subscription_id === stream.id && lease.region_id === regionId && lease.isAlive() && lease.hasDisplay?.()) return true;
    }
    return false;
  }
  hasPresentedDisplay(stream, regionId) {
    for (const lease of this.leases.values()) {
      if (lease.mirror_subscription_id === stream.id && lease.region_id === regionId && lease.isAlive() && lease.hasPresentedDisplay?.()) return true;
    }
    return false;
  }
  retireSlot(stream, slot) {
    if (!slot) return;
    for (const lease of [...this.leases.values()]) {
      if (lease.mirror_subscription_id === stream.id && slotOf(lease.region_id) === slot) {
        lease.endDirectLease?.();
        void lease.close('frame_evicted').catch(() => {});
      }
    }
  }
  endDirectLeases(stream, scrollerId = null) {
    for (const lease of this.leases.values()) {
      if (lease.mirror_subscription_id === stream.id && regionInSubtree(stream, scrollerId, lease.region_id)) lease.endDirectLease?.();
    }
  }
  // V1-scroll: before a viewer scroll_to runs on the main document, end direct leases up front
  // for any region not yet proven scroll-stationary (strict MP-11 fence for in-flow regions),
  // and return the active main-document region IDs so scrollTo re-measures them synchronously.
  // A container scroll (scrollerId) only touches regions inside that scroller's subtree; a kept
  // scroll-pinned lease re-measures on publish until reconcileScroll confirms it.
  prepareScroll(stream, scrollerId = null) {
    const watch = new Set();
    for (const lease of this.leases.values()) {
      if (!lease.isAlive() || !lease.hasDisplay?.()) continue;
      if (lease.mirror_subscription_id !== stream.id) {
        if (lease.tab_id === stream.tab_id) {
          if (lease.region_id.includes(':') || !lease.isScrollPinned?.()) lease.endDirectLease?.();
          else lease.markMoved?.();
        }
        continue;
      }
      if (!regionInSubtree(stream, scrollerId, lease.region_id)) continue;
      if (lease.region_id.includes(':') || !lease.isScrollPinned?.()) lease.endDirectLease?.();
      else lease.markMoved?.();
      if (!lease.region_id.includes(':')) watch.add(lease.region_id);
    }
    return [...watch];
  }
  // Reconcile each active region lease against the synchronous post-scroll boxes from scrollTo.
  // Stationary sticky/fixed regions keep their direct lease and refresh publishCurrent; any region
  // that moved, clipped, or un-stuck immediately ends its direct lease before the next frame.
  // Always marks sibling viewers on the same tab moved again after scrollTo lands (even when the
  // scrolling viewer had watch.length === 0 -> boxes=null), closing any mid-scrollTo validation race.
  reconcileScroll(stream, boxes, movedAt, scrollerId = null) {
    const byId = new Map();
    for (const box of boxes ?? []) if (box?.id) byId.set(box.id, box);
    for (const lease of this.leases.values()) {
      if (!lease.isAlive() || !lease.hasDisplay?.()) continue;
      if (lease.mirror_subscription_id !== stream.id) {
        if (lease.tab_id === stream.tab_id) {
          if (lease.region_id.includes(':') || !lease.isScrollPinned?.()) lease.endDirectLease?.();
          else lease.markMoved?.();
        }
        continue;
      }
      if (!boxes || !regionInSubtree(stream, scrollerId, lease.region_id)) continue;
      lease.reconcileScrollBox?.(byId.get(lease.region_id), movedAt);
    }
  }
  noteAttrNodes(stream, nodeIds, sequence) {
    const records = stream.regionRecords;
    if (!records?.size) return;
    for (const nodeId of nodeIds ?? []) {
      for (let at = nodeId, depth = 0; at && depth < 1024; depth++) {
        const record = records.get(at);
        if (!record) break;
        if (record.kind === 'shadow' && record.parent) {
          const byHost = stream.shadowHostAttrSequence ??= new Map();
          let byShadow = byHost.get(record.parent);
          if (!byShadow) { byShadow = new Map(); byHost.set(record.parent, byShadow); }
          if ((byShadow.get(at) ?? 0) < sequence) byShadow.set(at, sequence);
        }
        at = record.parent;
      }
    }
  }
  endDirectLeasesForNodes(stream, nodeIds) {
    const ids = nodeIds instanceof Set ? nodeIds : new Set(nodeIds ?? []);
    if (!ids.size) return;
    const affected = [];
    for (const lease of this.leases.values()) {
      if (lease.mirror_subscription_id === stream.id && lease.matchesAnyNode?.(ids)) {
        lease.endDirectLease?.();
        affected.push(lease);
      }
    }
    if (!affected.length) return;
    const leavingTab = this.host.tabs.get(stream.tab_id);
    if (leavingTab && this.mirror.isLeaving?.(leavingTab, stream.world)) {
      for (const lease of affected) void lease.close('leaving_unverified').catch(() => {});
      return;
    }
    stream.pendingAttrRevalidate ??= new Set();
    for (const lease of affected) stream.pendingAttrRevalidate.add(lease);
    if (stream.attrRevalidateScheduled) return;
    stream.attrRevalidateScheduled = true;
    void this.locked(stream, async () => {
      stream.attrRevalidateScheduled = false;
      const batch = [...stream.pendingAttrRevalidate];
      stream.pendingAttrRevalidate.clear();
      const live = batch.filter(l => l.isAlive());
      if (!live.length) return;
      const tab = this.host.tabs.get(stream.tab_id);
      if (!tab) return;
      if (this.mirror.isLeaving?.(tab, stream.world)) {
        for (const lease of live) await lease.close('leaving_unverified');
        return;
      }
      let boxes;
      try { boxes = await this.mirror.regionBoxes(stream, tab); } catch { boxes = null; }
      const viewport = this.host.pageSize(tab.tab_id);
      for (const lease of live) {
        if (!boxes || !lease.reconcileBoxes?.(boxes, viewport)) await lease.close();
      }
    }).catch(() => {});
  }
  // Re-measure live leases on this stream once per coalesced layout-affecting DOM delta so sibling/document layout shifts
  // retire moved region crops immediately instead of waiting for new damage inside the stale crop box.
  revalidateStreamLeases(stream) {
    let hasLive = false;
    for (const lease of this.leases.values()) {
      if (lease.mirror_subscription_id === stream.id && lease.isAlive()) { hasLive = true; break; }
    }
    if (!hasLive) return false;
    const leavingTab = this.host.tabs.get(stream.tab_id);
    if (leavingTab && this.mirror.isLeaving?.(leavingTab, stream.world)) {
      for (const lease of [...this.leases.values()]) {
        if (lease.mirror_subscription_id === stream.id && lease.isAlive()) {
          lease.endDirectLease?.();
          void lease.close('leaving_layout').catch(() => {});
        }
      }
      return true;
    }
    if (stream.layoutRevalidateScheduled) { stream.layoutRevalidateAgain = true; return true; }
    stream.layoutRevalidateScheduled = true;
    const run = async () => {
      try {
        do {
          stream.layoutRevalidateAgain = false;
          const live = [];
          for (const lease of this.leases.values()) {
            if (lease.mirror_subscription_id === stream.id && lease.isAlive()) live.push(lease);
          }
          if (!live.length) break;
          const tab = this.host.tabs.get(stream.tab_id);
          if (!tab) break;
          if (this.mirror.isLeaving?.(tab, stream.world)) {
            for (const lease of live) {
              lease.endDirectLease?.();
              await lease.close('leaving_layout');
            }
            break;
          }
          let boxes;
          try { boxes = await this.mirror.regionBoxes(stream, tab); } catch { boxes = null; }
          const viewport = this.host.pageSize(tab.tab_id);
          for (const lease of live) {
            if (!boxes || !lease.reconcileBoxes?.(boxes, viewport)) {
              lease.endDirectLease?.();
              await lease.close();
            }
          }
        } while (stream.layoutRevalidateAgain);
      } finally {
        stream.layoutRevalidateScheduled = false;
      }
    };
    void this.locked(stream, run).catch(() => {});
    return true;
  }
  // Only unencoded records actually issued to this viewer can become leases.
  record(stream, packet) {
    if (packet.reset || !stream.regionRecords) { stream.regionRecords = new Map(); stream.shadowHostAttrSequence?.clear(); }
    const records = stream.regionRecords;
    const drop = key => { const r=records.get(key); if(!r)return; records.delete(key); stream.shadowHostAttrSequence?.delete(key); for(const child of r.children) drop(child); };
    const add = list => {
      for (const r of list ?? []) records.set(r.id, {parent:r.parent,kind:r.kind,tag:r.tag??null,foreign:r.foreign === true,children:new Set()});
      for (const r of list ?? []) records.get(r.parent)?.children.add(r.id);
    };
    add(packet.nodes);
    // Reparent moved nodes before removing an old parent's departed subtree.
    for (const op of packet.ops ?? []) if (op.op === 'children') for (const key of op.children ?? []) {
      const r=records.get(key); if(r){records.get(r.parent)?.children.delete(key);r.parent=op.id;}
    }
    for (const op of packet.ops ?? []) if (op.op === 'children') {
      const parent=records.get(op.id), retained=new Set(op.children ?? op.nodes.filter(r=>r.parent===op.id).map(r=>r.id));
      for (const key of parent?.children ?? []) if(!retained.has(key)) drop(key);
      add(op.nodes); if(parent)parent.children=retained;
    }
  }
  // Row 426: a region operation (a lease check runs once per region video frame) must not wait behind the mirror's long polls,
  // but ending them made each credit answer with an empty packet (~400 a second for a 60 fps region, and the spent sequences
  // tripped false `behind` resets that retired the regions). While it waits, ordinary credits step aside instead (Mirror2.next):
  // the page's long poll is woken, no packet is issued, and they queue again behind the operation.
  locked(stream, operation) {
    stream.regionWaiting = (stream.regionWaiting ?? 0) + 1;
    (this.mirror.wake ?? this.mirror.hurry).call(this.mirror, stream);
    let waiting = true;
    const run = stream.chain.then(() => { waiting = false; stream.regionWaiting--; return operation(); });
    stream.chain = run.catch(() => {});
    if (waiting) run.catch(() => {}).finally(() => { if (waiting) { waiting = false; stream.regionWaiting--; } });
    return run;
  }
  check(target, scope, expected) {
    const {mirror_subscription_id:sid,generation,document_id,sequence,region_id} = target;
    const stream = this.mirror.service.require(sid,scope,generation), tab = this.host.tabs.get(stream.tab_id);
    if (expected && stream !== expected || stream.wire !== 2 || !tab || stream.document_id !== document_id || tab.document_id !== document_id ||
      stream.policy !== this.host.protection || stream.fallback || !Number.isSafeInteger(sequence) || sequence < stream.resetAt || sequence > stream.issued) refuse('region_epoch');
    const record = stream.regionRecords?.get(region_id);
    if (!record || record.kind !== 'tile' && !(record.kind === 'frame' && record.foreign)) refuse('region_target');
    const identities = [];
    for (let at=region_id;at;at=stream.regionRecords.get(at)?.parent) {
      if (identities.length >= 4096) refuse('region_target');
      const introduced = stream.introduced?.get(at), identity = stream.identity?.get(at) ?? 0;
      if (!introduced || introduced > sequence || identity > sequence) refuse('region_identity');
      identities.push([at,introduced,identity]);
    }
    return {stream,tab,identities};
  }
  async measure(stream, tab, target, scope, signal, { single = false, resolve = false } = {}) {
    assertNotCancelled(signal);
    let box = null, missingReason;
    if (single && typeof this.mirror.regionBox === 'function') {
      const res = await this.mirror.regionBox(stream, tab, target.region_id, signal);
      this.check(target, scope, stream); assertNotCancelled(signal);
      box = res?.box ?? null;
      if (!box) missingReason = typeof res?.missing === 'string' && /^[a-z_]{1,24}$/.test(res.missing) ? res.missing : undefined;
    } else {
      const boxes = await this.mirror.regionBoxes(stream,tab,signal);
      this.check(target,scope,stream); assertNotCancelled(signal);
      box = boxes.find(b => b.id === target.region_id) ?? null;
    }
    if (!box) refuse('region_target', missingReason, resolve ? { resolveExcluded: true } : undefined);
    // A change of compositing (a fade, a rotation starting or ending) retires the lease: the viewer places a patch
    // over a composited region differently from one inside an untransformed element.
    const viewport = this.host.pageSize(tab.tab_id);
    return {box:box.box,rect:clipped(box.clip ?? box.box,viewport),viewport,composited:box.distorted || false,page_origin:pageOriginOf(box.page_origin)};
  }
  async resolve(target, scope, {signal, bindingId} = {}) {
    if (!target || Object.keys(target).some(k => !fields.has(k)) || !id(target.region_id) || typeof target.document_id !== 'string' ||
      typeof target.mirror_subscription_id !== 'string' || !Number.isSafeInteger(target.generation)) refuse('region_request');
    if(this.leases.size >= 32) refuse('region_limit');
    const request=Object.freeze({...target}), {stream,tab:initialTab}=this.check(request,scope);
    if (this.mirror.isLeaving?.(initialTab, stream.world)) refuse('region_retired');
    return this.locked(stream,async()=>{
      const {tab,identities}=this.check(request,scope,stream), resetAt=stream.resetAt, policy=this.host.protection;
      if (this.mirror.isLeaving?.(tab, stream.world)) refuse('region_retired');
      // Row 1218 Fix 7: allow at most one active display subscription per (mirror stream, region_id);
      // resizeRebind supplies the existing bindingId to replace its own lease cleanly.
      if (!bindingId && this.hasActiveDisplay(stream, request.region_id)) refuse('region_duplicate');
      let {page_origin:sampledOrigin,...measured}=await this.measure(stream,tab,request,scope,signal,{resolve:true});
      if (!same(identities,this.check(request,scope,stream).identities)) refuse('region_identity');
      const scale=this.host.scales.get(tab.tab_id) ?? 1;
      if (![1,2].includes(scale)) refuse('region_geometry');
      const binding_id=bindingId ?? `host-region-${randomUUID()}`;
      let retired=false,display=null;
      const retire=async(reason='close')=>{
        if(retired)return; retired=true;
        this.host.timing?.(`region_lease_retired ${reason}`, performance.timeOrigin + performance.now());
        if(this.leases.get(binding_id) === lease) this.leases.delete(binding_id);
        if(!display?.regionLease || display.regionLease === lease) display?.endLease?.();
        if(display && (!display.regionLease || display.regionLease === lease) && this.host.displays.get(display.subscription_id) === display) await this.host.removeDisplay(display.subscription_id);
      };
      const aliveReason=()=>{
        try {
          if(retired) return 'retired';
          if(stream.resetAt !== resetAt) return 'alive_reset';
          if(this.host.protection !== policy) return 'alive_policy';
          if(this.host.tabs.get(tab.tab_id)?.target_id !== tab.target_id) return 'alive_target';
          if((this.host.scales.get(tab.tab_id) ?? 1) !== scale) return 'alive_scale';
          if(!same(this.host.pageSize(tab.tab_id),measured.viewport)) return 'alive_viewport';
          if(!same(identities,this.check(request,scope,stream).identities)) return 'alive_identity';
          return null;
        } catch { return 'alive_check'; }
      };
      const alive=()=>aliveReason()===null;
      const ancestorIds = new Set(identities.map(([nid]) => nid));
      const attrStamp = () => {
        let max = 0;
        for (const nid of ancestorIds) {
          const seq = stream.attrSequence?.get(nid) ?? 0;
          if (seq > max) max = seq;
          const shadowSeqs = stream.shadowHostAttrSequence?.get(nid);
          if (shadowSeqs) {
            for (const [shadowId, sseq] of shadowSeqs) {
              if (!ancestorIds.has(shadowId) && sseq > max) max = sseq;
            }
          }
        }
        return max;
      };
      let verifiedAt=performance.now(),verifiedAttrSeq=attrStamp(),leaseMoved=0,verifiedMoved=0,scrollPinned=false;
      const leavingStillValid=()=>stream.world?.connection?.isOpen?.()!==false
        &&(!this.host.browser?.documentIdsByTarget||this.host.browser.documentIdsByTarget.get(tab.target_id)===tab.document_id);
      const measureCurrent=async()=>{
        try {
          return await this.measure(stream,tab,request,scope,undefined,{single:true});
        } catch (error) {
          // Row 1218 Fix 5: a same-document URL change (e.g. fragment/history traversal) can briefly
          // suspend pageFramesByTarget while Page.frameStartedNavigating resolves to Page.navigatedWithinDocument.
          // Confirm the live loaderId with CDP before retiring; a real cross-document navigation still retires at once.
          const world=stream.world;
          if(error?.code==='stale_document_reference'&&alive()&&!this.mirror.isLeaving?.(tab,world)&&world?.connection?.isOpen?.()!==false&&
            (this.host.browser?.suspendedPageFrames?.get?.(tab.target_id)?.frame?.loaderId===tab.document_id||
             this.host.browser?.documentIdsByTarget?.get?.(tab.target_id)===tab.document_id)){
            await assertCurrentDocument(world.connection,world.sessionId,tab.target_id,tab.document_id);
            return await this.measure(stream,tab,request,scope,undefined,{single:true});
          }
          throw error;
        }
      };
      const validateLeaving = async () => {
        if (!leavingStillValid()) { await retire('leaving_stale_doc'); return false; }
        if (attrStamp() === verifiedAttrSeq && leaseMoved === verifiedMoved) return true;
        await retire('leaving_unverified'); return false;
      };
      const validate=async()=>{
        const dead=aliveReason();
        if(dead){await retire(dead);return false;}
        if(this.mirror.isLeaving?.(tab,stream.world))return validateLeaving();
        try {
          const movedSnap=leaseMoved;
          const {page_origin:nowOrigin,...now}=await measureCurrent();
          const deadAfter=aliveReason();
          if(deadAfter){await retire(deadAfter);return false;}
          if(!same(now,measured)){
            scrollPinned=false;
            if(now.composited===measured.composited&&same(now.viewport,measured.viewport)){
              if(typeof display?.moveRegionCrop==='function'){
                const moved=await display.moveRegionCrop(now);
                if(moved===true&&alive()){
                  measured=now;sampledOrigin=nowOrigin;
                  verifiedAt=performance.now();verifiedAttrSeq=attrStamp();verifiedMoved=movedSnap;
                  return true;
                }
              }else if(!display&&subpixelSame(now,measured,scale)){
                measured=now;sampledOrigin=nowOrigin;
                verifiedAt=performance.now();verifiedAttrSeq=attrStamp();verifiedMoved=movedSnap;
                return true;
              }
            }
            const why=now.composited!==measured.composited?'geometry_composited':!same(now.viewport,measured.viewport)?'geometry_viewport':'geometry_size';
            await retire(why);return false;
          }
          sampledOrigin=nowOrigin;
          verifiedAt=performance.now();verifiedAttrSeq=attrStamp();verifiedMoved=movedSnap;
          return true;
        } catch (error) {
          const reason=error?.code==='stale_document_reference'?'measure_stale_doc':error?.mirrorReason?(error.missingReason?`measure_${error.mirrorReason}_${error.missingReason}`:`measure_${error.mirrorReason}`):'measure_error';
          await retire(reason);return false;
        }
      };
      const reconcileScrollBox=(box,movedAt)=>{
        if(!alive()||!box){leaseMoved++;scrollPinned=false;display?.endLease?.();return false;}
        try {
          const viewport=this.host.pageSize(tab.tab_id);
          const now={box:box.box,rect:clipped(box.clip??box.box,viewport),viewport,composited:box.distorted||false};
          if(same(now,measured)){
            scrollPinned=true;
            verifiedAt=performance.now();verifiedAttrSeq=attrStamp();verifiedMoved=leaseMoved;
            return true;
          }
          if(now.composited===measured.composited&&same(now.viewport,measured.viewport)&&typeof display?.moveRegionCropSync==='function'&&display.moveRegionCropSync(now,movedAt)===true){
            measured=now;
            const nextOrigin=pageOriginOf(box.page_origin);
            if(nextOrigin)sampledOrigin=nextOrigin;
            scrollPinned=false;
            verifiedAt=performance.now();verifiedAttrSeq=attrStamp();verifiedMoved=leaseMoved;
            return true;
          }
        } catch {}
        leaseMoved++;scrollPinned=false;display?.endLease?.();return false;
      };
      // Steady-state frame publication skips per-frame CDP geometry round trips while the region's (and its ancestors')
      // attributes and enclosing scrollers have not changed since the last live check (re-verifying at least 4 Hz); unrelated DOM
      // text mutations or sibling container scrolls elsewhere on the page do not bust the cache. Start, attestation
      // and input keep live isCurrent.
      const publishCurrent=async()=>{
        const dead=aliveReason();
        if(dead){await retire(dead);return false;}
        // Rows 1667 & 1768: while a slow cross-document navigation is in flight, Chrome blocks Page.getFrameTree and
        // Runtime.evaluate; never queue validate() onto stream.chain (which would stall pushed DOM deltas in Mirror2.next).
        if(this.mirror.isLeaving?.(tab,stream.world))return validateLeaving();
        if(attrStamp()===verifiedAttrSeq&&leaseMoved===verifiedMoved&&performance.now()-verifiedAt<250)return true;
        return this.locked(stream,validate);
      };
      // For a film taken from its own element (never a crop of the screen): the check waits in the line of the page copies and
      // then for the page's main thread, on a phone up to 0.7 s, four times a second. No picture waits for it as long as nothing
      // moved and the last answer is under a second old: it runs beside them, and an answer that the place is wrong ends the lease.
      let besideCheck=null;
      const publishBeside=async()=>{
        if(aliveReason()||attrStamp()!==verifiedAttrSeq||leaseMoved!==verifiedMoved)return publishCurrent();
        const age=performance.now()-verifiedAt;
        if(age>=250)besideCheck??=this.locked(stream,validate).catch(()=>false).finally(()=>{besideCheck=null;});
        if(age<1000)return true;
        await besideCheck;
        return publishCurrent();
      };
      const reconcileBoxes = (boxes, viewport) => {
        if (!alive()) return false;
        const box = boxes.find(b => b.id === request.region_id);
        if (!box) return false;
        try {
          const now = { box: box.box, rect: clipped(box.clip ?? box.box, viewport), viewport, composited: box.distorted || false };
          if (!same(now, measured)) {
            if (now.composited === measured.composited && same(now.viewport, measured.viewport) && typeof display?.moveRegionCropSync === 'function' && display.moveRegionCropSync(now) === true) {
              measured = now;
              const nextOrigin = pageOriginOf(box.page_origin);
              if (nextOrigin) sampledOrigin = nextOrigin;
              scrollPinned = false;
              verifiedAt = performance.now(); verifiedAttrSeq = attrStamp(); verifiedMoved = leaseMoved;
              return true;
            }
            return false;
          }
          verifiedAt = performance.now(); verifiedAttrSeq = attrStamp(); verifiedMoved = leaseMoved;
          return true;
        } catch { return false; }
      };
      const lease=Object.freeze({binding_id,...request,tab_id:tab.tab_id,rect:Object.freeze(measured.rect),box:Object.freeze([...measured.box]),composited:Boolean(measured.composited),isVideo:stream.regionRecords?.get(request.region_id)?.tag==='video',
        // Private placement before the producer's inward codec rounding. The
        // viewport clip may start inside an offscreen/ancestor-clipped tile.
        element_offset:Object.freeze({x:measured.rect.x-measured.box[0],y:measured.rect.y-measured.box[1]}),css_width:measured.viewport.width,css_height:measured.viewport.height,
        device_scale_factor:scale,source_revision:stream.issued,input_epoch:request.sequence,
        // isAlive is a cheap synchronous fence; isCurrent re-measures live bounds.
        // A native consumer MUST await isCurrent before readback/delivery/input.
        isAlive:alive,isCurrent:()=>{
          const dead=aliveReason();
          if(dead)return retire(dead).then(()=>false);
          if(this.mirror.isLeaving?.(tab,stream.world))return validateLeaving();
          return this.locked(stream,validate);
        },pageOrigin:()=>sampledOrigin,
        flushScroll:async (timeoutMs=60)=>{
          const chain=[];
          let slot=slotOf(request.region_id);
          const seen=new Set();
          while(slot>0){
            if(seen.has(slot))return false;
            seen.add(slot);
            let entry=stream.frameSlots?.get?.(slot);
            if(!entry){
              for(const candidate of stream.frames?.values?.()??[]){
                if(candidate?.slot===slot){entry=candidate;break;}
              }
            }
            if(!entry?.child)return false;
            chain.push(entry.child);
            slot=entry.hostSlot??0;
          }
          if(!stream.world)return false;
          chain.push(stream.world);
          for(const w of chain) if(!w?.connection?.send||w.connection.isOpen?.()===false) return false;
          let timer;
          try{
            const flushes=Promise.all(chain.map(w=>
              w.connection.send('Runtime.evaluate',{expression:FLUSH_SCROLL_EXPR,awaitPromise:true,...(Number.isSafeInteger(w.contextId)?{contextId:w.contextId}:{})},w.sessionId,{timeoutMs})
                .then(r=>!r?.exceptionDetails&&r?.result?.value===true,()=>false)
            )).then(results=>results.every(Boolean));
            const timeout=new Promise(resolve=>{timer=setTimeout(()=>resolve(false),timeoutMs);timer.unref?.();});
            return await Promise.race([flushes,timeout]);
          }finally{clearTimeout(timer);}
        },
        publishCurrent,publishBeside,isSteady:()=>attrStamp()===verifiedAttrSeq&&leaseMoved===verifiedMoved,matchesAnyNode:ids=>{for(const nid of ids)if(nodeAffectsAncestors(stream,nid,ancestorIds))return true;return false;},reconcileBoxes,isScrollPinned:()=>scrollPinned,reconcileScrollBox,markMoved:()=>{leaseMoved++;},hasDisplay:()=>Boolean(display&&this.host.displays.get(display.subscription_id)===display),hasPresentedDisplay:()=>Boolean(display&&this.host.displays.get(display.subscription_id)===display&&!display.parked&&(display.hasShownFrame===true||(display.hasShownFrame===undefined&&Number(display.sequence)>0))),endDirectLease:()=>{leaseMoved++;scrollPinned=false;display?.endLease?.();},close:retire,
        // Row 1218 / 1127 / 3241 (C3): private isolated-world handle for direct VideoFrame capture of
        // top-level <video> regions (including clipped intersections >= 16px, video-local CSS mask, and
        // pure CSS size scaling after verifying the full effect chain). Ancestor masks stay on the
        // composited path so ancestor mask coordinate systems are preserved faithfully.
        directElement:()=>{
          const directSafe=!measured.composited||measured.composited==='mask'||measured.composited==='size';
          if(!alive()||!directSafe||request.region_id.includes(':'))return null;
          if(measured.box[2]<=0||measured.box[3]<=0||measured.rect.width<2||measured.rect.height<2)return null;
          const clipped=Math.abs(measured.rect.x-measured.box[0])>=1||Math.abs(measured.rect.y-measured.box[1])>=1||
            Math.abs(measured.rect.width-measured.box[2])>=1||Math.abs(measured.rect.height-measured.box[3])>=1;
          if(clipped&&(measured.rect.width<16||measured.rect.height<16))return null;
          const world=stream.world;
          if(!world?.connection||!world?.sessionId||typeof world.ref!=='string'||!Number.isSafeInteger(world.contextId)||world.contextId<=0)return null;
          return {connection:world.connection,sessionId:world.sessionId,executionContextId:world.contextId,uniqueContextId:world.uniqueContextId??null,worldRef:world.ref,regionId:request.region_id,clipped,elementWidth:measured.box[2],elementHeight:measured.box[3],compositedCause:measured.composited||null};
        },
        // Private attestation evidence from our isolated observer, never from
        // the subscribe request or the viewer's tile/mask coordinates.
        attestationState:()=>this.locked(stream,async()=>{
          if(!await validate())refuse('region_retired');
          const boxes=await this.mirror.regionBoxes(stream,tab),media=[];
          const evidence=await mediaLayerEvidence(this.mirror,stream,boxes);
          for(const b of evidence){
            const checked=this.check({...request,sequence:stream.issued,region_id:b.id},scope,stream);
            media.push({...b,identities:checked.identities});
          }
          if(!alive())refuse('region_retired');
          return {generation:request.generation,document_id:request.document_id,sequence:request.sequence,media};
        }),
        attachDisplay:current=>{
          if(display || !alive() || current.observed_by !== scope || current.tab_id !== tab.tab_id || typeof current.subscription_id !== 'string') refuse('region_display');
          display=current; this.host.displays.set(current.subscription_id,current);
        },
        resolveInput:(input,caller,{signal:inputSignal}={})=>this.locked(stream,async()=>{
          const fullElem=display?.fullElementPlacement===true;
          if(caller !== scope || input?._agent_input || !input || !['click','scroll'].includes(input.kind) || !Number.isFinite(input.x) || !Number.isFinite(input.y) ||
            input.x < 0 || input.y < 0) refuse('region_input');
          if(fullElem){
            const vx=measured.box[0]+input.x,vy=measured.box[1]+input.y;
            if(input.x >= measured.box[2] || input.y >= measured.box[3] ||
              vx < measured.rect.x || vy < measured.rect.y ||
              vx >= measured.rect.x+measured.rect.width || vy >= measured.rect.y+measured.rect.height) refuse('region_input');
          }else if(input.x >= measured.rect.width || input.y >= measured.rect.height){
            refuse('region_input');
          }
          if(!await validate()) refuse('region_retired');
          const applied={...request,sequence:input.sequence}; this.check(applied,scope,stream);
          if(this.mirror.isLeaving?.(tab,stream.world)){
            if(input.kind === 'scroll' && (!Number.isInteger(input.delta_x) || !Number.isInteger(input.delta_y))) refuse('region_input');
            const x = Math.floor((fullElem ? measured.box[0] : measured.rect.x) + input.x);
            const y = Math.floor((fullElem ? measured.box[1] : measured.rect.y) + input.y);
            if(x < 0 || y < 0 || x >= measured.viewport.width || y >= measured.viewport.height) refuse('region_input');
            const resolvedInput = input.kind === 'scroll'
              ? { kind: 'scroll', x, y, delta_x: input.delta_x, delta_y: input.delta_y }
              : { kind: 'click', x, y };
            return {
              input: resolvedInput,
              fenced: true,
              visible: true,
              resumeFocus: false,
              leaving: true,
              guard: async () => {
                if (!await lease.isCurrent()) refuse('region_retired');
                assertNotCancelled(inputSignal);
              },
            };
          }
          const action={kind:input.kind,node_id:request.region_id,x:fullElem?input.x:measured.rect.x+input.x-measured.box[0],y:fullElem?input.y:measured.rect.y+input.y-measured.box[1]};
          if(input.kind === 'scroll'){action.delta_x=input.delta_x;action.delta_y=input.delta_y;}
          const resolved=await this.mirror.resolveInput(stream,tab,{subscription_id:stream.id,sequence:input.sequence,action},scope,inputSignal);
          const guard=resolved.guard;
          return {...resolved,guard:async()=>{
            if(!await lease.isCurrent()) refuse('region_retired');
            assertNotCancelled(inputSignal); await guard?.();
          }};
        })
      });
      this.leases.set(binding_id,lease); return lease;
    });
  }
  retireStream(stream, reason = 'stream_retire') { for(const lease of this.leases.values()) if(lease.mirror_subscription_id === stream.id) void lease.close(reason).catch(()=>{}); }
}
