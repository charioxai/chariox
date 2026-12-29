// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1905: page copies whose page hangs, and more page copies than the browser serves at once.
import test from 'node:test';
import assert from 'node:assert/strict';
import { MirrorService } from './kernel-browser-mirror.mjs';
import { Mirror2 } from './kernel-browser-mirror2.mjs';
import { hostErrorLabel } from './kernel-browser-error-label.mjs';

const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

/** A copy whose page answers nothing until `answer()`; `built` holds the credits that reached the page. */
function hanging() {
  const mirror = new Mirror2({ host: {} }), stream = { chain: Promise.resolve(), issued: 5 }, built = [];
  let answer; const page = new Promise(resolve => { answer = resolve; });
  mirror.packet = async (_, command) => { built.push(command.command_id); await page; return { sequence: ++stream.issued }; };
  const open = new Set(), ended = new Map();
  const ask = (id, more = {}) => { open.add(id); return mirror.next(stream, { command_id: id, after_sequence: 5, wait_ms: 1000, ...more }, 'scope').then(packet => { ended.set(id, packet.sequence); }, error => { ended.set(id, error); }).finally(() => open.delete(id)); };
  return { mirror, stream, built, open, ended, ask, answer };
}

test('row 1905: a page that hangs and is hidden gives the questions queued behind the stuck one back', async () => {
  const copy = hanging(), all = [];
  for (let n = 1; n <= 8; n++) all.push(copy.ask(`c${n}`));
  await sleep(5); assert.equal(copy.open.size, 8);
  all.push(copy.ask('hide', { wait_ms: 0, flush: true })); // what the viewer sends when the Tab is hidden
  await sleep(400);
  assert.deepEqual([...copy.open], ['c1', 'hide'], 'only the question the page holds and the newest one stay open');
  for (let n = 2; n <= 8; n++) assert.equal(copy.ended.get(`c${n}`), 5, 'answered with the packet the viewer has: an error would end its copy');
  copy.answer(); await Promise.all(all);
  assert.deepEqual(copy.built, ['c1', 'hide'], 'an ended question never reaches the page later');
  assert.deepEqual([copy.ended.get('c1'), copy.ended.get('hide')], [6, 7], 'no sequence is spent on an ended question');
});

test('row 1905: a page that answers in time answers every queued question itself', async () => {
  const mirror = new Mirror2({ host: {} }), stream = { chain: Promise.resolve(), issued: 5 };
  mirror.packet = async () => { await sleep(10); return { sequence: ++stream.issued }; };
  const asked = [1, 2, 3, 4].map(n => mirror.next(stream, { command_id: `c${n}`, after_sequence: 5, wait_ms: 100 }, 'scope'));
  asked.push(mirror.next(stream, { command_id: 'hide', after_sequence: 5, wait_ms: 0, flush: true }, 'scope'));
  assert.deepEqual((await Promise.all(asked)).map(packet => packet.sequence), [6, 7, 8, 9, 10]);
  await sleep(300);
});

test('row 1905: questions asked after the hide are not ended by it', async () => {
  const copy = hanging(), all = [copy.ask('c1'), copy.ask('hide', { wait_ms: 0, flush: true })];
  await sleep(5); all.push(copy.ask('shown again'));
  await sleep(400);
  assert.deepEqual([...copy.open], ['c1', 'hide', 'shown again']);
  copy.answer(); await Promise.all(all);
  assert.equal(copy.ended.get('shown again'), 8);
});

function browser(tabs) {
  const connection = { send: async (method, _params, sessionId) => { assert.equal(method, 'Page.getFrameTree'); return { frameTree: { frame: { id: sessionId, loaderId: `d-${sessionId}` } } }; } };
  const host = { generation: 1, scales: new Map(), viewport: () => ({ device_scale_factor: 1 }), pageSize: () => ({ width: 1280, height: 800 }), tabs: new Map(tabs.map(id => [id, { tab_id: id, target_id: `T-${id}`, document_id: `d-T-${id}` }])),
    async displayTarget({ tab_id }) { return { ...this.tabs.get(tab_id) }; },
    browser: { resolvePageTarget: async target => ({ connection, sessionId: target }), inputCapture: { hold: async () => async () => {} } } };
  const service = new MirrorService(host);
  service.v2.begin = () => {};
  const copy = async (tab, scope = 'terminal:a') => (await service.subscribe({ wire: 2, tab_id: tab, generation: 1, device_scale_factor: 1 }, scope)).subscription_id, show = (tab, scope) => { host.activeTarget = `T-${tab}`; return copy(tab, scope); };
  return { service, show, copy, copies: () => [...service.streams.values()].map(stream => stream.tab_id), close: () => { clearInterval(service.expiry); service.clear(); } };
}

test('row 1905: a ninth Tab gets its page copy; the copy opened longest ago in the background gives way', async () => {
  const tabs = Array.from({ length: 12 }, (_, n) => `t${n}`), it = browser(tabs), ids = [];
  try {
    for (const tab of tabs) ids.push(await it.show(tab));
    assert.deepEqual(it.copies(), tabs.slice(4), 'never more than eight, the newest stay');
    const retired = await Promise.resolve().then(() => it.service.next({ subscription_id: ids[0], generation: 1, after_sequence: 1 }, 'terminal:a')).catch(error => error);
    assert.match(hostErrorLabel(retired), /mirror_subscription_retired/, 'its viewer is told that this copy ended');
  } finally { it.close(); }
});

test('row 1905: the shown Tab never gives way, however old its copy is, and nobody is refused for it', async () => {
  const it = browser(Array.from({ length: 10 }, (_, n) => `t${n}`));
  try {
    await it.show('t0');
    for (let n = 1; n < 10; n++) await it.copy(`t${n}`); // warmed in the background
    assert.deepEqual(it.copies(), ['t0', 't3', 't4', 't5', 't6', 't7', 't8', 't9']);
    for (let n = 0; n < 7; n++) await it.copy('t0', `terminal:${n}`);
    assert.deepEqual(it.copies(), Array(8).fill('t0'));
    await assert.rejects(it.copy('t0', 'terminal:last'), /negotiation bounds/, 'eight viewers of the shown Tab: the bound stays');
  } finally { it.close(); }
});

/** The same browser with viewers: a hidden page sends a flush and marks its one warm poll. */
function viewers(tabs) {
  const it = browser(tabs), ids = new Map(); let command = 0;
  it.service.v2.packet = async stream => { await sleep(1); return { sequence: ++stream.issued }; };
  const ask = (tab, more) => it.service.next({ subscription_id: ids.get(tab), generation: 1, after_sequence: 1, wait_ms: 1000, command_id: `q${++command}`, ...more }, 'terminal:a');
  const see = tab => Promise.all([ask(tab), ask(tab), ask(tab)]), flush = tab => ask(tab, { wait_ms: 0, flush: true });
  return { ...it, see, async card(tab) { ids.set(tab, await it.copy(tab)); await see(tab); }, async open(tab) { ids.set(tab, await it.show(tab)); await see(tab); }, async warm(tab) { ids.set(tab, await it.copy(tab)); await ask(tab, { left: true }); },
    async hide(tab) { await flush(tab); await ask(tab, { left: true }); }, async handover(tab) { await Promise.all([flush(tab), see(tab)]); } };
}

test('row 1905: a page seen in a card or a second pane keeps its copy while hidden ones, all newer, give way', async () => {
  const tabs = Array.from({ length: 12 }, (_, n) => `t${n}`), it = viewers(['card', ...tabs]);
  try {
    await it.open('t0'); await it.card('card'); await it.hide('t0');
    for (const tab of tabs.slice(1)) { await it.open(tab); if (tab !== 't11') await it.hide(tab); }
    assert.deepEqual(it.copies(), ['card', ...tabs.slice(5)]);
  } finally { it.close(); }
});

test('row 1905: the copy hidden longest ago goes first, one seen again or asked for a handover counts as seen', async () => {
  const tabs = Array.from({ length: 11 }, (_, n) => `t${n}`), it = viewers(tabs);
  try {
    for (const tab of tabs.slice(0, 8)) await it.open(tab);
    for (const tab of ['t5', 't0', 't3', 't1']) await it.hide(tab);
    await it.see('t0'); await it.handover('t2');
    await it.open('t8'); assert.deepEqual(it.copies(), ['t0', 't1', 't2', 't3', 't4', 't6', 't7', 't8'], 't5 was hidden first');
    await it.open('t9'); assert.deepEqual(it.copies(), ['t0', 't1', 't2', 't4', 't6', 't7', 't8', 't9'], 't0 is seen again, so t3 is next');
    await it.open('t10'); assert.ok(!it.copies().includes('t1') && it.copies().includes('t2'), 'a flush of a page that is seen is no hide');
  } finally { it.close(); }
});

test('row 1905: a copy warmed and never seen gives way before a page somebody looks at', async () => {
  const it = viewers(['card', 'front', 'w1', 'w2', 'w3', 'w4', 'w5', 'w6', 'new', 'newer']);
  try {
    await it.card('card'); await it.open('front');
    for (let n = 1; n < 7; n++) await it.warm(`w${n}`);
    await it.open('new');
    assert.deepEqual(it.copies(), ['card', 'front', 'w2', 'w3', 'w4', 'w5', 'w6', 'new']);
  } finally { it.close(); }
});

test('a single unmarked poll wakes a hidden tab, including from an older viewer', async () => {
  const shown = [];
  const mirror = new Mirror2({ host: { onMirrorStreamShown: id => shown.push(id) } });
  const stream = { tab_id: 'tab', chain: Promise.resolve(), issued: 5 };
  mirror.packet = async () => ({ sequence: stream.issued });
  const ask = options => mirror.next(stream, { after_sequence: 5, wait_ms: 0, ...options }, 'scope');
  await ask({ flush: true, left: true });
  await ask({ left: true });
  assert.equal(stream.left, true);
  assert.deepEqual(shown, []);
  // Old viewers also send an unmarked request while hidden. Waking early costs
  // some idle time, but the next visible picture must still be delivered.
  await ask({});
  assert.equal(stream.left, false);
  assert.equal(stream.hiddenAt, undefined);
  await ask({});
  assert.deepEqual(shown, ['tab']);
});

for (const [name, again] of [['resend', { resend: true }], ['reset', { after_sequence: 0 }]]) {
  test(`a ${name} of a page that is seen again ends the hide, one marked as hidden does not`, async () => {
    const shown = [];
    const mirror = new Mirror2({ host: { onMirrorStreamShown: id => shown.push(id) } });
    const stream = { tab_id: 'tab', chain: Promise.resolve(), issued: 5 };
    mirror.packet = async () => ({ sequence: stream.issued });
    const ask = options => mirror.next(stream, { after_sequence: 5, wait_ms: 0, ...options }, 'scope');
    await ask({ flush: true, left: true });
    await ask({ ...again, left: true });
    assert.equal(stream.left, true, 'still hidden');
    await ask({ ...again, _early: true });
    assert.equal(stream.left, true, 'the kernel\'s own first question says nothing about the viewer');
    await ask(again);
    assert.equal(stream.left, false);
    assert.equal(stream.hiddenAt, undefined);
    assert.deepEqual(shown, ['tab']);
  });
}
