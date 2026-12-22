// MP-08/MP-09/MP-10/MP-11 BROWSER09: shared permission decisions deny by default.
import test from 'node:test';
import assert from 'node:assert/strict';
import { BrowserDialogDefaults } from './browser-controller-dialogs.mjs';
import { BrowserPagePermissions, permissionBinding } from './browser-page-permissions.mjs';

function fixture(timeoutMs = 30000) {
  const calls = [];
  const connection = { send: async (method, params, sessionId) => { calls.push({method, params, sessionId}); return {}; } };
  const owner = { connection, dialogDefaults: new BrowserDialogDefaults(), targetsBySession: new Map([['s', 't']]),
    documentIdsByTarget: new Map([['t', 'd']]), onPermissionChanged() {} };
  const permissions = new BrowserPagePermissions(owner, {timeoutMs});
  permissions.observe({method:'Runtime.executionContextCreated', sessionId:'s', params:{context:{id:7, origin:'https://example.test', auxData:{isDefault:true, frameId:'f'}}}});
  const request = (permission, id = 'request-1', op = 'request') => permissions.observe({method:'Runtime.bindingCalled', sessionId:'s', params:{name:permissionBinding, executionContextId:7, payload:JSON.stringify({id, permission, op})}});
  return { owner, permissions, calls, request };
}

test('MP-08/09/10/11 permission allow is explicit, origin scoped and shared with normal dialogs', async () => {
  const f = fixture();
  try {
    f.request('geolocation');
    const [dialog] = f.owner.dialogDefaults.pending();
    assert.equal(dialog.kind, 'permission'); assert.equal(dialog.message, 'geolocation');
    assert.equal(dialog.origin, 'https://example.test'); assert.equal(dialog.document_id, 'd');
    assert.ok(!f.calls.some(c => c.method === 'Browser.setPermission'));
    await f.permissions.answer(dialog, true);
    assert.deepEqual(f.owner.dialogDefaults.pending(), []);
    assert.deepEqual(f.calls.find(c => c.method === 'Browser.setPermission').params, {permission:{name:'geolocation'}, setting:'granted', origin:'https://example.test'});
    f.request('geolocation', 'request-2'); await new Promise(r => setImmediate(r));
    assert.deepEqual(f.owner.dialogDefaults.pending(), []);
    assert.equal(f.calls.filter(c => c.method === 'Browser.setPermission').length, 1);
    await assert.rejects(f.permissions.answer(dialog, true), {code:'browser_dialog_invalid'});
  } finally { f.permissions.clear(); }
});

test('MP-08/09/10/11 timeout, explicit deny and unavailable devices release page requests', async () => {
  const f = fixture(15);
  try {
    f.request('notifications'); await new Promise(r => setTimeout(r, 40));
    assert.deepEqual(f.owner.dialogDefaults.pending(), []);
    assert.equal(f.calls.find(c => c.method === 'Runtime.evaluate').params.expression.includes('denied'), true);
    assert.ok(!f.calls.some(c => c.params?.setting === 'granted'));
    f.request('clipboard-read', 'clip');
    await f.permissions.answer(f.owner.dialogDefaults.pending()[0], false);
    for (const name of ['camera', 'microphone', 'display-capture']) f.request(name, name);
    await new Promise(r => setImmediate(r));
    assert.deepEqual(f.owner.dialogDefaults.pending(), []);
    assert.ok(!f.calls.some(c => c.params?.setting === 'granted'));
  } finally { f.permissions.clear(); }
});

test('MP-08/09/10/11 navigation and target close retire requests; query never opens a dialog', async () => {
  const f = fixture();
  try {
    f.request('notifications', 'q', 'query'); await new Promise(r => setImmediate(r));
    assert.deepEqual(f.owner.dialogDefaults.pending(), []);
    f.request('geolocation');
    const [old] = f.owner.dialogDefaults.pending();
    f.permissions.observe({method:'Page.frameNavigated', sessionId:'s', params:{frame:{id:'f', loaderId:'new'}}});
    assert.deepEqual(f.owner.dialogDefaults.pending(), []);
    await assert.rejects(f.permissions.answer(old, true), {code:'browser_dialog_invalid'});
    f.request('notifications', 'n');
    f.permissions.dropTarget('t'); assert.deepEqual(f.owner.dialogDefaults.pending(), []);
  } finally { f.permissions.clear(); }
});

test('MP-08/09/10/11 binding requests use the CDP execution context origin and reject unknown worlds', () => {
  const f = fixture();
  try {
    f.permissions.observe({method:'Runtime.bindingCalled',sessionId:'s',params:{name:permissionBinding,executionContextId:8,payload:JSON.stringify({op:'request',id:'forged',permission:'geolocation',origin:'https://forged.test'})}});
    assert.deepEqual(f.owner.dialogDefaults.pending(), []);
  } finally { f.permissions.clear(); }
});


test('MP-08/09/10/11 concurrent calls share one dialog and one origin decision', async () => {
  const f = fixture();
  try {
    f.request('geolocation', 'first'); f.request('geolocation', 'second');
    assert.equal(f.owner.dialogDefaults.pending().length, 1);
    await f.permissions.answer(f.owner.dialogDefaults.pending()[0], true);
    assert.equal(f.calls.filter(c => c.method === 'Browser.setPermission').length, 1);
    const replies = f.calls.filter(c => c.method === 'Runtime.evaluate');
    assert.equal(replies.length, 2);
    assert.ok(replies.every(c => c.params.expression.includes('granted')));
  } finally { f.permissions.clear(); }
});


test('MP-08/09/10/11 failed native grant denies the page and leaves no cached allow', async () => {
  const f = fixture();
  try {
    f.owner.connection.send = async method => { if (method === 'Browser.setPermission') throw new Error('CDP unavailable'); return {}; };
    f.request('geolocation');
    await assert.rejects(f.permissions.answer(f.owner.dialogDefaults.pending()[0], true), /CDP unavailable/);
    assert.deepEqual(f.owner.dialogDefaults.pending(), []);
    assert.equal(f.permissions.decisions.size, 0);
  } finally { f.permissions.clear(); }
});


test('MP-08/09/10/11 an origin decision updates permission status in its other live pages', async () => {
  const f = fixture();
  try {
    f.permissions.observe({method:'Runtime.executionContextCreated',sessionId:'s',params:{context:{id:9,origin:'https://example.test',auxData:{isDefault:true,frameId:'other'}}}});
    f.request('notifications'); await f.permissions.answer(f.owner.dialogDefaults.pending()[0], true);
    assert.ok(f.calls.some(c => c.method === 'Runtime.evaluate' && c.params.contextId === 9 && c.params.expression.includes('(null,"granted","notifications")')));
  } finally { f.permissions.clear(); }
});


test('Row 1131: passkey request surfaces a cancel-only Browser card, refuses accept, never caches, and honors page cancel', async () => {
  const f = fixture(15);
  try {
    await f.permissions.install(f.owner.connection, 's');
    assert.deepEqual(
      f.calls.find(c => c.method === 'WebAuthn.enable')?.params,
      { enableUI: false },
      'install must suppress Chromium native WebAuthn UI',
    );
    f.calls.length = 0;

    f.request('passkey', 'pk-1');
    // Passkey cards must NOT auto-timeout after the 15ms permission timeout while the person decides.
    await new Promise(r => setTimeout(r, 40));
    const [dialog] = f.owner.dialogDefaults.pending();
    assert.ok(dialog, 'passkey dialog stays open until cancelled');
    assert.equal(dialog.kind, 'permission');
    assert.equal(dialog.message, 'passkey');
    assert.equal(dialog.origin, 'https://example.test');
    assert.equal(dialog.document_id, 'd');

    // Accept is refused without retiring the card or calling Browser.setPermission.
    await assert.rejects(f.permissions.answer(dialog, true), { code: 'browser_dialog_invalid' });
    assert.equal(f.owner.dialogDefaults.pending().length, 1);
    assert.ok(!f.calls.some(c => c.method === 'Browser.setPermission'));

    // Dismiss cancels the card and releases the page waiter without caching an origin decision.
    await f.permissions.answer(dialog, false);
    assert.deepEqual(f.owner.dialogDefaults.pending(), []);
    assert.equal(f.permissions.decisions.size, 0);
    assert.ok(f.calls.some(c => c.method === 'Runtime.evaluate' && c.params.expression.includes('"pk-1","denied"')));

    // Retrying on the same origin surfaces a fresh card, and page-side AbortSignal cancel closes it.
    f.request('passkey', 'pk-2');
    assert.equal(f.owner.dialogDefaults.pending().length, 1);
    f.request('passkey', 'pk-2', 'cancel');
    assert.deepEqual(f.owner.dialogDefaults.pending(), []);
  } finally {
    f.permissions.clear();
  }
});

test('row 1346: microphone and camera getUserMedia stay denied at CDP init and page shim', async () => {
  const vm = await import('node:vm');
  const { installPagePermissionShim } = await import('./browser-page-permission-shim.mjs');
  const f = fixture();
  try {
    await f.permissions.initialize(f.owner.connection);
    for (const name of ['microphone', 'camera', 'display-capture']) {
      assert.ok(
        f.calls.some(c => c.method === 'Browser.setPermission' && c.params?.permission?.name === name && c.params?.setting === 'denied'),
        `initialize must deny ${name}`,
      );
    }

    let bindingCalls = 0;
    let nativeGetUserMediaCalls = 0;
    class MediaDevices {
      getUserMedia() { nativeGetUserMediaCalls++; return Promise.resolve('leaked-stream'); }
      getDisplayMedia() { nativeGetUserMediaCalls++; return Promise.resolve('leaked-display'); }
    }
    class Navigator {
      getUserMedia(_c, ok) { nativeGetUserMediaCalls++; ok?.('leaked-legacy'); }
      webkitGetUserMedia(_c, ok) { nativeGetUserMediaCalls++; ok?.('leaked-webkit'); }
    }
    class PermissionStatus extends EventTarget {
      get state() { return 'granted'; }
    }
    class Permissions {
      query() { return Promise.resolve(new PermissionStatus()); }
    }
    const sandbox = {
      DOMException,
      Event,
      Promise,
      WeakMap,
      WeakRef,
      Map,
      Set,
      Symbol,
      Proxy,
      Reflect,
      Object,
      Function,
      JSON,
      String,
      setTimeout,
      clearTimeout,
      queueMicrotask,
      MediaDevices,
      Navigator,
      Permissions,
      PermissionStatus,
      mediaDevices: new MediaDevices(),
      navigator: new Navigator(),
      permissions: new Permissions(),
      __testPermBinding: () => { bindingCalls++; },
    };
    sandbox.globalThis = sandbox;
    const context = vm.createContext(sandbox);
    vm.runInContext(`(${installPagePermissionShim})('__testPermBinding', 'test.permSlot')`, context);

    await assert.rejects(
      () => vm.runInContext('mediaDevices.getUserMedia({ audio: true })', context),
      err => err?.name === 'NotAllowedError' && /unavailable/i.test(err?.message ?? ''),
    );
    await assert.rejects(
      () => vm.runInContext('mediaDevices.getUserMedia({ audio: true, video: true })', context),
      err => err?.name === 'NotAllowedError' && /unavailable/i.test(err?.message ?? ''),
    );
    const legacyErr = await vm.runInContext(
      'new Promise(resolve => navigator.getUserMedia({ audio: true }, () => resolve("allowed"), err => resolve(err.name)))',
      context,
    );
    assert.equal(legacyErr, 'NotAllowedError');
    const webkitErr = await vm.runInContext(
      'new Promise(resolve => navigator.webkitGetUserMedia({ audio: true }, () => resolve("allowed"), err => resolve(err.name)))',
      context,
    );
    assert.equal(webkitErr, 'NotAllowedError');
    const micState = await vm.runInContext('permissions.query({ name: "microphone" }).then(s => s.state)', context);
    assert.equal(micState, 'denied');
    const camState = await vm.runInContext('permissions.query({ name: "camera" }).then(s => s.state)', context);
    assert.equal(camState, 'denied');
    assert.equal(nativeGetUserMediaCalls, 0, 'native getUserMedia must never be invoked');
    assert.equal(bindingCalls, 0, 'blocked microphone/camera must never raise a permission dialog');
  } finally { f.permissions.clear(); }
});

test('Row 1449: dropping initiating tab/context re-homes shared permission request to surviving tab and preserves timeout', async () => {
  const f = fixture(30000);
  let changes = 0;
  f.owner.onPermissionChanged = () => { changes++; };
  f.owner.targetsBySession.set('s2', 't2');
  f.owner.documentIdsByTarget.set('t2', 'd2');
  try {
    f.permissions.observe({
      method: 'Runtime.executionContextCreated',
      sessionId: 's2',
      params: { context: { id: 9, origin: 'https://example.test', auxData: { isDefault: true, frameId: 'f2' } } },
    });
    f.request('geolocation', 'tab1-req');
    f.permissions.observe({
      method: 'Runtime.bindingCalled',
      sessionId: 's2',
      params: {
        name: permissionBinding,
        executionContextId: 9,
        payload: JSON.stringify({ id: 'tab2-req', permission: 'geolocation', op: 'request' }),
      },
    });
    const [initialDialog] = f.owner.dialogDefaults.pending();
    assert.equal(initialDialog.target_id, 't');
    assert.equal(initialDialog.document_id, 'd');
    const changesBeforeDrop = changes;

    // Closing tab 1 must keep the shared dialog alive for tab 2 and re-home target/document.
    f.permissions.dropTarget('t');
    await new Promise(r => setImmediate(r));
    assert.ok(!f.calls.some(c => c.method === 'Runtime.evaluate' && c.params.expression.includes('"tab2-req","denied"')), 'surviving tab must not be denied');
    const pendingAfterDrop = f.owner.dialogDefaults.pending();
    assert.equal(pendingAfterDrop.length, 1);
    const [rehomedDialog] = pendingAfterDrop;
    assert.equal(rehomedDialog.dialog_id, initialDialog.dialog_id);
    assert.equal(rehomedDialog.target_id, 't2');
    assert.equal(rehomedDialog.document_id, 'd2');
    assert.equal(f.owner.dialogDefaults.current('t2', rehomedDialog.dialog_id, 'd2'), true);
    assert.ok(changes > changesBeforeDrop, 're-homing to another target must notify permission observers');

    // Old target/document handle must be rejected; answering the re-homed dialog grants tab 2.
    await assert.rejects(f.permissions.answer(initialDialog, true), { code: 'browser_dialog_invalid' });
    await f.permissions.answer(rehomedDialog, true);
    assert.deepEqual(f.owner.dialogDefaults.pending(), []);
    assert.ok(f.calls.some(c => c.method === 'Runtime.evaluate' && c.sessionId === 's2' && c.params.contextId === 9 && c.params.expression.includes('"tab2-req","granted"')));
  } finally {
    f.permissions.clear();
  }

  // Timeout must still auto-deny after re-homing to another tab (not fail on stale target/document).
  const fTimeout = fixture(25);
  fTimeout.owner.targetsBySession.set('s2', 't2');
  fTimeout.owner.documentIdsByTarget.set('t2', 'd2');
  try {
    fTimeout.permissions.observe({
      method: 'Runtime.executionContextCreated',
      sessionId: 's2',
      params: { context: { id: 11, origin: 'https://example.test', auxData: { isDefault: true, frameId: 'f2' } } },
    });
    fTimeout.request('notifications', 'tab1-n');
    fTimeout.permissions.observe({
      method: 'Runtime.bindingCalled',
      sessionId: 's2',
      params: {
        name: permissionBinding,
        executionContextId: 11,
        payload: JSON.stringify({ id: 'tab2-n', permission: 'notifications', op: 'request' }),
      },
    });
    fTimeout.permissions.dropTarget('t');
    assert.equal(fTimeout.owner.dialogDefaults.pending().length, 1);
    await new Promise(r => setTimeout(r, 60));
    assert.deepEqual(fTimeout.owner.dialogDefaults.pending(), []);
    assert.ok(fTimeout.calls.some(c => c.method === 'Runtime.evaluate' && c.sessionId === 's2' && c.params.contextId === 11 && c.params.expression.includes('"tab2-n","denied"')));
  } finally {
    fTimeout.permissions.clear();
  }
});

test('Row 1449: destroying initiating subframe context preserves shared permission prompt for surviving main frame', async () => {
  const f = fixture();
  try {
    f.permissions.observe({
      method: 'Runtime.executionContextCreated',
      sessionId: 's',
      params: { context: { id: 9, origin: 'https://example.test', auxData: { isDefault: true, frameId: 'sub' } } },
    });
    // Subframe initiates first, main frame joins second, then subframe is destroyed.
    f.permissions.observe({
      method: 'Runtime.bindingCalled',
      sessionId: 's',
      params: { name: permissionBinding, executionContextId: 9, payload: JSON.stringify({ id: 'sub-req', permission: 'notifications', op: 'request' }) },
    });
    f.request('notifications', 'main-req');
    f.permissions.observe({ method: 'Runtime.executionContextDestroyed', sessionId: 's', params: { executionContextId: 9 } });
    await new Promise(r => setImmediate(r));
    assert.equal(f.owner.dialogDefaults.pending().length, 1);
    assert.ok(!f.calls.some(c => c.method === 'Runtime.evaluate' && c.params.expression.includes('"main-req","denied"')));
    await f.permissions.answer(f.owner.dialogDefaults.pending()[0], true);
    assert.ok(f.calls.some(c => c.method === 'Runtime.evaluate' && c.params.contextId === 7 && c.params.expression.includes('"main-req","granted"')));
  } finally {
    f.permissions.clear();
  }
});

test('row 1449: blocked-only permission shim rejects passkey requests promptly and blocked permissions emit no bogus change events', async () => {
  const vm = await import('node:vm');
  const { installPagePermissionShim } = await import('./browser-page-permission-shim.mjs');

  class CredentialsContainer {
    get() { return Promise.resolve('native-passkey'); }
    create() { return Promise.resolve('native-passkey'); }
  }
  class Navigator {}
  class PermissionStatus extends EventTarget {
    get state() { return 'granted'; }
  }
  class Permissions {
    query() { return Promise.resolve(new PermissionStatus()); }
  }
  const makeContext = (bindingName, slotName) => {
    const sandbox = {
      DOMException, Event, Promise, WeakMap, WeakRef, Map, Set, Symbol, Proxy, Reflect, Object, Function, JSON, String,
      setTimeout, clearTimeout, queueMicrotask,
      CredentialsContainer, Navigator, Permissions, PermissionStatus,
      credentials: new CredentialsContainer(),
      permissions: new Permissions(),
      ...(bindingName ? { [bindingName]: () => {} } : {}),
    };
    sandbox.globalThis = sandbox;
    const context = vm.createContext(sandbox);
    vm.runInContext(`(${installPagePermissionShim})(${JSON.stringify(bindingName)}, ${JSON.stringify(slotName)})`, context);
    return context;
  };

  // In blockedOnly mode (bindingName === null, used on OOPIFs), publicKey requests must reject promptly instead of hanging forever.
  const blockedCtx = makeContext(null, 'test.blockedOnlySlot');
  const passkeyOutcome = await Promise.race([
    vm.runInContext('credentials.get({ publicKey: { challenge: new Uint8Array(4) } })', blockedCtx)
      .then(() => 'resolved', err => err?.name ?? 'rejected'),
    new Promise(resolve => setTimeout(() => resolve('hung'), 100)),
  ]);
  assert.equal(passkeyOutcome, 'NotAllowedError', 'blocked-only shim must reject passkey requests promptly');

  // Blocked permissions stay denied and must not emit spurious change events when an external update attempts to set granted.
  const fullCtx = makeContext('__permBind', 'test.fullPermSlot');
  const changes = await vm.runInContext(`(async () => {
    let count = 0;
    const status = await permissions.query({ name: 'camera' });
    status.addEventListener('change', () => { count++; });
    globalThis[Symbol.for('test.fullPermSlot')](null, 'granted', 'camera');
    return { count, state: status.state };
  })()`, fullCtx);
  assert.equal(changes.count, 0);
  assert.equal(changes.state, 'denied');
});
