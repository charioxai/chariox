import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { SOURCE_PREFIX, SOURCE_SUFFIX } from '../../../packages/app-view-host/bundle.mjs';
import { TRUSTED_HOST_CSP } from '../../../packages/app-view-host/document.mjs';
import { packView } from '../../../packages/app-view-host/pack.mjs';
import { buildHostHtml, hostPolicyOf } from '../../../packages/app-view-host/test/host-document.mjs';

// The packed Mail in the real App host. Its sandbox has no `allow-modals`, so confirm(), alert() and
// prompt() return at once without showing anything: whatever Mail asks, it must ask in its own page.
const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
const hostRoot = join(repoRoot, 'packages/app-view-host');
const chromePath = [process.env.CHARIOX_TEST_CHROME, '/opt/google/chrome/chrome', '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser']
  .filter(Boolean)
  .find(existsSync);
const options = { skip: chromePath ? false : 'Chrome is not installed' };

const DISGUISED = 'https://login.example.net/session';
let workDir, server, browser, url;

before(async () => {
  if (!chromePath) return;
  workDir = await mkdtemp(join(tmpdir(), 'mail-asks-'));
  execFileSync(process.execPath, [join(repoRoot, 'scripts/pack-builtin-mail.mjs'), '--bundle-only', '--stage-out', join(workDir, 'stage')], { stdio: 'pipe' });
  const encoded = await readFile(join(workDir, 'stage/ui/index.html'), 'utf8');
  const source = JSON.parse(Buffer.from(encoded.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64').toString('utf8'));
  const packed = await packView(
    { schema: 'chariox.app.v2', appContractVersion: 2, publisher: { id: 'com.chariox', keyId: 'builtin-1' }, ui: { entry: 'ui/index.html' } },
    source,
    await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']),
  );
  const hostHtml = await buildHostHtml(TRUSTED_HOST_CSP);
  const files = {
    '/': ['text/html', harness(packed)],
    '/assets/app-view-host/host.html': ['text/html', hostHtml],
    '/assets/app-view-host/client.mjs': ['text/javascript', await readFile(join(hostRoot, 'client.mjs'), 'utf8')],
    '/assets/app-view-host/call-bridge.mjs': ['text/javascript', await readFile(join(hostRoot, 'call-bridge.mjs'), 'utf8')],
  };
  server = createServer((req, res) => {
    const file = files[new URL(req.url, 'http://127.0.0.1').pathname];
    if (!file) return res.writeHead(404).end();
    res.setHeader('Content-Type', file[0]);
    if (file[1] === hostHtml) res.setHeader('Content-Security-Policy', `${hostPolicyOf(hostHtml)}; frame-ancestors 'self'`);
    res.end(file[1]);
  });
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  url = `http://127.0.0.1:${server.address().port}/`;
  const { chromium } = createRequire(join(repoRoot, 'packages/ui-shell/package.json'))('playwright-core');
  browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ['--no-sandbox', '--disable-dev-shm-usage'] });
});

after(async () => {
  await browser?.close();
  server?.closeAllConnections();
  server?.close();
  if (workDir) await rm(workDir, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
});

function harness(packed) {
  const message = {
    id: 'm-1', accountId: 'acc-1', threadId: 't-1', folder: 'INBOX', subject: 'Your account', snippet: 'Please sign in',
    from: { name: 'Bob', address: 'bob@example.com' }, to: [{ name: 'Alice', address: 'alice@example.com' }],
    dateMs: Date.now(), unread: false, starred: false, hasAttachments: false, attachments: [], labels: [], textBody: 'Please sign in',
    sanitizedHtmlExcerpt: `<p>Sign in at <a href="${DISGUISED}">https://bank.example.com</a>.</p>`, blockedRemoteImages: 0,
  };
  return `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,">
<style>html,body,#mount{margin:0;width:100vw;height:100vh}</style>
<body><div id="mount"></div><script type="module">
import { mountAppView } from '/assets/app-view-host/client.mjs';
const packed = ${JSON.stringify(packed)}, message = ${JSON.stringify(message)};
let accounts = [{ id: 'acc-1', email: 'alice@example.com', displayName: 'Alice', color: '#2563eb', status: 'connected', authKind: 'password' }];
window.calls = [];
window.refuse = null;
const answers = {
  view_state: () => ({ revision: 1, accounts, folders: [{ name: 'INBOX', path: 'INBOX', role: 'inbox', unreadCount: 0, totalCount: 1, accountId: 'acc-1' }], messages: [message], outboxPending: [], drafts: [], labels: [] }),
  view_changes: () => ({ latest: 1, dropped: false, changes: [] }),
  mail_preferences: () => ({ preferences: { theme: 'light', density: 'comfortable', previewLines: 2, confirmDelete: true }, remoteImageAllowlist: [], identities: [], accountAppearance: {} }),
  mail_search: () => ({ messages: [message], total: 1 }),
  mail_read: () => ({ threadId: 't-1', messages: [message] }),
  mail_activity_log: () => ({ entries: [] }),
  mail_rules_list: () => ({ rules: [] }),
  mail_send_permission_status: () => ({ accounts: [] }),
  mail_delete: () => ({ moved: 1 }),
  mail_account_remove: () => { accounts = []; return { removed: true }; },
};
const view = mountAppView(document.getElementById('mount'), {
  hostUrl: '/assets/app-view-host/host.html', bundle: packed.bundle, trust: packed.trust, allowedOrigins: [],
  call: async (method, input) => {
    window.calls.push([method, input]);
    if (window.refuse === method) throw new Error('The machine is busy');
    return answers[method]?.(input) ?? { ok: true };
  },
});
</script></body>`;
}

async function openMail(t, width = 1280) {
  const page = await browser.newPage({ viewport: { width, height: 760 } });
  t.after(() => page.close());
  await page.goto(url);
  let mail = null;
  for (let tries = 0; !mail && tries < 100; tries += 1) {
    for (const frame of page.frames()) {
      if (await frame.evaluate(() => Boolean(document.getElementById('mail-root') && document.querySelector('.msg-row'))).catch(() => false)) mail = frame;
    }
    if (!mail) await page.waitForTimeout(50);
  }
  assert.ok(mail, 'Mail did not open in the App host');
  return {
    page,
    mail,
    calls: (method) => page.evaluate((name) => window.calls.filter(([called]) => called === name).map(([, input]) => input), method),
    question: mail.locator('#action-modal:not(.hidden)'),
    yes: () => mail.click('#btn-action-confirm', { timeout: 2000 }),
    no: () => mail.click('#btn-action-cancel', { timeout: 2000 }),
  };
}

const asked = (question) => question.waitFor({ timeout: 2000 }).then(() => question.innerText(), () => assert.fail('Mail asked nothing'));

test('removing an account asks first, removes it on yes and keeps it on no', options, async (t) => {
  const { page, mail, calls, question, yes, no } = await openMail(t);
  await mail.click('#btn-settings');
  await mail.click('[data-settings-tab="accounts"]');
  const remove = mail.getByRole('button', { name: 'Remove account' }).first();
  await remove.click();
  assert.match(await asked(question), /Remove alice@example\.com\?/);
  await no();
  assert.deepEqual(await calls('mail_account_remove'), []);

  await remove.click();
  await asked(question);
  await page.keyboard.press('Escape');
  assert.equal(await question.count(), 0, 'Escape answers the question with no');
  assert.equal(await mail.locator('#settings-modal:not(.hidden)').count(), 1, 'and leaves the settings open');

  await page.evaluate(() => { window.refuse = 'mail_account_remove'; });
  await remove.click();
  await asked(question);
  await yes();
  assert.match(await asked(question), /was not removed[\s\S]*did not complete/, 'a removal that fails says so');
  await yes();

  await page.evaluate(() => { window.refuse = null; window.calls.length = 0; });
  await remove.click();
  await asked(question);
  await yes();
  await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_account_remove'));
  assert.deepEqual(await calls('mail_account_remove'), [{ accountId: 'acc-1' }]);
  await remove.waitFor({ state: 'detached', timeout: 2000 });
});

test('deleting asks first when the person wants to be asked', options, async (t) => {
  const { page, mail, calls, question, yes, no } = await openMail(t);
  await mail.click('.msg-row');
  await mail.locator('.reader-links-bar').waitFor();
  await page.keyboard.press('#');
  assert.match(await asked(question), /Move 1 message to Trash\?/);
  await no();
  assert.deepEqual(await calls('mail_delete'), []);
  await page.keyboard.press('#');
  await asked(question);
  await yes();
  await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_delete'));
  assert.deepEqual(await calls('mail_delete'), [{ messageIds: ['m-1'] }]);
});

test('a link whose text names another address asks before it opens', options, async (t) => {
  const { mail, question, yes, no } = await openMail(t);
  await mail.click('.msg-row');
  const link = mail.locator('.reader-links-bar button').first();
  await link.click();
  const text = await asked(question);
  assert.match(text, /https:\/\/bank\.example\.com/);
  assert.match(text, /login\.example\.net/);
  await no();
  assert.equal(await mail.locator('#toast-bar:not(.hidden)').count(), 0);
  await link.click();
  await asked(question);
  await yes();
  // This host opens no links, so Mail shows the address it would have opened.
  await mail.locator('#toast-text', { hasText: DISGUISED }).waitFor({ timeout: 2000 });
});

test('a link can be added to a message in rich text', options, async (t) => {
  const { page, mail, question, yes } = await openMail(t);
  await mail.click('#btn-compose');
  if (await mail.locator('#cmp-format-bar.hidden').count()) await mail.click('#btn-compose-mode');
  const editor = mail.locator('#cmp-html-editor');
  await editor.click();
  await page.keyboard.type('our plan');
  await page.keyboard.press('Shift+Home');
  await mail.click('[data-cmd="createLink"]');
  await asked(question);
  await question.locator('input').fill('plan.example.com');
  await yes();
  assert.match(await question.innerText(), /https:\/\//, 'an address that cannot be a link says what is missing');
  await question.locator('input').fill('https://plan.example.com/a');
  await page.keyboard.press('Enter');
  assert.equal(await question.count(), 0);
  assert.equal(await editor.locator('a[href="https://plan.example.com/a"]').innerText(), 'our plan');

  await editor.click();
  await page.keyboard.press('End');
  await mail.click('[data-cmd="createLink"]');
  await question.locator('input').fill('https://second.example.com/');
  await yes();
  assert.equal(await editor.locator('a[href="https://second.example.com/"]').innerText(), 'https://second.example.com/', 'with nothing selected the address itself becomes the link');
});

test('a settings file that cannot be read says so', options, async (t) => {
  const { mail, question, yes } = await openMail(t);
  await mail.click('#btn-settings');
  for (const tab of await mail.locator('[data-settings-tab]').all()) {
    await tab.click();
    if (await mail.locator('.settings-panel:visible input[type=file], [id^=settings-panel]:visible input[type=file]').count()) break;
  }
  const file = mail.locator('#settings-modal input[accept*=json]');
  for (const body of ['{ broken', 'null']) {
    await file.setInputFiles({ name: 'settings.json', mimeType: 'application/json', buffer: Buffer.from(body) });
    assert.match(await asked(question), /not imported/);
    await yes();
    assert.equal(await question.count(), 0);
  }
});
