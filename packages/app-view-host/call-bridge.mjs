// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The App page's typed backend calls, trusted-chrome events, and chunked handoff drafts,
// carried over private MessagePorts: page <-> trusted host <-> embedding client.
// Zero imports: served directly beside client.mjs in static browser assets.
export const CALL = 'chariox.app-view.call';
export const RESULT = 'chariox.app-view.result';
export const FOOTER_ACTION = 'chariox.app-view.footer-action';
export const DICTATION = 'chariox.app-view.dictation';
export const NAVIGATE = 'chariox.app-view.navigate';
export const EXTERNAL_FILES = 'chariox.app-view.external-files';
export const BEFORE_UPDATE = 'chariox.app-view.before-update';
export const BEFORE_CLOSE = 'chariox.app-view.before-close';
export const BEFORE_CLOSE_DONE = 'chariox.app-view.before-close-done';
export const BEFORE_CLOSE_CANCEL = 'chariox.app-view.before-close-cancel';
export const BEFORE_CLOSE_CANCELLED = 'chariox.app-view.before-close-cancelled';
export const BEFORE_CLOSE_RESUME = 'chariox.app-view.before-close-resume';
export const UNSAVED_STATE = 'chariox.app-view.unsaved-state';
export const HANDOFF_RESTORE = 'chariox.app-view.handoff-restore';
export const HANDOFF_INPUT = 'chariox.app-view.handoff-input';
export const HANDOFF_ABORT = 'chariox.app-view.handoff-abort';
export const HANDOFF_DRAFT_CHUNK = 'chariox.app-view.handoff-draft-chunk';
export const THEME = 'chariox.app-view.theme';
export const VISIBILITY = 'chariox.app-view.visibility';

// Public App theme contract: light/dark + palette colours only.
export const APP_PUBLIC_THEME_TOKENS = Object.freeze([
  'ink', 'muted',
  'paper', 'panel', 'desktop', 'line',
  'accent', 'on-accent', 'action-fill', 'action-label',
  'surface-selected', 'surface-hover',
  'status-idle', 'status-unread', 'status-waiting', 'warning', 'danger',
]);

// Built-in App extension: shell surfaces, glass washes, rims, blur, and radii (never exposed to third-party Apps).
const APP_BUILTIN_ONLY_THEME_TOKENS = Object.freeze([
  'call-decline-fill', 'call-action-label',
  'chrome', 'frame-surface', 'window-header-surface',
  'pane-surface', 'pane-active-surface', 'pane-active-header-surface', 'pane-prompt-surface', 'pane-focus-border',
  'mist', 'glass', 'lens', 'body-glass', 'card-glass',
  'frost', 'edge', 'panel-edge', 'shine', 'lift',
  'frame-curve', 'pane-curve', 'button-curve', 'cut',
  'ui-font', 'serif-font', 'mono-font',
]);
export const APP_THEME_TOKENS = Object.freeze([
  ...APP_PUBLIC_THEME_TOKENS,
  ...APP_BUILTIN_ONLY_THEME_TOKENS,
]);
const allowedThemeTokens = new Set(APP_THEME_TOKENS);
const APP_FONT_THEME_TOKENS = new Set(['ui-font', 'serif-font', 'mono-font']);
const SAFE_THEME_LOOK_PATTERN = /^[a-z0-9-]{1,48}$/;
const SAFE_THEME_VALUE_PATTERN = /^[A-Za-z0-9#(),.%/ +-]{1,256}$/;
const SAFE_THEME_FONT_VALUE_PATTERN = /^[A-Za-z0-9"', -]{1,256}$/;
const UNSAFE_THEME_KEYWORD_PATTERN = /\b(?:url|import|expression|behavior|var|attr|env)\b/i;
const MAX_THEME_FONT_FACES = 8;
const MAX_THEME_FONT_DATA_URL_CHARS = 256 * 1024;
const THEME_FONT_FACE_KEYS = new Set(['family', 'dataUrl', 'format', 'weight', 'unicodeRange']);
const SAFE_FONT_FAMILY_PATTERN = /^[A-Za-z0-9 -]{1,64}$/;
const SAFE_FONT_DATA_URL_PATTERN = /^data:font\/(?:woff2|ttf|otf);base64,[A-Za-z0-9+/]+=*$/;
const SAFE_FONT_FORMATS = new Set(['woff2', 'truetype', 'opentype']);
const SAFE_FONT_UNICODE_RANGE_PATTERN = /^[U+0-9A-Fa-f, -]{1,512}$/;

export const MAX_METHOD_LENGTH = 256;
export const MAX_INPUT_BYTES = 1024 * 1024;
export const MAX_PENDING_CALLS = 16;
export const MAX_CALL_OPERATION_ID_CHARS = 128;
export const MAX_CALL_ENTITY_ID_CHARS = 256;
export const MAX_CALL_REVISION_CHARS = 256;

export const MAX_FOOTER_ITEMS = 12;
export const MAX_FOOTER_LABEL_CHARS = 48;
export const MAX_FOOTER_STATUS_CHARS = 120;
export const FOOTER_ID_PATTERN = /^[A-Za-z0-9_.:-]{1,64}$/;
export const APP_FOOTER_ICONS = Object.freeze([
  'agent', 'bolt', 'branch', 'check', 'code', 'copy', 'download', 'edit',
  'eye', 'eye-closed', 'folder', 'grid', 'info', 'pause', 'pin', 'play',
  'plus', 'search', 'settings', 'star', 'stop', 'trash', 'upload',
]);
const allowedFooterIcons = new Set(APP_FOOTER_ICONS);

export const AGENT_PANE_MIN_SIZE = 120;
export const AGENT_PANE_MAX_SIZE = 1200;

export const MAX_INLINE_DRAFT_BYTES = 192 * 1024;
export const MAX_DRAFT_CHUNK_RAW_BYTES = 144 * 1024;
export const MAX_DRAFT_CHUNK_BYTES = 192 * 1024;
export const MAX_HOST_DRAFT_BYTES = 2 * 1024 * 1024;
export const MAX_DRAFT_CHUNKS = 32;
export const DEFAULT_PREPARE_DEADLINE_MS = 5000;

export const MAX_NAVIGATE_ROUTE_CHARS = 512;
export const MAX_NAVIGATE_PARAMS = 32;
export const MAX_NAVIGATE_PARAM_CHARS = 512;
export const MAX_EXTERNAL_FILES = 64;
export const MAX_EXTERNAL_FILE_NAME_CHARS = 255;

const SHA256_PATTERN = /^sha256:[a-f0-9]{64}$/;
const HEX_SHA256_PATTERN = /^[a-f0-9]{64}$/;
const SAFE_ID_PATTERN = /^[A-Za-z0-9_.:-]{1,128}$/;
const CALL_OPTION_KEYS = new Set(['handoff_replay', 'operation_id', 'expected_state_revision', 'draft_ref']);
const CALL_DRAFT_REF_KEYS = new Set(['ref_id', 'total_bytes', 'sha256', 'entity_id', 'base_revision']);
const VAULT_MARKER_KEYS = new Set(['__charioxVaultFilled', 'vaultHandle', 'vault_handle', 'vaultFilled', 'vault_filled']);

const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

const plain = value => value !== null && typeof value === 'object' && !Array.isArray(value);
const callNumber = value => Number.isSafeInteger(value) && value >= 0;
const sameKeys = (value, keys) => Object.keys(value).sort().join() === keys;
const coded = (code, message) => Object.assign(new Error(message), { code });

export function encodeBase64(bytes) {
  let binary = '';
  for (let i = 0; i < bytes.length; i += 8192) binary += String.fromCharCode(...bytes.subarray(i, i + 8192));
  return btoa(binary);
}

export function decodeBase64(text, maxBytes = MAX_DRAFT_CHUNK_RAW_BYTES) {
  if (typeof text !== 'string' || !text || text.length > MAX_DRAFT_CHUNK_BYTES || text.length % 4 !== 0
      || !/^[A-Za-z0-9+/]*={0,2}$/.test(text)) return null;
  let bytes;
  try { bytes = Uint8Array.from(atob(text), c => c.charCodeAt(0)); } catch { return null; }
  if (!bytes.length || bytes.length > maxBytes || encodeBase64(bytes) !== text) return null;
  return bytes;
}

export async function sha256Digest(bytes) {
  const raw = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
  return 'sha256:' + Array.from(raw, byte => byte.toString(16).padStart(2, '0')).join('');
}

export function scrubVaultFields(value) {
  if (Array.isArray(value)) return value.map(scrubVaultFields);
  if (!plain(value)) return value;
  if (value.__charioxVaultFilled === true || value.vaultFilled === true || value.vault_filled === true
      || typeof value.vaultHandle === 'string' || typeof value.vault_handle === 'string') return null;
  const clean = {};
  for (const [key, entry] of Object.entries(value)) {
    if (VAULT_MARKER_KEYS.has(key)) continue;
    clean[key] = scrubVaultFields(entry);
  }
  return clean;
}

function hasAsciiControlChar(value) {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code <= 0x1f || code === 0x7f) return true;
  }
  return false;
}

function cleanFooterText(value, maxLength, field) {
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
}

function readFooterId(value, required) {
  if (value === undefined) {
    if (required) throw coded('INVALID_FOOTER', 'Footer action items require an id');
    return undefined;
  }
  if (typeof value !== 'string' || !FOOTER_ID_PATTERN.test(value)) {
    throw coded('INVALID_FOOTER', 'Footer item id must be 1 to 64 safe characters');
  }
  return value;
}

function readFooterIcon(value) {
  if (value === undefined) return undefined;
  if (typeof value !== 'string' || !allowedFooterIcons.has(value)) {
    throw coded('INVALID_FOOTER', 'Footer icon is not in the Chariox icon set');
  }
  return value;
}

export function parseFooterInput(input) {
  const rawItems = Array.isArray(input) ? input : (plain(input) && Array.isArray(input.items) ? input.items : null);
  if (!rawItems) throw coded('INVALID_FOOTER', 'setFooter requires an object with an items array');
  if (rawItems.length > MAX_FOOTER_ITEMS) throw coded('INVALID_FOOTER', `Footer may declare at most ${MAX_FOOTER_ITEMS} items`);
  const seenActionIds = new Set();
  const items = rawItems.map(raw => {
    if (!plain(raw)) throw coded('INVALID_FOOTER', 'Footer item must be an object');
    const { kind } = raw;
    if (kind === 'separator') {
      const id = readFooterId(raw.id, false);
      return id ? { kind: 'separator', id } : { kind: 'separator' };
    }
    if (kind === 'status') {
      const id = readFooterId(raw.id, false);
      const text = cleanFooterText(raw.text, MAX_FOOTER_STATUS_CHARS, 'status text');
      const icon = readFooterIcon(raw.icon);
      const tone = raw.tone === undefined ? undefined : (raw.tone === 'muted' || raw.tone === 'accent' || raw.tone === 'danger' ? raw.tone : null);
      if (tone === null) throw coded('INVALID_FOOTER', 'Footer status tone must be muted, accent, or danger');
      return { kind: 'status', text, ...(id ? { id } : {}), ...(tone ? { tone } : {}), ...(icon ? { icon } : {}) };
    }
    if (kind === 'button') {
      const id = readFooterId(raw.id, true);
      if (seenActionIds.has(id)) throw coded('INVALID_FOOTER', `Duplicate footer action id: ${id}`);
      seenActionIds.add(id);
      const label = cleanFooterText(raw.label, MAX_FOOTER_LABEL_CHARS, 'button label');
      const icon = readFooterIcon(raw.icon);
      const variant = raw.variant === undefined ? undefined : (raw.variant === 'default' || raw.variant === 'primary' || raw.variant === 'danger' ? raw.variant : null);
      if (variant === null) throw coded('INVALID_FOOTER', 'Footer button variant must be default, primary, or danger');
      if (raw.disabled !== undefined && typeof raw.disabled !== 'boolean') throw coded('INVALID_FOOTER', 'Footer button disabled must be a boolean');
      return { kind: 'button', id, label, ...(icon ? { icon } : {}), ...(variant ? { variant } : {}), ...(raw.disabled ? { disabled: true } : {}) };
    }
    if (kind === 'toggle') {
      const id = readFooterId(raw.id, true);
      if (seenActionIds.has(id)) throw coded('INVALID_FOOTER', `Duplicate footer action id: ${id}`);
      seenActionIds.add(id);
      const label = cleanFooterText(raw.label, MAX_FOOTER_LABEL_CHARS, 'toggle label');
      if (typeof raw.pressed !== 'boolean') throw coded('INVALID_FOOTER', 'Footer toggle requires a boolean pressed state');
      const icon = readFooterIcon(raw.icon);
      if (raw.disabled !== undefined && typeof raw.disabled !== 'boolean') throw coded('INVALID_FOOTER', 'Footer toggle disabled must be a boolean');
      return { kind: 'toggle', id, label, pressed: raw.pressed, ...(icon ? { icon } : {}), ...(raw.disabled ? { disabled: true } : {}) };
    }
    throw coded('INVALID_FOOTER', 'Unknown footer item kind');
  });
  return { items };
}

export function parseAgentPaneInput(input) {
  if (!plain(input)) throw coded('INVALID_AGENT_PANE', 'Agent pane layout must be an object');
  let placement = null;
  const rawPlacement = input.placement;
  const rawPreset = input.preset;
  if (rawPlacement === 'right' || rawPlacement === 'left' || rawPlacement === 'bottom'
      || rawPlacement === 'floating' || rawPlacement === 'inline-prompt' || rawPlacement === 'hidden') {
    placement = rawPlacement;
  } else if (rawPlacement === 'none') {
    placement = 'hidden';
  } else if (rawPlacement === 'drawer') {
    placement = 'floating';
  } else if (rawPlacement === 'prompt') {
    placement = 'inline-prompt';
  } else if (rawPlacement === undefined) {
    if (rawPreset === 'transcript') placement = 'right';
    else if (rawPreset === 'drawer') placement = 'floating';
    else if (rawPreset === 'prompt') placement = 'inline-prompt';
    else if (rawPreset === 'hidden') placement = 'hidden';
  }
  if (!placement) throw coded('INVALID_AGENT_PANE', 'Agent pane placement must be right, left, bottom, floating, inline-prompt, or hidden');
  const rawSize = input.size ?? input.width ?? input.height;
  let size;
  if (rawSize !== undefined) {
    if (typeof rawSize !== 'number' || !Number.isFinite(rawSize)) {
      throw coded('INVALID_AGENT_PANE', 'Agent pane size must be a finite number');
    }
    if (rawSize < AGENT_PANE_MIN_SIZE || rawSize > AGENT_PANE_MAX_SIZE) {
      throw coded('INVALID_AGENT_PANE', `Agent pane size must be between ${AGENT_PANE_MIN_SIZE} and ${AGENT_PANE_MAX_SIZE} CSS pixels`);
    }
    size = Math.round(rawSize);
  }
  if (input.open !== undefined && typeof input.open !== 'boolean') {
    throw coded('INVALID_AGENT_PANE', 'Agent pane open must be a boolean');
  }
  return { placement, ...(size !== undefined ? { size } : {}), ...(input.open !== undefined ? { open: input.open } : {}) };
}

function readDraftRef(raw) {
  if (raw === undefined || raw === null) return null;
  if (!plain(raw)) return undefined;
  const refId = typeof raw.ref_id === 'string' ? raw.ref_id : (typeof raw.refId === 'string' ? raw.refId : '');
  const totalBytes = raw.total_bytes ?? raw.totalBytes;
  const sha256 = raw.sha256;
  if (!SAFE_ID_PATTERN.test(refId) || !Number.isSafeInteger(totalBytes) || totalBytes < 0 || totalBytes > MAX_HOST_DRAFT_BYTES
      || typeof sha256 !== 'string' || !SHA256_PATTERN.test(sha256)) return undefined;
  return { refId, totalBytes, sha256 };
}

function validateDraftPayload(raw, code) {
  if (raw === undefined || raw === null) return;
  if (!plain(raw)) throw coded(code, 'Draft payload must be an object');
  const entityId = raw.entity_id ?? raw.entityId;
  const baseRevision = raw.base_revision ?? raw.baseRevision;
  if (typeof entityId !== 'string' || !entityId || entityId.length > 256
      || typeof baseRevision !== 'string' || !baseRevision || baseRevision.length > 256) {
    throw coded(code, 'Draft requires non-empty entity_id and base_revision');
  }
  const hasInline = raw.draft !== undefined && raw.draft !== null;
  const hasChunked = raw.draft_id !== undefined && raw.draft_id !== null;
  const hasRef = (raw.draft_ref !== undefined && raw.draft_ref !== null) || (raw.draftRef !== undefined && raw.draftRef !== null);
  if (!hasInline && !hasChunked && !hasRef) throw coded(code, 'Draft must provide inline draft, chunked draft_id, or draft_ref');
  if (hasInline) {
    const serialized = typeof raw.draft === 'string' ? raw.draft : JSON.stringify(raw.draft);
    if (typeof serialized !== 'string' || encoder.encode(serialized).length > MAX_INLINE_DRAFT_BYTES) {
      throw coded('DRAFT_CHUNK_REQUIRED', 'Inline draft exceeds 192 KiB and must be transferred in chunks');
    }
    if (raw.sha256 !== undefined && (typeof raw.sha256 !== 'string' || !SHA256_PATTERN.test(raw.sha256))) {
      throw coded(code, 'Draft sha256 must be a sha256 hex digest');
    }
  }
  if (hasChunked) {
    if (typeof raw.draft_id !== 'string' || !SAFE_ID_PATTERN.test(raw.draft_id)
        || !Number.isSafeInteger(raw.total_bytes) || raw.total_bytes < 1 || raw.total_bytes > MAX_HOST_DRAFT_BYTES
        || !Number.isSafeInteger(raw.chunk_count) || raw.chunk_count < 1 || raw.chunk_count > MAX_DRAFT_CHUNKS
        || typeof raw.sha256 !== 'string' || !SHA256_PATTERN.test(raw.sha256)) {
      throw coded(code, 'Chunked draft metadata is invalid');
    }
  }
  if (hasRef && readDraftRef(raw.draft_ref ?? raw.draftRef) === undefined) {
    throw coded(code, 'Draft reference is invalid');
  }
}

const DICTATION_ACTIONS = new Set(['toggle', 'stop', 'cancel']);
const DICTATION_PHASES = new Set(['idle', 'listening', 'transcribing']);

/** `pickAgent()` asks for the list; `pickAgent({ id, machineId? })` asks about one agent the App knows. */
function parsePickAgentInput(input) {
  if (input === undefined || input === null) return {};
  const known = value => typeof value === 'string' && value.length > 0 && value.length <= 200;
  if (!plain(input)) throw coded('INVALID_AGENT_PICK', 'pickAgent takes nothing or the agent to ask about');
  if (input.includeWorkflows !== undefined && typeof input.includeWorkflows !== 'boolean') {
    throw coded('INVALID_AGENT_PICK', 'includeWorkflows must be a boolean');
  }
  const options = input.includeWorkflows ? { includeWorkflows: true } : {};
  if (input.includeWorkflows && input.anchor !== undefined) {
    const { left, right, top, bottom } = plain(input.anchor) ? input.anchor : {};
    if (![left, right, top, bottom].every(n => Number.isFinite(n) && n >= 0 && n <= 1) || left >= right || top >= bottom) {
      throw coded('INVALID_AGENT_PICK', 'Choose a field inside the App window');
    }
    options.anchor = { left, right, top, bottom };
  }
  if (input.id === undefined && input.machineId === undefined) return options;
  if (!known(input.id) || (input.machineId !== undefined && !known(input.machineId))) {
    throw coded('INVALID_AGENT_PICK', 'pickAgent needs the id of the agent, and machineId when it is on another machine');
  }
  return { ...options, id: input.id, ...(input.machineId === undefined ? {} : { machineId: input.machineId }) };
}

export function parseDictationInput(input) {
  const action = typeof input === 'string' ? input : (plain(input) ? input.action : null);
  if (typeof action !== 'string' || !DICTATION_ACTIONS.has(action)) {
    throw coded('INVALID_DICTATION', 'dictation action must be toggle, stop, or cancel');
  }
  return { action };
}

export function validateReservedCall(method, input) {
  if (method === 'chariox.ui.setFooter') {
    return { method: 'chariox.ui.setFooter', input: parseFooterInput(input) };
  }
  if (method === 'chariox.ui.setAgentPane' || method === 'chariox.ui.setAgentPanel') {
    return { method: 'chariox.ui.setAgentPane', input: parseAgentPaneInput(input) };
  }
  if (method === 'chariox.ui.dictation') {
    return { method: 'chariox.ui.dictation', input: parseDictationInput(input) };
  }
  if (method === 'chariox.ui.pickAgent') return { method, input: parsePickAgentInput(input) };
  if (method === 'chariox.view.prepareReady') {
    if (!plain(input)) throw coded('INVALID_HANDOFF', 'prepareReady requires an object');
    if (input.handoff_id !== undefined && (typeof input.handoff_id !== 'string' || !SAFE_ID_PATTERN.test(input.handoff_id))) {
      throw coded('INVALID_HANDOFF', 'prepareReady handoff_id is invalid');
    }
    if (input.ok !== undefined && typeof input.ok !== 'boolean') {
      throw coded('INVALID_HANDOFF', 'prepareReady ok must be a boolean');
    }
    if (input.draft !== undefined && input.draft !== null) validateDraftPayload(input.draft, 'INVALID_HANDOFF');
    return { method, input };
  }
  if (method === 'chariox.view.handoffApplied') {
    if (!plain(input)) throw coded('INVALID_HANDOFF_ACK', 'handoffApplied requires an object');
    const handoffId = input.handoff_id ?? input.handoffId;
    const draftRestored = input.draft_restored ?? input.draftRestored;
    const appliedThroughSeq = input.applied_through_seq ?? input.appliedThroughSeq ?? -1;
    if (typeof handoffId !== 'string' || !SAFE_ID_PATTERN.test(handoffId)) {
      throw coded('INVALID_HANDOFF_ACK', 'handoffApplied requires a valid handoff_id');
    }
    if (typeof draftRestored !== 'boolean') {
      throw coded('INVALID_HANDOFF_ACK', 'handoffApplied requires boolean draft_restored');
    }
    if (!Number.isSafeInteger(appliedThroughSeq) || appliedThroughSeq < -1) {
      throw coded('INVALID_HANDOFF_ACK', 'handoffApplied applied_through_seq must be an integer >= -1');
    }
    const snapshot = input.draft_snapshot ?? input.draftSnapshot;
    if (snapshot !== undefined && snapshot !== null) validateDraftPayload(snapshot, 'INVALID_HANDOFF_ACK');
    const ref = input.draft_ref ?? input.draftRef;
    if (ref !== undefined && ref !== null && readDraftRef(ref) === undefined) {
      throw coded('INVALID_HANDOFF_ACK', 'handoffApplied draft_ref is invalid');
    }
    return { method, input };
  }
  if (method === 'chariox.view.draftConflict') {
    if (!plain(input)) throw coded('INVALID_HANDOFF', 'draftConflict requires an object');
  }
  return { method, input };
}

export function readDraftChunk(data) {
  if (!plain(data) || !sameKeys(data, 'chunk_count,data,draft_id,handoff_id,index,sha256,total_bytes,type')
      || data.type !== HANDOFF_DRAFT_CHUNK) return null;
  if (typeof data.handoff_id !== 'string' || !SAFE_ID_PATTERN.test(data.handoff_id)
      || typeof data.draft_id !== 'string' || !SAFE_ID_PATTERN.test(data.draft_id)) return null;
  if (!Number.isSafeInteger(data.chunk_count) || data.chunk_count < 1 || data.chunk_count > MAX_DRAFT_CHUNKS
      || !Number.isSafeInteger(data.index) || data.index < 0 || data.index >= data.chunk_count) return null;
  if (!Number.isSafeInteger(data.total_bytes) || data.total_bytes < 1 || data.total_bytes > MAX_HOST_DRAFT_BYTES) return null;
  if (typeof data.sha256 !== 'string' || !SHA256_PATTERN.test(data.sha256)) return null;
  if (typeof data.data !== 'string' || !data.data || data.data.length > MAX_DRAFT_CHUNK_BYTES || data.data.length % 4 !== 0
      || !/^[A-Za-z0-9+/]*={0,2}$/.test(data.data)) return null;
  return {
    type: HANDOFF_DRAFT_CHUNK,
    handoff_id: data.handoff_id,
    draft_id: data.draft_id,
    index: data.index,
    chunk_count: data.chunk_count,
    total_bytes: data.total_bytes,
    sha256: data.sha256,
    data: data.data,
  };
}

export async function encodeDraftChunks({ handoffId, draftId, text, sha256 }) {
  if (typeof handoffId !== 'string' || !SAFE_ID_PATTERN.test(handoffId)) throw coded('INVALID_HANDOFF', 'Invalid handoff_id');
  if (typeof draftId !== 'string' || !SAFE_ID_PATTERN.test(draftId)) throw coded('INVALID_HANDOFF', 'Invalid draft_id');
  if (typeof text !== 'string') throw coded('INVALID_HANDOFF', 'Draft text must be a string');
  const bytes = encoder.encode(text);
  if (bytes.length < 1 || bytes.length > MAX_HOST_DRAFT_BYTES) {
    throw coded('DRAFT_TOO_LARGE', `Draft exceeds ${MAX_HOST_DRAFT_BYTES} byte host limit`);
  }
  const computed = await sha256Digest(bytes);
  if (sha256 !== undefined && sha256 !== '' && sha256 !== computed) {
    throw coded('DRAFT_INTEGRITY_ERROR', 'Draft sha256 does not match payload bytes');
  }
  const chunkCount = Math.ceil(bytes.length / MAX_DRAFT_CHUNK_RAW_BYTES);
  if (chunkCount > MAX_DRAFT_CHUNKS) throw coded('DRAFT_TOO_LARGE', 'Draft exceeds maximum chunk count');
  const chunks = [];
  for (let index = 0; index < chunkCount; index++) {
    const start = index * MAX_DRAFT_CHUNK_RAW_BYTES;
    const slice = bytes.subarray(start, Math.min(bytes.length, start + MAX_DRAFT_CHUNK_RAW_BYTES));
    chunks.push({
      type: HANDOFF_DRAFT_CHUNK,
      handoff_id: handoffId,
      draft_id: draftId,
      index,
      chunk_count: chunkCount,
      total_bytes: bytes.length,
      sha256: computed,
      data: encodeBase64(slice),
    });
  }
  return { draftId, totalBytes: bytes.length, sha256: computed, chunkCount, chunks };
}

export function createDraftAssembler(maxBufferedBytes = MAX_HOST_DRAFT_BYTES * 2, maxDrafts = 4) {
  const entries = new Map();
  let bufferedBytes = 0;
  const dropKey = key => {
    const entry = entries.get(key);
    if (!entry) return;
    bufferedBytes -= entry.receivedBytes;
    entries.delete(key);
  };
  return {
    push(rawChunk) {
      const chunk = readDraftChunk(rawChunk);
      if (!chunk) return false;
      const bytes = decodeBase64(chunk.data, MAX_DRAFT_CHUNK_RAW_BYTES);
      if (!bytes) return false;
      const key = `${chunk.handoff_id}\0${chunk.draft_id}`;
      let entry = entries.get(key);
      if (!entry) {
        if (entries.size >= maxDrafts || bufferedBytes + bytes.length > maxBufferedBytes) return false;
        entry = {
          handoffId: chunk.handoff_id,
          draftId: chunk.draft_id,
          chunkCount: chunk.chunk_count,
          totalBytes: chunk.total_bytes,
          sha256: chunk.sha256,
          parts: new Array(chunk.chunk_count).fill(null),
          receivedCount: 0,
          receivedBytes: 0,
        };
        entries.set(key, entry);
      } else {
        if (entry.chunkCount !== chunk.chunk_count || entry.totalBytes !== chunk.total_bytes || entry.sha256 !== chunk.sha256) {
          dropKey(key);
          return false;
        }
        if (entry.parts[chunk.index] !== null || entry.receivedBytes + bytes.length > entry.totalBytes
            || bufferedBytes + bytes.length > maxBufferedBytes) {
          dropKey(key);
          return false;
        }
      }
      entry.parts[chunk.index] = bytes;
      entry.receivedCount++;
      entry.receivedBytes += bytes.length;
      bufferedBytes += bytes.length;
      return true;
    },
    async takeVerified({ handoffId, draftId, totalBytes, sha256, chunkCount }) {
      const key = `${handoffId}\0${draftId}`;
      const entry = entries.get(key);
      dropKey(key);
      if (!entry) throw coded('DRAFT_INTEGRITY_ERROR', 'Missing chunked draft transfer');
      if (entry.chunkCount !== chunkCount || entry.totalBytes !== totalBytes || entry.sha256 !== sha256
          || entry.receivedCount !== chunkCount || entry.receivedBytes !== totalBytes) {
        throw coded('DRAFT_INTEGRITY_ERROR', 'Chunked draft metadata or length mismatch');
      }
      const assembled = new Uint8Array(totalBytes);
      let offset = 0;
      for (let i = 0; i < chunkCount; i++) {
        const part = entry.parts[i];
        if (!part || offset + part.length > totalBytes) throw coded('DRAFT_INTEGRITY_ERROR', 'Incomplete chunked draft');
        assembled.set(part, offset);
        offset += part.length;
      }
      if (offset !== totalBytes) throw coded('DRAFT_INTEGRITY_ERROR', 'Chunked draft truncated');
      const actualSha = await sha256Digest(assembled);
      if (actualSha !== sha256) throw coded('DRAFT_INTEGRITY_ERROR', 'Chunked draft failed SHA-256 verification');
      let text;
      try { text = decoder.decode(assembled); } catch { throw coded('DRAFT_INTEGRITY_ERROR', 'Chunked draft is not valid UTF-8'); }
      return { text, totalBytes, sha256: actualSha };
    },
    abortHandoff(handoffId) {
      for (const [key, entry] of entries) {
        if (entry.handoffId === handoffId) dropKey(key);
      }
    },
    clear() {
      entries.clear();
      bufferedBytes = 0;
    },
    get size() { return entries.size; },
    get bufferedBytes() { return bufferedBytes; },
  };
}

function readNavigateParams(raw) {
  if (raw === undefined) return {};
  if (!plain(raw)) return null;
  const keys = Object.keys(raw);
  if (keys.length > MAX_NAVIGATE_PARAMS) return null;
  const clean = {};
  for (const key of keys) {
    if (!key || key.length > 64 || key === '__proto__' || key === 'constructor' || key === 'prototype') return null;
    const value = raw[key];
    if (typeof value !== 'string' || value.length > MAX_NAVIGATE_PARAM_CHARS || hasAsciiControlChar(value)) return null;
    clean[key] = value;
  }
  return clean;
}

function isSafeExternalFileName(name) {
  return typeof name === 'string' && name.trim().length > 0 && name.length <= MAX_EXTERNAL_FILE_NAME_CHARS
      && !hasAsciiControlChar(name) && name !== '.' && name !== '..'
      && !name.includes('/') && !name.includes('\\');
}

function readExternalFilesEvent(data) {
  if (!sameKeys(data, 'files,grant_ids,type')) return null;
  if (!Array.isArray(data.grant_ids) || data.grant_ids.length < 1 || data.grant_ids.length > MAX_EXTERNAL_FILES) return null;
  const grantIds = [];
  for (const id of data.grant_ids) {
    if (typeof id !== 'string' || !id.trim() || id.length > MAX_CALL_OPERATION_ID_CHARS || hasAsciiControlChar(id)) return null;
    grantIds.push(id);
  }
  if (!Array.isArray(data.files) || data.files.length > MAX_EXTERNAL_FILES) return null;
  const files = [];
  for (const file of data.files) {
    if (!plain(file) || !sameKeys(file, 'bytes,name')) return null;
    if (!isSafeExternalFileName(file.name) || !Number.isSafeInteger(file.bytes) || file.bytes < 0) return null;
    files.push({ name: file.name, bytes: file.bytes });
  }
  return { type: EXTERNAL_FILES, grant_ids: grantIds, files };
}

export function normalizeExternalFilesPayload(input) {
  if (!plain(input)) throw coded('INVALID_HOST_EVENT', 'External files payload must be an object');
  for (const key of Object.keys(input)) {
    if (key !== 'grantIds' && key !== 'grant_ids' && key !== 'files') {
      throw coded('INVALID_HOST_EVENT', `Unknown external-files field: ${key}`);
    }
  }
  const hasCamel = Object.prototype.hasOwnProperty.call(input, 'grantIds');
  const hasSnake = Object.prototype.hasOwnProperty.call(input, 'grant_ids');
  if (hasCamel && hasSnake) throw coded('INVALID_HOST_EVENT', 'Duplicate grant_ids field in external-files payload');
  const envelope = readHostEvent({
    type: EXTERNAL_FILES,
    grant_ids: hasSnake ? input.grant_ids : input.grantIds,
    files: input.files,
  });
  if (!envelope) throw coded('INVALID_HOST_EVENT', 'Invalid external-files event');
  return envelope;
}

export function readHostEvent(data) {
  if (!plain(data) || typeof data.type !== 'string') return null;
  if (data.type === FOOTER_ACTION) {
    const keys = Object.keys(data).sort().join();
    if (keys !== 'id,type' && keys !== 'id,pressed,type') return null;
    if (typeof data.id !== 'string' || !FOOTER_ID_PATTERN.test(data.id)) return null;
    if (data.pressed !== undefined && typeof data.pressed !== 'boolean') return null;
    return data.pressed !== undefined ? { type: FOOTER_ACTION, id: data.id, pressed: data.pressed } : { type: FOOTER_ACTION, id: data.id };
  }
  if (data.type === DICTATION) {
    const allowed = new Set(['type', 'phase', 'partialText', 'words', 'error']);
    for (const k of Object.keys(data)) if (!allowed.has(k)) return null;
    if (typeof data.phase !== 'string' || !DICTATION_PHASES.has(data.phase)) return null;
    if (data.partialText !== undefined && (typeof data.partialText !== 'string' || data.partialText.length > 16384)) return null;
    if (data.words !== undefined && (typeof data.words !== 'string' || data.words.length > 65536)) return null;
    if (data.error !== undefined && data.error !== null && (typeof data.error !== 'string' || data.error.length > 1024)) return null;
    return {
      type: DICTATION,
      phase: data.phase,
      ...(data.partialText !== undefined ? { partialText: data.partialText } : {}),
      ...(data.words !== undefined ? { words: data.words } : {}),
      ...(data.error !== undefined ? { error: data.error } : {}),
    };
  }
  if (data.type === NAVIGATE) {
    const keys = Object.keys(data).sort().join();
    if (keys !== 'params,route,type' && keys !== 'route,type') return null;
    if (typeof data.route !== 'string' || !data.route || data.route.length > MAX_NAVIGATE_ROUTE_CHARS
        || hasAsciiControlChar(data.route)) return null;
    const params = readNavigateParams(data.params);
    if (!params) return null;
    return { type: NAVIGATE, route: data.route, params };
  }
  if (data.type === EXTERNAL_FILES) {
    return readExternalFilesEvent(data);
  }
  if (data.type === BEFORE_CLOSE) {
    if (sameKeys(data, 'id,type') && callNumber(data.id)) return { type: BEFORE_CLOSE, id: data.id };
    return null;
  }
  if (data.type === BEFORE_CLOSE_CANCEL) {
    if (sameKeys(data, 'id,type') && callNumber(data.id)) return { type: BEFORE_CLOSE_CANCEL, id: data.id };
    return null;
  }
  if (data.type === BEFORE_CLOSE_RESUME) {
    if (sameKeys(data, 'id,type') && callNumber(data.id)) return { type: BEFORE_CLOSE_RESUME, id: data.id };
    return null;
  }
  if (data.type === VISIBILITY) {
    const keys = Object.keys(data).sort().join();
    if (keys !== 'type,visible' || typeof data.visible !== 'boolean') return null;
    return { type: VISIBILITY, visible: data.visible };
  }
  if (data.type === BEFORE_UPDATE) {
    if (!sameKeys(data, 'deadline_ms,generation,handoff_id,next_generation,type')) return null;
    if (typeof data.handoff_id !== 'string' || !SAFE_ID_PATTERN.test(data.handoff_id)
        || typeof data.generation !== 'string' || !data.generation || data.generation.length > 64) return null;
    if (data.next_generation !== null && (typeof data.next_generation !== 'string' || !data.next_generation || data.next_generation.length > 64)) return null;
    if (typeof data.deadline_ms !== 'number' || !Number.isFinite(data.deadline_ms) || data.deadline_ms < 1 || data.deadline_ms > 30000) return null;
    return {
      type: BEFORE_UPDATE,
      handoff_id: data.handoff_id,
      generation: data.generation,
      next_generation: data.next_generation,
      deadline_ms: Math.floor(data.deadline_ms),
    };
  }
  if (data.type === HANDOFF_RESTORE) {
    const allowedKeys = new Set([
      'type', 'handoff_id', 'entity_id', 'base_revision', 'draft', 'draft_ref',
      'draft_id', 'total_bytes', 'sha256', 'chunk_count', 'draft_local_step', 'settled_steps', 'terminal_outcome',
    ]);
    for (const key of Object.keys(data)) if (!allowedKeys.has(key)) return null;
    if (typeof data.handoff_id !== 'string' || !SAFE_ID_PATTERN.test(data.handoff_id)
        || typeof data.entity_id !== 'string' || !data.entity_id || data.entity_id.length > 256
        || typeof data.base_revision !== 'string' || !data.base_revision || data.base_revision.length > 256) return null;
    if (data.draft !== null && data.draft !== undefined) {
      if (typeof data.draft !== 'string' || encoder.encode(data.draft).length > MAX_INLINE_DRAFT_BYTES) return null;
    }
    const draftRef = data.draft_ref === undefined || data.draft_ref === null ? null : readDraftRef(data.draft_ref);
    if (draftRef === undefined) return null;
    if (data.draft_id !== undefined) {
      if (typeof data.draft_id !== 'string' || !SAFE_ID_PATTERN.test(data.draft_id)
          || !Number.isSafeInteger(data.total_bytes) || data.total_bytes < 1 || data.total_bytes > MAX_HOST_DRAFT_BYTES
          || !Number.isSafeInteger(data.chunk_count) || data.chunk_count < 1 || data.chunk_count > MAX_DRAFT_CHUNKS
          || typeof data.sha256 !== 'string' || !SHA256_PATTERN.test(data.sha256)) return null;
    } else if (data.sha256 !== undefined && (typeof data.sha256 !== 'string' || !SHA256_PATTERN.test(data.sha256))) {
      return null;
    }
    if (data.draft_local_step !== undefined && (!Number.isSafeInteger(data.draft_local_step) || data.draft_local_step < 0)) return null;
    if (data.settled_steps !== undefined && !Array.isArray(data.settled_steps)) return null;
    return {
      type: HANDOFF_RESTORE,
      handoff_id: data.handoff_id,
      entity_id: data.entity_id,
      base_revision: data.base_revision,
      draft: data.draft ?? null,
      draft_ref: draftRef,
      ...(data.draft_id !== undefined ? { draft_id: data.draft_id, total_bytes: data.total_bytes, sha256: data.sha256, chunk_count: data.chunk_count } : {}),
      ...(data.draft_id === undefined && data.sha256 !== undefined ? { sha256: data.sha256 } : {}),
      ...(data.draft_id === undefined && data.total_bytes !== undefined && Number.isSafeInteger(data.total_bytes) ? { total_bytes: data.total_bytes } : {}),
      ...(data.draft_local_step !== undefined ? { draft_local_step: data.draft_local_step } : {}),
      ...(data.settled_steps !== undefined ? { settled_steps: data.settled_steps } : {}),
      ...(data.terminal_outcome !== undefined ? { terminal_outcome: data.terminal_outcome } : {}),
    };
  }
  if (data.type === HANDOFF_INPUT) {
    if (!sameKeys(data, 'handoff_id,payload,seq,type')) return null;
    if (typeof data.handoff_id !== 'string' || !SAFE_ID_PATTERN.test(data.handoff_id)
        || !callNumber(data.seq)) return null;
    try {
      const encoded = JSON.stringify(data.payload);
      if (typeof encoded !== 'string' || encoded.length > MAX_INLINE_DRAFT_BYTES) return null;
    } catch { return null; }
    return { type: HANDOFF_INPUT, handoff_id: data.handoff_id, seq: data.seq, payload: data.payload };
  }
  if (data.type === HANDOFF_ABORT) {
    if (!sameKeys(data, 'handoff_id,type')) return null;
    if (typeof data.handoff_id !== 'string' || !SAFE_ID_PATTERN.test(data.handoff_id)) return null;
    return { type: HANDOFF_ABORT, handoff_id: data.handoff_id };
  }
  if (data.type === THEME) {
    const keys = Object.keys(data);
    for (const key of keys) {
      if (key !== 'type' && key !== 'base' && key !== 'look' && key !== 'tokens' && key !== 'fontFaces') return null;
    }
    return readThemePayload(data);
  }
  return null;
}

function isSafeThemeValue(value) {
  if (typeof value !== 'string') return false;
  const trimmed = value.trim();
  if (!SAFE_THEME_VALUE_PATTERN.test(trimmed) || UNSAFE_THEME_KEYWORD_PATTERN.test(trimmed) || trimmed.includes('//')) return false;
  let depth = 0;
  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i];
    if (ch === '(') depth++;
    else if (ch === ')' && --depth < 0) return false;
  }
  return depth === 0;
}

function isSafeFontThemeValue(value) {
  if (typeof value !== 'string') return false;
  const trimmed = value.trim();
  if (!SAFE_THEME_FONT_VALUE_PATTERN.test(trimmed) || UNSAFE_THEME_KEYWORD_PATTERN.test(trimmed)) return false;
  let inDouble = false;
  let inSingle = false;
  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i];
    if (ch === '"' && !inSingle) inDouble = !inDouble;
    else if (ch === "'" && !inDouble) inSingle = !inSingle;
  }
  return !inDouble && !inSingle;
}

function readThemeFontFace(raw) {
  if (!plain(raw)) return null;
  for (const key of Object.keys(raw)) {
    if (!THEME_FONT_FACE_KEYS.has(key)) return null;
  }
  if (typeof raw.family !== 'string' || !SAFE_FONT_FAMILY_PATTERN.test(raw.family.trim())) return null;
  if (typeof raw.dataUrl !== 'string' || raw.dataUrl.length > MAX_THEME_FONT_DATA_URL_CHARS || !SAFE_FONT_DATA_URL_PATTERN.test(raw.dataUrl)) return null;
  if (typeof raw.format !== 'string' || !SAFE_FONT_FORMATS.has(raw.format)) return null;
  if (!Number.isInteger(raw.weight) || raw.weight < 100 || raw.weight > 900) return null;
  let unicodeRange;
  if (raw.unicodeRange !== undefined) {
    if (typeof raw.unicodeRange !== 'string' || !SAFE_FONT_UNICODE_RANGE_PATTERN.test(raw.unicodeRange.trim())) return null;
    unicodeRange = raw.unicodeRange.trim();
  }
  return unicodeRange !== undefined
    ? { family: raw.family.trim(), dataUrl: raw.dataUrl, format: raw.format, weight: raw.weight, unicodeRange }
    : { family: raw.family.trim(), dataUrl: raw.dataUrl, format: raw.format, weight: raw.weight };
}

export function readThemePayload(raw) {
  if (!plain(raw)) return null;
  if (raw.base !== 'light' && raw.base !== 'dark') return null;
  let look;
  if (raw.look !== undefined) {
    if (typeof raw.look !== 'string' || !SAFE_THEME_LOOK_PATTERN.test(raw.look)) return null;
    look = raw.look;
  }
  const tokens = {};
  if (raw.tokens !== undefined) {
    if (!plain(raw.tokens)) return null;
    for (const [name, value] of Object.entries(raw.tokens)) {
      if (!allowedThemeTokens.has(name)) return null;
      const safe = APP_FONT_THEME_TOKENS.has(name) ? isSafeFontThemeValue(value) : isSafeThemeValue(value);
      if (!safe) return null;
      tokens[name] = value.trim();
    }
  }
  let fontFaces;
  if (raw.fontFaces !== undefined) {
    if (!Array.isArray(raw.fontFaces) || raw.fontFaces.length > MAX_THEME_FONT_FACES) return null;
    fontFaces = [];
    for (const item of raw.fontFaces) {
      const cleanFace = readThemeFontFace(item);
      if (!cleanFace) return null;
      fontFaces.push(cleanFace);
    }
  }
  const out = { type: THEME, base: raw.base, tokens };
  if (look !== undefined) out.look = look;
  if (fontFaces !== undefined) out.fontFaces = fontFaces;
  return out;
}

export function normalizeThemePayload(raw) {
  const clean = readThemePayload(raw);
  if (!clean) throw coded('INVALID_THEME', 'Theme must specify base ("light" or "dark") and safe Chariox theme tokens');
  return clean;
}

/**
 * Scopes a validated theme payload to either the full built-in contract (including look ID,
 * glass washes, blur, rims, radii, typography, and bundled shell font faces) or the public
 * third-party contract (light/dark + palette colours only).
 */
export function filterThemePayload(raw, { builtIn = false } = {}) {
  const clean = readThemePayload(raw);
  if (!clean) return null;
  if (builtIn) return clean;
  const publicTokens = {};
  for (const name of APP_PUBLIC_THEME_TOKENS) {
    if (Object.prototype.hasOwnProperty.call(clean.tokens, name)) {
      publicTokens[name] = clean.tokens[name];
    }
  }
  return { type: THEME, base: clean.base, tokens: publicTokens };
}

export function fontStylesheetHref(raw) {
  const clean = readThemePayload(raw);
  if (!clean?.fontFaces?.length) return null;
  const rules = clean.fontFaces.map(face =>
    `@font-face{font-family:"${face.family}";src:url("${face.dataUrl}") format("${face.format}");font-style:normal;font-weight:${face.weight};font-display:swap;${face.unicodeRange ? `unicode-range:${face.unicodeRange};` : ''}}`,
  );
  return 'data:text/css;base64,' + encodeBase64(encoder.encode(rules.join('\n')));
}

export function themeStylesheetHref(raw) {
  const clean = readThemePayload(raw);
  if (!clean) return null;
  // Expose presentation tokens only: do not force color-scheme or body colours so
  // third-party Apps that do not opt in keep their own default styling unchanged.
  const declarations = [`--chariox-theme:${clean.base}`];
  for (const name of APP_THEME_TOKENS) {
    if (Object.prototype.hasOwnProperty.call(clean.tokens, name)) {
      declarations.push(`--chariox-${name}:${clean.tokens[name]}`);
    }
  }
  const css = `:root{${declarations.join(';')}}`;
  return 'data:text/css;base64,' + encodeBase64(encoder.encode(css));
}

function readCallDraftRef(raw) {
  if (!plain(raw)) return null;
  const keys = Object.keys(raw);
  if (keys.length !== CALL_DRAFT_REF_KEYS.size) return null;
  for (const key of keys) if (!CALL_DRAFT_REF_KEYS.has(key)) return null;
  const { ref_id, total_bytes, sha256, entity_id, base_revision } = raw;
  if (typeof ref_id !== 'string' || !SAFE_ID_PATTERN.test(ref_id)) return null;
  if (!Number.isSafeInteger(total_bytes) || total_bytes < 0 || total_bytes > MAX_HOST_DRAFT_BYTES) return null;
  if (typeof sha256 !== 'string' || !HEX_SHA256_PATTERN.test(sha256)) return null;
  if (typeof entity_id !== 'string' || !entity_id.trim() || entity_id.length > MAX_CALL_ENTITY_ID_CHARS || hasAsciiControlChar(entity_id)) return null;
  if (typeof base_revision !== 'string' || base_revision.length > MAX_CALL_REVISION_CHARS || hasAsciiControlChar(base_revision)) return null;
  return { ref_id, total_bytes, sha256, entity_id, base_revision };
}

export function readCallOptions(raw) {
  if (!plain(raw)) return null;
  const keys = Object.keys(raw);
  for (const key of keys) if (!CALL_OPTION_KEYS.has(key)) return null;
  const has = key => Object.prototype.hasOwnProperty.call(raw, key);
  const clean = {};
  if (has('handoff_replay')) {
    if (typeof raw.handoff_replay !== 'boolean') return null;
    clean.handoff_replay = raw.handoff_replay;
  }
  if (has('operation_id')) {
    if (typeof raw.operation_id !== 'string' || !raw.operation_id.trim()
        || raw.operation_id.length > MAX_CALL_OPERATION_ID_CHARS || hasAsciiControlChar(raw.operation_id)) return null;
    clean.operation_id = raw.operation_id;
  }
  if (has('expected_state_revision')) {
    if (typeof raw.expected_state_revision !== 'string' || raw.expected_state_revision.length > MAX_CALL_REVISION_CHARS
        || hasAsciiControlChar(raw.expected_state_revision)) return null;
    clean.expected_state_revision = raw.expected_state_revision;
  }
  if (has('draft_ref')) {
    const draftRef = readCallDraftRef(raw.draft_ref);
    if (!draftRef) return null;
    clean.draft_ref = draftRef;
  }
  return clean;
}

export function readCall(data) {
  if (!plain(data) || data.type !== CALL || !callNumber(data.id)
      || typeof data.method !== 'string' || !data.method || data.method.length > MAX_METHOD_LENGTH) return null;
  const keys = Object.keys(data).sort().join();
  const hasOptions = keys === 'id,input,method,options,type';
  if (!hasOptions && keys !== 'id,input,method,type') return null;
  try {
    const encoded = JSON.stringify(data.input);
    if (typeof encoded !== 'string' || encoded.length > MAX_INPUT_BYTES) return null;
  } catch { return null; }
  if (!hasOptions) return { id: data.id, method: data.method, input: data.input };
  const options = readCallOptions(data.options);
  if (!options) return null;
  return Object.keys(options).length > 0
    ? { id: data.id, method: data.method, input: data.input, options }
    : { id: data.id, method: data.method, input: data.input };
}

export function readBeforeCloseDone(data) {
  if (!plain(data) || data.type !== BEFORE_CLOSE_DONE || typeof data.ok !== 'boolean') return null;
  for (const key of Object.keys(data)) {
    if (key !== 'type' && key !== 'ok' && key !== 'id' && key !== 'reason' && key !== 'dirty' && key !== 'draft') return null;
  }
  if (data.id !== undefined && !callNumber(data.id)) return null;
  if (data.reason !== undefined && (typeof data.reason !== 'string' || data.reason.length > 512)) return null;
  if (data.dirty !== undefined && typeof data.dirty !== 'boolean') return null;
  if (data.draft !== undefined && (typeof data.draft !== 'string' || encoder.encode(data.draft).length > MAX_HOST_DRAFT_BYTES)) return null;
  return {
    type: BEFORE_CLOSE_DONE,
    ok: data.ok,
    ...(data.id !== undefined ? { id: data.id } : {}),
    ...(data.reason !== undefined ? { reason: data.reason } : {}),
    ...(data.dirty !== undefined ? { dirty: data.dirty } : {}),
    ...(data.draft !== undefined ? { draft: data.draft } : {}),
  };
}

export function readBeforeCloseCancelled(data) {
  if (!plain(data) || data.type !== BEFORE_CLOSE_CANCELLED || !sameKeys(data, 'id,type')) return null;
  if (!callNumber(data.id)) return null;
  return { type: BEFORE_CLOSE_CANCELLED, id: data.id };
}

export function readUnsavedState(data) {
  if (!plain(data) || data.type !== UNSAVED_STATE || !sameKeys(data, 'dirty,type')) return null;
  if (typeof data.dirty !== 'boolean') return null;
  return { type: UNSAVED_STATE, dirty: data.dirty };
}

export function readAnswer(data) {
  if (!plain(data) || data.type !== RESULT || !callNumber(data.id) || typeof data.ok !== 'boolean') return null;
  if (data.ok) return sameKeys(data, 'id,ok,result,type') ? { id: data.id, ok: true, result: data.result } : null;
  const { error } = data;
  if (!sameKeys(data, 'error,id,ok,type') || !plain(error) || !sameKeys(error, 'code,message')
      || typeof error.code !== 'string' || typeof error.message !== 'string') return null;
  return { id: data.id, ok: false, error: { code: error.code, message: error.message } };
}

export const answerOk = (id, result) => ({ type: RESULT, id, ok: true, result });
export const answerError = (id, code, message) => ({ type: RESULT, id, ok: false, error: { code, message } });

// A kernel refusal carries a code and a sentence written for the person; anything else is not shown.
function failure(error) {
  const code = typeof error?.code === 'string' && /^[A-Za-z0-9_.-]{1,64}$/.test(error.code) ? error.code : 'CALL_FAILED';
  const message = code !== 'CALL_FAILED' && typeof error?.message === 'string' && error.message ? error.message.slice(0, 512) : 'The call did not complete';
  return { code, message };
}

async function materializeDraftField(rawDraft, handoffId, assembler) {
  if (!plain(rawDraft)) return rawDraft;
  if (typeof rawDraft.draft_id === 'string') {
    const resolved = await assembler.takeVerified({
      handoffId,
      draftId: rawDraft.draft_id,
      totalBytes: rawDraft.total_bytes,
      sha256: rawDraft.sha256,
      chunkCount: rawDraft.chunk_count,
    });
    return {
      entity_id: rawDraft.entity_id ?? rawDraft.entityId,
      base_revision: rawDraft.base_revision ?? rawDraft.baseRevision,
      draft: resolved.text,
      total_bytes: resolved.totalBytes,
      sha256: resolved.sha256,
    };
  }
  if (typeof rawDraft.draft === 'string' && typeof rawDraft.sha256 === 'string') {
    const bytes = encoder.encode(rawDraft.draft);
    const actualSha = await sha256Digest(bytes);
    if (actualSha !== rawDraft.sha256) throw coded('DRAFT_INTEGRITY_ERROR', 'Inline draft failed SHA-256 verification');
  }
  return rawDraft;
}

async function resolveIncomingCallInput(method, input, assembler) {
  if (method === 'chariox.view.prepareReady' && plain(input) && plain(input.draft)) {
    const handoffId = input.handoff_id ?? input.handoffId ?? '';
    const draft = await materializeDraftField(input.draft, handoffId, assembler);
    return { ...input, draft };
  }
  if (method === 'chariox.view.handoffApplied' && plain(input)) {
    const handoffId = input.handoff_id ?? input.handoffId ?? '';
    if (plain(input.draft_snapshot)) {
      const draft_snapshot = await materializeDraftField(input.draft_snapshot, handoffId, assembler);
      return { ...input, draft_snapshot };
    }
    if (plain(input.draftSnapshot)) {
      const draftSnapshot = await materializeDraftField(input.draftSnapshot, handoffId, assembler);
      return { ...input, draftSnapshot };
    }
  }
  return input;
}

let hostDraftCounter = 0;

/** Client side: validate and push a trusted-chrome or handoff event to the page over `port`, chunking >192 KiB drafts with SHA-256. */
export async function sendHostEvent(port, event) {
  if (!plain(event) || typeof event.type !== 'string') throw coded('INVALID_HOST_EVENT', 'Host event must be an object with a type');
  if (event.type === HANDOFF_RESTORE && typeof event.draft === 'string') {
    const bytes = encoder.encode(event.draft);
    if (bytes.length > MAX_HOST_DRAFT_BYTES) throw coded('DRAFT_TOO_LARGE', `Draft exceeds ${MAX_HOST_DRAFT_BYTES} byte host limit`);
    const computedSha = await sha256Digest(bytes);
    if (event.sha256 && event.sha256 !== computedSha) {
      throw coded('DRAFT_INTEGRITY_ERROR', 'Handoff restore draft sha256 mismatch');
    }
    if (bytes.length > MAX_INLINE_DRAFT_BYTES) {
      const draftId = `host-draft-${++hostDraftCounter}`;
      const encoded = await encodeDraftChunks({
        handoffId: event.handoff_id,
        draftId,
        text: event.draft,
        sha256: computedSha,
      });
      const envelope = readHostEvent({
        ...event,
        draft: null,
        draft_id: encoded.draftId,
        total_bytes: encoded.totalBytes,
        sha256: encoded.sha256,
        chunk_count: encoded.chunkCount,
      });
      if (!envelope) throw coded('INVALID_HOST_EVENT', 'Invalid handoff-restore event');
      for (const chunk of encoded.chunks) port.postMessage(chunk);
      port.postMessage(envelope);
      return;
    }
    const inlineEnvelope = readHostEvent({
      ...event,
      total_bytes: bytes.length,
      sha256: computedSha,
    });
    if (!inlineEnvelope) throw coded('INVALID_HOST_EVENT', 'Invalid handoff-restore event');
    port.postMessage(inlineEnvelope);
    return;
  }
  const validated = readHostEvent(event);
  if (!validated) throw coded('INVALID_HOST_EVENT', `Invalid host event: ${event.type}`);
  port.postMessage(validated);
}

/** Client side: validate and push an external-files grant event to the page over `port`. */
export async function sendExternalFiles(port, payload) {
  const envelope = normalizeExternalFilesPayload(payload);
  return sendHostEvent(port, envelope);
}

/** Client side: answer each call on `port` with `call(method, input, options?)` and reassemble/verify chunked drafts. Returns a function that stops serving. */
export function serveCalls(port, call) {
  let pending = 0;
  const assembler = createDraftAssembler();
  port.onmessage = async event => {
    if (plain(event.data) && event.data.type === HANDOFF_DRAFT_CHUNK) {
      assembler.push(event.data);
      return;
    }
    const request = readCall(event.data);
    if (!request) return;
    if (pending >= MAX_PENDING_CALLS) { port.postMessage(answerError(request.id, 'TOO_MANY_CALLS', 'The App has too many calls in flight')); return; }
    pending++;
    let answer;
    try {
      const normalized = validateReservedCall(request.method, request.input);
      const resolvedInput = await resolveIncomingCallInput(normalized.method, normalized.input, assembler);
      const result = request.options !== undefined
        ? await call(normalized.method, resolvedInput, request.options)
        : await call(normalized.method, resolvedInput);
      answer = answerOk(request.id, result);
    } catch (error) {
      const { code, message } = failure(error);
      answer = answerError(request.id, code, message);
    } finally {
      pending--;
    }
    try { port.postMessage(answer); } catch { port.postMessage(answerError(request.id, 'CALL_FAILED', 'The call did not complete')); }
  };
  const stop = () => {
    port.onmessage = null;
    assembler.clear();
  };
  stop.abortHandoff = handoffId => assembler.abortHandoff(handoffId);
  return stop;
}

/** Host side: forward the page's calls & verified chunks to the client, and forward validated client answers & push events to the page. */
export function relayCalls(app, client, options = {}) {
  const includeBuiltinTheme = options?.includeBuiltinTheme !== false;
  const waiting = new Map();
  let next = 0, stopped = false;
  app.onmessage = event => {
    if (plain(event.data) && event.data.type === HANDOFF_DRAFT_CHUNK) {
      const chunk = readDraftChunk(event.data);
      if (chunk) client.postMessage(chunk);
      return;
    }
    if (plain(event.data) && event.data.type === BEFORE_CLOSE_DONE) {
      const done = readBeforeCloseDone(event.data);
      if (done) client.postMessage(done);
      return;
    }
    if (plain(event.data) && event.data.type === BEFORE_CLOSE_CANCELLED) {
      const cancelled = readBeforeCloseCancelled(event.data);
      if (cancelled) client.postMessage(cancelled);
      return;
    }
    if (plain(event.data) && event.data.type === UNSAVED_STATE) {
      const state = readUnsavedState(event.data);
      if (state) client.postMessage(state);
      return;
    }
    const request = readCall(event.data);
    if (!request) {
      const id = event.data?.id;
      if (plain(event.data) && event.data.type === CALL && callNumber(id)) app.postMessage(answerError(id, 'INVALID_CALL', 'The call is not a method name and a JSON input'));
      return;
    }
    let normalized;
    try {
      normalized = validateReservedCall(request.method, request.input);
    } catch (error) {
      const { code, message } = failure(error);
      app.postMessage(answerError(request.id, code, message));
      return;
    }
    if (waiting.size >= MAX_PENDING_CALLS) { app.postMessage(answerError(request.id, 'TOO_MANY_CALLS', 'The App has too many calls in flight')); return; }
    const hostId = next++;
    waiting.set(hostId, request.id);
    client.postMessage(
      request.options !== undefined
        ? { type: CALL, id: hostId, method: normalized.method, input: normalized.input, options: request.options }
        : { type: CALL, id: hostId, method: normalized.method, input: normalized.input },
    );
  };
  client.onmessage = event => {
    if (plain(event.data) && event.data.type === HANDOFF_DRAFT_CHUNK) {
      const chunk = readDraftChunk(event.data);
      if (chunk) app.postMessage(chunk);
      return;
    }
    const answer = readAnswer(event.data);
    if (answer) {
      const pageId = waiting.get(answer.id);
      if (pageId === undefined) return;
      waiting.delete(answer.id);
      app.postMessage(answer.ok ? answerOk(pageId, answer.result) : answerError(pageId, answer.error.code, answer.error.message));
      return;
    }
    const pushEvent = readHostEvent(event.data);
    if (pushEvent) {
      app.postMessage(
        pushEvent.type === THEME && !includeBuiltinTheme
          ? filterThemePayload(pushEvent, { builtIn: false })
          : pushEvent,
      );
    }
  };
  return () => {
    if (stopped) return;
    stopped = true;
    app.onmessage = null; client.onmessage = null;
    for (const pageId of waiting.values()) app.postMessage(answerError(pageId, 'VIEW_CLOSED', 'The App view closed'));
    waiting.clear();
  };
}
