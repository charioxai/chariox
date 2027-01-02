import assert from 'node:assert/strict';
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

function makeCameraHarness({ initialHidden = false, callImpl } = {}) {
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
  const timers = [];
  let hidden = initialHidden;

  const doc = {
    get hidden() { return hidden; },
    set hidden(v) { hidden = Boolean(v); },
    get visibilityState() { return hidden ? 'hidden' : 'visible'; },
    getElementById: getEl,
    createElement: (tag) => makeElement(tag),
    querySelectorAll: () => [],
    addEventListener(type, fn) {
      if (!docListeners.has(type)) docListeners.set(type, []);
      docListeners.get(type).push(fn);
    },
    dispatch(type) {
      for (const fn of docListeners.get(type) ?? []) fn({});
    },
  };

  const win = {
    addEventListener(type, fn) {
      if (!winListeners.has(type)) winListeners.set(type, []);
      winListeners.get(type).push(fn);
    },
    dispatch(type) {
      for (const fn of winListeners.get(type) ?? []) fn({});
    },
    requestAnimationFrame(fn) {
      const id = setTimeout(() => fn(Date.now()), 5);
      timers.push(id);
      return id;
    },
    cancelAnimationFrame(id) { clearTimeout(id); },
    setTimeout(fn, ms) {
      const id = setTimeout(fn, Math.min(ms, 20));
      timers.push(id);
      return id;
    },
    clearTimeout(id) { clearTimeout(id); },
    setInterval(fn, ms) {
      const id = setInterval(fn, ms);
      timers.push(id);
      return id;
    },
    clearInterval(id) { clearInterval(id); },
    matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
  };

  const calls = [];
  const chariox = {
    async call(action, input) {
      calls.push({ action, input });
      return callImpl(action, input);
    },
  };
  win.chariox = chariox;

  return {
    doc,
    win,
    chariox,
    calls,
    getEl,
    cleanup() {
      for (const id of timers) { clearTimeout(id); clearInterval(id); }
    },
  };
}

async function bootCameraApp(harness, tag) {
  const prev = {
    document: globalThis.document,
    window: globalThis.window,
    chariox: globalThis.chariox,
  };
  globalThis.document = harness.doc;
  globalThis.window = harness.win;
  globalThis.chariox = harness.chariox;
  const appUrl = `${pathToFileURL(path.join(cameraDir, 'ui/app.mjs')).href}?row3430=${tag}-${Date.now()}-${Math.random()}`;
  await import(appUrl);
  return () => {
    harness.doc.hidden = true;
    harness.win.dispatch('pagehide');
    harness.cleanup();
    globalThis.document = prev.document;
    globalThis.window = prev.window;
    globalThis.chariox = prev.chariox;
  };
}

const CAMERA_STATE_IDLE = {
  revision: 1,
  viewfinder_open: false,
  cameras: [{ id: 'back', name: 'Back', facing: 'back', has_flash: true, min_zoom_tenths: 10, max_zoom_tenths: 40, resolutions: [{ width: 640, height: 480 }] }],
  settings: { camera_id: 'back', mode: 'photo', flash: 'off', timer_seconds: 0, zoom_tenths: 10, resolution: { width: 640, height: 480 } },
  active: { in_use: false, recording: false, viewfinder_open: false, actor: null },
  policy: { allow_agents: 'allow' },
  save_dir: '/Pictures/Camera',
  gallery: [],
};

test('row 3430: put-away Camera reloaded while hidden never starts viewfinder across screen off/on cycles, and starts immediately when reopened', async (t) => {
  const harness = makeCameraHarness({
    initialHidden: true,
    callImpl: async (action) => {
      if (action === 'camera_status') return { state: CAMERA_STATE_IDLE };
      if (action === 'camera_viewfinder_start') {
        return { state: { ...CAMERA_STATE_IDLE, active: { in_use: true, recording: false, viewfinder_open: true } } };
      }
      if (action === 'camera_preview_frame') {
        return { frame: { camera_id: 'back', timestamp_ms: Date.now(), width: 640, height: 480, mime_type: 'image/jpeg', data_base64: 'AA==' } };
      }
      if (action === 'camera_viewfinder_stop') return { state: CAMERA_STATE_IDLE };
      return {};
    },
  });

  const teardown = await bootCameraApp(harness, 'hidden-boot');
  t.after(teardown);

  await new Promise((r) => setTimeout(r, 40));

  // Screen turns off and on twice while Camera stays put away (document.hidden remains true).
  for (let i = 0; i < 2; i += 1) {
    harness.doc.hidden = true;
    harness.doc.dispatch('visibilitychange');
    await new Promise((r) => setTimeout(r, 20));
  }

  // Even tapping viewfinder-return while hidden must not open the camera.
  harness.getEl('btn-close-gallery').dispatch('click');
  await new Promise((r) => setTimeout(r, 20));

  const viewfinderStartsWhileHidden = harness.calls.filter((c) => c.action === 'camera_viewfinder_start');
  const previewFramesWhileHidden = harness.calls.filter((c) => c.action === 'camera_preview_frame');
  assert.equal(viewfinderStartsWhileHidden.length, 0, 'hidden/put-away Camera must NEVER call camera_viewfinder_start');
  assert.equal(previewFramesWhileHidden.length, 0, 'hidden/put-away Camera must NEVER poll camera_preview_frame');

  // Now the user opens Camera again -> visibility becomes visible -> viewfinder starts immediately.
  harness.doc.hidden = false;
  harness.doc.dispatch('visibilitychange');
  await new Promise((r) => setTimeout(r, 40));

  const viewfinderStartsAfterOpen = harness.calls.filter((c) => c.action === 'camera_viewfinder_start');
  assert.equal(viewfinderStartsAfterOpen.length, 1, 'reopening Camera must start viewfinder immediately');
  assert.ok(
    harness.calls.some((c) => c.action === 'camera_preview_frame'),
    'reopening Camera must start painting preview frames immediately',
  );
});

test('row 3430: visibilitychange reopen waits for slow camera_viewfinder_start without racing previewLoop and initializes gallery/change-feed on error', async (t) => {
  let resolveStart = null;
  let previewBeforeStartSettled = 0;
  let startSettled = false;

  const harness = makeCameraHarness({
    initialHidden: true,
    callImpl: async (action) => {
      if (action === 'camera_status') return { state: CAMERA_STATE_IDLE };
      if (action === 'camera_viewfinder_start') {
        await new Promise((r) => { resolveStart = r; });
        startSettled = true;
        return { state: { ...CAMERA_STATE_IDLE, viewfinder_open: true, active: { in_use: true, recording: false, viewfinder_open: true, actor: 'ui' } } };
      }
      if (action === 'camera_preview_frame') {
        if (!startSettled) {
          previewBeforeStartSettled += 1;
          const err = new Error('Camera viewfinder closed.');
          err.code = 'camera_viewfinder_closed';
          throw err;
        }
        return { frame: { camera_id: 'back', timestamp_ms: Date.now(), width: 640, height: 480, mime_type: 'image/jpeg', data_base64: 'AA==' } };
      }
      if (action === 'camera_viewfinder_stop') return { state: CAMERA_STATE_IDLE };
      return {};
    },
  });

  const teardown = await bootCameraApp(harness, 'slow-reopen');
  t.after(teardown);
  await new Promise((r) => setTimeout(r, 30));

  // Reopen while camera_viewfinder_start is slow: previewLoop must NOT fire before start settles.
  harness.doc.hidden = false;
  harness.doc.dispatch('visibilitychange');
  await new Promise((r) => setTimeout(r, 25));

  assert.equal(previewBeforeStartSettled, 0, 'must not poll camera_preview_frame while camera_viewfinder_start is still pending');
  assert.equal(
    harness.calls.filter((c) => c.action === 'camera_viewfinder_start').length,
    1,
    'must not fire a concurrent duplicate camera_viewfinder_start',
  );

  resolveStart();
  await new Promise((r) => setTimeout(r, 40));
  assert.ok(
    harness.calls.some((c) => c.action === 'camera_preview_frame'),
    'previewLoop starts cleanly after camera_viewfinder_start settles',
  );
});

test('row 3430: hidden boot followed by failed reopen still initializes gallery thumbnail and error text', async (t) => {
  const galleryItem = {
    kind: 'photo',
    name: 'IMG_1.jpg',
    path: '/Pictures/Camera/IMG_1.jpg',
    mime_type: 'image/jpeg',
    size_bytes: 12000,
    created_at_ms: 1700000000000,
    width: 640,
    height: 480,
  };
  let readMediaCalls = 0;
  const harness = makeCameraHarness({
    initialHidden: true,
    callImpl: async (action) => {
      if (action === 'camera_status') return { state: { ...CAMERA_STATE_IDLE, gallery: [galleryItem] } };
      if (action === 'camera_viewfinder_start') {
        throw new Error('sensor busy');
      }
      if (action === 'camera_read_media') {
        readMediaCalls += 1;
        return { mime_type: 'image/jpeg', data_base64: 'AA==' };
      }
      if (action === 'camera_preview_frame') {
        const err = new Error('Camera viewfinder closed.');
        err.code = 'CAMERA_VIEWFINDER_NO_WINDOW';
        throw err;
      }
      return {};
    },
  });

  const teardown = await bootCameraApp(harness, 'failed-reopen');
  t.after(teardown);
  await new Promise((r) => setTimeout(r, 30));

  harness.doc.hidden = false;
  harness.doc.dispatch('visibilitychange');
  await new Promise((r) => setTimeout(r, 50));

  assert.ok(readMediaCalls >= 1, 'failed reopen after hidden boot must still flush gallery thumbnails');
  assert.match(harness.getEl('viewfinder-empty-text').textContent, /sensor busy/i);
});
