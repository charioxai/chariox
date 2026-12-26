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

const guttersFor = expectedTitle => `(() => {
  if (document.title !== ${JSON.stringify(expectedTitle)} || document.readyState !== 'complete') return null;
  const inner = document.getElementById('inner');
  if (!inner) return null;
  return { root: innerWidth - document.documentElement.clientWidth, inner: inner.offsetWidth - inner.clientWidth };
})()`;

const listen = server => new Promise(resolve => server.listen(0, '127.0.0.1', resolve));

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
    const measureTab = async (tabId, expectedTitle) => {
      const deadline = Date.now() + 5000;
      const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(tabId).target_id);
      while (Date.now() < deadline) {
        const value = (await connection.send('Runtime.evaluate', { expression: guttersFor(expectedTitle), returnByValue: true }, sessionId)).result?.value;
        if (value) return value;
        await new Promise(resolve => setTimeout(resolve, 25));
      }
      throw new Error(`timed out waiting for ${expectedTitle} to render`);
    };
    const opened = await host.request({ op: 'open', url: `${origin}/plain` });
    const binding = { tab_id: opened.tab_id, generation: opened.generation };
    for (const page of Object.keys(PAGES)) {
      // The tab keeps its setting across navigations, so each page after the first comes through navigate.
      if (page !== '/plain') await host.request({ op: 'navigate', ...binding, url: `${origin}${page}` });
      assert.deepEqual(await measureTab(opened.tab_id, page), { root: 0, inner: 0 }, `${page}: no scrollbar gutter`);
    }
    // Row 2408: opening repeated new tabs with ::-webkit-scrollbar must never race Page.navigate ahead of setScrollbarsHidden.
    for (let i = 0; i < 12; i++) {
      const next = await host.request({ op: 'open', url: `${origin}/skinned` });
      assert.deepEqual(await measureTab(next.tab_id, '/skinned'), { root: 0, inner: 0 }, `new tab ${i} has no scrollbar gutter`);
      await host.request({ op: 'close', tab_id: next.tab_id, generation: next.generation });
    }
  } finally {
    await host.stop();
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true });
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true });
  }
});
