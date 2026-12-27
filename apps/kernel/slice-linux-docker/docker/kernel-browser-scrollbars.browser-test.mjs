// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A page in the kernel browser lays out without a scrollbar gutter, as the mirror and a Mac show it. 2026-11-13 (elpais.com):
// a classic 15 px gutter made a banner sized to 100vw overflow the window. 2026-11-17 (nasa.gov, MDN at DPR1 and DPR2): the
// overlay-scrollbar flag does nothing in headless Chrome and a page's own scrollbar skin still took room headed, so the
// viewer laid the page out 15 px wider than the kernel and text re-wrapped. Real Chromium and the real host;
// CHARIOX_KERNEL_BROWSER_EXECUTABLE names the Chromium, CHARIOX_KERNEL_BROWSER_HEADLESS=1 runs it headless.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { KernelBrowserHost } from './kernel-browser-host.mjs';

const PAGES = {
  '/plain': '<div style="height:3000px">tall</div><div id="inner" style="height:100px;overflow:scroll"><div style="height:400px"></div></div>',
  '/skinned': '<style>::-webkit-scrollbar{width:12px;height:12px}::-webkit-scrollbar-thumb{background:#888}</style><div style="height:3000px">tall</div><div id="inner" style="height:100px;overflow:scroll"><div style="height:400px"></div></div>',
  '/thin': '<style>*{scrollbar-width:thin}</style><div style="height:3000px">tall</div><div id="inner" style="height:100px;overflow:scroll"><div style="height:400px"></div></div>',
};

const readGutters = expectedPath => `(() => {
  if (location.pathname !== ${JSON.stringify(expectedPath)} || document.readyState !== 'complete') return null;
  const inner = document.getElementById('inner');
  if (!inner) return null;
  return { root: innerWidth - document.documentElement.clientWidth, inner: inner.offsetWidth - inner.clientWidth };
})()`;

const listen = (server, host = '127.0.0.1') => new Promise(resolve => server.listen(0, host, resolve));

async function waitForGutters(host, tabId, expectedPath, timeoutMs = 5000) {
  const deadline = Date.now() + timeoutMs;
  const targetId = host.tabs.get(tabId).target_id;
  while (Date.now() < deadline) {
    const { connection, sessionId } = await host.browser.resolvePageTarget(targetId);
    const value = (await connection.send('Runtime.evaluate', { expression: readGutters(expectedPath), returnByValue: true }, sessionId)).result?.value;
    if (value && typeof value.root === 'number' && typeof value.inner === 'number') return value;
    await new Promise(resolve => setTimeout(resolve, 25));
  }
  assert.fail(`${expectedPath}: page did not finish loading within ${timeoutMs} ms`);
}

test('a page in the kernel browser has no scrollbar gutter, whatever scrollbar style it asks for', async () => {
  assert(process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE, 'explicit installed Chromium required');
  const root = await mkdtemp(path.join(tmpdir(), 'kernel-scrollbars-'));
  const server = createServer((request, response) => {
    response.setHeader('Content-Type', 'text/html');
    response.end(`<!doctype html><title>${request.url}</title>${PAGES[request.url] ?? ''}`);
  });
  await listen(server);
  const origin = `http://127.0.0.1:${server.address().port}`;
  const appStorageRoot = path.join(root, 'app-storage'); await mkdir(appStorageRoot);
  const host = new KernelBrowserHost(path.join(root, 'browser'), { appStorageRoot });
  try {
    const opened = await host.request({ op: 'open', url: `${origin}/plain` });
    const binding = { tab_id: opened.tab_id, generation: opened.generation };
    for (const page of Object.keys(PAGES)) {
      // The tab keeps its setting across navigations, so each page after the first comes through navigate.
      if (page !== '/plain') await host.request({ op: 'navigate', ...binding, url: `${origin}${page}` });
      assert.deepEqual(await waitForGutters(host, opened.tab_id, page), { root: 0, inner: 0 }, `${page}: no scrollbar gutter`);
    }
    const second = await host.request({ op: 'open', url: `${origin}/skinned` });
    assert.deepEqual(await waitForGutters(host, second.tab_id, '/skinned'), { root: 0, inner: 0 }, 'a new tab has no scrollbar gutter');
    // Row 2408: opening repeated new tabs with ::-webkit-scrollbar must never race Page.navigate ahead of setScrollbarsHidden.
    for (let i = 0; i < 12; i++) {
      const next = await host.request({ op: 'open', url: `${origin}/skinned` });
      assert.deepEqual(await waitForGutters(host, next.tab_id, '/skinned'), { root: 0, inner: 0 }, `new tab ${i} has no scrollbar gutter`);
      await host.request({ op: 'close', tab_id: next.tab_id, generation: next.generation });
    }
  } finally {
    await host.stop();
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true });
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true });
  }
});

test('Row 2408: new tabs opened across distinct origins never keep a custom scrollbar gutter', async () => {
  assert(process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE, 'explicit installed Chromium required');
  const root = await mkdtemp(path.join(tmpdir(), 'kernel-scrollbars-multi-'));
  const server = createServer((request, response) => {
    response.setHeader('Content-Type', 'text/html');
    response.end(`<!doctype html><title>${request.url}</title>${PAGES['/skinned']}`);
  });
  // Linux routes 127.0.0.2..254 to loopback, giving each tab a distinct origin and renderer process.
  const bindHost = process.platform === 'linux' ? '0.0.0.0' : '127.0.0.1';
  await listen(server, bindHost);
  const port = server.address().port;
  const appStorageRoot = path.join(root, 'app-storage'); await mkdir(appStorageRoot);
  const host = new KernelBrowserHost(path.join(root, 'browser'), { appStorageRoot });
  try {
    for (let n = 0; n < 16; n += 1) {
      const hostName = process.platform === 'linux' ? `127.0.0.${n + 2}` : '127.0.0.1';
      const pagePath = `/tab-${n}`;
      const opened = await host.request({ op: 'open', url: `http://${hostName}:${port}${pagePath}` });
      assert.deepEqual(
        await waitForGutters(host, opened.tab_id, pagePath),
        { root: 0, inner: 0 },
        `tab ${n} (${hostName}): no custom scrollbar gutter`,
      );
      await host.request({ op: 'close', tab_id: opened.tab_id, generation: opened.generation }).catch(() => {});
    }
  } finally {
    await host.stop();
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true });
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true });
  }
});
