/**
 * Parallel Camera boot coordinator.
 * Fires `camera_viewfinder_start` and `camera_status` concurrently on mount so
 * controls and pending view requests render immediately while the sensor warms,
 * without ever letting a slower `camera_status` regress viewfinder-open state.
 */

function callSafely(fn) {
  try {
    return Promise.resolve(fn());
  } catch (err) {
    return Promise.reject(err);
  }
}

export function startCameraBoot({
  startViewfinder,
  fetchStatus,
  onState,
  onViewRequest = null,
  onReady,
  onError,
}) {
  let viewfinderSettled = false;
  let viewfinderRevision = -1;

  const viewfinderCall = callSafely(startViewfinder);
  const statusCall = callSafely(fetchStatus);

  const statusPromise = statusCall
    .then((res) => {
      if (!res?.state) return;
      const rev = Number(res.state.revision || 0);
      if (!viewfinderSettled || (viewfinderRevision >= 0 && rev > viewfinderRevision)) {
        onState(res.state);
      } else if (res.state.view_request && typeof onViewRequest === 'function') {
        onViewRequest(res.state.view_request);
      }
    })
    .catch(() => {
      // Non-fatal: camera_viewfinder_start provides the authoritative state and error surface.
    });

  const viewfinderPromise = viewfinderCall
    .then((res) => {
      viewfinderSettled = true;
      if (res?.state) {
        viewfinderRevision = Number(res.state.revision || 0);
        onState(res.state);
      }
      onReady();
    })
    .catch((err) => {
      viewfinderSettled = true;
      onError(err);
    });

  return Promise.allSettled([viewfinderPromise, statusPromise]);
}
