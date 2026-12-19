/**
 * Chariox Camera App View (`com.chariox.camera`).
 * Talks exclusively through the built-in App runtime -> kernel Camera service
 * (`DeviceCommand::Camera`) so the UI and agents always share one source of truth.
 */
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
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function applyCameraState(camState) {
  if (!camState) return;
  state.cameraState = camState;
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

  // Settings sheet selects
  const camSel = el('select-camera');
  camSel.innerHTML = '';
  for (const c of camState.cameras || []) {
    const opt = document.createElement('option');
    opt.value = c.id;
    opt.textContent = c.name;
    opt.selected = cam && c.id === cam.id;
    camSel.appendChild(opt);
  }

  const resSel = el('select-resolution');
  resSel.innerHTML = '';
  for (const r of cam?.resolutions || []) {
    const opt = document.createElement('option');
    opt.value = `${r.width}x${r.height}`;
    opt.textContent = `${r.width} × ${r.height} (${formatResolutionShort(r)})`;
    opt.selected =
      settings.resolution &&
      settings.resolution.width === r.width &&
      settings.resolution.height === r.height;
    resSel.appendChild(opt);
  }

  for (const btn of el('policy-choices').querySelectorAll('[data-policy]')) {
    btn.classList.toggle('active', btn.dataset.policy === policy.allow_agents);
  }

  const shortDir = camState.save_dir
    ? camState.save_dir.endsWith('/Pictures/Camera')
      ? 'Files · Pictures/Camera'
      : camState.save_dir
    : 'Saved in Files';
  el('save-dir-note').textContent = camState.save_dir
    ? `Saved to ${shortDir}`
    : '';
  el('save-dir-note').title = camState.save_dir || '';
  el('gallery-subtitle').textContent = shortDir;
  el('gallery-subtitle').title = camState.save_dir || '';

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
    card.dataset.mediaPath = item.path;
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

    const badge = document.createElement('span');
    badge.className = 'gallery-card-badge';
    badge.textContent =
      item.kind === 'video'
        ? `${Math.max(1, Math.round((item.duration_ms || 3000) / 1000))}s`
        : item.facing === 'front'
          ? 'Front'
          : 'Back';
    card.appendChild(badge);
    card.addEventListener('click', () => openLightbox(item));
    grid.appendChild(card);
  }
}

async function openLightbox(item) {
  state.selectedMedia = item;
  el('lightbox-name').textContent = item.name;
  el('lightbox-meta').textContent = `${item.path} · ${item.width}×${item.height} · ${formatBytes(item.size_bytes)}`;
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

function isViewfinderClosedError(err) {
  return (
    err?.code === 'camera_viewfinder_closed' ||
    String(err?.message || '').includes('Camera viewfinder closed')
  );
}

async function fetchPreviewFrame() {
  if (state.previewBusy || state.capturing) return;
  state.previewBusy = true;
  try {
    let res;
    try {
      res = await call('camera_preview_frame', {});
    } catch (err) {
      if (
        !document.hidden &&
        el('camera-app').dataset.view !== 'gallery' &&
        isViewfinderClosedError(err)
      ) {
        const started = await call('camera_viewfinder_start', {});
        if (started?.state) applyCameraState(started.state);
        res = await call('camera_preview_frame', {});
      } else {
        throw err;
      }
    }
    if (res?.state) applyCameraState(res.state);
    if (res?.frame?.data_base64) {
      el('viewfinder-img').src = `data:${res.frame.mime_type};base64,${res.frame.data_base64}`;
      el('viewfinder-img').classList.remove('hidden');
      el('viewfinder-empty').classList.add('hidden');
    }
  } catch (err) {
    el('viewfinder-img').classList.add('hidden');
    el('viewfinder-img').removeAttribute('src');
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
    const sheet = el('settings-sheet');
    const willOpen = sheet.classList.contains('hidden');
    sheet.classList.toggle('hidden', !willOpen);
    el('btn-settings').setAttribute('aria-expanded', willOpen ? 'true' : 'false');
  });

  el('btn-close-settings').addEventListener('click', () => {
    el('settings-sheet').classList.add('hidden');
    el('btn-settings').setAttribute('aria-expanded', 'false');
  });

  el('select-camera').addEventListener('change', (e) => {
    updateSettings({ camera_id: e.target.value });
  });

  el('select-resolution').addEventListener('change', (e) => {
    const [w, h] = String(e.target.value).split('x').map(Number);
    if (w > 0 && h > 0) updateSettings({ resolution: { width: w, height: h } });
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

  el('btn-gallery').addEventListener('click', () => {
    el('camera-app').dataset.view = 'gallery';
  });

  el('btn-close-gallery').addEventListener('click', async () => {
    closeLightbox();
    try {
      const res = await call('camera_viewfinder_start', {});
      if (res?.state) applyCameraState(res.state);
    } catch (err) {
      showBanner(err?.message || 'Could not restart camera viewfinder.');
    }
    el('camera-app').dataset.view = 'capture';
    await fetchPreviewFrame();
  });

  document.addEventListener('visibilitychange', async () => {
    if (document.hidden || state.capturing || el('camera-app').dataset.view === 'gallery') {
      return;
    }
    try {
      const res = await call('camera_viewfinder_start', {});
      if (res?.state) applyCameraState(res.state);
    } catch (err) {
      showBanner(err?.message || 'Could not restart camera viewfinder.');
    }
    await fetchPreviewFrame();
  });

  el('btn-lightbox-back').addEventListener('click', closeLightbox);

  el('btn-lightbox-delete').addEventListener('click', async () => {
    if (!state.selectedMedia) return;
    try {
      const path = state.selectedMedia.path;
      const res = await call('camera_delete_media', { path });
      state.thumbCache.delete(path);
      closeLightbox();
      if (res?.state) applyCameraState(res.state);
    } catch (err) {
      showBanner(err?.message || 'Could not delete item.');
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
    el('viewfinder-img').classList.add('hidden');
    el('viewfinder-img').removeAttribute('src');
    el('viewfinder-empty-text').textContent = err?.message || 'No camera available on this machine.';
    el('viewfinder-empty').classList.remove('hidden');
    showBanner(err?.message || 'Could not start camera.');
  }
}

boot();
