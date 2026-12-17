import {
  BEFORE_CLOSE,
  BEFORE_CLOSE_CANCEL,
  BEFORE_CLOSE_DONE,
  BEFORE_UPDATE,
  DEFAULT_PREPARE_DEADLINE_MS,
  FOOTER_ACTION,
  HANDOFF_ABORT,
  HANDOFF_INPUT,
  HANDOFF_RESTORE,
  NAVIGATE,
  UNSAVED_STATE,
  normalizeExternalFilesPayload,
  readBeforeCloseDone,
  readUnsavedState,
  sendHostEvent,
  serveCalls,
} from './call-bridge.mjs';

// Shared by Web and Desktop hosts. The verified frontend bytes attach to the static host;
// `call(method, input, options?)` is the client's own authority over the App's backend, served to the page over a private port.
// `allowedOrigins` comes from the kernel's trusted tier and needs the trusted host; an untrusted App passes none.
export function mountAppView(container, { hostUrl, bundle, trust, allowedOrigins, call, timeoutMs = 10000, confirmLeave = null }) {
  if (typeof call !== 'function') throw new Error('An App view needs the call that serves its backend');
  // The container may sit in a window the page popped out; its messages arrive there, not here.
  const view = container.ownerDocument.defaultView;
  const url = new URL(hostUrl, view.location.href);
  if (url.origin !== view.location.origin || url.search || url.hash) throw new Error('App host must be a same-origin static document');
  const host = container.ownerDocument.createElement('iframe'); host.title = 'App host'; host.src = url.href;
  host.style.cssText = 'display:block;width:100%;height:100%;border:0';
  const channel = new MessageChannel();
  let finish, stopServing = () => {};
  let mounted = false, closed = false, activeClose = null, nextCloseId = 0;
  let hasUnsavedChanges = false;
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
  };

  const rejectPending = reason => {
    for (const item of pendingEvents.splice(0)) item.reject(reason);
  };
  const enqueueSend = event => {
    const run = async () => {
      if (closed) throw Object.assign(new Error('App view closed'), { code: 'VIEW_CLOSED' });
      if (event?.type === HANDOFF_ABORT && typeof event.handoff_id === 'string') {
        stopServing.abortHandoff?.(event.handoff_id);
      }
      await sendHostEvent(channel.port1, event);
    };
    const next = sendChain.then(run, run);
    sendChain = next.catch(() => { /* keep send chain alive for subsequent callers */ });
    return next;
  };
  const send = event => {
    if (closed) return Promise.reject(Object.assign(new Error('App view closed'), { code: 'VIEW_CLOSED' }));
    if (event?.type === BEFORE_CLOSE || event?.type === BEFORE_CLOSE_CANCEL) {
      return Promise.reject(Object.assign(new Error('Close lifecycle events are managed by close()'), { code: 'INVALID_HOST_EVENT' }));
    }
    if (!mounted) {
      return new Promise((resolve, reject) => {
        pendingEvents.push({ event, resolve, reject });
      });
    }
    return enqueueSend(event);
  };

  const ready = new Promise((resolve, reject) => {
    let settled = false;
    const timer = setTimeout(() => finish(new Error('App host did not mount')), timeoutMs);
    finish = error => {
      if (settled) return; settled = true;
      clearTimeout(timer); view.removeEventListener('message', attached);
      if (error) {
        closed = true;
        removeUnloadListeners();
        rejectPending(error);
        stopServing(); channel.port1.close(); channel.port2.close(); host.remove();
        reject(error);
      } else {
        mounted = true;
        for (const item of pendingEvents.splice(0)) enqueueSend(item.event).then(item.resolve, item.reject);
        resolve();
      }
    };
    const attached = event => {
      if (event.source !== host.contentWindow || event.origin !== url.origin || event.data?.type !== 'chariox.app-host.ready') return;
      view.removeEventListener('message', attached);
      host.contentWindow.postMessage({ type: 'chariox.app-host.attach', bundle, trust, ...(allowedOrigins ? { allowedOrigins } : {}) }, url.origin, [channel.port2]);
    };
    view.addEventListener('message', attached);
    stopServing = serveCalls(channel.port1, call);
    channel.port1.addEventListener('message', event => {
      if (event.data?.type === 'chariox.app-host.mounted') finish();
      else if (event.data?.type === 'chariox.app-host.failed') finish(new Error(event.data.reason));
      else if (event.data?.type === UNSAVED_STATE) {
        const state = readUnsavedState(event.data);
        if (state) hasUnsavedChanges = state.dirty;
      }
    });
    container.append(host);
  });

  const teardown = () => {
    closed = true;
    removeUnloadListeners();
    rejectPending(Object.assign(new Error('App view closed'), { code: 'VIEW_CLOSED' }));
    finish(new Error('App view closed'));
    stopServing();
    channel.port1.close();
    host.remove();
  };

  return {
    ready,
    send,
    sendFooterAction: ({ id, pressed }) => send(pressed !== undefined ? { type: FOOTER_ACTION, id, pressed } : { type: FOOTER_ACTION, id }),
    navigate: ({ route, params = {} }) => send({ type: NAVIGATE, route, params }),
    sendExternalFiles: payload => {
      try {
        return send(normalizeExternalFilesPayload(payload));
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
      const entry = { promise: null, forceTeardown: () => teardown() };
      let startClose = null;
      const promise = new Promise((resolve, reject) => {
        let settled = false;
        let timer = null;
        let notifiedGuest = false;
        const cleanup = () => {
          if (timer !== null) {
            clearTimeout(timer);
            timer = null;
          }
          channel.port1.removeEventListener('message', onDone);
          if (activeClose === entry) activeClose = null;
        };
        const complete = () => {
          if (settled) return;
          settled = true;
          cleanup();
          teardown();
          resolve();
        };
        const abort = (code, message) => {
          if (settled) return;
          settled = true;
          cleanup();
          if (notifiedGuest) {
            // Signal Stay/abort to the guest so it can resume paused autosave or polling.
            try { channel.port1.postMessage({ type: BEFORE_CLOSE_CANCEL, id: closeId }); } catch {}
          }
          // Keep the view visible, its dirty state intact, and its call port open so the person can stay, save, or copy.
          reject(Object.assign(new Error(message), { code }));
        };
        const requestLeaveDecision = async ({ reason, dirty, timedOut, defaultCode }) => {
          if (settled) return;
          if (!decider) {
            abort(defaultCode, reason);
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
            abort(defaultCode, reason);
          }
        };
        entry.forceTeardown = complete;
        const onDone = event => {
          if (event.data?.type !== BEFORE_CLOSE_DONE) return;
          const done = readBeforeCloseDone(event.data);
          if (!done || (done.id !== undefined && done.id !== closeId)) return;
          if (timer !== null) {
            clearTimeout(timer);
            timer = null;
          }
          channel.port1.removeEventListener('message', onDone);
          if (done.dirty === true) hasUnsavedChanges = true;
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
          // decision; abort() sends BEFORE_CLOSE_CANCEL on Stay, and complete() tears down on Leave.
          timer = setTimeout(() => {
            timer = null;
            channel.port1.removeEventListener('message', onDone);
            void requestLeaveDecision({
              reason: hasUnsavedChanges ? 'You have unsaved changes' : 'Closing did not finish in time',
              dirty: hasUnsavedChanges,
              timedOut: true,
              defaultCode: hasUnsavedChanges ? 'CLOSE_ABORTED' : 'CLOSE_TIMEOUT',
            });
          }, Math.max(0, Number(closeTimeoutMs) || 0));
          channel.port1.addEventListener('message', onDone);
          notifiedGuest = true;
          try {
            channel.port1.postMessage({ type: BEFORE_CLOSE, id: closeId });
          } catch {
            notifiedGuest = false;
            abort('CLOSE_ABORTED', 'The view could not be reached before closing');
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
