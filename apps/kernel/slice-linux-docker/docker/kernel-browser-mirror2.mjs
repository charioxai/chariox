// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: DOM mirror v2 service (local protocol 489). One snapshot
// per document, then pushed deltas: each `mirror_next` credit with `wait_ms`
// is answered when the page changes (credit-gated long poll, at most a few in
// flight per viewer). Resources are hash-addressed and follow the packet.
import { createHash, randomUUID } from 'node:crypto';
import { createDeflateRaw, constants as zlib } from 'node:zlib';
import { mirrorExceptionReason } from './kernel-browser-error-label.mjs';
import { timestamp } from './kernel-browser-timing.mjs';
import { shortenChildList } from './kernel-browser-mirror2-child-lists.mjs';
import { mirror2ObserverExpression, sanitizeMirrorCss, densityMediaCss, imageSetSpans } from './kernel-browser-mirror2-observer.mjs';
import {captureDocumentOwner} from './browser-controller-frames.mjs';
import { assertCurrentDocument, assertNotCancelled, BrowserActionError } from './browser-controller-actions.mjs';
import { captureRegionMasks } from './kernel-browser-region-protection.mjs';
import { FOCUS_WORLD, worldContext } from './browser-focus-world.mjs';
import { scriptFontsLossySlot } from './browser-page-fonts.mjs';
const MIRROR_PUSH_BINDING = '__charioxMirror2Push';
// VAUDIT S3 / AU-03: the owner's own view shows Vault fills and captures as the page does. Only the
// mask inputs change; staleness still follows the live protection policy's identity.
const OWNER_VIEW = Object.freeze({ unknown: false, values: Object.freeze([]), targets: Object.freeze([]) });
export const maskPolicy = (stream, policy) => stream.audience === 'owner' ? OWNER_VIEW : policy;
import { decodePng, encodePng, halvePixels, maskPixels, regionPixels, withoutLayers } from './kernel-browser-pixels.mjs';
// YM-C1: one transparent pixel, stretched over a canvas whose own pixels read clear.
const CLEAR_STILL = encodePng(1, 1, Buffer.alloc(4));
// Row 2564: wait for scrolling to settle before nudging the stationary kernel pointer once.
const POST_SCROLL_REHOVER_MS = 80;
import { MirrorFrames, slotOf, localId, rebaseId } from './kernel-browser-mirror2-frames.mjs';
import { MirrorCssEvents } from './kernel-browser-mirror2-css.mjs';
import { askClosedCandidates, discoverClosedHosts, releaseClosedCandidates } from './kernel-browser-mirror2-closed.mjs';
// Protocol 530: mirrored undo/redo as named mirror keys (the renderer never sends raw modifiers here).
const LAYOUT_MOVED = /mirror layout changed during observation/;
const MIRROR_CHORDS = new Map([
  // Unshifted Linux Chromium page shortcuts (Control=2).
  ...['B', 'D', 'E', 'I', 'K', 'M', 'S', 'U', 'Z'].map(letter => [`Ctrl+${letter}`, { key: letter.toLowerCase(), modifiers: 2 }]),
  ['Ctrl+Enter', { key: 'Enter', modifiers: 2 }],
  ...['/', '\\', '[', ']', '.', ',', '`', "'", ';'].map(punct => [`Ctrl+${punct}`, { key: punct, modifiers: 2 }]),
  // Shifted Linux Chromium page shortcuts (Control=2 | Shift=8 = 10).
  ...['E', 'K', 'L', 'U', 'X', 'Z'].map(letter => [`Ctrl+Shift+${letter}`, { key: letter.toLowerCase(), modifiers: 10 }]),
  ['Ctrl+Shift+Enter', { key: 'Enter', modifiers: 10 }],
  ...['7', '8', '9', ',', '.'].map(token => [`Ctrl+Shift+${token}`, { key: token, modifiers: 10 }]),
]);
import { Mirror2Regions, packetAffectsRegionLayout } from './kernel-browser-mirror2-regions.mjs';
import { FontSubsets, needsFontGlyphs } from './kernel-browser-font-subset.mjs';

const NON_GLYPH_ATTRS = new Set([
  'aria-valuenow', 'aria-valuetext', 'aria-valuemin', 'aria-valuemax',
  'chariox-density', 'chariox-intrinsic', 'chariox-wheel', 'chariox-password',
]);
const STYLE_GLYPH_PATTERN = /(?:^|[;\s])(?:content\s*:|--)/i;
export function opsMayNeedFontGlyphs(ops) {
  if (!Array.isArray(ops) || !ops.length) return false;
  for (const op of ops) {
    if (!op) continue;
    if (op.op === 'scroll' || op.op === 'size' || op.op === 'gutter' || op.op === 'res' || op.op === 'fonts') continue;
    if (op.op === 'text') {
      if (op.text === undefined || needsFontGlyphs(op.text)) return true;
      continue;
    }
    if (op.op === 'form') {
      if (!op.form || typeof op.form !== 'object') return true;
      if (Object.hasOwn(op.form, 'value') && needsFontGlyphs(op.form.value)) return true;
      continue;
    }
    if (op.op === 'attr') {
      if (NON_GLYPH_ATTRS.has(op.name)) continue;
      if (op.name === 'style') {
        if (typeof op.value === 'string' && STYLE_GLYPH_PATTERN.test(op.value)) return true;
        continue;
      }
      if (op.name === 'placeholder' || op.name === 'value') {
        if (typeof op.value === 'string' && needsFontGlyphs(op.value)) return true;
        continue;
      }
      return true;
    }
    if (op.op === 'children') {
      if (!Array.isArray(op.nodes) || !op.nodes.length) continue;
      for (const node of op.nodes) {
        if (node?.kind === 'text') {
          if (node.text === undefined || needsFontGlyphs(node.text)) return true;
        } else {
          return true;
        }
      }
      continue;
    }
    return true;
  }
  return false;
}

// Row 1870: what a viewer read in each list of a page. A choice travels as a place in its list, so one kept while the page was
// busy must find the same words there.
const noteLists = (lists, packet, sequence) => {
  const add = record => {
    const list = lists.get(record.parent);
    if (record.tag !== 'select' && !list) return;
    lists.set(record.id, { tag: record.tag, text: record.text ?? '', label: record.attrs?.label ?? '', children: [], at: sequence });
    list?.children.push(record.id);
  };
  for (const record of packet.nodes ?? []) add(record);
  for (const op of packet.ops ?? []) {
    if (op.op === 'children') for (const record of op.nodes ?? []) add(record);
    const list = lists.get(op.id);
    if (!list) continue;
    if (op.op === 'children') list.children = op.children;
    else if (op.op === 'text') list.text = op.text;
    else if (op.op === 'attr' && op.name === 'label') list.label = op.value ?? '';
    else continue;
    list.at = sequence;
  }
};
/** The labels of a list, or of one option of it, at `sequence`; null for another control, undefined when it changed since. */
const listLabels = (lists, id, sequence) => {
  if (!lists?.has(id)) return null;
  let changed = false;
  const walk = at => { const entry = lists.get(at); if (!entry || entry.at > sequence) { changed = true; return []; } return [entry, ...entry.children.flatMap(walk)]; };
  const textOf = entry => entry.text + entry.children.map(child => textOf(lists.get(child))).join('');
  const all = walk(id);
  return changed ? undefined : all.filter(entry => entry.tag === 'option').map(entry => (entry.label || textOf(entry)).replace(/\s+/g, ' ').trim());
};
const TARGET_ATTRIBUTES = new Set(['type', 'contenteditable']);
// Hover/tooltip/presentation attributes mutated by page scripts on pointermove/mouseenter
// (e.g. Wikipedia PagePreviews clearing `title`, Radix/MUI toggling `aria-*`/`data-*`/`class`/`style`,
// or Chariox updating `chariox-density`) do not change a click target's semantic action; any layout,
// visibility, or occlusion change they cause is still fenced by live point() + hitCheck().
const POINTER_COSMETIC_ATTR = name =>
  name === 'title' || name === 'class' || name === 'style' || name === 'chariox-density' || name === 'chariox-intrinsic' ||
  (name.startsWith('aria-') && name !== 'aria-label') || name.startsWith('data-');
// MP-08/MP-10: packet age does not establish loss on a shaped link. Only an
// explicit viewer recovery credit resends history, preserving its original bytes.
const HISTORY_BYTES = 8 * 1024 * 1024;
// GATE-bytes: sheets from this size (normalized text) are pruned to their used rules for a first paint.
const FIRST_PAINT_SHEET = 32 * 1024;
// At most one bulk packet (>= 32 KB on the wire: large reset, continuation chunk, or deferred sheets)
// stays unacknowledged ahead of background continuation/sheets so backfill never queues ahead of
// user input echoes or navigations on bandwidth-limited links.
const BULK_PACKET_BYTES = 32 * 1024;
// Resource batches pipeline while unacked bulk bytes stay below 320 KB (at most ~2 full 256 KB
// resource packets in flight, ~580 KB max unacked) so WAN links avoid per-packet RTT dead air
// while viewer memory stays tightly bounded and recent user input falls back to single-bulk pacing.
// On high-RTT / slow links (ack >= 180 ms, e.g. 150 ms / 5 Mbps), halve slice size (128 KB) and
// pipeline threshold (160 KB -> <= ~260 KB max in flight, identical to one 256 KB packet) so
// mid-burst clicks/DOM echoes do not suffer extra serialization delay while the pipe stays full.
const RESOURCE_PIPELINE_BYTES = 320 * 1024;
const SLOW_LINK_ACK_MS = 180;
const SLOW_RESOURCE_PACKET_BYTES = 128 * 1024;
const SLOW_RESOURCE_PIPELINE_BYTES = 160 * 1024;
// The observer's own pattern: selectors on a link's or element's value (sheetCss).
const VALUE_SELECTOR = { href: /\[\s*chariox-href\s*[~|^$*]?=/i, src: /\[\s*chariox-src\s*[~|^$*]?=/i };
// A font sent as a subset is checked against the document's characters at most this often.
const FONT_REFRESH_MS = 1000;
// Y3-C1a: how often, at most, a page whose script changed its DOM is asked again whether it takes the wheel.
const WHEEL_REFRESH_MS = 1000;
// Adding or removing a listener changes no DOM: an unchanged page is asked again this often (also while the viewer waits).
const WHEEL_RECHECK_MS = 2000;
// Row 1106: cap subtree wheel listener targets resolved per document so a pathological page with hundreds of listeners stays bounded.
const MAX_WHEEL_TARGETS = 64;
const isActiveWheelListener = listener => (listener.type === 'wheel' || listener.type === 'mousewheel') && !listener.passive;
const sameIdSet = (a, b) => a.size === b.size && [...a].every(id => b.has(id));
// Y3-C1a + Row 1106: detect non-passive wheel/mousewheel listeners across the main world's global and document tree.
// Listeners on window, document, html or body set `page: true` (full-page smooth-scroll / wheel hijack). Listeners on
// deeper elements (e.g. embedded maps, editors, custom scrollbars) are resolved to observer node ids in `nodes` so the
// viewer forwards wheel only over those subtrees while keeping local 60fps scroll on the rest of the page.
async function pageWheelTargets(world) {
  const send = (method, params) => world.connection.send(method, params, world.sessionId, { timeoutMs: world.patience?.() });
  const objectGroup = `chariox-mirror-wheel:${randomUUID()}`; // a second question may start before the first has its answer
  try {
    // Check globalThis first so pages with window-level wheel listeners (e.g. Lenis/smooth-scroll
    // on dropbox.com) short-circuit before running the expensive depth:-1 full-DOM walk.
    const global = await send('Runtime.evaluate', { expression: 'globalThis', objectGroup, silent: true });
    const globalList = await send('DOMDebugger.getEventListeners', { objectId: global.result.objectId });
    if (globalList.listeners.some(isActiveWheelListener)) return { page: true, nodes: new Set() };
    const doc = await send('Runtime.evaluate', { expression: 'document', objectGroup, silent: true });
    const docList = await send('DOMDebugger.getEventListeners', { objectId: doc.result.objectId, depth: -1 });
    let page = false;
    const backendIds = [];
    const seen = new Set();
    for (const listener of docList.listeners) {
      if (!isActiveWheelListener(listener)) continue;
      if (!Number.isSafeInteger(listener.backendNodeId) || listener.backendNodeId <= 0) { page = true; break; }
      if (seen.has(listener.backendNodeId)) continue;
      seen.add(listener.backendNodeId);
      if (backendIds.length < MAX_WHEEL_TARGETS) backendIds.push(listener.backendNodeId);
    }
    if (page || !backendIds.length) return { page, nodes: new Set() };
    const nodes = new Set();
    const resolveOne = async backendNodeId => {
      const { object } = await send('DOM.resolveNode', { backendNodeId, ...(world.contextId !== undefined ? { executionContextId: world.contextId } : {}), objectGroup });
      if (!object?.objectId) return null;
      const reply = await send('Runtime.callFunctionOn', {
        objectId: object.objectId,
        functionDeclaration: `function(){if(this===document||this===document.documentElement||this===document.body)return "page";const t=this&&this.nodeType===11&&this.host?this.host:this;return ${world.ref}?.idOfNode?.call(t)??null}`,
        returnByValue: true,
      });
      return reply?.exceptionDetails ? null : reply?.result?.value ?? null;
    };
    const resolved = await Promise.all(backendIds.map(id => resolveOne(id).catch(() => null)));
    for (const id of resolved) {
      if (id === 'page') return { page: true, nodes: new Set() };
      if (typeof id === 'string' && id) nodes.add(id);
    }
    return { page: false, nodes };
  } finally { send('Runtime.releaseObjectGroup', { objectGroup }).catch(() => {}); }
}
const MOVED = Symbol('document moved');
// An idle viewer parks one credit this long: the answer to a quiet page is one heartbeat per wait.
const MAX_WAIT_MS = 10_000, RESOURCE_PACKET_BYTES = 256 * 1024, RESOURCE_BYTES = 4 * 1024 * 1024, TILE_REFRESH_MS = 1000, INPUT_TILE_SETTLE_MS = 24;
// Stills (base64 PNG) in one packet; with its resources and body the packet stays under one relay reply (MAX_REPLY_BYTES,
// 1 MiB): a larger reply is refused on every retry and the viewer stays on its old frame (vimeo, browserfidelity r3).
const STILL_PACKET_BYTES = 512 * 1024;
// Mirror2 viewer tile packet bounds (must match packages/ui-shell/src/kernel/browser-mirror2-security.ts).
const MAX_PACKET_TILES = 256, MAX_TILE_BYTES = 8 * 1024 * 1024, VALID_TILE_NODE_ID = /^n[1-9][0-9]{0,15}$/;
// Row 2842: bounded pre-capture for near-viewport ready <video> tiles so scrolling into a video shows its
// first frame immediately without pre-capturing far-off videos or blowing past packet/memory limits.
export const MAX_NEAR_VIDEO_STILLS = 4;
export const NEAR_VIDEO_STILL_BUDGET = 96 * 1024;
// Protocol 489: resource bytes travel in slices (base64 characters, a multiple
// of 4) of at most a packet budget; during recent input keep resource slices under
// BULK_PACKET_BYTES (24 KB) so clicks/keys never queue behind a large image slice.
const INPUT_PACKET_BYTES = 24 * 1024, MIN_SLICE = 16 * 1024, JUMBO_FONT_BASE64 = 2 * RESOURCE_PACKET_BYTES;
// Protocol 489: a body from this size travels deflated in the subscription's
// context (sync flush per packet, a fresh context per reset); smaller ones
// (echoes) stay plain and outside the context.
const DEFLATE_MIN_BYTES = 512;
// MP-10 wheel bytes: element images within one viewport of the view travel;
// while the view moves (and SETTLE_MS after) a large one travels as a preview,
// then its exact bytes.
// MP-08/MP-10 (owner A/B 2026-10-14): like Chrome's paint holding, a new document's
// first snapshot waits for its first contentful paint (bounded), so viewers keep the
// previous page instead of a white, half-parsed one.
const PAINT_HOLD_MS = 2500;
const PREVIEW_PAINT_HOLD_MS = 450;
// A page parsing a huge document answers renderer calls only between its tasks. The first snapshot's calls wait for it
// (the native preview covers the viewer meanwhile) instead of timing out, re-queueing and restarting.
// The kernel gives the controller 20 s per request (kernel_browser_host.rs, queue wait included): a credit that outlasts it
// reaches the viewer as a transport failure, not as a busy page. A busy page's answer stays well inside it.
export const KERNEL_CONTROLLER_DEADLINE_MS = 20_000;
export const BUSY_RENDERER_MS = 14_000;
const CREDIT_PATIENCE_MS = 6_500;
// One credit as a whole ends this long after its long poll and its busy-renderer wait: calls that make their own
// default waits (resource bytes, frames, sheets) cannot stack past the controller's 20 s.
const CREDIT_SLACK_MS = 3_000;
const QUEUED_CREDIT_MS = 250; // a page that answers has ended every queued wait long before
// A hung renderer still ends: the one snapshot in flight is abandoned after this.
const SNAPSHOT_MS = 120_000;
export const paintHoldExpression = ms => `new Promise(done => { const end = Date.now() + ${ms}; let po; const finish = () => { try { po?.disconnect(); } catch {} done(true); }; const ready = () => document.readyState === 'complete' || performance.getEntriesByType('paint').some(entry => entry.name === 'first-contentful-paint') || Date.now() >= end; if (ready()) return finish(); try { po = new PerformanceObserver(list => { if (list.getEntries().some(entry => entry.name === 'first-contentful-paint')) finish(); }); po.observe({ type: 'paint', buffered: true }); } catch {} const check = () => ready() ? finish() : setTimeout(check, 20); setTimeout(check, Math.min(20, Math.max(0, end - Date.now()))); })`;
// A page busy with its own work answers one question per pause: this many sources are asked for at once, not one after another.
const READS_AT_ONCE = 8, MAX_BG_RESOURCE_FETCHES = 8, NEW_IN_VIEW_RESOURCE_WAIT_MS = 100;
const NEAR_PX = 800, SETTLE_MS = 150, QUIET_MS = 1000, MATERIALIZE_TIME_BUDGET_MS = 100, MATERIALIZE_IDLE_BUDGET_MS = 250, MAX_PACKET_RESOURCES = 16, PREVIEW_MIN_BASE64 = 256 * 1024, PREVIEW_TYPES = new Set(['image/png', 'image/jpeg', 'image/webp', 'image/avif']);
// Trusted admission error: never constructed from page/CDP error strings.
const CHILD_WORK_MAX_WAIT_MS = 250;
const NON_VISIBLE_TAGS = new Set(['script', 'style', 'link', 'meta', 'noscript', 'template', 'title', 'base']);
const HIDE_STYLE_RE = /\b(?:display\s*:\s*none|visibility\s*:\s*hidden|opacity\s*:\s*0(?:\.0+)?(?:\s*!important)?(?:\s*;|$))/i;
// Limit (a): removals, hides, restyles, and deferred iframe shells never wait for fonts, images, or child attaches.
export function isRemovalOrRestyleOnly(ops = []) {
  if (!Array.isArray(ops) || !ops.length) return false;
  let hasMainMutation = false;
  for (const op of ops) {
    if (!op) continue;
    if (op.op === 'text') return false;
    if (op.op === 'attr' && op.name === 'chariox-density') continue;
    if (op.op === 'children') {
      hasMainMutation = true;
      for (const node of op.nodes ?? []) {
        if (!node) continue;
        if (node.kind === 'frame') continue;
        if (node.kind === 'element' && NON_VISIBLE_TAGS.has(String(node.tag || '').toLowerCase())) continue;
        return false;
      }
      continue;
    }
    if (op.op !== 'fonts' && op.op !== 'res' && op.op !== 'scroll') hasMainMutation = true;
  }
  return hasMainMutation;
}
function isHideOrRemovalOps(ops = []) {
  for (const op of ops) {
    if (!op) continue;
    if (op.op === 'children' && !(op.nodes?.length > 0)) return true;
    if (op.op === 'attr' && op.name === 'hidden' && op.value !== null) return true;
    if (op.op === 'attr' && op.name === 'style' && typeof op.value === 'string' && HIDE_STYLE_RE.test(op.value)) return true;
  }
  return false;
}
/** Row 1448: false for the packet a quiet page sends about once a second, which carries nothing. */
export const packetChangesPage = packet => Boolean(packet.ops?.length) || Object.keys(packet).some(name => !['wire', 'sequence', 'ops'].includes(name));
export class MirrorInputEpochRefusal extends Error { constructor() { super('MP-11: stale mirror input epoch'); } }

const isAvif = bytes => {
  if (bytes.length < 12 || bytes.toString('ascii', 4, 8) !== 'ftyp') return false;
  const major = bytes.toString('ascii', 8, 12);
  if (major === 'avif' || major === 'avis') return true;
  const boxSize = bytes.readUInt32BE(0);
  const boxEnd = boxSize === 0 ? bytes.length : Math.min(bytes.length, boxSize);
  if (boxEnd < 20) return false;
  for (let offset = 16; offset + 4 <= Math.min(boxEnd, 128); offset += 4) {
    const brand = bytes.toString('ascii', offset, offset + 4);
    if (brand === 'avif' || brand === 'avis') return true;
  }
  return false;
};

const isSvgProlog = bytes => {
  const limit = Math.min(bytes.length, 8192);
  let pos = bytes.length >= 3 && bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf ? 3 : 0;
  while (pos < limit && (bytes[pos] === 0x20 || bytes[pos] === 0x09 || bytes[pos] === 0x0a || bytes[pos] === 0x0d)) pos++;
  if (pos >= limit || bytes[pos] !== 0x3c) return false;
  const text = bytes.subarray(pos, limit).toString('utf8');
  let i = 0, seenDoctype = false;
  const doctypeRe = /<!DOCTYPE\s+svg(?=[\s\[>])/iy;
  while (i < text.length) {
    while (i < text.length && /\s/.test(text[i])) i++;
    if (text.startsWith('<!--', i)) {
      const end = text.indexOf('-->', i + 4);
      if (end < 0) return false;
      i = end + 3;
      continue;
    }
    if (text.startsWith('<?', i)) {
      const end = text.indexOf('?>', i + 2);
      if (end < 0) return false;
      i = end + 2;
      continue;
    }
    doctypeRe.lastIndex = i;
    if (!seenDoctype && doctypeRe.test(text)) {
      seenDoctype = true;
      let j = i + 9, bracket = 0, quote = '';
      while (j < text.length) {
        const c = text[j];
        if (quote) { if (c === quote) quote = ''; j++; continue; }
        if (c === '"' || c === "'") { quote = c; j++; continue; }
        if (bracket > 0 && text.startsWith('<!--', j)) {
          const end = text.indexOf('-->', j + 4);
          if (end < 0) return false;
          j = end + 3;
          continue;
        }
        if (c === '[') bracket++;
        else if (c === ']' && bracket > 0) bracket--;
        else if (c === '>' && bracket === 0) { j++; break; }
        j++;
      }
      if (bracket !== 0 || quote || text[j - 1] !== '>') return false;
      i = j;
      continue;
    }
    break;
  }
  return /^<svg(?=[\s/>])/i.test(text.slice(i, i + 6));
};

// Bounded media type sniffing; decoded size is bounded before any client decoder.
export function mirrorResourceType(bytes, kind) {
  if (kind === 'image') {
    if (bytes.length >= 24 && bytes.subarray(0, 8).equals(Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]))) return 'image/png';
    if (bytes.length >= 10 && ['GIF87a', 'GIF89a'].includes(bytes.toString('ascii', 0, 6))) return 'image/gif';
    if (bytes[0] === 255 && bytes[1] === 216 && bytes[2] === 255) return 'image/jpeg';
    if (bytes.length >= 16 && bytes.toString('ascii', 0, 4) === 'RIFF' && bytes.toString('ascii', 8, 12) === 'WEBP') return 'image/webp';
    if (isAvif(bytes)) return 'image/avif';
    if (isSvgProlog(bytes)) return 'image/svg+xml';
    return null;
  }
  if (bytes.length >= 48 && ['wOF2', 'wOFF'].includes(bytes.toString('ascii', 0, 4))) return bytes.toString('ascii', 0, 4) === 'wOF2' ? 'font/woff2' : 'font/woff';
  if (bytes.length >= 12 && (bytes.readUInt32BE(0) === 0x00010000 || bytes.toString('ascii', 0, 4) === 'true')) return 'font/ttf';
  if (bytes.length >= 12 && bytes.toString('ascii', 0, 4) === 'OTTO') return 'font/otf';
  return null;
}

const JXL_CONTAINER = Buffer.from([0x00, 0x00, 0x00, 0x0c, 0x4a, 0x58, 0x4c, 0x20, 0x0d, 0x0a, 0x87, 0x0a]);
// Formats Chrome 155 accepts (e.g. JPEG XL, ICO, BMP) that are not universal across viewers:
// decoded inside the kernel's isolated world and re-encoded as wire-safe WebP before sniffing.
export function transcodableImageType(bytes) {
  if (bytes.length >= 2 && bytes[0] === 0xff && bytes[1] === 0x0a) return 'image/jxl';
  if (bytes.length >= 12 && bytes.subarray(0, 12).equals(JXL_CONTAINER)) return 'image/jxl';
  if (bytes.length >= 22 && bytes[0] === 0x00 && bytes[1] === 0x00 && bytes[2] === 0x01 && bytes[3] === 0x00 && bytes.readUInt16LE(4) > 0) return 'image/x-icon';
  if (bytes.length >= 26 && bytes[0] === 0x42 && bytes[1] === 0x4d) return 'image/bmp';
  return null;
}

const isCssIdentChar = ch => !!ch && (/[a-zA-Z0-9_-]/.test(ch) || ch.charCodeAt(0) >= 0x80 || ch === '\\');

function replaceTargetPseudo(css, pinned) {
  let out = '', last = 0, i = 0, prevColon = false;
  while (i < css.length) {
    const c = css[i];
    if (c === '/' && css[i + 1] === '*') {
      const end = css.indexOf('*/', i + 2);
      i = end < 0 ? css.length : end + 2;
      prevColon = false;
      continue;
    }
    if (c === '"' || c === "'") {
      i++;
      while (i < css.length) {
        if (css[i] === '\\') { i += 2; continue; }
        if (css[i] === c) { i++; break; }
        i++;
      }
      prevColon = false;
      continue;
    }
    if (c === '\\') { i += 2; prevColon = false; continue; }
    if ((c === 'u' || c === 'U') && !isCssIdentChar(css[i - 1]) && css.slice(i, i + 4).toLowerCase() === 'url(') {
      let j = i + 4;
      while (j < css.length && /\s/.test(css[j])) j++;
      if (css[j] !== '"' && css[j] !== "'") {
        while (j < css.length && css[j] !== ')') {
          if (css[j] === '\\') { j += 2; continue; }
          j++;
        }
        i = j < css.length ? j + 1 : css.length;
        prevColon = false;
        continue;
      }
    }
    if (c === ':' && !prevColon && css.slice(i, i + 7).toLowerCase() === ':target') {
      const next = css[i + 7];
      if (!isCssIdentChar(next) && next !== '(') {
        out += css.slice(last, i) + pinned;
        i += 7;
        last = i;
        prevColon = false;
        continue;
      }
    }
    prevColon = c === ':';
    i++;
  }
  return last ? out + css.slice(last) : css;
}

// W0-T1 (tldraw): an 'SVG stack' shows only the element its URL's fragment names (`svg>[id]{display:none}
// svg>[id]:target{display:inline}`). The viewer gets the bytes as a blob: URL without that fragment, so the resource
// for `stack.svg#name` travels with its `:target` rules pinned to that element. Other SVGs, and fragments a selector
// cannot name plainly, keep their bytes.
export function svgTargetPinned(text, fragment) {
  if (!/^[\w.:-]{1,256}$/.test(fragment) || !/:target/i.test(text)) return text;
  const pinned = `[id="${fragment}"]`;
  return text.replace(/(<style\b[^>]*>)([\s\S]*?)(<\/style>)/gi, (_, open, css, close) => `${open}${replaceTargetPseudo(css, pinned)}${close}`);
}

// Leading @import rules of a sheet's source (only @charset/@layer statements may
// precede them), with their layer/supports/media conditions as wrapping blocks.
// The wrapped text is parsed by the CSSOM again before it is sanitized.
export function cssImports(text) {
  const out = []; let rest = text, layers = '';
  for (let i = 0; i < 64; i++) {
    // Layer statements may only lead (an @import after a later one is ignored); they fix the layer order first.
    const lead = (i ? /^(?:\s+|\/\*[\s\S]*?\*\/)*/ : /^(?:\s+|\/\*[\s\S]*?\*\/|@charset\s*"[^"]*"\s*;|@layer\s+[^;{}]*;)*/i).exec(rest)[0];
    if (!i) layers = lead.replace(/\/\*[\s\S]*?\*\//g, '').match(/@layer\s+[^;{}]*;/gi)?.join('') ?? '';
    rest = rest.slice(lead.length);
    const match = /^@import(?:\s*(?:\/\*[\s\S]*?\*\/\s*)*(?:"([^"]*)"|'([^']*)')|(?:\s+|(?:\/\*[\s\S]*?\*\/\s*)+)url\(\s*(?:"([^"]*)"|'([^']*)'|([^)\s"']*))\s*\))([^;]*);/i.exec(rest);
    if (!match) break;
    rest = rest.slice(match[0].length);
    let condition = match[6].replace(/\/\*[\s\S]*?\*\//g, ' ').trim(), open = '', close = '';
    if (/[{}]/.test(condition)) continue;
    const layer = /^layer(?:\(([^()]*)\)|(?=\s|$))/i.exec(condition);
    if (layer) { open += `@layer ${layer[1]?.trim() ?? ''}{`; close += '}'; condition = condition.slice(layer[0].length).trim(); }
    if (/^supports\(/i.test(condition)) {
      let depth = 0, quote = '', end = -1;
      for (let j = 9; j < condition.length && end < 0; j++) {
        const c = condition[j];
        if (quote) { if (c === '\\') j++; else if (c === quote) quote = ''; }
        else if (c === '"' || c === "'") quote = c;
        else if (c === '(') depth++;
        else if (c === ')') { if (depth) depth--; else end = j; }
      }
      if (end < 0) continue;
      open += `@supports (${condition.slice(9, end)}){`; close += '}'; condition = condition.slice(end + 1).trim();
    }
    if (condition) { open += `@media ${condition}{`; close += '}'; }
    out.push({ url: match[1] ?? match[2] ?? match[3] ?? match[4] ?? match[5], open, close });
  }
  return { layers, imports: out };
}

// A data: URL's body as the browser reads it (Fetch's data: URL processor): the fragment is not part of it, and a `%` not
// followed by two hex digits stays a `%` (angular.dev's mask SVG holds `width='100%'`, which decodeURIComponent refuses).
function dataUrlBytes(url) {
  const match = /^data:([^,#]*?)(;\s*base64\s*)?,([^#]*)/is.exec(url);
  if (!match) return null;
  const bytes = percentDecode(match[3]);
  return match[2] ? Buffer.from(bytes.toString('latin1').replace(/[\t\n\f\r ]/g, ''), 'base64') : bytes;
}
function percentDecode(text) {
  const input = Buffer.from(text, 'utf8'), out = Buffer.alloc(input.length), hex = byte => byte >= 0x30 && byte <= 0x39 || byte >= 0x41 && byte <= 0x46 || byte >= 0x61 && byte <= 0x66;
  let length = 0;
  for (let i = 0; i < input.length; i++) {
    if (input[i] === 0x25 && i + 2 < input.length && hex(input[i + 1]) && hex(input[i + 2])) { out[length++] = parseInt(input.toString('latin1', i + 1, i + 3), 16); i += 2; }
    else out[length++] = input[i];
  }
  return out.subarray(0, length);
}

// Union-free upper bound is enough for the budget: overlap only overstates.
export const regionArea = (boxes, {width,height}) => boxes.reduce((sum, { box, ink }) => { const [x, y, w, h] = ink ?? box; return sum + Math.max(0, Math.min(width, x + w) - Math.max(0, x)) * Math.max(0, Math.min(height, y + h) - Math.max(0, y)); }, 0);
// Opaque regions are stills/region video over the mirrored page; only a viewport they mostly cover is the video's page.
export const regionOverBudget = (boxes, viewport) => regionArea(boxes, viewport) > 0.6 * viewport.width * viewport.height;

// Compact wire records (pre-order): [idDelta, parentBack, tag | kindCode, attrs | 0, extra].
// parentBack 0 = the context parent (null for a snapshot root, the op id for
// children ops); kind codes: 0 text (4th item = text), 1 document, 2 shadow,
// 3 frame, 4 mask, 5 tile. The client decodes and validates independently.
const KIND_CODES = { text: 0, document: 1, shadow: 2, frame: 3, mask: 4, tile: 5 };
export function encodeMirrorRecords(records, contextParent) {
  const index = new Map(), out = []; let previous = 0;
  records.forEach((record, i) => {
    const number = Number(record.id.slice(1));
    const back = index.has(record.parent) ? i - index.get(record.parent) : 0;
    if (!back && record.parent !== contextParent) throw new Error('MP-11: unordered mirror records');
    index.set(record.id, i);
    if (record.kind === 'text') out.push([number - previous, back, 0, record.text]);
    else {
      const { id, parent, kind, tag, attrs, ...extra } = record; void id; void parent;
      if (kind !== 'element' && tag !== undefined) extra.tag = tag;
      const row = [number - previous, back, kind === 'element' ? tag : KIND_CODES[kind]], more = Object.keys(extra).length > 0, named = attrs && Object.keys(attrs).length > 0;
      if (named || more) row.push(named ? attrs : 0);
      if (more) row.push(extra);
      out.push(row);
    }
    previous = number;
  });
  return out;
}

// Row 1449: expand repeated large stylesheet references packed by the observer to stay under the
// private CDP reply limit. V8 stores each expanded slot as a pointer to the same string (zero copy).
export function unpackObserverSheets(payload) {
  if (!payload || typeof payload !== 'object' || !Array.isArray(payload.sheet_table) || !payload.sheet_table.length) return payload;
  const table = payload.sheet_table;
  const resolveIdx = idx => {
    if (!Number.isInteger(idx) || idx < 0 || idx >= table.length || typeof table[idx] !== 'string') throw new Error('MP-11: invalid observer sheet reference');
    return table[idx];
  };
  const unpackRecord = r => {
    if (r.sheet_idx !== undefined) { r.css = resolveIdx(r.sheet_idx); delete r.sheet_idx; }
    if (Array.isArray(r.adopted)) r.adopted = r.adopted.map(item => item && typeof item === 'object' && item.sheet_idx !== undefined ? resolveIdx(item.sheet_idx) : item);
  };
  for (const r of payload.nodes ?? []) unpackRecord(r);
  for (const op of payload.ops ?? []) {
    if (op.op === 'children') for (const r of op.nodes) unpackRecord(r);
    else if (op.op === 'css' && op.sheet_idx !== undefined) { op.css = resolveIdx(op.sheet_idx); delete op.sheet_idx; }
    else if (op.op === 'adopted' && Array.isArray(op.sheets)) op.sheets = op.sheets.map(item => item && typeof item === 'object' && item.sheet_idx !== undefined ? resolveIdx(item.sheet_idx) : item);
  }
  delete payload.sheet_table;
  return payload;
}

// A large stylesheet text travels once per snapshot epoch (pages repeat the same
// sheet across shadow roots/links); records and ops reference it by digest.
export const sheetDigest = text => createHash('sha256').update(text).digest('hex').slice(0, 24);
export function dedupeMirrorSheets(packet, sent) {
  const sheets = {}, digests = new Map();
  const ref = text => {
    if (typeof text !== 'string' || text.length < 2048) return null;
    let digest = digests.get(text);
    if (digest === undefined) { digest = sheetDigest(text); digests.set(text, digest); }
    if (!sent.has(digest)) { sent.add(digest); sheets[digest] = text; }
    return digest;
  };
  const record = r => {
    const digest = ref(r.css); if (digest) { delete r.css; r.css_ref = digest; }
    if (r.adopted) r.adopted = r.adopted.map(text => { const d = ref(text); return d ? { ref: d } : text; });
  };
  for (const r of packet.nodes ?? []) record(r);
  for (const op of packet.ops ?? []) {
    if (op.op === 'children') op.nodes.forEach(record);
    else if (op.op === 'css') { const digest = ref(op.css); if (digest) { delete op.css; op.css_ref = digest; } }
    else if (op.op === 'adopted') op.sheets = op.sheets.map(text => { const d = ref(text); return d ? { ref: d } : text; });
  }
  if (Object.keys(sheets).length) packet.sheets = sheets;
}

// The subscription's own observer instance in a (shared) isolated world.
const observerRef = stream => `globalThis.__charioxMirror2.get(${JSON.stringify(String(stream.id))})`;

// Chrome serializes a var() shorthand that a later declaration partly overrides (border:var(--w) solid;
// border-color:red) as empty longhands (`border-top-width: ;`), which a viewer parser drops. A rule whose
// text came out that way is kept as its source text. Escapes outside strings (`.content-\[\'\'\]`) are not quotes,
// and an unterminated last chunk is kept (CSS closes it at the end of the sheet). A copy with fewer rules than the
// source is never published: the label selects the whole-page video (MIRROR-FIDELITY-GUARD).
const SERIALIZER = String.raw`const lossy=/[;{]\s*(?!--)[a-z][a-z-]*:\s*;/;const sheetOf=text=>{const sheet=new CSSStyleSheet();sheet.replaceSync(text);return sheet};const dump=sheet=>{let out='';for(const rule of sheet.cssRules)out+=rule.cssText+'\n';return out};const rules=text=>dump(sheetOf(text));const scan=(text,visit)=>{let quote='';for(let i=0;i<text.length;i++){const c=text[i];if(quote){if(c==='\\')i++;else if(c===quote)quote=''}else if(c==='\\')i++;else if(c==='"'||c==="'")quote=c;else if(c==='/'&&text[i+1]==='*'){i=text.indexOf('*/',i+2);if(i<0)break;i++}else if(visit(c,i))return i}return -1};const chunks=text=>{const out=[];let depth=0,start=0;scan(text,(c,i)=>{if(c==='{')depth++;else if((c==='}'&&!--depth)||(c===';'&&!depth)){out.push(text.slice(start,i+1));start=i+1}});if(text.slice(start).trim())out.push(text.slice(start));return out};const serialize=(text,sheet)=>{const out=sheet?dump(sheet):rules(text);if(!lossy.test(out))return out;let result='';for(const chunk of chunks(text)){const one=rules(chunk);if(!lossy.test(one)){result+=one;continue}const open=scan(chunk,c=>c==='{');result+=/^\s*@/.test(chunk)?chunk.slice(0,open+1)+serialize(chunk.slice(open+1,chunk.lastIndexOf('}')))+'}\n':chunk+'\n'}return result};const count=text=>{const sheet=new CSSStyleSheet();sheet.replaceSync(text);return sheet.cssRules.length};const parse=text=>{const sheet=sheetOf(text),out=serialize(text,sheet);if(count(out)!==sheet.cssRules.length)throw new Error('mirror2:css_incomplete');return out};`;
// CSSOM-normalized cross-origin sheet bodies by source (see crossOriginSheet), least recently used first out.
// Row 342 (b): a cross-origin sheet's rules as the page's usedCss walks them after re-parsing the sanitized text (it is a CSSOM
// serialization): style rules (selector, text), grouping rules (@media, @supports, @container, @layer blocks: opening, children)
// and anything else kept whole. Strings, escapes, comments and brackets never end a prelude or a block.
const GROUPING_RULE = /^@(?:media|supports|container|layer)\b/i;
const NESTED_GROUPING_RULE = /^@(?:media|supports|container|layer|starting-style)\b/i;
const resolveNestedRuleSelector = (parent, child) => {
  const parts = [];
  let depth = 0, start = 0;
  for (let i = 0; i < child.length; i++) {
    const c = child[i];
    if (c === '\\') { i++; continue; }
    if (c === '"' || c === "'") { for (i++; i < child.length && child[i] !== c; i++) if (child[i] === '\\') i++; continue; }
    if (c === '(' || c === '[') depth++;
    else if (c === ')' || c === ']') depth--;
    else if (!depth && c === ',') { parts.push(child.slice(start, i)); start = i + 1; }
  }
  parts.push(child.slice(start));
  return parts.map(raw => {
    const part = raw.trim();
    if (!part) return '';
    let out = '', segStart = 0, hit = false;
    for (let i = 0; i < part.length; i++) {
      const c = part[i];
      if (c === '\\') { i++; continue; }
      if (c === '"' || c === "'") { for (i++; i < part.length && part[i] !== c; i++) if (part[i] === '\\') i++; continue; }
      if (c === '&') { hit = true; out += part.slice(segStart, i) + `:is(${parent})`; segStart = i + 1; }
    }
    return hit ? out + part.slice(segStart) : `:is(${parent}) ${part}`;
  }).filter(Boolean).join(', ');
};
export function cssRules(text, from = 0, to = text.length) {
  const skip = j => {
    const c = text[j];
    if (c === '\\') return j + 2;
    if (c === '"' || c === "'") { for (j++; j < to && text[j] !== c; j++) if (text[j] === '\\') j++; return j + 1; }
    if (c === '/' && text[j + 1] === '*') { const end = text.indexOf('*/', j + 2); return end < 0 || end >= to ? to : end + 2; }
    return -1;
  };
  const nestedChecks = (bodyFrom, bodyTo, parent, selectors) => {
    for (let i = bodyFrom; i < bodyTo;) {
      while (i < bodyTo && /\s/.test(text[i])) i++;
      if (i >= bodyTo) break;
      if (text[i] === '/' && text[i + 1] === '*') { i = skip(i); continue; }
      let j = i, depth = 0;
      while (j < bodyTo) { const next = skip(j); if (next >= 0) { j = next; continue; } const c = text[j]; if (c === '(' || c === '[') depth++; else if (c === ')' || c === ']') depth--; else if (!depth && (c === '{' || c === ';')) break; j++; }
      if (j >= bodyTo) break;
      if (text[j] === ';') { i = j + 1; continue; }
      let end = j, level = 0;
      while (end < bodyTo) { const next = skip(end); if (next >= 0) { end = next; continue; } if (text[end] === '{') level++; else if (text[end] === '}' && --level === 0) break; end++; }
      if (end >= bodyTo) return true;
      const prelude = text.slice(i, j).trim();
      if (!prelude.startsWith('@')) {
        const resolved = resolveNestedRuleSelector(parent, prelude);
        if (resolved) selectors.push(resolved);
        const brace = text.indexOf('{', j + 1);
        if (brace >= 0 && brace < end && nestedChecks(j + 1, end, resolved || parent, selectors)) return true;
      } else if (NESTED_GROUPING_RULE.test(prelude)) {
        if (/^@layer\b/i.test(prelude) || nestedChecks(j + 1, end, parent, selectors)) return true;
      } else {
        return true;
      }
      i = end + 1;
    }
    return false;
  };
  const rules = [];
  for (let i = from; i < to;) {
    while (i < to && /\s/.test(text[i])) i++;
    if (i >= to) break;
    if (text[i] === '/' && text[i + 1] === '*') { i = skip(i); continue; }
    let j = i, depth = 0;
    while (j < to) { const next = skip(j); if (next >= 0) { j = next; continue; } const c = text[j]; if (c === '(' || c === '[') depth++; else if (c === ')' || c === ']') depth--; else if (!depth && (c === '{' || c === ';')) break; j++; }
    if (j >= to) { rules.push({ text: text.slice(i, to) }); break; }
    if (text[j] === ';') { rules.push({ text: text.slice(i, j + 1) }); i = j + 1; continue; }
    let end = j, level = 0;
    while (end < to) { const next = skip(end); if (next >= 0) { end = next; continue; } if (text[end] === '{') level++; else if (text[end] === '}' && --level === 0) break; end++; }
    if (end >= to) { rules.push({ text: text.slice(i, to) }); break; }
    const prelude = text.slice(i, j).trim();
    if (!prelude.startsWith('@')) {
      const brace = text.indexOf('{', j + 1);
      if (brace >= 0 && brace < end) {
        const nestedSelectors = [];
        const keepAlways = nestedChecks(j + 1, end, prelude, nestedSelectors);
        rules.push({ selector: prelude, ...(nestedSelectors.length ? { nestedSelectors } : {}), ...(keepAlways ? { keepAlways: true } : {}), text: text.slice(i, end + 1) });
      } else {
        rules.push({ selector: prelude, text: text.slice(i, end + 1) });
      }
    }
    else if (GROUPING_RULE.test(prelude)) rules.push({ open: text.slice(i, j + 1), layer: /^@layer\b/i.test(prelude), children: cssRules(text, j + 1, end) });
    else rules.push({ text: text.slice(i, end + 1) });
    i = end + 1;
  }
  return rules;
}
// usedCss's pruned(): a style rule stays if its selector (or any nested rule) is in use, a grouping rule if any child stays (a layer block always,
// it keeps its place in the layer order), anything else always.
export function prunedCss(rules, used) {
  let out = '';
  for (const rule of rules) {
    if (rule.selector !== undefined) { if (rule.keepAlways || used(rule.selector) || (rule.nestedSelectors?.some(used) ?? false)) out += `${rule.text}\n`; }
    else if (rule.children) { const inner = prunedCss(rule.children, used); if (inner || rule.layer) out += `${rule.open}${inner}}\n`; }
    else out += `${rule.text}\n`;
  }
  return out;
}
const ruleSelectors = (rules, out = new Set()) => { for (const rule of rules) if (rule.selector !== undefined) { if (!rule.keepAlways) { out.add(rule.selector); for (const s of rule.nestedSelectors ?? []) out.add(s); } } else if (rule.children) ruleSelectors(rule.children, out); return out; };
export class ParsedSheets {
  constructor(entries = 32, chars = 32 * 1024 * 1024) { this.bodies = new Map(); this.entries = entries; this.chars = chars; this.size = 0; }
  take(key) { const body = this.bodies.get(key); if (body !== undefined) { this.bodies.delete(key); this.bodies.set(key, body); } return body; }
  put(key, body) {
    if (body.length > this.chars) return;
    const old = this.bodies.get(key); if (old !== undefined) { this.bodies.delete(key); this.size -= old.length; }
    this.bodies.set(key, body); this.size += body.length;
    for (const [first, text] of this.bodies) { if (this.bodies.size <= this.entries && this.size <= this.chars) break; this.bodies.delete(first); this.size -= text.length; }
  }
}
// Row 426: a credit that steps aside for a region operation (never reaches the viewer; next() queues it again).
// Row 426 F3: what the kernel had issued when a credit arrived (the credit's after_sequence can only account for those).
const ARRIVAL_ISSUED = Symbol('mirror credit arrival');
const MIRROR_YIELD = Object.freeze(Object.assign(new Error('mirror credit yields to a region operation'), { code: 'mirror_yield' }));
const MAX_MIRROR2_URL_LENGTH = 8192;
const RESPONSE_WAKE_COALESCE_MS = 16;
const mirrorPacketUrl = url => typeof url === 'string' && url.length > 0 && url.length <= MAX_MIRROR2_URL_LENGTH ? url : undefined;

export class Mirror2 {
  constructor(service) { this.service = service; this.host = service.host; this.frames = new MirrorFrames(this); this.css = new MirrorCssEvents(); this.regions = new Mirror2Regions(this); this.parsedSheets = new ParsedSheets(); this.sanitizedSheets = new Map(); this.sanitizedChars = 0; this.fontSubsets = new FontSubsets(); this.pushConnections = new WeakSet(); this.pushSessions = new WeakMap(); this.responseBodySources = new WeakSet(); this.host.visitedLinks?.listeners.add((origin, url) => this.visited(origin, url)); this.ensureResponseBodyWake(); }
  ensureResponseBodyWake() {
    const rb = this.host.browser?.responseBodies;
    if (!rb?.listeners || this.responseBodySources.has(rb)) return;
    this.responseBodySources.add(rb);
    rb.listeners.add(event => this.onResponseSettled(event));
  }
  responseWorldMatchesEvent(world, event) {
    if (!world || world.sessionId !== event.sessionId) return false;
    const frameId = world.frame?.id;
    const loaderId = world.documentId ?? world.frame?.loaderId;
    if (event.frameId && frameId && event.frameId !== frameId) {
      const sameOrigin = this.host.browser?.responseBodies?.sameOriginChildren?.(world);
      if (!Array.isArray(sameOrigin)) return false;
      return sameOrigin.some(child => child?.frameId === event.frameId && (!event.loaderId || !child.loaderId || child.loaderId === event.loaderId));
    }
    if (event.loaderId && loaderId && event.loaderId !== loaderId) return false;
    return true;
  }
  liveDocumentForWake(stream, world) {
    if (!stream || stream.wire !== 2 || stream.disposed || !world || stream.world !== world) return null;
    if (stream.hiddenAt !== undefined) return null;
    const tab = this.host.tabs?.get(stream.tab_id);
    if (!tab) return null;
    if (this.host.frozenTargets?.has(tab.target_id) || this.host.freezingTargets?.has(tab.target_id)) return null;
    if (this.isLeaving(tab, world)) return null;
    if (world.connection?.isOpen?.() === false) return null;
    const expectedDoc = world.frame?.loaderId ?? stream.document_id ?? null;
    const liveDoc = this.host.browser?.documentIdsByTarget?.get(tab.target_id) ?? tab.document_id;
    if (liveDoc && expectedDoc && liveDoc !== expectedDoc) return null;
    return expectedDoc ?? liveDoc ?? '';
  }
  canWakeForResponse(stream, expectedWorld, expectedDoc) {
    const liveDoc = this.liveDocumentForWake(stream, expectedWorld);
    if (liveDoc === null) return false;
    if (expectedDoc && liveDoc && liveDoc !== expectedDoc) return false;
    if (!this.resourcesReady(stream) || this.inputBurst(stream) || (stream.regionWaiting ?? 0) > 0) return false;
    return true;
  }
  onResponseSettled(event) {
    if (!event?.sessionId || !event.urls?.size) return;
    for (const stream of this.service.streams?.values?.() ?? []) {
      if (!stream || stream.wire !== 2 || stream.disposed || !stream.world || !stream.resources?.size) continue;
      const world = stream.world;
      const expectedDoc = this.liveDocumentForWake(stream, world);
      if (expectedDoc === null) continue;
      const mainMatches = this.responseWorldMatchesEvent(world, event);
      let matchingSlots = null;
      if (stream.frameSlots?.size) {
        for (const [slot, slotEntry] of stream.frameSlots) {
          if (this.responseWorldMatchesEvent(slotEntry?.child, event)) {
            (matchingSlots ??= new Set()).add(slot);
          }
        }
      }
      if (!mainMatches && !matchingSlots) continue;
      let needed = false;
      for (const entry of stream.resources.values()) {
        if (entry.state !== 'waiting' && entry.state !== 'new' && entry.provisional !== true) continue;
        const slot = entry.slot ?? 0;
        if (slot === 0 ? !mainMatches : !matchingSlots?.has(slot)) continue;
        const rawUrl = entry.url;
        if (!rawUrl) continue;
        const hashAt = rawUrl.indexOf('#');
        const unhashed = hashAt >= 0 ? rawUrl.slice(0, hashAt) : rawUrl;
        if (event.urls.has(rawUrl) || (unhashed !== rawUrl && event.urls.has(unhashed))) { needed = true; break; }
      }
      if (!needed) continue;
      stream.responseSettledSeq = (stream.responseSettledSeq ?? 0) + 1;
      if (this.canWakeForResponse(stream, world, expectedDoc)) this.scheduleResponseWake(stream, world, expectedDoc);
    }
  }
  scheduleResponseWake(stream, expectedWorld, expectedDoc) {
    if (!this.canWakeForResponse(stream, expectedWorld, expectedDoc)) return;
    const elapsed = Date.now() - (stream.responseWakeAt ?? 0);
    if (elapsed >= RESPONSE_WAKE_COALESCE_MS) {
      if (stream.responseWakeTimer) { clearTimeout(stream.responseWakeTimer); stream.responseWakeTimer = null; }
      stream.responseWakeAt = Date.now();
      this.wake(stream);
      return;
    }
    if (stream.responseWakeTimer) return;
    const delay = Math.max(1, RESPONSE_WAKE_COALESCE_MS - elapsed);
    stream.responseWakeTimer = setTimeout(() => {
      stream.responseWakeTimer = null;
      if (!this.canWakeForResponse(stream, expectedWorld, expectedDoc)) return;
      stream.responseWakeAt = Date.now();
      this.wake(stream);
    }, delay);
    stream.responseWakeTimer.unref?.();
  }
  ensurePushBinding(connection, sessionId) {
    if (!connection || !sessionId) return;
    if (!this.pushConnections.has(connection) && typeof connection.subscribe === 'function') {
      this.pushConnections.add(connection);
      connection.subscribe(message => this.onPushBinding(connection, message));
    }
    let sessions = this.pushSessions.get(connection);
    if (!sessions) this.pushSessions.set(connection, sessions = new Set());
    if (sessions.has(sessionId)) return;
    sessions.add(sessionId);
    connection.send('Runtime.addBinding', { name: MIRROR_PUSH_BINDING, executionContextName: FOCUS_WORLD }, sessionId).catch(() => sessions.delete(sessionId));
  }
  onPushBinding(connection, message) {
    if (message?.method !== 'Runtime.bindingCalled' || message.params?.name !== MIRROR_PUSH_BINDING || typeof message.params.payload !== 'string') return;
    let parsed;
    try { parsed = JSON.parse(message.params.payload); } catch { return; }
    const stream = typeof parsed?.id === 'string' ? this.service.streams.get(parsed.id) : null;
    if (!stream || stream.wire !== 2 || stream.disposed || stream.world?.connection !== connection || stream.world?.sessionId !== message.sessionId) return;
    if (Number.isInteger(stream.world.contextId) && Number.isInteger(message.params.executionContextId) && message.params.executionContextId !== stream.world.contextId) return;
    const tab = this.host.tabs?.get(stream.tab_id);
    const liveDoc = tab && this.host.browser?.documentIdsByTarget?.get(tab.target_id);
    // During a navigation the observer already belongs to the new document, but
    // document_id still identifies the last packet sent to the viewer.
    const observed = stream.world.frame?.loaderId ?? stream.document_id;
    if (liveDoc && observed && liveDoc !== observed) return;
    const copy = Number.isInteger(parsed.copy) ? parsed.copy : null;
    if (copy !== null && Number.isInteger(stream.snapshotCopy) && copy < stream.snapshotCopy) return;
    const markResync = () => {
      stream.pushedDeltas = [];
      // A snapshot kept from a credit that gave up predates what was dropped here: the next credit takes a new one.
      stream.world.snapshotPending = null;
      // A reset already in progress will consume resetAt when it is issued.
      if (stream.resetAt > stream.issued || (tab && this.isLeaving(tab, stream.world))) stream.leavingNeedsResync = true;
      else stream.resetAt = Math.max(stream.resetAt ?? 0, (stream.issued ?? 0) + 1);
      const wake = stream.pushWake; stream.pushWake = null; wake?.();
    };
    if (parsed.resync === true) { markResync(); return; }
    const delta = parsed.delta && typeof parsed.delta === 'object' ? unpackObserverSheets(parsed.delta) : null;
    if (!delta || delta.resync) { markResync(); return; }
    this.recordLeavingGeometry(stream, false, delta);
    const list = stream.pushedDeltas ??= [];
    if (list.length >= 64) { markResync(); return; }
    if (stream.document_id && observed && stream.document_id !== observed) this.lateChange(stream, 'new_document');
    list.push({ copy, delta, document: observed });
    const wake = stream.pushWake; stream.pushWake = null; wake?.();
  }
  isLeaving(tab, world) {
    const browser = this.host.browser;
    return Boolean(world && browser?.leavingPage?.(tab.target_id, world.connection, world.sessionId) && (!browser.arrivingTargets || browser.arrivingTargets.has(tab.target_id)));
  }
  cachedLeavingBox(stream, nodeId, { allowScrollOnly = false } = {}) {
    for (let id = nodeId, depth = 0; id && depth < 16; depth++, id = stream.nodeParents?.get(id)) {
      if (stream.maskedNodes?.has(id)) return null;
      const box = stream.leavingBoxes?.get(id);
      if (box) {
        if (box[4] === 1 && !allowScrollOnly) continue;
        return { box, direct: id === nodeId };
      }
    }
    return null;
  }
  leavingBoxPoint(stream, tab, found, reqX, reqY, { clampVisible = false } = {}) {
    const [sx, sy] = stream.sentScroll ?? [0, 0];
    const bx = found.box[0] - sx, by = found.box[1] - sy, width = found.box[2], height = found.box[3];
    if (!(width > 0 && height > 0)) return null;
    const { width: pageW, height: pageH } = this.host.pageSize(tab.tab_id);
    if (clampVisible && (!found.direct || !Number.isFinite(reqX) || !Number.isFinite(reqY))) {
      const left = Math.max(0, bx), right = Math.min(pageW, bx + width);
      const top = Math.max(0, by), bottom = Math.min(pageH, by + height);
      if (!(right > left && bottom > top)) return null;
      return { x: Math.floor((left + right) / 2), y: Math.floor((top + bottom) / 2) };
    }
    const ox = found.direct && Number.isFinite(reqX) ? Math.min(Math.max(reqX, 0.5), width - 0.5) : width / 2;
    const oy = found.direct && Number.isFinite(reqY) ? Math.min(Math.max(reqY, 0.5), height - 0.5) : height / 2;
    const x = Math.floor(bx + ox), y = Math.floor(by + oy);
    return x >= 0 && y >= 0 && x < pageW && y < pageH ? { x, y } : null;
  }
  resolveLeavingAction(stream, tab, action) {
    if (!stream || !tab || !action || typeof action !== 'object') return null;
    if (action.kind === 'leave') return { kind: 'leave' };
    if (action.kind === 'move') return { kind: 'move' };
    if (action.kind === 'blur') return { kind: 'blur' };
    if (action.kind === 'key') return { kind: 'key', key: action.key };
    if (action.kind === 'text') {
      if (!action.node_id || action.node_id === stream.lastFocused) return { kind: 'text', text: action.text };
      if (slotOf(action.node_id)) return null;
      const found = this.cachedLeavingBox(stream, action.node_id);
      const pt = found && this.leavingBoxPoint(stream, tab, found, found.box[2] - 2, found.box[3] / 2);
      return pt ? { kind: 'text_click', pt, nodeId: action.node_id, text: action.text } : null;
    }
    if (action.kind === 'click') {
      if (action.button === 'right' || slotOf(action.node_id)) return null;
      const found = this.cachedLeavingBox(stream, action.node_id);
      const pt = found && this.leavingBoxPoint(stream, tab, found, action.x, action.y);
      return pt ? { kind: 'click', pt, nodeId: action.node_id, button: action.button } : null;
    }
    if (action.kind === 'focus') {
      if (slotOf(action.node_id)) return null;
      if (action.node_id === stream.lastFocused) return { kind: 'focus_noop' };
      const found = this.cachedLeavingBox(stream, action.node_id);
      const pt = found && this.leavingBoxPoint(stream, tab, found, found.box[2] - 2, found.box[3] / 2);
      return pt ? { kind: 'focus_click', pt, nodeId: action.node_id } : null;
    }
    if (action.kind === 'scroll') {
      if (slotOf(action.node_id) || !Number.isInteger(action.delta_x) || !Number.isInteger(action.delta_y)) return null;
      const found = this.cachedLeavingBox(stream, action.node_id, { allowScrollOnly: true });
      const pt = found && this.leavingBoxPoint(stream, tab, found, action.x, action.y, { clampVisible: true });
      return pt ? { kind: 'scroll', pt, delta_x: action.delta_x, delta_y: action.delta_y } : null;
    }
    return null;
  }
  canResolveLeaving(command) {
    const input = command?.input;
    if (input?.kind !== 'mirror' || !input.action) return false;
    const stream = this.service.streams.get(input.subscription_id);
    if (!stream || stream.wire !== 2 || stream.disposed || stream.tab_id !== command.tab_id) return false;
    const tab = this.host.tabs?.get(command.tab_id);
    if (!tab) return false;
    return this.resolveLeavingAction(stream, tab, input.action) !== null;
  }
  recordLeavingGeometry(stream, reset, source) {
    if (reset || !stream.leavingBoxes) { stream.leavingBoxes = new Map(); stream.nodeParents = new Map(); stream.maskedNodes = new Set(); }
    if (!source || typeof source !== 'object') return;
    for (const record of [...(source.nodes ?? []), ...(source.ops ?? []).flatMap(op => op.op === 'children' ? op.nodes : [])]) {
      if (record.parent) stream.nodeParents.set(record.id, record.parent);
      if (record.kind === 'mask') { stream.maskedNodes.add(record.id); stream.leavingBoxes.delete(record.id); }
      else stream.maskedNodes.delete(record.id);
    }
    if (source.boxes && typeof source.boxes === 'object') {
      for (const [nodeId, box] of Object.entries(source.boxes)) {
        if (!stream.maskedNodes.has(nodeId) && Array.isArray(box) && (box.length === 4 || (box.length === 5 && box[4] === 1))) stream.leavingBoxes.set(nodeId, box);
      }
      delete source.boxes;
    }
    if ('focused' in source) stream.lastFocused = source.focused ?? null;
  }
  // A change the page handed over is in an issued packet, still held here, or the next credit takes the page's state again.
  // One line for every change that needed this: `new_document` (pushed while the previous document was the last one issued),
  // `kept_snapshot` (pushed after a snapshot its credit gave up on), `failed_credit`, `order` (pushed before a later read).
  lateChange(stream, kind) {
    this.host.timing?.(`mirror2_late_change ${kind}`, timestamp());
    const seen = stream.lateChanges ??= new Set();
    if (!seen.has(kind)) { seen.add(kind); process.stderr.write(`CHARIOX-LOG mirror2_late_change ${kind}\n`); }
  }
  // A new snapshot supersedes everything pushed so far. One kept from an earlier credit was read before some of it: those
  // changes stay, and the snapshot's copy number tells them from older ones.
  pushedSince(world, stream, documentId) {
    return world.snapshotPending ? (stream.pushedDeltas ?? []).filter(entry => entry.document === documentId) : [];
  }
  carriesChange(delta) { return ['ops', 'sheets', 'childSheets', 'changed', 'resources', 'lossy_roots'].some(name => delta?.[name]?.length > 0); }
  // The page's answer to a read, after what it pushed before that answer (`turn` counts its reads and pushes in order).
  // `known`: how many pushed changes were already here when the read was asked.
  received(stream, delta, known, handed) {
    const list = stream.pushedDeltas ?? [];
    if (!delta?.resync && list.length) {
      const later = list.filter(entry => entry.delta.turn > delta.turn), before = list.filter(entry => !later.includes(entry));
      stream.pushedDeltas = before;
      if (this.carriesChange(delta)) for (let i = known; i < before.length; i++) this.lateChange(stream, 'order');
      const pushed = this.takePushedDeltas(stream);
      stream.pushedDeltas = later;
      if (pushed) delta = this.merge(pushed, delta);
    }
    stream.handed = handed || this.carriesChange(delta);
    return delta;
  }
  // A credit that failed after the page handed over changes issued none of them: the next one takes the page's state again.
  creditFailed(stream) {
    const handed = stream.handed; stream.handed = false;
    if (!handed || stream.disposed || stream.resetAt > stream.issued) return;
    const tab = this.host.tabs?.get(stream.tab_id), live = this.host.browser?.documentIdsByTarget?.get(tab?.target_id);
    if (live && live !== stream.document_id) return; // the new document starts with a snapshot anyway
    if (tab && this.isLeaving(tab, stream.world)) stream.leavingNeedsResync = true; // a page that is leaving is not read
    else stream.resetAt = stream.issued + 1;
    this.lateChange(stream, 'failed_credit');
  }
  takePushedDeltas(stream) {
    if (!stream.pushedDeltas?.length) return null;
    const minCopy = Number.isInteger(stream.snapshotCopy) ? stream.snapshotCopy : null;
    const list = stream.pushedDeltas.splice(0).filter(entry => minCopy === null || !Number.isInteger(entry.copy) || entry.copy >= minCopy);
    if (!list.length) return null;
    let merged = list[0].delta;
    for (let i = 1; i < list.length; i++) merged = this.merge(merged, list[i].delta);
    return merged;
  }
  adoptLeavingPushed(stream, pushed) {
    stream.handed = true;
    if (typeof pushed.title === 'string') {
      if (stream.title !== undefined && pushed.title !== stream.title) this.host.stateSignal?.notify();
      stream.title = pushed.title;
    }
    if (pushed.scroll !== undefined) {
      const scrollKey = JSON.stringify(pushed.scroll);
      if (scrollKey !== stream.pageScroll) {
        const previous = stream.pageScroll ?? (stream.sentScroll ? JSON.stringify(stream.sentScroll) : undefined);
        const scrolled = previous !== undefined && scrollKey !== previous;
        stream.pageScroll = scrollKey;
        const reconciledAt = stream.reconciledScrolls?.get(scrollKey);
        if (scrolled && !(stream.scrollToInFlight > 0) && !(typeof reconciledAt === 'number' && Date.now() - reconciledAt < 500)) {
          stream.hoverScrollEpoch = (stream.hoverScrollEpoch ?? 0) + 1;
          stream.movedAt = Date.now();
          if (stream.hasOpaque) stream.scrollTilesPending = true;
          this.regions?.endDirectLeases?.(stream);
        }
      }
    }
    const ops = [];
    let needsResyncAfterLeave = Boolean(pushed.sheets?.length || pushed.childSheets?.length || pushed.closed_candidates || pushed.lossy_roots?.length);
    for (const op of pushed.ops ?? []) {
      if (op.op === 'scroll') {
        stream.scrollEpoch = (stream.scrollEpoch ?? 0) + 1;
        this.regions?.endDirectLeases?.(stream, op.id);
        if (stream.ownScrolls.get(op.id) === JSON.stringify(op.scroll)) continue;
        stream.hoverScrollEpoch = (stream.hoverScrollEpoch ?? 0) + 1;
        if (stream.hasOpaque) { stream.movedAt = Date.now(); stream.scrollTilesPending = true; }
      }
      if (op.op === 'children' && op.nodes?.some?.(r => r.foreign)) {
        needsResyncAfterLeave = true;
        // Convert unattached foreign frames into opaque tiles before the wire so internal `foreign: true`
        // never trips viewer record validation and forces a transient Video fallback during navigation.
        const nodes = op.nodes.map(r => (r.foreign ? { ...r, ...(Array.isArray(r.size) && r.size.length === 2 ? {} : { size: [0, 0] }) } : r));
        this.opaque(nodes, nodes.filter(r => r.foreign).map(r => r.id));
        ops.push({ ...op, nodes });
        continue;
      }
      ops.push(op);
    }
    const projected = this.frames.project(stream, {
      ...pushed,
      ops: this.viewerOps(stream, ops),
      sheets: [],
      childSheets: [],
      resources: [...(pushed.resources ?? [])],
      changed: pushed.changed ?? [],
    });
    this.register(stream, projected);
    if (needsResyncAfterLeave) stream.leavingNeedsResync = true;
    return projected;
  }
  quietLeavingSource(stream) {
    const parsed = (name, fallback) => { try { return stream.header?.[name] !== undefined ? JSON.parse(stream.header[name]) : fallback; } catch { return fallback; } };
    return {
      ops: [], sheets: [], childSheets: [], resources: [], changed: [],
      snapshot_complete: parsed('snapshot_complete', true),
      ...(stream.viewportFirst ? { snapshot_viewport_complete: parsed('snapshot_viewport_complete', true) } : {}),
      font_failures: parsed('font_failures', []),
      scroll: stream.sentScroll ?? parsed('scroll', [0, 0]),
      focused: parsed('focused', null),
      focus_visible: parsed('focus_visible', false),
      selection: parsed('selection', null),
      fragment: parsed('fragment', null),
      media_playing: parsed('media_playing', false),
    };
  }
  // MP-08/MP-10/MP-11: older v2 viewers never receive an unknown operation.
  // `absent` (protocol 567) only reaches a viewer that asked for it: older viewers refuse unknown op fields.
  viewerOps(stream, ops) { return stream.fontRequirements === true ? stream.fontAbsent === true ? ops : ops.map(op => op.op === 'fonts' && op.absent ? { op: op.op, id: op.id, required: op.required } : op) : ops.filter(op => op.op !== 'fonts'); }
  parentWorld(stream) { return stream.world; }
  // Protocol 629: what the subscription negotiated for its snapshots; `visited_links` lists the URLs visited from the page's origin.
  // `density`: the viewer's device scale factor where it is not the page's (see viewerDensity).
  snapshotOptions(stream, world) {
    const density = this.viewerDensity(stream);
    if (!stream.viewportFirst && !stream.visitedLinks && !density) return null;
    let origin = null; try { origin = new URL(world.frame?.url).origin; } catch {}
    return { ...(density ? { density } : {}), ...(stream.viewportFirst ? { viewport_first: true } : {}), ...(stream.visitedLinks ? { visited_links: this.host.visitedLinks?.from(origin) ?? [] } : {}) };
  }
  // The viewer's density where the page draws at another (the owned desktop's page draws at 1): its images draw
  // from the candidates the page would pick at the viewer's.
  viewerDensity(stream) { return stream.density !== undefined && stream.density !== this.host.viewport?.().device_scale_factor ? stream.density : null; }
  // Protocol 629: a page visited after a snapshot re-marks the links to it in each subscription that asked (best effort: a gone world has no links).
  visited(origin, url) {
    const expression = stream => `${stream.world.ref}.visited(${JSON.stringify(origin)},${JSON.stringify(url)})`;
    for (const stream of this.service.streams.values()) if (stream.wire === 2 && stream.visitedLinks && stream.world) this.evaluate(stream.world, expression(stream)).catch(() => {});
  }
  async world(tab, stream, patience) {
    const targetAt = timestamp();
    const browser = this.host.browser;
    const cached = browser.currentPageFrame?.(tab.target_id);
    const { connection, sessionId } = cached ?? await browser.resolvePageTarget(tab.target_id);
    const frameTree = cached ? { frame: cached.frame } : (await connection.send('Page.getFrameTree', {}, sessionId, { timeoutMs: patience?.() })).frameTree;
    if (frameTree?.frame?.loaderId !== tab.document_id) throw new BrowserActionError('stale_document_reference', 'MP-11: stale mirror document');
    if (!cached) this.host.browser?.responseBodies?.seedFrameTree?.(sessionId, frameTree);
    this.host.timing?.('mirror2_world_target', targetAt);
    const assertLive = () => {
      const live = browser.documentIdsByTarget?.get(tab.target_id) ?? browser.currentPageFrame?.(tab.target_id)?.frame?.loaderId;
      if (this.host.browser !== browser || connection.isOpen?.() === false ||
          'connection' in browser && browser.connection !== connection ||
          browser.sessionsByTarget && browser.sessionsByTarget.get(tab.target_id) !== sessionId ||
          live && live !== tab.document_id)
        throw new BrowserActionError('stale_document_reference', 'browser mirror document retired');
    };
    const installAt = timestamp();
    let out;
    try {
      const world = await browser.ensureFocusWorld(connection, sessionId, tab.target_id, frameTree.frame, { timeoutMs: patience?.() });
      if (!Number.isSafeInteger(world.contextId) || world.contextId <= 0) throw new Error('MP-11: mirror isolated world unavailable');
      let precheckedLarge;
      if (!world.mirror2Installed) {
        // focusWorldSource pre-installs __charioxMirror2 on new documents; probe with a tiny expression and combine
        // watchCss's size check to avoid re-sending and re-parsing the observer source on every navigation.
        const probed = await connection.send('Runtime.evaluate', { expression: `({ ok: typeof globalThis.__charioxMirror2?.get === "function", large: document.readyState !== 'complete' || document.getElementsByTagName('*').length > 10000 })`, ...worldContext(world), returnByValue: true }, sessionId, { timeoutMs: patience?.() });
        const value = !probed.exceptionDetails && probed.result?.value && typeof probed.result.value === 'object' ? probed.result.value : null;
        if (value?.ok === true) {
          world.mirror2Installed = true;
          precheckedLarge = Boolean(value.large);
        } else {
          const installed = await connection.send('Runtime.evaluate', { expression: `typeof globalThis.__charioxMirror2?.get === "function" || ${mirror2ObserverExpression()}`, ...worldContext(world), returnByValue: true }, sessionId, { timeoutMs: patience?.() });
          if (installed.exceptionDetails || installed.result?.value !== true) throw new Error('MP-11: mirror observer unavailable');
          world.mirror2Installed = true;
        }
      }
      this.host.timing?.('mirror2_world_install', installAt);
      out = { connection, sessionId, contextId: world.contextId, uniqueContextId: world.uniqueContextId, navigatedAt: cached?.navigatedAt, frame: frameTree.frame, ref: observerRef(stream) };
      this.ensurePushBinding(connection, sessionId);
      const cssAt = timestamp();
      await this.watchCss(out, frameTree.frame.id, stream.id, patience, precheckedLarge);
      this.host.timing?.('mirror2_world_css', cssAt);
    } catch (error) {
      assertLive();
      if (error?.code === 'browser_cdp_timeout') throw error;
      try { await assertCurrentDocument(connection, sessionId, tab.target_id, tab.document_id); }
      catch (checkError) { if (checkError?.code === 'stale_document_reference') throw checkError; assertLive(); }
      throw error;
    }
    return out;
  }
  // F5: the faces the page made by script (browser-page-fonts.mjs) reach the world before its snapshot or next drain,
  // once per change; the observer adds them to the document as its last adopted sheet.
  async syncScriptFonts(world, tab) {
    const fonts = this.host.browser.pageFonts?.of(tab.target_id);
    if (!fonts || fonts.serial <= (world.scriptFontsSerial ?? 0)) return false;
    await this.evaluate(world, `globalThis.__charioxMirror2.scriptFonts(${fonts.serial},${JSON.stringify(fonts.css)},${fonts.lossyVersion ?? 0})`);
    world.scriptFontsSerial = fonts.serial;
    return true;
  }
  // Row 2553: resolve lossy constructed adoptedStyleSheets by per-sheet identity via the main-world recorder
  // WeakMap on each root's adoptedStyleSheets, avoiding key collisions across sheets with identical lossy text.
  async resolveLossyAdopted(world, source) {
    const pending = source?.lossy_roots;
    if (!Array.isArray(pending) || !pending.length) return;
    delete source.lossy_roots;
    const send = (method, params) => world.connection.send(method, params, world.sessionId, { timeoutMs: world.patience?.() });
    const slot = JSON.stringify(scriptFontsLossySlot);
    const allOps = [], allResources = [];
    for (let offset = 0; offset < pending.length && offset < 2048; offset += 256) {
      const batch = pending.slice(offset, offset + 256);
      const objectGroup = `chariox-mirror2-lossy:${randomUUID()}`;
      try {
        const array = await send('Runtime.evaluate', {
          expression: `${world.ref}.lossyRootNodes(${JSON.stringify(batch)})`,
          ...worldContext(world),
          objectGroup,
          serializationOptions: { serialization: 'deep', maxDepth: 1, additionalParameters: { maxNodeDepth: 0, includeShadowTree: 'none' } },
        });
        const items = array.result?.deepSerializedValue?.value;
        if (array.exceptionDetails || !Array.isArray(items) || items.length !== batch.length) continue;
        const resolved = await Promise.all(batch.map(async ([id, isDoc], index) => {
          const backendNodeId = items[index]?.value?.backendNodeId;
          if (!Number.isSafeInteger(backendNodeId) || backendNodeId <= 0) return [id, null];
          try {
            const { object } = await send('DOM.resolveNode', { backendNodeId, objectGroup });
            if (!object?.objectId) return [id, null];
            const reply = await send('Runtime.callFunctionOn', {
              objectId: object.objectId,
              functionDeclaration: `function(isDoc){const r=isDoc?this.ownerDocument:this.shadowRoot;const w=this.ownerDocument?.defaultView??globalThis;const f=w?.[Symbol.for(${slot})]??globalThis[Symbol.for(${slot})];return typeof f==='function'?f(r):null}`,
              arguments: [{ value: Boolean(isDoc) }],
              returnByValue: true,
            });
            return [id, reply?.exceptionDetails ? null : (reply?.result?.value ?? null)];
          } catch { return [id, null]; }
        }));
        const applied = await this.evaluate(world, `${world.ref}.applyConstructedSources(${JSON.stringify(resolved)})`, false, undefined, true);
        if (applied?.ops?.length) allOps.push(...applied.ops);
        if (applied?.resources?.length) allResources.push(...applied.resources);
      } finally {
        send('Runtime.releaseObjectGroup', { objectGroup }).catch(() => {});
      }
    }
    if (!allOps.length && !allResources.length) return;
    const byId = new Map(allOps.map(op => [op.id, op]));
    const patchNodes = list => {
      for (const record of list ?? []) {
        const replacement = byId.get(record.id);
        if (replacement && (record.kind === 'document' || record.kind === 'shadow')) {
          if (replacement.sheets.length) record.adopted = replacement.sheets;
          else delete record.adopted;
          byId.delete(record.id);
        }
      }
    };
    if (source.nodes) patchNodes(source.nodes);
    if (source.ops) {
      for (let i = source.ops.length - 1; i >= 0; i--) {
        const op = source.ops[i];
        if (op.op === 'adopted' && byId.has(op.id)) {
          op.sheets = byId.get(op.id).sheets;
          byId.delete(op.id);
        } else if (op.op === 'children') {
          patchNodes(op.nodes);
        }
      }
      if (byId.size) source.ops.push(...byId.values());
    } else if (byId.size) {
      source.ops = [...byId.values()];
    }
    if (allResources.length) source.resources = [...(source.resources ?? []), ...allResources];
  }
  async watchCss(world, frameId, streamId, patience, precheckedLarge) {
    const large = typeof precheckedLarge === 'boolean' ? precheckedLarge : await this.evaluate(world, "document.readyState !== 'complete' || document.getElementsByTagName('*').length > 10000", false, patience?.());
    world.holdInitialPaint = large;
    const cssAt = timestamp();
    // Activation re-reads sheet owners; ordinary pages need not await resource
    // bodies in DOM.enable/CSS.enable before their first sanitized snapshot.
    this.css.watch(world, frameId, streamId).then(() => this.host.timing?.('mirror2_css_ready', cssAt), () => { world.cssFailed = true; });
  }
  // One snapshot per world in flight. A snapshot the page has not answered keeps running in the renderer; the credit
  // that gave up on it leaves it pending and the next credit takes its answer instead of queueing a second one.
  // `known`: digests of sheets the viewer retains; the page sends those whole (by reference) instead of pruning them.
  startSnapshot(world, policy, known = [], options = null) {
    if (world.snapshotPending?.policy !== policy) world.snapshotPending = null;
    const args = options ? `${JSON.stringify(known)},${JSON.stringify(options)}` : known.length ? JSON.stringify(known) : '';
    // The sheets this snapshot tells the page the viewer retains (its usedCss answers null for them): the kernel skips asking.
    if (!world.snapshotPending) world.retainedSheets = new Set(known);
    const pending = world.snapshotPending ??= { policy, promise: this.evaluate(world, `${world.ref}.snapshot(${args})`, false, SNAPSHOT_MS, true) };
    pending.promise.catch(() => { if (world.snapshotPending === pending) world.snapshotPending = null; }); // a failed snapshot is not kept
    return pending;
  }
  async snapshotOnce(world, policy, patience, known = [], options = null) {
    const pending = this.startSnapshot(world, policy, known, options);
    let timer;
    const late = new Promise((_, reject) => { const ms = patience(); timer = setTimeout(() => reject(Object.assign(new Error(`browser CDP method Runtime.evaluate timed out after ${ms}ms`), { code: 'browser_cdp_timeout' })), ms); });
    try { const snap = await Promise.race([pending.promise, late]); if (world.snapshotPending === pending) world.snapshotPending = null; return snap; }
    finally { clearTimeout(timer); }
  }
  // `json`: the page returns the value as one JSON string. A large snapshot or drain crosses CDP several times faster
  // that way than as a by-value object (the inspector's object serialization runs on the renderer's main thread).
  async evaluate(world, expression, awaitPromise = false, timeoutMs, json = false) {
    const asked = world.asked?.answers.get(expression);
    if (asked) return asked;
    const reply = await world.connection.send('Runtime.evaluate', { expression: json ? `JSON.stringify(${expression})` : expression, ...worldContext(world), returnByValue: true, awaitPromise }, world.sessionId, { timeoutMs: timeoutMs ?? world.patience?.() });
    if (reply.exceptionDetails) {
      const label = /mirror2:([a-z_]+)/.exec(reply.exceptionDetails.exception?.description ?? '')?.[1];
      const error = new Error('MP-11: mirror observation unavailable'); error.mirrorReason = label ?? mirrorExceptionReason(reply.exceptionDetails.exception?.description); throw error;
    }
    if (!Object.hasOwn(reply.result ?? {}, 'value')) throw new Error('MP-11: mirror observation unavailable');
    return unpackObserverSheets(json ? JSON.parse(reply.result.value) : reply.result.value);
  }
  // A page that is loading works for a second or more at a stretch, and every question waits for the next gap. Until its
  // visible part has gone out, what a message asks after reading the page is asked right behind that read: one gap answers
  // all of it. Answers older than the last read are never used.
  askBehindRead(stream, world) {
    this.forgetAsked(world);
    const bodies = this.host.browser?.responseBodies;
    if (stream.header?.snapshot_viewport_complete !== 'false') { if (stream.askedFonts) { stream.askedFonts = false; bodies?.forgetFonts(world); } return; }
    const late = world.patience ? world.patience() + 1000 : undefined; // the read itself may be answered just before its limit
    const ask = name => this.evaluate(world, `${world.ref}.${name}()`, false, late);
    const answers = new Map(['activeFontKeys', 'loaded', 'textCodePoints'].map(name => [`${world.ref}.${name}()`, ask(name)]));
    const asked = { answers, closed: askClosedCandidates(world, late), tree: this.resourceTree(world, late), full: Array.from({ length: stream.fullPending ?? 0 }, () => ask('fullSheet')) };
    if (bodies) { stream.askedFonts = true; bodies.askFonts(world); }
    for (const answer of [...answers.values(), asked.closed.reply, asked.tree, ...asked.full]) answer.catch(() => {}); // reported where it is used
    world.asked = asked;
  }
  // The page hands each full sheet out once, so after every read the ones asked for behind it are kept for the packet that
  // takes them.
  async keepFullSheets(stream, world, delta) {
    if (Number.isInteger(delta.full_pending)) stream.fullPending = delta.full_pending;
    for (const full of await Promise.all(world.asked?.full ?? [])) {
      stream.fullPending = full ? Math.max(0, stream.fullPending - 1) : 0;
      if (full) (stream.deferredSheets ??= []).push({ op: 'css', id: full.id, css: full.css, prunedFull: true });
    }
  }
  forgetAsked(world) {
    if (world.asked?.closed) releaseClosedCandidates(world, world.asked.closed);
    world.asked = null;
  }
  resourceTree(world, timeoutMs = world.patience?.()) { return world.asked?.tree ?? world.connection.send('Page.getResourceTree', {}, world.sessionId, { timeoutMs }); }
  // A closed subscription's observers stop (best effort: a gone world has none).
  // MP-11: nothing built under the old protection (early packet, cached replies, resend history) reaches the viewer.
  // Protocol 560/168: the page size a packet describes (and the layout changes seen, so A->B->A differs); a stream whose last packet described another one resets.
  layoutKey(tabId) { const size = this.host.pageSize?.(tabId); return size ? `${size.width}x${size.height}#${this.host.layoutRevision?.(tabId) ?? 0}` : ''; }
  // The observation consumed the page's pending changes: a refused packet retires the stream base. The stream's layout key
  // differs from the page's now, so the next credit re-snapshots. Its protection policy is unchanged: input keeps its admission.
  layoutMoved(stream, tab, layoutKey) {
    if (this.layoutKey(tab.tab_id) === layoutKey) return;
    this.host.timing?.event?.('mirror2_layout_moved', {});
    throw new Error('MP-11: mirror layout changed during observation');
  }
  // Row 486: the page or one of its attached child frames plays a video or audio element (muted or not).
  mediaPlaying(stream, source) { return source?.media_playing === true || [...(stream.frames?.values() ?? [])].some(entry => entry.playing === true); }
  invalidate(stream) { stream.policy = null; stream.early = null; stream.replies = null; stream.history = null; stream.historyBytes = 0; stream.resources.clear(); stream.inflightBulk?.clear(); stream.ackTimed?.clear(); stream.bgFetchEpoch = (stream.bgFetchEpoch ?? 0) + 1; stream.bgFetchActive = 0; stream.bgSettledSeq = 0; }
  cancelPostScrollRehover(stream) {
    if (stream?.hoverRefreshTimer) {
      clearTimeout(stream.hoverRefreshTimer);
      stream.hoverRefreshTimer = null;
    }
  }
  schedulePostScrollRehover(stream, tab, world) {
    this.cancelPostScrollRehover(stream);
    const pt = stream?.lastPointer;
    if (!pt || pt.document_id !== tab.document_id || typeof world?.connection?.send !== 'function') return;
    const { width, height } = this.host.pageSize(tab.tab_id);
    if (!(pt.x >= 0 && pt.y >= 0 && pt.x < width && pt.y < height)) return;
    const expectedDoc = tab.document_id;
    const timer = setTimeout(() => {
      if (stream.hoverRefreshTimer !== timer) return;
      stream.hoverRefreshTimer = null;
      if (stream.disposed || (stream.id !== undefined && this.service?.streams?.get(stream.id) !== stream)) return;
      if (tab.document_id !== expectedDoc || stream.world !== world || stream.lastPointer !== pt) return;
      const epoch = stream.hoverScrollEpoch ?? 0;
      if (pt.scrollEpoch === epoch || world.connection?.isOpen?.() === false) return;
      const size = this.host.pageSize(tab.tab_id);
      if (!(pt.x >= 0 && pt.y >= 0 && pt.x < size.width && pt.y < size.height)) return;
      // Row 2564: Blink deduplicates Input.dispatchMouseEvent(mouseMoved) at identical viewport coordinates;
      // a 1-CSS-px step and return once scrolling settles forces :hover / pointerover / mouseenter / mouseleave to re-evaluate.
      const nx = pt.x + 1 < size.width ? pt.x + 1 : pt.x > 0 ? pt.x - 1 : pt.x;
      const ny = nx === pt.x && pt.y + 1 < size.height ? pt.y + 1 : nx === pt.x && pt.y > 0 ? pt.y - 1 : pt.y;
      const sendMove = (x, y) => world.connection.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y, button: 'none', buttons: 0, pointerType: 'mouse' }, world.sessionId);
      const steps = nx !== pt.x || ny !== pt.y ? [sendMove(nx, ny), sendMove(pt.x, pt.y)] : [sendMove(pt.x, pt.y)];
      void Promise.all(steps).then(() => {
        if (stream.lastPointer === pt) pt.scrollEpoch = epoch;
      }, () => {});
    }, POST_SCROLL_REHOVER_MS);
    timer.unref?.();
    stream.hoverRefreshTimer = timer;
  }
  dispose(stream) {
    stream.disposed = true;
    this.cancelPostScrollRehover(stream);
    if (stream.disposeAbort) { stream.disposeAbort.abort(); stream.disposeAbort = null; }
    stream.staleFallbackWake?.(); stream.staleFallbackWake = null;
    stream.frozenWake?.(); stream.frozenWake = null;
    stream.pushWake?.(); stream.pushWake = null; stream.pushedDeltas = null;
    if (stream.inputTileWakeTimer) { clearTimeout(stream.inputTileWakeTimer); stream.inputTileWakeTimer = null; }
    if (stream.responseWakeTimer) { clearTimeout(stream.responseWakeTimer); stream.responseWakeTimer = null; }
    stream.inflightBulk?.clear();
    stream.ackTimed?.clear();
    stream.bgFetchEpoch = (stream.bgFetchEpoch ?? 0) + 1; stream.bgFetchActive = 0; stream.bgSettledSeq = 0;
    if (stream.askedFonts) this.host.browser?.responseBodies?.forgetFonts(stream.world);
    this.regions.retireStream(stream);
    stream.deflate?.close(); stream.deflate = null; this.css.release(stream.id);
    const drop = `globalThis.__charioxMirror2?.drop(${JSON.stringify(String(stream.id))})`;
    for (const world of [stream.world, ...[...stream.frames.values()].map(entry => entry.child)]) if (world) world.connection.send('Runtime.evaluate', { expression: drop, ...worldContext(world), returnByValue: true }, world.sessionId).catch(() => {});
  }
  stream(stream) {
    this.host.timing?.(`mirror2_subscribe ${this.service.streams.size}`, timestamp());
    Object.assign(stream, { wire: 2, issued: 0, resetAt: 0, chain: Promise.resolve(), resources: new Map(), bgFetchEpoch: 0, bgFetchActive: 0, bgSettledSeq: 0, attrSequence: new Map(), clickSequence: new Map(), tilesAt: 0, tileKeys: '', hasOpaque: false, scrollTilesPending: false, inkStills: new Set(), dormantInkStills: new Set(), fallback: null, frames: new Map(), frameSlots: new Map(), deferredFrames: new Map(), frameSlot: 0, movedAt: 0, scrollInputAt: 0, scrollDirY: 0, scrollDirX: 0, lastScrollPos: null, lastElementScrollPos: new Map(), scrollRebalancePending: false, scrollRebalanceDeferredSince: 0, offscreenRebalanceWaitUntil: 0, childDrainPending: false, childDrainDeferredSince: 0, fastMainDomSkipSince: 0, ownScrolls: new Map(), ownRootTarget: null, reconciledScrolls: new Map(), wheelNodes: new Set(), sentWheelNodes: new Set(), wheelEligible: new Set() });
    return stream;
  }
  // Closed shadow roots (owner decision: opaque regions): inspect only hosts
  // in this chunk before it can be published.
  async markClosedHosts(world, source) { return discoverClosedHosts(this, world, source); }
  // Registered Vault targets are marked by node identity in the observer's world.
  // Fields the kernel filled from the Vault, by node identity: top-level refs
  // are `backend:N`, child-frame refs `frame:<id>:<loader>:backend:N` (prefix).
  async protectTargets(world, tab, policy, prefix = '', patience) {
    const matching = policy.display_masked === false ? [] : policy.targets.filter(target =>
      target.kind === 'browser' && target.target_id === tab.target_id && typeof target.node_ref === 'string' &&
      !(prefix ? !target.node_ref.startsWith(prefix) : target.node_ref.startsWith('frame:') || target.document_id && target.document_id !== tab.document_id) &&
      /^backend:([1-9][0-9]*)$/.test(target.node_ref.slice(prefix.length))
    );
    if (!world.hasProtectedTargets && !matching.length) return;
    await this.evaluate(world, `${world.ref}.resetTargets()`, false, patience?.());
    world.hasProtectedTargets = false;
    for (const target of matching) {
      const match = /^backend:([1-9][0-9]*)$/.exec(target.node_ref.slice(prefix.length));
      try {
        const { object } = await world.connection.send('DOM.resolveNode', { backendNodeId: Number(match[1]), executionContextId: world.contextId }, world.sessionId);
        const marked = await world.connection.send('Runtime.callFunctionOn', { objectId: object.objectId, functionDeclaration: `function(){return ${world.ref}.protect.call(this,${JSON.stringify(target.value_hash ?? null)},${JSON.stringify(target.fill_revision ?? null)})}`, returnByValue: true }, world.sessionId, { timeoutMs: world.patience?.() });
        if (marked.exceptionDetails || marked.result?.value !== true) throw new Error('MP-11: protected target unavailable');
        world.hasProtectedTargets = true;
        await world.connection.send('Runtime.releaseObject', { objectId: object.objectId }, world.sessionId).catch(() => {});
      } catch (error) {
        if (/No node with given id|Could not find node/.test(error?.message ?? '')) continue; // departed node: no pixels
        throw error;
      }
    }
  }
  // A size refusal sends the viewer to its parked Tab display: unpark it now, so its first frame captures,
  // encodes and crosses the relay alongside the fallback packet, not a viewer display_park round trip later.
  unparkForFallback(tabId, scope) {
    for (const display of this.host.displays?.values?.() ?? []) {
      if (!display.tabDisplay || display.tab_id !== tabId || display.observed_by !== scope || !display.viewParked) continue;
      display.revealNext = true; display.revealedAt = performance.now(); // before the first picture is made
      display.park(false);
      this.host.cpuGovernor?.setParked?.(display.subscription_id, Boolean(display.parked));
      display.lastCreditAt = Date.now(); display.expires = Date.now() + 60_000;
      this.host.armDisplayExpiry?.(display);
      this.host.timing?.('mirror2_fallback_unpark', timestamp());
    }
  }
  /** BROWSER-UX-05: the first (reset) packet is built at registration, overlapping the viewer's round trip
   * for its first credit; that credit takes the packet in flight instead of starting one. */
  begin(stream, scope, generation, { known_sheets, known_fonts, await_navigation = false } = {}) {
    const firstCredit = () => this.next(stream, { subscription_id: stream.id, generation, after_sequence: 0, wait_ms: 0, _early: true, ...(known_sheets !== undefined ? { known_sheets } : {}), ...(known_fonts !== undefined ? { known_fonts } : {}) }, scope);
    let early;
    if (await_navigation && stream.initialDocument) {
      const startTab = this.host.tabs?.get(stream.tab_id);
      if (this.host.isUncommittedDeferredBlank?.(startTab)) {
        // Row 3011: buildLive waits for the deferred tab's real document to commit instead of falling through to about:blank after 250 ms.
        early = firstCredit();
      } else {
        early = (async () => {
          const tab = this.host.tabs?.get(stream.tab_id);
          const frameEntry = tab ? (this.host.browser?.pageFramesByTarget?.get(tab.target_id) ?? this.host.browser?.suspendedPageFrames?.get?.(tab.target_id)) : null;
          if (tab && (!frameEntry?.frame?.url || frameEntry.frame.url === 'about:blank') && typeof this.host.browser?.whenDocumentMoves === 'function') {
            const watch = this.host.browser.whenDocumentMoves(tab.target_id, stream.initialDocument);
            let timer;
            try { await Promise.race([watch.promise, new Promise(resolve => { timer = setTimeout(resolve, 250); })]); }
            finally { clearTimeout(timer); watch.cancel(); }
            const liveDoc = this.host.browser?.documentIdsByTarget?.get(tab.target_id);
            if (typeof liveDoc === 'string' && liveDoc) stream.initialDocument = liveDoc;
          }
          if (!this.service.streams.has(stream.id) || this.host.generation !== generation) return null;
          return firstCredit();
        })();
      }
    } else {
      early = firstCredit();
    }
    stream.early = early; stream.earlyPolicy = this.host.protection; stream.earlyLayout = this.layoutKey(stream.tab_id);
    early.catch(() => { if (stream.early === early) stream.early = null; });
  }
  // The copy built at registration names its own size: a page that grew since is followed by the next delta, not read again.
  earlyHolds(stream) { return stream.earlyPolicy === this.host.protection && (stream.earlyLayout === this.layoutKey(stream.tab_id) || this.followsLayout(stream, undefined, stream.earlyLayout)); }
  async next(stream, command, scope, { signal } = {}) {
    if (command.known_sheets !== undefined && (!Array.isArray(command.known_sheets) || command.known_sheets.length > 128 || command.known_sheets.some(digest => typeof digest !== 'string' || !/^[a-f0-9]{24}$/.test(digest)))) throw new Error('MP-11: invalid mirror sheet dictionary');
    // A viewer lists its retained sheets with a reset credit and again only when the list changes: a reset the kernel starts itself uses the last list.
    if (command.known_sheets !== undefined || command.after_sequence === 0) stream.knownSheets = command.known_sheets ?? [];
    // The same for the fonts it keeps across documents: a retained font is named, not sent again.
    if (command.known_fonts !== undefined && (!Array.isArray(command.known_fonts) || command.known_fonts.length > 128 || command.known_fonts.some(digest => typeof digest !== 'string' || !/^[a-f0-9]{24}$/.test(digest)))) throw new Error('MP-11: invalid mirror font dictionary');
    if (command.known_fonts !== undefined || command.after_sequence === 0) stream.knownFonts = new Set(command.known_fonts ?? []);
    if (command.wait_ms !== undefined && (!Number.isInteger(command.wait_ms) || command.wait_ms < 0 || command.wait_ms > MAX_WAIT_MS)) throw new Error('MP-11: invalid mirror wait');
    // Credits are answered in order; each packet's base is its predecessor.
    // A queued credit's wait starts when its predecessor is answered (expired
    // credits do not come back together: one heartbeat per wait), bounded from
    // its arrival so it never outlives the client's 8 s request timeout.
    // A credit replayed after a reconnect (same command id) gets its original
    // packet: running it again would issue a new sequence and leave a gap. The
    // viewer is back, so a still-waiting original stops its long poll now.
    const replayKey = typeof command.command_id === 'string' && command.command_id.length <= 128 ? command.command_id : null;
    const replayed = replayKey && stream.replies?.get(replayKey);
    if (replayed) { if (!replayed.done) this.hurry(stream); return replayed.run; }
    // Protocol 501: a resend credit (the viewer saw a gap, or a credit failed with its socket) wants the packet
    // after its base now: from history when it was issued (its reply lost), else once earlier long polls, which
    // it ends, have answered (a failed credit's orphan issues it), else it is an ordinary credit.
    if (command.flush !== undefined && command.flush !== true) throw new Error('MP-11: invalid mirror flush');
    if (command.flush && command.wait_ms !== 0) throw new Error('MP-11: invalid mirror flush wait');
    if (command.resend !== undefined && command.resend !== true) throw new Error('MP-11: invalid mirror resend');
    if (command.materialize !== undefined && command.materialize !== true) throw new Error('MP-11: invalid mirror materialize');
    if (command.materialize) {
      if (stream.world) await this.evaluate(stream.world, `${stream.world.ref}.flushAll()`).catch(() => {});
      this.hurry(stream);
    }
    const resend = command.resend === true && command.after_sequence > 0;
    // Row 2285: on protocol 1117+, phone kiosk viewers send left:false on visible polls and dark-screen flushes
    // and left:true on Home/lit-lock flushes; computers omit left on visible polls and flushes. Non-flush warm
    // polls carry left:true from both to keep hiddenAt, so only record viewer kind on flushes and non-warm polls.
    if (!command._early && (command.flush || command.left !== true)) {
      const isPhone = typeof command.left === 'boolean';
      stream.phone = isPhone;
      this.host.noteMirrorViewer?.(stream.tab_id, isPhone);
    }
    // A page that is seen again may ask for a reset or a resend first, again and again while its Tab is slow to answer: that
    // ends the hide like an ordinary question. A page that is still hidden marks its question with `left`.
    if ((resend || command.after_sequence === 0) && !command._early && !command.flush && command.left !== true && stream.hiddenAt !== undefined) this.noteAsked(stream);
    const lost = this.lost(stream, command, scope, resend);
    if (lost) return lost;
    // MP-11: a packet built before a protection change never reaches the viewer.
    if (stream.early && !this.earlyHolds(stream)) stream.early = null;
    if (!command._early && stream.early && command.after_sequence === 0 && command.resend === undefined) {
      const run = stream.early; stream.early = null;
      if (replayKey) { const entry = { run, done: false }; run.finally(() => { entry.done = true; }).catch(() => {}); (stream.replies ??= new Map()).set(replayKey, entry); }
      return run;
    }
    const arrival = Date.now(), wait = command.wait_ms ?? 0;
    command[ARRIVAL_ISSUED] = stream.issued ?? 0;
    // Track viewer acks at arrival so a parked credit wakes immediately once an in-flight
    // bulk packet is acknowledged, preventing multi-packet bufferbloat ahead of navigations/echoes.
    if (command.after_sequence > 0 && command.after_sequence <= (stream.issued ?? 0)) {
      const prevAcked = stream.acked ?? 0;
      const wasBulkBlocked = !this.bulkReady(stream);
      const wasResBlocked = !this.resourcesReady(stream);
      stream.acked = Math.max(prevAcked, command.after_sequence);
      this.pruneInflightBulk(stream);
      if ((wasBulkBlocked && this.bulkReady(stream)) || (wasResBlocked && this.resourcesReady(stream))) this.wake(stream);
    }
    // A reset credit (lost base) must not queue behind a waiting long poll.
    if (command.after_sequence === 0 || resend || command.flush) this.hurry(stream);
    if (command.flush) { this.endQueued(stream); this.noteHidden(stream, { left: command.left === true }); }
    const hurry = stream.hurry;
    // The credit's own clock starts here: waiting behind an earlier credit of the subscription spends it too.
    const hard = arrival + Math.min(wait + (this.busyMs ?? BUSY_RENDERER_MS) + (this.creditSlackMs ?? CREDIT_SLACK_MS), KERNEL_CONTROLLER_DEADLINE_MS - 1000);
    const build = () => resend && this.lost(stream, command, scope, true) || this.packet(stream, command, scope, signal, Math.min(arrival + 3 * wait, Date.now() + wait), hurry, hard);
    // A live resize can land while a packet is observed: that packet describes the old size. The viewer gets the
    // reset at the new size on this same credit instead of an error that retires its mirror mid-drag. A drag can
    // retire each replacement too, so keep observing until the credit's own deadline or cancellation.
    // A navigation that commits while the credit waits ends its document, not the subscription: the same credit
    // goes on with the new document (its preview or reset) instead of an error the viewer would answer by ending the subscription.
    const observe = async () => {
      for (;;) {
        try { return await build(); } catch (error) { if (!(LAYOUT_MOVED.test(error?.message ?? '') || error?.code === 'stale_document_reference') || signal?.aborted || Date.now() >= hard) throw error; }
      }
    };
    // Row 426: a region operation (a lease check, once per region video frame) waits on this chain. A plain credit with nothing
    // to send steps aside for it (no packet, no sequence spent) and queues again behind it; the viewer's own urgent credits
    // (reset, resend, flush) are answered as before.
    const plain = command.after_sequence > 0 && !resend && !command.flush;
    const place = { queued: true, givenBack: false, end: null };
    const step = () => {
      if (place.givenBack) return null;
      if (plain && stream.regionWaiting > 0 && Date.now() < arrival + wait) return Promise.reject(MIRROR_YIELD);
      place.queued = false;
      return observe();
    };
    const once = () => { const segment = stream.chain.then(step); stream.chain = segment.catch(() => {}); return segment; };
    const answered = (async () => { for (;;) { try { return await once(); } catch (error) { if (error !== MIRROR_YIELD) throw error; } } })();
    let run = answered;
    if (plain) {
      const queue = stream.queued ??= new Set(); queue.add(place);
      // A warm poll keeps the last flush's visibility. A slow viewer may
      // have only one request in flight even when the page is visible.
      if (command.left !== true) this.noteAsked(stream);
      const own = { wire: 2, sequence: command.after_sequence }; // the packet this viewer already has: nothing new, and no sequence spent
      run = Promise.race([answered, new Promise(resolve => { place.end = () => { place.givenBack = true; resolve(own); }; })]).finally(() => { queue.delete(place); });
    }
    if (replayKey) { const entry = { run, done: false }; run.finally(() => { entry.done = true; }).catch(() => {}); (stream.replies ??= new Map()).set(replayKey, entry); if (stream.replies.size > 8) stream.replies.delete(stream.replies.keys().next().value); }
    return run;
  }
  kept(stream, generation) {
    const stored = this.host.tabs?.get(stream.tab_id), world = stream.world, browser = this.host.browser;
    if (!stored || !world || generation !== this.host.generation || world.connection !== browser.connection || !world.connection.isOpen()) return null;
    const document = browser.documentIdsByTarget?.get(stored.target_id);
    return document === stored.document_id && world.frame?.loaderId === document && browser.sessionsByTarget?.get(stored.target_id) === world.sessionId ? { tab: { ...stored }, world } : null;
  }
  // Row 1905: a flush ends the waits of the credits before it, but a page that hangs answers none of them, and each keeps one
  // of the viewer connection's few places for up to 20 s. Those still queued behind the stuck one shortly after are given
  // back. That is an answer, not an error: an error would make the viewer give its copy up or ask again at once.
  endQueued(stream) {
    const before = [...stream.queued ?? []];
    if (!before.length) return;
    setTimeout(() => {
      for (const place of before) if (place.queued && stream.queued.has(place)) place.end();
    }, QUEUED_CREDIT_MS).unref?.();
  }
  // Row 1905 / 1826 / 2285: which copies a person sees. A plain flush (dark screen, lock+dark, or synchronize)
  // marks hiddenAt for credit fairness while keeping activeTarget watched (Row 1826, music goes on); a flush with
  // left:true (Home or lock with lit screen) immediately retires region leases and marks the stream left so even
  // activeTarget stops capture and silent tabs rest after 5 s.
  noteHidden(stream, { left = false } = {}) {
    stream.hiddenAt = this.hides = (this.hides ?? 0) + 1;
    if (left) stream.left = true;
    const tab = this.host.tabs?.get(stream.tab_id);
    if (left || !tab || tab.target_id !== this.host.activeTarget) {
      this.regions.retireStream(stream, 'stream_hidden');
    }
    this.host.noteMirrorHidden?.(stream.tab_id, stream);
  }
  noteAsked(stream) {
    stream.seen = true;
    if (stream.hiddenAt === undefined) return;
    stream.hiddenAt = undefined;
    stream.left = false;
    stream.frozenWake?.();
    void this.service.ensureRenderHold?.(stream);
    this.host.onMirrorStreamShown?.(stream.tab_id);
  }
  // Credits that arrived before this point stop waiting (their hurry count is older).
  hurry(stream) { stream.hurry = (stream.hurry ?? 0) + 1; return this.wake(stream); }
  wake(stream) {
    stream.frozenWake?.();
    stream.pushWake?.();
    const tab = this.host.tabs?.get(stream.tab_id);
    if (stream.world && (!tab || !this.isLeaving(tab, stream.world))) return this.evaluate(stream.world, `${stream.world.ref}.wake()`).catch(() => {});
  }
  async waitWhileFrozen(stream, targetId, waitMs, hurry, signal) {
    if (waitMs <= 0 || stream.disposed || stream.hurry !== hurry || signal?.aborted) return;
    await new Promise(resolve => {
      let settled = false;
      const done = () => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        signal?.removeEventListener('abort', done);
        if (stream.frozenWake === done) stream.frozenWake = null;
        resolve();
      };
      const timer = setTimeout(done, waitMs);
      signal?.addEventListener('abort', done, { once: true });
      stream.frozenWake = done;
      if (stream.disposed || stream.hurry !== hurry || signal?.aborted || stream.hiddenAt === undefined || !(this.host.frozenTargets?.has(targetId) || this.host.freezingTargets?.has(targetId))) done();
    });
  }

  // Overlap lightweight isolated-world setup and stylesheet prefetch with the navigation_preview round trip.
  // Do not run the heavy synchronous DOM snapshot before Chrome's first paint, or it blocks the renderer main
  // thread and delays the Tab display's first painted preview frame.
  prewarmNavigation(stream, tab, patience) {
    if (stream.prewarm?.documentId === tab.document_id) return;
    const docId = tab.document_id;
    const promise = (async () => {
      const world = await this.world(tab, stream, patience);
      if (world.cssFailed || stream.previewDocument !== docId) return null;
      await this.syncScriptFonts(world, tab);
      if (stream.previewDocument !== docId) return null;
      const policy = this.host.protection;
      await this.protectTargets(world, tab, maskPolicy(stream, policy), '', patience);
      if (stream.previewDocument !== docId) return null;
      this.prefetchSheets(world);
      return { world, documentId: docId };
    })().catch(() => null);
    stream.prewarm = { documentId: docId, promise };
  }
  // Overlap isolated-world creation and observer installation with the WAN RTT between
  // open() replying and mirror_subscribe arriving for a newly opened foreground Tab.
  prewarmOpen(tab) {
    if (!tab?.target_id || !tab?.document_id) return;
    const browser = this.host.browser;
    if (!browser) return;
    void (async () => {
      const cached = browser.currentPageFrame?.(tab.target_id);
      const { connection, sessionId } = cached ?? await browser.resolvePageTarget(tab.target_id);
      const frame = cached?.frame ?? (await connection.send('Page.getFrameTree', {}, sessionId))?.frameTree?.frame;
      if (!frame || frame.loaderId !== tab.document_id) return;
      const world = await browser.ensureFocusWorld(connection, sessionId, tab.target_id, frame);
      if (!world?.contextId || world.mirror2Installed) return;
      const installed = await connection.send('Runtime.evaluate', { expression: `typeof globalThis.__charioxMirror2?.get === "function" || ${mirror2ObserverExpression()}`, ...worldContext(world), returnByValue: true }, sessionId);
      if (!installed.exceptionDetails && installed.result?.value === true) world.mirror2Installed = true;
    })().catch(() => {});
  }
  // The viewer keeps its native preview of a document until the DOM mirror can be built. This reset only says "still preparing".
  previewPacket(stream, command, scope, tabId, documentId, started, url = undefined) {
    if (this.service.require(command.subscription_id, scope, command.generation) !== stream || this.host.generation !== command.generation) throw new Error('MP-11: stale mirror subscription');
    const sequence = ++stream.issued;
    stream.resetAt = sequence + 1; // old page epochs can no longer dispatch
    const packetUrl = mirrorPacketUrl(url);
    const packet = { wire: 2, subscription_id: command.subscription_id, tab_id: tabId, generation: command.generation,
      document_id: documentId, ...(packetUrl ? { url: packetUrl } : {}), sequence, base_sequence: null, reset: true, fallback: 'navigation_preview',
      snapshot_complete: false, css_width: this.host.pageSize(tabId).width, css_height: this.host.pageSize(tabId).height, device_scale_factor: this.host.scales.get(tabId) ?? 1,
      scroll: [0, 0], focused: null, focus_visible: false, selection: null, page_wheel: false, media_playing: false, resources: [], tiles: [] };
    this.remember(stream, sequence, packet, true);
    this.host.timing?.('mirror2_navigation_preview', started);
    return packet;
  }
  // A renderer that stays busy past the bounded wait is not an observer verdict: while a native preview covers the document
  // the viewer is told to keep waiting (the credit stays on this subscription) instead of being sent to a video fallback.
  async packet(stream, command, scope, signal, deadline, hurry, hard) {
    const hardDeadline = hard ?? (deadline ?? Date.now()) + (this.busyMs ?? BUSY_RENDERER_MS) + (this.creditSlackMs ?? CREDIT_SLACK_MS);
    try { return await this.withinDeadline(stream, signal, hardDeadline, async limit => { await stream.abandoned; return this.build(stream, command, scope, limit, deadline, hurry, hardDeadline); }); }
    catch (error) {
      if (error?.code !== 'browser_cdp_timeout' || !stream.navigationPreview || !stream.previewDocument || stream.previewDocument === stream.document_id) throw error;
      // Prefer a newer committed URL only for the same preview loader; never substitute an older
      // unreconciled Tab URL or an unrelated later navigation's URL.
      const storedTab = this.host.tabs?.get(stream.tab_id);
      const committedFrame = storedTab?.target_id ? this.host.browser?.pageFramesByTarget?.get(storedTab.target_id) : null;
      const matchedUrl = (committedFrame?.loaderId === stream.previewDocument && committedFrame.url)
        || (storedTab?.document_id === stream.previewDocument && storedTab.url)
        || stream.previewUrl;
      const boundUrl = mirrorPacketUrl(matchedUrl);
      if (boundUrl) stream.previewUrl = boundUrl;
      return this.previewPacket(stream, command, scope, stream.tab_id, stream.previewDocument, timestamp(), boundUrl);
    } finally { if (stream.world) stream.world.patience = null; }
  }
  // A credit that outlasts its deadline ends as a busy renderer; the abandoned build stops at its next checkpoint
  // (it may still hold a renderer call) and issues nothing, so the next credit rebuilds once it has settled.
  async withinDeadline(stream, signal, end, run) {
    if (stream.disposed) throw new Error('MP-11: stale or foreign mirror');
    const limit = new AbortController(), ms = Math.max(0, end - Date.now());
    const disposeCtrl = stream.disposeAbort ??= new AbortController();
    let timer, onDisposed;
    const disposed = new Promise((_, reject) => {
      onDisposed = () => { limit.abort(); reject(new Error('MP-11: stale or foreign mirror')); };
      if (disposeCtrl.signal.aborted || stream.disposed) onDisposed();
      else disposeCtrl.signal.addEventListener('abort', onDisposed, { once: true });
    });
    const expired = new Promise((_, reject) => { timer = setTimeout(() => { limit.abort(); reject(Object.assign(new Error(`browser CDP method credit timed out after ${ms}ms`), { code: 'browser_cdp_timeout' })); }, ms); });
    const running = run(signal ? AbortSignal.any([signal, limit.signal, disposeCtrl.signal]) : AbortSignal.any([limit.signal, disposeCtrl.signal]));
    running.catch(() => {});
    try { return await Promise.race([running, expired, disposed]); }
    catch (error) {
      if (limit.signal.aborted && !signal?.aborted && !stream.disposed) {
        stream.resetAt = Math.max(stream.resetAt ?? 0, stream.issued + 1);
        // The abandoned build may still commit an awaited read to the stream: the next credit builds after it settled.
        const settled = running.then(() => {}, () => {}).then(() => { if (stream.abandoned === settled) stream.abandoned = null; });
        stream.abandoned = settled;
      }
      throw error;
    }
    finally { clearTimeout(timer); if (onDisposed) disposeCtrl.signal.removeEventListener('abort', onDisposed); }
  }
  async build(stream, command, scope, signal, deadline = Date.now(), hurry = stream.hurry, hard = Date.now() + (this.deferredCommitWaitMs ?? this.busyMs ?? BUSY_RENDERER_MS)) {
    this.service.require(command.subscription_id, scope, command.generation);
    // Row 1484: never poke a frozen/freezing renderer over CDP. Resting/flush/resend credits on a
    // hidden frozen stream answer or park without CDP; any credit that must read the DOM wakes first.
    const storedTab = this.host.tabs?.get(stream.tab_id);
    const isFrozenOrFreezing = () => Boolean(storedTab && (this.host.frozenTargets?.has(storedTab.target_id) || this.host.freezingTargets?.has(storedTab.target_id)));
    if (isFrozenOrFreezing()) {
      if (stream.hiddenAt !== undefined && command.after_sequence > 0) {
        if (command.flush) return { wire: 2, sequence: command.after_sequence };
        await this.waitWhileFrozen(stream, storedTab.target_id, Math.max(0, deadline - Date.now()), hurry, signal);
        assertNotCancelled(signal);
        if (isFrozenOrFreezing() && stream.hiddenAt !== undefined) {
          return { wire: 2, sequence: command.after_sequence };
        }
      }
      if (isFrozenOrFreezing()) {
        const wake = stream.hiddenAt === undefined ? (this.host.wakeForViewer ?? this.host.wakeTarget) : this.host.wakeTarget;
        await wake?.call(this.host, storedTab.target_id);
        assertNotCancelled(signal);
      }
    }
    let finishCdp;
    const cdpDone = new Promise(resolve => { finishCdp = resolve; });
    stream.cdpInFlight = cdpDone;
    try {
      return await this.buildLive(stream, command, scope, signal, deadline, hurry, hard);
    } catch (error) {
      if (error !== MIRROR_YIELD) this.creditFailed(stream);
      throw error;
    } finally {
      if (stream.cdpInFlight === cdpDone) stream.cdpInFlight = null;
      finishCdp();
    }
  }
  async waitForDeferredBlankCommit(stream, tab, signal, hard = Date.now() + (this.deferredCommitWaitMs ?? this.busyMs ?? BUSY_RENDERER_MS)) {
    const browser = this.host.browser;
    let current = tab;
    while (this.host.isUncommittedDeferredBlank?.(current)) {
      const disposeCtrl = stream.disposeAbort ??= new AbortController();
      if (stream.disposed || disposeCtrl.signal.aborted || this.service.streams.get(stream.id) !== stream) {
        throw new Error('MP-11: stale or foreign mirror');
      }
      assertNotCancelled(signal);
      const remaining = Math.max(0, hard - Date.now());
      if (remaining <= 0) {
        throw Object.assign(new Error('deferred restored tab is still loading'), { code: 'browser_cdp_timeout' });
      }
      const deferred = this.host.deferredRestoreTabs?.get(current.tab_id);
      const blankDoc = deferred?.blankDocId ?? browser?.documentIdsByTarget?.get?.(current.target_id) ?? current.document_id;
      if (typeof browser?.whenDocumentMoves !== 'function' || !blankDoc) {
        throw Object.assign(new Error('deferred restored tab is still loading'), { code: 'browser_cdp_timeout' });
      }
      const watch = browser.whenDocumentMoves(current.target_id, blankDoc);
      let timer, onAbort, onDisposed;
      const races = [
        watch.promise,
        new Promise((_, reject) => {
          timer = setTimeout(() => reject(Object.assign(new Error('deferred restored tab is still loading'), { code: 'browser_cdp_timeout' })), remaining);
        }),
        new Promise((_, reject) => {
          onDisposed = () => reject(new Error('MP-11: stale or foreign mirror'));
          if (disposeCtrl.signal.aborted || stream.disposed) onDisposed();
          else disposeCtrl.signal.addEventListener('abort', onDisposed, { once: true });
        }),
      ];
      if (signal) {
        races.push(new Promise((_, reject) => {
          onAbort = () => reject(stream.disposed || disposeCtrl.signal.aborted
            ? new Error('MP-11: stale or foreign mirror')
            : Object.assign(new Error('deferred restored tab is still loading'), { code: 'browser_cdp_timeout' }));
          if (signal.aborted) onAbort();
          else signal.addEventListener('abort', onAbort, { once: true });
        }));
      }
      try {
        await Promise.race(races);
      } finally {
        clearTimeout(timer);
        watch.cancel();
        if (onDisposed) disposeCtrl.signal.removeEventListener('abort', onDisposed);
        if (onAbort) signal?.removeEventListener('abort', onAbort);
      }
      if (stream.disposed || disposeCtrl.signal.aborted || this.service.streams.get(stream.id) !== stream) {
        throw new Error('MP-11: stale or foreign mirror');
      }
      assertNotCancelled(signal);
      current = await (this.host.mirrorTarget ?? this.host.displayTarget).call(this.host, { tab_id: stream.tab_id, generation: this.host.generation });
    }
    return current;
  }
  async buildLive(stream, command, scope, signal, deadline = Date.now(), hurry = stream.hurry, hard = Date.now() + (this.deferredCommitWaitMs ?? this.busyMs ?? BUSY_RENDERER_MS)) {
    const started = timestamp(); let stage = started;
    const mark = name => { this.host.timing?.(`mirror2_${name}`, stage); stage = timestamp(); };
    const busyMs = this.busyMs ?? BUSY_RENDERER_MS, patience = () => Math.max(Math.min(1000, busyMs), busyMs - (timestamp() - started));
    const delta = () => Math.max(1000, Math.min(busyMs, CREDIT_PATIENCE_MS) - (timestamp() - started));
    const assertLiveStream = () => {
      if (stream.disposed || this.service.streams.get(command.subscription_id) !== stream) throw new Error('MP-11: stale or foreign mirror');
    };
    if (stream.hiddenAt === undefined && !stream.releaseRender) {
      await this.service.ensureRenderHold?.(stream);
      assertNotCancelled(signal);
    }
    // MP-08/MP-10: between packets the page session's navigation events keep the document current, so an
    // unchanged document reuses its world without renderer round trips (a busy page answers those only after
    // its task, holding the next long poll and its echo behind it). Anything else resolves afresh.
    let kept = this.kept(stream, command.generation);
    let tab = kept?.tab ?? await (this.host.mirrorTarget ?? this.host.displayTarget).call(this.host, { tab_id: stream.tab_id, generation: command.generation });
    assertNotCancelled(signal);
    if (this.host.isUncommittedDeferredBlank?.(tab)) {
      kept = null;
      tab = await this.waitForDeferredBlankCommit(stream, tab, signal, hard);
      if (stream.initialDocument && !stream.document_id && tab.document_id && tab.document_id !== stream.initialDocument) {
        stream.initialDocument = tab.document_id;
      }
    }
    // MP-08/MP-10/MP-11: negotiate native preview before any observer/CSS work.
    // It is an ordinary protected display, never a raster in the mirror packet.
    const previousDocument = stream.document_id ?? stream.initialDocument;
    if (stream.navigationPreview && previousDocument && stream.previewDocument !== tab.document_id && previousDocument !== tab.document_id) {
      stream.previewDocument = tab.document_id;
      stream.previewUrl = mirrorPacketUrl(tab.url);
      this.regions.retireStream(stream);
      this.prewarmNavigation(stream, tab, patience);
      return this.previewPacket(stream, command, scope, tab.tab_id, tab.document_id, started, stream.previewUrl);
    }
    // MP-08/MP-10: native preview and mirror preparation run concurrently.
    // An optional producer that never starts must not delay the usable mirror.
    const browser = this.host.browser;
    let prewarmed = null;
    if (!kept && stream.prewarm?.documentId === tab.document_id) {
      const pending = stream.prewarm;
      const got = await pending.promise;
      if (stream.prewarm === pending) stream.prewarm = null;
      if (got && got.documentId === tab.document_id && got.world.connection === browser.connection && got.world.connection.isOpen?.() !== false && got.world.frame?.loaderId === tab.document_id && (!browser.sessionsByTarget || browser.sessionsByTarget.get(tab.target_id) === got.world.sessionId)) prewarmed = got.world;
    } else if (stream.prewarm && stream.prewarm.documentId !== tab.document_id) {
      stream.prewarm = null;
    }
    const world = kept?.world ?? prewarmed ?? await this.world(tab, stream, patience), policy = this.host.protection;
    stream.world = world;
    this.ensureResponseBodyWake();
    if (world.cssFailed) throw new Error('MP-11: mirror CSS observation unavailable');
    mark('world');
    const after = command.after_sequence;
    // The viewer's credits name what it applied: resource completion counts only once acknowledged.
    if (after > 0 && after <= stream.issued) stream.acked = Math.max(stream.acked ?? 0, after);
    // Bytes the viewer acknowledged are kept by it for the document's lifetime: the kernel drops its copy.
    // A provisional resource keeps its URL until its final response settles so it can replace the preview.
    if (stream.acked > (stream.prunedAt ?? 0)) { stream.prunedAt = stream.acked; for (const entry of stream.resources.values()) if (entry.sent && entry.sentAt <= stream.acked && entry.resource) { entry.resource = entry.preview = null; if (!entry.provisional) entry.url = ''; } }
    // A viewer whose base predates the newest reset has that reset on its way (a large one crossing a slow link
    // while small credits are answered): a second reset only queues behind it (r47: a 420 KB reset storm).
    // `behind` counts only packets issued before this credit arrived: the ones issued while it queued (up to seconds on a quiet
    // page with the viewer's eight credits in flight) answered earlier credits and say nothing about this viewer (row 426 F3).
    // Row 527: credits can arrive out of order (one sent before others reaches the kernel after them), so a viewer is
    // behind only when the newest base it acknowledged in any credit is: a late credit's older base resets nothing.
    const layoutKey = this.layoutKey(tab.tab_id), base = Math.max(after, stream.acked ?? 0);
    // Pipelined credits sent before the viewer saw a size-budget fallback must not trigger
    // mirror2_reset fallback storms (re-snapshotting and blasting tile PNGs onto the shared socket).
    const staleBudgetFallback = (stream.fallback === 'byte_budget' || stream.fallback === 'node_budget')
      && after > 0 && after < stream.issued && stream.document_id === tab.document_id && stream.policy === policy;
    // Protocol 1015 (`layout_delta`): the viewer re-lays out its own copy at the new size at once, so a complete snapshot
    // follows a new page size by an ordinary delta (the size in its header, the page's own reaction as ops), not a reset.
    const resetReason = staleBudgetFallback ? null : after === 0 ? 'client' : after > stream.issued ? 'ahead' : base < (command[ARRIVAL_ISSUED] ?? stream.issued) - 8 && base >= stream.resetAt ? 'behind' : stream.document_id !== tab.document_id ? 'document' : stream.policy !== policy ? 'policy' : (stream.layoutKey ?? layoutKey) !== layoutKey && !this.followsLayout(stream) ? 'layout' : stream.resetAt > stream.issued ? 'snapshot' : stream.fallback !== null ? 'fallback' : null;
    let reset = staleBudgetFallback || resetReason !== null;
    // A snapshot waits for a busy renderer in every call it makes (the viewer's reset has 30 s). Any other credit waits
    // somewhat longer than the default, but answers before the viewer's own 8 s request timeout.
    world.patience = reset ? patience : delta;
    if (resetReason !== null) this.host.timing?.(`mirror2_reset ${resetReason}`, started);
    // The hold follows the document transition itself: a credit that also resets (a resynchronizing viewer)
    // still keeps the previous page. A new subscription has no previous page to keep.
    // When a live native preview covers this document, yield briefly until FCP so snapshot() does not block
    // Chrome's first paint on the renderer main thread or contend with the preview's initial keyframe.
    const hasPreview = this.host.compositors?.has?.(tab.tab_id) || [...(this.host.displays?.values?.() ?? [])].some(d => d.tab_id === tab.tab_id && d.tabDisplay);
    const previewHold = stream.previewDocument === tab.document_id && stream.document_id && stream.document_id !== tab.document_id && hasPreview;
    if (!staleBudgetFallback && (previewHold || stream.previewDocument !== tab.document_id && (stream.document_id && stream.document_id !== tab.document_id || !stream.document_id && world.holdInitialPaint))) {
      const budget = previewHold ? PREVIEW_PAINT_HOLD_MS : PAINT_HOLD_MS;
      await this.evaluate(world, paintHoldExpression(Math.max(0, budget - (world.navigatedAt ? timestamp() - world.navigatedAt : 0))), true).catch(() => {});
      mark('paint_hold');
      assertNotCancelled(signal);
    }
    // Recent input guards its echo in the document it targeted: a followed link's click must not hold the new page's bytes.
    if (stream.document_id !== tab.document_id) {
      if (stream.inputTileWakeTimer) { clearTimeout(stream.inputTileWakeTimer); stream.inputTileWakeTimer = null; }
      if (stream.responseWakeTimer) { clearTimeout(stream.responseWakeTimer); stream.responseWakeTimer = null; }
      stream.responseSettledSeq = 0;
      this.cancelPostScrollRehover(stream);
      // Observer copy numbers start at a random value in each document.
      stream.snapshotCopy = undefined;
      stream.copies = []; stream.acked = 0; stream.prunedAt = 0; stream.bulkSeq = 0; stream.inflightBulk?.clear(); stream.ackTimed?.clear(); stream.resources.clear(); stream.bgFetchEpoch = (stream.bgFetchEpoch ?? 0) + 1; stream.bgFetchActive = 0; stream.bgSettledSeq = 0; stream.attrSequence.clear(); stream.shadowHostAttrSequence?.clear(); stream.clickSequence?.clear(); stream.ownScrolls.clear(); stream.ownRootTarget = null; stream.reconciledScrolls?.clear(); stream.tilesAt = 0; stream.tilesInputAt = 0; stream.tilesDirtyAt = 0; stream.opaqueCount = 0; stream.loadedCount = -1; stream.inputAt = 0; stream.scrollInputAt = 0;
      stream.pageWheel = false; stream.wheelNodes = new Set(); stream.sentWheelNodes = new Set(); stream.wheelEligible = new Set();
      stream.scrollEpoch = 0; stream.nearStamp = null; stream.shownStamp = null; stream.pageScroll = undefined;
      stream.hasOpaque = false; stream.scrollTilesPending = false; stream.inkStills = new Set(); stream.dormantInkStills = new Set(); stream.videoReadyGen = 0; stream.videoStills = new Set(); stream.unreadableStills = new Map();
      stream.deferredFrames?.clear(); stream.scrollDirY = 0; stream.scrollDirX = 0; stream.lastScrollPos = null; stream.lastElementScrollPos?.clear(); stream.scrollRebalancePending = false; stream.scrollRebalanceDeferredSince = 0; stream.offscreenRebalanceWaitUntil = 0; stream.childDrainPending = false; stream.childDrainDeferredSince = 0; stream.fastMainDomSkipSince = 0;
      stream.pushedDeltas = this.pushedSince(world, stream, tab.document_id); stream.leavingNeedsResync = false; stream.leavingBoxes = new Map(); stream.nodeParents = new Map(); stream.maskedNodes = new Set(); stream.lastFocused = null; stream.hoverScrollEpoch = 0; stream.lastPointer = null;
    }
    // Rebased ids/keys bound the frame slot; a long session re-snapshots instead.
    if (stream.frameSlot >= 900) reset = true;
    // Frame slots restart with a snapshot, so rebased child keys are re-learned.
    // A slice in flight may be lost with the base: a partial resource restarts.
    let source, fallback = null;
    // Row 426: an ordinary credit (not the viewer's reset, resend or flush) can step aside for a waiting region operation.
    const yieldable = command.after_sequence > 0 && command.resend !== true && !command.flush; let yielded = false;
    const moved = () => { const live = this.host.browser.documentIdsByTarget?.get(tab.target_id); return !!live && live !== tab.document_id; };
    // Ordered navigation events retire this credit before any old-world retry.
    // A renderer query here would queue behind the newly loading document.
    const assertDocument = () => {
      if (this.host.browser !== browser || world.connection.isOpen?.() === false ||
          'connection' in browser && browser.connection !== world.connection ||
          browser.sessionsByTarget && browser.sessionsByTarget.get(tab.target_id) !== world.sessionId || moved())
        throw new BrowserActionError('stale_document_reference', 'browser mirror document retired');
    };
    const drain = () => {
      const holdContinuation = !this.bulkReady(stream) || this.sheetsDue(stream) || this.inputBurst(stream);
      const args = command.flush ? `${holdContinuation},true` : holdContinuation ? 'true' : '';
      const known = stream.pushedDeltas?.length ?? 0, handed = stream.handed === true;
      stream.handed = true; // until the answer says that nothing was taken
      const delta = this.evaluate(world, `${world.ref}.drain(${args})`, false, undefined, true);
      this.askBehindRead(stream, world);
      return delta.then(answer => this.received(stream, answer, known, handed));
    };
    const waitDrain = async (moveWatch, args) => {
      const handed = stream.handed === true; stream.handed = true;
      const polled = this.evaluate(world, `${world.ref}.waitDrain(${args})`, true);
      const drained = moveWatch ? await Promise.race([polled, moveWatch.promise.then(() => MOVED)]) : await polled;
      // The old document's poll may answer late (its page outlives the commit): the commit ends this credit now.
      if (drained === MOVED) { polled.catch(() => {}); assertDocument(); return drained; }
      return this.received(stream, drained, 0, handed);
    };
    const read = async (moveWatch = null) => {
      assertDocument();
      await this.syncScriptFonts(world, tab);
      if (reset) {
        this.forgetAsked(world);
        // A snapshot may reuse local ids. Refuse old inputs/region leases
        // before touching the observer, including resyncs found during drain.
        // If cancelled, resetAt > issued forces the next credit to rebuild.
        stream.resetAt = stream.issued + 1;
        stream.pushedDeltas = this.pushedSince(world, stream, tab.document_id); stream.leavingNeedsResync = false;
        const keptPushes = new Set(stream.pushedDeltas);
        stream.ownScrolls.clear(); stream.ownRootTarget = null; stream.reconciledScrolls?.clear(); stream.frames.clear(); stream.frameSlots.clear(); stream.frameSlot = 0; stream.pageScroll = undefined;
        for (const [key, entry] of stream.resources) if (entry.slot) stream.resources.delete(key); else if (!entry.sent || entry.sentAt > (stream.acked ?? 0)) { entry.sent = false; entry.offset = 0; }
        if (world.snapshotPending?.policy !== policy) await this.protectTargets(world, tab, maskPolicy(stream, policy), '', patience);
        // Row 342 F3: the document's loaded stylesheets start reading now, alongside the snapshot that names them.
        this.prefetchSheets(world);
        const snapshotAt = timestamp();
        let snap = await this.snapshotOnce(world, policy, patience, stream.knownSheets ?? [], this.snapshotOptions(stream, world));
        this.host.timing?.('mirror2_snapshot', snapshotAt);
        if (snap.resync) return snap;
        // Wait briefly (at most once per document) when render-blocking <link rel="stylesheet"> elements have not
        // loaded yet so the viewer never paints unstyled DOM and triggers a FOUC layout shift once CSS arrives.
        if (snap.blocking_sheets && !command.flush && stream.waitedBlockingSheetsFor !== tab.document_id) {
          stream.waitedBlockingSheetsFor = tab.document_id;
          const waitMs = Math.min(1500, Math.max(0, Math.floor(patience() - 500)));
          if (waitMs > 0) {
            const waited = this.evaluate(world, `${world.ref}.waitBlockingSheets(${waitMs})`, true, waitMs + 1000).catch(() => false);
            const ready = moveWatch ? await Promise.race([waited, moveWatch.promise.then(() => MOVED)]) : await waited;
            if (ready === MOVED) { waited.catch(() => {}); assertDocument(); }
            assertNotCancelled(signal);
            assertDocument();
            // Always re-snapshot after waiting (both on load and on budget expiry) so we never ship a stale
            // pre-wait snapshot or stale snapshot_viewport_complete:false once BLOCKING_SHEET_HOLD_MS has elapsed.
            world.sheetReads = null;
            this.prefetchSheets(world);
            snap = await this.snapshotOnce(world, policy, patience, stream.knownSheets ?? [], this.snapshotOptions(stream, world));
            if (snap.resync) return snap;
          }
        }
        // Wait briefly (at most once per document) when a loaded stylesheet still has pending @import
        // sub-sheets so the viewer does not paint unstyled layout and shift once imported CSS arrives.
        if (snap.pending_imports && !command.flush && stream.waitedPendingImportsFor !== tab.document_id) {
          stream.waitedPendingImportsFor = tab.document_id;
          const waitMs = Math.min(1500, Math.max(0, Math.floor(patience() - 500)));
          if (waitMs > 0) {
            const waited = this.evaluate(world, `${world.ref}.waitPendingImports(${waitMs})`, true, waitMs + 1000).catch(() => false);
            const ready = moveWatch ? await Promise.race([waited, moveWatch.promise.then(() => MOVED)]) : await waited;
            if (ready === MOVED) { waited.catch(() => {}); assertDocument(); }
            assertNotCancelled(signal);
            assertDocument();
            world.sheetReads = null;
            this.prefetchSheets(world);
            snap = await this.snapshotOnce(world, policy, patience, stream.knownSheets ?? [], this.snapshotOptions(stream, world));
            if (snap.resync) return snap;
          }
        }
        this.recordLeavingGeometry(stream, true, snap);
        stream.snapshotCopy = snap.copy;
        if (stream.pushedDeltas?.length) {
          stream.pushedDeltas = stream.pushedDeltas.filter(entry => !Number.isInteger(entry.copy) || entry.copy >= snap.copy);
          for (const entry of stream.pushedDeltas) if (keptPushes.has(entry)) this.lateChange(stream, 'kept_snapshot');
        }
        // Who takes the wheel is asked now and reaches the viewer with this copy or right after it: the copy does not wait for it.
        this.askWheelBackground(stream, world, true);
        // The sheets and the closed roots with the child frames do not depend on each other: they overlap, as they cost the page's
        // main thread and the CDP round trips in turn (a page full of custom elements took 0.5 s to inspect before its sheets began).
        const sheetsAt = timestamp();
        stream.deliveredSheets = new Map();
        const sheetsDone = this.sheetOps(world, snap.sheets, true, true, stream.deliveredSheets).then(ops => { this.host.timing?.('mirror2_sheets', sheetsAt); return ops; });
        const framesDone = (async () => {
          await this.markClosedHosts(world, snap);
          await this.resolveLossyAdopted(world, snap);
          const framesAt = timestamp();
          // Cross-origin frames: child DOM under the owner, or an opaque region.
          stream.deferredFrames?.clear();
          if (Array.isArray(snap.scroll) && snap.scroll.length === 2) stream.lastScrollPos = [Number(snap.scroll[0]) || 0, Number(snap.scroll[1]) || 0];
          const frames = await this.frames.attach(world, stream, snap.nodes.filter(r => r.foreign).map(r => r.id), maskPolicy(stream, policy), tab);
          this.host.timing?.('mirror2_frames', framesAt);
          return frames;
        })();
        const [sheetOps, frames] = await Promise.all([sheetsDone, framesDone]);
        // A pruned sheet's full text follows on a quiet packet; a viewer that retains it gets it by reference now.
        const known = new Set(stream.knownSheets ?? []);
        stream.deferredSheets = [];
        for (const op of sheetOps) if (op.full) { if (known.has(sheetDigest(op.full))) op.css = op.full; else stream.deferredSheets.push({ op: 'css', id: op.id, css: op.full, prunedFull: true }); delete op.full; }
        // Deliver smaller pruned component stylesheets ahead of huge bundles so hydrated subtrees are styled first.
        stream.deferredSheets.sort((a, b) => a.css.length - b.css.length);
        stream.deferredAt = Date.now(); stream.fullPending = snap.full_pending ?? 0;
        // T1: a reset (recovery, layout) can be the first to see a retitled page: it wakes a parked state read as a drain does.
        if (typeof snap.title === 'string' && stream.title !== undefined && snap.title !== stream.title) this.host.stateSignal?.notify();
        stream.title = snap.title;
        this.opaque(snap.nodes, frames.opaque);
        return this.frames.project(stream, { ...snap, sheets: [], nodes: [...snap.nodes, ...frames.records], ops: this.viewerOps(stream, [...(snap.ops ?? []), ...frames.ops, ...(frames.sheetOps ?? []), ...sheetOps]), resources: [...snap.resources, ...(frames.resources ?? [])] });
      }
      if (stream.leavingNeedsResync) { stream.leavingNeedsResync = false; stream.pushedDeltas = []; return { resync: 'leaving_resync' }; }
      return processDelta(await drain());
    };
    const processDelta = async delta => {
      assertDocument();
      this.recordLeavingGeometry(stream, false, delta);
      // T1: Chrome reports no target change when a page retitles itself; the drain sees it, so a parked state read wakes.
      if (typeof delta.title === 'string') { if (stream.title !== undefined && delta.title !== stream.title) this.host.stateSignal?.notify(); stream.title = delta.title; }
      await this.keepFullSheets(stream, world, delta);
      // New/upgraded custom hosts trigger trusted discovery before their final projection. Steady-state credits add no round trip.
      if (delta.closed_candidates && await this.markClosedHosts(world, delta)) {
        const more = await drain();
        await this.keepFullSheets(stream, world, more);
        delta = this.merge(delta, more);
      }
      if (await this.syncScriptFonts(world, tab)) {
        const more = await drain();
        await this.keepFullSheets(stream, world, more);
        delta = this.merge(delta, more);
      }
      if (delta.lossy_roots?.length) await this.resolveLossyAdopted(world, delta);
      if (delta.resync) { this.host.timing?.(`mirror2_reset drain_${delta.resync}`, started); return delta; }
      const holdBulk = !this.bulkReady(stream) || this.sheetsDue(stream) || this.inputBurst(stream);
      const ops = [], resources = [...delta.resources], childSheets = [...(delta.childSheets ?? [])];
      const scrollKey = JSON.stringify(delta.scroll);
      let scrolled = false;
      if (scrollKey !== stream.pageScroll) {
        // The first position after a snapshot is not a scroll: it must not leave below-the-fold tiles pending
        // or tear down active direct region leases when the scroll position matches the snapshot.
        const previous = stream.pageScroll ?? (stream.sentScroll ? JSON.stringify(stream.sentScroll) : undefined);
        scrolled = previous !== undefined && scrollKey !== previous;
        stream.pageScroll = scrollKey;
        this.noteScrollDirection(stream, delta.scroll);
        const reconciledAt = stream.reconciledScrolls?.get(scrollKey);
        if (scrolled && !(stream.scrollToInFlight > 0) && !(typeof reconciledAt === 'number' && Date.now() - reconciledAt < 500)) {
          stream.hoverScrollEpoch = (stream.hoverScrollEpoch ?? 0) + 1;
          stream.movedAt = Date.now();
          if (stream.hasOpaque) stream.scrollTilesPending = true;
          this.regions?.endDirectLeases?.(stream);
        }
      }
      let deferredNewFrames = false;
      for (const op of delta.ops) {
        if (op.op === 'scroll') {
          stream.scrollEpoch = (stream.scrollEpoch ?? 0) + 1;
          if (stream.deferredFrames?.size > 0) {
            this.noteElementScrollDirection(stream, op.id, op.scroll);
            stream.scrollRebalancePending = true;
          }
          if (stream.ownScrolls.get(op.id) === JSON.stringify(op.scroll)) continue; // this viewer's own scroll
          stream.hoverScrollEpoch = (stream.hoverScrollEpoch ?? 0) + 1;
          if (stream.hasOpaque) { stream.movedAt = Date.now(); stream.scrollTilesPending = true; }
        }
        if (op.op === 'children') {
          const foreignNodes = (op.nodes ?? []).filter(r => r?.foreign);
          if (foreignNodes.length) {
            for (const r of foreignNodes) {
              delete r.foreign;
              (stream.deferredFrames ??= new Map()).set(r.id, { hostSlot: 0, depth: 1, parent: r.parent ?? op.id, pendingPublish: true });
            }
            stream.scrollRebalancePending = true;
            deferredNewFrames = true;
          }
          ops.push(op);
        } else ops.push(op);
      }
      if (stream.deferredFrames?.size > 0) {
        const reparented = new Set();
        for (const op of delta.ops) {
          if (op.op !== 'children') continue;
          for (const n of op.nodes ?? []) if (n?.id && stream.deferredFrames.has(n.id)) reparented.add(n.id);
        }
        for (const op of delta.ops) {
          if (op.op !== 'children') continue;
          const kept = new Set(op.children ?? []);
          for (const [owner, meta] of [...stream.deferredFrames.entries()]) {
            if (meta?.parent === op.id && !kept.has(owner) && !reparented.has(owner)) stream.deferredFrames.delete(owner);
          }
        }
        if (stream.deferredFrames.size > 0 && this.hasTileRevealDelta(ops, delta.sheets)) {
          stream.scrollRebalancePending = true;
          stream.offscreenRebalanceWaitUntil = 0;
        }
      }
      const hasMainDomOps = ops.some(op => op.op !== 'fonts' && op.op !== 'res' && op.op !== 'scroll' && !(op.op === 'attr' && op.name === 'chariox-density')) || (delta.sheets?.length ?? 0) > 0;
      const deferRebalanceWork = hasMainDomOps || holdBulk;
      let rebalanced = null;
      if (stream.deferredFrames?.size > 0 && typeof this.frames.rebalance === 'function' && (scrolled || stream.scrollRebalancePending)) {
        const nowRebal = Date.now();
        let skipRebalance = deferredNewFrames;
        if (!skipRebalance && deferRebalanceWork) {
          if (!stream.scrollRebalanceDeferredSince) stream.scrollRebalanceDeferredSince = nowRebal;
          skipRebalance = nowRebal - stream.scrollRebalanceDeferredSince < CHILD_WORK_MAX_WAIT_MS;
        }
        if (skipRebalance) {
          for (const [owner, meta] of [...stream.deferredFrames.entries()]) {
            if (stream.frames.has(owner) || (!meta?.pendingPublish && stream.regionRecords && !stream.regionRecords.has(owner))) stream.deferredFrames.delete(owner);
          }
          if (stream.deferredFrames.size > 0) stream.scrollRebalancePending = true;
        } else {
          stream.scrollRebalancePending = false;
          stream.scrollRebalanceDeferredSince = 0;
          stream.offscreenRebalanceWaitUntil = 0;
          rebalanced = await this.frames.rebalance(stream, maskPolicy(stream, policy), tab, holdBulk, { maxAttach: 1, visibleOnly: this.recentInput(stream) });
          if (rebalanced.morePending) {
            stream.scrollRebalancePending = true;
          } else if (rebalanced.deferredOffscreen) {
            stream.scrollRebalancePending = true;
            stream.offscreenRebalanceWaitUntil = Math.max(nowRebal + 50, (stream.inputAt ?? 0) + QUIET_MS);
          }
          if (rebalanced.ops?.length) ops.push(...rebalanced.ops);
          if (rebalanced.sheetOps?.length) childSheets.push(...rebalanced.sheetOps);
          if (rebalanced.resources?.length) resources.push(...rebalanced.resources);
          if (rebalanced.opaqueGrew) { stream.tilesPending = true; stream.tilesAt = 0; }
        }
      } else {
        stream.scrollRebalanceDeferredSince = 0;
        stream.offscreenRebalanceWaitUntil = 0;
      }
      const handed = stream.handed === true; stream.handed = true;
      let children = { ops: [], sheetOps: [], resources: [], changed: [], opaqueGrew: false };
      const urgentChildSkip = deferredNewFrames || this.inputBurst(stream) || isHideOrRemovalOps(ops);
      if (stream.frames.size > 0 && urgentChildSkip) {
        const nowDrain = Date.now();
        if (!stream.childDrainDeferredSince) stream.childDrainDeferredSince = nowDrain;
        if (nowDrain - stream.childDrainDeferredSince < CHILD_WORK_MAX_WAIT_MS) {
          stream.childDrainPending = true;
        } else {
          stream.childDrainPending = false;
          stream.childDrainDeferredSince = 0;
          children = await this.frames.drain(stream, maskPolicy(stream, policy), tab, holdBulk, { skipOwners: rebalanced?.mountedOwners });
        }
      } else {
        stream.childDrainPending = false;
        stream.childDrainDeferredSince = 0;
        children = await this.frames.drain(stream, maskPolicy(stream, policy), tab, holdBulk, { skipOwners: rebalanced?.mountedOwners });
      }
      stream.handed = handed || Boolean(rebalanced?.ops?.length) || this.carriesChange(children) || children.sheetOps?.length > 0;
      const childOps = children.ops.filter(op => !(op.op === 'scroll' && stream.ownScrolls.get(op.id) === JSON.stringify(op.scroll)));
      return this.frames.project(stream, { ...delta, ops: this.viewerOps(stream, [...ops, ...childOps]), childSheets: [...childSheets, ...(children.sheetOps ?? [])], resources: [...resources, ...children.resources], changed: [...delta.changed, ...children.changed], ...(children.opaqueGrew || rebalanced?.opaqueGrew ? { childOpaqueGrew: true } : {}) });
    };
    let resources = [], prunedOnly = false, leavingSource = false;
    if (staleBudgetFallback) {
      // Keep stale pipelined credits off the shared socket while the viewer switches to its
      // unparked Tab display; mirror_close disposes the stream and cancels them cleanly.
      const holdMs = Number.isFinite(deadline) ? Math.min(this.staleFallbackHoldMs ?? 500, Math.max(0, deadline - Date.now())) : 0;
      if (holdMs > 0 && !stream.disposed && !signal?.aborted) {
        await new Promise(resolve => {
          let done = false;
          const finish = () => {
            if (done) return;
            done = true; clearTimeout(timer);
            signal?.removeEventListener('abort', finish);
            if (stream.staleFallbackWake === finish) stream.staleFallbackWake = null;
            resolve();
          };
          const timer = setTimeout(finish, holdMs); timer.unref?.();
          signal?.addEventListener('abort', finish, { once: true });
          stream.staleFallbackWake = finish;
        });
      }
      assertNotCancelled(signal);
      if (this.service.require(command.subscription_id, scope, command.generation) !== stream || this.host.generation !== command.generation) throw new Error('MP-11: stale or foreign mirror');
      assertDocument();
      fallback = stream.fallback; source = null; reset = true;
    } else {
    const moveWatch = this.host.browser.whenDocumentMoves?.(tab.target_id, tab.document_id);
    try {
      if (!reset && this.isLeaving(tab, world)) {
        for (;;) {
          assertNotCancelled(signal);
          assertDocument();
          const pushed = this.takePushedDeltas(stream);
          if (pushed) {
            leavingSource = true;
            source = this.adoptLeavingPushed(stream, pushed);
            break;
          }
          if (!this.isLeaving(tab, world)) break;
          const remaining = deadline - Date.now();
          if (remaining <= 0 || stream.hurry !== hurry || moved() || (yieldable && stream.regionWaiting > 0)) {
            leavingSource = true;
            source = this.quietLeavingSource(stream);
            break;
          }
          let timer;
          const pushWait = new Promise(resolve => { stream.pushWake = () => resolve('push'); });
          const waited = await Promise.race([
            pushWait,
            ...(moveWatch ? [moveWatch.promise.then(() => MOVED)] : []),
            new Promise(resolve => { timer = setTimeout(() => resolve('tick'), Math.min(200, remaining)); }),
          ]).finally(() => { clearTimeout(timer); stream.pushWake = null; });
          if (waited === MOVED) assertDocument();
        }
      }
      if (!leavingSource) {
      source = await read(moveWatch);
      assertDocument();
      if (source.resync) { reset = true; source = await read(moveWatch); }
      this.register(stream, source);
      const holdPressed = async () => {
        const holdDeadline = Date.now() + 120;
        while (!reset && source.pressed > 0 && !source.ops?.length && !moved()) {
          const remaining = Math.min(source.pressed, holdDeadline - Date.now());
          if (remaining <= 0) break;
          const holdContinuation = !this.bulkReady(stream) || this.sheetsDue(stream) || this.inputBurst(stream);
          const drained = await waitDrain(moveWatch, holdContinuation ? `${remaining},true` : `${remaining}`);
          this.askBehindRead(stream, world);
          const more = await processDelta(drained);
          assertNotCancelled(signal);
          if (more.resync) { reset = true; source = await read(moveWatch); this.register(stream, source); break; }
          this.register(stream, more); source = this.merge(source, more);
        }
      };
      // A pointer press or completed click's focus/selection alone waits up to one frame for the overlay it renders.
      await holdPressed();
      // An opted-in viewer can prepare DOM/CSS before the font bytes arrive;
      // its positive native-font requirements still fence the paint handover.
      // Legacy viewers retain first-packet fonts; other resource bytes follow resourcesRide.
      const fontsAt = timestamp();
      const rawFastMainDom = !reset && stream.header?.snapshot_viewport_complete !== 'false' && !this.emptyDom(stream, source) && (isHideOrRemovalOps(source.ops) || (!this.streamingRest(stream, source) && isRemovalOrRestyleOnly(source.ops)));
      let fastMainDom = false;
      if (rawFastMainDom) {
        const nowFast = Date.now();
        if (!stream.fastMainDomSkipSince) { stream.fastMainDomSkipSince = nowFast; fastMainDom = true; }
        else if (nowFast - stream.fastMainDomSkipSince < CHILD_WORK_MAX_WAIT_MS) fastMainDom = true;
        else stream.fastMainDomSkipSince = 0;
      } else {
        stream.fastMainDomSkipSince = 0;
      }
      if (!reset && !this.inputBurst(stream) && !fastMainDom) await this.refreshFonts(stream, world);
      const fontStageMs = timestamp() - fontsAt;
      const skipMaterializeStack = !reset && !this.emptyDom(stream, source) && !this.streamingRest(stream, source) && fontStageMs >= MATERIALIZE_TIME_BUDGET_MS;
      prunedOnly = !reset && this.prunedSheetsOnly(stream, source);
      const newDomWaitMs = !reset && !fastMainDom && !this.emptyDom(stream, source) ? NEW_IN_VIEW_RESOURCE_WAIT_MS : 0;
      resources = reset ? stream.fontRequirements === true ? [] : await this.materialize(world, stream, 'font', source.loaded, false, false) : (fastMainDom || skipMaterializeStack) ? [] : this.resourcesReady(stream) && !this.inputBurst(stream) && this.resourcesRide(stream, source) && (!this.sheetsDue(stream) || prunedOnly) ? await this.materialize(world, stream, null, source.loaded, prunedOnly, true, newDomWaitMs) : this.resourcesReady(stream) && this.fontsDue(stream) ? await this.materialize(world, stream, 'font', source.loaded, false, true, newDomWaitMs) : [];
      if (reset) this.host.timing?.('mirror2_fonts', fontsAt);
      // Long poll: nothing to send yet -> wait for the page (or newly loaded bytes).
      // A navigation ends the wait at once (MP-08/MP-10): the next credit resets to the new document.
      let retriedSettled = false;
      while (!reset && !resources.length && this.empty(stream, source) && !this.sheetsDue(stream) && Date.now() < deadline && stream.hurry === hurry && !(yieldable && stream.regionWaiting > 0) && !moved()) {
        if (this.isLeaving(tab, world)) {
          const pushed = this.takePushedDeltas(stream);
          if (pushed) {
            leavingSource = true;
            source = this.adoptLeavingPushed(stream, pushed);
            break;
          }
          let timer;
          const pushWait = new Promise(resolve => { stream.pushWake = () => resolve('push'); });
          const waited = await Promise.race([
            pushWait,
            ...(moveWatch ? [moveWatch.promise.then(() => MOVED)] : []),
            new Promise(resolve => { timer = setTimeout(() => resolve('tick'), Math.min(200, Math.max(1, deadline - Date.now()))); }),
          ]).finally(() => { clearTimeout(timer); stream.pushWake = null; });
          if (waited === MOVED) assertDocument();
          continue;
        }
        const now = Date.now(), settle = stream.movedAt + SETTLE_MS - now, burst = (stream.inputAt ?? 0) + 250 - now;
        const refine = Math.min(settle > 0 && (this.refinePending(stream) || stream.scrollTilesPending) ? settle + 1 : 500, burst > 0 ? burst + 1 : 500);
        await this.syncScriptFonts(world, tab);
        // Re-check kernel-side bulk eligibility after awaiting syncScriptFonts so a viewer ack that
        // arrived during the await delivers pending sheets or resources immediately instead of parking.
        if (this.sheetsDue(stream)) break;
        const settledBefore = stream.responseSettledSeq ?? 0;
        if (this.resourcesReady(stream) && !this.inputBurst(stream) && !(yieldable && stream.regionWaiting > 0)) {
          resources = await this.materialize(world, stream, null, source.loaded);
          if (resources.length) break;
          if (!retriedSettled && (stream.responseSettledSeq ?? 0) > settledBefore) { retriedSettled = true; continue; }
        }
        retriedSettled = false;
        const waitMs = Math.max(1, Math.min(500, refine, this.inputTilesWaitMs(stream), this.rebalanceWaitMs(stream, now), this.childDrainWaitMs(stream, now), deadline - Date.now()));
        const holdContinuation = !this.bulkReady(stream) || this.sheetsDue(stream) || this.inputBurst(stream);
        const drained = await waitDrain(moveWatch, holdContinuation ? `${waitMs},true` : `${waitMs}`);
        assertLiveStream();
        this.askBehindRead(stream, world);
        const more = await processDelta(drained);
        assertLiveStream();
        assertNotCancelled(signal);
        if (more.resync) { reset = true; source = await read(moveWatch); this.register(stream, source); break; }
        this.register(stream, more); source = this.merge(source, more);
        if (this.empty(stream, source)) {
          await this.refreshFonts(stream, world);
          assertLiveStream();
          resources = this.resourcesReady(stream) && !this.inputBurst(stream) && !(yieldable && stream.regionWaiting > 0) ? await this.materialize(world, stream, null, more.loaded) : [];
        } else if (this.resourcesReady(stream) && !this.inputBurst(stream) && !(yieldable && stream.regionWaiting > 0) && this.resourcesRide(stream, source) && (!this.sheetsDue(stream) || this.prunedSheetsOnly(stream, source))) {
          const prunedRide = this.prunedSheetsOnly(stream, source);
          resources = await this.materialize(world, stream, null, more.loaded, prunedRide);
        }
        if (this.empty(stream, source)) { assertLiveStream(); await this.askWheel(stream, world); }
      }
      if (!leavingSource && this.isLeaving(tab, world)) {
        leavingSource = true;
        if (source?.sheets?.length || source?.childSheets?.length) stream.leavingNeedsResync = true;
      }
      // If a long-poll woke with a focus/selection-only change during an active click hold, finish the hold.
      if (!leavingSource && !this.empty(stream, source)) await holdPressed();
      }
      yielded = yieldable && stream.regionWaiting > 0 && !reset && !resources.length
        && (leavingSource ? this.emptyDom(stream, source) : (this.empty(stream, source) && !this.sheetsDue(stream)))
        && Date.now() < deadline && stream.hurry === hurry && !moved();
    } catch (error) {
      assertLiveStream();
      assertNotCancelled(signal);
      assertDocument();
      // A renderer that does not answer is busy, not an observer verdict: no video fallback and no further renderer fence.
      // Whatever it was asked may still run, so the next credit rebuilds the snapshot.
      if (error?.code === 'browser_cdp_timeout') { stream.resetAt = stream.issued + 1; throw error; }
      await assertCurrentDocument(world.connection, world.sessionId, tab.target_id, tab.document_id);
      // Over-budget/unavailable DOM: the client shows the protected video path.
      fallback = error.mirrorReason ?? 'observer_unavailable';
      this.host.timing?.(`mirror2_fallback_${fallback}${error.mirrorDetail ? ' ' + error.mirrorDetail : ''}`, timestamp());
      if (fallback === 'byte_budget' || fallback === 'node_budget') this.unparkForFallback(tab.tab_id, scope);
      source = null; reset = true;
    } finally { moveWatch?.cancel(); }
    }
    if (yielded && !fallback) throw MIRROR_YIELD;
    if (fallback) resources = [];
    mark('observe_resources');
    assertLiveStream();
    assertDocument();
    if (source?.ops?.some(op => !op.continued)) stream.wheelDirty = true;
    if (!fallback && !leavingSource) {
      if (!reset) this.askWheelBackground(stream, world);
    }
    let sheets = [];
    if (!leavingSource) try {
      assertLiveStream();
      // Prune large delta-loaded external stylesheets to currently matched rules (reading fresh
      // responses, never stale sheetSources) so multi-chunk SSR/Next.js bundles ship together
      // in one packet instead of splitting across RTTs via sheetsWithinBudget.
      if (fallback) stream.deliveredSheets = new Map();
      else if (!reset && stream.deliveredSheets) for (const op of source?.ops ?? []) if (op.op === 'css') stream.deliveredSheets.delete(op.id);
      const deltaSheets = await this.sheetOps(world, source?.sheets, !reset, reset, reset ? null : (stream.deliveredSheets ??= new Map()));
      const newDeferred = [];
      if (!reset && deltaSheets.length) {
        const known = new Set(stream.knownSheets ?? []);
        for (const op of deltaSheets) {
          if (op.full) {
            if (known.has(sheetDigest(op.full))) op.css = op.full;
            else newDeferred.push({ op: 'css', id: op.id, css: op.full, prunedFull: true });
            delete op.full;
          }
        }
      }
      sheets = [...deltaSheets, ...(source?.childSheets ?? [])];
      // A pruned first-paint sheet's full text (and any bulk-held child stylesheets) follows without viewer input, once the page is quiet (or after 1 s).
      if (!reset && !fallback) {
        const replaced = new Set([...source.ops ?? [], ...sheets].filter(op => op.op === 'css').map(op => op.id));
        stream.deferredSheets = (stream.deferredSheets ?? []).filter(op => !replaced.has(op.id));
        const stylingDelta = this.hasStylingDomOps(source.ops);
        const prunedPending = stream.deferredSheets.length > 0 || stream.fullPending > 0;
        const sheetBudget = stylingDelta && !this.recentInput(stream) ? 4 * RESOURCE_PACKET_BYTES : this.packetBytes(stream);
        if ((this.sheetsDue(stream) && !(prunedOnly && resources.length)) || (stylingDelta && prunedPending)) {
          sheets.push(...await this.dueSheets(world, stream, replaced, stylingDelta ? sheetBudget : undefined, stylingDelta));
        }
        sheets = this.sheetsWithinBudget(stream, sheets, stylingDelta ? sheetBudget : undefined, stylingDelta);
        if (newDeferred.length) {
          const fullById = new Map(newDeferred.map(op => [op.id, op]));
          stream.deferredSheets = (stream.deferredSheets ?? []).map(op => fullById.get(op.id) ?? op);
          const shipped = new Set(sheets.map(op => op.id));
          const queued = new Set(stream.deferredSheets.map(op => op.id));
          for (const op of fullById.values()) {
            if (shipped.has(op.id) && !queued.has(op.id)) {
              stream.deferredSheets.push(op);
              queued.add(op.id);
            }
          }
        }
      }
    } catch (error) {
      if (error?.mirrorReason !== 'css_incomplete') throw error;
      fallback = error.mirrorReason; source = null; reset = true; resources = []; sheets = []; stream.deliveredSheets = new Map();
      this.host.timing?.(`mirror2_fallback_${fallback}`, timestamp());
    }
    if (sheets.length || resources.length) stream.handed = true; // taken from the held sheets and resources
    let tiles = [];
    // Protocol 1015: a page size the viewer has not been told yet travels in this packet; region stills were taken at the
    // old size, so they are taken again now. The packet names the size (and layout key) the stills are taken at: a resize
    // during the capture stays due for the next delta, which takes them again. A first copy follows like a delta: the
    // viewer's own size reaches the page while that copy is read, and a busy page would take seconds to be read again.
    const follows = !fallback && (reset ? this.followsLayout(stream, source.snapshot_complete === true, layoutKey) : this.followsLayout(stream));
    const capturedKey = follows ? this.layoutKey(tab.tab_id) : layoutKey, capturedSize = follows ? this.host.pageSize(tab.tab_id) : null;
    const sized = !reset && follows && stream.layoutKey !== undefined && stream.layoutKey !== capturedKey;
    // Stills, like image bytes, never ride on a DOM change during recent viewer input:
    // an interactive echo must not queue behind a lossless region. When no viewer input
    // is recent, overdue tile refreshes (tilesDue / settled scrollTilesDue) still capture
    // so continuous background DOM animations (e.g. 60 Hz marquees/tickers) cannot starve stills.
    const quietDom = !reset && !sized && !fallback && this.emptyDom(stream, source);
    // Row 1100: when no DOM changed and an opaque canvas has no active region video display,
    // refresh it promptly after input once Chrome paints the frame instead of waiting out QUIET_MS.
    const inputStill = quietDom && this.inputTilesDue(stream);
    // Row 1106: once scrolling settles on a document with opaque regions, capture newly
    // revealed below-the-fold tiles immediately even if tileKeys was empty.
    let videoReadyStill = false;
    if (!fallback) {
      stream.hasOpaque = source?.opaque !== false || stream.frames.size > 0;
      const opaqueCount = Number.isInteger(source?.opaque_count) ? source.opaque_count : null;
      const videoReadyGen = Number.isInteger(source?.video_ready_gen) ? source.video_ready_gen : 0;
      if (reset) {
        stream.videoReadyGen = videoReadyGen;
      } else {
        const addedTile = source?.ops?.some(op => op.op === 'children' && op.nodes?.some(record => record?.kind === 'tile' || record?.foreign));
        const knownMainTiles = stream.tileKeys ? stream.tileKeys.split(',').filter(id => id && !slotOf(id)).length : 0;
        const countGrew = opaqueCount !== null && opaqueCount > (stream.opaqueCount ?? 0);
        const childReveal = source?.childOpaqueGrew === true || (stream.frames.size > 0 && ((source?.childSheets?.length ?? 0) > 0 || source?.ops?.some(op => slotOf(op.id) > 0 && this.hasTileRevealDelta([op]))));
        if (videoReadyGen !== (stream.videoReadyGen ?? 0)) {
          videoReadyStill = !sized && !this.recentInput(stream);
          stream.tilesPending = true;
          stream.videoReadyGen = videoReadyGen;
        }
        if (addedTile || countGrew || childReveal || (opaqueCount !== null && opaqueCount > knownMainTiles && this.hasTileRevealDelta(source?.ops, source?.sheets))) {
          stream.tilesPending = true;
        }
      }
      if (opaqueCount !== null) stream.opaqueCount = opaqueCount;
    }
    const nextVideoReadyGen = Number.isInteger(source?.video_ready_gen) ? source.video_ready_gen : 0;
    const videoReadyChanged = !reset && !fallback && this.videoReadyDue(stream, source);
    if (reset || Number.isInteger(source?.video_ready_gen)) stream.videoReadyGen = nextVideoReadyGen;
    if (videoReadyChanged) stream.tilesPending = true;
    const hideMainDom = !reset && !sized && !fallback && !quietDom && isHideOrRemovalOps(source?.ops);
    const heavyDelta = !reset && !sized && !fallback && !quietDom && (resources.length > 0 || sheets.length > 0) && Date.now() - (stream.tilesAt ?? 0) < 2 * TILE_REFRESH_MS;
    const deferTilesForDom = hideMainDom || heavyDelta;
    const scrollStill = !reset && !sized && !fallback && !deferTilesForDom && (quietDom || !this.recentInput(stream)) && this.scrollTilesDue(stream);
    const dueStill = !reset && !sized && !fallback && !deferTilesForDom && !this.recentInput(stream) && this.tilesDue(stream);
    const still = reset || sized || inputStill || scrollStill || videoReadyStill || dueStill || (quietDom && !this.recentInput(stream) && !this.scrollingTiles(stream));
    assertLiveStream();
    if (!fallback && !leavingSource) {
      if (deferTilesForDom) {
        if (stream.hasOpaque || this.tilesDue(stream)) stream.tilesPending = true;
      } else {
        const freshKinds = new Map();
        for (const r of reset ? (source?.nodes ?? []) : []) if (r?.id) freshKinds.set(r.id, r.kind);
        for (const op of source?.ops ?? []) if (op?.op === 'children') for (const r of op.nodes ?? []) if (r?.id) freshKinds.set(r.id, r.kind);
        tiles = await this.tiles(world, tab, stream, reset || sized, still, source?.opaque === false, inputStill || scrollStill || videoReadyStill, freshKinds);
      }
    }
    mark('tiles');
    if (await this.host.browser.appTabs?.flushDrafts(tab.target_id)) await this.host.sampleLane(tab).run('sample', () => this.host.save());
    // The page session's navigation events arrive in order with the replies above: a cached document equal to the
    // tab's needs no renderer round trip (which waits for the page's next task ahead of an echo). Any other
    // answer asks the renderer.
    assertDocument();
    if (this.host.browser.documentIdsByTarget?.get(tab.target_id) !== tab.document_id) await assertCurrentDocument(world.connection, world.sessionId, tab.target_id, tab.document_id);
    assertNotCancelled(signal);
    if (this.host.protection !== policy || this.host.generation !== command.generation || this.service.streams.get(command.subscription_id) !== stream) {
      stream.policy = null; throw new Error('MP-11: stale mirror protection policy or subscription');
    }
    // Another viewer's layout change during the observation: this packet describes the old page size. A packet that
    // follows the layout (protocol 1015) names the size its stills were taken at instead; a later change goes in the next one.
    if (!follows) this.layoutMoved(stream, tab, layoutKey);
    const packetKey = capturedKey, size = capturedSize ?? this.host.pageSize(tab.tab_id);
    const sequence = stream.issued + 1;
    // Protocol 489 compact delta: the binding, base (sequence - 1) and every
    // header field equal to the base packet's are implied; empty lists omitted.
    const rawScroll = source?.scroll ?? [0, 0];
    const ownRootScroll = !reset && stream.ownScrolls.get(null) === JSON.stringify(rawScroll);
    const rootScrollMovedFromOwn = !reset && stream.ownScrolls.has(null) && !ownRootScroll;
    const headerScroll = ownRootScroll && stream.ownRootTarget ? stream.ownRootTarget : rawScroll;
    const header = { snapshot_complete: source?.snapshot_complete === true, ...(stream.viewportFirst ? { snapshot_viewport_complete: source?.snapshot_viewport_complete === true } : {}), font_failures: source?.font_failures ?? [], scroll: headerScroll, focused: source?.focused ?? null, focus_visible: source?.focus_visible === true, selection: source?.selection ?? null, fragment: source?.fragment ?? null, page_wheel: stream.pageWheel === true, media_playing: this.mediaPlaying(stream, source), ...(stream.layoutDelta ? { css_width: size.width, css_height: size.height } : {}) }, sent = Object.fromEntries(Object.entries(header).map(([name, value]) => [name, JSON.stringify(value)]));
    const packetUrl = mirrorPacketUrl((typeof world?.frame?.url === 'string' && world.frame.url) || tab.url);
    const packet = reset ? { wire: 2, subscription_id: command.subscription_id, tab_id: tab.tab_id, generation: command.generation, document_id: tab.document_id,
      ...(packetUrl ? { url: packetUrl } : {}),
      sequence, base_sequence: null, reset, css_width: size.width, css_height: size.height, device_scale_factor: this.host.scales.get(tab.tab_id) ?? 1, ...header }
      : { wire: 2, sequence, ...Object.fromEntries(Object.entries(header).filter(([name]) => sent[name] !== stream.header?.[name] || (name === 'scroll' && rootScrollMovedFromOwn))) };
    if (resources.length) packet.resources = resources;
    this.host.timing?.event?.('mirror2_resource_batch', { reset: Number(reset), font_base64_bytes: resources.filter(r => r.mime_type.startsWith('font/')).reduce((n, r) => n + r.data_base64.length, 0), other_base64_bytes: resources.filter(r => !r.mime_type.startsWith('font/')).reduce((n, r) => n + r.data_base64.length, 0) });
    if (tiles.length) packet.tiles = tiles;
    if (fallback) packet.fallback = fallback;
    else if (reset) { packet.root = source.root; packet.nodes = source.nodes; packet.ops = [...(source.ops ?? []), ...sheets]; if (['quirks', 'limited-quirks'].includes(source.document_mode)) packet.document_mode = source.document_mode; }
    else packet.ops = [...source.ops, ...sheets];
    // Morphed nodes (a new page node under a viewer id) count as changed targets.
    // Keep attrSequence tracking every attr op for region steadiness; clickSequence tracks only
    // morphs and semantic target attributes so hover/tooltip churn does not refuse clicks.
    // Row 1106: layout-affecting attribute changes (and morphs) on a region or its ancestors revalidate its lease.
    const layoutChangedIds = [], attrChangedIds = [];
    for (const op of packet.ops ?? []) {
      if (op.op !== 'attr') continue;
      stream.attrSequence.set(op.id, sequence);
      attrChangedIds.push(op.id);
      if (op.name === 'style' || op.name === 'class' || op.name === 'hidden' || op.name === 'open' || op.name === 'width' || op.name === 'height') layoutChangedIds.push(op.id);
    }
    if (!reset) {
      for (const id of source?.changed ?? []) { stream.attrSequence.set(id, sequence); attrChangedIds.push(id); layoutChangedIds.push(id); }
      if (layoutChangedIds.length) this.regions?.endDirectLeasesForNodes?.(stream, layoutChangedIds);
    }
    const clickSequence = stream.clickSequence ??= new Map();
    for (const id of [...(packet.ops ?? []).filter(op => op.op === 'attr' && !POINTER_COSMETIC_ATTR(op.name)).map(op => op.id), ...(reset ? [] : source?.changed ?? [])]) clickSequence.set(id, sequence);
    // Text/key targets: when each node reached the viewer, and when its identity (morph, type,
    // editability) last changed. Ordinary attribute churn (aria-* per keystroke) does not refuse typing.
    if (reset) { stream.introduced = new Map(); stream.identity = new Map(); }
    for (const record of [...(packet.nodes ?? []), ...(packet.ops ?? []).flatMap(op => op.op === 'children' ? op.nodes : [])]) if (!stream.introduced.has(record.id)) stream.introduced.set(record.id, sequence);
    for (const id of [...(packet.ops ?? []).filter(op => op.op === 'attr' && TARGET_ATTRIBUTES.has(op.name)).map(op => op.id), ...(reset ? [] : source?.changed ?? [])]) stream.identity.set(id, sequence);
    if (reset) stream.lists = new Map();
    noteLists(stream.lists ??= new Map(), packet, sequence);
    // Row 1106: attach trusted `chariox-wheel="1"` annotations after attrSequence/identity tracking so background wheel-listener
    // discovery never causes false MP-11 changed-target refusals, and before encodeMirrorRecords packs node records for the wire.
    if (!fallback) {
      const wheelOps = this.applyWheelAttrs(stream, reset, reset ? packet.nodes : null, packet.ops);
      if (wheelOps.length) packet.ops = [...(packet.ops ?? []), ...wheelOps];
    }
    this.regions.record(stream, packet);
    if (stream.dormantInkStills?.size && stream.regionRecords) {
      for (const id of stream.dormantInkStills) if (stream.regionRecords.get(id)?.kind !== 'tile') stream.dormantInkStills.delete(id);
    }
    if (packet.tiles?.length && stream.regionRecords) {
      const liveTiles = [];
      for (const tile of packet.tiles) {
        if (VALID_TILE_NODE_ID.test(tile.node_id) && stream.regionRecords.get(tile.node_id)?.kind === 'tile') {
          liveTiles.push(tile);
        } else {
          stream.inkStills?.delete(tile.node_id);
          stream.dormantInkStills?.delete(tile.node_id);
          stream.videoStills?.delete(tile.node_id);
          stream.tileHashes?.delete(tile.node_id);
          stream.realStills?.delete(tile.node_id);
          stream.opaqueStills?.delete(tile.node_id);
          stream.unreadableStills?.delete(tile.node_id);
        }
      }
      if (liveTiles.length) packet.tiles = liveTiles;
      else delete packet.tiles;
    }
    if (stream.deferredFrames?.size) {
      for (const meta of stream.deferredFrames.values()) if (meta?.pendingPublish) delete meta.pendingPublish;
    }
    if (!reset && attrChangedIds.length) this.regions?.noteAttrNodes?.(stream, attrChangedIds, sequence);
    if (reset) stream.sheetRefs = new Set(stream.knownSheets ?? []);
    dedupeMirrorSheets(packet, stream.sheetRefs ??= new Set());
    if (packet.nodes) packet.nodes = encodeMirrorRecords(packet.nodes, null);
    if (reset) stream.childLists?.clear();
    if (packet.ops) packet.ops = packet.ops.map(op => op.op === 'children' ? { ...(stream.childSplice === true ? shortenChildList(stream.childLists ??= new Map(), op) : op), nodes: encodeMirrorRecords(op.nodes, op.id) } : op);
    // Row 1448: what changed here is missing in the viewer's parked video copy too.
    if (packetChangesPage(packet)) for (const display of this.host.displays?.values?.() ?? []) if (display.tab_id === tab.tab_id) display.requestStandby?.();
    // The sequence is spent from here on: until the encoded packet is kept for a resend, a failure leaves the viewer a gap.
    stream.handed = true;
    stream.issued = sequence; stream.document_id = tab.document_id; stream.policy = policy; stream.layoutKey = packetKey; stream.fallback = fallback;
    if (stream.deferredFrames?.size) for (const meta of stream.deferredFrames.values()) if (meta?.pendingPublish) delete meta.pendingPublish;
    // Row 1870: which copy of the page the viewer saw at which sequence, and what changed in it since.
    if (reset && stream.snapshotCopy !== undefined) stream.copies = [...(stream.copies ?? []), { sequence, copy: stream.snapshotCopy, introduced: stream.introduced, identity: stream.identity, lists: stream.lists }].slice(-3);
    if (reset) { stream.resetAt = sequence; stream.bulkSeq = 0; stream.inflightBulk?.clear(); stream.ackTimed?.clear(); stream.attrSequence.clear(); stream.shadowHostAttrSequence?.clear(); stream.clickSequence?.clear(); }
    stream.header = sent; stream.sentScroll = header.scroll;
    if (reset) stream.pageScroll = JSON.stringify(header.scroll);
    // A position the viewer did not set has reached it: echoes count again.
    if (!ownRootScroll) { stream.ownScrolls.delete(null); stream.ownRootTarget = null; }
    for (const op of packet.ops ?? []) if (op.op === 'scroll') stream.ownScrolls.delete(op.id);
    const wire = await this.encode(stream, packet);
    // MP-11: a protection change during the asynchronous deflate retired this packet (invalidate cleared the caches).
    if (this.host.protection !== policy || stream.policy !== policy || this.service.streams.get(command.subscription_id) !== stream) {
      stream.policy = null; throw new Error('MP-11: stale mirror protection policy or subscription');
    }
    if (!follows) this.layoutMoved(stream, tab, layoutKey);
    const wireBytes = this.remember(stream, sequence, wire, reset);
    stream.handed = false;
    const sentAt = Date.now();
    if (wireBytes >= BULK_PACKET_BYTES) {
      stream.bulkSeq = sequence;
      (stream.inflightBulk ??= new Map()).set(sequence, { bytes: wireBytes, sentAt });
    } else if (reset) {
      (stream.ackTimed ??= new Map()).set(sequence, sentAt);
    }
    if (!reset && packetAffectsRegionLayout(packet.ops)) this.regions.revalidateStreamLeases?.(stream);
    mark('serialize'); this.host.timing?.('mirror2_total', started);
    return wire;
  }
  // Issued packets by sequence (bounded), for lost-reply resends.
  remember(stream, sequence, wire, reset) {
    if (reset || !stream.history) { stream.history = new Map(); stream.historyBytes = 0;  }
    const bytes = Buffer.byteLength(JSON.stringify(wire)); stream.history.set(sequence, { wire, bytes }); stream.historyBytes += bytes;
    this.host.timing?.event?.('mirror2_packet', { sequence, reset: Number(reset), bytes, raw_bytes: wire.packet_bytes ?? bytes });
    for (const [old, entry] of stream.history) { if (stream.history.size <= 16 && stream.historyBytes <= HISTORY_BYTES || old === sequence) break; stream.history.delete(old); stream.historyBytes -= entry.bytes; }
    return bytes;
  }
  // A resend (protocol 501) names the packet it lacks: the one after its base, without the in-flight window.
  lost(stream, command, scope, resend = false) {
    if (!resend) return null;
    const after = command.after_sequence;
    if (!Number.isSafeInteger(after) || after <= 0 || after >= stream.issued || this.service.streams.get(command.subscription_id) !== stream) return null;
    const next = after + 1, entry = stream.history?.get(next);
    if (!entry) return null;
    this.service.require(command.subscription_id, scope, command.generation);
    this.host.timing?.('mirror2_resend', timestamp());
    return entry.wire;
  }
  // Protocol 489: the body (without media) deflates in the subscription's
  // context, so repeated structure (typeahead rows, form ops) costs a few bytes.
  // The kernel issues packets in order and the viewer inflates them in order;
  // a reset packet starts a fresh context. A replayed credit gets these bytes.
  async encode(stream, packet) {
    const { resources, tiles, ...body } = packet, text = Buffer.from(JSON.stringify(body));
    if (packet.reset) { stream.deflate?.close(); stream.deflate = null; }
    if (text.length < DEFLATE_MIN_BYTES) return packet;
    // MP-08/MP-10: level 9 repeatedly searches the large continuation child lists.
    // Level 6 retains the same stream/dictionary with bounded CPU per credit.
    if (!stream.deflate) { const created = stream.deflate = createDeflateRaw({ level: 6, memLevel: 9 }); created.chunks = []; created.on('data', chunk => created.chunks.push(chunk)).on('error', () => {}); }
    const deflate = stream.deflate, deflateAt = timestamp();
    try {
      await new Promise((resolve, reject) => { deflate.once('error', reject); deflate.write(text); deflate.flush(zlib.Z_SYNC_FLUSH, () => { deflate.off('error', reject); resolve(); }); });
    } catch (error) { deflate.close(); if (stream.deflate === deflate) stream.deflate = null; throw error; }
    this.host.timing?.('mirror2_deflate', deflateAt);
    const compressed = Buffer.concat(deflate.chunks); deflate.chunks = [];
    return { wire: 2, sequence: packet.sequence, ...(packet.reset ? { reset: true } : {}), encoding: 'deflate', packet_bytes: text.length, packet_base64: compressed.toString('base64'), ...(resources ? { resources } : {}), ...(tiles ? { tiles } : {}) };
  }
  // Defer DOMDebugger.getEventListeners refreshes while the viewer is actively interacting or
  // scrolling: Chromium walks listeners on the renderer main thread, which stalls scroll rAF loops.
  wheelRefreshDeferred(stream) {
    const now = Date.now();
    return this.recentInput(stream)
      || now - (stream.movedAt ?? 0) < QUIET_MS
      || now - (stream.scrollInputAt ?? 0) < QUIET_MS;
  }
  // The viewer's own scroll position coming back is not news to that viewer.
  // Y3-C1a: whether the page takes the wheel is asked on a snapshot, after the page's script changed its DOM (a library sets
  // itself up) at most once a second, and otherwise every WHEEL_RECHECK_MS (a listener added or removed by a timer).
  async askWheel(stream, world) {
    const since = Date.now() - (stream.wheelAt ?? 0);
    if (this.wheelRefreshDeferred(stream) || !(stream.wheelDirty && since >= WHEEL_REFRESH_MS) && since < WHEEL_RECHECK_MS) return;
    stream.wheelAt = Date.now(); stream.wheelDirty = false;
    // A busy renderer that does not answer keeps the last answer.
    const next = await pageWheelTargets(world).catch(() => null);
    if (next) { stream.pageWheel = next.page; stream.wheelNodes = next.nodes; }
  }
  // Off the critical path, so DOMDebugger.getEventListeners stalls neither clicks and keys nor a first copy.
  // A new copy (`reset`) numbers its nodes again: the last answer's nodes no longer hold.
  askWheelBackground(stream, world, reset = false) {
    const since = Date.now() - (stream.wheelAt ?? 0);
    if (reset) stream.wheelNodes = new Set();
    else if (stream.wheelPending || this.wheelRefreshDeferred(stream) || !(stream.wheelDirty && since >= WHEEL_REFRESH_MS) && since < WHEEL_RECHECK_MS) return;
    stream.wheelAt = Date.now(); stream.wheelDirty = false;
    const prevPage = stream.pageWheel === true;
    const prevNodes = stream.wheelNodes ?? new Set();
    const asked = stream.wheelPending = pageWheelTargets(world).then(next => {
      if (stream.world !== world || stream.wheelPending !== asked) return;
      stream.pageWheel = next.page;
      stream.wheelNodes = next.nodes;
      if (next.page !== prevPage || !sameIdSet(next.nodes, prevNodes)) this.evaluate(world, `${world.ref}.wake()`).catch(() => {});
    }, () => {}).finally(() => { if (stream.wheelPending === asked) stream.wheelPending = null; });
  }
  wheelNodeOpsDue(stream) {
    const eligible = stream.wheelEligible ?? new Set();
    const sent = stream.sentWheelNodes ?? new Set();
    const desired = stream.pageWheel === true ? null : stream.wheelNodes;
    if (desired) for (const id of desired) if (eligible.has(id) && !sent.has(id)) return true;
    for (const id of sent) if (!desired?.has(id)) return true;
    return false;
  }
  // Only `element` and `tile` records allow `chariox-wheel` (masks only accept `class`/`id` in client validation).
  applyWheelAttrs(stream, reset, nodes, ops) {
    const eligible = reset ? (stream.wheelEligible = new Set()) : (stream.wheelEligible ??= new Set());
    const sent = reset ? (stream.sentWheelNodes = new Set()) : (stream.sentWheelNodes ??= new Set());
    const desired = stream.pageWheel === true ? new Set() : (stream.wheelNodes ?? new Set());
    const trackRecords = records => {
      if (!records) return;
      for (const record of records) {
        if (record.kind === 'element' || record.kind === 'tile') {
          eligible.add(record.id);
          if (desired.has(record.id)) {
            record.attrs = { ...record.attrs, 'chariox-wheel': '1' };
            sent.add(record.id);
          }
        } else {
          eligible.delete(record.id);
          sent.delete(record.id);
        }
      }
    };
    if (reset) trackRecords(nodes);
    if (ops) for (const op of ops) if (op.op === 'children') trackRecords(op.nodes);
    if (reset) return [];
    const delta = [];
    for (const id of desired) {
      if (eligible.has(id) && !sent.has(id)) {
        delta.push({ op: 'attr', id, name: 'chariox-wheel', value: '1' });
        sent.add(id);
      }
    }
    for (const id of [...sent]) {
      if (!desired.has(id)) {
        sent.delete(id);
        if (eligible.has(id)) delta.push({ op: 'attr', id, name: 'chariox-wheel', value: null });
      }
    }
    return delta;
  }
  videoReadyDue(stream, source) {
    const next = Number.isInteger(source?.video_ready_gen) ? source.video_ready_gen : 0;
    return next > 0 && next !== (stream.videoReadyGen ?? 0);
  }
  rebalanceDeferredForIdle(stream, now = Date.now()) {
    if (now < (stream.offscreenRebalanceWaitUntil ?? 0)) return true;
    if (stream.scrollRebalanceDeferredSince > 0 && now - stream.scrollRebalanceDeferredSince >= CHILD_WORK_MAX_WAIT_MS) return false;
    return !this.bulkReady(stream) || this.sheetsDue(stream) || this.inputBurst(stream);
  }
  rebalanceDue(stream, now = Date.now()) {
    return stream.scrollRebalancePending === true
      && (stream.deferredFrames?.size ?? 0) > 0
      && !this.rebalanceDeferredForIdle(stream, now);
  }
  rebalanceWaitMs(stream, now = Date.now()) {
    if (!(stream.scrollRebalancePending === true && (stream.deferredFrames?.size ?? 0) > 0)) return 500;
    if (now < (stream.offscreenRebalanceWaitUntil ?? 0)) return Math.max(1, Math.min(500, stream.offscreenRebalanceWaitUntil - now));
    if (!this.rebalanceDeferredForIdle(stream, now)) return 1;
    const capLeft = stream.scrollRebalanceDeferredSince > 0
      ? stream.scrollRebalanceDeferredSince + CHILD_WORK_MAX_WAIT_MS - now
      : CHILD_WORK_MAX_WAIT_MS;
    const inputLeft = this.inputBurst(stream) ? (stream.inputAt ?? 0) + 250 - now : 500;
    return Math.max(1, Math.min(500, capLeft, inputLeft));
  }
  childDrainWaitMs(stream, now = Date.now()) {
    if (!(stream.childDrainPending === true && (stream.frames?.size ?? 0) > 0)) return 500;
    if (!this.inputBurst(stream)) return 1;
    const capLeft = stream.childDrainDeferredSince > 0
      ? stream.childDrainDeferredSince + CHILD_WORK_MAX_WAIT_MS - now
      : CHILD_WORK_MAX_WAIT_MS;
    const inputLeft = this.inputBurst(stream) ? (stream.inputAt ?? 0) + 250 - now : 500;
    return Math.max(1, Math.min(500, capLeft, inputLeft));
  }
  empty(stream, source) { return this.emptyDom(stream, source) && !this.tilesDue(stream) && !this.inputTilesDue(stream) && !this.videoReadyDue(stream, source) && !this.rebalanceDue(stream) && !(this.followsLayout(stream) && this.sizeDue(stream)); }
  // Protocol 1015: a stream whose viewer asked for `layout_delta` follows page size changes by delta: the viewer lays its
  // copy out itself. Deferred boxes (an incomplete copy) keep the old layout's geometry. Another width moves nearly every
  // box, so such a copy is read again; another height moves only what is sized or placed by the window's height, and the
  // viewer waits for the whole copy where its visible part then does not match. A packet's size and layout key are read together.
  followsLayout(stream, complete = stream.header?.snapshot_complete === 'true', layoutKey = stream.layoutKey) {
    return stream.layoutDelta === true && (complete || Number.parseInt(layoutKey) === this.host.pageSize?.(stream.tab_id)?.width);
  }
  sizeDue(stream) { return stream.layoutKey !== undefined && stream.layoutKey !== this.layoutKey(stream.tab_id); }
  // The page was laid out at another size: the credit waiting for the page wakes and sends that size (its wait loop
  // sees sizeDue). Credits queued behind it keep their own wait: `hurry` would answer each of them with an empty packet.
  layoutChanged(tabId) { for (const stream of this.service.streams.values()) if (stream.wire === 2 && stream.tab_id === tabId && this.followsLayout(stream) && stream.world) this.evaluate(stream.world, `${stream.world.ref}.wake()`).catch(() => {}); }
  emptyDom(stream, source) {
    const rawKey = JSON.stringify(source.scroll);
    const ownRoot = stream.ownScrolls.get(null) === rawKey;
    if (stream.ownScrolls.has(null) && !ownRoot) return false;
    const scroll = ownRoot ? stream.sentScroll : source.scroll;
    return !source.ops?.length && !source.sheets?.length && !this.wheelNodeOpsDue(stream) && JSON.stringify(source.snapshot_complete === true) === stream.header?.snapshot_complete && (!stream.viewportFirst || JSON.stringify(source.snapshot_viewport_complete === true) === stream.header?.snapshot_viewport_complete) && JSON.stringify(source.font_failures ?? []) === stream.header?.font_failures && JSON.stringify(scroll) === stream.header?.scroll && JSON.stringify(source.focused) === stream.header.focused && JSON.stringify(source.focus_visible === true) === stream.header.focus_visible && JSON.stringify(source.selection) === stream.header.selection && JSON.stringify(source.fragment ?? null) === stream.header.fragment && JSON.stringify(stream.pageWheel === true) === stream.header.page_wheel && JSON.stringify(this.mediaPlaying(stream, source)) === stream.header.media_playing;
  }
  // A document that keeps streaming never has an empty credit: its font bytes, which fence the viewer's handover, travel with the DOM chunks.
  fontsDue(stream) { if (stream.fontRequirements !== true) return false; for (const entry of stream.resources.values()) if (entry.kind === 'font' && !entry.sent) return true; return false; }
  // Protocol 629: the off-screen rest of a viewport-first snapshot streams on every credit, and the viewer's handover waits
  // for the on-screen images: their bytes travel with the rest's chunks unless viewer input is recent.
  streamingRest(stream, source) { return stream.viewportFirst && source.snapshot_viewport_complete === true && source.snapshot_complete !== true && !this.recentInput(stream); }
  // A packet's resource budget; smaller within a second of viewer input.
  // Resource bytes ride a packet without DOM changes, a streaming viewport-first rest, or (P9) any packet without recent
  // input: a settling document's images then follow its DOM in the same packets, and an echo never queues behind them.
  resourcesRide(stream, source) {
    return this.empty(stream, source) || this.streamingRest(stream, source) || !this.recentInput(stream);
  }
  // DOM mutations that can introduce elements or selector states whose rules were pruned from first-paint CSS.
  hasStylingDomOps(ops = []) {
    return ops.some(op => op.op === 'children' || (op.op === 'attr' && (
      op.name === 'class' || op.name === 'id' || op.name === 'style' || op.name === 'hidden' || op.name === 'open'
      || op.name === 'disabled' || op.name === 'checked' || op.name === 'selected' || op.name === 'type' || op.name === 'role'
      || op.name.startsWith('data-') || op.name.startsWith('aria-')
    )));
  }
  // DOM/CSS/state/size mutations that can reveal an already-connected hidden or 0x0 opaque tile.
  hasTileRevealDelta(ops = [], sheets = []) {
    if (Array.isArray(sheets) && sheets.length > 0) return true;
    if (!Array.isArray(ops) || !ops.length) return false;
    return ops.some(op =>
      op.op === 'size' || op.op === 'state' || op.op === 'css' || op.op === 'adopted'
      || (op.op === 'attr' && (op.name === 'width' || op.name === 'height'))
      || this.hasStylingDomOps([op])
    );
  }
  sheetWireCost(text, seen) {
    if (typeof text !== 'string') return 0;
    if (!seen || text.length < 2048) return text.length;
    const digest = sheetDigest(text);
    if (seen.has(digest)) return 0;
    seen.add(digest);
    return text.length;
  }
  // P9: every due full sheet rides one packet up to the packet budget; each used to cost a credit round trip.
  async dueSheets(world, stream, replaced, maxBudget = this.packetBytes(stream), dedupeCost = false) {
    const sheets = []; let budget = maxBudget;
    const seen = dedupeCost ? new Set(stream.sheetRefs ?? []) : null;
    const more = () => stream.deferredSheets?.length > 0 || stream.fullPending > 0 || (this.sheetsDue(stream) && Boolean(this.frames.hasPendingSheets?.(stream)));
    do {
      let full = stream.deferredSheets?.shift();
      if (!full && stream.fullPending > 0) { stream.fullPending--; full = await this.evaluate(world, `${world.ref}.fullSheet()`); }
      if (full) {
        if (!replaced.has(full.id)) { sheets.push({ op: 'css', id: full.id, css: full.css }); budget -= this.sheetWireCost(full.css, seen); }
        continue;
      }
      if (this.sheetsDue(stream) && this.frames.hasPendingSheets?.(stream)) {
        const childOps = await this.frames.dueSheets(stream, budget);
        for (const op of childOps) if (!replaced.has(op.id)) { sheets.push(op); budget -= this.sheetWireCost(op.css, seen); }
        continue;
      }
      break;
    } while (budget > 0 && (dedupeCost ? more() : this.sheetsDue(stream)));
    return sheets;
  }
  // The CSS watch reports every cross-origin sheet of a document at once (2.5 MB of text on a large site's first delta): a packet carries
  // them up to its byte budget (the first always), the rest waits for the quiet credits that follow, so the viewer applies them in steps.
  sheetsWithinBudget(stream, sheets, maxBudget = this.packetBytes(stream), dedupeCost = false) {
    let budget = maxBudget; const now = [];
    const seen = dedupeCost ? new Set(stream.sheetRefs ?? []) : null;
    for (const op of sheets) {
      const cost = this.sheetWireCost(op.css, seen);
      if (now.length && budget <= 0 && cost > 0) (stream.deferredSheets ??= []).push({ op: 'css', id: op.id, css: op.css });
      else { now.push(op); budget -= cost; }
    }
    return now;
  }
  isSlowLink(stream) { return (stream.ackRttMs ?? 0) >= SLOW_LINK_ACK_MS; }
  packetBytes(stream) { return this.recentInput(stream) ? INPUT_PACKET_BYTES : this.isSlowLink(stream) ? SLOW_RESOURCE_PACKET_BYTES : RESOURCE_PACKET_BYTES; }
  resourcePipelineBytes(stream) { return this.isSlowLink(stream) ? SLOW_RESOURCE_PIPELINE_BYTES : RESOURCE_PIPELINE_BYTES; }
  recordAckRtt(stream, sentAt) {
    if (!Number.isFinite(sentAt)) return;
    const sample = Date.now() - sentAt;
    if (sample < 0 || sample > 5000) return;
    stream.ackRttMs = stream.ackRttMs === undefined ? sample : Math.round(stream.ackRttMs * 0.6 + sample * 0.4);
  }
  pruneInflightBulk(stream) {
    const acked = stream.acked ?? 0;
    let latestSeq = 0;
    let latestSentAt;
    if (stream.ackTimed?.size) {
      for (const [seq, sentAt] of stream.ackTimed) {
        if (seq <= acked) {
          stream.ackTimed.delete(seq);
          if (seq > latestSeq) { latestSeq = seq; latestSentAt = sentAt; }
        }
      }
    }
    let total = 0;
    if (stream.inflightBulk?.size) {
      for (const [seq, entry] of stream.inflightBulk) {
        const bytes = typeof entry === 'number' ? entry : entry.bytes;
        if (seq <= acked) {
          stream.inflightBulk.delete(seq);
          if (typeof entry === 'object' && seq > latestSeq) { latestSeq = seq; latestSentAt = entry.sentAt; }
        } else {
          total += bytes;
        }
      }
    }
    if (latestSentAt !== undefined && stream.hiddenAt === undefined) this.recordAckRtt(stream, latestSentAt);
    return total;
  }
  inflightBulkBytes(stream) {
    if (stream.inflightBulk) return this.pruneInflightBulk(stream);
    return this.bulkReady(stream) ? 0 : this.resourcePipelineBytes(stream);
  }
  bulkReady(stream) { return (stream.bulkSeq ?? 0) <= (stream.acked ?? 0); }
  resourcesReady(stream) { return this.recentInput(stream) ? this.bulkReady(stream) : this.inflightBulkBytes(stream) < this.resourcePipelineBytes(stream); }
  sheetsDue(stream) { return (stream.deferredSheets?.length > 0 || stream.fullPending > 0 || Boolean(this.frames.hasPendingSheets?.(stream))) && !this.recentInput(stream) && this.bulkReady(stream); }
  // Pruned first-paint full copies already have every active selector on the viewer; let ready
  // fonts and in-viewport images complete handover before shipping unused full CSS rules.
  // Any author-visible attribute or structural DOM op flushes prunedFull immediately so newly
  // matching attribute/class/state selectors (e.g. a[href^="https:"]) apply in the same packet.
  prunedSheetsOnly(stream, source) {
    if (!this.sheetsDue(stream)) return false;
    if (source?.sheets?.length || source?.childSheets?.length) return false;
    if (source?.ops?.some(op => {
      if (op.op === 'fonts' || op.op === 'text' || op.op === 'res' || op.op === 'scroll') return false;
      if (op.op === 'attr' && op.name === 'chariox-density') return false;
      return true;
    })) return false;
    if (this.frames.hasPendingSheets?.(stream)) return false;
    if ((stream.deferredSheets ?? []).some(op => !op.prunedFull)) return false;
    if ((stream.movedAt ?? 0) > (stream.deferredAt ?? 0)) return false;
    if (Date.now() - (stream.deferredAt ?? 0) >= 1500) return false;
    return true;
  }
  recentInput(stream) { return Date.now() - (stream.inputAt ?? 0) < QUIET_MS; }
  // Short burst hold so user click/key echoes never queue behind background continuation or image backfill.
  inputBurst(stream) { return Date.now() - (stream.inputAt ?? 0) < 250; }
  refinePending(stream) { for (const entry of stream.resources.values()) if (entry.previewed && !entry.sent) return true; return false; }
  merge(a, b) { const lossy = [...(a.lossy_roots ?? []), ...(b.lossy_roots ?? [])]; const videoReadyGen = Math.max(Number.isInteger(a.video_ready_gen) ? a.video_ready_gen : 0, Number.isInteger(b.video_ready_gen) ? b.video_ready_gen : 0); return { ...b, ops: [...(a.ops ?? []), ...(b.ops ?? [])], sheets: [...(a.sheets ?? []), ...(b.sheets ?? [])], childSheets: [...(a.childSheets ?? []), ...(b.childSheets ?? [])], resources: [...(a.resources ?? []), ...(b.resources ?? [])], changed: [...(a.changed ?? []), ...(b.changed ?? [])], ...(lossy.length ? { lossy_roots: [...new Map(lossy).entries()] } : {}), ...(a.childOpaqueGrew || b.childOpaqueGrew ? { childOpaqueGrew: true } : {}), ...(videoReadyGen > 0 ? { video_ready_gen: videoReadyGen } : {}) }; }
  // Unattached foreign frames are opaque regions (masked captures only).
  opaque(records, ids) {
    for (const record of records) if (record.foreign) { delete record.foreign; if (ids.includes(record.id)) { record.kind = 'tile'; record.reason = 'cross_origin_frame'; } }
  }
  // Resource bytes are kept by the renderer for the document's lifetime: a
  // same-document reset (lost base) does not send them again.
  register(stream, source) {
    for (const descriptor of source?.resources ?? []) if (!stream.resources.has(descriptor.key)) stream.resources.set(descriptor.key, { ...descriptor, state: 'new', tries: 0, sent: false });
    if (opsMayNeedFontGlyphs(source?.ops)) stream.fontsDirty = true;
  }
  // A font sent as a subset follows the document: once the page shows a character the subset lacks, the face is cut again
  // and sent again under its key (the viewer styles the new bytes in place). Checked after DOM changes, at most once per
  // FONT_REFRESH_MS, and only for faces whose bytes the viewer already holds whole. Returns whether a face is due again.
  async refreshFonts(stream, main) {
    if (!stream.fontsDirty || Date.now() - (stream.fontsCheckedAt ?? 0) < FONT_REFRESH_MS) return false;
    const cut = [...stream.resources.values()].filter(entry => entry.whole), ready = cut.filter(entry => entry.sent);
    stream.fontsDirty = ready.length < cut.length; stream.fontsCheckedAt = Date.now();
    const characters = new Map(); let due = false;
    for (const entry of ready) {
      const world = entry.slot ? stream.frameSlots.get(entry.slot)?.child : main;
      if (!world) continue;
      if (!characters.has(world)) characters.set(world, this.evaluate(world, `${world.ref}.textCodePoints()`));
      const body = await this.subsetFont(world, entry.whole, () => characters.get(world));
      if (body === entry.shown) continue;
      const mime_type = mirrorResourceType(body, 'font');
      if (!mime_type) continue;
      entry.resource = { key: entry.key, resource_id: createHash('sha256').update(body).digest('hex'), mime_type, data_base64: body.toString('base64') };
      entry.sent = false; entry.offset = 0; entry.shown = body; due = true;
      if (body === entry.whole) entry.whole = null;
    }
    return due;
  }
  noteScrollDirection(stream, nextScroll) {
    if (!Array.isArray(nextScroll) || nextScroll.length !== 2) return;
    const x = Number(nextScroll[0]) || 0, y = Number(nextScroll[1]) || 0;
    const prev = stream.lastScrollPos;
    stream.lastScrollPos = [x, y];
    if (!prev) return;
    const dx = x - prev[0], dy = y - prev[1];
    if (dy !== 0) stream.scrollDirY = dy > 0 ? 1 : -1;
    if (dx !== 0) stream.scrollDirX = dx > 0 ? 1 : -1;
    if ((dx !== 0 || dy !== 0) && stream.deferredFrames?.size > 0) stream.scrollRebalancePending = true;
  }
  noteElementScrollDirection(stream, id, nextScroll) {
    if (!id || !Array.isArray(nextScroll) || nextScroll.length !== 2) return;
    const x = Number(nextScroll[0]) || 0, y = Number(nextScroll[1]) || 0;
    const map = stream.lastElementScrollPos ?? (stream.lastElementScrollPos = new Map());
    const prev = map.get(id) ?? [0, 0];
    map.set(id, [x, y]);
    if (map.size > 64) map.delete(map.keys().next().value);
    const dx = x - prev[0], dy = y - prev[1];
    if (dy !== 0) stream.scrollDirY = dy > 0 ? 1 : -1;
    if (dx !== 0) stream.scrollDirX = dx > 0 ? 1 : -1;
    if ((dx !== 0 || dy !== 0) && stream.deferredFrames?.size > 0) stream.scrollRebalancePending = true;
  }
  hasPresentedRegion(stream, id) {
    if (typeof this.regions?.hasPresentedDisplay === 'function') return this.regions.hasPresentedDisplay(stream, id);
    return Boolean(this.regions?.hasActiveDisplay?.(stream, id));
  }
  scrollingTiles(stream) { return stream.scrollTilesPending === true && Date.now() - stream.movedAt < SETTLE_MS; }
  scrollTilesDue(stream) { return stream.scrollTilesPending === true && Date.now() - stream.movedAt >= SETTLE_MS; }
  tilesDue(stream) { return this.scrollTilesDue(stream) || (this.hasUnbackedTiles(stream) || stream.tilesPending) && Date.now() - stream.tilesAt >= TILE_REFRESH_MS && !this.recentInput(stream) && !this.scrollingTiles(stream); }
  hasUnbackedTiles(stream) {
    if (!stream.tileKeys) return false;
    for (const id of stream.tileKeys.split(',')) if (id && !this.hasPresentedRegion(stream, id)) return true;
    return false;
  }
  hasInputTileWatch(stream) { return this.hasUnbackedTiles(stream) || Boolean(stream.inkStills?.size) || Boolean(stream.dormantInkStills?.size); }
  inputTilesWaitMs(stream) {
    if (!((stream.tilesDirtyAt ?? 0) > (stream.tilesInputAt ?? 0)) || !this.hasInputTileWatch(stream)) return Infinity;
    return Math.max(1, stream.tilesDirtyAt + INPUT_TILE_SETTLE_MS - Date.now());
  }
  inputTilesDue(stream) {
    return (stream.tilesDirtyAt ?? 0) > (stream.tilesInputAt ?? 0) && this.hasInputTileWatch(stream) && Date.now() - stream.tilesDirtyAt >= INPUT_TILE_SETTLE_MS;
  }
  scheduleInputTileWake(stream) {
    if (!this.hasInputTileWatch(stream) || stream.inputTileWakeTimer) return;
    const delay = this.inputTilesWaitMs(stream);
    if (!Number.isFinite(delay)) return;
    stream.inputTileWakeTimer = setTimeout(() => {
      stream.inputTileWakeTimer = null;
      if (this.inputTilesDue(stream)) this.wake(stream);
      else this.scheduleInputTileWake(stream);
    }, delay);
    stream.inputTileWakeTimer.unref?.();
  }
  // Child frame slots on the viewer's screen, with the area their top-level frame element shows there.
  async visibleFrameSlots(main, stream, slots) {
    const ownerOf = new Map();
    for (const slot of slots) {
      let entry = stream.frameSlots.get(slot), depth = 0;
      while (entry?.hostSlot && depth++ < 16) entry = stream.frameSlots.get(entry.hostSlot);
      if (entry?.owner && !entry.hostSlot) ownerOf.set(slot, entry.owner);
    }
    const areas = ownerOf.size ? await this.evaluate(main, `${main.ref}.frameAreas(${JSON.stringify([...new Set(ownerOf.values())])})`).catch(() => null) : null;
    return new Map([...ownerOf].map(([slot, owner]) => [slot, Number(areas?.[owner])]).filter(([, area]) => area > 0));
  }
  // Bytes the page itself loaded: data URLs, the inspector's resource tree, or
  // Chrome's cache (credential-free) for URLs in the page's Resource Timing.
  // A URL a stylesheet merely mentions waits until the page loads it.
  // MP-08/MP-10: the drain just taken reports the main document's count; a separate evaluate would wait for a
  // busy page's next task before the long poll re-arms.
  async materialize(main, stream, kind, drained, shownOnly = false, yieldOnInput = true, waitInViewMs = 0) {
    const worlds = new Map([[0, main], ...[...stream.frameSlots].map(([slot, entry]) => [slot, entry.child])]);
    const out = [];
    const startedAt = Date.now();
    const inputMark = stream?.inputAt ?? 0;
    const inputArrived = () => yieldOnInput && (stream?.inputAt ?? 0) > inputMark;
    const worldCounts = await Promise.all([...worlds].map(([slot, world]) =>
      !slot && Number.isSafeInteger(drained) ? drained : this.evaluate(world, `${world.ref}.loadedCount()`).catch(() => 0)
    ));
    let counts = (this.host.browser?.responseBodies?.settled ?? 0) + worldCounts.reduce((n, c) => n + c, 0);
    // A waiting resource is retried once per load count, counted when it is actually attempted: a font-only credit, or a
    // packet budget a font filled, leaves images their retry.
    stream.loadedCount = counts;
    if (inputArrived()) return out;
    const idleBudgetMs = waitInViewMs > 0 ? waitInViewMs : MATERIALIZE_IDLE_BUDGET_MS;
    const timeUp = (produced, processed) => yieldOnInput && ((produced && Date.now() - startedAt >= MATERIALIZE_TIME_BUDGET_MS) || (processed && Date.now() - startedAt >= idleBudgetMs));
    // Active (loaded/loading) fonts precede images; unloaded preloaded @font-face entries follow images
    // so unused italic/weight preloads never stall required fonts or visible above-the-fold images.
    // A jumbo font (over two quiet packets even after subsetting, e.g. Google Symbols) follows the images too.
    const activeFontsBySlot = new Map();
    const settled = this.host.browser?.responseBodies?.settled ?? 0;
    const now = Date.now();
    const isProvisionalDue = entry => entry.provisional === true && entry.provisionalSettled !== settled;
    const isDue = entry => entry.state === 'new' || entry.state === 'ok' && !entry.sent || entry.bgFetch?.done === true || (entry.bgThrottled === true && (stream.bgFetchActive ?? 0) < MAX_BG_RESOURCE_FETCHES) || entry.state === 'waiting' && (entry.triedAt !== counts || (entry.pendingUntil > 0 && now >= entry.pendingUntil)) || isProvisionalDue(entry);
    if (!kind || kind === 'font') {
      for (const [slot, world] of worlds) {
        if (inputArrived()) return out;
        const fontKeys = new Set();
        let hasDueFont = false;
        for (const entry of stream.resources.values()) {
          if ((entry.slot ?? 0) !== slot || entry.kind !== 'font') continue;
          fontKeys.add(entry.key);
          if (isDue(entry)) hasDueFont = true;
        }
        if (!hasDueFont) continue;
        const reply = await this.evaluate(world, `${world.ref}.activeFontKeys()`).catch(() => null);
        if (inputArrived()) return out;
        const list = Array.isArray(reply?.active) ? reply.active : null;
        if (list?.length) {
          const matched = list.map(key => slot ? `r${slot * 1e6 + Number(String(key).slice(1))}` : key).filter(key => fontKeys.has(key));
          if (matched.length) activeFontsBySlot.set(slot, new Set(matched));
        }
      }
    }
    const hasActiveFonts = activeFontsBySlot.size > 0;
    const passes = kind === 'font'
      ? (hasActiveFonts ? ['active-font', 'jumbo-font', 'deferred-font'] : ['font', 'jumbo-font'])
      : kind
        ? [kind]
        : hasActiveFonts
          ? ['active-font', null, 'jumbo-font', 'deferred-font']
          : ['font', null, 'jumbo-font'];
    const room = () => this.packetBytes(stream) - out.reduce((n, r) => n + r.data_base64.length, 0);
    const dueFor = (slot, pass) => {
      const active = activeFontsBySlot.get(slot);
      const matchPass = entry => {
        if (pass === 'font') return entry.kind === 'font' && !entry.jumbo;
        if (pass === 'active-font') return entry.kind === 'font' && !entry.jumbo && (!active || active.has(entry.key));
        if (pass === 'jumbo-font') return entry.kind === 'font' && Boolean(entry.jumbo) && (!active || active.has(entry.key));
        if (pass === 'deferred-font') return entry.kind === 'font' && Boolean(active && !active.has(entry.key));
        if (pass === null) return entry.kind !== 'font';
        return entry.kind === pass;
      };
      return [...stream.resources.values()].filter(entry => (entry.slot ?? 0) === slot && matchPass(entry) && isDue(entry));
    };
    // Ahead of pruned CSS only what the screen shows goes: fonts in use and visible images, never jumbo or unused fonts.
    let attempted = false, nonFontCount = 0;
    for (const pass of shownOnly ? passes.slice(0, 2) : passes) {
      if (inputArrived()) break;
      if (timeUp(out.length > 0, attempted)) break;
      let steps = [...worlds.keys()].map(slot => ({ slot, viewportOnly: false }));
      const children = pass === null ? [...worlds.keys()].filter(slot => slot > 0 && dueFor(slot, pass).length > 0) : [];
      const areas = children.length ? await this.visibleFrameSlots(main, stream, children) : new Map();
      if (inputArrived()) break;
      if (pass === null && (shownOnly || areas.size)) {
        const visible = children.filter(slot => areas.has(slot)).sort((a, b) => areas.get(b) - areas.get(a) || a - b);
        // What the screen shows, the main document's own images then the child frames', precedes everything off screen.
        steps = [{ slot: 0, viewportOnly: true }, ...(shownOnly ? visible : [...visible, 0, ...children.filter(slot => !areas.has(slot))]).map(slot => ({ slot, viewportOnly: false }))];
      }
      for (const { slot, viewportOnly } of steps) {
        const remaining = room();
        if (remaining <= 0) return out;
        if (inputArrived()) return out;
        if (timeUp(out.length > 0, attempted)) return out;
        const maxItems = pass === null ? Math.max(0, MAX_PACKET_RESOURCES - nonFontCount) : Infinity;
        if (maxItems <= 0) break;
        const due = dueFor(slot, pass);
        if (due.length) {
          attempted = true;
          const added = await this.materializeWorld(worlds.get(slot), due, slot, remaining, stream, { viewportOnly, deferJumbo: pass === 'font' || pass === 'active-font', startedAt, inputMark, produced: out.length > 0, yieldOnInput, maxItems, waitInViewMs });
          if (pass === null) nonFontCount += added.length;
          out.push(...added);
        }
      }
    }
    return out;
  }
  // Row 342: a first visit's sheets parse in the kernel's keepalive blank page (the same Chrome and CSSOM, so the same text) instead
  // of behind the page's own work (GitHub: ~1.1 s of a 1.3 s stage was waiting for its main thread; the parse itself is ~0.2 s).
  // A bare about:blank is quirks mode: its document is rewritten once in standards mode, its URL stays about:blank, so it stays the
  // host's reserve. Null (the caller parses in the page as before) when there is no reserve, it became a user tab, or anything fails.
  async parseAside(sources) {
    const target = this.host.keepaliveTarget;
    if (!target || !this.host.browser?.resolvePageTarget) return null;
    try {
      const { connection, sessionId } = await this.host.browser.resolvePageTarget(target);
      const expression = `(sheets=>{if(location.href!=='about:blank')return null;if(document.compatMode!=='CSS1Compat'){document.open();document.write('<!doctype html><title></title>');document.close()}${SERIALIZER}return sheets.map(s=>{let body=parse(s.text);if(s.open)body=parse(s.open+body+s.close);return body})})(${JSON.stringify(sources)})`;
      const reply = await connection.send('Runtime.evaluate', { expression, returnByValue: true }, sessionId, { timeoutMs: 5000 });
      const bodies = reply?.exceptionDetails ? null : reply?.result?.value;
      return Array.isArray(bodies) && bodies.length === sources.length && bodies.every(body => typeof body === 'string') ? bodies : null;
    } catch { return null; }
  }
  // Row 342 F3: reads of the stylesheets a document has loaded, kept on that document's world (a world is one document:
  // a navigation gets a new one, so no read of the old document's sheets can serve the new one).
  prefetchSheets(world) {
    if (world.sheetReads) return;
    world.sheetReads = new Map();
    for (const url of this.host.browser?.responseBodies?.stylesheets?.(world) ?? []) world.sheetReads.set(url, this.resourceBody(world, url, 16 * 1024 * 1024).catch(() => null));
  }
  async resourceBody(world, url, maxBytes = RESOURCE_BYTES) {
    return this.host.browser?.responseBodies?.read(world, url, maxBytes) ?? null;
  }
  resourcePendingUntil(world, url) {
    const rb = this.host.browser?.responseBodies;
    if (typeof rb?.pendingUntil === 'function') return rb.pendingUntil(world, url);
    return rb?.isPending?.(world, url) === true ? Date.now() + 4_000 : 0;
  }
  resourceInFlight(world, url) {
    const rb = this.host.browser?.responseBodies;
    if (typeof rb?.hasInFlight === 'function') return rb.hasInFlight(world, url);
    return rb?.isPending?.(world, url) === true;
  }
  async materializeWorld(world, due, slot, budget, stream, { viewportOnly = false, deferJumbo = false, startedAt = Date.now(), inputMark = stream?.inputAt ?? 0, produced = false, yieldOnInput = true, maxItems = Infinity, waitInViewMs = 0 } = {}) {
    // Top-document element images: near the view first; the rest wait.
    // Un-subsettable jumbo fonts (> 2 quiet packets after subsetting, e.g. Google Symbols) yield behind normal fonts and near images.
    const fontRank = entry => entry.kind !== 'font' ? 0 : entry.jumbo ? -1 : 1;
    due = [...due].sort((a, b) => fontRank(b) - fontRank(a));
    let near = null, moving = false, stamp = null;
    const stampKey = viewportOnly ? 'shownStamp' : 'nearStamp';
    if (!slot && stream && due.some(entry => entry.kind !== 'font')) {
      // The view is re-measured only after a root/container scroll, a packet or a page load:
      // an idle long poll does not walk the page's images twice a second.
      const margin = viewportOnly ? 0 : NEAR_PX;
      const expiredPending = due.some(entry => entry.state === 'waiting' && entry.pendingUntil > 0 && Date.now() >= entry.pendingUntil);
      stamp = `${stream.pageScroll}|${stream.scrollEpoch ?? 0}|${stream.issued}|${stream.loadedCount}|${stream.resources.size}|${stream.bgSettledSeq ?? 0}|${Date.now() - stream.movedAt < SETTLE_MS}|${expiredPending}`;
      if (stamp === stream[stampKey]) return [];
      const view = await this.evaluate(world, `${world.ref}.nearImages(${margin})`);
      if (yieldOnInput && (stream?.inputAt ?? 0) > inputMark) return [];
      const elements = new Set(view.all), sized = list => list.map(([key, width, height]) => [key, [width, height]]);
      // Before the rest of the page's images, only what the screen shows (an image in a frame that is itself off screen does not).
      near = new Map(sized(viewportOnly ? view.near.filter(([, , , area]) => area !== 0) : view.near));
      const order = [...near.keys()], hidden = viewportOnly ? [] : (view.hidden ?? []).filter(([key]) => !near.has(key));
      // Fonts, then in the observer's order near images that show, CSS images, near images that paint nothing; jumbo fonts last.
      const rank = new Map([...order, null, ...hidden.map(([key]) => key)].map((key, i) => [key, i]));
      const rankOf = entry => entry.kind === 'font' ? (entry.jumbo ? rank.size : -1) : rank.get(entry.key) ?? (viewportOnly || elements.has(entry.key) ? Infinity : rank.get(null));
      due = due.filter(entry => rankOf(entry) < Infinity).sort((a, b) => rankOf(a) - rankOf(b));
      for (const [key, size] of sized(hidden)) near.set(key, size);
      moving = Date.now() - stream.movedAt < SETTLE_MS;
    }
    if (!due.length) { if (stamp) stream[stampKey] = stamp; return []; }
    const page = this.pageSources(world, slot, stream);
    let characters = null;
    const textCodePoints = () => characters ??= this.evaluate(world, `${world.ref}.textCodePoints()`);
    const out = [], deferredJumbo = [], pendingNewInView = []; let bytes = 0, stale = false;
    const idleBudgetMs = waitInViewMs > 0 ? waitInViewMs : MATERIALIZE_IDLE_BUDGET_MS;
    const emitSlice = entry => {
      // Within the budget whole; otherwise the next slice (offset/total in base64 characters).
      const data = entry.resource.data_base64, offset = entry.offset ?? 0, room = budget - bytes;
      let end = data.length;
      if (end - offset > room) { if (room < MIN_SLICE) return; end = offset + Math.floor(room / 4) * 4; }
      bytes += end - offset; entry.offset = end; entry.sent = end === data.length; if (entry.sent) entry.sentAt = stream.issued + 1; // this packet's sequence (packets are serial)
      out.push(!offset && entry.sent ? entry.resource : { ...entry.resource, data_base64: data.slice(offset, end), offset, total: data.length });
    };
    const commitReadyBody = async (entry, body, { pendingUntil = 0, provisional = false, provisionalSettled = 0, provisionalRefresh = false, priorResourceId = null } = {}) => {
      if (body && entry.kind === 'font') { const whole = body; body = await this.subsetFont(world, whole, textCodePoints); if (body !== whole) Object.assign(entry, { whole, shown: body }); }
      let mime_type = body && body.length <= RESOURCE_BYTES ? mirrorResourceType(body, entry.kind === 'sprite' ? 'image' : entry.kind) : null;
      if (!mime_type && entry.kind === 'image' && body && body.length <= RESOURCE_BYTES) {
        const sourceType = transcodableImageType(body);
        if (sourceType) {
          const encoded = await this.evaluate(world, `${world.ref}.transcode(${JSON.stringify(body.toString('base64'))},${JSON.stringify(sourceType)})`, true).catch(() => null);
          if (typeof encoded === 'string' && encoded.length && encoded.length <= Math.ceil(RESOURCE_BYTES / 3) * 4) {
            const transcoded = Buffer.from(encoded, 'base64');
            if (transcoded.length <= RESOURCE_BYTES) { body = transcoded; mime_type = mirrorResourceType(body, 'image'); }
          }
        }
      }
      if (entry.kind === 'sprite') { const clean = mime_type === 'image/svg+xml' ? await this.evaluate(world, `${world.ref}.sprite(${JSON.stringify(body.toString('utf8'))})`).catch(() => null) : null; body = typeof clean === 'string' ? Buffer.from(clean, 'utf8') : null; if (!body) mime_type = null; }
      if (!mime_type) return false;
      if (entry.kind === 'image' && mime_type === 'image/svg+xml') { const hash = new URL(entry.url).hash.slice(1); if (hash) { const text = body.toString('utf8'), pinned = svgTargetPinned(text, hash); if (pinned !== text) body = Buffer.from(pinned, 'utf8'); } }
      const nextResource = { key: entry.key, resource_id: createHash('sha256').update(body).digest('hex'), mime_type, data_base64: body.toString('base64') };
      entry.pendingUntil = pendingUntil;
      entry.provisional = provisional;
      entry.provisionalSettled = provisionalSettled;
      entry.provisionalResourceId = provisional ? nextResource.resource_id : null;
      if (provisionalRefresh) {
        if (nextResource.resource_id === priorResourceId) {
          if (entry.sent) {
            if (!provisional && !entry.resource) entry.url = '';
            return 'unchanged';
          }
        } else {
          entry.sent = false; entry.offset = 0; entry.previewed = false; entry.preview = null;
        }
      }
      entry.state = 'ok'; entry.resource = nextResource;
      return true;
    };
    const emitEntry = async entry => {
      const size = near?.get(entry.key);
      if (size && moving && entry.resource.data_base64.length > PREVIEW_MIN_BASE64 && PREVIEW_TYPES.has(entry.resource.mime_type)) {
        if (entry.previewed) return;
        const svg = entry.preview ??= await this.evaluate(world, `${world.ref}.preview(${JSON.stringify(entry.resource.data_base64)},${JSON.stringify(entry.resource.mime_type)},${size[0]},${size[1]})`, true).catch(() => null);
        if (typeof svg === 'string') {
          const data = Buffer.from(svg, 'utf8'), size64 = Math.ceil(data.length / 3) * 4;
          if (bytes + size64 > budget) return;
          entry.previewed = true; entry.preview = null; bytes += size64;
          out.push({ key: entry.key, resource_id: createHash('sha256').update(data).digest('hex'), mime_type: 'image/svg+xml', data_base64: data.toString('base64') });
          return;
        }
      }
      if (entry.kind === 'font' && stream?.knownFonts?.has(entry.resource.resource_id.slice(0, 24))) {
        entry.sent = true; entry.sentAt = stream.issued + 1;
        out.push({ key: entry.key, resource_id: entry.resource.resource_id, mime_type: entry.resource.mime_type, data_base64: '', retained: true });
        return;
      }
      if (entry.kind === 'font' && entry.resource.data_base64.length > JUMBO_FONT_BASE64 && !entry.jumbo) {
        entry.jumbo = true;
        if (!deferJumbo) deferredJumbo.push(entry);
        return;
      }
      emitSlice(entry);
    };
    const targetId = stream ? this.host.tabs?.get?.(stream.tab_id)?.target_id : null;
    // documentIdsByTarget tracks each target's top-level document; a child frame's own
    // loaderId differs from its tab's document_id, so child slots check the tab document,
    // whether the slot still owns this child world, and any tracked OOPIF target navigation.
    const expectedDoc = slot ? stream?.document_id : (world?.frame?.loaderId ?? stream?.document_id);
    const oopifTarget = slot && world?.frame?.oopif ? world.frame.id : null;
    const expectedOopifDoc = oopifTarget ? (world.documentId ?? world.frame.loaderId ?? null) : null;
    for (const [at, entry] of due.entries()) {
      if (bytes >= budget || out.length >= maxItems) break;
      const hasProduced = produced || out.length > 0;
      if (yieldOnInput && (stream?.inputAt ?? 0) > inputMark) break;
      if (yieldOnInput && hasProduced && Date.now() - startedAt >= MATERIALIZE_TIME_BUDGET_MS) break;
      if (yieldOnInput && at > 0 && Date.now() - startedAt >= idleBudgetMs) break;
      if (targetId && expectedDoc) {
        const live = this.host.browser?.documentIdsByTarget?.get?.(targetId);
        if (live && live !== expectedDoc) { stale = true; break; }
      }
      if (slot && stream?.frameSlots && stream.frameSlots.get(slot)?.child !== world) { stale = true; break; }
      if (oopifTarget && expectedOopifDoc) {
        const liveChild = this.host.browser?.documentIdsByTarget?.get?.(oopifTarget);
        if (liveChild && liveChild !== expectedOopifDoc) { stale = true; break; }
      }
      entry.triedAt = stream?.loadedCount;
      const settledNow = this.host.browser?.responseBodies?.settled ?? 0;
      const provisionalRefresh = entry.state === 'ok' && (
        (entry.provisional === true && entry.provisionalSettled !== settledNow)
        || entry.reading?.provisionalRefresh === true
      );
      if (entry.state !== 'ok' || provisionalRefresh) {
        for (const next of due.slice(at, at + READS_AT_ONCE)) this.startReading(page, next, stream);
        const priorResourceId = provisionalRefresh ? (entry.resource?.resource_id ?? entry.provisionalResourceId ?? null) : null;
        const read = await this.readSource(page, entry, stream);
        let body = read?.body;
        const pendingUntil = read?.pendingUntil ?? 0;
        const provisional = read?.provisional === true;
        const provisionalSettled = provisional ? (read?.provisionalSettled ?? 0) : 0;
        if (body === undefined) {
          if (provisionalRefresh) {
            if (pendingUntil > 0) entry.pendingUntil = pendingUntil;
            if (!read?.pendingBg) entry.provisionalSettled = settledNow;
            continue;
          }
          entry.pendingUntil = pendingUntil;
          entry.state = 'waiting';
          if (read?.pendingBg && waitInViewMs > 0 && entry.bgFetch?.promise && (entry.kind === 'font' || viewportOnly || near?.has(entry.key))) {
            pendingNewInView.push({ entry, bg: entry.bgFetch, provisional, provisionalSettled });
          }
          continue;
        }
        let committed = await commitReadyBody(entry, body, { pendingUntil, provisional, provisionalSettled, provisionalRefresh, priorResourceId });
        // Fallback for decoded same-origin/CORS <img> elements whose response body was evicted
        // and whose uncacheable/no-store fallback fetch failed; cross-origin tainted images return null.
        // Accept only wire-safe raster image/webp from canvas readback (never raw SVG).
        if (!committed && entry.kind === 'image' && !provisionalRefresh) {
          const localKey = slot ? `r${Number(entry.key.slice(1)) - slot * 1e6}` : entry.key;
          const encoded = await this.evaluate(world, `${world.ref}.imagePixels(${JSON.stringify(localKey)},${JSON.stringify(entry.url)})`, true).catch(() => null);
          if (typeof encoded === 'string' && encoded.length && encoded.length <= Math.ceil(RESOURCE_BYTES / 3) * 4) {
            const pixels = Buffer.from(encoded, 'base64');
            if (pixels.length <= RESOURCE_BYTES && mirrorResourceType(pixels, 'image') === 'image/webp') {
              committed = await commitReadyBody(entry, pixels, { pendingUntil, provisional, provisionalSettled, provisionalRefresh, priorResourceId });
            }
          }
        }
        if (committed === 'unchanged') continue;
        if (!committed) {
          if (provisionalRefresh) {
            if (provisional) entry.provisionalSettled = provisionalSettled;
            else {
              entry.provisional = false; entry.provisionalSettled = 0; entry.provisionalResourceId = null;
              if (entry.sent && !entry.resource) entry.url = '';
            }
            continue;
          }
          if (read?.needsCached) {
            if (entry.bgFailed) {
              entry.pendingUntil = 0; entry.provisional = false; entry.provisionalSettled = 0; entry.provisionalResourceId = null;
              entry.state = provisional ? 'waiting' : 'failed';
              continue;
            }
            if (stream) {
              const started = this.startBackgroundCachedFetch(stream, world, entry, provisional, provisionalSettled);
              entry.bgThrottled = !started;
              entry.pendingUntil = 0;
              entry.state = 'waiting';
              if (started && waitInViewMs > 0 && entry.bgFetch?.promise && (entry.kind === 'font' || viewportOnly || near?.has(entry.key))) {
                pendingNewInView.push({ entry, bg: entry.bgFetch, provisional, provisionalSettled });
              }
              continue;
            }
          }
          entry.pendingUntil = 0; entry.provisional = false; entry.provisionalSettled = 0; entry.provisionalResourceId = null;
          if (read?.bgFailed) { entry.state = provisional ? 'waiting' : 'failed'; continue; }
          entry.tries++; entry.state = entry.tries >= 3 ? 'failed' : 'waiting'; continue;
        }
      }
      await emitEntry(entry);
    }
    // Limit (a): NEW in-view content waits at most waitInViewMs (100 ms) total for fonts or in-view pictures
    // Chrome already shows via HTTP cache; after that the packet ships without them and background fetches follow.
    if (pendingNewInView.length > 0 && !stale && bytes < budget && out.length < maxItems) {
      const leftMs = (startedAt + waitInViewMs) - Date.now();
      if (leftMs > 0 && !(yieldOnInput && (stream?.inputAt ?? 0) > inputMark)) {
        let timer;
        await Promise.race([
          Promise.allSettled(pendingNewInView.map(item => item.bg.promise)),
          new Promise(resolve => { timer = setTimeout(resolve, leftMs); }),
        ]).finally(() => { clearTimeout(timer); });
      }
      for (const { entry, bg } of pendingNewInView) {
        if (bytes >= budget || out.length >= maxItems) break;
        if (!bg.done || entry.bgFetch !== bg || !bg.result?.body) continue;
        entry.bgFetch = null;
        const ok = await commitReadyBody(entry, bg.result.body, {
          pendingUntil: bg.result.pendingUntil ?? 0,
          provisional: bg.result.provisional === true,
          provisionalSettled: bg.result.provisionalSettled ?? 0,
        });
        if (ok === true) await emitEntry(entry);
      }
    }
    if (!stale) for (const entry of deferredJumbo) { if (bytes >= budget) break; emitSlice(entry); }
    // What was read ahead and did not fit serves the next packet; no more than one round of it is kept.
    const ahead = [...stream?.resources?.values() ?? []].filter(entry => entry.reading);
    for (const entry of ahead.slice(0, -READS_AT_ONCE)) entry.reading = null;
    return out;
  }
  // The reads of one packet from one document. What the page has loaded is asked at most once for all of them.
  pageSources(world, slot, stream = null) {
    let loaded = null, frames = null;
    const frameKey = stream ? `${stream.loadedCount ?? -1}|${stream.frames?.size ?? 0}|${this.host.browser?.responseBodies?.settled ?? 0}` : null;
    return {
      world,
      loaded: () => loaded ??= this.evaluate(world, `${world.ref}.loaded()`).then(keys => new Set(keys.map(key => slot ? `r${slot * 1e6 + Number(key.slice(1))}` : key))),
      frames: () => frames ??= (frameKey && world._cachedFrames?.key === frameKey ? world._cachedFrames.promise : (() => {
        const promise = this.resourceTree(world).then(({ frameTree }) => {
          const tree = new Map(), collect = node => { for (const r of node.resources ?? []) tree.set(r.url, node.frame.id); for (const child of node.childFrames ?? []) collect(child); };
          collect(frameTree);
          return tree;
        });
        if (frameKey) {
          world._cachedFrames = { key: frameKey, promise };
          promise.catch(() => { if (world._cachedFrames?.promise === promise) world._cachedFrames = null; });
        }
        return promise;
      })()),
    };
  }
  startReading(page, entry, stream = null) {
    const settledNow = this.host.browser?.responseBodies?.settled ?? 0;
    const provisionalRefresh = entry.state === 'ok' && entry.provisional === true && entry.provisionalSettled !== settledNow;
    if ((entry.state === 'ok' && !provisionalRefresh) || (entry.reading?.page.world === page.world && (!provisionalRefresh || entry.reading.settled === settledNow))) return;
    const result = this.sourceBody(page, entry, stream);
    result.catch(() => {}); // reported where it is awaited
    entry.reading = { page, result, provisionalRefresh, settled: settledNow };
  }
  // The source's bytes plus provisional/pending metadata, or body=undefined while the page has not loaded it.
  async readSource(page, entry, stream = null) {
    const { reading } = entry;
    entry.reading = null;
    if (reading?.page === page) return reading.result;
    // Read ahead for an earlier packet: its completed bytes hold, its miss or provisional fallback may be over.
    const prior = await reading?.result?.catch?.(() => null);
    if (prior?.body && !prior.provisional) return prior;
    return this.sourceBody(page, entry, stream);
  }
  startBackgroundCachedFetch(stream, world, entry, provisional, provisionalSettled) {
    if (entry.bgFetch?.world === world || entry.bgFailed) return true;
    if ((stream.bgFetchActive ?? 0) >= MAX_BG_RESOURCE_FETCHES) return false;
    entry.bgThrottled = false;
    const epoch = stream.bgFetchEpoch ?? 0;
    stream.bgFetchActive = (stream.bgFetchActive ?? 0) + 1;
    const slot = entry.slot ?? 0;
    const bg = { world, done: false, result: null, promise: null };
    entry.bgFetch = bg;
    bg.promise = this.cached(world, entry.url).catch(() => null).then(body => {
      // Navigation resets the count. Replacing a frame keeps the count but changes which fetch owns the result.
      if (stream.disposed || (stream.bgFetchEpoch ?? 0) !== epoch) return;
      stream.bgFetchActive--;
      if (stream.resources?.get(entry.key) !== entry || entry.bgFetch !== bg) return;
      const liveWorld = slot ? stream.frameSlots?.get(slot)?.child === world : stream.world === world;
      if (body) {
        bg.done = true;
        bg.result = { body, pendingUntil: 0, provisional, provisionalSettled };
        stream.bgSettledSeq = (stream.bgSettledSeq ?? 0) + 1;
        if (liveWorld) this.wake(stream);
      } else {
        entry.bgFailed = true;
        entry.bgFetch = null;
        entry.pendingUntil = 0;
        entry.provisional = false;
        entry.provisionalSettled = 0;
        entry.provisionalResourceId = null;
        entry.state = provisional ? 'waiting' : 'failed';
        if (liveWorld && [...stream.resources.values()].some(r => r.bgThrottled)) {
          stream.bgSettledSeq = (stream.bgSettledSeq ?? 0) + 1;
          this.wake(stream);
        }
      }
    });
    return true;
  }
  async sourceBody(page, entry, stream = null) {
    if (entry.url.startsWith('data:')) return { body: dataUrlBytes(entry.url), pendingUntil: 0, provisional: false, provisionalSettled: 0 };
    const { world } = page, unhashedUrl = entry.url.includes('#') ? entry.url.slice(0, entry.url.indexOf('#')) : entry.url;
    // A completed response already proves the exact frame/document fetched
    // its bytes. Ask the renderer only on the existing fallback cache miss.
    let body = await this.resourceBody(world, entry.url) ?? (unhashedUrl !== entry.url ? await this.resourceBody(world, unhashedUrl) : null);
    if (body) return { body, pendingUntil: 0, provisional: false, provisionalSettled: 0 };
    // Do not fall back to Page.getResourceContent while the frame still has an in-flight
    // response for this URL (bounded to INFLIGHT_FALLBACK_WAIT_MS and excluding endless
    // multipart/x-mixed-replace streams): Chromium returns partial bytes (e.g. a truncated
    // progressive JPEG) that would pass magic-byte sniffing and stay cached permanently.
    const pendingUntil = Math.max(
      this.resourcePendingUntil(world, entry.url),
      unhashedUrl !== entry.url ? this.resourcePendingUntil(world, unhashedUrl) : 0,
    );
    if (pendingUntil > 0) return { body: undefined, pendingUntil, provisional: false, provisionalSettled: 0 };
    if (entry.bgFetch?.world === world) {
      if (entry.bgFetch.done) {
        const done = entry.bgFetch;
        entry.bgFetch = null;
        return done.result;
      }
      return { body: undefined, pendingUntil: 0, pendingBg: true, provisional: false, provisionalSettled: 0 };
    }
    const settledNow = this.host.browser?.responseBodies?.settled ?? 0;
    const stillInFlight = this.resourceInFlight(world, entry.url) || (unhashedUrl !== entry.url && this.resourceInFlight(world, unhashedUrl));
    // The response index itself proves this exact frame/document fetched
    // the URL. A cache miss retains the existing Resource Timing/tree gate.
    const loadedKeys = await page.loaded(), frameMap = loadedKeys.has(entry.key) ? null : await page.frames();
    if (!loadedKeys.has(entry.key) && !frameMap.has(entry.url) && !frameMap.has(unhashedUrl)) {
      return { body: undefined, pendingUntil: 0, provisional: stillInFlight, provisionalSettled: stillInFlight ? settledNow : 0 };
    }
    const resolvedFrames = frameMap ?? await page.frames();
    const frameUrl = resolvedFrames.has(entry.url) ? entry.url : unhashedUrl;
    const frameId = resolvedFrames.get(frameUrl);
    if (frameId) try { const reply = await world.connection.send('Page.getResourceContent', { frameId, url: frameUrl }, world.sessionId); body = reply.base64Encoded ? Buffer.from(reply.content, 'base64') : Buffer.from(reply.content, 'utf8'); } catch { body = null; }
    if (body) return { body, pendingUntil: 0, provisional: stillInFlight, provisionalSettled: stillInFlight ? settledNow : 0 };
    // Row 3090: never await Network.loadNetworkResource directly inside the packet loop; let materializeWorld try
    // local decoded imagePixels first, then fetch beside the packet once if still missing.
    if (entry.bgFailed) return { body: null, bgFailed: true, pendingUntil: 0, provisional: stillInFlight, provisionalSettled: stillInFlight ? settledNow : 0 };
    if (stream) return { body: null, needsCached: true, pendingUntil: 0, provisional: stillInFlight, provisionalSettled: stillInFlight ? settledNow : 0 };
    const out = await this.cached(world, entry.url).catch(() => null);
    return { body: out, ...(out ? {} : { bgFailed: true }), pendingUntil: 0, provisional: stillInFlight, provisionalSettled: stillInFlight ? settledNow : 0 };
  }
  // MP-10 first-visit bytes: a large face travels as the glyphs the page can show. A face the subsetter does not read
  // (WOFF 1, a collection) travels whole, and the timing event says so.
  async subsetFont(world, body, characters = async () => this.evaluate(world, `${world.ref}.textCodePoints()`)) {
    const at = timestamp();
    try {
      const subset = await this.fontSubsets.subset(body, characters);
      this.host.timing?.event?.('mirror2_font_subset', { whole_bytes: body.length, subset_bytes: subset?.length ?? 0, ms: Math.round(timestamp() - at) });
      return subset ?? body;
    } catch (error) {
      this.host.timing?.event?.('mirror2_font_subset', { whole_bytes: body.length, subset_bytes: 0, error: String(error?.message ?? error).slice(0, 120) });
      return body;
    }
  }
  async cached(world, url, limit = RESOURCE_BYTES) {
    const { resource } = await world.connection.send('Network.loadNetworkResource', { frameId: world.frame.id, url, options: { disableCache: false, includeCredentials: false } }, world.sessionId);
    if (!resource?.success || !resource.stream || resource.httpStatusCode && (resource.httpStatusCode < 200 || resource.httpStatusCode >= 300)) { if (resource?.stream) await world.connection.send('IO.close', { handle: resource.stream }, world.sessionId).catch(() => {}); return null; }
    const chunks = []; let size = 0;
    try {
      for (;;) {
        const chunk = await world.connection.send('IO.read', { handle: resource.stream, size: 1 << 20 }, world.sessionId);
        const part = chunk.base64Encoded ? Buffer.from(chunk.data, 'base64') : Buffer.from(chunk.data, 'utf8');
        size += part.length; if (size > limit) return null;
        chunks.push(part); if (chunk.eof) break;
      }
    } finally { await world.connection.send('IO.close', { handle: resource.stream }, world.sessionId).catch(() => {}); }
    return Buffer.concat(chunks);
  }
  // `firstPaint` (reset or newly-loaded delta sheets): a large sheet travels as the rules the document uses now, its full text as `full`.
  // `reuseSource` (reset only): same-document resets reuse cached sheetSources; delta reloads always read the latest response.
  // `delivered`: per-stream map of sheet id -> raw source signature already delivered in this epoch; a repeat <link> load
  // event with identical raw response bytes skips re-sanitizing, re-pruning, and re-sending the sheet.
  async sheetOps(world, sheets = [], firstPaint = false, reuseSource = firstPaint, delivered = null) {
    const ops = [], reads = new Map();
    // A page may link one sheet several times (github.com: a 330 KB sheet six times). A first paint prunes it against its
    // root, so only links of the top document share a read; a later change carries the full text, the same for every root.
    // Every link sharing a read records its own delivered signature once the read emits a result.
    const read = sheet => {
      const priorSig = delivered?.get(sheet.id) ?? '';
      const key = firstPaint && !sheet.top ? sheet.id : `${sheet.url}\0${sheet.text ?? ''}\0${priorSig}`;
      if (!reads.has(key)) {
        const delivery = delivered ? { skipSig: priorSig || null, sig: null } : null;
        reads.set(key, {
          delivery,
          promise: this.crossOriginSheet(world, sheet.url, firstPaint ? sheet.id : null, reuseSource, sheet.text, delivery),
        });
      }
      return reads.get(key);
    };
    for (let at = 0; at < sheets.length; at += 4) {
      const batch = await Promise.all(sheets.slice(at, at + 4).map(async sheet => {
        // An unreadable sheet keeps its last copy; an incomplete one is never published (the stream selects video).
        const slot = read(sheet);
        const text = await slot.promise.catch(error => { if (error?.mirrorReason === 'css_incomplete') throw error; return null; });
        if (text === null) return [];
        if (delivered && slot.delivery?.sig) delivered.set(sheet.id, slot.delivery.sig);
        const [css, used] = Array.isArray(text) ? text : [text, null];
        return [typeof used === 'string' && used.length < css.length ? { op: 'css', id: sheet.id, css: used, full: css } : { op: 'css', id: sheet.id, css }];
      }));
      ops.push(...batch.flat());
    }
    return ops;
  }
  // Cross-origin sheets: CDP reads the text regardless of CORS; the page's
  // CSSOM in the isolated world normalizes it, then the same sanitizer runs.
  // A constructed sheet drops @import: imports the page already loaded are read
  // the same way (depth-first, bounded), each under its conditions and sanitized
  // against its own URL, after the importing sheet's leading layer statements.
  // `inline`: an inline sheet's own text, whose imports are read here; `url` is then what its addresses are relative to.
  async crossOriginSheet(world, url, usedBy = null, reuseSource = usedBy !== null, inline = null, delivery = null) {
    let frameOf;
    const frames = async () => {
      if (!frameOf) {
        const { frameTree } = await this.resourceTree(world);
        frameOf = new Map(); const collect = node => { for (const r of node.resources ?? []) frameOf.set(r.url, node.frame.id); for (const child of node.childFrames ?? []) collect(child); }; collect(frameTree);
      }
      return frameOf;
    };
    const sheets = []; let bytes = 0;
    const read = async (href, open, close, depth) => {
      if (sheets.length >= 64) return false;
      // CDP names a request without its fragment; a sheet's `href` keeps it (Amazon's end in `#<revision>`).
      const requested = href.split('#')[0];
      // A read started with the snapshot (prefetchSheets) is this document's; a sheet it missed (loaded later) reads now.
      // Row 487: a layout reset snapshots the same document again; its sheets' bytes are read once per document (its world).
      // Only a snapshot reuses them: a sheet update (the page reloaded or re-linked it, maybe with new CSS) always reads the
      // latest response and refreshes the copy, so a later reset carries the new bytes too.
      const prefetched = world.sheetReads?.get(requested); world.sheetReads?.delete(requested);
      const reads = world.sheetSources ??= new Map();
      let text = reuseSource ? reads.get(requested) : undefined;
      if (text === undefined) text = (await prefetched ?? await this.resourceBody(world, requested, 16 * 1024 * 1024))?.toString('utf8');
      // The network buffer had let go of it: the HTTP cache holds the exact bytes. The frame's own text decodes a response
      // without a charset as Latin-1, on most navigations, so the same sheet differed from page to page and the viewer's
      // retained copy never matched.
      text ??= (await this.cached(world, requested, 16 * 1024 * 1024).catch(() => null))?.toString('utf8');
      if (text === undefined) {
        // A document's own sheet can be missing from its resource tree (Stripe's 3.6 MB login sheet); its frame still has it.
        const frameId = (await frames()).get(requested) ?? world.frame?.id; if (!frameId) return false;
        const reply = await world.connection.send('Page.getResourceContent', { frameId, url: requested }, world.sessionId);
        text = reply.base64Encoded ? Buffer.from(reply.content, 'base64').toString('utf8') : reply.content;
      }
      if (typeof text !== 'string') return false;
      if (reads.has(requested) || reads.size < 64) reads.set(requested, text);
      return expand(text, href, open, close, depth);
    };
    const expand = async (text, href, open, close, depth) => {
      if ((bytes += text.length) > 16 * 1024 * 1024) return false;
      const { layers, imports } = cssImports(text);
      // In source order: the sheet's leading layer statements, its imports, then its own rules.
      if (layers) sheets.push({ text: layers, url: href, open, close });
      if (depth < 8) for (const rule of imports) {
        let next; try { next = new URL(rule.url, href).href; } catch { continue; }
        await read(next, open + rule.open, rule.close + close, depth + 1).catch(() => false);
      }
      sheets.push({ text, url: href, open, close });
      return true;
    };
    if (!await (inline === null ? read(url, '', '', 0) : expand(inline, url, '', '', 0))) return null;
    // A same-site navigation reads the same sheets again. Their normalized text (a lossy sheet's chunk-by-chunk
    // re-parse is most of a large sheet's cost) comes from the last document that parsed the same source under the
    // same wrapper, origin and compatibility mode; only a part not seen before parses in the page.
    world.quirks ??= await this.evaluate(world, "document.compatMode === 'BackCompat'");
    const origin = (() => { try { return new URL(world.frame?.url ?? '').origin; } catch { return ''; } })();
    const keys = sheets.map(sheet => createHash('sha256').update(JSON.stringify([origin, world.quirks, sheet.open, sheet.close, sheet.text])).digest('base64'));
    const deliveredSig = delivery ? `${keys.join('|')}\0${sheets.map(s => s.url).join('|')}` : null;
    if (delivery?.skipSig && delivery.skipSig === deliveredSig) return null;
    const bodies = keys.map(key => this.parsedSheets.take(key));
    const misses = sheets.flatMap(({ text, open, close }, i) => bodies[i] === undefined ? [{ i, text, open, close }] : []);
    if (misses.length) {
      const sources = misses.map(({ text, open, close }) => ({ text, open, close }));
      const parsed = (!world.quirks && await this.parseAside(sources)) || await this.evaluate(world, `(sheets=>{${SERIALIZER}return sheets.map(s=>{let body=parse(s.text);if(s.open)body=parse(s.open+body+s.close);return body})})(${JSON.stringify(sources)})`);
      misses.forEach(({ i }, n) => { bodies[i] = parsed[n]; this.parsedSheets.put(keys[i], parsed[n]); });
    }
    // Sanitizing runs here on that text (the page's own sanitizer, shared verbatim), not in the page: only each part's url()
    // occurrences travel there, to take their per-document resource keys in the sanitizer's order (sheetKeys), and the
    // whole sheet never crosses CDP (a first paint's pruning sends its selectors, and nothing for a sheet the viewer
    // retains: the page's usedCss would answer null for it). A url() is `mr:r<n>` (its occurrence number, the shape of a key, which the sanitizer's
    // last pass requires) until its key is known.
    const drafts = sheets.map((sheet, i) => {
      const draftKey = `${keys[i]}\0${sheet.url}`;
      const cached = this.sanitizedSheets.get(draftKey);
      if (cached !== undefined) { this.sanitizedSheets.delete(draftKey); this.sanitizedSheets.set(draftKey, cached); return cached; }
      const urls = [];
      const css = sanitizeMirrorCss(bodies[i], sheet.url, (value, base, kind, face) => { urls.push(face ? [value, base, kind, face] : [value, base, kind]); return `r${urls.length}`; });
      const densityMedia = densityMediaCss(css);
      const part = { urls, imageSets: imageSetSpans(css).map(({ start, end }) => css.slice(start, end)).join(' '), ...(densityMedia ? { densityMedia } : {}), values: ['href', 'src'].filter(name => VALUE_SELECTOR[name].test(css)) };
      const entry = { urls, css, part, rules: null, selectors: null };
      if (css.length <= this.parsedSheets.chars) {
        this.sanitizedSheets.set(draftKey, entry); this.sanitizedChars += css.length;
        for (const [first, item] of this.sanitizedSheets) {
          if (this.sanitizedSheets.size <= this.parsedSheets.entries && this.sanitizedChars <= this.parsedSheets.chars) break;
          this.sanitizedSheets.delete(first); this.sanitizedChars -= item.css.length;
        }
      }
      return entry;
    });
    const parts = drafts.map(({ part }) => part);
    const applyKeys = (text, keysForPart) => keysForPart?.length ? text.replace(/url\("mr:r(\d+)"\)/g, (_, n) => keysForPart[n - 1] ? `url("mr:${keysForPart[n - 1]}")` : 'none') : text;
    // The selectors are the same with and without the resource keys, so both questions go out together. A viewer may
    // retain a sheet that was prepared before and need no pruning: only the finished text tells, so there the question waits.
    const draft = drafts.map(({ css }) => css).join('');
    const draftSelectors = () => {
      const all = new Set();
      for (const entry of drafts) {
        if (!entry.rules) entry.rules = cssRules(entry.css);
        if (!entry.selectors) entry.selectors = [...ruleSelectors(entry.rules)];
        for (const selector of entry.selectors) all.add(selector);
      }
      return [...all];
    };
    const askUsed = async () => { const selectors = draftSelectors(); return selectors.length ? { selectors, flags: await this.evaluate(world, `${world.ref}.usedSelectors(${JSON.stringify(usedBy)},${JSON.stringify(selectors)})`) } : null; };
    const mayBeRetained = world.retainedSheets?.size && (!misses.length || world.retainedSheets.has(sheetDigest(draft)));
    const prunes = usedBy !== null && draft.length >= FIRST_PAINT_SHEET, early = prunes && !mayBeRetained ? askUsed() : null;
    early?.catch(() => {}); // reported where it is used
    const resourceKeys = await this.evaluate(world, `${world.ref}.sheetKeys(${JSON.stringify(parts)})`);
    const css = drafts.map(({ css }, i) => applyKeys(css, resourceKeys[i])).join('');
    // A first paint prunes the rules no element uses. The page answers only which selectors are in use (usedSelectors, the
    // same matcher as usedCss); the kernel keeps the rules, so the page never re-parses the sheet behind its own work.
    // Reuse each part's parsed draft rules and substitute resource keys into the smaller pruned output instead of running cssRules a second time.
    let used = null;
    if (prunes && !world.retainedSheets?.has(sheetDigest(css))) {
      const { selectors, flags } = await (early ?? askUsed()) ?? {};
      if (typeof flags === 'string' && flags.length === selectors.length) {
        const keep = new Map(selectors.map((selector, n) => [selector, flags[n] === '1']));
        used = drafts.map((entry, i) => applyKeys(prunedCss(entry.rules ??= cssRules(entry.css), selector => keep.get(selector)), resourceKeys[i])).join('');
      }
    }
    if (delivery) delivery.sig = deliveredSig;
    return used === null ? css : [css, used];
  }
  // Opaque regions as lossless stills, refreshed at most once a second until phase 3
  // binds them to video rows: a canvas or video as its own pixels; plugins, closed
  // roots, unattached frames and tainted media as viewport screenshot crops, which
  // a transformed or filtered region cannot use (labelled video fallback).
  async regionBoxes(stream, tab, signal) {
    assertNotCancelled(signal);
    const world = stream.world;
    if (!world || world.connection !== this.host.browser.connection || !world.connection.isOpen()) throw new Error('MP-11: region document unavailable');
    // The committed owner fences navigation/detach while a busy renderer delays frame-tree reads.
    const owner=captureDocumentOwner(this.host.browser,tab,world.connection,world.sessionId);
    const current=()=>owner?owner.assertCurrent():assertCurrentDocument(world.connection,world.sessionId,tab.target_id,tab.document_id);
    await current();
    await this.protectTargets(world, tab, maskPolicy(stream, this.host.protection));
    const boxes = [...(await this.evaluate(world, `${world.ref}.regionBoxes()`)).filter(b => !stream.frames.has(b.id) && !stream.deferredFrames?.has(b.id)), ...await this.frames.regionBoxes(stream, world, tab, maskPolicy(stream, this.host.protection))];
    await current();
    assertNotCancelled(signal); return boxes;
  }
  // Row 1218 Fix 6: targeted single-region re-measure for an active lease. Preserves every MP-11
  // document and protection fence without running full-page coveredBy() GPU readbacks or sibling
  // canvas deduplication on every 4 Hz periodic check.
  async regionBox(stream, tab, regionId, signal) {
    assertNotCancelled(signal);
    const subframe = typeof regionId === 'string' && (regionId.includes(':') || slotOf(regionId) > 0);
    if (this.regionBoxes !== Mirror2.prototype.regionBoxes || subframe) {
      const boxes = await this.regionBoxes(stream, tab, signal);
      const box = boxes.find(b => b.id === regionId);
      return box ? { box } : { missing: subframe ? 'subframe' : 'missing' };
    }
    const world = stream.world;
    if (!world || world.connection !== this.host.browser.connection || !world.connection.isOpen()) throw new Error('MP-11: region document unavailable');
    const owner = captureDocumentOwner(this.host.browser, tab, world.connection, world.sessionId);
    const current = () => owner ? owner.assertCurrent() : assertCurrentDocument(world.connection, world.sessionId, tab.target_id, tab.document_id);
    await current();
    await this.protectTargets(world, tab, maskPolicy(stream, this.host.protection));
    if (stream.frames.has(regionId) || stream.deferredFrames?.has(regionId)) {
      await current();
      assertNotCancelled(signal);
      return { missing: 'frame' };
    }
    const result = await this.evaluate(world, `${world.ref}.measureRegion(${JSON.stringify(regionId)})`);
    await current();
    assertNotCancelled(signal);
    return result && typeof result === 'object' ? result : { missing: 'shape' };
  }
  async opaqueBoxes(world, stream, viewport = null) { return [...(await this.evaluate(world, `${world.ref}.opaqueBoxes()`)).filter(b => !b.foreign || (!stream.frames.has(b.id) && !stream.deferredFrames?.has(b.id))), ...await this.frames.opaqueBoxes(stream, world, viewport)]; }
  async tiles(world, tab, stream, reset, still, none = false, force = false, freshKinds = null) {
    // No opaque region in the page and no attached frame: nothing to place or capture. A DOM echo does not wait
    // for an evaluation in the page's next task (MP-08 click path, 8-12 ms behind a busy source page).
    if (none && !stream.frames.size) { stream.tileKeys = ''; stream.tilesPending = false; stream.hasOpaque = false; stream.scrollTilesPending = false; stream.inkStills?.clear(); stream.dormantInkStills?.clear(); return []; }
    // MP-08/MP-10: a DOM packet right after viewer input carries no still; its regions (and the 25% budget)
    // are measured by the next quiet packet, so an echo does not wait for an evaluation in a busy page.
    if (!reset && !still && this.recentInput(stream)) { stream.tilesPending = true; return []; }
    if (!reset && !force && !this.scrollTilesDue(stream) && !stream.tilesPending && stream.tileKeys && !this.hasUnbackedTiles(stream)) return [];
    if (!reset && !force && (Date.now() - stream.tilesAt < TILE_REFRESH_MS || (!still && stream.tileKeys !== ''))) {
      if (!stream.tileKeys) stream.tilesPending = true;
      return [];
    }
    stream.tilesPending = false;
    const scrollMark = stream.movedAt;
    const viewport = this.host.pageSize(tab.tab_id);
    const area = b => b.ink ?? b.box;
    const visibleAreaOf = b => {
      const [bx, by, bw, bh] = area(b);
      const w = Math.max(0, Math.min(viewport.width, bx + bw) - Math.max(0, bx));
      const h = Math.max(0, Math.min(viewport.height, by + bh) - Math.max(0, by));
      return w * h;
    };
    const allBoxes = await this.opaqueBoxes(world, stream, viewport);
    const nearVideos = allBoxes.filter(b => b.nearVideo === true);
    let boxes = allBoxes.filter(b => !b.nearVideo && visibleAreaOf(b) > 0);
    stream.tileKeys = boxes.map(b => b.id).join(',');
    const clearScrollTiles = () => { if (stream.movedAt === scrollMark) stream.scrollTilesPending = false; };
    // The viewer keeps a still until replaced: unchanged pixels are not sent again.
    if (reset || !stream.tileHashes) stream.tileHashes = new Map();
    // T3: the regions whose last sent still was proven opaque from its own pixels (elementPixels' `opaque`), never shown.
    if (reset || !stream.opaqueStills) stream.opaqueStills = new Set();
    // Regions whose viewer still is a real picture (not CLEAR_STILL): a clear readback replaces one only when proven (own.flat).
    if (reset || !stream.realStills) stream.realStills = new Set();
    // Closed-root hosts whose viewer currently draws an external ink still (`b.ink`) and hosts cleared once their modal closed.
    if (reset || !stream.inkStills) stream.inkStills = new Set();
    if (reset || !stream.dormantInkStills) stream.dormantInkStills = new Set();
    // Row 2842: kernel-owned bounded FIFO/LRU of <video> stills so off-screen video stills stay <= MAX_NEAR_VIDEO_STILLS
    // in lockstep between kernel and viewer (evictions emit CLEAR_STILL so scroll-back always re-captures cleanly).
    if (reset || !stream.videoStills) stream.videoStills = new Set();
    // Skip re-probing unreadable/clear overBudget startOnly and pendingNear regions on every scroll packet
    // until their size, attributes, video decode gen, or discrete page input changes (or document resets).
    if (reset || !stream.unreadableStills) stream.unreadableStills = new Map();
    const visibleIds = new Set(boxes.map(b => b.id));
    const missingInk = !reset && stream.inkStills.size ? [...stream.inkStills].filter(id => !visibleIds.has(id)) : [];
    const hasPendingVideoEvictions = !reset && (stream.videoStills?.size ?? 0) > MAX_NEAR_VIDEO_STILLS;
    if (!boxes.length && !nearVideos.length && !hasPendingVideoEvictions && !missingInk.length) {
      if (reset || force || (still && this.scrollTilesDue(stream))) clearScrollTiles();
      if (still && stream.tilesDirtyAt) {
        const now = Date.now();
        stream.tilesInputAt = Math.max(stream.tilesInputAt ?? 0, stream.tilesDirtyAt, Math.min(stream.inputAt || now, now));
        if (stream.inputTileWakeTimer) { clearTimeout(stream.inputTileWakeTimer); stream.inputTileWakeTimer = null; }
      }
      return [];
    }
    if (!still) { if (missingInk.length) stream.tilesPending = true; return []; }
    clearScrollTiles();
    const tileCaptureAt = Date.now();
    stream.tilesAt = tileCaptureAt;
    if (stream.tilesDirtyAt) {
      stream.tilesInputAt = Math.max(stream.tilesInputAt ?? 0, stream.tilesDirtyAt, Math.min(stream.inputAt || tileCaptureAt, tileCaptureAt));
      if (stream.inputTileWakeTimer) { clearTimeout(stream.inputTileWakeTimer); stream.inputTileWakeTimer = null; }
    }
    const unreadableKey = b => `${Math.round(b.box[2])}x${Math.round(b.box[3])}:${stream.attrSequence?.get(b.id) ?? 0}:${b.video || b.nearVideo ? (stream.videoReadyGen ?? 0) : (stream.inputAt ?? 0)}`;
    const markUnreadable = b => {
      if (stream.unreadableStills.size >= 256 && !stream.unreadableStills.has(b.id)) stream.unreadableStills.delete(stream.unreadableStills.keys().next().value);
      stream.unreadableStills.set(b.id, unreadableKey(b));
    };
    const currentNearIds = new Set(nearVideos.map(b => b.id));
    const isKnownTile = id => {
      if (typeof id !== 'string' || !id) return false;
      if (freshKinds?.has(id)) return VALID_TILE_NODE_ID.test(id) && freshKinds.get(id) === 'tile';
      if (!reset && stream.regionRecords) return VALID_TILE_NODE_ID.test(id) && stream.regionRecords.get(id)?.kind === 'tile';
      return true;
    };
    const validTilePayload = tile =>
      tile && Number.isFinite(tile.x) && Number.isFinite(tile.y)
      && Number.isFinite(tile.width) && Number.isFinite(tile.height)
      && tile.width > 0 && tile.height > 0
      && typeof tile.data_base64 === 'string' && tile.data_base64.length <= MAX_TILE_BYTES;
    const forgetTile = id => {
      stream.inkStills.delete(id);
      stream.dormantInkStills.delete(id);
      stream.videoStills.delete(id);
      stream.tileHashes.delete(id);
      stream.realStills.delete(id);
      stream.opaqueStills.delete(id);
      stream.unreadableStills.delete(id);
    };
    const trackVideoStill = id => {
      stream.videoStills.delete(id);
      stream.videoStills.add(id);
    };
    const evictOffscreenVideoStills = () => {
      let offscreenCount = 0;
      for (const id of stream.videoStills) if (!visibleIds.has(id)) offscreenCount++;
      while (offscreenCount > MAX_NEAR_VIDEO_STILLS) {
        let victim = null;
        for (const cand of stream.videoStills) {
          if (!visibleIds.has(cand) && !currentNearIds.has(cand)) { victim = cand; break; }
        }
        if (!victim) {
          for (const cand of stream.videoStills) {
            if (!visibleIds.has(cand)) { victim = cand; break; }
          }
        }
        if (!victim) break;
        if (!isKnownTile(victim)) {
          stream.videoStills.delete(victim);
          stream.tileHashes.delete(victim);
          stream.realStills.delete(victim);
          stream.opaqueStills.delete(victim);
          stream.unreadableStills.delete(victim);
          offscreenCount--;
          continue;
        }
        if (out.length >= MAX_PACKET_TILES) {
          stream.tilesPending = true;
          break;
        }
        stream.videoStills.delete(victim);
        stream.tileHashes.delete(victim);
        stream.realStills.delete(victim);
        stream.opaqueStills.delete(victim);
        stream.unreadableStills.delete(victim);
        out.push({ node_id: victim, x: 0, y: 0, width: 1, height: 1, data_base64: CLEAR_STILL });
        offscreenCount--;
      }
    };
    const scale = this.host.scales.get(tab.tab_id) ?? 1, out = [], shots = [];
    // A still that does not fit what is left of the packet's budget, even at the lowest density, follows at the next refresh.
    // T3: each region's own pixels may take an even share of what is left, so the first of two stills over one box (subvysion:
    // a hidden video under the canvas that paints it) cannot leave the one on top at a lower density; a share it leaves unused
    // goes to the regions after it.
    let budget = STILL_PACKET_BYTES;

    const send = (id, { opaque, ...tile }) => {
      if (!isKnownTile(id) || !validTilePayload(tile)) return false;
      const digest = createHash('sha256').update(`${tile.x},${tile.y},${tile.width},${tile.height},${tile.data_base64}`).digest('hex');
      if (stream.tileHashes.get(id) === digest) return false;
      if (out.length >= MAX_PACKET_TILES) { stream.tilesPending = true; return false; }
      stream.tileHashes.set(id, digest);
      budget -= tile.data_base64.length;
      out.push({ node_id: id, ...tile });
      if (opaque === true) stream.opaqueStills.add(id); else stream.opaqueStills.delete(id);
      if (tile.data_base64 === CLEAR_STILL) stream.realStills.delete(id); else { stream.realStills.add(id); stream.unreadableStills.delete(id); }
      return true;
    };
    if (missingInk.length) {
      const bySlot = new Map();
      for (const id of missingInk) {
        const slot = slotOf(id);
        let list = bySlot.get(slot);
        if (!list) bySlot.set(slot, list = []);
        list.push(id);
      }
      for (const [slot, ids] of bySlot) {
        const owner = slot ? stream.frameSlots?.get(slot)?.child : world;
        if (!owner) { for (const id of ids) forgetTile(id); continue; }
        const localIds = slot ? ids.map(localId) : ids;
        const check = await this.evaluate(owner, `${owner.ref}.emptyInk(${JSON.stringify(localIds)})`, true).catch(() => null);
        if (!check || typeof check !== 'object') continue;
        for (const lid of check.gone ?? []) forgetTile(slot ? rebaseId(lid, slot) : lid);
        for (const lid of check.clear ?? []) {
          const id = slot ? rebaseId(lid, slot) : lid;
          if (!isKnownTile(id)) { forgetTile(id); continue; }
          if (out.length >= MAX_PACKET_TILES) { stream.tilesPending = true; continue; }
          send(id, { x: 0, y: 0, width: 1, height: 1, data_base64: CLEAR_STILL });
          stream.inkStills.delete(id);
          stream.dormantInkStills.add(id);
        }
      }
    }
    // Row 2961: skip a still ONLY when a bound live region display has actually presented its first frame.
    // Row 448 + Row 2961: when unpresented regions exceed 60% of the viewport on a headed display, keep one compact
    // elementPixels start picture where a video or canvas gives its own pixels (!realStills.has(id)), and never
    // fall through to a whole-page Page.captureScreenshot (shots).
    if (!reset) boxes = boxes.filter(b => !this.hasPresentedRegion(stream, b.id));
    const overBudget = this.host.h264 !== false && this.host.chromium?.display && regionOverBudget(boxes.filter(b => b.box[2] > 0 && b.box[3] > 0), viewport);
    if (overBudget) {
      boxes = boxes
        .filter(b => !(b.box[2] > 0 && b.box[3] > 0) || (!b.foreign && !b.posterOnly && !stream.realStills.has(b.id) && stream.unreadableStills.get(b.id) !== unreadableKey(b)))
        .map(b => (b.box[2] > 0 && b.box[3] > 0 ? { ...b, startOnly: true } : b));
    }
    const pendingNear = nearVideos
      .filter(b => !b.foreign && !slotOf(b.id) && !stream.realStills.has(b.id) && !this.hasPresentedRegion(stream, b.id) && stream.unreadableStills.get(b.id) !== unreadableKey(b))
      .slice(0, MAX_NEAR_VIDEO_STILLS);
    if (!boxes.length && !pendingNear.length && !hasPendingVideoEvictions) return out;
    // T3: a region an opaque still covers from above (coveredBy) is never seen: the regions on top take the budget first, and a
    // covered one is skipped while its cover's still in the viewer was proven opaque (opaqueStills); otherwise it is captured.
    // Within each tier, unbacked tiles and larger visible regions take the packet budget first.
    const main = boxes.filter(b => !b.foreign && !slotOf(b.id)).map(b => b.id);
    const covers = main.length > 1 ? await this.evaluate(world, `${world.ref}.coveredBy(${JSON.stringify(main)})`, true).catch(() => ({})) ?? {} : {};
    const rankVisible = (a, b) => Number(stream.realStills.has(a.id)) - Number(stream.realStills.has(b.id)) || visibleAreaOf(b) - visibleAreaOf(a);
    const uncoveredBoxes = boxes.filter(b => !covers[b.id]).sort(rankVisible);
    const coveredBoxes = boxes.filter(b => covers[b.id]).sort(rankVisible);
    const order = [...uncoveredBoxes, ...coveredBoxes], uncovered = uncoveredBoxes.length;
    for (const [index, b] of order.entries()) {
      // The cover's still that the viewer shows (now or before) must itself be proven opaque: a moving cover proven on one frame
      // and captured on the next can be transparent there.
      if (covers[b.id] && stream.opaqueStills.has(covers[b.id])) continue;
      // An unloaded <video poster> without native controls paints only its poster, which the viewer already renders from record.res.
      if (b.posterOnly && !stream.realStills.has(b.id)) continue;
      const slot = slotOf(b.id), owner = slot ? stream.frameSlots.get(slot)?.child : world, rawShare = Math.floor(budget / (index < uncovered ? uncovered - index : order.length - index));
      const share = b.startOnly ? Math.min(rawShare, NEAR_VIDEO_STILL_BUDGET) : rawShare;
      if (share <= 0) continue;
      const own = b.foreign || !owner ? null : await this.evaluate(owner, `${owner.ref}.elementPixels(${JSON.stringify(slot ? localId(b.id) : b.id)},${scale},${share})`, true).catch(() => null);
      if (!own) stream.opaqueStills.delete(b.id); // no still of its own this time: it proves nothing
      // YM-C1: a transformed, faded or stacked canvas whose own pixels read clear shows the page through it: a transparent
      // still replaces the viewer's placeholder (its screenshot would hold its compositing, applied again by the mirror).
      if (own?.clear) { if (b.distorted && b.distorted !== 'canvas') { if (own.flat || !stream.realStills.has(b.id)) send(b.id, { x: 0, y: 0, width: b.box[2], height: b.box[3], data_base64: CLEAR_STILL }); } else if (!b.startOnly) shots.push(b); if (b.startOnly) markUnreadable(b); }
      else if (own && typeof own.data_base64 === 'string') { if (send(b.id, own) && b.video) trackVideoStill(b.id); }
      // A distorted region's screenshot already holds its compositing: as the element's background the mirrored DOM
      // would apply the transform/opacity again, so such a region carries no still (its video lease shows it).
      // The canvas marker only selects video placement; its untransformed PNG fallback remains valid.
      else if (!b.startOnly && (!b.distorted || b.distorted === 'canvas')) shots.push(b);
      else if (b.startOnly) markUnreadable(b);
    }
    if (pendingNear.length && budget > 0) {
      for (let i = 0; i < pendingNear.length && budget > 0; i++) {
        const b = pendingNear[i];
        const share = Math.min(Math.floor(budget / (pendingNear.length - i)), NEAR_VIDEO_STILL_BUDGET);
        if (share <= 0) break;
        const own = await this.evaluate(world, `${world.ref}.elementPixels(${JSON.stringify(b.id)},${scale},${share})`, true).catch(() => null);
        if (!own || own.clear || typeof own.data_base64 !== 'string') { markUnreadable(b); continue; }
        if (send(b.id, own)) trackVideoStill(b.id);
      }
    }
    evictOffscreenVideoStills();
    if (!shots.length) return out;
    // Do not block initial reset DOM delivery on a slow CDP viewport screenshot crop when a live display is present;
    // capture the crop on the immediately following credit once the page copy is already painted.
    if (reset && this.host.h264 !== false && this.host.chromium?.display) { stream.tilesAt = 0; stream.tilesPending = true; return out; }
    if (budget <= 0) return out;
    boxes = shots;
    const readVideoLayers = async b => {
      const slot = slotOf(b.id), owner = slot ? stream.frameSlots?.get(slot)?.child : world;
      if (!owner) return { layers: [], exclude: [] };
      const raw = await this.evaluate(owner, `${owner.ref}.videoLayers(${JSON.stringify(slot ? localId(b.id) : b.id)})`).catch(() => []);
      if (raw === null) return null;
      if (Array.isArray(raw)) return { layers: raw, exclude: [] };
      return { layers: Array.isArray(raw?.layers) ? raw.layers : [], exclude: Array.isArray(raw?.exclude) ? raw.exclude : [] };
    };
    const sameQuads = (a, b) => {
      const la = a ?? [], lb = b ?? [];
      if (la.length !== lb.length) return false;
      for (let i = 0; i < la.length; i++) {
        for (let j = 0; j < 4; j++) if (la[i]?.[j] !== lb[i]?.[j]) return false;
      }
      return true;
    };
    const sameLayerState = (a, b) => sameQuads(a?.layers, b?.layers) && sameQuads(a?.exclude, b?.exclude);
    const videoLayers = new Map();
    const occludedVideos = new Set();
    for (const b of boxes) {
      if (b.layers?.length) { videoLayers.set(b.id, { layers: b.layers, exclude: [] }); continue; }
      if (!b.video || b.foreign) continue;
      const state = await readVideoLayers(b);
      if (state === null) { occludedVideos.add(b.id); continue; }
      if (state.layers.length) videoLayers.set(b.id, state);
    }
    // Never bake an opaque cover (e.g. a cookie modal) into a video's fallback still; retry at the next refresh or input.
    if (occludedVideos.size) {
      stream.tilesPending = true;
      boxes = boxes.filter(b => !occludedVideos.has(b.id));
      if (!boxes.length) return out;
    }
    // A closed root's still covers what its content paints (ink), placed relative to its host's box.
    const x0 = Math.max(0, Math.floor(Math.min(...boxes.map(b => area(b)[0])))), y0 = Math.max(0, Math.floor(Math.min(...boxes.map(b => area(b)[1]))));
    const x1 = Math.min(viewport.width, Math.ceil(Math.max(...boxes.map(b => area(b)[0] + area(b)[2])))), y1 = Math.min(viewport.height, Math.ceil(Math.max(...boxes.map(b => area(b)[1] + area(b)[3]))));
    if (x1 <= x0 || y1 <= y0) return out;
    const clip = { x: x0, y: y0, width: x1 - x0, height: y1 - y0, scale: 1 };
    const masks = await captureRegionMasks(world.connection, world.sessionId);
    const captured = await this.host.screenshot(tab, clip);
    const protectedRegions = await masks.afterCapture({ width: viewport.width * scale, height: viewport.height * scale });
    // Re-read videoLayers after the screenshot so a backdrop or modal that appeared or vanished mid-capture is discarded
    // instead of applying stale withoutLayers() math to the wrong pixels.
    const racedVideos = new Set();
    for (const b of boxes) {
      if (b.layers?.length || !b.video || b.foreign) continue;
      const after = await readVideoLayers(b);
      if (after === null || !sameLayerState(videoLayers.get(b.id), after)) racedVideos.add(b.id);
    }
    if (racedVideos.size) {
      stream.tilesPending = true;
      stream.tilesAt = Math.min(stream.tilesAt, Date.now() - TILE_REFRESH_MS + 150);
    }
    const decoded = decodePng(captured.data_base64, scale);
    // Row 532: refuse to slice opaque regions from a screenshot whose physical dimensions disagree with the clip*scale
    // coordinate space (e.g. a DPR1 surface during a DPR2 tab scale), which would crop another region's pixels into a tile.
    if (Math.abs(decoded.width - clip.width * scale) > scale || Math.abs(decoded.height - clip.height * scale) > scale) {
      stream.tilesAt = 0; stream.tilesPending = true; return out;
    }
    const frame = maskPixels(decoded, protectedRegions.map(r => [r.x - clip.x * scale, r.y - clip.y * scale, r.width, r.height]));
    for (const [index, b] of boxes.entries()) {
      if (budget <= 0) break;
      const remaining = boxes.length - index;
      const shotBudget = remaining > 1 ? Math.max(Math.min(budget, 16384), Math.floor(budget / remaining)) : budget;
      const { id, box } = b, [ax, ay, aw, ah] = area(b);
      if (racedVideos.has(id)) continue;
      const left = Math.max(ax, x0), top = Math.max(ay, y0), right = Math.min(ax + aw, x1), bottom = Math.min(ay + ah, y1);
      const x = Math.floor((left - x0) * scale), y = Math.floor((top - y0) * scale);
      const w = Math.min(frame.width, Math.ceil((right - x0) * scale)) - x, h = Math.min(frame.height, Math.ceil((bottom - y0) * scale)) - y;
      if (w <= 0 || h <= 0) continue;
      let still = regionPixels(frame, x, y, w, h), data;
      const entry = videoLayers.get(id);
      if (entry?.layers?.length) {
        const ox = x / scale + x0 - box[0], oy = y / scale + y0 - box[1];
        const excludePx = entry.exclude.map(([rx, ry, rw, rh]) => {
          const ex = Math.floor((rx - ox) * scale), ey = Math.floor((ry - oy) * scale);
          return [ex, ey, Math.ceil((rx + rw - ox) * scale) - ex, Math.ceil((ry + rh - oy) * scale) - ey];
        });
        still = withoutLayers(still, entry.layers, excludePx);
      }
      while ((data = encodePng(still.width, still.height, still.pixels)).length > shotBudget && (still.width > 1 || still.height > 1)) still = halvePixels(still);
      if (data.length <= budget) {
        const sent = send(id, { x: x / scale + x0 - box[0], y: y / scale + y0 - box[1], width: w / scale, height: h / scale, data_base64: data });
        if (sent && b.video) trackVideoStill(id);
        if (b.ink) { if (sent || stream.realStills.has(id)) { stream.inkStills.add(id); stream.dormantInkStills.delete(id); } }
        else if (sent) stream.inkStills.delete(id);
      }
    }
    evictOffscreenVideoStills();
    return out;
  }
  async resolveInput(stream, tab, input, scope, signal, { late = false } = {}) {
    this.service.require(input.subscription_id, scope, this.host.generation);
    if (stream.tab_id !== tab.tab_id || stream.document_id !== tab.document_id) throw new Error('MP-11: stale mirror input document');
    if (stream.policy !== this.host.protection) throw new Error('MP-11: stale mirror protection policy');
    // Epochs are sequences of this document's current snapshot, never a wall clock.
    let action = input.action; const generation = this.host.generation;
    // Keys already in flight follow native focus on this same document. A
    // reconstructed observation does not cancel them or let Enter overtake a
    // refused letter's retry. Addressed input still needs its observed base.
    const nativeFocus = action?.kind === 'key' || action?.kind === 'text' && action.node_id === undefined;
    // Row 1835: where the page itself stands depends on no node of a copy, so a copy rebuilt meanwhile does not cancel it.
    const validId = id => typeof id === 'string' && /^n[1-9][0-9]{0,15}$/.test(id);
    // Row 1870: a scroller's place and a control's state name an element of the copy the viewer saw. The page still knows that
    // element after a rebuild. An element of a cross-origin frame is not looked up.
    const earlier = ['scroll_to', 'set'].includes(action?.kind) && input.sequence < stream.resetAt && validId(action.node_id) && !slotOf(action.node_id)
      ? stream.copies?.findLast(entry => entry.sequence <= input.sequence) : undefined;
    const wholePage = action?.kind === 'scroll_to' && (action.node_id ?? null) === null;
    if (stream.fallback || !Number.isSafeInteger(input.sequence) || input.sequence < 1 || input.sequence > stream.issued || !nativeFocus && !wholePage && !earlier && input.sequence < stream.resetAt) throw new MirrorInputEpochRefusal();
    if (!action || typeof action.kind !== 'string') throw new Error('MP-11: invalid mirror input');
    if (['click', 'move', 'focus', 'scroll', 'blur', 'set'].includes(action.kind) && !validId(action.node_id) || action.kind === 'selection' && (!validId(action.anchor_id) || !validId(action.focus_id))) throw new Error('MP-11: invalid mirror input');
    if (action.kind === 'move' && (!Number.isFinite(action.x) || !Number.isFinite(action.y)) || action.kind === 'click' && action.button !== undefined && !['middle', 'right'].includes(action.button)) throw new Error('MP-11: invalid mirror input');
    if (action.kind === 'text' && (typeof action.text !== 'string' || action.text.length > 16384 || action.node_id !== undefined && !validId(action.node_id))) throw new Error('MP-11: invalid mirror input');
    if (action.kind === 'click' && action.button !== 'right' || action.kind === 'key' && action.key === 'Enter')
      for (const display of this.host.displays?.values?.() ?? []) if (display.tab_id === tab.tab_id && display.observed_by === scope) display.armForInput?.();
    // A click target whose semantic attributes or node identity changed after the viewer's view is
    // refused (re-sync); cosmetic hover/tooltip churn is excluded because live point() + hitCheck()
    // still fence visibility, geometry, and occlusion. Scroll, focus, range, and control state refuse
    // only a changed identity (type, editability, morph), like text and keys.
    const changed = action.kind === 'click'
      ? (stream.clickSequence ?? stream.attrSequence)
      : stream.identity ?? new Map();
    // Row 1106: a hover move is never refused here; the move branch skips it only on a changed identity.
    if (action.kind !== 'move' && !earlier) for (const id of [action.node_id, action.anchor_id, action.focus_id]) if (id && (changed.get(id) ?? 0) > input.sequence) throw new Error('MP-11: changed mirror input target');
    const inputNow = Date.now();
    // Only interactive echo inputs (click/key/text/focus/set/selection) throttle background bytes;
    // scroll, scroll_to, move, and leave must never starve newly-visible images, stylesheets, or continuation.
    if (!['scroll', 'scroll_to', 'move', 'leave'].includes(action.kind)) stream.inputAt = inputNow;
    else if (action.kind === 'scroll' || action.kind === 'scroll_to') stream.scrollInputAt = inputNow;
    // Scroll inputs use scrollTilesPending (SETTLE_MS) instead of 24 ms inputTilesDue so wheel
    // glides over pages with unbacked <video>/<canvas> tiles do not flood PNG stills mid-scroll;
    // wheel events aimed directly at an opaque tile (e.g. map/chart zoom) still repaint promptly.
    const tileInput = action.kind !== 'move' && action.kind !== 'leave' && action.kind !== 'scroll_to'
      && (action.kind !== 'scroll' || stream.regionRecords?.get(action.node_id)?.kind === 'tile');
    if (tileInput) {
      if ((stream.tilesDirtyAt ?? 0) <= (stream.tilesInputAt ?? 0)) stream.tilesDirtyAt = inputNow;
      this.scheduleInputTileWake(stream);
    }
    // MP-08/MP-10/MP-11: the applied snapshot owns this isolated world. Reuse
    // it only on the same live connection/document; every call still fences the
    // document, and the final guard rechecks the live target after capture.
    const cached = stream.world;
    const world = cached && cached.connection === this.host.browser.connection && cached.connection.isOpen() && cached.frame?.loaderId === tab.document_id
      ? cached : await this.world(tab, stream);
    const assertEpoch = () => { if (this.service.require(input.subscription_id, scope, generation) !== stream || stream.policy !== this.host.protection || stream.document_id !== tab.document_id || stream.fallback) throw new Error('MP-11: stale mirror protection policy or admitted input'); };
    const assertDoc = async () => {
      const live = this.host.browser.documentIdsByTarget?.get(tab.target_id);
      if (live === tab.document_id) return;
      if (live) throw new BrowserActionError('stale_document_reference', 'browser mirror document retired');
      await assertCurrentDocument(world.connection, world.sessionId, tab.target_id, tab.document_id);
    };
    // A detached target node died with a live DOM mutation: surface a trusted stale_element_reference
    // (mapped to user_domain_stale_reference) so the viewer re-aims once on the updated copy instead of failing.
    const translateStale = error => {
      if (error?.mirrorReason === 'stale_node') throw new BrowserActionError('stale_element_reference', 'mirror2 stale node');
      throw error;
    };
    // Rows 1667 & 1768: while a slow navigation waits for headers, Chrome blocks Runtime.evaluate and
    // Emulation.setFocusEmulationEnabled, yet still delivers Input.* live to the shown document. Resolve
    // Input.* actions from cached interactive geometry with strict document/epoch fences so nothing leaks to D2.
    if (this.isLeaving(tab, world)) {
      const guard = async () => { assertEpoch(); await assertDoc(); assertNotCancelled(signal); };
      const plan = this.resolveLeavingAction(stream, tab, action);
      // Never fall through to Runtime.evaluate while leaving (that would stall the host barrier for 5 s).
      // Signal busy so BusyInputQueue parks cache misses cleanly without blocking other tabs or typing into the wrong element.
      if (!plan) throw Object.assign(new Error('leaving page target unavailable'), { code: 'browser_cdp_timeout' });
      if (plan.kind === 'leave') return { input: { kind: 'leave' }, fenced: true, visible: true, resumeFocus: false, leaving: true, guard };
      if (plan.kind === 'move' || plan.kind === 'blur' || plan.kind === 'focus_noop') {
        return { perform: async () => {}, fenced: true, visible: true, resumeFocus: false, leaving: true, guard };
      }
      if (plan.kind === 'key') {
        const chord = MIRROR_CHORDS.get(plan.key);
        return { input: chord ? { kind: 'key', ...chord } : { kind: 'key', key: plan.key }, fenced: true, visible: true, resumeFocus: false, leaving: true, guard };
      }
      if (plan.kind === 'text') {
        return { input: { kind: 'text', text: plan.text }, fenced: true, visible: true, resumeFocus: false, leaving: true, guard };
      }
      if (plan.kind === 'text_click') {
        return {
          input: { kind: 'click', ...plan.pt },
          fenced: true, visible: true, resumeFocus: false, leaving: true, guard,
          after: async () => {
            await guard();
            stream.lastFocused = plan.nodeId;
            await world.connection.send('Input.insertText', { text: plan.text }, world.sessionId);
          },
        };
      }
      if (plan.kind === 'click') {
        stream.lastFocused = plan.nodeId;
        return { input: { kind: 'click', ...plan.pt, ...(plan.button === 'middle' ? { button: 'middle' } : {}) }, fenced: true, visible: true, resumeFocus: false, leaving: true, guard };
      }
      if (plan.kind === 'focus_click') {
        stream.lastFocused = plan.nodeId;
        return { input: { kind: 'click', ...plan.pt }, fenced: true, visible: true, resumeFocus: false, leaving: true, guard };
      }
      if (plan.kind === 'scroll') {
        this.regions?.endDirectLeases?.(stream);
        return { input: { kind: 'scroll', ...plan.pt, delta_x: plan.delta_x, delta_y: plan.delta_y }, fenced: true, visible: true, resumeFocus: false, leaving: true, guard };
      }
    }
    const call = async expression => { assertNotCancelled(signal); assertEpoch(); await assertDoc(); assertEpoch(); const value = await this.evaluate(world, expression).catch(translateStale); assertEpoch(); return value; };
    const m = world.ref;
    // The target (or live focused leaf) and its ancestry must be part of the viewer's applied epoch.
    const seen = (ids, { introduced, identity } = stream) => { for (const id of ids) { const at = introduced?.get(id); if (!at || at > input.sequence || (identity.get(id) ?? 0) > input.sequence) throw new Error('MP-11: changed mirror input target'); } };
    // An earlier copy's element is named by that copy, not by its number of now: a long page is numbered step by step.
    let asSeen = '', shownId = action.node_id ?? null;
    if (earlier) {
      const labels = action.kind === 'set' ? listLabels(earlier.lists, action.node_id, input.sequence) : null;
      const now = labels === undefined ? null : await call(`${m}.asSeen(${earlier.copy}, ${JSON.stringify(action.node_id)}, ${JSON.stringify(labels)})`);
      if (!now) throw new MirrorInputEpochRefusal();
      seen(now.seen, earlier);
      asSeen = `${m}.requireSeen(${earlier.copy}, ${JSON.stringify(action.node_id)}, ${JSON.stringify(labels)}) && `; shownId = now.id;
      action = { ...action, copy: earlier.copy };
    }
    // Nodes of a mirrored cross-origin frame live in that frame's own world.
    const frameOf = id => { const slot = id ? slotOf(id) : 0; if (!slot) return null; const entry = stream.frameSlots.get(slot); if (!entry) throw new Error('MP-11: changed mirror input target'); return entry; };
    const inFrame = async (entry, expression) => { assertNotCancelled(signal); assertEpoch(); await assertDoc(); const value = await this.evaluate(entry.child, expression).catch(translateStale); assertEpoch(); return value; };
    // A nested frame's owner lives in its host frame's world: the chain runs from the page's own child to the entry.
    const hosts = entry => { const chain = []; for (let at = entry; at;) { chain.unshift(at); if (!at.hostSlot) break; at = stream.frameSlots.get(at.hostSlot); if (!at) throw new Error('MP-11: changed mirror input target'); } return chain; };
    const onHost = (entry, expression) => entry.hostSlot ? inFrame(stream.frameSlots.get(entry.hostSlot), expression) : call(expression);
    const ownerOf = entry => entry.hostSlot ? localId(entry.owner) : entry.owner;
    const readFocused = async () => {
      try {
        let cur = await call(`${m}.focusedNode()`);
        if (!cur) return null;
        for (let depth = 0; depth < 16; depth++) {
          let nextEntry = null;
          for (const childEntry of stream.frameSlots.values()) {
            if (childEntry.owner === cur) { nextEntry = childEntry; break; }
          }
          if (!nextEntry) break;
          const inner = await inFrame(nextEntry, `${m}.focusedNode()`).catch(() => null);
          if (!inner) break;
          cur = rebaseId(inner, nextEntry.slot);
        }
        return cur;
      } catch { return undefined; }
    };
    const focusAfter = async () => {
      const focused = await readFocused();
      return focused !== undefined ? { mirror_focused: focused } : undefined;
    };
    if (action.kind === 'selection' && slotOf(action.anchor_id) !== slotOf(action.focus_id)) throw new Error('MP-11: invalid mirror selection');
    // A viewer scrolled ahead of the native page (smooth scrolling still animating): the point comes into range within a moment.
    const retryOffscreen = async resolve => { for (let attempt = 0; ; attempt++) { try { return await resolve(); } catch (error) { if (error?.mirrorReason !== 'offscreen_node' || attempt >= 3) throw error; assertNotCancelled(signal); await new Promise(done => setTimeout(done, 150)); } } };
    if (action.kind === 'leave') {
      this.cancelPostScrollRehover(stream);
      return {
        input: { kind: 'leave' },
        guard: async () => { assertEpoch(); assertNotCancelled(signal); this.cancelPostScrollRehover(stream); stream.lastPointer = null; },
      };
    }
    // B3: a hover move aims like a click but never scrolls the page (or a frame) to its node and has no hit fence. A node off
    // the kernel's viewport, a frame no longer mirrored, or a node changed since the viewer's view drops the move: it has no
    // outcome to report. A node inside a mirrored cross-origin frame is placed through the frame chain, as a click is.
    if (action.kind === 'move') {
      this.cancelPostScrollRehover(stream);
      const skip = { perform: async () => {}, fenced: true };
      // Row 1106: benign hover attribute churn (style/class/aria-*) must not drop continuous hover moves;
      // drop only when the target's identity changed (morphed node / type / editability).
      if ((stream.identity?.get(action.node_id) ?? 0) > input.sequence) return skip;
      const slot = slotOf(action.node_id), entry = slot ? stream.frameSlots.get(slot) : null;
      if (slot && !entry) return skip;
      let at;
      try {
        if (!entry) at = await call(`${m}.point(${JSON.stringify({ node_id: action.node_id, x: action.x, y: action.y })})`);
        else {
          at = await inFrame(entry, `${m}.point(${JSON.stringify({ node_id: localId(action.node_id), x: action.x, y: action.y })})`);
          for (const level of hosts(entry).toReversed()) { const origin = await onHost(level, `${m}.frameOrigin(${JSON.stringify(ownerOf(level))},${JSON.stringify([at.x, at.y])})`); at = { x: origin[4], y: origin[5] }; }
        }
      } catch (error) { if (error?.mirrorReason === 'offscreen_node' || error?.code === 'stale_element_reference' || error?.message === 'MP-11: changed mirror input target') return skip; throw error; }
      const { width, height } = this.host.pageSize(tab.tab_id);
      if (!(at.x >= 0 && at.y >= 0 && at.x < width && at.y < height)) return skip;
      const visible = !entry && at.visible === true;
      const pt = { x: Math.floor(at.x), y: Math.floor(at.y) };
      const prev = stream.lastPointer;
      const currentEpoch = stream.hoverScrollEpoch ?? 0;
      const needsNudge = Boolean(prev && prev.document_id === tab.document_id && prev.x === pt.x && prev.y === pt.y && prev.scrollEpoch !== currentEpoch);
      return {
        input: { kind: 'move', ...pt, ...(needsNudge ? { nudge: true } : {}) },
        fenced: true,
        ...(visible ? { visible: true } : {}),
        resumeFocus: false,
        guard: async () => {
          assertEpoch();
          assertNotCancelled(signal);
          this.cancelPostScrollRehover(stream);
          stream.lastPointer = { document_id: tab.document_id, x: pt.x, y: pt.y, scrollEpoch: stream.hoverScrollEpoch ?? 0 };
        },
      };
    }
    if (action.kind === 'click' || action.kind === 'scroll') {
      this.cancelPostScrollRehover(stream);
      const entry = frameOf(action.node_id);
      const askPage = async () => {
        const pointAt = () => call(`${m}.point(${JSON.stringify({ node_id: action.node_id, x: action.x, y: action.y, ...(action.kind === 'scroll' ? { wheel: true } : {}) })})`);
        try { return await retryOffscreen(pointAt); } catch (error) {
          // Still outside the native viewport: scroll the native page to the node the viewer showed (the echo is this viewer's own).
          if (error?.mirrorReason !== 'offscreen_node') throw error;
          stream.ownScrolls.set(null, JSON.stringify(await call(`${m}.reveal(${JSON.stringify({ node_id: action.node_id })})`))); stream.ownRootTarget = null; stream.movedAt = Date.now(); this.regions?.endDirectLeases?.(stream, null);
          return await pointAt();
        }
      };
      // Row 1448: a left click on the page itself asks the page once, as the last step before the press. Asking for the point
      // here and checking it again after the capture made each press wait for two answers. The capture must be held already:
      // else its own question about the page's visibility comes in between.
      if (late && !entry && action.kind === 'click' && action.button === undefined && this.host.browser.inputCapture?.displayLeases?.has(world.sessionId)) {
        let pt, recheck = true;
        return {
          input: { kind: 'click' }, fenced: true,
          aim: async again => { assertEpoch(); assertNotCancelled(signal); this.cancelPostScrollRehover(stream); const at = await askPage(); recheck = again; return pt = { x: at.x, y: at.y }; },
          guard: async () => { assertEpoch(); assertNotCancelled(signal); this.cancelPostScrollRehover(stream); if (recheck) await call(`${m}.hitCheck(${JSON.stringify(pt)},${JSON.stringify(action.node_id)})`); recheck = false; },
          after: focusAfter,
        };
      }
      let at, local = null;
      const chain = entry ? hosts(entry) : [], hostPoints = [];
      if (entry) {
        const wheel = action.kind === 'scroll', localAt = () => inFrame(entry, `${m}.point(${JSON.stringify({ node_id: localId(action.node_id), x: action.x, y: action.y, ...(wheel ? { wheel } : {}) })})`);
        // The frame's point, then the frame as its owner's scrolling ancestors show it; each level reveals what the viewer scrolled ahead.
        const aim = async () => {
          try { local = await retryOffscreen(localAt); } catch (error) {
            // Below the frame's own viewport (the viewer scrolled ahead inside it): scroll the frame to the node, then aim again.
            if (error?.mirrorReason !== 'offscreen_node') throw error;
            await inFrame(entry, `${m}.reveal(${JSON.stringify({ node_id: localId(action.node_id) })})`);
            local = await localAt();
          }
          // Level by level, inside out: the point in each host's viewport, the page's last.
          let point = local;
          for (const level of chain.toReversed()) {
            const origin = await retryOffscreen(() => onHost(level, `${m}.frameOrigin(${JSON.stringify(ownerOf(level))},${JSON.stringify([point.x, point.y])}${wheel ? ',true' : ''})`));
            point = { x: origin[4], y: origin[5] }; hostPoints.unshift(point);
          }
          return point;
        };
        let point;
        try { point = await aim(); } catch (error) {
          // A frame is clipped by a scroll pane of the document that owns it: scroll that document to the frame, outermost first.
          if (error?.mirrorReason !== 'offscreen_node') throw error;
          hostPoints.length = 0;
          for (const level of chain) { const revealed = await onHost(level, `${m}.reveal(${JSON.stringify({ node_id: ownerOf(level) })})`); if (!level.hostSlot) { stream.ownScrolls.set(null, JSON.stringify(revealed)); stream.ownRootTarget = null; stream.movedAt = Date.now(); this.regions?.endDirectLeases?.(stream, null); } }
          point = await aim();
        }
        at = { x: Math.floor(point.x), y: Math.floor(point.y) };
        const {width,height} = this.host.pageSize(tab.tab_id);
        if (at.x < 0 || at.y < 0 || at.x >= width || at.y >= height) throw new Error('MP-11: changed mirror input target');
      } else {
        at = await askPage();
      }
      const pt = { x: at.x, y: at.y };
      const visible = !entry && at.visible === true;
      let checked = false;
      // MP-11: re-validated after focus emulation, immediately before the first
      // physical event; release stays paired even if the page reacts.
      const guard = async () => {
        assertEpoch(); assertNotCancelled(signal); this.cancelPostScrollRehover(stream); if (checked) return;
        if (entry) { for (const [depth, level] of chain.entries()) await onHost(level, `${m}.hitCheck(${JSON.stringify(depth ? hostPoints[depth] : pt)},${JSON.stringify(ownerOf(level))})`); await inFrame(entry, `${m}.hitCheck(${JSON.stringify(local)},${JSON.stringify(localId(action.node_id))})`); }
        else await call(`${m}.hitCheck(${JSON.stringify(pt)},${JSON.stringify(action.node_id)})`);
        checked = true;
      };
      // B4 / Row 662: Chrome's own menu would open in the kernel's window, where no viewer shows it: a one-shot
      // listener in the target document's window (its frame's world for a mirrored frame) cancels the contextmenu
      // after the page's own listeners saw it, and reports whether the page handled it plus safe menu context.
      if (action.kind === 'click' && action.button === 'right') return {
        input: { kind: 'click', ...pt, button: 'right' },
        fenced: true,
        ...(visible ? { visible: true } : {}),
        guard: async () => { await guard(); if (entry) await inFrame(entry, `${m}.menuOff(${JSON.stringify(localId(action.node_id))})`); else await call(`${m}.menuOff(${JSON.stringify(action.node_id)})`); },
        after: async () => {
          try {
            const menu = entry ? await inFrame(entry, `${m}.menuResult()`) : await call(`${m}.menuResult()`);
            return menu && typeof menu === 'object' ? { context_menu: menu } : undefined;
          } catch {
            return { context_menu: { handled: true, editable: false } };
          }
        },
      };
      if (action.kind === 'click') return { input: { kind: 'click', ...pt, ...(action.button === 'middle' ? { button: 'middle' } : {}) }, fenced: true, ...(visible ? { visible: true } : {}), guard, after: focusAfter };
      if (!Number.isInteger(action.delta_x) || !Number.isInteger(action.delta_y)) throw new Error('MP-11: invalid mirror input');
      return { input: { kind: 'scroll', ...pt, delta_x: action.delta_x, delta_y: action.delta_y }, fenced: true, ...(visible ? { visible: true } : {}), guard };
    }
    if (action.kind === 'scroll_to') {
      if (action.node_id !== undefined && action.node_id !== null && !validId(action.node_id) || !Number.isFinite(action.x) || !Number.isFinite(action.y) || Math.abs(action.x) > 1e7 || Math.abs(action.y) > 1e7) throw new Error('MP-11: invalid mirror input');
      this.cancelPostScrollRehover(stream);
      const entry = frameOf(action.node_id);
      return { fenced: true, visible: true, resumeFocus: false, perform: async () => {
        this.cancelPostScrollRehover(stream);
        // Row 1106/3090: wake a parked credit after scroll/jump for below-the-fold tiles, deferred DOM continuation, or newly visible images.
        if (stream.hasOpaque) { stream.movedAt = Math.max(stream.movedAt ?? 0, Date.now()); stream.scrollTilesPending = true; }
        const wakeTiles = () => {
          if (!stream.world) return;
          if (stream.hasOpaque || stream.header?.snapshot_complete !== 'true' || [...(stream.resources?.values() ?? [])].some(r => !r.sent)) {
            void this.evaluate(stream.world, `${stream.world.ref}.wake()`).catch(() => {});
          }
        };
        if (entry) {
          stream.movedAt = Date.now(); this.regions?.endDirectLeases?.(stream, action.node_id ?? null);
          const prevChildPos = stream.ownScrolls.get(action.node_id);
          // A viewer-owned child iframe scroll echoes back as a child scroll op: remember it so it is suppressed.
          const framed = await inFrame(entry, `${m}.scrollTo(${JSON.stringify({ node_id: localId(action.node_id), x: action.x, y: action.y })})`);
          const childPosKey = JSON.stringify(Array.isArray(framed) ? framed : framed?.pos);
          stream.ownScrolls.set(action.node_id, childPosKey);
          if (prevChildPos !== childPosKey) {
            stream.hoverScrollEpoch = (stream.hoverScrollEpoch ?? 0) + 1;
            this.schedulePostScrollRehover(stream, tab, world);
            if (stream.deferredFrames?.size > 0) { stream.scrollRebalancePending = true; this.wake(stream); }
          } else if (stream.lastPointer && stream.lastPointer.document_id === tab.document_id && stream.lastPointer.scrollEpoch !== (stream.hoverScrollEpoch ?? 0)) {
            this.schedulePostScrollRehover(stream, tab, world);
          }
          wakeTiles();
          return;
        }
        // An element the rebuilt copy has not reached yet has no regions in it.
        const watch = action.node_id && !shownId ? [] : this.regions?.prepareScroll?.(stream, shownId) ?? [];
        const prevPosKey = stream.ownScrolls.get(action.node_id ?? null) ?? (!action.node_id ? stream.pageScroll : undefined);
        const payload = { node_id: action.node_id ?? null, x: action.x, y: action.y, ...(earlier ? { copy: earlier.copy } : {}), ...(watch.length ? { watch } : {}) };
        stream.scrollToInFlight = (stream.scrollToInFlight ?? 0) + 1;
        let out;
        try { out = await call(`${asSeen}${m}.scrollTo(${JSON.stringify(payload)})`); }
        finally { stream.scrollToInFlight = Math.max(0, (stream.scrollToInFlight ?? 1) - 1); }
        const pos = Array.isArray(out) ? out : out.pos;
        const movedAt = Math.max((stream.movedAt ?? 0) + 1, Date.now());
        stream.movedAt = movedAt;
        if (!action.node_id) this.noteScrollDirection(stream, pos);
        else this.noteElementScrollDirection(stream, action.node_id, pos);
        const posKey = JSON.stringify(pos);
        // The copy the viewer shows by now was built before this scroll: it still has to hear of it.
        const shown = input.sequence >= stream.resetAt;
        if (shown) stream.ownScrolls.set(action.node_id ?? null, posKey);
        if (!action.node_id && shown) {
          const clamped = Array.isArray(out?.clamped) ? out.clamped : null;
          const target = clamped && (clamped[0] || clamped[1])
            ? [clamped[0] ? action.x : pos[0], clamped[1] ? action.y : pos[1]]
            : null;
          stream.ownRootTarget = target && (target[0] !== pos[0] || target[1] !== pos[1]) ? target : null;
          const recent = stream.reconciledScrolls ?? (stream.reconciledScrolls = new Map());
          recent.set(posKey, Date.now());
          if (recent.size > 16) recent.delete(recent.keys().next().value);
        }
        if (watch.length) this.regions?.reconcileScroll?.(stream, Array.isArray(out?.regions) ? out.regions : [], movedAt, shownId);
        if (prevPosKey !== posKey) {
          stream.scrollEpoch = (stream.scrollEpoch ?? 0) + 1;
          stream.hoverScrollEpoch = (stream.hoverScrollEpoch ?? 0) + 1;
          this.schedulePostScrollRehover(stream, tab, world);
          if (stream.deferredFrames?.size > 0) { stream.scrollRebalancePending = true; this.wake(stream); }
        } else if (stream.lastPointer && stream.lastPointer.document_id === tab.document_id && stream.lastPointer.scrollEpoch !== (stream.hoverScrollEpoch ?? 0)) {
          this.schedulePostScrollRehover(stream, tab, world);
        }
        wakeTiles();
      } };
    }
    if (['focus', 'blur', 'set'].includes(action.kind)) {
      const entry = frameOf(action.node_id), request = { ...action, node_id: entry ? localId(action.node_id) : action.node_id }, expression = `${asSeen}${m}.${action.kind}(${JSON.stringify(request)})`;
      return { perform: async () => {
        // Protocol 492: a committed control state names a control the viewer saw, inside a document it saw.
        if (action.kind === 'set' && !earlier) { if (entry) { seen((await inFrame(entry, `${m}.ancestry(${JSON.stringify(request.node_id)})`)).map(id => rebaseId(id, entry.slot))); for (const level of hosts(entry)) seen((await onHost(level, `${m}.ancestry(${JSON.stringify(ownerOf(level))})`)).map(id => rebaseId(id, level.hostSlot))); } else seen(await call(`${m}.ancestry(${JSON.stringify(action.node_id)})`)); }
        await (entry ? inFrame(entry, expression) : call(expression));
        if (action.kind === 'focus') return await focusAfter();
      } };
    }
    if (action.kind === 'selection') { const entry = frameOf(action.anchor_id); return { perform: async () => { if (entry) await inFrame(entry, `${m}.select(${JSON.stringify({ ...action, anchor_id: localId(action.anchor_id), focus_id: localId(action.focus_id) })})`); else await call(`${m}.select(${JSON.stringify(action)})`); return await focusAfter(); } }; }
    // MP-08/MP-10/MP-11: user input follows Chromium's live focus. A canvas
    // editor may focus a new field before its mirror packet reaches the viewer.
    // Observation protection stays on model-bound output; input is not a leak.
    if (action.kind === 'key') {
      const guard = async () => { assertEpoch(); assertNotCancelled(signal); };
      // Protocol 530 (review #1016 P2): undo/redo and allowlisted page chords keep this mirror
      // admission (observed frames, live focus, epoch) as Linux Chromium chords: Control=2, Shift=8.
      const chord = MIRROR_CHORDS.get(action.key);
      return { input: chord ? { kind: 'key', ...chord } : { kind: 'key', key: action.key }, guard };
    }
    if (action.kind === 'text') {
      const guard = async () => { assertEpoch(); assertNotCancelled(signal); };
      const entry = frameOf(action.node_id);
      return { guard, perform: async send => {
        if (action.node_id) { if (entry) await inFrame(entry, `${m}.focus(${JSON.stringify({ node_id: localId(action.node_id) })})`); else await call(`${m}.focus(${JSON.stringify({ node_id: action.node_id })})`); }
        assertNotCancelled(signal); assertEpoch();
        return send('Input.insertText', { text: action.text });
      } };
    }
    throw new Error('MP-08: unsupported mirror action');
  }
}
export { sanitizeMirrorCss };
