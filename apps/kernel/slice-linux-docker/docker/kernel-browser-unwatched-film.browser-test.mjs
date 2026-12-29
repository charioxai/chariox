// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2280: a film nobody watches is paused by this host after a few seconds. Whoever looks at the Tab again finds it going on
// where it was, in real Chrome. What the person paused stays paused, and an agent's look at the page starts nothing.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, rm } from 'node:fs/promises';
import path from 'node:path';
import { KernelBrowserHost } from './kernel-browser-host.mjs';
import { HostChromium } from './kernel-browser-process.mjs';

assert(process.env.CHARIOX_MDACCESS_DRILL_ROOT, 'explicit disposable root required');
// 15-second 16x16 2fps VP8 + silent Opus WebM so real Chrome drives currentTime continuously.
const FILM_WEBM = Buffer.from(
  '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',
  'base64',
);
const PAGE = '<!doctype html><title>film</title><video id="film" src="/film.webm" playsinline controls></video><video id="other" src="/film.webm" playsinline controls></video>';

test('row 2280: the film the host paused goes on for the returning viewer, and nothing else starts', async t => {
  const previousDisplay = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = '1';
  const base = process.env.CHARIOX_MDACCESS_DRILL_ROOT;
  const root = await mkdtemp(path.join(base, 'film-')), apps = await mkdtemp(path.join(base, 'film-apps-'));
  const server = createServer((request, response) => {
    if (request.url === '/film.webm') response.writeHead(200, { 'content-type': 'video/webm', 'content-length': FILM_WEBM.length }).end(FILM_WEBM);
    else response.writeHead(200, { 'content-type': 'text/html' }).end(PAGE);
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const host = new KernelBrowserHost(root, { appStorageRoot: apps, unwatchedMediaPauseMs: 300, chromium: new HostChromium(root, { appStorageRoot: apps, environment: process.env }) });
  t.after(async () => {
    if (previousDisplay === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY; else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = previousDisplay;
    await host.stop();
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true });
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true }); await rm(apps, { recursive: true, force: true });
  });
  const tab = await host.request({ op: 'open', url: `http://127.0.0.1:${server.address().port}/` });
  const targetId = host.tabs.get(tab.tab_id).target_id;
  const evaluate = async expression => {
    const { connection, sessionId } = await host.browser.resolvePageTarget(targetId);
    return (await connection.send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true, userGesture: true }, sessionId)).result.value;
  };
  const until = async (what, check, diag) => {
    for (let i = 0; i < 200; i++) { if (await check()) return; await new Promise(resolve => setTimeout(resolve, 25)); }
    const detail = diag ? ` (${JSON.stringify(await diag().catch(e => String(e)))})` : '';
    assert.fail(`not within 5 s: ${what}${detail}`);
  };
  const leave = async () => {
    host.noteTabUnwatched(tab.tab_id);
    await until('the host freezes the unwatched page', async () => { await host.pauseUnwatchedMedia(); return host.frozenTargets.has(targetId); });
  };
  const watch = async () => host.request({ op: 'display_subscribe', tab_id: tab.tab_id, generation: host.generation, codecs: ['png'], bitrate: 8_000_000, device_scale_factor: 1 });
  const playing = () => evaluate('!film.paused');

  await until('the page is there', () => evaluate("document.readyState === 'complete' && !!window.film").catch(() => false));
  await evaluate('film.play().then(() => true)');
  await until('the film runs', () => evaluate('film.currentTime > 0.2'));
  await leave();
  await host.wakeTarget(targetId); // what an agent's request does
  assert.equal(await playing(), false, 'nobody watches, so nothing plays');
  const stoppedAt = await evaluate('film.currentTime');

  const view = await watch();
  await until('the film goes on for the viewer', () => evaluate(`!film.paused && film.currentTime > ${stoppedAt}`));
  assert.ok(await evaluate(`film.currentTime < ${stoppedAt} + 6`), 'it goes on where it was');
  assert.equal(await evaluate('other.paused'), true, 'what never played stays silent');

  // Parking the display, leaving until frozen, and unparking directly wakes and resumes the film where it was.
  const parkedAt = await evaluate('film.currentTime');
  await host.request({ op: 'display_park', subscription_id: view.subscription_id, generation: host.generation, parked: true });
  await leave();
  await host.request({ op: 'display_park', subscription_id: view.subscription_id, generation: host.generation, parked: false });
  await until(
    'unparking resumes the film',
    () => evaluate(`!film.paused && film.currentTime > ${parkedAt}`),
    async () => ({
      ...(await evaluate('({ paused: film.paused, currentTime: film.currentTime, ended: film.ended, readyState: film.readyState, err: film.error?.code ?? null })')),
      parkedAt,
      frozen: host.frozenTargets.has(targetId),
      pausedMedia: host.pausedMedia.has(targetId),
    }),
  );
  assert.equal(await evaluate('other.paused'), true, 'what never played still stays silent');

  await evaluate('film.pause()'); // the person's own pause, before leaving
  await host.request({ op: 'unsubscribe', subscription_id: view.subscription_id, generation: host.generation });
  await new Promise(resolve => setTimeout(resolve, 400));
  await host.pauseUnwatchedMedia();
  await watch();
  await new Promise(resolve => setTimeout(resolve, 300));
  assert.equal(await playing(), false, 'what the person paused stays paused');
});
