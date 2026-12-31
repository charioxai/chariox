// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {displayGeometry as geometry} from './kernel-browser-geometry.mjs';
import { uploadHostFiles } from './kernel-browser-upload.mjs';
// MD-3: document-bound physical input, sharing Room cancellation and document checks.
import { AgentToolRefusal, PointerOutsideViewport, UserDomainRefusal } from "./kernel-browser-refusal.mjs";
import { topLevelNodeId, withLiveNode } from "./kernel-browser-node-ref.mjs";
import { BrowserActionError, assertCurrentDocument, assertNotCancelled, raceNotCancelled } from "./browser-controller-actions.mjs";
import { knownCrossDocumentHistoryUrl, liveCommittedDocumentId, recordHistoryEntryDocument } from "./kernel-browser-header.mjs";
// A definitive text refusal holds no keys/buttons and needs no browser reset.
export class TextInsertionRefused extends BrowserActionError {
  constructor() { super('stale_element_reference', 'App text target changed before insertion; observe it again and retry'); }
}
// History traversal holds no keys or mouse buttons; a definitive CDP refusal needs no browser reset.
export class HistoryNavigationRefused extends BrowserActionError {
  constructor(message = 'browser history entry could not be navigated') { super('browser_history_refused', message); }
}
const canonicalViewport = { css_width: geometry.width, css_height: geometry.height };
// MP-08: Chromium uses virtual key codes for native caret/editing commands.
const keyCodes = { Tab: 9, Enter: 13, Escape: 27, Backspace: 8, Delete: 46,
  ArrowLeft: 37, ArrowRight: 39, ArrowUp: 38, ArrowDown: 40, Home: 36, End: 35, PageUp: 33, PageDown: 34 };
// The letters and signs a US keyboard gives with Shift: the page sees Shift on them, as from a keyboard.
const SHIFTED = /^[A-Z~!@#$%^&*()_+{}|:"<>?]$/;
// MP-08/MP-10: X keysyms for owned-display viewer keys (printable ASCII maps 1:1).
export const keysyms = { Tab: 0xff09, Enter: 0xff0d, Space: 0x20, Escape: 0xff1b, Backspace: 0xff08, Delete: 0xffff,
  ArrowLeft: 0xff51, ArrowUp: 0xff52, ArrowRight: 0xff53, ArrowDown: 0xff54, Home: 0xff50, End: 0xff57, PageUp: 0xff55, PageDown: 0xff56 };
// MP-08/MP-10: mouse-wheel notches animate like a native wheel through the
// owned display (Selkies forwards every wheel event as X button notches).
// A native X11 notch moves 120 pixels. Other viewer steps, including a
// 100-pixel Windows wheel step, must retain their distance through CDP.
// Fine trackpad motion must retain its pixel distance through CDP: turning
// each small delta into a whole notch amplifies a gesture and its momentum tail.

const FOCUS_GRACE_MS = 100;
export const notches = delta => delta % 120 === 0 ? delta / 120 : null;
// Chrome's own UI (strip, menus, popups) has no CDP path: X11 notches only. A wheel
// step of 100 or more turns per step; fine trackpad deltas accumulate to whole notches.
export class ChromeWheel {
  constructor() { this.rest = { x: 0, y: 0 }; }
  notches(axis, delta) {
    if (!Number.isFinite(delta)) return null;
    const whole = notches(delta);
    if (whole !== null || Math.abs(delta) >= 100) { this.rest[axis] = 0; return whole ?? Math.round(delta / 100); }
    const sum = Math.sign(this.rest[axis]) === -Math.sign(delta) ? delta : this.rest[axis] + delta, turned = Math.trunc(sum / 120);
    this.rest[axis] = sum - turned * 120; return turned;
  }
}
// MP-11: native pointer input is at most once. An action sent to the native
// worker without a reply may have reached the page, so it counts as dispatched
// (the retired source re-observes the outcome) and is never replayed via CDP.
async function nativeOnce(dispatch) {
  try { return await dispatch(); }
  catch (error) { if (error?.code === "native_input_uncertain") return true; throw error; }
}

// Match Chromium's native multi-click window so rapid clicks fire dblclick / triple-click.
const MULTI_CLICK_MAX_MS = 500;
const MULTI_CLICK_MAX_PX = 4;
// Row 2990: bound scroll-settle waits so continuously scrolling pages return honestly with no error.
const SCROLL_SETTLE_MAX_MS = 500;

function scrollSettleExpression(maxWaitMs) {
  return `(maxWaitMs => new Promise(resolve => {
    const start = performance.now();
    const state = globalThis.__charioxScrollObserver ??= (() => {
      const obs = { seq: 0, targets: new Map() };
      const onScroll = event => {
        obs.seq += 1;
        const target = event?.target;
        if (!target || target === window || target === document) return;
        if (typeof target.scrollLeft === "number" && typeof target.scrollTop === "number") {
          obs.targets.set(target, [target.scrollLeft, target.scrollTop]);
          if (obs.targets.size > 32) obs.targets.delete(obs.targets.keys().next().value);
        }
      };
      window.addEventListener("scroll", onScroll, true);
      document.addEventListener("scroll", onScroll, true);
      return obs;
    })();
    const readSnapshot = () => {
      const boxes = [];
      for (const el of state.targets.keys()) {
        if (!el.isConnected) { state.targets.delete(el); continue; }
        boxes.push(el.scrollLeft, el.scrollTop);
      }
      return [
        state.seq,
        window.scrollX,
        window.scrollY,
        window.visualViewport ? window.visualViewport.pageLeft : 0,
        window.visualViewport ? window.visualViewport.pageTop : 0,
        ...boxes,
      ];
    };
    const same = (a, b) => a.length === b.length && a.every((v, i) => v === b[i]);
    if (document.hidden) {
      resolve({ hidden: true, snapshot: readSnapshot() });
      return;
    }
    let last = readSnapshot();
    let quietFrames = 0;
    let settled = false;
    let rafId = 0;
    const finish = result => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (rafId) cancelAnimationFrame(rafId);
      document.removeEventListener("visibilitychange", onVisibility);
      resolve(result);
    };
    const onVisibility = () => {
      if (document.hidden) finish({ hidden: true, snapshot: readSnapshot() });
    };
    document.addEventListener("visibilitychange", onVisibility);
    const timer = setTimeout(() => finish({ hidden: false, snapshot: readSnapshot() }), maxWaitMs);
    const step = () => {
      if (settled) return;
      if (document.hidden) { finish({ hidden: true, snapshot: readSnapshot() }); return; }
      const next = readSnapshot();
      if (!same(next, last)) {
        last = next;
        quietFrames = 0;
      } else {
        quietFrames += 1;
        if (quietFrames >= 2) { finish({ hidden: false, snapshot: next }); return; }
      }
      if (performance.now() - start >= maxWaitMs) { finish({ hidden: false, snapshot: next }); return; }
      rafId = requestAnimationFrame(step);
    };
    rafId = requestAnimationFrame(step);
  }))(${Math.max(1, Math.trunc(maxWaitMs))})`;
}

const READ_SCROLL_STATE_EXPRESSION = `(() => {
  const state = globalThis.__charioxScrollObserver;
  const boxes = [];
  if (state) {
    for (const el of state.targets.keys()) {
      if (!el.isConnected) { state.targets.delete(el); continue; }
      boxes.push(el.scrollLeft, el.scrollTop);
    }
  }
  return [
    state ? state.seq : 0,
    window.scrollX,
    window.scrollY,
    window.visualViewport ? window.visualViewport.pageLeft : 0,
    window.visualViewport ? window.visualViewport.pageTop : 0,
    ...boxes,
  ];
})()`;

function sameScrollSnapshot(a, b) {
  return Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((v, i) => v === b[i]);
}

const HIDDEN_POLL_MS = 20;

/** Wait until the document and any scrolled element keep identical offsets across two drawn frames (or two host-timed polls when the tab is hidden), bounded by maxWaitMs. */
export async function waitForScrollSettle(connection, sessionId, { signal, contextId, maxWaitMs = SCROLL_SETTLE_MAX_MS } = {}) {
  assertNotCancelled(signal);
  const start = performance.now();
  let timeoutId;
  const hostCap = new Promise(resolve => {
    timeoutId = setTimeout(() => resolve(null), maxWaitMs + 250);
    timeoutId.unref?.();
  });
  let first;
  try {
    const evalPromise = connection.send("Runtime.evaluate", {
      ...(contextId ? { contextId } : {}),
      expression: scrollSettleExpression(maxWaitMs),
      awaitPromise: true,
      returnByValue: true,
    }, sessionId);
    evalPromise.catch(() => {});
    const pending = Promise.race([evalPromise, hostCap]);
    first = await (signal ? raceNotCancelled(pending, signal) : pending);
  } catch (error) {
    assertNotCancelled(signal);
    return;
  } finally {
    clearTimeout(timeoutId);
  }
  // Row 2990: a background tab draws no rAF frames and throttles page timers to ~1 Hz.
  // Poll offsets from the unthrottled host until two consecutive readings match.
  const firstValue = first?.result?.value;
  if (!firstValue?.hidden) return;
  let last = Array.isArray(firstValue.snapshot) ? firstValue.snapshot : null;
  let quietPolls = 0;
  while (performance.now() - start < maxWaitMs) {
    const stepMs = Math.min(HIDDEN_POLL_MS, Math.max(1, maxWaitMs - (performance.now() - start)));
    let pollTimer;
    const sleep = new Promise(resolve => {
      pollTimer = setTimeout(resolve, stepMs);
      pollTimer.unref?.();
    });
    try {
      await (signal ? raceNotCancelled(sleep, signal) : sleep);
    } finally {
      clearTimeout(pollTimer);
    }
    assertNotCancelled(signal);
    let reply;
    try {
      const readPromise = connection.send("Runtime.evaluate", {
        ...(contextId ? { contextId } : {}),
        expression: READ_SCROLL_STATE_EXPRESSION,
        returnByValue: true,
      }, sessionId);
      reply = await (signal ? raceNotCancelled(readPromise, signal) : readPromise);
    } catch (error) {
      assertNotCancelled(signal);
      return;
    }
    const next = reply?.result?.value;
    if (!Array.isArray(next)) return;
    if (last && sameScrollSnapshot(next, last)) {
      quietPolls += 1;
      if (quietPolls >= 2) return;
    } else {
      last = next;
      quietPolls = 0;
    }
  }
}

// MP-08/MP-10 (2.3): one isolated world per document, reused across input and scroll-settle reads;
// a destroyed context (navigation, reload) is recreated once.
async function getOrCreateTextWorld(browser, tab, connection, sessionId, fresh = false) {
  const cache = browser.chariox_text_worlds ??= new Map();
  const cached = cache.get(tab.target_id);
  if (!fresh && cached?.document === tab.document_id) return cached.contextId;
  const { frameTree } = await connection.send("Page.getFrameTree", {}, sessionId);
  if (frameTree?.frame?.loaderId !== tab.document_id) {
    throw new BrowserActionError("stale_document_reference", "browser document retired before focus world creation");
  }
  const { executionContextId } = await connection.send("Page.createIsolatedWorld", {
    frameId: frameTree.frame.id, worldName: "chariox-host-input", grantUniveralAccess: false,
  }, sessionId);
  if (frameTree.frame.loaderId === tab.document_id) {
    cache.set(tab.target_id, { document: tab.document_id, contextId: executionContextId });
  }
  return executionContextId;
}

/** Settle any in-flight scroll on a tab (e.g. a recent display wheel tick before an agent snapshot). */
export async function settleTabScroll(browser, tab, { signal, maxWaitMs = SCROLL_SETTLE_MAX_MS } = {}) {
  assertNotCancelled(signal);
  try {
    const cachedTarget = !browser.rendererRecovery?.crashed?.has?.(tab.target_id) ? browser.committedPageDocument?.(tab.target_id) : null;
    const { connection, sessionId } = cachedTarget ?? await browser.resolvePageTarget(tab.target_id);
    const contextId = await getOrCreateTextWorld(browser, tab, connection, sessionId);
    if (!Number.isSafeInteger(contextId)) return;
    await waitForScrollSettle(connection, sessionId, { signal, contextId, maxWaitMs });
  } catch (error) {
    assertNotCancelled(signal);
  }
}

// Row 3060 part 2: bound unanswered CDP mouseWheel turns per tab and coalesce
// excess turns with exact distance so busy pages stay responsive without coasting.
export const ASYNC_WHEEL_MAX_INFLIGHT = 2;
const ASYNC_WHEEL_STEP_MAX = 10000;

function dropWheelState(wheels, targetId, state) {
  state.pending.length = 0;
  state.moveWatch?.cancel?.();
  state.moveWatch = null;
  if (wheels.get(targetId) === state) wheels.delete(targetId);
}

export function dropAsyncWheels(browser, targetId = null) {
  const wheels = browser?.chariox_async_wheels;
  if (!wheels) return;
  if (targetId === null) {
    for (const [id, state] of [...wheels.entries()]) dropWheelState(wheels, id, state);
    return;
  }
  const state = wheels.get(targetId);
  if (state) dropWheelState(wheels, targetId, state);
}

function hasInFlightAsyncWheel(browser, targetId) {
  const state = browser?.chariox_async_wheels?.get(targetId);
  return Boolean(state && (state.inFlight > 0 || state.pending.length > 0));
}

function isDeadWheelError(error, connection) {
  if (connection?.isOpen?.() === false) return true;
  if (error?.code === "stale_document_reference" || error?.code === "browser_action_cancelled") return true;
  return /session.*not found|target.*closed|detached/i.test(error?.message ?? "");
}

function reportWheelError(onWheelError, error, info) {
  if (typeof onWheelError === "function") {
    try { onWheelError(error, info); } catch { /* observer error must not disrupt pump */ }
    return;
  }
  console.error("CHARIOX-LOG wheel_ack_error", info.target_id, error?.code ?? error?.message ?? String(error));
}

function dispatchAsyncWheelItem(wheels, targetId, state, item) {
  state.inFlight += 1;
  const params = { type: "mouseWheel", x: item.x, y: item.y, deltaX: item.deltaX, deltaY: item.deltaY, ...item.stamp };
  const ack = state.connection.send("Input.dispatchMouseEvent", params, state.sessionId);
  ack.then(
    () => {},
    error => {
      reportWheelError(item.onWheelError, error, {
        target_id: targetId,
        document_id: state.documentId,
        delta_x: item.deltaX,
        delta_y: item.deltaY,
      });
      if (isDeadWheelError(error, state.connection)) dropWheelState(wheels, targetId, state);
    },
  ).finally(() => {
    state.inFlight = Math.max(0, state.inFlight - 1);
    pumpAsyncWheels(wheels, targetId, state);
  });
  return ack;
}

function pumpAsyncWheels(wheels, targetId, state) {
  if (wheels.get(targetId) !== state) return;
  while (state.inFlight < ASYNC_WHEEL_MAX_INFLIGHT && state.pending.length > 0) {
    const next = state.pending[0];
    if (state.connection?.isOpen?.() === false || !next.isCurrent()) {
      dropWheelState(wheels, targetId, state);
      return;
    }
    state.pending.shift();
    dispatchAsyncWheelItem(wheels, targetId, state, next);
  }
  if (state.inFlight === 0 && state.pending.length === 0) dropWheelState(wheels, targetId, state);
}

function flushAsyncWheels(browser, tab, connection, sessionId, isCurrent) {
  const wheels = browser?.chariox_async_wheels;
  const state = wheels?.get(tab.target_id);
  if (!state || state.pending.length === 0) return;
  if (
    state.documentId !== tab.document_id
    || state.connection !== connection
    || state.sessionId !== sessionId
    || connection?.isOpen?.() === false
    || !isCurrent()
  ) {
    dropWheelState(wheels, tab.target_id, state);
    return;
  }
  const queued = state.pending.splice(0);
  for (const item of queued) dispatchAsyncWheelItem(wheels, tab.target_id, state, item);
}

function submitAsyncWheel(browser, tab, connection, sessionId, item) {
  const wheels = (browser.chariox_async_wheels ??= new Map());
  let state = wheels.get(tab.target_id);
  if (state && (state.documentId !== tab.document_id || state.connection !== connection || state.sessionId !== sessionId)) {
    dropWheelState(wheels, tab.target_id, state);
    state = null;
  }
  if (!state) {
    state = { documentId: tab.document_id, connection, sessionId, inFlight: 0, pending: [], moveWatch: null };
    wheels.set(tab.target_id, state);
    if (typeof browser.whenDocumentMoves === "function") {
      const watch = browser.whenDocumentMoves(tab.target_id, tab.document_id);
      if (watch) {
        state.moveWatch = watch;
        watch.promise?.then(() => dropWheelState(wheels, tab.target_id, state), () => {});
      }
    }
  }
  if (state.inFlight < ASYNC_WHEEL_MAX_INFLIGHT && state.pending.length === 0) {
    return { ack: dispatchAsyncWheelItem(wheels, tab.target_id, state, item) };
  }
  const tail = state.pending.at(-1);
  if (
    tail
    && tail.x === item.x
    && tail.y === item.y
    && Math.abs(tail.deltaX + item.deltaX) <= ASYNC_WHEEL_STEP_MAX
    && Math.abs(tail.deltaY + item.deltaY) <= ASYNC_WHEEL_STEP_MAX
  ) {
    tail.deltaX += item.deltaX;
    tail.deltaY += item.deltaY;
    tail.stamp = item.stamp;
    tail.isCurrent = item.isCurrent;
    tail.onWheelError = item.onWheelError;
    if (tail.deltaX === 0 && tail.deltaY === 0) state.pending.pop();
  } else if (item.deltaX !== 0 || item.deltaY !== 0) {
    state.pending.push(item);
  }
  return { ack: null, coalesced: true };
}

export async function inputHostTab(browser, tab, input, { viewport=canonicalViewport, signal, onDispatch, resolveMirror, asyncScroll = false, settleScroll = false, isDocumentCurrent = null, onWheelError = null, nativeWheel = null, nativeClick = null, nativeKey = null, viewScale = 1, inputTimestamp, inputToken, inputGuard, documentCurrent, chromeFocused = () => false, slow = (_name, operation) => operation , uploadRoots, navigateHistory = null } = {}) {
    assertNotCancelled(signal);
    const lastClicks = (browser.chariox_last_clicks ??= new Map());
    const clearLastClick = () => lastClicks.delete(tab.target_id);
    if (input.kind === 'upload') return uploadHostFiles(browser, tab, input, { uploadRoots, signal, inputGuard, onDispatch });
    // MP-08/MP-11 protocol498: CDP bits Alt=1, Control=2, Meta=4, Shift=8.
    if (input.kind === 'key' && input.modifiers !== undefined && (!Number.isInteger(input.modifiers) || input.modifiers < 0 || input.modifiers > 15)) throw new Error('MP-11: invalid key modifiers');
    const cachedTarget = !browser.rendererRecovery?.crashed?.has?.(tab.target_id) ? browser.committedPageDocument?.(tab.target_id) : null;
    const { connection, sessionId } = cachedTarget ?? await slow('page_target', browser.resolvePageTarget(tab.target_id));
    const cachedDocument = () => {
      if (!documentCurrent()) throw new BrowserActionError("stale_document_reference", "browser document retired before native input");
    };
    // The page session's ordered navigation events name its document: a busy renderer is not asked (a person's first
    // wheel waited 5 s for it, r55). A leaving document whose ordered events still prove it on screen is also admitted
    // for live Input.* actions without blocking on Page.getFrameTree.
    let resolved;
    const eventDocument = () => {
      const current = browser.currentPageFrame?.(tab.target_id);
      if (current && current.connection === connection && current.sessionId === sessionId) return current.frame.loaderId;
      if (resolved?.leaving === true) {
        const left = browser.leavingPage?.(tab.target_id, connection, sessionId);
        if (left) return left.frame.loaderId;
      }
      return null;
    };
    const check = async (fresh = false) => {
      assertNotCancelled(signal);
      const proven = fresh || documentCurrent ? null : eventDocument();
      if (documentCurrent && !fresh) cachedDocument();
      else if (proven === tab.document_id) { /* current by ordered events */ }
      else if (proven) throw new BrowserActionError("stale_document_reference", "browser document retired before input");
      else await slow('document_fence', assertCurrentDocument(connection, sessionId, tab.target_id, tab.document_id));
      assertNotCancelled(signal);
    };
    const textWorld = (fresh = false) => getOrCreateTextWorld(browser, tab, connection, sessionId, fresh);
    const evaluateText = async expression => {
      const evaluate = async contextId => (await connection.send("Runtime.evaluate", { contextId, expression, returnByValue: true }, sessionId)).result?.value;
      try { return await evaluate(await textWorld()); }
      catch (error) { if (error?.code === "stale_document_reference") throw error; return await evaluate(await textWorld(true)); }
    };
    const settleCurrentScroll = async () => {
      assertNotCancelled(signal);
      let contextId;
      try { contextId = await textWorld(); }
      catch (error) {
        assertNotCancelled(signal);
        return;
      }
      if (!Number.isSafeInteger(contextId)) return;
      await waitForScrollSettle(connection, sessionId, { signal, contextId });
    };
    // `document.hasFocus()` cannot tell who holds the window's keyboard: after an address opened a page it is still
    // Chrome's own address field, and a key pressed on the window there loads the page again. A click pressed on the
    // window gives it to the page; until then keys go straight to the page.
    const windowKeys = (browser.chariox_window_keys ??= new Set());
    // A renderer busy with a snapshot answers late. Once a read proved this document holds focus, the next keys go on
    // that proof for as long as Chrome's own UI holds no claim on the keyboard; a late read still refreshes it.
    const pageFocus = () => {
      const proven = (browser.chariox_page_focus ??= new Map());
      const read = evaluateText("document.hasFocus()").then(value => { if (value === true) proven.set(tab.target_id, tab.document_id); else proven.delete(tab.target_id); return value; });
      if (proven.get(tab.target_id) !== tab.document_id || chromeFocused()) return read;
      read.catch(() => {});
      return Promise.race([read, new Promise(resolve => setTimeout(resolve, FOCUS_GRACE_MS, true))]);
    };
    // The guards are awaited right before a physical dispatch: a retirement (parked retry) that arrives inside one must stop it.
    const guarded = guard => guard && (async () => { assertNotCancelled(signal); await slow('input_guard', guard()); assertNotCancelled(signal); });
    let mirrorGuard=guarded(inputGuard);
    const admitInput = async () => {
      // Ordered navigation events prove the current document without an extra Page.getFrameTree round trip;
      // when no ordered event proof exists, check() falls back to assertCurrentDocument().
      await check();
      await mirrorGuard?.();
    };
    const stamp = inputTimestamp === undefined ? {} : { timestamp: inputTimestamp };
    const sendInput = async (method, params, prepare) => {
      await admitInput();
      if (prepare) await prepare();
      assertNotCancelled(signal);
      const endDispatch = onDispatch?.();
      try {
        const result = await connection.send(method, method === "Input.dispatchMouseEvent" || method === "Input.dispatchKeyEvent" ? { ...params, ...stamp } : params, sessionId);
        assertNotCancelled(signal);
        return result;
      } finally { endDispatch?.(); }
    };
    const isWheelDocumentCurrent = () => {
      if (connection?.isOpen?.() === false) return false;
      if (documentCurrent) {
        try { if (!documentCurrent()) return false; } catch { return false; }
      }
      const proven = eventDocument();
      if (proven !== null && proven !== tab.document_id) return false;
      if (typeof isDocumentCurrent === "function" && isDocumentCurrent() !== true) return false;
      return true;
    };
    const isHistoryKeyInput = input.kind === "key" && (input.key === "BrowserBack" || input.key === "BrowserForward");
    const flushBeforeResolve = !isHistoryKeyInput
      && input.kind !== "scroll"
      && input.kind !== "move"
      && input.kind !== "leave"
      && !(input.kind === "mirror" && (input.action === undefined || ["scroll", "move", "leave"].includes(input.action?.kind)));
    if (flushBeforeResolve) flushAsyncWheels(browser, tab, connection, sessionId, isWheelDocumentCurrent);
    // MP-11: sequence-only refusals precede even focus emulation. No page
    // focus/selection/physical input may run before mirror epoch admission.
    if(input.kind==='mirror') {
      if(!resolveMirror)throw new Error('MP-11: mirror input resolver unavailable');
      // MP-08/MP-10/MP-11: resolvers fence the document before their first
      // page call (point, ancestry, focus), so no separate query here.
      resolved=await resolveMirror(input);
    }
    // CDP page keys do not invoke Chromium's browser-level history shortcuts. The toolbar's explicit
    // BrowserBack/BrowserForward keys keep history in the kernel so every client navigates the same history;
    // Alt-arrow stays ordinary page input (macOS Option-arrow moves the caret by word).
    // History navigation is browser-level and needs no focus-emulation wrap; reuse the header's cached
    // history entry only when both loaderId and same-document historyRevision match, and never retry
    // after an uncertain dispatch (such as a CDP timeout) that may already have moved the history index.
    const dispatchHistoryKey = async key => {
      const direction = key === "BrowserBack" ? "back" : "forward";
      const delta = direction === "back" ? -1 : 1;
      const cache = browser.navigationHistoryByTarget;
      const revisions = (browser.historyRevisionByTarget ??= new Map());
      const RETRY_HISTORY_READ = Symbol("retry_history_read");
      const readLive = async attempt => {
        const liveBefore = liveCommittedDocumentId(browser, tab.target_id);
        if (liveBefore && liveBefore !== tab.document_id) {
          throw new BrowserActionError("stale_document_reference", "browser document changed before reading history");
        }
        let history;
        try {
          history = await connection.send("Page.getNavigationHistory", {}, sessionId);
        } catch (error) {
          // A committed page may still be attaching. Recheck the document and
          // revision on the next attempt, before any navigation has been sent.
          if (attempt === 3 || error.code !== "browser_cdp_command_failed"
            || error.message !== "Page.getNavigationHistory: Not attached to an active page") throw error;
          await new Promise(resolve => setTimeout(resolve, 25 * 2 ** attempt));
          assertNotCancelled(signal);
          return RETRY_HISTORY_READ;
        }
        const liveAfter = liveCommittedDocumentId(browser, tab.target_id);
        if (liveAfter && liveAfter !== tab.document_id) {
          throw new BrowserActionError("stale_document_reference", "browser document changed while reading history");
        }
        return history;
      };
      // Fence every cached or live history read and every awaited guard against the same revision,
      // re-reading live history up to a bounded retry count if same-document history mutates during
      // guard admission or Chromium explicitly rejects a cached entryId.
      let allowCache = true;
      for (let attempt = 0; attempt < 4; attempt++) {
        const liveBefore = liveCommittedDocumentId(browser, tab.target_id);
        if (liveBefore && liveBefore !== tab.document_id) {
          throw new BrowserActionError("stale_document_reference", "browser document changed before history traversal");
        }
        const cached = allowCache ? cache?.get(tab.target_id) : undefined;
        const revision = revisions.get(tab.target_id) ?? 0;
        const hit = Boolean(cached && cached.documentId === tab.document_id && cached.revision === revision);
        if (cached) cache.delete(tab.target_id);
        const claimedRevision = revision + 1;
        revisions.set(tab.target_id, claimedRevision);
        const rawHistory = hit
          ? { currentIndex: cached.currentIndex, entries: cached.entries }
          : await readLive(attempt);
        if (rawHistory === RETRY_HISTORY_READ || (revisions.get(tab.target_id) ?? 0) !== claimedRevision) {
          allowCache = false;
          continue;
        }
        const liveAfterRead = liveCommittedDocumentId(browser, tab.target_id);
        if (liveAfterRead && liveAfterRead !== tab.document_id) {
          throw new BrowserActionError("stale_document_reference", "browser document changed during history read");
        }
        const currentEntry = rawHistory?.entries?.[rawHistory?.currentIndex];
        const currentUrl = currentEntry?.url ?? tab.url;
        recordHistoryEntryDocument(browser, tab.target_id, currentEntry?.id, tab.document_id);
        const sendHistoryInput = async (method, params, beforeDispatch) => {
          // Row 1835: a page that is being left answers nothing for as long as the next one loads, and Back is no input to
          // it. The ordered navigation events still show this document as the one on screen, so nobody is asked.
          const left = browser.pageFramesByTarget?.has?.(tab.target_id) ? null : browser.suspendedPageFrames?.get?.(tab.target_id);
          if (left && left.connection === connection && left.sessionId === sessionId && left.frame?.loaderId === tab.document_id) await mirrorGuard?.();
          else await admitInput();
          if ((revisions.get(tab.target_id) ?? 0) !== claimedRevision) {
            throw RETRY_HISTORY_READ;
          }
          const liveBeforeDispatch = liveCommittedDocumentId(browser, tab.target_id);
          if (liveBeforeDispatch && liveBeforeDispatch !== tab.document_id) {
            throw new BrowserActionError("stale_document_reference", "browser document changed during guard admission");
          }
          assertNotCancelled(signal);
          const endDispatch = onDispatch?.();
          clearLastClick();
          try {
            if (beforeDispatch) await beforeDispatch();
            const result = await connection.send(method, params, sessionId);
            assertNotCancelled(signal);
            return result;
          } finally { endDispatch?.(); }
        };
        try {
          if (navigateHistory) {
            const nav = await navigateHistory(direction, {
              connection,
              sessionId,
              sendInput: sendHistoryInput,
              rawHistory,
              fromCache: hit,
            });
            if (nav?.retryLive) {
              allowCache = false;
              continue;
            }
            if (nav?.liveEntry) {
              const historyUrl = knownCrossDocumentHistoryUrl(browser, tab.target_id, nav.liveEntry, nav.currentUrl ?? currentUrl, tab.document_id);
              return historyUrl ? { history_url: historyUrl } : undefined;
            }
            return nav?.still_loading ? { still_loading: true } : undefined;
          }
          const entry = rawHistory?.entries?.[rawHistory?.currentIndex + delta];
          if (!entry) return;
          await sendHistoryInput("Page.navigateToHistoryEntry", { entryId: entry.id });
          const historyUrl = knownCrossDocumentHistoryUrl(browser, tab.target_id, entry, currentUrl, tab.document_id);
          return historyUrl ? { history_url: historyUrl } : undefined;
        } catch (error) {
          if (error === RETRY_HISTORY_READ) {
            allowCache = false;
            continue;
          }
          // Only re-read live history when Chromium explicitly rejected a cached entryId as non-existent.
          const invalidEntry = /no entry with given id|invalid.*entry/i.test(error?.message ?? "");
          if (hit && invalidEntry) {
            allowCache = false;
            continue;
          }
          // Definitive CDP refusal on history traversal holds no key or button; preserve the refusal without resetting Chromium.
          if (invalidEntry || (error?.code === "browser_cdp_command_failed")) {
            throw new HistoryNavigationRefused(error?.message);
          }
          throw error;
        }
      }
      throw new BrowserActionError("stale_document_reference", "browser history changed during guard admission");
    };
    const effective = resolved && !resolved.perform ? resolved.input : input;
    if (!resolved?.perform && effective.kind === "key" && (effective.key === "BrowserBack" || effective.key === "BrowserForward")) {
      dropAsyncWheels(browser, tab.target_id);
      if (resolved) mirrorGuard = guarded(inputGuard ? async () => { await inputGuard(); await resolved.guard?.(); } : resolved.guard);
      return await dispatchHistoryKey(effective.key);
    }
    // A wheel needs no page focus: it does not wait for the renderer to resume focus emulation.
    return browser.inputCapture.run(connection, sessionId, async () => {
      // MP-08/MP-10/MP-11: a fenced (v2) resolution has its final document
      // fence in perform/sendInput/its guard below. No mutation or await
      // separates this redundant query from that final fence.
      if (!resolved?.fenced) await check();
      if(resolved) {
        mirrorGuard=guarded(inputGuard?async()=>{await inputGuard();await resolved.guard?.();}:resolved.guard);
        if(resolved.perform) {
          flushAsyncWheels(browser, tab, connection, sessionId, isWheelDocumentCurrent);
          if(!resolved.fenced)await check();
          if (["scroll_to", "blur", "set", "text", "selection"].includes(input.action?.kind)) clearLastClick();
          const performed = await resolved.perform(sendInput,onDispatch);
          await check();
          return performed;
        }
        input=resolved.input;
        // Row 1448: the page names the point now, and the press follows without another question unless a further guard waits in between.
        if(resolved.aim){assertNotCancelled(signal);input={...input,...await resolved.aim(Boolean(inputGuard))};}
      }
      if (input.kind !== "scroll" && input.kind !== "move" && input.kind !== "leave") {
        flushAsyncWheels(browser, tab, connection, sessionId, isWheelDocumentCurrent);
      }
      if (input.kind === "text") {
        if (typeof input.text !== "string" || input.text.length > 16384) throw new Error("MD-2: input text exceeds limit");
        if (inputToken && input.text) {
          await admitInput();
          clearLastClick();
          const reply = await connection.send("Runtime.evaluate", {
            expression: `globalThis.__charioxViewInput.armText(${JSON.stringify(input.text)},${JSON.stringify(inputToken)})`,
            returnByValue: true,
          }, sessionId);
          if (reply.exceptionDetails) throw new BrowserActionError("browser_action_failed", "App input caller unavailable; reopen the App");
          try {
            // Chromium owns beforeinput, cancellation and the no-op on a
            // noneditable target. Attribution must not replace native editing.
            const claim = async method => {
              const reply = await connection.send("Runtime.evaluate", {
                expression: `globalThis.__charioxViewInput.${method}(${JSON.stringify(inputToken)})`, returnByValue: true,
              }, sessionId);
              if (reply.exceptionDetails || typeof reply.result?.value !== 'boolean')
                throw new BrowserActionError("browser_action_failed", "App input caller unavailable; reopen the App");
              if (!reply.result.value) throw new TextInsertionRefused();
            };
            await sendInput("Input.insertText", { text: input.text }, () => claim('startText'));
            await claim('finishText');
          } finally {
            await connection.send("Runtime.evaluate", {
              expression: `globalThis.__charioxViewInput.clearText(${JSON.stringify(inputToken)})`, returnByValue: true,
            }, sessionId);
          }
        } else {
          await sendInput("Input.insertText", { text: input.text }, clearLastClick);
        }
      } else if (input.kind === "key") {
        const printable = typeof input.key === "string" && /^[^\p{C}]$/u.test(input.key);
        // Shift only with keys it gives another meaning: Shift+Enter breaks the line where Enter sends, Shift+Tab moves focus back, Shift+Space scrolls up, Shift+Arrow/Home/End/PageUp/PageDown extend the selection.
        const shift = !printable && typeof input.key === "string" && /^Shift\+(Enter|Tab|Space|ArrowLeft|ArrowRight|ArrowUp|ArrowDown|Home|End|PageUp|PageDown)$/.test(input.key);
        // Ctrl only with word deletion (CDP only: the native path presses no Ctrl).
        const ctrl = !printable && typeof input.key === "string" && /^Ctrl\+(Backspace|Delete)$/.test(input.key);
        if (!printable && !shift && !ctrl && !["BrowserBack", "BrowserForward", "Tab", "Enter", "Space", "Escape", "Backspace", "Delete", "ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"].includes(input.key)) throw new Error("MD-2: unsupported key");
        const named = (input.modifiers ?? 0) | (shift ? 8 : ctrl ? 2 : 0);
        const modifiers = named | (printable && !(named & 7) && SHIFTED.test(input.key) ? 8 : 0);
        const chord = (modifiers & 7) !== 0;
        const name = shift ? input.key.slice(6) : ctrl ? input.key.slice(5) : input.key;
        const key = { key: name === "Space" ? " " : name, code: /^[a-z]$/i.test(name) ? `Key${name.toUpperCase()}` : name,
          ...(modifiers ? { modifiers } : {}),
          windowsVirtualKeyCode: { Tab:9, Enter:13, Space:32, Escape:27, Backspace:8, Delete:46, ArrowLeft:37, ArrowUp:38, ArrowRight:39, ArrowDown:40, Home:36, End:35, PageUp:33, PageDown:34 }[name] ?? (/^[a-z0-9]$/i.test(name) ? name.toUpperCase().charCodeAt(0) : undefined) };
        // MP-08/MP-10: a viewer key on the owned display goes through XTest
        // after the same document and mirror fences, and only
        // while the page itself has focus (never browser UI); otherwise CDP.
        const keysym = printable ? (/^[\x20-\x7e]$/.test(input.key) ? input.key.charCodeAt(0) : null) : keysyms[name];
        if (nativeKey && !hasInFlightAsyncWheel(browser, tab.target_id) && windowKeys.has(tab.target_id) && !resolved && !chord && keysym != null) {
          await check();
          await mirrorGuard?.();
          assertNotCancelled(signal);
          if (documentCurrent) cachedDocument();
          // A character's own Shift is the display's matter: it knows the key that gives it ("<" has one without Shift).
          // MP-08/MP-10/MP-11: all asynchronous owner/region admission precedes
          // the final live focus check; no later await on the fast path.
          const focused = await pageFocus();
          assertNotCancelled(signal);
          if (documentCurrent) cachedDocument(); else await check();
          if (focused === true && nativeKey(keysym, !printable && Boolean(modifiers & 8))) { clearLastClick(); onDispatch?.(); return; }
        }
        const cdpKey = printable ? withPrintableKeyDescriptor(key, name) : key;
        const down = { type: "keyDown", ...cdpKey,
          ...(!chord && (["Enter", "Space"].includes(name) || printable) ? { text: printable ? input.key : name === "Enter" ? "\r" : " ", unmodifiedText: printable ? input.key : name === "Enter" ? "\r" : " " } : {}) };
        await admitInput();
        clearLastClick();
        // MP-08/MP-10/MP-11: Enter may navigate before its acknowledgement.
        // Admit the press once, then order its non-text release on the same
        // session before waiting, just as for a mouse click. Cancellation or
        // navigation cannot strand the key or replay the press.
        const endDispatch = onDispatch?.();
        try {
          const press = connection.send("Input.dispatchKeyEvent", { ...down, ...stamp }, sessionId);
          const release = connection.send("Input.dispatchKeyEvent", { type: "keyUp", ...cdpKey, ...stamp }, sessionId);
          const replies = await Promise.allSettled([press, release]);
          const failed = replies.find(reply => reply.status === "rejected");
          if (failed) throw failed.reason;
          assertNotCancelled(signal);
        } finally { endDispatch?.(); }
      } else if (input.kind === "scroll" && input.target !== undefined) {
        // MP-08/MP-09/MP-10/MP-11: scroll a snapshot node into view; the page decides the offset, so no pointer position is involved.
        if (["x", "y", "delta_x", "delta_y"].some(key => input[key] !== undefined)) throw new AgentToolRefusal("scroll_target_conflict");
        const backendNodeId = topLevelNodeId(input.target);
        // A node the page dropped is a refusal, not a dispatched input: it must not reset the browser.
        await admitInput();
        clearLastClick();
        await withLiveNode(() => connection.send("DOM.scrollIntoViewIfNeeded", { backendNodeId }, sessionId));
        assertNotCancelled(signal);
        onDispatch?.()?.();
        if (settleScroll) await settleCurrentScroll();
      } else {
        // B3: the viewer's pointer left the page: the mouse moves off the page (Chrome fires mouseout/leave, :hover ends).
        if (input.kind === "leave" && resolved) {
          await mirrorGuard?.(); clearLastClick(); onDispatch?.();
          await connection.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: -1, y: -1, button: "none", buttons: 0, ...stamp }, sessionId);
          assertNotCancelled(signal); return;
        }
        if (!Number.isInteger(input.x) || input.x < 0 || input.x >= viewport.css_width || !Number.isInteger(input.y) || input.y < 0 || input.y >= viewport.css_height) throw new PointerOutsideViewport(viewport);
        // Protocol 530: right button without mirror resolution belongs to Chrome's band only; B4: a mirror's
        // resolved right click is the page's; Row 661: middle-click reaches the page (opens links in background tabs).
        if (input.kind === "click" && input.button !== undefined && input.button !== "middle" && !(resolved && input.button === "right")) throw new Error("MD-2: unsupported input");
        if (input.kind === "move") {
          // B3 / Row 2488: the page hovers where the pointer is (mouseenter/over/move, :hover); no button, no focus.
          if (!resolved) await check();
          await mirrorGuard?.();
          const prev = lastClicks.get(tab.target_id);
          if (prev && Math.hypot(input.x - prev.x, input.y - prev.y) > MULTI_CLICK_MAX_PX) clearLastClick();
          onDispatch?.();
          if (input.nudge) {
            // Row 2564: Blink deduplicates mouseMoved at identical viewport coordinates after a scroll;
            // a 1-CSS-px step and return forces :hover / pointerover / mouseenter / mouseleave to re-evaluate.
            const nx = input.x + 1 < viewport.css_width ? input.x + 1 : input.x > 0 ? input.x - 1 : input.x;
            const ny = nx === input.x && input.y + 1 < viewport.css_height ? input.y + 1 : nx === input.x && input.y > 0 ? input.y - 1 : input.y;
            if (nx !== input.x || ny !== input.y) {
              await connection.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: nx * viewScale, y: ny * viewScale, button: "none", buttons: 0, ...stamp }, sessionId);
            }
          }
          await connection.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: input.x * viewScale, y: input.y * viewScale, button: "none", buttons: 0, ...stamp }, sessionId);
          assertNotCancelled(signal); return;
        }
        if (input.kind === "click") {
          // MP-08/MP-10: a viewer click on the owned display goes through
          // XTest after the same fences (no renderer acknowledgement wait).
          if (nativeClick && !hasInFlightAsyncWheel(browser, tab.target_id) && !resolved && input.button === undefined) {
            await check(); await mirrorGuard?.();
            if (await nativeOnce(() => nativeClick(input.x, input.y))) { windowKeys.add(tab.target_id); clearLastClick(); onDispatch?.(); return; }
          }
          // MP-08/MP-10: CDP pointer coordinates are in the emulated view's
          // space: a DPR1 page on a scale-2 window has view scale 1/2.
          const x = input.x * viewScale, y = input.y * viewScale;
          // MP-11: a fenced mirror click's guard is the final document and
          // live hit fence (fenced evaluate) immediately before the press.
          if (resolved?.fenced) await mirrorGuard(); else { await check(); await mirrorGuard?.(); }
          // MP-08/MP-10/MP-11: CDP orders commands on this session. Queue the
          // matching release before awaiting the frame-paced press reply. Once
          // admitted, navigation/cancellation must not strand a pressed button.
          onDispatch?.();
          // B4: a mirror's right click presses button 2; Row 661: a middle-click presses button 4 (Chrome opens links in a new background tab).
          const button = input.button === "right" ? "right" : input.button === "middle" ? "middle" : "left";
          const buttons = button === "right" ? 2 : button === "middle" ? 4 : 0;
          // MP-08/MP-10: rapid left clicks advance clickCount (double/triple click); any other button breaks the streak.
          let clickCount = 1;
          if (button === "left") {
            const timed = inputTimestamp !== undefined;
            const at = timed ? inputTimestamp * 1000 : performance.now();
            const prev = lastClicks.get(tab.target_id);
            if (
              prev &&
              prev.documentId === tab.document_id &&
              prev.button === button &&
              prev.timed === timed &&
              at - prev.at >= 0 &&
              at - prev.at <= MULTI_CLICK_MAX_MS &&
              Math.hypot(input.x - prev.x, input.y - prev.y) <= MULTI_CLICK_MAX_PX
            ) {
              clickCount = prev.count >= 3 ? 1 : prev.count + 1;
            }
            lastClicks.set(tab.target_id, { documentId: tab.document_id, button, timed, x: input.x, y: input.y, at, count: clickCount });
          } else {
            clearLastClick();
          }
          const press = connection.send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button, clickCount, ...(buttons ? { buttons } : {}), ...stamp }, sessionId);
          const release = connection.send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button, clickCount, ...stamp }, sessionId);
          const replies = await Promise.allSettled([press, release]);
          const failed = replies.find(reply => reply.status === "rejected");
          if (failed) { clearLastClick(); throw failed.reason; }
          assertNotCancelled(signal);
          if (typeof resolved?.after === "function") return await resolved.after();
        } else if (input.kind === "scroll" && Number.isInteger(input.delta_x) && Number.isInteger(input.delta_y) && Math.abs(input.delta_x) <= 10000 && Math.abs(input.delta_y) <= 10000) {
          const nx = notches(input.delta_x), ny = notches(input.delta_y);
          if (nativeWheel && !hasInFlightAsyncWheel(browser, tab.target_id) && nx !== null && ny !== null && Math.abs(nx) <= 10 && Math.abs(ny) <= 10 && (nx || ny)) {
            await check(); await mirrorGuard?.();
            // MP-11: a retired source has dispatched nothing. Fall back to
            // fenced CDP input without claiming an uncertain native action.
            if (await nativeOnce(() => nativeWheel(input.x, input.y, nx, ny))) { clearLastClick(); onDispatch?.(); return; }
          }
          const params = { type: "mouseWheel", x: input.x * viewScale, y: input.y * viewScale, deltaX: input.delta_x, deltaY: input.delta_y };
          if (!asyncScroll || (typeof asyncScroll === 'function' && !asyncScroll())) {
            flushAsyncWheels(browser, tab, connection, sessionId, isWheelDocumentCurrent);
            await sendInput("Input.dispatchMouseEvent", params, clearLastClick);
            if (settleScroll && !resolved) await settleCurrentScroll();
            return;
          }
          // MP-08/MP-10 & Row 3060 part 2: the document fence and send stay
          // serialized; the input lane does not hold for Chrome's frame-aligned
          // wheel ack, while in-flight turns stay bounded and excess turns coalesce.
          await check(); await mirrorGuard?.(); clearLastClick(); onDispatch?.();
          return submitAsyncWheel(browser, tab, connection, sessionId, {
            x: params.x,
            y: params.y,
            deltaX: params.deltaX,
            deltaY: params.deltaY,
            stamp,
            isCurrent: isWheelDocumentCurrent,
            onWheelError,
          });
        } else if (input.kind === "drag" && !resolved) {
          // Protocol 530: a primary-button drag in the page (text selection for Notes on the video path).
          if (!Number.isInteger(input.to_x) || input.to_x < 0 || input.to_x >= viewport.css_width || !Number.isInteger(input.to_y) || input.to_y < 0 || input.to_y >= viewport.css_height) throw new PointerOutsideViewport(viewport);
          const from = [input.x * viewScale, input.y * viewScale], to = [input.to_x * viewScale, input.to_y * viewScale];
          await check();
          await mirrorGuard?.();
          // Once pressed, the moves and the release are queued with it: cancellation or navigation
          // cannot strand the button (as for a click).
          clearLastClick();
          onDispatch?.();
          const steps = 8, at = i => ({ x: from[0] + (to[0] - from[0]) * i / steps, y: from[1] + (to[1] - from[1]) * i / steps });
          // An HTML5 drag-and-drop the moves start never completes from CDP mouse events: with drags intercepted, Chrome
          // hands the drag's data over (Input.dragIntercepted) and the kernel finishes it at the end point with drag
          // events, as a person's mouse would. The release stays queued with the press; a text-selection drag starts
          // no drag-and-drop and is unchanged. The host keeps this browser after a failed or timed-out step, so an
          // intercepted drag that cannot complete is cancelled and interception always ends here (an enable that timed
          // out may still have taken effect).
          let dragData = null, enabling = null;
          const unsubscribe = typeof connection.subscribe === "function" ? connection.subscribe(message => { if (message?.method === "Input.dragIntercepted" && message.sessionId === sessionId) dragData = message.params?.data ?? null; }) : null;
          try {
            enabling = unsubscribe ? connection.send("Input.setInterceptDrags", { enabled: true }, sessionId).catch(() => {}) : null;
            const sent = [connection.send("Input.dispatchMouseEvent", { type: "mousePressed", ...at(0), button: "left", buttons: 1, clickCount: 1, ...stamp }, sessionId)];
            for (let i = 1; i <= steps; i++) sent.push(connection.send("Input.dispatchMouseEvent", { type: "mouseMoved", ...at(i), button: "left", buttons: 1, ...stamp }, sessionId));
            sent.push(connection.send("Input.dispatchMouseEvent", { type: "mouseReleased", ...at(steps), button: "left", buttons: 0, clickCount: 1, ...stamp }, sessionId));
            try {
              const failed = (await Promise.allSettled(sent)).find(reply => reply.status === "rejected");
              if (failed) throw failed.reason;
              await enabling;
              // Chrome reports an intercepted drag only while interception is on.
              if (dragData) for (const type of ["dragEnter", "dragOver", "drop"]) await connection.send("Input.dispatchDragEvent", { type, ...at(steps), data: dragData }, sessionId);
            } catch (error) {
              if (dragData) await connection.send("Input.dispatchDragEvent", { type: "dragCancel", ...at(steps), data: dragData }, sessionId).catch(() => {});
              throw error;
            }
          } finally {
            unsubscribe?.();
            if (enabling) await connection.send("Input.setInterceptDrags", { enabled: false }, sessionId).catch(() => {});
          }
          assertNotCancelled(signal);
        } else throw new Error("MD-2: unsupported input");
      }
    }, { resumeFocus: input.kind !== 'scroll' && resolved?.resumeFocus !== false && effective.kind !== 'move', knownVisible: resolved?.visible === true });
  }

// Chromium drops unrecognized DOM `code` strings to "" and leaves `keyCode` 0
// when `windowsVirtualKeyCode` is absent; map printable Space, digits, and US
// punctuation to their standard W3C UI Events `code` and Chromium VK values.
const PRINTABLE_KEY_DESCRIPTORS = {
  " ": ["Space", 32],
  "!": ["Digit1", 49], "@": ["Digit2", 50], "#": ["Digit3", 51], "$": ["Digit4", 52], "%": ["Digit5", 53],
  "^": ["Digit6", 54], "&": ["Digit7", 55], "*": ["Digit8", 56], "(": ["Digit9", 57], ")": ["Digit0", 48],
  ";": ["Semicolon", 186], ":": ["Semicolon", 186],
  "=": ["Equal", 187], "+": ["Equal", 187],
  ",": ["Comma", 188], "<": ["Comma", 188],
  "-": ["Minus", 189], "_": ["Minus", 189],
  ".": ["Period", 190], ">": ["Period", 190],
  "/": ["Slash", 191], "?": ["Slash", 191],
  "`": ["Backquote", 192], "~": ["Backquote", 192],
  "[": ["BracketLeft", 219], "{": ["BracketLeft", 219],
  "\\": ["Backslash", 220], "|": ["Backslash", 220],
  "]": ["BracketRight", 221], "}": ["BracketRight", 221],
  "'": ["Quote", 222], "\"": ["Quote", 222],
};

function withPrintableKeyDescriptor(key, name) {
  if (/^[0-9]$/.test(name)) return { ...key, code: `Digit${name}`, windowsVirtualKeyCode: name.charCodeAt(0) };
  if (!Object.hasOwn(PRINTABLE_KEY_DESCRIPTORS, name)) return key;
  const [code, windowsVirtualKeyCode] = PRINTABLE_KEY_DESCRIPTORS[name];
  return { ...key, code, windowsVirtualKeyCode };
}
