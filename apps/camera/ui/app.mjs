/**
 * Chariox Camera App View (`com.chariox.camera`).
 * Talks exclusively through the built-in App runtime -> kernel Camera service
 * (`DeviceCommand::Camera`) so the UI and agents always share one source of truth.
 */
import { startCameraBoot } from './boot.mjs';
import { createPreviewLoop, gallerySignature, zoomBarSignature } from './preview-loop.mjs';
import { createThumbLoader } from './thumb-loader.mjs';
import { createUndoBar } from './undo-bar.mjs';
import { createViewRequestFollower } from './view-request.mjs';

const el = (id) => document.getElementById(id);

const FLASH_CYCLE = ['off', 'auto', 'on', 'torch'];
const TIMER_CYCLE = [0, 3, 10];
const ZOOM_PRESETS = [10, 15, 20, 30, 40];

const state = {
  revision: 0,
  gallerySignature: null,
  galleryGridSignature: null,
  shutterThumbSignature: null,
  galleryItems: [],
  galleryRenderToken: 0,
  zoomBarSignature: null,
  cameraState: null,
  firstFramePainted: false,
  changeFeedStarted: false,
  changeFeedFallbackTimer: null,
  capturing: false,
  grid: false,
  selectedMedia: null,
};

const THUMB_MAX_DIMENSION = 360;
const LIGHTBOX_MAX_DIMENSION = 1280;

const thumbLoader = createThumbLoader({
  readMedia: (mediaPath) =>
    call('camera_read_media', { path: mediaPath, max_dimension: THUMB_MAX_DIMENSION }),
  maxConcurrency: 2,
});

function call(tool, input = {}) {
  if (!window.chariox?.call) {
    return Promise.reject(new Error('App host bridge is unavailable.'));
  }
  return window.chariox.call(tool, input);
}

function showBanner(msg) {
  const banner = el('banner');
  el('banner-text').textContent = msg;
  banner.classList.remove('hidden');
}

function hideBanner() {
  el('banner').classList.add('hidden');
}

function activeCamera(camState) {
  if (!camState?.cameras?.length) return null;
  const id = camState.settings?.camera_id;
  return camState.cameras.find((c) => c.id === id) || camState.cameras[0];
}

function formatFlashLabel(mode) {
  switch (mode) {
    case 'auto': return 'Auto';
    case 'on': return 'On';
    case 'torch': return 'Torch';
    default: return 'Off';
  }
}

function formatResolutionShort(res) {
  if (!res) return 'Auto';
  if (res.height === 2160) return '4K';
  if (res.height === 1080) return '1080p';
  if (res.height === 720) return '720p';
  if (res.height === 480) return '480p';
  return `${res.width}×${res.height}`;
}

function formatZoom(tenths) {
  const val = (Number(tenths || 10) / 10);
  return Number.isInteger(val) ? `${val}.0×` : `${val.toFixed(1)}×`;
}

function formatBytes(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function folderLabel(path) {
  const relative = path?.replace(/^\/(?:home|Users)\/[^/]+|^\/root\b|^~/, '');
  return relative?.split('/').filter(Boolean).slice(-2).join(' › ') || 'Files';
}

function captureTime(stamp, now = new Date()) {
  const date = new Date(stamp);
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  const day = date.toDateString() === now.toDateString() ? 'Today'
    : date.toDateString() === yesterday.toDateString() ? 'Yesterday'
    : date.toLocaleDateString(undefined, {
      month: 'short', day: 'numeric', ...(date.getFullYear() === now.getFullYear() ? {} : { year: 'numeric' }),
    });
  const time = date.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
  return `${day} ${time}`;
}

function resolutionLabel(res) {
  if (!res) return 'Auto';
  return `${res.width} × ${res.height}`;
}

function showPicker(label, choices) {
  const sheet = el('picker-sheet');
  sheet.setAttribute('aria-label', label);
  sheet.replaceChildren(...choices.map(({ text, selected, patch }) => {
    const row = document.createElement('button');
    row.type = 'button';
    row.className = 'sheet-choice';
    row.textContent = text;
    row.setAttribute('aria-pressed', String(selected));
    row.addEventListener('click', () => {
      sheet.close();
      if (!selected) updateSettings(patch);
    });
    return row;
  }));
  sheet.showModal();
}

function applyCameraState(camState) {
  if (!camState) return;
  followViewRequest(camState.view_request);
  const rev = Number(camState.revision || 0);
  state.revision = Math.max(state.revision, rev);
  previewLoop.noteStateRevision(rev);
  state.cameraState = camState;

  const app = el('camera-app');
  const cam = activeCamera(camState);
  const settings = camState.settings || {};
  const active = camState.active || {};

  const mode = settings.mode || 'photo';
  app.dataset.mode = mode;
  app.dataset.recording = active.recording ? 'true' : 'false';

  // Flash button
  const btnFlash = el('btn-flash');
  const flashMode = settings.flash || 'off';
  el('flash-label').textContent = formatFlashLabel(flashMode);
  btnFlash.disabled = !cam?.has_flash;
  btnFlash.classList.toggle('active', flashMode !== 'off');

  // Timer button
  const btnTimer = el('btn-timer');
  const timerSec = Number(settings.timer_seconds || 0);
  el('timer-label').textContent = timerSec > 0 ? `${timerSec}s` : 'Off';
  btnTimer.classList.toggle('active', timerSec > 0);

  // Resolution pill
  el('res-label').textContent = formatResolutionShort(settings.resolution);

  // In-use indicator pill
  const inUsePill = el('in-use-pill');
  const inUse = Boolean(active.in_use);
  inUsePill.dataset.active = inUse ? 'true' : 'false';
  if (!inUse) {
    el('in-use-label').textContent = 'Standby';
  } else if (active.actor && active.actor.startsWith('agent:')) {
    const who = active.actor.slice('agent:'.length);
    el('in-use-label').textContent = `${who} active`;
  } else if (active.recording) {
    el('in-use-label').textContent = 'Recording';
  } else {
    el('in-use-label').textContent = 'Live';
  }

  // Recording badge
  el('rec-badge').classList.toggle('hidden', !active.recording);

  // Viewfinder chips
  el('lens-chip').textContent = cam ? cam.name : 'No camera';
  el('zoom-chip').textContent = formatZoom(settings.zoom_tenths);

  // Mode tabs
  el('btn-mode-photo').classList.toggle('active', mode === 'photo');
  el('btn-mode-photo').setAttribute('aria-selected', mode === 'photo' ? 'true' : 'false');
  el('btn-mode-video').classList.toggle('active', mode === 'video');
  el('btn-mode-video').setAttribute('aria-selected', mode === 'video' ? 'true' : 'false');
  el('btn-shutter').setAttribute('aria-label', mode === 'video' ? 'Record short video' : 'Take photo');

  // Flip button (enabled only when >= 2 cameras)
  el('btn-flip').disabled = (camState.cameras?.length || 0) < 2;

  // Zoom pills (rebuild DOM only when camera or zoom range/selection changes)
  const minZ = cam?.min_zoom_tenths ?? 10;
  const maxZ = cam?.max_zoom_tenths ?? 10;
  const currentZ = Number(settings.zoom_tenths || 10);
  const nextZoomSig = zoomBarSignature(cam, currentZ);
  if (nextZoomSig !== state.zoomBarSignature) {
    state.zoomBarSignature = nextZoomSig;
    const zoomBar = el('zoom-bar');
    zoomBar.innerHTML = '';
    const presets = ZOOM_PRESETS.filter((z) => z >= minZ && z <= maxZ);
    if (!presets.includes(currentZ) && currentZ >= minZ && currentZ <= maxZ) {
      presets.push(currentZ);
      presets.sort((a, b) => a - b);
    }
    for (const z of presets) {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = 'zoom-pill' + (z === currentZ ? ' active' : '');
      b.dataset.zoomTenths = String(z);
      b.textContent = formatZoom(z);
      b.addEventListener('click', () => updateSettings({ zoom_tenths: z }));
      zoomBar.appendChild(b);
    }
  }

  el('camera-choice').textContent = cam?.name || 'No camera';
  el('select-camera').disabled = !cam;
  el('resolution-choice').textContent = resolutionLabel(settings.resolution);
  el('select-resolution').disabled = !cam?.resolutions?.length;

  const dir = folderLabel(camState.save_dir);
  el('save-dir-note').textContent = `Saved to ${dir}`;
  el('gallery-subtitle').textContent = dir;

  renderGallery(camState.gallery || []);

  const deleted = camState.deleted || [];
  if (deleted.some((item) => item.path === state.selectedMedia?.path)) closeLightbox();
  undoBar.follow(deleted);
}

const undoBar = createUndoBar({
  bar: el('undo-bar'),
  text: el('undo-text'),
  undo: el('btn-undo'),
  dismiss: el('btn-undo-dismiss'),
  isInView: () => !document.hidden && isGalleryGridVisible(),
  onUndo: undoDelete,
});

/** Brings `item` back and tells whether it is back. */
async function undoDelete(item) {
  hideBanner();
  try {
    const res = await call('camera_undo_delete', { path: item.path });
    applyCameraState(res.state);
    const index = state.galleryItems.findIndex(({ name }) => name === item.name);
    el('gallery-grid').children[index]?.focus();
    return true;
  } catch (err) {
    showBanner(err?.message || 'Could not bring this item back. Try again.');
    return false;
  }
}

function makeCardPlaceholder(label) {
  const placeholder = document.createElement('div');
  placeholder.className = 'gallery-card-placeholder';
  placeholder.textContent = label;
  return placeholder;
}

function mountPhotoTile(mediaSlot, item, url) {
  if (!url) {
    mediaSlot.replaceChildren(makeCardPlaceholder('Open in Files'));
    return;
  }
  const img = document.createElement('img');
  img.alt = item.name;
  img.addEventListener('error', () => {
    thumbLoader.evict(item.path);
    mediaSlot.replaceChildren(makeCardPlaceholder('Open in Files'));
  }, { once: true });
  img.src = url;
  mediaSlot.replaceChildren(img);
}

function isGalleryGridVisible() {
  return (
    el('camera-app').dataset.view === 'gallery' ||
    (typeof window.matchMedia === 'function' && window.matchMedia('(min-width: 820px)').matches)
  );
}

function loadShutterThumb(items, renderToken) {
  const latestPhoto = items.find((i) => i.kind === 'photo');
  if (latestPhoto) {
    thumbLoader.load(latestPhoto).then((url) => {
      if (renderToken !== state.galleryRenderToken) return;
      if (url) {
        el('gallery-thumb-img').src = url;
        el('gallery-thumb-img').classList.remove('hidden');
        el('gallery-thumb-icon').classList.add('hidden');
      }
    });
  } else {
    el('gallery-thumb-img').classList.add('hidden');
    el('gallery-thumb-icon').classList.remove('hidden');
  }
}

function populateGalleryGrid(items, renderToken) {
  const grid = el('gallery-grid');
  grid.innerHTML = '';

  for (const item of items) {
    const card = document.createElement('button');
    card.type = 'button';
    card.className = 'gallery-card';
    card.setAttribute('role', 'listitem');
    card.setAttribute('aria-label', item.name);

    if (item.kind === 'photo') {
      const mediaSlot = document.createElement('div');
      mediaSlot.className = 'gallery-card-media';
      card.appendChild(mediaSlot);
      const cached = thumbLoader.getCached(item.path);
      if (cached) {
        mountPhotoTile(mediaSlot, item, cached);
      } else {
        mediaSlot.appendChild(makeCardPlaceholder('Loading…'));
        thumbLoader.load(item).then((url) => {
          if (renderToken !== state.galleryRenderToken) return;
          mountPhotoTile(mediaSlot, item, url);
        });
      }
    } else {
      const tile = document.createElement('div');
      tile.className = 'gallery-video-tile';
      const secs = Math.max(1, Math.round((item.duration_ms || 3000) / 1000));
      tile.textContent = `VIDEO · ${secs}s`;
      card.appendChild(tile);
    }

    card.addEventListener('click', () => openLightbox(item));
    grid.appendChild(card);
  }
}

function flushGalleryMedia(renderToken = state.galleryRenderToken) {
  const sig = state.gallerySignature;
  if (sig === null) return;
  const items = state.galleryItems;
  if (state.shutterThumbSignature !== sig) {
    state.shutterThumbSignature = sig;
    loadShutterThumb(items, renderToken);
  }
  if (isGalleryGridVisible() && state.galleryGridSignature !== sig) {
    state.galleryGridSignature = sig;
    populateGalleryGrid(items, renderToken);
  }
}

function renderGallery(items) {
  const sig = gallerySignature(items);
  if (sig === state.gallerySignature) return;
  state.gallerySignature = sig;
  state.galleryItems = items;
  state.galleryGridSignature = null;
  state.shutterThumbSignature = null;
  const renderToken = ++state.galleryRenderToken;

  const count = items.length;
  const countBadge = el('gallery-count');
  countBadge.textContent = String(count);
  countBadge.classList.toggle('hidden', count === 0);

  el('gallery-empty').classList.toggle('hidden', count > 0);
  el('gallery-grid').innerHTML = '';

  const inAlbumView = el('camera-app').dataset.view === 'gallery';
  if (!inAlbumView && !state.firstFramePainted) {
    if (!items.some((i) => i.kind === 'photo')) {
      el('gallery-thumb-img').classList.add('hidden');
      el('gallery-thumb-icon').classList.remove('hidden');
      state.shutterThumbSignature = sig;
    }
    return;
  }

  flushGalleryMedia(renderToken);
}

function makeLightboxNote(title, detail) {
  const note = document.createElement('div');
  note.className = 'lightbox-video-box';
  const heading = document.createElement('strong');
  heading.textContent = title;
  const text = document.createElement('span');
  text.textContent = detail;
  note.append(heading, text);
  return note;
}

async function openLightbox(item) {
  state.selectedMedia = item;
  el('lightbox-name').textContent = item.name;
  const folder = folderLabel(item.path.slice(0, item.path.lastIndexOf('/') + 1));
  el('lightbox-meta').textContent = [folder, captureTime(item.created_at_ms), resolutionLabel(item), formatBytes(item.size_bytes)].join(' · ');
  const body = el('lightbox-body');
  body.innerHTML = '';
  el('lightbox').classList.remove('hidden');

  if (item.kind === 'photo') {
    let url = null;
    try {
      const full = await call('camera_read_media', {
        path: item.path,
        max_dimension: LIGHTBOX_MAX_DIMENSION,
      });
      if (full?.data_base64) {
        const mime = full.item?.mime_type || full.mime_type || item.mime_type || 'image/jpeg';
        url = `data:${mime};base64,${full.data_base64}`;
      }
    } catch {
      url = null;
    }
    if (!url) {
      url = await thumbLoader.load(item);
    }
    if (state.selectedMedia !== item) return;
    if (url) {
      const img = document.createElement('img');
      img.alt = item.name;
      img.src = url;
      body.appendChild(img);
    } else {
      body.appendChild(makeLightboxNote('Photo saved to Files', item.name));
    }
  } else {
    const secs = Math.max(1, Math.round((item.duration_ms || 3000) / 1000));
    body.appendChild(makeLightboxNote(`Video clip (${secs}s)`, `Saved to Files: ${item.name}`));
  }
}

function closeLightbox() {
  state.selectedMedia = null;
  el('lightbox').classList.add('hidden');
}

function armChangeFeedFallback() {
  if (state.firstFramePainted || state.changeFeedFallbackTimer != null) return;
  // Ensure deferred gallery/change-feed work still starts if a slow sensor delays frame #1.
  state.changeFeedFallbackTimer = window.setTimeout(() => {
    state.changeFeedFallbackTimer = null;
    flushGalleryMedia();
    ensureChangeFeedStarted();
  }, 1500);
}

function ensureViewfinderOpenAndKick() {
  if (document.hidden) {
    state.viewfinderPausedByHide = true;
    previewLoop.stop();
    return;
  }
  armChangeFeedFallback();
  const viewfinderOpen =
    state.cameraState?.active?.viewfinder_open ?? state.cameraState?.viewfinder_open;
  if (viewfinderOpen !== true) {
    call('camera_viewfinder_start', {})
      .then((res) => {
        if (document.hidden) {
          state.viewfinderPausedByHide = true;
          previewLoop.stop();
          call('camera_viewfinder_stop', {}).catch(() => {});
          return;
        }
        if (res?.state) applyCameraState(res.state);
        previewLoop.resetPaintedFrame();
        previewLoop.start();
        previewLoop.kick();
      })
      .catch((err) => {
        if (!document.hidden) {
          state.firstFramePainted = true;
          flushGalleryMedia();
          ensureChangeFeedStarted();
          el('viewfinder-empty-text').textContent = err?.message || 'Could not start camera.';
          previewLoop.start();
          previewLoop.kick();
        }
      });
    return;
  }
  previewLoop.start();
  previewLoop.kick();
}

/** The window the person sees: the viewfinder ('viewfinder') or the album ('album'), by a tap or by an agent's camera_open_view. */
function showView(view) {
  if (view === 'album') {
    el('camera-app').dataset.view = 'gallery';
    flushGalleryMedia();
    undoBar.run();
    ensureChangeFeedStarted();
    previewLoop.kick();
  } else {
    closeLightbox();
    el('camera-app').dataset.view = 'capture';
    ensureViewfinderOpenAndKick();
  }
}

const followViewRequest = createViewRequestFollower(showView);

async function paintPreviewFrame(frame) {
  const img = el('viewfinder-img');
  img.src = `data:${frame.mime_type};base64,${frame.data_base64}`;
  let decoded = true;
  if (typeof img.decode === 'function') {
    try {
      await img.decode();
    } catch {
      // Ignore decode abort if a newer frame superseded this one or image decode is unavailable.
      decoded = Boolean(img.complete && img.naturalWidth > 0);
    }
  }
  if (!decoded && img.naturalWidth === 0) return;
  img.classList.remove('hidden');
  el('viewfinder-empty').classList.add('hidden');
  if (!state.firstFramePainted) {
    state.firstFramePainted = true;
    flushGalleryMedia();
    ensureChangeFeedStarted();
  }
}

const previewLoop = createPreviewLoop({
  fetchFrame: () => call('camera_preview_frame', {}),
  fetchStatus: () => call('camera_status', {}),
  restartViewfinder: () => call('camera_viewfinder_start', {}),
  onFrame: paintPreviewFrame,
  onState: applyCameraState,
  onViewRequest: followViewRequest,
  onError: (err) => {
    if (!state.firstFramePainted) el('viewfinder-img').classList.add('hidden');
    el('viewfinder-empty-text').textContent = err?.message || 'Camera preview unavailable.';
    el('viewfinder-empty').classList.remove('hidden');
  },
  isPaused: () => document.hidden || state.capturing,
  isGalleryView: () => el('camera-app').dataset.view === 'gallery',
});

async function updateSettings(patch) {
  hideBanner();
  try {
    const res = await call('camera_set_settings', patch);
    if (res?.state) applyCameraState(res.state);
    previewLoop.resetPaintedFrame();
    previewLoop.kick();
  } catch (err) {
    showBanner(err?.message || 'Could not update camera setting.');
  }
}

function triggerShutterFlash() {
  const flash = el('shutter-flash');
  flash.classList.add('flash-now');
  window.requestAnimationFrame(() => {
    window.setTimeout(() => flash.classList.remove('flash-now'), 60);
  });
}

async function handleShutter() {
  if (state.capturing) return;
  hideBanner();
  const mode = state.cameraState?.settings?.mode || 'photo';
  const timerSec = Number(state.cameraState?.settings?.timer_seconds || 0);
  state.capturing = true;
  el('btn-shutter').disabled = true;

  let countdownInterval = null;
  try {
    if (mode === 'photo') {
      if (timerSec > 0) {
        let rem = timerSec;
        const overlay = el('countdown-overlay');
        overlay.textContent = String(rem);
        overlay.classList.remove('hidden');
        countdownInterval = window.setInterval(() => {
          rem -= 1;
          if (rem > 0) overlay.textContent = String(rem);
        }, 1000);
      }
      const res = await call('camera_capture_photo', {});
      triggerShutterFlash();
      if (res?.state) applyCameraState(res.state);
    } else {
      el('rec-badge').classList.remove('hidden');
      const res = await call('camera_capture_video', { duration_seconds: 3 });
      if (res?.state) applyCameraState(res.state);
    }
  } catch (err) {
    showBanner(err?.message || 'Capture failed.');
  } finally {
    if (countdownInterval != null) window.clearInterval(countdownInterval);
    el('countdown-overlay').classList.add('hidden');
    el('rec-badge').classList.toggle('hidden', !state.cameraState?.active?.recording);
    state.capturing = false;
    el('btn-shutter').disabled = false;
    previewLoop.resetPaintedFrame();
    previewLoop.kick();
  }
}

async function handleFlipCamera() {
  const cams = state.cameraState?.cameras || [];
  if (cams.length < 2) return;
  const cur = activeCamera(state.cameraState);
  const nextFacing = cur?.facing === 'front' ? 'back' : 'front';
  const target =
    cams.find((c) => c.facing === nextFacing) ||
    cams[(cams.findIndex((c) => c.id === cur?.id) + 1) % cams.length];
  if (target) {
    await updateSettings({ camera_id: target.id });
  }
}

function ensureChangeFeedStarted() {
  if (state.changeFeedStarted) return;
  state.changeFeedStarted = true;
  if (state.changeFeedFallbackTimer != null) {
    window.clearTimeout(state.changeFeedFallbackTimer);
    state.changeFeedFallbackTimer = null;
  }
  startChangeFeedLoop();
}

async function startChangeFeedLoop() {
  if (!window.chariox?.changes) return;
  for (;;) {
    try {
      const feed = await window.chariox.changes(state.revision, 25000);
      if (feed?.latest) {
        const latest = Number(feed.latest);
        // `dropped`: the revisions started again, so the page follows them from the new head.
        state.revision = feed.dropped ? latest : Math.max(state.revision, latest);
      }
      if (feed?.dropped || (Array.isArray(feed?.changes) && feed.changes.length > 0)) {
        const res = await call('camera_status', {});
        if (res?.state) applyCameraState(res.state);
        previewLoop.resetPaintedFrame();
        previewLoop.kick();
      }
    } catch {
      await new Promise((r) => setTimeout(r, 2500));
    }
  }
}
function wireEvents() {
  el('btn-flash').addEventListener('click', () => {
    const cur = state.cameraState?.settings?.flash || 'off';
    const next = FLASH_CYCLE[(FLASH_CYCLE.indexOf(cur) + 1) % FLASH_CYCLE.length];
    updateSettings({ flash: next });
  });

  el('btn-timer').addEventListener('click', () => {
    const cur = Number(state.cameraState?.settings?.timer_seconds || 0);
    const next = TIMER_CYCLE[(TIMER_CYCLE.indexOf(cur) + 1) % TIMER_CYCLE.length];
    updateSettings({ timer_seconds: next });
  });

  el('btn-grid').addEventListener('click', () => {
    state.grid = !state.grid;
    el('viewfinder-stage').dataset.grid = state.grid ? 'true' : 'false';
    el('btn-grid').classList.toggle('active', state.grid);
    el('btn-grid').setAttribute('aria-pressed', state.grid ? 'true' : 'false');
  });

  el('btn-settings').addEventListener('click', () => {
    el('settings-sheet').showModal();
    el('btn-settings').setAttribute('aria-expanded', 'true');
  });
  el('settings-sheet').addEventListener('close', () => {
    el('btn-settings').setAttribute('aria-expanded', 'false');
  });
  el('select-camera').addEventListener('click', () => {
    const current = activeCamera(state.cameraState);
    showPicker('Camera', state.cameraState.cameras.map((camera) => ({
      text: camera.name, selected: camera.id === current.id, patch: { camera_id: camera.id },
    })));
  });
  el('select-resolution').addEventListener('click', () => {
    const current = state.cameraState.settings.resolution;
    showPicker('Resolution', activeCamera(state.cameraState).resolutions.map(({ width, height }) => ({
      text: resolutionLabel({ width, height }),
      selected: current?.width === width && current?.height === height,
      patch: { resolution: { width, height } },
    })));
  });

  el('btn-mode-photo').addEventListener('click', () => updateSettings({ mode: 'photo' }));
  el('btn-mode-video').addEventListener('click', () => updateSettings({ mode: 'video' }));
  el('btn-shutter').addEventListener('click', handleShutter);
  el('btn-flip').addEventListener('click', handleFlipCamera);

  el('btn-gallery').addEventListener('click', () => showView('album'));

  el('btn-close-gallery').addEventListener('click', () => showView('viewfinder'));

  el('btn-lightbox-back').addEventListener('click', closeLightbox);

  el('btn-lightbox-delete').addEventListener('click', async () => {
    const item = state.selectedMedia;
    if (!item) return;
    el('btn-lightbox-delete').disabled = true;
    try {
      const res = await call('camera_delete_media', { path: item.path });
      thumbLoader.evict(item.path);
      applyCameraState(res.state);
    } catch {
      showBanner('Could not delete this item. Try again.');
    } finally {
      el('btn-lightbox-delete').disabled = false;
    }
  });

  el('btn-banner-close').addEventListener('click', hideBanner);

  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      previewLoop.stop();
      state.viewfinderPausedByHide = true;
      call('camera_viewfinder_stop', {})
        .then((res) => {
          if (document.hidden && res?.state) applyCameraState(res.state);
        })
        .catch(() => {});
      return;
    }
    undoBar.run();
    const wasPausedByHide = state.viewfinderPausedByHide === true;
    state.viewfinderPausedByHide = false;
    if (el('camera-app').dataset.view !== 'capture') {
      previewLoop.start();
      previewLoop.kick();
      return;
    }
    if (wasPausedByHide && state.cameraState) {
      state.cameraState = {
        ...state.cameraState,
        viewfinder_open: false,
        ...(state.cameraState.active
          ? { active: { ...state.cameraState.active, viewfinder_open: false } }
          : {}),
      };
    }
    ensureViewfinderOpenAndKick();
  });

  if (typeof window.matchMedia === 'function') {
    const wideMedia = window.matchMedia('(min-width: 820px)');
    wideMedia.addEventListener?.('change', () => {
      if (state.firstFramePainted || el('camera-app').dataset.view === 'gallery') {
        flushGalleryMedia();
      }
      undoBar.run();
    });
  }

  window.addEventListener('pagehide', () => {
    if (state.changeFeedFallbackTimer != null) {
      window.clearTimeout(state.changeFeedFallbackTimer);
      state.changeFeedFallbackTimer = null;
    }
    previewLoop.stop();
    call('camera_viewfinder_stop', {}).catch(() => {});
  });
}

function boot() {
  wireEvents();
  if (document.hidden) {
    // Row 3430: when Camera boots while put away / hidden, never start the viewfinder
    // or preview loop until visibilitychange reveals the window.
    state.viewfinderPausedByHide = true;
    call('camera_status', {})
      .then((res) => {
        if (res?.state) applyCameraState(res.state);
        const req = res?.view_request ?? res?.state?.view_request;
        if (req) followViewRequest(req);
      })
      .catch(() => {});
    return;
  }
  armChangeFeedFallback();
  void startCameraBoot({
    startViewfinder: () => call('camera_viewfinder_start', {}),
    fetchStatus: () => call('camera_status', {}),
    onState: applyCameraState,
    onViewRequest: followViewRequest,
    onReady: () => {
      if (document.hidden) {
        state.viewfinderPausedByHide = true;
        previewLoop.stop();
        call('camera_viewfinder_stop', {}).catch(() => {});
        return;
      }
      previewLoop.start();
    },
    onError: (err) => {
      state.firstFramePainted = true;
      flushGalleryMedia();
      ensureChangeFeedStarted();
      el('viewfinder-empty-text').textContent = err?.message || 'No camera available on this machine.';
      showBanner(err?.message || 'Could not start camera.');
    },
  });
}

boot();
