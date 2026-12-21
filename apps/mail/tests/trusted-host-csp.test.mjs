import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { SOURCE_PREFIX, SOURCE_SUFFIX } from '../../../packages/app-view-host/bundle.mjs';
import { TRUSTED_HOST_CSP } from '../../../packages/app-view-host/document.mjs';
import { packView } from '../../../packages/app-view-host/pack.mjs';
import { buildHostHtml, hostPolicyOf } from '../../../packages/app-view-host/test/host-document.mjs';

const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
const pkgRoot = join(repoRoot, 'packages/app-view-host');
const chromePath = [
  process.env.CHARIOX_TEST_CHROME,
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  '/opt/google/chrome/chrome',
  '/usr/bin/google-chrome',
  '/usr/bin/chromium',
  '/usr/bin/chromium-browser',
].filter(Boolean).find(existsSync);

async function listen(server) {
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  return server.address().port;
}

const stop = (server) => new Promise((resolve) => {
  server.closeAllConnections?.();
  server.close(resolve);
});

async function connectCdp(wsUrl) {
  const ws = new WebSocket(wsUrl);
  await new Promise((resolve, reject) => {
    ws.addEventListener('open', resolve, { once: true });
    ws.addEventListener('error', reject, { once: true });
  });
  let nextId = 1;
  const pending = new Map();
  const listeners = new Set();
  ws.addEventListener('message', (event) => {
    const msg = JSON.parse(String(event.data));
    if (msg.id && pending.has(msg.id)) {
      const { resolve, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) reject(new Error(msg.error.message || JSON.stringify(msg.error)));
      else resolve(msg.result);
    } else {
      for (const fn of listeners) fn(msg);
    }
  });
  const send = (method, params = {}, sessionId = undefined) => new Promise((resolve, reject) => {
    const id = nextId++;
    pending.set(id, { resolve, reject });
    const frame = sessionId ? { id, method, params, sessionId } : { id, method, params };
    ws.send(JSON.stringify(frame));
  });
  return {
    send,
    onEvent: (fn) => listeners.add(fn),
    close: () => { try { ws.close(); } catch {} },
  };
}

async function waitForDevToolsEndpoint(chrome, stderrBuf) {
  const deadline = Date.now() + 15000;
  while (Date.now() < deadline) {
    const match = stderrBuf.text.match(/DevTools listening on (ws:\/\/[^\s]+)/);
    if (match) return match[1];
    if (chrome.exitCode !== null) {
      throw new Error(`Chrome exited early (${chrome.exitCode}): ${stderrBuf.text}`);
    }
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`Timed out waiting for Chrome DevTools endpoint: ${stderrBuf.text}`);
}

test('row 1051: packed Mail view renders in the trusted App host with 0 console/CSP errors in real Chromium', { skip: !chromePath }, async (t) => {
  const workDir = await mkdtemp(join(tmpdir(), 'm-'));
  const chromeTmp = join(workDir, 't');
  await mkdir(chromeTmp, { recursive: true });
  let chrome = null;
  let browserCdp = null;
  t.after(async () => {
    if (browserCdp) {
      await browserCdp.send('Browser.close').catch(() => {});
      browserCdp.close();
    }
    if (chrome && chrome.exitCode === null) {
      chrome.kill('SIGTERM');
      await Promise.race([
        new Promise((resolve) => chrome.once('exit', resolve)),
        new Promise((resolve) => setTimeout(() => {
          if (chrome.exitCode === null) chrome.kill('SIGKILL');
          resolve();
        }, 3000)),
      ]);
    }
    await rm(workDir, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
  });

  const stageDir = join(workDir, 'stage');
  execFileSync(
    process.execPath,
    [join(repoRoot, 'scripts/pack-builtin-mail.mjs'), '--bundle-only', '--stage-out', stageDir],
    { stdio: 'pipe' },
  );
  const encoded = await readFile(join(stageDir, 'ui/index.html'), 'utf8');
  assert.ok(encoded.startsWith(SOURCE_PREFIX) && encoded.endsWith(SOURCE_SUFFIX));
  const source = JSON.parse(
    Buffer.from(encoded.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64').toString('utf8'),
  );
  const keyPair = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
  const packed = await packView(
    {
      schema: 'chariox.app.v2',
      appContractVersion: 2,
      publisher: { id: 'com.chariox', keyId: 'builtin-1' },
      ui: { entry: 'ui/index.html' },
    },
    source,
    keyPair,
  );
  const hostHtml = await buildHostHtml(TRUSTED_HOST_CSP);
  const [clientSrc, bridgeSrc] = await Promise.all(
    ['client.mjs', 'call-bridge.mjs'].map((file) => readFile(join(pkgRoot, file), 'utf8')),
  );

  const now = Date.now();
  const sampleAccounts = [{
    id: 'acc-1',
    email: 'alice@example.com',
    displayName: 'Alice',
    color: '#2563eb',
    status: 'connected',
    folders: [{ name: 'INBOX', role: 'inbox', unreadCount: 1, totalCount: 1 }],
  }];
  const sampleMsg = {
    id: 'm-1',
    accountId: 'acc-1',
    threadId: 't-1',
    folder: 'INBOX',
    subject: 'Welcome to Chariox Mail',
    snippet: 'Styled HTML email in trusted App host',
    from: { name: 'Bob', address: 'bob@example.com' },
    to: [{ name: 'Alice', address: 'alice@example.com' }],
    dateMs: now,
    unread: true,
    starred: true,
    hasAttachments: true,
    attachments: [{ id: 'att-1', filename: 'report.pdf', mimeType: 'application/pdf', size: 12345 }],
    labels: ['Work'],
    textBody: 'Plain text fallback body',
    sanitizedHtmlExcerpt: [
      '<style media="print">body, p { display: none !important; }</style>',
      '<style>p#hero.card { font-weight: 700; color: rgb(255, 255, 255); background-color: rgb(10, 20, 30) !important; border-color: rgb(1, 2, 3) !important; }</style>',
      '<p id="hero" class="card" style="color: rgb(17, 34, 51); background-color: rgb(200, 200, 200); border-color: rgb(0, 128, 0) !important; letter-spacing: 1px">Hello <b>Alice</b>! Visit <a href="https://example.com">example</a>.</p>',
    ].join(''),
    blockedRemoteImages: 0,
  };

  const harness = `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,">
<style>html,body,#mount{margin:0;width:100vw;height:100vh}</style>
<body><div id="mount"></div><script type="module">
import { mountAppView } from '/assets/app-view-host/client.mjs';
const packed = ${JSON.stringify(packed)};
const accounts = ${JSON.stringify(sampleAccounts)};
const msg = ${JSON.stringify(sampleMsg)};
let changeSeq = 1;
const pendingChanges = [];
let activeComposeDraft = null;
let agentDraft = null;
window.__savedDraftCalls = [];
window.__failNextDraftSave = false;
window.__emitAgentCompose = (draft) => {
  agentDraft = draft;
  activeComposeDraft = { draftId: draft.draftId, draftVersion: draft.draftVersion };
  pendingChanges.push({
    seq: ++changeSeq,
    delta: { kind: 'open_compose', detail: { draftId: draft.draftId, draftVersion: draft.draftVersion } },
  });
};
window.__emitCloseCompose = (draftId) => {
  activeComposeDraft = null;
  pendingChanges.push({
    seq: ++changeSeq,
    delta: { kind: 'close_compose', detail: { draftId } },
  });
};
const view = mountAppView(document.getElementById('mount'), {
  hostUrl: '/assets/app-view-host/host.html',
  bundle: packed.bundle,
  trust: packed.trust,
  allowedOrigins: [],
  call: async (method, input) => {
    if (method === 'view_state') {
      return {
        revision: changeSeq,
        accounts,
        folders: [{ name: 'INBOX', role: 'inbox', unreadCount: 1, totalCount: 1, accountId: 'acc-1' }],
        messages: [msg],
        outboxPending: [],
        drafts: agentDraft ? [{ id: agentDraft.draftId, version: agentDraft.draftVersion, subject: agentDraft.subject }] : [],
        labels: ['Work'],
        activeComposeDraft,
      };
    }
    if (method === 'view_changes') {
      const since = Number(input?.since ?? 0);
      const changes = pendingChanges.filter((c) => c.seq > since);
      return { latest: changeSeq, dropped: false, changes };
    }
    if (method === 'mail_draft') {
      if (window.__failNextDraftSave) {
        throw new Error('disk full');
      }
      window.__savedDraftCalls.push(input);
      return { draftId: input?.draftId || 'draft-user-saved', draftVersion: 1 };
    }
    if (method === 'mail_draft_get') {
      if (agentDraft && input?.draftId === agentDraft.draftId) return agentDraft;
      throw Object.assign(new Error('Draft not found'), { code: 'DRAFT_NOT_FOUND' });
    }
    if (method === 'mail_preferences') return { prefs: { theme: 'light', density: 'comfortable', previewLines: 2 }, remoteImageAllowlist: [], identities: [], accountAppearance: {} };
    if (method === 'mail_search') return { messages: [msg], total: 1 };
    if (method === 'mail_read') return { threadId: msg.threadId, messages: [msg] };
    if (method === 'mail_activity_log') return { entries: [] };
    if (method === 'mail_rules_list') return { rules: [] };
    if (method === 'mail_send_permission_status') return { accounts: [] };
    return { ok: true };
  },
});
window.__viewReady = view.ready.then(() => 'mounted');
</script></body>`;

  const server = createServer((req, res) => {
    const pathname = new URL(req.url, 'http://127.0.0.1').pathname;
    res.setHeader('Cache-Control', 'no-store');
    const body = {
      '/': harness,
      '/assets/app-view-host/host.html': hostHtml,
      '/assets/app-view-host/client.mjs': clientSrc,
      '/assets/app-view-host/call-bridge.mjs': bridgeSrc,
    }[pathname];
    if (body === undefined) { res.writeHead(404); res.end(); return; }
    res.setHeader('Content-Type', pathname.endsWith('.mjs') ? 'text/javascript' : 'text/html');
    if (pathname.endsWith('host.html')) {
      res.setHeader('Content-Security-Policy', hostPolicyOf(hostHtml) + "; frame-ancestors 'self'");
    }
    res.end(body);
  });
  const port = await listen(server);
  t.after(() => stop(server));

  const profileDir = join(workDir, 'p');
  const stderrBuf = { text: '' };
  const chromeEnv = chromeTmp.length <= 60 ? { ...process.env, TMPDIR: chromeTmp } : { ...process.env };
  chrome = spawn(
    chromePath,
    [
      '--headless=new',
      `--user-data-dir=${profileDir}`,
      '--remote-debugging-port=0',
      '--disable-gpu',
      '--window-size=1280,800',
      ...(process.getuid?.() === 0 ? ['--no-sandbox', '--disable-dev-shm-usage'] : []),
      'about:blank',
    ],
    {
      env: chromeEnv,
      stdio: ['ignore', 'ignore', 'pipe'],
    },
  );
  chrome.stderr.on('data', (chunk) => { stderrBuf.text += chunk.toString('utf8'); });

  const browserWsUrl = await waitForDevToolsEndpoint(chrome, stderrBuf);
  browserCdp = await connectCdp(browserWsUrl);

  const { targetInfos } = await browserCdp.send('Target.getTargets');
  const pageTarget = targetInfos.find((info) => info.type === 'page');
  assert.ok(pageTarget, 'expected Chrome page target');
  const { sessionId: pageSession } = await browserCdp.send('Target.attachToTarget', {
    targetId: pageTarget.targetId,
    flatten: true,
  });

  const consoleErrors = [];
  const logErrors = [];
  const exceptions = [];
  const appExecutionContexts = [];

  browserCdp.onEvent((msg) => {
    if (msg.method === 'Target.attachedToTarget') {
      const childSession = msg.params.sessionId;
      void browserCdp.send('Runtime.enable', {}, childSession).catch(() => {});
      void browserCdp.send('Log.enable', {}, childSession).catch(() => {});
      void browserCdp.send('Runtime.runIfWaitingForDebugger', {}, childSession).catch(() => {});
    } else if (msg.method === 'Runtime.consoleAPICalled' && msg.params.type === 'error') {
      consoleErrors.push(msg.params.args.map((a) => a.value ?? a.description ?? '').join(' '));
    } else if (msg.method === 'Log.entryAdded' && msg.params.entry.level === 'error') {
      logErrors.push(`${msg.params.entry.source}: ${msg.params.entry.text}`);
    } else if (msg.method === 'Runtime.exceptionThrown') {
      exceptions.push(msg.params.exceptionDetails?.text || 'exceptionThrown');
    } else if (msg.method === 'Runtime.executionContextCreated') {
      appExecutionContexts.push({ sessionId: msg.sessionId, contextId: msg.params.context.id });
    }
  });

  await browserCdp.send('Page.enable', {}, pageSession);
  await browserCdp.send('Runtime.enable', {}, pageSession);
  await browserCdp.send('Log.enable', {}, pageSession);
  await browserCdp.send('Target.setAutoAttach', {
    autoAttach: true,
    waitForDebuggerOnStart: false,
    flatten: true,
  }, pageSession);

  await browserCdp.send('Page.navigate', { url: `http://127.0.0.1:${port}/` }, pageSession);

  const readyRes = await browserCdp.send('Runtime.evaluate', {
    expression: 'new Promise((resolve, reject) => { const check = () => window.__viewReady ? window.__viewReady.then(resolve, reject) : setTimeout(check, 30); check(); })',
    awaitPromise: true,
    returnByValue: true,
  }, pageSession);
  assert.equal(readyRes.result.value, 'mounted');
  // Locate the Mail App execution context (inside the sandboxed srcdoc iframe) and exercise UI flows.
  let appCtx = null;
  const ctxDeadline = Date.now() + 5000;
  while (!appCtx && Date.now() < ctxDeadline) {
    for (const ctx of [...appExecutionContexts].reverse()) {
      try {
        const probe = await browserCdp.send('Runtime.evaluate', {
          contextId: ctx.contextId,
          expression: 'Boolean(document.getElementById("mail-root") && document.querySelector(".msg-row"))',
          returnByValue: true,
        }, ctx.sessionId);
        if (probe.result.value === true) {
          appCtx = ctx;
          break;
        }
      } catch {}
    }
    if (!appCtx) await new Promise((r) => setTimeout(r, 150));
  }
  assert.ok(appCtx, 'expected to locate rendered Mail App iframe execution context');

  const checkResult = await browserCdp.send('Runtime.evaluate', {
    contextId: appCtx.contextId,
    awaitPromise: true,
    returnByValue: true,
    expression: `(async () => {
      const wait = (ms) => new Promise((r) => setTimeout(r, ms));
      const click = (sel) => {
        const el = document.querySelector(sel);
        if (!el) throw new Error('Missing element: ' + sel);
        el.click();
      };
      click('.msg-row');
      await wait(450);
      const readerSubject = document.getElementById('reader-subject')?.textContent || '';
      const iframe = document.querySelector('iframe.reader-html-frame');
      const iframeSrcdoc = iframe?.getAttribute('srcdoc') || '';

      // A scripted click has no user activation. Detect attempts even when Chromium
      // does not enforce the focus policy or report the violation to the console.
      const focusAttempts = [];
      const focus = HTMLElement.prototype.focus;
      HTMLElement.prototype.focus = function (...args) {
        focusAttempts.push(this.id);
        return focus.apply(this, args);
      };
      try {
        click('#btn-compose');
        await wait(120);
      } finally {
        HTMLElement.prototype.focus = focus;
      }
      const plainBodyWidth = getComputedStyle(document.getElementById('cmp-plain-body')).width;
      click('#cmp-identity');
      const from = document.querySelector('#cmp-identities [role="menuitemradio"][aria-checked="true"]');
      const sender = from?.textContent;
      from?.click();
      const senderSelected = sender && document.querySelector('#cmp-identity').textContent === sender;
      click('#btn-compose-close');
      await wait(80);

      click('#btn-outbox');
      await wait(120);
      click('#btn-outbox-close');
      await wait(80);

      click('#btn-settings');
      await wait(120);
      const activeSettingsDisplay = getComputedStyle(document.getElementById('settings-panel-display')).display;
      click('[data-settings-tab="setup"]');
      await wait(80);
      const setupDisplay = getComputedStyle(document.getElementById('settings-panel-setup')).display;
      for (const tab of ['accounts', 'display', 'privacy']) {
        click('[data-settings-tab="' + tab + '"]');
        await wait(80);
      }
      click('#btn-settings-close');
      await wait(80);

      click('#btn-triage-drawer');
      await wait(150);

      const folderMenuMinWidth = getComputedStyle(document.getElementById('folder-menu')).minWidth;
      click("#btn-folder-menu");
      await wait(80);
      const folderMenuWidth = document.getElementById("folder-menu").getBoundingClientRect().width;
      click("#btn-folder-menu");
      const outboxSubDisplay = getComputedStyle(document.querySelector('.outbox-sub')).display;
      return {
        focusAttempts,
        senderSelected,
        readerSubject,
        hasIframe: Boolean(iframe),
        iframeHasDataStylesheet: iframeSrcdoc.includes('data:text/css;base64,'),
        iframeHasInlineStyleTag: /<style\\b/i.test(iframeSrcdoc),
        iframeHasInlineStyleAttr: /\\sstyle\\s*=/i.test(iframeSrcdoc),
        activeSettingsDisplay,
        setupDisplay,
        folderMenuMinWidth,
        folderMenuWidth,
        outboxSubDisplay,
        plainBodyWidth,
      };
    })()`,
  }, appCtx.sessionId);

  const ui = checkResult.result.value;
  assert.equal(ui.readerSubject, 'Welcome to Chariox Mail');
  assert.equal(ui.senderSelected, true, 'From picker selects the sending identity');
  assert.equal(ui.hasIframe, true, 'HTML email reader iframe must mount');
  assert.equal(ui.iframeHasDataStylesheet, true, 'HTML email iframe must load CSS via data: stylesheet');
  assert.equal(ui.iframeHasInlineStyleTag, false, 'HTML email iframe must not contain <style>');
  assert.equal(ui.iframeHasInlineStyleAttr, false, 'HTML email iframe must not contain style=');
  assert.equal(ui.activeSettingsDisplay, 'flex');
  assert.equal(ui.setupDisplay, 'flex');
  assert.equal(ui.folderMenuMinWidth, '224px');
  assert.ok(ui.folderMenuWidth >= 224 && ui.folderMenuWidth <= 280, 'List options use the shared menu width');
  assert.equal(ui.outboxSubDisplay, 'block');
  assert.notEqual(ui.plainBodyWidth, '0px');

  assert.deepEqual(ui.focusAttempts, [], 'scripted Compose must not request focus');

  const compose = await browserCdp.send('Runtime.evaluate', {
    contextId: appCtx.contextId,
    userGesture: true,
    returnByValue: true,
    expression: `(() => {
      document.getElementById('btn-compose').click();
      const focused = document.activeElement?.id;
      document.getElementById('btn-compose-close').click();
      return focused;
    })()`,
  }, appCtx.sessionId);
  assert.equal(compose.result.value, 'cmp-to-input', 'Compose with a user gesture focuses the recipient');

  // Row 1384: when an agent calls mail_draft / mail_open_compose, Compose opens visibly with To/Subject/Body
  // populated, and closes cleanly once mail_send finishes.
  await browserCdp.send('Runtime.evaluate', {
    returnByValue: true,
    expression: `window.__emitAgentCompose({
      draftId: 'draft-agent-1384',
      draftVersion: 1,
      accountId: 'acc-1',
      to: ['bob@example.com'],
      cc: [],
      bcc: [],
      subject: 'Lunch tomorrow',
      textBody: 'Want to grab lunch at 1pm?',
      htmlBody: null,
      stagedParts: [],
    })`,
  }, pageSession);

  const agentComposeOpened = await browserCdp.send('Runtime.evaluate', {
    contextId: appCtx.contextId,
    awaitPromise: true,
    returnByValue: true,
    expression: `(async () => {
      const deadline = Date.now() + 5000;
      while (Date.now() < deadline) {
        const modal = document.getElementById('compose-modal');
        const subj = document.getElementById('cmp-subject')?.value || '';
        if (modal && !modal.classList.contains('hidden') && subj === 'Lunch tomorrow') {
          return {
            open: true,
            title: document.getElementById('compose-title')?.textContent || '',
            toChips: [...document.querySelectorAll('#cmp-to-wrap .addr-chip')].map((el) => el.firstChild?.textContent || el.textContent),
            subject: subj,
            body: document.getElementById('cmp-plain-body')?.value || '',
          };
        }
        await new Promise((r) => setTimeout(r, 80));
      }
      return { open: false };
    })()`,
  }, appCtx.sessionId);
  assert.deepEqual(agentComposeOpened.result.value, {
    open: true,
    title: 'Compose',
    toChips: ['bob@example.com'],
    subject: 'Lunch tomorrow',
    body: 'Want to grab lunch at 1pm?',
  }, 'agent draft must visibly open Mail Compose with To, Subject, and Body filled in');

  await browserCdp.send('Runtime.evaluate', {
    returnByValue: true,
    expression: `window.__emitCloseCompose('draft-agent-1384')`,
  }, pageSession);

  const agentComposeClosed = await browserCdp.send('Runtime.evaluate', {
    contextId: appCtx.contextId,
    awaitPromise: true,
    returnByValue: true,
    expression: `(async () => {
      const deadline = Date.now() + 5000;
      while (Date.now() < deadline) {
        const modal = document.getElementById('compose-modal');
        if (modal && modal.classList.contains('hidden')) return true;
        await new Promise((r) => setTimeout(r, 80));
      }
      return false;
    })()`,
  }, appCtx.sessionId);
  assert.equal(agentComposeClosed.result.value, true, 'close_compose after mail_send must close Mail Compose');

  // Row 1384 (Sol P2): dirty Compose edits (even with no To recipient) must be saved before an
  // incoming agent draft replaces Compose, and must stay open untouched if saving fails.
  await browserCdp.send('Runtime.evaluate', {
    contextId: appCtx.contextId,
    returnByValue: true,
    expression: `(() => {
      document.getElementById('btn-compose').click();
      const subj = document.getElementById('cmp-subject');
      const body = document.getElementById('cmp-plain-body');
      subj.value = 'My unsaved note';
      subj.dispatchEvent(new Event('input', { bubbles: true }));
      body.value = 'Do not lose this text with no recipient';
      body.dispatchEvent(new Event('input', { bubbles: true }));
    })()`,
  }, appCtx.sessionId);

  // First, make mail_draft save fail and send an incoming agent draft: user's dirty Compose must stay open!
  await browserCdp.send('Runtime.evaluate', {
    returnByValue: true,
    expression: `(() => {
      window.__failNextDraftSave = true;
      window.__emitAgentCompose({
        draftId: 'draft-agent-1384-b',
        draftVersion: 1,
        accountId: 'acc-1',
        to: ['carol@example.com'],
        cc: [],
        bcc: [],
        subject: 'Agent draft B',
        textBody: 'Should wait until user draft saves',
        htmlBody: null,
        stagedParts: [],
      });
    })()`,
  }, pageSession);

  const keptOnSaveError = await browserCdp.send('Runtime.evaluate', {
    contextId: appCtx.contextId,
    awaitPromise: true,
    returnByValue: true,
    expression: `(async () => {
      const deadline = Date.now() + 4000;
      while (Date.now() < deadline) {
        const status = document.getElementById('compose-autosave')?.textContent || '';
        if (status.includes('Could not save draft')) {
          return {
            open: !document.getElementById('compose-modal').classList.contains('hidden'),
            subject: document.getElementById('cmp-subject')?.value || '',
            body: document.getElementById('cmp-plain-body')?.value || '',
            status,
          };
        }
        await new Promise((r) => setTimeout(r, 80));
      }
      return { open: false, subject: '', body: '', status: document.getElementById('compose-autosave')?.textContent || '' };
    })()`,
  }, appCtx.sessionId);
  assert.equal(keptOnSaveError.result.value.open, true, 'Compose must stay open when saving dirty edits fails');
  assert.equal(keptOnSaveError.result.value.subject, 'My unsaved note');
  assert.equal(keptOnSaveError.result.value.body, 'Do not lose this text with no recipient');

  // Now let saving succeed and send an updated agent draft: user's dirty draft is saved with
  // openCompose: false before Compose switches to the incoming agent draft.
  await browserCdp.send('Runtime.evaluate', {
    returnByValue: true,
    expression: `(() => {
      window.__failNextDraftSave = false;
      window.__emitAgentCompose({
        draftId: 'draft-agent-1384-b',
        draftVersion: 2,
        accountId: 'acc-1',
        to: ['carol@example.com'],
        cc: [],
        bcc: [],
        subject: 'Agent draft B v2',
        textBody: 'Now safe to display',
        htmlBody: null,
        stagedParts: [],
      });
    })()`,
  }, pageSession);

  const switchedAfterSave = await browserCdp.send('Runtime.evaluate', {
    contextId: appCtx.contextId,
    awaitPromise: true,
    returnByValue: true,
    expression: `(async () => {
      const deadline = Date.now() + 5000;
      while (Date.now() < deadline) {
        const subj = document.getElementById('cmp-subject')?.value || '';
        if (subj === 'Agent draft B v2') {
          return {
            open: !document.getElementById('compose-modal').classList.contains('hidden'),
            subject: subj,
            body: document.getElementById('cmp-plain-body')?.value || '',
          };
        }
        await new Promise((r) => setTimeout(r, 80));
      }
      return { open: false };
    })()`,
  }, appCtx.sessionId);
  assert.deepEqual(switchedAfterSave.result.value, {
    open: true,
    subject: 'Agent draft B v2',
    body: 'Now safe to display',
  });

  const savedCalls = await browserCdp.send('Runtime.evaluate', {
    returnByValue: true,
    expression: 'window.__savedDraftCalls',
  }, pageSession);
  assert.ok(
    savedCalls.result.value.some(
      (call) =>
        call.subject === 'My unsaved note' &&
        call.textBody === 'Do not lose this text with no recipient' &&
        call.openCompose === false,
    ),
    `expected dirty Compose edits to be saved with openCompose:false before switching, got: ${JSON.stringify(savedCalls.result.value)}`,
  );

  // Row 1384 (Sol r2 P2): when Compose has dirty edits to the SAME draftId that receives an
  // incoming agent update, local edits are saved as a separate copy (no draftId) so the incoming
  // draft's stored version is never overwritten.
  await browserCdp.send('Runtime.evaluate', {
    contextId: appCtx.contextId,
    returnByValue: true,
    expression: `(() => {
      const subj = document.getElementById('cmp-subject');
      subj.value = 'User edit on same draft';
      subj.dispatchEvent(new Event('input', { bubbles: true }));
    })()`,
  }, appCtx.sessionId);

  await browserCdp.send('Runtime.evaluate', {
    returnByValue: true,
    expression: `(() => {
      window.__savedDraftCalls = [];
      window.__emitAgentCompose({
        draftId: 'draft-agent-1384-b',
        draftVersion: 3,
        accountId: 'acc-1',
        to: ['carol@example.com'],
        cc: [],
        bcc: [],
        subject: 'Agent draft B v3',
        textBody: 'Version 3 untouched by local copy',
        htmlBody: null,
        stagedParts: [],
      });
    })()`,
  }, pageSession);

  const sameDraftUpdated = await browserCdp.send('Runtime.evaluate', {
    contextId: appCtx.contextId,
    awaitPromise: true,
    returnByValue: true,
    expression: `(async () => {
      const deadline = Date.now() + 5000;
      while (Date.now() < deadline) {
        const subj = document.getElementById('cmp-subject')?.value || '';
        if (subj === 'Agent draft B v3') return true;
        await new Promise((r) => setTimeout(r, 80));
      }
      return false;
    })()`,
  }, appCtx.sessionId);
  assert.equal(sameDraftUpdated.result.value, true, 'same-draft incoming update must hydrate v3');

  const sameDraftSaves = await browserCdp.send('Runtime.evaluate', {
    returnByValue: true,
    expression: 'window.__savedDraftCalls',
  }, pageSession);
  assert.ok(
    sameDraftSaves.result.value.some(
      (call) =>
        call.subject === 'User edit on same draft' &&
        call.draftId === undefined &&
        call.openCompose === false,
    ),
    `expected same-draft dirty edits to be saved as a separate copy without draftId, got: ${JSON.stringify(sameDraftSaves.result.value)}`,
  );

  await browserCdp.send('Runtime.evaluate', {
    returnByValue: true,
    expression: `window.__emitCloseCompose('draft-agent-1384-b')`,
  }, pageSession);

  // Verify in real Chromium that <style media="print"> does not hide screen text and that
  // lifted inline styles beat competing higher-specificity stylesheet rules (both normal and !important),
  // while stylesheet !important still beats normal inline declarations.
  await browserCdp.send('DOM.enable', {}, appCtx.sessionId);
  await browserCdp.send('CSS.enable', {}, appCtx.sessionId);
  const { root: docRoot } = await browserCdp.send('DOM.getDocument', { depth: -1, pierce: true }, appCtx.sessionId);
  const findHeroNode = (node) => {
    if (!node) return null;
    if (node.nodeName === 'P' && Array.isArray(node.attributes)) {
      const idIdx = node.attributes.indexOf('id');
      if (idIdx >= 0 && node.attributes[idIdx + 1] === 'hero') return node.nodeId;
    }
    if (node.contentDocument) {
      const hit = findHeroNode(node.contentDocument);
      if (hit) return hit;
    }
    for (const child of node.children || []) {
      const hit = findHeroNode(child);
      if (hit) return hit;
    }
    return null;
  };
  const heroNodeId = findHeroNode(docRoot);
  assert.ok(heroNodeId, 'expected to locate #hero inside the sandboxed email reader iframe');
  const { computedStyle } = await browserCdp.send('CSS.getComputedStyleForNode', { nodeId: heroNodeId }, appCtx.sessionId);
  const styleMap = new Map(computedStyle.map((entry) => [entry.name, entry.value]));
  assert.notEqual(styleMap.get('display'), 'none', 'media="print" rule must not hide screen email content');
  assert.equal(styleMap.get('font-weight'), '700', 'non-overridden stylesheet rule still applies');
  assert.equal(styleMap.get('color'), 'rgb(17, 34, 51)', 'normal inline color must beat higher-specificity p#hero.card rule');
  assert.equal(styleMap.get('background-color'), 'rgb(10, 20, 30)', 'stylesheet !important must beat normal inline declaration');
  assert.equal(styleMap.get('border-top-color'), 'rgb(0, 128, 0)', 'inline !important must beat higher-specificity stylesheet !important');

  assert.deepEqual(consoleErrors, [], `expected 0 console errors, got: ${JSON.stringify(consoleErrors)}`);
  assert.deepEqual(logErrors, [], `expected 0 CSP/log errors, got: ${JSON.stringify(logErrors)}`);
  assert.deepEqual(exceptions, [], `expected 0 uncaught exceptions, got: ${JSON.stringify(exceptions)}`);
});
