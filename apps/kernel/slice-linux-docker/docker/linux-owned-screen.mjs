// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2899: private GPU-backed Linux desktop screen (rootful Xwayland on headless phoc) where the
// host offers it, falling back automatically to software Xvfb everywhere else. Decided from live
// host capabilities and a live DRI3 start check, never from the person's login session.
import fs from 'node:fs';
import { lstat, readdir, readFile } from 'node:fs/promises';
import net from 'node:net';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const reasons = new Set([
  'no_render_node',
  'render_node_closed',
  'xwayland_missing',
  'compositor_missing',
  'other_user',
  'software_requested',
  'no_dri3',
  'start_failed',
  'browser_start_failed',
  'chip_screen_ended',
]);
const software = reason => ({ kind: 'software', reason });

/// `otherUser`: the Browser runs as another user than the kernel, whose own access to the chip says nothing.
/// `softwareRequested`: caller explicitly asked for software rendering (CHARIOX_BROWSER_DISPLAY_SOFTWARE=1).
export function screenOffer(
  environment = {},
  {
    fs: files = fs,
    otherUser = false,
    softwareRequested = environment?.CHARIOX_BROWSER_DISPLAY_SOFTWARE === '1',
    commands = {},
  } = {},
) {
  if (softwareRequested) return software('software_requested');
  let nodes = [];
  try {
    nodes = files.readdirSync('/dev/dri').filter(name => /^renderD\d+$/.test(name)).sort();
  } catch { /* no DRM device directory */ }
  if (!nodes.length) return software('no_render_node');
  if (otherUser) return software('other_user');
  const may = (file, mode) => {
    try { files.accessSync(file, mode); return true; } catch { return false; }
  };
  const node = nodes.map(name => `/dev/dri/${name}`).find(file => may(file, fs.constants.R_OK | fs.constants.W_OK));
  if (!node) return software('render_node_closed');
  const installed = name => {
    const program = commands[name] ?? name;
    const candidates = program.includes('/')
      ? [program]
      : (environment?.PATH ?? '/bin:/usr/bin').split(path.delimiter).map(root => path.join(root || '.', program));
    return candidates.some(file => may(file, fs.constants.X_OK));
  };
  if (!installed('Xwayland')) return software('xwayland_missing');
  if (!installed('phoc')) return software('compositor_missing');
  return { kind: 'chip', node };
}

/// One line for the daemon log: the screen that was taken and, for software, the fixed reason.
export function screenLogLine({ kind, reason }) {
  if (kind === 'chip') return 'CHARIOX-LOG browser_screen chip';
  if (!reasons.has(reason)) throw new Error('MP-11: unknown screen reason');
  return `CHARIOX-LOG browser_screen software reason=${reason}`;
}

/// Private headless compositor config: one output at the desktop size, scale 1, no Xwayland of its own.
export const compositorSettings = ({ width, height }) =>
  `[core]\nxwayland = false\n\n[output:HEADLESS-1]\nenable = true\nmode = ${width}x${height}@60\nscale = 1\n`;

/// Private compositor env: strips all login session variables; draws only on the chosen DRM render node.
export const compositorEnvironment = (environment, node, runtime) => {
  const {
    DISPLAY,
    XAUTHORITY,
    WAYLAND_DISPLAY,
    WAYLAND_SOCKET,
    DBUS_SESSION_BUS_ADDRESS,
    PULSE_SERVER,
    ...rest
  } = environment;
  return {
    ...rest,
    // Disable D-Bus explicitly: Debian/Mobian phoc (<0.48) can autolaunch a session bus
    // or hit its D-Bus idle-inhibitor UAF when DBUS_SESSION_BUS_ADDRESS is merely unset.
    DBUS_SESSION_BUS_ADDRESS: 'disabled:',
    XDG_RUNTIME_DIR: runtime,
    WLR_BACKENDS: 'headless',
    WLR_HEADLESS_OUTPUTS: '1',
    WLR_RENDERER: 'gles2',
    WLR_RENDER_DRM_DEVICE: node,
    WLR_LIBINPUT_NO_DEVICES: '1',
    GSETTINGS_BACKEND: 'memory',
    NO_AT_BRIDGE: '1',
  };
};

/// Waits for the private headless compositor to publish its `wayland-N` socket inside `runtime`.
export async function waitForWaylandSocket(runtime, child, { timeoutMs = 2000, pollMs = 25 } = {}) {
  let exited = child.exitCode !== null || child.signalCode !== null;
  let failed = false;
  const onExit = () => { exited = true; };
  const onError = () => { failed = true; };
  child.once('exit', onExit);
  child.once('error', onError);
  const deadline = Date.now() + timeoutMs;
  try {
    while (true) {
      if (failed) throw new Error('MP-08: desktop executable unavailable');
      if (exited) throw new Error('MP-08: desktop child exited before readiness');
      try {
        const entries = (await readdir(runtime)).filter(name => /^wayland-\d+$/.test(name)).sort();
        for (const name of entries) {
          try {
            const info = await lstat(path.join(runtime, name));
            if (info.isSocket()) return name;
          } catch {}
        }
      } catch {}
      if (Date.now() >= deadline) throw new Error('MP-08: desktop readiness timeout');
      await delay(pollMs);
    }
  } finally {
    child.off('exit', onExit);
    child.off('error', onError);
  }
}

const padded = data => Buffer.concat([data, Buffer.alloc((4 - (data.length % 4)) % 4)]);

/// Asks the running X server whether it offers DRI3. Xwayland offers DRI3 only when backed by a real GPU.
export async function offersDri3({ DISPLAY, XAUTHORITY }, { timeout = 1500, connect = net.connect } = {}) {
  let cookie;
  try {
    cookie = (await readFile(XAUTHORITY)).subarray(-16);
  } catch {
    return false;
  }
  if (!/^:\d{1,5}$/.test(DISPLAY ?? '') || cookie.length !== 16) return false;
  const name = Buffer.from('MIT-MAGIC-COOKIE-1');
  const hello = Buffer.alloc(12);
  hello.write('l', 0, 'latin1');
  hello.writeUInt16LE(11, 2);
  hello.writeUInt16LE(name.length, 6);
  hello.writeUInt16LE(cookie.length, 8);
  const question = Buffer.alloc(8);
  question[0] = 98; // QueryExtension
  question.writeUInt16LE(3, 2); // request length in 4-byte units (8 + 4 bytes for "DRI3")
  question.writeUInt16LE(4, 4); // name length
  return new Promise(resolve => {
    const socket = connect({ path: `\0/tmp/.X11-unix/X${DISPLAY.slice(1)}` });
    let data = Buffer.alloc(0);
    let greeting = 0;
    const finish = answer => {
      clearTimeout(timer);
      socket.destroy();
      resolve(answer);
    };
    const timer = setTimeout(() => finish(false), timeout);
    socket.on('error', () => finish(false));
    socket.on('close', () => finish(false));
    socket.on('connect', () => socket.write(Buffer.concat([hello, padded(name), padded(cookie)])));
    socket.on('data', chunk => {
      data = Buffer.concat([data, chunk]);
      if (!greeting && data.length >= 8) {
        if (data[0] !== 1) {
          finish(false);
          return;
        }
        greeting = 8 + 4 * data.readUInt16LE(6);
        socket.write(Buffer.concat([question, Buffer.from('DRI3')]));
      }
      if (greeting && data.length >= greeting + 32) {
        finish(data[greeting] === 1 && data[greeting + 8] === 1);
      }
    });
  });
}
