// An agent's camera_open_view reaches the open Camera window as `view_request` on the camera state or preview frame.
// `age_ms` is measured by the runtime on its own clock, so a window and a runtime on different machines agree.
// `run_id` identifies one App worker lifetime so a worker restart resets sequence tracking cleanly.
const RECENT_MS = 5000;

/** Returns `follow(request)`: calls `show('album' | 'viewfinder')` for each new request. The first answer a window sees
 *  replays a request only when it is recent (the agent opened Camera and asked at once); an old one is not replayed. */
export function createViewRequestFollower(show) {
  let seen = null;
  let seenRunId = null;
  let hasSeenAny = false;
  return (request) => {
    if (!request || !Number.isSafeInteger(request.seq)) return;
    const runId = typeof request.run_id === 'string' && request.run_id.length > 0 ? request.run_id : null;
    if (runId !== null && seenRunId !== null && runId !== seenRunId) {
      seen = null;
    }
    const first = !hasSeenAny;
    if (seen !== null && request.seq <= seen) return;
    seen = request.seq;
    if (runId !== null) seenRunId = runId;
    hasSeenAny = true;
    if (first && !(request.age_ms < RECENT_MS)) return;
    if (request.view === 'album' || request.view === 'viewfinder') show(request.view);
  };
}
