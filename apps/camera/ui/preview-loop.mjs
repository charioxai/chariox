/**
 * Self-paced Camera live viewfinder loop and DOM render-signature helpers.
 * Keeps preview painting continuously synced to the display (no 1 s interval cap),
 * skips redundant gallery/zoom DOM rebuilds, and supports stateless fast frames.
 */

export function gallerySignature(items) {
  if (!Array.isArray(items) || items.length === 0) return '';
  return items
    .map((item) => `${item.kind || ''}:${item.path || ''}:${item.size_bytes || 0}:${item.created_at_ms || 0}:${item.duration_ms || 0}`)
    .join('|');
}

export function zoomBarSignature(cam, currentZ) {
  return `${cam?.id || ''}|${cam?.min_zoom_tenths ?? 10}|${cam?.max_zoom_tenths ?? 10}|${Number(currentZ || 10)}`;
}

function isSameFrame(prev, next) {
  if (!prev || !next) return false;
  return (
    prev.camera_id === next.camera_id &&
    prev.timestamp_ms === next.timestamp_ms &&
    prev.width === next.width &&
    prev.height === next.height &&
    prev.data_base64 === next.data_base64
  );
}

export function createPreviewLoop({
  fetchFrame,
  fetchStatus,
  restartViewfinder = null,
  onFrame,
  onState,
  onViewRequest,
  onError,
  isPaused = () => false,
  isGalleryView = () => false,
  initialRevision = 0,
  statusIntervalMs = 1000,
  sameFrameDelayMs = 16,
  errorBackoffMs = 250,
  maxErrorBackoffMs = 2000,
  scheduleNext = (fn) => window.requestAnimationFrame(fn),
  cancelNext = (id) => window.cancelAnimationFrame(id),
  scheduleDelay = (fn, ms) => window.setTimeout(fn, ms),
  cancelDelay = (id) => window.clearTimeout(id),
}) {
  let running = false;
  let inFlight = false;
  let kickPending = false;
  let nextHandle = null;
  let delayHandle = null;
  let generation = 0;
  let consecutiveErrors = 0;
  let lastPaintedFrame = null;
  let lastKnownRevision = Number(initialRevision || 0);

  function clearScheduled() {
    if (nextHandle != null) {
      cancelNext(nextHandle);
      nextHandle = null;
    }
    if (delayHandle != null) {
      cancelDelay(delayHandle);
      delayHandle = null;
    }
  }

  function scheduleImmediate(gen) {
    if (!running || gen !== generation) return;
    clearScheduled();
    nextHandle = scheduleNext(() => {
      nextHandle = null;
      void step(gen);
    });
  }

  function scheduleAfter(gen, ms) {
    if (!running || gen !== generation) return;
    clearScheduled();
    delayHandle = scheduleDelay(() => {
      delayHandle = null;
      void step(gen);
    }, ms);
  }

  function noteStateRevision(rev) {
    const n = Number(rev);
    if (Number.isFinite(n) && n > lastKnownRevision) {
      lastKnownRevision = n;
    }
  }

  async function syncStatusIfRevisionBumped(gen, frameRevision) {
    const rev = Number(frameRevision);
    if (!Number.isFinite(rev) || rev <= lastKnownRevision) return;
    try {
      const statusRes = await fetchStatus();
      if (!running || gen !== generation || !statusRes) return;
      const req = statusRes.view_request ?? statusRes.state?.view_request;
      if (req) onViewRequest(req);
      if (statusRes.state) {
        noteStateRevision(statusRes.state.revision);
        onState(statusRes.state);
      } else {
        noteStateRevision(rev);
      }
    } catch {
      // Transient status sync failure will retry on the next frame with the bumped revision.
    }
  }

  async function step(gen) {
    if (!running || gen !== generation || inFlight) return;
    if (isPaused()) return;

    inFlight = true;
    kickPending = false;
    let delayMs = null;

    try {
      if (isGalleryView()) {
        const res = await fetchStatus();
        if (running && gen === generation && res) {
          const req = res.view_request ?? res.state?.view_request;
          if (req) onViewRequest(req);
          if (res.state) {
            noteStateRevision(res.state.revision);
            onState(res.state);
          }
        }
        consecutiveErrors = 0;
        delayMs = statusIntervalMs;
      } else {
        const res = await fetchFrame();
        if (running && gen === generation && res) {
          const req = res.view_request ?? res.state?.view_request;
          if (req) onViewRequest(req);

          if (res.state) {
            noteStateRevision(res.state.revision);
            onState(res.state);
          }

          let paintedNew = false;
          if (res.frame?.data_base64) {
            if (!isSameFrame(lastPaintedFrame, res.frame)) {
              await onFrame(res.frame);
              if (running && gen === generation) {
                lastPaintedFrame = res.frame;
                paintedNew = true;
              }
            }
          }

          if (!res.state && res.frame?.revision != null && running && gen === generation) {
            await syncStatusIfRevisionBumped(gen, res.frame.revision);
          }

          consecutiveErrors = 0;
          delayMs = paintedNew ? 0 : sameFrameDelayMs;
        }
      }
    } catch (err) {
      if (running && gen === generation) {
        const noWindow =
          err?.code === 'CAMERA_VIEWFINDER_NO_WINDOW' ||
          err?.code === 'VIEW_CLOSED' ||
          err?.code === 'APP_VIEW_CLOSED';
        if (noWindow) {
          running = false;
          clearScheduled();
          return;
        }
        const closed =
          err?.code === 'camera_viewfinder_closed' ||
          /camera_viewfinder_closed|viewfinder closed/i.test(String(err?.message ?? ''));
        if (closed && !isGalleryView() && !isPaused() && typeof restartViewfinder === 'function') {
          try {
            const restarted = await restartViewfinder();
            if (running && gen === generation) {
              if (restarted?.state) {
                noteStateRevision(restarted.state.revision);
                onState(restarted.state);
              }
              lastPaintedFrame = null;
              consecutiveErrors = 0;
              delayMs = 0;
            }
          } catch (restartErr) {
            if (running && gen === generation) {
              if (
                restartErr?.code === 'CAMERA_VIEWFINDER_NO_WINDOW' ||
                restartErr?.code === 'VIEW_CLOSED' ||
                restartErr?.code === 'APP_VIEW_CLOSED'
              ) {
                running = false;
                clearScheduled();
                return;
              }
              consecutiveErrors += 1;
              onError(restartErr);
              delayMs = Math.min(maxErrorBackoffMs, errorBackoffMs * (2 ** (consecutiveErrors - 1)));
            }
          }
        } else {
          consecutiveErrors += 1;
          onError(err);
          delayMs = Math.min(maxErrorBackoffMs, errorBackoffMs * (2 ** (consecutiveErrors - 1)));
        }
      }
    } finally {
      inFlight = false;
    }

    if (!running || gen !== generation || isPaused()) return;
    if (kickPending) {
      kickPending = false;
      scheduleImmediate(gen);
    } else if (delayMs === 0) {
      scheduleImmediate(gen);
    } else if (delayMs != null) {
      scheduleAfter(gen, delayMs);
    }
  }

  return {
    start() {
      if (running) return;
      running = true;
      generation += 1;
      consecutiveErrors = 0;
      const gen = generation;
      queueMicrotask(() => {
        if (running && gen === generation) {
          void step(gen);
        }
      });
    },
    stop() {
      running = false;
      generation += 1;
      kickPending = false;
      clearScheduled();
    },
    kick() {
      if (!running || isPaused()) return;
      consecutiveErrors = 0;
      clearScheduled();
      if (inFlight) {
        kickPending = true;
      } else {
        scheduleImmediate(generation);
      }
    },
    noteStateRevision,
    resetPaintedFrame() {
      lastPaintedFrame = null;
    },
  };
}
