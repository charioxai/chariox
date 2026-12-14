// MP-08/MP-09/MP-10/MP-11 Row 1131: real Chromium WebAuthn passkey requests surface as a
// cancelable Browser card with no invisible native dialog, and cancelling lets the page's
// fallback controls ("Try another way") work immediately.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, rm } from 'node:fs/promises';
import path from 'node:path';
import { KernelBrowserHost } from './kernel-browser-host.mjs';

const root = process.env.CHARIOX_MDACCESS_DRILL_ROOT;
assert(root, 'explicit disposable drill root required');
const delay = ms => new Promise(r => setTimeout(r, ms));

const pageHtml = `<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Sign in</title></head>
<body>
  <h1>Verifying it's you</h1>
  <p id="prompt-state">Complete sign-in using your passkey</p>
  <button id="start-get" type="button">Use passkey</button>
  <button id="start-create" type="button">Create passkey</button>
  <button id="try-another-way" type="button">Try another way</button>
  <script>
    window.__events = [];
    window.__inFlight = false;
    window.__lastError = null;
    window.__startPasskeyGet = (opts = {}) => {
      window.__ac = new AbortController();
      window.__inFlight = true;
      window.__lastError = null;
      document.getElementById('prompt-state').textContent = 'Waiting for passkey...';
      return navigator.credentials.get({
        mediation: opts.mediation,
        signal: opts.signal ?? window.__ac.signal,
        publicKey: {
          challenge: new Uint8Array(32),
          rpId: location.hostname,
          allowCredentials: [{ type: 'public-key', id: new Uint8Array(16) }],
          userVerification: 'preferred',
          timeout: 60000,
        },
      }).then(
        cred => { window.__inFlight = false; window.__events.push('resolved:' + Boolean(cred)); },
        err => {
          window.__inFlight = false;
          window.__lastError = { name: err?.name, message: err?.message };
          window.__events.push('error:' + err?.name);
          document.getElementById('prompt-state').textContent = 'Passkey cancelled';
        },
      );
    };
    window.__startPasskeyCreate = () => {
      window.__ac = new AbortController();
      window.__inFlight = true;
      window.__lastError = null;
      return navigator.credentials.create({
        signal: window.__ac.signal,
        publicKey: {
          challenge: new Uint8Array(32),
          rp: { name: 'Sign in', id: location.hostname },
          user: { id: new Uint8Array(16), name: 'person@example.test', displayName: 'Person' },
          pubKeyCredParams: [{ type: 'public-key', alg: -7 }],
          timeout: 60000,
        },
      }).then(
        () => { window.__inFlight = false; window.__events.push('created'); },
        err => {
          window.__inFlight = false;
          window.__lastError = { name: err?.name, message: err?.message };
          window.__events.push('create-error:' + err?.name);
        },
      );
    };
    document.getElementById('start-get').addEventListener('click', () => { void window.__startPasskeyGet(); });
    document.getElementById('start-create').addEventListener('click', () => { void window.__startPasskeyCreate(); });
    document.getElementById('try-another-way').addEventListener('click', () => {
      if (window.__inFlight) return;
      window.__events.push('try-another-way');
      document.getElementById('prompt-state').textContent = 'Choose how you want to sign in';
    });
  </script>
</body>
</html>`;

test('Row 1131: Google-style passkey challenge surfaces a Browser card and Cancel restores Try another way', { timeout: 90000 }, async () => {
  const home = await mkdtemp(path.join(root, 'passkey-'));
  const host = new KernelBrowserHost(home, { appStorageRoot: path.join(home, 'apps') });
  const server = createServer((_req, res) => {
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end(pageHtml);
  });
  try {
    await new Promise(r => server.listen(0, '127.0.0.1', r));
    const url = `http://localhost:${server.address().port}/`;
    const opened = await host.request({ op: 'open', url });
    const tab = host.tabs.get(opened.tabs[0].tab_id);
    const { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
    const evaluate = async expression => {
      const response = await connection.send('Runtime.evaluate', { expression, returnByValue: true, userGesture: true, awaitPromise: true }, sessionId);
      assert.ok(!response.exceptionDetails, `fixture evaluation threw: ${JSON.stringify(response.exceptionDetails)}`);
      return response.result?.value;
    };
    const waitForPasskeyCard = async () => {
      for (let i = 0; i < 80; i++) {
        const state = await host.request({ op: 'state' });
        const dialog = state.dialogs?.find(d => d.kind === 'permission' && d.message === 'passkey');
        if (dialog) return dialog;
        await delay(25);
      }
      assert.fail('passkey request did not surface a Browser dialog in shared state');
    };
    const answer = (d, action) => host.request({
      op: 'dialog',
      tab_id: d.tab_id,
      generation: d.generation,
      document_id: d.document_id,
      dialog_id: d.dialog_id,
      action,
    });

    // Wrappers stay indistinguishable from native Chromium CredentialsContainer methods.
    const shape = await evaluate(`(() => {
      const g = Object.getOwnPropertyDescriptor(CredentialsContainer.prototype, 'get');
      const c = Object.getOwnPropertyDescriptor(CredentialsContainer.prototype, 'create');
      let getConstructible = false;
      try { new navigator.credentials.get(); getConstructible = true; } catch {}
      return {
        getStr: Function.prototype.toString.call(navigator.credentials.get),
        createStr: Function.prototype.toString.call(navigator.credentials.create),
        getName: g.value.name,
        getLength: g.value.length,
        createName: c.value.name,
        createLength: c.value.length,
        ownOnInstance: Object.hasOwn(navigator.credentials, 'get'),
        getConstructible,
      };
    })()`);
    assert.equal(shape.getStr, 'function get() { [native code] }');
    assert.equal(shape.createStr, 'function create() { [native code] }');
    assert.equal(shape.getName, 'get');
    assert.equal(shape.getLength, 0);
    assert.equal(shape.createName, 'create');
    assert.equal(shape.createLength, 0);
    assert.equal(shape.ownOnInstance, false);
    assert.equal(shape.getConstructible, false);

    // 1) Conditional mediation (autofill) must NOT open a blocking passkey card.
    await evaluate('void window.__startPasskeyGet({ mediation: "conditional" }); undefined');
    await delay(200);
    assert.deepEqual((await host.request({ op: 'state' })).dialogs, []);
    await evaluate('window.__ac.abort(); undefined');
    await delay(100);

    // 2) Modal Google-style passkey challenge surfaces the shared passkey Browser dialog.
    await evaluate('document.getElementById("start-get").click(); undefined');
    const card = await waitForPasskeyCard();
    assert.equal(card.kind, 'permission');
    assert.equal(card.message, 'passkey');
    assert.equal(card.origin, new URL(url).origin);

    // Accept is refused for a cancel-only passkey card and leaves the card pending.
    await assert.rejects(answer(card, 'accept'), { code: 'browser_dialog_invalid' });
    assert.equal((await host.request({ op: 'state' })).dialogs.length, 1);

    // Clicking Cancel dismisses the card and rejects the page's promise with NotAllowedError.
    await answer(card, 'dismiss');
    assert.deepEqual((await host.request({ op: 'state' })).dialogs, []);
    for (let i = 0; i < 60 && (await evaluate('window.__inFlight')) !== false; i++) await delay(20);
    assert.equal(await evaluate('window.__lastError?.name'), 'NotAllowedError');

    // Now clicking "Try another way" through real browser input works immediately.
    const rect = await evaluate('(() => { const r = document.getElementById("try-another-way").getBoundingClientRect(); return { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) }; })()');
    await host.request({ op: 'input', tab_id: tab.tab_id, generation: opened.generation, input: { kind: 'click', x: rect.x, y: rect.y } });
    for (let i = 0; i < 40 && (await evaluate('document.getElementById("prompt-state").textContent')) !== 'Choose how you want to sign in'; i++) await delay(25);
    assert.equal(await evaluate('document.getElementById("prompt-state").textContent'), 'Choose how you want to sign in');

    // 3) Retrying passkey creation (create()) surfaces a fresh dialog (no origin caching) and AbortSignal closes it.
    await evaluate('document.getElementById("start-create").click(); undefined');
    const createCard = await waitForPasskeyCard();
    assert.equal(createCard.kind, 'permission');
    assert.equal(createCard.message, 'passkey');
    await evaluate('window.__ac.abort(); undefined');
    for (let i = 0; i < 60 && (await host.request({ op: 'state' })).dialogs.length > 0; i++) await delay(25);
    assert.deepEqual((await host.request({ op: 'state' })).dialogs, []);
    assert.equal(await evaluate('window.__lastError?.name'), 'AbortError');
  } finally {
    await host.stop();
    await new Promise(r => server.close(r));
    await rm(home, { recursive: true, force: true });
  }
});
