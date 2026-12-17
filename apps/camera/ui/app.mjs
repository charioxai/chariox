/**
 * Chariox Camera App View (`com.chariox.camera`).
 * Talks exclusively through the built-in App runtime -> kernel Camera service
 * (`DeviceCommand::Camera`) so the UI and agents always share one source of truth.
 */
import { createViewRequestFollower } from './view-request.mjs';

const el = (id) => document.getElementById(id);

const FLASH_CYCLE = ['off', 'auto', 'on', 'torch'];
const TIMER_CYCLE = [0, 3, 10];
const ZOOM_PRESETS = [10, 15, 20, 30, 40];

const state = {
  revision: 0,
  cameraState: null,
  capturing: false,
  grid: false,
  previewTimer: null,
  previewBusy: false,
  thumbCache: new Map(), // path -> dataUrl
  selectedMedia: null,
};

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
  state.cameraState = camState;
  followViewRequest(camState.view_request);
  state.revision = Math.max(state.revision, Number(camState.revision || 0));

  const app = el('camera-app');
  const cam = activeCamera(camState);
  const settings = camState.settings || {};
  const active = camState.active || {};
  const policy = camState.policy || { allow_agents: 'allow' };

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

  // Zoom pills
  const zoomBar = el('zoom-bar');
  zoomBar.innerHTML = '';
  const minZ = cam?.min_zoom_tenths ?? 10;
  const maxZ = cam?.max_zoom_tenths ?? 10;
  const presets = ZOOM_PRESETS.filter((z) => z >= minZ && z <= maxZ);
  const currentZ = Number(settings.zoom_tenths || 10);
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

  el('camera-choice').textContent = cam?.name || 'No camera';
  el('select-camera').disabled = !cam;
  el('resolution-choice').textContent = resolutionLabel(settings.resolution);
  el('select-resolution').disabled = !cam?.resolutions?.length;

  for (const btn of el('policy-choices').querySelectorAll('[data-policy]')) {
    const selected = btn.dataset.policy === policy.allow_agents;
    btn.classList.toggle('active', selected);
    btn.setAttribute('role', 'radio');
    btn.setAttribute('aria-checked', String(selected));
  }

  const dir = folderLabel(camState.save_dir);
  el('save-dir-note').textContent = `Saved to ${dir}`;
  el('gallery-subtitle').textContent = dir;

  renderGallery(camState.gallery || []);
}

async function ensureThumb(item) {
  if (item.kind !== 'photo') return null;
  if (state.thumbCache.has(item.path)) return state.thumbCache.get(item.path);
  try {
    const res = await call('camera_read_media', { path: item.path });
    if (res?.data_base64) {
      const url = `data:${res.item?.mime_type || item.mime_type};base64,${res.data_base64}`;
      state.thumbCache.set(item.path, url);
      return url;
    }
  } catch {
    return null;
  }
  return null;
}

function renderGallery(items) {
  const count = items.length;
  const countBadge = el('gallery-count');
  countBadge.textContent = String(count);
  countBadge.classList.toggle('hidden', count === 0);

  el('gallery-empty').classList.toggle('hidden', count > 0);
  const grid = el('gallery-grid');
  grid.innerHTML = '';

  const latestPhoto = items.find((i) => i.kind === 'photo');
  if (latestPhoto) {
    ensureThumb(latestPhoto).then((url) => {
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

  for (const item of items) {
    const card = document.createElement('button');
    card.type = 'button';
    card.className = 'gallery-card';
    card.setAttribute('role', 'listitem');
    card.setAttribute('aria-label', item.name);

    if (item.kind === 'photo') {
      const img = document.createElement('img');
      img.alt = item.name;
      const cached = state.thumbCache.get(item.path);
      if (cached) {
        img.src = cached;
      } else {
        ensureThumb(item).then((url) => {
          if (url) img.src = url;
        });
      }
      card.appendChild(img);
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

async function openLightbox(item) {
  state.selectedMedia = item;
  el('lightbox-name').textContent = item.name;
  const folder = folderLabel(item.path.slice(0, item.path.lastIndexOf('/') + 1));
  el('lightbox-meta').textContent = [folder, captureTime(item.created_at_ms), resolutionLabel(item), formatBytes(item.size_bytes)].join(' · ');
  const body = el('lightbox-body');
  body.innerHTML = '';
  el('lightbox').classList.remove('hidden');

  if (item.kind === 'photo') {
    const img = document.createElement('img');
    img.alt = item.name;
    const url = await ensureThumb(item);
    if (url) img.src = url;
    body.appendChild(img);
  } else {
    const box = document.createElement('div');
    box.className = 'lightbox-video-box';
    const secs = Math.max(1, Math.round((item.duration_ms || 3000) / 1000));
    box.innerHTML = `<strong>Video clip (${secs}s)</strong><span>Saved to Files: ${item.name}</span>`;
    body.appendChild(box);
  }
}

function closeLightbox() {
  state.selectedMedia = null;
  el('lightbox').classList.add('hidden');
}

/** The window the person sees: the viewfinder ('viewfinder') or the album ('album'), by a tap or by an agent's camera_open_view. */
function showView(view) {
  if (view === 'album') {
    el('camera-app').dataset.view = 'gallery';
  } else {
    closeLightbox();
    el('camera-app').dataset.view = 'capture';
  }
}

const followViewRequest = createViewRequestFollower(showView);

async function updateSettings(patch) {
  hideBanner();
  try {
    const res = await call('camera_set_settings', patch);
    if (res?.state) applyCameraState(res.state);
    await fetchPreviewFrame();
  } catch (err) {
    showBanner(err?.message || 'Could not update camera setting.');
  }
}

async function fetchPreviewFrame() {
  if (state.previewBusy || state.capturing) return;
  state.previewBusy = true;
  try {
    const res = await call('camera_preview_frame', {});
    if (res?.state) applyCameraState(res.state);
    if (res?.frame?.data_base64) {
      el('viewfinder-img').src = `data:${res.frame.mime_type};base64,${res.frame.data_base64}`;
      el('viewfinder-empty').classList.add('hidden');
    }
  } catch (err) {
    el('viewfinder-empty-text').textContent = err?.message || 'Camera preview unavailable.';
    el('viewfinder-empty').classList.remove('hidden');
  } finally {
    state.previewBusy = false;
  }
}

function startPreviewLoop() {
  stopPreviewLoop();
  state.previewTimer = window.setInterval(() => {
    if (document.hidden || state.capturing) return;
    if (el('camera-app').dataset.view === 'gallery') {
      call('camera_status', {})
        .then((res) => { if (res?.state) applyCameraState(res.state); })
        .catch(() => {});
    } else {
      fetchPreviewFrame();
    }
  }, 1000);
}

function stopPreviewLoop() {
  if (state.previewTimer != null) {
    window.clearInterval(state.previewTimer);
    state.previewTimer = null;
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
    state.capturing = false;
    el('btn-shutter').disabled = false;
    await fetchPreviewFrame();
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

  for (const btn of el('policy-choices').querySelectorAll('[data-policy]')) {
    btn.addEventListener('click', async () => {
      hideBanner();
      try {
        const res = await call('camera_set_policy', { allow_agents: btn.dataset.policy });
        if (res?.state) applyCameraState(res.state);
      } catch (err) {
        showBanner(err?.message || 'Could not update camera access rule.');
      }
    });
  }

  el('btn-mode-photo').addEventListener('click', () => updateSettings({ mode: 'photo' }));
  el('btn-mode-video').addEventListener('click', () => updateSettings({ mode: 'video' }));
  el('btn-shutter').addEventListener('click', handleShutter);
  el('btn-flip').addEventListener('click', handleFlipCamera);

  el('btn-gallery').addEventListener('click', () => showView('album'));

  el('btn-close-gallery').addEventListener('click', () => showView('viewfinder'));

  el('btn-lightbox-back').addEventListener('click', closeLightbox);

  el('btn-lightbox-delete').addEventListener('click', () => {
    if (!state.selectedMedia) return;
    el('delete-question').textContent = state.selectedMedia.kind === 'video' ? 'Delete this video?' : 'Delete this photo?';
    el('delete-sheet').showModal();
  });
  el('cancel-delete').addEventListener('click', () => el('delete-sheet').close());
  el('confirm-delete').addEventListener('click', async () => {
    const item = state.selectedMedia;
    if (!item) return;
    el('delete-sheet').close();
    el('btn-lightbox-delete').disabled = true;
    try {
      const path = item.path;
      const res = await call('camera_delete_media', { path });
      state.thumbCache.delete(path);
      if (state.selectedMedia === item) closeLightbox();
      if (res?.state) applyCameraState(res.state);
    } catch {
      showBanner('Could not delete this item. Try again.');
    } finally {
      el('btn-lightbox-delete').disabled = false;
    }
  });

  el('btn-banner-close').addEventListener('click', hideBanner);

  window.addEventListener('pagehide', () => {
    stopPreviewLoop();
    call('camera_viewfinder_stop', {}).catch(() => {});
  });
}

async function boot() {
  wireEvents();
  try {
    const res = await call('camera_viewfinder_start', {});
    if (res?.state) applyCameraState(res.state);
    await fetchPreviewFrame();
    startPreviewLoop();
  } catch (err) {
    el('viewfinder-empty-text').textContent = err?.message || 'No camera available on this machine.';
    showBanner(err?.message || 'Could not start camera.');
  }
}

boot();
