// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {displayGeometry as geometry, pageBound, boundedPage, chromeBandHeight, featureOn} from './kernel-browser-geometry.mjs';
// MD-2: host Chromium lifetime. Never touches a slice or an existing Chrome.
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { retirePipeBrowserUploads } from './browser-controller-upload-staging.mjs';
import { access, mkdir, readlink, open, mkdtemp, rm } from "node:fs/promises";
import path from "node:path";
import {OwnedDisplay} from "./kernel-browser-owned-display.mjs";
import * as linux from "./kernel-browser-linux.mjs";
import * as macos from "./kernel-browser-macos.mjs";
import { LinuxOwnedDesktop, desktopCommand } from './linux-owned-desktop.mjs';
import { connectCdpPipe } from './kernel-browser-cdp-pipe.mjs';
import { fenceScreenshotPresentation } from './browser-capture-presentation.mjs';
import { TAB_GROUPS_EXTENSION_ID } from './kernel-browser-tab-groups.mjs';
import { writePolicyLayer } from './kernel-browser-policy.mjs';
import { browserLaunchFailureReason, classifyBrowserExit, browserExitLogLine } from './kernel-browser-error-label.mjs';
import { isOwnedAlive, validOwnedPid } from './linux-owned-process.mjs';
import { requireBrowserMemory } from './browser-memory.mjs';
import { rootBrowserUser } from './linux-browser-user.mjs';
import { readBrowserMajor, headlessIdentityArguments } from './kernel-browser-identity.mjs';

function platformPolicy(platform) {
  if (platform === "linux") return linux;
  if (platform === "darwin") return macos;
  throw new Error("MD-2: kernel browser supports Linux and macOS only");
}

// A cold Chromium on a busy host answers its first command after several seconds; later
// commands keep the running browser's request bound.
const STARTUP_ANSWER_MS = 30_000;
const KEYCHAIN_PROBE_MS = 4_000;
// Row 2072: the supervisor reports the browser's end at once. This look is only for a supervisor that cannot (it is stopped).
const BROWSER_LOOK_MS = 5000;
export function headlessLaunch(platform, environment) { return platformPolicy(platform).headless(environment); }

export async function executable(environment = process.env, platform = process.platform) {
  const candidates = environment.CHARIOX_KERNEL_BROWSER_EXECUTABLE
    ? [environment.CHARIOX_KERNEL_BROWSER_EXECUTABLE]
    : platformPolicy(platform).candidates(environment);
  for (const candidate of candidates) {
    if (!path.isAbsolute(candidate)) throw new Error("MD-2: browser executable must be absolute");
    try { await access(candidate, 1); return candidate; } catch {}
  }
  throw new Error("MD-2: install native Chromium or set CHARIOX_KERNEL_BROWSER_EXECUTABLE");
}

// RULE: no launch flag and no injected script may change what a page can observe unless a test lists it.
// Pages (Google sign-in, Cloudflare, reCAPTCHA, Turnstile, BotD, BrowserScan) read the browser's identity and its
// automation markers, so every flag below states what, if anything, a page can see of it. The signal probe
// (kernel-browser-signals.mjs, asserted by kernel-browser-standard-chrome.browser-test.mjs against a stock Chrome of the
// same build) covers each visible effect, and kernel-browser-process.test.mjs fails for a flag missing from this table.
// Manual external check before every staging: scripts in kernel-browser-probe.mjs (BrowserScan, Google email step, ...).
export const launchFlagVisibility = {
  '--user-data-dir': 'none',
  '--password-store': 'none (private Linux desktop storage backend)',
  // The CDP pipe marks the browser automation-controlled: navigator.webdriver true. Countered by the Blink feature flag below.
  '--remote-debugging-pipe': 'navigator.webdriver (countered)',
  '--no-first-run': 'none', '--no-default-browser-check': 'none', '--hide-crash-restore-bubble': 'none', '--disable-background-networking': 'none',
  '--enable-unsafe-extension-debugging': 'none (the tab-groups component extension is not reachable from a page)',
  '--allowlisted-extension-id': 'none (allowlists only the kernel tab-groups component extension for chrome.tabCapture; unreachable from pages)',
  '--disable-blink-features': 'navigator.webdriver is false like a Chrome a person starts',
  '--enable-unsafe-swiftshader': 'WebGL exists on a host without a GPU (SwiftShader); a real GPU still wins (listed: webgl)',
  '--enable-features': 'media capabilities: hardware video decode where VA-API exists; overlay scrollbars (a page sees no scrollbar gutter, as on a Mac)',
  '--window-size': 'window and screen geometry (listed: screen, window.size)',
  '--headless': 'headless Chrome: HeadlessChrome User-Agent and no pointer; countered by --user-agent and --blink-settings',
  '--user-agent': 'the User-Agent a headed Chrome of the same build and platform sends; drops high-entropy client hints (listed: uad.high)',
  '--blink-settings': 'pointer: fine and hover: hover media queries, as on a desktop with a mouse',
  '--disable-lcd-text': 'text anti-aliasing of the remote panel (canvas text pixels)',
  '--force-device-scale-factor': 'devicePixelRatio, the viewer\'s',
  '--disable-features': 'none (Chrome\'s own sign-in chip in the band; macOS app-bundle code-sign clone on launch)',
};

// MP-08/MP-10: a private owned window renders at the viewer's device scale
// natively (emulated view scaling renders text differently from CDP).
export function launchArguments(profile, headless, display = false, scale = 1, videoDecode = [], identity = [], ownedDesktop = false, platformDisableFeatures = [], windowLayout = null) {
  const initialSize = windowLayout ?? geometry;
  // Chrome takes the last --enable-features, so the decode features and the overlay scrollbars travel in one flag. Overlay scrollbars
  // take no room: a page sized to 100vw (a banner, an ad) fits the window instead of scrolling sideways, as it does in the Chrome of
  // a person on a Mac, and the viewer's mirror lays the page out without a gutter too (browser-mirror2-scrollbar.ts in the web app).
  const features = [...videoDecode.flatMap(arg => arg.startsWith("--enable-features=") ? arg.slice("--enable-features=".length).split(",") : []), "OverlayScrollbar"];
  // Chrome also honors only the last --disable-features, so display sign-in suppression and platform features travel in one flag.
  const disabledFeatures = [
    ...(display ? ["ExplicitBrowserSigninUIOnDesktop", "SigninPromoOnAvatarPill"] : []),
    ...platformDisableFeatures,
  ].filter((feature, index, all) => feature && all.indexOf(feature) === index);
  return [
    `--user-data-dir=${profile}`, "--remote-debugging-pipe",
    // A private Linux desktop has no login to unlock GNOME Keyring. Its hidden
    // prompt blocks the first cookie read. Managed policy disables password saving.
    ...(ownedDesktop && !headless ? ["--password-store=basic"] : []),
    "--no-first-run", "--no-default-browser-check",
    // The host restores its own tabs; after an unclean stop Chromium's
    // "Restore pages?" bubble would cover the page in the owned window.
    "--hide-crash-restore-bubble", "--disable-background-networking",
    // MP-08/MP-11: the kernel loads its tab-groups component extension over this pipe.
    // Row 1347: allowlist only the kernel's pinned extension id for tab-only remote audio capture.
    "--enable-unsafe-extension-debugging",
    `--allowlisted-extension-id=${TAB_GROUPS_EXTENSION_ID}`,
    // The pipe marks the browser as automation-controlled (navigator.webdriver true), which sites such as Google
    // sign-in answer with "This browser or app may not be secure". The person drives this browser like any Chrome.
    "--disable-blink-features=AutomationControlled",
    // Without a usable GPU Chromium refuses WebGL unless software GL is opted in; real GPUs still win.
    "--enable-unsafe-swiftshader", `--enable-features=${features.join(",")}`,
    `--window-size=${initialSize.width},${initialSize.height+(display?chromeBandHeight:0)}`, ...(headless ? ["--headless=new"] : []),
    // Ordinary hidden tabs use Chrome's native background throttling; watched and agent-active tabs stay unthrottled per-tab via holdBackground().
    // MP-08/MP-10: remote panels have no shared physical LCD subpixel order.
    ...(display ? ["--disable-lcd-text", `--force-device-scale-factor=${scale}`] : []),
    // MP-08/MP-11 (BROWSER-UX-14): sign-in is policy-blocked; on macOS skip CodeSignCloneManager APFS bundle clones.
    ...(disabledFeatures.length ? [`--disable-features=${disabledFeatures.join(",")}`] : []),
    // MP-08/MP-11: no renderer accessibility tree. Masking and the page hit test place the page from CDP and X11.
    ...identity,
    "about:blank",
  ];
}

// MP-08 / MP-11: Chromium's singleton socket must fit sockaddr_un even when
// the owned state path is long. This is the same private directory, held open
// by the adapter until Chromium and its children have settled.
export function chromiumTemporaryEnvironment(environment, fd, pid = process.pid) {
  if (!Number.isSafeInteger(fd) || fd < 0 || !Number.isSafeInteger(pid) || pid <= 1) throw new Error('MP-11: invalid private temporary directory');
  return { ...environment, TMPDIR: `/proc/${pid}/fd/${fd}` };
}

// MP-11: CDP identifies Chromium, while the launch PID may be its supervisor.
// Accept exactly one browser process already in the desktop's verified tree.
export function ownedBrowserPid(processInfo, owned) {
  const browsers = Array.isArray(processInfo) ? processInfo.filter(item => item.type === 'browser') : [];
  const pid = browsers[0]?.id;
  if (browsers.length !== 1 || !Number.isSafeInteger(pid) || pid <= 1 || !owned.some(item => item.pid === pid))
    throw Error('MP-11: owned browser PID unavailable');
  return pid;
}

export class HostChromium {
  constructor(root, { environment = process.env, appStorageRoot, keychainPromptWaiting = null, startupAnswerMs = STARTUP_ANSWER_MS, keychainProbeMs = KEYCHAIN_PROBE_MS } = {}) {
    this.root = root;
    this.appStorageRoot = appStorageRoot;
    this.environment = environment;
    this.keychainPromptWaiting = keychainPromptWaiting ?? ((opts = {}) => macos.isKeychainPromptWaiting({ environment: this.environment, ...opts }));
    this.startupAnswerMs = startupAnswerMs;
    this.keychainProbeMs = keychainProbeMs;
    this.child = null;
    this.browserPid = null;
    this.lastExit = null;
    this.activeLaunch = null;
    this.launchWindowSize = null;
    // A resized browser window must remain inside its owned screen. Its page
    // renders at native density; screenshot DPR does not enlarge this desktop.
    // Headless Linux has no owned X11 desktop and keeps native displayGeometry.dpr (2x).
    this.desktop = process.platform === "linux" && environment.CHARIOX_KERNEL_BROWSER_HEADLESS !== "1" ? new LinuxOwnedDesktop(root, { environment,
      size:{width:pageBound.headed.side,height:pageBound.headed.side+chromeBandHeight} }) : null;
    // MP-08/MP-10: on the shared owned desktop Chromium is one window at the
    // desktop's scale; only a private owned display may rescale it.
    this.scale = this.desktop ? 1 : geometry.dpr;
  }
  async awaitExitInfo(timeoutMs = 80, connection = null) {
    const launch = connection?._launch ?? this.activeLaunch;
    const fallbackLastExit = connection && connection !== this.connection ? null : this.lastExit;
    if (!launch || launch.exitResolved || launch.stopping) return connection?.exitInfo ?? fallbackLastExit;
    await new Promise(resolve => {
      const done = () => { clearTimeout(timer); resolve(); };
      const timer = setTimeout(done, timeoutMs);
      timer.unref?.();
      launch.exitWaiters.push(done);
    });
    return connection?.exitInfo ?? fallbackLastExit;
  }
  stopWatchingBrowser() {
    clearTimeout(this.browserWatch?.timer);
    this.browserWatch = null;
  }
  // MP-08/MP-10: a supervisor or orphan can hold CDP open after Chrome dies.
  // Observe only the verified browser identity; this watcher never signals it.
  watchBrowserProcess(connection, identity, { alive = isOwnedAlive, interval = BROWSER_LOOK_MS } = {}) {
    if (!validOwnedPid(identity?.pid) || !identity.started) throw new Error('MP-11: missing owned browser identity');
    this.stopWatchingBrowser();
    const watch = this.browserWatch = { connection, identity };
    const check = async () => {
      if (this.browserWatch !== watch || this.connection !== connection) return;
      if (connection.isOpen?.() === false) { this.stopWatchingBrowser(); return; }
      let live = true;
      try { live = await alive(identity); } catch {} // a temporary proc read failure is retried
      if (this.browserWatch !== watch || this.connection !== connection) return;
      if (!live) { this.stopWatchingBrowser(); await connection.close('browser_process_gone'); return; }
      watch.timer = setTimeout(check, interval); watch.timer.unref?.();
    };
    watch.timer = setTimeout(check, interval); watch.timer.unref?.();
  }
  async start({ preserveDesktop = false, windowLayout = null } = {}) {
    const keepDesktop = preserveDesktop && this.desktop?.isLive?.() === true;
    if (this.child && this.child.exitCode === null && this.child.signalCode === null) {
      if (this.connection?.isOpen()) {
        if (this.activeLaunch && !this.activeLaunch.started) {
          return await this.finishStartup(this.child, this.connection, this.activeLaunch, { keepDesktop });
        }
        return this.connection;
      }
      await this.stop(this.connection, { preserveDesktop: keepDesktop });
    }
    // MP-08/MP-11: settle a previously owned display before failed recovery.
    requireBrowserMemory();
    if (!keepDesktop) { await this.display?.close(); this.display = null; }
    this.browserUser ??= this.desktop?.browserUser ?? await rootBrowserUser(this.root);
    if(this.browserUser)linux.requireRootPolicyNamespace(this.browserUser);
    else if(process.platform==='linux'&&this.appStorageRoot)linux.requireUserPolicyNamespace(this.namespaceProbe);
    const filesRoot = this.browserUser?.root ?? this.root;
    this.filesRoot = filesRoot;
    if (this.browserUser && this.desktop) {
      this.desktop.browserUser = this.browserUser;
      this.desktop.root = filesRoot;
      this.desktop.uid = this.browserUser.uid;
    }
    let environment = platformPolicy(process.platform).launchEnvironment(this.browserUser ? this.browserUser.environment(this.environment) : this.environment);
    const profile = this.browserUser ? await this.browserUser.directory('profile') : path.join(this.root, "profile");
    await mkdir(profile, { recursive: true, mode: 0o700 });
    // Refuse a live profile owner before launching Chromium. Never
    // adopt an existing Chromium, delete singleton locks, or steal its profile.
    let lock;
    try { lock = await readlink(path.join(profile, "SingletonLock")); }
    catch (error) { if (error.code !== "ENOENT") throw error; }
    if (lock) {
      const pid = Number(lock.split("-").at(-1));
      if (!Number.isInteger(pid) || pid <= 1) throw new Error("MD-2: invalid browser profile lock");
      let alive = true;
      try { process.kill(pid, 0); } catch (error) {
        if (error.code === "ESRCH") alive = false;
        else if (error.code !== "EPERM") throw error;
      }
      if (alive) throw new Error("MD-2: browser profile is already owned by a live process");
    }
    const binary=await executable(environment);
    if (process.platform === "darwin") await macos.pruneOrphanedCodeSignClones({ environment }).catch(() => {});
    const headedRenderer = featureOn('CHARIOX_KERNEL_BROWSER_DISPLAY',environment) || featureOn('CHARIOX_KERNEL_BROWSER_MIRROR',environment);
    if (this.desktop && environment.CHARIOX_KERNEL_BROWSER_HEADLESS !== "1") {
      environment = (await this.desktop.start()).environment;
      this.display = this.desktop;
    } else
    // MP-08/MP-10/MP-11: the private headed browser belongs to the kernel,
    // independently of whether a video encoder/transport is enabled.
    if(process.platform==='linux'&&headedRenderer&&environment.CHARIOX_KERNEL_BROWSER_HEADLESS!=='1'){
      // MP-11: the kernel reclaims this transient root even after supervisor SIGKILL.
      this.display=new OwnedDisplay(environment.CHARIOX_BROWSER_DISPLAY_PACKET_ROOT || this.root);
      environment={...environment};
      for(const name of ['DISPLAY','XAUTHORITY','WAYLAND_DISPLAY'])delete environment[name];
      try{environment={...environment,...await this.display.start()};}
      catch(error){await this.display.close();this.display=null;throw error;}
    }
    let child;
    try {
      const temporary = this.desktop?.runtime ?? (this.browserUser ? await this.browserUser.directory('temporary') : this.root);
      if (process.platform === 'linux' && !this.browserUser) {
        this.temporaryDirectory = await open(temporary, 'r');
        environment = chromiumTemporaryEnvironment(environment, this.temporaryDirectory.fd);
      }
      const headless = headlessLaunch(process.platform, environment);
      const identity = headless ? headlessIdentityArguments(process.platform, await readBrowserMajor(binary, environment)) : [];
      const ownedDesktop = Boolean(this.desktop?.binding());
      const headed = Boolean(ownedDesktop || this.display);
      const initialWindow = Number.isSafeInteger(windowLayout?.width) && Number.isSafeInteger(windowLayout?.height)
        && windowLayout.width >= 320 && windowLayout.height >= 200
        ? boundedPage(windowLayout.width, windowLayout.height, headed ? pageBound.headed : pageBound.headless)
        : null;
      this.launchWindowSize = initialWindow;
      const args = launchArguments(profile,
        headless, featureOn("CHARIOX_KERNEL_BROWSER_DISPLAY",environment) || featureOn("CHARIOX_KERNEL_BROWSER_MIRROR",environment), ownedDesktop ? 1 : this.scale,
        platformPolicy(process.platform).videoDecodeArguments(environment), identity, ownedDesktop, platformPolicy(process.platform).disableFeatures(), initialWindow);
      this.policy = (this.browserUser || process.platform === "linux" && linux.policyNamespaceAvailable()) ? "managed" : "unavailable";
      if (process.platform === "linux" && this.appStorageRoot && this.policy !== "managed") throw new Error("MP-11: browser isolation unavailable; run Chariox browser Setup to enable private namespaces");
      if (this.policy === "managed") linux.requirePivotRoot();
      // Root's mount construction must never write through a browser-writable
      // parent. Chromium only receives the separate owned /tmp bind afterwards.
      if(this.browserUser)this.namespaceRoot=await mkdtemp(path.join(this.root,'browser-namespace-'));
      const launch = this.browserUser
        ? linux.rootPolicyLaunch(await writePolicyLayer(this.root, this.environment), temporary, binary, args, this.browserUser, this.namespaceRoot, undefined, this.appStorageRoot)
        : this.policy === "managed" ? linux.policyLaunch(await writePolicyLayer(this.root, this.environment), temporary, binary, args, undefined, undefined, undefined, this.appStorageRoot) : { command: binary, args };
      const command = ownedDesktop ? desktopCommand(launch.command, launch.args) : { binary: launch.command, args: launch.args };
      const spawnEnv = ownedDesktop ? { ...environment, CHARIOX_SUPERVISOR_REPORT_EXIT: '1' } : environment;
      child = spawn(command.binary, command.args, {
        stdio: ['ignore', 'ignore', 'pipe', 'pipe', 'pipe'], env: spawnEnv,
      });
    } catch (error) {
      try { if (!keepDesktop && this.display && this.display !== this.desktop) { await this.display.close(); this.display = null; } }
      finally {
        try { await this.temporaryDirectory?.close(); this.temporaryDirectory = null; }
        finally { await this.retireNamespace(); }
      }
      throw error;
    }
    this.child = child;
    child.on('error', () => {});
    // MP-11: startup and runtime stderr remain bounded in memory and raw text is never logged/replied.
    const launchState = {
      started: false,
      stopping: false,
      waitingForKeychain: false,
      startedAtMs: Date.now(),
      startupStderr: '',
      spawnCode: undefined,
      readReports: null,
      stderr: '',
      observedCode: null,
      observedSignal: null,
      cdpCloseReason: null,
      loggedExit: false,
      cdpTimer: null,
      exitResolved: false,
      exitWaiters: [],
    };
    this.activeLaunch = launchState;
    const resolveExitWaiters = () => {
      launchState.exitResolved = true;
      for (const done of launchState.exitWaiters.splice(0)) done();
    };
    const recordUnexpectedExit = (code, signal) => {
      if (!launchState.started || launchState.stopping) return;
      const info = classifyBrowserExit({
        code,
        signal,
        stderr: launchState.stderr,
        cdpCloseReason: launchState.cdpCloseReason,
      });
      if (!info) return;
      connection.exitInfo = info;
      if (this.activeLaunch === launchState) this.lastExit = info;
      const line = browserExitLogLine(info);
      if (line && !launchState.loggedExit) {
        launchState.loggedExit = true;
        process.stderr.write(`CHARIOX-LOG ${line}\n`);
      }
    };
    const collectStderr = chunk => {
      const piece = chunk.toString('utf8');
      if (!launchState.started && launchState.startupStderr.length < 8192) launchState.startupStderr += piece.slice(0, 8192 - launchState.startupStderr.length);
      launchState.stderr = (launchState.stderr + piece).slice(-8192);
      readReports();
    };
    const readReports = () => {
      if (launchState.started && !launchState.stopping && launchState.observedCode === null) {
        const match = /^CHARIOX-BROWSER-EXIT (?:signal=([A-Z0-9]+) )?code=(\d+)$/m.exec(launchState.stderr);
        if (match) {
          launchState.observedSignal = match[1] ?? null;
          launchState.observedCode = Number(match[2]);
          clearTimeout(launchState.cdpTimer); launchState.cdpTimer = null;
          recordUnexpectedExit(launchState.observedCode, launchState.observedSignal);
          resolveExitWaiters();
        }
        for (const [, pid, signal, code] of launchState.stderr.matchAll(/^CHARIOX-BROWSER-ENDED pid=(\d+) (?:signal=([A-Z0-9]+) )?code=(\d+)\n/gm))
          if (Number(pid) === this.browserPid && this.activeLaunch === launchState) { browserEnded(Number(code), signal ?? null); break; }
      }
    };
    // The browser itself ended. Its supervisor may live on with other children, and one of those may hold the CDP pipe open.
    const browserEnded = (code, signal) => {
      launchState.observedCode ??= code;
      launchState.observedSignal ??= signal;
      clearTimeout(launchState.cdpTimer); launchState.cdpTimer = null;
      recordUnexpectedExit(launchState.observedCode, launchState.observedSignal);
      resolveExitWaiters();
      if (this.connection === connection) this.stopWatchingBrowser();
      void connection.close('browser_process_gone');
    };
    child.stderr.on('data', collectStderr);
    const connection = connectCdpPipe(child.stdio[3], child.stdio[4]);
    connection._launch = launchState;
    connection.browserInstanceId = `pipe:${randomUUID()}`;
    if (this.desktop?.binding() || this.display) fenceScreenshotPresentation(connection);
    this.connection = connection;
    connection.browserUser = this.browserUser;
    connection.subscribe(event => {
      if (event.method !== 'Chariox.browserDisconnected') return;
      if (!launchState.cdpCloseReason) launchState.cdpCloseReason = event.params?.reason ?? connection.closeReason ?? null;
      if (!launchState.started || launchState.stopping || launchState.exitResolved) return;
      const info = classifyBrowserExit({
        code: launchState.observedCode,
        signal: launchState.observedSignal,
        stderr: launchState.stderr,
        cdpCloseReason: launchState.cdpCloseReason,
      });
      if (info) {
        connection.exitInfo = info;
        if (this.activeLaunch === launchState) this.lastExit = info;
      }
      if (!launchState.cdpTimer) {
        launchState.cdpTimer = setTimeout(() => {
          launchState.cdpTimer = null;
          recordUnexpectedExit(launchState.observedCode, launchState.observedSignal);
        }, 400);
        launchState.cdpTimer.unref?.();
      }
    });
    launchState.readReports = readReports;
    child.once('error', error => { launchState.spawnCode = error.code; resolveExitWaiters(); void connection.close('browser_exited'); });
    child.once('exit', (code, signal) => {
      clearTimeout(launchState.cdpTimer); launchState.cdpTimer = null;
      const finalCode = launchState.observedCode ?? code;
      const finalSignal = launchState.observedSignal ?? signal;
      recordUnexpectedExit(finalCode, finalSignal);
      resolveExitWaiters();
      void connection.close('browser_exited');
    });
    if (this.desktop?.binding()) {
      try { await this.desktop.recordOwned(child, true); }
      catch (startupError) {
        launchState.stopping = true;
        await this.stop(this.connection, { preserveDesktop: keepDesktop });
        const code = browserLaunchFailureReason(launchState.startupStderr, launchState.spawnCode, startupError?.code);
        launchState.startupStderr = '';
        process.stderr.write(`CHARIOX-LOG browser_launch_failed ${code}\n`);
        throw Object.assign(new Error('MD-2: host Chromium launch failed'), { code });
      }
    }
    return await this.finishStartup(child, connection, launchState, { keepDesktop });
  }
  async finishStartup(child, connection, launchState, { keepDesktop = false } = {}) {
    const wasWaitingForKeychain = launchState.waitingForKeychain === true;
    const timeoutMs = wasWaitingForKeychain ? this.keychainProbeMs : this.startupAnswerMs;
    const promptOpts = { startedAfterMs: launchState.startedAtMs ?? Date.now(), chromePid: child.pid };
    const probeAbort = new AbortController();
    let keychainAborted = false;
    let settled = false;
    const probeTimer = !wasWaitingForKeychain && this.keychainProbeMs < timeoutMs
      ? setTimeout(() => {
        void this.keychainPromptWaiting(promptOpts).catch(() => false).then(waiting => {
          if (waiting && !settled && child.exitCode === null && child.signalCode === null && connection.isOpen?.() !== false) {
            keychainAborted = true;
            probeAbort.abort();
          }
        });
      }, this.keychainProbeMs)
      : null;
    probeTimer?.unref?.();
    try {
      await connection.send('Browser.getVersion', {}, undefined, { timeoutMs, signal: probeAbort.signal });
      settled = true;
      if (this.desktop?.binding()) {
        const owned = await this.desktop.browserProcesses();
        this.browserPid = ownedBrowserPid((await connection.send('SystemInfo.getProcessInfo')).processInfo, owned);
        this.watchBrowserProcess(connection, owned.find(item => item.pid === this.browserPid));
      } else this.browserPid = child.pid;
      launchState.started = true;
      launchState.waitingForKeychain = false;
      launchState.startupStderr = '';
      this.lastExit = null;
      launchState.readReports?.();
      return connection;
    } catch (startupError) {
      settled = true;
      const stillAlive = child.exitCode === null && child.signalCode === null && connection.isOpen?.() !== false;
      // Row 2647: when a macOS SecurityAgent started at or after our Chrome blocks startup CDP
      // while Chrome stays alive, keep Chrome running so the person can answer the Keychain window
      // and continue on the same connection. Once SecurityAgent leaves, grant a fresh startupAnswerMs
      // window so a genuinely hung Chrome still terminates as browser_startup_timeout and recovers.
      if (stillAlive && (keychainAborted || (startupError?.code === 'browser_cdp_timeout' && await this.keychainPromptWaiting(promptOpts).catch(() => false)))) {
        launchState.waitingForKeychain = true;
        throw Object.assign(new Error('MD-2: host Chromium launch waiting for macOS Keychain'), { code: 'browser_macos_keychain_waiting' });
      }
      if (stillAlive && wasWaitingForKeychain && startupError?.code === 'browser_cdp_timeout') {
        clearTimeout(probeTimer);
        launchState.waitingForKeychain = false;
        return await this.finishStartup(child, connection, launchState, { keepDesktop });
      }
      launchState.stopping = true;
      launchState.waitingForKeychain = false;
      await this.stop(this.connection, { preserveDesktop: keepDesktop });
      const code = browserLaunchFailureReason(launchState.startupStderr, launchState.spawnCode, startupError?.code);
      launchState.startupStderr = '';
      // Once per failed launch, class only: the startup text itself is never logged.
      process.stderr.write(`CHARIOX-LOG browser_launch_failed ${code}\n`);
      throw Object.assign(new Error('MD-2: host Chromium launch failed'), { code });
    } finally {
      clearTimeout(probeTimer);
    }
  }
  async stop(connection = this.connection, { preserveDesktop = false } = {}) {
    this.stopWatchingBrowser();
    if (this.activeLaunch) {
      this.activeLaunch.stopping = true;
      clearTimeout(this.activeLaunch.cdpTimer);
      this.activeLaunch.cdpTimer = null;
      this.activeLaunch.exitResolved = true;
      for (const done of this.activeLaunch.exitWaiters.splice(0)) done();
    }
    const keepDesktop = preserveDesktop && this.desktop?.isLive?.() === true;
    const child = this.child;
    this.child = null;
    this.browserPid = null;
    this.connection = null;
    this.launchWindowSize = null;
    const releaseResources = async () => {
      try { await this.temporaryDirectory?.close(); this.temporaryDirectory = null; }
      finally { await this.retireNamespace(); }
    };
    const stopDisplay = async () => {
      if (keepDesktop) await this.desktop.stopBrowser();
      else { if (this.desktop) await this.desktop.stop(); else await this.display?.close(); this.display = null; }
    };
    if (!Number.isSafeInteger(child?.pid) || child.pid <= 1) {
      try {
        if (!keepDesktop) { await this.display?.close();this.display=null; }
        if (child?.pid !== undefined) throw new Error("MD-2: refusing unsafe browser process ID");
        if (keepDesktop) await this.desktop.stopBrowser(); else await this.desktop?.stop();
      } finally {
        await releaseResources();
      }
      return;
    }
    const exited = () => child.exitCode !== null || child.signalCode !== null;
    const waitExit = ms => exited() ? Promise.resolve(true) : new Promise(resolve => {
      const done = () => {
        clearTimeout(timer);
        child.off?.("exit", done);
        child.off?.("error", done);
        resolve(exited());
      };
      const timer = setTimeout(done, ms);
      child.once?.("exit", done);
      child.once?.("error", done);
    });
    const tryKill = signal => {
      if (!Number.isSafeInteger(child.pid) || child.pid <= 1) throw new Error("MP-11: invalid owned browser PID");
      try { child.kill(signal); return true; } catch (error) { if (error?.code === "ESRCH") return false; throw error; }
    };
    try {
      if (connection?.isOpen()) await connection.send("Browser.close").catch(() => {});
      await waitExit(2000);
      let gone = false;
      if (!exited()) {
        if (tryKill("SIGTERM")) await waitExit(2000);
        else gone = true;
      }
      if (!gone && !exited()) {
        if (tryKill("SIGKILL")) await waitExit(2000);
      }
      await connection?.close('host_stop');
    } finally {
      try { await stopDisplay(); }
      finally {
        try { await retirePipeBrowserUploads(connection); }
        finally {
          try { await releaseResources(); }
          finally {
            if (process.platform === "darwin") await macos.pruneOrphanedCodeSignClones({ environment: this.environment }).catch(() => {});
          }
        }
      }
    }
  }
  async retireNamespace() {
    if(this.namespaceRoot)await rm(this.namespaceRoot,{recursive:true,force:true});
    this.namespaceRoot=null;
  }
}
