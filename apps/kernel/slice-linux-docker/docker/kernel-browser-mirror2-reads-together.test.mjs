// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { Mirror2 } from './kernel-browser-mirror2.mjs';

const PNG = Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), Buffer.alloc(3000, 1)]);
const world = { ref: 'observer', sessionId: 'S', frame: { id: 'F', loaderId: 'D' }, connection: { async send() { throw Error('not cached'); } } };
const image = (n, url = `https://site.example/${n}.png`) => ({ key: `r${n}`, kind: 'image', url, state: 'new', tries: 0, sent: false });
const streamOf = entries => ({ issued: 1, movedAt: 0, loadedCount: 1, resources: new Map(entries.map(entry => [entry.key, entry])) });

// A page at work answers in its pauses only: everything asked before a pause is answered in it.
function busyPage({ body = () => PNG, evaluate = () => [] } = {}) {
  let waiting = [], pauses = 0, reads = [], running = true;
  const inPause = answer => new Promise((resolve, reject) => waiting.push(() => { try { resolve(answer()); } catch (error) { reject(error); } }));
  const tick = () => { if (!running) return; if (waiting.length) { pauses++; const now = waiting; waiting = []; for (const answer of now) answer(); } setTimeout(tick, 2); };
  tick();
  const mirror = new Mirror2({ host: { browser: { responseBodies: { read: (_world, url) => { reads.push(url); return inPause(() => body(url)); } } } } });
  mirror.evaluate = (_world, expression) => expression.includes('.nearImages(') ? Promise.resolve({ near: [], all: [] }) : inPause(() => evaluate(expression));
  return { mirror, reads, get pauses() { return pauses; }, stop() { running = false; } };
}

test('the pictures of one packet are asked of a busy page together, and keep their order', async () => {
  const page = busyPage(), entries = [1, 2, 3, 4, 5, 6, 7, 8].map(n => image(n));
  try {
    const out = await page.mirror.materializeWorld(world, entries, 0, 256 * 1024, streamOf(entries));
    assert.deepEqual(out.map(r => r.key), entries.map(entry => entry.key));
    assert.ok(page.pauses <= 2, `eight pictures took ${page.pauses} pauses of the page`);
  } finally { page.stop(); }
});

test('what did not fit into a packet is sent with the next one without a second read', async () => {
  const page = busyPage(), entries = [1, 2, 3, 4].map(n => image(n)), stream = streamOf(entries), budget = 6000;
  try {
    const first = await page.mirror.materializeWorld(world, entries, 0, budget, stream);
    assert.ok(first.length < 4);
    stream.issued++;
    await page.mirror.materializeWorld(world, entries.filter(entry => !entry.sent), 0, 256 * 1024, stream);
    assert.ok(entries.every(entry => entry.sent));
    assert.equal(page.reads.length, 4);
  } finally { page.stop(); }
});

test('reads kept for later are bounded, however far the page scrolls', async () => {
  const page = busyPage(), entries = Array.from({ length: 40 }, (_, n) => image(n + 1)), stream = streamOf(entries);
  try {
    for (let at = 0; at < 40; at += 10) { await page.mirror.materializeWorld(world, entries.slice(at, at + 10), 0, 4000, stream); stream.issued++; }
    assert.ok(entries.filter(entry => entry.reading).length <= 8);
  } finally { page.stop(); }
});

test('a picture the page had not loaded when it was read ahead is read again', async () => {
  let there = false;
  const page = busyPage({ body: url => url.includes('/2.') && !there ? null : PNG }), entries = [image(1), image(2)], stream = streamOf(entries);
  world.connection.send = async method => { if (method === 'Page.getResourceTree') return { frameTree: { frame: { id: 'F' }, resources: [] } }; throw Error('not cached'); };
  try {
    await page.mirror.materializeWorld(world, entries, 0, 4004, stream);
    assert.equal(entries[1].sent, false);
    there = true; stream.issued++; stream.loadedCount++;
    const [late] = await page.mirror.materializeWorld(world, [entries[1]], 0, 256 * 1024, stream);
    assert.equal(late.key, 'r2');
  } finally { page.stop(); }
});

test('the characters of the page are asked for once for all fonts of a packet', async t => {
  // Keep all three reads in the same packet even when the font worker starts slowly.
  t.mock.timers.enable({ apis: ['Date'], now: 1_000_000 });
  const font = readFileSync(new URL('./fixtures/fonts/LiberationSans-Regular.woff2', import.meta.url)), asked = [];
  const page = busyPage({ body: () => font, evaluate: expression => { asked.push(expression); return [...'Hello world'].map(c => c.codePointAt(0)); } });
  const entries = [1, 2, 3].map(n => ({ ...image(n, `https://site.example/${n}.woff2`), kind: 'font' }));
  try {
    const out = await page.mirror.materializeWorld(world, entries, 0, 256 * 1024, streamOf(entries));
    assert.equal(out.length, 3);
    assert.equal(asked.length, 1);
    assert.ok(page.pauses <= 3, `three fonts took ${page.pauses} pauses of the page`);
  } finally { page.stop(); page.mirror.fontSubsets.close(); }
});

test('a font that uses the packet budget leaves the other fonts for the next credit', async t => {
  t.mock.timers.enable({ apis: ['Date'], now: 1_000_000 });
  const font = readFileSync(new URL('./fixtures/fonts/LiberationSans-Regular.woff2', import.meta.url));
  const page = busyPage({ body: () => font });
  const entries = [1, 2, 3].map(n => ({ ...image(n, `https://site.example/${n}.woff2`), kind: 'font' }));
  const stream = { ...streamOf(entries), frameSlots: new Map() };
  let first = true;
  page.mirror.subsetFont = async (_world, bytes) => {
    if (first) { first = false; t.mock.timers.tick(100); }
    return bytes;
  };
  try {
    const packet = () => page.mirror.materialize(world, stream, 'font', 1);
    assert.deepEqual((await packet()).map(r => r.key), ['r1']);
    stream.issued++;
    assert.deepEqual((await packet()).map(r => r.key), ['r2', 'r3']);
    assert.equal(page.reads.length, 3);
  } finally { page.stop(); }
});
