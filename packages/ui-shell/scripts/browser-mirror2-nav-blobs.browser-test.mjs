// Real Chrome 155 proof for Row 1449: Mirror2Navigation defers blob URL revocation
// while an evicted/cleared history iframe is still active or held on screen, and
// merges updated dimensions/blobs when re-saving the same frame.
import assert from 'node:assert/strict';
import path from 'node:path';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const root = path.resolve(path.dirname(new URL(import.meta.url).pathname), '../../..');
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, 'node_modules/.pnpm/esbuild@0.28.0/node_modules/esbuild/lib/main.js'));
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE || '/w/valenv/tools/node_modules/playwright-core/index.mjs');

const built = await esbuild.build({
  stdin: {
    contents: `
      import { Mirror2Navigation } from './packages/ui-shell/src/kernel/browser-mirror2-navigation.ts';
      window.__Nav = { Mirror2Navigation };
    `,
    resolveDir: root,
    loader: 'ts',
  },
  bundle: true,
  write: false,
  format: 'iife',
});

const browser = await chromium.launch({
  executablePath: process.env.CHARIOX_BROWSER_TEST_CHROME || '/opt/brux-r3-chrome/chrome-linux64/chrome',
  args: ['--no-sandbox', '--disable-dev-shm-usage'],
});

try {
  const page = await browser.newPage({ viewport: { width: 800, height: 600 } });
  await page.route('https://nav-blobs.invalid/', r => r.fulfill({
    status: 200,
    contentType: 'text/html',
    body: '<!doctype html><html><body style="margin:0"><div id="host" style="width:800px;height:600px;position:relative"></div></body></html>',
  }));
  await page.goto('https://nav-blobs.invalid/');
  await page.addScriptTag({ content: built.outputFiles[0].text });

  const result = await page.evaluate(async () => {
    const { Mirror2Navigation } = window.__Nav;
    const revoked = [];
    const origRevoke = URL.revokeObjectURL.bind(URL);
    URL.revokeObjectURL = (url) => { revoked.push(url); return origRevoke(url); };
    const mkBlob = (tag) => URL.createObjectURL(new Blob([tag], { type: 'text/plain' }));
    const alive = async (url) => { try { return (await fetch(url)).ok; } catch { return false; } };
    const fill = (nav, label) => {
      const doc = nav.frame.contentDocument;
      doc.body.innerHTML = `<main style="width:700px;height:500px;background:#eef">${label}</main>`;
    };

    const host = document.getElementById('host');
    const out = {};

    // Case 1: clearHistory() while Page A is held on screen (e.g. Page B has a protected mask record).
    {
      const nav = new Mirror2Navigation(host);
      await nav.loaded;
      fill(nav, 'Page A');
      nav.present(true);
      const blobA = mkBlob('page-a');
      await nav.prepare('no-quirks', { url: 'https://a.test/', width: 800, height: 600, blobs: [blobA] });
      // Page A is now held visibly on screen while Page B is being populated.
      nav.clearHistory();
      out.case1AliveWhileHeld = await alive(blobA);
      out.case1RevokedWhileHeld = revoked.includes(blobA);
      // Now Page B paints and retires held Page A -> blobA must be revoked!
      fill(nav, 'Page B');
      nav.present(true);
      out.case1AliveAfterReveal = await alive(blobA);
      out.case1RevokedAfterReveal = revoked.includes(blobA);
      nav.close();
    }

    // Case 2: evictMismatchedHistory() during prepare() after resize while a history preview frame is held on screen.
    {
      const nav = new Mirror2Navigation(host);
      await nav.loaded;
      fill(nav, 'Page A2');
      nav.present(true);
      const blobA2 = mkBlob('page-a2');
      await nav.prepare('no-quirks', { url: 'https://a2.test/', width: 800, height: 600, blobs: [blobA2] });
      fill(nav, 'Page B2');
      nav.present(true);
      const blobB2 = mkBlob('page-b2');
      const shown = nav.showHistory('https://a2.test/', 800, 600);
      // Window resized to 900x600 before Page A2 reset commits: prepare() calls evictMismatchedHistory(900, 600).
      await nav.prepare('no-quirks', { url: 'https://b2.test/', width: 900, height: 600, blobs: [blobB2] });
      out.case2Shown = shown;
      out.case2AliveWhileHeld = await alive(blobA2);
      fill(nav, 'Page A2 Fresh');
      nav.present(true);
      out.case2AliveAfterReveal = await alive(blobA2);
      nav.close();
    }

    // Case 3: Re-saving same URL & same frame updates dimensions and merges new blobs (no leak on close/eviction).
    {
      const nav = new Mirror2Navigation(host);
      await nav.loaded;
      fill(nav, 'Page C');
      nav.present(true);
      const blobC1 = mkBlob('c1');
      const blobC2 = mkBlob('c2');
      // Save Page C while showing history for Page D, then prepare() saves Page C again with additional blobC2.
      await nav.prepare('no-quirks', { url: 'https://d.test/', width: 800, height: 600, blobs: [mkBlob('d')] });
      fill(nav, 'Page C');
      nav.present(true);
      nav.showHistory('https://d.test/', 800, 600, { url: 'https://c.test/', width: 800, height: 600, blobs: [blobC1] });
      await nav.prepare('no-quirks', { url: 'https://c.test/', width: 800, height: 600, blobs: [blobC2] });
      nav.close();
      out.case3BothRevoked = revoked.includes(blobC1) && revoked.includes(blobC2);
    }

    // Case 4: preserve() keeps recovery frame blobs alive until close().
    {
      const nav = new Mirror2Navigation(host);
      await nav.loaded;
      fill(nav, 'Page P');
      nav.present(true);
      const blobP = mkBlob('p');
      await nav.prepare('no-quirks', { url: 'https://p.test/', width: 800, height: 600, blobs: [blobP] });
      nav.preserve();
      out.case4AliveAfterPreserve = await alive(blobP);
      nav.close();
      out.case4AliveAfterClose = await alive(blobP);
    }

    // Case 5: same frame re-saved under a new URL (e.g. replaceState) migrates its single entry and merges blobs without duplicate ownership.
    {
      const nav = new Mirror2Navigation(host);
      await nav.loaded;
      fill(nav, 'Page X');
      nav.present(true);
      await nav.prepare('no-quirks', { url: 'https://x.test/', width: 800, height: 600, blobs: [mkBlob('x')] });
      fill(nav, 'Page S1');
      nav.present(true);
      const blobS1 = mkBlob('s1');
      const blobS2 = mkBlob('s2');
      nav.showHistory('https://x.test/', 800, 600, { url: 'https://s.test/v1', width: 800, height: 600, blobs: [blobS1] });
      await nav.prepare('no-quirks', { url: 'https://s.test/v2', width: 800, height: 600, blobs: [blobS2] });
      out.case5OldUrlGone = !nav.hasHistory('https://s.test/v1', 800, 600);
      out.case5NewUrlPresent = nav.hasHistory('https://s.test/v2', 800, 600);
      out.case5BlobsAliveInHistory = (await alive(blobS1)) && (await alive(blobS2));
      nav.close();
      out.case5BothRevokedOnClose = revoked.filter(u => u === blobS1).length === 1 && revoked.filter(u => u === blobS2).length === 1;
    }

    return out;
  });

  console.log('NAV_BLOBS_RESULT', JSON.stringify(result));
  assert.equal(result.case1AliveWhileHeld, true, 'Case 1: held frame blob must stay alive during clearHistory()');
  assert.equal(result.case1RevokedWhileHeld, false, 'Case 1: held frame blob must not be revoked before reveal()');
  assert.equal(result.case1AliveAfterReveal, false, 'Case 1: held frame blob must be revoked once replaced frame reveals');
  assert.equal(result.case1RevokedAfterReveal, true, 'Case 1: revokeObjectURL must be called on reveal()');
  assert.equal(result.case2Shown, true);
  assert.equal(result.case2AliveWhileHeld, true, 'Case 2: held history preview blob must stay alive across resize eviction');
  assert.equal(result.case2AliveAfterReveal, false, 'Case 2: evicted preview blob must be revoked once replacement reveals');
  assert.equal(result.case3BothRevoked, true, 'Case 3: re-saved frame must merge new blobs so none leak on close');
  assert.equal(result.case4AliveAfterPreserve, true, 'Case 4: preserve() must keep held recovery frame blob alive');
  assert.equal(result.case4AliveAfterClose, false, 'Case 4: close() must revoke preserved recovery frame blob');
  assert.equal(result.case5OldUrlGone, true, 'Case 5: old URL entry for same frame must be removed');
  assert.equal(result.case5NewUrlPresent, true, 'Case 5: new URL entry for same frame must be present');
  assert.equal(result.case5BlobsAliveInHistory, true, 'Case 5: migrated blobs must stay alive in history');
  assert.equal(result.case5BothRevokedOnClose, true, 'Case 5: each migrated blob must be revoked exactly once on close');
  console.log('browser-mirror2-nav-blobs: PASS');
} finally {
  await browser.close();
}
