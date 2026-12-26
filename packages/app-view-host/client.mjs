// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  BEFORE_CLOSE,
  BEFORE_CLOSE_CANCEL,
  BEFORE_CLOSE_CANCELLED,
  BEFORE_CLOSE_DONE,
  BEFORE_CLOSE_RESUME,
  BEFORE_UPDATE,
  DEFAULT_PREPARE_DEADLINE_MS,
  DICTATION,
  FOOTER_ACTION,
  HANDOFF_ABORT,
  HANDOFF_INPUT,
  HANDOFF_RESTORE,
  NAVIGATE,
  UNSAVED_STATE,
  VISIBILITY,
  filterThemePayload,
  normalizeExternalFilesPayload,
  normalizeThemePayload,
  readBeforeCloseCancelled,
  readBeforeCloseDone,
  readUnsavedState,
  sendHostEvent,
  serveCalls,
} from './call-bridge.mjs';

const PRELOADED_HOST = Symbol('preloadedAppHost');
const ADOPT_DORMANT = Symbol('adoptDormantAppView');

/**
 * Prepares a verified static host iframe + empty `srcdoc` document (CSS + bootstrap only, zero App JS executed,
 * zero backend port wired) inside a hidden container so a subsequent reopen can adopt it via `moveBefore` without reload.
 */
export function prepareDormantAppView(container, { hostUrl, bundle, trust, allowedOrigins, theme, timeoutMs = 10000 }) {
  const isBuiltIn = Array.isArray(allowedOrigins);
  const initialTheme = theme !== undefined && theme !== null
    ? filterThemePayload(normalizeThemePayload(theme), { builtIn: isBuiltIn })
    : null;
  const view = container.ownerDocument.defaultView;
  const url = new URL(hostUrl, view.location.href);
  if (url.origin !== view.location.origin || url.search || url.hash) throw new Error('App host must be a same-origin static document');
  const host = container.ownerDocument.createElement('iframe');
  host.title = 'App host';
  host.src = url.href;
  host.style.cssText = 'display:block;width:100%;height:100%;border:0;background:transparent';
  if (initialTheme && isBuiltIn) host.style.colorScheme = initialTheme.base;

  const setupChannel = new MessageChannel();
  let disposed = false;
  let consumed = false;
  let failed = false;
  let attachSent = false;
  let pendingActivate = null;
  let settleReady = () => {};

  const stopSetupListeners = () => {
    view.removeEventListener('message', onReady);
    try { setupChannel.port1.removeEventListener('message', onSetupMessage); } catch {}
    try { setupChannel.port1.close(); } catch {}
  };

  const dispose = () => {
    if (disposed || consumed) return;
    disposed = true;
    clearTimeout(timer);
    stopSetupListeners();
    try { setupChannel.port2.close(); } catch {}
    if (pendingActivate) {
      try { pendingActivate.port2.close(); } catch {}
      pendingActivate = null;
    }
    host.remove();
  };

  const onSetupMessage = event => {
    if (disposed || consumed) return;
    if (event.data?.type === 'chariox.app-host.dormant-ready') {
      clearTimeout(timer);
      settleReady();
    } else if (event.data?.type === 'chariox.app-host.failed') {
      failed = true;
      const reason = new Error(event.data.reason || 'App host dormant preparation failed');
      dispose();
      settleReady(reason);
    }
  };

  const sendDormantAttach = () => {
    if (attachSent || disposed) return;
    attachSent = true;
    view.removeEventListener('message', onReady);
    try {
      host.contentWindow.postMessage({
        type: 'chariox.app-host.attach',
        dormant: true,
        bundle,
        trust,
        ...(allowedOrigins ? { allowedOrigins } : {}),
        ...(initialTheme ? { theme: initialTheme } : {}),
      }, url.origin, [setupChannel.port2]);
      if (pendingActivate) {
        const queued = pendingActivate;
        pendingActivate = null;
        host.contentWindow.postMessage({
          type: 'chariox.app-host.activate',
          ...(queued.theme ? { theme: queued.theme } : {}),
        }, url.origin, [queued.port2]);
      }
    } catch (error) {
      failed = true;
      if (pendingActivate) {
        try { pendingActivate.onError(error instanceof Error ? error : new Error('App host activate failed')); } catch {}
        pendingActivate = null;
      }
      dispose();
      settleReady(error instanceof Error ? error : new Error('App host dormant attach failed'));
    }
  };

  const onReady = event => {
    if (disposed || event.source !== host.contentWindow || event.origin !== url.origin || event.data?.type !== 'chariox.app-host.ready') return;
    sendDormantAttach();
  };

  let timer = null;
  const ready = new Promise((resolve, reject) => {
    let settled = false;
    settleReady = error => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (error) reject(error);
      else resolve();
    };
    timer = setTimeout(() => {
      if (!consumed) {
        failed = true;
        dispose();
        settleReady(new Error('App host dormant preparation timed out'));
      }
    }, timeoutMs);
    setupChannel.port1.addEventListener('message', onSetupMessage);
    setupChannel.port1.start?.();
    view.addEventListener('message', onReady);
    container.append(host);
  });
  // Suppress unhandled rejection when callers only probe `isUsable()` or evict before ready.
  ready.catch(() => {});

  const isUsable = () => !disposed && !consumed && !failed && host.isConnected && Boolean(host.contentWindow);

  return {
    ready,
    isUsable,
    dispose,
    [ADOPT_DORMANT]: (targetContainer, targetHref) => {
      if (!isUsable() || targetHref !== url.href || typeof targetContainer.moveBefore !== 'function' || host.ownerDocument !== targetContainer.ownerDocument) {
        dispose();
        return null;
      }
      consumed = true;
      clearTimeout(timer);
      try { setupChannel.port1.removeEventListener('message', onSetupMessage); } catch {}
      try { setupChannel.port1.close(); } catch {}
      try {
        targetContainer.moveBefore(host, null);
      } catch {
        disposed = true;
        view.removeEventListener('message', onReady);
        try { setupChannel.port2.close(); } catch {}
        host.remove();
        return null;
      }
      settleReady();
      return {
        host,
        activate(port2, nextTheme, onError) {
          if (attachSent) {
            try {
              host.contentWindow.postMessage({
                type: 'chariox.app-host.activate',
                ...(nextTheme ? { theme: nextTheme } : {}),
              }, url.origin, [port2]);
            } catch (error) {
              onError(error instanceof Error ? error : new Error('App host activate failed'));
            }
          } else {
            pendingActivate = { port2, theme: nextTheme, onError };
          }
        },
        cancelPending() {
          view.removeEventListener('message', onReady);
          if (pendingActivate) {
            try { pendingActivate.port2.close(); } catch {}
            pendingActivate = null;
          }
        },
      };
    },
  };
}

/** Starts loading the static same-origin host iframe inside `container` while kernel open/delivery runs in parallel. */
export function preloadAppHost(container, hostUrl) {
  const view = container.ownerDocument.defaultView;
  const url = new URL(hostUrl, view.location.href);
  if (url.origin !== view.location.origin || url.search || url.hash) throw new Error('App host must be a same-origin static document');
  const host = container.ownerDocument.createElement('iframe');
  host.title = 'App host';
  host.src = url.href;
  host.style.cssText = 'display:block;width:100%;height:100%;border:0;background:transparent';
  let hostReady = false;
  let disposed = false;
  let consumed = false;
  const onReady = event => {
    if (disposed || consumed || event.source !== host.contentWindow || event.origin !== url.origin || event.data?.type !== 'chariox.app-host.ready') return;
    hostReady = true;
    view.removeEventListener('message', onReady);
  };
  view.addEventListener('message', onReady);
  container.append(host);
  const dispose = () => {
    if (disposed || consumed) return;
    disposed = true;
    view.removeEventListener('message', onReady);
    host.remove();
  };
  return {
    dispose,
    [PRELOADED_HOST]: (targetContainer, targetHref) => {
      if (disposed || consumed || targetContainer !== container || targetHref !== url.href || !host.isConnected || !host.contentWindow) {
        dispose();
        return null;
      }
      consumed = true;
      view.removeEventListener('message', onReady);
      return { host, hostReady };
    },
  };
}

// Shared by Web and Desktop hosts. The verified frontend bytes attach to the static host;
// `call(method, input, options?)` is the client's own authority over the App's backend, served to the page over a private port.
// `allowedOrigins` comes from the kernel's trusted tier and needs the trusted host; an untrusted App passes none.
export function mountAppView(container, { hostUrl, bundle, trust, allowedOrigins, theme, call, timeoutMs = 10000, confirmLeave = null, onContentReady = null, preloadedHost = null, dormant = null }) {
  if (typeof call !== 'function') throw new Error('An App view needs the call that serves its backend');
  const isBuiltIn = Array.isArray(allowedOrigins);
  // The latest theme travels with every attach, so a reloaded host starts in the current theme, not the first one.
  let currentTheme = theme !== undefined && theme !== null
    ? filterThemePayload(normalizeThemePayload(theme), { builtIn: isBuiltIn })
    : null;
  // The container may sit in a window the page popped out; its messages arrive there, not here.
  const view = container.ownerDocument.defaultView;
  const url = new URL(hostUrl, view.location.href);
  if (url.origin !== view.location.origin || url.search || url.hash) throw new Error('App host must be a same-origin static document');
  const adoptedDormant = dormant && typeof dormant[ADOPT_DORMANT] === 'function'
    ? dormant[ADOPT_DORMANT](container, url.href)
    : null;
  if (!adoptedDormant && dormant && typeof dormant.dispose === 'function') dormant.dispose();
  const reused = !adoptedDormant && preloadedHost && typeof preloadedHost[PRELOADED_HOST] === 'function'
    ? preloadedHost[PRELOADED_HOST](container, url.href)
    : null;
  if (!reused && preloadedHost && typeof preloadedHost.dispose === 'function') preloadedHost.dispose();
  const host = adoptedDormant ? adoptedDormant.host : (reused ? reused.host : container.ownerDocument.createElement('iframe'));
  if (!adoptedDormant && !reused) {
    host.title = 'App host'; host.src = url.href;
    host.style.cssText = 'display:block;width:100%;height:100%;border:0;background:transparent';
  }
  if (currentTheme && isBuiltIn) host.style.colorScheme = currentTheme.base;
  let channel = new MessageChannel();
  let finish, stopServing = () => {};
  let mounted = false, closed = false, activeClose = null, nextCloseId = 0, nextReconnectId = 0;
  let hasUnsavedChanges = false;
  let pendingRecoveryDraft = null; // { closeId, seq, draft } — strictly scoped to an active frozen close decision
  let recoverySeq = 0;
  let lastRecoveryCloseId = -1;
  let hostReattachPromise = null;
  let resolveHostReattach = null;
  let hostReattachGeneration = 0;
  let portReattachResolve = null;
  const closeDoneListeners = new Set();
  const cancelAckListeners = new Map();
  const pendingEvents = [];
  let sendChain = Promise.resolve();

  const onBeforeUnload = event => {
    if (closed || !hasUnsavedChanges) return;
    // Standard browser leave confirmation only; write and release nothing during tentative departure.
    event.preventDefault();
    event.returnValue = '';
  };
  view.addEventListener('beforeunload', onBeforeUnload);

  const removeUnloadListeners = () => {
    view.removeEventListener('beforeunload', onBeforeUnload);
    hasUnsavedChanges = false;
    pendingRecoveryDraft = null;
  };

  const rejectPending = reason => {
    for (const item of pendingEvents.splice(0)) item.reject(reason);
  };
  const snapshotHostEvent = event => {
    if (event === null || typeof event !== 'object' || Array.isArray(event)) {
      throw Object.assign(new Error('Host event must be a plain object'), { code: 'INVALID_HOST_EVENT' });
    }
    let copy;
    try {
      copy = typeof structuredClone === 'function' ? structuredClone(event) : JSON.parse(JSON.stringify(event));
    } catch {
      throw Object.assign(new Error('Host event could not be cloned'), { code: 'INVALID_HOST_EVENT' });
    }
    if (copy?.type === BEFORE_CLOSE || copy?.type === BEFORE_CLOSE_CANCEL || copy?.type === BEFORE_CLOSE_RESUME) {
      throw Object.assign(new Error('Close lifecycle events are managed by close()'), { code: 'INVALID_HOST_EVENT' });
    }
    return copy;
  };
  const enqueueSend = snapshot => {
    const run = async () => {
      if (closed) throw Object.assign(new Error('App view closed'), { code: 'VIEW_CLOSED' });
      if (snapshot?.type === BEFORE_CLOSE || snapshot?.type === BEFORE_CLOSE_CANCEL || snapshot?.type === BEFORE_CLOSE_RESUME) {
        throw Object.assign(new Error('Close lifecycle events are managed by close()'), { code: 'INVALID_HOST_EVENT' });
      }
      if (snapshot?.type === HANDOFF_ABORT && typeof snapshot.handoff_id === 'string') {
        stopServing.abortHandoff?.(snapshot.handoff_id);
      }
      await sendHostEvent(channel.port1, snapshot);
    };
    const next = sendChain.then(run, run);
    sendChain = next.catch(() => { /* keep send chain alive for subsequent callers */ });
    return next;
  };
  const send = event => {
    if (closed) return Promise.reject(Object.assign(new Error('App view closed'), { code: 'VIEW_CLOSED' }));
    let snapshot;
    try {
      snapshot = snapshotHostEvent(event);
    } catch (error) {
      return Promise.reject(error);
    }
    if (!mounted) {
      return new Promise((resolve, reject) => {
        pendingEvents.push({ event: snapshot, resolve, reject });
      });
    }
    return enqueueSend(snapshot);
  };

  const onPortMessage = event => {
    const data = event.data;
    if (data?.type === 'chariox.app-host.mounted') {
      if (!mounted) {
        finish();
      } else {
        const deliverRecovery = async () => {
          if (closed) return;
          if (
            pendingRecoveryDraft !== null
            && (
              (activeClose && pendingRecoveryDraft.closeId === activeClose.closeId)
              || pendingRecoveryDraft.awaitingReconnect === true
            )
          ) {
            const draftToDeliver = pendingRecoveryDraft.draft;
            const outsideActiveClose = !activeClose;
            if (outsideActiveClose) {
              // Delivered once to the late-mounting reloaded host after abort() timed out;
              // keep hasUnsavedChanges intact so a later close still prompts, and clear the
              // one-shot snapshot so subsequent reloads after Stay never replay stale text.
              pendingRecoveryDraft = null;
            }
            try {
              await sendHostEvent(channel.port1, {
                type: HANDOFF_RESTORE,
                handoff_id: `host-reconnect-${++nextReconnectId}`,
                entity_id: 'recovery',
                base_revision: '0',
                draft: draftToDeliver,
                terminal_outcome: 'host_reloaded',
              });
            } catch {}
          } else if (hasUnsavedChanges) {
            // Host iframe reloaded outside a frozen decision (e.g. after Stay): never replay
            // an obsolete earlier snapshot over newer edits; surface unavailable recovery instead.
            pendingRecoveryDraft = null;
            hasUnsavedChanges = false;
            try {
              await sendHostEvent(channel.port1, {
                type: HANDOFF_RESTORE,
                handoff_id: `host-reconnect-${++nextReconnectId}`,
                entity_id: 'recovery',
                base_revision: '0',
                draft: null,
                terminal_outcome: 'host_reloaded_unavailable',
              });
            } catch {}
          }
          if (!closed && activeClose) {
            try {
              channel.port1.postMessage({ type: BEFORE_CLOSE, id: activeClose.closeId });
            } catch {}
          }
        };
        void deliverRecovery().finally(() => {
          hostReattachGeneration += 1;
          const done = resolveHostReattach;
          resolveHostReattach = null;
          hostReattachPromise = null;
          done?.(true);
        });
      }
      return;
    }
    if (data?.type === 'chariox.app-host.failed') {
      if (!mounted) {
        finish(new Error(data.reason));
      } else {
        const done = resolveHostReattach;
        resolveHostReattach = null;
        hostReattachPromise = null;
        done?.(false);
      }
      return;
    }
    if (data?.type === 'chariox.app-host.content-ready') {
      if (!closed && typeof onContentReady === 'function') {
        try { onContentReady(); } catch {}
      }
      return;
    }
    if (data?.type === 'chariox.app-host.reattached') {
      const done = portReattachResolve;
      portReattachResolve = null;
      done?.(true);
      return;
    }
    if (data?.type === UNSAVED_STATE) {
      const state = readUnsavedState(data);
      if (state) {
        hasUnsavedChanges = state.dirty;
        if (!state.dirty) pendingRecoveryDraft = null;
      }
      return;
    }
    if (data?.type === BEFORE_CLOSE_DONE) {
      const done = readBeforeCloseDone(data);
      if (done) {
        if (done.dirty === true) hasUnsavedChanges = true;
        if (
          typeof done.draft === 'string'
          && activeClose
          && done.id === activeClose.closeId
          && done.id >= lastRecoveryCloseId
        ) {
          lastRecoveryCloseId = done.id;
          pendingRecoveryDraft = { closeId: done.id, seq: ++recoverySeq, draft: done.draft };
        }
        for (const listener of [...closeDoneListeners]) listener(done);
      }
      return;
    }
    if (data?.type === BEFORE_CLOSE_CANCELLED) {
      const cancelled = readBeforeCloseCancelled(data);
      if (cancelled) {
        const resolveAck = cancelAckListeners.get(cancelled.id);
        if (resolveAck) {
          cancelAckListeners.delete(cancelled.id);
          resolveAck(true);
        }
      }
    }
  };

  const bindChannel = nextChannel => {
    stopServing();
    try { channel.port1.removeEventListener('message', onPortMessage); } catch {}
    try { channel.port1.close(); } catch {}
    channel = nextChannel;
    stopServing = serveCalls(channel.port1, call);
    channel.port1.addEventListener('message', onPortMessage);
  };

  const reattachPort = (waitMs = 400) => {
    if (closed || !mounted || !host.contentWindow) return Promise.resolve(false);
    return new Promise(resolve => {
      let done = false;
      const settle = ok => {
        if (done) return;
        done = true;
        clearTimeout(t);
        if (portReattachResolve === settle) portReattachResolve = null;
        resolve(ok);
      };
      const t = setTimeout(() => settle(false), waitMs);
      portReattachResolve = settle;
      const nextChannel = new MessageChannel();
      bindChannel(nextChannel);
      try {
        host.contentWindow.postMessage({ type: 'chariox.app-host.reattach-port' }, url.origin, [channel.port2]);
      } catch {
        settle(false);
      }
    });
  };

  const sendCancelAndWaitAck = (closeId, waitMs = 400) => {
    if (closed) return Promise.resolve(false);
    return new Promise(resolve => {
      let done = false;
      const settle = ok => {
        if (done) return;
        done = true;
        clearTimeout(t);
        if (cancelAckListeners.get(closeId) === settle) cancelAckListeners.delete(closeId);
        resolve(ok);
      };
      const t = setTimeout(() => settle(false), waitMs);
      cancelAckListeners.set(closeId, settle);
      try {
        channel.port1.postMessage({ type: BEFORE_CLOSE_CANCEL, id: closeId });
      } catch {
        settle(false);
      }
    });
  };

  const attachMessage = () => ({ type: 'chariox.app-host.attach', bundle, trust, ...(allowedOrigins ? { allowedOrigins } : {}), ...(currentTheme ? { theme: currentTheme } : {}) });

  const onHostWindowMessage = event => {
    if (closed || event.source !== host.contentWindow || event.origin !== url.origin || event.data?.type !== 'chariox.app-host.ready') return;
    if (!mounted) {
      if (adoptedDormant) return;
      host.contentWindow.postMessage(attachMessage(), url.origin, [channel.port2]);
      return;
    }
    // Host iframe reloaded while mounted: re-attach a fresh channel and restore any in-memory dirty recovery snapshot.
    const prevResolve = resolveHostReattach;
    hostReattachPromise = new Promise(resolve => { resolveHostReattach = resolve; });
    prevResolve?.(false);
    // Cancel any in-flight wait on the replaced port immediately so abort() switches to awaiting
    // this live host reattach instead of timing out and sending host-disconnected to the new view.
    const stalePortReattach = portReattachResolve;
    portReattachResolve = null;
    stalePortReattach?.(false);
    for (const resolveAck of [...cancelAckListeners.values()]) resolveAck(false);
    cancelAckListeners.clear();
    const nextChannel = new MessageChannel();
    bindChannel(nextChannel);
    try {
      host.contentWindow.postMessage(attachMessage(), url.origin, [channel.port2]);
    } catch {
      const done = resolveHostReattach;
      resolveHostReattach = null;
      hostReattachPromise = null;
      done?.(false);
    }
  };

  const ready = new Promise((resolve, reject) => {
    let settled = false;
    const timer = setTimeout(() => finish(new Error('App host did not mount')), timeoutMs);
    finish = error => {
      if (settled) return; settled = true;
      clearTimeout(timer);
      if (error) {
        closed = true;
        adoptedDormant?.cancelPending();
        view.removeEventListener('message', onHostWindowMessage);
        removeUnloadListeners();
        rejectPending(error);
        stopServing();
        try { channel.port1.removeEventListener('message', onPortMessage); } catch {}
        try { channel.port1.close(); } catch {}
        try { channel.port2.close(); } catch {}
        host.remove();
        reject(error);
      } else {
        mounted = true;
        for (const item of pendingEvents.splice(0)) enqueueSend(item.event).then(item.resolve, item.reject);
        resolve();
      }
    };
    view.addEventListener('message', onHostWindowMessage);
    stopServing = serveCalls(channel.port1, call);
    channel.port1.addEventListener('message', onPortMessage);
    if (adoptedDormant) {
      adoptedDormant.activate(channel.port2, currentTheme, err => finish(err));
    } else if (reused) {
      if (reused.hostReady) {
        try {
          host.contentWindow.postMessage(attachMessage(), url.origin, [channel.port2]);
        } catch (error) {
          finish(error instanceof Error ? error : new Error('App host attach failed'));
        }
      }
    } else {
      container.append(host);
    }
  });

  const teardown = () => {
    closed = true;
    adoptedDormant?.cancelPending();
    pendingRecoveryDraft = null;
    view.removeEventListener('message', onHostWindowMessage);
    removeUnloadListeners();
    closeDoneListeners.clear();
    for (const resolveAck of [...cancelAckListeners.values()]) resolveAck(false);
    cancelAckListeners.clear();
    const reattachDone = resolveHostReattach;
    resolveHostReattach = null;
    hostReattachPromise = null;
    reattachDone?.(false);
    const portDone = portReattachResolve;
    portReattachResolve = null;
    portDone?.(false);
    rejectPending(Object.assign(new Error('App view closed'), { code: 'VIEW_CLOSED' }));
    finish(new Error('App view closed'));
    stopServing();
    try { channel.port1.removeEventListener('message', onPortMessage); } catch {}
    try { channel.port1.close(); } catch {}
    host.remove();
  };

  return {
    ready,
    send,
    sendFooterAction: ({ id, pressed }) => send(pressed !== undefined ? { type: FOOTER_ACTION, id, pressed } : { type: FOOTER_ACTION, id }),
    sendDictation: ({ phase, partialText, words, error } = {}) => send({
      ...(phase !== undefined ? { phase } : {}),
      ...(partialText !== undefined ? { partialText } : {}),
      ...(words !== undefined ? { words } : {}),
      ...(error !== undefined ? { error } : {}),
      type: DICTATION,
    }),
    navigate: ({ route, params = {} }) => send({ type: NAVIGATE, route, params }),
    setVisible: visible => send({ type: VISIBILITY, visible: Boolean(visible) }),
    sendExternalFiles: payload => {
      try {
        return send(normalizeExternalFilesPayload(payload));
      } catch (error) {
        return Promise.reject(error);
      }
    },
    setTheme: nextTheme => {
      try {
        const normalized = filterThemePayload(normalizeThemePayload(nextTheme), { builtIn: isBuiltIn });
        if (isBuiltIn) host.style.colorScheme = normalized.base;
        currentTheme = normalized;
        return send(normalized);
      } catch (error) {
        return Promise.reject(error);
      }
    },
    requestBeforeUpdate: ({ handoffId, generation, nextGeneration = null, deadlineMs = DEFAULT_PREPARE_DEADLINE_MS }) => send({
      type: BEFORE_UPDATE,
      handoff_id: handoffId,
      generation,
      next_generation: nextGeneration,
      deadline_ms: deadlineMs,
    }),
    restoreHandoff: ({ handoffId, entityId, baseRevision, draft = null, draftRef = null, sha256, draftLocalStep, settledSteps, terminalOutcome }) => send({
      type: HANDOFF_RESTORE,
      handoff_id: handoffId,
      entity_id: entityId,
      base_revision: baseRevision,
      draft,
      draft_ref: draftRef,
      ...(sha256 !== undefined ? { sha256 } : {}),
      ...(draftLocalStep !== undefined ? { draft_local_step: draftLocalStep } : {}),
      ...(settledSteps !== undefined ? { settled_steps: settledSteps } : {}),
      ...(terminalOutcome !== undefined ? { terminal_outcome: terminalOutcome } : {}),
    }),
    sendHandoffInput: ({ handoffId, seq, payload }) => send({
      type: HANDOFF_INPUT,
      handoff_id: handoffId,
      seq,
      payload,
    }),
    abortHandoff: handoffId => send({ type: HANDOFF_ABORT, handoff_id: handoffId }),
    hasUnsavedChanges: () => hasUnsavedChanges,
    close: ({ timeoutMs: closeTimeoutMs = 2000, force = false, confirmLeave: closeConfirmLeave } = {}) => {
      if (closed) return Promise.resolve();
      if (!mounted || force) {
        if (activeClose) {
          const pending = activeClose;
          activeClose = null;
          pending.forceTeardown();
        } else {
          teardown();
        }
        return Promise.resolve();
      }
      if (activeClose) return activeClose.promise;
      const decider = typeof closeConfirmLeave === 'function'
        ? closeConfirmLeave
        : (typeof confirmLeave === 'function' ? confirmLeave : null);
      const closeId = nextCloseId++;
      const entry = { closeId, promise: null, forceTeardown: () => teardown() };
      let startClose = null;
      const promise = new Promise((resolve, reject) => {
        let settled = false;
        let aborting = false;
        let timer = null;
        let notifiedGuest = false;
        const cleanup = () => {
          if (timer !== null) {
            clearTimeout(timer);
            timer = null;
          }
          closeDoneListeners.delete(onDone);
          if (activeClose === entry) activeClose = null;
        };
        const complete = () => {
          if (settled) return;
          settled = true;
          cleanup();
          teardown();
          resolve();
        };
        const abort = async (code, message) => {
          if (settled || aborting) return;
          aborting = true;
          if (timer !== null) {
            clearTimeout(timer);
            timer = null;
          }
          closeDoneListeners.delete(onDone);
          let finalCode = code;
          let finalMessage = message;
          if (notifiedGuest) {
            let seenReattachGen = hostReattachGeneration;
            let acked = false;
            const waitReattachAndCancel = async (budgetMs = 3000) => {
              let remaining = budgetMs;
              while (!acked && !settled && (hostReattachPromise || hostReattachGeneration !== seenReattachGen)) {
                if (hostReattachPromise) {
                  if (remaining <= 0) break;
                  const waitStart = Date.now();
                  await Promise.race([hostReattachPromise, new Promise(r => setTimeout(r, remaining))]);
                  remaining = Math.max(0, remaining - (Date.now() - waitStart));
                  if (settled) return;
                }
                if (hostReattachGeneration !== seenReattachGen) {
                  seenReattachGen = hostReattachGeneration;
                  acked = await sendCancelAndWaitAck(closeId, 400);
                  if (settled) return;
                } else {
                  break;
                }
              }
            };
            await waitReattachAndCancel(3000);
            if (settled) return;
            if (!acked) {
              acked = await sendCancelAndWaitAck(closeId, 400);
              if (settled) return;
              await waitReattachAndCancel(3000);
              if (settled) return;
            }
            if (!acked) {
              const reattached = await reattachPort(400);
              if (settled) return;
              if (reattached) {
                acked = await sendCancelAndWaitAck(closeId, 400);
                if (settled) return;
              }
              await waitReattachAndCancel(3000);
              if (settled) return;
            }
            if (acked) {
              // Commit Stay: invalidate the frozen-decision snapshot immediately so newer edits
              // made after Stay can never be replaced by an obsolete prompt snapshot on reload,
              // then instruct the guest to resume editing.
              pendingRecoveryDraft = null;
              try {
                channel.port1.postMessage({ type: BEFORE_CLOSE_RESUME, id: closeId });
              } catch {}
            } else {
              // Terminal disconnect: guest never received before-close-resume and stayed frozen.
              // Keep the frozen-decision snapshot with awaitingReconnect=true (and never reset
              // hasUnsavedChanges) so if a slow host reload finishes committing later,
              // deliverRecovery hands the unsaved text to the reloaded host instead of dropping it.
              if (pendingRecoveryDraft && pendingRecoveryDraft.closeId === closeId) {
                pendingRecoveryDraft = { ...pendingRecoveryDraft, awaitingReconnect: true };
              }
              try {
                host.contentWindow?.postMessage({ type: 'chariox.app-host.disconnect-guest', id: closeId }, url.origin);
              } catch {}
              finalCode = 'VIEW_DISCONNECTED';
              finalMessage = 'Connection to the view was lost; copy your unsaved text before closing';
            }
          } else {
            pendingRecoveryDraft = null;
          }
          if (settled) return;
          settled = true;
          cleanup();
          // Keep the view visible, its dirty state intact, and its call port open so the person can stay, save, or copy.
          reject(Object.assign(new Error(finalMessage), { code: finalCode }));
        };
        const requestLeaveDecision = async ({ reason, dirty, timedOut, defaultCode }) => {
          if (settled) return;
          if (!decider) {
            void abort(defaultCode, reason);
            return;
          }
          let leave = false;
          try {
            leave = Boolean(await decider({ reason, dirty, timedOut }));
          } catch {
            leave = false;
          }
          if (settled) return;
          if (leave) {
            // Confirmed Leave tears down immediately (force close) with zero writes and without repeating any stalled callback.
            complete();
          } else {
            void abort(defaultCode, reason);
          }
        };
        entry.forceTeardown = complete;
        const onDone = done => {
          if (!done || (done.id !== undefined && done.id !== closeId)) return;
          if (timer !== null) {
            clearTimeout(timer);
            timer = null;
          }
          closeDoneListeners.delete(onDone);
          if (done.ok && !hasUnsavedChanges && !done.dirty) {
            complete();
          } else {
            const reason = done.reason || 'You have unsaved changes';
            void requestLeaveDecision({
              reason,
              dirty: hasUnsavedChanges || Boolean(done.dirty),
              timedOut: false,
              defaultCode: 'CLOSE_ABORTED',
            });
          }
        };

        startClose = () => {
          // Always send BEFORE_CLOSE first—even for a known dirty view—so the guest pauses
          // any queued autosave BEFORE confirmLeave opens. Keep the guest paused across the
          // decision; abort() sends BEFORE_CLOSE_CANCEL on Stay (detecting & recovering lost ports),
          // and complete() tears down on Leave.
          timer = setTimeout(() => {
            timer = null;
            closeDoneListeners.delete(onDone);
            void requestLeaveDecision({
              reason: hasUnsavedChanges ? 'You have unsaved changes' : 'Closing did not finish in time',
              dirty: hasUnsavedChanges,
              timedOut: true,
              defaultCode: hasUnsavedChanges ? 'CLOSE_ABORTED' : 'CLOSE_TIMEOUT',
            });
          }, Math.max(0, Number(closeTimeoutMs) || 0));
          closeDoneListeners.add(onDone);
          notifiedGuest = true;
          try {
            channel.port1.postMessage({ type: BEFORE_CLOSE, id: closeId });
          } catch {
            notifiedGuest = false;
            void abort('CLOSE_ABORTED', 'The view could not be reached before closing');
          }
        };
      });
      entry.promise = promise;
      activeClose = entry;
      startClose();
      return promise;
    },
  };
}
