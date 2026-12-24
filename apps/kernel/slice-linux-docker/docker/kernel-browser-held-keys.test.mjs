// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2099: a person's key on the live video goes down at the finger's down and up at its up; whatever else ends it only lets go.
import assert from 'node:assert/strict';
import test from 'node:test';
import { HeldKeys, followStroke, strokeAsKey, validStroke } from './kernel-browser-held-keys.mjs';
import { inputHostTab } from './kernel-browser-input.mjs';
import { inputVisiblePage } from './kernel-browser-page-display.mjs';
import { LinuxCapture } from './kernel-browser-native.mjs';

const tab = { tab_id: 'tab-a', target_id: 'target-a', document_id: 'doc-a' };
const stroke = (phase, more = {}) => ({ kind: 'keystroke', phase, press: 1, key: 'a', code: 'KeyA', key_code: 65, modifiers: 0, ...more });

/** The path of the live video over a host that has only what a key needs, with the CDP messages it sends. */
function display({ free = true, silenceMs, answer = async () => ({}) } = {}) {
  const sent = [], events = [], stream = { subscription_id: 's', regionTarget: { kind: 'visible_page' }, tab_id: 'tab-a', generation: 1, regionLease: { document_id: 'doc-a' }, observed_by: 'viewer-a', expires: Infinity, regionWindow: { isCurrent: () => true }, regionSource: { attested: true, valid: () => true }, regionCurrent: async () => true };
  const connection = { send: async (method, params) => { if (method !== 'Input.dispatchKeyEvent') return {}; sent.push(params); return answer(params); } };
  const browser = { inputCapture: { run: (_c, _s, run) => run() }, resolvePageTarget: async () => ({ connection, sessionId: 'session' }), currentPageFrame: () => ({ connection, sessionId: 'session', frame: { loaderId: 'doc-a' } }) };
  const host = { generation: 1, displays: new Map([['s', stream]]), tabs: new Map([['tab-a', { ...tab }]]), observe: state => state, tabState: () => ({ tabs: 1 }), popups: [], reconcile: async () => {}, popupEvidence: { capture: async (_browser, _tab, action, run) => run(() => { host.popups.push(action); return () => {}; }) },
    heldKeys: new HeldKeys({ event: name => events.push(name), ask: async () => free, ...(silenceMs ? { silenceMs } : {}) }),
    request: (command, { signal, inputGuard }) => inputHostTab(browser, tab, command.input, { signal, inputGuard, holdKey: (key, up) => host.heldKeys.start({ scope: command.observed_by, tab, stream, press: command.input.stroke.press, key, up }) }) };
  const send = (input, scope = 'viewer-a') => inputVisiblePage(host, stream, { op: 'input', tab_id: 'tab-a', generation: 1, _action_id: 'action-1', input }, scope, undefined);
  return { host, sent, events, send, stream };
}
const short = list => list.map(event => `${event.type === 'keyDown' ? 'down' : 'up'} ${event.key}${event.autoRepeat ? ' again' : ''}${event.text ? ` "${event.text}"` : ''}`);

test('a letter goes down with its text and up without it, and repeats while it rests', async () => {
  const { send, sent, host } = display();
  await send(stroke('down')); await send(stroke('down', { repeat: true })); await send(stroke('hold')); await send(stroke('up'));
  assert.deepEqual(short(sent), ['down a "a"', 'down a again "a"', 'up a']);
  assert.deepEqual({ ...sent[0] }, { type: 'keyDown', key: 'a', code: 'KeyA', windowsVirtualKeyCode: 65, modifiers: 0, text: 'a', unmodifiedText: 'a' });
  assert.equal(host.heldKeys.entries.size, 0);
});

test("the page hears the person's own key: ñ, a German slash, both Shifts, the number pad", async () => {
  const { send, sent } = display();
  await send(stroke('down', { press: 1, key: 'Shift', code: 'ShiftRight', key_code: 16, modifiers: 8 }));
  await send(stroke('down', { press: 2, key: '/', code: 'Digit7', key_code: 55, modifiers: 8 }));
  await send(stroke('up', { press: 2, modifiers: 8 })); await send(stroke('up', { press: 1 }));
  await send(stroke('down', { press: 3, key: 'ñ', code: 'Semicolon', key_code: 192 })); await send(stroke('up', { press: 3 }));
  await send(stroke('down', { press: 4, key: '5', code: 'Numpad5', key_code: 101 })); await send(stroke('up', { press: 4 }));
  assert.deepEqual(short(sent), ['down Shift', 'down / "/"', 'up /', 'up Shift', 'down ñ "ñ"', 'up ñ', 'down 5 "5"', 'up 5']);
  assert.deepEqual([sent[0].code, sent[0].windowsVirtualKeyCode, sent[0].location, sent[0].modifiers], ['ShiftRight', 16, 2, 8]);
  assert.deepEqual([sent[1].code, sent[1].windowsVirtualKeyCode, sent[1].modifiers], ['Digit7', 55, 8]);
  assert.equal(sent[3].modifiers, 0, 'Shift is up when it goes up');
  assert.deepEqual([sent[4].code, sent[4].windowsVirtualKeyCode], ['Semicolon', 192]);
  assert.deepEqual([sent[6].code, sent[6].location, sent[6].isKeypad], ['Numpad5', 3, true]);
});

test('a chord types no text, Enter breaks the line, and an unknown key is refused', async () => {
  const { send, sent } = display();
  for (const [press, key, modifiers] of [[1, 'b', 2], [2, 'Enter', 0], [3, 'Enter', 8], [4, 'ArrowLeft', 9]]) { await send(stroke('down', { press, key, code: '', key_code: 0, modifiers })); await send(stroke('up', { press })); }
  assert.deepEqual(short(sent), ['down b', 'up b', 'down Enter "\r"', 'up Enter', 'down Enter "\r"', 'up Enter', 'down ArrowLeft', 'up ArrowLeft']);
  assert.deepEqual(sent.filter(event => event.type === 'keyDown').map(event => [event.windowsVirtualKeyCode, event.modifiers]), [[66, 2], [13, 0], [13, 8], [37, 9]]);
  await assert.rejects(send(stroke('down', { press: 5, key: 'LaunchMail' })), /unsupported key/);
});

test('the next key does not wait for a page that answers late, and keeps its order', async () => {
  const { send, sent } = display({ answer: () => new Promise(() => {}) }), at = performance.now();
  for (const [press, key] of [[1, 'a'], [2, 'b'], [3, 'c']]) { await send(stroke('down', { press, key })); await send(stroke('up', { press })); }
  assert.deepEqual(short(sent), ['down a "a"', 'up a', 'down b "b"', 'up b', 'down c "c"', 'up c']);
  assert.ok(performance.now() - at < 500);
});

test('every other end lets each held key go exactly once, without a letter', async () => {
  for (const [reason, matches] of [['viewer', (entry, stream) => entry.stream === stream], ['control', entry => entry.tab_id === 'tab-a' && entry.scope !== 'viewer-b'], ['tab', entry => entry.tab_id !== 'tab-b'], ['stop', () => true]]) {
    const { send, sent, events, host, stream } = display();
    await send(stroke('down', { press: 1, key: 'Shift', code: 'ShiftLeft', modifiers: 8 })); await send(stroke('down', { press: 2, key: 'W', code: 'KeyW', modifiers: 8 }));
    sent.length = 0;
    await Promise.all([host.heldKeys.endIf(entry => matches(entry, stream), reason), host.heldKeys.endIf(entry => matches(entry, stream), reason)]);
    assert.deepEqual(short(sent), ['up Shift', 'up W'], reason);
    assert.deepEqual(events, [`key_let_go ${reason}`, `key_let_go ${reason}`]);
    await send(stroke('up', { press: 2 })); await send(stroke('down', { press: 2, key: 'W', repeat: true }));
    assert.equal(sent.length, 2, 'a late way up and a late repeat do nothing');
  }
});

test("the viewer's cancel lets go", async () => {
  const { send, sent, events } = display();
  await send(stroke('down')); await send(stroke('cancel')); await send(stroke('up'));
  assert.deepEqual(short(sent), ['down a "a"', 'up a']); assert.deepEqual(events, ['key_let_go viewer']);
});

test('a line that says nothing lets go; keys that rest on a live line stay down, all of them', async () => {
  const { send, sent, events } = display({ silenceMs: 60 });
  await send(stroke('down', { press: 1 })); await send(stroke('down', { press: 2, key: 'd' }));
  for (let i = 0; i < 4; i++) { await new Promise(resolve => setTimeout(resolve, 30)); await send(stroke('hold', { press: 2 })); }
  assert.equal(sent.length, 2);
  await new Promise(resolve => setTimeout(resolve, 150));
  assert.deepEqual(short(sent).slice(2).sort(), ['up a', 'up d']); assert.deepEqual(events, ['key_let_go silent', 'key_let_go silent']);
});

test('Space let go by anything else presses no button; the person\'s own release does', async () => {
  for (const [free, own, expected] of [[false, false, 'up Unidentified'], [true, false, 'up  '], [false, true, 'up  ']]) {
    const { send, sent, host } = display({ free });
    await send(stroke('down', { key: 'Space', code: 'Space', key_code: 32 })); await send(stroke(own ? 'up' : 'cancel'));
    assert.equal(short(sent)[1], expected); assert.deepEqual(host.popups, own ? ['action-1'] : [], 'the button of a person may open a window');
  }
  const { send, sent, host } = display(); host.heldKeys.ask = () => new Promise(() => {});
  await send(stroke('down', { key: 'Space', code: 'Space' })); const at = performance.now(); await send(stroke('cancel'));
  assert.equal(short(sent)[1], 'up Unidentified'); assert.ok(performance.now() - at < 400);
});

test('the page under a held key changes: it is let go, and its repeats type nothing on the next page', async () => {
  const { send, sent, events, host } = display();
  await send(stroke('down')); host.tabs.set('tab-a', { ...tab, document_id: 'doc-b' });
  await followStroke(host, { tab_id: 'tab-a', input: stroke('down', { repeat: true }) }, 'viewer-a');
  assert.deepEqual(short(sent), ['down a "a"', 'up a']); assert.deepEqual(events, ['key_let_go page']);
  const reasons = [], capture = new LinuxCapture({ sessionId: 'session', tab, timing: () => {} });
  capture.letGo = reason => reasons.push(reason);
  try { capture.onCdp({ method: 'Page.frameNavigated', sessionId: 'session', params: { frame: { loaderId: 'doc-b' } } }); } catch { /* the bare capture has nothing to fence */ }
  assert.deepEqual(reasons, ['page']);
});

test('another viewer neither repeats nor lets go of a key it did not press, and no more than sixteen are held', async () => {
  const { send, sent, host } = display();
  await send(stroke('down'));
  assert.equal(host.heldKeys.find('viewer-b', 'tab-a', 1), null);
  await followStroke(host, { tab_id: 'tab-a', input: stroke('up') }, 'viewer-b');
  assert.equal(sent.length, 1);
  for (let press = 2; press <= 20; press++) await send(stroke('down', { press }));
  assert.equal(host.heldKeys.entries.size, 16);
  await host.heldKeys.endIf(() => true, 'stop');
});

test('only whole, bounded messages are a key stroke', () => {
  assert.ok(validStroke(stroke('down'))); assert.ok(validStroke({ phase: 'up', press: 3 }));
  for (const bad of [{ phase: 'tap' }, { press: 0 }, { key: 7 }, { code: 'Key A' }, { code: 'A'.repeat(25) }, { key_code: 256 }, { key_code: 1.5 }]) assert.equal(validStroke({ ...stroke('down'), ...bad }), false, JSON.stringify(bad));
  assert.deepEqual(strokeAsKey(stroke('down')), { kind: 'key', key: 'a', modifiers: 0, stroke: { press: 1, code: 'KeyA', key_code: 65, repeat: false } });
});
