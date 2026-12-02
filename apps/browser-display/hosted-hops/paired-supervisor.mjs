// Paired ABAB supervisor for Chariox vs Pinned Selkies 10-cell benchmark.
// Runs ONLY one arm at a time on a quiet host, alternates arm order across runs,
// enforces identical Chrome + network shaping + PhysicalPixels observer,
// checks disk fsync p99 & host CPU P95, and outputs the Gap Table.
import { spawn, execFileSync } from 'node:child_process';
import { createHmac, randomBytes, randomUUID } from 'node:crypto';
import { openSync, closeSync, fsyncSync, writeSync, unlinkSync } from 'node:fs';
import { mkdir, readFile, writeFile, rm } from 'node:fs/promises';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { OwnedDisplay } from './viewer-display.mjs';
import {
  buildBenchmarkKernelEnv,
  buildChildEnv,
  CELL_SPECS,
  compareCell,
  directKernelStateDir,
  generateLocalhostCert,
  percentile,
  renderGapTable,
  resolveTrialPlan,
  startFixtureServer,
  startTlsProxy,
} from './probe-cells.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const [,, argsPath] = process.argv;
if (!argsPath) {
  console.error('Usage: node paired-supervisor.mjs <suite-config.json>');
  process.exit(2);
}

const suite = JSON.parse(await readFile(argsPath, 'utf8'));
const evidenceRoot = suite.evidenceDir;
const runs = Number(suite.runs ?? 5);
const dpr = Number(suite.dpr ?? 1);
const viewportW = Number(suite.viewportWidth ?? 1920);
const viewportH = Number(suite.viewportHeight ?? 1080);
const sourceW = viewportW * dpr;
const sourceH = viewportH * dpr;
const shaped = suite.shaped !== false;
const oneWayDelayMs = Number(suite.oneWayDelayMs ?? 30);
const uplinkMbps = Number(suite.uplinkMbps ?? 8);
const gpu = Boolean(suite.gpu);
const label = suite.label ?? `1080p-dpr${dpr}-${gpu ? 'gpu' : 'sw'}-${shaped ? 'hosted' : 'direct'}`;
const trialPlan = resolveTrialPlan(suite);
const trialConfig = {
  clickTrials: trialPlan.C1_click,
  typingTrials: trialPlan.C2a_key_static,
  animTypingTrials: trialPlan.C2b_key_animated,
  urlSuggestTrials: trialPlan.C3a_url_suggest,
  navTrials: trialPlan.C3b_url_enter,
  linkTrials: trialPlan.C4_link_click,
  tabTrials: trialPlan.C5a_tab_switch,
  tabLifecycleTrials: trialPlan.C5b_tab_new,
  historyTrials: trialPlan.C6a_back,
  scrollLatencyTrials: trialPlan.C7a_scroll_first,
  scrollSeconds: suite.scrollSeconds ?? 4,
  dragTrials: trialPlan.C8_text_select,
  resizeTrials: trialPlan.C9_resize,
  hoverTrials: trialPlan.C10a_hover,
};

await mkdir(evidenceRoot, { recursive: true });

function measureFsyncP99(dir) {
  const probeFile = path.join(dir, '.fsync-probe');
  const fd = openSync(probeFile, 'w');
  const buf = Buffer.alloc(4096, 0x58);
  const times = [];
  try {
    for (let i = 0; i < 100; i++) {
      const t0 = performance.now();
      writeSync(fd, buf);
      fsyncSync(fd);
      times.push(performance.now() - t0);
    }
  } finally {
    closeSync(fd);
    try { unlinkSync(probeFile); } catch {}
  }
  return { p50: percentile(times, 50), p95: percentile(times, 95), p99: percentile(times, 99) };
}

async function freePort() {
  return new Promise((resolve, reject) => {
    const s = net.createServer();
    s.once('error', reject);
    s.listen(0, '127.0.0.1', () => {
      const p = s.address().port;
      s.close(() => resolve(p));
    });
  });
}

async function stopChild(child) {
  if (!child || !Number.isSafeInteger(child.pid) || child.pid <= 1) return;
  if (child.exitCode !== null || child.signalCode !== null) return;
  try { child.kill('SIGTERM'); } catch {}
  for (let i = 0; i < 40 && child.exitCode === null && child.signalCode === null; i++) {
    await new Promise(r => setTimeout(r, 100));
  }
  if (child.exitCode === null && child.signalCode === null) {
    try { child.kill('SIGKILL'); } catch {}
  }
}

async function waitHttp(url, timeoutMs = 25000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(url);
      if (res.ok || res.status === 401 || res.status === 404) return true;
    } catch {}
    await new Promise(r => setTimeout(r, 200));
  }
  throw new Error(`HTTP readiness timeout for ${url}`);
}

async function runNodeScript(scriptPath, args, env, logFile) {
  const fd = openSync(logFile, 'w');
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [scriptPath, ...args], {
      env: { ...process.env, ...env },
      stdio: ['ignore', fd, fd],
    });
    child.once('error', err => { closeSync(fd); reject(err); });
    child.once('exit', code => { closeSync(fd); resolve(code ?? 1); });
  });
}

const fsyncStats = measureFsyncP99(evidenceRoot);
console.log(`Quiet-host fsync probe: p50=${fsyncStats.p50.toFixed(2)}ms p95=${fsyncStats.p95.toFixed(2)}ms p99=${fsyncStats.p99.toFixed(2)}ms`);

const cert = generateLocalhostCert();
const fixture = await startFixtureServer();

function signScopedKernelToken({ issuer, secret, daemonId, realmId, accountId, userId }) {
  const b64u = (v) => Buffer.from(JSON.stringify(v)).toString('base64url');
  const nowSec = Math.floor(Date.now() / 1000);
  const header = b64u({ alg: 'HS256', typ: 'JWT' });
  const payload = b64u({
    iss: issuer,
    sub: daemonId,
    realm_id: realmId,
    subject_kind: 'kernel',
    allowed_actions: ['daemon.register', 'daemon.heartbeat', 'packet.route', 'peer.request', 'peer.event'],
    allowed_targets: [daemonId],
    iat: nowSec,
    exp: nowSec + 3600,
    jti: randomUUID(),
    account_id: accountId,
    user_id: userId,
  });
  const sig = createHmac('sha256', secret).update(`${header}.${payload}`).digest('base64url');
  return `${header}.${payload}.${sig}`;
}

async function runCharioxArm(runIndex, runDir) {
  const armDir = path.join(runDir, 'chariox');
  const stateDir = path.join(armDir, 'state');
  const logsDir = path.join(armDir, 'logs');
  await mkdir(stateDir, { recursive: true });
  await mkdir(logsDir, { recursive: true });

  const relayPort = await freePort();
  const kernelPort = await freePort();
  const mcpPort = await freePort();
  const codexPort = await freePort();
  const opencodePort = await freePort();
  const webPort = await freePort();
  const expectedCarrier = shaped ? 'relay' : (suite.forceCarrier ?? 'direct');
  const useScopedDirect = expectedCarrier === 'direct';
  const scopedIssuer = 'chariox-cloud-dev';
  const scopedSecret = 'dev-only-relay-token-secret';
  const relayToken = 'local-browser-terminal-relay-token';
  const tlsRelay = await startTlsProxy({ targetPort: relayPort, key: cert.key, cert: cert.cert });
  const relayPublicWss = `wss://127.0.0.1:${tlsRelay.port}`;

  const children = [];
  const spawnLogged = (bin, args, env, name, { replaceEnv = false } = {}) => {
    const fd = openSync(path.join(logsDir, `${name}.log`), 'a');
    const childEnv = replaceEnv ? env : buildChildEnv(process.env, env);
    const c = spawn(bin, args, { env: childEnv, stdio: ['ignore', fd, fd] });
    c.once('exit', () => { try { closeSync(fd); } catch {} });
    children.push(c);
    return c;
  };

  try {
    const relayChild = spawnLogged(suite.relayBin, [], useScopedDirect ? {
      CHARIOX_RELAY_HOST: '127.0.0.1',
      CHARIOX_RELAY_PORT: String(relayPort),
      CHARIOX_RELAY_SCOPED_ISSUER: scopedIssuer,
      CHARIOX_RELAY_SCOPED_HMAC_SECRET: scopedSecret,
    } : {
      CHARIOX_RELAY_HOST: '127.0.0.1',
      CHARIOX_RELAY_PORT: String(relayPort),
      CHARIOX_RELAY_TOKEN: relayToken,
    }, 'relay');

    await waitHttp(`http://127.0.0.1:${relayPort}/health`, 15000).catch(() => {});
    await new Promise(r => setTimeout(r, 500));

    const kernelHome = path.join(stateDir, 'chariox-home');
    await mkdir(kernelHome, { recursive: true, mode: 0o700 });
    const directDaemonId = useScopedDirect ? `kernel-direct-${randomBytes(6).toString('hex')}` : null;
    if (useScopedDirect) {
      const kernelStateDir = directKernelStateDir(kernelHome, directDaemonId);
      await mkdir(kernelStateDir, { recursive: true, mode: 0o700 });
      const kernelJwt = signScopedKernelToken({
        issuer: scopedIssuer,
        secret: scopedSecret,
        daemonId: directDaemonId,
        realmId: 'default',
        accountId: 'local-dev-account',
        userId: 'local',
      });
      await writeFile(path.join(kernelStateDir, 'cloud-relay.json'), JSON.stringify({
        kernel_id: directDaemonId,
        profile: {
          api_url: `http://127.0.0.1:${webPort}`,
          email: 'local@chariox.test',
          account_id: 'local-dev-account',
          user_id: 'local',
          account_slug: 'local-dev',
          realm_id: 'default',
          relay_url: `ws://127.0.0.1:${relayPort}`,
          issuer_id: scopedIssuer,
          kernel_id: directDaemonId,
          kernel_enrolled: true,
        },
        relay_url: `ws://127.0.0.1:${relayPort}`,
        relay_token: kernelJwt,
      }, null, 2), { mode: 0o600 });
    }
    const kernelEnv = buildBenchmarkKernelEnv(process.env, {
      preserveHome: Boolean(suite.preserveHome),
      stateDir,
      kernelHome,
      logsDir,
      kernelPort,
      mcpPort,
      codexPort,
      opencodePort,
      useScopedDirect,
      directDaemonId,
      relayPort,
      relayToken,
      runIndex,
      chromePath: suite.chromePath ?? '/usr/bin/google-chrome',
      gpu,
      openh264Path: suite.openh264Path,
      kernelBrowserScript: suite.kernelBrowserScript,
      ldLibraryPath: suite.ldLibraryPath,
    });
    const kernelChild = spawnLogged(suite.kernelBin, [], kernelEnv, 'kernel', { replaceEnv: true });

    // Wait for kernel active registry file or daemon config
    let daemonId = null;
    const regDirs = [
      path.join(kernelHome, 'kernels', 'active'),
      path.join(stateDir, 'home', '.chariox', 'kernels', 'active'),
    ];
    let activeRegDir = regDirs[0];
    const deadline = Date.now() + 25000;
    while (Date.now() < deadline && !daemonId) {
      for (const dir of regDirs) {
        try {
          const files = await (await import('node:fs/promises')).readdir(dir);
          const jsonFile = files.find(f => f.endsWith('.json'));
          if (jsonFile) {
            const reg = JSON.parse(await readFile(path.join(dir, jsonFile), 'utf8'));
            const id = reg.daemon_id ?? reg.kernel_id ?? reg.id;
            if (id) { daemonId = id; activeRegDir = dir; break; }
          }
        } catch {}
      }
      if (!daemonId) {
        try {
          const dcfg = JSON.parse(await readFile(path.join(kernelHome, 'daemon', 'config.json'), 'utf8'));
          const id = dcfg.daemon_id ?? dcfg.kernel_id;
          if (id) { daemonId = id; break; }
        } catch {}
      }
      if (!daemonId) await new Promise(r => setTimeout(r, 250));
    }
    if (!daemonId) throw new Error('chariox-kernel did not register active kernel within 25s');

    if (useScopedDirect) {
      const regDeadline = Date.now() + 15000;
      let registered = false;
      const { readdir } = await import('node:fs/promises');
      while (Date.now() < regDeadline && !registered) {
        try {
          const files = await readdir(logsDir);
          for (const f of files) {
            if (!f.endsWith('.ndjson')) continue;
            const text = await readFile(path.join(logsDir, f), 'utf8');
            if (text.includes('relay registration accepted') && text.includes('"cloud_profile_present":true')) {
              registered = true;
              break;
            }
          }
        } catch {}
        if (!registered) await new Promise(r => setTimeout(r, 150));
      }
      if (!registered) throw new Error('direct-arm chariox-kernel did not load cloud-relay.json and complete scoped relay registration within 15s');
    }

    let machineId = 'local-dev-machine';
    try {
      const regJson = JSON.parse(await readFile(path.join(kernelHome, 'kernels', 'registry.json'), 'utf8'));
      if (regJson.machine_id) machineId = regJson.machine_id;
    } catch {}

    const webChild = spawnLogged(process.execPath, [suite.cloudTerminalServer], {
      HOST: '127.0.0.1',
      PORT: String(webPort),
      HOME: path.join(stateDir, 'home'),
      CHARIOX_HOME: kernelHome,
      CHARIOX_ACTIVE_KERNEL_REGISTRY_DIR: activeRegDir,
      CHARIOX_KERNEL_REGISTRY_PATH: path.join(kernelHome, 'kernels', 'registry.json'),
      CHARIOX_LOCAL_DAEMON_ID: daemonId,
      CHARIOX_LOCAL_MACHINE_ID: machineId,
      CHARIOX_LOCAL_KERNEL_HOST: '127.0.0.1',
      CHARIOX_LOCAL_KERNEL_PORT: String(kernelPort),
      CHARIOX_LOCAL_KERNEL_RELAY_URL: `ws://127.0.0.1:${relayPort}`,
      CHARIOX_LOCAL_RELAY_URL: relayPublicWss,
      CHARIOX_LOCAL_RELAY_TOKEN: relayToken,
      CHARIOX_LOCAL_REALM_ID: 'default',
      ...(useScopedDirect ? {
        CHARIOX_RELAY_SCOPED_ISSUER: scopedIssuer,
        CHARIOX_RELAY_SCOPED_HMAC_SECRET: scopedSecret,
        CHARIOX_LOCAL_ACCOUNT_ID: 'local-dev-account',
        CHARIOX_LOCAL_USER_ID: 'local',
      } : {}),
      CHARIOX_WEB_DIST_ROOT: suite.cloudWebDist,
    }, 'cloud-web');

    await waitHttp(`http://127.0.0.1:${webPort}/health`, 20000);

    const probeCfgPath = path.join(armDir, 'probe-config.json');
    let hostColorScheme;
    if (suite.preserveHome) {
      try {
        const out = execFileSync('gsettings', ['get', 'org.gnome.desktop.interface', 'color-scheme'], { encoding: 'utf8', timeout: 2000 }).trim();
        if (out.includes('dark')) hostColorScheme = 'dark';
      } catch {}
    }
    await writeFile(probeCfgPath, JSON.stringify({
      webOrigin: `http://127.0.0.1:${webPort}`,
      relayOrigin: relayPublicWss,
      kernelPort,
      daemonId,
      forceCarrier: expectedCarrier,
      shaped,
      oneWayDelayMs,
      uplinkMbps,
      dpr,
      viewportWidth: viewportW,
      viewportHeight: viewportH,
      spkiHash: cert.spkiHash,
      chromePath: suite.chromePath ?? '/usr/bin/google-chrome',
      viewerGpu: Boolean(suite.viewerGpu),
      ...(hostColorScheme ? { colorScheme: hostColorScheme } : {}),
      fixtureUrl: fixture.url,
      kernelStateRoot: stateDir,
      trackPids: [
        { pid: kernelChild.pid, role: 'pipeline' },
        { pid: relayChild.pid, role: 'pipeline' },
      ],
      ...trialConfig,
    }, null, 2));

    const code = await runNodeScript(
      path.join(here, 'probe-chariox.mjs'),
      [probeCfgPath, armDir],
      { VIDHOPS_TOOLS_PKG: suite.toolsPkg ?? '/home/user/probe-tools/package.json' },
      path.join(logsDir, 'probe.log'),
    );
    const result = JSON.parse(await readFile(path.join(armDir, 'chariox-results.json'), 'utf8'));
    result.exit_code = code;
    console.log(`[run ${runIndex}] Chariox done: status=${result.status} exit=${code} errors=${result.errors?.length ?? 0}`);
    return result;
  } finally {
    console.log(`[run ${runIndex}] Stopping Chariox children...`);
    for (const c of children.reverse()) await stopChild(c);
    await tlsRelay.close();
    console.log(`[run ${runIndex}] Chariox stopped.`);
  }
}

async function runSelkiesArm(runIndex, runDir, { resizeMode = false } = {}) {
  const armDir = path.join(runDir, resizeMode ? 'selkies-resize' : 'selkies');
  const stateDir = path.join(armDir, 'state');
  const logsDir = path.join(armDir, 'logs');
  await mkdir(stateDir, { recursive: true });
  await mkdir(logsDir, { recursive: true });

  const streamPort = await freePort();
  const cdpPort = await freePort();
  const tlsSelkies = await startTlsProxy({ targetPort: streamPort, key: cert.key, cert: cert.cert });
  const selkiesHost = shaped ? 'selkies.chariox.test' : '127.0.0.1';
  const selkiesOrigin = `https://${selkiesHost}:${tlsSelkies.port}`;
  const selkiesWssOrigin = `wss://${selkiesHost}:${tlsSelkies.port}`;

  const display = new OwnedDisplay(stateDir, { width: sourceW, height: sourceH });
  const children = [];
  const spawnLogged = (bin, args, env, name, { replaceEnv = false } = {}) => {
    const fd = openSync(path.join(logsDir, `${name}.log`), 'a');
    const childEnv = replaceEnv ? env : buildChildEnv(process.env, env);
    const c = spawn(bin, args, { env: childEnv, stdio: ['ignore', fd, fd] });
    c.once('exit', () => { try { closeSync(fd); } catch {} });
    children.push(c);
    return c;
  };

  const shortChromeProfile = path.join(os.tmpdir(), `cx-sk-r${runIndex}-${process.pid}-${Date.now()}`);
  try {
    const xenv = await display.start();
    const homeDir = path.join(stateDir, 'home');
    const tmpDir = path.join(stateDir, 'tmp');
    await mkdir(homeDir, { recursive: true });
    await mkdir(tmpDir, { recursive: true });
    await mkdir(shortChromeProfile, { recursive: true });
    if (resizeMode) {
      const obDir = path.join(homeDir, '.config', 'openbox');
      await mkdir(obDir, { recursive: true });
      await writeFile(path.join(obDir, 'rc.xml'),
        '<?xml version="1.0" encoding="UTF-8"?><openbox_config xmlns="http://openbox.org/3.4/rc"><applications><application class="*"><decor>no</decor><maximized>yes</maximized></application></applications></openbox_config>\n');
    }

    spawnLogged('/usr/bin/openbox', ['--sm-disable'], {
      ...xenv, HOME: homeDir, TMPDIR: tmpDir,
    }, 'openbox');
    await new Promise(r => setTimeout(r, 400));

    const chromeChild = spawnLogged(suite.chromePath ?? '/usr/bin/google-chrome', [
      `--user-data-dir=${shortChromeProfile}`,
      `--remote-debugging-port=${cdpPort}`,
      '--remote-debugging-address=127.0.0.1',
      '--no-first-run',
      '--disable-gpu',
      '--disable-dev-shm-usage',
      '--disable-lcd-text',
      `--force-device-scale-factor=${dpr}`,
      '--disable-renderer-backgrounding',
      '--disable-background-timer-throttling',
      '--disable-backgrounding-occluded-windows',
      ...(resizeMode ? ['--start-maximized'] : ['--window-position=0,0', `--window-size=${viewportW},${viewportH}`]),
      'https://en.wikipedia.org/wiki/Web_browser',
    ], { ...xenv, HOME: homeDir, TMPDIR: shortChromeProfile }, 'selkies-chrome');

    const selkiesArgs = [
      '-m', 'selkies',
      '--addr=127.0.0.1',
      `--port=${streamPort}`,
      '--mode=websockets',
      '--enable-https=false',
      '--encoder=h264enc',
      `--use-cpu=${gpu ? 'false|locked' : 'true|locked'}`,
      '--framerate=60-60',
      '--rate-control-mode=cbr',
      '--video-bitrate=8000-8000',
      ...(resizeMode ? ['--manual-resolution=false', '--enable-resize=true'] : ['--manual-resolution=true|locked', `--manual-width=${sourceW}`, `--manual-height=${sourceH}`, '--enable-resize=false|locked']),
      '--audio-enabled=false|locked',
      '--microphone-enabled=false|locked',
      '--gamepad-enabled=false|locked',
      '--webcam-enabled=false|locked',
      '--enable-clipboard=false',
      '--enable-basic-auth=false',
      `--allowed-origins=${selkiesOrigin}`,
    ];
    const selkiesChild = spawnLogged(suite.selkiesPython, selkiesArgs, {
      ...xenv, HOME: homeDir, TMPDIR: tmpDir,
    }, 'selkies');

    await waitHttp(`http://127.0.0.1:${streamPort}/`, 25000);
    await waitHttp(`http://127.0.0.1:${cdpPort}/json/list`, 25000);

    const probeCfgPath = path.join(armDir, 'probe-config.json');
    await writeFile(probeCfgPath, JSON.stringify({
      selkiesOrigin,
      selkiesWssOrigin,
      cdpPort,
      shaped,
      oneWayDelayMs,
      uplinkMbps,
      dpr,
      viewportWidth: viewportW,
      viewportHeight: viewportH,
      sourceWidth: viewportW,
      sourceHeight: viewportH,
      chromeToolbarHeight: 87,
      spkiHash: cert.spkiHash,
      chromePath: suite.chromePath ?? '/usr/bin/google-chrome',
      viewerGpu: Boolean(suite.viewerGpu),
      fixtureUrl: fixture.url,
      selkiesStateRoot: stateDir,
      trackPids: [
        { pid: selkiesChild.pid, role: 'pipeline' },
        { pid: chromeChild.pid, role: 'source' },
      ],
      ...trialConfig,
      skipResize: !resizeMode,
      onlyResize: resizeMode,
    }, null, 2));

    const code = await runNodeScript(
      path.join(here, 'probe-selkies-paired.mjs'),
      [probeCfgPath, armDir],
      { VIDHOPS_TOOLS_PKG: suite.toolsPkg ?? '/home/user/probe-tools/package.json' },
      path.join(logsDir, 'probe.log'),
    );
    const result = JSON.parse(await readFile(path.join(armDir, 'selkies-results.json'), 'utf8'));
    result.exit_code = code;
    console.log(`[run ${runIndex}] Selkies done: status=${result.status} exit=${code} errors=${result.errors?.length ?? 0}`);
    return result;
  } finally {
    console.log(`[run ${runIndex}] Stopping Selkies children...`);
    for (const c of children.reverse()) await stopChild(c);
    await display.close();
    await tlsSelkies.close();
    await rm(shortChromeProfile, { recursive: true, force: true }).catch(() => {});
    console.log(`[run ${runIndex}] Selkies stopped.`);
  }
}

const charioxResults = [];
const selkiesResults = [];
const hostCpuPctSamples = [];
let prevHostCpu = null;
const readHostCpu = async () => {
  try {
    const first = (await readFile('/proc/stat', 'utf8')).split('\n')[0].trim().split(/\s+/).slice(1).map(Number);
    const idle = (first[3] ?? 0) + (first[4] ?? 0);
    const total = first.reduce((a, b) => a + b, 0);
    return { idle, total };
  } catch { return null; }
};
prevHostCpu = await readHostCpu();
await new Promise(r => setTimeout(r, 1000));
const idleCpuSample = await readHostCpu();
const idleHostCpuPct = idleCpuSample && prevHostCpu && idleCpuSample.total > prevHostCpu.total
  ? ((idleCpuSample.total - prevHostCpu.total - (idleCpuSample.idle - prevHostCpu.idle)) / (idleCpuSample.total - prevHostCpu.total)) * 100
  : null;
if (idleHostCpuPct !== null) console.log(`Quiet-host idle CPU: ${idleHostCpuPct.toFixed(1)}%`);
prevHostCpu = idleCpuSample ?? prevHostCpu;
const hostCpuTimer = setInterval(async () => {
  const cur = await readHostCpu();
  if (cur && prevHostCpu && cur.total > prevHostCpu.total) {
    const dt = cur.total - prevHostCpu.total;
    const di = cur.idle - prevHostCpu.idle;
    hostCpuPctSamples.push(((dt - di) / dt) * 100);
  }
  prevHostCpu = cur;
}, 1000);
hostCpuTimer.unref?.();

try {
  for (let r = 1; r <= runs; r++) {
    const runDir = path.join(evidenceRoot, `run-${r}`);
    await mkdir(runDir, { recursive: true });
    const charioxFirst = r % 2 === 1;
    console.log(`=== Paired Run ${r}/${runs} (${charioxFirst ? 'Chariox first' : 'Selkies first'}) ===`);
    const mergeResize = (sk, skResize) => {
      const ok = skResize?.status === 'OK' && (skResize?.exit_code ?? 0) === 0;
      sk.cells.C9_resize = ok ? (skResize.cells?.C9_resize ?? { samples: [] }) : { samples: [] };
      // Scope Selkies resize-only outcome to C9_resize so a resize teardown failure never hides
      // the main arm's actual exit code or invalidates the other 19 cells.
      sk.resize_status = ok ? 'OK' : 'FAIL';
      sk.resize_exit_code = ok ? 0 : (skResize?.exit_code || 1);
      sk.resize_errors = [
        ...(!ok ? [`selkies-resize failed: status=${skResize?.status ?? 'unknown'} exit=${skResize?.exit_code ?? 'unknown'}`] : []),
        ...(skResize?.errors ?? []).map(e => `resize: ${e}`),
      ];
    };
    if (charioxFirst) {
      charioxResults.push(await runCharioxArm(r, runDir));
      await new Promise(res => setTimeout(res, 1500));
      const sk = await runSelkiesArm(r, runDir);
      const skResize = await runSelkiesArm(r, runDir, { resizeMode: true });
      mergeResize(sk, skResize);
      selkiesResults.push(sk);
    } else {
      const sk = await runSelkiesArm(r, runDir);
      const skResize = await runSelkiesArm(r, runDir, { resizeMode: true });
      mergeResize(sk, skResize);
      selkiesResults.push(sk);
      await new Promise(res => setTimeout(res, 1500));
      charioxResults.push(await runCharioxArm(r, runDir));
    }
    await new Promise(res => setTimeout(res, 1500));
  }

  const expectedCarrier = shaped ? 'relay' : (suite.forceCarrier ?? 'direct');
  const expectedTrials = trialPlan;
  const mainSelkiesRuns = selkiesResults.map(r => ({ exitCode: r.exit_code ?? 0, status: r.status, errors: r.errors ?? [] }));
  const resizeSelkiesRuns = selkiesResults.map(r => ({
    exitCode: r.resize_exit_code ?? r.exit_code ?? 0,
    status: r.resize_status ?? r.status,
    errors: r.resize_errors ?? r.errors ?? [],
  }));
  const armChecks = {
    expectedRuns: runs,
    minPairedRuns: suite.minPairedRuns ?? runs,
    expectedCarrier,
    charioxRuns: charioxResults.map(r => ({ exitCode: r.exit_code ?? 0, status: r.status, carrier: r.carrier, cellCarrierSwitches: r.cell_carrier_switches ?? [], errors: r.errors ?? [] })),
    selkiesRuns: mainSelkiesRuns,
  };
  const comparison = CELL_SPECS.map(spec => {
    const cPerRun = charioxResults.map(res => res.cells?.[spec.id]?.samples ?? []);
    const sPerRun = selkiesResults.map(res => res.cells?.[spec.id]?.samples ?? []);
    const cellArmChecks = spec.id === 'C9_resize' ? { ...armChecks, selkiesRuns: resizeSelkiesRuns } : armChecks;
    return compareCell(spec, cPerRun, sPerRun, { ...cellArmChecks, expectedTrialsPerRun: expectedTrials[spec.id] ?? 1 });
  });

  const allRtts = charioxResults.flatMap(r => r.network?.calibration?.echoRttsMs ?? r.network?.rttSamplesMs ?? []).filter(Number.isFinite);
  const measuredRtt = percentile(allRtts, 50);
  const mean = arr => (arr.length ? arr.reduce((a, b) => a + b, 0) / arr.length : null);
  const cCpu = mean(charioxResults.map(r => r.cpu_total?.source_plus_pipeline_cores).filter(Number.isFinite));
  const sCpu = mean(selkiesResults.map(r => r.cpu_total?.source_plus_pipeline_cores).filter(Number.isFinite));
  const cDownMb = mean(charioxResults.map(r => (r.network?.downBytes ?? r.bytes?.total_down ?? ((r.bytes?.ws_down ?? 0) + (r.bytes?.rtc_down ?? 0))) / 1e6).filter(Number.isFinite));
  const cUpMb = mean(charioxResults.map(r => (r.network?.upBytes ?? r.bytes?.total_up ?? ((r.bytes?.ws_up ?? 0) + (r.bytes?.rtc_up ?? 0))) / 1e6).filter(Number.isFinite));
  const sDownMb = mean(selkiesResults.map(r => (r.network?.downBytes ?? r.bytes?.ws_down ?? 0) / 1e6).filter(Number.isFinite));
  const sUpMb = mean(selkiesResults.map(r => (r.network?.upBytes ?? r.bytes?.ws_up ?? 0) / 1e6).filter(Number.isFinite));

  const summary = {
    label,
    host: os.hostname(),
    oss: suite.ossSha ?? 'unknown',
    cloud: suite.cloudSha ?? 'unknown',
    dpr,
    encoder: gpu ? 'gpu' : 'software',
    path: shaped ? `hosted-relay (${oneWayDelayMs}ms one-way, ${uplinkMbps}Mbps up)` : 'direct',
    runs,
    fsync_p99_ms: fsyncStats.p99,
    rtt_ms: measuredRtt,
    idle_host_cpu_pct: idleHostCpuPct,
    host_cpu_p95: percentile(hostCpuPctSamples, 95),
    chariox_cpu_cores: cCpu,
    selkies_cpu_cores: sCpu,
    chariox_down_mb: cDownMb,
    chariox_up_mb: cUpMb,
    selkies_down_mb: sDownMb,
    selkies_up_mb: sUpMb,
    comparison,
    chariox_errors: charioxResults.map(r => r.errors),
    selkies_errors: selkiesResults.map(r => r.errors),
  };

  const md = renderGapTable(comparison, summary);
  await writeFile(path.join(evidenceRoot, 'summary.json'), JSON.stringify(summary, null, 2));
  await writeFile(path.join(evidenceRoot, 'gap-table.md'), md + '\n');
  console.log('\n' + md + '\n');
} finally {
  clearInterval(hostCpuTimer);
  await fixture.close();
}
