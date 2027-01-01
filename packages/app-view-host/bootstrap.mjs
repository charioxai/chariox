// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Serialized before any publisher code, so it cannot import anything. CSP supplies the resource
// restrictions; these constructors need an additional pre-script fence (notably WebRTC), and
// window.chariox is the page's only service surface.
export function bootstrap() {
  for (const name of ['RTCPeerConnection', 'webkitRTCPeerConnection', 'WebTransport', 'indexedDB', 'webkitIndexedDB']) {
    Object.defineProperty(globalThis, name, { value: undefined, writable: false, configurable: false });
  }
  // Browser libraries use Web Storage for preferences. An opaque document has
  // no storage origin; keep these preferences only for this document's lifetime.
  for (const name of ['localStorage', 'sessionStorage']) {
    const data = new Map();
    const storage = Object.freeze({
      get length() { return data.size; },
      key: index => [...data.keys()][index] ?? null,
      getItem: key => data.get(String(key)) ?? null,
      removeItem: key => { data.delete(String(key)); },
      clear: () => { data.clear(); },
      setItem: (key, value) => {
        key = String(key); value = String(value);
        let size = key.length + value.length;
        for (const [storedKey, storedValue] of data) if (storedKey !== key) size += storedKey.length + storedValue.length;
        if (size > 512 * 1024) throw new DOMException('App preferences exceed the document memory limit', 'QuotaExceededError');
        data.set(key, value);
      },
    });
    Object.defineProperty(globalThis, name, { value: storage, writable: false, configurable: false });
  }

  const MAX_FOOTER_ITEMS = 12;
  const MAX_FOOTER_LABEL_CHARS = 48;
  const MAX_FOOTER_STATUS_CHARS = 120;
  const FOOTER_ID_RE = /^[A-Za-z0-9_.:-]{1,64}$/;
  const FOOTER_ICONS = new Set([
    'agent', 'bolt', 'branch', 'check', 'code', 'copy', 'download', 'edit',
    'eye', 'eye-closed', 'folder', 'grid', 'info', 'pause', 'pin', 'play',
    'plus', 'search', 'settings', 'star', 'stop', 'trash', 'upload',
  ]);
  const AGENT_PANE_MIN_SIZE = 120;
  const AGENT_PANE_MAX_SIZE = 1200;
  const MAX_INLINE_DRAFT_BYTES = 192 * 1024;
  const MAX_DRAFT_CHUNK_RAW_BYTES = 144 * 1024;
  const MAX_DRAFT_CHUNK_BYTES = 192 * 1024;
  const MAX_HOST_DRAFT_BYTES = 2 * 1024 * 1024;
  const MAX_DRAFT_CHUNKS = 32;
  const MAX_BEFORE_UPDATE_HANDLERS = 8;
  const DEFAULT_PREPARE_DEADLINE_MS = 5000;
  const MAX_BUFFERED_EVENTS = 16;
  const MAX_EXTERNAL_FILES = 64;
  const MAX_EXTERNAL_FILE_NAME_CHARS = 255;
  const MAX_CALL_OPERATION_ID_CHARS = 128;
  const MAX_CALL_ENTITY_ID_CHARS = 256;
  const MAX_CALL_REVISION_CHARS = 256;
  const SHA256_RE = /^sha256:[a-f0-9]{64}$/;
  const HEX_SHA256_RE = /^[a-f0-9]{64}$/;
  const SAFE_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;
  const CALL_OPTION_KEYS = new Set([
    'handoff_replay', 'handoffReplay',
    'operation_id', 'operationId',
    'expected_state_revision', 'expectedStateRevision',
    'draft_ref', 'draftRef',
  ]);
  const CALL_DRAFT_REF_KEYS = new Set([
    'ref_id', 'refId',
    'total_bytes', 'totalBytes',
    'sha256',
    'entity_id', 'entityId',
    'base_revision', 'baseRevision',
  ]);
  const VAULT_KEYS = new Set(['__charioxVaultFilled', 'vaultHandle', 'vault_handle', 'vaultFilled', 'vault_filled']);
  const THEME_TOKEN_ORDER = [
    'ink', 'muted',
    'paper', 'panel', 'desktop', 'line',
    'accent', 'on-accent', 'action-fill', 'action-label',
    'surface-selected', 'surface-hover',
    'status-idle', 'status-unread', 'status-waiting', 'warning', 'danger',
    'call-decline-fill', 'call-action-label',
    'chrome', 'frame-surface', 'window-header-surface',
    'pane-surface', 'pane-active-surface', 'pane-active-header-surface', 'pane-prompt-surface', 'pane-focus-border',
    'mist', 'glass', 'lens', 'body-glass', 'card-glass',
    'frost', 'edge', 'panel-edge', 'shine', 'lift',
    'frame-curve', 'pane-curve', 'button-curve', 'cut',
    'ui-font', 'serif-font', 'mono-font',
  ];
  const THEME_TOKENS = new Set(THEME_TOKEN_ORDER);
  const THEME_FONT_TOKENS = new Set(['ui-font', 'serif-font', 'mono-font']);
  const SAFE_THEME_LOOK_RE = /^[a-z0-9-]{1,48}$/;
  const SAFE_THEME_VALUE_RE = /^[A-Za-z0-9#(),.%/ +-]{1,256}$/;
  const SAFE_THEME_FONT_VALUE_RE = /^[A-Za-z0-9"', -]{1,256}$/;
  const UNSAFE_THEME_KEYWORD_RE = /\b(?:url|import|expression|behavior|var|attr|env)\b/i;
  const MAX_THEME_FONT_FACES = 8;
  const MAX_THEME_FONT_DATA_URL_CHARS = 256 * 1024;
  const SAFE_FONT_FAMILY_RE = /^[A-Za-z0-9 -]{1,64}$/;
  const SAFE_FONT_DATA_URL_RE = /^data:font\/(?:woff2|ttf|otf);base64,[A-Za-z0-9+/]+=*$/;
  const SAFE_FONT_FORMATS = new Set(['woff2', 'truetype', 'opentype']);
  const SAFE_FONT_UNICODE_RANGE_RE = /^[U+0-9A-Fa-f, -]{1,512}$/;

  const plain = value => value !== null && typeof value === 'object' && !Array.isArray(value);
  const hasOwn = (obj, key) => Object.prototype.hasOwnProperty.call(obj, key);
  const coded = (code, message) => Object.assign(new Error(message), { code });
  const hasControlChar = value => {
    for (let i = 0; i < value.length; i++) {
      const code = value.charCodeAt(i);
      if (code <= 0x1f || code === 0x7f) return true;
    }
    return false;
  };
  const utf8Encode = text => new TextEncoder().encode(text);
  const utf8Decode = bytes => new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
  const toBase64 = bytes => {
    let binary = '';
    for (let i = 0; i < bytes.length; i += 8192) binary += String.fromCharCode(...bytes.subarray(i, i + 8192));
    return btoa(binary);
  };
  const fromBase64 = (text, maxBytes) => {
    if (typeof text !== 'string' || !text || text.length > MAX_DRAFT_CHUNK_BYTES || text.length % 4 !== 0
        || !/^[A-Za-z0-9+/]*={0,2}$/.test(text)) return null;
    let bytes;
    try { bytes = Uint8Array.from(atob(text), c => c.charCodeAt(0)); } catch { return null; }
    if (!bytes.length || bytes.length > maxBytes || toBase64(bytes) !== text) return null;
    return bytes;
  };
  const sha256Fallback = bytes => {
    const K = new Uint32Array([
      0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
      0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
      0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
      0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
      0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
      0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
      0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
      0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ]);
    const H = new Uint32Array([0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19]);
    const len = bytes.length;
    const total = ((len + 9 + 63) >> 6) << 6;
    const buf = new Uint8Array(total);
    buf.set(bytes);
    buf[len] = 0x80;
    const bitLenHi = Math.floor(len / 0x20000000);
    const bitLenLo = (len << 3) >>> 0;
    const view = new DataView(buf.buffer);
    view.setUint32(total - 8, bitLenHi, false);
    view.setUint32(total - 4, bitLenLo, false);
    const W = new Uint32Array(64);
    for (let offset = 0; offset < total; offset += 64) {
      for (let i = 0; i < 16; i++) W[i] = view.getUint32(offset + i * 4, false);
      for (let i = 16; i < 64; i++) {
        const s0 = ((W[i - 15] >>> 7) | (W[i - 15] << 25)) ^ ((W[i - 15] >>> 18) | (W[i - 15] << 14)) ^ (W[i - 15] >>> 3);
        const s1 = ((W[i - 2] >>> 17) | (W[i - 2] << 15)) ^ ((W[i - 2] >>> 19) | (W[i - 2] << 13)) ^ (W[i - 2] >>> 10);
        W[i] = (W[i - 16] + s0 + W[i - 7] + s1) >>> 0;
      }
      let [a, b, c, d, e, f, g, h] = H;
      for (let i = 0; i < 64; i++) {
        const S1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
        const ch = (e & f) ^ (~e & g);
        const t1 = (h + S1 + ch + K[i] + W[i]) >>> 0;
        const S0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
        const maj = (a & b) ^ (a & c) ^ (b & c);
        const t2 = (S0 + maj) >>> 0;
        h = g; g = f; f = e; e = (d + t1) >>> 0; d = c; c = b; b = a; a = (t1 + t2) >>> 0;
      }
      H[0] = (H[0] + a) >>> 0; H[1] = (H[1] + b) >>> 0; H[2] = (H[2] + c) >>> 0; H[3] = (H[3] + d) >>> 0;
      H[4] = (H[4] + e) >>> 0; H[5] = (H[5] + f) >>> 0; H[6] = (H[6] + g) >>> 0; H[7] = (H[7] + h) >>> 0;
    }
    let hex = '';
    for (let i = 0; i < 8; i++) hex += H[i].toString(16).padStart(8, '0');
    return 'sha256:' + hex;
  };
  const sha256 = async bytes => {
    if (globalThis.crypto?.subtle?.digest) {
      const digest = new Uint8Array(await globalThis.crypto.subtle.digest('SHA-256', bytes));
      return 'sha256:' + Array.from(digest, byte => byte.toString(16).padStart(2, '0')).join('');
    }
    return sha256Fallback(bytes);
  };
  const scrubVault = value => {
    if (Array.isArray(value)) return value.map(scrubVault);
    if (!plain(value)) return value;
    if (value.__charioxVaultFilled === true || value.vaultFilled === true || value.vault_filled === true
        || typeof value.vaultHandle === 'string' || typeof value.vault_handle === 'string') return null;
    const clean = {};
    for (const [key, entry] of Object.entries(value)) {
      if (VAULT_KEYS.has(key)) continue;
      clean[key] = scrubVault(entry);
    }
    return clean;
  };

  const cleanText = (value, maxLength, field) => {
    if (typeof value !== 'string') throw coded('INVALID_FOOTER', `Footer ${field} must be a string`);
    let cleaned = '';
    for (let i = 0; i < value.length; i++) {
      const code = value.charCodeAt(i);
      cleaned += (code <= 0x1f || code === 0x7f) ? ' ' : value[i];
    }
    const trimmed = cleaned.trim();
    if (!trimmed) throw coded('INVALID_FOOTER', `Footer ${field} must not be empty`);
    if (trimmed.length > maxLength) throw coded('INVALID_FOOTER', `Footer ${field} exceeds ${maxLength} characters`);
    return trimmed;
  };
  const readFooterId = (value, required) => {
    if (value === undefined) {
      if (required) throw coded('INVALID_FOOTER', 'Footer action items require an id');
      return undefined;
    }
    if (typeof value !== 'string' || !FOOTER_ID_RE.test(value)) {
      throw coded('INVALID_FOOTER', 'Footer item id must be 1 to 64 safe characters');
    }
    return value;
  };
  const readFooterIcon = value => {
    if (value === undefined) return undefined;
    if (typeof value !== 'string' || !FOOTER_ICONS.has(value)) {
      throw coded('INVALID_FOOTER', 'Footer icon is not in the Chariox icon set');
    }
    return value;
  };
  const parseFooter = input => {
    const rawItems = Array.isArray(input) ? input : (plain(input) && Array.isArray(input.items) ? input.items : null);
    if (!rawItems) throw coded('INVALID_FOOTER', 'setFooter requires an items array or { items }');
    if (rawItems.length > MAX_FOOTER_ITEMS) throw coded('INVALID_FOOTER', `Footer may declare at most ${MAX_FOOTER_ITEMS} items`);
    const seenIds = new Set();
    return rawItems.map(raw => {
      if (!plain(raw)) throw coded('INVALID_FOOTER', 'Footer item must be an object');
      const { kind } = raw;
      if (kind === 'separator') {
        const id = readFooterId(raw.id, false);
        return id ? { kind: 'separator', id } : { kind: 'separator' };
      }
      if (kind === 'status') {
        const id = readFooterId(raw.id, false);
        const text = cleanText(raw.text, MAX_FOOTER_STATUS_CHARS, 'status text');
        const icon = readFooterIcon(raw.icon);
        const tone = raw.tone === undefined ? undefined : (raw.tone === 'muted' || raw.tone === 'accent' || raw.tone === 'danger' ? raw.tone : null);
        if (tone === null) throw coded('INVALID_FOOTER', 'Footer status tone must be muted, accent, or danger');
        return { kind: 'status', text, ...(id ? { id } : {}), ...(tone ? { tone } : {}), ...(icon ? { icon } : {}) };
      }
      if (kind === 'button') {
        const id = readFooterId(raw.id, true);
        if (seenIds.has(id)) throw coded('INVALID_FOOTER', `Duplicate footer action id: ${id}`);
        seenIds.add(id);
        const label = cleanText(raw.label, MAX_FOOTER_LABEL_CHARS, 'button label');
        const icon = readFooterIcon(raw.icon);
        const variant = raw.variant === undefined ? undefined : (raw.variant === 'default' || raw.variant === 'primary' || raw.variant === 'danger' ? raw.variant : null);
        if (variant === null) throw coded('INVALID_FOOTER', 'Footer button variant must be default, primary, or danger');
        if (raw.disabled !== undefined && typeof raw.disabled !== 'boolean') throw coded('INVALID_FOOTER', 'Footer button disabled must be a boolean');
        return { kind: 'button', id, label, ...(icon ? { icon } : {}), ...(variant ? { variant } : {}), ...(raw.disabled ? { disabled: true } : {}) };
      }
      if (kind === 'toggle') {
        const id = readFooterId(raw.id, true);
        if (seenIds.has(id)) throw coded('INVALID_FOOTER', `Duplicate footer action id: ${id}`);
        seenIds.add(id);
        const label = cleanText(raw.label, MAX_FOOTER_LABEL_CHARS, 'toggle label');
        if (typeof raw.pressed !== 'boolean') throw coded('INVALID_FOOTER', 'Footer toggle requires a boolean pressed state');
        const icon = readFooterIcon(raw.icon);
        if (raw.disabled !== undefined && typeof raw.disabled !== 'boolean') throw coded('INVALID_FOOTER', 'Footer toggle disabled must be a boolean');
        return { kind: 'toggle', id, label, pressed: raw.pressed, ...(icon ? { icon } : {}), ...(raw.disabled ? { disabled: true } : {}) };
      }
      throw coded('INVALID_FOOTER', 'Unknown footer item kind');
    });
  };
  const parseAgentPane = input => {
    if (!plain(input)) throw coded('INVALID_AGENT_PANE', 'Agent pane layout must be an object');
    let placement = null;
    if (input.placement === 'right' || input.placement === 'left' || input.placement === 'bottom'
        || input.placement === 'floating' || input.placement === 'inline-prompt' || input.placement === 'hidden') {
      placement = input.placement;
    } else if (input.placement === 'none') placement = 'hidden';
    else if (input.placement === 'drawer') placement = 'floating';
    else if (input.placement === 'prompt') placement = 'inline-prompt';
    else if (input.placement === undefined) {
      if (input.preset === 'transcript') placement = 'right';
      else if (input.preset === 'drawer') placement = 'floating';
      else if (input.preset === 'prompt') placement = 'inline-prompt';
      else if (input.preset === 'hidden') placement = 'hidden';
    }
    if (!placement) throw coded('INVALID_AGENT_PANE', 'Agent pane placement must be right, left, bottom, floating, inline-prompt, or hidden');
    const rawSize = input.size ?? input.width ?? input.height;
    let size;
    if (rawSize !== undefined) {
      if (typeof rawSize !== 'number' || !Number.isFinite(rawSize)) throw coded('INVALID_AGENT_PANE', 'Agent pane size must be a finite number');
      if (rawSize < AGENT_PANE_MIN_SIZE || rawSize > AGENT_PANE_MAX_SIZE) {
        throw coded('INVALID_AGENT_PANE', `Agent pane size must be between ${AGENT_PANE_MIN_SIZE} and ${AGENT_PANE_MAX_SIZE} CSS pixels`);
      }
      size = Math.round(rawSize);
    }
    if (input.open !== undefined && typeof input.open !== 'boolean') throw coded('INVALID_AGENT_PANE', 'Agent pane open must be a boolean');
    return { placement, ...(size !== undefined ? { size } : {}), ...(input.open !== undefined ? { open: input.open } : {}) };
  };

  // Calls and trusted-chrome events travel over one private port that the trusted host transfers after
  // the document loads; the page never holds the client's connection. Messages sent early wait for it.
  const calls = new Map(), waiting = [];
  let port = null, next = 0, nextDraftSeq = 0;
  const CHANGE_POLL_MIN_MS = 1000;
  const CHANGE_POLL_MAX_MS = 5000;
  const docTarget = typeof document !== 'undefined' && document ? document : null;
  const docProto = typeof Document !== 'undefined' ? Document.prototype : (docTarget ? Object.getPrototypeOf(docTarget) : null);
  const nativeHiddenDesc = (docProto && Object.getOwnPropertyDescriptor(docProto, 'hidden'))
    || (docTarget ? Object.getOwnPropertyDescriptor(docTarget, 'hidden') : null);
  const nativeVisibilityDesc = (docProto && Object.getOwnPropertyDescriptor(docProto, 'visibilityState'))
    || (docTarget ? Object.getOwnPropertyDescriptor(docTarget, 'visibilityState') : null);
  const isNativeHidden = () => {
    if (!docTarget) return false;
    if (nativeHiddenDesc?.get) return nativeHiddenDesc.get.call(docTarget) === true;
    return nativeHiddenDesc ? nativeHiddenDesc.value === true : docTarget.hidden === true;
  };
  let hostVisible = true;
  let quietPollMs = CHANGE_POLL_MIN_MS;
  const visibilityWaiters = new Set();
  const isViewVisible = () => hostVisible && !isNativeHidden();
  // Mirror host-driven visibility (inactive Desk, minimized window, unfocused phone App, or locked screen)
  // onto standard document.hidden / document.visibilityState so App preview loops and timers pause automatically.
  if (docTarget && (nativeHiddenDesc || nativeVisibilityDesc)) {
    try {
      Object.defineProperty(docTarget, 'hidden', { configurable: true, get: () => !isViewVisible() });
      Object.defineProperty(docTarget, 'visibilityState', { configurable: true, get: () => (isViewVisible() ? 'visible' : 'hidden') });
    } catch { /* ignore if non-configurable in synthetic test DOMs */ }
  }
  const wakeVisibilityWaiters = () => {
    for (const wake of [...visibilityWaiters]) wake();
  };
  if (typeof document !== 'undefined' && typeof document.addEventListener === 'function') {
    document.addEventListener('visibilitychange', () => {
      if (isViewVisible()) {
        quietPollMs = CHANGE_POLL_MIN_MS;
        wakeVisibilityWaiters();
      }
    });
  }

  // The sandbox blocks even the submit event. Granting form navigation and
  // relying on CSP alone replaces the App with an error page in Chromium.
  if (typeof HTMLFormElement !== 'undefined') {
    const submitLocal = (event, form, submitter) => {
      event.preventDefault();
      if (!form.noValidate && !submitter?.formNoValidate && !HTMLFormElement.prototype.reportValidity.call(form)) return;
      form.dispatchEvent(new SubmitEvent('submit', { bubbles: true, cancelable: true, submitter }));
    };
    // Enter on a text field already clicks the default submit button.
    addEventListener('click', event => {
      if (event.defaultPrevented) return;
      const button = event.composedPath().find(el => el instanceof HTMLButtonElement || el instanceof HTMLInputElement);
      if (!button?.form || !['submit', 'image'].includes(button.type) || button.matches(':disabled')) return;
      submitLocal(event, button.form, button);
    });
    const blocksImplicitSubmission = el => el instanceof HTMLInputElement &&
      ['text', 'search', 'url', 'tel', 'email', 'password', 'date', 'month', 'week', 'time', 'datetime-local', 'number'].includes(el.type);
    addEventListener('keydown', event => {
      if (event.key !== 'Enter' || event.defaultPrevented || event.isComposing || !blocksImplicitSubmission(event.target)) return;
      const form = event.target.form;
      if (!form) return;
      const controls = Array.from(form.elements);
      if (controls.some(el => el.type === 'submit') || controls.filter(blocksImplicitSubmission).length !== 1) return;
      submitLocal(event, form, null);
    });
  }

  const footerListeners = new Set();
  const dictationListeners = new Set();
  const externalFilesListeners = new Set();
  const bufferedExternalFiles = [];
  const navigateListeners = new Set();
  const bufferedNavigations = [];
  const beforeUpdateHandlers = new Set();
  let unsavedChanges = false;
  const beforeCloseHandlers = new Set();
  const activeCloseControllers = new Map();
  const disconnectedCloseIds = new Set();
  const markCloseDisconnected = id => {
    if (disconnectedCloseIds.size >= 64) {
      const oldest = disconnectedCloseIds.values().next().value;
      if (oldest !== undefined) disconnectedCloseIds.delete(oldest);
    }
    disconnectedCloseIds.add(id);
  };
  const makeCloseSignal = () => {
    if (typeof AbortController === 'function') {
      const ac = new AbortController();
      return { signal: ac.signal, abort: reason => ac.abort(reason) };
    }
    const listeners = new Set();
    const signal = {
      aborted: false,
      reason: undefined,
      addEventListener: (type, fn) => { if (type === 'abort' && typeof fn === 'function') listeners.add(fn); },
      removeEventListener: (type, fn) => { if (type === 'abort') listeners.delete(fn); },
    };
    return {
      signal,
      abort: reason => {
        if (signal.aborted) return;
        signal.aborted = true;
        signal.reason = reason;
        for (const fn of [...listeners]) { try { fn(); } catch {} }
      },
    };
  };
  const handoffListeners = new Set();
  const handoffInputListeners = new Set();
  const handoffAbortListeners = new Set();
  const bufferedHandoffInputs = [];
  let currentInitialDraft = null;
  let pendingHandoffRestore = null;
  let nextRestoreToken = 0;
  const inFlightRestores = new Map();
  const isRestoreActive = (handoffId, token) => inFlightRestores.get(handoffId)?.has(token) === true;
  const clearRestoreToken = (handoffId, token) => {
    const tokens = inFlightRestores.get(handoffId);
    if (!tokens) return;
    tokens.delete(token);
    if (tokens.size === 0) inFlightRestores.delete(handoffId);
  };

  // Bounded guest-side chunk assembler for incoming >192 KiB handoff-restore drafts.
  const incomingChunks = new Map();
  let incomingChunkBytes = 0;
  const dropIncomingDraft = key => {
    const entry = incomingChunks.get(key);
    if (!entry) return;
    incomingChunkBytes -= entry.receivedBytes;
    incomingChunks.delete(key);
  };
  const pushIncomingChunk = data => {
    if (!plain(data) || typeof data.handoff_id !== 'string' || !SAFE_ID_RE.test(data.handoff_id)
        || typeof data.draft_id !== 'string' || !SAFE_ID_RE.test(data.draft_id)
        || !Number.isSafeInteger(data.chunk_count) || data.chunk_count < 1 || data.chunk_count > MAX_DRAFT_CHUNKS
        || !Number.isSafeInteger(data.index) || data.index < 0 || data.index >= data.chunk_count
        || !Number.isSafeInteger(data.total_bytes) || data.total_bytes < 1 || data.total_bytes > MAX_HOST_DRAFT_BYTES
        || typeof data.sha256 !== 'string' || !SHA256_RE.test(data.sha256)) return;
    const bytes = fromBase64(data.data, MAX_DRAFT_CHUNK_RAW_BYTES);
    if (!bytes) return;
    const key = data.handoff_id + '\0' + data.draft_id;
    let entry = incomingChunks.get(key);
    if (!entry) {
      if (incomingChunks.size >= 4 || incomingChunkBytes + bytes.length > MAX_HOST_DRAFT_BYTES * 2) return;
      entry = {
        handoffId: data.handoff_id,
        chunkCount: data.chunk_count,
        totalBytes: data.total_bytes,
        sha256: data.sha256,
        parts: new Array(data.chunk_count).fill(null),
        receivedCount: 0,
        receivedBytes: 0,
      };
      incomingChunks.set(key, entry);
    } else if (entry.chunkCount !== data.chunk_count || entry.totalBytes !== data.total_bytes
        || entry.sha256 !== data.sha256 || entry.parts[data.index] !== null
        || entry.receivedBytes + bytes.length > entry.totalBytes
        || incomingChunkBytes + bytes.length > MAX_HOST_DRAFT_BYTES * 2) {
      dropIncomingDraft(key);
      return;
    }
    entry.parts[data.index] = bytes;
    entry.receivedCount++;
    entry.receivedBytes += bytes.length;
    incomingChunkBytes += bytes.length;
  };
  const takeVerifiedIncomingDraft = async (handoffId, draftId, totalBytes, expectedSha, chunkCount) => {
    const key = handoffId + '\0' + draftId;
    const entry = incomingChunks.get(key);
    dropIncomingDraft(key);
    if (!entry || entry.chunkCount !== chunkCount || entry.totalBytes !== totalBytes
        || entry.sha256 !== expectedSha || entry.receivedCount !== chunkCount || entry.receivedBytes !== totalBytes) {
      throw coded('DRAFT_INTEGRITY_ERROR', 'Incomplete or mismatched handoff draft chunks');
    }
    const combined = new Uint8Array(totalBytes);
    let offset = 0;
    for (let i = 0; i < chunkCount; i++) {
      const part = entry.parts[i];
      if (!part || offset + part.length > totalBytes) throw coded('DRAFT_INTEGRITY_ERROR', 'Missing handoff draft chunk');
      combined.set(part, offset);
      offset += part.length;
    }
    if (offset !== totalBytes) throw coded('DRAFT_INTEGRITY_ERROR', 'Truncated handoff draft');
    const actualSha = await sha256(combined);
    if (actualSha !== expectedSha) throw coded('DRAFT_INTEGRITY_ERROR', 'Handoff draft failed SHA-256 verification');
    return { text: utf8Decode(combined), totalBytes, sha256: actualSha };
  };

  const postToPort = frame => new Promise((resolve, reject) => {
    const send = () => {
      try { port.postMessage(frame); resolve(); }
      catch (error) { reject(error); }
    };
    if (port) send(); else waiting.push(send);
  });

  const pickAlias = (raw, snakeKey, camelKey, label) => {
    const hasSnake = hasOwn(raw, snakeKey);
    const hasCamel = camelKey !== null && hasOwn(raw, camelKey);
    if (hasSnake && hasCamel) throw coded('INVALID_CALL', `Duplicate ${label} option`);
    if (hasSnake) return raw[snakeKey];
    if (hasCamel) return raw[camelKey];
    return undefined;
  };

  const normalizeCallDraftRef = raw => {
    if (!plain(raw)) throw coded('INVALID_CALL', 'draft_ref must be an object');
    for (const key of Object.keys(raw)) {
      if (!CALL_DRAFT_REF_KEYS.has(key)) throw coded('INVALID_CALL', `Unknown draft_ref option: ${key}`);
    }
    const refId = pickAlias(raw, 'ref_id', 'refId', 'draft_ref.ref_id');
    const totalBytes = pickAlias(raw, 'total_bytes', 'totalBytes', 'draft_ref.total_bytes');
    const sha256Value = pickAlias(raw, 'sha256', null, 'draft_ref.sha256');
    const entityId = pickAlias(raw, 'entity_id', 'entityId', 'draft_ref.entity_id');
    const baseRevision = pickAlias(raw, 'base_revision', 'baseRevision', 'draft_ref.base_revision');
    if (typeof refId !== 'string' || !SAFE_ID_RE.test(refId)) {
      throw coded('INVALID_CALL', 'draft_ref.ref_id must be 1 to 128 safe characters');
    }
    if (!Number.isSafeInteger(totalBytes) || totalBytes < 0 || totalBytes > MAX_HOST_DRAFT_BYTES) {
      throw coded('INVALID_CALL', `draft_ref.total_bytes must be an integer between 0 and ${MAX_HOST_DRAFT_BYTES}`);
    }
    if (typeof sha256Value !== 'string' || !HEX_SHA256_RE.test(sha256Value)) {
      throw coded('INVALID_CALL', 'draft_ref.sha256 must be a 64-character lowercase hex digest');
    }
    if (typeof entityId !== 'string' || !entityId.trim() || entityId.length > MAX_CALL_ENTITY_ID_CHARS || hasControlChar(entityId)) {
      throw coded('INVALID_CALL', 'draft_ref.entity_id must be a non-empty string up to 256 characters');
    }
    if (typeof baseRevision !== 'string' || baseRevision.length > MAX_CALL_REVISION_CHARS || hasControlChar(baseRevision)) {
      throw coded('INVALID_CALL', 'draft_ref.base_revision must be a string up to 256 characters');
    }
    return {
      ref_id: refId,
      total_bytes: totalBytes,
      sha256: sha256Value,
      entity_id: entityId,
      base_revision: baseRevision,
    };
  };

  const normalizeCallOptions = raw => {
    if (raw === undefined) return undefined;
    if (!plain(raw)) throw coded('INVALID_CALL', 'Call options must be an object');
    for (const key of Object.keys(raw)) {
      if (!CALL_OPTION_KEYS.has(key)) throw coded('INVALID_CALL', `Unknown call option: ${key}`);
    }
    const clean = {};
    const handoffReplay = pickAlias(raw, 'handoff_replay', 'handoffReplay', 'handoff_replay');
    if (handoffReplay !== undefined) {
      if (typeof handoffReplay !== 'boolean') throw coded('INVALID_CALL', 'handoff_replay must be a boolean');
      clean.handoff_replay = handoffReplay;
    }
    const operationId = pickAlias(raw, 'operation_id', 'operationId', 'operation_id');
    if (operationId !== undefined) {
      if (typeof operationId !== 'string' || !operationId.trim()
          || operationId.length > MAX_CALL_OPERATION_ID_CHARS || hasControlChar(operationId)) {
        throw coded('INVALID_CALL', 'operation_id must be a non-empty string up to 128 characters');
      }
      clean.operation_id = operationId;
    }
    const expectedStateRevision = pickAlias(raw, 'expected_state_revision', 'expectedStateRevision', 'expected_state_revision');
    if (expectedStateRevision !== undefined) {
      if (typeof expectedStateRevision !== 'string' || expectedStateRevision.length > MAX_CALL_REVISION_CHARS
          || hasControlChar(expectedStateRevision)) {
        throw coded('INVALID_CALL', 'expected_state_revision must be a string up to 256 characters');
      }
      clean.expected_state_revision = expectedStateRevision;
    }
    const draftRef = pickAlias(raw, 'draft_ref', 'draftRef', 'draft_ref');
    if (draftRef !== undefined) {
      clean.draft_ref = normalizeCallDraftRef(draftRef);
    }
    return Object.keys(clean).length > 0 ? clean : undefined;
  };

  let scriptMounted = false;
  let contentReadyPosted = false;
  let bootCallsInFlight = 0;
  const bootCallWaiters = new Set();
  const notifyBootCallIdle = () => {
    if (bootCallsInFlight > 0) return;
    for (const wake of [...bootCallWaiters]) wake();
  };
  const postContentReady = () => {
    if (contentReadyPosted) return;
    contentReadyPosted = true;
    bootCallWaiters.clear();
    try { parent.postMessage({ type: 'chariox.app-view.content-ready' }, '*'); } catch {}
  };
  const nextFrame = () => new Promise(resolve => {
    let done = false;
    const finish = () => {
      if (done) return;
      done = true;
      if (typeof clearTimeout === 'function') clearTimeout(timer);
      resolve();
    };
    const timer = setTimeout(finish, 32);
    if (typeof requestAnimationFrame === 'function') requestAnimationFrame(finish);
  });
  const isVisualSettled = () => {
    if (typeof document === 'undefined' || !document.body) return true;
    if (typeof document.elementFromPoint === 'function' && typeof innerWidth === 'number' && typeof innerHeight === 'number'
        && innerWidth > 0 && innerHeight > 0) {
      const center = document.elementFromPoint(innerWidth / 2, innerHeight / 2);
      if (center?.closest?.('[class*="animate-pulse"], [class*="skeleton"], [aria-busy="true"]')) return false;
    }
    const canvases = typeof document.querySelectorAll === 'function' ? document.querySelectorAll('canvas') : [];
    for (let i = 0; i < canvases.length; i += 1) {
      const c = canvases[i];
      const rect = c.getBoundingClientRect?.();
      if (rect && rect.width >= 100 && rect.height >= 100 && c.width >= 100 && c.height >= 100) return true;
    }
    const text = (document.body.innerText ?? document.body.textContent ?? '').trim();
    if (text.length > 0) return true;
    if (typeof document.querySelector === 'function' && document.querySelector('img,svg,video,input,textarea,button')) return true;
    return false;
  };
  const scheduleContentReady = () => {
    if (contentReadyPosted || typeof parent?.postMessage !== 'function') return;
    void (async () => {
      await nextFrame();
      await nextFrame();
      // Keep the host loading view over both late-starting boot RPCs (e.g. large ES modules
      // that parse past the first two frames before calling chariox.call) and in-App skeleton
      // placeholders (aria-busy / skeleton / animate-pulse) up to a bounded safety deadline.
      const settleDeadline = Date.now() + 5500;
      const waitBootCalls = () => new Promise(resolve => {
        const remaining = settleDeadline - Date.now();
        if (bootCallsInFlight === 0 || remaining <= 0) { resolve(); return; }
        const done = () => {
          if (typeof clearTimeout === 'function') clearTimeout(timer);
          bootCallWaiters.delete(done);
          resolve();
        };
        const timer = setTimeout(done, remaining);
        bootCallWaiters.add(done);
        if (bootCallsInFlight === 0) done();
      });
      while (!contentReadyPosted && Date.now() < settleDeadline) {
        if (bootCallsInFlight > 0) {
          await waitBootCalls();
          await nextFrame();
          continue;
        }
        if (isVisualSettled()) break;
        await nextFrame();
      }
      if (!contentReadyPosted) {
        await nextFrame();
        postContentReady();
      }
    })();
  };

  const call = (method, input = {}, options) => new Promise((resolve, reject) => {
    let wireOptions;
    try {
      wireOptions = normalizeCallOptions(options);
    } catch (error) {
      reject(error);
      return;
    }
    if (method !== 'view_changes') quietPollMs = CHANGE_POLL_MIN_MS;
    const isBootCall = !contentReadyPosted && method !== 'view_changes' && method !== 'chariox.lease';
    if (isBootCall) bootCallsInFlight += 1;
    const id = next++;
    calls.set(id, { resolve, reject, isBootCall });
    const send = () => {
      try {
        port.postMessage(
          wireOptions !== undefined
            ? { type: 'chariox.app-view.call', id, method, input, options: wireOptions }
            : { type: 'chariox.app-view.call', id, method, input },
        );
      }
      catch (error) {
        calls.delete(id);
        if (isBootCall) { bootCallsInFlight = Math.max(0, bootCallsInFlight - 1); notifyBootCallIdle(); }
        reject(error);
      }
    };
    if (port) send(); else waiting.push(send);
  });

  const serializeDraftForWire = async (rawDraft, handoffId) => {
    if (!plain(rawDraft)) throw coded('INVALID_HANDOFF', 'Draft must be an object');
    const entityId = rawDraft.entity_id ?? rawDraft.entityId;
    const baseRevision = rawDraft.base_revision ?? rawDraft.baseRevision;
    if (typeof entityId !== 'string' || !entityId || entityId.length > 256
        || typeof baseRevision !== 'string' || !baseRevision || baseRevision.length > 256) {
      throw coded('INVALID_HANDOFF', 'Draft requires non-empty entityId and baseRevision');
    }
    const rawRef = plain(rawDraft.draft_ref) ? rawDraft.draft_ref : (plain(rawDraft.draftRef) ? rawDraft.draftRef : null);
    if (rawDraft.draft === undefined || rawDraft.draft === null) {
      if (!rawRef) throw coded('INVALID_HANDOFF', 'Draft must provide draft data or draftRef');
      return {
        entity_id: entityId,
        base_revision: baseRevision,
        draft_ref: {
          ref_id: rawRef.ref_id ?? rawRef.refId,
          total_bytes: rawRef.total_bytes ?? rawRef.totalBytes,
          sha256: rawRef.sha256,
        },
      };
    }
    const serialized = typeof rawDraft.draft === 'string' ? rawDraft.draft : JSON.stringify(scrubVault(rawDraft.draft));
    const bytes = utf8Encode(serialized);
    if (bytes.length > MAX_HOST_DRAFT_BYTES) throw coded('DRAFT_TOO_LARGE', 'Draft exceeds 2 MiB host cap');
    const digest = await sha256(bytes);
    if (bytes.length <= MAX_INLINE_DRAFT_BYTES) {
      return {
        entity_id: entityId,
        base_revision: baseRevision,
        draft: serialized,
        total_bytes: bytes.length,
        sha256: digest,
      };
    }
    const draftId = `guest-draft-${++nextDraftSeq}`;
    const chunkCount = Math.ceil(bytes.length / MAX_DRAFT_CHUNK_RAW_BYTES);
    if (chunkCount > MAX_DRAFT_CHUNKS) throw coded('DRAFT_TOO_LARGE', 'Draft exceeds chunk limit');
    for (let index = 0; index < chunkCount; index++) {
      const start = index * MAX_DRAFT_CHUNK_RAW_BYTES;
      const slice = bytes.subarray(start, Math.min(bytes.length, start + MAX_DRAFT_CHUNK_RAW_BYTES));
      await postToPort({
        type: 'chariox.app-view.handoff-draft-chunk',
        handoff_id: handoffId,
        draft_id: draftId,
        index,
        chunk_count: chunkCount,
        total_bytes: bytes.length,
        sha256: digest,
        data: toBase64(slice),
      });
    }
    return {
      entity_id: entityId,
      base_revision: baseRevision,
      draft_id: draftId,
      total_bytes: bytes.length,
      sha256: digest,
      chunk_count: chunkCount,
    };
  };

  // Shared positional indexing rule: within each form, every element in `form.elements`
  // with a non-empty string `name` advances its per-name index in DOM order (0, 1, 2, ...),
  // INCLUDING skipped controls (disabled, password, file, hidden, button/submit/reset/image/
  // fieldset/output, and Vault-marked controls). Restorers group `form.elements` by `el.name`
  // in DOM order the same way so `entry.index` always targets the exact control slot.
  const captureUnsubmittedForms = generation => {
    if (typeof document === 'undefined' || !document?.forms?.length) return null;
    const forms = [];
    for (let i = 0; i < document.forms.length; i++) {
      const form = document.forms[i];
      const entries = [];
      const countsByName = new Map();
      let hasData = false;
      const elements = form.elements ?? [];
      for (let j = 0; j < elements.length; j++) {
        const el = elements[j];
        if (!el || typeof el.name !== 'string' || !el.name) continue;
        const name = el.name;
        const index = countsByName.get(name) ?? 0;
        countsByName.set(name, index + 1);
        if (el.disabled) continue;
        const type = typeof el.type === 'string' ? el.type.toLowerCase() : '';
        if (type === 'password' || type === 'file' || type === 'hidden' || type === 'submit'
            || type === 'button' || type === 'reset' || type === 'image' || type === 'fieldset' || type === 'output') continue;
        if (el.__charioxVaultFilled === true || el.dataset?.charioxVaultFilled !== undefined
            || el.hasAttribute?.('data-chariox-vault-filled') || el.hasAttribute?.('data-vault-handle')) continue;
        if (type === 'checkbox' || type === 'radio') {
          const checked = Boolean(el.checked);
          const defaultChecked = typeof el.defaultChecked === 'boolean' ? el.defaultChecked : false;
          if (checked || checked !== defaultChecked) hasData = true;
          entries.push({ name, index, kind: type, value: typeof el.value === 'string' ? el.value : '', checked });
        } else if (type === 'select-multiple') {
          const optionList = el.options !== undefined && el.options !== null ? Array.from(el.options) : null;
          const values = el.selectedOptions
            ? Array.from(el.selectedOptions, opt => opt.value)
            : (optionList
                ? optionList.filter(opt => opt.selected).map(opt => opt.value)
                : (typeof el.value === 'string' && el.value.length > 0 ? [el.value] : []));
          const changedDefault = optionList
            ? optionList.some(opt => typeof opt.defaultSelected === 'boolean' && Boolean(opt.selected) !== opt.defaultSelected)
            : false;
          if (values.length > 0 || changedDefault) hasData = true;
          entries.push({ name, index, kind: 'select-multiple', values });
        } else if (type === 'select-one') {
          const optionList = el.options !== undefined && el.options !== null ? Array.from(el.options) : null;
          const selectedIndex = typeof el.selectedIndex === 'number' && Number.isInteger(el.selectedIndex)
            ? el.selectedIndex
            : (optionList ? optionList.findIndex(opt => Boolean(opt?.selected)) : -1);
          let defaultSelectedIndex = -1;
          if (optionList) {
            for (let k = optionList.length - 1; k >= 0; k--) {
              if (optionList[k]?.defaultSelected === true) {
                defaultSelectedIndex = k;
                break;
              }
            }
            if (defaultSelectedIndex === -1 && !(typeof el.size === 'number' && el.size > 1)) {
              defaultSelectedIndex = optionList.findIndex(opt =>
                opt && !opt.disabled && !(opt.parentElement?.tagName === 'OPTGROUP' && opt.parentElement.disabled));
            }
          }
          const value = typeof el.value === 'string' ? el.value : '';
          const selectChanged = optionList
            ? selectedIndex !== defaultSelectedIndex
            : value.length > 0;
          if (value.length > 0 || selectChanged) hasData = true;
          entries.push({ name, index, kind: 'select-one', value, selectedIndex });
        } else if (typeof el.value === 'string') {
          const defaultValue = typeof el.defaultValue === 'string' ? el.defaultValue : '';
          if (el.value.length > 0 || el.value !== defaultValue) hasData = true;
          entries.push({ name, index, kind: 'value', value: el.value });
        }
      }
      if (hasData) forms.push({ id: form.id || String(i), entries });
    }
    if (!forms.length) return null;
    return { entityId: '__chariox_forms__', baseRevision: generation, draft: { forms } };
  };

  const notifyListeners = (listeners, payload) => {
    for (const listener of [...listeners]) {
      try { listener(payload); } catch { /* isolate subscriber errors */ }
    }
  };

  const handleBeforeUpdate = async data => {
    const handoffId = data.handoff_id;
    const generation = data.generation;
    const nextGeneration = data.next_generation ?? null;
    const deadlineMs = Math.min(Math.max(1, Number(data.deadline_ms) || DEFAULT_PREPARE_DEADLINE_MS), DEFAULT_PREPARE_DEADLINE_MS);
    const context = Object.freeze({ handoffId, generation, nextGeneration, deadlineMs });
    let timer = null;
    let timedOut = false;
    const runHandlers = async () => {
      const outcomes = await Promise.allSettled(
        [...beforeUpdateHandlers].map(handler => Promise.resolve().then(() => handler(context))),
      );
      let captured = null;
      for (const outcome of outcomes) {
        if (outcome.status === 'rejected') {
          throw outcome.reason;
        }
        const result = outcome.value;
        if (result !== undefined && result !== null) {
          if (captured !== null) {
            throw coded('MULTIPLE_DRAFTS', 'Multiple beforeUpdate handlers returned drafts; only one handler may return a draft');
          }
          captured = result;
        }
      }
      if (captured === null) captured = captureUnsubmittedForms(generation);
      return captured;
    };
    try {
      const captured = await Promise.race([
        runHandlers(),
        new Promise((_, reject) => {
          timer = setTimeout(() => { timedOut = true; reject(coded('PREPARE_TIMEOUT', 'beforeUpdate handler exceeded deadline')); }, deadlineMs);
        }),
      ]);
      if (timer !== null && typeof clearTimeout === 'function') clearTimeout(timer);
      const wireDraft = captured !== null ? await serializeDraftForWire(captured, handoffId) : undefined;
      await call('chariox.view.prepareReady', wireDraft ? { ok: true, handoff_id: handoffId, draft: wireDraft } : { ok: true, handoff_id: handoffId });
    } catch (error) {
      if (timer !== null && typeof clearTimeout === 'function') clearTimeout(timer);
      const reason = timedOut ? 'prepare_timeout' : 'prepare_failed';
      const message = error instanceof Error ? error.message.slice(0, 256) : 'beforeUpdate failed';
      await call('chariox.view.prepareReady', { ok: false, handoff_id: handoffId, reason, message }).catch(() => {});
    }
  };

  const handleHandoffRestore = async data => {
    const handoffId = data.handoff_id;
    const token = ++nextRestoreToken;
    let tokens = inFlightRestores.get(handoffId);
    if (!tokens) {
      tokens = new Set();
      inFlightRestores.set(handoffId, tokens);
    }
    tokens.add(token);
    try {
      let draftText = data.draft ?? null;
      let totalBytes = typeof data.total_bytes === 'number' ? data.total_bytes : 0;
      let digest = typeof data.sha256 === 'string' ? data.sha256 : '';
      if (typeof data.draft_id === 'string') {
        const verified = await takeVerifiedIncomingDraft(handoffId, data.draft_id, data.total_bytes, data.sha256, data.chunk_count);
        draftText = verified.text;
        totalBytes = verified.totalBytes;
        digest = verified.sha256;
      } else if (typeof draftText === 'string') {
        const bytes = utf8Encode(draftText);
        if (bytes.length > MAX_INLINE_DRAFT_BYTES) throw coded('DRAFT_INTEGRITY_ERROR', 'Inline restore draft exceeds 192 KiB');
        totalBytes = bytes.length;
        const actualSha = await sha256(bytes);
        if (digest && digest !== actualSha) throw coded('DRAFT_INTEGRITY_ERROR', 'Inline restore draft failed SHA-256 verification');
        digest = actualSha;
      }
      if (!isRestoreActive(handoffId, token)) return;
      const draftRef = data.draft_ref ? Object.freeze({
        refId: data.draft_ref.refId ?? data.draft_ref.ref_id,
        totalBytes: data.draft_ref.totalBytes ?? data.draft_ref.total_bytes,
        sha256: data.draft_ref.sha256,
      }) : null;
      const restore = Object.freeze({
        handoffId,
        entityId: data.entity_id,
        baseRevision: data.base_revision,
        draft: draftText,
        draftRef,
        totalBytes,
        sha256: digest,
        ...(data.draft_local_step !== undefined ? { draftLocalStep: data.draft_local_step } : {}),
        ...(Array.isArray(data.settled_steps) ? { settledSteps: Object.freeze(data.settled_steps.slice()) } : {}),
        ...(data.terminal_outcome !== undefined ? { terminalOutcome: data.terminal_outcome } : {}),
      });
      currentInitialDraft = restore;
      if (handoffListeners.size === 0) {
        pendingHandoffRestore = restore;
      } else {
        pendingHandoffRestore = null;
        notifyListeners(handoffListeners, restore);
      }
    } catch {
      if (!isRestoreActive(handoffId, token)) return;
      await call('chariox.view.handoffApplied', {
        handoff_id: handoffId,
        draft_restored: false,
        applied_through_seq: -1,
      }).catch(() => {});
    } finally {
      clearRestoreToken(handoffId, token);
    }
  };

  addEventListener('message', event => {
    if (event.source !== parent) return;
    if (event.data?.type === 'chariox.app-view.host-disconnected') {
      const disconnectReason = coded('VIEW_DISCONNECTED', 'Connection to the view was lost');
      if (Number.isSafeInteger(event.data.id) && event.data.id >= 0) {
        markCloseDisconnected(event.data.id);
        const ctrl = activeCloseControllers.get(event.data.id);
        if (ctrl) {
          activeCloseControllers.delete(event.data.id);
          ctrl.abort(disconnectReason);
        }
      } else {
        for (const [id, ctrl] of [...activeCloseControllers.entries()]) {
          markCloseDisconnected(id);
          activeCloseControllers.delete(id);
          ctrl.abort(disconnectReason);
        }
      }
      return;
    }
    if (port || event.data?.type !== 'chariox.app-view.port' || event.ports.length !== 1) return;
    port = event.ports[0];
    port.onmessage = message => {
      const { data } = message;
      if (!plain(data) || typeof data.type !== 'string') return;
      if (data.type === 'chariox.app-view.result') {
        const pending = calls.get(data.id);
        if (!pending) return;
        calls.delete(data.id);
        if (pending.isBootCall) {
          bootCallsInFlight = Math.max(0, bootCallsInFlight - 1);
          notifyBootCallIdle();
        }
        if (data.ok === true) pending.resolve(data.result);
        else pending.reject(Object.assign(new Error(String(data.error?.message ?? 'The call did not complete')), { code: String(data.error?.code ?? 'CALL_FAILED') }));
        return;
      }
      if (data.type === 'chariox.app-view.footer-action') {
        if (typeof data.id !== 'string' || !FOOTER_ID_RE.test(data.id)) return;
        const action = Object.freeze(data.pressed !== undefined ? { id: data.id, pressed: Boolean(data.pressed) } : { id: data.id });
        notifyListeners(footerListeners, action);
        return;
      }
      if (data.type === 'chariox.app-view.dictation') {
        if (data.phase !== 'idle' && data.phase !== 'listening' && data.phase !== 'transcribing') return;
        const payload = Object.freeze({
          phase: data.phase,
          ...(typeof data.partialText === 'string' ? { partialText: data.partialText } : {}),
          ...(typeof data.words === 'string' ? { words: data.words } : {}),
          ...(typeof data.error === 'string' || data.error === null ? { error: data.error } : {}),
        });
        notifyListeners(dictationListeners, payload);
        return;
      }
      if (data.type === 'chariox.app-view.navigate') {
        if (typeof data.route !== 'string' || !data.route) return;
        const cleanParams = Object.create(null);
        if (plain(data.params)) {
          for (const [key, value] of Object.entries(data.params)) {
            if (typeof value === 'string') cleanParams[key] = value;
          }
        }
        const nav = Object.freeze({ route: data.route, params: Object.freeze({ ...cleanParams }) });
        if (navigateListeners.size === 0) {
          if (bufferedNavigations.length >= MAX_BUFFERED_EVENTS) bufferedNavigations.shift();
          bufferedNavigations.push(nav);
        } else {
          notifyListeners(navigateListeners, nav);
        }
        return;
      }
      if (data.type === 'chariox.app-view.external-files') {
        if (!Array.isArray(data.grant_ids) || data.grant_ids.length < 1 || data.grant_ids.length > MAX_EXTERNAL_FILES) return;
        const grantIds = [];
        for (const id of data.grant_ids) {
          if (typeof id !== 'string' || !id.trim() || id.length > MAX_CALL_OPERATION_ID_CHARS || hasControlChar(id)) return;
          grantIds.push(id);
        }
        if (!Array.isArray(data.files) || data.files.length > MAX_EXTERNAL_FILES) return;
        const files = [];
        for (const file of data.files) {
          if (!plain(file) || typeof file.name !== 'string' || !file.name.trim()
              || file.name.length > MAX_EXTERNAL_FILE_NAME_CHARS || hasControlChar(file.name)
              || file.name === '.' || file.name === '..' || file.name.includes('/') || file.name.includes('\\')
              || !Number.isSafeInteger(file.bytes) || file.bytes < 0) return;
          files.push(Object.freeze({ name: file.name, bytes: file.bytes }));
        }
        const payload = Object.freeze({
          grantIds: Object.freeze(grantIds),
          files: Object.freeze(files),
        });
        if (externalFilesListeners.size === 0) {
          if (bufferedExternalFiles.length >= MAX_BUFFERED_EVENTS) bufferedExternalFiles.shift();
          bufferedExternalFiles.push(payload);
        } else {
          notifyListeners(externalFilesListeners, payload);
        }
        return;
      }
      if (data.type === 'chariox.app-view.handoff-draft-chunk') {
        pushIncomingChunk(data);
        return;
      }
      if (data.type === 'chariox.app-view.before-close-cancel') {
        // Phase 1 of Stay: acknowledge reachability idempotently while keeping editing paused
        // until the client commits Stay via before-close-resume (or marks terminal disconnect).
        if (Number.isSafeInteger(data.id) && data.id >= 0
            && activeCloseControllers.has(data.id) && !disconnectedCloseIds.has(data.id)) {
          try {
            port?.postMessage({ type: 'chariox.app-view.before-close-cancelled', id: data.id });
          } catch {}
        }
        return;
      }
      if (data.type === 'chariox.app-view.before-close-resume') {
        // Phase 2 of Stay: client confirmed receipt and committed Stay.
        if (Number.isSafeInteger(data.id) && data.id >= 0 && !disconnectedCloseIds.has(data.id)) {
          const ctrl = activeCloseControllers.get(data.id);
          if (ctrl) {
            activeCloseControllers.delete(data.id);
            ctrl.abort();
          }
        }
        return;
      }
      if (data.type === 'chariox.app-view.before-close') {
        const closeId = Number.isSafeInteger(data.id) && data.id >= 0 ? data.id : undefined;
        if (closeId === undefined) {
          // Reject unnumbered close requests before invoking guest handlers; close() always assigns an ID.
          try {
            port?.postMessage({
              type: 'chariox.app-view.before-close-done',
              ok: false,
              dirty: unsavedChanges,
              reason: 'Close request requires a numeric id',
            });
          } catch {}
          return;
        }
        if (activeCloseControllers.has(closeId) || activeCloseControllers.size >= 16) {
          // Never evict an accepted close controller without aborting it: reject excess or
          // duplicate overlapping close requests before invoking any guest handler.
          try {
            port?.postMessage({
              type: 'chariox.app-view.before-close-done',
              ok: false,
              dirty: unsavedChanges,
              id: closeId,
              reason: 'Too many concurrent close requests',
            });
          } catch {}
          return;
        }
        const ctrl = makeCloseSignal();
        activeCloseControllers.set(closeId, ctrl);
        const context = Object.freeze({ signal: ctrl.signal });
        void (async () => {
          let ok = true;
          let reason;
          let recoveryDraft;
          for (const handler of [...beforeCloseHandlers]) {
            if (ctrl.signal.aborted) {
              ok = false;
              reason = 'Saving did not finish before closing';
              break;
            }
            try {
              const outcome = await handler(context);
              if (ctrl.signal.aborted) {
                ok = false;
                reason = 'Saving did not finish before closing';
                break;
              }
              if (outcome === false || (plain(outcome) && outcome.ok === false)) {
                ok = false;
                reason = typeof outcome?.reason === 'string' && outcome.reason
                  ? outcome.reason.slice(0, 512)
                  : 'Unsaved changes could not be saved before closing';
                if (typeof outcome?.draft === 'string' && utf8Encode(outcome.draft).length <= MAX_HOST_DRAFT_BYTES) {
                  recoveryDraft = outcome.draft;
                }
                break;
              }
            } catch (error) {
              ok = false;
              reason = typeof error?.message === 'string' && error.message
                ? error.message.slice(0, 512)
                : 'Unsaved changes could not be saved before closing';
              break;
            }
          }
          if (ctrl.signal.aborted) {
            if (activeCloseControllers.get(closeId) === ctrl) {
              activeCloseControllers.delete(closeId);
            }
            return;
          }
          if (ok && unsavedChanges) {
            ok = false;
            reason = 'You have unsaved changes';
          }
          // Always retain the controller—even when ok === true—because only the host knows
          // whether it already timed out and opened a Stay/Leave prompt before this reply arrived.
          // It is removed on before-close-cancel (Stay) or on teardown (Leave).
          try {
            port?.postMessage({
              type: 'chariox.app-view.before-close-done',
              ok,
              dirty: unsavedChanges,
              id: closeId,
              ...(reason !== undefined ? { reason } : {}),
              ...(recoveryDraft !== undefined ? { draft: recoveryDraft } : {}),
            });
          } catch {}
        })();
        return;
      }
      if (data.type === 'chariox.app-view.before-update') {
        if (typeof data.handoff_id === 'string' && SAFE_ID_RE.test(data.handoff_id)) void handleBeforeUpdate(data);
        return;
      }
      if (data.type === 'chariox.app-view.handoff-restore') {
        if (typeof data.handoff_id === 'string' && SAFE_ID_RE.test(data.handoff_id)) void handleHandoffRestore(data);
        return;
      }
      if (data.type === 'chariox.app-view.handoff-input') {
        if (typeof data.handoff_id !== 'string' || !SAFE_ID_RE.test(data.handoff_id)
            || !Number.isSafeInteger(data.seq) || data.seq < 0) return;
        const item = Object.freeze({ handoffId: data.handoff_id, seq: data.seq, payload: data.payload });
        if (handoffInputListeners.size === 0) {
          if (bufferedHandoffInputs.length >= MAX_BUFFERED_EVENTS) bufferedHandoffInputs.shift();
          bufferedHandoffInputs.push(item);
        } else {
          notifyListeners(handoffInputListeners, item);
        }
        return;
      }
      if (data.type === 'chariox.app-view.theme') {
        applyThemePayload(data);
        return;
      }
      if (data.type === 'chariox.app-view.handoff-abort') {
        if (typeof data.handoff_id !== 'string' || !SAFE_ID_RE.test(data.handoff_id)) return;
        inFlightRestores.delete(data.handoff_id);
        for (const [key, entry] of [...incomingChunks]) {
          if (entry.handoffId === data.handoff_id) dropIncomingDraft(key);
        }
        if (currentInitialDraft?.handoffId === data.handoff_id) currentInitialDraft = null;
        if (pendingHandoffRestore?.handoffId === data.handoff_id) pendingHandoffRestore = null;
        for (let i = bufferedHandoffInputs.length - 1; i >= 0; i--) {
          if (bufferedHandoffInputs[i].handoffId === data.handoff_id) bufferedHandoffInputs.splice(i, 1);
        }
        notifyListeners(handoffAbortListeners, Object.freeze({ handoffId: data.handoff_id }));
        return;
      }
      if (data.type === 'chariox.app-view.visibility') {
        if (typeof data.visible !== 'boolean') return;
        const wasVisible = isViewVisible();
        hostVisible = data.visible;
        const nowVisible = isViewVisible();
        if (!wasVisible && nowVisible) {
          quietPollMs = CHANGE_POLL_MIN_MS;
          wakeVisibilityWaiters();
        }
        if (wasVisible !== nowVisible && docTarget && typeof docTarget.dispatchEvent === 'function' && typeof Event === 'function') {
          try { docTarget.dispatchEvent(new Event('visibilitychange')); } catch {}
        }
      }
    };
    for (const send of waiting.splice(0)) send();
    if (typeof event.data.script === 'string' && !scriptMounted && typeof document !== 'undefined' && document.body) {
      scriptMounted = true;
      const script = document.createElement('script');
      script.type = 'module';
      script.textContent = event.data.script;
      document.body.append(script);
    }
    scheduleContentReady();
  });

  const waitWithVisibilityWake = delayMs => new Promise(resolve => {
    let settled = false;
    const done = wokenByVisibility => {
      if (settled) return;
      settled = true;
      if (typeof clearTimeout === 'function') clearTimeout(timer);
      visibilityWaiters.delete(onVisible);
      resolve(wokenByVisibility);
    };
    const onVisible = () => done(true);
    const timer = setTimeout(() => done(false), delayMs);
    visibilityWaiters.add(onVisible);
  });

  // The App backend's change feed (`view_changes`): the changes after `since`, asked again with bounded backoff
  // while visible (1 s -> 2 s -> 4 s -> 5 s) until one arrives or `waitMs` (at most 30 s) is up. While hidden
  // (inactive Desk, minimized window, or hidden tab), pauses polling until visible again or `waitMs` expires.
  // A reader that fell behind (`dropped`) is answered at once.
  const changes = async (since, waitMs = 0) => {
    if (!Number.isSafeInteger(since) || since < 0 || !Number.isFinite(waitMs) || waitMs < 0) throw new TypeError('changes takes a feed position and a wait in milliseconds');
    if (waitMs === 0) return call('view_changes', { since });
    const until = Date.now() + Math.min(waitMs, 30000);
    for (;;) {
      if (!isViewVisible()) {
        const left = until - Date.now();
        if (left <= 0) return { latest: since, dropped: false, changes: [] };
        await waitWithVisibilityWake(left);
        if (!isViewVisible()) {
          if (until - Date.now() <= 0) return { latest: since, dropped: false, changes: [] };
          continue;
        }
      }
      const answer = await call('view_changes', { since });
      if (answer.dropped || answer.changes.length) {
        quietPollMs = CHANGE_POLL_MIN_MS;
        return answer;
      }
      const left = until - Date.now();
      if (left <= 0) return answer;
      const delay = Math.min(quietPollMs, left);
      const cappedByDeadline = delay === left;
      quietPollMs = Math.min(quietPollMs * 2, CHANGE_POLL_MAX_MS);
      const wokenByVisibility = await waitWithVisibilityWake(delay);
      if (until - Date.now() <= 0 || (cappedByDeadline && !wokenByVisibility)) return answer;
    }
  };

  const setFooter = async items => {
    const normalized = parseFooter(items);
    return call('chariox.ui.setFooter', { items: normalized });
  };
  const onFooterAction = fn => {
    if (typeof fn !== 'function') throw new TypeError('onFooterAction requires a callback function');
    footerListeners.add(fn);
    return () => { footerListeners.delete(fn); };
  };
  const onExternalFiles = fn => {
    if (typeof fn !== 'function') throw new TypeError('onExternalFiles requires a callback function');
    const wasEmpty = externalFilesListeners.size === 0;
    externalFilesListeners.add(fn);
    if (wasEmpty && bufferedExternalFiles.length > 0) {
      for (const item of bufferedExternalFiles.splice(0)) {
        try { fn(item); } catch { /* isolate subscriber errors */ }
      }
    }
    return () => { externalFilesListeners.delete(fn); };
  };
  const setAgentPane = async hint => {
    const normalized = parseAgentPane(hint);
    return call('chariox.ui.setAgentPane', normalized);
  };
  const dictation = async action => {
    const value = typeof action === 'string' ? action : (plain(action) ? action.action : null);
    if (value !== 'toggle' && value !== 'stop' && value !== 'cancel') {
      throw coded('INVALID_DICTATION', 'dictation action must be toggle, stop, or cancel');
    }
    return call('chariox.ui.dictation', { action: value });
  };
  const onDictation = fn => {
    if (typeof fn !== 'function') throw new TypeError('onDictation requires a callback function');
    dictationListeners.add(fn);
    return () => { dictationListeners.delete(fn); };
  };
  // Chariox shows its own list; the page learns only the one agent the person chose, or null when they closed it.
  // With an agent the page already knows, the person is asked about that one instead of being shown the list.
  const pickAgent = async (known) => {
    const { agent } = await call('chariox.ui.pickAgent', known === undefined ? {} : known);
    return agent ? Object.freeze({ ...agent }) : null;
  };
  const ui = Object.freeze({
    setFooter,
    onFooterAction,
    setAgentPane,
    setAgentPanel: setAgentPane,
    onExternalFiles,
    dictation,
    onDictation,
    pickAgent,
  });

  const onNavigate = fn => {
    if (typeof fn !== 'function') throw new TypeError('onNavigate requires a callback function');
    const wasEmpty = navigateListeners.size === 0;
    navigateListeners.add(fn);
    if (wasEmpty && bufferedNavigations.length > 0) {
      for (const nav of bufferedNavigations.splice(0)) {
        try { fn(nav); } catch { /* isolate subscriber errors */ }
      }
    }
    return () => { navigateListeners.delete(fn); };
  };

  const beforeUpdate = fn => {
    if (typeof fn !== 'function') throw new TypeError('beforeUpdate requires a callback function');
    if (!beforeUpdateHandlers.has(fn) && beforeUpdateHandlers.size >= MAX_BEFORE_UPDATE_HANDLERS) {
      throw coded('TOO_MANY_HANDLERS', `At most ${MAX_BEFORE_UPDATE_HANDLERS} beforeUpdate handlers may be registered`);
    }
    beforeUpdateHandlers.add(fn);
    return () => { beforeUpdateHandlers.delete(fn); };
  };
  const beforeClose = fn => {
    if (typeof fn !== 'function') throw new TypeError('beforeClose requires a callback function');
    if (!beforeCloseHandlers.has(fn) && beforeCloseHandlers.size >= MAX_BEFORE_UPDATE_HANDLERS) {
      throw coded('TOO_MANY_HANDLERS', `At most ${MAX_BEFORE_UPDATE_HANDLERS} beforeClose handlers may be registered`);
    }
    beforeCloseHandlers.add(fn);
    return () => { beforeCloseHandlers.delete(fn); };
  };
  const onHandoff = fn => {
    if (typeof fn !== 'function') throw new TypeError('onHandoff requires a callback function');
    const wasEmpty = handoffListeners.size === 0;
    handoffListeners.add(fn);
    if (wasEmpty && pendingHandoffRestore !== null) {
      const pending = pendingHandoffRestore;
      pendingHandoffRestore = null;
      try { fn(pending); } catch { /* isolate subscriber errors */ }
    }
    return () => { handoffListeners.delete(fn); };
  };
  const onHandoffInput = fn => {
    if (typeof fn !== 'function') throw new TypeError('onHandoffInput requires a callback function');
    const wasEmpty = handoffInputListeners.size === 0;
    handoffInputListeners.add(fn);
    if (wasEmpty && bufferedHandoffInputs.length > 0) {
      for (const item of bufferedHandoffInputs.splice(0)) {
        try { fn(item); } catch { /* isolate subscriber errors */ }
      }
    }
    return () => { handoffInputListeners.delete(fn); };
  };
  const onHandoffAbort = fn => {
    if (typeof fn !== 'function') throw new TypeError('onHandoffAbort requires a callback function');
    handoffAbortListeners.add(fn);
    return () => { handoffAbortListeners.delete(fn); };
  };
  const handoffApplied = async ack => {
    if (!plain(ack)) throw coded('INVALID_HANDOFF_ACK', 'handoffApplied requires an acknowledgement object');
    const handoffId = ack.handoffId ?? ack.handoff_id;
    const draftRestored = ack.draftRestored ?? ack.draft_restored;
    const appliedThroughSeq = ack.appliedThroughSeq ?? ack.applied_through_seq ?? -1;
    if (typeof handoffId !== 'string' || !SAFE_ID_RE.test(handoffId)) {
      throw coded('INVALID_HANDOFF_ACK', 'handoffApplied requires a valid handoffId');
    }
    if (typeof draftRestored !== 'boolean') {
      throw coded('INVALID_HANDOFF_ACK', 'handoffApplied requires boolean draftRestored');
    }
    if (!Number.isSafeInteger(appliedThroughSeq) || appliedThroughSeq < -1) {
      throw coded('INVALID_HANDOFF_ACK', 'handoffApplied appliedThroughSeq must be an integer >= -1');
    }
    const payload = {
      handoff_id: handoffId,
      draft_restored: draftRestored,
      applied_through_seq: appliedThroughSeq,
    };
    const rawSnapshot = ack.draftSnapshot ?? ack.draft_snapshot;
    if (rawSnapshot !== undefined && rawSnapshot !== null) {
      payload.draft_snapshot = await serializeDraftForWire(rawSnapshot, handoffId);
    }
    const rawRef = ack.draftRef ?? ack.draft_ref;
    if (rawRef !== undefined && rawRef !== null) {
      if (!plain(rawRef)) throw coded('INVALID_HANDOFF_ACK', 'handoffApplied draftRef must be an object');
      payload.draft_ref = {
        ref_id: rawRef.ref_id ?? rawRef.refId,
        total_bytes: rawRef.total_bytes ?? rawRef.totalBytes,
        sha256: rawRef.sha256,
      };
    }
    return call('chariox.view.handoffApplied', payload);
  };
  const draftConflict = async (detail = {}) => {
    if (!plain(detail)) throw coded('INVALID_HANDOFF', 'draftConflict requires an object');
    return call('chariox.view.draftConflict', detail);
  };
  const setUnsavedChanges = dirty => {
    unsavedChanges = Boolean(dirty);
    void postToPort({ type: 'chariox.app-view.unsaved-state', dirty: unsavedChanges }).catch(() => {});
  };
  const view = Object.freeze({
    get initialDraft() { return currentInitialDraft; },
    beforeUpdate,
    beforeClose,
    setUnsavedChanges,
    onHandoff,
    onHandoffRestore: onHandoff,
    onHandoffInput,
    onHandoffAbort,
    handoffApplied,
    draftConflict,
  });

  const isSafeThemeValue = value => {
    if (typeof value !== 'string') return false;
    const trimmed = value.trim();
    if (!SAFE_THEME_VALUE_RE.test(trimmed) || UNSAFE_THEME_KEYWORD_RE.test(trimmed) || trimmed.includes('//')) return false;
    let depth = 0;
    for (let i = 0; i < trimmed.length; i++) {
      const ch = trimmed[i];
      if (ch === '(') depth++;
      else if (ch === ')' && --depth < 0) return false;
    }
    return depth === 0;
  };
  const isSafeFontThemeValue = value => {
    if (typeof value !== 'string') return false;
    const trimmed = value.trim();
    if (!SAFE_THEME_FONT_VALUE_RE.test(trimmed) || UNSAFE_THEME_KEYWORD_RE.test(trimmed)) return false;
    let inDouble = false;
    let inSingle = false;
    for (let i = 0; i < trimmed.length; i++) {
      const ch = trimmed[i];
      if (ch === '"' && !inSingle) inDouble = !inDouble;
      else if (ch === "'" && !inDouble) inSingle = !inSingle;
    }
    return !inDouble && !inSingle;
  };
  const readThemeFontFaces = raw => {
    if (!Array.isArray(raw) || raw.length > MAX_THEME_FONT_FACES) return null;
    const out = [];
    for (const face of raw) {
      if (!plain(face)) return null;
      if (typeof face.family !== 'string' || !SAFE_FONT_FAMILY_RE.test(face.family.trim())) return null;
      if (typeof face.dataUrl !== 'string' || face.dataUrl.length > MAX_THEME_FONT_DATA_URL_CHARS || !SAFE_FONT_DATA_URL_RE.test(face.dataUrl)) return null;
      if (typeof face.format !== 'string' || !SAFE_FONT_FORMATS.has(face.format)) return null;
      if (!Number.isInteger(face.weight) || face.weight < 100 || face.weight > 900) return null;
      let unicodeRange;
      if (face.unicodeRange !== undefined) {
        if (typeof face.unicodeRange !== 'string' || !SAFE_FONT_UNICODE_RANGE_RE.test(face.unicodeRange.trim())) return null;
        unicodeRange = face.unicodeRange.trim();
      }
      out.push({ family: face.family.trim(), dataUrl: face.dataUrl, format: face.format, weight: face.weight, unicodeRange });
    }
    return out;
  };
  const applyThemePayload = data => {
    if (!plain(data) || (data.base !== 'light' && data.base !== 'dark')) return;
    let look;
    if (data.look !== undefined) {
      if (typeof data.look !== 'string' || !SAFE_THEME_LOOK_RE.test(data.look)) return;
      look = data.look;
    }
    const cleanTokens = Object.create(null);
    if (data.tokens !== undefined) {
      if (!plain(data.tokens)) return;
      for (const [name, value] of Object.entries(data.tokens)) {
        if (!THEME_TOKENS.has(name)) return;
        const safe = THEME_FONT_TOKENS.has(name) ? isSafeFontThemeValue(value) : isSafeThemeValue(value);
        if (!safe) return;
        cleanTokens[name] = value.trim();
      }
    }
    let cleanFontFaces = null;
    if (data.fontFaces !== undefined) {
      cleanFontFaces = readThemeFontFaces(data.fontFaces);
      if (!cleanFontFaces) return;
    }
    const declarations = [`--chariox-theme:${data.base}`];
    for (const name of THEME_TOKEN_ORDER) {
      if (hasOwn(cleanTokens, name)) declarations.push(`--chariox-${name}:${cleanTokens[name]}`);
    }
    if (typeof document !== 'undefined' && document.documentElement) {
      document.documentElement.dataset.charioxTheme = data.base;
      if (look !== undefined) document.documentElement.dataset.charioxLook = look;
      else delete document.documentElement.dataset.charioxLook;
      if (cleanFontFaces && cleanFontFaces.length > 0) {
        const fontRules = cleanFontFaces.map(face =>
          `@font-face{font-family:"${face.family}";src:url("${face.dataUrl}") format("${face.format}");font-style:normal;font-weight:${face.weight};font-display:swap;${face.unicodeRange ? `unicode-range:${face.unicodeRange};` : ''}}`,
        );
        const fontHref = 'data:text/css;base64,' + toBase64(utf8Encode(fontRules.join('\n')));
        let fontSheet = document.getElementById('chariox-font-sheet');
        if (!fontSheet) {
          fontSheet = document.createElement('link');
          fontSheet.id = 'chariox-font-sheet';
          fontSheet.rel = 'stylesheet';
          if (document.head) document.head.prepend(fontSheet);
        }
        fontSheet.href = fontHref;
      }
      const href = 'data:text/css;base64,' + toBase64(utf8Encode(`:root{${declarations.join(';')}}`));
      let sheet = document.getElementById('chariox-theme-sheet');
      if (!sheet) {
        sheet = document.createElement('link');
        sheet.id = 'chariox-theme-sheet';
        sheet.rel = 'stylesheet';
        if (document.head) document.head.prepend(sheet);
      }
      sheet.href = href;
      if (typeof CustomEvent === 'function' && typeof document.documentElement.dispatchEvent === 'function') {
        try {
          const detail = look !== undefined
            ? { base: data.base, look, tokens: Object.freeze({ ...cleanTokens }) }
            : { base: data.base, tokens: Object.freeze({ ...cleanTokens }) };
          document.documentElement.dispatchEvent(new CustomEvent('chariox:themechange', {
            detail: Object.freeze(detail),
          }));
        } catch { /* ignore listener errors */ }
      }
    }
  };

  // Row 2501: signal genuine user input inside the opaque App iframe so host chrome
  // (such as an unlocked "Nothing heard." panel) clears without seeing any event detail.
  if (typeof document !== 'undefined' && typeof document.addEventListener === 'function' && typeof parent?.postMessage === 'function') {
    let lastUserActivityAt = 0;
    const reportUserActivity = event => {
      if (!event?.isTrusted) return;
      const now = Date.now();
      if (now - lastUserActivityAt < 100) return;
      lastUserActivityAt = now;
      try { parent.postMessage({ type: 'chariox.app-view.user-activity' }, '*'); } catch {}
    };
    document.addEventListener('pointerdown', reportUserActivity, { capture: true, passive: true });
    document.addEventListener('keydown', reportUserActivity, true);
  }

  const chariox = Object.freeze({ call, changes, ui, view, onNavigate });
  Object.defineProperty(globalThis, 'chariox', { value: chariox, writable: false, configurable: false });
}

export function assemble() {
  const sourceEl = document.getElementById('app-source');
  const raw = sourceEl.textContent;
  sourceEl.remove();
  let bytes;
  if (typeof Uint8Array.fromBase64 === 'function') {
    bytes = Uint8Array.fromBase64(raw);
  } else {
    const binary = atob(raw);
    bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
  }
  const source = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes));
  const style = document.createElement('link'); style.rel = 'stylesheet';
  const css = 'html,body{margin:0;width:100%;height:100%;overflow:hidden}#' + source.rootId + '{width:100%;height:100%}' + source.style;
  const cssBytes = new TextEncoder().encode(css);
  let cssBase64;
  if (typeof cssBytes.toBase64 === 'function') {
    cssBase64 = cssBytes.toBase64();
  } else {
    let cssBinary = '';
    for (let i = 0; i < cssBytes.length; i += 8192) cssBinary += String.fromCharCode(...cssBytes.subarray(i, i + 8192));
    cssBase64 = btoa(cssBinary);
  }
  style.href = 'data:text/css;base64,' + cssBase64;
  document.head.append(style);
  const root = document.createElement('div'); root.id = source.rootId; document.body.append(root);
  const script = document.createElement('script'); script.type = 'module'; script.textContent = source.script; document.body.append(script);
}
