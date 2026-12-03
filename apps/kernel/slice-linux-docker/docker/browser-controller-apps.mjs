import { randomUUID } from "node:crypto";
import { installAppDrafts } from "./browser-app-drafts.mjs";
import { createInputCallers } from "./browser-app-input-callers.mjs";
import { createViewActions } from "./browser-app-view-actions.mjs";
import { createConfirmationViews } from "./browser-app-confirmation-views.mjs";
// App views: one tab per installation on its own https origin. The controller
// serves the kernel-verified UI assets through CDP Fetch interception, so no
// port is opened and the page is a secure context. Every other request from
// the tab is blocked at the browser boundary, and popups it opens are closed.
// `window.chariox.call` is a CDP binding; the kernel answers each call.
// Each call carries the document (top-level loader) that made it: when the Tab
// reloads, navigates or closes, the kernel cancels that document's calls and
// an answer for it is never delivered to the next one.
import { BrowserControllerError } from "./browser-controller-cdp.mjs";
import { appViewIdleMs, retireIdleAppTabs } from "./browser-controller-app-idle.mjs";
import { AppCutoverBarrier } from "./browser-controller-app-cutover.mjs";
import { placeholderOrigin } from "./browser-app-restore.mjs";

// Each installation is a separate registrable domain. A shared parent such as
// app.chariox.internal lets one App set Domain cookies readable by another.
export const APP_ORIGIN_SUFFIX = ".invalid";
const LEGACY_APP_ORIGIN_SUFFIX = ".app.chariox.internal";
const APP_HOST = /^app\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.invalid$/;
const MAX_ASSETS = 256;
const MAX_ASSET_BYTES = 8 * 1024 * 1024;
const MAX_PENDING_CALLS = 64;
// A busy answer is retried this many times, 500 ms longer each time (about 10 s).
const APP_BUSY_RETRIES = 5;
const APP_BUSY_BACKOFF_MS = 500;
// The bounded host text plus its JSON envelope must fit a view call.
const MAX_CALL_BYTES = 512 * 1024;
const MAX_ANSWERABLE_CALLS = 1024;
const FULLSCREEN_CHECK_INTERVAL_MS = 250;
const CALL_WAIT_MS = 250;
const BINDING = "__charioxAppCall";
const AGENT_NAME = /^[a-z][a-z0-9_]{0,63}$/;
const AGENT_ID = /^[A-Za-z0-9_.:-]{1,128}$/;
const AGENT_DEADLINE_MS = 30_000;
const AGENT_MAX_DEADLINE_MS = 120_000;
const AGENT_MAX_WAIT_MS = 30_000;
export const APP_CSP = [
  "default-src 'self'", "script-src 'self'", "style-src 'self' 'unsafe-inline'",
  "img-src 'self' data: blob:", "font-src 'self'", "connect-src 'none'", "frame-src 'none'",
  "child-src 'none'", "worker-src 'none'", "object-src 'none'", "form-action 'none'",
  "base-uri 'none'", "frame-ancestors 'none'",
  // No allow-popups/top-navigation/downloads/modals: a popup or new window
  // would be a new, unintercepted target that can reach the network.
  "sandbox allow-scripts allow-same-origin allow-forms",
].join("; ");

// Powerful features an App page must never reach. Screen capture would let
// the page ask for (and list) the Room's other Tabs; fullscreen could cover
// the private panel; devices, sensors and credentials are not App capabilities.
// The kernel bridge is the App's only way out of its page.
export const APP_PERMISSIONS_POLICY = [
  "display-capture", "fullscreen", "camera", "microphone", "geolocation", "clipboard-read",
  "usb", "serial", "hid", "bluetooth", "midi", "payment", "publickey-credentials-get",
  "publickey-credentials-create", "identity-credentials-get", "otp-credentials",
  "screen-wake-lock", "idle-detection", "local-fonts", "window-management",
  "accelerometer", "gyroscope", "magnetometer", "ambient-light-sensor",
  "xr-spatial-tracking", "storage-access", "browsing-topics", "attribution-reporting",
].map((feature) => `${feature}=()`).join(", ");

const ALLOWED_SAVE_METHODS = new Set([
  "save", "save_draft", "save_document", "save_scene", "save_workbook",
]);
const MAX_STAGED_FILE_WRITES_PER_TAB = 4;
const MAX_STAGED_FILE_BYTES_PER_TAB = 2 * 1024 * 1024;

function isTrackableSaveStagingWrite(params) {
  if (!params || typeof params !== "object") return false;
  if (params.offer === true) return false;
  const name = typeof params.name === "string" ? params.name.trim() : "";
  if (!name || name.toLowerCase().endsWith(".csv")) return false;
  return true;
}

function stagedFileTotalBytes(stagedMap) {
  let total = 0;
  for (const entry of stagedMap.values()) total += entry.totalBytes ?? 0;
  return total;
}

function evictStagedWritesToFit(stagedMap, neededBytes, excludeKey) {
  for (const [key, entry] of [...stagedMap.entries()]) {
    if (key === excludeKey) continue;
    if (stagedFileTotalBytes(stagedMap) + neededBytes <= MAX_STAGED_FILE_BYTES_PER_TAB
      && stagedMap.size < MAX_STAGED_FILE_WRITES_PER_TAB) {
      break;
    }
    if (entry.final) stagedMap.delete(key);
  }
}

// Installed before any App script runs. The binding carries only JSON strings;
// the kernel binds every call to this tab's installation, never to page data.
const BRIDGE_SOURCE = `(() => {
  // WebRTC is outside CSP and request interception; remove it before App code.
  for (const name of ["RTCPeerConnection", "webkitRTCPeerConnection", "RTCDataChannel",
    "RTCSessionDescription", "RTCIceCandidate"]) {
    try { Object.defineProperty(globalThis, name, { value: undefined, writable: false, configurable: false }) } catch {}
  }
  const call = globalThis.${BINDING};
  if (typeof call !== "function") return;
  delete globalThis.${BINDING};
  const pending = new Map();
  // Ids are unique per document: a reopened Tab loads a new one, and an
  // answer still in flight for the old document must not match a new call.
  const documentNonce = crypto.randomUUID();
  let next = 0;
  // APP_BUSY is answered before the call is dispatched, so sending it again
  // cannot run it twice. Back off with jitter so a burst does not return in step.
  const send = (method, params, token, attempt, resolve, reject) => {
    const id = (token === undefined ? "" : "invocation:" + token + ":") + documentNonce + ":" + ++next;
    pending.set(id, { resolve, reject, retry: attempt < ${APP_BUSY_RETRIES} ? () => setTimeout(
      () => send(method, params, token, attempt + 1, resolve, reject),
      ${APP_BUSY_BACKOFF_MS} * (attempt + 1) + Math.random() * ${APP_BUSY_BACKOFF_MS}) : undefined });
    call(JSON.stringify({ id, method, params }));
  };
  const request = (method, params, token) => new Promise((resolve, reject) => send(method, params, token, 0, resolve, reject));
  Object.defineProperty(globalThis, "__charioxAppResolve", { value(id, ok, value) {
    const entry = pending.get(id);
    if (!entry) return;
    pending.delete(id);
    if (!ok && value?.code === "APP_BUSY" && entry.retry) return entry.retry();
    ok ? entry.resolve(value) : entry.reject(Object.assign(new Error(value?.message ?? "App call failed"), { code: value?.code }));
  } });
  const inputCallers = (${createInputCallers.toString()})();
  Object.defineProperty(globalThis, "__charioxViewInput", { value: inputCallers });
  const confirmationViews = (${createConfirmationViews.toString()})();
  const viewActions = (${createViewActions.toString()})(request, inputCallers, confirmationViews);
  Object.defineProperty(globalThis, "__charioxViewAgent", { value: viewActions.agent });
  Object.defineProperty(globalThis, "chariox", { value: Object.freeze({
    call(method, params = {}) { return request(method, params); },
    action: viewActions.action,
    form: viewActions.form,
    view: viewActions.view,
    host: Object.freeze({
      openLink(url) { return request("host.open_link", { url }); },
      writeClipboard(text) { return request("host.clipboard_write", { text }); },
    }),
    // Where Chariox draws the private agent panel beside this page: set
    // {placement: "right" | "bottom" | "none", size?} or get the current
    // layout. The user's own choice wins; the page never sees the panel.
    panel: Object.freeze({
      set(layout) { return request("chariox.panel", layout ?? {}); },
      get() { return request("chariox.panel", {}); },
    }),
  }) });
  // Predecessor App Tab cutover barrier: install page-side read-only edit fence
  // BEFORE installAppDrafts() so capture-phase blocking runs ahead of draft and App listeners.
  let cutoverFenced = false;
  let cutoverFenceOwner = null;
  const CUTOVER_BLOCKED_EVENTS = [
    "beforeinput", "input", "keydown", "keypress", "keyup", "paste", "cut", "drop",
    "change", "click", "mousedown", "mouseup", "pointerdown", "pointerup", "contextmenu", "submit",
  ];
  const fencedControls = new Map();
  let previousRootInert = null;
  let previousRootPointerEvents = null;
  let previousRootUserSelect = null;
  const blockCutoverEdit = (event) => {
    if (!cutoverFenced) return;
    event.preventDefault?.();
    event.stopImmediatePropagation?.();
  };
  if (typeof document !== "undefined") {
    for (const type of CUTOVER_BLOCKED_EVENTS) {
      document.addEventListener?.(type, blockCutoverEdit, true);
    }
  }
  Object.defineProperty(globalThis, "__charioxCutoverFence", { value(enabled, _reason = null, ownerId = null) {
    const next = Boolean(enabled);
    if (!next && ownerId && cutoverFenceOwner && ownerId !== cutoverFenceOwner) {
      // Stale cleanup for an expired operation must never release a replacement fence.
      return cutoverFenced;
    }
    cutoverFenced = next;
    cutoverFenceOwner = next ? (ownerId ?? cutoverFenceOwner) : null;
    if (typeof document !== "undefined" && document.documentElement) {
      if (cutoverFenced) {
        document.documentElement.setAttribute("data-chariox-cutover-fenced", "1");
        if (previousRootInert === null && "inert" in document.documentElement) {
          previousRootInert = Boolean(document.documentElement.inert);
          document.documentElement.inert = true;
        }
        if (document.documentElement.style) {
          if (previousRootPointerEvents === null) {
            previousRootPointerEvents = document.documentElement.style.pointerEvents ?? "";
            document.documentElement.style.pointerEvents = "none";
          }
          if (previousRootUserSelect === null) {
            previousRootUserSelect = document.documentElement.style.userSelect ?? "";
            document.documentElement.style.userSelect = "none";
          }
        }
        try { document.activeElement?.blur?.(); } catch {}
        // Fence interactive controls via inert + capture-phase event blocking + aria-disabled
        // WITHOUT mutating el.disabled so native new FormData(form) in beforeUpdate handlers
        // still serializes every enabled input, checkbox, radio button, textarea, and select.
        if (typeof document.querySelectorAll === "function") {
          for (const el of document.querySelectorAll("input, textarea, select, button, [contenteditable]")) {
            if (fencedControls.has(el)) continue;
            fencedControls.set(el, {
              ariaDisabled: el.getAttribute?.("aria-disabled") ?? null,
              contentEditable: el.getAttribute?.("contenteditable") ?? null,
            });
            el.setAttribute?.("aria-disabled", "true");
            el.setAttribute?.("data-chariox-cutover-fenced", "1");
            if (el.getAttribute?.("contenteditable") != null) el.setAttribute("contenteditable", "false");
          }
        }
      } else {
        document.documentElement.removeAttribute("data-chariox-cutover-fenced");
        if (previousRootInert !== null && "inert" in document.documentElement) {
          document.documentElement.inert = previousRootInert;
          previousRootInert = null;
        }
        if (document.documentElement.style) {
          if (previousRootPointerEvents !== null) {
            document.documentElement.style.pointerEvents = previousRootPointerEvents;
            previousRootPointerEvents = null;
          }
          if (previousRootUserSelect !== null) {
            document.documentElement.style.userSelect = previousRootUserSelect;
            previousRootUserSelect = null;
          }
        }
        for (const [el, prev] of fencedControls.entries()) {
          if (prev.ariaDisabled === null) el.removeAttribute?.("aria-disabled");
          else el.setAttribute?.("aria-disabled", prev.ariaDisabled);
          el.removeAttribute?.("data-chariox-cutover-fenced");
          if (prev.contentEditable != null) el.setAttribute?.("contenteditable", prev.contentEditable);
        }
        fencedControls.clear();
      }
    }
    return cutoverFenced;
  } });
  (${installAppDrafts.toString()})();
  Object.defineProperty(globalThis, "__charioxCutoverProtectOutgoing", { value: async (reason, timeoutMs = 5000, ownerId = null) => {
    globalThis.__charioxCutoverFence(true, reason, ownerId);
    const strictFormDrafts = {};
    if (typeof globalThis.__charioxAppDraftCaptureStrict === "function") {
      try {
        const captured = await globalThis.__charioxAppDraftCaptureStrict();
        if (captured?.dirty && captured.key && captured.fields) {
          strictFormDrafts[String(captured.key)] = captured.fields;
        }
      } catch (error) {
        return {
          ok: false,
          hookInstalled: true,
          code: error?.code || "form_draft_commit_failed",
          message: String(error?.message ?? error ?? "Strict form draft commit failed"),
        };
      }
    } else if (typeof globalThis.__charioxAppDraftFlushed === "function") {
      try {
        await globalThis.__charioxAppDraftFlushed();
      } catch (error) {
        return {
          ok: false,
          hookInstalled: true,
          code: "form_draft_flush_failed",
          message: String(error?.message ?? error ?? "Form draft flush failed"),
        };
      }
    }
    const DRAFT_INDEX_KEY = "chariox.cutover.draft-keys.v1";
    const PREF_INDEX_KEY = "chariox.cutover.preference-keys.v1";
    const draftKeyRe = /^chariox\\.(?:[a-z0-9-]+\\.)*(?:form-)?draft(?:[.:].*)?$/i;
    const prefKeyRe = /^(?:(?:chariox\\.ui\\.|ui\\.|app\\.ui\\.)?[a-z0-9_.-]*(?:theme|color[-_]?scheme|dark[-_]?mode|locale|lang|language|sidebar(?:[-_]?width|[-_]?collapsed|[-_]?open)?|panel(?:[-_]?width|[-_]?collapsed|[-_]?open)?|layout|zoom|font[-_]?size|density|collapsed|expanded|sort[-_]?order|view[-_]?mode|prefs?|preferences?|settings?))$/i;
    const draftHintRe = /(?:draft|unsaved|editor|document|workbook|backup|recovery)/i;
    const isOrdinaryPref = (k, v) => {
      if (typeof k !== "string" || typeof v !== "string") return false;
      if (draftHintRe.test(k) || !prefKeyRe.test(k)) return false;
      const trimmed = v.trim();
      if (!trimmed || trimmed.length > 64 || /[\\r\\n]/.test(trimmed)) return false;
      if (trimmed.startsWith("{") || trimmed.startsWith("[")) return false;
      return true;
    };
    const snapshotLocalStorage = () => {
      const snap = new Map();
      const ls = globalThis.localStorage;
      if (!ls) return snap;
      for (let i = 0; i < (ls.length ?? 0); i++) {
        const k = ls.key(i);
        if (typeof k === "string") snap.set(k, ls.getItem(k));
      }
      return snap;
    };
    let beforeLs;
    try {
      beforeLs = snapshotLocalStorage();
    } catch (error) {
      return { ok: false, hookInstalled: true, code: "local_storage_unreadable", message: String(error?.message ?? error) };
    }
    const touchedDuringBeforeUpdate = new Set();
    const ls = globalThis.localStorage;
    const origSetItem = typeof ls?.setItem === "function" ? ls.setItem : null;
    let wrappedSetItem = false;
    if (ls && origSetItem) {
      try {
        ls.setItem = function (k, v) {
          const keyStr = String(k);
          if (keyStr !== DRAFT_INDEX_KEY && keyStr !== PREF_INDEX_KEY) touchedDuringBeforeUpdate.add(keyStr);
          return origSetItem.call(this, k, v);
        };
        wrappedSetItem = true;
      } catch {}
    }
    const viewAgent = globalThis.__charioxViewAgent;
    try {
      if (typeof viewAgent?.prepareCutover === "function") {
        const prep = await viewAgent.prepareCutover(timeoutMs);
        if (!prep || prep.ok !== true) {
          return {
            ok: false,
            hookInstalled: true,
            code: prep?.code || "before_update_failed",
            message: prep?.message || "beforeUpdate handler failed during cutover capture",
          };
        }
      } else if (typeof viewAgent?.prepareUpdate === "function") {
        const prep = await viewAgent.prepareUpdate();
        if (!prep || prep.ok !== true || prep.value?.saved !== true) {
          return {
            ok: false,
            hookInstalled: true,
            code: prep?.code || "before_update_timeout",
            message: prep?.message || "beforeUpdate handler did not settle during cutover capture",
          };
        }
      }
    } finally {
      if (wrappedSetItem) {
        try { ls.setItem = origSetItem; } catch {}
      }
    }
    if (typeof viewAgent?.exportCutoverDraft === "function") {
      const exported = await viewAgent.exportCutoverDraft(reason);
      if (exported && typeof exported === "object") return { hookInstalled: true, ...exported };
    }
    const localDrafts = {};
    try {
      const afterLs = snapshotLocalStorage();
      const indexedDraftKeys = new Set();
      const existingIndexRaw = afterLs.get(DRAFT_INDEX_KEY);
      if (typeof existingIndexRaw === "string" && existingIndexRaw.length > 0) {
        let parsedIndex;
        try {
          parsedIndex = JSON.parse(existingIndexRaw);
        } catch (error) {
          return { ok: false, hookInstalled: true, code: "corrupt_draft_key_index", message: String(error?.message ?? error) };
        }
        if (!Array.isArray(parsedIndex) || parsedIndex.some((entry) => typeof entry !== "string")) {
          return { ok: false, hookInstalled: true, code: "corrupt_draft_key_index", message: "Invalid cutover draft key index" };
        }
        for (const k of parsedIndex) {
          const v = afterLs.get(k);
          if (k !== DRAFT_INDEX_KEY && k !== PREF_INDEX_KEY && typeof v === "string") indexedDraftKeys.add(k);
        }
      }
      const authoritativePrefKeys = new Set();
      const existingPrefRaw = afterLs.get(PREF_INDEX_KEY);
      if (typeof existingPrefRaw === "string" && existingPrefRaw.length > 0) {
        let parsedPrefs;
        try {
          parsedPrefs = JSON.parse(existingPrefRaw);
        } catch (error) {
          return { ok: false, hookInstalled: true, code: "corrupt_preference_key_index", message: String(error?.message ?? error) };
        }
        if (!Array.isArray(parsedPrefs) || parsedPrefs.some((entry) => typeof entry !== "string")) {
          return { ok: false, hookInstalled: true, code: "corrupt_preference_key_index", message: "Invalid cutover preference key index" };
        }
        for (const k of parsedPrefs) {
          if (k !== DRAFT_INDEX_KEY && k !== PREF_INDEX_KEY) authoritativePrefKeys.add(k);
        }
      }
      // Any LocalStorage key written or modified during beforeUpdate (including an intentional
      // empty string "" / "{}" / "null" when clearing an editor) is recorded in the origin's
      // partial draft index so both live capture and cold disk inventory preserve it. Unclassified
      // keys remain preserved unless explicitly listed in chariox.cutover.preference-keys.v1 or
      // matching a scalar UI preference.
      for (const [k, v] of afterLs.entries()) {
        if (k === DRAFT_INDEX_KEY || k === PREF_INDEX_KEY || typeof v !== "string") continue;
        if (touchedDuringBeforeUpdate.has(k) || !beforeLs.has(k) || beforeLs.get(k) !== v) {
          if (!draftKeyRe.test(k)) indexedDraftKeys.add(k);
        }
      }
      if (ls && origSetItem) {
        const sortedIndex = [...indexedDraftKeys].sort();
        const serializedIndex = sortedIndex.length > 0 ? JSON.stringify(sortedIndex) : null;
        if (serializedIndex !== null && serializedIndex !== existingIndexRaw) {
          origSetItem.call(ls, DRAFT_INDEX_KEY, serializedIndex);
        } else if (serializedIndex === null && existingIndexRaw && typeof ls.removeItem === "function") {
          ls.removeItem(DRAFT_INDEX_KEY);
        }
      }
      for (const [k, v] of afterLs.entries()) {
        if (k === DRAFT_INDEX_KEY || k === PREF_INDEX_KEY || typeof v !== "string") continue;
        if (
          draftKeyRe.test(k)
          || indexedDraftKeys.has(k)
          || (!authoritativePrefKeys.has(k) && !isOrdinaryPref(k, v))
        ) {
          Object.defineProperty(localDrafts, k, {
            value: v,
            enumerable: true,
            writable: true,
            configurable: true,
          });
        }
      }
    } catch (error) {
      return { ok: false, hookInstalled: true, code: "local_storage_unreadable", message: String(error?.message ?? error) };
    }
    const formDrafts = { ...strictFormDrafts };
    const appIdbDrafts = {};
    if (typeof globalThis.indexedDB?.open === "function") {
      try {
        const entries = await new Promise((resolve, reject) => {
          const req = globalThis.indexedDB.open("chariox-form-drafts", 1);
          req.onupgradeneeded = () => {
            if (!req.result.objectStoreNames.contains("drafts")) req.result.createObjectStore("drafts");
          };
          req.onerror = () => reject(new Error("IndexedDB form-draft store unreadable"));
          req.onsuccess = () => {
            const db = req.result;
            if (!db.objectStoreNames.contains("drafts")) { db.close?.(); resolve({}); return; }
            const tx = db.transaction("drafts", "readonly");
            const store = tx.objectStore("drafts");
            const out = {};
            const cursorReq = store.openCursor();
            cursorReq.onerror = () => { db.close?.(); reject(new Error("IndexedDB form-draft scan failed")); };
            cursorReq.onsuccess = () => {
              const cursor = cursorReq.result;
              if (!cursor) { db.close?.(); resolve(out); return; }
              const val = cursor.value;
              if (val && typeof val === "object" && Object.keys(val).length > 0) {
                out[String(cursor.key)] = val;
              }
              cursor.continue();
            };
          };
        });
        Object.assign(formDrafts, entries);
      } catch (error) {
        return { ok: false, hookInstalled: true, code: "form_draft_unreadable", message: String(error?.message ?? error) };
      }
      if (typeof globalThis.indexedDB.databases === "function") {
        try {
          const bytesToBase64 = (bytes) => {
            let bin = "";
            for (let i = 0; i < bytes.length; i += 0x8000) {
              bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
            }
            return btoa(bin);
          };
          const encodeIdbKey = (key) => {
            if (typeof key === "string") return "str:" + JSON.stringify(key);
            if (typeof key === "number") return "num:" + (Object.is(key, -0) ? "-0" : String(key));
            if (key instanceof Date) return "date:" + String(key.getTime());
            if (Array.isArray(key)) return "arr:[" + key.map(encodeIdbKey).join(",") + "]";
            if (ArrayBuffer.isView(key)) {
              const u8 = new Uint8Array(key.buffer, key.byteOffset, key.byteLength);
              return "bin:" + bytesToBase64(u8);
            }
            if (key instanceof ArrayBuffer) return "bin:" + bytesToBase64(new Uint8Array(key));
            throw new Error("unsupported IndexedDB key type: " + Object.prototype.toString.call(key));
          };
          const isTopLevelEmpty = (val) => {
            if (val === null || val === undefined || val === "") return true;
            if (typeof val !== "object") return false;
            if (typeof Blob !== "undefined" && val instanceof Blob) {
              const isFile = typeof File !== "undefined" && val instanceof File;
              return val.size === 0 && !val.type && !isFile;
            }
            if (val instanceof Map || val instanceof Set) return val.size === 0;
            if (Array.isArray(val)) return val.length === 0 && Object.keys(val).length === 0;
            if (ArrayBuffer.isView(val)) return val.byteLength === 0 && val.buffer.byteLength === 0;
            if (val instanceof ArrayBuffer) return val.byteLength === 0;
            const proto = Object.getPrototypeOf(val);
            if (proto === Object.prototype || proto === null) return Object.keys(val).length === 0;
            return false;
          };
          const collectIdbRefCounts = (root) => {
            const counts = new Map();
            const walk = (val) => {
              if (val === null || val === undefined || typeof val !== "object") return;
              const prev = counts.get(val) ?? 0;
              counts.set(val, prev + 1);
              if (prev > 0) return;
              if (ArrayBuffer.isView(val)) {
                walk(val.buffer);
              } else if (val instanceof Map) {
                for (const [mk, mv] of val.entries()) { walk(mk); walk(mv); }
              } else if (val instanceof Set) {
                for (const sv of val.values()) walk(sv);
              } else if (Array.isArray(val)) {
                for (const k of Object.keys(val)) walk(val[k]);
              } else if (
                !(typeof Blob !== "undefined" && val instanceof Blob)
                && !(val instanceof Date)
                && !(val instanceof RegExp)
                && !(val instanceof ArrayBuffer)
              ) {
                const proto = Object.getPrototypeOf(val);
                if (proto === Object.prototype || proto === null) {
                  for (const k of Object.keys(val)) walk(val[k]);
                }
              }
            };
            walk(root);
            return counts;
          };
          const encodeIdbRecord = async (root) => {
            const refCounts = collectIdbRefCounts(root);
            const assignedIds = new Map();
            let nextRefId = 1;
            const encode = async (val) => {
              if (val === undefined) return { __type: "Undefined" };
              if (val === null) return null;
              if (typeof val === "boolean" || typeof val === "string") return val;
              if (typeof val === "number") {
                if (Number.isNaN(val)) return { __type: "Number", value: "NaN" };
                if (!Number.isFinite(val)) return { __type: "Number", value: val > 0 ? "Infinity" : "-Infinity" };
                if (Object.is(val, -0)) return { __type: "Number", value: "-0" };
                return val;
              }
              if (typeof val === "bigint") return { __type: "BigInt", value: val.toString() };
              if (typeof val !== "object") {
                throw new Error("unrecoverable IndexedDB value type: " + typeof val);
              }
              if (assignedIds.has(val)) {
                return { __type: "Ref", id: assignedIds.get(val) };
              }
              const sharedId = (refCounts.get(val) ?? 0) > 1 ? nextRefId++ : null;
              if (sharedId !== null) assignedIds.set(val, sharedId);
              const wrap = (body) => (sharedId !== null ? { __type: "Def", id: sharedId, value: body } : body);
              if (typeof Blob !== "undefined" && val instanceof Blob) {
                const bytes = new Uint8Array(await val.arrayBuffer());
                const isFile = typeof File !== "undefined" && val instanceof File;
                return wrap({
                  __type: isFile ? "File" : "Blob",
                  type: val.type || "",
                  ...(isFile ? { name: val.name, lastModified: val.lastModified } : {}),
                  bytesBase64: bytesToBase64(bytes),
                });
              }
              if (val instanceof Map) {
                const entries = [];
                for (const [mk, mv] of val.entries()) {
                  entries.push([await encode(mk), await encode(mv)]);
                }
                return wrap({ __type: "Map", entries });
              }
              if (val instanceof Set) {
                const values = [];
                for (const sv of val.values()) values.push(await encode(sv));
                return wrap({ __type: "Set", values });
              }
              if (val instanceof Date) return wrap({ __type: "Date", iso: val.toISOString(), ms: val.getTime() });
              if (val instanceof RegExp) return wrap({ __type: "RegExp", source: val.source, flags: val.flags });
              if (ArrayBuffer.isView(val)) {
                return wrap({
                  __type: val.constructor?.name || "TypedArray",
                  buffer: await encode(val.buffer),
                  byteOffset: val.byteOffset,
                  byteLength: val.byteLength,
                });
              }
              if (val instanceof ArrayBuffer) {
                const bytes = new Uint8Array(val);
                return wrap({ __type: "ArrayBuffer", bytesBase64: bytesToBase64(bytes) });
              }
              if (Array.isArray(val)) {
                const ownKeys = Object.keys(val);
                const elements = [];
                const properties = [];
                for (const k of ownKeys) {
                  const idx = Number(k);
                  if (Number.isInteger(idx) && idx >= 0 && idx < val.length && String(idx) === k) {
                    elements.push([idx, await encode(val[idx])]);
                  } else {
                    properties.push([k, await encode(val[k])]);
                  }
                }
                const hasHole = elements.length !== val.length;
                if (hasHole || properties.length > 0) {
                  return wrap({ __type: "Array", length: val.length, elements, properties });
                }
                return wrap(elements.map(([, v]) => v));
              }
              const proto = Object.getPrototypeOf(val);
              if (proto === Object.prototype || proto === null) {
                const keys = Object.keys(val);
                if (
                  Object.prototype.hasOwnProperty.call(val, "__type")
                  || Object.prototype.hasOwnProperty.call(val, "__proto__")
                ) {
                  const entries = [];
                  for (const k of keys) entries.push([k, await encode(val[k])]);
                  return wrap({ __type: "Object", entries });
                }
                const out = {};
                for (const k of keys) {
                  Object.defineProperty(out, k, {
                    value: await encode(val[k]),
                    enumerable: true,
                    writable: true,
                    configurable: true,
                  });
                }
                return wrap(out);
              }
              throw new Error("unrecoverable structured-clone type: " + Object.prototype.toString.call(val));
            };
            return encode(root);
          };
          const defineOwn = (obj, k, v) => {
            Object.defineProperty(obj, k, {
              value: v,
              enumerable: true,
              writable: true,
              configurable: true,
            });
          };
          const dbs = await globalThis.indexedDB.databases();
          for (const info of dbs ?? []) {
            if (typeof info?.name !== "string") continue;
            const dbName = info.name;
            if (dbName === "chariox-form-drafts") continue;
            // Collect raw (key, value) pairs synchronously inside the readonly transaction
            // using a Map (never plain object assignment) so database/store names including
            // "__proto__" and "" are preserved without prototype mutation.
            const rawStores = await new Promise((resolve, reject) => {
              const req = globalThis.indexedDB.open(dbName);
              req.onerror = () => reject(new Error("IndexedDB database unreadable: " + dbName));
              req.onsuccess = () => {
                const db = req.result;
                const storeNames = Array.from(db.objectStoreNames ?? []).sort();
                if (storeNames.length === 0) { db.close?.(); resolve(new Map()); return; }
                const tx = db.transaction(storeNames, "readonly");
                const storesOut = new Map();
                let remaining = storeNames.length;
                let failed = false;
                tx.onerror = () => { if (!failed) { failed = true; db.close?.(); reject(new Error("IndexedDB transaction failed: " + dbName)); } };
                for (const storeName of storeNames) {
                  const store = tx.objectStore(storeName);
                  const pairs = [];
                  const cursorReq = store.openCursor();
                  cursorReq.onerror = () => { if (!failed) { failed = true; db.close?.(); reject(new Error("IndexedDB scan failed: " + dbName + "/" + storeName)); } };
                  cursorReq.onsuccess = () => {
                    if (failed) return;
                    const cursor = cursorReq.result;
                    if (!cursor) {
                      if (pairs.length > 0) storesOut.set(storeName, pairs);
                      remaining -= 1;
                      if (remaining === 0) { db.close?.(); resolve(storesOut); }
                      return;
                    }
                    pairs.push([cursor.key, cursor.value]);
                    cursor.continue();
                  };
                }
              };
            });
            const dbDump = {};
            for (const [storeName, pairs] of rawStores.entries()) {
              const records = {};
              for (const [rawKey, rawVal] of pairs) {
                if (isTopLevelEmpty(rawVal)) continue;
                const encoded = await encodeIdbRecord(rawVal);
                defineOwn(records, encodeIdbKey(rawKey), encoded);
              }
              if (Object.keys(records).length > 0) defineOwn(dbDump, storeName, records);
            }
            if (Object.keys(dbDump).length > 0) defineOwn(appIdbDrafts, dbName, dbDump);
          }
        } catch (error) {
          return { ok: false, hookInstalled: true, code: "app_idb_unreadable", message: String(error?.message ?? error) };
        }
      }
    }
    const localKeys = Object.keys(localDrafts).sort();
    const formKeys = Object.keys(formDrafts).sort();
    const appIdbKeys = Object.keys(appIdbDrafts).sort();
    if (localKeys.length > 0 || formKeys.length > 0 || appIdbKeys.length > 0) {
      const storageKey = localKeys[0] ?? formKeys[0] ?? ("indexeddb:" + appIdbKeys[0]);
      const payload = { localStorage: localDrafts, formDrafts };
      if (appIdbKeys.length > 0) payload.indexedDB = appIdbDrafts;
      return {
        ok: true,
        hookInstalled: true,
        dirty: true,
        entityId: storageKey === "" ? "localstorage:empty-key" : storageKey,
        storageKey,
        payload,
      };
    }
    return { ok: true, hookInstalled: true, dirty: false };
  } });
})();`;

// prepareUpdate waits at most 5 s; this covers the page's answer on top of it.
const UPDATE_SAFE_POINT_MS = 6000;
const INLINE_SCRIPT_BLOCKED = "The view has no actions because its page uses an inline script, which views do not run. Put the script in a file, load it with <script src>, and reinstall the App.";

function invalid(message) {
  return new BrowserControllerError("invalid_request", message);
}

export function appOrigin(label) {
  if (typeof label !== "string" || !/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(label)) {
    throw invalid("App origin label must be a lowercase DNS label");
  }
  return `https://app.${label}${APP_ORIGIN_SUFFIX}`;
}

function assets(raw, entry) {
  if (!Array.isArray(raw) || raw.length === 0 || raw.length > MAX_ASSETS) throw invalid("invalid App assets");
  let total = 0;
  const map = new Map();
  for (const asset of raw) {
    if (typeof asset?.path !== "string" || !/^[A-Za-z0-9._/-]{1,512}$/.test(asset.path)
      || asset.path.split("/").some((part) => part === "" || part === "." || part === "..")
      || typeof asset.content_type !== "string" || typeof asset.body_base64 !== "string") {
      throw invalid("invalid App asset");
    }
    total += Buffer.byteLength(asset.body_base64, "base64");
    if (total > MAX_ASSET_BYTES) throw invalid("App assets exceed their size limit");
    map.set(asset.path, { contentType: asset.content_type, body: asset.body_base64 });
  }
  if (!map.has(entry)) throw invalid("App entry is not an asset");
  return map;
}

// One `__charioxViewAgent` call as a page expression. Every value is JSON, so
// nothing the kernel sends is ever code.
function agentCall(params, token) {
  if (typeof params.agent !== "string" || !AGENT_ID.test(params.agent)) throw invalid("invalid acting agent");
  const deadline = params.deadline_ms ?? AGENT_DEADLINE_MS;
  if (!Number.isSafeInteger(deadline) || deadline < 1 || deadline > AGENT_MAX_DEADLINE_MS) throw invalid("invalid deadline");
  const call = (method, args, answer = "answer") => `(async () => {
    if (typeof document !== "undefined" && document.readyState === "loading") {
      await new Promise(resolve => document.addEventListener("DOMContentLoaded", resolve, { once: true }));
    }
    const view = globalThis.__charioxViewAgent;
    if (!view) return { ok: false, code: "view_unavailable", message: "The view has not loaded the Chariox bridge" };
    const answer = await view.${method}(${args.map((arg) => JSON.stringify(arg)).join(", ")});
    return ${answer}; })()`;
  let expression;
  if (params.call === "state") {
    expression = call("state", []);
  } else if (params.call === "registrations") {
    // The only call that answers with a bare list. With no action registered,
    // a refused inline script is the likely cause, and the person can fix it.
    expression = call("registrations", [], `answer.length === 0 && view.inlineScriptBlocked()
      ? { ok: false, code: "action_not_registered", message: ${JSON.stringify(INLINE_SCRIPT_BLOCKED)} }
      : { ok: true, value: answer }`);
  } else if (params.call === "invoke" || params.call === "prepare_confirmation") {
    if (typeof params.name !== "string" || !AGENT_NAME.test(params.name)) throw invalid("invalid action name");
    const input = params.input ?? {};
    if (typeof input !== "object" || input === null || Array.isArray(input)
      || Buffer.byteLength(JSON.stringify(input)) > MAX_CALL_BYTES) throw invalid("invalid action input");
    expression = params.call === "invoke" ? call("invoke", [params.name, input, token]) : call("prepareConfirmation", [params.name, input]);
  } else if (params.call === "clear_confirmation") {
    expression = call("clearConfirmation", []);
  } else if (params.call === "changes") {
    const since = params.since ?? 0;
    const wait = params.wait_ms ?? 0;
    if (!Number.isSafeInteger(since) || since < 0 || !Number.isSafeInteger(wait) || wait < 0 || wait > AGENT_MAX_WAIT_MS) {
      throw invalid("invalid change cursor");
    }
    expression = call("changes", [since, wait]);
  } else {
    throw invalid("unknown view agent call");
  }
  return { agent: params.agent, expression, deadline, runsAppCode: ["invoke", "state", "prepare_confirmation"].includes(params.call) };
}

export class AppTabs {
  // MP-08/MP-10/MP-11: only managed App pages have draft state. Finish a
  // captured edit's disk commit before showing it as recoverable to viewers.
  async flushDrafts(targetId) {
    const entry = [...this.apps].find(([, app]) => app.targetId === targetId);
    if (!entry) return;
    const [sessionId] = entry;
    const reply = await this.connection.send('Runtime.evaluate', {
      expression: 'globalThis.__charioxAppDraftFlushed?.() ?? true', awaitPromise: true, returnByValue: true,
    }, sessionId);
    if (reply.exceptionDetails || reply.result?.value !== true) throw new Error('App draft commit unavailable');
    return true;
  }

  constructor(browser, { restoreGraceMs = 30_000, windowMode = "fullscreen", idleMs = appViewIdleMs(), now = () => performance.now(), cutover = {}, navigationCommitTimeoutMs = 15_000 } = {}) {
    this.windowMode = windowMode;
    this.idleMs = idleMs;
    this.now = now;
    this.browser = browser;
    // Every new CDP connection sweeps App Tabs, even when no App command
    // arrives: interception ends with the old connection.
    browser.onConnected = (connection) => this.reconcile(connection).catch(() => {});
    this.apps = new Map(); // sessionId -> app
    this.calls = [];
    this.callWaiters = new Set();
    this.connection = null;
    this.unsubscribe = null;
    this.fullscreenMaintenance = null;
    this.nextFullscreenCheck = 0;
    this.restoreGraceMs = restoreGraceMs;
    this.orphanRestores = new Map();
    this.navigationCommitTimeoutMs = navigationCommitTimeoutMs;
    this.pendingNavigationCommits = new Map(); // sessionId -> { timer, previous, app }
    this.cutover = new AppCutoverBarrier(cutover);
  }

  beginNavigationCommitWaiter(sessionId, app, { previousDocument = app.document ?? null, kind = "navigate" } = {}) {
    this.cancelNavigationCommitWaiter(sessionId, new BrowserControllerError("app_navigation_superseded", "App Tab navigation superseded"));
    let resolveCommit, rejectCommit;
    const promise = new Promise((resolve, reject) => {
      resolveCommit = resolve;
      rejectCommit = reject;
    });
    // Attach a no-op rejection handler at creation so Target.detachedFromTarget arriving
    // before CDP acknowledges Page.navigate/Page.reload never triggers unhandledRejection.
    promise.catch(() => {});
    const waiter = {
      app,
      kind,
      previousDocument,
      expectedFrameId: null,
      expectedLoaderId: null,
      seenFrames: [],
      settled: false,
      timer: null,
      resolve: (frame) => {
        if (waiter.settled) return;
        waiter.settled = true;
        clearTimeout(waiter.timer);
        if (this.pendingNavigationCommits.get(sessionId) === waiter) {
          this.pendingNavigationCommits.delete(sessionId);
        }
        resolveCommit(frame);
      },
      reject: (error) => {
        if (waiter.settled) return;
        waiter.settled = true;
        clearTimeout(waiter.timer);
        if (this.pendingNavigationCommits.get(sessionId) === waiter) {
          this.pendingNavigationCommits.delete(sessionId);
        }
        rejectCommit(error);
      },
      matches(frame) {
        if (!frame || frame.parentId) return false;
        if (waiter.expectedFrameId && frame.id && frame.id !== waiter.expectedFrameId) return false;
        if (waiter.expectedLoaderId) {
          return frame.loaderId === waiter.expectedLoaderId;
        }
        if (waiter.previousDocument && frame.loaderId) {
          return frame.loaderId !== waiter.previousDocument;
        }
        return true;
      },
      bindReply(reply) {
        if (reply?.frameId) waiter.expectedFrameId = reply.frameId;
        if (reply?.loaderId) waiter.expectedLoaderId = reply.loaderId;
        for (const frame of waiter.seenFrames) {
          if (waiter.matches(frame)) {
            waiter.resolve(frame);
            return;
          }
        }
      },
      observe(frame) {
        if (!frame || frame.parentId) return false;
        waiter.seenFrames.push(frame);
        // Only resolve once bindReply has run (or when reload expects any fresh top-level loaderId).
        if (waiter.replyBound && waiter.matches(frame)) {
          waiter.resolve(frame);
          return true;
        }
        return false;
      },
      replyBound: false,
      promise,
    };
    waiter.timer = setTimeout(() => {
      waiter.reject(new BrowserControllerError(
        kind === "reload" ? "app_reload_commit_timeout" : "app_navigation_commit_timeout",
        `App Tab ${kind} did not commit the expected top-level document within ${this.navigationCommitTimeoutMs}ms`,
      ));
    }, this.navigationCommitTimeoutMs);
    waiter.timer.unref?.();
    this.pendingNavigationCommits.set(sessionId, waiter);
    return waiter;
  }

  cancelNavigationCommitWaiter(sessionId, error = null) {
    const existing = this.pendingNavigationCommits.get(sessionId);
    if (!existing) return;
    if (error) {
      existing.reject(error);
      return;
    }
    clearTimeout(existing.timer);
    this.pendingNavigationCommits.delete(sessionId);
    existing.settled = true;
  }

  async beginCutover(params = {}) {
    return this.cutover.begin(this, params);
  }

  async resolveCutoverItem(params) {
    return this.cutover.resolveItem(params, this);
  }

  verifyCutover(params = {}) {
    return this.cutover.verify(this, params);
  }

  async abortCutover(params = {}) {
    return this.cutover.abort(this, params);
  }

  noteActivity(targetId) {
    const app = [...this.apps.values()].find(open => open.targetId === targetId);
    if (app) app.lastActivity = this.now();
  }

  // One agent handler runs per view. Deadlines return to the caller while the
  // page keeps running, so its invocation remains active until CDP settles.
  async agent(params) {
    await this.reconcile();
    const entry = [...this.apps.entries()].find(([, app]) => app.targetId === params?.target_id);
    if (!entry) throw invalid("unknown App tab");
    const [sessionId, app] = entry;
    if (app.retiring) return { ok: false, code: "view_retired", message: "The idle view closed; read the catalog to open a fresh view" };
    this.cutover.assertMutationAllowed(app.targetId, { kind: "agent", method: params.call });
    app.lastActivity = this.now();
    const token = randomUUID();
    const { agent, expression, deadline, runsAppCode } = agentCall(params, token);
    // Reading the change log or the registrations runs no App code: it neither
    // attributes the Tab to the agent nor waits for a running handler.
    if (runsAppCode && app.agentRunning) {
      return { ok: false, code: "view_busy", message: "An earlier action in this view is still running; retry when it has finished" };
    }
    if (params.call === "invoke") app.invocation = { token, actor: { kind: "agent", id: agent }, document: app.document };
    const connection = this.connection;
    app.agentCalls = (app.agentCalls ?? 0) + 1;
    const running = connection.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true }, sessionId, { timeoutMs: null })
      .finally(() => {
        app.agentCalls--;
        app.lastActivity = this.now();
        if (app.agentRunning === running) {
          app.agentRunning = null;
          app.invocation = null;
        }
      });
    if (runsAppCode) app.agentRunning = running;
    let timer;
    const late = new Promise((resolve) => {
      timer = setTimeout(() => resolve("late"), deadline);
      timer.unref?.();
    });
    try {
      const reply = await Promise.race([running, late]);
      if (reply === "late") return { ok: false, code: "deadline", message: `The action did not finish within ${deadline} ms` };
      if (reply.exceptionDetails) return { ok: false, code: "view_error", message: String(reply.exceptionDetails.exception?.description ?? reply.exceptionDetails.text).slice(0, 1024) };
      const answer = reply.result?.value;
      if (typeof answer?.ok !== "boolean") return { ok: false, code: "view_error", message: "The view answered in an unknown shape" };
      return answer;
    } catch {
      // The document went away mid-call (reload, navigation, closed Tab).
      return { ok: false, code: "view_reloaded", message: "The view reloaded while the action ran" };
    } finally {
      clearTimeout(timer);
    }
  }

  // Browser input returns at its CDP acknowledgement. Any registered handler
  // it started owns the caller until settlement, just like a typed invocation.
  async input(app, agent, dispatch) {
    if (typeof agent !== 'string' || !AGENT_ID.test(agent)) throw invalid("invalid input agent");
    this.cutover.assertMutationAllowed(app.targetId, { kind: "input", method: "input" });
    if (app.agentRunning) throw new BrowserControllerError("view_busy", "An earlier action in this view is still running; retry when it has finished");
    const sessionId = [...this.apps].find(([, open]) => open === app)?.[0];
    if (!sessionId) throw invalid("unknown App tab");
    const token = randomUUID();
    const timestamp = Math.max(Math.ceil(Date.now() / 1000) + 86400, (this.inputTimestamp ?? 0) + 1);
    this.inputTimestamp = timestamp;
    const invocation = { token, actor: { kind: "agent", id: agent }, document: app.document };
    app.invocation = invocation;
    let finish;
    const dispatched = new Promise(resolve => { finish = resolve; });
    const connection = this.connection;
    const running = dispatched.then(() => connection.send("Runtime.evaluate", {
      expression: `globalThis.__charioxViewInput?.end(${JSON.stringify(token)})`, awaitPromise: true, returnByValue: true,
    }, sessionId, { timeoutMs: null })).finally(() => {
      if (app.invocation === invocation) app.invocation = null;
      if (app.agentRunning === running) app.agentRunning = null;
    });
    running.catch(() => {}); // Navigation retires the old document's input.
    app.agentRunning = running;
    try {
      const reply = await connection.send("Runtime.evaluate", {
        expression: `globalThis.__charioxViewInput.begin(${JSON.stringify(token)},${timestamp})`, returnByValue: true,
      }, sessionId);
      if (reply.exceptionDetails) throw invalid("App input caller unavailable; reopen the App");
      return await dispatch(timestamp, token);
    } finally { finish(); }
  }

  async inspect(params) {
    const entry = [...this.apps].find(([, app]) => app.targetId === params?.target_id);
    if (!entry || !entry[1].ready || !entry[1].document) throw new BrowserControllerError('app_view_not_ready', 'Reload the App view before inspecting it');
    const [sessionId, app] = entry;
    const document = app.document;
    const reply = await this.connection.send('Runtime.evaluate', {
      expression: '(async () => { try { return {ok:true,value:await globalThis.__charioxViewAgent.inspect()} } catch (error) { return {ok:false,code:error?.code} } })()', awaitPromise: true, returnByValue: true,
    }, sessionId);
    if (this.apps.get(sessionId) !== app || app.document !== document || !app.ready) throw new BrowserControllerError('app_view_changed', 'The App view changed during inspection; retry');
    if (reply.exceptionDetails || !reply.result?.value) throw new BrowserControllerError('app_view_inspection_failed', 'The App view could not be inspected; reload it and retry');
    const result = reply.result.value;
    if (result.ok !== true) {
      if (result.code === 'coverage_too_large') throw new BrowserControllerError('app_view_coverage_too_large', 'The App has more than 512 visible controls; ask its developer to reduce the inspected view');
      if (result.code === 'inspection_too_large') throw new BrowserControllerError('app_view_inspection_too_large', 'The App inspection exceeds 256 KiB; ask its developer to reduce the declarations or state');
      throw new BrowserControllerError('app_view_inspection_failed', 'The App view could not be inspected; reload it and retry');
    }
    return result.value;
  }

  async open(params) {
    return this.cutover.trackOpen(async () => {
    const origin = appOrigin(params?.origin_label);
    if (typeof params?.installation_id !== "string" || !params.installation_id) throw invalid("missing installation");
    if (params.instance_id != null && (typeof params.instance_id !== "string"
      || !/^[a-zA-Z0-9_-]{1,128}$/.test(params.instance_id))) throw invalid("invalid App instance");
    const instanceId = params.instance_id ?? null;
    const entry = params.entry ?? "index.html";
    const projection = params.projection ?? { kind: "human" };
    if (!projection || !["human", "agent"].includes(projection.kind)
      || (projection.kind === "agent" && (typeof projection.agent !== "string" || !AGENT_ID.test(projection.agent)))) {
      throw invalid("invalid App projection");
    }
    const background = projection.kind === "agent";
    const app = { installation: params.installation_id, instanceId, origin, entry, assets: assets(params.assets, entry), page: params.page ?? null, background, lastActivity: this.now() };
    const connection = await this.browser.ensureConnection();
    this.listen(connection);
    // One shared App Tab per Room and installation: opening it again (another
    // terminal, or a kernel that restarted) shows that Tab with the current
    // assets instead of a second one. User-domain instance keys keep distinct tabs.
    const shown = [...this.apps.entries()].find(([, open]) => open.installation === app.installation && open.origin === origin && open.instanceId === instanceId);
    if (shown) {
      const [sessionId, open] = shown;
      if (open.retiring) {
        await open.retiring.catch(() => {});
        return this.open(params);
      }
      open.lastActivity = this.now();
      open.background = open.background && app.background;
      const changed = open.entry !== entry || open.assets.size !== app.assets.size
        || [...app.assets].some(([name, value]) => open.assets.get(name)?.contentType !== value.contentType || open.assets.get(name)?.body !== value.body);
      const metrics = this.browser.appMetrics?.(app.page);
      if (metrics) await connection.send("Emulation.setDeviceMetricsOverride", metrics, sessionId).catch(() => {});
      if (!app.background) {
        await connection.send("Target.activateTarget", { targetId: open.targetId });
        await this.fullscreen(connection, open.targetId).catch(() => false);
      }
      // MP-08/MP-10: an unchanged Open only focuses the existing editor.
      // Verified asset changes fence and copy the outgoing draft before navigating.
      if (changed) {
        const previous = { entry: open.entry, assets: open.assets, page: open.page, ready: open.ready };
        await this.cutover.protectOutgoingDocument(this, sessionId, open, { reason: "navigate" });
        Object.assign(open, { entry, assets: app.assets, page: app.page, ready: false });
        const waiter = this.beginNavigationCommitWaiter(sessionId, open, {
          previousDocument: open.document ?? null,
          kind: "navigate",
        });
        try {
          const navReply = await connection.send("Page.navigate", { url: `${origin}/` }, sessionId);
          if (navReply?.errorText) {
            throw new BrowserControllerError("app_navigation_failed", `App Tab navigation failed: ${navReply.errorText}`);
          }
          waiter.replyBound = true;
          waiter.bindReply(navReply);
          await waiter.promise;
          open.ready = true;
        } catch (error) {
          this.cancelNavigationCommitWaiter(sessionId);
          Object.assign(open, previous);
          await this.cutover.releaseOutgoingFence(this, sessionId, open);
          throw error;
        }
      } else {
        open.page = app.page;
      }
      return { target_id: open.targetId, origin };
    }
    // Room App pages share desktop coordinates with the trusted panel.
    // User-domain Apps stay in the native tabbed window for region capture.
    // A restored placeholder has no App script or authority. Only an Open
    // with kernel-verified assets can adopt it, matching the exact origin.
    const { targetInfos = [] } = await connection.send("Target.getTargets", {});
    const restored = instanceId === null
      ? targetInfos.find(target => target.type === "page" && placeholderOrigin(target.url) === origin)
      : undefined;
    const { targetId } = restored ?? await connection.send("Target.createTarget", { url: "about:blank", newWindow: this.windowMode === "fullscreen", ...(app.background ? { background: true } : {}) });
    clearTimeout(this.orphanRestores.get(targetId)?.timer);
    this.orphanRestores.delete(targetId);
    const sessionId = await this.browser.ensureTargetSession(connection, targetId);
    const opening = { ...app, targetId, document: null, pending: new Set(), invocation: null, ready: false };
    this.apps.set(sessionId, opening);
    try {
      if (!app.background) {
        if (restored) await connection.send("Target.activateTarget", { targetId });
        await this.fullscreen(connection, targetId);
      }
      const metrics = this.browser.appMetrics?.(app.page);
      if (metrics) await connection.send("Emulation.setDeviceMetricsOverride", metrics, sessionId);
      await connection.send("Fetch.enable", { patterns: [{ urlPattern: "*", requestStage: "Request" }] }, sessionId);
      await connection.send("Runtime.addBinding", { name: BINDING }, sessionId);
      await connection.send("Page.addScriptToEvaluateOnNewDocument", { source: BRIDGE_SOURCE }, sessionId);
      await connection.send("Page.navigate", { url: `${origin}/` }, sessionId);
      opening.ready = true;
    } catch (error) {
      this.apps.delete(sessionId);
      await this.browser.closePageTarget(connection, targetId).catch(() => {});
      throw error;
    }
    return { target_id: targetId, origin };
    });
  }

  async close(params) {
    await this.reconcile();
    const entry = [...this.apps.entries()].find(([, app]) => app.targetId === params?.target_id);
    if (!entry) throw invalid("unknown App tab");
    const [sessionId, app] = entry;
    await this.browser.closePageTarget(this.connection, app.targetId);
    this.apps.delete(sessionId);
    this.calls = this.calls.filter(call => call.target_id !== app.targetId);
    this.wakeCalls();
    return { closed: true };
  }

  // An update (or a kernel restart) rebinds an open view: serve the current
  // generation's assets and reload the page. Pre-dispatch protection fences
  // the outgoing document read-only, settles in-flight mutations, and durably
  // copies any unsaved draft before Page.reload (aborting reload on failure).
  async reload(params) {
    await this.reconcile();
    const entry = [...this.apps.entries()].find(([, app]) => app.targetId === params?.target_id);
    if (!entry) throw invalid("unknown App tab");
    const [sessionId, app] = entry;
    this.cutover.assertMutationAllowed(app.targetId, { kind: "reload", method: "reload" });
    const next = params.entry ?? "index.html";
    const nextAssets = assets(params.assets, next);
    const previous = { entry: app.entry, assets: app.assets, ready: app.ready };
    // Fence read-only, run registered beforeUpdate handlers, flush form drafts,
    // and durably commit any outgoing draft before replacing assets and reloading.
    await this.cutover.protectOutgoingDocument(this, sessionId, app, { reason: "reload" });
    app.assets = nextAssets;
    app.entry = next;
    // Calls the old page queued are not the new page's: its promises go with it.
    this.calls = this.calls.filter((call) => call.target_id !== app.targetId);
    const waiter = this.beginNavigationCommitWaiter(sessionId, app, {
      previousDocument: app.document ?? null,
      kind: "reload",
    });
    try {
      const reloadReply = await this.connection.send("Page.reload", { ignoreCache: true }, sessionId);
      if (reloadReply?.errorText) {
        throw new BrowserControllerError("app_reload_failed", `App Tab reload failed: ${reloadReply.errorText}`);
      }
      waiter.replyBound = true;
      waiter.bindReply(reloadReply);
      await waiter.promise;
    } catch (error) {
      this.cancelNavigationCommitWaiter(sessionId);
      Object.assign(app, previous);
      await this.cutover.releaseOutgoingFence(this, sessionId, app);
      throw error;
    }
    return { target_id: app.targetId };
  }

  // The kernel resized the page beside its panel (moved, minimized, hidden).
  async layout(params) {
    await this.reconcile();
    const entry = [...this.apps.entries()].find(([, app]) => app.targetId === params?.target_id);
    if (!entry) throw invalid("unknown App tab");
    const [sessionId, app] = entry;
    app.page = params.page ?? null;
    const metrics = this.browser.appMetrics?.(app.page);
    if (metrics) await this.connection.send("Emulation.setDeviceMetricsOverride", metrics, sessionId);
    return { target_id: app.targetId };
  }

  listen(connection) {
    if (this.connection === connection) return;
    this.unsubscribe?.();
    for (const restore of this.orphanRestores.values()) clearTimeout(restore.timer);
    this.apps.clear();
    this.calls = [];
    this.wakeCalls();
    this.swept = false;
    this.nextFullscreenCheck = 0;
    this.connection = connection;
    this.unsubscribe = connection.subscribe((message) => {
      void this.handle(connection, message).catch(() => {});
    });
  }

  async handle(connection, message) {
    if (this.connection !== connection) return;
    if (["Target.targetCreated", "Target.targetInfoChanged"].includes(message?.method)
      && placeholderOrigin(message.params?.targetInfo?.url)) {
      // Chromium can finish restoring targets after the initial CDP sweep.
      // Sweep this event's connection: it may still be the opening one.
      this.swept = false;
      await this.reconcile(connection);
    }
    if (message?.method === "Target.targetCreated") {
      const opener = message.params?.targetInfo?.openerId;
      if (opener && [...this.apps.values()].some((app) => app.targetId === opener)) {
        await this.browser.closePageTarget(connection, message.params.targetInfo.targetId);
      }
      return;
    }
    if (message?.method === "Target.detachedFromTarget") {
      this.cancelNavigationCommitWaiter(
        message.params?.sessionId,
        new BrowserControllerError("app_target_detached", "App Tab closed before navigation committed"),
      );
      const detached = this.apps.get(message.params?.sessionId);
      this.apps.delete(message.params?.sessionId);
      this.cutover.onTargetDetached(detached);
      if (!this.apps.size) this.wakeCalls();
      return;
    }
    const app = this.apps.get(message?.sessionId);
    if (!app) return;
    if (message.method === "Page.frameNavigated" && !message.params?.frame?.parentId) {
      const frame = message.params?.frame ?? {};
      const pendingWaiter = this.pendingNavigationCommits.get(message.sessionId);
      if (pendingWaiter) {
        pendingWaiter.observe(frame);
      }
      app.document = frame.loaderId ?? null;
      app.pending.clear();
      app.pendingSaveCalls?.clear();
      app.stagedFileWrites?.clear();
      app.agentRunning = null;
      app.invocation = null;
      this.cutover.onFrameNavigated(app.targetId, app.document);
    } else if (message.method === "Fetch.requestPaused") {
      await this.fulfill(connection, message.sessionId, app, message.params);
    } else if (message.method === "Runtime.bindingCalled" && message.params?.name === BINDING) {
      await this.enqueueCall(app, message.params.payload, message.sessionId);
    }
  }

  async fulfill(connection, sessionId, app, { requestId, request }) {
    let url;
    try { url = new URL(request?.url); } catch { url = null; }
    if (!url || url.origin !== app.origin || request.method !== "GET") {
      await connection.send("Fetch.failRequest", { requestId, errorReason: "BlockedByClient" }, sessionId);
      return;
    }
    let path = null;
    try {
      path = url.pathname === "/" ? app.entry : decodeURIComponent(url.pathname.slice(1));
    } catch {}

    const asset = path === null ? undefined : app.assets.get(path);
    const headers = [
      { name: "Content-Security-Policy", value: APP_CSP },
      { name: "Permissions-Policy", value: APP_PERMISSIONS_POLICY },
      { name: "X-Content-Type-Options", value: "nosniff" },
      { name: "Cache-Control", value: "no-store" },
      { name: "Referrer-Policy", value: "no-referrer" },
      { name: "X-DNS-Prefetch-Control", value: "off" },
    ];
    await connection.send("Fetch.fulfillRequest", asset
      ? { requestId, responseCode: 200, responseHeaders: [{ name: "Content-Type", value: asset.contentType }, ...headers], body: asset.body }
      : { requestId, responseCode: 404, responseHeaders: headers, body: "" }, sessionId);
  }

  async enqueueCall(app, payload, sessionId) {
    if (typeof payload !== "string" || payload.length > MAX_CALL_BYTES) return;
    let call;
    try { call = JSON.parse(payload); } catch { return; }
    if (typeof call?.id !== "string" || typeof call.method !== "string" || call.method.length > 128) return;
    const scoped = call.id.startsWith("invocation:");
    const invocation = app.invocation;
    // Resolve the document before admission; the bounded queue check and push
    // then run without an await, even when a page sends one concurrent burst.
    const documentId = app.document ?? await this.document(sessionId, app);
    const valid = invocation && app.invocation === invocation
      && call.id.split(":")[1] === invocation.token && invocation.document === documentId;
    const actor = scoped && valid ? invocation.actor : undefined;
    // Refusing admission must settle the page's promise. Silently dropping
    // overflow leaves Promise.all backlogs waiting forever, even after drain.
    if (scoped && !valid) {
      await this.resolve(sessionId, call.id, false, { code: "APP_INVOCATION_EXPIRED",
        message: "The action invocation is unknown or has finished" });
      return;
    }
    if (this.cutover.isCallBlocked(app.targetId, call.method)) {
      await this.resolve(sessionId, call.id, false, { code: "APP_CUTOVER_FENCED",
        message: "App edits are fenced read-only while preserving drafts or cutting over" });
      return;
    }
    if (this.calls.length >= MAX_PENDING_CALLS) {
      await this.resolve(sessionId, call.id, false, { code: "APP_BUSY",
        message: `App view call queue is full (${MAX_PENDING_CALLS} pending calls); retry after 500 ms` });
      return;
    }
    // Calls the kernel may answer for this document; a new one clears them.
    app.lastActivity = this.now();
    app.pending.add(call.id);
    if ((call.method === "write_file" && isTrackableSaveStagingWrite(call.params))
      || ALLOWED_SAVE_METHODS.has(call.method)) {
      app.pendingSaveCalls ??= new Map();
      app.pendingSaveCalls.set(call.id, { method: call.method, params: call.params ?? {}, documentId });
    }
    if (app.pending.size > MAX_ANSWERABLE_CALLS) {
      const evicted = app.pending.values().next().value;
      app.pending.delete(evicted);
      app.pendingSaveCalls?.delete(evicted);
    }
    this.calls.push({ installation_id: app.installation, target_id: app.targetId,
      document_id: documentId, call_id: call.id,
      method: call.method, params: call.params ?? {}, ...(actor ? { actor } : {}) });
    this.wakeCalls();
  }

  // The Tab's current top-level document, when no navigation was seen yet
  // (Page events are enabled with the target's session).
  async document(sessionId, app) {
    const tree = await this.connection.send("Page.getFrameTree", {}, sessionId).catch(() => null);
    app.document ??= tree?.frameTree?.frame?.loaderId ?? null;
    return app.document;
  }

  async resolve(sessionId, callId, ok, value) {
    await this.connection.send("Runtime.evaluate", {
      expression: `globalThis.__charioxAppResolve(${JSON.stringify(callId)}, ${ok}, ${JSON.stringify(value)})`,
    }, sessionId);
  }

  // True when the App's window already is fullscreen; otherwise restores it
  // (someone pressed Esc) and reports false.
  async fullscreen(connection, targetId) {
    if (this.windowMode === "tabbed") return false;
    const { windowId } = await connection.send("Browser.getWindowForTarget", { targetId });
    const { bounds } = await connection.send("Browser.getWindowBounds", { windowId });
    if (bounds?.windowState === "fullscreen") return true;
    await connection.send("Browser.setWindowBounds", { windowId, bounds: { windowState: "fullscreen" } });
    return false;
  }

  // Window inspection is housekeeping, not part of dispatch. Awaiting it in
  // takeCalls holds both the stdio queue and the kernel controller lock: even
  // a reply for another App then waits behind every window's CDP round trips.
  // Keep one bounded pass, at the old cadence, while bridge polls can drain.
  maintainFullscreen() {
    if (this.windowMode === "tabbed") return;
    const now = performance.now();
    if (this.fullscreenMaintenance || now < this.nextFullscreenCheck) return;
    this.nextFullscreenCheck = now + FULLSCREEN_CHECK_INTERVAL_MS;
    const connection = this.connection;
    const apps = [...this.apps.entries()];
    const pass = async () => {
      for (const [sessionId, app] of apps) {
        if (this.connection !== connection) return;
        if (this.apps.get(sessionId) !== app || app.background || app.retiring) continue;
        await this.fullscreen(connection, app.targetId).catch(() => false);
      }
    };
    const maintenance = pass().finally(() => {
      this.fullscreenMaintenance = null;
    });
    this.fullscreenMaintenance = maintenance;
  }

  // A lost CDP connection ends Fetch interception and the bridge for every
  // App Tab. Forget those Tabs and close any App-origin Tab this controller
  // does not own (including ones left by an earlier controller process).
  async reconcile(opened) {
    // The connection hook runs inside the browser's in-flight opening, which
    // `ensureConnection` would wait on: sweep the connection it hands over.
    const connection = opened ?? await this.browser.ensureConnection();
    this.listen(connection);
    if (this.swept) return;
    const { targetInfos = [] } = await connection.send("Target.getTargets", {});
    const present = new Set(targetInfos.map(target => target.targetId));
    for (const [targetId, restore] of this.orphanRestores) {
      if (!present.has(targetId)) {
        clearTimeout(restore.timer);
        this.orphanRestores.delete(targetId);
      }
    }
    const owned = new Set([...this.apps.values()].map((app) => app.targetId));
    for (const target of targetInfos) {
      if (!owned.has(target.targetId) && placeholderOrigin(target.url)) {
        const previous = this.orphanRestores.get(target.targetId);
        clearTimeout(previous?.timer);
        const deadline = previous?.deadline ?? Date.now() + this.restoreGraceMs;
        const timer = setTimeout(() => {
          void this.closeOrphanRestore(connection, target.targetId, target.url).catch(() => {});
        }, Math.max(0, deadline - Date.now()));
        timer.unref?.();
        this.orphanRestores.set(target.targetId, { deadline, timer });
      }
      let host = "";
      try { host = new URL(target.url).hostname; } catch {}
      if ((APP_HOST.test(host) || host.endsWith(LEGACY_APP_ORIGIN_SUFFIX)) && !owned.has(target.targetId)) {
        await this.browser.closePageTarget(connection, target.targetId).catch(() => {});
      }
    }
    this.swept = true;
  }

  async closeOrphanRestore(connection, targetId, url) {
    if (this.connection !== connection) return;
    if ([...this.apps.values()].some(app => app.targetId === targetId)) return;
    const { targetInfos = [] } = await connection.send("Target.getTargets", {});
    if (this.connection !== connection || !this.orphanRestores.has(targetId)
      || [...this.apps.values()].some(app => app.targetId === targetId)) return;
    if (targetInfos.some(target => target.targetId === targetId && target.url === url)) {
      await this.browser.closePageTarget(connection, targetId);
    }
    this.orphanRestores.delete(targetId);
  }

  /** Drain pending view calls; the kernel answers each with `respond`. */
  wakeCalls() {
    for (const wake of this.callWaiters) wake();
  }

  // Keep the existing RPC and batch shape. Enqueue wakes an outstanding drain;
  // the bounded timeout still projects closed targets and maintains windows.
  async waitForCalls(eligible) {
    if (this.calls.some(eligible) || !this.apps.size) return;
    await new Promise((resolve) => {
      const wake = () => {
        clearTimeout(timer);
        this.callWaiters.delete(wake);
        resolve();
      };
      const timer = setTimeout(wake, CALL_WAIT_MS);
      this.callWaiters.add(wake);
    });
  }

  async retireIdle() {
    return retireIdleAppTabs(this);
  }

  async takeCalls(params = {}) {
    // MP-08/MP-11: only drain targets whose kernel binding was published.
    // An existing owner's idle drain may wake while another Open is in flight.
    const targets = params.target_ids == null ? null : new Set(params.target_ids);
    const eligible = call => targets === null || targets.has(call.target_id);
    await this.reconcile();
    await this.waitForCalls(eligible);
    await this.retireIdle();
    // A call whose Tab closed or moved to another document is not run.
    const current = new Map([...this.apps.values()].map((app) => [app.targetId, app.document]));
    const currentCalls = this.calls.filter((call) => current.has(call.target_id)
      && (call.document_id == null || current.get(call.target_id) == null || call.document_id === current.get(call.target_id)));
    const calls = currentCalls.filter(eligible);
    this.calls = currentCalls.filter(call => !eligible(call));
    // Keep App windows fullscreen (someone may press Esc), so the panel beside
    // each page covers exactly the desktop the page leaves free.
    this.maintainFullscreen();
    // Open App targets let the kernel drop views that closed or crashed, and
    // their documents let it cancel calls made by a document that is gone.
    const documents = Object.fromEntries([...current].filter(([, document]) => document != null));
    return { calls, open_targets: [...current.keys()], documents,
      app_panels: Boolean(this.browser.appMetrics?.()) };
  }

  async respond(params) {
    await this.reconcile();
    const entry = [...this.apps.entries()].find(([, app]) => app.targetId === params?.target_id);
    if (!entry || typeof params.call_id !== "string") throw invalid("unknown App tab or call");
    const [sessionId, app] = entry;
    // The calling document is gone: its answer must not reach the next one.
    const pendingSave = app.pendingSaveCalls?.get(params.call_id) ?? null;
    app.pendingSaveCalls?.delete(params.call_id);
    if (!app.pending.delete(params.call_id)) return { delivered: false };
    app.lastActivity = this.now();
    const ok = params.error == null;
    let cutoverSaveReceipt = null;
    if (pendingSave?.method === "write_file") {
      const name = typeof pendingSave.params?.name === "string" ? pendingSave.params.name : "";
      const stageKey = `${pendingSave.documentId ?? ""}::${name}`;
      app.stagedFileWrites ??= new Map();
      if (!ok || !name) {
        if (name) app.stagedFileWrites.delete(stageKey);
      } else {
        const text = pendingSave.params?.text;
        const offset = pendingSave.params?.offset;
        const isFinal = Boolean(pendingSave.params?.final);
        if (typeof text === "string" && Number.isSafeInteger(offset) && offset >= 0) {
          const chunk = Buffer.from(text, "utf8");
          let entry = offset === 0 ? null : app.stagedFileWrites.get(stageKey);
          if (offset === 0) {
            app.stagedFileWrites.delete(stageKey);
            evictStagedWritesToFit(app.stagedFileWrites, chunk.byteLength, stageKey);
            if (chunk.byteLength <= MAX_STAGED_FILE_BYTES_PER_TAB
              && stagedFileTotalBytes(app.stagedFileWrites) + chunk.byteLength <= MAX_STAGED_FILE_BYTES_PER_TAB
              && app.stagedFileWrites.size < MAX_STAGED_FILE_WRITES_PER_TAB) {
              entry = { chunks: [chunk], totalBytes: chunk.byteLength, final: false, completedBytes: null };
              app.stagedFileWrites.set(stageKey, entry);
            }
          } else if (entry && !entry.final && entry.totalBytes === offset) {
            evictStagedWritesToFit(app.stagedFileWrites, chunk.byteLength, stageKey);
            if (entry.totalBytes + chunk.byteLength <= MAX_STAGED_FILE_BYTES_PER_TAB
              && stagedFileTotalBytes(app.stagedFileWrites) + chunk.byteLength <= MAX_STAGED_FILE_BYTES_PER_TAB) {
              entry.chunks.push(chunk);
              entry.totalBytes += chunk.byteLength;
            } else {
              app.stagedFileWrites.delete(stageKey);
              entry = null;
            }
          } else {
            app.stagedFileWrites.delete(stageKey);
            entry = null;
          }
          if (entry && isFinal) {
            entry.final = true;
            entry.completedBytes = Buffer.concat(entry.chunks);
            entry.chunks = null;
          }
        } else {
          app.stagedFileWrites.delete(stageKey);
        }
      }
    }
    if (ok && params.result && typeof params.result === "object") {
      const explicit = params.result._cutover_save_receipt ?? params.result;
      if (typeof explicit.saveReceiptId === "string"
        && explicit.savedRevision !== undefined && explicit.savedRevision !== null
        && typeof explicit.sha256 === "string") {
        const recordedAtMs = Date.now();
        const documentKey = typeof explicit.documentKey === "string" && explicit.documentKey.trim()
          ? explicit.documentKey.trim()
          : null;
        this.cutover.recordSaveReceipt({
          targetId: app.targetId,
          origin: app.origin,
          installation: app.installation,
          documentKey,
          receiptId: explicit.saveReceiptId,
          revision: explicit.savedRevision,
          sha256: explicit.sha256,
          method: pendingSave?.method ?? null,
          recordedAtMs,
        });
        cutoverSaveReceipt = {
          saveReceiptId: explicit.saveReceiptId,
          savedRevision: String(explicit.savedRevision),
          sha256: explicit.sha256,
          semanticDigests: [explicit.sha256],
          targetId: app.targetId,
          origin: app.origin,
          installation: app.installation,
          documentKey,
          method: pendingSave?.method ?? null,
          recordedAtMs,
        };
      } else if (pendingSave && ALLOWED_SAVE_METHODS.has(pendingSave.method)) {
        const committedRev = params.result.savedRevision
          ?? params.result.saved_revision
          ?? params.result.version
          ?? params.result.revision
          ?? null;
        if (committedRev !== null && committedRev !== undefined && String(committedRev).trim()) {
          let committedBytes = null;
          if (typeof pendingSave.params?.name === "string" && pendingSave.params.name) {
            const stageKey = `${pendingSave.documentId ?? ""}::${pendingSave.params.name}`;
            const staged = app.stagedFileWrites?.get(stageKey);
            if (staged?.final && Buffer.isBuffer(staged.completedBytes)) {
              committedBytes = staged.completedBytes;
              app.stagedFileWrites.delete(stageKey);
            }
          }
          cutoverSaveReceipt = this.cutover.recordCommittedSave({
            targetId: app.targetId,
            origin: app.origin,
            installation: app.installation,
            callId: params.call_id,
            method: pendingSave.method,
            params: pendingSave.params,
            committedBytes,
            savedRevision: String(committedRev).trim(),
          });
        }
      }
    }
    const value = ok ? params.result ?? null : { code: String(params.error.code ?? "APP_ERROR"), message: String(params.error.message ?? "App call failed") };
    await this.resolve(sessionId, params.call_id, ok, value);
    return cutoverSaveReceipt ? { delivered: true, cutoverSaveReceipt } : { delivered: true };
  }
}
