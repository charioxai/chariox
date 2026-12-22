import assert from 'node:assert/strict';
import fs from 'node:fs';
import { register } from 'node:module';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const cameraDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

register('data:text/javascript,' + encodeURIComponent(`
export async function resolve(specifier, context, next) {
  if (specifier === 'chariox:app/device-camera@1.2.0') {
    return {
      url: 'data:text/javascript,export default { call: (p) => globalThis.__liveCamera(p), previewFrame: () => globalThis.__livePreviewFrame(), waitChange: async () => ({ changed: false }) }',
      shortCircuit: true,
    };
  }
  return next(specifier, context);
}`), import.meta.url);

globalThis.__liveCamera = async () => ({ state: { revision: 1 } });
globalThis.__livePreviewFrame = async () => ({ kind: 'preview_frame', frame: { camera_id: 'back', mime_type: 'image/jpeg', data_base64: 'AAA=', width: 360, height: 640, timestamp_ms: 1, revision: 1 } });
const runtime = (await import(pathToFileURL(path.join(cameraDir, 'runtime/index.mjs')).href + '?live-preview')).default;

test('preview loop paints continuous frames well above 15 fps without a 1000ms interval cap', async () => {
  const { createPreviewLoop } = await import(pathToFileURL(path.join(cameraDir, 'ui/preview-loop.mjs')).href);
  const painted = [];
  let frameNum = 0;

  const loop = createPreviewLoop({
    fetchFrame: async () => {
      await new Promise((r) => setTimeout(r, 8));
      frameNum += 1;
      return {
        frame: {
          camera_id: 'back',
          mime_type: 'image/jpeg',
          data_base64: Buffer.from(`frame-${frameNum}`).toString('base64'),
          width: 360,
          height: 640,
          timestamp_ms: 1000 + frameNum * 16,
          revision: 1,
        },
      };
    },
    fetchStatus: async () => ({ state: { revision: 1 } }),
    onFrame: async (frame) => {
      painted.push(frame.timestamp_ms);
      if (painted.length >= 20) loop.stop();
    },
    onState: () => {},
    onViewRequest: () => {},
    onError: (err) => { throw err; },
    isPaused: () => false,
    isGalleryView: () => false,
    scheduleNext: (fn) => setTimeout(fn, 1),
    cancelNext: (id) => clearTimeout(id),
    scheduleDelay: (fn, ms) => setTimeout(fn, ms),
    cancelDelay: (id) => clearTimeout(id),
  });

  const started = Date.now();
  loop.start();
  await new Promise((r) => setTimeout(r, 600));
  loop.stop();
  const elapsedMs = Date.now() - started;

  assert.ok(painted.length >= 20, `expected >= 20 painted frames in ${elapsedMs}ms, got ${painted.length}`);
  const appSource = fs.readFileSync(path.join(cameraDir, 'ui/app.mjs'), 'utf8');
  assert.doesNotMatch(appSource, /setInterval\s*\([^)]*fetchPreviewFrame/s, 'app.mjs must not throttle preview with setInterval');
});

test('stateless preview frames skip duplicate paints, follow view_request immediately, and only fetch status on revision change', async () => {
  const { createPreviewLoop } = await import(pathToFileURL(path.join(cameraDir, 'ui/preview-loop.mjs')).href);

  const responses = [
    { frame: { camera_id: 'back', mime_type: 'image/jpeg', data_base64: 'AAA=', width: 360, height: 640, timestamp_ms: 10, revision: 3 }, view_request: { run_id: 'r1', seq: 1, view: 'album', age_ms: 5 } },
    // Duplicate frame (same timestamp/camera/payload): must not re-paint.
    { frame: { camera_id: 'back', mime_type: 'image/jpeg', data_base64: 'AAA=', width: 360, height: 640, timestamp_ms: 10, revision: 3 } },
    // New frame, same revision: paints, still 0 extra status calls.
    { frame: { camera_id: 'back', mime_type: 'image/jpeg', data_base64: 'BBB=', width: 360, height: 640, timestamp_ms: 40, revision: 3 } },
    // New frame, higher revision: paints AND triggers one status sync.
    { frame: { camera_id: 'back', mime_type: 'image/jpeg', data_base64: 'CCC=', width: 360, height: 640, timestamp_ms: 70, revision: 4 } },
  ];

  let idx = 0;
  let statusCalls = 0;
  const painted = [];
  const seenRequests = [];
  const states = [];

  const loop = createPreviewLoop({
    initialRevision: 3,
    fetchFrame: async () => {
      const next = responses[idx++];
      if (!next) {
        loop.stop();
        return null;
      }
      return next;
    },
    fetchStatus: async () => {
      statusCalls += 1;
      return { state: { revision: 4 } };
    },
    onFrame: async (frame) => { painted.push(frame.data_base64); },
    onState: (st) => { states.push(st.revision); },
    onViewRequest: (req) => { seenRequests.push(req); },
    onError: (err) => { throw err; },
    isPaused: () => false,
    isGalleryView: () => false,
    scheduleNext: (fn) => setTimeout(fn, 1),
    cancelNext: (id) => clearTimeout(id),
    scheduleDelay: (fn, ms) => setTimeout(fn, ms),
    cancelDelay: (id) => clearTimeout(id),
  });

  loop.start();
  await new Promise((r) => setTimeout(r, 120));
  loop.stop();

  assert.deepEqual(painted, ['AAA=', 'BBB=', 'CCC=']);
  assert.equal(statusCalls, 1, 'status synced only once when frame revision bumped 3 -> 4');
  assert.deepEqual(states, [4]);
  assert.equal(seenRequests.length, 1);
  assert.equal(seenRequests[0].view, 'album');
});

test('preview loop pauses cleanly on hidden/capturing/gallery view and recovers after error backoff', async () => {
  const { createPreviewLoop } = await import(pathToFileURL(path.join(cameraDir, 'ui/preview-loop.mjs')).href);

  let paused = false;
  let gallery = true;
  let frameCalls = 0;
  let statusCalls = 0;
  let failOnce = true;
  const errors = [];

  const loop = createPreviewLoop({
    statusIntervalMs: 15,
    errorBackoffMs: 15,
    maxErrorBackoffMs: 60,
    fetchFrame: async () => {
      frameCalls += 1;
      if (failOnce) {
        failOnce = false;
        throw new Error('transient');
      }
      return { frame: { camera_id: 'back', mime_type: 'image/jpeg', data_base64: `F${frameCalls}`, width: 360, height: 640, timestamp_ms: frameCalls, revision: 1 } };
    },
    fetchStatus: async () => {
      statusCalls += 1;
      return { state: { revision: 1 } };
    },
    onFrame: async () => {},
    onState: () => {},
    onViewRequest: () => {},
    onError: (err) => { errors.push(err.message); },
    isPaused: () => paused,
    isGalleryView: () => gallery,
    scheduleNext: (fn) => setTimeout(fn, 1),
    cancelNext: (id) => clearTimeout(id),
    scheduleDelay: (fn, ms) => setTimeout(fn, ms),
    cancelDelay: (id) => clearTimeout(id),
  });

  loop.start();
  await new Promise((r) => setTimeout(r, 55));
  assert.equal(frameCalls, 0, 'gallery view never fetches preview frames');
  assert.ok(statusCalls >= 2, 'gallery view polls camera status');

  // Switch to viewfinder: first call errors once, then recovers after backoff.
  gallery = false;
  loop.kick();
  await new Promise((r) => setTimeout(r, 80));
  assert.deepEqual(errors, ['transient']);
  assert.ok(frameCalls >= 2, 'recovered after transient error');

  // Pause: no further frames while paused.
  paused = true;
  await new Promise((r) => setTimeout(r, 20));
  const frozenCount = frameCalls;
  await new Promise((r) => setTimeout(r, 40));
  assert.equal(frameCalls, frozenCount, 'no preview fetches while paused');

  // Resume via kick.
  paused = false;
  loop.kick();
  await new Promise((r) => setTimeout(r, 30));
  assert.ok(frameCalls > frozenCount, 'resumed immediately after kick');
  loop.stop();
});

test('gallery and zoom signatures avoid per-frame DOM rebuilds unless contents change', async () => {
  const { gallerySignature, zoomBarSignature } = await import(pathToFileURL(path.join(cameraDir, 'ui/preview-loop.mjs')).href);

  const itemsA = [
    { kind: 'photo', path: '/a.jpg', size_bytes: 100, created_at_ms: 1000 },
    { kind: 'video', path: '/b.mp4', size_bytes: 500, created_at_ms: 2000, duration_ms: 3000 },
  ];
  const itemsACopy = itemsA.map((x) => ({ ...x }));
  const itemsB = [...itemsA, { kind: 'photo', path: '/c.jpg', size_bytes: 120, created_at_ms: 3000 }];

  assert.equal(gallerySignature(itemsA), gallerySignature(itemsACopy));
  assert.notEqual(gallerySignature(itemsA), gallerySignature(itemsB));
  assert.equal(gallerySignature([]), '');

  const cam = { id: 'imx376', min_zoom_tenths: 10, max_zoom_tenths: 40 };
  assert.equal(zoomBarSignature(cam, 10), zoomBarSignature({ ...cam }, 10));
  assert.notEqual(zoomBarSignature(cam, 10), zoomBarSignature(cam, 20));
  assert.notEqual(zoomBarSignature(cam, 10), zoomBarSignature({ ...cam, id: 'imx371' }, 10));
});

test('runtime uses fast previewFrame() when exported and attaches view_request on stateless responses', async () => {
  let fastCalls = 0;
  let legacyCalls = 0;
  globalThis.__liveCamera = async () => {
    legacyCalls += 1;
    return { state: { revision: 9 } };
  };
  globalThis.__livePreviewFrame = async () => {
    fastCalls += 1;
    return {
      kind: 'preview_frame',
      frame: { camera_id: 'back', mime_type: 'image/jpeg', data_base64: 'AAA=', width: 360, height: 640, timestamp_ms: 42, revision: 9 },
    };
  };

  await runtime.tools.camera_open_view({ view: 'album' });
  const preview = await runtime.tools.camera_preview_frame();
  assert.equal(fastCalls, 1, 'uses deviceCamera.previewFrame() fast path');
  assert.equal(legacyCalls, 0, 'does not fall back to stateful call() when previewFrame() exists');
  assert.equal(preview.kind, 'preview_frame');
  assert.equal(preview.state, undefined);
  assert.equal(preview.view_request?.view, 'album');
  assert.ok(typeof preview.view_request?.run_id === 'string' && preview.view_request.run_id.length > 0);
});

test('view-request follower handles worker restart (new run_id) while ignoring out-of-order seq in the same run', async () => {
  const { createViewRequestFollower } = await import(pathToFileURL(path.join(cameraDir, 'ui/view-request.mjs')).href);
  const shown = [];
  const follow = createViewRequestFollower((view) => shown.push(view));

  follow({ run_id: 'worker-1', seq: 5, view: 'album', age_ms: 10 });
  follow({ run_id: 'worker-1', seq: 3, view: 'viewfinder', age_ms: 10 }); // stale in same run -> ignored
  follow({ run_id: 'worker-2', seq: 1, view: 'viewfinder', age_ms: 10 }); // new worker run -> accepted!
  follow({ run_id: 'worker-2', seq: 1, view: 'viewfinder', age_ms: 20 }); // duplicate in new run -> ignored
  assert.deepEqual(shown, ['album', 'viewfinder']);
});

test('app.mjs wires memoized gallery/zoom rendering, visibility resume, and single-decode paint', () => {
  const app = fs.readFileSync(path.join(cameraDir, 'ui/app.mjs'), 'utf8');
  assert.match(app, /import \{ createPreviewLoop, gallerySignature, zoomBarSignature \} from '\.\/preview-loop\.mjs';/);
  assert.match(app, /if \(sig === state\.gallerySignature\) return;/);
  assert.match(app, /if \(nextZoomSig !== state\.zoomBarSignature\)/);
  assert.match(app, /document\.addEventListener\('visibilitychange'/);
  assert.match(app, /await img\.decode\(\)/);
  assert.match(app, /restartViewfinder:\s*\(\) => call\('camera_viewfinder_start'/);
  assert.doesNotMatch(app, /fetchPreviewFrame\(/, 'no stale calls to deleted fetchPreviewFrame()');
});

test('preview loop transparently restarts viewfinder on camera_viewfinder_closed after gallery/hidden idle', async () => {
  const { createPreviewLoop } = await import(pathToFileURL(path.join(cameraDir, 'ui/preview-loop.mjs')).href);
  let closed = true;
  let restarts = 0;
  let painted = 0;
  let errors = 0;
  const loop = createPreviewLoop({
    fetchFrame: async () => {
      if (closed) {
        const err = new Error('Camera viewfinder closed.');
        err.code = 'camera_viewfinder_closed';
        throw err;
      }
      return {
        kind: 'preview_frame',
        frame: { camera_id: 'back', mime_type: 'image/jpeg', data_base64: 'AAA=', width: 360, height: 640, timestamp_ms: 100, revision: 1 },
      };
    },
    fetchStatus: async () => ({ state: { revision: 1 } }),
    restartViewfinder: async () => {
      restarts += 1;
      closed = false;
      return { state: { revision: 2, viewfinder_open: true } };
    },
    onFrame: async () => {
      painted += 1;
      loop.stop();
    },
    onState: () => {},
    onViewRequest: () => {},
    onError: () => {
      errors += 1;
    },
    scheduleNext: (fn) => setTimeout(fn, 0),
    cancelNext: (id) => clearTimeout(id),
    scheduleDelay: (fn, ms) => setTimeout(fn, ms),
    cancelDelay: (id) => clearTimeout(id),
  });

  loop.start();
  for (let i = 0; i < 40 && painted === 0; i += 1) {
    await new Promise((r) => setTimeout(r, 10));
  }
  loop.stop();
  assert.equal(restarts, 1, 'restarted closed viewfinder automatically');
  assert.equal(painted, 1, 'painted fresh live frame after restart');
  assert.equal(errors, 0, 'no error banner surfaced on transparent idle restart');
});

test('row 1433: Camera app.mjs stops previewLoop and calls camera_viewfinder_stop when document becomes hidden', () => {
  const app = fs.readFileSync(path.join(cameraDir, 'ui/app.mjs'), 'utf8');
  const idx = app.indexOf("document.addEventListener('visibilitychange'");
  assert.ok(idx >= 0, 'visibilitychange listener present');
  const block = app.slice(idx, idx + 700);
  assert.match(block, /if\s*\(\s*document\.hidden\s*\)/, 'visibilitychange handles document.hidden === true');
  assert.match(block, /previewLoop\.stop\(\)/, 'hiding Camera stops previewLoop immediately');
  assert.match(block, /call\('camera_viewfinder_stop'/, 'hiding Camera releases hardware viewfinder immediately');
  assert.match(block, /previewLoop\.start\(\)/, 'returning to Camera restarts previewLoop cleanly');
});

test('row 1433: Camera runtime idle sensor-release watchdog defaults to 60s and stops viewfinder with no frame consumer', async () => {
  const { createViewfinderIdleWatchdog, VIEWFINDER_IDLE_TIMEOUT_MS } = await import(
    pathToFileURL(path.join(cameraDir, 'runtime/index.mjs')).href + '?row1433-watchdog'
  );
  assert.equal(VIEWFINDER_IDLE_TIMEOUT_MS, 60_000, 'default idle sensor release timeout is 60s');
  let stops = 0;
  const watchdog = createViewfinderIdleWatchdog(() => { stops += 1; }, { timeoutMs: 40 });
  watchdog.start();
  assert.equal(watchdog.isActive(), true);
  // Active frame consumer refreshes the deadline.
  await new Promise((r) => setTimeout(r, 25));
  watchdog.touch();
  await new Promise((r) => setTimeout(r, 25));
  assert.equal(stops, 0, 'active frame consumer keeps viewfinder open');
  // Stopping frame reads triggers idle sensor release cleanly.
  await new Promise((r) => setTimeout(r, 60));
  assert.equal(stops, 1, 'viewfinder idle watchdog releases sensor once no consumer polls');
  assert.equal(watchdog.isActive(), false);
  // Explicit cancel prevents firing.
  watchdog.start();
  watchdog.cancel();
  await new Promise((r) => setTimeout(r, 60));
  assert.equal(stops, 1, 'cancelled watchdog does not fire');
});
