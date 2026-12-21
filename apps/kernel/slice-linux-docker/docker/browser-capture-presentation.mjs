// MP-08/MP-10/MP-11: a dense CDP screenshot temporarily enlarges the native
// window. Admit native pixels only outside capture and compositor restoration.
import { retireNativeStates } from './kernel-browser-native-worker.mjs';

export class CapturePresentationFence {
  constructor(now = Date.now) { this.now = now; this.intervals = []; this.floor = -Infinity; this.waiters = new Set(); }
  bindOwner(owner, timing) { this.owner = owner; this.timing = timing; }
  stable(start, end = start) {
    return Number.isFinite(start) && Number.isFinite(end) && end >= start && start > this.floor &&
      this.intervals.every(interval => end < interval.start || start > interval.end);
  }
  // MP-08/MP-10/MP-11: wait for restoration, never force another capture
  // while this fence still excludes it. Each caller can cancel on source close.
  whenStable(listener) {
    let cancelled = false, timer;
    const check = () => {
      if (cancelled) return;
      clearTimeout(timer); timer = undefined;
      if (this.intervals.some(interval => !Number.isFinite(interval.end))) return;
      const remaining = Math.max(this.floor, ...this.intervals.map(interval => interval.end)) - this.now() + 1;
      if (remaining > 0) { timer = setTimeout(check, remaining); return; }
      cancelled = true; this.waiters.delete(check); listener();
    };
    this.waiters.add(check); queueMicrotask(check);
    return () => { cancelled = true; clearTimeout(timer); this.waiters.delete(check); };
  }
  restored(interval) {
    interval.end = this.now() + 1; delete interval.restore;
    while (this.intervals.length > 64 && Number.isFinite(this.intervals[0].end))
      this.floor = Math.max(this.floor, this.intervals.shift().end);
    for (const check of [...this.waiters]) check();
  }
  // MP-08/MP-10/MP-11: a later start may repeat the SAME restoration proof.
  // Failure never opens the interval or admits its old pixels.
  recoverFailed() {
    if (this.recovering) return this.recovering;
    const failed = this.intervals.filter(interval => interval.restore);
    if (!failed.length) return Promise.resolve();
    this.recovering = (async () => {
      for (const interval of failed) { await interval.restore(); this.restored(interval); }
    })().finally(() => { this.recovering = null; });
    return this.recovering;
  }
  async run(capture, restore) {
    const interval = { start: this.now(), end: Infinity }; this.intervals.push(interval);
    // Row 532: retire active L3 direct leases and speculative auto-encode states synchronously
    // before CDP screenshot starts so the native worker cannot publish transient X11 pixels.
    retireNativeStates();
    let captureFailed = false;
    try { return await capture(); }
    catch (error) { captureFailed = true; throw error; }
    finally {
      let ok = false;
      try { await restore(); ok = true; }
      catch (error) { interval.restore = restore; if (!captureFailed) throw error; }
      if (ok) this.restored(interval);
    }
  }
}

// The existing CDP owner is the authority; no separate session/document cache.
async function presentationWorld(owner, connection, sessionId) {
  const target = owner?.targetsBySession?.get(sessionId), frame = target && owner.currentPageFrame?.(target);
  if (owner?.connection !== connection || !frame || frame.connection !== connection || frame.sessionId !== sessionId ||
      typeof frame.frame.loaderId !== 'string' || !frame.frame.loaderId) return null;
  let world = owner.focusWorldsByTarget?.get(target);
  const validWorld = () => world?.documentId === frame.frame.loaderId && world.connection === connection &&
    world.sessionId === sessionId && world.frameId === frame.frame.id && Number.isSafeInteger(world.contextId) && world.contextId > 0;
  const cached = validWorld();
  if (!cached && typeof owner.ensureFocusWorld === 'function') {
    world = await owner.ensureFocusWorld(connection, sessionId, target, frame.frame);
    if (owner.connection !== connection || owner.currentPageFrame(target) !== frame) throw Error('MP-11: screenshot presentation owner retired');
  }
  if (!validWorld()) return null;
  const contextId = world.contextId;
  return { contextId, cached, current: () => owner.connection === connection && owner.currentPageFrame(target) === frame &&
    owner.focusWorldsByTarget.get(target) === world && validWorld() && world.contextId === contextId };
}

export function fenceScreenshotPresentation(connection) {
  const send = connection.send.bind(connection), fence = new CapturePresentationFence();
  connection.presentationFence = fence;
  // A caller whose capture changes no presentation (viewport, native scale, no clip) says so: it neither opens an interval
  // nor needs a restore proof, so a renderer too busy to prove one cannot leave the fence closed after it.
  connection.send = (method, params, sessionId, options) => method !== 'Page.captureScreenshot' || options?.presentationUnchanged === true ? send(method, params, sessionId, options) :
    fence.run(() => send(method, params, sessionId, options), async () => {
      const at = performance.timeOrigin + performance.now();
      try {
        // A Tab the native window does not show (a background Tab, a popup kept behind its opener) changed nothing
        // there. Captured hidden, it paints no frames either: waiting for two failed the capture and kept this fence
        // closed for every Tab, so no view could start until that Tab was shown. Both the capture's own hidden reading
        // and the native window's shown Tab, read now, must agree; anything unknown keeps the proof.
        if (await capturedHidden(fence.owner, sessionId)) return;
        const proof = await presentationWorld(fence.owner, connection, sessionId);
        fence.timing?.event?.('capture_presentation_owner', { warm: Number(Boolean(proof)), world_cached: Number(Boolean(proof?.cached)) });
        let contextId = proof?.contextId;
        if (!proof) {
          const { frameTree } = await send('Page.getFrameTree', {}, sessionId);
          const { executionContextId } = await send('Page.createIsolatedWorld', {
            frameId: frameTree.frame.id, worldName: 'chariox-capture-presentation',
          }, sessionId);
          contextId = executionContextId;
        }
        const { result } = await send('Runtime.evaluate', { contextId, awaitPromise: true, returnByValue: true,
          // Row 532: wait 5 animation frames so Viz finishes swapping the restored frame (including
          // scrolled DPR 2 clips) to X11 before reopening native readback.
          expression: 'new Promise(resolve => { setTimeout(() => resolve(false), 1000); let left = 5; const tick = () => --left <= 0 ? resolve(true) : requestAnimationFrame(tick); requestAnimationFrame(tick); })',
        }, sessionId);
        if (proof && !proof.current()) throw Error('MP-11: screenshot presentation owner retired');
        if (result?.value !== true) throw Error('MP-08/MP-10: screenshot presentation did not restore');
      } finally { fence.timing?.('capture_presentation_restore', at); }
    });
}

async function capturedHidden(owner, sessionId) {
  if (owner?.inputCapture?.visibilityBySession?.get(sessionId)?.visible !== false) return false;
  const target = owner.targetsBySession?.get?.(sessionId);
  if (typeof target !== 'string' || typeof owner.nativeActiveTarget !== 'function') return false;
  const shown = await Promise.resolve().then(() => owner.nativeActiveTarget()).catch(() => null);
  return typeof shown === 'string' && shown !== target;
}

// One deferred retry per source, shared by Browser and Computer capture.
export function resumeAfterCapturePresentation(source, fence, wake) {
  if (source.presentationResume) return;
  source.presentationResume = fence.whenStable?.(() => {
    source.presentationResume = null;
    if (!source.closed) void Promise.resolve().then(wake).catch(() => source.close()).catch(() => {});
  });
}
