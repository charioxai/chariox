// Which screen the Browser's private desktop gets: Xwayland on a private compositor without a monitor where the graphics
// chip really draws for it, Xvfb everywhere else. Decided from what this machine offers, never from its name; no setting.
import fs from 'node:fs';
import { readFile } from 'node:fs/promises';
import net from 'node:net';
import path from 'node:path';

const reasons = new Set(['no_render_node', 'render_node_closed', 'xwayland_missing', 'compositor_missing', 'other_user', 'kernel_reads_screen', 'no_dri3', 'start_failed', 'chip_screen_ended']);
const software = reason => ({ kind: 'software', reason });

/// `otherUser`: the Browser runs as another user than the kernel, whose own access to the chip then says nothing.
/// `readsScreen`: this kernel reads its pictures from the X screen. From the chip's memory that is not measured to be as fast.
export function screenOffer(environment, { fs: files = fs, otherUser = false, readsScreen = false, commands = {} } = {}) {
  if (readsScreen) return software('kernel_reads_screen');
  let nodes = [];
  try { nodes = files.readdirSync('/dev/dri').filter(name => /^renderD\d+$/.test(name)).sort(); } catch {}
  if (!nodes.length) return software('no_render_node');
  if (otherUser) return software('other_user');
  const may = (file, mode) => { try { files.accessSync(file, mode); return true; } catch { return false; } };
  const node = nodes.map(name => `/dev/dri/${name}`).find(file => may(file, fs.constants.R_OK | fs.constants.W_OK));
  if (!node) return software('render_node_closed');
  const installed = name => {
    const program = commands[name] ?? name;
    return (program.includes('/') ? [program] : (environment.PATH ?? '/bin:/usr/bin').split(path.delimiter).map(root => path.join(root || '.', program))).some(file => may(file, fs.constants.X_OK));
  };
  if (!installed('Xwayland')) return software('xwayland_missing');
  if (!installed('phoc')) return software('compositor_missing');
  return { kind: 'chip', node };
}

/// One line for the daemon log: the screen that was taken and, for the software screen, the fixed word that says why.
export function screenLogLine({ kind, reason }) {
  if (kind === 'chip') return 'CHARIOX-LOG browser_screen chip';
  if (!reasons.has(reason)) throw new Error('MP-11: unknown screen reason');
  return `CHARIOX-LOG browser_screen software reason=${reason}`;
}

/// The compositor's settings: one output of the desktop's size at scale 1, and no X server of its own.
export const compositorSettings = ({ width, height }) => `[core]\nxwayland=false\n[output:HEADLESS-1]\nmode = ${width}x${height}\nscale = 1\n`;
/// The compositor sees no input device, no session and no settings of the person; it draws only on this render node.
export const compositorEnvironment = (environment, node, runtime) => {
  const { DISPLAY, XAUTHORITY, WAYLAND_DISPLAY, WAYLAND_SOCKET, DBUS_SESSION_BUS_ADDRESS, PULSE_SERVER, ...rest } = environment;
  return { ...rest, XDG_RUNTIME_DIR: runtime, WLR_BACKENDS: 'headless', WLR_HEADLESS_OUTPUTS: '1', WLR_RENDERER: 'gles2', WLR_RENDER_DRM_DEVICE: node, WLR_LIBINPUT_NO_DEVICES: '1', GSETTINGS_BACKEND: 'memory' };
};

const padded = data => Buffer.concat([data, Buffer.alloc((4 - data.length % 4) % 4)]);
/// Asks the X server itself whether it offers DRI3. Xwayland offers it only when a real chip draws for it, not with a
/// software renderer. False also when the server does not answer.
export async function offersDri3({ DISPLAY, XAUTHORITY }, { timeout = 3000, connect = net.connect } = {}) {
  let cookie;
  try { cookie = (await readFile(XAUTHORITY)).subarray(-16); } catch { return false; }
  if (!/^:\d{1,5}$/.test(DISPLAY ?? '') || cookie.length !== 16) return false;
  const name = Buffer.from('MIT-MAGIC-COOKIE-1'), hello = Buffer.alloc(12);
  hello.write('l', 0, 'latin1'); hello.writeUInt16LE(11, 2); hello.writeUInt16LE(name.length, 6); hello.writeUInt16LE(cookie.length, 8);
  const question = Buffer.alloc(8); question[0] = 98; question.writeUInt16LE(3, 2); question.writeUInt16LE(4, 4);
  return new Promise(resolve => {
    const socket = connect({ path: `\0/tmp/.X11-unix/X${DISPLAY.slice(1)}` });
    let data = Buffer.alloc(0), greeting = 0;
    const finish = answer => { clearTimeout(timer); socket.destroy(); resolve(answer); };
    const timer = setTimeout(() => finish(false), timeout);
    socket.on('error', () => finish(false)); socket.on('close', () => finish(false));
    socket.on('connect', () => socket.write(Buffer.concat([hello, padded(name), padded(cookie)])));
    socket.on('data', chunk => {
      data = Buffer.concat([data, chunk]);
      if (!greeting && data.length >= 8) {
        if (data[0] !== 1) { finish(false); return; }
        greeting = 8 + 4 * data.readUInt16LE(6);
        socket.write(Buffer.concat([question, Buffer.from('DRI3')]));
      }
      if (greeting && data.length >= greeting + 32) finish(data[greeting] === 1 && data[greeting + 8] === 1);
    });
  });
}
