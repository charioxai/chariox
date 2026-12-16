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
    view_actions: async () => ({ actions: uiActions }),
    view_state: async () => {
      const res = await deviceCamera.call({ action: 'status' });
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
      return {
        latest: res?.revision ?? since,
        dropped: false,
        changes: res?.changed ? [{ kind: 'camera_state', revision: res.revision }] : [],
      };
    },
    camera_status: async () => deviceCamera.call({ action: 'status' }),
    camera_list: async () => deviceCamera.call({ action: 'list' }),
    camera_set_settings: async (input) =>
      deviceCamera.call({ action: 'set_settings', ...cleanObject(input) }),
    camera_viewfinder_start: async (input) =>
      deviceCamera.call({ action: 'start_viewfinder', ...cleanObject(input) }),
    camera_viewfinder_stop: async () => deviceCamera.call({ action: 'stop_viewfinder' }),
    camera_preview_frame: async () => deviceCamera.call({ action: 'preview_frame' }),
    camera_capture_photo: async (input) =>
      deviceCamera.call({ action: 'capture_photo', ...cleanObject(input) }),
    camera_capture_video: async (input) =>
      deviceCamera.call({ action: 'capture_video', ...cleanObject(input) }),
    camera_gallery: async (input) =>
      deviceCamera.call({ action: 'gallery', ...cleanObject(input) }),
    camera_read_media: async (input) =>
      deviceCamera.call({ action: 'read_media', path: String(input?.path ?? '') }),
    camera_delete_media: async (input) =>
      deviceCamera.call({ action: 'delete_media', path: String(input?.path ?? '') }),
    camera_set_policy: async (input) =>
      deviceCamera.call({ action: 'set_policy', allow_agents: input?.allow_agents }),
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
      try {
        await deviceCamera.call({ action: 'stop_viewfinder' });
      } catch {
        // Ignore shutdown errors if viewfinder was already closed.
      }
      return { stopped: true };
    },
  },
};
