// Real Chrome 155 proof for Row 1347 / Row 1449:
// 1. Trusted pointerdown/keydown inside a Mirror2 iframe unlocks a suspended remote-browser AudioContext.
// 2. Unmuting a tab via controller.tabs (latestTab.muted === false) overrides stale view.tab.muted === true.
// 3. Unsupported AudioContext({ sampleRate }) falls back to default device sample rate.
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
      import { attachRemoteBrowserAudio, createWebCodecsOpusAudioPlayer } from './packages/ui-shell/src/kernel-browser/remote-browser-audio.ts';
      import { watchMirrorActivity } from './packages/ui-shell/src/kernel-browser/mirror-activity.ts';
      window.__AudioTest = { attachRemoteBrowserAudio, createWebCodecsOpusAudioPlayer, watchMirrorActivity };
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
  await page.route('https://audio-test.invalid/', r => r.fulfill({
    status: 200,
    contentType: 'text/html',
    body: '<!doctype html><html><body style="margin:0"><iframe id="mirror" sandbox="allow-same-origin" style="width:400px;height:300px;border:0" srcdoc="<!doctype html><body><button id=play style=width:200px;height:100px>Play</button></body>"></iframe></body></html>',
  }));
  await page.goto('https://audio-test.invalid/');
  await page.addScriptTag({ content: built.outputFiles[0].text });

  // Case 1: Real Chrome 155 AudioContext starting suspended (simulating autoplay block until trusted user gesture).
  await page.evaluate(() => {
    const RealAudioContext = window.AudioContext;
    let inGesture = false;
    window.__createdCtxs = [];
    class GatedAudioContext extends RealAudioContext {
      constructor(opts) {
        super(opts);
        this.__gated = true;
        window.__createdCtxs.push(this);
        void super.suspend();
      }
      get state() {
        return this.__gated ? 'suspended' : super.state;
      }
      resume() {
        // Real desktop Chrome only unlocks when called inside a trusted user gesture.
        if (window.__gestureDepth > 0) {
          this.__gated = false;
          return super.resume();
        }
        return Promise.resolve();
      }
    }
    window.__gestureDepth = 0;
    const frame = document.getElementById('mirror');
    // Track trusted pointerdown depth inside the mirror iframe (just like Blink's user activation).
    frame.contentWindow.addEventListener('pointerdown', (e) => {
      if (e.isTrusted) window.__gestureDepth++;
    }, { capture: true, passive: true });
    frame.contentWindow.addEventListener('pointerdown', (e) => {
      if (e.isTrusted) queueMicrotask(() => { window.__gestureDepth = Math.max(0, window.__gestureDepth - 1); });
    }, { capture: false, passive: true });

    window.AudioContext = GatedAudioContext;
    const { createWebCodecsOpusAudioPlayer, watchMirrorActivity } = window.__AudioTest;
    window.__activityCount = 0;
    window.__stopWatch = watchMirrorActivity(frame, () => { window.__activityCount++; });
    window.__player = createWebCodecsOpusAudioPlayer();
    window.__player.configure({ codec: 'opus', sampleRateHz: 48000, channels: 2 });
  });

  const beforeClick = await page.evaluate(() => window.__createdCtxs[0]?.state);
  // Click inside the mirrored iframe (Play button).
  await page.mouse.click(100, 50);
  await page.waitForTimeout(150);
  const case1 = await page.evaluate(() => {
    const state = window.__createdCtxs[0]?.state;
    const activityCount = window.__activityCount;
    window.__player.stop();
    window.__stopWatch();
    return { state, activityCount };
  });

  // Case 2 & Case 3: Unmute precedence + unsupported sampleRate fallback.
  const case23 = await page.evaluate(() => {
    const { attachRemoteBrowserAudio, createWebCodecsOpusAudioPlayer } = window.__AudioTest;

    // Case 2: stale view.tab.muted = true overridden by latestTab.muted = false.
    const listeners = new Set();
    const viewTab = { tab_id: 'tab-1', muted: true, audible: true };
    const controller = {
      current: { tab: viewTab, generation: 1 },
      tabs: [{ tab_id: 'tab-1', muted: true, audible: true }],
      subscribe: (fn) => { listeners.add(fn); return () => listeners.delete(fn); },
    };
    let watchStarts = 0;
    const att = attachRemoteBrowserAudio({
      kernelId: 'k-unmute-test',
      controller,
      focused: true,
      watchKernelFeed: () => { watchStarts++; return () => {}; },
      createPlayer: () => ({ configure() {}, playFrame() {}, stop() {} }),
    });
    const watchesWhileMuted = watchStarts;
    // Unmute updates controller.tabs while view.tab still holds the older muted: true object.
    controller.tabs = [{ tab_id: 'tab-1', muted: false, audible: true }];
    for (const fn of listeners) fn();
    const watchesAfterUnmute = watchStarts;
    att.stop();

    // Case 3: AudioContext({ sampleRate }) throws -> fallback to default new AudioContext().
    const attempts = [];
    let decodedConfigured = false;
    class FallbackAudioContext {
      state = 'running';
      sampleRate = 48000;
      constructor(opts) {
        attempts.push(opts ?? null);
        if (opts && 'sampleRate' in opts) throw new DOMException('unsupported rate', 'NotSupportedError');
      }
      resume() { return Promise.resolve(); }
      close() { return Promise.resolve(); }
    }
    class MockDecoder {
      state = 'unconfigured';
      configure() { this.state = 'configured'; decodedConfigured = true; }
      decode() {}
      close() { this.state = 'closed'; }
    }
    window.AudioContext = FallbackAudioContext;
    window.AudioDecoder = MockDecoder;
    const p = createWebCodecsOpusAudioPlayer();
    p.configure({ codec: 'opus', sampleRateHz: 44100, channels: 2 });
    p.stop();

    return { watchesWhileMuted, watchesAfterUnmute, attempts, decodedConfigured };
  });

  console.log('REMOTE_AUDIO_RESULT', JSON.stringify({ beforeClick, case1, case23 }));
  assert.equal(beforeClick, 'suspended', 'fixture: AudioContext must start suspended');
  assert.equal(case1.activityCount, 1, 'fixture: watchMirrorActivity must observe iframe click');
  assert.equal(case1.state, 'running', 'Case 1: clicking inside Mirror2 iframe must unlock suspended AudioContext');
  assert.equal(case23.watchesWhileMuted, 0, 'Case 2: muted tab must not watch audio feed');
  assert.equal(case23.watchesAfterUnmute, 1, 'Case 2: latestTab.muted === false must override stale view.tab.muted === true');
  assert.equal(case23.decodedConfigured, true, 'Case 3: unsupported sampleRate must fall back to default AudioContext');
  assert.equal(case23.attempts.length, 2, 'Case 3: should retry AudioContext without sampleRate option');
  console.log('browser-remote-audio-unlock: PASS');
} finally {
  await browser.close();
}
