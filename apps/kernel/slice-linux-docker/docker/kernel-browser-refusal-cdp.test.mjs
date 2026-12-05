// Exercise production CDP action/navigation normalization, not stubbed browser methods.
import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { BrowserActionError } from './browser-controller-actions.mjs';
import { BrowserCdpClient, BrowserControllerError } from './browser-controller-cdp.mjs';
import { KernelBrowserHost } from './kernel-browser-host.mjs';

async function withAdapter(run) {
  const root = await mkdtemp(path.join(os.tmpdir(), 'cx-refusal-cdp-'));
  const wire = { document: 'observed', resolveError: null, onSend: null, calls: [],
    isOpen: () => true, subscribe: () => () => {}, close: async () => {},
    async send(method, params) {
      this.calls.push(method);
      if (this.onSend) {
        const reply = await this.onSend(method, params);
        if (reply !== undefined) return reply;
      }
      if (method === 'Target.getTargets') return { targetInfos: [{ targetId: 'target', type: 'page', url: 'https://fixture.invalid' }] };
      if (method === 'Target.attachToTarget') return { sessionId: 'session' };
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'frame', loaderId: this.document } } };
      if (method === 'DOMSnapshot.captureSnapshot') return {strings:['frame'],documents:[{frameId:0,nodes:{backendNodeId:[42,43]}}]};
      if (method === 'Page.createIsolatedWorld') return {executionContextId:7};
      if (method === 'DOM.resolveNode' && this.resolveError) throw this.resolveError;
      return {}; // A detached backend node resolves to no object.
    },
  };
  const browser = new BrowserCdpClient({ connectionFactory: async () => wire });
  const host = new KernelBrowserHost(root);
  // Host admission has already selected the observed tab. The browser adapter,
  // document validation, backend-node resolution and normalization remain real.
  host.browser = browser; host.generation = 1;
  host.start = async () => {};
  host.target = async () => ({ tab_id: 'host-tab', target_id: 'target', document_id: 'observed' });
  host.displayTarget = host.target; // navigation and bound input read their own Tab (MP-08/MP-10)
  try { await run(host, wire); } finally { await browser.close(); await rm(root, { recursive: true, force: true }); }
}
const fill = { method: 'host.secret', id: 1, params: {
  tab_id: 'host-tab', generation: 1, document_id: 'observed', node_ref: 'backend:42',
  action: { kind: 'fill', text: 'disposable-fixture', expected_document_url: 'https://fixture.invalid' },
} };
const stale = { code: 'user_domain_stale_reference', message: 'User-domain request refused' };

test('detached secure-fill node keeps trusted provenance through real performAction normalization', () => withAdapter(async (host, wire) => {
  const reply = await host.handle(fill);
  assert.ok(wire.calls.includes('DOM.resolveNode'));
  assert.deepEqual(reply.error, stale);
}));
test('changed navigation document keeps trusted provenance through real navigate normalization', () => withAdapter(async (host, wire) => {
  wire.document = 'replacement';
  const reply = await host.handle({ id: 2, method: 'host.browser', params: {
    op: 'navigate', _agent_input: true, tab_id: 'host-tab', generation: 1, document_id: 'observed', url: 'https://fixture.invalid/next',
  } });
  assert.ok(wire.calls.includes('Page.getFrameTree'), JSON.stringify(reply));
  assert.deepEqual(reply.error, stale);
}));
for (const forged of [
  Object.assign(new Error('lookalike'), { code: 'stale_element_reference' }),
  new BrowserControllerError('stale_element_reference', 'lookalike'),
]) test('untrusted matching code is not a stale-reference refusal: ' + forged.name, () => withAdapter(async (host, wire) => {
  wire.resolveError = forged;
  const reply = await host.handle(fill);
  assert.ok(wire.calls.includes('DOM.resolveNode'));
  assert.equal(reply.error.code, 'kernel_browser_failed');
}));

const captureRequest = (overrides = {}) => ({
  id: 10,
  method: 'host.secret',
  params: {
    op: 'capture',
    tab_id: 'host-tab',
    generation: 1,
    document_id: 'observed',
    node_ref: 'backend:42',
    read: 'node',
    expected_document_url: 'https://fixture.invalid',
    ...overrides,
  },
});

const assertPlainCaptureRefusal = (reply, expectedCode, expectedMessage) => {
  assert.equal(reply.ok, false);
  assert.deepEqual(reply.error, { code: expectedCode, message: expectedMessage });
  assert.doesNotMatch(reply.error.message, /MD-2|host browser readiness|\.mjs:\d+:\d+/);
};

test('empty-element capture returns browser_capture_empty advice without MD-2 or file:line leak', (t) => withAdapter(async (host, wire) => {
  const realNow = Date.now;
  let reads = 0;
  t.mock.method(Date, 'now', () => realNow() + (reads >= 2 ? 15_000 : 0));
  wire.onSend = (method) => {
    if (method === 'DOM.resolveNode') return { object: { objectId: 'node-42' } };
    if (method === 'Runtime.callFunctionOn') {
      reads += 1;
      return { result: { value: { value: '' } } };
    }
  };
  const reply = await host.handle(captureRequest());
  assertPlainCaptureRefusal(
    reply,
    'browser_capture_empty',
    'the element showed no new value; pass the reveal button as reveal_node_ref or point at the element that holds the value',
  );
}));

test('sibling capture refusals keep specific plain advice without MD-2 or file:line leak', (t) => withAdapter(async (host, wire) => {
  const realNow = Date.now;

  // 1. Clipboard empty refusal.
  let clipboardPolls = 0;
  const nowMock = t.mock.method(Date, 'now', () => realNow() + (clipboardPolls >= 2 ? 15_000 : 0));
  host.browser.performAction = async () => ({ action_kind: 'click' });
  wire.onSend = (method, params) => {
    if (method === 'DOM.resolveNode') return { object: { objectId: 'node-42' } };
    if (method === 'Runtime.callFunctionOn') {
      if (params?.functionDeclaration?.includes('INSTALL_CLIPBOARD_RECORDER') || params?.functionDeclaration?.includes('addEventListener("copy"')) {
        return { result: { value: { value: true } } };
      }
      if (params?.functionDeclaration?.includes('?.restore()')) return { result: { value: true } };
      clipboardPolls += 1;
      return { result: { value: null } };
    }
  };
  assertPlainCaptureRefusal(
    await host.handle(captureRequest({ read: 'clipboard' })),
    'browser_capture_empty',
    'the copy button put no text on the clipboard; point at the button that copies the secret',
  );
  nowMock.mock.restore();

  // 2. Captured value too long (> 16 KiB).
  wire.onSend = (method) => {
    if (method === 'DOM.resolveNode') return { object: { objectId: 'node-42' } };
    if (method === 'Runtime.callFunctionOn') return { result: { value: { value: 's'.repeat(16 * 1024 + 1) } } };
  };
  assertPlainCaptureRefusal(
    await host.handle(captureRequest()),
    'browser_capture_too_long',
    'the captured value is longer than 16 KiB',
  );

  // 3. Page URL changed before capture.
  wire.onSend = (method) => {
    if (method === 'DOM.resolveNode') return { object: { objectId: 'node-42' } };
    if (method === 'Runtime.callFunctionOn') return { result: { value: { changed: true } } };
  };
  assertPlainCaptureRefusal(
    await host.handle(captureRequest()),
    'browser_secret_target_changed',
    'the page changed before capture; observe it again',
  );

  // 4. Page exception while reading element (never leaks exception text).
  wire.onSend = (method) => {
    if (method === 'DOM.resolveNode') return { object: { objectId: 'node-42' } };
    if (method === 'Runtime.callFunctionOn') return { exceptionDetails: { text: 'Uncaught secret-canary-value' } };
  };
  const readFailed = await host.handle(captureRequest());
  assertPlainCaptureRefusal(readFailed, 'browser_capture_failed', 'the element could not be read');
  assert(!readFailed.error.message.includes('secret-canary-value'));

  // 5. QR element has no visible box.
  wire.onSend = (method) => {
    if (method === 'DOM.getBoxModel') return { model: { border: [0, 0, 0, 0, 0, 0, 0, 0] } };
  };
  assertPlainCaptureRefusal(
    await host.handle(captureRequest({ read: 'qr' })),
    'browser_action_invalid',
    'the element has no visible box; point node_ref at the QR image',
  );

  // 6. QR screenshot capture failed.
  wire.onSend = (method) => {
    if (method === 'DOM.getBoxModel') return { model: { border: [0, 0, 100, 0, 100, 100, 0, 100] } };
    if (method === 'Page.getLayoutMetrics') return { cssVisualViewport: { pageX: 0, pageY: 0 } };
    if (method === 'Page.captureScreenshot') return { data: null };
  };
  assertPlainCaptureRefusal(
    await host.handle(captureRequest({ read: 'qr' })),
    'browser_capture_failed',
    'the QR image could not be captured',
  );

  // 7. Invalid capture arguments (reveal_node_ref with qr / clipboard).
  wire.onSend = null;
  assertPlainCaptureRefusal(
    await host.handle(captureRequest({ read: 'qr', reveal_node_ref: 'backend:43' })),
    'browser_action_invalid',
    'qr capture reads node_ref (the QR image) as shown; omit reveal_node_ref',
  );
  assertPlainCaptureRefusal(
    await host.handle(captureRequest({ read: 'clipboard', reveal_node_ref: 'backend:43' })),
    'browser_action_invalid',
    'clipboard capture clicks node_ref (the copy button) itself; omit reveal_node_ref',
  );

  // 8. Reveal and copy button click timeouts become plain capture refusals.
  wire.onSend = (method) => {
    if (method === 'DOM.resolveNode') return { object: { objectId: 'node-42' } };
    if (method === 'Runtime.callFunctionOn') return { result: { value: { value: '••••' } } };
  };
  host.browser.performAction = async () => {
    throw new BrowserActionError('browser_action_timeout', 'browser click did not become actionable within 5000ms');
  };
  assertPlainCaptureRefusal(
    await host.handle(captureRequest({ reveal_node_ref: 'backend:43' })),
    'browser_capture_failed',
    'the reveal button could not be clicked; scroll it into view or take a fresh snapshot',
  );
  assertPlainCaptureRefusal(
    await host.handle(captureRequest({ read: 'clipboard' })),
    'browser_capture_failed',
    'the copy button could not be clicked; scroll it into view or take a fresh snapshot',
  );

  // 9. Detached node / moved document during capture still return user_domain_stale_reference.
  wire.onSend = null;
  assert.deepEqual((await host.handle(captureRequest())).error, stale);
  wire.document = 'replacement';
  assert.deepEqual((await host.handle(captureRequest())).error, stale);
}));

for (const forged of [
  Object.assign(new Error('private-canary'), { code: 'browser_capture_empty' }),
  new BrowserControllerError('browser_capture_empty', 'private-canary'),
  new BrowserActionError('browser_capture_empty', 'private-canary'),
  new BrowserControllerError(
    'browser_capture_empty',
    'the element showed no new value; pass the reveal button as reveal_node_ref or point at the element that holds the value',
  ),
]) test('untrusted forged capture error cannot pass through public capture refusal: ' + forged.name, () => withAdapter(async (host, wire) => {
  wire.resolveError = forged;
  const reply = await host.handle(captureRequest());
  assert.equal(reply.error.code, 'kernel_browser_failed');
  assert(!reply.error.message.includes('private-canary'));
}));
