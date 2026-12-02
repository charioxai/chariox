// Chariox-arm 10-cell probe mirroring probe-selkies.mjs against the new web UI Browser view.
// Drives real trusted Playwright input only; observes actual X11 pixels via PhysicalPixels.
import { createRequire } from 'node:module';
import { readFile, writeFile, mkdir, rm } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { PhysicalPixels } from './native-observer.mjs';
import { OwnedDisplay } from './viewer-display.mjs';
import { startViewerNetwork } from './viewer-network.mjs';
import { CpuSampler, cpuSpan } from '../drill-cpu.mjs';
import { buildCellCarrierRecord, captureSettledReference, clampPhysicalRoi, classifyCharioxCarrier, createCarrierObserver, evaluateResizeSample, isMirrorPageSettled, resolveTrialPlan, selectPostLayoutResizeSample, summarize, validateResizeTransition, waitSettledWidth } from './probe-cells.mjs';

const require = createRequire(process.env.VIDHOPS_TOOLS_PKG ?? '/home/user/probe-tools/package.json');
const { chromium } = require('playwright-core');

const [,, configPath, evidenceDir] = process.argv;
if (!configPath || !evidenceDir) {
  console.error('Usage: node probe-chariox.mjs <config.json> <evidenceDir>');
  process.exit(2);
}

const cfg = JSON.parse(await readFile(configPath, 'utf8'));
await mkdir(evidenceDir, { recursive: true });
const viewerRoot = path.join(evidenceDir, 'viewer');
const tmpRoot = path.join(os.tmpdir(), `cx-vc-${process.pid}-${Date.now()}`);
await mkdir(viewerRoot, { recursive: true });
await mkdir(tmpRoot, { recursive: true });
process.env.VIDHOPS_EVIDENCE_ROOT = evidenceDir;

const dpr = Number(cfg.dpr ?? 1);
const viewportW = Number(cfg.viewportWidth ?? 1920);
const viewportH = Number(cfg.viewportHeight ?? 1080);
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
  arm: 'chariox',
  status: 'RUNNING',
  dpr,
  viewport: [viewportW, viewportH],
  path: cfg.shaped ? 'hosted-relay-shaped' : 'direct',
  one_way_delay_ms: cfg.shaped ? Number(cfg.oneWayDelayMs ?? 30) : 0,
  uplink_mbps: cfg.shaped ? Number(cfg.uplinkMbps ?? 8) : null,
  cells: {},
  cell_carriers: {},
  paint_modes: [],
  nav_breakdown: {},
  nav_diagnostics: [],
  bytes: { ws_down: 0, ws_up: 0 },
  errors: [],
};

const save = () => writeFile(path.join(evidenceDir, 'chariox-results.json'), JSON.stringify(report, null, 2));

function observeScript(observerOpts) {
  const at = () => performance.timeOrigin + performance.now();
  const carrier = globalThis.__createCarrierObserver(observerOpts ?? {});
  globalThis.__cxCarrier = carrier;
  globalThis.__cxProbe = {
    inputs: [],
    get wsDownBytes() { return carrier.state.wsDownBytes; },
    get wsUpBytes() { return carrier.state.wsUpBytes; },
    get wsUrls() { return carrier.state.wsUrls; },
    get wsSockets() { return carrier.state.wsSockets; },
    get rtcDownBytes() { return carrier.state.rtcDownBytes; },
    get rtcUpBytes() { return carrier.state.rtcUpBytes; },
    get rtcOpenCount() { return carrier.state.rtcOpenCount; },
    get rtcCloseCount() { return carrier.state.rtcCloseCount; },
    get rtcLabels() { return carrier.state.rtcLabels; },
    painted: 0,
    navigated: 0,
    rtts: [],
    navDiagnostics: [],
  };
  document.addEventListener('chariox-browser-diagnostic', e => {
    const d = e?.detail;
    if (!d || !/^(?:navigation_|handover_)/.test(String(d.stage ?? ''))) return;
    if (globalThis.__cxProbe.navDiagnostics.length < 300) {
      globalThis.__cxProbe.navDiagnostics.push({ at: at(), stage: d.stage, reason: d.reason, detail: d.detail });
    }
  }, true);
  globalThis.__cxArmKind = null;
  const hookedTargets = new WeakSet();
  const hookTarget = target => {
    if (!target || hookedTargets.has(target)) return;
    hookedTargets.add(target);
    for (const kind of ['pointerdown', 'keydown', 'wheel', 'pointermove']) {
      try {
        target.addEventListener(kind, e => {
          if (!e.isTrusted) return;
          const t = at();
          if (kind !== 'pointermove') globalThis.__cxProbe.inputs.push({ at: t, kind });
          const want = globalThis.__cxArmKind;
          if (!want) return;
          if (want === 'hover' && kind !== 'pointermove') return;
          if (want === 'wheel' && kind !== 'wheel') return;
          if (want === 'key' && kind !== 'keydown') return;
          if (want === 'click' && kind !== 'pointerdown' && kind !== 'keydown') return;
          if (want === 'frames' && kind !== 'wheel') return;
          globalThis.__cxArmKind = null;
          globalThis.__vidlatPhysicalInput?.({ at: t, kind });
        }, true);
      } catch {}
    }
  };
  hookTarget(window);
  const scanIframes = () => {
    for (const f of document.querySelectorAll('iframe')) {
      try {
        if (f.contentWindow) hookTarget(f.contentWindow);
      } catch {}
    }
  };
  setInterval(scanIframes, 150);
  const NativeWS = WebSocket;
  globalThis.WebSocket = new Proxy(NativeWS, {
    construct(T, args) {
      const ws = Reflect.construct(T, args);
      const url = typeof args[0] === 'string' ? args[0] : '';
      const sockId = carrier.onWsOpen(url);
      const origSend = ws.send.bind(ws);
      ws.send = data => {
        carrier.onWsFrame(sockId, data, true);
        return origSend(data);
      };
      ws.addEventListener('message', e => {
        carrier.onWsFrame(sockId, e.data, false);
      });
      return ws;
    },
  });
  const hookedChannels = new WeakSet();
  const hookDataChannel = ch => {
    if (!ch || hookedChannels.has(ch)) return ch;
    hookedChannels.add(ch);
    const label = typeof ch.label === 'string' ? ch.label : '';
    let chId = null;
    const ensureOpen = () => {
      if (chId === null) chId = carrier.onRtcOpen(label);
      return chId;
    };
    if (ch.readyState === 'open') ensureOpen();
    ch.addEventListener('open', ensureOpen);
    ch.addEventListener('close', () => {
      if (chId !== null) carrier.onRtcClose(chId);
    });
    const origSend = ch.send.bind(ch);
    ch.send = data => {
      carrier.onRtcFrame(ensureOpen(), data, true);
      return origSend(data);
    };
    ch.addEventListener('message', e => {
      carrier.onRtcFrame(ensureOpen(), e.data, false);
    });
    return ch;
  };
  if (typeof globalThis.RTCPeerConnection === 'function') {
    const NativePC = globalThis.RTCPeerConnection;
    const origCreateDC = NativePC.prototype.createDataChannel;
    if (typeof origCreateDC === 'function') {
      NativePC.prototype.createDataChannel = function (...args) {
        return hookDataChannel(origCreateDC.apply(this, args));
      };
    }
    globalThis.RTCPeerConnection = new Proxy(NativePC, {
      construct(T, args) {
        const pc = Reflect.construct(T, args);
        pc.addEventListener('datachannel', e => hookDataChannel(e.channel));
        return pc;
      },
    });
  }
  window.addEventListener('chariox:browser-painted', () => { globalThis.__cxProbe.painted++; }, true);
  window.addEventListener('chariox:browser-navigated', () => { globalThis.__cxProbe.navigated++; }, true);
}

const display = new OwnedDisplay(viewerRoot);
const cpu = new CpuSampler({ root: cfg.kernelStateRoot ?? viewerRoot, viewerRoot });
let browser, network, pixels;
const consoleErrors = [];
const trackPids = cfg.trackPids ?? {};

try {
  for (const entry of (Array.isArray(trackPids) ? trackPids : [])) {
    if (Number.isSafeInteger(entry?.pid) && entry.pid > 1) await cpu.track(entry.pid, entry.role ?? 'pipeline');
  }
  cpu.start();

  const denv = await display.start();
  pixels = await new PhysicalPixels(denv).start();

  if (cfg.shaped) {
    network = await startViewerNetwork(cfg.relayOrigin, {
      httpsOrigins: cfg.webOrigin.startsWith('https:') ? [cfg.webOrigin] : [],
      uplinkMbps: Number(cfg.uplinkMbps ?? 8),
      oneWayDelayMs: Number(cfg.oneWayDelayMs ?? 30),
    });
  }

  const webAuthority = new URL(cfg.webOrigin).host;
  const chromeArgs = [
    '--no-sandbox',
    ...(cfg.viewerGpu ? [] : ['--disable-gpu']),
    '--disable-dev-shm-usage',
    '--js-flags=--max-old-space-size=1024',
    `--window-size=${viewportW},${viewportH}`,
    `--disk-cache-dir=${path.join(viewerRoot, 'cache')}`,
    `--force-device-scale-factor=${dpr}`,
    ...(cfg.spkiHash ? [`--ignore-certificate-errors-spki-list=${cfg.spkiHash}`] : []),
    ...(network ? [`--proxy-server=${network.proxyUrl}`, `--proxy-bypass-list=<-loopback>;${webAuthority}`] : []),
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
    ...(cfg.colorScheme ? { colorScheme: cfg.colorScheme } : {}),
  });
  await ctx.addInitScript({
    content: `(() => {\nconst __createCarrierObserver = ${createCarrierObserver.toString()};\nglobalThis.__createCarrierObserver = __createCarrierObserver;\n(${observeScript.toString()})(${JSON.stringify({ kernelPort: cfg.kernelPort ?? null, relayOrigin: cfg.relayOrigin ?? null })});\n})();`,
  });
  if (cfg.forceCarrier === 'relay' && cfg.daemonId) {
    await ctx.addInitScript(id => {
      localStorage.setItem(`chariox.kernel.local-direct.${id}`, 'disabled');
    }, cfg.daemonId);
  } else if (cfg.forceCarrier === 'direct' && cfg.daemonId) {
    await ctx.addInitScript(id => {
      localStorage.setItem(`chariox.kernel.local-direct.${id}`, 'granted');
      localStorage.setItem(`chariox.kernel.local-direct-only.${id}`, 'granted');
    }, cfg.daemonId);
  }

  const page = await ctx.newPage();
  page.setDefaultTimeout(20000);

  let armKind = 'click';
  await page.exposeBinding('__vidlatPhysicalInput', (_, v) => {
    if (!pixels.active) return;
    pixels.begin(v.at);
  });
  async function armPixels(roi, mode = 'latency', options = {}, kind = armKind) {
    const g = await pixels.arm(page, clampPhysicalRoi(roi, dpr), mode, options);
    await page.evaluate(k => { globalThis.__cxArmKind = k; }, mode === 'frames' ? (kind === 'frames' ? 'frames' : null) : kind);
    return g;
  }
  async function withTimeout(promise, ms, label) {
    let timer;
    try {
      return await Promise.race([
        promise,
        new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(`${label} timeout (${ms}ms)`)), ms); }),
      ]);
    } finally { clearTimeout(timer); }
  }
  if (network) network.attach(page);

  // Also capture relay RTT logs and console/page/HTTP errors for diagnostics
  const rtts = [];
  page.on('pageerror', err => consoleErrors.push(`pageerror: ${err.message}`));
  page.on('response', async res => {
    if (res.status() >= 400 && !res.url().includes('removal-notices') && consoleErrors.length < 40) {
      const body = await res.text().catch(() => '');
      consoleErrors.push(`HTTP ${res.status()} ${res.url()}: ${body.slice(0, 220)}`);
    }
  });
  page.on('console', msg => {
    const text = msg.text();
    if (msg.type() === 'error' || msg.type() === 'warning' || text.includes('relay_') || text.includes('kernel')) {
      if (consoleErrors.length < 40) consoleErrors.push(`${msg.type()}: ${text.slice(0, 220)}`);
    }
    if (!text.includes('relay_request_succeeded')) return;
    const h = msg.args()[1];
    if (!h) return;
    h.evaluate(v => v?.rttMs).then(ms => { if (Number.isFinite(ms)) rtts.push(ms); }).catch(() => {});
  });

  // Boot the Cloud web app -> open Room -> open Browser window
  await page.goto(`${cfg.webOrigin}/terminal`, { waitUntil: 'domcontentloaded' });
  await page.waitForFunction(() => document.documentElement.dataset.terminalBoot === 'ready', { timeout: 60000 });
  await page.waitForTimeout(800);

  // Open existing room or create a new room so BrowserWindow mounts RoomBrowser
  const openRoomBtn = page.locator('[data-action="open-room"]').first();
  if (await openRoomBtn.isVisible().catch(() => false)) {
    await openRoomBtn.click();
    await page.waitForTimeout(600);
  } else {
    const newRoomBtn = page.locator('[data-action="open-new-room"], [data-feature-new="room"]').first();
    if (await newRoomBtn.isVisible().catch(() => false)) {
      await newRoomBtn.click();
      const createBtn = page.locator('.create-room-button').first();
      await createBtn.waitFor({ state: 'visible', timeout: 10000 });
      await createBtn.click();
      await page.waitForTimeout(1500);
    }
  }

  // Ensure any popup overlay is closed before clicking Browser
  if (await page.locator('.app-popup-layer').isVisible().catch(() => false)) {
    await page.keyboard.press('Escape');
    await page.waitForTimeout(300);
  }

  const browserFeatureBtn = page.locator('button[data-feature="browser"]').first();
  if (await browserFeatureBtn.isVisible().catch(() => false)) {
    await browserFeatureBtn.click();
  }

  const addressInput = page.locator('input.kernel-browser-omnibox[aria-label="Browser address"]').first();
  await addressInput.waitFor({ state: 'visible', timeout: 45000 });

  // Maximize Browser view to full 1080p parity with Selkies (collapse sidebar + maximize Browser window)
  const sidebarToggle = page.locator('[data-action="toggle-sidebar"]').first();
  if (await sidebarToggle.isVisible().catch(() => false)) {
    const expanded = await sidebarToggle.getAttribute('aria-expanded').catch(() => null);
    if (expanded === 'true') {
      await sidebarToggle.click();
      await page.waitForTimeout(300);
    }
  }
  const maxWinBtn = page.locator('.window-frame:has([data-browser-window]) [data-action="maximize-window"], [data-room-secondary-fullscreen]').first();
  if (await maxWinBtn.isVisible().catch(() => false)) {
    const label = (await maxWinBtn.getAttribute('aria-label').catch(() => '')) ?? '';
    if (!/restore/i.test(label)) {
      await maxWinBtn.click();
      await page.waitForTimeout(500);
    }
  }

  const activeSurface = () => page.locator('.kernel-browser-layer:not([inert]) .kernel-browser-page-surface').first();
  const activeMirrorIframe = () => page.locator('.kernel-browser-layer:not([inert]) .kernel-browser-mirror iframe[title="Mirrored kernel browser page"]:not([inert])').first();

  async function waitForPageSettled(expectedTarget, timeoutMs = 25000, preferMirror = true) {
    const deadline = Date.now() + timeoutMs;
    let firstVideoAt = null;
    while (Date.now() < deadline) {
      const info = await page.evaluate(sel => {
        const surface = document.querySelector('.kernel-browser-layer:not([inert]) .kernel-browser-page-surface');
        if (!surface) return null;
        const iframe = document.querySelector(sel);
        return {
          mode: surface.dataset.paintMode ?? null,
          url: surface.dataset.browserUrl ?? '',
          docId: surface.dataset.browserDocument ?? null,
          mirrorDocument: iframe?.dataset?.mirrorDocument ?? null,
          mirrorSequence: iframe?.dataset?.mirrorSequence ?? null,
          hasBody: Boolean(iframe?.contentDocument?.body),
        };
      }, MIRROR_SEL).catch(() => null);
      if (isMirrorPageSettled(info, expectedTarget, preferMirror)) {
        if (info.mode === 'mirror') {
          report.paint_modes.push({ at: Date.now(), mode: info.mode, url: info.url });
          await page.waitForTimeout(600);
          return info;
        }
        if (info.mode === 'video' && !preferMirror) {
          firstVideoAt ??= Date.now();
          if (Date.now() - firstVideoAt >= 300) {
            report.paint_modes.push({ at: Date.now(), mode: info.mode, url: info.url });
            await page.waitForTimeout(600);
            return info;
          }
        }
      }
      await page.waitForTimeout(150);
    }
    throw new Error(`Chariox page settle timeout for ${expectedTarget}`);
  }

  async function navigateViaBar(url, expectedHost, needMirror = false) {
    await addressInput.click();
    await page.keyboard.press('Control+a');
    await addressInput.fill(url);
    await page.keyboard.press('Enter');
    return waitForPageSettled(expectedHost, 20000, needMirror);
  }

  // Never call frame.evaluate() on sandbox="allow-same-origin" (no allow-scripts):
  // read mirror DOM geometry directly via parent-side iframe.contentDocument.
  const MIRROR_SEL = '.kernel-browser-layer:not([inert]) .kernel-browser-mirror iframe[title="Mirrored kernel browser page"]:not([inert])';

  async function boxInPage(selector) {
    return page.evaluate(({ mirrorSel, sel }) => {
      const iframe = document.querySelector(mirrorSel);
      const doc = iframe?.contentDocument;
      if (!iframe || !doc) return null;
      const el = doc.querySelector(sel);
      if (!el) return null;
      const r = el.getBoundingClientRect();
      if (r.width <= 0 || r.height <= 0) return null;
      const f = iframe.getBoundingClientRect();
      return { x: f.x + r.x, y: f.y + r.y, width: r.width, height: r.height };
    }, { mirrorSel: MIRROR_SEL, sel: selector }).catch(() => null);
  }

  // Kernel-confirmed remote CSS viewport width from Mirror2 layout_delta (never local viewer CSS size).
  async function remoteMirrorWidth() {
    return page.evaluate(mirrorSel => {
      const iframe = document.querySelector(mirrorSel);
      const w = Number(iframe?.dataset?.mirrorCssWidth);
      return Number.isFinite(w) && w > 0 ? w : null;
    }, MIRROR_SEL).catch(() => null);
  }

  async function clampRoi(box) {
    const s = await activeSurface().boundingBox();
    return clampPhysicalRoi({
      x: Math.max(s.x, Math.round(box.x)),
      y: Math.max(s.y, Math.round(box.y)),
      width: Math.round(box.width),
      height: Math.round(box.height),
    }, dpr);
  }

  async function captureTarget(roi, filename) {
    const file = path.join(evidenceDir, filename);
    const g = await pixels.roi(page, clampPhysicalRoi(roi, dpr));
    await pixels.send('capture', { roi: g.roi, file }, 'capture');
    return file;
  }

  // Dismiss Wikipedia fundraising banner if present (polls briefly for late-loading CentralNotice, symmetric with Selkies).
  async function dismissWikiBanner(waitMs = 3500) {
    const sel = '.frb-icon-close, #centralNotice .frb-close, #centralNotice button[title*="Close" i], #centralNotice a[title*="Close" i], #centralNotice button[aria-label*="Close" i], #wmde-banner-app button.wmde-b-nav-button, #WMDE-Banner-Container button.wmde-b-nav-button, .wmde-banner button[aria-label*="Close" i], .wmde-banner .close-button, .wmde-banner-close, [class*="wmde-banner"] button[title*="Close" i]';
    const deadline = Date.now() + waitMs;
    while (Date.now() < deadline) {
      const closeBox = await boxInPage(sel);
      if (closeBox) {
        await page.mouse.click(closeBox.x + closeBox.width / 2, closeBox.y + closeBox.height / 2);
        await page.waitForTimeout(800);
        return true;
      }
      await page.waitForTimeout(250);
    }
    return false;
  }

  const snapshotCarrierCounts = async (regionSelector = null) => page.evaluate((sel) => {
    const surface = document.querySelector('.kernel-browser-layer:not([inert]) .kernel-browser-page-surface');
    const paintMode = surface?.dataset?.paintMode ?? null;
    const findDisplaySubIds = () => {
      const ids = [];
      if (paintMode === 'video') {
        const id = surface?.querySelector('canvas[data-display-sub-id]')?.dataset?.displaySubId;
        if (id) ids.push(id);
        return ids;
      }
      const rootIframe = surface?.querySelector('iframe[title="Mirrored kernel browser page"]:not([inert])');
      const rootDoc = rootIframe?.contentDocument;
      if (!rootDoc) return ids;
      if (sel) {
        const el = rootDoc.querySelector(sel);
        const id = el?.dataset?.charioxDisplaySubId;
        if (id) ids.push(id);
        return ids;
      }
      const visit = (root) => {
        if (!root?.querySelectorAll) return;
        for (const el of root.querySelectorAll('[data-chariox-display-sub-id]')) {
          const id = el.dataset?.charioxDisplaySubId;
          if (id) ids.push(id);
        }
        for (const el of root.querySelectorAll('*')) {
          if (el.shadowRoot) visit(el.shadowRoot);
          if (el.localName === 'iframe') {
            try { if (el.contentDocument) visit(el.contentDocument); } catch {}
          }
        }
      };
      visit(rootDoc);
      return ids;
    };
    const displaySubIds = findDisplaySubIds();
    return globalThis.__cxCarrier?.snapshot(paintMode, {
      displaySubId: displaySubIds[0] ?? null,
      displaySubIds,
      requireExplicitDisplayId: true,
    }) ?? null;
  }, regionSelector).catch(() => null);

  const allTrackedDisplaySubIds = new Set();
  const trackSubIds = snap => {
    for (const id of snap?.trackedDisplaySubIds ?? []) allTrackedDisplaySubIds.add(id);
    return snap;
  };
  const cpuStartAll = await cpu.sample();
  const carrierStartAll = trackSubIds(await snapshotCarrierCounts());
  const diffCarrier = (before, after, opts = {}) => {
    trackSubIds(before);
    trackSubIds(after);
    for (const id of opts?.displaySubIds ?? []) allTrackedDisplaySubIds.add(id);
    return buildCellCarrierRecord(before, after, {
      ...opts,
      paintModes: [before?.paintMode, after?.paintMode].filter(Boolean),
    });
  };
  const recordCellCarrier = async (cellIds, before, opts) => {
    const after = trackSubIds(await snapshotCarrierCounts());
    const delta = diffCarrier(before, after, opts);
    for (const id of cellIds) report.cell_carriers[id] = delta;
  };
  const createCarrierAccumulator = () => ({
    valid: false,
    missing: false,
    totals: {
      relayWsDown: 0,
      relayWsUp: 0,
      relayAuthFrames: 0,
      relayMirrorFrames: 0,
      relayDisplayFrames: 0,
      relayDataFrames: 0,
      directWsDown: 0,
      directWsUp: 0,
      directMirrorFrames: 0,
      directDisplayFrames: 0,
      rtcDown: 0,
      rtcUp: 0,
      rtcOpen: 0,
      rtcCloseCount: 0,
    },
    add(before, after) {
      if (!before || !after) { this.missing = true; return; }
      this.valid = true;
      for (const k of ['relayWsDown', 'relayWsUp', 'relayAuthFrames', 'relayMirrorFrames', 'relayDisplayFrames', 'relayDataFrames', 'directWsDown', 'directWsUp', 'directMirrorFrames', 'directDisplayFrames', 'rtcDown', 'rtcUp', 'rtcCloseCount']) {
        this.totals[k] += Math.max(0, Number(after[k] ?? 0) - Number(before[k] ?? 0));
      }
      this.totals.rtcOpen = Math.max(this.totals.rtcOpen, Number(after.rtcOpen ?? 0));
    },
    finish(opts = {}) {
      if (!this.valid || this.missing) return buildCellCarrierRecord(null, null, opts);
      const zero = {
        relayWsDown: 0,
        relayWsUp: 0,
        relayAuthFrames: 0,
        relayMirrorFrames: 0,
        relayDisplayFrames: 0,
        relayDataFrames: 0,
        directWsDown: 0,
        directWsUp: 0,
        directMirrorFrames: 0,
        directDisplayFrames: 0,
        rtcDown: 0,
        rtcUp: 0,
        rtcOpen: this.totals.rtcOpen,
        rtcCloseCount: 0,
      };
      return buildCellCarrierRecord(zero, this.totals, opts);
    },
  });

  // --- C1: Click to paint (Wikipedia Day/Night toggle) ---
  console.error('[cx] C1');
  {
    const cellCarrierStart = await snapshotCarrierCounts();
    const samples = [];
    try {
      await navigateViaBar('https://en.wikipedia.org/wiki/Web_browser', 'en.wikipedia.org', true);
      await page.waitForTimeout(2500);
      await dismissWikiBanner();
      const readThemeBoxes = async () => ({
        dayBox: (await boxInPage('label[for="skin-client-pref-skin-theme-value-day"]')) ?? (await boxInPage('#skin-client-pref-skin-theme-value-day')),
        nightBox: (await boxInPage('label[for="skin-client-pref-skin-theme-value-night"]')) ?? (await boxInPage('#skin-client-pref-skin-theme-value-night')),
      });
      let dayBox = null, nightBox = null, prevY = null;
      for (let w = 0; w < 25; w++) {
        ({ dayBox, nightBox } = await readThemeBoxes());
        if (dayBox && nightBox && (dayBox.width >= 18 || (prevY !== null && Math.abs(dayBox.y - prevY) < 1 && w >= 6))) break;
        prevY = dayBox?.y ?? null;
        await page.waitForTimeout(150);
      }
      const surf = await activeSurface().boundingBox();
      if (dayBox && nightBox && nightBox.y + nightBox.height > surf.y + surf.height - 6) {
        const dy = Math.min(260, Math.ceil(nightBox.y + nightBox.height - (surf.y + surf.height - 24)));
        await page.mouse.move(surf.x + surf.width * 0.5, surf.y + surf.height * 0.5);
        await page.mouse.wheel(0, dy);
        await page.waitForTimeout(500);
        ({ dayBox, nightBox } = await readThemeBoxes());
      }
      console.error('[cx] C1 boxes', JSON.stringify({ dayBox, nightBox, surf }));
      if (dayBox && nightBox) {
        await dismissWikiBanner();
        // Verify Wikipedia's client-preferences theme toggle is hydrated before timed trials begin.
        for (let warm = 0; warm < 8; warm++) {
          const cur = await readThemeBoxes();
          if (cur.dayBox && cur.nightBox) ({ dayBox, nightBox } = cur);
          await page.mouse.click(nightBox.x + 12, nightBox.y + nightBox.height / 2);
          let switched = false;
          for (let w = 0; w < 15; w++) {
            await page.waitForTimeout(160);
            const cls = await page.evaluate(s => document.querySelector(s)?.contentDocument?.documentElement?.className ?? '', MIRROR_SEL).catch(() => '');
            if (cls.includes('skin-theme-clientpref-night')) { switched = true; break; }
          }
          if (switched) break;
          await dismissWikiBanner();
          await page.waitForTimeout(300);
        }
        await dismissWikiBanner();
        const settled = await readThemeBoxes();
        if (settled.dayBox && settled.nightBox) ({ dayBox, nightBox } = settled);
        for (let initAttempt = 0; initAttempt < 2; initAttempt++) {
          await page.mouse.click(dayBox.x + 12, dayBox.y + dayBox.height / 2);
          let isDay = false;
          for (let w = 0; w < 15; w++) {
            await page.waitForTimeout(120);
            const cls = await page.evaluate(s => document.querySelector(s)?.contentDocument?.documentElement?.className ?? '', MIRROR_SEL).catch(() => '');
            if (cls.includes('skin-theme-clientpref-day')) { isDay = true; break; }
          }
          if (isDay) break;
          await dismissWikiBanner();
          const retryBoxes = await readThemeBoxes();
          if (retryBoxes.dayBox && retryBoxes.nightBox) ({ dayBox, nightBox } = retryBoxes);
        }
        await page.waitForTimeout(350);
        const bgRoi = { x: Math.round(surf.x + 12), y: Math.round(surf.y + Math.min(520, Math.max(120, surf.height - 80))), width: 32, height: 32 };
        for (let i = 0; i < clickTrials; i++) {
          await dismissWikiBanner(500);
          let cur = await readThemeBoxes();
          if (cur.dayBox && cur.nightBox) ({ dayBox, nightBox } = cur);
          const dark = i % 2 === 0;
          let target = dark ? nightBox : dayBox;
          if (target && target.y + target.height > surf.y + surf.height - 6) {
            const dy = Math.min(360, Math.ceil(target.y + target.height - (surf.y + surf.height - 24)));
            await page.mouse.move(surf.x + surf.width * 0.5, surf.y + surf.height * 0.5);
            await page.mouse.wheel(0, dy);
            await page.waitForTimeout(350);
            cur = await readThemeBoxes();
            if (cur.dayBox && cur.nightBox) ({ dayBox, nightBox } = cur);
            target = dark ? nightBox : dayBox;
          }
          const g = await armPixels(bgRoi, 'latency', { luminance: dark ? [0, 110] : [180, 255] }, 'click');
          await page.mouse.click(target.x + 12, target.y + target.height / 2);
          const res = await pixels.result();
          if (Number.isFinite(res.latency_ms)) samples.push(res.latency_ms);
          else {
            const cls = await page.evaluate(s => document.querySelector(s)?.contentDocument?.documentElement?.className ?? null, MIRROR_SEL).catch(() => null);
            report.errors.push(`C1 trial ${i}: ${res.reason ?? 'null'} base=${g.baseline_mean?.toFixed?.(1)} cls=${String(cls).slice(0, 80)}`);
          }
          await page.waitForTimeout(350);
        }
        // Leave Wikipedia in Day mode for subsequent navigation cells (symmetric with Selkies).
        await page.mouse.click(dayBox.x + 12, dayBox.y + dayBox.height / 2);
        await page.waitForTimeout(400);
        await dismissWikiBanner();
        const finalBoxes = await readThemeBoxes();
        if (finalBoxes.dayBox) dayBox = finalBoxes.dayBox;
        await page.mouse.click(dayBox.x + 12, dayBox.y + dayBox.height / 2);
        await page.waitForTimeout(800);
      } else {
        report.errors.push(`C1: day/night toggle not found (day=${Boolean(dayBox)} night=${Boolean(nightBox)})`);
      }
    } catch (e) { report.errors.push(`C1: ${e.message}`); }
    report.cells.C1_click = { samples, summary: summarize(samples) };
    await recordCellCarrier(['C1_click'], cellCarrierStart);
    await save();
  }

  // --- C7: Scrolling (first-frame latency + sustained 120@20, 120@60, 16@60 + fling) ---
  console.error('[cx] C7');
  await dismissWikiBanner();
  {
    const c7aCarrierStart = await snapshotCarrierCounts();
    const firstSamples = [];
    const surf = await activeSurface().boundingBox();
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
    await recordCellCarrier(['C7a_scroll_first'], c7aCarrierStart);

    const scrollConfigs = [
      ['C7b_scroll_120_20_fps', 120, 20],
      ['C7c_scroll_120_60_fps', 120, 60],
      ['C7d_scroll_16_60_fps', 16, 60],
    ];
    for (const [cellId, delta, hz] of scrollConfigs) {
      const cellCarrierStart = await snapshotCarrierCounts();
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
      await recordCellCarrier([cellId], cellCarrierStart);
      await save();
    }

    // C7e: Inertial fling bursts
    const c7eCarrierStart = await snapshotCarrierCounts();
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
    await recordCellCarrier(['C7e_scroll_fling_fps'], c7eCarrierStart);
    await save();
  }

  async function firstPlainTextBox() {
    return page.evaluate(mirrorSel => {
      const iframe = document.querySelector(mirrorSel);
      const doc = iframe?.contentDocument;
      if (!iframe || !doc) return null;
      const f = iframe.getBoundingClientRect();
      const winH = iframe.contentWindow?.innerHeight ?? f.height;
      for (const p of doc.querySelectorAll('#mw-content-text p')) {
        if ((p.textContent ?? '').trim().length < 60) continue;
        const w = doc.createTreeWalker(p, NodeFilter.SHOW_TEXT);
        let node;
        while ((node = w.nextNode())) {
          const text = node.nodeValue ?? '';
          if (text.trim().length < 28) continue;
          const parent = node.parentElement;
          if (!parent || parent.closest('a, button, img, input, select')) continue;
          const range = doc.createRange();
          const startOff = text.search(/\S/);
          const endOff = Math.min(text.length, startOff + 24);
          if (startOff < 0 || endOff - startOff < 16) continue;
          range.setStart(node, startOff);
          range.setEnd(node, endOff);
          const r = range.getBoundingClientRect();
          if (r.width >= 90 && r.height >= 12 && r.height <= 36 && r.top >= 120 && r.bottom <= winH - 30) {
            const hit = doc.elementFromPoint(r.left + 8, r.top + r.height / 2);
            if (hit && p.contains(hit)) return { x: f.x + r.x, y: f.y + r.y, width: r.width, height: r.height, text: text.slice(startOff, endOff) };
          }
        }
      }
      return null;
    }, MIRROR_SEL).catch(() => null);
  }

  async function firstArticleLinkBox(matchText = 'application software') {
    return page.evaluate(({ mirrorSel, want }) => {
      const iframe = document.querySelector(mirrorSel);
      const doc = iframe?.contentDocument;
      if (!iframe || !doc) return null;
      const f = iframe.getBoundingClientRect();
      const winH = iframe.contentWindow?.innerHeight ?? f.height;
      const links = [...doc.querySelectorAll('#mw-content-text p a[href]')];
      const pick = exact => {
        for (const a of links) {
          if (a.closest('.reference, sup, .hatnote, .infobox, .IPA, .rt-commentedText')) continue;
          const text = (a.textContent ?? '').trim();
          if (exact ? text.toLowerCase() !== exact : (text.length < 8 || /^\[\d+\]$/.test(text) || text.includes(':'))) continue;
          const r = a.getBoundingClientRect();
          if (r.width >= 30 && r.height >= 12 && r.top >= 100 && r.bottom <= winH - 16) {
            const hit = doc.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
            if (hit && a.contains(hit)) return { x: f.x + r.x, y: f.y + r.y, width: r.width, height: r.height, text };
          }
        }
        return null;
      };
      return (want && pick(want.toLowerCase())) || pick(null);
    }, { mirrorSel: MIRROR_SEL, want: matchText }).catch(() => null);
  }

  // --- C8: Text selection & drag ---
  console.error('[cx] C8');
  {
    const c8CarrierStart = await snapshotCarrierCounts();
    const samples = [];
    try {
      const surf = await activeSurface().boundingBox();
      await withTimeout(page.mouse.click(surf.x + 12, surf.y + 180), 5000, 'C8 focus');
      await withTimeout(page.keyboard.press('Home'), 5000, 'C8 Home');
      await page.waitForTimeout(500);
      await dismissWikiBanner();
      const pBox = await withTimeout(firstPlainTextBox(), 5000, 'C8 firstPlainTextBox');
      console.error('[cx] C8 pBox', JSON.stringify(pBox));
      if (pBox) {
        const dragW = Math.min(160, Math.max(60, Math.round(pBox.width - 8)));
        const selRoi = await clampRoi({ x: pBox.x, y: pBox.y - 2, width: dragW + 12, height: Math.max(24, pBox.height + 6) });
        const startX = pBox.x + 4;
        const startY = pBox.y + pBox.height / 2;
        for (let i = 0; i < dragTrials; i++) {
          await withTimeout(page.mouse.click(surf.x + 12, surf.y + 180), 5000, `C8 clear ${i}`);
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
    await recordCellCarrier(['C8_text_select'], c8CarrierStart);
    await save();
  }

  // --- C3a (URL bar typing) & C3b (Enter to settled) & C4 (Link click) & C6 (Back/Forward) & C5 (Tabs) ---
  console.error('[cx] C3/C4/C6/C5 targets');
  {
    const surf = await activeSurface().boundingBox();
    const headRoi = { x: Math.round(surf.x + Math.min(260, surf.width * 0.2)), y: Math.round(surf.y + 80), width: 320, height: 110 };
    const wikiUrl = 'https://en.wikipedia.org/wiki/Web_browser';
    const mdnUrl = 'https://developer.mozilla.org/en-US/docs/Web/JavaScript';

    // Capture settled reference targets for Wiki and MDN (wait for settled Mirror2 with exact URL + matching document).
    let wikiTarget, mdnTarget;
    try {
      await navigateViaBar(wikiUrl, wikiUrl, true);
      await dismissWikiBanner();
      await page.waitForTimeout(1200);
      wikiTarget = await captureTarget(headRoi, 'target-chariox-wiki.png');

      await navigateViaBar(mdnUrl, mdnUrl, true);
      await page.waitForTimeout(1200);
      mdnTarget = await captureTarget(headRoi, 'target-chariox-mdn.png');
    } catch (e) { report.errors.push(`targets: ${e.message}`); }

    // C3a: URL bar typing / suggestion paint
    console.error('[cx] C3a');
    {
      const c3aCarrierStart = await snapshotCarrierCounts();
      const samples = [];
      try {
        const addrBox = await addressInput.boundingBox();
        const addrRoi = { x: Math.round(addrBox.x + 4), y: Math.round(addrBox.y), width: Math.min(240, Math.round(addrBox.width - 8)), height: Math.min(120, Math.round(addrBox.height + 60)) };
        for (let i = 0; i < urlSuggestTrials; i++) {
          await addressInput.click();
          await page.keyboard.press('Control+a');
          await page.keyboard.press('Backspace');
          await page.waitForTimeout(200);
          await armPixels(addrRoi, 'latency', { threshold: 4, columns: 2 }, 'key');
          await page.keyboard.press('w');
          const res = await pixels.result();
          if (Number.isFinite(res.latency_ms)) samples.push(res.latency_ms);
          await page.waitForTimeout(200);
        }
      } catch (e) { report.errors.push(`C3a: ${e.message}`); }
      report.cells.C3a_url_suggest = { samples, summary: summarize(samples), note: 'Chariox withoutBand client HTML address bar (no remote suggestion dropdown)' };
      await recordCellCarrier(['C3a_url_suggest'], c3aCarrierStart, { localOnly: true });
      await save();
    }

    // C3b: URL bar Enter to first settled picture
    console.error('[cx] C3b');
    {
      const c3bCarrierStart = await snapshotCarrierCounts();
      const samples = [];
      try {
        if (wikiTarget && mdnTarget) {
          for (let i = 0; i < navTrials; i++) {
            const toWiki = i % 2 === 0;
            const url = toWiki ? wikiUrl : mdnUrl;
            const targetFile = toWiki ? wikiTarget : mdnTarget;
            await addressInput.click();
            await page.keyboard.press('Control+a');
            await addressInput.fill(url);
            await page.waitForTimeout(200);
            await armPixels(headRoi, 'latency', { target_file: targetFile, threshold: 20, columns: 4 }, 'key');
            await page.keyboard.press('Enter');
            const res = await pixels.result();
            (report.nav_breakdown.C3b ??= []).push({ trial: i, toWiki, input_at: res.input_at, latency_ms: res.latency_ms, first_change_ms: res.first_change_latency_ms, heading_ink_ms: res.target_heading_ink?.latency_ms });
            if (Number.isFinite(res.latency_ms)) samples.push(res.latency_ms);
            else report.errors.push(`C3b trial ${i}: ${res.reason ?? 'null'}`);
            await page.waitForTimeout(1000);
          }
        }
      } catch (e) { report.errors.push(`C3b: ${e.message}`); }
      report.cells.C3b_url_enter = { samples, summary: summarize(samples) };
      await recordCellCarrier(['C3b_url_enter'], c3bCarrierStart);
      await save();
    }

    // C4 (Link click) & C6 (Back / Forward)
    console.error('[cx] C4/C6');
    {
      const c6aCarrier = createCarrierAccumulator();
      const c6bCarrier = createCarrierAccumulator();
      const c4Carrier = createCarrierAccumulator();
      const linkSamples = [];
      const backSamples = [];
      const fwdSamples = [];
      try {
        await navigateViaBar(wikiUrl, 'en.wikipedia.org');
        await dismissWikiBanner();
        await page.keyboard.press('Home');
        await page.waitForTimeout(600);
        let linkBox = null;
        for (let w = 0; w < 25 && !linkBox; w++) {
          linkBox = await firstArticleLinkBox();
          if (!linkBox) await page.waitForTimeout(200);
        }
        if (linkBox) {
          const backBtn = page.locator('button[aria-label="Back"]').first();
          const fwdBtn = page.locator('button[aria-label="Forward"]').first();
          // Warmup click -> move cursor away -> verify navigation -> capture destTarget -> go Back -> capture exact back-state c6WikiTarget -> go Forward
          for (let attempt = 0; attempt < 3; attempt++) {
            const box = attempt === 0 ? linkBox : (await firstArticleLinkBox(linkBox.text)) ?? linkBox;
            await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
            await page.mouse.move(surf.x + 12, surf.y + 120);
            let moved = false;
            for (let t = 0; t < 20; t++) {
              await page.waitForTimeout(150);
              const u = await addressInput.inputValue().catch(() => '');
              if (u && !u.includes('Web_browser')) { moved = true; break; }
            }
            if (moved) { await page.waitForTimeout(1200); break; }
          }
          const destTarget = await captureTarget(headRoi, 'target-chariox-linkdest.png');
          await backBtn.click();
          await page.waitForTimeout(2000);
          await dismissWikiBanner();
          const c6WikiTarget = await captureTarget(headRoi, 'target-chariox-c6-wiki.png');
          await fwdBtn.click();
          await page.waitForTimeout(1500);

          const snapshotHistoryDiag = () => page.evaluate(() => {
            const diags = globalThis.__cxProbe?.navDiagnostics ?? [];
            const surf = document.querySelector('.kernel-browser-layer:not([inert]) .kernel-browser-page-surface');
            return { diagLen: diags.length, paintMode: surf?.dataset?.paintMode ?? null };
          }).catch(() => ({ diagLen: 0, paintMode: null }));
          const readHistoryDiag = (sinceLen) => page.evaluate((start) => {
            const diags = (globalThis.__cxProbe?.navDiagnostics ?? []).slice(start);
            const surf = document.querySelector('.kernel-browser-layer:not([inert]) .kernel-browser-page-surface');
            return {
              history_cache_hit: diags.some(d => d.stage === 'navigation_preview' && d.reason === 'bfcache'),
              video_flash: diags.some(d => d.stage === 'navigation_preview' && d.reason === 'shown') || surf?.dataset?.paintMode === 'video',
            };
          }, sinceLen).catch(() => ({ history_cache_hit: false, video_flash: false }));

          for (let i = 0; i < historyTrials; i++) {
            const bStart = await snapshotCarrierCounts();
            const bDiag = await snapshotHistoryDiag();
            await armPixels(headRoi, 'latency', { target_file: c6WikiTarget, threshold: 20, columns: 4 }, 'click');
            await backBtn.click();
            const bRes = await pixels.result();
            c6aCarrier.add(bStart, await snapshotCarrierCounts());
            const bInfo = await readHistoryDiag(bDiag.diagLen);
            (report.nav_breakdown.C6a ??= []).push({ trial: i, input_at: bRes.input_at, latency_ms: bRes.latency_ms, first_change_ms: bRes.first_change_latency_ms, heading_ink_ms: bRes.target_heading_ink?.latency_ms, ...bInfo });
            if (Number.isFinite(bRes.latency_ms)) backSamples.push(bRes.latency_ms);
            else report.errors.push(`C6a trial ${i}: ${bRes.reason ?? 'null'}`);
            await page.waitForTimeout(900);

            const fStart = await snapshotCarrierCounts();
            const fDiag = await snapshotHistoryDiag();
            await armPixels(headRoi, 'latency', { target_file: destTarget, threshold: 20, columns: 4 }, 'click');
            await fwdBtn.click();
            const fRes = await pixels.result();
            c6bCarrier.add(fStart, await snapshotCarrierCounts());
            const fInfo = await readHistoryDiag(fDiag.diagLen);
            (report.nav_breakdown.C6b ??= []).push({ trial: i, input_at: fRes.input_at, latency_ms: fRes.latency_ms, first_change_ms: fRes.first_change_latency_ms, heading_ink_ms: fRes.target_heading_ink?.latency_ms, ...fInfo });
            if (Number.isFinite(fRes.latency_ms)) fwdSamples.push(fRes.latency_ms);
            else report.errors.push(`C6b trial ${i}: ${fRes.reason ?? 'null'}`);
            await page.waitForTimeout(900);
          }

          for (let i = 0; i < linkTrials; i++) {
            await backBtn.click();
            await waitForPageSettled('Web_browser', 10000, true).catch(() => {});
            let lb = null;
            for (let w = 0; w < 15 && !lb; w++) {
              lb = await firstArticleLinkBox(linkBox.text);
              if (!lb) await page.waitForTimeout(150);
            }
            lb ??= linkBox;
            const lStart = await snapshotCarrierCounts();
            await armPixels(headRoi, 'latency', { target_file: destTarget, threshold: 20, columns: 4 }, 'click');
            await page.mouse.click(lb.x + lb.width / 2, lb.y + lb.height / 2);
            await page.mouse.move(surf.x + 12, surf.y + 120);
            const lRes = await pixels.result();
            c4Carrier.add(lStart, await snapshotCarrierCounts());
            (report.nav_breakdown.C4 ??= []).push({ trial: i, input_at: lRes.input_at, latency_ms: lRes.latency_ms, first_change_ms: lRes.first_change_latency_ms, heading_ink_ms: lRes.target_heading_ink?.latency_ms });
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
      report.cell_carriers.C4_link_click = c4Carrier.finish();
      report.cell_carriers.C6a_back = c6aCarrier.finish();
      report.cell_carriers.C6b_forward = c6bCarrier.finish();
      await save();
    }

    // C5: Tab switch, New tab, Close tab
    console.error('[cx] C5');
    {
      const switchSamples = [];
      const newTabSamples = [];
      const closeTabSamples = [];
      try {
        await navigateViaBar(wikiUrl, wikiUrl, true);
        await dismissWikiBanner();
        await page.waitForTimeout(1000);
        const c5WikiTarget = await captureTarget(headRoi, 'target-chariox-c5-wiki.png');
        const newTabBtn = page.locator('button.kernel-browser-new-tab[aria-label="New tab"]').first();
        await newTabBtn.click();
        await page.waitForTimeout(1500);
        await navigateViaBar(mdnUrl, mdnUrl, true);
        await page.waitForTimeout(1200);
        const c5MdnTarget = await captureTarget(headRoi, 'target-chariox-c5-mdn.png');

        const tabs = page.locator('.kernel-browser-tabs button[role="tab"]');
        const tabCount = await tabs.count();
        if (tabCount >= 2 && c5WikiTarget && c5MdnTarget) {
          const c5aCarrierStart = await snapshotCarrierCounts();
          for (let i = 0; i < tabTrials; i++) {
            const toFirst = i % 2 === 0;
            await armPixels(headRoi, 'latency', { target_file: toFirst ? c5WikiTarget : c5MdnTarget, threshold: 20, columns: 4 }, 'click');
            await tabs.nth(toFirst ? 0 : 1).click();
            const res = await pixels.result();
            if (Number.isFinite(res.latency_ms)) switchSamples.push(res.latency_ms);
            else report.errors.push(`C5a trial ${i}: ${res.reason ?? 'null'}`);
            await page.waitForTimeout(500);
          }
          await recordCellCarrier(['C5a_tab_switch'], c5aCarrierStart);
          // Close MDN tab so Wiki is the single remaining tab -> closing New Tab always returns to Wiki
          await tabs.nth(1).click();
          await page.waitForTimeout(500);
          await page.locator('.kernel-browser-tab[data-selected] .kernel-browser-tab-close').first().click();
          await page.waitForTimeout(900);
          await dismissWikiBanner();
          const c5CloseWikiTarget = await captureTarget(headRoi, 'target-chariox-c5-close-wiki.png');
          const selectedTabId = () => page.evaluate(() => {
            const el = document.querySelector('.kernel-browser-tab[data-selected]');
            const surf = document.querySelector('.kernel-browser-layer:not([inert]) .kernel-browser-page-surface');
            return {
              tabId: surf?.dataset?.browserTab ?? el?.getAttribute('data-tab-id') ?? null,
              url: surf?.dataset?.browserUrl ?? '',
            };
          }).catch(() => ({ tabId: null, url: '' }));
          const wikiTab = await selectedTabId();
          const c5bCarrier = createCarrierAccumulator();
          const c5cCarrier = createCarrierAccumulator();
          for (let i = 0; i < tabLifecycleTrials; i++) {
            const nStart = await snapshotCarrierCounts();
            await armPixels(headRoi, 'latency', { threshold: 30, columns: 8 }, 'click');
            await newTabBtn.click();
            const nRes = await pixels.result();
            c5bCarrier.add(nStart, await snapshotCarrierCounts());
            if (Number.isFinite(nRes.latency_ms)) newTabSamples.push(nRes.latency_ms);
            else report.errors.push(`C5b trial ${i}: ${nRes.reason ?? 'null'}`);
            await page.waitForTimeout(1000);

            // Verify the newly opened tab (not Wiki) is selected before triggering Close.
            let newTabSelected = false;
            for (let w = 0; w < 40; w++) {
              const cur = await selectedTabId();
              if ((await tabs.count()) >= 2 && cur.tabId && cur.tabId !== wikiTab.tabId) { newTabSelected = true; break; }
              await page.waitForTimeout(100);
            }
            if (!newTabSelected) {
              report.errors.push(`C5c trial ${i}: new tab not selected before close`);
              continue;
            }
            const closeBtn = page.locator('.kernel-browser-tab[data-selected] .kernel-browser-tab-close').first();
            const cStart = await snapshotCarrierCounts();
            await armPixels(headRoi, 'latency', { target_file: c5CloseWikiTarget, threshold: 20, columns: 4 }, 'click');
            await closeBtn.click();
            const cRes = await pixels.result();
            c5cCarrier.add(cStart, await snapshotCarrierCounts());
            // Verify the original Wiki tab is selected again after closing the new tab.
            let returnedToWiki = false;
            for (let w = 0; w < 40; w++) {
              const cur = await selectedTabId();
              if ((await tabs.count()) === 1 && cur.tabId === wikiTab.tabId && cur.url.includes('en.wikipedia.org')) { returnedToWiki = true; break; }
              await page.waitForTimeout(100);
            }
            if (returnedToWiki && Number.isFinite(cRes.latency_ms)) closeTabSamples.push(cRes.latency_ms);
            else report.errors.push(`C5c trial ${i}: returnedToWiki=${returnedToWiki} latency=${cRes.latency_ms ?? 'null'}`);
            await page.waitForTimeout(700);
          }
          report.cell_carriers.C5b_tab_new = c5bCarrier.finish();
          report.cell_carriers.C5c_tab_close = c5cCarrier.finish();
        }
      } catch (e) { report.errors.push(`C5: ${e.message}`); }
      report.cells.C5a_tab_switch = { samples: switchSamples, summary: summarize(switchSamples) };
      report.cells.C5b_tab_new = { samples: newTabSamples, summary: summarize(newTabSamples) };
      report.cells.C5c_tab_close = { samples: closeTabSamples, summary: summarize(closeTabSamples) };
      if (!report.cell_carriers.C5a_tab_switch) report.cell_carriers.C5a_tab_switch = buildCellCarrierRecord(null, null);
      if (!report.cell_carriers.C5b_tab_new) report.cell_carriers.C5b_tab_new = buildCellCarrierRecord(null, null);
      if (!report.cell_carriers.C5c_tab_close) report.cell_carriers.C5c_tab_close = buildCellCarrierRecord(null, null);
      await save();
    }
  }

  // --- C2a: Keystroke to paint (static Wikipedia search) ---
  console.error('[cx] C2a');
  {
    const c2aCarrierStart = await snapshotCarrierCounts();
    const samples = [];
    try {
      await navigateViaBar('https://www.wikipedia.org/', 'www.wikipedia.org', true);
      let inputBox = null;
      for (let w = 0; w < 20 && !inputBox; w++) {
        inputBox = await boxInPage('#searchInput');
        if (!inputBox) await page.waitForTimeout(150);
      }
      if (inputBox) {
        await page.mouse.click(inputBox.x + inputBox.width / 2, inputBox.y + inputBox.height / 2);
        await page.waitForTimeout(400);
        const roi = await clampRoi({ x: inputBox.x + 6, y: inputBox.y + 4, width: Math.min(128, inputBox.width - 12), height: Math.min(40, inputBox.height - 8) });
        for (let i = 0; i < typingTrials; i++) {
          await armPixels(roi, 'latency', { threshold: 4, columns: 3 }, 'key');
          await page.keyboard.press('m');
          const res = await pixels.result();
          if (Number.isFinite(res.latency_ms)) samples.push(res.latency_ms);
          await page.waitForTimeout(120);
          await page.keyboard.press('Backspace');
          await page.waitForTimeout(250);
        }
      } else {
        report.errors.push('C2a: #searchInput not found');
      }
    } catch (e) { report.errors.push(`C2a: ${e.message}`); }
    report.cells.C2a_key_static = { samples, summary: summarize(samples) };
    await recordCellCarrier(['C2a_key_static'], c2aCarrierStart);
    await save();
  }

  // --- C2b (Animated keystroke) + C10a (Hover) + C10b (60fps Animated Canvas) ---
  if (cfg.fixtureUrl) {
    console.error('[cx] C2b/C10');
    try {
      await navigateViaBar(cfg.fixtureUrl, '127.0.0.1');
      await page.waitForTimeout(1000);
      const surf = await activeSurface().boundingBox();

      // C2b (works in both mirror and video modes using known fixture geometry fallback)
      const c2bCarrierStart = await snapshotCarrierCounts();
      const animSamples = [];
      const inBox = (await boxInPage('#animInput')) ?? { x: surf.x + 24, y: surf.y + 24, width: 320, height: 44 };
      if (inBox) {
        await page.mouse.click(inBox.x + inBox.width / 2, inBox.y + inBox.height / 2);
        await page.waitForTimeout(350);
        const roi = await clampRoi({ x: inBox.x + 8, y: inBox.y + 6, width: 120, height: 32 });
        for (let i = 0; i < animTypingTrials; i++) {
          await armPixels(roi, 'latency', { threshold: 10, columns: 4, caret_columns: 3 }, 'key');
          await page.keyboard.press('a');
          const res = await pixels.result();
          if (Number.isFinite(res.latency_ms)) animSamples.push(res.latency_ms);
          else report.errors.push(`C2b trial ${i}: ${res.reason ?? 'null'}`);
          await page.waitForTimeout(150);
          await page.keyboard.press('Backspace');
          await page.waitForTimeout(250);
        }
      }
      report.cells.C2b_key_animated = { samples: animSamples, summary: summarize(animSamples) };
      await recordCellCarrier(['C2b_key_animated'], c2bCarrierStart, { mirrorUsed: true, displayUsed: true });

      // C10a Hover: move mouse onto LEFT half of #hoverBtn, observe RIGHT half so cursor never enters ROI
      const c10aCarrierStart = await snapshotCarrierCounts();
      const hoverSamples = [];
      const btnBox = (await boxInPage('#hoverBtn')) ?? { x: surf.x + 368, y: surf.y + 24, width: 220, height: 48 };
      if (btnBox) {
        const roi = await clampRoi({ x: btnBox.x + 120, y: btnBox.y + 8, width: 80, height: 30 });
        for (let i = 0; i < hoverTrials; i++) {
          await page.mouse.move(btnBox.x - 40, btnBox.y + btnBox.height / 2);
          await page.waitForTimeout(350);
          await armPixels(roi, 'latency', { luminance: [0, 80] }, 'hover');
          await page.mouse.move(btnBox.x + 24, btnBox.y + btnBox.height / 2);
          const res = await pixels.result();
          if (Number.isFinite(res.latency_ms)) hoverSamples.push(res.latency_ms);
          else report.errors.push(`C10a trial ${i}: ${res.reason ?? 'null'}`);
          await page.waitForTimeout(250);
        }
      }
      report.cells.C10a_hover = { samples: hoverSamples, summary: summarize(hoverSamples) };
      await recordCellCarrier(['C10a_hover'], c10aCarrierStart, { mirrorUsed: true, displayUsed: true });

      // C10b 60fps canvas animation: track timed active intervals for #stage (or full-page video fallback),
      // intersecting each binding's active interval with [begin, begin + 4000] and failing closed if window read fails.
      const stageBox = (await boxInPage('#stage')) ?? { x: surf.x, y: surf.y + 120, width: 1280, height: 600 };
      let c10bCarrierStart = null;
      let c10bCarrierEnd = null;
      let c10bWindow = null;
      const c10bSubIds = new Set();
      if (stageBox) {
        const animRoi = await clampRoi({ x: stageBox.x + 12, y: stageBox.y + 12, width: 96, height: 96 });
        await armPixels(animRoi, 'frames', {}, 'click');
        await page.evaluate(() => {
          globalThis.__cxC10bStop?.();
          const bindings = [];
          let activeBinding = null;
          let lastMode = null;
          let lastPresentedKey = null;
          const surface = document.querySelector('.kernel-browser-layer:not([inert]) .kernel-browser-page-surface');
          let observedStage = null;
          let stageMo = null;
          let observedAncestors = [];
          let ancestorMo = null;
          let observedCanvas = null;
          let canvasMo = null;
          const observeAncestors = (rootDoc, stage) => {
            const next = [];
            if (rootDoc?.documentElement) next.push(rootDoc.documentElement);
            if (rootDoc?.body && rootDoc.body !== rootDoc.documentElement) next.push(rootDoc.body);
            for (let p = stage?.parentNode; p && p !== rootDoc; p = p.parentNode) {
              if (!next.includes(p)) next.push(p);
            }
            const same = next.length === observedAncestors.length && next.every((n, i) => n === observedAncestors[i]);
            if (same) return;
            ancestorMo?.disconnect();
            ancestorMo = null;
            observedAncestors = next;
            if (next.length > 0) {
              ancestorMo = new MutationObserver(() => sample());
              for (const n of next) ancestorMo.observe(n, { childList: true, subtree: false });
            }
          };
          const readState = () => {
            const paintMode = surface?.dataset?.paintMode ?? null;
            if (paintMode === 'video') {
              const canvas = surface?.querySelector('canvas[data-display-sub-id]') ?? surface?.querySelector('canvas');
              if (canvas !== observedCanvas) {
                canvasMo?.disconnect();
                canvasMo = null;
                observedCanvas = canvas;
                if (canvas) {
                  canvasMo = new MutationObserver(() => sample());
                  canvasMo.observe(canvas, { attributes: true, attributeFilter: ['data-display-sub-id', 'data-display-sequence', 'data-display-event-id'] });
                }
              }
              const subId = canvas?.dataset?.displaySubId ?? null;
              const sequence = Number.isFinite(Number(canvas?.dataset?.displaySequence)) ? Number(canvas.dataset.displaySequence) : null;
              const eventId = Number.isFinite(Number(canvas?.dataset?.displayEventId)) ? Number(canvas.dataset.displayEventId) : null;
              return { mode: 'video', subId, sequence, eventId };
            }
            const rootDoc = surface?.querySelector('iframe[title="Mirrored kernel browser page"]:not([inert])')?.contentDocument ?? null;
            const stage = rootDoc?.querySelector('#stage') ?? null;
            observeAncestors(rootDoc, stage);
            if (stage !== observedStage) {
              stageMo?.disconnect();
              stageMo = null;
              observedStage = stage;
              if (stage) {
                stageMo = new MutationObserver(() => sample());
                stageMo.observe(stage, { attributes: true, attributeFilter: ['data-chariox-display-sub-id'] });
              }
            }
            return { mode: 'region', subId: stage?.dataset?.charioxDisplaySubId ?? null, sequence: null, eventId: null };
          };
          const sample = (at = Date.now(), initial = false) => {
            const { mode, subId: id, sequence, eventId } = readState();
            if (mode === 'video' && id) {
              if (!activeBinding || activeBinding.subId !== id || activeBinding.mode !== 'video') {
                if (activeBinding) { activeBinding.endMs = at; activeBinding = null; }
                activeBinding = { subId: id, mode: 'video', startMs: at, endMs: null, presentedFrames: [] };
                bindings.push(activeBinding);
                lastPresentedKey = null;
              }
              const key = `${id}:${eventId ?? ''}:${sequence ?? ''}`;
              if ((eventId !== null || sequence !== null) && key !== lastPresentedKey) {
                lastPresentedKey = key;
                activeBinding.presentedFrames.push({ subId: id, sequence, eventId, at });
              }
              lastMode = mode;
              return;
            }
            lastPresentedKey = null;
            if (activeBinding?.subId === id && activeBinding?.mode === mode) { lastMode = mode; return; }
            if (activeBinding) { activeBinding.endMs = at; activeBinding = null; }
            if (id) {
              activeBinding = { subId: id, mode, startMs: at, endMs: null };
              bindings.push(activeBinding);
            }
            lastMode = mode;
          };
          sample(Date.now(), true);
          const smo = surface ? new MutationObserver(() => sample()) : null;
          smo?.observe(surface, { childList: true, attributes: true, attributeFilter: ['data-paint-mode', 'data-display-sub-id', 'inert'] });
          globalThis.__cxC10bStop = (cutoffMs = Date.now()) => {
            if (activeBinding) { activeBinding.endMs = Math.max(activeBinding.startMs, cutoffMs); activeBinding = null; }
            stageMo?.disconnect();
            ancestorMo?.disconnect();
            canvasMo?.disconnect();
            smo?.disconnect();
            globalThis.__cxC10bStop = null;
            return bindings;
          };
        }).catch(() => {});
        const cpuBefore = await cpu.sample();
        c10bCarrierStart = await snapshotCarrierCounts('#stage');
        const begin = Date.now();
        const end = begin + 4000;
        pixels.begin(begin);
        await page.waitForTimeout(4000);
        const bindings = await page.evaluate(cutoffMs => globalThis.__cxC10bStop?.(cutoffMs) ?? [], end).catch(() => []);
        for (const b of bindings) if (b?.subId) c10bSubIds.add(b.subId);
        c10bCarrierEnd = await snapshotCarrierCounts('#stage');
        c10bWindow = await page.evaluate(({ startMs, endMs, intervals }) => (
          globalThis.__cxCarrier?.displayWindow?.(startMs, endMs, intervals) ?? null
        ), { startMs: begin, endMs: end, intervals: bindings }).catch(() => null);
        const nativeFrames = await pixels.end(begin, end);
        report.cells.C10b_anim_fps = { samples: [nativeFrames.fps], fps: nativeFrames.fps, frame_count: nativeFrames.changes.length, cpu: cpuSpan(cpuBefore, await cpu.sample()) };
      } else {
        c10bCarrierStart = await snapshotCarrierCounts('#stage');
        c10bCarrierEnd = c10bCarrierStart;
        report.cells.C10b_anim_fps = { samples: [], fps: null };
      }
      report.cell_carriers.C10b_anim_fps = diffCarrier(c10bCarrierStart, c10bCarrierEnd, {
        mirrorUsed: false,
        displayUsed: true,
        displaySubIds: [...c10bSubIds],
        displayWindow: c10bWindow,
        requireDisplayWindow: true,
      });
    } catch (e) { report.errors.push(`C2b/C10: ${e.message}`); }
    for (const id of ['C2b_key_animated', 'C10a_hover', 'C10b_anim_fps']) {
      if (!report.cell_carriers[id]) report.cell_carriers[id] = buildCellCarrierRecord(null, null);
    }
    await save();
  }

  // --- C9: Viewport resize to settled picture ---
  console.error('[cx] C9');
  {
    const c9CarrierStart = await snapshotCarrierCounts();
    const samples = [];
    const sleepMs = ms => page.waitForTimeout(ms);
    try {
      await navigateViaBar('https://en.wikipedia.org/wiki/Web_browser', 'https://en.wikipedia.org/wiki/Web_browser', true);
      await page.waitForTimeout(2000);
      await dismissWikiBanner();
      const baseSurf = await activeSurface().boundingBox();
      const smallTargetW = viewportW > 1500 ? 1440 : Math.max(900, viewportW - 320);
      const smallTargetH = viewportH > 960 ? 900 : Math.max(600, viewportH - 160);
      const roi = clampPhysicalRoi({ x: baseSurf.x + Math.min(420, Math.round(smallTargetW * 0.35)), y: baseSurf.y + 240, width: 360, height: 180 }, dpr);
      const remoteMirrorHeight = async () => page.evaluate(mirrorSel => {
        const iframe = document.querySelector(mirrorSel);
        const h = Number(iframe?.dataset?.mirrorCssHeight);
        return Number.isFinite(h) && h > 0 ? h : null;
      }, MIRROR_SEL).catch(() => null);
      const readAckSize = async () => page.evaluate(() => {
        const surface = document.querySelector('.kernel-browser-layer:not([inert]) .kernel-browser-page-surface');
        const w = Number(surface?.dataset?.resizeAckWidth);
        const h = Number(surface?.dataset?.resizeAckHeight);
        return Number.isFinite(w) && w > 0 ? { width: w, height: Number.isFinite(h) && h > 0 ? h : null } : null;
      }).catch(() => null);
      const readAckWidth = async () => (await readAckSize())?.width ?? null;
      const readAckHeight = async () => (await readAckSize())?.height ?? null;
      const largeRef = await captureSettledReference({
        readWidth: remoteMirrorWidth,
        readAckWidth,
        readHeight: remoteMirrorHeight,
        readAckHeight,
        capture: () => captureTarget(roi, 'target-chariox-c9-large.png'),
        wantW: Math.round(baseSurf.width),
        wantH: Math.round(baseSurf.height),
        tolerancePx: 0,
        sleep: sleepMs,
      });
      if (!largeRef) throw new Error(`C9 large reference size not settled (want=${Math.round(baseSurf.width)}x${Math.round(baseSurf.height)})`);
      const { width: largeW, height: largeH, file: c9LargeTarget } = largeRef;
      await page.setViewportSize({ width: smallTargetW, height: smallTargetH });
      await page.waitForTimeout(150);
      const smallSurf = await activeSurface().boundingBox();
      const smallRef = await captureSettledReference({
        readWidth: remoteMirrorWidth,
        readAckWidth,
        readHeight: remoteMirrorHeight,
        readAckHeight,
        capture: () => captureTarget(roi, 'target-chariox-c9-small.png'),
        wantW: Math.round(smallSurf.width),
        wantH: Math.round(smallSurf.height),
        prevW: largeW,
        tolerancePx: 0,
        sleep: sleepMs,
      });
      if (!smallRef || Math.abs(largeW - smallRef.width) <= 100) {
        throw new Error(`C9 distinct target sizes not confirmed (large=${largeW}x${largeH} small=${smallRef?.width ?? 'null'}x${smallRef?.height ?? 'null'})`);
      }
      const { width: smallW, height: smallH, file: c9SmallTarget } = smallRef;
      await page.setViewportSize({ width: viewportW, height: viewportH });
      // Poll specifically for the calibrated largeW/largeH so transient dimensions cannot abort restore.
      const restoredW = await waitSettledWidth({
        readWidth: remoteMirrorWidth,
        readAckWidth,
        readHeight: remoteMirrorHeight,
        readAckHeight,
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
        // Verify the source is settled at the expected starting geometry before triggering the resize.
        let beforeW = null, beforeH = null;
        const startDeadline = Date.now() + 3000;
        while (Date.now() < startDeadline) {
          const [curW, curH] = await Promise.all([remoteMirrorWidth(), remoteMirrorHeight()]);
          if (Number.isFinite(curW) && Math.abs(curW - expectedStartW) <= 40 && Number.isFinite(curH) && Math.abs(curH - expectedStartH) <= 40) {
            beforeW = curW; beforeH = curH; break;
          }
          await page.waitForTimeout(25);
        }
        await armPixels(roi, 'target_matches', { target_file: small ? c9SmallTarget : c9LargeTarget, threshold: 20, columns: 4 }, 'click');
        // Watch mirror and ack dataset attributes synchronously in the page so confirmedAt matches
        // the exact moment BrowserMirror2Renderer applies the acknowledged (width, height) layout.
        const reflowPromise = page.evaluate(({ mirrorSel, beforeW: bW, beforeH: bH, expectedStartW: sW, expectedEndW: eW, expectedStartH: sH, expectedEndH: eH, validatorSrc }) => {
          if (bW === null || bH === null) return Promise.resolve({ confirmed: false, width: null, height: null, confirmedAt: null });
          const validate = new Function('return ' + validatorSrc)();
          return new Promise(resolve => {
            const surface = document.querySelector('.kernel-browser-layer:not([inert]) .kernel-browser-page-surface');
            if (!surface) return resolve({ confirmed: false, width: null, height: null, confirmedAt: null });
            let done = false;
            const finish = val => {
              if (done) return;
              done = true;
              clearTimeout(timer);
              clearInterval(poll);
              mo.disconnect();
              resolve(val);
            };
            const check = () => {
              const iframe = document.querySelector(mirrorSel);
              const curW = Number(iframe?.dataset?.mirrorCssWidth);
              const curH = Number(iframe?.dataset?.mirrorCssHeight);
              const ackW = Number(surface.dataset?.resizeAckWidth);
              const ackH = Number(surface.dataset?.resizeAckHeight);
              if (Number.isFinite(ackW) && ackW > 0 && validate({
                beforeW: bW,
                afterW: Number.isFinite(curW) && curW > 0 ? curW : null,
                expectedStartW: sW,
                expectedEndW: eW,
                beforeH: bH,
                afterH: Number.isFinite(curH) && curH > 0 ? curH : null,
                expectedStartH: sH,
                expectedEndH: eH,
                ackW,
                ackH: Number.isFinite(ackH) && ackH > 0 ? ackH : null,
              })) {
                const confirmedAt = performance.timeOrigin + performance.now();
                // Wait two compositor turns after BrowserMirror2Renderer applies the acknowledged layout
                // so any DOM delta from the kernel has committed before scoring an already-settled local CSS layout.
                requestAnimationFrame(() => requestAnimationFrame(() => finish({
                  confirmed: true,
                  width: curW,
                  height: curH,
                  confirmedAt,
                  presentedAfterConfirmAt: performance.timeOrigin + performance.now(),
                })));
              }
            };
            const mo = new MutationObserver(() => check());
            mo.observe(surface, { subtree: true, childList: true, attributes: true, attributeFilter: ['data-mirror-css-width', 'data-mirror-css-height', 'data-resize-ack-width', 'data-resize-ack-height', 'inert'] });
            const poll = setInterval(check, 25);
            const timer = setTimeout(() => finish({ confirmed: false, width: null, height: null, confirmedAt: null }), 8000);
          });
        }, { mirrorSel: MIRROR_SEL, beforeW, beforeH, expectedStartW, expectedEndW, expectedStartH, expectedEndH, validatorSrc: validateResizeTransition.toString() });
        const t0 = performance.timeOrigin + performance.now();
        pixels.begin(t0);
        await page.setViewportSize({ width: w, height: h });
        const reflow = await reflowPromise;
        // Allow post-layout frames to composite after confirmedAt before closing continuous target sampling.
        await page.waitForTimeout(reflow.confirmed ? 600 : 100);
        const res = await pixels.end(t0, performance.timeOrigin + performance.now());
        const sample = selectPostLayoutResizeSample(res.changes, t0, reflow, {
          allowAlreadySettled: true,
          settledAtEnd: Boolean(res.settled_at_end),
          targetIntervals: res.target_intervals,
        });
        if (sample !== null) samples.push(sample);
        else report.errors.push(`C9 trial ${i}: reflowConfirmed=${reflow.confirmed} size=${reflow.width ?? 'null'}x${reflow.height ?? 'null'} before=${beforeW}x${beforeH} matches=${res.changes?.length ?? 0} minDiff=${res.min_target_diff ?? 'null'} settledAtEnd=${Boolean(res.settled_at_end)}`);
        await page.waitForTimeout(400);
      }
      await page.setViewportSize({ width: viewportW, height: viewportH });
    } catch (e) { report.errors.push(`C9: ${e.message}`); }
    report.cells.C9_resize = { samples, summary: summarize(samples) };
    await recordCellCarrier(['C9_resize'], c9CarrierStart);
    await save();
  }

  report.cpu_total = cpuSpan(cpuStartAll, await cpu.sample());
  const carrierEndAll = await snapshotCarrierCounts();
  const pMetrics = await page.evaluate(() => {
    const p = globalThis.__cxProbe ?? {};
    const c = globalThis.__cxCarrier?.state ?? {};
    return {
      inputs: p.inputs ?? [],
      painted: p.painted ?? 0,
      navigated: p.navigated ?? 0,
      rtts: p.rtts ?? [],
      navDiagnostics: p.navDiagnostics ?? [],
      ...c,
    };
  });
  const measuredCarrierDelta = diffCarrier(carrierStartAll, carrierEndAll, {
    displaySubIds: [...allTrackedDisplaySubIds],
  });
  const expectedCarrier = cfg.shaped ? 'relay' : (cfg.forceCarrier ?? 'direct');
  const carrierInfo = classifyCharioxCarrier(
    { ...pMetrics, measuredCarrierDelta, cellCarriers: report.cell_carriers },
    { kernelPort: cfg.kernelPort, relayOrigin: cfg.relayOrigin, expectedCarrier },
  );
  report.bytes = carrierInfo.bytes;
  report.measured_carrier_delta = measuredCarrierDelta;
  report.ws_urls = Array.isArray(pMetrics.wsUrls) ? pMetrics.wsUrls : [];
  report.rtc_labels = Array.isArray(pMetrics.rtcLabels) ? pMetrics.rtcLabels : [];
  report.carrier = carrierInfo.carrier;
  report.transport = carrierInfo.transport;
  report.carrier_switch = carrierInfo.carrier_switch;
  report.cell_carrier_switches = carrierInfo.cell_carrier_switches;
  report.expected_carrier = cfg.forceCarrier ?? (cfg.shaped ? 'relay' : 'direct');
  if (report.expected_carrier && report.carrier !== report.expected_carrier) {
    report.errors.push(`carrier_mismatch: expected=${report.expected_carrier} actual=${report.carrier}`);
  }
  report.nav_diagnostics = pMetrics.navDiagnostics ?? [];
  report.network = network ? await network.snapshot() : { rttMs: rtts.length ? Math.min(...rtts) : null, rttSamplesMs: rtts };
  report.status = 'OK';
  await ctx.close();
} catch (e) {
  report.status = 'FAIL';
  report.error = e.message;
  process.exitCode = 1;
} finally {
  report.console_errors = consoleErrors;
  report.cpu_samples = cpu.samples;
  await cpu.close();
  await browser?.close().catch(() => {});
  await network?.close().catch(() => {});
  await pixels?.close().catch(() => {});
  await display.close().catch(() => {});
  await rm(tmpRoot, { recursive: true, force: true }).catch(() => {});
  await save();
  console.log(JSON.stringify({ arm: 'chariox', status: report.status, error: report.error, errors: report.errors, rtt_ms: report.network?.rttMs ?? null }));
}
