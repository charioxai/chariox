// Row 1448: a person's button on the live video goes down at the finger's down and up at its up, and something else that
// ends the press lets go once, away from the place.
import assert from 'node:assert/strict';
import test from 'node:test';
import { HeldPress, pressAsWhole, validPress } from './kernel-browser-held-press.mjs';
import { inputVisiblePage } from './kernel-browser-page-display.mjs';
import { LinuxCapture } from './kernel-browser-native.mjs';

const tab = { tab_id: 'tab-a', target_id: 'target-a', document_id: 'doc-a' };
const source = (sent = []) => ({ sent, press: async (phase, x, y) => { sent.push([phase, x, y]); return true; }, wake() {} });
const down = (press = 1, x = 40, y = 60) => ({ kind: 'press', phase: 'down', press, x, y });
function held(options = {}) {
  const events = [], told = [], native = source(), press = new HeldPress({ event: name => events.push(name), tell: async (_entry, script) => { told.push(script); }, ...options });
  press.start({ scope: 'viewer-a', tab, input: down(), source: native, stream: 'stream-a' });
  return { press, native, events, told };
}
// The page display's own path over a host that has only what a press needs.
function display({ native = source(), takes = true } = {}) {
  const requests = [], stream = { subscription_id: 's', regionTarget: { kind: 'visible_page' }, tab_id: 'tab-a', generation: 1, regionLease: { document_id: 'doc-a' }, observed_by: 'viewer-a', expires: Infinity, regionWindow: { isCurrent: () => true }, regionSource: { attested: true, valid: () => true }, regionCurrent: async () => true, css_width: 800, css_height: 600 };
  const host = { generation: 1, displays: new Map([['s', stream]]), tabs: new Map([['tab-a', tab]]), heldPress: new HeldPress(), inputChangedAt: new Map(), inputEpochs: new Map(), browser: {}, observe: state => state, tabState: () => ({ tabs: 1 }), reconcile: async () => {}, popups: [],
    popupEvidence: { capture: async (_browser, _tab, action, run) => run(() => { host.popups.push(action); return () => {}; }) },
    request: async command => { requests.push(command.input); if (command.input.kind === 'press') { if (takes) await native.press('down', command.input.x, command.input.y); host.heldPress.start({ scope: 'viewer-a', tab, input: command.input, source: takes ? native : null, stream }); } return { tabs: 1 }; } };
  const send = (input, scope = 'viewer-a') => inputVisiblePage(host, stream, { op: 'input', tab_id: 'tab-a', generation: 1, _action_id: 'action-1', input }, scope, undefined);
  return { host, stream, native, requests, send };
}

test('down goes down, moves move, up goes up, and the click of the release may open a window', async () => {
  const { send, native, requests, host } = display();
  await send(down());
  assert.deepEqual(native.sent, [['down', 40, 60]]);
  await send({ ...down(), phase: 'move', x: 45, y: 66 });
  await send({ ...down(), phase: 'hold', x: 45, y: 66 });
  await send({ ...down(), phase: 'up', x: 50, y: 70 });
  assert.deepEqual(native.sent, [['down', 40, 60], ['move', 45, 66], ['up', 50, 70]]);
  assert.equal(requests.length, 1, 'only the way down passes the checks of an input');
  assert.deepEqual(host.popups, ['action-1']);
  assert.equal(host.heldPress.entry, null);
});

test('a late up, a second up and an up of another press or another viewer do nothing', async () => {
  const { send, native, host } = display();
  await send(down(7));
  await send({ ...down(6), phase: 'up' });
  await send({ ...down(7), phase: 'up' }, 'viewer-a');
  await send({ ...down(7), phase: 'up' });
  assert.deepEqual(native.sent.map(([phase]) => phase), ['down', 'up']);
  await send(down(8));
  await host.heldPress.end('control');
  await send({ ...down(8), phase: 'up' });
  assert.deepEqual(native.sent.map(([phase]) => phase), ['down', 'up', 'down', 'cancel']);
});

test('a second down without an up lets go of the first one, then goes down itself', async () => {
  const { send, native } = display();
  await send(down(1));
  await send(down(2, 300, 200));
  assert.deepEqual(native.sent, [['down', 40, 60], ['cancel', 40, 60], ['down', 300, 200]]);
});

test('an ordinary click ends a press that is still down before it goes out', async () => {
  const { send, native, requests } = display();
  await send(down(1));
  await send({ kind: 'click', x: 5, y: 6 });
  assert.deepEqual(native.sent.at(-1), ['cancel', 40, 60]);
  assert.deepEqual(requests.at(-1), { kind: 'click', x: 5, y: 6 });
});

test('a press the display does not take becomes the ordinary click or drag of its release', async () => {
  const { send, native, requests } = display({ takes: false });
  await send(down(1));
  await send({ ...down(1), phase: 'up', x: 42, y: 61 });
  await send(down(2));
  await send({ ...down(2), phase: 'move', x: 90, y: 60 });
  await send({ ...down(2), phase: 'up', x: 120, y: 80 });
  assert.deepEqual(native.sent, []);
  assert.deepEqual(requests.filter(input => input.kind !== 'press'), [{ kind: 'click', x: 40, y: 60 }, { kind: 'drag', x: 40, y: 60, to_x: 120, to_y: 80 }]);
});

test('every other end lets go exactly once, away from the place, and tells the page that no click is meant', async () => {
  for (const [reason, matches] of [['viewer', entry => entry.scope === 'viewer-a'], ['control', entry => entry.tab_id === 'tab-a' && entry.scope !== 'agent'], ['tab', entry => entry.tab_id !== 'tab-b'], ['page', entry => entry.document_id === 'doc-a']]) {
    const { press, native, events, told } = held();
    assert.deepEqual(await Promise.all([press.endIf(matches, reason), press.endIf(matches, reason)]), [true, false]);
    assert.deepEqual(native.sent, [['cancel', 40, 60]], reason);
    assert.deepEqual(events, [`press_let_go ${reason}`]);
    assert.match(told[0], /stopImmediatePropagation/);
  }
});

test('a line that says nothing for the silence limit lets go; a finger that rests on a live line does not', async () => {
  const { press, native, events } = held({ silenceMs: 60 });
  for (let i = 0; i < 4; i++) { await new Promise(resolve => setTimeout(resolve, 30)); press.touch(); }
  assert.deepEqual(native.sent, []);
  await new Promise(resolve => setTimeout(resolve, 150));
  assert.deepEqual(native.sent, [['cancel', 40, 60]]);
  assert.deepEqual(events, ['press_let_go silent']);
});

test('a page that does not answer never delays the release', async () => {
  const { press, native } = held({ tell: () => new Promise(() => {}) }), at = performance.now();
  await press.end('viewer');
  assert.ok(performance.now() - at < 400);
  assert.deepEqual(native.sent, [['cancel', 40, 60]]);
});

test('another owner of the same Tab keeps its own press', async () => {
  const { press, native } = held();
  assert.equal(await press.endIf(entry => entry.tab_id === 'tab-a' && entry.scope !== 'viewer-a', 'control'), false);
  assert.deepEqual(native.sent, []);
  press.take();
});

test('the page under a held press changes: its source says so', () => {
  const reasons = [], capture = new LinuxCapture({ sessionId: 'session', tab, timing: () => {} });
  capture.letGo = reason => reasons.push(reason);
  try { capture.onCdp({ method: 'Page.frameNavigated', sessionId: 'session', params: { frame: { loaderId: 'doc-b' } } }); } catch { /* the bare capture has nothing to fence */ }
  assert.deepEqual(reasons, ['page']);
});

test('only whole, bounded messages are a press', () => {
  assert.ok(validPress(down()));
  for (const bad of [{ phase: 'tap' }, { press: 0 }, { press: 1.5 }, { x: -1 }, { y: NaN }, { x: 2_000_000 }]) assert.equal(validPress({ ...down(), ...bad }), false, JSON.stringify(bad));
  assert.deepEqual(pressAsWhole({ x: 1, y: 2, moved: false }, { x: 3, y: 4 }), { kind: 'click', x: 1, y: 2 });
});
