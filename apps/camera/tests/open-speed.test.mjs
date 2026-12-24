import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const cameraDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

function makeClassList(initial = []) {
  const set = new Set(initial);
  return {
    add: (...names) => names.forEach((n) => set.add(n)),
    remove: (...names) => names.forEach((n) => set.delete(n)),
    toggle: (name, force) => {
      if (force === undefined) {
        if (set.has(name)) { set.delete(name); return false; }
        set.add(name); return true;
      }
      if (force) set.add(name); else set.delete(name);
      return Boolean(force);
    },
    contains: (name) => set.has(name),
  };
}

function makeElement(tag = 'div', id = '') {
  const listeners = new Map();
  const attrs = new Map();
  const children = [];
  const el = {
    tagName: tag.toUpperCase(),
    id,
    className: '',
    classList: makeClassList(),
    dataset: {},
    textContent: '',
    disabled: false,
    src: '',
    alt: '',
    type: '',
    children,
    set innerHTML(val) {
      if (val === '') children.length = 0;
    },
    get innerHTML() { return ''; },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.get(k) ?? null; },
    appendChild(child) { children.push(child); return child; },
    append(...nodes) { children.push(...nodes); },
    replaceChildren(...nodes) { children.length = 0; children.push(...nodes); },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    dispatch(type) {
      for (const fn of listeners.get(type) ?? []) fn({ target: el });
    },
    querySelectorAll() { return []; },
    showModal() {},
    close() {},
    async decode() {},
  };
  return el;
}

function makeCameraHarness({ wideDesktop = false, callImpl, changesImpl } = {}) {
  const elements = new Map();
  const getEl = (id) => {
    if (!elements.has(id)) elements.set(id, makeElement('div', id));
    return elements.get(id);
  };
  const appEl = getEl('camera-app');
  appEl.dataset.view = 'capture';
  appEl.dataset.mode = 'photo';
  getEl('viewfinder-img').classList.add('hidden');
  getEl('viewfinder-empty').classList.remove('hidden');
  getEl('gallery-thumb-img').classList.add('hidden');
  getEl('banner').classList.add('hidden');
  getEl('lightbox').classList.add('hidden');

  const docListeners = new Map();
  const winListeners = new Map();
  const timers = new Set();
  let wide = wideDesktop;
  const onWideChange = [];

  const stubDocument = {
    hidden: false,
    getElementById: getEl,
    createElement: (tag) => makeElement(tag),
    addEventListener: (type, fn) => {
      if (!docListeners.has(type)) docListeners.set(type, []);
      docListeners.get(type).push(fn);
    },
  };
  const stubWindow = {
    chariox: {
      call: callImpl,
      changes: changesImpl,
    },
    matchMedia: (query) => ({
      matches: wide && query.includes('min-width: 820px'),
      addEventListener: (_type, fn) => onWideChange.push(fn),
      removeEventListener() {},
    }),
    requestAnimationFrame: (fn) => {
      const id = setTimeout(fn, 16);
      timers.add(id);
      return id;
    },
    cancelAnimationFrame: (id) => {
      clearTimeout(id);
      timers.delete(id);
    },
    setTimeout: (fn, ms) => {
      const id = setTimeout(fn, ms);
      timers.add(id);
      return id;
    },
    clearTimeout: (id) => {
      clearTimeout(id);
      timers.delete(id);
    },
    setInterval: (fn, ms) => setInterval(fn, ms),
    clearInterval: (id) => clearInterval(id),
    addEventListener: (type, fn) => {
      if (!winListeners.has(type)) winListeners.set(type, []);
      winListeners.get(type).push(fn);
    },
    dispatchPagehide: () => {
      for (const fn of winListeners.get('pagehide') ?? []) fn({});
    },
  };

  return {
    elements,
    getEl,
    resizeTo(isWide) {
      wide = isWide;
      for (const fn of onWideChange) fn({});
    },
    install() {
      const prevDoc = globalThis.document;
      const prevWin = globalThis.window;
      globalThis.document = stubDocument;
      globalThis.window = stubWindow;
      return () => {
        stubWindow.dispatchPagehide();
        for (const id of timers) clearTimeout(id);
        timers.clear();
        if (prevDoc === undefined) delete globalThis.document; else globalThis.document = prevDoc;
        if (prevWin === undefined) delete globalThis.window; else globalThis.window = prevWin;
      };
    },
  };
}

function makeGallery(count = 8) {
  return Array.from({ length: count }, (_, i) => ({
    kind: 'photo',
    name: `IMG_${i}.jpg`,
    path: `/Pictures/Camera/IMG_${i}.jpg`,
    mime_type: 'image/jpeg',
    size_bytes: 120_000,
    created_at_ms: 1_700_000_000_000 + i * 1000,
    width: 1280,
    height: 720,
  }));
}

function makeState({ revision = 1, viewfinder_open = false, in_use = false, mode = 'photo', gallery = makeGallery(8), view_request } = {}) {
  return {
    revision,
    viewfinder_open,
    active: { in_use, recording: false, actor: in_use ? 'person' : null },
    settings: { camera_id: 'back', flash: 'off', timer_seconds: 0, zoom_tenths: 10, mode, resolution: { width: 1280, height: 720 } },
    cameras: [
      { id: 'back', name: 'Back Camera', facing: 'back', has_flash: true, min_zoom_tenths: 10, max_zoom_tenths: 40, resolutions: [{ width: 1280, height: 720 }] },
      { id: 'front', name: 'Front Camera', facing: 'front', has_flash: false, min_zoom_tenths: 10, max_zoom_tenths: 20, resolutions: [{ width: 1280, height: 720 }] },
    ],
    policy: { allow_agents: 'allow' },
    save_dir: '/home/mobian/Pictures/Camera',
    gallery,
    ...(view_request ? { view_request } : {}),
  };
}

test('createPreviewLoop starts fetching the first preview frame immediately without waiting for requestAnimationFrame', async () => {
  const { createPreviewLoop } = await import(pathToFileURL(path.join(cameraDir, 'ui/preview-loop.mjs')).href);
  let rafScheduled = 0;
  let fetchCalls = 0;

  const loop = createPreviewLoop({
    fetchFrame: async () => {
      fetchCalls += 1;
      loop.stop();
      return { frame: { camera_id: 'back', mime_type: 'image/jpeg', data_base64: 'AAA=', width: 360, height: 640, timestamp_ms: 1, revision: 1 } };
    },
    fetchStatus: async () => ({ state: { revision: 1 } }),
    onFrame: async () => {},
    onState: () => {},
    onViewRequest: () => {},
    onError: (err) => { throw err; },
    scheduleNext: () => {
      rafScheduled += 1;
      return 1;
    },
    cancelNext: () => {},
    scheduleDelay: (fn, ms) => setTimeout(fn, ms),
    cancelDelay: (id) => clearTimeout(id),
  });

  loop.start();
  await new Promise((r) => setTimeout(r, 10));
  loop.stop();

  assert.equal(fetchCalls, 1, 'first frame fetch must run without blocking on requestAnimationFrame');
  assert.equal(rafScheduled, 0, 'start() must not wait for scheduleNext before the first frame');
});

test('app.mjs boots with parallel camera_viewfinder_start + camera_status, zero pre-first-frame thumbnail/change-feed contention, and lazy album thumbnails', async () => {
  const calls = [];
  let changeFeedCalls = 0;
  let resolveStart;
  let resolveStatus;
  let resolveFirstFrame;

  const harness = makeCameraHarness({
    wideDesktop: false,
    callImpl: (tool, input) => {
      calls.push({ tool, input });
      if (tool === 'camera_viewfinder_start') {
        return new Promise((r) => { resolveStart = r; });
      }
      if (tool === 'camera_status') {
        return new Promise((r) => { resolveStatus = r; });
      }
      if (tool === 'camera_preview_frame') {
        return new Promise((r) => {
          if (!resolveFirstFrame) {
            resolveFirstFrame = r;
          } else {
            r({
              kind: 'preview_frame',
              frame: { camera_id: 'back', mime_type: 'image/jpeg', data_base64: 'AAA=', width: 360, height: 640, timestamp_ms: 100, revision: 2 },
            });
          }
        });
      }
      if (tool === 'camera_read_media') {
        return Promise.resolve({ item: { mime_type: 'image/jpeg' }, data_base64: 'THUMB==' });
      }
      return Promise.resolve({ ok: true });
    },
    changesImpl: () => {
      changeFeedCalls += 1;
      return new Promise(() => {});
    },
  });

  const cleanup = harness.install();
  try {
    await import(pathToFileURL(path.join(cameraDir, 'ui/app.mjs')).href + `?open-speed-1=${Date.now()}`);
    await new Promise((r) => setTimeout(r, 5));

    // 1. Both camera_viewfinder_start and camera_status fire in parallel at boot.
    const initialTools = calls.map((c) => c.tool);
    assert.ok(initialTools.includes('camera_viewfinder_start'), 'boot must start viewfinder immediately');
    assert.ok(initialTools.includes('camera_status'), 'boot must fetch camera_status in parallel with camera_viewfinder_start');

    // 2. If camera_viewfinder_start resolves FIRST, preview frame begins immediately,
    //    and ZERO thumbnail or change-feed RPCs compete before frame #1 paints.
    resolveStart({ state: makeState({ revision: 2, viewfinder_open: true, in_use: true }) });
    await new Promise((r) => setTimeout(r, 15));

    assert.equal(harness.getEl('in-use-label').textContent, 'Live');
    assert.equal(harness.getEl('gallery-count').textContent, '8', 'lightweight badge updates immediately');
    assert.ok(calls.some((c) => c.tool === 'camera_preview_frame'), 'first preview frame requested right after start');
    assert.equal(
      calls.filter((c) => c.tool === 'camera_read_media').length,
      0,
      'must not launch camera_read_media thumbnail RPCs before first viewfinder frame paints',
    );
    assert.equal(harness.getEl('viewfinder-img').classList.contains('hidden'), true, 'viewfinder img stays hidden before first frame decodes');
    assert.equal(changeFeedCalls, 0, 'must not compete with first frame via view_changes before frame #1 paints');

    // 3. A slower camera_status resolving AFTER camera_viewfinder_start must NEVER regress state to Standby/closed.
    resolveStatus({ state: makeState({ revision: 1, viewfinder_open: false, in_use: false }) });
    await new Promise((r) => setTimeout(r, 10));
    assert.equal(harness.getEl('in-use-label').textContent, 'Live', 'late stale camera_status must not overwrite Live state');

    // 4. First viewfinder frame paints -> hides empty placeholder, loads ONLY the 1 latestPhoto shutter thumb
    //    (not all 8 hidden album grid tiles on phone viewport), and starts the change feed loop.
    resolveFirstFrame({
      kind: 'preview_frame',
      frame: { camera_id: 'back', mime_type: 'image/jpeg', data_base64: 'FRAME1==', width: 360, height: 640, timestamp_ms: 100, revision: 2 },
    });
    await new Promise((r) => setTimeout(r, 30));

    assert.equal(harness.getEl('viewfinder-img').classList.contains('hidden'), false, 'viewfinder img becomes visible after first frame decodes');
    assert.equal(harness.getEl('viewfinder-empty').classList.contains('hidden'), true, 'viewfinder placeholder hidden after first frame');
    const postFrameReads = calls.filter((c) => c.tool === 'camera_read_media');
    assert.equal(postFrameReads.length, 1, `phone capture view should only load the 1 shutter thumbnail after frame #1, got ${postFrameReads.length}`);
    assert.equal(postFrameReads[0].input.path, '/Pictures/Camera/IMG_0.jpg');
    assert.equal(changeFeedCalls, 1, 'change feed starts cleanly after first frame paints');

    // 5. Opening the Album renders all 8 cards and loads the remaining 7 thumbnails on demand.
    harness.getEl('btn-gallery').dispatch('click');
    await new Promise((r) => setTimeout(r, 40));
    assert.equal(harness.getEl('camera-app').dataset.view, 'gallery');
    assert.equal(harness.getEl('gallery-grid').children.length, 8, 'all 8 gallery cards mount when opening album');
    const afterAlbumReads = calls.filter((c) => c.tool === 'camera_read_media');
    assert.equal(afterAlbumReads.length, 8, 'remaining album thumbnails load once album opens');
  } finally {
    cleanup();
  }
});

test('app.mjs applies fast camera_status immediately while viewfinder warms and follows pending album view_request without waiting for viewfinder', async () => {
  const calls = [];
  let resolveStart;
  let resolveStatus;

  const harness = makeCameraHarness({
    wideDesktop: false,
    callImpl: (tool, input) => {
      calls.push({ tool, input });
      if (tool === 'camera_viewfinder_start') {
        return new Promise((r) => { resolveStart = r; });
      }
      if (tool === 'camera_status') {
        return new Promise((r) => { resolveStatus = r; });
      }
      if (tool === 'camera_read_media') {
        return Promise.resolve({ item: { mime_type: 'image/jpeg' }, data_base64: 'THUMB==' });
      }
      return Promise.resolve({ state: makeState({ revision: 2, viewfinder_open: true, in_use: true }) });
    },
    changesImpl: () => new Promise(() => {}),
  });

  const cleanup = harness.install();
  try {
    await import(pathToFileURL(path.join(cameraDir, 'ui/app.mjs')).href + `?open-speed-2=${Date.now()}`);
    await new Promise((r) => setTimeout(r, 5));

    // camera_status resolves first with a recent agent request to show the album.
    resolveStatus({
      state: makeState({
        revision: 1,
        viewfinder_open: false,
        in_use: false,
        gallery: makeGallery(3),
        view_request: { run_id: 'r-boot', seq: 1, view: 'album', age_ms: 50 },
      }),
    });
    await new Promise((r) => setTimeout(r, 25));

    assert.equal(harness.getEl('camera-app').dataset.view, 'gallery', 'fast camera_status switches to album immediately');
    assert.equal(harness.getEl('gallery-grid').children.length, 3, 'album grid mounts immediately when album is requested');
    assert.equal(calls.filter((c) => c.tool === 'camera_read_media').length, 3, 'album thumbnails load immediately in album view');

    // Viewfinder start completes later without losing album view.
    resolveStart({
      state: makeState({
        revision: 2,
        viewfinder_open: true,
        in_use: true,
        gallery: makeGallery(3),
        view_request: { run_id: 'r-boot', seq: 1, view: 'album', age_ms: 120 },
      }),
    });
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(harness.getEl('camera-app').dataset.view, 'gallery');
    assert.equal(harness.getEl('in-use-label').textContent, 'Live');
  } finally {
    cleanup();
  }
});

test('boot.mjs exists and coordinates parallel viewfinder start and status reconciliation', async () => {
  const bootPath = path.join(cameraDir, 'ui/boot.mjs');
  assert.ok(fs.existsSync(bootPath), 'apps/camera/ui/boot.mjs should encapsulate parallel boot');
  const { startCameraBoot } = await import(pathToFileURL(bootPath).href);

  // Verify error path surfaces viewfinder error cleanly even when status succeeds.
  const applied = [];
  let readyCalls = 0;
  const errors = [];
  await startCameraBoot({
    startViewfinder: () => Promise.reject(new Error('No camera sensor')),
    fetchStatus: () => Promise.resolve({ state: { revision: 1, gallery: [] } }),
    onState: (s) => applied.push(s.revision),
    onReady: () => { readyCalls += 1; },
    onError: (err) => errors.push(err.message),
  });
  assert.equal(readyCalls, 0);
  assert.deepEqual(errors, ['No camera sensor']);
  assert.deepEqual(applied, [1]);
});

test('app.mjs on wide desktop keeps pre-first-frame reads at zero and populates the side-rail grid right after frame #1', async () => {
  const calls = [];
  let resolveFirstFrame;

  const harness = makeCameraHarness({
    wideDesktop: true,
    callImpl: (tool, input) => {
      calls.push({ tool, input });
      if (tool === 'camera_viewfinder_start') {
        return Promise.resolve({ state: makeState({ revision: 2, viewfinder_open: true, in_use: true, gallery: makeGallery(4) }) });
      }
      if (tool === 'camera_status') {
        return Promise.resolve({ state: makeState({ revision: 1, viewfinder_open: false, in_use: false, gallery: makeGallery(4) }) });
      }
      if (tool === 'camera_preview_frame') {
        return new Promise((r) => {
          if (!resolveFirstFrame) {
            resolveFirstFrame = r;
          } else {
            r({ kind: 'preview_frame', frame: { camera_id: 'back', mime_type: 'image/jpeg', data_base64: 'F1==', width: 360, height: 640, timestamp_ms: 100, revision: 2 } });
          }
        });
      }
      if (tool === 'camera_read_media') {
        return Promise.resolve({ item: { mime_type: 'image/jpeg' }, data_base64: 'THUMB==' });
      }
      return Promise.resolve({ ok: true });
    },
    changesImpl: () => new Promise(() => {}),
  });

  const cleanup = harness.install();
  try {
    await import(pathToFileURL(path.join(cameraDir, 'ui/app.mjs')).href + `?open-speed-desktop=${Date.now()}`);
    await new Promise((r) => setTimeout(r, 15));

    assert.equal(calls.filter((c) => c.tool === 'camera_read_media').length, 0, 'zero thumbnail reads before frame #1 on desktop');
    assert.equal(harness.getEl('gallery-grid').children.length, 0, 'side rail waits for first frame');

    resolveFirstFrame({
      kind: 'preview_frame',
      frame: { camera_id: 'back', mime_type: 'image/jpeg', data_base64: 'F1==', width: 360, height: 640, timestamp_ms: 100, revision: 2 },
    });
    await new Promise((r) => setTimeout(r, 35));

    assert.equal(harness.getEl('gallery-grid').children.length, 4, 'desktop side-rail grid mounts after frame #1');
    assert.equal(calls.filter((c) => c.tool === 'camera_read_media').length, 4, 'all 4 desktop side-rail thumbnails load after frame #1');
  } finally {
    cleanup();
  }
});

test('Row 1696: failed video capture hides the REC badge instead of leaving it stuck visible', async () => {
  const harness = makeCameraHarness({
    callImpl: (tool) => {
      if (tool === 'camera_viewfinder_start' || tool === 'camera_status') {
        return Promise.resolve({ state: makeState({ revision: 2, viewfinder_open: true, in_use: true, mode: 'video', gallery: [] }) });
      }
      if (tool === 'camera_preview_frame') {
        return Promise.resolve({ kind: 'preview_frame', frame: { camera_id: 'back', mime_type: 'image/jpeg', data_base64: 'F1==', width: 360, height: 640, timestamp_ms: 100, revision: 2 } });
      }
      if (tool === 'camera_capture_video') {
        return Promise.reject(new Error('Camera busy'));
      }
      return Promise.resolve({ ok: true });
    },
    changesImpl: () => new Promise(() => {}),
  });

  const cleanup = harness.install();
  try {
    await import(pathToFileURL(path.join(cameraDir, 'ui/app.mjs')).href + `?row1696-rec-badge=${Date.now()}`);
    await new Promise((r) => setTimeout(r, 20));
    assert.equal(harness.getEl('rec-badge').classList.contains('hidden'), true, 'REC badge starts hidden');

    harness.getEl('btn-shutter').dispatch('click');
    await new Promise((r) => setTimeout(r, 20));

    assert.equal(harness.getEl('rec-badge').classList.contains('hidden'), true, 'REC badge must be hidden again after video capture fails');
    assert.equal(harness.getEl('btn-shutter').disabled, false, 'shutter button is re-enabled after failure');
    assert.match(harness.getEl('banner-text').textContent, /Camera busy/);
  } finally {
    cleanup();
  }
});

test('row 1762: an Undo offer waiting behind the viewfinder starts its time when the window grows and the album appears', async () => {
  const state = {
    ...makeState({ revision: 2, viewfinder_open: true, in_use: true }),
    deleted: [{ path: '/Pictures/Camera/a.jpg', name: 'a.jpg', kind: 'photo', deleted_at_ms: 10 }],
  };
  const harness = makeCameraHarness({
    callImpl: (tool) =>
      tool === 'camera_preview_frame' ? new Promise(() => {}) : Promise.resolve({ state, item: { mime_type: 'image/jpeg' } }),
    changesImpl: () => new Promise(() => {}),
  });
  const realSetTimeout = globalThis.setTimeout;
  const offerTimes = [];
  globalThis.setTimeout = (fn, ms, ...rest) => {
    if (ms !== 6000) return realSetTimeout(fn, ms, ...rest);
    offerTimes.push(fn);
    return undefined;
  };
  const cleanup = harness.install();
  try {
    await import(pathToFileURL(path.join(cameraDir, 'ui/app.mjs')).href + `?undo-resize=${Date.now()}`);
    await new Promise((r) => realSetTimeout(r, 20));
    assert.equal(harness.getEl('undo-bar').hidden, false, 'the offer waits');
    assert.equal(offerTimes.length, 0, 'its time does not run while the album is out of view');
    harness.resizeTo(true);
    assert.equal(offerTimes.length, 1, 'its time runs once the album is in view');
    offerTimes[0]();
    assert.equal(harness.getEl('undo-bar').hidden, true);
  } finally {
    cleanup();
    globalThis.setTimeout = realSetTimeout;
  }
});
