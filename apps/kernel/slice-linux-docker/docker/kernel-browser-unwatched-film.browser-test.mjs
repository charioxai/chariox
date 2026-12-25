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
const RATE = 8_000, SECONDS = 60;
const sound = Buffer.alloc(44 + RATE * SECONDS, 128); // 8-bit mono silence
sound.write('RIFF', 0); sound.writeUInt32LE(sound.length - 8, 4); sound.write('WAVEfmt ', 8); sound.writeUInt32LE(16, 16); sound.writeUInt16LE(1, 20);
sound.writeUInt16LE(1, 22); sound.writeUInt32LE(RATE, 24); sound.writeUInt32LE(RATE, 28); sound.writeUInt16LE(1, 32); sound.writeUInt16LE(8, 34);
sound.write('data', 36); sound.writeUInt32LE(RATE * SECONDS, 40);
const PAGE = '<!doctype html><title>film</title><video id="film" src="/film.wav" controls></video><video id="other" src="/film.wav" controls></video>';

test('row 2280: the film the host paused goes on for the returning viewer, and nothing else starts', async t => {
  const previousDisplay = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = '1';
  const base = process.env.CHARIOX_MDACCESS_DRILL_ROOT;
  const root = await mkdtemp(path.join(base, 'film-')), apps = await mkdtemp(path.join(base, 'film-apps-'));
  const server = createServer((request, response) => {
    if (request.url === '/film.wav') response.writeHead(200, { 'content-type': 'audio/wav', 'content-length': sound.length }).end(sound);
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
  const until = async (what, check) => {
    for (let i = 0; i < 200; i++) { if (await check()) return; await new Promise(resolve => setTimeout(resolve, 25)); }
    assert.fail(`not within 5 s: ${what}`);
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

  await evaluate('film.pause()'); // the person's own pause, before leaving
  await host.request({ op: 'unsubscribe', subscription_id: view.subscription_id, generation: host.generation });
  await watch();
  await new Promise(resolve => setTimeout(resolve, 300));
  assert.equal(await playing(), false, 'what the person paused stays paused');
});
