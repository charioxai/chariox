// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 664: a kernel-browser Tab preserves its back/forward history across restart/hot-reload,
// never exposes a synthetic about:blank back entry on open or restore, restores non-secret image
// tabs, and keeps MD-5 redaction of Vault-protected URLs intact. Real Chromium and the real host.
import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { KernelBrowserHost } from './kernel-browser-host.mjs';
import { connectCdpPipe } from './kernel-browser-cdp-pipe.mjs';
import { encodePng } from './kernel-browser-pixels.mjs';

function createTestChromium(browserRoot) {
  const binary = process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE;
  const profile = path.join(browserRoot, 'profile');
  return {
    child: null,
    connection: null,
    async start() {
      await mkdir(profile, { recursive: true, mode: 0o700 });
      const child = spawn(binary, [
        `--user-data-dir=${profile}`,
        '--remote-debugging-pipe',
        '--no-first-run',
        '--no-default-browser-check',
        '--hide-crash-restore-bubble',
        '--headless=new',
        '--no-sandbox',
        'about:blank',
      ], { stdio: ['ignore', 'ignore', 'pipe', 'pipe', 'pipe'] });
      child.stderr.resume();
      this.child = child;
      const connection = connectCdpPipe(child.stdio[3], child.stdio[4]);
      this.connection = connection;
      child.once('exit', () => { void connection.close(); });
      await connection.send('Browser.getVersion', {}, undefined, { timeoutMs: 20_000 });
      return connection;
    },
    async stop(connection = this.connection) {
      const child = this.child;
      this.child = null;
      this.connection = null;
      if (connection?.isOpen?.()) await connection.send('Browser.close').catch(() => {});
      if (child && child.exitCode === null && child.signalCode === null) {
        for (let i = 0; i < 40 && child.exitCode === null && child.signalCode === null; i++) await delay(50);
        if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
        if (child.exitCode === null && child.signalCode === null) await new Promise(resolve => child.once('exit', resolve));
      }
      await connection?.close?.().catch(() => {});
    },
  };
}

const listen = server => new Promise(resolve => server.listen(0, '127.0.0.1', resolve));

const waitForTab = async (host, tabId, predicate, label, timeoutMs = 10_000) => {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    const state = await host.request({ op: 'state' });
    const tab = state.tabs.find(entry => entry.tab_id === tabId) ?? null;
    last = tab;
    if (tab && predicate(tab, state)) return { tab, state };
    await delay(100);
  }
  assert.fail(`${label} (last=${JSON.stringify(last)})`);
};

const pressHistoryKey = async (host, tabId, key, extra = {}) => {
  const { tab, state } = await waitForTab(host, tabId, t => typeof t.document_id === 'string' && t.document_id.length > 0, `${key}: tab ready`);
  await host.request({
    op: 'input',
    tab_id: tabId,
    generation: state.generation,
    document_id: tab.document_id,
    input: { kind: 'key', key },
    ...extra,
  });
};

const rawChromeHistory = async (host, tabId) => {
  const targetId = host.tabs.get(tabId)?.target_id;
  const { connection, sessionId } = await host.browser.resolvePageTarget(targetId);
  return connection.send('Page.getNavigationHistory', {}, sessionId);
};

async function checkRestoredHistory(firstAction) {
  assert(process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE, 'explicit installed Chromium required');
  const root = await mkdtemp(path.join(tmpdir(), 'kb-hist-664-'));
  const pngBytes = Buffer.from(encodePng(16, 16, Buffer.alloc(16 * 16 * 4, 255)), 'base64');
  let slowRestore = false;
  let holdNext = false;
  let holdBack = false;
  const server = createServer((request, response) => {
    if (slowRestore && request.url === slowRestore) {
      response.setHeader('Content-Type', 'text/html; charset=utf-8');
      slowRestore = false;
      setTimeout(() => response.end('<title>Slow page C</title>'), 2_000);
      return;
    }
    if (holdBack && request.url === '/page-b') { holdBack = false; return; }
    if (holdNext && request.url === '/page-c') { holdNext = false; return; }
    if (request.url.startsWith('/qr.png')) {
      response.setHeader('Content-Type', 'image/png');
      return response.end(pngBytes);
    }
    response.setHeader('Content-Type', 'text/html; charset=utf-8');
    response.end(`<!doctype html><title>Page ${request.url}</title><h1>${request.url}</h1><a id="next" href="/page-d" style="display:inline-block;padding:20px;font-size:20px">Go D</a>`);
  });
  await listen(server);
  const origin = `http://127.0.0.1:${server.address().port}`;
  const browserRoot = path.join(root, 'browser');
  const appStorageRoot = path.join(root, 'app-storage');
  await mkdir(appStorageRoot);

  const newHost = () => new KernelBrowserHost(browserRoot, process.geteuid?.() === 0
    ? { chromium: createTestChromium(browserRoot) }
    : { appStorageRoot });
  let host = newHost();
  try {
    // 1. Freshly opened non-blank tab must not have a bogus about:blank back entry (including in Chrome's own NavigationController).
    const opened = await host.request({ op: 'open', url: `${origin}/page-a` });
    const tabId = opened.tab_id;
    await waitForTab(host, tabId, t => t.url === `${origin}/page-a` && t.can_go_back === false && t.can_go_forward === false, 'fresh tab has no bogus back entry');
    const freshRaw = await rawChromeHistory(host, tabId);
    assert.equal(freshRaw.currentIndex, 0);
    assert.deepEqual(freshRaw.entries.map(e => e.url), [`${origin}/page-a`]);
    await pressHistoryKey(host, tabId, 'BrowserBack', { _display_input: true });
    await delay(200);
    await waitForTab(host, tabId, t => t.url === `${origin}/page-a` && t.can_go_back === false, 'BrowserBack on fresh tab stays on page-a (never about:blank)');

    // 2. Navigate A -> B -> C before restart (mirrors google.com -> example.com -> iana.org).
    await host.request({ op: 'navigate', tab_id: tabId, generation: host.generation, url: `${origin}/page-b` });
    await waitForTab(host, tabId, t => t.url === `${origin}/page-b` && t.can_go_back === true, 'navigated to page-b');
    await host.request({ op: 'navigate', tab_id: tabId, generation: host.generation, url: `${origin}/page-c` });
    await waitForTab(host, tabId, t => t.url === `${origin}/page-c` && t.can_go_back === true && t.can_go_forward === false, 'navigated to page-c');

    // Also open a normal PNG image tab, a secret-bearing PNG image tab, and a tab with a secret in its history.
    const publicImgUrl = `${origin}/qr.png?data=public-qr`;
    const secretValue = 'synthetic-vault-secret-664';
    const secretImgUrl = `${origin}/qr.png?data=${secretValue}`;
    const single = firstAction === 'no earlier page' && await host.request({ op: 'open', url: `${origin}/single` });
    if (single) await waitForTab(host, single.tab_id, t => t.title === 'Page /single', 'single page loaded');
    const publicImgTab = (await host.request({ op: 'open', url: publicImgUrl })).tab_id;
    await waitForTab(host, publicImgTab, t => t.url === publicImgUrl, 'public image tab loaded');
    const secretImgTab = (await host.request({ op: 'open', url: secretImgUrl })).tab_id;
    await waitForTab(host, secretImgTab, t => t.url === secretImgUrl, 'secret image tab loaded');
    const secretHistTab = (await host.request({ op: 'open', url: `${origin}/hist-start` })).tab_id;
    await waitForTab(host, secretHistTab, t => t.url === `${origin}/hist-start`, 'secretHistTab start');
    await host.request({ op: 'navigate', tab_id: secretHistTab, generation: host.generation, url: `${origin}/secret?q=${secretValue}` });
    await waitForTab(host, secretHistTab, t => t.url.includes('/secret'), 'secretHistTab middle');
    await host.request({ op: 'navigate', tab_id: secretHistTab, generation: host.generation, url: `${origin}/hist-end` });
    await waitForTab(host, secretHistTab, t => t.url === `${origin}/hist-end`, 'secretHistTab end');
    await host.protect({ unknown: false, values: [secretValue], targets: [] });

    // 3. Hot-reload / kernel restart: stop host, start fresh KernelBrowserHost on the same root.
    const genBefore = host.generation;
    await host.stop();
    const savedRaw = await readFile(path.join(browserRoot, 'tabs.json'), 'utf8');
    assert.equal(savedRaw.includes(secretValue), false, 'tabs.json must never persist a Vault-protected value');

    host = newHost();
    await host.protect({ unknown: false, values: [secretValue], targets: [] });
    const started = await host.request({ op: 'start' });
    assert.equal(started.generation, genBefore + 1);

    // 4. Verify A -> B -> C tab restored on C with full Back/Forward traversal (never about:blank), including via _display_input toolbar path.
    await waitForTab(host, tabId, t => t.url === `${origin}/page-c` && t.can_go_back === true && t.can_go_forward === false, 'restored on page-c with can_go_back=true');
    const agent = { focused_agent: true, observed_by: 'agent:history-restore' };
    if (single) {
      slowRestore = '/single';
      const showing = host.request({ op: 'show_tab', tab_id: single.tab_id, generation: started.generation });
      for (let i = 0; slowRestore && i < 100; i++) await delay(20);
      assert.equal(slowRestore, false, 'single page is loading');
      await host.request({
        op: 'input', tab_id: single.tab_id, generation: started.generation, _display_input: true,
        input: { kind: 'key', key: 'BrowserBack' },
      });
      await showing;
      await waitForTab(host, single.tab_id, t => t.title === 'Slow page C' && !t.can_go_back, 'Back with no history lets the page arrive');
    }
    slowRestore = firstAction === 'slow' && '/page-c';
    if (firstAction === 'show' || slowRestore) {
      await host.request({ op: 'show_tab', tab_id: tabId, generation: host.generation });
      await waitForTab(host, tabId, t => t.url === `${origin}/page-c` && t.can_go_back && !t.can_go_forward, 'opening the restored tab shows page-c');
      if (firstAction === 'slow') {
        assert.equal(slowRestore, false);
        await waitForTab(host, tabId, t => t.title === 'Slow page C', 'opening alone does not interrupt a slow restore');
      }
      const restoredRaw = await rawChromeHistory(host, tabId);
      assert.deepEqual(restoredRaw.entries.map(e => e.url), [`${origin}/page-c`], 'Chrome native history has no synthetic about:blank after restore');
    }

    const opening = firstAction === 'opening' || firstAction === 'timed out';
    holdNext = firstAction === 'silent' || opening;
    let shown;
    if (opening) {
      shown = host.request({ op: 'show_tab', tab_id: tabId, generation: host.generation });
      for (let i = 0; holdNext && i < 100; i++) await delay(20);
      assert.equal(holdNext, false, 'the restored page is being requested');
      if (firstAction === 'timed out') await delay(5_200);
    }
    const toolbarKey = key => host.request({
      op: 'input', tab_id: tabId, generation: started.generation, _display_input: true, input: { kind: 'key', key },
    });
    if (firstAction === 'second Back') {
      holdBack = true;
      const first = toolbarKey('BrowserBack');
      for (let i = 0; holdBack && i < 200; i++) await delay(20);
      assert.equal(holdBack, false, 'first Back requested the silent page-b');
      await toolbarKey('BrowserBack');
      await first;
      await waitForTab(host, tabId, t => t.url === `${origin}/page-a` && !t.can_go_back && t.can_go_forward, 'second Back bypasses silent page-b');
      await toolbarKey('BrowserForward');
    } else if (firstAction === 'agent') {
      const listed = await host.request({ op: 'state', ...agent });
      const resting = listed.tabs.find(t => t.tab_id === tabId);
      assert.equal(resting.url, `${origin}/page-c`);
      await host.request({
        op: 'input', tab_id: tabId, generation: listed.generation, document_id: resting.document_id,
        input: { kind: 'key', key: 'BrowserBack' }, ...agent,
      });
    } else {
      await toolbarKey('BrowserBack');
    }
    await shown;
    assert.equal(holdNext, false, 'the silent server received the restore request');
    await waitForTab(host, tabId, t => t.url === `${origin}/page-b` && t.can_go_back === true && t.can_go_forward === true, 'first Back after restart lands on page-b');

    if (opening) {
      await delay(250);
      const current = await host.request({ op: 'state' });
      assert.equal(current.tabs.find(t => t.tab_id === tabId).url, `${origin}/page-b`);
    }
    await pressHistoryKey(host, tabId, 'BrowserBack', { _display_input: true });
    await waitForTab(host, tabId, t => t.url === `${origin}/page-a` && t.can_go_back === false && t.can_go_forward === true, 'second Back after restart lands on page-a');

    await pressHistoryKey(host, tabId, 'BrowserBack', { _display_input: true });
    await delay(200);
    await waitForTab(host, tabId, t => t.url === `${origin}/page-a` && t.can_go_back === false && t.can_go_forward === true, 'third Back stays on page-a');

    await pressHistoryKey(host, tabId, 'BrowserForward', { _display_input: true });
    await waitForTab(host, tabId, t => t.url === `${origin}/page-b` && t.can_go_back === true && t.can_go_forward === true, 'first Forward lands on page-b');

    await pressHistoryKey(host, tabId, 'BrowserForward', { _display_input: true });
    await waitForTab(host, tabId, t => t.url === `${origin}/page-c` && t.can_go_back && !t.can_go_forward, 'second Forward lands on page-c');
    await pressHistoryKey(host, tabId, 'BrowserBack', { _display_input: true });
    await waitForTab(host, tabId, t => t.url === `${origin}/page-b` && t.can_go_back && t.can_go_forward, 'Back returns to the middle of history');

    // 5. Unclean crash recovery (SIGKILL without graceful stop) from middle of history preserves both back and forward.
    host.chromium.child.kill('SIGKILL');
    await new Promise(resolve => host.chromium.child.once('exit', resolve));
    await host.request({ op: 'start' });
    await waitForTab(host, tabId, t => t.url === `${origin}/page-b` && t.can_go_back === true && t.can_go_forward === true, 'crash recovery preserves both back and forward');

    // Clicking a real page link (<a href="/page-d">) truncates restored forward while preserving restored back.
    const { connection: linkConn, sessionId: linkSession } = await host.browser.resolvePageTarget(host.tabs.get(tabId).target_id);
    await linkConn.send('Runtime.evaluate', { expression: 'document.getElementById("next").click()', userGesture: true }, linkSession);
    await waitForTab(host, tabId, t => t.url === `${origin}/page-d` && t.can_go_back === true && t.can_go_forward === false, 'real link click truncates restored forward');
    await pressHistoryKey(host, tabId, 'BrowserBack', { _display_input: true });
    await waitForTab(host, tabId, t => t.url === `${origin}/page-b` && t.can_go_back === true && t.can_go_forward === true, 'Back from page-d lands on page-b');
    await pressHistoryKey(host, tabId, 'BrowserBack', { _display_input: true });
    await waitForTab(host, tabId, t => t.url === `${origin}/page-a` && t.can_go_back === false && t.can_go_forward === true, 'second Back reaches restored page-a behind live history');

    // 6. Verify public image tab restored, secret image tab scrubbed to about:blank, secret history entry skipped.
    await waitForTab(host, publicImgTab, t => t.url === publicImgUrl && t.can_go_back === false, 'public image tab restores its URL');
    await waitForTab(host, secretImgTab, t => t.url === 'about:blank' && t.can_go_back === false, 'secret-bearing image tab restores as about:blank per MD-5');
    await waitForTab(host, secretHistTab, t => t.url === `${origin}/hist-end` && t.can_go_back === true, 'secretHistTab restored on hist-end');
    if (firstAction === 'agent') {
      await pressHistoryKey(host, secretHistTab, 'BrowserBack', agent);
    } else {
      await pressHistoryKey(host, secretHistTab, 'BrowserBack', { _display_input: true, document_id: undefined });
    }
    await waitForTab(host, secretHistTab, t => t.url === `${origin}/hist-start` && t.can_go_back === false, 'Back skips redacted secret entry and lands on hist-start');

    const listed = await host.request({ op: 'state', ...agent });
    const image = listed.tabs.find(t => t.tab_id === publicImgTab);
    const binding = { op: 'input', tab_id: publicImgTab, generation: listed.generation, ...agent };
    if (firstAction === 'agent') {
      await assert.rejects(host.request({
        ...binding, document_id: listed.tabs.find(t => t.tab_id === tabId).document_id,
        input: { kind: 'key', key: 'BrowserBack' },
      }), { code: 'user_domain_stale_reference' });
    } else {
      await assert.rejects(host.request({
        ...binding, document_id: image.document_id, input: { kind: 'click', x: 1, y: 1 },
      }), { code: 'user_domain_stale_reference' });
    }
  } finally {
    await host.stop();
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true });
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true });
  }
}

for (const firstAction of ['show', 'toolbar', 'agent', 'silent', 'opening', 'timed out', 'second Back', 'slow', 'no earlier page']) {
  test(`row 664: Tab back/forward history survives restart without synthetic about:blank, and MD-5 redaction holds (${firstAction})`,
    { timeout: 120_000 }, () => checkRestoredHistory(firstAction));
}

test('row 663: real Chromium crash-quarantined tabs trim about:blank on resume and preserve held URL on Back', { timeout: 120_000 }, async () => {
  assert(process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE, 'explicit installed Chromium required');
  const root = await mkdtemp(path.join(tmpdir(), 'kb-hist-663-'));
  const server = createServer((request, response) => {
    response.setHeader('Content-Type', 'text/html; charset=utf-8');
    response.end(`<!doctype html><title>Page ${request.url}</title><h1>${request.url}</h1>`);
  });
  await listen(server);
  const origin = `http://127.0.0.1:${server.address().port}`;
  const browserRoot = path.join(root, 'browser');
  await mkdir(browserRoot, { recursive: true });

  const tabCtrlR = 'host-tab-663-ctrlr';
  const tabReload = 'host-tab-663-reload';
  const tabBackFirst = 'host-tab-663-back';
  await writeFile(path.join(browserRoot, 'tabs.json'), JSON.stringify({
    generation: 4,
    active_tab_id: tabCtrlR,
    last_crash_at_ms: Date.now() - 3000,
    rapid_crashes: 2,
    tabs: [tabCtrlR, tabReload, tabBackFirst].map(tab_id => ({
      tab_id,
      url: `${origin}/page-c`,
      history_back: [`${origin}/page-a`, `${origin}/page-b`],
      history_forward: [`${origin}/page-d`],
    })),
  }));

  const host = new KernelBrowserHost(browserRoot, process.geteuid?.() === 0
    ? { chromium: createTestChromium(browserRoot) }
    : {});
  try {
    await host.request({ op: 'start' });
    await waitForTab(host, tabCtrlR, t => t.url === `${origin}/page-c`, 'initial tab loaded');

    // One real SIGKILL raises rapid_crashes from 2 -> 3, quarantining all three tabs on about:blank.
    host.chromium.child.kill('SIGKILL');
    await new Promise(resolve => host.chromium.child.once('exit', resolve));
    const recoverDeadline = Date.now() + 10_000;
    while (Date.now() < recoverDeadline) {
      try {
        const s = await host.request({ op: 'state' });
        if (s.tabs?.length === 3) break;
      } catch (error) {
        if (error?.code !== 'browser_unavailable') throw error;
      }
      await delay(150);
    }
    await waitForTab(host, tabCtrlR, t => t.url === 'about:blank' && host.quarantinedRestoreUrls.get(tabCtrlR) === `${origin}/page-c`, 'tabCtrlR quarantined');
    await waitForTab(host, tabReload, t => t.url === 'about:blank' && host.quarantinedRestoreUrls.get(tabReload) === `${origin}/page-c`, 'tabReload quarantined');
    await waitForTab(host, tabBackFirst, t => t.url === 'about:blank' && host.quarantinedRestoreUrls.get(tabBackFirst) === `${origin}/page-c`, 'tabBackFirst quarantined');

    // 1. Ctrl+R resume trims synthetic about:blank in real Chromium and steps Back directly to page-b.
    const state1 = await host.request({ op: 'state' });
    const ctrlRTab = state1.tabs.find(t => t.tab_id === tabCtrlR);
    await host.request({
      op: 'input',
      tab_id: tabCtrlR,
      generation: state1.generation,
      document_id: ctrlRTab.document_id,
      input: { kind: 'key', key: 'r', modifiers: 2 },
    });
    await waitForTab(host, tabCtrlR, t => t.url === `${origin}/page-c` && t.can_go_back === true && t.can_go_forward === true, 'Ctrl+R resumed tabCtrlR');
    const ctrlRRaw = await rawChromeHistory(host, tabCtrlR);
    assert.deepEqual(ctrlRRaw.entries.map(e => e.url), [`${origin}/page-c`], 'real Chromium history must not retain about:blank after Ctrl+R resume');
    await pressHistoryKey(host, tabCtrlR, 'BrowserBack', { _display_input: true });
    await waitForTab(host, tabCtrlR, t => t.url === `${origin}/page-b`, 'Back after Ctrl+R lands on page-b, not about:blank');

    // 2. Toolbar Reload (navigate about:blank) trims about:blank and keeps page-d on Forward.
    await host.request({ op: 'navigate', tab_id: tabReload, generation: host.generation, url: 'about:blank' });
    await waitForTab(host, tabReload, t => t.url === `${origin}/page-c` && t.can_go_back === true && t.can_go_forward === true, 'toolbar Reload resumed tabReload');
    const reloadRaw = await rawChromeHistory(host, tabReload);
    assert.deepEqual(reloadRaw.entries.map(e => e.url), [`${origin}/page-c`], 'real Chromium history must not retain about:blank after toolbar Reload');
    await pressHistoryKey(host, tabReload, 'BrowserBack', { _display_input: true });
    await waitForTab(host, tabReload, t => t.url === `${origin}/page-b`, 'Back after toolbar Reload lands on page-b');
    await pressHistoryKey(host, tabReload, 'BrowserForward', { _display_input: true });
    await waitForTab(host, tabReload, t => t.url === `${origin}/page-c`, 'Forward returns to page-c');
    await pressHistoryKey(host, tabReload, 'BrowserForward', { _display_input: true });
    await waitForTab(host, tabReload, t => t.url === `${origin}/page-d`, 'second Forward reaches preserved page-d');

    // 3. Pressing Back while still quarantined preserves page-c on Forward and in tabs.json.
    await pressHistoryKey(host, tabBackFirst, 'BrowserBack', { _display_input: true });
    await waitForTab(host, tabBackFirst, t => t.url === `${origin}/page-b` && t.can_go_forward === true, 'Back while quarantined lands on page-b');
    await host.save();
    const saved = JSON.parse(await readFile(path.join(browserRoot, 'tabs.json'), 'utf8'));
    const savedBackTab = saved.tabs.find(t => t.tab_id === tabBackFirst);
    assert.deepEqual(savedBackTab.history_forward, [`${origin}/page-c`, `${origin}/page-d`], 'tabs.json keeps held-back page-c on forward stack');
    await pressHistoryKey(host, tabBackFirst, 'BrowserForward', { _display_input: true });
    await waitForTab(host, tabBackFirst, t => t.url === `${origin}/page-c`, 'Forward from page-b restores held-back page-c');
  } finally {
    await host.stop();
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true });
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true });
  }
});
