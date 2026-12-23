import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { SOURCE_PREFIX, SOURCE_SUFFIX } from '../../../packages/app-view-host/bundle.mjs';
import { TRUSTED_HOST_CSP } from '../../../packages/app-view-host/document.mjs';
import { packView } from '../../../packages/app-view-host/pack.mjs';
import { buildHostHtml, hostPolicyOf } from '../../../packages/app-view-host/test/host-document.mjs';

// The packed Mail in the real App host in Chrome, behind the bridge the Chariox screen puts around an App.
// Only Mail's backend is a stand-in: `window.answers` by method, every call is kept in `window.calls`.
const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
const hostRoot = join(repoRoot, 'packages/app-view-host');
const screen = join(repoRoot, 'packages/ui-shell');
const chromePath = [process.env.CHARIOX_TEST_CHROME, '/opt/google/chrome/chrome', '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser']
  .filter(Boolean)
  .find(existsSync);
export const inChrome = { skip: chromePath ? false : 'Chrome is not installed' };

export async function startPackedMail(message = {}, { accounts, identitiesByAccount } = {}) {
  if (!chromePath) return null;
  const workDir = await mkdtemp(join(tmpdir(), 'mail-host-'));
  execFileSync(process.execPath, [join(repoRoot, 'scripts/pack-builtin-mail.mjs'), '--bundle-only', '--stage-out', join(workDir, 'stage')], { stdio: 'pipe' });
  const encoded = await readFile(join(workDir, 'stage/ui/index.html'), 'utf8');
  const source = JSON.parse(Buffer.from(encoded.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64').toString('utf8'));
  const packed = await packView(
    { schema: 'chariox.app.v2', appContractVersion: 2, publisher: { id: 'com.chariox', keyId: 'builtin-1' }, ui: { entry: 'ui/index.html' } },
    source,
    await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']),
  );
  const ofScreen = createRequire(join(screen, 'package.json'));
  const bridge = await ofScreen('esbuild').build({
    stdin: { resolveDir: join(screen, 'src/terminal-os/programs'), contents: "export { createAppChromeBridge } from './app-view-chrome-bridge.ts'; export { openAppLink } from './app-view-link.ts'; export { createAppFileSaver } from './app-view-save-file.ts'; export { saveBlob } from './files/save-blob.ts'" },
    bundle: true, format: 'esm', write: false, logLevel: 'error',
    plugins: [{
      name: 'sources',
      setup(build) {
        // The bridge shares a file with the loader of Apps, whose machine link this page does not have.
        build.onResolve({ filter: /^@chariox\/terminal-domain$/ }, ({ path }) => ({ path, namespace: 'unused' }));
        build.onLoad({ filter: /.*/, namespace: 'unused' }, () => ({ contents: 'export const refusedByKernel = () => null;' }));
      },
    }],
  });
  const hostHtml = await buildHostHtml(TRUSTED_HOST_CSP);
  const files = {
    '/': ['text/html', page(packed, message, accounts, identitiesByAccount)],
    '/bridge.mjs': ['text/javascript', bridge.outputFiles[0].text],
    '/assets/app-view-host/host.html': ['text/html', hostHtml],
    '/assets/app-view-host/client.mjs': ['text/javascript', await readFile(join(hostRoot, 'client.mjs'), 'utf8')],
    '/assets/app-view-host/call-bridge.mjs': ['text/javascript', await readFile(join(hostRoot, 'call-bridge.mjs'), 'utf8')],
  };
  const server = createServer((req, res) => {
    const file = files[new URL(req.url, 'http://127.0.0.1').pathname];
    if (!file) return res.writeHead(404).end();
    res.setHeader('Content-Type', file[0]);
    if (file[1] === hostHtml) res.setHeader('Content-Security-Policy', `${hostPolicyOf(hostHtml)}; frame-ancestors 'self'`);
    res.end(file[1]);
  });
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  const browser = await ofScreen('playwright-core').chromium.launch({ headless: true, executablePath: chromePath, args: ['--no-sandbox', '--disable-dev-shm-usage'] });
  return {
    async open(t, { width = 1280, older = false, touch = false, prepare = null } = {}) {
      const context = await browser.newContext({ viewport: { width, height: 760 }, hasTouch: touch });
      t.after(() => context.close());
      // Nothing leaves this machine: every other address answers here, empty.
      await context.route((address) => address.hostname !== '127.0.0.1', (route) => route.fulfill({ contentType: 'text/html', body: 'elsewhere' }));
      const outer = await context.newPage();
      const prepared = await prepare?.(outer);
      await outer.goto(`http://127.0.0.1:${server.address().port}/${older ? '?older' : ''}`);
      let mail = null;
      for (let tries = 0; !mail && tries < 200; tries += 1) {
        for (const frame of outer.frames()) {
          if (await frame.evaluate(() => Boolean(document.getElementById('mail-root') && document.querySelector('.msg-row'))).catch(() => false)) mail = frame;
        }
        if (!mail) await outer.waitForTimeout(50);
      }
      if (!mail) throw new Error('Mail did not open in the App host');
      const question = mail.locator('#action-modal:not(.hidden)');
      return {
        page: outer,
        prepared,
        context,
        mail,
        question,
        calls: (method) => outer.evaluate((name) => window.calls.filter(([called]) => called === name).map(([, input]) => input), method),
        asked: () => question.waitFor({ timeout: 2000 }).then(() => question.innerText(), () => { throw new Error('Mail asked nothing'); }),
        yes: () => mail.click('#btn-action-confirm', { timeout: 2000 }),
        no: () => mail.click('#btn-action-cancel', { timeout: 2000 }),
      };
    },
    async stop() {
      await browser.close();
      server.closeAllConnections();
      server.close();
      await rm(workDir, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
    },
  };
}

const ALICE = { id: 'acc-1', email: 'alice@example.com', displayName: 'Alice', color: '#2563eb', status: 'connected', authKind: 'password' };

function page(packed, message, accounts = [ALICE], identitiesByAccount = {}) {
  const shown = {
    id: 'm-1', accountId: 'acc-1', threadId: 't-1', folder: 'INBOX', subject: 'Your account', snippet: 'Please sign in',
    from: { name: 'Bob', address: 'bob@example.com' }, to: [{ name: 'Alice', address: 'alice@example.com' }],
    dateMs: Date.now(), unread: false, starred: false, hasAttachments: false, attachments: [], labels: [], textBody: 'Please sign in', blockedRemoteImages: 0, ...message,
  };
  const json = (value) => JSON.stringify(value).replaceAll('<', '\\u003c');
  return `<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width"><link rel="icon" href="data:,">
<style>html,body,#mount{margin:0;width:100vw;height:100vh}</style>
<body><div id="mount"></div><script type="module">
import { mountAppView } from '/assets/app-view-host/client.mjs';
import { createAppChromeBridge, createAppFileSaver, openAppLink, saveBlob } from '/bridge.mjs';
const packed = ${json(packed)}, message = ${json(shown)};
const identitiesByAccount = ${json(identitiesByAccount)};
let accounts = ${json(accounts)};
window.calls = [];
window.refuse = null;
window.answers = {
  view_state: () => ({ revision: 1, accounts, identitiesByAccount, folders: [{ name: 'INBOX', path: 'INBOX', role: 'inbox', unreadCount: 0, totalCount: 1, accountId: 'acc-1' }], messages: [message], outboxPending: [], drafts: [], labels: [] }),
  view_changes: () => ({ latest: 1, dropped: false, changes: [] }),
  mail_preferences: () => ({ preferences: { theme: 'light', density: 'comfortable', previewLines: 2, confirmDelete: true }, remoteImageAllowlist: [], identities: [], accountAppearance: {} }),
  mail_search: () => ({ messages: [message], total: 1 }),
  mail_read: () => ({ threadId: 't-1', messages: [message] }),
  mail_activity_log: () => ({ entries: [] }),
  mail_rules_list: () => ({ rules: [] }),
  mail_send_permission_status: () => ({ accounts: [] }),
  mail_delete: () => ({ moved: 1 }),
  mail_account_remove: () => { accounts = []; return { removed: true }; },
  // What the machine answers when no screen opens the link itself: an offer.
  'host.open_link': () => ({ operationId: 'host-action-1', state: 'pending', expiresAtMs: Date.now() + 300000 }),
};
const bridge = createAppChromeBridge({
  onSetFooter: () => {}, onSetAgentPane: () => {},
  onPrepareReady: (input) => { window.calls.push(['chariox.view.prepareReady', input]); },
  ...(new URLSearchParams(location.search).has('older') ? {} : { onOpenLink: (input) => openAppLink(input, document, null), onSaveFile: createAppFileSaver(document, saveBlob) }),
});
window.shown = mountAppView(document.getElementById('mount'), {
  hostUrl: '/assets/app-view-host/host.html', bundle: packed.bundle, trust: packed.trust, allowedOrigins: [],
  call: bridge.wrapCall(async (method, input) => {
    window.calls.push([method, input]);
    if (window.refuse === method) throw new Error('The machine is busy');
    if (window.kept && method === 'view_state') await new Promise((done) => setTimeout(done, 300));
    return window.answers[method]?.(input) ?? { ok: true };
  }),
});
// An open message that came over an update is there before the accounts are.
if (window.kept) void window.shown.restoreHandoff(window.kept);
</script></body>`;
}
