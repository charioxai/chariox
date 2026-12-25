import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import deviceCamera from 'chariox:app/device-camera@1.2.0';

const APP_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

function loadUiActions() {
  try {
    const raw = fs.readFileSync(path.join(APP_ROOT, 'schemas', 'ui-actions.json'), 'utf8');
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed?.uiActions) ? parsed.uiActions : [];
  } catch {
    return [];
  }
}

const uiActions = loadUiActions();

// The window the person sees (viewfinder or album) belongs to the open Camera view, so an agent asks for it here and the
// view follows on its next poll: every answer that carries the camera state also carries the latest request.
const VIEWS = new Set(['viewfinder', 'album']);
const RUN_ID = crypto.randomUUID();
let viewRequest = null;

function withViewRequest(result) {
  if (!viewRequest || !result || typeof result !== 'object') return result;
  const req = {
    run_id: viewRequest.run_id,
    seq: viewRequest.seq,
    view: viewRequest.view,
    age_ms: Date.now() - viewRequest.at,
  };
  if (result.state && typeof result.state === 'object') {
    return { ...result, state: { ...result.state, view_request: req } };
  }
  return { ...result, view_request: req };
}

const camera = async (payload) => withViewRequest(await deviceCamera.call(payload));

// Row 1433: guarantee sensor release even if a crashed/background client stops pulling frames.
export const VIEWFINDER_IDLE_TIMEOUT_MS = 60_000;

export function createViewfinderIdleWatchdog(
  onIdle,
  { timeoutMs = VIEWFINDER_IDLE_TIMEOUT_MS, setTimer = setTimeout, clearTimer = clearTimeout } = {},
) {
  let timer = null;
  let active = false;
  const arm = () => {
    if (timer != null) clearTimer(timer);
    timer = setTimer(() => {
      timer = null;
      if (!active) return;
      active = false;
      Promise.resolve(onIdle()).catch(() => {});
    }, timeoutMs);
    timer?.unref?.();
  };
  return {
    start() {
      active = true;
      arm();
    },
    touch() {
      if (active) arm();
    },
    cancel() {
      active = false;
      if (timer != null) {
        clearTimer(timer);
        timer = null;
      }
    },
    isActive() {
      return active;
    },
  };
}

const viewfinderWatchdog = createViewfinderIdleWatchdog(() =>
  deviceCamera.call({ action: 'stop_viewfinder' }),
);

function cleanObject(obj) {
  if (!obj || typeof obj !== 'object') return {};
  const out = {};
  for (const [k, v] of Object.entries(obj)) {
    if (v !== undefined && v !== null) out[k] = v;
  }
  return out;
}

export default {
  tools: {
    // The list itself: the kernel compares it with the signed declarations before an agent's action runs.
    view_actions: async () => uiActions,
    view_state: async () => {
      const res = await camera({ action: 'status' });
      return {
        revision: res?.state?.revision ?? 0,
        state: res?.state ?? null,
      };
    },
    view_changes: async (input) => {
      const since = Number(input?.since ?? 0);
      // Keep worker RPC non-blocking: return immediately if already changed, or wait briefly.
      const waitMs = Math.max(0, Math.min(Number(input?.waitMs ?? 0), 250));
      const res = await deviceCamera.waitChange(since, waitMs);
      const latest = res?.revision ?? since;
      return {
        latest,
        // Revisions start again with the kernel: a reader from before that has to read the state again.
        dropped: latest < since,
        changes: res?.changed ? [{ seq: latest, delta: { kind: 'camera_state' } }] : [],
      };
    },
    camera_status: async () => camera({ action: 'status' }),
    camera_list: async () => deviceCamera.call({ action: 'list' }),
    camera_set_settings: async (input) =>
      camera({ action: 'set_settings', ...cleanObject(input) }),
    camera_viewfinder_start: async (input) => {
      const res = await camera({ action: 'start_viewfinder', ...cleanObject(input) });
      viewfinderWatchdog.start();
      return res;
    },
    camera_viewfinder_stop: async () => {
      viewfinderWatchdog.cancel();
      return deviceCamera.call({ action: 'stop_viewfinder' });
    },
    camera_preview_frame: async () => {
      viewfinderWatchdog.touch();
      return withViewRequest(
        typeof deviceCamera.previewFrame === 'function'
          ? await deviceCamera.previewFrame()
          : await deviceCamera.call({ action: 'preview_frame' }),
      );
    },
    camera_capture_photo: async (input) => {
      viewfinderWatchdog.touch();
      return camera({ action: 'capture_photo', ...cleanObject(input) });
    },
    camera_capture_video: async (input) => {
      viewfinderWatchdog.touch();
      return camera({ action: 'capture_video', ...cleanObject(input) });
    },
    camera_gallery: async (input) =>
      camera({ action: 'gallery', ...cleanObject(input) }),
    camera_read_media: async (input) => {
      const path = String(input?.path ?? '');
      const maxDimension = Number(input?.max_dimension ?? 0);
      if (
        Number.isInteger(maxDimension) &&
        maxDimension >= 64 &&
        maxDimension <= 2048 &&
        typeof deviceCamera.readMediaPreview === 'function'
      ) {
        return deviceCamera.readMediaPreview(path, { maxDimension });
      }
      return deviceCamera.call({ action: 'read_media', path });
    },
    camera_delete_media: async (input) =>
      deviceCamera.call({ action: 'delete_media', path: String(input?.path ?? '') }),
    camera_undo_delete: async (input) =>
      deviceCamera.call({ action: 'undo_delete', path: String(input?.path ?? '') }),
    camera_open_view: async (input) => {
      const view = typeof input?.view === 'string' ? input.view : '';
      if (!VIEWS.has(view)) {
        const err = new Error('camera_open_view needs view "viewfinder" or "album"');
        err.code = 'INVALID_INPUT';
        throw err;
      }
      viewRequest = { run_id: RUN_ID, seq: (viewRequest?.seq ?? 0) + 1, view, at: Date.now() };
      return { ok: true, view };
    },
  },
  events: {},
  lifecycle: {
    async startup() {
      return { started: true };
    },
    async health_check() {
      return { status: 'ok' };
    },
    async shutdown() {
      viewfinderWatchdog.cancel();
      try {
        await deviceCamera.call({ action: 'stop_viewfinder' });
      } catch {
        // Ignore shutdown errors if viewfinder was already closed.
      }
      return { stopped: true };
    },
  },
};
