import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { SOURCE_PREFIX, SOURCE_SUFFIX } from '../../../packages/app-view-host/bundle.mjs';
import { TRUSTED_HOST_CSP } from '../../../packages/app-view-host/document.mjs';
import { packView } from '../../../packages/app-view-host/pack.mjs';
import { buildHostHtml, hostPolicyOf } from '../../../packages/app-view-host/test/host-document.mjs';
import * as messageListMod from '../ui/components/message-list.mjs';

const MAIL_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const REPO_ROOT = path.resolve(MAIL_ROOT, '../..');
const PKG_ROOT = path.join(REPO_ROOT, 'packages/app-view-host');
const CHROME_PATH = [
  process.env.CHARIOX_TEST_CHROME,
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  '/opt/google/chrome/chrome',
  '/usr/bin/google-chrome',
  '/usr/bin/chromium',
  '/usr/bin/chromium-browser',
].filter(Boolean).find((p) => fs.existsSync(p));

function makeFakeElement(tag = 'div') {
  const classes = new Set();
  const attrs = new Map();
  const children = [];
  const elem = {
    tagName: tag.toUpperCase(),
    type: '',
    value: '',
    className: '',
    textContent: '',
    title: '',
    checked: false,
    disabled: false,
    scrollTop: 0,
    dataset: {},
    style: {},
    children,
    classList: {
      add: (...c) => c.forEach((x) => classes.add(x)),
      remove: (...c) => c.forEach((x) => classes.delete(x)),
      toggle: (c, force) => {
        if (force === undefined) {
          if (classes.has(c)) classes.delete(c);
          else classes.add(c);
        } else if (force) classes.add(c);
        else classes.delete(c);
      },
      contains: (c) => classes.has(c),
    },
    addEventListener: () => {},
    setAttribute: (k, v) => attrs.set(k, String(v)),
    getAttribute: (k) => attrs.get(k) ?? null,
    append: (...nodes) => children.push(...nodes),
    replaceChildren: (...nodes) => {
      children.length = 0;
      children.push(...nodes);
      // Simulate real browser scrollTop clamping against the rendered scrollHeight.
      const maxScroll = Math.max(0, children.length * 64 - 600);
      if (elem.scrollTop > maxScroll) elem.scrollTop = maxScroll;
    },
    querySelectorAll: () => [],
  };
  return elem;
}

function withFakeDocument(fn) {
  const prevDoc = globalThis.document;
  globalThis.document = {
    createElement: (tag) => makeFakeElement(tag),
  };
  try {
    return fn();
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
  }
}

function makeMessages(count, prefix = 'msg') {
  const baseMs = 1_797_600_000_000;
  return Array.from({ length: count }, (_, idx) => ({
    id: `${prefix}-${idx + 1}`,
    threadId: `thr-${prefix}-${idx + 1}`,
    accountId: 'acc-1',
    from: { name: `Sender ${idx + 1}`, address: `s${idx + 1}@example.com` },
    to: [{ name: '', address: 'arroba.fortytwo@gmail.com' }],
    subject: `${prefix} subject ${idx + 1}`,
    snippet: `Snippet for ${prefix} ${idx + 1}`,
    dateMs: baseMs - idx * 60_000,
    unread: idx < 5,
    starred: false,
    hasAttachments: false,
    labels: [],
  }));
}

function baseState(messages, folder = 'Inbox') {
  return {
    accounts: [{ id: 'acc-1', displayName: 'arroba.fortytwo@gmail.com', email: 'arroba.fortytwo@gmail.com' }],
    messages,
    selectedFolder: folder,
    selectedAccountId: 'acc-1',
    unifiedInbox: false,
    selectedMessage: null,
    selectedThreadId: null,
    selectedIds: new Set(),
    sortBy: 'date',
    sortDir: 'desc',
    quickFilter: 'all',
    preferences: { messageListDensity: 'comfortable' },
    uiPrefs: { threadedView: true, dateFormat: 'contextual' },
    searchFilters: { rawQuery: '', includeServer: false },
  };
}

test('Mail 0.1.4: message-list renders first 25 rows synchronously and hydrates remaining rows via scheduled frames', () => {
  assert.equal(
    messageListMod.INITIAL_VISIBLE_ROWS,
    25,
    'INITIAL_VISIBLE_ROWS must be exported as 25 for two-stage first paint',
  );

  const scheduled = new Map();
  let nextId = 1;
  const cancelled = [];

  withFakeDocument(() => {
    const listEl = makeFakeElement('ul');
    const statusEl = makeFakeElement('span');
    const view = messageListMod.createMessageListView({
      listEl,
      statusEl,
      callbacks: {
        onOpenMessage: () => {},
        onToggleSelect: () => {},
        onToggleStar: () => {},
      },
      scheduleFrame: (cb) => {
        const id = nextId++;
        scheduled.set(id, cb);
        return id;
      },
      cancelFrame: (id) => {
        cancelled.push(id);
        scheduled.delete(id);
      },
    });

    const inbox115 = makeMessages(115, 'inbox');
    view.render(baseState(inbox115, 'Inbox'));

    // Stage 1: immediate first paint renders only the first 25 visible rows while header shows full count.
    assert.equal(listEl.children.length, 25, 'Stage 1 must build only first 25 rows synchronously');
    assert.match(statusEl.textContent, /115 conversations/);
    assert.equal(scheduled.size, 1, 'Stage 2 hydration frame must be queued');

    // Drain scheduled frames until all 115 rows are hydrated in exact order.
    let frames = 0;
    while (scheduled.size > 0 && frames < 10) {
      const [[id, cb]] = scheduled.entries();
      scheduled.delete(id);
      frames += 1;
      cb();
    }
    assert.equal(listEl.children.length, 115, 'Stage 2 must hydrate all 115 rows');
    assert.equal(listEl.children[0].dataset.messageId, 'inbox-1');
    assert.equal(listEl.children[24].dataset.messageId, 'inbox-25');
    assert.equal(listEl.children[25].dataset.messageId, 'inbox-26');
    assert.equal(listEl.children[114].dataset.messageId, 'inbox-115');
    assert.ok(frames >= 1 && frames <= 5, `expected bounded hydration chunks, got ${frames}`);

    // Small folder (e.g. Drafts with 4 rows) renders synchronously with zero scheduled frames.
    const drafts4 = makeMessages(4, 'draft');
    view.render(baseState(drafts4, 'Drafts'));
    assert.equal(listEl.children.length, 4);
    assert.equal(scheduled.size, 0, 'lists <= 25 rows must not schedule hydration frames');
  });
});

test('Mail 0.1.4: switching folder or clearSelectionUi cancels stale Stage 2 inbox hydration', () => {
  const scheduled = new Map();
  let nextId = 1;
  const cancelled = [];

  withFakeDocument(() => {
    const listEl = makeFakeElement('ul');
    const view = messageListMod.createMessageListView({
      listEl,
      statusEl: makeFakeElement('span'),
      bulkToolbarEl: makeFakeElement('div'),
      bulkSelectAllEl: makeFakeElement('input'),
      callbacks: {
        onOpenMessage: () => {},
        onToggleSelect: () => {},
        onToggleStar: () => {},
      },
      scheduleFrame: (cb) => {
        const id = nextId++;
        scheduled.set(id, cb);
        return id;
      },
      cancelFrame: (id) => {
        cancelled.push(id);
        scheduled.delete(id);
      },
    });

    view.render(baseState(makeMessages(115, 'inbox'), 'Inbox'));
    assert.equal(listEl.children.length, 25);
    assert.equal(scheduled.size, 1);
    const [[staleId, staleCb]] = scheduled.entries();

    // User taps Drafts: clearSelectionUi runs immediately before mail_search returns.
    view.clearSelectionUi();
    assert.ok(cancelled.includes(staleId), 'clearSelectionUi must cancel pending Stage 2 frame');

    // Drafts search returns 4 rows and renders.
    view.render(baseState(makeMessages(4, 'draft'), 'Drafts'));
    assert.equal(listEl.children.length, 4);

    // Even if the stale callback fires late, renderSeq guard prevents appending stale Inbox rows.
    staleCb();
    assert.equal(listEl.children.length, 4, 'stale Stage 2 callback must never append Inbox rows to Drafts');
    assert.ok(listEl.children.every((el) => el.dataset.messageId.startsWith('draft-')));
  });
});

test('Mail 0.1.4: pack-builtin-mail minifies UI JS, UI CSS, and worker runtime and bumps manifest/package to 0.1.4', () => {
  const packSrc = fs.readFileSync(path.join(REPO_ROOT, 'scripts/pack-builtin-mail.mjs'), 'utf8');
  const appJson = JSON.parse(fs.readFileSync(path.join(MAIL_ROOT, 'app.json'), 'utf8'));
  const pkgJson = JSON.parse(fs.readFileSync(path.join(MAIL_ROOT, 'package.json'), 'utf8'));

  assert.equal(appJson.version, '0.1.4', 'apps/mail/app.json version must be 0.1.4');
  assert.equal(pkgJson.version, '0.1.4', 'apps/mail/package.json version must be 0.1.4');
  assert.match(
    packSrc,
    /minify:\s*true/,
    'pack-builtin-mail.mjs must enable esbuild minify: true',
  );
  assert.match(
    packSrc,
    /legalComments:\s*['"]none['"]/,
    'pack-builtin-mail.mjs must strip legal comments for smaller bundles',
  );
  assert.match(
    packSrc,
    /loader:\s*['"]css['"]/,
    'pack-builtin-mail.mjs must minify Mail CSS via esbuild transform',
  );
  const minifyMatches = packSrc.match(/minify:\s*true/g) ?? [];
  assert.ok(
    minifyMatches.length >= 2,
    `expected minify: true for UI JS and UI CSS (found ${minifyMatches.length})`,
  );
  assert.match(
    packSrc,
    /minifyWhitespace:\s*true/,
    'pack-builtin-mail.mjs must enable minifyWhitespace: true for worker runtime without slowing V8 preparse',
  );
});

test('Mail 0.1.4: deep-scroll selection, open-conversation, and refresh rerenders preserve rendered rows and scrollTop', () => {
  const scheduled = new Map();
  let nextId = 1;

  withFakeDocument(() => {
    const listEl = makeFakeElement('ul');
    const view = messageListMod.createMessageListView({
      listEl,
      statusEl: makeFakeElement('span'),
      bulkToolbarEl: makeFakeElement('div'),
      bulkCountEl: makeFakeElement('span'),
      bulkSelectAllEl: makeFakeElement('input'),
      callbacks: {
        onOpenMessage: () => {},
        onToggleSelect: () => {},
        onToggleStar: () => {},
      },
      scheduleFrame: (cb) => {
        const id = nextId++;
        scheduled.set(id, cb);
        return id;
      },
      cancelFrame: (id) => {
        scheduled.delete(id);
      },
    });

    const inbox115 = makeMessages(115, 'inbox');
    const state = baseState(inbox115, 'Inbox');
    view.render(state);
    assert.equal(listEl.children.length, 25, 'initial paint remains two-stage (25 rows)');
    while (scheduled.size > 0) {
      const [[id, cb]] = scheduled.entries();
      scheduled.delete(id);
      cb();
    }
    assert.equal(listEl.children.length, 115);

    // User scrolls near row 100 and checks row 100's checkbox.
    listEl.scrollTop = 5800;
    state.selectedIds.add('inbox-100');
    view.render(state);
    assert.equal(
      listEl.children.length,
      115,
      'selection rerender must keep all already-rendered rows synchronously instead of collapsing to 25',
    );
    assert.equal(listEl.scrollTop, 5800, 'selection rerender must not clamp deep scrollTop');
    assert.equal(scheduled.size, 0, 'selection rerender on hydrated list must not queue rAF hydration');

    // User opens row 100: active conversation highlight rerender must also keep scrollTop.
    state.selectedMessage = inbox115[99];
    state.selectedThreadId = inbox115[99].threadId;
    view.render(state);
    assert.equal(listEl.children.length, 115);
    assert.equal(listEl.scrollTop, 5800, 'opening a conversation must preserve deep scrollTop');

    // Background refresh arrives with 1 new message (116 total): keeps >= 115 rows synchronously.
    state.messages = makeMessages(116, 'inbox');
    view.render(state);
    assert.ok(listEl.children.length >= 115, 'refresh rerender must keep existing scroll range synchronously');
    assert.equal(listEl.scrollTop, 5800, 'refresh rerender must preserve deep scrollTop');

    // Switching to another folder and back still uses two-stage first paint for the new folder load.
    const drafts = baseState(makeMessages(4, 'draft'), 'Drafts');
    view.render(drafts);
    assert.equal(listEl.children.length, 4);
    view.render(baseState(inbox115, 'Inbox'));
    assert.equal(listEl.children.length, 25, 'folder switch back to Inbox still uses two-stage first paint');
  });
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
  return {
    send: (method, params = {}, sessionId = undefined) => new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, { resolve, reject });
      ws.send(JSON.stringify(sessionId ? { id, method, params, sessionId } : { id, method, params }));
    }),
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

test(
  'Mail 0.1.4 browser regression: deep-scroll checkbox selection and conversation open preserve scrollTop in real Chromium',
  { skip: !CHROME_PATH },
  async (t) => {
    const workDir = await mkdtemp(path.join(tmpdir(), 'mail-scroll-'));
    const chromeTmp = path.join(workDir, 't');
    await mkdir(chromeTmp, { recursive: true });
    let chrome = null;
    let browserCdp = null;
    let server = null;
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
      if (server) {
        await new Promise((resolve) => {
          server.closeAllConnections?.();
          server.close(resolve);
        });
      }
      await rm(workDir, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
    });

    const stageDir = path.join(workDir, 'stage');
    execFileSync(
      process.execPath,
      [path.join(REPO_ROOT, 'scripts/pack-builtin-mail.mjs'), '--bundle-only', '--stage-out', stageDir],
      { stdio: 'pipe' },
    );
    const encoded = await readFile(path.join(stageDir, 'ui/index.html'), 'utf8');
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
      ['client.mjs', 'call-bridge.mjs'].map((file) => readFile(path.join(PKG_ROOT, file), 'utf8')),
    );

    const accounts = [{
      id: 'acc-1',
      email: 'alice@example.com',
      displayName: 'Alice',
      color: '#2563eb',
      status: 'connected',
      folders: [{ name: 'INBOX', role: 'inbox', unreadCount: 5, totalCount: 115 }],
    }];
    const inbox115 = makeMessages(115, 'inbox').map((m) => ({
      ...m,
      folder: 'INBOX',
      textBody: `Body for ${m.subject}`,
      sanitizedHtmlExcerpt: `<p>Body for ${m.subject}</p>`,
      blockedRemoteImages: 0,
    }));

    const harness = `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,">
<style>html,body,#mount{margin:0;width:100vw;height:100vh}</style>
<body><div id="mount"></div><script type="module">
import { mountAppView } from '/assets/app-view-host/client.mjs';
const packed = ${JSON.stringify(packed)};
const accounts = ${JSON.stringify(accounts)};
const messages = ${JSON.stringify(inbox115)};
const view = mountAppView(document.getElementById('mount'), {
  hostUrl: '/assets/app-view-host/host.html',
  bundle: packed.bundle,
  trust: packed.trust,
  allowedOrigins: [],
  call: async (method, params) => {
    if (method === 'view_state') {
      return { accounts, folders: [{ name: 'INBOX', role: 'inbox', unreadCount: 5, totalCount: 115, accountId: 'acc-1' }], messages, outboxPending: [], drafts: [], labels: [] };
    }
    if (method === 'mail_preferences') return { prefs: { theme: 'light', messageListDensity: 'comfortable', previewLines: 2 }, remoteImageAllowlist: [], identities: [], accountAppearance: {} };
    if (method === 'mail_search') return { messages, total: messages.length };
    if (method === 'mail_read') {
      const targetId = params?.id ?? params?.messageId;
      const target = messages.find((m) => m.id === targetId || m.threadId === params?.threadId) || messages[0];
      return { threadId: target.threadId, messages: [target] };
    }
    if (method === 'mail_activity_log') return { entries: [] };
    if (method === 'mail_rules_list') return { rules: [] };
    if (method === 'mail_send_permission_status') return { accounts: [] };
    return { ok: true };
  },
});
window.__viewReady = view.ready.then(() => 'mounted');
</script></body>`;

    server = createServer((req, res) => {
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
        res.setHeader('Content-Security-Policy', `${hostPolicyOf(hostHtml)}; frame-ancestors 'self'`);
      }
      res.end(body);
    });
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    const { port } = server.address();

    const profileDir = path.join(workDir, 'p');
    const stderrBuf = { text: '' };
    const chromeEnv = chromeTmp.length <= 60 ? { ...process.env, TMPDIR: chromeTmp } : { ...process.env };
    chrome = spawn(
      CHROME_PATH,
      [
        '--headless=new',
        `--user-data-dir=${profileDir}`,
        '--remote-debugging-port=0',
        '--disable-gpu',
        '--window-size=1280,800',
        ...(process.getuid?.() === 0 ? ['--no-sandbox', '--disable-dev-shm-usage'] : []),
        'about:blank',
      ],
      { env: chromeEnv, stdio: ['ignore', 'ignore', 'pipe'] },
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

    let appCtx = null;
    for (let attempt = 0; attempt < 40 && !appCtx; attempt += 1) {
      for (const ctx of [...appExecutionContexts].reverse()) {
        try {
          const probe = await browserCdp.send('Runtime.evaluate', {
            contextId: ctx.contextId,
            expression: 'document.querySelectorAll("#message-list .msg-row").length',
            returnByValue: true,
          }, ctx.sessionId);
          if (Number(probe.result.value) >= 115) {
            appCtx = ctx;
            break;
          }
        } catch {}
      }
      if (!appCtx) await new Promise((r) => setTimeout(r, 50));
    }
    assert.ok(appCtx, 'expected Mail App iframe to hydrate all 115 rows');

    const result = await browserCdp.send('Runtime.evaluate', {
      contextId: appCtx.contextId,
      awaitPromise: true,
      returnByValue: true,
      expression: `(async () => {
        const listEl = document.getElementById('message-list');
        const row100 = listEl.querySelector('.msg-row[data-message-id="inbox-100"]');
        if (!row100) throw new Error('row 100 missing after hydration');

        // Scroll deep near row 100 and verify real browser scrollTop moved well past 25 rows.
        listEl.scrollTop = Math.max(0, row100.offsetTop - 80);
        await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
        const beforeScrollTop = listEl.scrollTop;

        const cb = row100.querySelector('input[type="checkbox"]');
        if (!cb) throw new Error('row 100 checkbox missing');
        cb.click();

        // Check immediately (synchronous tick) before any rAF runs!
        const rowsImmediate = listEl.querySelectorAll('.msg-row').length;
        const scrollImmediate = listEl.scrollTop;

        await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
        const rowsAfterRaf = listEl.querySelectorAll('.msg-row').length;
        const scrollAfterRaf = listEl.scrollTop;
        const row100Checked = Boolean(
          listEl.querySelector('.msg-row[data-message-id="inbox-100"] input[type="checkbox"]')?.checked
        );
        const bulkText = document.getElementById('bulk-count')?.textContent || '';

        // Also open row 100 and confirm scrollTop remains anchored.
        listEl.querySelector('.msg-row[data-message-id="inbox-100"]')?.click();
        await new Promise((r) => setTimeout(r, 200));
        const rowsAfterOpen = listEl.querySelectorAll('.msg-row').length;
        const scrollAfterOpen = listEl.scrollTop;
        const readerSubject = document.getElementById('reader-subject')?.textContent || '';

        return {
          beforeScrollTop,
          rowsImmediate,
          scrollImmediate,
          rowsAfterRaf,
          scrollAfterRaf,
          row100Checked,
          bulkText,
          rowsAfterOpen,
          scrollAfterOpen,
          readerSubject,
        };
      })()`,
    }, appCtx.sessionId);

    const r = result.result.value;
    assert.ok(r.beforeScrollTop > 2000, `expected deep scrollTop near row 100, got ${r.beforeScrollTop}`);
    assert.equal(r.rowsImmediate, 115, `checkbox selection must keep all 115 rows immediately (got ${r.rowsImmediate})`);
    assert.ok(
      Math.abs(r.scrollImmediate - r.beforeScrollTop) <= 2,
      `checkbox selection must preserve scrollTop immediately (before=${r.beforeScrollTop}, after=${r.scrollImmediate})`,
    );
    assert.equal(r.rowsAfterRaf, 115, `rows after rAF must stay 115 (got ${r.rowsAfterRaf})`);
    assert.ok(
      Math.abs(r.scrollAfterRaf - r.beforeScrollTop) <= 2,
      `scrollTop after rAF must stay near row 100 (before=${r.beforeScrollTop}, after=${r.scrollAfterRaf})`,
    );
    assert.equal(r.row100Checked, true, 'row 100 checkbox must remain checked');
    assert.equal(r.bulkText, '1 selected', 'bulk toolbar must report 1 selected');
    assert.equal(r.rowsAfterOpen, 115, 'opening row 100 must keep all 115 rows');
    assert.ok(
      Math.abs(r.scrollAfterOpen - r.beforeScrollTop) <= 2,
      `opening row 100 must preserve scrollTop (before=${r.beforeScrollTop}, after=${r.scrollAfterOpen})`,
    );
    assert.equal(r.readerSubject, 'inbox subject 100');
    assert.deepEqual(consoleErrors, [], `unexpected console errors: ${consoleErrors.join('; ')}`);
    assert.deepEqual(logErrors, [], `unexpected log errors: ${logErrors.join('; ')}`);
    assert.deepEqual(exceptions, [], `unexpected runtime exceptions: ${exceptions.join('; ')}`);
  },
);
