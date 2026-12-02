// Selkies-arm 10-cell probe paired symmetrically with probe-chariox.mjs.
// Uses pinned Selkies 2.1.0 + pixelflux actual web viewer + PhysicalPixels X11 observer.
// Source CDP is strictly read-only oracle for element bounds and echo verification.
import { createRequire } from 'node:module';
import { readFile, writeFile, mkdir, rm } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { PhysicalPixels } from './native-observer.mjs';
import { OwnedDisplay } from './viewer-display.mjs';
import { startViewerNetwork } from './viewer-network.mjs';
import { CpuSampler, cpuSpan } from '../drill-cpu.mjs';
import { visibleSourcePage } from './probe-config.mjs';
import { captureSettledReference, clampPhysicalRoi, parseSelkiesStreamResolution, resolveTrialPlan, selectPostLayoutResizeSample, summarize, validateResizeTransition, waitSettledWidth } from './probe-cells.mjs';

const require = createRequire(process.env.VIDHOPS_TOOLS_PKG ?? '/home/user/probe-tools/package.json');
const { chromium } = require('playwright-core');
const { default: WebSocket } = await import(new URL('node_modules/ws/wrapper.mjs', 'file://' + (process.env.VIDHOPS_TOOLS_PKG ?? '/home/user/probe-tools/package.json')).href);

const [,, configPath, evidenceDir] = process.argv;
if (!configPath || !evidenceDir) {
  console.error('Usage: node probe-selkies-paired.mjs <config.json> <evidenceDir>');
  process.exit(2);
}

const cfg = JSON.parse(await readFile(configPath, 'utf8'));
await mkdir(evidenceDir, { recursive: true });
const viewerRoot = path.join(evidenceDir, 'viewer');
const tmpRoot = path.join(os.tmpdir(), `cx-vs-${process.pid}-${Date.now()}`);
await mkdir(viewerRoot, { recursive: true });
await mkdir(tmpRoot, { recursive: true });
process.env.VIDHOPS_EVIDENCE_ROOT = evidenceDir;

const dpr = Number(cfg.dpr ?? 1);
const viewportW = Number(cfg.viewportWidth ?? 1920);
const viewportH = Number(cfg.viewportHeight ?? 1080);
const sourceW = Number(cfg.sourceWidth ?? viewportW);
const sourceH = Number(cfg.sourceHeight ?? viewportH);
const chromeToolbarH = Number(cfg.chromeToolbarHeight ?? 87);
const plan = resolveTrialPlan(cfg);
const clickTrials = plan.C1_click;
const typingTrials = plan.C2a_key_static;
const animTypingTrials = plan.C2b_key_animated;
const urlSuggestTrials = plan.C3a_url_suggest;
const navTrials = plan.C3b_url_enter;
const linkTrials = plan.C4_link_click;
const tabTrials = plan.C5a_tab_switch;
const tabLifecycleTrials = plan.C5b_tab_new;
const historyTrials = plan.C6a_back;
const scrollLatencyTrials = plan.C7a_scroll_first;
const scrollSeconds = Number(cfg.scrollSeconds ?? 4);
const dragTrials = plan.C8_text_select;
const resizeTrials = plan.C9_resize;
const hoverTrials = plan.C10a_hover;

const report = {
  arm: 'selkies',
  status: 'RUNNING',
  dpr,
  viewport: [viewportW, viewportH],
  source: [sourceW, sourceH],
  path: cfg.shaped ? 'hosted-relay-shaped' : 'direct',
  one_way_delay_ms: cfg.shaped ? Number(cfg.oneWayDelayMs ?? 30) : 0,
  uplink_mbps: cfg.shaped ? Number(cfg.uplinkMbps ?? 8) : null,
  cells: {},
  bytes: { ws_down: 0, ws_up: 0 },
  errors: [],
};

const save = () => writeFile(path.join(evidenceDir, 'selkies-results.json'), JSON.stringify(report, null, 2));

async function sourceRead(target, method, params = {}) {
  const w = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((r, j) => { w.once('open', r); w.once('error', j); });
  try {
    return await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('source oracle deadline')), 6000);
      const done = (err, val) => { clearTimeout(timer); err ? reject(err) : resolve(val); };
      w.once('error', () => done(new Error('source oracle failed')));
      w.once('message', b => {
        const v = JSON.parse(b);
        v.error ? done(new Error('source oracle error: ' + JSON.stringify(v.error))) : done(null, v.result);
      });
      w.send(JSON.stringify({ id: 1, method, params }));
    });
  } finally { w.close(); }
}

async function cdpEval(expression) {
  const pages = await (await fetch(`http://127.0.0.1:${cfg.cdpPort}/json/list`)).json();
  const target = await visibleSourcePage(pages, async p => {
    try {
      const r = await sourceRead(p, 'Runtime.evaluate', { expression: 'document.visibilityState === "visible"', returnByValue: true });
      return r?.result?.value === true;
    } catch { return false; }
  });
  const res = await sourceRead(target, 'Runtime.evaluate', { expression, returnByValue: true });
  return res?.result?.value;
}

function observeScript({ parserSrc, scale }) {
  const at = () => performance.timeOrigin + performance.now();
  const parseResolution = new Function('return ' + parserSrc)();
  globalThis.__skProbe = { inputs: [], wsDownBytes: 0, wsUpBytes: 0, streamResolution: null };
  globalThis.__skArmKind = null;
  let lastResKey = '';
  let lastResAt = 0;
  const recordControlMessage = raw => {
    const parsed = parseResolution(raw, scale);
    if (!parsed) return;
    const nowAt = at();
    const key = `${parsed.physicalWidth}x${parsed.physicalHeight}`;
    // Deduplicate when both Worker and selkiesTransport observe the same broadcast.
    if (key === lastResKey && nowAt - lastResAt < 10) return;
    lastResKey = key;
    lastResAt = nowAt;
    globalThis.__skProbe.streamResolution = {
      ...parsed,
      seq: (globalThis.__skProbe.streamResolution?.seq ?? 0) + 1,
      at: nowAt,
    };
  };
  for (const kind of ['pointerdown', 'keydown', 'wheel', 'pointermove']) {
    window.addEventListener(kind, e => {
      if (!e.isTrusted) return;
      const t = at();
      if (kind !== 'pointermove') globalThis.__skProbe.inputs.push({ at: t, kind });
      const want = globalThis.__skArmKind;
      if (!want) return;
      if (want === 'hover' && kind !== 'pointermove') return;
      if (want === 'wheel' && kind !== 'wheel') return;
      if (want === 'key' && kind !== 'keydown') return;
      if (want === 'click' && kind !== 'pointerdown' && kind !== 'keydown') return;
      if (want === 'frames' && kind !== 'wheel') return;
      globalThis.__skArmKind = null;
      globalThis.__vidlatPhysicalInput?.({ at: t, kind });
    }, true);
  }
  const hookedTransports = new WeakSet();
  const hookTransport = transport => {
    if (!transport || hookedTransports.has(transport)) return;
    hookedTransports.add(transport);
    try {
      transport.addEventListener?.('message', e => {
        if (typeof e?.data === 'string') recordControlMessage(e.data);
      });
    } catch {}
  };
  // Observe Selkies's active transport handle (WorkerWebSocket by default, or WebSocket fallback) without altering the carrier.
  let currentTransport = window.selkiesTransport;
  if (currentTransport) hookTransport(currentTransport);
  try {
    Object.defineProperty(window, 'selkiesTransport', {
      configurable: true,
      enumerable: true,
      get() { return currentTransport; },
      set(v) { currentTransport = v; hookTransport(v); },
    });
  } catch {}
  const NativeWorker = globalThis.Worker;
  if (typeof NativeWorker === 'function') {
    globalThis.Worker = new Proxy(NativeWorker, {
      construct(T, args) {
        const worker = Reflect.construct(T, args);
        worker.addEventListener('message', e => {
          if (e?.data?.type === 'message' && typeof e.data.data === 'string') recordControlMessage(e.data.data);
        });
        return worker;
      },
    });
  }
  const NativeWS = WebSocket;
  globalThis.WebSocket = new Proxy(NativeWS, {
    construct(T, args) {
      const ws = Reflect.construct(T, args);
      const origSend = ws.send.bind(ws);
      ws.send = data => {
        const len = typeof data === 'string' ? data.length : (data?.byteLength ?? data?.size ?? 0);
        globalThis.__skProbe.wsUpBytes += len;
        return origSend(data);
      };
      ws.addEventListener('message', e => {
        const len = typeof e.data === 'string' ? e.data.length : (e.data?.byteLength ?? e.data?.size ?? 0);
        globalThis.__skProbe.wsDownBytes += len;
        if (typeof e.data === 'string') recordControlMessage(e.data);
      });
      return ws;
    },
  });
}

const display = new OwnedDisplay(viewerRoot);
const cpu = new CpuSampler({ root: cfg.selkiesStateRoot ?? viewerRoot, viewerRoot });
let browser, network, pixels;
const trackPids = cfg.trackPids ?? {};

try {
  for (const entry of (Array.isArray(trackPids) ? trackPids : [])) {
    if (Number.isSafeInteger(entry?.pid) && entry.pid > 1) await cpu.track(entry.pid, entry.role ?? 'pipeline');
  }
  cpu.start();

  const denv = await display.start();
  pixels = await new PhysicalPixels(denv).start();

  if (cfg.shaped) {
    network = await startViewerNetwork(cfg.selkiesWssOrigin, {
      httpsOrigins: [cfg.selkiesOrigin],
      uplinkMbps: Number(cfg.uplinkMbps ?? 8),
      oneWayDelayMs: Number(cfg.oneWayDelayMs ?? 30),
    });
  }

  const chromeArgs = [
    '--no-sandbox',
    ...(cfg.viewerGpu ? [] : ['--disable-gpu']),
    '--disable-dev-shm-usage',
    '--js-flags=--max-old-space-size=1024',
    `--window-size=${viewportW},${viewportH}`,
    `--disk-cache-dir=${path.join(viewerRoot, 'cache')}`,
    `--force-device-scale-factor=${dpr}`,
    ...(cfg.spkiHash ? [`--ignore-certificate-errors-spki-list=${cfg.spkiHash}`] : []),
    ...(network ? [`--proxy-server=${network.proxyUrl}`] : []),
  ];

  browser = await chromium.launch({
    headless: false,
    executablePath: cfg.chromePath ?? '/usr/bin/google-chrome',
    args: chromeArgs,
    env: { ...process.env, ...denv, TMPDIR: tmpRoot },
  });

  const ctx = await browser.newContext({
    viewport: { width: viewportW, height: viewportH },
    deviceScaleFactor: dpr,
    ignoreHTTPSErrors: true,
  });
  await ctx.addInitScript(observeScript, { parserSrc: parseSelkiesStreamResolution.toString(), scale: dpr });

  const page = await ctx.newPage();
  page.setDefaultTimeout(20000);

  let armKind = 'click';
  await page.exposeBinding('__vidlatPhysicalInput', (_, v) => {
    if (!pixels.active) return;
    pixels.begin(v.at);
  });
  async function armPixels(roi, mode = 'latency', options = {}, kind = armKind) {
    const g = await pixels.arm(page, clampPhysicalRoi(roi, dpr), mode, options);
    await page.evaluate(k => { globalThis.__skArmKind = k; }, mode === 'frames' || mode === 'target_matches' ? (kind === 'frames' ? 'frames' : null) : kind);
    return g;
  }

  await page.goto(cfg.selkiesOrigin, { waitUntil: 'domcontentloaded' });
  await page.locator('#videoCanvas, #videoWorkerCanvas, #videoStream').first().waitFor({ state: 'attached', timeout: 60000 });
  await page.waitForTimeout(3500);
  const playBtn = page.getByRole('button', { name: 'Play Stream' });
  if (await playBtn.isVisible().catch(() => false)) await playBtn.click();
  await page.waitForTimeout(1000);
  if (await page.evaluate(() => Boolean(document.fullscreenElement))) await page.keyboard.press('Escape');

  const surface = () => page.locator('#videoCanvas:visible, #videoWorkerCanvas:visible, #videoStream:visible').first();

  // Measure the exact remote Chrome viewport origin (accounts for openbox titlebar + Chrome toolbar dynamically)
  let remoteOrigin = { ox: 0, oy: chromeToolbarH };
  async function refreshRemoteOrigin() {
    const o = await cdpEval('({ ox: window.screenX, oy: window.screenY + Math.max(0, window.outerHeight - window.innerHeight), outerH: window.outerHeight, innerH: window.innerHeight, sy: window.screenY })').catch(() => null);
    if (o && Number.isFinite(o.ox) && Number.isFinite(o.oy)) remoteOrigin = o;
    report.remote_origin = remoteOrigin;
    return remoteOrigin;
  }
  await refreshRemoteOrigin();

  async function mapRect(bounds) {
    const b = await surface().boundingBox();
    const k = Math.min(b.width / sourceW, b.height / sourceH);
    const ox = b.x + (b.width - sourceW * k) / 2;
    const oy = b.y + (b.height - sourceH * k) / 2;
    return {
      x: ox + (bounds.x + remoteOrigin.ox) * k,
      y: oy + (bounds.y + remoteOrigin.oy) * k,
      width: bounds.width * k,
      height: bounds.height * k,
      cx: ox + (bounds.x + remoteOrigin.ox + bounds.width / 2) * k,
      cy: oy + (bounds.y + remoteOrigin.oy + bounds.height / 2) * k,
    };
  }

  async function pageControl(selector) {
    const bounds = await cdpEval(`(()=>{
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return { x: r.x, y: r.y, width: r.width, height: r.height, value: el.value ?? null };
    })()`).catch(() => null);
    if (!bounds || bounds.width <= 0 || bounds.height <= 0) return null;
    const mapped = await mapRect(bounds);
    return { ...mapped, raw: bounds };
  }

  async function focusSurface() {
    const b = await surface().boundingBox();
    await page.mouse.click(b.x + b.width * 0.5, b.y + b.height * 0.15);
  }

  async function navigateViaOmnibox(url, expectedHost) {
    await focusSurface();
    await page.keyboard.press('Control+l');
    await page.waitForTimeout(250);
    await page.keyboard.type(url, { delay: 20 });
    await page.keyboard.press('Enter');
    const deadline = Date.now() + 20000;
    while (Date.now() < deadline) {
      const cur = await cdpEval('location.href').catch(() => null);
      if (cur && (!expectedHost || cur.includes(expectedHost))) {
        await page.waitForTimeout(1000);
        return cur;
      }
      await page.waitForTimeout(200);
    }
    throw new Error(`Selkies navigation timeout for ${url}`);
  }

  async function captureTarget(roi, filename) {
    const file = path.join(evidenceDir, filename);
    const g = await pixels.roi(page, clampPhysicalRoi(roi, dpr));
    await pixels.send('capture', { roi: g.roi, file }, 'capture');
    return file;
  }

  async function dismissWikiBanner(waitMs = 3500) {
    const sel = '.frb-icon-close, #centralNotice .frb-close, #centralNotice button[title*="Close" i], #centralNotice a[title*="Close" i], #centralNotice button[aria-label*="Close" i], #wmde-banner-app button.wmde-b-nav-button, #WMDE-Banner-Container button.wmde-b-nav-button, .wmde-banner button[aria-label*="Close" i], .wmde-banner .close-button, .wmde-banner-close, [class*="wmde-banner"] button[title*="Close" i]';
    const deadline = Date.now() + waitMs;
    while (Date.now() < deadline) {
      const close = await pageControl(sel);
      if (close) {
        await page.mouse.click(close.cx, close.cy);
        await page.waitForTimeout(800);
        return true;
      }
      await page.waitForTimeout(250);
    }
    return false;
  }

  const cpuStartAll = await cpu.sample();

  async function runResizeCell(label) {
    console.error(`[sk] ${label}`);
    const samples = [];
    const readSourceSize = () => cdpEval(`(() => {
      const r = globalThis.__skLastResize;
      const w = window.innerWidth, h = window.outerHeight, ih = window.innerHeight;
      const resizeAt = r && r.width === w && r.height === h ? r.at : null;
      return { width: w, height: h, innerHeight: ih, resizeAt };
    })()`).catch(() => null);
    const armSourceResizeHook = () => cdpEval(`(() => {
      if (!globalThis.__skResizeHooked) {
        globalThis.__skResizeHooked = true;
        globalThis.__skLastResize = null;
        window.addEventListener('resize', () => {
          globalThis.__skLastResize = {
            width: window.innerWidth,
            height: window.outerHeight,
            at: performance.timeOrigin + performance.now(),
          };
        });
      }
      globalThis.__skLastResize = null;
      return true;
    })()`).catch(() => false);
    const readSourceWidth = async () => (await readSourceSize())?.width ?? null;
    const readSourceHeight = async () => {
      const s = await readSourceSize();
      return s && Number.isFinite(s.innerHeight) && s.innerHeight > 0 && Number.isFinite(s.height) ? s.height : null;
    };
    const sleepMs = ms => page.waitForTimeout(ms);
    try {
      await navigateViaOmnibox('https://en.wikipedia.org/wiki/Web_browser', 'en.wikipedia.org');
      await page.waitForTimeout(2500);
      await dismissWikiBanner(5000);
      await page.waitForTimeout(600);
      await dismissWikiBanner(1000);
      const baseSurf = await surface().boundingBox();
      const smallTargetW = viewportW > 1500 ? 1440 : Math.max(900, viewportW - 320);
      const smallTargetH = viewportH > 960 ? 900 : Math.max(600, viewportH - 160);
      const roi = clampPhysicalRoi({ x: baseSurf.x + Math.min(420, Math.round(smallTargetW * 0.35)), y: baseSurf.y + 240, width: 360, height: 180 }, dpr);
      // Read Selkies's server-realized (width, height, seq, at) from its stream_resolution broadcast on the
      // active transport (WorkerWebSocket or WebSocket), never from the optimistically-resized local <canvas>.
      const readServerResolution = async () => page.evaluate(() => {
        const r = globalThis.__skProbe?.streamResolution;
        if (!r || !Number.isFinite(r.width) || !Number.isFinite(r.height) || r.width <= 0 || r.height <= 0) return null;
        return { width: r.width, height: r.height, seq: r.seq ?? 0, at: r.at ?? 0 };
      }).catch(() => null);
      const freshServerWidth = (minSeq = 0) => async () => {
        const r = await readServerResolution();
        return r && r.seq > minSeq ? r.width : null;
      };
      const freshServerHeight = (minSeq = 0) => async () => {
        const r = await readServerResolution();
        return r && r.seq > minSeq ? r.height : null;
      };
      // Warm up one XRandR resize round-trip (large -> small -> large) before capturing references
      // so initial Openbox/Chromium geometry and async Wikipedia banners are in steady state.
      await page.setViewportSize({ width: smallTargetW, height: smallTargetH });
      await page.waitForTimeout(2200);
      await dismissWikiBanner(1200);
      await page.setViewportSize({ width: viewportW, height: viewportH });
      await page.waitForTimeout(2200);
      await dismissWikiBanner(1200);
      await cdpEval('window.scrollTo(0, 0)').catch(() => {});
      await page.waitForTimeout(600);
      const largeRef = await captureSettledReference({
        readWidth: readSourceWidth,
        readAckWidth: freshServerWidth(0),
        readHeight: readSourceHeight,
        readAckHeight: freshServerHeight(0),
        capture: async () => { await dismissWikiBanner(400); await cdpEval('window.scrollTo(0, 0)').catch(() => {}); await page.waitForTimeout(250); return captureTarget(roi, 'target-selkies-c9-large.png'); },
        wantW: Math.floor(viewportW / 2) * 2,
        wantH: Math.floor(viewportH / 2) * 2,
        tolerancePx: 0,
        postWaitMs: 900,
        sleep: sleepMs,
      });
      if (!largeRef) throw new Error(`C9 large reference size not settled (want=${viewportW}x${viewportH})`);
      const { width: largeW, height: largeH, file: c9LargeTarget } = largeRef;
      const seqAfterLarge = (await readServerResolution())?.seq ?? 0;
      await page.setViewportSize({ width: smallTargetW, height: smallTargetH });
      const smallRef = await captureSettledReference({
        readWidth: readSourceWidth,
        readAckWidth: freshServerWidth(seqAfterLarge),
        readHeight: readSourceHeight,
        readAckHeight: freshServerHeight(seqAfterLarge),
        capture: async () => { await dismissWikiBanner(400); await cdpEval('window.scrollTo(0, 0)').catch(() => {}); await page.waitForTimeout(250); return captureTarget(roi, 'target-selkies-c9-small.png'); },
        wantW: Math.floor(smallTargetW / 2) * 2,
        wantH: Math.floor(smallTargetH / 2) * 2,
        prevW: largeW,
        tolerancePx: 0,
        postWaitMs: 1200,
        sleep: sleepMs,
      });
      if (!smallRef || Math.abs(largeW - smallRef.width) <= 100) {
        throw new Error(`C9 distinct target sizes not confirmed (large=${largeW}x${largeH} small=${smallRef?.width ?? 'null'}x${smallRef?.height ?? 'null'})`);
      }
      const { width: smallW, height: smallH, file: c9SmallTarget } = smallRef;
      const seqAfterSmall = (await readServerResolution())?.seq ?? 0;
      await page.setViewportSize({ width: viewportW, height: viewportH });
      // Poll specifically for a fresh server stream_resolution and calibrated largeW/largeH.
      const restoredW = await waitSettledWidth({
        readWidth: readSourceWidth,
        readAckWidth: freshServerWidth(seqAfterSmall),
        readHeight: readSourceHeight,
        readAckHeight: freshServerHeight(seqAfterSmall),
        wantW: largeW,
        wantH: largeH,
        prevW: smallW,
        tolerancePx: 32,
        sleep: sleepMs,
      });
      if (!restoredW) {
        throw new Error(`C9 restore to large size not confirmed (large=${largeW}x${largeH})`);
      }
      await page.waitForTimeout(1000);
      for (let i = 0; i < resizeTrials; i++) {
        const small = i % 2 === 0;
        const w = small ? smallTargetW : viewportW;
        const h = small ? smallTargetH : viewportH;
        const expectedStartW = small ? largeW : smallW;
        const expectedEndW = small ? smallW : largeW;
        const expectedStartH = small ? largeH : smallH;
        const expectedEndH = small ? smallH : largeH;
        let beforeW = null, beforeH = null;
        const startDeadline = Date.now() + 3000;
        while (Date.now() < startDeadline) {
          const cur = await readSourceSize();
          if (cur && Number.isFinite(cur.width) && Math.abs(cur.width - expectedStartW) <= 40 && Number.isFinite(cur.height) && Math.abs(cur.height - expectedStartH) <= 40) {
            beforeW = cur.width; beforeH = cur.height; break;
          }
          await page.waitForTimeout(25);
        }
        const beforeSeq = (await readServerResolution())?.seq ?? 0;
        await armSourceResizeHook();
        await armPixels(roi, 'target_matches', { target_file: small ? c9SmallTarget : c9LargeTarget, threshold: 20, columns: 4 }, 'click');
        const t0 = performance.timeOrigin + performance.now();
        pixels.begin(t0);
        // Require a fresh server stream_resolution broadcast (seq > beforeSeq) AND source reflow to (ackW, ackH),
        // bounding confirmedAt by the exact source Chrome resize event timestamp (or confirming poll completion)
        // so an intermediate crop between polls cannot be scored.
        const reflowPromise = (async () => {
          if (beforeW === null || beforeH === null) return { confirmed: false, width: null, height: null, confirmedAt: null };
          const deadline = Date.now() + 8000;
          while (Date.now() < deadline) {
            const [cur, ack] = await Promise.all([readSourceSize(), readServerResolution()]);
            const pollDone = performance.timeOrigin + performance.now();
            if (cur && ack && ack.seq > beforeSeq && ack.at >= t0 && validateResizeTransition({
              beforeW,
              afterW: cur.width,
              expectedStartW,
              expectedEndW,
              beforeH,
              afterH: cur.height,
              expectedStartH,
              expectedEndH,
              ackW: ack.width,
              ackH: ack.height,
            })) {
              const sourceAt = Number.isFinite(cur.resizeAt) && cur.resizeAt >= t0 ? cur.resizeAt : pollDone;
              return { confirmed: true, width: cur.width, height: cur.height, confirmedAt: Math.max(ack.at, sourceAt) };
            }
            await page.waitForTimeout(25);
          }
          return { confirmed: false, width: null, height: null, confirmedAt: null };
        })();
        await page.setViewportSize({ width: w, height: h });
        const reflow = await reflowPromise;
        // Wait after server stream_resolution + source reflow so Selkies's XRandR + encoder re-init + keyframe settles over WAN.
        await page.waitForTimeout(reflow.confirmed ? 2500 : 100);
        const res = await pixels.end(t0, performance.timeOrigin + performance.now());
        const sample = selectPostLayoutResizeSample(res.changes, t0, reflow);
        if (sample !== null) samples.push(sample);
        else report.errors.push(`C9 trial ${i}: reflowConfirmed=${reflow.confirmed} size=${reflow.width ?? 'null'}x${reflow.height ?? 'null'} before=${beforeW}x${beforeH} matches=${res.changes?.length ?? 0} minDiff=${res.min_target_diff ?? 'null'} settledAtEnd=${Boolean(res.settled_at_end)}`);
        await page.waitForTimeout(500);
      }
      await page.setViewportSize({ width: viewportW, height: viewportH });
    } catch (e) { report.errors.push(`C9: ${e.message}`); }
    report.cells.C9_resize = { samples, summary: summarize(samples) };
    await save();
  }

  if (cfg.onlyResize) {
    await runResizeCell('C9-only');
    report.status = 'OK';
    await save();
  }

  // --- C1: Click to paint (Wikipedia Day/Night toggle) ---
  if (!cfg.onlyResize) {
    console.error('[sk] C1');
    const samples = [];
    try {
      await navigateViaOmnibox('https://en.wikipedia.org/wiki/Web_browser', 'en.wikipedia.org');
      await refreshRemoteOrigin();
      await page.waitForTimeout(2500);
      await dismissWikiBanner();
      const day = (await pageControl('label[for="skin-client-pref-skin-theme-value-day"]')) ?? (await pageControl('#skin-client-pref-skin-theme-value-day'));
      const night = (await pageControl('label[for="skin-client-pref-skin-theme-value-night"]')) ?? (await pageControl('#skin-client-pref-skin-theme-value-night'));
      const bg = await mapRect({ x: 12, y: 520, width: 32, height: 32 });
      if (day && night) {
        await page.mouse.click(day.x + 12, day.cy);
        await page.waitForTimeout(1200);
        const bgRoi = { x: Math.round(bg.x), y: Math.round(bg.y), width: 32, height: 32 };
        const readTheme = async () => ({
          day: (await pageControl('label[for="skin-client-pref-skin-theme-value-day"]')) ?? (await pageControl('#skin-client-pref-skin-theme-value-day')),
          night: (await pageControl('label[for="skin-client-pref-skin-theme-value-night"]')) ?? (await pageControl('#skin-client-pref-skin-theme-value-night')),
        });
        let curDay = day, curNight = night;
        for (let i = 0; i < clickTrials; i++) {
          await dismissWikiBanner();
          const cur = await readTheme();
          if (cur.day && cur.night) ({ day: curDay, night: curNight } = cur);
          const dark = i % 2 === 0;
          const target = dark ? curNight : curDay;
          const g = await armPixels(bgRoi, 'latency', { luminance: dark ? [0, 110] : [180, 255] }, 'click');
          await page.mouse.click(target.x + 12, target.cy);
          const res = await pixels.result();
          if (Number.isFinite(res.latency_ms)) samples.push(res.latency_ms);
          else report.errors.push(`C1 trial ${i}: ${res.reason ?? 'null'} base=${g.baseline_mean?.toFixed?.(1)}`);
          await page.waitForTimeout(350);
        }
        await dismissWikiBanner();
        const finalTheme = await readTheme();
        if (finalTheme.day) curDay = finalTheme.day;
        await page.mouse.click(curDay.x + 12, curDay.cy);
        await page.waitForTimeout(800);
      } else {
        report.errors.push('C1: day/night toggle not found');
      }
    } catch (e) { report.errors.push(`C1: ${e.message}`); }
    report.cells.C1_click = { samples, summary: summarize(samples) };
    await save();
  }

  // --- C7: Scrolling ---
  if (!cfg.onlyResize) {
    console.error('[sk] C7');
    await dismissWikiBanner();
    const firstSamples = [];
    const surf = await surface().boundingBox();
    const scrollRoi = { x: Math.round(surf.x + surf.width * 0.35), y: Math.round(surf.y + surf.height * 0.35), width: 140, height: 140 };
    const cx = surf.x + surf.width * 0.55;
    const cy = surf.y + surf.height * 0.5;
    try {
      await page.mouse.move(cx, cy);
      for (let i = 0; i < scrollLatencyTrials; i++) {
        await armPixels(scrollRoi, 'latency', { threshold: 25, columns: 8 }, 'wheel');
        await page.mouse.wheel(0, i % 2 === 0 ? 180 : -180);
        const res = await pixels.result();
        if (Number.isFinite(res.latency_ms)) firstSamples.push(res.latency_ms);
        await page.waitForTimeout(800);
      }
    } catch (e) { report.errors.push(`C7a: ${e.message}`); }
    report.cells.C7a_scroll_first = { samples: firstSamples, summary: summarize(firstSamples) };

    const scrollConfigs = [
      ['C7b_scroll_120_20_fps', 120, 20],
      ['C7c_scroll_120_60_fps', 120, 60],
      ['C7d_scroll_16_60_fps', 16, 60],
    ];
    for (const [cellId, delta, hz] of scrollConfigs) {
      try {
        await page.mouse.move(cx, cy);
        await armPixels(scrollRoi, 'frames', {}, 'frames');
        const cpuBefore = await cpu.sample();
        const begin = Date.now();
        const steps = hz * scrollSeconds;
        for (let n = 0; n < steps; n++) {
          const dir = (Math.floor(n / (hz / 2)) % 2) ? -1 : 1;
          await page.mouse.wheel(0, dir * delta);
          const wait = begin + ((n + 1) * 1000) / hz - Date.now();
          if (wait > 0) await page.waitForTimeout(wait);
        }
        await page.waitForTimeout(300);
        const nativeFrames = await pixels.end(begin, begin + scrollSeconds * 1000);
        const span = cpuSpan(cpuBefore, await cpu.sample());
        report.cells[cellId] = { samples: [nativeFrames.fps], fps: nativeFrames.fps, frame_count: nativeFrames.changes.length, cpu: span };
      } catch (e) {
        report.errors.push(`${cellId}: ${e.message}`);
        report.cells[cellId] = { samples: [], fps: null };
      }
      await save();
    }

    // C7e: Inertial fling
    try {
      await page.mouse.move(cx, cy);
      await armPixels(scrollRoi, 'frames', {}, 'frames');
      const begin = Date.now();
      for (let burst = 0; burst < 4; burst++) {
        const dir = burst % 2 === 0 ? 1 : -1;
        for (let k = 0; k < 24; k++) {
          const dy = Math.max(12, Math.round(180 * Math.pow(0.86, k)));
          await page.mouse.wheel(0, dir * dy);
          await page.waitForTimeout(16);
        }
        await page.waitForTimeout(200);
      }
      const end = Date.now();
      await page.waitForTimeout(200);
      const nativeFrames = await pixels.end(begin, end);
      report.cells.C7e_scroll_fling_fps = { samples: [nativeFrames.fps], fps: nativeFrames.fps, frame_count: nativeFrames.changes.length };
    } catch (e) {
      report.errors.push(`C7e: ${e.message}`);
      report.cells.C7e_scroll_fling_fps = { samples: [], fps: null };
    }
    await save();
  }

  async function firstPlainTextControl() {
    const bounds = await cdpEval(`(()=>{
      window.scrollTo(0, 0);
      for (const p of document.querySelectorAll('#mw-content-text p')) {
        if ((p.textContent || '').trim().length < 60) continue;
        const w = document.createTreeWalker(p, NodeFilter.SHOW_TEXT);
        let node;
        while ((node = w.nextNode())) {
          const text = node.nodeValue || '';
          if (text.trim().length < 28) continue;
          const parent = node.parentElement;
          if (!parent || parent.closest('a, button, img, input, select')) continue;
          const startOff = text.search(/\\S/);
          const endOff = Math.min(text.length, startOff + 24);
          if (startOff < 0 || endOff - startOff < 16) continue;
          const range = document.createRange();
          range.setStart(node, startOff);
          range.setEnd(node, endOff);
          const r = range.getBoundingClientRect();
          if (r.width >= 90 && r.height >= 12 && r.height <= 36 && r.top >= 40 && r.bottom <= window.innerHeight - 30) {
            return { x: r.x, y: r.y, width: r.width, height: r.height };
          }
        }
      }
      return null;
    })()`).catch(() => null);
    if (!bounds) return null;
    const mapped = await mapRect(bounds);
    return { ...mapped, raw: bounds };
  }

  async function firstArticleLinkControl(matchText = 'application software') {
    const bounds = await cdpEval(`(()=>{
      window.scrollTo(0, 0);
      const want = ${JSON.stringify(matchText ? matchText.toLowerCase() : null)};
      const links = [...document.querySelectorAll('#mw-content-text p a[href]')];
      const pick = exact => {
        for (const a of links) {
          if (a.closest('.reference, sup, .hatnote, .infobox, .IPA, .rt-commentedText')) continue;
          const href = a.getAttribute('href') || '';
          const hrefPath = href.replace(/^https?:\\/\\/[^/]+/, '');
          const text = (a.textContent || '').trim();
          if (exact ? text.toLowerCase() !== exact : (!hrefPath.startsWith('/wiki/') || hrefPath.includes(':') || text.length < 8 || /^\\[\\d+\\]$/.test(text))) continue;
          const r = a.getBoundingClientRect();
          if (r.width >= 30 && r.height >= 12 && r.top >= 16 && r.bottom <= window.innerHeight - 16) {
            return { x: r.x, y: r.y, width: r.width, height: r.height, text };
          }
        }
        return null;
      };
      return (want && pick(want)) || pick(null);
    })()`).catch(() => null);
    if (!bounds) return null;
    const mapped = await mapRect(bounds);
    return { ...mapped, raw: bounds, text: bounds.text };
  }

  // --- C8: Text selection & drag ---
  if (!cfg.onlyResize) {
    console.error('[sk] C8');
    const samples = [];
    try {
      await navigateViaOmnibox('https://en.wikipedia.org/wiki/Web_browser', 'en.wikipedia.org');
      await refreshRemoteOrigin();
      await dismissWikiBanner();
      const p = await firstPlainTextControl();
      if (p) {
        const surf = await surface().boundingBox();
        const dragW = Math.min(160, Math.max(60, Math.round(p.width - 8)));
        const selRoi = { x: Math.round(p.x), y: Math.round(p.y - 2), width: dragW + 12, height: Math.max(24, Math.round(p.height + 6)) };
        const startX = p.x + 4;
        const startY = p.y + p.height / 2;
        for (let i = 0; i < dragTrials; i++) {
          await page.mouse.click(surf.x + 12, surf.y + 180);
          await page.waitForTimeout(250);
          await armPixels(selRoi, 'latency', { threshold: 15, columns: 6 }, 'click');
          await pixels.drag(page, startX, startY, startX + dragW, startY, 6);
          const res = await pixels.result();
          if (Number.isFinite(res.latency_ms)) samples.push(res.latency_ms);
          else report.errors.push(`C8 trial ${i}: ${res.reason ?? 'null'}`);
          await page.waitForTimeout(300);
        }
      } else {
        report.errors.push('C8: plain text not found');
      }
    } catch (e) { report.errors.push(`C8: ${e.message}`); }
    report.cells.C8_text_select = { samples, summary: summarize(samples) };
    await save();
  }

  // --- C3a, C3b, C4, C6, C5 ---
  if (!cfg.onlyResize) {
    console.error('[sk] C3/C4/C6/C5 targets');
    const headMapped = await mapRect({ x: 260, y: 80, width: 320, height: 110 });
    const headRoi = { x: Math.round(headMapped.x), y: Math.round(headMapped.y), width: Math.min(320, Math.round(headMapped.width)), height: Math.min(110, Math.round(headMapped.height)) };
    const wikiUrl = 'https://en.wikipedia.org/wiki/Web_browser';
    const mdnUrl = 'https://developer.mozilla.org/en-US/docs/Web/JavaScript';

    let wikiTarget, mdnTarget;
    try {
      await navigateViaOmnibox(wikiUrl, 'en.wikipedia.org');
      await dismissWikiBanner();
      await navigateViaOmnibox(mdnUrl, 'developer.mozilla.org');
      await page.waitForTimeout(1200);
      mdnTarget = await captureTarget(headRoi, 'target-selkies-mdn.png');

      await navigateViaOmnibox(wikiUrl, 'en.wikipedia.org');
      await cdpEval('window.scrollTo(0, 0)').catch(() => {});
      await page.waitForTimeout(1200);
      wikiTarget = await captureTarget(headRoi, 'target-selkies-wiki.png');

      await navigateViaOmnibox(mdnUrl, 'developer.mozilla.org');
      await page.waitForTimeout(900);
    } catch (e) { report.errors.push(`targets: ${e.message}`); }

    // C3a: URL bar typing / suggestion paint in Chrome omnibox
    console.error('[sk] C3a');
    {
      const samples = [];
      try {
        const surf = await surface().boundingBox();
        const omniRoi = { x: Math.round(surf.x + 140), y: Math.round(surf.y + 42), width: 320, height: 140 };
        for (let i = 0; i < urlSuggestTrials; i++) {
          await focusSurface();
          await page.keyboard.press('Control+l');
          await page.waitForTimeout(250);
          await page.keyboard.press('Backspace');
          await page.waitForTimeout(250);
          await armPixels(omniRoi, 'latency', { threshold: 6, columns: 3 }, 'key');
          await page.keyboard.press('w');
          const res = await pixels.result();
          if (Number.isFinite(res.latency_ms)) samples.push(res.latency_ms);
          await page.keyboard.press('Escape');
          await page.waitForTimeout(250);
        }
      } catch (e) { report.errors.push(`C3a: ${e.message}`); }
      report.cells.C3a_url_suggest = { samples, summary: summarize(samples) };
      await save();
    }

    // C3b: URL bar Enter to settled picture
    console.error('[sk] C3b');
    {
      const samples = [];
      try {
        if (wikiTarget && mdnTarget) {
          for (let i = 0; i < navTrials; i++) {
            const toWiki = i % 2 === 0;
            const url = toWiki ? wikiUrl : mdnUrl;
            const targetFile = toWiki ? wikiTarget : mdnTarget;
            await focusSurface();
            await page.keyboard.press('Control+l');
            await page.waitForTimeout(200);
            await page.keyboard.type(url, { delay: 15 });
            await page.waitForTimeout(200);
            await armPixels(headRoi, 'latency', { target_file: targetFile, threshold: 20, columns: 4 }, 'key');
            await page.keyboard.press('Enter');
            const res = await pixels.result();
            if (Number.isFinite(res.latency_ms)) samples.push(res.latency_ms);
            else report.errors.push(`C3b trial ${i}: ${res.reason ?? 'null'}`);
            await page.waitForTimeout(1000);
          }
        }
      } catch (e) { report.errors.push(`C3b: ${e.message}`); }
      report.cells.C3b_url_enter = { samples, summary: summarize(samples) };
      await save();
    }

    // C4 (Link click) & C6 (Back / Forward)
    console.error('[sk] C4/C6');
    {
      const linkSamples = [];
      const backSamples = [];
      const fwdSamples = [];
      try {
        await navigateViaOmnibox(wikiUrl, 'en.wikipedia.org');
        await refreshRemoteOrigin();
        await dismissWikiBanner();
        await cdpEval('window.scrollTo(0, 0)').catch(() => {});
        await page.waitForTimeout(700);
        let link = null;
        for (let w = 0; w < 25 && !link; w++) {
          link = await firstArticleLinkControl();
          if (!link) await page.waitForTimeout(200);
        }
        if (link) {
          const surf = await surface().boundingBox();
          // Warmup click -> move cursor away -> capture destTarget -> Back -> capture exact back-state c6WikiTarget -> Forward
          await page.mouse.click(link.cx, link.cy);
          await page.mouse.move(surf.x + 12, surf.y + 180);
          await page.waitForTimeout(2500);
          const destTarget = await captureTarget(headRoi, 'target-selkies-linkdest.png');
          await page.keyboard.press('Alt+ArrowLeft');
          await page.waitForTimeout(2000);
          await dismissWikiBanner();
          const c6WikiTarget = await captureTarget(headRoi, 'target-selkies-c6-wiki.png');
          await page.keyboard.press('Alt+ArrowRight');
          await page.waitForTimeout(1500);

          for (let i = 0; i < historyTrials; i++) {
            await armPixels(headRoi, 'latency', { target_file: c6WikiTarget, threshold: 20, columns: 4 }, 'key');
            await page.keyboard.press('Alt+ArrowLeft');
            const bRes = await pixels.result();
            if (Number.isFinite(bRes.latency_ms)) backSamples.push(bRes.latency_ms);
            else report.errors.push(`C6a trial ${i}: ${bRes.reason ?? 'null'}`);
            await page.waitForTimeout(900);

            await armPixels(headRoi, 'latency', { target_file: destTarget, threshold: 20, columns: 4 }, 'key');
            await page.keyboard.press('Alt+ArrowRight');
            const fRes = await pixels.result();
            if (Number.isFinite(fRes.latency_ms)) fwdSamples.push(fRes.latency_ms);
            else report.errors.push(`C6b trial ${i}: ${fRes.reason ?? 'null'}`);
            await page.waitForTimeout(900);
          }

          for (let i = 0; i < linkTrials; i++) {
            await page.keyboard.press('Alt+ArrowLeft');
            await page.waitForTimeout(1200);
            let lb = null;
            for (let w = 0; w < 15 && !lb; w++) {
              lb = await firstArticleLinkControl(link.text);
              if (!lb) await page.waitForTimeout(150);
            }
            lb ??= link;
            await armPixels(headRoi, 'latency', { target_file: destTarget, threshold: 20, columns: 4 }, 'click');
            await page.mouse.click(lb.cx, lb.cy);
            await page.mouse.move(surf.x + 12, surf.y + 180);
            const lRes = await pixels.result();
            if (Number.isFinite(lRes.latency_ms)) linkSamples.push(lRes.latency_ms);
            else report.errors.push(`C4 trial ${i}: ${lRes.reason ?? 'null'}`);
            await page.waitForTimeout(1000);
          }
        } else {
          report.errors.push('C4/C6: article link not found');
        }
      } catch (e) { report.errors.push(`C4/C6: ${e.message}`); }
      report.cells.C4_link_click = { samples: linkSamples, summary: summarize(linkSamples) };
      report.cells.C6a_back = { samples: backSamples, summary: summarize(backSamples) };
      report.cells.C6b_forward = { samples: fwdSamples, summary: summarize(fwdSamples) };
      await save();
    }

    // C5: Tab switch, New tab, Close tab
    console.error('[sk] C5');
    {
      const switchSamples = [];
      const newTabSamples = [];
      const closeTabSamples = [];
      try {
        await navigateViaOmnibox(wikiUrl, 'en.wikipedia.org');
        await refreshRemoteOrigin();
        await dismissWikiBanner();
        await cdpEval('window.scrollTo(0, 0)').catch(() => {});
        await page.waitForTimeout(1000);
        const c5WikiTarget = await captureTarget(headRoi, 'target-selkies-c5-wiki.png');
        // Open tab 2 -> MDN
        await page.keyboard.press('Control+t');
        await page.waitForTimeout(800);
        await page.keyboard.type(mdnUrl, { delay: 15 });
        await page.keyboard.press('Enter');
        await page.waitForTimeout(3000);
        const c5MdnTarget = await captureTarget(headRoi, 'target-selkies-c5-mdn.png');

        if (c5WikiTarget && c5MdnTarget) {
          for (let i = 0; i < tabTrials; i++) {
            const toFirst = i % 2 === 0;
            await armPixels(headRoi, 'latency', { target_file: toFirst ? c5WikiTarget : c5MdnTarget, threshold: 20, columns: 4 }, 'key');
            await page.keyboard.press(toFirst ? 'Control+1' : 'Control+2');
            const res = await pixels.result();
            if (Number.isFinite(res.latency_ms)) switchSamples.push(res.latency_ms);
            else report.errors.push(`C5a trial ${i}: ${res.reason ?? 'null'}`);
            await page.waitForTimeout(500);
          }
          // Close tab 2 (MDN) so Wiki is the single remaining tab -> closing New Tab always returns to Wiki
          await page.keyboard.press('Control+2');
          await page.waitForTimeout(400);
          await page.keyboard.press('Control+w');
          await page.waitForTimeout(800);
          for (let i = 0; i < tabLifecycleTrials; i++) {
            await armPixels(headRoi, 'latency', { threshold: 30, columns: 8 }, 'key');
            await page.keyboard.press('Control+t');
            const nRes = await pixels.result();
            if (Number.isFinite(nRes.latency_ms)) newTabSamples.push(nRes.latency_ms);
            await page.waitForTimeout(800);

            await armPixels(headRoi, 'latency', { target_file: c5WikiTarget, threshold: 20, columns: 4 }, 'key');
            await page.keyboard.press('Control+w');
            const cRes = await pixels.result();
            if (Number.isFinite(cRes.latency_ms)) closeTabSamples.push(cRes.latency_ms);
            else report.errors.push(`C5c trial ${i}: ${cRes.reason ?? 'null'}`);
            await page.waitForTimeout(700);
          }
        }
      } catch (e) { report.errors.push(`C5: ${e.message}`); }
      report.cells.C5a_tab_switch = { samples: switchSamples, summary: summarize(switchSamples) };
      report.cells.C5b_tab_new = { samples: newTabSamples, summary: summarize(newTabSamples) };
      report.cells.C5c_tab_close = { samples: closeTabSamples, summary: summarize(closeTabSamples) };
      await save();
    }
  }

  // --- C2a: Keystroke to paint (static Wikipedia search) ---
  if (!cfg.onlyResize) {
    console.error('[sk] C2a');
    const samples = [];
    try {
      await navigateViaOmnibox('https://www.wikipedia.org/', 'www.wikipedia.org');
      await refreshRemoteOrigin();
      const input = await pageControl('#searchInput');
      console.error('[sk] C2a input', JSON.stringify({ input, remoteOrigin }));
      if (input) {
        await page.mouse.click(input.cx, input.cy);
        await page.waitForTimeout(400);
        const roi = { x: Math.round(input.x + 6), y: Math.round(input.y + 4), width: Math.min(128, Math.round(input.width - 12)), height: Math.min(40, Math.round(input.height - 8)) };
        for (let i = 0; i < typingTrials; i++) {
          await armPixels(roi, 'latency', { threshold: 6, columns: 3, caret_columns: 3 }, 'key');
          await page.keyboard.press('m');
          const res = await pixels.result();
          if (Number.isFinite(res.latency_ms)) samples.push(res.latency_ms);
          else {
            const st = await cdpEval('({ active: document.activeElement?.id, val: document.getElementById("searchInput")?.value })').catch(() => null);
            report.errors.push(`C2a trial ${i}: ${res.reason ?? 'null'} st=${JSON.stringify(st)}`);
          }
          await page.waitForTimeout(120);
          await page.keyboard.press('Backspace');
          await page.waitForTimeout(250);
        }
      } else {
        report.errors.push('C2a: #searchInput not found');
      }
    } catch (e) { report.errors.push(`C2a: ${e.message}`); }
    report.cells.C2a_key_static = { samples, summary: summarize(samples) };
    await save();
  }

  // --- C2b (Animated keystroke) + C10a (Hover) + C10b (60fps Animated Canvas) ---
  if (!cfg.onlyResize && cfg.fixtureUrl) {
    console.error('[sk] C2b/C10');
    try {
      await navigateViaOmnibox(cfg.fixtureUrl, '127.0.0.1');
      await page.waitForTimeout(1000);
      await refreshRemoteOrigin();

      // C2b
      const animSamples = [];
      const inCtrl = await pageControl('#animInput');
      console.error('[sk] C2b inCtrl', JSON.stringify({ inCtrl, remoteOrigin }));
      if (inCtrl) {
        await page.mouse.click(inCtrl.cx, inCtrl.cy);
        await page.waitForTimeout(350);
        const roi = { x: Math.round(inCtrl.x + 8), y: Math.round(inCtrl.y + 6), width: 120, height: 32 };
        for (let i = 0; i < animTypingTrials; i++) {
          await armPixels(roi, 'latency', { threshold: 10, columns: 4, caret_columns: 3 }, 'key');
          await page.keyboard.press('a');
          const res = await pixels.result();
          if (Number.isFinite(res.latency_ms)) animSamples.push(res.latency_ms);
          else {
            const st = await cdpEval('({ active: document.activeElement?.id, val: document.getElementById("animInput")?.value })').catch(() => null);
            report.errors.push(`C2b trial ${i}: ${res.reason ?? 'null'} st=${JSON.stringify(st)}`);
          }
          await page.waitForTimeout(150);
          await page.keyboard.press('Backspace');
          await page.waitForTimeout(250);
        }
      }
      report.cells.C2b_key_animated = { samples: animSamples, summary: summarize(animSamples) };

      // C10a Hover: move mouse onto LEFT half of #hoverBtn, observe RIGHT half so cursor never enters ROI
      const hoverSamples = [];
      const btn = await pageControl('#hoverBtn');
      if (btn) {
        const roi = { x: Math.round(btn.x + 120), y: Math.round(btn.y + 8), width: 80, height: 30 };
        for (let i = 0; i < hoverTrials; i++) {
          await page.mouse.move(btn.x - 40, btn.cy);
          await page.waitForTimeout(350);
          await armPixels(roi, 'latency', { luminance: [0, 80] }, 'hover');
          await page.mouse.move(btn.x + 24, btn.cy);
          const res = await pixels.result();
          if (Number.isFinite(res.latency_ms)) hoverSamples.push(res.latency_ms);
          else {
            const hov = await cdpEval('Boolean(document.querySelector("#hoverBtn:hover"))').catch(() => null);
            report.errors.push(`C10a trial ${i}: ${res.reason ?? 'null'} hov=${hov}`);
          }
          await page.waitForTimeout(250);
        }
      }
      report.cells.C10a_hover = { samples: hoverSamples, summary: summarize(hoverSamples) };

      // C10b 60fps Animated Canvas
      const stage = await pageControl('#stage');
      if (stage) {
        const animRoi = { x: Math.round(stage.x + 12), y: Math.round(stage.y + 12), width: 96, height: 96 };
        await armPixels(animRoi, 'frames', {}, 'click');
        const cpuBefore = await cpu.sample();
        const begin = Date.now();
        pixels.begin(begin);
        await page.waitForTimeout(4000);
        const nativeFrames = await pixels.end(begin, begin + 4000);
        report.cells.C10b_anim_fps = { samples: [nativeFrames.fps], fps: nativeFrames.fps, frame_count: nativeFrames.changes.length, cpu: cpuSpan(cpuBefore, await cpu.sample()) };
      } else {
        report.cells.C10b_anim_fps = { samples: [], fps: null };
      }
    } catch (e) { report.errors.push(`C2b/C10: ${e.message}`); }
    await save();
  }

  // --- C9: Viewport resize ---
  // Skip inside pinned --enable-resize=false|locked session when supervisor runs a dedicated
  // --enable-resize=true resize session so C9 measures real remote X11 + Chrome viewport reflow.
  if (!cfg.skipResize && !cfg.onlyResize) {
    await runResizeCell('C9');
  }

  report.cpu_total = cpuSpan(cpuStartAll, await cpu.sample());
  const pMetrics = await page.evaluate(() => globalThis.__skProbe);
  report.bytes = { ws_down: pMetrics.wsDownBytes, ws_up: pMetrics.wsUpBytes };
  report.network = network ? await network.snapshot() : { rttMs: null };
  report.status = 'OK';
  await ctx.close();
} catch (e) {
  report.status = 'FAIL';
  report.error = e.message;
  process.exitCode = 1;
} finally {
  report.cpu_samples = cpu.samples;
  await cpu.close();
  await browser?.close().catch(() => {});
  await network?.close().catch(() => {});
  await pixels?.close().catch(() => {});
  await display.close().catch(() => {});
  await rm(tmpRoot, { recursive: true, force: true }).catch(() => {});
  await save();
  console.log(JSON.stringify({ arm: 'selkies', status: report.status, error: report.error, errors: report.errors }));
}
