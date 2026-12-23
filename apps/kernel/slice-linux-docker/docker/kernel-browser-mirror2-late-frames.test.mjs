// A child frame's document has a main thread of its own, busy for seconds while a video player or an ad starts. The page's own
// packets go on without it (figma.com, 2026-12-23: every picture of the page waited 5 s for the player in it).
import assert from 'node:assert/strict';
import test from 'node:test';
import { MirrorFrames } from './kernel-browser-mirror2-frames.mjs';

const later = () => { let resolve; const promise = new Promise(done => { resolve = done; }); return { promise, resolve }; };
const copy = (more = {}) => ({ nodes: [{ id: 'n1', parent: null, kind: 'document' }, { id: 'n2', parent: 'n1', kind: 'element', tag: 'p' }], ops: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, media_playing: false, ...more });
const change = (more = {}) => ({ ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, focus_visible: false, selection: null, fragment: null, loaded: 0, ...more });
const element = (id, size = [300, 200]) => ({ id, parent: 'n1', kind: 'frame', tag: 'iframe', foreign: true, size });

// A page (`M`) whose frames answer with `answers[frame id]`, in the order the frame was asked.
const page = answers => {
  const asked = [], gone = new Set(), stream = { id: 's', frames: new Map(), frameSlots: new Map(), frameSlot: 0 };
  let wakes = 0;
  const main = { ref: 'M' };
  const frames = new MirrorFrames({
    parentWorld: () => main, viewerDensity: () => 0, protectTargets: async () => {}, markClosedHosts: async () => false, wake: () => { wakes++; },
    opaque: (records, ids) => { for (const record of records) if (record.foreign) { delete record.foreign; if (ids.includes(record.id)) record.kind = 'tile'; } },
    evaluate: async (world, expression) => {
      if (world === main) {
        const [, name, id] = /^M\.(\w+)\("(\w+)"\)$/.exec(expression);
        if (name === 'hasFrame') return !gone.has(id);
        asked.push(`${name} ${id}`); return null;
      }
      if (expression.startsWith('C.whenPainted(')) return true;
      asked.push(`${world.frame.id} ${expression.split('.')[1]}`);
      return await answers[world.frame.id].shift();
    },
  });
  frames.owners = async () => new Map(Object.keys(answers).map((id, index) => [`n${index + 5}`, { id }]));
  frames.world = async (_host, frame) => ({ ref: 'C', frame });
  frames.loaderId = async () => 'L';
  return { frames, stream, main, asked, gone, wakes: () => wakes };
};

test('a frame that does not answer leaves the page its packet and joins a later one', async () => {
  const player = later(), { frames, stream, main, wakes } = page({ player: [player.promise, change()], ad: [copy(), change(), change()] });
  const started = Date.now(), first = await frames.first(main, stream, [element('n5'), element('n6')], null, null);
  assert(Date.now() - started < 1000, 'the first copy of the page does not wait for the player');
  assert.deepEqual(first.records.map(record => record.id), ['n2000000001', 'n2000000002'], 'the frame that answered is part of it');
  assert.deepEqual(first.opaque, []);
  assert.equal(frames.has(stream, 'n5'), true, 'the player is on its way: no still picture of it is taken');
  assert.deepEqual(frames.project(stream, { snapshot_complete: true, snapshot_viewport_complete: true }), { snapshot_complete: false, snapshot_viewport_complete: false }, 'a copy that lacks a frame is not complete');
  assert.deepEqual((await frames.drain(stream, null, null)).ops, []);
  player.resolve(copy()); await new Promise(resolve => setTimeout(resolve, 5));
  assert.equal(wakes(), 1, 'the waiting credit hears of it');
  const next = await frames.drain(stream, null, null);
  assert.deepEqual(next.ops.map(op => [op.op, op.id, op.children]), [['children', 'n5', ['n1000000001']]]);
  assert.equal(frames.project(stream, { snapshot_complete: true }).snapshot_complete, true);
  assert.equal(stream.frames.get('n5').slot, 1);
});

test('the changes of a frame that does not answer wait, alone and in their order', async () => {
  const slow = later(), { frames, stream, main, asked } = page({ player: [copy(), slow.promise, change({ ops: [{ op: 'text', id: 'n2', text: 'later' }] })], ad: [copy(), change({ ops: [{ op: 'text', id: 'n2', text: 'ad' }] }), change()] });
  await frames.first(main, stream, [element('n5'), element('n6')], null, null);
  const started = Date.now(), first = await frames.drain(stream, null, null);
  assert(Date.now() - started < 1000);
  assert.deepEqual(first.ops, [{ op: 'text', id: 'n2000000002', text: 'ad' }]);
  assert.equal(frames.busy(stream, stream.frames.get('n5')), true); assert.equal(frames.busy(stream, stream.frames.get('n6')), false);
  await frames.drain(stream, null, null);
  assert.equal(asked.filter(entry => entry === 'player drain()').length, 1, 'a frame that has not answered is not asked again');
  slow.resolve(change({ ops: [{ op: 'text', id: 'n2', text: 'first' }] }));
  await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual((await frames.drain(stream, null, null)).ops, [{ op: 'text', id: 'n1000000002', text: 'first' }]);
  assert.deepEqual((await frames.drain(stream, null, null)).ops, [{ op: 'text', id: 'n1000000002', text: 'later' }]);
});

test('a late frame whose element is gone, or whose page was copied again, never reaches the viewer', async () => {
  const left = later(), old = later(), { frames, stream, main, gone } = page({ left: [left.promise], again: [old.promise, copy({ scroll: [0, 40] })] });
  await frames.first(main, stream, [element('n5')], null, null);
  gone.add('n5'); left.resolve(copy()); await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual((await frames.drain(stream, null, null)).ops, []); assert.equal(stream.frames.size, 0);

  await frames.first(main, stream, [element('n6')], null, null);
  frames.clear(stream);
  const second = frames.first(main, stream, [element('n6')], null, null);
  await new Promise(resolve => setTimeout(resolve, 20)); old.resolve(copy());
  const { records, ops } = await second;
  assert.equal(records.length, 2); assert.deepEqual(ops, [{ op: 'scroll', id: records[0].id, scroll: [0, 40] }], 'the second copy, after the first one ended');
  assert.equal(stream.frames.size, 1);
});

test('a frame that cannot be copied becomes an opaque region when the page sends its element again', async () => {
  const late = later(), { frames, stream, main, asked } = page({ broken: [Promise.reject(new Error('gone'))], late: [late.promise] });
  const first = await frames.first(main, stream, [element('n5'), element('n6')], null, null);
  assert.deepEqual([first.records, first.opaque], [[], ['n5']], 'known in time: its element is an opaque region from the start');
  late.resolve(Promise.reject(new Error('gone'))); await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual((await frames.drain(stream, null, null)).ops, []);
  assert.deepEqual(asked.at(-1), 'resendFrame n6');
  assert.deepEqual(await frames.attach(main, stream, [element('n6')], null, null), ['n6']);
  assert.equal(frames.has(stream, 'n6'), false);
});

test('a frame inside a frame follows its host, and an unfilled slot stays an opaque region', async () => {
  const inner = later(), nodes = [...copy().nodes, { ...element('n3'), parent: 'n2' }, { ...element('n4', [0, 0]), parent: 'n2' }];
  const { frames, stream, main } = page({ inner: [inner.promise, change()], pixel: [], ad: [copy({ nodes }), change(), change()] });
  frames.owners = async world => world === main ? new Map([['n7', { id: 'ad' }]]) : new Map([['n3', { id: 'inner' }], ['n4', { id: 'pixel' }]]);
  const first = await frames.first(main, stream, [element('n7')], null, null);
  assert.deepEqual(first.records.map(record => record.kind), ['document', 'element', 'frame', 'tile']);
  inner.resolve(copy()); await new Promise(resolve => setTimeout(resolve, 5));
  frames.owned = async () => true;
  assert.deepEqual((await frames.drain(stream, null, null)).ops.map(op => [op.op, op.id, op.children]), [['children', 'n1000000003', ['n2000000001']]]);
  assert.equal(stream.frames.get('n1000000003').hostSlot, 1);
});
