// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2899: private GPU-backed Linux desktop screen with automatic DRI3 start check and Xvfb fallback.
import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { PassThrough } from 'node:stream';
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { LinuxOwnedDesktop, ownsDesktopDisplay } from './linux-owned-desktop.mjs';
import {
  screenOffer,
  screenLogLine,
  compositorSettings,
  compositorEnvironment,
  waitForWaylandSocket,
  offersDri3,
} from './linux-owned-screen.mjs';

const fakeFs = ({ dri = [], readable = [], exec = [] } = {}) => ({
  readdirSync: dir => {
    if (dir === '/dev/dri') return dri;
    const err = new Error('ENOENT'); err.code = 'ENOENT'; throw err;
  },
  accessSync: (file, mode) => {
    if ((mode & 1) && exec.includes(file)) return;
    if ((mode & 6) && readable.includes(file)) return;
    const err = new Error('EACCES'); err.code = 'EACCES'; throw err;
  },
});

test('row 2899: screenOffer selects chip only when render node, Xwayland, and phoc are usable and keeps computers on software', () => {
  const env = { PATH: '/usr/bin' };
  assert.deepEqual(
    screenOffer({ ...env, CHARIOX_BROWSER_DISPLAY_SOFTWARE: '1' }, { fs: fakeFs({ dri: ['renderD128'], readable: ['/dev/dri/renderD128'], exec: ['/usr/bin/Xwayland', '/usr/bin/phoc'] }) }),
    { kind: 'software', reason: 'software_requested' },
  );
  assert.deepEqual(
    screenOffer(env, { fs: fakeFs({ dri: [] }) }),
    { kind: 'software', reason: 'no_render_node' },
  );
  assert.deepEqual(
    screenOffer(env, { otherUser: true, fs: fakeFs({ dri: ['renderD128'], readable: ['/dev/dri/renderD128'], exec: ['/usr/bin/Xwayland', '/usr/bin/phoc'] }) }),
    { kind: 'software', reason: 'other_user' },
  );
  assert.deepEqual(
    screenOffer(env, { fs: fakeFs({ dri: ['renderD128'], readable: [], exec: ['/usr/bin/Xwayland', '/usr/bin/phoc'] }) }),
    { kind: 'software', reason: 'render_node_closed' },
  );
  assert.deepEqual(
    screenOffer(env, { fs: fakeFs({ dri: ['renderD128'], readable: ['/dev/dri/renderD128'], exec: ['/usr/bin/phoc'] }) }),
    { kind: 'software', reason: 'xwayland_missing' },
  );
  assert.deepEqual(
    screenOffer(env, { fs: fakeFs({ dri: ['renderD128'], readable: ['/dev/dri/renderD128'], exec: ['/usr/bin/Xwayland'] }) }),
    { kind: 'software', reason: 'compositor_missing' },
  );
  assert.deepEqual(
    screenOffer(env, { fs: fakeFs({ dri: ['renderD129', 'renderD128'], readable: ['/dev/dri/renderD128'], exec: ['/usr/bin/Xwayland', '/usr/bin/phoc'] }) }),
    { kind: 'chip', node: '/dev/dri/renderD128' },
  );
});

test('row 2899: screenLogLine emits only fixed public reasons and compositorEnvironment strips host session', () => {
  assert.equal(screenLogLine({ kind: 'chip' }), 'CHARIOX-LOG browser_screen chip');
  assert.equal(screenLogLine({ kind: 'software', reason: 'no_dri3' }), 'CHARIOX-LOG browser_screen software reason=no_dri3');
  assert.throws(() => screenLogLine({ kind: 'software', reason: 'secret-path' }), /unknown screen reason/);

  const cfg = compositorSettings({ width: 1280, height: 800 });
  assert.match(cfg, /xwayland\s*=\s*false/);
  assert.match(cfg, /\[output:HEADLESS-1\]/);
  assert.match(cfg, /enable\s*=\s*true/);
  assert.match(cfg, /mode\s*=\s*1280x800@60/);

  const env = compositorEnvironment({
    PATH: '/usr/bin',
    DISPLAY: ':0',
    XAUTHORITY: '/home/person/.Xauthority',
    WAYLAND_DISPLAY: 'wayland-0',
    WAYLAND_SOCKET: '9',
    DBUS_SESSION_BUS_ADDRESS: 'unix:path=/run/user/1000/bus',
    PULSE_SERVER: 'unix:/run/user/1000/pulse/native',
  }, '/dev/dri/renderD128', '/private/desktop/wl');
  assert.equal(env.DISPLAY, undefined);
  assert.equal(env.XAUTHORITY, undefined);
  assert.equal(env.WAYLAND_DISPLAY, undefined);
  assert.equal(env.WAYLAND_SOCKET, undefined);
  assert.equal(env.PULSE_SERVER, undefined);
  assert.equal(env.DBUS_SESSION_BUS_ADDRESS, 'disabled:');
  assert.equal(env.XDG_RUNTIME_DIR, '/private/desktop/wl');
  assert.equal(env.WLR_BACKENDS, 'headless');
  assert.equal(env.WLR_RENDERER, 'gles2');
  assert.equal(env.WLR_RENDER_DRM_DEVICE, '/dev/dri/renderD128');
  assert.equal(env.GSETTINGS_BACKEND, 'memory');
});

test('row 2899: waitForWaylandSocket finds wayland-N socket and fails fast if compositor exits', async () => {
  const dir = await mkdtemp(path.join(os.tmpdir(), 'chariox-wl-wait-'));
  const sockPath = path.join(dir, 'wayland-1');
  const server = net.createServer();
  try {
    const child = new EventEmitter();
    child.exitCode = null; child.signalCode = null;
    await new Promise(resolve => server.listen(sockPath, resolve));
    const found = await waitForWaylandSocket(dir, child, { timeoutMs: 1000, pollMs: 10 });
    assert.equal(found, 'wayland-1');

    const dead = new EventEmitter();
    dead.exitCode = 1; dead.signalCode = null;
    await assert.rejects(waitForWaylandSocket(dir, dead, { timeoutMs: 1000, pollMs: 10 }), /exited before readiness/);
  } finally {
    server.close();
    await rm(dir, { recursive: true, force: true });
  }
});

test('row 2899: offersDri3 inspects X11 QueryExtension("DRI3") reply and returns false when absent or auth fails', async () => {
  const dir = await mkdtemp(path.join(os.tmpdir(), 'chariox-dri3-'));
  const xauth = path.join(dir, 'Xauthority');
  await writeFile(xauth, Buffer.alloc(32, 0xab));
  const fakeConnect = present => () => {
    const sock = new EventEmitter();
    let stage = 0;
    sock.destroy = () => {};
    sock.write = buf => {
      if (stage === 0) {
        stage = 1;
        const reply = Buffer.alloc(8);
        reply[0] = 1; // Success
        reply.writeUInt16LE(0, 6);
        queueMicrotask(() => sock.emit('data', reply));
      } else {
        assert.ok(buf.includes(Buffer.from('DRI3')), 'must query DRI3 extension');
        const ext = Buffer.alloc(32);
        ext[0] = 1; // Reply
        ext[8] = present ? 1 : 0; // present
        queueMicrotask(() => sock.emit('data', ext));
      }
    };
    queueMicrotask(() => sock.emit('connect'));
    return sock;
  };
  try {
    assert.equal(await offersDri3({ DISPLAY: ':7', XAUTHORITY: xauth }, { connect: fakeConnect(true) }), true);
    assert.equal(await offersDri3({ DISPLAY: ':7', XAUTHORITY: xauth }, { connect: fakeConnect(false) }), false);
    assert.equal(await offersDri3({ DISPLAY: 'bad', XAUTHORITY: xauth }, { connect: fakeConnect(true) }), false);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

function makeFakeDesktop(root, { offer, dri3, failPhoc = false, failXwayland = false, crashOnDri3 = false, failAfterDri3 = false, onRefuse = null } = {}) {
  const logs = [];
  const launches = [];
  const servers = [];
  const commands = Object.fromEntries(['bwrap', 'Xvfb', 'dbus-daemon', 'openbox', 'setxkbmap', 'phoc', 'Xwayland'].map(n => [n, process.execPath]));
  const desktop = new LinuxOwnedDesktop(root, {
    commands,
    size: { width: 1280, height: 800 },
    screen: {
      offer: offer ?? (() => ({ kind: 'chip', node: '/dev/dri/renderD128' })),
      offersDri3: async env => {
        if (crashOnDri3) {
          const phocRec = desktop.children.find(c => c.name === 'phoc');
          if (phocRec) phocRec.child.exitCode = 1;
          return false;
        }
        return typeof dri3 === 'function' ? dri3(env) : Boolean(dri3);
      },
      log: line => logs.push(line),
      onRefuse,
    },
  });
  desktop.uid = 1000;
  let nextPid = 910000;
  desktop.launch = async (name, args, env, stdio) => {
    const child = new EventEmitter();
    child.pid = undefined;
    child.exitCode = null;
    child.signalCode = null;
    child.kill = () => { if (child.exitCode === null) { child.exitCode = 0; child.emit('exit', 0, null); } };
    const pipe = new PassThrough();
    child.stdio = [null, null, null, pipe];
    const core = ['Xvfb', 'bwrap', 'phoc', 'openbox', 'dbus-daemon'].includes(name);
    desktop.children.push({ child, identity: null, core, name });
    launches.push({ name, args, env });
    if (name === 'phoc') {
      if (failPhoc) {
        child.exitCode = 1;
      } else {
        const sockPath = path.join(env.XDG_RUNTIME_DIR, 'wayland-0');
        const srv = net.createServer();
        srv.unref();
        servers.push(srv);
        await new Promise(resolve => srv.listen(sockPath, resolve));
      }
    } else if (name === 'bwrap') {
      const isXwayland = args.includes('-geometry');
      if (isXwayland && failXwayland) {
        child.exitCode = 1;
        pipe.end();
      } else {
        setTimeout(() => pipe.end(isXwayland ? '41\n' : '42\n'), 5);
      }
    } else if (name === 'dbus-daemon') {
      const addrArg = args.find(a => a.startsWith('--address='));
      const addr = addrArg ? addrArg.slice('--address='.length) : 'unix:abstract=test';
      setTimeout(() => pipe.end(`${addr},guid=1234\n`), 5);
    } else if (name === 'setxkbmap') {
      const onChip = desktop.children.some(c => c.name === 'phoc');
      child.exitCode = failAfterDri3 && onChip ? 1 : 0;
    }
    return child;
  };
  return {
    desktop,
    logs,
    launches,
    closeServers: () => { for (const s of servers) try { s.close(); } catch {} },
  };
}

test('row 2899: LinuxOwnedDesktop uses private phoc + rootful Xwayland outside Chromium runtime when DRI3 succeeds', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-chip-ok-'));
  const { desktop, logs, launches, closeServers } = makeFakeDesktop(root, { dri3: true });
  try {
    const binding = await desktop.start();
    assert.equal(binding.screen, 'chip');
    assert.equal(binding.environment.DISPLAY, ':41');
    assert.ok(logs.includes('CHARIOX-LOG browser_screen chip'));
    const phocLaunch = launches.find(l => l.name === 'phoc');
    assert.ok(phocLaunch, 'phoc was started');
    assert.equal(phocLaunch.env.DBUS_SESSION_BUS_ADDRESS, 'disabled:');
    assert.equal(phocLaunch.env.WLR_RENDER_DRM_DEVICE, '/dev/dri/renderD128');
    // Compositor runtime must be a sibling outside desktop.runtime so Chromium's /tmp bind never exposes wayland-0 or phoc.ini.
    assert.ok(desktop.compositorRuntime, 'compositorRuntime is tracked');
    assert.equal(desktop.compositorRuntime.startsWith(desktop.runtime), false, 'compositorRuntime must live outside Chromium runtime');
    await assert.rejects(stat(path.join(desktop.runtime, 'wl')), { code: 'ENOENT' }, 'no wl dir inside Chromium /tmp runtime');
    const xwLaunch = launches.find(l => l.name === 'bwrap' && l.args.includes('-geometry'));
    assert.ok(xwLaunch, 'rootful Xwayland -geometry was started inside bwrap');
    assert.equal(xwLaunch.env.XDG_RUNTIME_DIR, '/var/tmp');
    assert.equal(xwLaunch.env.WAYLAND_DISPLAY, 'wayland-0');
    assert.ok(xwLaunch.args.includes(desktop.compositorRuntime), 'compositorRuntime bound into Xwayland bwrap');
    assert.equal(launches.some(l => l.name === 'bwrap' && l.args.includes('1280x800x24')), false, 'Xvfb was not started');
    const cfg = await readFile(phocLaunch.args[1], 'utf8');
    assert.match(cfg, /mode = 1280x800@60/);
    const savedCompositorDir = desktop.compositorRuntime;
    await desktop.stop();
    await assert.rejects(stat(savedCompositorDir), { code: 'ENOENT' }, 'compositorRuntime removed on stop');
  } finally {
    closeServers();
    await desktop.stop();
    await rm(root, { recursive: true, force: true });
  }
});

test('row 2899: missing DRI3 falls back automatically to Xvfb without user switch or dark screen', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-chip-nodri3-'));
  const { desktop, logs, launches, closeServers } = makeFakeDesktop(root, { dri3: false });
  try {
    const binding = await desktop.start();
    assert.equal(binding.screen, 'software');
    assert.equal(binding.environment.DISPLAY, ':42');
    assert.ok(logs.includes('CHARIOX-LOG browser_screen software reason=no_dri3'));
    assert.ok(launches.some(l => l.name === 'bwrap' && l.args.includes('1280x800x24')), 'fell back to Xvfb');
    const phocLaunch = launches.find(l => l.name === 'phoc');
    assert.ok(phocLaunch?.env?.XDG_RUNTIME_DIR, 'captured allocated compositor runtime path');
    assert.equal(desktop.compositorRuntime, null, 'cleared compositorRuntime field on fallback');
    await assert.rejects(stat(phocLaunch.env.XDG_RUNTIME_DIR), { code: 'ENOENT' }, 'removed private compositor directory on fallback');
  } finally {
    closeServers();
    await desktop.stop();
    await rm(root, { recursive: true, force: true });
  }
});

test('row 2899: compositor crash during DRI3 probe falls back to Xvfb as start_failed and latches refusal', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-chip-crash-'));
  const refused = [];
  const { desktop, logs, closeServers } = makeFakeDesktop(root, { crashOnDri3: true, onRefuse: r => refused.push(r) });
  try {
    const binding = await desktop.start();
    assert.equal(binding.screen, 'software');
    assert.ok(logs.includes('CHARIOX-LOG browser_screen software reason=start_failed'));
    assert.equal(desktop.refused, 'start_failed', 'start_failed latches refusal without relabeling as no_dri3');
    assert.deepEqual(refused, ['start_failed']);
  } finally {
    closeServers();
    await desktop.stop();
    await rm(root, { recursive: true, force: true });
  }
});

test('row 2899: post-DRI3 startup failure falls back to Xvfb instead of throwing or looping', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-chip-postdri3-'));
  const refused = [];
  const { desktop, logs, closeServers } = makeFakeDesktop(root, { dri3: true, failAfterDri3: true, onRefuse: r => refused.push(r) });
  try {
    const binding = await desktop.start();
    assert.equal(binding.screen, 'software');
    assert.equal(binding.environment.DISPLAY, ':42');
    assert.equal(desktop.refused, 'start_failed');
    assert.deepEqual(refused, ['start_failed']);
    assert.ok(logs.includes('CHARIOX-LOG browser_screen software reason=start_failed'));
  } finally {
    closeServers();
    await desktop.stop();
    await rm(root, { recursive: true, force: true });
  }
});

test('row 2899: mid-session phoc exit fails ownsDesktopDisplay and falls back automatically to Xvfb on recovery', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-chip-ended-'));
  const { desktop, logs, closeServers } = makeFakeDesktop(root, { dri3: true });
  try {
    const first = await desktop.start();
    assert.equal(first.screen, 'chip');
    const bwrapRec = desktop.children.find(c => c.name === 'bwrap');
    bwrapRec.child.pid = 910001;
    assert.equal(ownsDesktopDisplay(desktop), true);
    const phocRec = desktop.children.find(c => c.name === 'phoc');
    phocRec.child.exitCode = 1;
    assert.equal(desktop.isLive(), false);
    assert.equal(ownsDesktopDisplay(desktop), false, 'ownsDesktopDisplay checks phoc as well as bwrap');
    bwrapRec.child.pid = undefined;
    await desktop.stop();
    const recovered = await desktop.start();
    assert.equal(recovered.screen, 'software');
    assert.equal(recovered.environment.DISPLAY, ':42');
    assert.ok(logs.includes('CHARIOX-LOG browser_screen software reason=chip_screen_ended'));
  } finally {
    closeServers();
    await desktop.stop();
    await rm(root, { recursive: true, force: true });
  }
});

test('row 2899: KernelBrowserHost.rebuildChromium preserves chip screen refusal across rebuilds', async () => {
  const { KernelBrowserHost } = await import('./kernel-browser-host.mjs');
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-chip-rebuild-'));
  const desktops = [];
  const makeFakeChromium = () => {
    const desktop = {
      refused: null,
      refuseChipScreen(reason) { this.refused = reason; },
      stop: async () => {},
      close: async () => {},
    };
    desktops.push(desktop);
    return { desktop, stop: async () => {}, close: async () => {} };
  };
  const host = new KernelBrowserHost(root, {
    chromium: makeFakeChromium(),
    chromiumFactory: makeFakeChromium,
  });
  try {
    desktops[0].refuseChipScreen('browser_start_failed');
    await host.rebuildChromium();
    assert.equal(desktops.length, 2);
    assert.equal(host.chipScreenRefused, 'browser_start_failed');
    assert.equal(desktops[1].refused, 'browser_start_failed', 'rebuilt desktop keeps chip refusal');
  } finally {
    await host.stop().catch(() => {});
    await rm(root, { recursive: true, force: true });
  }
});
