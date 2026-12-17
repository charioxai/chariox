// An agent's camera_open_view reaches the open Camera window as `view_request` on the camera state it already polls.
// `age_ms` is measured by the runtime on its own clock, so a window and a runtime on different machines agree.
const RECENT_MS = 5000;

/** Returns `follow(request)`: calls `show('album' | 'viewfinder')` for each new request. The first answer a window sees
 *  replays a request only when it is recent (the agent opened Camera and asked at once); an old one is not replayed. */
export function createViewRequestFollower(show) {
  let seen = null;
  return (request) => {
    if (!request || !Number.isSafeInteger(request.seq)) return;
    const first = seen === null;
    if (!first && request.seq <= seen) return;
    seen = request.seq;
    if (first && !(request.age_ms < RECENT_MS)) return;
    if (request.view === 'album' || request.view === 'viewfinder') show(request.view);
  };
}
