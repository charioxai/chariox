// MP-08 / MP-09 / MP-10 / MP-11: production host entry and renderer geometry,
// with deterministic CDP transport. Real-browser/provider drills remain separate.
import test from 'node:test';
import assert from 'node:assert/strict';
import { runInNewContext } from 'node:vm';
import { mkdtemp, rm, readFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { KernelBrowserHost, scheduleHostRequest } from './kernel-browser-host.mjs';
import { PassThrough } from 'node:stream';
import { UserDomainRefusal } from './kernel-browser-refusal.mjs';
import { BrowserControllerStdioServer } from './browser-controller.mjs';
import { BrowserControllerError } from './browser-controller-cdp.mjs';

async function withHost(run) {
  const root = await mkdtemp(path.join(tmpdir(), 'card-region-'));
  const host = new KernelBrowserHost(root), calls = [], document = { elementFromPoint: () => null };
  const state = { document_id: 'doc', width: 800, height: 600, box: { left: 80, top: 90, right: 180, bottom: 140 } };
  const node = { isConnected: true, ownerDocument: document, innerText: '', getBoundingClientRect: () => state.box };
  const tab = { tab_id: 'one', target_id: 'target', document_id: 'doc', url: 'https://user:pass@example.com/login?token=private#fragment' };
  const connection = { subscribe: () => () => {}, async send(method, params) {
    calls.push(method);
    if (method === 'Runtime.evaluate' && params.expression === 'document.baseURI') return {result:{value:state.baseURI ?? 'https://example.com/base/'}};
    if (method === 'Runtime.evaluate' && params.expression?.includes('document.body')) return {result:{value:runInNewContext(params.expression, { document })}};
    if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'frame', loaderId: state.document_id } } };
    if (method === 'DOM.resolveNode') return { object: { objectId: 'element' } };
    if (method === 'Runtime.callFunctionOn' && params.functionDeclaration.includes('function trackCardElement')) return {result:{objectId:'resolver'}};
    if (method === 'Runtime.callFunctionOn' && params.objectId === 'resolver') return {result:(state.replacement ?? node).isConnected ? {objectId:'element'} : {subtype:'null',value:null}};
    if (method === 'Runtime.callFunctionOn' && params.functionDeclaration.includes('function bindVerificationInput')) return {result:{objectId:'cleanup'}};
    if (method === 'Runtime.callFunctionOn') {
      const context = { document, innerWidth: state.width, innerHeight: state.height, setTimeout, clearTimeout,
        requestAnimationFrame: callback => setTimeout(callback, 5), cancelAnimationFrame: clearTimeout };
      const result = await runInNewContext(`(${params.functionDeclaration})`, context).call(state.replacement ?? node, params.arguments[0].value, params.arguments[1]?.value ?? null, params.arguments[2]?.objectId === 'resolver' ? () => state.replacement ?? (node.isConnected ? node : null) : undefined);
      return { result: { value: JSON.parse(JSON.stringify(result)) } };
    }
    return {};
  } };
  host.generation = 1; host.start = async () => {};
  host.tabs.set(tab.tab_id, tab);
  host.target = async command => ({ ...tab, tab_id: command.tab_id });
  host.displayTarget = async command => ({ ...tab, tab_id: command.tab_id, document_id: state.document_id });
  host.browser = { ensureConnection: async () => connection, ensureTargetSession: async () => 'session', ensureFocusWorld: async () => ({ contextId: 7 }),
    snapshot: async () => ({ document_id: state.document_id, dom_nodes: [{ node_ref: 'backend:42', document_index: 0 }], dom_documents: [] }) };
  const snapshot = (scope = 'agent:a', tab_id = 'one') => host.request({ op: 'snapshot', tab_id, generation: 1, observed_by: scope });
  const region = extra => host.request({ op: 'popup_region', tab_id: 'one', ref: 'backend:42', observed_by: 'agent:a', ...extra });
  try { await run({ host, state, node, document, calls, snapshot, region }); }
  finally { await rm(root, { recursive: true, force: true }); }
}

test('MP-11 card region requires a snapshot ref from the same observer and Tab', () => withHost(async ({ snapshot, region, calls }) => {
  await assert.rejects(region({}), { code: 'user_domain_stale_reference' });
  await snapshot();
  for (const invalid of [{ tab_id: 'two' }, { observed_by: 'agent:b' }, { ref: 'backend:999' }, { ref: 'backend:42;private' }]) {
    await assert.rejects(region(invalid), { code: 'user_domain_stale_reference' });
  }
  assert.equal(calls.includes('DOM.resolveNode'), false, 'foreign references never reach CDP');
  const result = await region({});
  assert.equal(result.state, 'present');
  assert.deepEqual(result.region.rect, { x: 64, y: 74, width: 132, height: 82 });
  assert.equal(result.region.origin, 'https://example.com', 'userinfo, query and fragment stay out of the card');
  assert.equal(calls.includes('Page.captureScreenshot'), false, 'card geometry does not create another display');
}));

test('an App confirmation region is found by the host in the Tab document, never from a reference the App supplies', () => withHost(async ({ host, region, calls }) => {
  const connection = await host.browser.ensureConnection(), base = connection.send, sent = [];
  let matches = [7];
  connection.send = async (method, params, session) => {
    sent.push({ method, params });
    if (method === 'DOM.getDocument') return { root: { nodeId: 1 } };
    if (method === 'DOM.querySelectorAll') return { nodeIds: matches };
    if (method === 'DOM.describeNode') return { node: { backendNodeId: 42 } };
    return base(method, params, session);
  };
  // The real host resolves a Tab only under its current generation, as its display target does.
  host.displayTarget = async command => {
    if (command.generation !== host.generation) throw new UserDomainRefusal('stale_epoch');
    return { tab_id: command.tab_id, target_id: 'target', document_id: 'doc', url: 'https://example.com/' };
  };
  await assert.rejects(region({ card_id: 'app-confirm-0', app_confirmation: true, ref: undefined }), { code: 'user_domain_stale_epoch' });
  const found = await region({ card_id: 'app-confirm-1', app_confirmation: true, ref: undefined, generation: 1 });
  assert.equal(found.state, 'present');
  assert.equal(found.region.ref, 'backend:42');
  assert.deepEqual(sent.find(call => call.method === 'DOM.querySelectorAll').params, { nodeId: 1, selector: '[data-chariox-confirmation]' });
  // The follow-up poll names the reference the host returned and needs no flag.
  const followed = await region({ card_id: 'app-confirm-1', ref: 'backend:42', generation: 1, document_id: 'doc' });
  assert.equal(followed.state, 'present');
  // Two matching elements mean the page tampered with the preview: nothing is shown.
  matches = [7, 8];
  await assert.rejects(region({ card_id: 'app-confirm-2', app_confirmation: true, ref: undefined, generation: 1 }), { code: 'user_domain_stale_reference' });
  assert.equal(calls.includes('DOM.getDocument'), false, 'the base fake never saw the confirmation query');
}));

test('after a browser restart a person card is bound again to the whole page (a plain card by the restart notice, a card that waits for text or a proof by unavailable "Browser restarted"); a rebind never carries a proof', () => withHost(async ({ host, snapshot, region, state }) => {
  await snapshot();
  const first = await region({ card_id: 'person-card' });
  assert.equal(first.state, 'present');
  // The kernel restarted: the Tab came back with a new document, and the controller a new generation.
  host.generation = 2; state.document_id = 'doc-2';
  // The restarted controller remembers nothing: no snapshot references, no anchors.
  host.cardReferences.clear(); host.cardAnchors.clear();
  const lost = await region({ card_id: 'person-card', generation: 1, document_id: 'doc' });
  assert.equal(lost.state, 'condition_met');
  assert.equal(lost.reason, 'Browser restarted');
  const connection = await host.browser.ensureConnection(), base = connection.send, sent = [];
  connection.send = async (method, params, session) => {
    sent.push({ method, params });
    if (method === 'DOM.getDocument') return { root: { nodeId: 1 } };
    if (method === 'DOM.querySelector') return { nodeId: 5 };
    if (method === 'DOM.describeNode') return { node: { backendNodeId: 77 } };
    return base(method, params, session);
  };
  const again = await region({ card_id: 'person-card', ref: undefined, rebind: true });
  assert.equal(again.state, 'present');
  assert.equal(again.region.ref, 'backend:77');
  assert.equal(again.region.generation, 2);
  assert.equal(again.region.document_id, 'doc-2');
  assert.equal(again.region.tab_id, 'one');
  assert.deepEqual(sent.find(call => call.method === 'DOM.querySelector').params, { nodeId: 1, selector: 'body' });
  // The poll that follows names the new binding and keeps following the page.
  const followed = await region({ card_id: 'person-card', ref: 'backend:77', generation: 2, document_id: 'doc-2' });
  assert.equal(followed.state, 'present');
  for (const refused of [{ app_confirmation: true }, { release: true }, { verification: { challenge_id: 'x', url: 'https://example.com/verify', accepted_json_pointer: '/accepted' } }]) {
    await assert.rejects(region({ card_id: 'person-card', ref: undefined, rebind: true, ...refused }), { code: 'user_domain_stale_reference' });
  }
  await assert.rejects(region({ card_id: undefined, ref: undefined, rebind: true }), { code: 'user_domain_stale_reference' });
}));
test('546 a done_text card is bound again to the page its Tab navigated to, keeps its text, and settles when the text shows there', () => withHost(async ({ host, snapshot, region, state, node }) => {
  await snapshot();
  const command = { card_id: 'person-nav', done_text: 'Welcome home' };
  const first = await region(command);
  assert.equal(first.state, 'present');
  // The page navigates inside the person's step (a sign-in redirect): the observation reports the change, the kernel rebinds.
  state.document_id = 'doc-2';
  const moved = await region({ ...command, generation: 1, document_id: 'doc' });
  assert.deepEqual(moved, { state: 'unavailable', reason: 'Browser document changed' });
  const connection = await host.browser.ensureConnection(), base = connection.send;
  connection.send = async (method, params, session) => {
    if (method === 'DOM.getDocument') return { root: { nodeId: 1 } };
    if (method === 'DOM.querySelector') return { nodeId: 5 };
    if (method === 'DOM.describeNode') return { node: { backendNodeId: 77 } };
    return base(method, params, session);
  };
  const again = await region({ card_id: 'person-nav', ref: undefined, rebind: true, done_text: 'Welcome home' });
  assert.equal(again.state, 'present');
  assert.equal(again.region.ref, 'backend:77');
  assert.equal(again.region.document_id, 'doc-2');
  assert.equal(again.region.done_text, 'Welcome home', 'the card keeps waiting for its text on the new page');
  const followed = await region({ card_id: 'person-nav', ref: 'backend:77', generation: 1, document_id: 'doc-2', done_text: 'Welcome home' });
  assert.equal(followed.state, 'present');
  node.innerText = 'Welcome Home, Ada';
  assert.deepEqual(await region({ card_id: 'person-nav', ref: 'backend:77', generation: 1, document_id: 'doc-2', done_text: 'Welcome home' }), { state: 'condition_met', reason: 'The page shows what the person was asked to reach' });
}));
test('a card bound again after its Tab navigated shows the whole page, even when the body\'s own box is a few pixels (Google sign-in)', () => withHost(async ({ host, snapshot, region, state }) => {
  await snapshot();
  const first = await region({ card_id: 'person-signin' });
  assert.equal(first.state, 'present');
  // A sign-in redirect: the card's Tab navigates (the kernel keeps the person's card and binds it again) and the new page's
  // body has a tiny box of its own.
  state.document_id = 'doc-2';
  state.box = { left: 0, top: 0, right: 4, bottom: 4 };
  const connection = await host.browser.ensureConnection(), base = connection.send;
  connection.send = async (method, params, session) => {
    if (method === 'DOM.getDocument') return { root: { nodeId: 1 } };
    if (method === 'DOM.querySelector') return { nodeId: 5 };
    if (method === 'DOM.describeNode') return { node: { backendNodeId: 77 } };
    return base(method, params, session);
  };
  const again = await region({ card_id: 'person-signin', ref: undefined, rebind: true });
  assert.equal(again.state, 'present');
  assert.deepEqual(again.region.rect, { x: 0, y: 0, width: 0, height: 0 }, 'the bound-again card frames the whole page');
  const followed = await region({ card_id: 'person-signin', ref: 'backend:77', generation: 1, document_id: 'doc-2' });
  assert.equal(followed.state, 'present');
  assert.deepEqual(followed.region.rect, { x: 0, y: 0, width: 0, height: 0 }, 'and keeps framing it on later observations');
  // A card raised on an element keeps framing that element.
  state.box = { left: 80, top: 90, right: 180, bottom: 140 };
  const plain = await region({ card_id: 'person-plain', ref: 'backend:77', generation: 1, document_id: 'doc-2' });
  assert.ok(plain.region.rect.width > 0 && plain.region.rect.height > 0, JSON.stringify(plain.region.rect));
}));
test('546 a verification card survives its Tab navigating: it is bound to the new page without its proof, which lapsed with the old document', () => withHost(async ({ host, snapshot, region, state }) => {
  const verification = { challenge_id: 'challenge-nav', url: 'https://example.com/verify', accepted_json_pointer: '/accepted' };
  await snapshot();
  const first = await region({ card_id: 'verification-nav', verification });
  assert.equal(first.state, 'present');
  assert.ok(first.region.verification, 'the card watches for its proof');
  state.document_id = 'doc-2';
  // The observation reports the navigation as unavailable (the proof belongs to one document); the kernel rebinds, never completes.
  assert.deepEqual(await region({ card_id: 'verification-nav', verification, generation: 1, document_id: 'doc' }), { state: 'unavailable', reason: 'Browser document changed' });
  const connection = await host.browser.ensureConnection(), base = connection.send;
  connection.send = async (method, params, session) => {
    if (method === 'DOM.getDocument') return { root: { nodeId: 1 } };
    if (method === 'DOM.querySelector') return { nodeId: 5 };
    if (method === 'DOM.describeNode') return { node: { backendNodeId: 77 } };
    return base(method, params, session);
  };
  const again = await region({ card_id: 'verification-nav', ref: undefined, rebind: true });
  assert.equal(again.state, 'present');
  assert.equal(again.region.document_id, 'doc-2');
  assert.equal(again.region.verification, undefined, 'no proof is carried to a page where its input is gone');
  assert.equal(host.cardAnchors.get('agent:a\0verification-nav')?.verification, undefined);
}));
test('546 a second navigation while the card is being rebound leaves it rebindable: the next rebind binds the newest page', () => withHost(async ({ host, snapshot, region, state }) => {
  await snapshot();
  assert.equal((await region({ card_id: 'multi-step' })).state, 'present');
  state.document_id = 'doc-2';
  assert.equal((await region({ card_id: 'multi-step', generation: 1, document_id: 'doc' })).reason, 'Browser document changed');
  const connection = await host.browser.ensureConnection(), base = connection.send;
  let redirected = false;
  connection.send = async (method, params, session) => {
    if (method === 'DOM.getDocument') return { root: { nodeId: 1 } };
    if (method === 'DOM.querySelector') return { nodeId: 5 };
    if (method === 'DOM.describeNode') { if (!redirected) { redirected = true; state.document_id = 'doc-3'; } return { node: { backendNodeId: 77 } }; }
    return base(method, params, session);
  };
  // The page redirects again after the new anchor was installed: the rebind reports the change (never throws, never completes).
  const interrupted = await region({ card_id: 'multi-step', ref: undefined, rebind: true });
  assert.notEqual(interrupted.state, 'present');
  assert.equal(interrupted.reason, 'Browser document changed');
  // The kernel retries the rebind itself (the old reference is stale by now); it binds the newest page.
  const again = await region({ card_id: 'multi-step', ref: undefined, rebind: true });
  assert.equal(again.state, 'present');
  assert.equal(again.region.document_id, 'doc-3');
}));
test('a verification card whose proof was lost with the restart reports unavailable "Browser restarted" (the kernel keeps the card and rebinds it without the proof), never a completed card', () => withHost(async ({ host, snapshot, region }) => {
  const verification = { challenge_id: 'challenge-one', url: 'https://example.com/verify', accepted_json_pointer: '/accepted' };
  await snapshot();
  const first = await region({ card_id: 'verification', verification });
  assert.equal(first.state, 'present');
  assert.ok(host.cardAnchors.get('agent:a\0verification').verification, 'the card is watching for its proof');
  // The kernel restarted: a new controller generation that remembers no anchor and no snapshot reference.
  host.generation = 2;
  host.cardReferences.clear(); host.cardAnchors.clear();
  // The recovered card polls with the old generation and its verification condition.
  const lost = await region({ card_id: 'verification', verification, generation: 1, document_id: 'doc' });
  assert.equal(lost.state, 'unavailable', 'a lost proof is reported as unavailable, never as success; the kernel keeps the card pending and rebinds it');
  assert.equal(lost.reason, 'Browser restarted');
  // The same poll for a plain card is still the restart notice the kernel rebinds from.
  const plain = await region({ card_id: 'plain', generation: 1, document_id: 'doc' });
  assert.equal(plain.state, 'condition_met');
  assert.equal(plain.reason, 'Browser restarted');
}));

test('MP-08/MP-10 card geometry follows scrolling, movement and viewport resize without another snapshot', () => withHost(async ({ snapshot, region, state }) => {
  await snapshot();
  const initial = (await region({})).region;
  const after = ({ rect, viewport_width, viewport_height }) => ({ rect, viewport_width, viewport_height });
  const waiting = region({ generation: 1, document_id: 'doc', after: after(initial) });
  await delay(20);
  state.box = { left: 20, top: -10, right: 120, bottom: 40 };
  const moved = await waiting;
  assert.deepEqual(moved.region.rect, { x: 4, y: 0, width: 132, height: 56 });
  state.width = 100; state.height = 40;
  const resized = await region({ generation: 1, document_id: 'doc', after: after(moved.region) });
  assert.deepEqual(resized.region.rect, { x: 4, y: 0, width: 96, height: 40 });
  assert.equal(resized.region.viewport_width, 100);
  assert.equal(resized.region.viewport_height, 40);
  state.box = { left: 0, top: 0, right: 0, bottom: 0 };
  const hidden = await region({ generation: 1, document_id: 'doc', after: after(resized.region) });
  assert.equal(hidden.state, 'present', 'a connected element without layout remains live');
  assert.deepEqual(hidden.region.rect, { x: 0, y: 0, width: 0, height: 0 });
}));

test('MP-08/MP-11 removing the element or replacing its document settles condition_met', () => withHost(async ({ snapshot, region, node, state }) => {
  await snapshot();
  node.isConnected = false;
  assert.deepEqual(await region({ generation: 1, document_id: 'doc' }), { state: 'condition_met', reason: 'Browser element disappeared' });
  node.isConnected = true; state.document_id = 'replacement';
  assert.deepEqual(await region({ generation: 1, document_id: 'doc' }), { state: 'condition_met', reason: 'Browser document changed' });
  // A later snapshot must not rebind an already-open card to the replacement.
  await snapshot();
  assert.deepEqual(await region({ generation: 1, document_id: 'doc' }), { state: 'condition_met', reason: 'Browser document changed' });
}));

test('666 a card whose Tab closed (a sign-in popup closing itself when the person is done) ends at once: a plain card as done, a card waiting for page text as unavailable', () => withHost(async ({ host, snapshot, region }) => {
  await snapshot();
  assert.equal((await region({ card_id: 'popup-plain' })).state, 'present');
  assert.equal((await region({ card_id: 'popup-text', done_text: 'Signed in' })).state, 'present');
  const closed = () => { throw new UserDomainRefusal('stale_reference', 'display_retired'); };
  host.tabs.delete('one'); host.tabs.set('opener', { tab_id: 'opener', target_id: 'opener-target', document_id: 'o' }); host.displayTarget = closed;
  assert.deepEqual(await region({ card_id: 'popup-plain', generation: 1, document_id: 'doc' }), { state: 'condition_met', reason: 'Browser tab closed' });
  assert.deepEqual(await region({ card_id: 'popup-text', done_text: 'Signed in', generation: 1, document_id: 'doc' }), { state: 'unavailable', reason: 'Browser tab closed' });
  await assert.rejects(region({ card_id: 'new-card' }), error => error instanceof UserDomainRefusal, 'a new card on a closed Tab is still refused');
}));

test('666 review: the card\'s Tab was the last tracked Tab (the keepalive page is not one): its closing still ends the card as closed', () => withHost(async ({ host, snapshot, region }) => {
  await snapshot();
  assert.equal((await region({ card_id: 'last-tab' })).state, 'present');
  host.tabs.delete('one'); host.displayTarget = () => { throw new UserDomainRefusal('stale_reference', 'display_retired'); };
  assert.equal(host.tabs.size, 0);
  assert.deepEqual(await region({ card_id: 'last-tab', generation: 1, document_id: 'doc' }), { state: 'condition_met', reason: 'Browser tab closed' });
}));

test('666 review: the person closes the card\'s Tab through the host (its anchor is retired first): the open card still ends as closed; a new card there is refused', () => withHost(async ({ host, snapshot, region }) => {
  await snapshot();
  assert.equal((await region({ card_id: 'closed-by-host' })).state, 'present');
  host.browser.manageTab = async () => {}; host.rebindWindows = async () => {};
  host.reconcile = async () => { host.tabs.delete('one'); return host.tabState(); };
  await host.request({ op: 'close', tab_id: 'one', generation: 1 });
  assert.equal(host.tabs.has('one'), false);
  host.displayTarget = () => { throw new UserDomainRefusal('stale_reference', 'display_retired'); };
  assert.deepEqual(await region({ card_id: 'closed-by-host', generation: 1, document_id: 'doc' }), { state: 'condition_met', reason: 'Browser tab closed' });
  assert.deepEqual(await region({ card_id: 'closed-by-host', done_text: 'Signed in', generation: 1, document_id: 'doc' }), { state: 'unavailable', reason: 'Browser tab closed' });
  await assert.rejects(region({ card_id: 'fresh-card' }), error => error instanceof UserDomainRefusal);
}));

test('666 review: a popup that closed itself is still listed until the next inventory read: its gone browser target ends the open card as closed', () => withHost(async ({ host, snapshot, region }) => {
  await snapshot();
  assert.equal((await region({ card_id: 'self-closed' })).state, 'present');
  const live = host.displayTarget;
  host.displayTarget = () => { throw new BrowserControllerError('browser_target_not_found', 'browser target "target" is not available'); };
  assert.equal(host.tabs.has('one'), true, 'the Tab is still listed');
  assert.deepEqual(await region({ card_id: 'self-closed', generation: 1, document_id: 'doc' }), { state: 'condition_met', reason: 'Browser tab closed' });
  host.displayTarget = () => { throw new BrowserControllerError('browser_cdp_timeout', 'slow'); };
  await assert.rejects(region({ card_id: 'other-error' , generation: 1, document_id: 'doc' }), error => error.code === 'browser_cdp_timeout', 'another failure is not a closed Tab');
  host.displayTarget = live;
}));

test('546 an element that went away with a navigation is a changed document, not a removed element', () => withHost(async ({ snapshot, region, node, state }) => {
  await snapshot();
  node.isConnected = false; state.document_id = 'replacement';
  assert.deepEqual(await region({ generation: 1, document_id: 'doc' }), { state: 'condition_met', reason: 'Browser document changed' });
}));

test('MP-08/MP-11 an isolated-frame reference maps its owned quad into the Tab viewport', () => withHost(async ({ host, snapshot, region, state, node }) => {
  const ref = 'frame:child:child-doc:backend:43';
  host.browser.snapshot = async () => ({ document_id: 'doc', dom_nodes: [], accessibility_nodes: [{ node_ref: ref }] });
  const connection = await host.browser.ensureConnection(), original = connection.send.bind(connection);
  const childFrame = { id: 'child', parentId: 'frame', loaderId: 'child-doc' };
  connection.send = async (method, params, session) => {
    if (method === 'Page.getFrameTree') return { frameTree: session === 'child-session'
      ? { frame: childFrame } : { frame: { id: 'frame', loaderId: state.document_id }, childFrames: [{ frame: childFrame }] } };
    if (method === 'Target.getTargets') return { targetInfos: [{ type: 'iframe', targetId: 'child', parentFrameId: 'frame' }] };
    if (method === 'Target.attachToTarget') return { sessionId: 'child-session' };
    if (method === 'DOM.getFrameOwner') return { backendNodeId: 99 };
    if (method === 'DOM.getBoxModel') return params.backendNodeId === 99
      ? { model: { content: [100, 120, 300, 120, 300, 220, 100, 220] } }
      : { model: { border: [5, 10, 55, 10, 55, 30, 5, 30] } };
    if (method === 'Page.createIsolatedWorld') return { executionContextId: 8 };
    if (method === 'Runtime.evaluate' && params.expression === 'document.baseURI') return {result:{value:state.baseURI ?? 'https://example.com/base/'}};
    if (method === 'Runtime.evaluate') return { result: { value: session === 'child-session' ? [200, 100] : [800, 600] } };
    return original(method, params, session);
  };
  await snapshot();
  const mapped = await region({ ref });
  assert.equal(mapped.state, 'present');
  assert.deepEqual(mapped.region.rect, { x: 89, y: 114, width: 82, height: 52 });
  assert.equal(mapped.region.document_id, 'doc', 'the card stays bound to the containing Tab document');
  node.isConnected = false;
  assert.equal((await region({ ref })).state, 'condition_met', 'a detached child-frame element also closes its card');
}));

test('MP-08/MP-10 pending card geometry does not hold the browser input lane', async () => {
  const input = new PassThrough(), output = new PassThrough();
  let release, started, completed;
  const began = new Promise(resolve => started = resolve), held = new Promise(resolve => release = resolve), inputDone = new Promise(resolve => completed = resolve);
  output.on('data', bytes => { for (const line of bytes.toString().trim().split('\n')) if (line && JSON.parse(line).id === 2) completed(); });
  const server = new BrowserControllerStdioServer({ input, output, scheduleRequest: scheduleHostRequest, handleRequest: async request => {
    if (request.id === 1) { started(); await held; }
    return { id: request.id, ok: true, result: {} };
  } });
  const running = server.run();
  input.write(JSON.stringify({ id: 1, method: 'host.browser', params: { op: 'popup_region', tab_id: 'one', ref: 'backend:42' } }) + '\n');
  await began;
  input.write(JSON.stringify({ id: 2, method: 'host.browser', params: { op: 'input', tab_id: 'one' } }) + '\n');
  const progressed = await Promise.race([inputDone.then(() => true), delay(100).then(() => false)]);
  input.end(); release(); await running;
  assert(progressed, 'ordinary input must proceed while the card awaits its next geometry change');
});

test('MP-08/MP-11 active card anchors survive ref and observer-cache eviction, then release', () => withHost(async ({ host, snapshot, region }) => {
  await snapshot();
  const first = await region({ card_id: 'kept-card' });
  assert.equal(first.state, 'present');
  host.browser.snapshot = async () => ({ document_id: 'doc', dom_nodes: Array.from({ length: 10_001 }, (_, i) => ({ node_ref: `backend:${i + 100}`, document_index: 0 })) });
  await snapshot();
  assert.equal(host.cardReferences.get('agent:a').get('one').refs.has('backend:42'), false);
  assert.equal((await region({ card_id: 'kept-card', generation: 1, document_id: 'doc' })).state, 'present', 'evicting issued refs must preserve the live card anchor');
  for (let i = 0; i < 65; i++) await snapshot(`observer:${i}`);
  assert.equal(host.cardReferences.has('agent:a'), false);
  assert.equal((await region({ card_id: 'kept-card', generation: 1, document_id: 'doc' })).state, 'present', 'evicting the snapshot observer must preserve the live card anchor');
  assert.deepEqual(await region({ card_id: 'kept-card', release: true }), { released: true });
  assert.equal(host.cardAnchors.size, 0);
  const expired = await region({ card_id: 'kept-card', generation: 1, document_id: 'doc' });
  assert.equal(expired.state, 'unavailable', 'missing registry state cannot claim the element disappeared');
}));

test('MP-08/MP-11 abandoned card anchors expire and capacity refuses without evicting live anchors', () => withHost(async ({ host, snapshot, region }) => {
  await snapshot();
  await region({ card_id: 'abandoned' });
  host.cardAnchors.get('agent:a\0abandoned').expires = Date.now() - 1;
  host.cardReferences.clear();
  assert.equal((await region({ card_id: 'abandoned', generation: 1, document_id: 'doc' })).state, 'unavailable');
  assert.equal(host.cardAnchors.size, 0);
  await snapshot();
  for (let i = 0; i < 1_024; i++) host.cardAnchors.set(`other\0${i}`, { expires: Date.now() + 60_000 });
  await assert.rejects(region({ card_id: 'one-too-many' }), /Browser card limit reached/);
  assert.equal(host.cardAnchors.size, 1_024, 'existing active anchors are never evicted to admit another');
}));

test('MP-08/MP-09/MP-10/MP-11 verification requires a positive response and retains rejection after a site rerender', () => withHost(async ({host, snapshot, region, node}) => {
  const connection=await host.browser.ensureConnection(), listeners=new Set();
  connection.subscribe=listener=>{listeners.add(listener);return()=>listeners.delete(listener)};
  const original=connection.send.bind(connection);
  let accepted=false;
  connection.send=async(method,params,session)=>method==='Network.getResponseBody'?{body:JSON.stringify({accepted,token:'must-never-appear-in-receipt'})}:original(method,params,session);
  const verification={challenge_id:'challenge-one',url:'https://example.com/verify',accepted_json_pointer:'/accepted'};
  await snapshot();
  const initial=await region({card_id:'verification',verification});
  const emit=(method,params)=>{for(const listener of listeners)listener({sessionId:'session',method,params})};
  let inputSequence=0;
  const attempt=async(id,status)=>{
    const watch=host.cardAnchors.get('agent:a\0verification').verification;
    emit('Runtime.bindingCalled',{name:watch.bindingName,executionContextId:7,payload:JSON.stringify({sequence:++inputSequence,value:'never-record-this-code'})});
    emit('Network.requestWillBeSent',{requestId:id,frameId:'frame',loaderId:'doc',hasUserGesture:true,request:{method:'POST',url:verification.url,postData:'{"code":"never-record-this-code"}'}});
    emit('Network.responseReceived',{requestId:id,response:{status,url:verification.url}});
    emit('Network.loadingFinished',{requestId:id,encodedDataLength:128});
    await delay(0);
  };
  await attempt('rejected',422);
  node.isConnected=false;
  const rejected=await region({card_id:'verification',verification,generation:1,document_id:'doc',after:initial.region});
  assert.deepEqual(rejected,{state:'unavailable',reason:'Browser element disappeared'},'an unidentifiable replacement cannot retain a stale crop');
  node.isConnected=true;
  accepted=true;await attempt('accepted',200);
  const result=await region({card_id:'verification',verification,generation:1,document_id:'doc'});
  assert.equal(result.state,'condition_met');
  assert.equal(JSON.parse(result.reason).verification_result.result,'accepted');
  assert.ok(!JSON.stringify(result).includes('must-never-appear'));
  assert.ok(!JSON.stringify(result).includes('never-record-this-code'));
}));

test('MP-08/MP-11 verification cannot be rebound or completed by another document, target or endpoint', () => withHost(async({host,snapshot,region})=>{
  const connection=await host.browser.ensureConnection(),listeners=new Set();
  connection.subscribe=listener=>{listeners.add(listener);return()=>listeners.delete(listener)};
  await snapshot();
  const verification={challenge_id:'challenge-one',url:'https://example.com/verify',accepted_json_pointer:'/accepted'};
  await assert.rejects(region({card_id:'foreign-origin',verification:{...verification,url:'https://other.example/verify'}}));
  await region({card_id:'bound',verification});
  await assert.rejects(region({card_id:'bound',verification:{...verification,challenge_id:'different'}}));
  for(const [sessionId,frameId,loaderId,url] of [['foreign','frame','doc',verification.url],['session','other','doc',verification.url],['session','frame','old-doc',verification.url],['session','frame','doc',verification.url+'?code=private']]) {
    for(const listener of listeners)listener({sessionId,method:'Network.requestWillBeSent',params:{requestId:'foreign',frameId,loaderId,request:{method:'POST',url}}});
  }
  const result=await region({card_id:'bound',verification});
  assert.equal(result.state,'present');assert.equal(result.region.verification_result,undefined);
  await region({card_id:'bound',release:true});assert.equal(listeners.size,0);
}));

test('MP-08/MP-10/MP-11 a pending geometry poll follows the same challenge replacement', () => withHost(async ({ snapshot, region, state, node }) => {
  await snapshot();
  const command = { card_id: 'replacement', verification: { challenge_id: 'replacement', url: 'https://example.com/verify', accepted_json_pointer: '/accepted' } };
  const first = await region(command);
  const { rect, viewport_width, viewport_height } = first.region;
  const pending = region({ ...command, after: { rect, viewport_width, viewport_height } });
  await delay(30);
  node.isConnected = false;
  state.replacement = { ...node, isConnected: true, getBoundingClientRect: () => ({ left: 80, top: 190, right: 180, bottom: 240 }) };
  const replaced = await pending;
  assert.equal(replaced.state, 'present');
  assert.equal(replaced.region.rect.y, 174);
}));

test('AU-03 a done_text card follows a replaced element, reports unavailable when it is lost, and settles when the text shows', () => withHost(async ({ snapshot, region, state, node }) => {
  await snapshot();
  const command = { card_id: 'done', done_text: 'Verification accepted' };
  const first = await region(command);
  assert.equal(first.state, 'present');
  assert.equal(first.region.done_text, 'Verification accepted');
  const { rect, viewport_width, viewport_height } = first.region;
  const pending = region({ ...command, after: { rect, viewport_width, viewport_height } });
  await delay(30);
  // A rejected code makes the page rerender its form under the same id: not the requested text, so not done.
  node.isConnected = false;
  state.replacement = { ...node, isConnected: true, getBoundingClientRect: () => ({ left: 80, top: 190, right: 180, bottom: 240 }) };
  const replaced = await pending;
  assert.equal(replaced.state, 'present');
  assert.equal(replaced.region.rect.y, 174);
  state.replacement.innerText = 'Try again. Verification Accepted';
  assert.deepEqual(await region(command), { state: 'condition_met', reason: 'The page shows what the person was asked to reach' });
  state.replacement.innerText = '';
  state.replacement.isConnected = false;
  assert.deepEqual(await region(command), { state: 'unavailable', reason: 'Browser element disappeared' }, 'a lost target before the text is never completion');
}));

test('AU-03 a done_text card without a card identity reports unavailable when its element disappears, a plain card still settles', () => withHost(async ({ snapshot, region, node }) => {
  await snapshot();
  node.isConnected = false;
  assert.deepEqual(await region({ done_text: 'Verification accepted' }), { state: 'unavailable', reason: 'Browser element disappeared' });
  assert.deepEqual(await region({}), { state: 'condition_met', reason: 'Browser element disappeared' });
}));

test('AU-03 a done_text card cannot be rebound to another done text', () => withHost(async ({ snapshot, region }) => {
  await snapshot();
  await region({ card_id: 'done', done_text: 'Verification accepted' });
  await assert.rejects(region({ card_id: 'done', done_text: 'Something else' }), { code: 'user_domain_stale_reference' });
  await assert.rejects(region({ card_id: 'done' }), { code: 'user_domain_stale_reference' });
}));

// Row 655: a hidden hCaptcha challenge frame is parked far above the page (top:-10000px). Its buttons map to a
// box clipped to nothing; the card must be the empty crop, never a sized box at the page's top edge.
function childFrameConnection(host, state, frame) {
  return host.browser.ensureConnection().then(connection => {
    const original = connection.send.bind(connection);
    const childFrame = { id: 'child', parentId: 'frame', loaderId: 'child-doc' };
    connection.send = async (method, params, session) => {
      if (method === 'Page.getFrameTree') return { frameTree: session === 'child-session'
        ? { frame: childFrame } : { frame: { id: 'frame', loaderId: state.document_id }, childFrames: [{ frame: childFrame }] } };
      if (method === 'Target.getTargets') return { targetInfos: [{ type: 'iframe', targetId: 'child', parentFrameId: 'frame' }] };
      if (method === 'Target.attachToTarget') return { sessionId: 'child-session' };
      if (method === 'DOM.getFrameOwner') return { backendNodeId: 99 };
      if (method === 'DOM.getBoxModel' && params.backendNodeId !== 99 && frame.unrendered) throw new Error('Could not compute box model.');
      if (method === 'DOM.getBoxModel') return params.backendNodeId === 99
        ? { model: { content: frame.owner } } : { model: { border: [5, 10, 55, 10, 55, 30, 5, 30] } };
      if (method === 'DOM.resolveNode' && params.backendNodeId === 99) return { object: { objectId: 'owner' } };
      if (method === 'Runtime.callFunctionOn' && params.objectId === 'owner') return { result: { value: !frame.ownerHidden } };
      if (method === 'Page.createIsolatedWorld') return { executionContextId: 8 };
      if (method === 'Runtime.evaluate' && params.expression === 'document.baseURI') return {result:{value:state.baseURI ?? 'https://example.com/base/'}};
    if (method === 'Runtime.evaluate') return { result: { value: session === 'child-session' ? [200, 100] : [800, 600] } };
      return original(method, params, session);
    };
  });
}

test('655 a card on an element inside a hidden challenge frame is the empty crop, then follows the frame when it opens', () => withHost(async ({ host, snapshot, region, state }) => {
  const ref = 'frame:child:child-doc:backend:43';
  host.browser.snapshot = async () => ({ document_id: 'doc', dom_nodes: [], accessibility_nodes: [{ node_ref: ref }] });
  const frame = { owner: [0, -10000, 400, -10000, 400, -9500, 0, -9500] };
  await childFrameConnection(host, state, frame);
  await snapshot();
  const parked = await region({ ref, card_id: 'card' });
  assert.equal(parked.state, 'present');
  assert.deepEqual(parked.region.rect, { x: 0, y: 0, width: 0, height: 0 }, 'a box clipped to nothing is the empty crop');
  frame.owner = [100, 120, 300, 120, 300, 220, 100, 220];
  const opened = await region({ ref, card_id: 'card', generation: 1, document_id: 'doc', after: { rect: parked.region.rect, viewport_width: 800, viewport_height: 600 } });
  assert.deepEqual(opened.region.rect, { x: 89, y: 114, width: 82, height: 52 }, 'the card follows the frame when it opens');
  frame.ownerHidden = true;
  const closed = await region({ ref, card_id: 'card', generation: 1, document_id: 'doc', after: { rect: opened.region.rect, viewport_width: 800, viewport_height: 600 } });
  assert.deepEqual(closed.region.rect, { x: 0, y: 0, width: 0, height: 0 }, 'a frame hidden by its owner hides its elements');
}));

test('655 an element that is not rendered has no box: the empty crop, not a 0x0 box read as a position', () => withHost(async ({ host, snapshot, region, state }) => {
  const ref = 'frame:child:child-doc:backend:43';
  host.browser.snapshot = async () => ({ document_id: 'doc', dom_nodes: [], accessibility_nodes: [{ node_ref: ref }] });
  const frame = { owner: [100, 120, 300, 120, 300, 220, 100, 220], unrendered: true };
  await childFrameConnection(host, state, frame);
  await snapshot();
  const started = Date.now();
  const unrendered = await region({ ref });
  assert.deepEqual(unrendered.region.rect, { x: 0, y: 0, width: 0, height: 0 });
  assert.ok(Date.now() - started >= 900, 'registration waited the geometry window for the element to appear');
}));

test('655 registration waits the geometry window for an element that appears (an opening challenge), then binds its box', () => withHost(async ({ snapshot, region, state }) => {
  await snapshot();
  state.box = { left: 80, top: -10000, right: 180, bottom: -9950 };
  const waiting = region({});
  await delay(50);
  state.box = { left: 80, top: 90, right: 180, bottom: 140 };
  const shown = await waiting;
  assert.equal(shown.state, 'present');
  assert.deepEqual(shown.region.rect, { x: 64, y: 74, width: 132, height: 82 });
  state.box = { left: 80, top: -10000, right: 180, bottom: -9950 };
  const parked = await region({});
  assert.deepEqual(parked.region.rect, { x: 0, y: 0, width: 0, height: 0 }, 'an element above the viewport is the empty crop, not a strip at the top edge');
}));

test('666 a card on a challenge widget grows to the widget\'s visible frames of its own origin, never the page\'s other frames', () => withHost(async ({ host, snapshot, region, state }) => {
  const ref = 'frame:child:child-doc:backend:43';
  host.browser.snapshot = async () => ({ document_id: 'doc', dom_nodes: [], accessibility_nodes: [{ node_ref: ref }] });
  const connection = await host.browser.ensureConnection(), original = connection.send.bind(connection);
  const widget = 'https://widget.example', frames = {
    child: { frame: { id: 'child', parentId: 'frame', loaderId: 'child-doc', securityOrigin: widget, url: widget + '/checkbox' }, owner: 99, box: [20, 80, 320, 80, 320, 154, 20, 154] },
    challenge: { frame: { id: 'challenge', parentId: 'frame', loaderId: 'c-doc', securityOrigin: widget, url: widget + '/challenge' }, owner: 98, box: [330, 60, 730, 60, 730, 660, 330, 660] },
    ad: { frame: { id: 'ad', parentId: 'frame', loaderId: 'a-doc', securityOrigin: 'https://ads.example', url: 'https://ads.example/' }, owner: 97, box: [0, 700, 1280, 700, 1280, 790, 0, 790] },
  };
  const hidden = new Set(['challenge']);
  connection.send = async (method, params, session) => {
    if (method === 'Page.getFrameTree') {
      const own = Object.values(frames).find(f => session === f.frame.id + '-session');
      return { frameTree: own ? { frame: own.frame } : { frame: { id: 'frame', loaderId: state.document_id, securityOrigin: 'https://page.example', url: 'https://page.example/' }, childFrames: Object.values(frames).map(f => ({ frame: f.frame })) } };
    }
    if (method === 'Target.getTargets') return { targetInfos: Object.keys(frames).map(id => ({ type: 'iframe', targetId: id, parentFrameId: 'frame' })) };
    if (method === 'Target.attachToTarget') return { sessionId: params.targetId + '-session' };
    if (method === 'DOM.getFrameOwner') return { backendNodeId: frames[params.frameId].owner };
    if (method === 'DOM.resolveNode' && params.backendNodeId >= 97 && params.backendNodeId <= 99) return { object: { objectId: 'owner-' + params.backendNodeId } };
    if (method === 'Runtime.callFunctionOn' && String(params.objectId).startsWith('owner-')) {
      const id = Object.keys(frames).find(k => 'owner-' + frames[k].owner === params.objectId);
      return { result: { value: !hidden.has(id) } };
    }
    if (method === 'DOM.getBoxModel') {
      const f = Object.values(frames).find(v => v.owner === params.backendNodeId);
      return f ? { model: { content: f.box, border: f.box } } : { model: { border: [5, 10, 55, 10, 55, 30, 5, 30] } };
    }
    if (method === 'Page.createIsolatedWorld') return { executionContextId: 8 };
    if (method === 'Runtime.evaluate' && params.expression === 'document.baseURI') return {result:{value:state.baseURI ?? 'https://example.com/base/'}};
    if (method === 'Runtime.evaluate') return { result: { value: String(session).endsWith('-session') ? [300, 74] : [1280, 800] } };
    return original(method, params, session);
  };
  await snapshot();
  const closed = await region({ ref, card_id: 'w' });
  const r = closed.region.rect;
  assert.ok(r.x <= 20 && r.x + r.width >= 320 && r.height < 200, `only the checkbox frame while the challenge is hidden: ${JSON.stringify(r)}`);
  hidden.delete('challenge');
  const open = (await region({ ref, card_id: 'w', generation: 1, document_id: 'doc', after: { rect: r, viewport_width: 1280, viewport_height: 800 } })).region.rect;
  assert.ok(open.x <= 20 && open.x + open.width >= 730 && open.y <= 60 && open.y + open.height >= 660, `the challenge with its bottom bar is in: ${JSON.stringify(open)}`);
  assert.ok(open.y + open.height < 700, 'the page\'s ad frame of another origin is not');
}));

test('666 a reCAPTCHA-style widget: a page element holding the anchor frame grows to the picture frame (bframe) each time it opens, and back', () => withHost(async ({ host, snapshot, region, state, node }) => {
  // The agent anchors on the page's own container of the anchor iframe; the bframe is a sibling frame of the same origin.
  const google = 'https://www.google.com', frames = {
    anchor: { frame: { id: 'anchor', parentId: 'frame', loaderId: 'a-doc', securityOrigin: google, url: google + '/recaptcha/api2/anchor' }, owner: 99, box: [40, 100, 344, 100, 344, 178, 40, 178] },
    bframe: { frame: { id: 'bframe', parentId: 'frame', loaderId: 'b-doc', securityOrigin: google, url: google + '/recaptcha/api2/bframe' }, owner: 98, box: [360, 20, 760, 20, 760, 600, 360, 600] },
  };
  let open = false;
  node.querySelector = selector => selector === 'iframe' ? {} : null;
  const connection = await host.browser.ensureConnection(), original = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    if (method === 'Page.getFrameTree') {
      const own = Object.values(frames).find(f => session === f.frame.id + '-session');
      return { frameTree: own ? { frame: own.frame } : { frame: { id: 'frame', loaderId: state.document_id, securityOrigin: 'https://shop.example', url: 'https://shop.example/' }, childFrames: Object.values(frames).map(f => ({ frame: f.frame })) } };
    }
    if (method === 'Target.getTargets') return { targetInfos: Object.keys(frames).map(id => ({ type: 'iframe', targetId: id, parentFrameId: 'frame' })) };
    if (method === 'Target.attachToTarget') return { sessionId: params.targetId + '-session' };
    if (method === 'DOM.getFrameOwner') return { backendNodeId: frames[params.frameId].owner };
    if (method === 'DOM.resolveNode' && (params.backendNodeId === 98 || params.backendNodeId === 99)) return { object: { objectId: 'owner-' + params.backendNodeId } };
    if (method === 'Runtime.callFunctionOn' && params.functionDeclaration.includes('this.contains(node)')) return { result: { value: params.arguments[0].objectId === 'owner-99' } };
    if (method === 'Runtime.callFunctionOn' && String(params.objectId).startsWith('owner-')) return { result: { value: params.objectId === 'owner-99' || open } };
    if (method === 'DOM.getBoxModel') { const f = Object.values(frames).find(v => v.owner === params.backendNodeId); if (f) return { model: { content: f.box, border: f.box } }; }
    return original(method, params, session);
  };
  state.box = { left: 0, top: 0, right: 1280, bottom: 790 };
  await snapshot();
  let last = (await region({ card_id: 'r' })).region;
  assert.ok(last.rect.width < 400 && last.rect.height < 200, `a page-wide element holding the widget is framed on the widget: ${JSON.stringify(last.rect)}`);
  const after = r => ({ generation: 1, document_id: 'doc', card_id: 'r', after: { rect: r.rect, viewport_width: r.viewport_width, viewport_height: r.viewport_height } });
  for (let round = 0; round < 3; round++) {
    open = true;
    const grown = (await region(after(last))).region;
    assert.ok(grown.rect.x + grown.rect.width >= 760 && grown.rect.y <= 20 && grown.rect.y + grown.rect.height >= 600, `round ${round}: the picture frame is in: ${JSON.stringify(grown.rect)}`);
    if (round === 0) {
      // Review P2: a card that grew waits on its anchor's own geometry: a stationary open challenge is a long read, not a spin.
      const started = Date.now();
      const still = (await region(after(grown))).region;
      assert.ok(Date.now() - started >= 900, `a stationary open challenge waits the geometry window (${Date.now() - started} ms)`);
      assert.deepEqual(still.rect, grown.rect);
    }
    open = false;
    last = (await region(after(grown))).region;
    assert.ok(last.rect.x + last.rect.width < 400, `round ${round}: closed again, only the anchor: ${JSON.stringify(last.rect)}`);
  }
}));

test('666 review: a widget whose frames render in the page\'s own process (no iframe targets) also grows', () => withHost(async ({ host, snapshot, region, state, node }) => {
  // The agent anchors on the page's own container of the anchor iframe; the bframe is a sibling frame of the same origin.
  const google = 'https://www.google.com', frames = {
    anchor: { frame: { id: 'anchor', parentId: 'frame', loaderId: 'a-doc', securityOrigin: google, url: google + '/recaptcha/api2/anchor' }, owner: 99, box: [40, 100, 344, 100, 344, 178, 40, 178] },
    bframe: { frame: { id: 'bframe', parentId: 'frame', loaderId: 'b-doc', securityOrigin: google, url: google + '/recaptcha/api2/bframe' }, owner: 98, box: [360, 20, 760, 20, 760, 600, 360, 600] },
  };
  let open = false;
  node.querySelector = selector => selector === 'iframe' ? {} : null;
  const connection = await host.browser.ensureConnection(), original = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    if (method === 'Page.getFrameTree') {
      const own = Object.values(frames).find(f => session === f.frame.id + '-session');
      return { frameTree: own ? { frame: own.frame } : { frame: { id: 'frame', loaderId: state.document_id, securityOrigin: 'https://shop.example', url: 'https://shop.example/' }, childFrames: Object.values(frames).map(f => ({ frame: f.frame })) } };
    }
    if (method === 'Target.getTargets') return { targetInfos: [] };
    if (method === 'Target.attachToTarget') return { sessionId: params.targetId + '-session' };
    if (method === 'DOM.getFrameOwner') return { backendNodeId: frames[params.frameId].owner };
    if (method === 'DOM.resolveNode' && (params.backendNodeId === 98 || params.backendNodeId === 99)) return { object: { objectId: 'owner-' + params.backendNodeId } };
    if (method === 'Runtime.callFunctionOn' && params.functionDeclaration.includes('this.contains(node)')) return { result: { value: params.arguments[0].objectId === 'owner-99' } };
    if (method === 'Runtime.callFunctionOn' && String(params.objectId).startsWith('owner-')) return { result: { value: params.objectId === 'owner-99' || open } };
    if (method === 'DOM.getBoxModel') { const f = Object.values(frames).find(v => v.owner === params.backendNodeId); if (f) return { model: { content: f.box, border: f.box } }; }
    return original(method, params, session);
  };
  state.box = { left: 30, top: 90, right: 354, bottom: 188 };
  await snapshot();
  let last = (await region({ card_id: 'r' })).region;
  const after = r => ({ generation: 1, document_id: 'doc', card_id: 'r', after: { rect: r.rect, viewport_width: r.viewport_width, viewport_height: r.viewport_height } });
  for (let round = 0; round < 1; round++) {
    open = true;
    const grown = (await region(after(last))).region;
    assert.ok(grown.rect.x + grown.rect.width >= 760 && grown.rect.y <= 20 && grown.rect.y + grown.rect.height >= 600, `round ${round}: the picture frame is in: ${JSON.stringify(grown.rect)}`);
    if (round === 0) {
      // Review P2: a card that grew waits on its anchor's own geometry: a stationary open challenge is a long read, not a spin.
      const started = Date.now();
      const still = (await region(after(grown))).region;
      assert.ok(Date.now() - started >= 900, `a stationary open challenge waits the geometry window (${Date.now() - started} ms)`);
      assert.deepEqual(still.rect, grown.rect);
    }
    open = false;
    last = (await region(after(grown))).region;
    assert.ok(last.rect.x + last.rect.width < 400, `round ${round}: closed again, only the anchor: ${JSON.stringify(last.rect)}`);
  }
}));

test('666 final rerun: cross-process widget frames missing from the page\'s own frame tree (real Chrome) still grow the card', () => withHost(async ({ host, snapshot, region, state }) => {
  const ref = 'frame:child:child-doc:backend:43';
  host.browser.snapshot = async () => ({ document_id: 'doc', dom_nodes: [], accessibility_nodes: [{ node_ref: ref }] });
  const connection = await host.browser.ensureConnection(), original = connection.send.bind(connection);
  const widget = 'https://widget.example', frames = {
    child: { frame: { id: 'child', parentId: 'frame', loaderId: 'child-doc', securityOrigin: widget, url: widget + '/checkbox' }, owner: 99, box: [20, 80, 320, 80, 320, 154, 20, 154] },
    challenge: { frame: { id: 'challenge', parentId: 'frame', loaderId: 'c-doc', securityOrigin: widget, url: widget + '/challenge' }, owner: 98, box: [330, 60, 730, 60, 730, 660, 330, 660] },
    ad: { frame: { id: 'ad', parentId: 'frame', loaderId: 'a-doc', securityOrigin: 'https://ads.example', url: 'https://ads.example/' }, owner: 97, box: [0, 700, 1280, 700, 1280, 790, 0, 790] },
  };
  const hidden = new Set(['challenge']);
  connection.send = async (method, params, session) => {
    if (method === 'Page.getFrameTree') {
      const own = Object.values(frames).find(f => session === f.frame.id + '-session');
      return { frameTree: own ? { frame: own.frame } : { frame: { id: 'frame', loaderId: state.document_id, securityOrigin: 'https://page.example', url: 'https://page.example/' }, childFrames: [] } };
    }
    if (method === 'Target.getTargets') return { targetInfos: Object.keys(frames).map(id => ({ type: 'iframe', targetId: id, parentFrameId: 'frame' })) };
    if (method === 'Target.attachToTarget') return { sessionId: params.targetId + '-session' };
    if (method === 'DOM.getFrameOwner') return { backendNodeId: frames[params.frameId].owner };
    if (method === 'DOM.resolveNode' && params.backendNodeId >= 97 && params.backendNodeId <= 99) return { object: { objectId: 'owner-' + params.backendNodeId } };
    if (method === 'Runtime.callFunctionOn' && String(params.objectId).startsWith('owner-')) {
      const id = Object.keys(frames).find(k => 'owner-' + frames[k].owner === params.objectId);
      return { result: { value: !hidden.has(id) } };
    }
    if (method === 'DOM.getBoxModel') {
      const f = Object.values(frames).find(v => v.owner === params.backendNodeId);
      return f ? { model: { content: f.box, border: f.box } } : { model: { border: [5, 10, 55, 10, 55, 30, 5, 30] } };
    }
    if (method === 'Page.createIsolatedWorld') return { executionContextId: 8 };
    if (method === 'Runtime.evaluate') return { result: { value: String(session).endsWith('-session') ? [300, 74] : [1280, 800] } };
    return original(method, params, session);
  };
  await snapshot();
  const closed = await region({ ref, card_id: 'w' });
  const r = closed.region.rect;
  assert.ok(r.x <= 20 && r.x + r.width >= 320 && r.height < 200, `only the checkbox frame while the challenge is hidden: ${JSON.stringify(r)}`);
  hidden.delete('challenge');
  const open = (await region({ ref, card_id: 'w', generation: 1, document_id: 'doc', after: { rect: r, viewport_width: 1280, viewport_height: 800 } })).region.rect;
  assert.ok(open.x <= 20 && open.x + open.width >= 730 && open.y <= 60 && open.y + open.height >= 660, `the challenge with its bottom bar is in: ${JSON.stringify(open)}`);
  assert.ok(open.y + open.height < 700, 'the page\'s ad frame of another origin is not');
}));

test('655 a hidden anchor inside a widget (the closed challenge\'s Verify) shows the widget\'s visible checkbox, not the whole page, and says the anchor is hidden', () => withHost(async ({ host, snapshot, region, state }) => {
  const ref = 'frame:challenge:c-doc:backend:43';
  host.browser.snapshot = async () => ({ document_id: 'doc', dom_nodes: [], accessibility_nodes: [{ node_ref: ref }] });
  const connection = await host.browser.ensureConnection(), original = connection.send.bind(connection);
  const widget = 'https://widget.example', frames = {
    child: { frame: { id: 'child', parentId: 'frame', loaderId: 'child-doc', securityOrigin: widget, url: widget + '/checkbox' }, owner: 99, box: [20, 80, 320, 80, 320, 154, 20, 154] },
    challenge: { frame: { id: 'challenge', parentId: 'frame', loaderId: 'c-doc', securityOrigin: widget, url: widget + '/challenge' }, owner: 98, box: [330, 60, 730, 60, 730, 660, 330, 660] },
    ad: { frame: { id: 'ad', parentId: 'frame', loaderId: 'a-doc', securityOrigin: 'https://ads.example', url: 'https://ads.example/' }, owner: 97, box: [0, 700, 1280, 700, 1280, 790, 0, 790] },
  };
  const hidden = new Set(['challenge']);
  connection.send = async (method, params, session) => {
    if (method === 'Page.getFrameTree') {
      const own = Object.values(frames).find(f => session === f.frame.id + '-session');
      return { frameTree: own ? { frame: own.frame } : { frame: { id: 'frame', loaderId: state.document_id, securityOrigin: 'https://page.example', url: 'https://page.example/' }, childFrames: Object.values(frames).map(f => ({ frame: f.frame })) } };
    }
    if (method === 'Target.getTargets') return { targetInfos: Object.keys(frames).map(id => ({ type: 'iframe', targetId: id, parentFrameId: 'frame' })) };
    if (method === 'Target.attachToTarget') return { sessionId: params.targetId + '-session' };
    if (method === 'DOM.getFrameOwner') return { backendNodeId: frames[params.frameId].owner };
    if (method === 'DOM.resolveNode' && params.backendNodeId >= 97 && params.backendNodeId <= 99) return { object: { objectId: 'owner-' + params.backendNodeId } };
    if (method === 'Runtime.callFunctionOn' && String(params.objectId).startsWith('owner-')) {
      const id = Object.keys(frames).find(k => 'owner-' + frames[k].owner === params.objectId);
      return { result: { value: !hidden.has(id) } };
    }
    if (method === 'DOM.getBoxModel') {
      const f = Object.values(frames).find(v => v.owner === params.backendNodeId);
      return f ? { model: { content: f.box, border: f.box } } : { model: { border: [5, 10, 55, 10, 55, 30, 5, 30] } };
    }
    if (method === 'Page.createIsolatedWorld') return { executionContextId: 8 };
    if (method === 'Runtime.evaluate') return { result: { value: String(session).endsWith('-session') ? [300, 74] : [1280, 800] } };
    return original(method, params, session);
  };
  await snapshot();
  const parked = await region({ ref, card_id: 'h' });
  assert.equal(parked.state, 'present');
  assert.equal(parked.anchor_hidden, true, 'the host says the named element itself is hidden');
  assert.ok(parked.region.rect.x <= 20 && parked.region.rect.x + parked.region.rect.width >= 320 && parked.region.rect.width < 400, `the visible checkbox frame, not the whole page: ${JSON.stringify(parked.region.rect)}`);
}));

test('655 a card on a child document keeps its frame owner across a child reload', () => withHost(async ({ host, snapshot, region, state }) => {
  const ref = 'frame:child:child-doc:backend:43';
  host.browser.snapshot = async () => ({ document_id: 'doc', dom_nodes: [
    { node_ref: 'backend:42', document_index: 0, node_name: 'IFRAME', node_type: 1 },
    { node_ref: ref, document_index: 1, node_name: '#document', node_type: 9 },
  ], dom_documents: [{ document_index: 0 }, { document_index: 1, owner_node_ref: 'backend:42' }] });
  await childFrameConnection(host, state, { owner: [100, 120, 300, 120, 300, 220, 100, 220] });
  await snapshot();
  assert.equal((await region({ ref, card_id: 'frame-card' })).state, 'present');
  const connection = await host.browser.ensureConnection(), original = connection.send;
  connection.send = async (method, params, session) => {
    const result = await original(method, params, session);
    if (method === 'Page.getFrameTree') {
      const change = tree => { if (tree.frame.id === 'child') tree.frame.loaderId = 'new-child-doc'; for (const child of tree.childFrames ?? []) change(child); };
      change(result.frameTree);
    }
    return result;
  };
  const followed = await region({ ref, card_id: 'frame-card', generation: 1, document_id: 'doc' });
  assert.equal(followed.state, 'present', 'the child document changing does not retire the frame card');
  assert.deepEqual(followed.region.rect, { x: 64, y: 74, width: 132, height: 82 });
  assert.equal((await region({ ref, card_id: 'new-frame-card' })).state, 'present', 'a recently observed frame root still attaches after its document reload');
}));

test('655 a missing child backend node follows its observed iframe owner', () => withHost(async ({ host, snapshot, region, state }) => {
  const ref = 'frame:child:child-doc:backend:43';
  host.browser.snapshot = async () => ({ document_id: 'doc', dom_nodes: [
    { node_ref: 'backend:42', document_index: 0, node_name: 'IFRAME', node_type: 1 },
    { node_ref: ref, document_index: 1, node_name: 'BUTTON', node_type: 1 },
  ], dom_documents: [{ document_index: 0 }, { document_index: 1, owner_node_ref: 'backend:42' }] });
  await childFrameConnection(host, state, { owner: [100, 120, 300, 120, 300, 220, 100, 220] });
  await snapshot();
  assert.equal((await region({ ref, card_id: 'child-card' })).state, 'present');
  const connection = await host.browser.ensureConnection(), original = connection.send;
  connection.send = async (method, params, session) => {
    if (method === 'DOM.resolveNode' && params.backendNodeId === 43) throw new Error('No node with given id');
    return original(method, params, session);
  };
  const followed = await region({ ref, card_id: 'child-card', generation: 1, document_id: 'doc' });
  assert.equal(followed.state, 'present', 'a removed child node does not retire its live iframe card');
  assert.deepEqual(followed.region.rect, { x: 64, y: 74, width: 132, height: 82 });
}));

test('655 a restarted frame card restores its observed iframe crop from the Tab registry', () => withHost(async ({ host, snapshot, region, state }) => {
  host.browser.ensureFocusWorld = async (connection, session, target, frame) => { assert.equal(frame?.loaderId, state.document_id, 'the world is bound to the observed live frame'); return {contextId:7}; };
  state.baseURI = 'https://challenge.example/base/';
  const ref = 'frame:child:loader:backend:1';
  host.browser.snapshot = async () => ({ document_id: 'doc', dom_nodes: [
    { node_ref: 'backend:42', document_index: 0, node_name: 'IFRAME', attributes: { src: '/widget#random=before', title: 'Challenge' } },
    { node_ref: ref, document_index: 1, node_type: 9 },
  ], dom_documents: [{ document_index: 0 }, { document_index: 1, owner_node_ref: 'backend:42' }] });
  await snapshot();
  const first = await region({ ref, card_id: 'restore-frame' });
  const saved = JSON.parse(await readFile(path.join(host.root, 'tabs.json'), 'utf8'));
  assert.equal(saved.card_frames[0][1].frame.frame_origin, 'https://challenge.example', 'relative src uses the live cross-origin base URI');
  assert.equal(saved.card_frames.length, 1, 'the observed iframe identity is saved before registering the card');
  assert.equal(JSON.stringify(saved.card_frames).includes('random=before'), false, 'frame addresses are reduced to origins');
  // A new host has no renderer refs or card anchors. Only its saved Tab registry survives.
  host.cardReferences.clear(); host.cardAnchors.clear();
  host.cardFrames = new Map(saved.card_frames); host.generation = 2; state.document_id = 'restored-doc';
  const connection = await host.browser.ensureConnection(), base = connection.send, resolved = [];
  let frameReady = false;
  connection.send = async (method, params, session) => {
    if (method === 'DOM.getDocument') return { root: { nodeId: 1 } };
    if (method === 'DOM.querySelector') return { nodeId: 5 };
    if (method === 'DOM.describeNode') return { node: { backendNodeId: params.objectId === 'restored-frame' ? 42 : 77 } };
    if (method === 'Runtime.callFunctionOn' && params.functionDeclaration.includes('function findCardFrame')) return { result: frameReady ? { objectId: 'restored-frame' } : { subtype: 'null' } };
    if (method === 'DOM.resolveNode') resolved.push(params.backendNodeId);
    return base(method, params, session);
  };
  const rebound = await region({ card_id: 'restore-frame', ref: undefined, rebind: true });
  assert.equal(rebound.state, 'present');
  frameReady = true; resolved.length = 0;
  const followed = await region({ card_id: 'restore-frame', ref: rebound.region.ref, generation: 2, document_id: 'restored-doc' });
  assert.equal(followed.state, 'present');
  assert.deepEqual(followed.region.rect, first.region.rect);
  assert.deepEqual(resolved, [42], 'the restored iframe supplies geometry instead of the page body');
  await region({ card_id: 'restore-frame', release: true });
  assert.deepEqual(JSON.parse(await readFile(path.join(host.root, 'tabs.json'), 'utf8')).card_frames, []);
}));


test('a card raised in an iframe and bound again after its Tab navigated to a page without that iframe shows the whole page', () => withHost(async ({ host, snapshot, region, state }) => {
  host.browser.ensureFocusWorld = async () => ({ contextId: 7 });
  state.baseURI = 'https://challenge.example/base/';
  const ref = 'frame:child:loader:backend:1';
  host.browser.snapshot = async () => ({ document_id: 'doc', dom_nodes: [
    { node_ref: 'backend:42', document_index: 0, node_name: 'IFRAME', attributes: { src: '/widget', title: 'Sign in' } },
    { node_ref: ref, document_index: 1, node_type: 9 },
  ], dom_documents: [{ document_index: 0 }, { document_index: 1, owner_node_ref: 'backend:42' }] });
  await snapshot();
  assert.equal((await region({ ref, card_id: 'frame-signin' })).state, 'present');
  // The Tab navigates to the sign-in page: no such iframe there, and its body's own box is a few pixels.
  state.document_id = 'doc-2'; state.box = { left: 0, top: 0, right: 4, bottom: 4 };
  const connection = await host.browser.ensureConnection(), base = connection.send;
  connection.send = async (method, params, session) => {
    if (method === 'DOM.getDocument') return { root: { nodeId: 1 } };
    if (method === 'DOM.querySelector') return { nodeId: 5 };
    if (method === 'DOM.describeNode') return { node: { backendNodeId: 77 } };
    if (method === 'Runtime.callFunctionOn' && params.functionDeclaration.includes('function findCardFrame')) return { result: { subtype: 'null' } };
    return base(method, params, session);
  };
  const rebound = await region({ card_id: 'frame-signin', ref: undefined, rebind: true });
  assert.equal(rebound.state, 'present');
  assert.deepEqual(rebound.region.rect, { x: 0, y: 0, width: 0, height: 0 }, 'the bound-again card frames the whole page');
  const followed = await region({ card_id: 'frame-signin', ref: rebound.region.ref, generation: 1, document_id: 'doc-2', after: rebound.region });
  assert.equal(followed.state, 'present');
  assert.deepEqual(followed.region.rect, { x: 0, y: 0, width: 0, height: 0 }, 'and keeps framing it while the iframe never comes back');
}));

test('666 an OAuth widget covering its opener grows the card; unrelated and covered frames do not', () => withHost(async ({ host, snapshot, region, state, node }) => {
  const origin = 'https://widget.example', frames = {
    checkbox: { frame: { id: 'checkbox', parentId: 'frame', loaderId: 'a-doc', securityOrigin: origin, url: origin + '/checkbox' }, owner: 99, box: [20, 520, 320, 520, 320, 590, 20, 590] },
    challenge: { frame: { id: 'challenge', parentId: 'frame', loaderId: 'b-doc', securityOrigin: origin, url: origin + '/challenge' }, owner: 98, box: [50, 50, 400, 50, 400, 500, 50, 500] },
    other: { frame: { id: 'other', parentId: 'frame', loaderId: 'c-doc', securityOrigin: 'https://unrelated.example', url: 'https://unrelated.example/' }, owner: 97, box: [600, 0, 799, 0, 799, 599, 600, 599] },
  };
  const owners = Object.fromEntries(Object.values(frames).map(f => [f.owner, { localName: 'iframe' }]));
  let covering = null;
  node.ownerDocument.elementFromPoint = () => covering;
  node.contains = () => false; node.querySelector = () => null;
  const connection = await host.browser.ensureConnection(), original = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    if (method === 'Page.getFrameTree') {
      const own = Object.values(frames).find(f => session === f.frame.id + '-session');
      return { frameTree: own ? { frame: own.frame } : { frame: { id: 'frame', loaderId: state.document_id, securityOrigin: 'https://page.example', url: 'https://page.example/' }, childFrames: Object.values(frames).map(f => ({ frame: f.frame })) } };
    }
    if (method === 'Target.getTargets') return { targetInfos: Object.keys(frames).map(id => ({ type: 'iframe', targetId: id, parentFrameId: 'frame' })) };
    if (method === 'Target.attachToTarget') return { sessionId: params.targetId + '-session' };
    if (method === 'DOM.getFrameOwner') return { backendNodeId: frames[params.frameId].owner };
    if (method === 'DOM.resolveNode' && owners[params.backendNodeId]) return { object: { objectId: 'owner-' + params.backendNodeId } };
    if (method === 'Runtime.callFunctionOn' && params.functionDeclaration.includes('this.contains(node)')) {
      const fn = runInNewContext('(' + params.functionDeclaration + ')', { document: node.ownerDocument });
      return { result: { value: fn.call(node, owners[Number(params.arguments[0].objectId.slice(6))]) } };
    }
    if (method === 'Runtime.callFunctionOn' && String(params.objectId).startsWith('owner-')) return { result: { value: true } };
    if (method === 'DOM.getBoxModel') { const f = Object.values(frames).find(v => v.owner === params.backendNodeId); if (f) return { model: { content: f.box, border: f.box } }; }
    return original(method, params, session);
  };
  await snapshot();
  const anchor = (await region({ card_id: 'oauth' })).region.rect;
  covering = owners[98];
  const grown = (await region({ card_id: 'oauth' })).region.rect;
  assert.ok(grown.x <= 50 && grown.y <= 50 && grown.x + grown.width >= 400 && grown.y + grown.height >= 590, JSON.stringify(grown));
  assert.ok(grown.x + grown.width < 600, 'the unrelated visible origin is excluded');
  covering = { localName: 'div' };
  assert.deepEqual((await region({ card_id: 'oauth' })).region.rect, anchor, 'a non-frame covering the widget prevents that hidden frame being followed');
  covering = null;
  assert.deepEqual((await region({ card_id: 'oauth' })).region.rect, anchor, 'the card returns to the original anchor when the widget goes away');
}));

test('691 cold restart of an OAuth popup interrupts the card plainly; re-opening from opener completes; hot reload keeps opener untouched', () => withHost(async ({ host, snapshot, region, state }) => {
  const opener = { tab_id: 'opener', target_id: 'opener-target', document_id: 'doc', url: 'https://claude.ai/login' };
  const popup = { tab_id: 'popup', target_id: 'popup-target', opener_target_id: 'opener-target', document_id: 'doc', url: 'https://accounts.google.com/o/oauth2/auth' };
  host.tabs.clear();
  host.tabs.set(opener.tab_id, opener);
  host.tabs.set(popup.tab_id, popup);
  host.target = async command => {
    const found = host.tabs.get(command.tab_id);
    return found ? { ...found, document_id: state.document_id } : undefined;
  };
  host.displayTarget = async command => {
    const found = host.tabs.get(command.tab_id);
    if (!found) throw Object.assign(new Error('gone'), { code: 'browser_target_not_found' });
    return { ...found, document_id: state.document_id };
  };

  // (c) Live popup (browser untouched / hot reload): card binds and stays present with live opener.
  await host.request({ op: 'snapshot', tab_id: 'popup', generation: 1, observed_by: 'agent:a' });
  const live = await region({ tab_id: 'popup', card_id: 'oauth-card' });
  assert.equal(live.state, 'present');
  const hotReloadPoll = await region({ tab_id: 'popup', card_id: 'oauth-card', generation: 1, document_id: 'doc' });
  assert.equal(hotReloadPoll.state, 'present', 'hot reload with live Chrome keeps the popup card untouched');

  // (a) Cold restart: generation increments, anchors clear, restored popup has no live opener_target_id.
  host.generation = 2;
  state.document_id = 'doc-after-cold-restart';
  host.cardReferences.clear();
  host.cardAnchors.clear();
  host.tabs.set('opener', { tab_id: 'opener', target_id: 'opener-target-2', document_id: 'doc-after-cold-restart', url: 'https://claude.ai/login' });
  host.tabs.set('popup', { tab_id: 'popup', target_id: 'popup-target-2', document_id: 'doc-after-cold-restart', url: 'https://accounts.google.com/o/oauth2/auth' });
  host.restoredOpeners.set('popup', 'opener');

  // Existing card on the popup tab gets a plain unavailable state (never condition_met, never silent rebind).
  const interrupted = await region({ tab_id: 'popup', card_id: 'oauth-card', generation: 1, document_id: 'doc' });
  assert.equal(interrupted.state, 'unavailable');
  assert.match(interrupted.reason, /interrupted by a restart/i);
  assert.match(interrupted.reason, /start the sign-in again/i);

  // Rebinding the card onto the broken restored popup is refused with the same plain unavailable state.
  const rebindRefused = await region({ tab_id: 'popup', card_id: 'oauth-card', ref: undefined, rebind: true });
  assert.equal(rebindRefused.state, 'unavailable');
  assert.match(rebindRefused.reason, /interrupted by a restart/i);

  // Opening a brand-new card on the broken restored popup is also refused with the same plain unavailable state.
  await host.request({ op: 'snapshot', tab_id: 'popup', generation: 2, observed_by: 'agent:a' });
  const newCardOnBroken = await region({ tab_id: 'popup', card_id: 'oauth-card-2' });
  assert.equal(newCardOnBroken.state, 'unavailable');
  assert.match(newCardOnBroken.reason, /interrupted by a restart/i);

  // Release still works cleanly on the interrupted popup.
  assert.deepEqual(await region({ tab_id: 'popup', card_id: 'oauth-card', release: true }), { released: true });

  // Existing card on the opener tab across cold restart also reports the interrupted popup,
  // while starting a fresh card on the opener tab succeeds so the sign-in can be restarted.
  const openerCardPoll = await region({ tab_id: 'opener', card_id: 'opener-card', generation: 1, document_id: 'doc' });
  assert.equal(openerCardPoll.state, 'unavailable');
  assert.match(openerCardPoll.reason, /interrupted by a restart/i);

  await host.request({ op: 'snapshot', tab_id: 'opener', generation: 2, observed_by: 'agent:a' });
  const freshOpenerCard = await region({ tab_id: 'opener', card_id: 'opener-card-restart' });
  assert.equal(freshOpenerCard.state, 'present', 'fresh card on opener succeeds so the flow can be restarted');

  // (b) Re-opening a fresh popup from the opener tab clears the interrupted state and completes cleanly.
  host.tabs.delete('popup');
  host.restoredOpeners.delete('popup');
  const freshPopup = { tab_id: 'popup-fresh', target_id: 'popup-target-3', opener_target_id: 'opener-target-2', document_id: 'doc-after-cold-restart', url: 'https://accounts.google.com/o/oauth2/auth?retry=1' };
  host.tabs.set('popup-fresh', freshPopup);
  await host.request({ op: 'snapshot', tab_id: 'popup-fresh', generation: 2, observed_by: 'agent:a' });
  const retryCard = await region({ tab_id: 'popup-fresh', card_id: 'oauth-card-retry' });
  assert.equal(retryCard.state, 'present', 'fresh popup with live opener binds cleanly');
  host.tabs.delete('popup-fresh');
  const completed = await region({ tab_id: 'popup-fresh', card_id: 'oauth-card-retry', generation: 2, document_id: 'doc-after-cold-restart' });
  assert.deepEqual(completed, { state: 'condition_met', reason: 'Browser tab closed' });
}));

test('691 navigating a restored popup tab allows new cards, and a subsequent cold restart does not kill an unrelated card on the opener', () => withHost(async ({ host, region, state }) => {
  const opener = { tab_id: 'opener', target_id: 'opener-target', document_id: 'doc-2', url: 'https://claude.ai/login' };
  const popup = { tab_id: 'popup', target_id: 'popup-target', document_id: 'doc-2', url: 'https://accounts.google.com/o/oauth2/auth' };
  host.generation = 2;
  state.document_id = 'doc-2';
  host.tabs.clear();
  host.tabs.set(opener.tab_id, opener);
  host.tabs.set(popup.tab_id, popup);
  host.target = async command => {
    const found = host.tabs.get(command.tab_id);
    return found ? { ...found, document_id: state.document_id } : undefined;
  };
  host.displayTarget = async command => {
    const found = host.tabs.get(command.tab_id);
    if (!found) throw Object.assign(new Error('gone'), { code: 'browser_target_not_found' });
    return { ...found, document_id: state.document_id };
  };
  host.browser.manageTab = async () => {};
  host.browser.navigate = async ({ target_id, url }) => {
    for (const tab of host.tabs.values()) if (tab.target_id === target_id) {
      tab.url = url;
      tab.document_id = 'doc-navigated';
    }
    state.document_id = 'doc-navigated';
    return { document_id: 'doc-navigated' };
  };
  host.restoredOpeners.set('popup', { openerTabId: 'opener', url: popup.url, loaded: true, generation: 2 });

  // While still on the restored popup URL, a new card is refused.
  await host.request({ op: 'snapshot', tab_id: 'popup', generation: 2, observed_by: 'agent:a' });
  const refusedBeforeNav = await region({ tab_id: 'popup', card_id: 'reused-card' });
  assert.equal(refusedBeforeNav.state, 'unavailable');
  assert.match(refusedBeforeNav.reason, /interrupted by a restart/i);

  // Navigating the restored popup tab clears opener_lost_on_restart and allows new cards on the reused tab.
  await host.request({ op: 'navigate', tab_id: 'popup', generation: 2, url: 'https://example.com/new-page' });
  await host.request({ op: 'snapshot', tab_id: 'popup', generation: 2, observed_by: 'agent:a' });
  const afterNavCard = await region({ tab_id: 'popup', card_id: 'reused-card' });
  assert.equal(afterNavCard.state, 'present', 'reused child tab allows new cards after navigation');

  // Even with another lingering restored popup from cold restart #1 (generation 2), an unrelated card
  // started on the opener in generation 2 survives cold restart #2 (generation 3) via normal rebind.
  const lingering = { tab_id: 'popup-lingering', target_id: 'popup-lingering-target', document_id: 'doc-navigated', url: 'https://accounts.google.com/o/oauth2/auth' };
  host.tabs.set(lingering.tab_id, lingering);
  host.restoredOpeners.set(lingering.tab_id, { openerTabId: 'opener', url: lingering.url, loaded: true, generation: 2 });

  await host.request({ op: 'snapshot', tab_id: 'opener', generation: 2, observed_by: 'agent:a' });
  const openerCard = await region({ tab_id: 'opener', card_id: 'unrelated-opener-card', done_text: 'Continue' });
  assert.equal(openerCard.state, 'present');

  // Simulate cold restart #2: generation advances to 3, anchors/references clear.
  host.generation = 3;
  state.document_id = 'doc-3';
  host.cardReferences.clear();
  host.cardAnchors.clear();
  const afterSecondRestart = await region({ tab_id: 'opener', card_id: 'unrelated-opener-card', generation: 2, document_id: 'doc-navigated', done_text: 'Continue' });
  assert.deepEqual(afterSecondRestart, { state: 'unavailable', reason: 'Browser restarted' },
    'unrelated opener card gets normal Browser restarted rebind instead of popup-interrupted error');
}));

test('691 rebindCardRegion validates command guards before checking popupOpenerLost', () => withHost(async ({ host, region }) => {
  const popup = { tab_id: 'popup', target_id: 'popup-target', document_id: 'doc', url: 'https://accounts.google.com/o/oauth2/auth' };
  host.tabs.set(popup.tab_id, popup);
  host.target = async command => {
    const found = host.tabs.get(command.tab_id);
    return found ? { ...found } : undefined;
  };
  host.restoredOpeners.set('popup', { openerTabId: 'opener', url: popup.url, loaded: true, generation: 1 });

  await assert.rejects(
    region({ tab_id: 'popup', card_id: undefined, ref: undefined, rebind: true }),
    { code: 'user_domain_stale_reference' },
    'missing card_id still throws stale_reference on a tab with opener_lost_on_restart',
  );
  await assert.rejects(
    region({ tab_id: 'popup', card_id: 'card-1', ref: undefined, rebind: true, app_confirmation: true }),
    { code: 'user_domain_stale_reference' },
    'app_confirmation rebind still throws stale_reference on a tab with opener_lost_on_restart',
  );
  await assert.rejects(
    region({ tab_id: 'popup', card_id: 'card-1', ref: undefined, rebind: true, verification: { match_path: '/ok' } }),
    { code: 'user_domain_stale_reference' },
  );
  await assert.rejects(
    region({ tab_id: 'popup', card_id: 'card-1', ref: undefined, rebind: true, release: true }),
    { code: 'user_domain_stale_reference' },
  );
  await assert.rejects(
    region({ tab_id: 'popup', card_id: 'card-1', ref: undefined, rebind: true, done_text: '   ' }),
    { code: 'user_domain_stale_reference' },
  );

  const validRebind = await region({ tab_id: 'popup', card_id: 'card-1', ref: undefined, rebind: true });
  assert.equal(validRebind.state, 'unavailable');
  assert.match(validRebind.reason, /interrupted by a restart/i);
}));

test('done_text settles when confirmation appears in a visible sibling modal or body after the watched element hides or detaches', () => withHost(async ({ snapshot, region, state, node, document }) => {
  await snapshot();
  const hiddenSibling = {
    innerText: 'Address Added',
    getBoundingClientRect: () => ({ left: 0, top: 0, right: 0, bottom: 0 }),
  };
  let dialogs = [hiddenSibling];
  document.body = { innerText: 'Add Delivery Address' };
  document.querySelectorAll = selector => selector.includes('dialog') ? dialogs : [];

  // 1. A hidden sibling dialog containing done_text must NOT settle prematurely while the watched dialog is active.
  const initial = await region({ card_id: 'w3c-dialog', done_text: 'Address Added' });
  assert.equal(initial.state, 'present');

  // 2. When the watched dialog hides to 0x0 and the confirmation text appears in the page body (W3C #dialog1 -> #dialog3), done_text settles.
  state.box = { left: 0, top: 0, right: 0, bottom: 0 };
  document.body.innerText = 'Address Added\nThe address you provided has been added.';
  assert.deepEqual(
    await region({ card_id: 'w3c-dialog', generation: 1, document_id: 'doc', done_text: 'Address Added' }),
    { state: 'condition_met', reason: 'The page shows what the person was asked to reach' },
  );

  // 3. A visible sibling modal stacked over the still-visible watched dialog also settles done_text.
  state.box = { left: 80, top: 90, right: 180, bottom: 140 };
  document.body.innerText = 'Add Delivery Address';
  dialogs = [{
    innerText: 'Address Added',
    getBoundingClientRect: () => ({ left: 20, top: 40, right: 340, bottom: 260 }),
  }];
  assert.equal((await region({ card_id: 'stacked-modal', done_text: 'Address Added' })).state, 'condition_met');

  // 4. When the watched element detaches and confirmation text is visible in the body, done_text settles;
  //    if the body lacks done_text, it still reports unavailable.
  dialogs = [];
  await snapshot();
  assert.equal((await region({ card_id: 'detached-confirm', done_text: 'Order confirmed' })).state, 'present');
  node.isConnected = false;
  document.body.innerText = 'Order confirmed #42';
  assert.deepEqual(
    await region({ card_id: 'detached-confirm', generation: 1, document_id: 'doc', done_text: 'Order confirmed' }),
    { state: 'condition_met', reason: 'The page shows what the person was asked to reach' },
  );

  node.isConnected = true;
  document.body.innerText = 'No match here';
  assert.equal((await region({ card_id: 'detached-lost', done_text: 'Order confirmed' })).state, 'present');
  node.isConnected = false;
  assert.deepEqual(
    await region({ card_id: 'detached-lost', generation: 1, document_id: 'doc', done_text: 'Order confirmed' }),
    { state: 'unavailable', reason: 'Browser element disappeared' },
  );
}));

test('Row 1449: resolveCardRegion closes created verification on rememberCardFrame failure or abort and aborts child/frame registration waits', () => withHost(async ({ host, snapshot, state }) => {
  await snapshot();
  const connection = await host.browser.ensureConnection();
  const { resolveCardRegion } = await import('./kernel-browser-card-region.mjs');

  // Case 1: abort during frameOwnerRef 100 ms delay exits immediately instead of waiting out the timer.
  const refs = host.cardReferences.get('agent:a').get('one');
  refs.frameRoots.add('backend:42');
  refs.frameOwners.set('backend:42', 'backend:42');
  const delayAbort = new AbortController();
  const delayStart = Date.now();
  const pendingDelay = resolveCardRegion(
    host,
    { op: 'popup_region', tab_id: 'one', ref: 'backend:42', card_id: 'abort-delay', after: { rect: { x: 1, y: 1, width: 10, height: 10 }, viewport_width: 800, viewport_height: 600 } },
    'agent:a',
    delayAbort.signal,
  );
  setTimeout(() => delayAbort.abort(), 15);
  await assert.rejects(pendingDelay, /cancelled/i);
  const elapsedMs = Date.now() - delayStart;
  assert.ok(elapsedMs < 80, `aborted frame-owner delay should stop immediately, took ${elapsedMs}ms`);
  refs.frameRoots.delete('backend:42');
  refs.frameOwners.delete('backend:42');

  // Case 2: if rememberCardFrame fails (cardFrames limit full) after BrowserCardVerification.create,
  // anchor must NOT stay in host.cardAnchors and the created verification listener must be unsubscribed.
  state.box = { left: 20, top: 20, right: 120, bottom: 80 };
  for (let i = 0; i < 1024; i++) {
    host.cardFrames.set(`filled-${i}`, { tab_id: 'one', frame: { page_origin: 'https://example.com', frame_origin: 'https://example.com', id: '', name: '', title: '' } });
  }
  refs.frameIdentities = new Map([['backend:42', { page_origin: 'https://example.com', frame_origin: 'https://challenge.example', id: '', name: '', title: 'C' }]]);
  const listeners = new Set();
  const origSubscribe = connection.subscribe?.bind(connection);
  connection.subscribe = listener => {
    listeners.add(listener);
    const unsub = origSubscribe ? origSubscribe(listener) : () => {};
    return () => {
      listeners.delete(listener);
      unsub();
    };
  };
  await assert.rejects(
    resolveCardRegion(
      host,
      {
        op: 'popup_region',
        tab_id: 'one',
        ref: 'backend:42',
        card_id: 'limit-hit',
        verification: { challenge_id: 'limit-hit', url: 'https://example.com/verify', accepted_json_pointer: '/accepted' },
      },
      'agent:a',
    ),
    /Browser card limit reached/,
  );
  assert.equal(host.cardAnchors.has('agent:a\0limit-hit'), false, 'failed card registration must not retain anchor');
  assert.equal(listeners.size, 0, 'verification listener must be closed when rememberCardFrame fails');

  // Case 3: concurrent verification creation for same card_id must not leak duplicate verification listener or overwrite live anchor.
  host.cardFrames.clear();
  refs.frameIdentities.clear();
  let releaseNetEnable;
  let netEnableCount = 0;
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, sessionId) => {
    if (method === 'Network.enable') {
      netEnableCount++;
      if (netEnableCount === 1) {
        await new Promise(resolve => { releaseNetEnable = resolve; });
      }
      return {};
    }
    return origSend(method, params, sessionId);
  };
  const cmd = {
    op: 'popup_region',
    tab_id: 'one',
    ref: 'backend:42',
    card_id: 'concurrent-verify',
    verification: { challenge_id: 'c1', url: 'https://example.com/verify', accepted_json_pointer: '/accepted' },
  };
  const first = resolveCardRegion(host, cmd, 'agent:a');
  await new Promise(r => setImmediate(r));
  const second = await resolveCardRegion(host, cmd, 'agent:a');
  assert.equal(second.state, 'present');
  const liveAnchor = host.cardAnchors.get('agent:a\0concurrent-verify');
  releaseNetEnable();
  const firstRes = await first;
  assert.equal(firstRes.state, 'present');
  assert.equal(host.cardAnchors.get('agent:a\0concurrent-verify'), liveAnchor, 'late concurrent registration must not overwrite live anchor');
  assert.equal(listeners.size, 1, 'duplicate verification listener must be closed');
}));
