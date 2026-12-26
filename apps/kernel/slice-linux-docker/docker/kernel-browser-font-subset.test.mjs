// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { FontSubsets, SUBSET_MIN_BYTES, subsetCodePoints } from './kernel-browser-font-subset.mjs';
import { Mirror2 } from './kernel-browser-mirror2.mjs';

const liberation = readFileSync(new URL('./fixtures/fonts/LiberationSans-Regular.woff2', import.meta.url));
const text = string => [...string].map(char => char.codePointAt(0));
const id = bytes => createHash('sha256').update(bytes).digest('hex');

test('MIRROR-P2-FONTS-SUBSET: the code points kept are ASCII, the page\'s characters, the whole block of a script the page uses, and an ideograph alone', () => {
  const cyrillic = text('абвгдеёжзийклмнопрстуфхцчшщъыьэюя'), strayCyrillic = text('Русская');
  const kept = new Set(subsetCodePoints([...text('ł'), ...cyrillic, ...text('é'), 0x4e2d, 0x4e2e]));
  for (const code of [0x20, 0x7e, 0xa0, 0x2019, 0x20ac, 0x2122]) assert.equal(kept.has(code), true, code.toString(16));
  assert.equal(kept.has(0xe9) && kept.has(0x142), true, 'the characters of the page');
  assert.equal(kept.has(0xe8) || kept.has(0x141), false, 'a single accented letter keeps itself only');
  assert.equal(kept.has(0x0400) && kept.has(0x047f), true, 'a Cyrillic page keeps its Cyrillic block');
  assert.equal(kept.has(0x0480), false, 'and no further block');
  assert.equal(kept.has(0x4e2d) && kept.has(0x4e2e), true);
  assert.equal(kept.has(0x4e2f), false, 'an ideograph keeps itself only');
  const some = new Set(subsetCodePoints([...strayCyrillic, ...text('àâçèéêëîïôùûü')]));
  assert.equal(some.has(0x0430) && some.has(0x0431), false, 'a few Cyrillic letters (a menu entry) keep themselves only');
  assert.equal(some.has(0xc0) && some.has(0xff), true, 'a language with accents keeps the Latin-1 block');
});

test('MIRROR-P2-FONTS-SUBSET: a large face travels as WOFF2 of the glyphs the page shows, once per face and character set', async () => {
  assert.equal(liberation.length >= SUBSET_MIN_BYTES, true);
  const subsets = new FontSubsets(); let asked = 0;
  const first = await subsets.subset(liberation, async () => (asked++, text('Hello world')));
  assert.equal(first.toString('ascii', 0, 4), 'wOF2');
  assert.equal(first.length < liberation.length / 3, true, `${first.length} of ${liberation.length}`);
  assert.equal(await subsets.subset(liberation, async () => text('Another page')), first, 'a later page the subset covers gets the same bytes');
  const cyrillic = await subsets.subset(liberation, async () => text('Привет'));
  assert.equal(cyrillic.length > first.length, true, 'a page with letters the subset lacks gets a new subset');
  assert.equal((await subsets.subset(liberation, async () => text('Hello'))).equals(cyrillic), true, 'which then covers the earlier pages too');
  assert.equal(asked, 1);
  assert.equal(await subsets.subset(Buffer.alloc(SUBSET_MIN_BYTES - 1), async () => assert.fail('a small face does not read the page')), null);
});

test('MIRROR-P2-FONTS-SUBSET: a face the subsetter cannot read stays whole', async () => {
  assert.equal(await new FontSubsets().subset(Buffer.alloc(SUBSET_MIN_BYTES * 2, 7), async () => text('x')), null);
});

test('MIRROR-P2-FONTS-SUBSET: the mirror sends the subset, and names it when the viewer retains it on the next document', async () => {
  const events = [], world = { connection: { async send() { throw Error('unrelated document resources are still loading'); } }, sessionId: 'S', frame: { id: 'F', loaderId: 'D' }, ref: 'observer' };
  const mirror = new Mirror2({ host: { timing: { event: (name, fields) => events.push([name, fields]) }, browser: { responseBodies: { async read() { return liberation; } } } } });
  mirror.evaluate = async (_world, expression) => expression.includes('textCodePoints') ? text('Hello world') : expression.includes('nearImages') ? { near: [], all: [] } : ['r1'];
  const due = () => [{ key: 'r1', url: 'https://public.example/a.woff2', kind: 'font', state: 'new' }];
  const stream = known => ({ issued: 0, movedAt: 0, loadedCount: 1, knownFonts: new Set(known), resources: new Map() });
  const [sent] = await mirror.materializeWorld(world, due(), 0, 262144, stream([]));
  const bytes = Buffer.from(sent.data_base64, 'base64');
  assert.equal(sent.mime_type, 'font/woff2');
  assert.equal(bytes.length < liberation.length / 3, true);
  assert.equal(sent.resource_id, id(bytes));
  assert.deepEqual(events.map(([name, fields]) => [name, fields.whole_bytes, fields.subset_bytes]), [['mirror2_font_subset', liberation.length, bytes.length]]);
  const [named] = await mirror.materializeWorld(world, due(), 0, 262144, stream([sent.resource_id.slice(0, 24)]));
  assert.deepEqual(named, { key: 'r1', resource_id: sent.resource_id, mime_type: 'font/woff2', data_base64: '', retained: true });
});

// A subset follows the document: text that arrives after the first delivery brings the glyphs it needs, under the same key.
test('MIRROR-P2-FONTS-SUBSET: a face sent as a subset is cut again once the document shows a character it lacks', async () => {
  let shown = 'Hello world';
  const mirror = new Mirror2({ host: { browser: { responseBodies: { async read() { return liberation; } } } } });
  const world = { connection: { async send() { throw Error('unrelated document resources are still loading'); } }, sessionId: 'S', frame: { id: 'F', loaderId: 'D' }, ref: 'observer' };
  mirror.evaluate = async (_world, expression) => expression.includes('textCodePoints') ? text(shown) : expression.includes('nearImages') ? { near: [], all: [] } : ['r1'];
  const entry = { key: 'r1', url: 'https://public.example/a.woff2', kind: 'font', state: 'new', tries: 0, sent: false };
  const stream = { issued: 0, movedAt: 0, loadedCount: 1, knownFonts: new Set(), resources: new Map([['r1', entry]]), frameSlots: new Map() };
  const [first] = await mirror.materializeWorld(world, [entry], 0, 1 << 22, stream);
  assert.equal(entry.sent, true);
  mirror.register(stream, { ops: [{ op: 'text' }] });
  assert.equal(await mirror.refreshFonts(stream, world), false, 'the same characters keep the delivered subset');
  shown = 'Hello world Привет мир ąęłś';
  mirror.register(stream, { ops: [{ op: 'text' }] });
  stream.fontsCheckedAt = 0;
  assert.equal(await mirror.refreshFonts(stream, world), true, 'new characters bring a new subset');
  const [second] = await mirror.materializeWorld(world, [...stream.resources.values()].filter(e => e.state === 'ok' && !e.sent), 0, 1 << 22, stream);
  assert.equal(second.key, first.key, 'under the key the viewer already styles');
  assert.notEqual(second.resource_id, first.resource_id);
  const bytes = Buffer.from(second.data_base64, 'base64');
  assert.equal(second.resource_id, id(bytes));
  assert.equal(bytes.length < liberation.length, true);
  assert.equal(bytes.length > Buffer.from(first.data_base64, 'base64').length, true, 'the glyphs of the new text are in it');
  assert.equal(entry.sent, true);
  stream.fontsCheckedAt = 0; mirror.register(stream, { ops: [{ op: 'text' }] });
  assert.equal(await mirror.refreshFonts(stream, world), false, 'a document that shows nothing new sends nothing');
});

test('row 1449: font subset worker rejects empty/invalid inputs cleanly without crashing or corrupting subsequent subsets', async () => {
  const { Worker } = await import('node:worker_threads');
  const worker = new Worker(new URL('./kernel-browser-font-subset-worker.mjs', import.meta.url));
  const nextMessage = () => new Promise((resolve, reject) => {
    const onMsg = msg => { worker.off('error', onErr); resolve(msg); };
    const onErr = err => { worker.off('message', onMsg); reject(err); };
    worker.once('message', onMsg);
    worker.once('error', onErr);
  });
  try {
    assert.deepEqual(await nextMessage(), { ready: true });
    worker.postMessage({ id: 1, bytes: null, codePoints: new Uint32Array([65]), quality: 9 });
    assert.deepEqual(await nextMessage(), { id: 1, bytes: null });
    worker.postMessage({ id: 2, bytes: new Uint8Array(0), codePoints: new Uint32Array([65]), quality: 9 });
    assert.deepEqual(await nextMessage(), { id: 2, bytes: null });
    worker.postMessage({ id: 3, bytes: new Uint8Array(liberation), codePoints: new Uint32Array(0), quality: 9 });
    assert.deepEqual(await nextMessage(), { id: 3, bytes: null });
    // Worker must still be healthy and subset a real WOFF2 face after rejecting malformed jobs.
    const copy = new Uint8Array(liberation);
    worker.postMessage({ id: 4, bytes: copy, codePoints: subsetCodePoints(text('Hello')), quality: 9 }, [copy.buffer]);
    const ok = await nextMessage();
    assert.equal(ok.id, 4);
    assert(ok.bytes instanceof Uint8Array && ok.bytes.length > 0 && ok.bytes.length < liberation.length);
  } finally {
    await worker.terminate();
  }
});

test('Row 2271: playback DOM ticks do not dirty fonts or run textCodePoints, while new glyphs and styling/element changes still refresh subsets', async () => {
  let shown = 'Hello world', codePointReads = 0;
  const mirror = new Mirror2({ host: { browser: { responseBodies: { async read() { return liberation; } } } } });
  const world = { connection: { async send() { throw Error('unrelated document resources are still loading'); } }, sessionId: 'S', frame: { id: 'F', loaderId: 'D' }, ref: 'observer' };
  mirror.evaluate = async (_world, expression) => {
    if (expression.includes('textCodePoints')) { codePointReads++; return text(shown); }
    return expression.includes('nearImages') ? { near: [], all: [] } : ['r1'];
  };
  const entry = { key: 'r1', url: 'https://public.example/a.woff2', kind: 'font', state: 'new', tries: 0, sent: false };
  const stream = { issued: 0, movedAt: 0, loadedCount: 1, knownFonts: new Set(), resources: new Map([['r1', entry]]), frameSlots: new Map() };
  try {
    await mirror.materializeWorld(world, [entry], 0, 1 << 22, stream);
    assert.equal(codePointReads, 1);

    // Playback ticks (progress bar style, slider aria-value*, ASCII clock text, scroll, size, ASCII text child, removal) must not trigger textCodePoints().
    mirror.register(stream, {
      ops: [
        { op: 'attr', id: 'n2', name: 'style', value: 'transform: scaleX(0.42); width: 42%' },
        { op: 'attr', id: 'n3', name: 'aria-valuenow', value: '42' },
        { op: 'attr', id: 'n3', name: 'aria-valuetext', value: '0 Minutes 42 Seconds of 5 Minutes 20 Seconds' },
        { op: 'text', id: 'n4', text: '0:42 / 5:20' },
        { op: 'scroll', id: 'n1', scroll: [0, 120] },
        { op: 'size', id: 'n5', size: [432, 243] },
        { op: 'children', id: 'n6', children: ['n7'], nodes: [{ id: 'n7', kind: 'text', text: '1:05' }] },
        { op: 'children', id: 'n6', children: [], nodes: [] },
        { op: 'form', id: 'n11', form: { value: '42' } },
        { op: 'form', id: 'n12', form: { checked: true } },
      ],
    });
    stream.fontsCheckedAt = 0;
    assert.equal(await mirror.refreshFonts(stream, world), false);
    assert.equal(codePointReads, 1, 'non-glyph playback ops (including ASCII/boolean form ops) must not run textCodePoints()');

    // Non-ASCII text, non-ASCII form value, class/style-var/element/css changes still trigger textCodePoints() and re-subset when needed.
    shown = 'Hello world Привет';
    mirror.register(stream, { ops: [{ op: 'text', id: 'n4', text: 'Привет' }] });
    stream.fontsCheckedAt = 0;
    assert.equal(await mirror.refreshFonts(stream, world), true, 'new non-ASCII text must trigger re-subset');
    assert.equal(codePointReads, 2);
    entry.sent = true;

    for (const op of [
      { op: 'form', id: 'n11', form: { value: 'Ωμέγα' } },
      { op: 'attr', id: 'n2', name: 'class', value: 'icon-play' },
      { op: 'attr', id: 'n2', name: 'style', value: '--glyph: "\\e901"' },
      { op: 'children', id: 'n6', children: ['n8'], nodes: [{ id: 'n8', kind: 'element', tag: 'span', attrs: { class: 'ico' } }] },
      { op: 'css', id: 'n9', css: '.ico::before{content:"\\e902"}' },
    ]) {
      const before = codePointReads;
      mirror.register(stream, { ops: [op] });
      stream.fontsCheckedAt = 0;
      await mirror.refreshFonts(stream, world);
      assert.equal(codePointReads, before + 1, `glyph-capable op ${JSON.stringify(op)} must check textCodePoints()`);
    }
  } finally {
    mirror.fontSubsets.close();
  }
});
