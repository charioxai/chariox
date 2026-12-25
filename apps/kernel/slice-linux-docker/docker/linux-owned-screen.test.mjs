// The Browser's private screen: drawn by the graphics chip where the machine really offers it, by the processor everywhere else.
import test from 'node:test';
import assert from 'node:assert/strict';
import { screenOffer, screenLogLine } from './linux-owned-screen.mjs';
import { LinuxOwnedDesktop, desktopEnvironment } from './linux-owned-desktop.mjs';
import { mkdtemp, rm } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

const machine = ({ nodes = ['card0', 'renderD128'], open = true, programs = ['Xwayland', 'phoc'] } = {}) => ({
  readdirSync: directory => { if (directory !== '/dev/dri' || !nodes) throw Object.assign(new Error('none'), { code: 'ENOENT' }); return nodes; },
  accessSync: file => {
    if (file.startsWith('/dev/dri/') ? open : programs.some(name => file === `/usr/bin/${name}`)) return;
    throw Object.assign(new Error('closed'), { code: 'EACCES' });
  },
});
const offer = (options, extra = {}) => screenOffer({ PATH: '/bin:/usr/bin' }, { fs: machine(options), ...extra });

test('the chip is offered where a render node opens and both programs are installed', () => {
  assert.deepEqual(offer(), { kind: 'chip', node: '/dev/dri/renderD128' });
});
test('every machine without it keeps the software screen and says why', () => {
  assert.deepEqual(offer({ nodes: null }), { kind: 'software', reason: 'no_render_node' });
  assert.deepEqual(offer({ nodes: ['card0'] }), { kind: 'software', reason: 'no_render_node' });
  assert.deepEqual(offer({ open: false }), { kind: 'software', reason: 'render_node_closed' });
  assert.deepEqual(offer({ programs: ['phoc'] }), { kind: 'software', reason: 'xwayland_missing' });
  assert.deepEqual(offer({ programs: ['Xwayland'] }), { kind: 'software', reason: 'compositor_missing' });
});
test('a Browser that runs as another user than the kernel keeps the software screen', () => {
  // The kernel's own access to the render node says nothing about that user's.
  assert.deepEqual(offer({}, { otherUser: true }), { kind: 'software', reason: 'other_user' });
});
test('a kernel that reads its pictures from the X screen keeps the software screen until its speed is measured', () => {
  const fs = machine();
  assert.deepEqual(screenOffer({ PATH: '/usr/bin' }, { fs, readsScreen: true }), { kind: 'software', reason: 'kernel_reads_screen' });
});
test('the log names the screen and a fixed reason, never a path or text of a program', () => {
  assert.equal(screenLogLine({ kind: 'chip', node: '/dev/dri/renderD128' }), 'CHARIOX-LOG browser_screen chip');
  assert.equal(screenLogLine({ kind: 'software', reason: 'no_dri3' }), 'CHARIOX-LOG browser_screen software reason=no_dri3');
  assert.throws(() => screenLogLine({ kind: 'software', reason: '/home/someone' }), /reason/);
});
test('Chromium never learns of the compositor: it would leave the X11 screen', () => {
  const env = desktopEnvironment({ PATH: '/usr/bin', WAYLAND_DISPLAY: 'wayland-0', WAYLAND_SOCKET: '7' }, '/owned/runtime', 1000);
  assert.equal(env.WAYLAND_DISPLAY, undefined); assert.equal(env.WAYLAND_SOCKET, undefined);
});

// The desktop with every program replaced: what it starts, in which order, and what it says.
async function started({ offered, dri3 = true, fails, session, twice = false } = {}) {
  const root = await mkdtemp(path.join(os.tmpdir(), 'owned-screen-')), launched = [], said = [];
  const desktop = new LinuxOwnedDesktop(root, { size: { width: 2560, height: 2647 }, screen: { offer: () => offered, offersDri3: async () => dri3, log: line => said.push(line) },
    readsScreen: false, commands: Object.fromEntries(['bwrap', 'Xvfb', 'Xwayland', 'phoc', 'dbus-daemon', 'openbox', 'setxkbmap'].map(name => [name, process.execPath])) });
  desktop.uid = 1000;
  desktop.startServer = async (kind, env) => { launched.push({ kind, env }); if (fails === kind) throw new Error('MP-08: desktop child exited before readiness'); return '7'; };
  desktop.stopServer = async kind => { launched.push({ stopped: kind }); };
  desktop.startSession = async () => session?.(launched.findLast(item => item.kind)?.kind);
  try { let binding = await desktop.start(); if (twice) { await desktop.stop(); binding = await desktop.start(); } return { launched, said, screen: binding.screen, env: binding.environment }; }
  finally { await desktop.stop(); await rm(root, { recursive: true, force: true }); }
}
const chip = { kind: 'chip', node: '/dev/dri/renderD128' };
test('the chip screen is taken when its X server really offers DRI3', async () => {
  const run = await started({ offered: chip });
  assert.deepEqual(run.launched.map(item => item.kind ?? `stop ${item.stopped}`), ['chip']);
  assert.equal(run.screen, 'chip'); assert.deepEqual(run.said, ['CHARIOX-LOG browser_screen chip']);
  assert.equal(run.env.WAYLAND_DISPLAY, undefined);
});
test('an X server without DRI3 is ended before the software screen starts, and the log says it', async () => {
  const run = await started({ offered: chip, dri3: false });
  assert.deepEqual(run.launched.map(item => item.kind ?? `stop ${item.stopped}`), ['chip', 'stop chip', 'software']);
  assert.equal(run.screen, 'software'); assert.deepEqual(run.said, ['CHARIOX-LOG browser_screen software reason=no_dri3']);
});
test('a chip screen that does not start is ended and named', async () => {
  const run = await started({ offered: chip, fails: 'chip' });
  assert.deepEqual(run.launched.map(item => item.kind ?? `stop ${item.stopped}`), ['chip', 'stop chip', 'software']);
  assert.deepEqual(run.said, ['CHARIOX-LOG browser_screen software reason=start_failed']);
});
test('a machine without a chip starts only the software screen, as before', async () => {
  const run = await started({ offered: { kind: 'software', reason: 'no_render_node' } });
  assert.deepEqual(run.launched.map(item => item.kind), ['software']);
  assert.deepEqual(run.said, ['CHARIOX-LOG browser_screen software reason=no_render_node']);
});

test('a desktop that does not get ready on the chip screen starts once more on the software screen; one line, after it is ready', async () => {
  const run = await started({ offered: chip, session: kind => { if (kind === 'chip') throw new Error('MP-08: desktop failed to become ready (phoc, exit signal)'); } });
  assert.deepEqual(run.launched.map(item => item.kind), ['chip', 'software']);
  assert.equal(run.screen, 'software'); assert.deepEqual(run.said, ['CHARIOX-LOG browser_screen software reason=start_failed']);
  await assert.rejects(started({ offered: chip, session: () => { throw new Error('no window manager'); } }), /no window manager/);
});
test('a chip without DRI3 is not tried again at every start of the Browser; one that only failed to start is', async () => {
  const kinds = run => run.launched.map(item => item.kind).filter(Boolean);
  assert.deepEqual(kinds(await started({ offered: chip, dri3: false, twice: true })), ['chip', 'software', 'software']);
  assert.deepEqual(kinds(await started({ offered: chip, fails: 'chip', twice: true })), ['chip', 'software', 'chip', 'software']);
});

test('a chip screen that ends in use is not live any more; the next start says so and gives the pages the software screen', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'owned-screen-end-')), kinds = [], said = [];
  const desktop = new LinuxOwnedDesktop(root, { screen: { offer: () => chip, offersDri3: async () => true, log: line => said.push(line) }, commands: Object.fromEntries(['bwrap', 'Xvfb', 'Xwayland', 'phoc', 'dbus-daemon', 'openbox', 'setxkbmap'].map(name => [name, process.execPath])) });
  desktop.uid = 1000; desktop.startSession = async () => {}; desktop.stopServer = async () => {};
  const compositor = { pid: undefined, exitCode: null, signalCode: null };
  desktop.startServer = async kind => { kinds.push(kind); if (kind === 'chip') desktop.children.push({ name: 'phoc', core: true, child: compositor, identity: null }); return '7'; };
  try {
    await desktop.start(); assert.equal(desktop.isLive(), true);
    compositor.signalCode = 'SIGSEGV'; // the compositor ends in the middle of use
    assert.equal(desktop.isLive(), false, 'the Browser host sees the loss and starts again with its pages');
    await desktop.stop(); const next = await desktop.start();
    assert.equal(next.screen, 'software'); assert.deepEqual(kinds, ['chip', 'software']);
    assert.deepEqual(said, ['CHARIOX-LOG browser_screen chip', 'CHARIOX-LOG browser_screen software reason=chip_screen_ended']);
  } finally { await desktop.stop(); await rm(root, { recursive: true, force: true }); }
});
