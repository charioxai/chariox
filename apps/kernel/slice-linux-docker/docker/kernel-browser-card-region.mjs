// MP-08 / MP-09 / MP-10 / MP-11: person cards reference an observed element,
// while their pixels stay on the existing protected Tab display.
import { snapshotCardFrames, rememberCardFrame, forgetCardFrame, saveCardFrames, resolveCardFrame, maxCardAnchors, cardAnchorLifetimeMs } from './kernel-browser-card-frame.mjs';
import { UserDomainRefusal } from './kernel-browser-refusal.mjs';
import { withBrowserFrames, assertBrowserFramesUnchanged } from './browser-controller-frames.mjs';
import { setTimeout as delay } from 'node:timers/promises';
import { BrowserSnapshotError } from './browser-controller-snapshot.mjs';
import { BrowserCardVerification, validateCardVerification } from './kernel-browser-card-verification.mjs';

const validReference = ref => typeof ref === 'string' && /^(?:frame:.+:)?backend:[1-9][0-9]{0,15}$/.test(ref);
// Row 691: Chrome restores saved popups by URL without window.opener, so OAuth/sign-in popups
// cannot post back to their opener or close themselves after a cold restart.
export const POPUP_OPENER_LOST_REASON =
  'The sign-in popup was interrupted by a restart. Start the sign-in again from the original page.';
function popupOpenerLost(host, tabId) {
  if (typeof tabId !== 'string') return false;
  if (typeof host.openerLostOnRestart === 'function') return host.openerLostOnRestart(tabId);
  return Boolean(host.restoredOpeners?.has(tabId));
}
// Row 655: what the person can see of an element. An element that is not rendered, hidden (visibility),
// inside a hidden or offscreen frame, or clipped to nothing by the viewport has no visible area: the card shows the
// documented empty crop for it (never a box sized as if it were on screen), and a card is never registered on it as
// if the person could reach it. The registration wait stays inside the existing geometry window.
const visibilityOptions = '{visibilityProperty:true}';
const emptyCrop = (viewport_width, viewport_height) => ({ rect: { x: 0, y: 0, width: 0, height: 0 }, viewport_width, viewport_height });
const hasArea = box => box?.rect?.width > 0 && box.rect.height > 0;
const registrationWaitMs = 1_000;
const anchorLifetimeMs = cardAnchorLifetimeMs;
const maxAnchors = maxCardAnchors;

export function forgetCardAnchor(host, id, keepFrame = false) {
  if (!keepFrame) forgetCardFrame(host, id);
  host.cardAnchors.get(id)?.verification?.close();
  host.cardAnchors.get(id)?.releaseElement?.();
  host.cardAnchors.delete(id);
}

// A framework may replace a complete challenge form in the same DOM slot,
// for example to show a rejected attempt.
// Follow only its unique stable id in the original parent and document.
function trackCardElement() {
  const original = this, parent = this.parentElement, id = this.id, tag = this.localName;
  return () => {
    if (original.isConnected && original.ownerDocument === document) return original;
    if (!id || !parent?.isConnected || parent.ownerDocument !== document) return null;
    const matches = document.querySelectorAll('#' + CSS.escape(id));
    if (matches.length !== 1) return null;
    const node = matches[0];
    return node.parentElement === parent && node.localName === tag ? node : null;
  };
}

export function pruneCardAnchors(host, now = Date.now()) {
  for (const [id, anchor] of host.cardAnchors) if (anchor.expires <= now) forgetCardAnchor(host, id);
}

export async function rememberCardReferences(host, scope, tab, snapshot) {
  pruneCardAnchors(host);
  let tabs = host.cardReferences.get(scope);
  if (!tabs) {
    if (host.cardReferences.size >= 64) host.cardReferences.delete(host.cardReferences.keys().next().value);
    host.cardReferences.set(scope, tabs = new Map());
  }
  const previous = tabs.get(tab.tab_id);
  const refs = previous?.generation === host.generation && previous.document_id === tab.document_id ? previous.refs : new Set();
  const children = previous?.generation === host.generation && previous.document_id === tab.document_id ? previous.children : new Set();
  const frameOwners = previous?.generation === host.generation && previous.document_id === tab.document_id ? previous.frameOwners ?? new Map() : new Map();
  const frameRoots = previous?.generation === host.generation && previous.document_id === tab.document_id ? previous.frameRoots ?? new Set() : new Set();
  const documents = new Map((snapshot.dom_documents ?? []).map(document => [document.document_index, document]));
  for (const node of snapshot.dom_nodes ?? []) {
    const owner = documents.get(node.document_index)?.owner_node_ref;
    // A card on a frame document belongs to its embedding slot, whose lifetime is the top document's.
    // A challenge can replace its renderer document while that slot (and the person's step) stays alive.
    if (node.document_index !== 0 && typeof owner === 'string' && owner.startsWith('backend:')) {
      frameOwners.set(node.node_ref, owner);
      if (node.node_type === 9) frameRoots.add(node.node_ref);
    }
  }
  const frameIdentities = previous?.generation === host.generation && previous.document_id === tab.document_id ? previous.frameIdentities ?? new Map() : new Map();
  if ((snapshot.dom_nodes ?? []).some(node => node.document_index === 0 && node.node_name === 'IFRAME')) {
    const connection = await host.browser.ensureConnection();
    const session = await host.browser.ensureTargetSession(connection, tab.target_id);
    const frame = (await connection.send('Page.getFrameTree', {}, session)).frameTree?.frame;
    if (!frame || frame.loaderId !== tab.document_id) throw new UserDomainRefusal('stale_reference');
    const world = await host.browser.ensureFocusWorld(connection, session, tab.target_id, frame);
    const { result, exceptionDetails } = await connection.send('Runtime.evaluate', {
      contextId: world.contextId, expression: 'document.baseURI', returnByValue: true,
    }, session);
    if (exceptionDetails || typeof result?.value !== 'string') throw new Error('Browser card document base URI unavailable; take another snapshot');
    for (const [ref, identity] of snapshotCardFrames(snapshot, tab.url, result.value)) frameIdentities.set(ref, identity);
  }
  const topReferences = new Set((snapshot.dom_nodes ?? []).filter(node => node.document_index === 0).map(node => node.node_ref));
  for (const node of [...(snapshot.dom_nodes ?? []), ...(snapshot.accessibility_nodes ?? [])]) {
    if (validReference(node.node_ref)) {
      refs.add(node.node_ref);
      // AX can retain a node cut by the DOM snapshot bound. Box quads also
      // cover that case without guessing which same-renderer document owns it.
      if (!topReferences.has(node.node_ref)) children.add(node.node_ref);
      else children.delete(node.node_ref);
    }
  }
  while (refs.size > 10_000) { const ref = refs.values().next().value; refs.delete(ref); children.delete(ref); frameOwners.delete(ref); frameRoots.delete(ref); frameIdentities.delete(ref); }
  tabs.set(tab.tab_id, { generation: host.generation, document_id: tab.document_id, refs, children, frameOwners, frameRoots, frameIdentities });
}

async function waitCardDelay(ms, signal) {
  if (signal?.aborted) throw new Error('Browser card observation cancelled');
  try {
    await delay(ms, undefined, signal ? { signal } : undefined);
  } catch (error) {
    if (signal?.aborted || error?.name === 'AbortError') throw new Error('Browser card observation cancelled');
    throw error;
  }
}

// DOM box quads already place same-renderer children in their renderer's
// viewport. Isolated renderers use the same affine frame-owner mapping as the
// browser's protected-field geometry, through the shared frame ownership walk.
async function childFrameBox(browser, connection, sessionId, tab, command, signal) {
  if (command.after) await waitCardDelay(100, signal);
  return withBrowserFrames(connection, sessionId, tab.target_id, tab.document_id, async frames => {
    const entry = frames.find(f => f.prefix && command.ref.startsWith(f.prefix)) ?? (command.ref.startsWith('backend:') ? frames[0] : null);
    if (!entry) return null;
    const backendNodeId = Number(command.ref.slice(entry.prefix.length + 8));
    const root = frames[0], world = await browser.ensureFocusWorld(connection, sessionId, tab.target_id, root.frame);
    const { result: viewport } = await connection.send('Runtime.evaluate', { contextId: world.contextId, returnByValue: true, expression: '[innerWidth,innerHeight]' }, sessionId);
    const [width, height] = viewport?.value ?? [];
    if (!(width > 0 && height > 0)) throw new Error('Browser card viewport unavailable');
    const childWorld = entry === root ? world.contextId : (await connection.send('Page.createIsolatedWorld', { frameId: entry.frame.id, worldName: 'chariox-card-viewport', grantUniveralAccess: false }, entry.sessionId)).executionContextId;
    const { object } = await connection.send('DOM.resolveNode', { backendNodeId, executionContextId: childWorld }, entry.sessionId);
    if (!object?.objectId) return null;
    try {
      const { result, exceptionDetails } = await connection.send('Runtime.callFunctionOn', { objectId: object.objectId, functionDeclaration: `function() { return this.isConnected ? (typeof this.checkVisibility === 'function' && !this.checkVisibility(${visibilityOptions}) ? 'hidden' : true) : false; }`, arguments: [{ value: null }], returnByValue: true }, entry.sessionId);
      if (exceptionDetails || ![true, false, 'hidden'].includes(result?.value)) throw new Error('Browser card element connection could not be read');
      if (result.value === false) return null;
      if (result.value === 'hidden') { await assertBrowserFramesUnchanged(connection, frames); return { visible: false, viewport_width: width, viewport_height: height }; }
    } finally { await connection.send('Runtime.releaseObject', { objectId: object.objectId }, entry.sessionId).catch(() => {}); }
    let model;
    try { ({ model } = await connection.send('DOM.getBoxModel', { backendNodeId }, entry.sessionId)); }
    catch (error) {
      if (!/Could not compute box model/.test(error?.message ?? '')) throw error;
      // Not rendered (display:none or a hidden ancestor): it has no box, which is not a 0x0 box at the top left.
      await assertBrowserFramesUnchanged(connection, frames);
      return { visible: false, viewport_width: width, viewport_height: height };
    }
    const transforms = new Map([[frames[0], point => point]]);
    let hidden = false;
    const toViewport = async child => {
      if (transforms.has(child)) return transforms.get(child);
      const up = await toViewport(child.parent);
      const owner = await connection.send('DOM.getFrameOwner', { frameId: child.frame.id }, child.parent.sessionId);
      // A frame hidden by its owner (a challenge frame waiting to be opened) hides everything inside it.
      const ownerWorld = child.parent === root ? world.contextId : (await connection.send('Page.createIsolatedWorld', { frameId: child.parent.frame.id, worldName: 'chariox-card-viewport', grantUniveralAccess: false }, child.parent.sessionId)).executionContextId;
      const { object: ownerObject } = await connection.send('DOM.resolveNode', { backendNodeId: owner.backendNodeId, executionContextId: ownerWorld }, child.parent.sessionId);
      if (ownerObject?.objectId) {
        try {
          const { result: shown } = await connection.send('Runtime.callFunctionOn', { objectId: ownerObject.objectId, functionDeclaration: `function() { return typeof this.checkVisibility !== 'function' || this.checkVisibility(${visibilityOptions}); }`, arguments: [{ value: null }], returnByValue: true }, child.parent.sessionId);
          if (shown?.value === false) hidden = true;
        } finally { await connection.send('Runtime.releaseObject', { objectId: ownerObject.objectId }, child.parent.sessionId).catch(() => {}); }
      }
      const { model: parentModel } = await connection.send('DOM.getBoxModel', { backendNodeId: owner.backendNodeId }, child.parent.sessionId);
      const quad = parentModel.content;
      const { executionContextId } = await connection.send('Page.createIsolatedWorld', { frameId: child.frame.id, worldName: 'chariox-card-viewport', grantUniveralAccess: false }, child.sessionId);
      const { result } = await connection.send('Runtime.evaluate', { contextId: executionContextId, returnByValue: true, expression: '[innerWidth,innerHeight]' }, child.sessionId);
      const [width, height] = result?.value ?? [];
      if (!(width > 0 && height > 0) || !Array.isArray(quad) || quad.length !== 8 || !quad.every(Number.isFinite) || Math.abs(quad[0] + quad[4] - quad[2] - quad[6]) > .1 || Math.abs(quad[1] + quad[5] - quad[3] - quad[7]) > .1) throw new Error('Browser card frame transform unavailable');
      const map = ([x, y]) => up([quad[0] + x * (quad[2] - quad[0]) / width + y * (quad[6] - quad[0]) / height, quad[1] + x * (quad[3] - quad[1]) / width + y * (quad[7] - quad[1]) / height]);
      transforms.set(child, map);
      return map;
    };
    if (!Array.isArray(model?.border) || model.border.length !== 8 || !model.border.every(Number.isFinite)) throw new Error('Invalid browser card frame geometry');
    const map = await toViewport(entry), points = [];
    for (let i = 0; i < 8; i += 2) points.push(map(model.border.slice(i, i + 2)));
    const x = Math.max(0, Math.min(width, Math.floor(Math.min(...points.map(p => p[0])) - 16)));
    const y = Math.max(0, Math.min(height, Math.floor(Math.min(...points.map(p => p[1])) - 16)));
    const right = Math.max(x, Math.min(width, Math.ceil(Math.max(...points.map(p => p[0])) + 16)));
    const bottom = Math.max(y, Math.min(height, Math.ceil(Math.max(...points.map(p => p[1])) + 16)));
    await assertBrowserFramesUnchanged(connection, frames);
    // The element's own box, clipped to the viewport (an offscreen frame clamps to an edge), must keep an area.
    const elementLeft = Math.max(0, Math.min(...points.map(p => p[0]))), elementRight = Math.min(width, Math.max(...points.map(p => p[0])));
    const elementTop = Math.max(0, Math.min(...points.map(p => p[1]))), elementBottom = Math.min(height, Math.max(...points.map(p => p[1])));
    if (hidden || !(elementRight > elementLeft && elementBottom > elementTop)) return { visible: false, viewport_width: width, viewport_height: height };
    return { rect: { x, y, width: right - x, height: bottom - y }, viewport_width: width, viewport_height: height };
  });
}

// Row 666: a challenge widget is a set of frames of its own origin (hCaptcha's checkbox and challenge frames,
// reCAPTCHA's anchor and its picture frame). A card anchored on one part of it shows the whole widget: the region
// takes in every visible frame of the origin(s) of the frames the anchor is in or holds, never of the page's own
// origin. Only frames directly in the page are measured; a page without such frames is unchanged.
const frameOrigin = frame => {
  if (typeof frame?.securityOrigin === 'string' && frame.securityOrigin && frame.securityOrigin !== 'null') return frame.securityOrigin;
  try { const origin = new URL(frame?.url).origin; return origin === 'null' ? null : origin; } catch { return null; }
};
async function widgetRects(connection, sessionId, tab, ref, child, anchorObjectId, contextId, width, height, anchorRect) {
  return withBrowserFrames(connection, sessionId, tab.target_id, tab.document_id, async frames => {
    const root = frames[0], origins = new Set(), owners = new Map(), rects = new Map();
    // A direct child frame is in the page's own frame tree when it renders in the page's process; a cross-process one
    // (hCaptcha, Turnstile, reCAPTCHA) may be missing there or only a placeholder, and is a renderer of its own whose
    // parent is the page. Both count, once, with the renderer's full frame record when there is one.
    const direct = [];
    for (const frame of [...(root.tree?.childFrames ?? []).map(({ frame }) => frame), ...frames.filter(entry => entry !== root && entry.parent === root).map(entry => entry.frame)]) {
      if (direct.some(known => known.id === frame.id)) continue;
      direct.push(frames.find(entry => entry.frame.id === frame.id)?.frame ?? frame);
    }
    const owner = async frame => {
      if (!owners.has(frame.id)) owners.set(frame.id, (await connection.send('DOM.getFrameOwner', { frameId: frame.id }, root.sessionId)).backendNodeId);
      return owners.get(frame.id);
    };
    const ownerRect = async frame => {
      if (rects.has(frame.id)) return rects.get(frame.id);
      let rect = null;
      const backendNodeId = await owner(frame);
      const { object } = await connection.send('DOM.resolveNode', { backendNodeId, executionContextId: contextId }, root.sessionId);
      if (object?.objectId) {
        let shown = false;
        try {
          const { result } = await connection.send('Runtime.callFunctionOn', { objectId: object.objectId, functionDeclaration: `function() { return typeof this.checkVisibility !== 'function' || this.checkVisibility(${visibilityOptions}); }`, arguments: [{ value: null }], returnByValue: true }, root.sessionId);
          shown = result?.value !== false;
        } finally { await connection.send('Runtime.releaseObject', { objectId: object.objectId }, root.sessionId).catch(() => {}); }
        let model = null;
        if (shown) try { ({ model } = await connection.send('DOM.getBoxModel', { backendNodeId }, root.sessionId)); } catch { model = null; }
        const quad = model?.border;
        if (Array.isArray(quad) && quad.length === 8 && quad.every(Number.isFinite)) {
          const xs = [quad[0], quad[2], quad[4], quad[6]], ys = [quad[1], quad[3], quad[5], quad[7]];
          const left = Math.max(0, Math.min(...xs)), right = Math.min(width, Math.max(...xs)), top = Math.max(0, Math.min(...ys)), bottom = Math.min(height, Math.max(...ys));
          if (right > left && bottom > top) rect = { left, top, right, bottom };
        }
      }
      rects.set(frame.id, rect);
      return rect;
    };
    if (child) {
      let entry = frames.find(f => f.prefix && ref.startsWith(f.prefix));
      while (entry && entry.parent && entry.parent !== root) entry = entry.parent;
      if (entry && entry !== root) origins.add(frameOrigin(entry.frame));
      else if (anchorRect) {
        // An element of a frame rendered in the page's own process: the direct frame whose box holds it.
        const cx = anchorRect.x + anchorRect.width / 2, cy = anchorRect.y + anchorRect.height / 2;
        for (const frame of direct) {
          const r = await ownerRect(frame);
          if (r && cx >= r.left && cx <= r.right && cy >= r.top && cy <= r.bottom) origins.add(frameOrigin(frame));
        }
      }
    } else if (anchorObjectId) {
      for (const frame of direct) {
        const { object } = await connection.send('DOM.resolveNode', { backendNodeId: await owner(frame), executionContextId: contextId }, root.sessionId);
        if (!object?.objectId) continue;
        try {
          const { result } = await connection.send('Runtime.callFunctionOn', { objectId: anchorObjectId, functionDeclaration: 'function(node) { const r = this.getBoundingClientRect(); return this === node || this.contains(node) || document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2) === node; }', arguments: [{ objectId: object.objectId }], returnByValue: true }, root.sessionId);
          if (result?.value === true) origins.add(frameOrigin(frame));
        } finally { await connection.send('Runtime.releaseObject', { objectId: object.objectId }, root.sessionId).catch(() => {}); }
      }
    }
    origins.delete(null); origins.delete(frameOrigin(root.frame));
    const found = [];
    if (!origins.size) return found;
    for (const frame of direct) {
      if (!origins.has(frameOrigin(frame))) continue;
      const r = await ownerRect(frame);
      if (r) found.push(r);
    }
    return found;
  });
}

// Runs in a controller-owned isolated world. A long read returns on the next
// geometry change, including scroll, resize, animation and element removal.
// The timer also settles hidden documents where animation frames are paused.
function watchBox(previous, doneText, resolveAnchor) {
  const original = this;
  const needle = doneText === null ? null : doneText.toLowerCase();
  const hasVisibleSiblingModalDoneText = node => {
    if (needle === null || typeof document.querySelectorAll !== 'function') return false;
    const w = innerWidth, h = innerHeight;
    for (const el of document.querySelectorAll('dialog[open], [role="dialog"], [role="alertdialog"]')) {
      if (!el || el === node || typeof el.getBoundingClientRect !== 'function') continue;
      const r = el.getBoundingClientRect();
      if (r.right <= r.left || r.bottom <= r.top || Math.min(w, r.right) <= Math.max(0, r.left) || Math.min(h, r.bottom) <= Math.max(0, r.top)) continue;
      if (typeof el.checkVisibility === 'function' && !el.checkVisibility({ visibilityProperty: true })) continue;
      if (String(el.innerText ?? '').toLowerCase().includes(needle)) return true;
    }
    return false;
  };
  const bodyHasDoneText = () => needle !== null && String(document.body?.innerText ?? '').toLowerCase().includes(needle);
  const read = () => {
    const node = resolveAnchor ? resolveAnchor() : original;
    if (!node?.isConnected || node.ownerDocument !== document) return bodyHasDoneText() ? { done: true } : null;
    if (needle !== null && String(node.innerText ?? '').toLowerCase().includes(needle)) return { done: true };
    if (hasVisibleSiblingModalDoneText(node)) return { done: true };
    const r = node.getBoundingClientRect(), w = innerWidth, h = innerHeight;
    // Row 655: hidden, not rendered or clipped to nothing by the viewport is the empty crop.
    if (r.right <= r.left || r.bottom <= r.top || Math.min(w, r.right) <= Math.max(0, r.left) || Math.min(h, r.bottom) <= Math.max(0, r.top)
      || typeof node.checkVisibility === 'function' && !node.checkVisibility({ visibilityProperty: true })) {
      if (bodyHasDoneText()) return { done: true };
      return { rect: { x: 0, y: 0, width: 0, height: 0 }, viewport_width: w, viewport_height: h };
    }
    const x = Math.max(0, Math.min(w, Math.floor(r.left - 16)));
    const y = Math.max(0, Math.min(h, Math.floor(r.top - 16)));
    const right = Math.max(x, Math.min(w, Math.ceil(r.right + 16)));
    const bottom = Math.max(y, Math.min(h, Math.ceil(r.bottom + 16)));
    return { rect: { x, y, width: right - x, height: bottom - y }, viewport_width: w, viewport_height: h };
  };
  const first = read();
  if (!previous || JSON.stringify(first) !== JSON.stringify(previous)) return first;
  return new Promise(resolve => {
    let frame;
    const done = value => { cancelAnimationFrame(frame); clearTimeout(timer); resolve(value); };
    const tick = () => {
      const value = read();
      if (JSON.stringify(value) !== JSON.stringify(previous)) done(value);
      else frame = requestAnimationFrame(tick);
    };
    const timer = setTimeout(() => done(read()), 1_000);
    frame = requestAnimationFrame(tick);
  });
}

// An App's confirmation preview is found by the host itself in the Tab's top document.
// The App never names the element: a page that holds more than one candidate shows nothing.
const confirmationSelector = '[data-chariox-confirmation]';
async function confirmationReference(host, scope, command) {
  const tab = await host.displayTarget({ tab_id: command.tab_id, generation: command.generation });
  const connection = await host.browser.ensureConnection();
  const sessionId = await host.browser.ensureTargetSession(connection, tab.target_id);
  const { root } = await connection.send('DOM.getDocument', { depth: 0 }, sessionId);
  const { nodeIds } = await connection.send('DOM.querySelectorAll', { nodeId: root.nodeId, selector: confirmationSelector }, sessionId);
  if (nodeIds?.length !== 1) throw new UserDomainRefusal('stale_reference');
  const { node } = await connection.send('DOM.describeNode', { nodeId: nodeIds[0] }, sessionId);
  const ref = `backend:${node.backendNodeId}`;
  rememberCardReferences(host, scope, tab, { dom_nodes: [{ document_index: 0, node_ref: ref }] });
  return ref;
}

// After the kernel restarted, or after the card's own Tab navigated, a card keeps its Tab but its
// document, generation and element are new. An observed iframe is restored by its saved identity;
// other cards use the Tab's whole page so the person can continue. A card that waits for page text keeps
// waiting for it on the new page (the person's step goes on across navigations); a verification
// never rebinds: its proof belongs to one document.
async function rebindCardRegion(host, command, scope, key) {
  if (!key || command.verification !== undefined || command.app_confirmation === true || command.release === true) throw new UserDomainRefusal('stale_reference');
  if (command.done_text !== undefined && (typeof command.done_text !== 'string' || !command.done_text.trim() || command.done_text.length > 200)) throw new UserDomainRefusal('stale_reference');
  if (popupOpenerLost(host, command.tab_id)) return { state: 'unavailable', reason: POPUP_OPENER_LOST_REASON };
  const tab = await host.displayTarget({ tab_id: command.tab_id, generation: host.generation });
  const connection = await host.browser.ensureConnection();
  const sessionId = await host.browser.ensureTargetSession(connection, tab.target_id);
  const { root } = await connection.send('DOM.getDocument', { depth: 0 }, sessionId);
  const { nodeId } = await connection.send('DOM.querySelector', { nodeId: root.nodeId, selector: 'body' }, sessionId);
  if (!nodeId) throw new UserDomainRefusal('stale_reference');
  const { node } = await connection.send('DOM.describeNode', { nodeId }, sessionId);
  const ref = `backend:${node.backendNodeId}`;
  forgetCardAnchor(host, key, true);
  rememberCardReferences(host, scope, tab, { dom_nodes: [{ document_index: 0, node_ref: ref }] });
  return resolveCardRegion(host, { op: command.op, card_id: command.card_id, tab_id: command.tab_id, ref, ...(command.done_text !== undefined ? { done_text: command.done_text } : {}) }, scope, undefined, true, true);
}

// `wholePage`: a card bound again after its Tab navigated shows the Tab's whole page, not the box of the body it is anchored
// on: that box can be a few pixels (on Google's sign-in page the card framed 20x20 and stayed that small).
export async function resolveCardRegion(host, command, scope, signal, recovering = false, wholePage = false) {
  pruneCardAnchors(host);
  const key = typeof command.card_id === 'string' ? `${scope}\0${command.card_id}` : null;
  if (command.rebind === true) return rebindCardRegion(host, command, scope, key);
  let anchor = key ? host.cardAnchors.get(key) : null;
  if (command.app_confirmation === true) {
    if (!key || command.release === true) throw new UserDomainRefusal('stale_reference');
    command = { ...command, ref: anchor?.ref ?? await confirmationReference(host, scope, command) };
  }
  if (command.release === true) {
    if (anchor?.tab_id === command.tab_id || host.cardFrames.get(key)?.tab_id === command.tab_id) forgetCardAnchor(host, key);
    await saveCardFrames(host);
    return { released: true };
  }
  if (anchor && (anchor.tab_id !== command.tab_id || anchor.ref !== command.ref)) throw new UserDomainRefusal('stale_reference');
  const remembered = anchor?.binding ?? host.cardReferences.get(scope)?.get(command.tab_id);
  const completion = () => ({state:'condition_met',reason:JSON.stringify({reason:'Verification accepted',card_id:command.card_id,tab_id:command.tab_id,generation:anchor.binding.generation,document_id:anchor.binding.document_id,verification_result:anchor.verification.receipt})});
  // Row 691: a popup restored by URL after a cold restart has no window.opener (postMessage and
  // window.close() do nothing). Never rebind or bind a card to a broken restored popup.
  if (command.app_confirmation !== true && popupOpenerLost(host, command.tab_id)) {
    if (anchor?.verification?.receipt?.result === 'accepted') return completion();
    return { state: 'unavailable', reason: POPUP_OPENER_LOST_REASON };
  }
  // A card that waits for a response or for page text ends only when that happens: losing its element first is not completion.
  const gone = async reason => {
    if (anchor?.verification?.receipt?.result === 'accepted') return completion();
    // After a restart the anchor is gone but the command still names the verification: its proof is lost, which is reported as
    // unavailable (never completion). The kernel keeps the person's card pending and binds it again without the proof.
    if (anchor?.verification || command.verification !== undefined || command.done_text !== undefined) return {state:'unavailable',reason};
    return {state:'condition_met',reason};
  };
  // A card bound under an earlier controller generation outlives a restart only by rebinding: tell the
  // kernel the browser restarted before the empty reference memory reads as a changed document.
  // Row 691: if this card was open on the opener of a popup that lost window.opener on cold restart,
  // interrupt the card plainly so the person/agent restarts the sign-in instead of following a dead popup.
  if (command.generation !== undefined && command.generation !== host.generation) {
    if (command.app_confirmation !== true && host.interruptedPopupForOpener?.(command.tab_id, { generation: command.generation })) {
      if (anchor?.verification?.receipt?.result === 'accepted') return completion();
      host.acknowledgeInterruptedOpener?.(command.tab_id);
      return { state: 'unavailable', reason: POPUP_OPENER_LOST_REASON };
    }
    return gone('Browser restarted');
  }
  // Row 666: the open card's Tab closed (a sign-in popup closes itself when the person is done, or the person closes it):
  // the card ends now like any card whose Tab closed, never as an element that is no longer available. An open card is
  // one with an anchor, or one the kernel observes again with its bound document (the host's own close retires the
  // anchor first). A new card on a closed Tab is refused.
  const openCard = anchor || command.document_id !== undefined && command.generation === host.generation;
  if (openCard && host.browser && !host.tabs.has(command.tab_id)) return gone('Browser tab closed');
  // A popup that closed itself can still be listed until the next inventory read: its browser target being gone is the
  // same closure, read on this observation (never 15 s of retries that end as unavailable).
  const cardTab = async binding => {
    try { return await host.displayTarget(binding); }
    catch (error) { if (openCard && error?.code === 'browser_target_not_found') return null; throw error; }
  };
  if ((!remembered || !remembered.refs.has(command.ref)) && command.document_id !== undefined) {
    const tab = await cardTab({ tab_id: command.tab_id, generation: command.generation });
    if (!tab) return gone('Browser tab closed');
    if (tab.document_id !== command.document_id) return gone('Browser document changed');
    return { state: 'unavailable', reason: 'Browser region reference expired; take a fresh snapshot and ask again' };
  }
  if (!remembered || !remembered.refs.has(command.ref) || !validReference(command.ref)) throw new UserDomainRefusal('stale_reference');
  if (remembered.generation !== host.generation || command.generation !== undefined && command.generation !== host.generation) return gone('Browser restarted');
  if (command.document_id !== undefined && command.document_id !== remembered.document_id) return gone('Browser document changed');
  const tab = await cardTab({ tab_id: command.tab_id, generation: remembered.generation });
  if (!tab) return gone('Browser tab closed');
  if (tab.document_id !== remembered.document_id) return gone('Browser document changed');
  if (command.done_text !== undefined && (typeof command.done_text !== 'string' || !command.done_text.trim() || command.done_text.length > 200)) throw new Error('Browser card done text must be 1 to 200 characters');
  if (command.done_text !== undefined && remembered.children.has(command.ref)) throw new Error('Browser card done text needs a page element, not a frame');
  const config = command.verification ? validateCardVerification(command.verification, new URL(tab.url).origin) : null;
  if (config && (!key || !command.ref.startsWith('backend:'))) throw new Error('Browser verification requires a card identity and a Tab-document region');
  if (anchor && JSON.stringify(anchor.verification?.config ?? null) !== JSON.stringify(config)) throw new UserDomainRefusal('stale_reference');
  if (anchor && anchor.doneText !== (command.done_text ?? null)) throw new UserDomainRefusal('stale_reference');
  const browser = host.browser, connection = await browser.ensureConnection();
  const sessionId = await browser.ensureTargetSession(connection, tab.target_id);
  const current = async () => (await connection.send('Page.getFrameTree', {}, sessionId)).frameTree?.frame;
  // A page that navigates takes its element with it: the element is gone because the document changed, which is a navigation
  // of the card's Tab (the person's step goes on), not the element being removed from the page the card was raised on.
  let world;
  const goneElement = async () => {
    const now = await current().catch(() => null);
    if (now?.loaderId !== undefined && now.loaderId !== remembered.document_id) return gone('Browser document changed');
    if (command.done_text !== undefined) {
      const check = await connection.send('Runtime.evaluate', {
        expression: `String(document.body?.innerText ?? '').toLowerCase().includes(${JSON.stringify(command.done_text.toLowerCase())})`,
        ...(world?.contextId === undefined ? {} : { contextId: world.contextId }),
        returnByValue: true,
      }, sessionId).catch(() => null);
      if (check?.result?.value === true) return { state: 'condition_met', reason: 'The page shows what the person was asked to reach' };
    }
    return gone('Browser element disappeared');
  };
  const frame = await current();
  if (frame?.loaderId !== remembered.document_id) return gone('Browser document changed');
  if (key) {
    if (!anchor) {
      if (host.cardAnchors.size >= maxAnchors) throw new Error('Browser card limit reached; close an existing browser card and try again');
      // Pin only this card's binding. Snapshot cache eviction must not retire
      // a live element. Failed registration expires without a watcher renewal.
      anchor = { scope, tab_id: command.tab_id, ref: command.ref, doneText: command.done_text ?? null, wholePage, binding: {
        generation: remembered.generation, document_id: remembered.document_id, refs: new Set([command.ref]),
        children: new Set(remembered.children.has(command.ref) ? [command.ref] : []),
        frameOwners: new Map(remembered.frameOwners?.has(command.ref) ? [[command.ref, remembered.frameOwners.get(command.ref)]] : []),
        frameRoots: new Set(remembered.frameRoots?.has(command.ref) ? [command.ref] : []),
      } };
      if (config) anchor.verification = await BrowserCardVerification.create(connection, sessionId, frame, config);
      if (signal?.aborted) {
        anchor.verification?.close();
        throw new Error('Browser card observation cancelled');
      }
      const existing = host.cardAnchors.get(key);
      if (existing) {
        anchor.verification?.close();
        anchor = existing;
        if (anchor.tab_id !== command.tab_id || anchor.ref !== command.ref
          || JSON.stringify(anchor.verification?.config ?? null) !== JSON.stringify(config)
          || anchor.doneText !== (command.done_text ?? null)) {
          throw new UserDomainRefusal('stale_reference');
        }
      } else {
        if (host.cardAnchors.size >= maxAnchors) {
          anchor.verification?.close();
          throw new Error('Browser card limit reached; close an existing browser card and try again');
        }
        try {
          rememberCardFrame(host, key, command.tab_id, remembered.frameIdentities?.get(command.ref));
        } catch (error) {
          anchor.verification?.close();
          throw error;
        }
        host.cardAnchors.set(key, anchor);
        anchor.recoverFrame = recovering && host.cardFrames.get(key)?.tab_id === command.tab_id;
      }
    }
    anchor.expires = Date.now() + anchorLifetimeMs;
  }
  if (anchor?.verification?.receipt?.result === 'accepted') return completion();
  world = await browser.ensureFocusWorld(connection, sessionId, tab.target_id, frame);
  let objectId;
  try {
    let box;
    if (anchor && (anchor.verification || anchor.doneText !== null) && !anchor.elementResolver) {
      const resolved=await connection.send('DOM.resolveNode',{backendNodeId:Number(command.ref.slice(8)),executionContextId:world.contextId},sessionId);
      objectId=resolved.object?.objectId;
      if(!objectId)return goneElement();
      const tracked = await connection.send('Runtime.callFunctionOn', {objectId,functionDeclaration:String(trackCardElement),returnByValue:false},sessionId);
      if (tracked.exceptionDetails || !tracked.result?.objectId) throw new Error('Browser card element tracking could not start');
      anchor.elementResolver = tracked.result.objectId;
      const resolver = anchor.elementResolver;
      anchor.releaseElement = () => { void connection.send('Runtime.releaseObject',{objectId:resolver},sessionId).catch(()=>{}); };
      await anchor.verification?.bindInput(objectId,world.contextId,resolver);
    }
    if (anchor?.elementResolver) {
      if (objectId) await connection.send('Runtime.releaseObject',{objectId},sessionId);
      objectId = undefined;
      const resolved = await connection.send('Runtime.callFunctionOn', {objectId:anchor.elementResolver,functionDeclaration:'function(){return this()}',returnByValue:false},sessionId);
      if (resolved.exceptionDetails) return goneElement();
      objectId = resolved.result?.objectId;
      if (!objectId) return goneElement();
    }
    let frameOwnerRef = anchor?.frameOwnerRef ?? (remembered.frameRoots?.has(command.ref) ? remembered.frameOwners.get(command.ref) : null);
    const readBox = async after => {
      if (signal?.aborted) throw new Error('Browser card observation cancelled');
      if (anchor?.recoverFrame) {
        const found = await resolveCardFrame(connection, sessionId, world.contextId, host.cardFrames.get(key).frame);
        if (found) {
          if (objectId) await connection.send('Runtime.releaseObject', { objectId }, sessionId);
          objectId = undefined;
          frameOwnerRef = anchor.frameOwnerRef = found; anchor.recoverFrame = false;
        }
      }
      if (remembered.children.has(command.ref) && !frameOwnerRef) {
        let child;
        try { child = await childFrameBox(browser, connection, sessionId, tab, { ...command, after }, signal); }
        catch (error) {
          if (!/No node with given id|Could not find node with given id|Could not find object with given id/.test(error?.message ?? '')) throw error;
          child = null;
        }
        if (signal?.aborted) throw new Error('Browser card observation cancelled');
        if (child !== null) return child?.visible === false ? emptyCrop(child.viewport_width, child.viewport_height) : child;
        frameOwnerRef = remembered.frameOwners?.get(command.ref);
        if (!frameOwnerRef) return null;
        if (anchor) anchor.frameOwnerRef = frameOwnerRef;
      }
      if (frameOwnerRef && after) await waitCardDelay(100, signal);
      if (!objectId) {
        const resolved = await connection.send('DOM.resolveNode', { backendNodeId: Number((frameOwnerRef ?? command.ref).slice(8)), executionContextId: world.contextId }, sessionId);
        objectId = resolved.object?.objectId;
        if (!objectId) return null;
      }
      const reply = await connection.send('Runtime.callFunctionOn', { objectId, functionDeclaration: String(watchBox), arguments: [{ value: after ?? null }, { value: command.done_text ?? null }, ...(anchor?.elementResolver ? [{ objectId: anchor.elementResolver }] : [])], returnByValue: true, awaitPromise: true }, sessionId);
      if (signal?.aborted) throw new Error('Browser card observation cancelled');
      if (reply.exceptionDetails) throw new Error('Browser card geometry could not be read');
      return reply.result?.value;
    };
    // Row 666: a card that grew to its widget waits on its anchor's own geometry; comparing the union with the anchor
    // alone would end every long read at once.
    box = await readBox(command.after !== undefined && anchor?.anchorBox ? anchor.anchorBox : command.after);
    // Row 655: at registration an element without visible area (a challenge frame not opened yet) gets the
    // existing geometry window to appear; after it the card is the empty crop and the kernel tells the agent so.
    for (const deadline = Date.now() + registrationWaitMs; command.after === undefined && !signal?.aborted && box && box.done !== true && !hasArea(box) && Date.now() < deadline;) box = await readBox(box);
    if (signal?.aborted) throw new Error('Browser card observation cancelled');
    // Row 666: a visible anchor in a challenge widget shows the whole widget (its challenge frame grows the card when it opens).
    if (anchor && box && box.done !== true && box.rect) anchor.anchorBox = { rect: box.rect, viewport_width: box.viewport_width, viewport_height: box.viewport_height };
    // A card bound again to a page waits on its anchor's own box (above) but shows the whole page; a restored iframe crop stays one.
    if (anchor?.wholePage && !anchor.frameOwnerRef && box && box.done !== true && box.rect) box = emptyCrop(box.viewport_width, box.viewport_height);
    if (box && box.done !== true && hasArea(box) && !(command.app_confirmation === true)) {
      const child = remembered.children.has(command.ref) && !frameOwnerRef;
      // A widget can cover its opener after an OAuth popup closes. Follow only the frame hit over that anchor; unrelated frames stay out.
      const holdsFrame = child || (objectId && (await connection.send('Runtime.callFunctionOn', { objectId, functionDeclaration: "function() { const r = this.getBoundingClientRect(); return this.localName === 'iframe' || typeof this.querySelector === 'function' && !!this.querySelector('iframe') || document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2)?.localName === 'iframe'; }", arguments: [{ value: null }], returnByValue: true }, sessionId)).result?.value === true);
      const extra = !holdsFrame ? [] : await widgetRects(connection, sessionId, tab, command.ref, child, child ? null : objectId, world.contextId, box.viewport_width, box.viewport_height, box.rect);
      if (extra.length) {
        // A page element that holds a widget (the agent named the page's main element, as its instructions say) is
        // framed on the widget it holds, so the challenge shows at a readable scale; the card still scrolls over the
        // whole page. An element inside the widget is framed with the rest of the widget.
        const own = child ? [box.rect] : [];
        const vw = box.viewport_width, vh = box.viewport_height;
        const left = Math.max(0, Math.floor(Math.min(...own.map(r => r.x), ...extra.map(r => r.left - 16))));
        const top = Math.max(0, Math.floor(Math.min(...own.map(r => r.y), ...extra.map(r => r.top - 16))));
        const right = Math.min(vw, Math.ceil(Math.max(...own.map(r => r.x + r.width), ...extra.map(r => r.right + 16))));
        const bottom = Math.min(vh, Math.ceil(Math.max(...own.map(r => r.y + r.height), ...extra.map(r => r.bottom + 16))));
        box = { ...box, rect: { x: left, y: top, width: Math.max(0, right - left), height: Math.max(0, bottom - top) } };
      }
    }
    // Row 655/666: an anchor hidden inside a widget (the closed challenge's Verify button) shows the widget's visible
    // frames (its checkbox) at a readable scale instead of the whole page; the agent is still told the anchor is hidden.
    let anchorHidden = false;
    if (box && box.done !== true && box.rect && !hasArea(box) && command.app_confirmation !== true && remembered.children.has(command.ref)) {
      const extra = await widgetRects(connection, sessionId, tab, command.ref, true, null, world.contextId, box.viewport_width, box.viewport_height, null);
      if (extra.length) {
        const vw = box.viewport_width, vh = box.viewport_height;
        const left = Math.max(0, Math.floor(Math.min(...extra.map(r => r.left - 16)))), top = Math.max(0, Math.floor(Math.min(...extra.map(r => r.top - 16))));
        const right = Math.min(vw, Math.ceil(Math.max(...extra.map(r => r.right + 16)))), bottom = Math.min(vh, Math.ceil(Math.max(...extra.map(r => r.bottom + 16))));
        if (right > left && bottom > top) { box = { ...box, rect: { x: left, y: top, width: right - left, height: bottom - top } }; anchorHidden = true; }
      }
    }
    if ((await current())?.loaderId !== remembered.document_id) return gone('Browser document changed');
    if (box === null) return goneElement();
    if (box.done === true) return { state: 'condition_met', reason: 'The page shows what the person was asked to reach' };
    if (!box || ![box.rect?.x, box.rect?.y, box.rect?.width, box.rect?.height, box.viewport_width, box.viewport_height].every(v => Number.isSafeInteger(v) && v >= 0)) throw new Error('Invalid browser card geometry');
    // Only the site origin is projected: URLs can contain userinfo and secret query parameters.
    let origin;
    try { origin = new URL(tab.url).origin; } catch { throw new Error('Invalid browser card site address'); }
    const region = { tab_id: tab.tab_id, ref: command.ref, generation: host.generation, document_id: tab.document_id, origin, ...box,
      ...(config ? {verification:config} : {}), ...(command.done_text === undefined ? {} : {done_text:command.done_text}), ...(anchor?.verification?.receipt ? {verification_result:anchor.verification.receipt} : {}) };
    if (anchor) anchor.region = region;
    await saveCardFrames(host);
    return { state: 'present', region, ...(anchorHidden ? { anchor_hidden: true } : {}) };
  } catch (error) {
    if (/No node with given id|Could not find node with given id|Could not find object with given id/.test(error?.message ?? '')) return goneElement();
    if (/Execution context was destroyed|Cannot find context with specified id/.test(error?.message ?? '')) return gone('Browser document changed');
    if (error instanceof BrowserSnapshotError && ['stale_document_reference', 'stale_element_reference'].includes(error.code)) return gone('Browser document changed');
    throw error;
  } finally {
    if (objectId) await connection.send('Runtime.releaseObject', { objectId }, sessionId).catch(() => {});
  }
}
