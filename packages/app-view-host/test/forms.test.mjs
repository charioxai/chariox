// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import test from 'node:test';
import { chromium } from 'playwright-core';
import { HOST_CSP, TRUSTED_HOST_CSP, renderAppDocument } from '../document.mjs';
import { packView } from '../pack.mjs';
import { buildHostHtml, hostPolicyOf } from './host-document.mjs';

const source = {
  schema: 'chariox.app-view-source.v1', rootId: 'app', style: '',
  script: `
    const root = document.getElementById('app');
    root.innerHTML = '<form><input name="food" required><button>Save</button></form><output></output>';
    const form = root.querySelector('form');
    form.addEventListener('submit', event => {
      if (form.hasAttribute('action')) return;
      event.preventDefault();
      root.querySelector('output').textContent += new FormData(form).get('food') + ' ';
    });
  `,
};

function checkPolicy(policy) {
  assert.deepEqual(policy.split(';').map(s => s.trim()).filter(s => /^form-action\b/.test(s)), ["form-action 'none'"]);
}

test('both App hosts and both script delivery modes forbid form destinations in the document itself', async () => {
  for (const [policy, origins] of [[HOST_CSP, []], [TRUSTED_HOST_CSP, ['https://example.test']]]) {
    checkPolicy(hostPolicyOf(await buildHostHtml(policy)));
    for (const deliverScriptViaPort of [false, true]) {
      const html = await renderAppDocument(source, origins, null, { deliverScriptViaPort });
      checkPolicy(hostPolicyOf(html));
      assert.ok(html.indexOf('form-action') < html.indexOf('<script>'));
    }
  }
});

async function listen(t, handler) {
  const server = createServer(handler);
  await new Promise((resolve, reject) => server.once('error', reject).listen(0, '127.0.0.1', resolve));
  t.after(() => new Promise(resolve => {
    server.close(resolve);
    server.closeAllConnections();
  }));
  return 'http://127.0.0.1:' + server.address().port;
}

test('App forms handle Enter and Save locally without sending data or navigating', async t => {
  const executablePath = process.env.CHARIOX_TEST_CHROME;
  const linuxRunner = process.env.GITHUB_ACTIONS === 'true' && process.platform === 'linux';
  if (!executablePath && !linuxRunner) return t.skip('Set CHARIOX_TEST_CHROME to run the Chromium drill');
  const received = [];
  const destination = await listen(t, (req, res) => {
    received.push(req.method);
    res.end('unexpected submission');
  });
  const packed = await packView({
    schema: 'chariox.app.v2', appContractVersion: 3,
    publisher: { id: 'com.chariox.test', keyId: 'k1' },
    ui: { entry: 'ui/index.html', windowMode: 'single' },
  }, source, await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']));
  const modules = new Map();
  for (const name of ['client.mjs', 'call-bridge.mjs']) {
    modules.set('/' + name, await readFile(new URL('../' + name, import.meta.url)));
  }
  const hosts = new Map([
    ['/host.html', await buildHostHtml(HOST_CSP)],
    ['/trusted-host.html', await buildHostHtml(TRUSTED_HOST_CSP)],
  ]);
  const base = await listen(t, (req, res) => {
    if (modules.has(req.url)) {
      res.setHeader('Content-Type', 'text/javascript');
      return res.end(modules.get(req.url));
    }
    res.setHeader('Content-Type', 'text/html');
    if (hosts.has(req.url)) {
      const html = hosts.get(req.url);
      if (req.url === '/host.html') res.setHeader('Content-Security-Policy', hostPolicyOf(html));
      return res.end(html);
    }
    res.end('<!doctype html><div id="mount" style="height:300px"></div>');
  });
  const browser = await chromium.launch(executablePath ? { executablePath } : { channel: 'chrome' });
  t.after(() => browser.close());
  for (const [hostUrl, width] of [['/host.html', 1440], ['/trusted-host.html', 390]]) {
    const page = await browser.newPage({ viewport: { width, height: 800 } });
    page.setDefaultTimeout(5000);
    await page.goto(base);
    await page.evaluate(async ({ hostUrl, packed }) => {
      const { mountAppView } = await import('/client.mjs');
      await mountAppView(document.getElementById('mount'), {
        ...packed, hostUrl, call: async () => ({}),
        allowedOrigins: hostUrl === '/trusted-host.html' ? ['https://example.test'] : undefined,
      }).ready;
    }, { hostUrl, packed });
    const app = page.frameLocator('iframe[title="App host"]').frameLocator('iframe[title="App"]');
    const field = app.locator('input');
    const save = app.getByRole('button', { name: 'Save' });
    await save.click();
    assert.equal(await app.locator('output').textContent(), '', 'required fields still validate');
    await field.fill('Apple');
    await field.press('Enter');
    assert.equal(await app.locator('output').textContent(), 'Apple ', 'Enter submits once');
    await field.fill('Pear');
    await save.evaluate(el => el.addEventListener('click', event => event.preventDefault(), { once: true }));
    await save.click();
    assert.equal(await app.locator('output').textContent(), 'Apple ', 'cancelled clicks do not submit');
    await save.click();
    assert.equal(await app.locator('output').textContent(), 'Apple Pear ', 'button submits once');

    await app.locator('form').evaluate(el => {
      const field = document.createElement('input');
      field.name = 'food';
      const other = document.createElement('form');
      other.append(field);
      other.onsubmit = event => {
        event.preventDefault();
        field.value = event.submitter === null ? 'submitted' : 'unexpected button';
      };
      el.after(other);
    });
    const single = app.locator('form + form input');
    await single.press('Enter');
    assert.equal(await single.inputValue(), 'submitted', 'single field without a button');
    await single.evaluate(el => el.form.remove());

    const changes = [];
    page.context().on('page', () => changes.push('new page'));
    page.on('framenavigated', frame => changes.push('navigation to ' + frame.url().split(':')[0]));
    page.on('framedetached', () => changes.push('detached frame'));
    for (const method of ['GET', 'POST']) {
      for (const target of ['_self', '_blank', '_top']) {
        const form = app.locator('form');
        await form.evaluate((el, attrs) => { Object.assign(el, attrs); }, { method, target, action: destination });
        for (const action of ['button', 'submit', 'requestSubmit']) {
          if (action === 'button') await save.click();
          else await form.evaluate((el, action) => el[action](), action);
          // Let Chromium finish a scheduled navigation before attempting the next submission.
          await page.waitForTimeout(100);
          const step = [hostUrl, method, target, action].join(' ');
          assert.deepEqual({ received, changes }, { received: [], changes: [] }, step);
          assert.equal(await form.count(), 1, step);
        }
      }
    }
    await page.waitForTimeout(200);
    assert.deepEqual(received, []);
    assert.deepEqual(changes, []);
    assert.equal(await app.locator('output').textContent(), 'Apple Pear ');
    await page.close();
  }
});
