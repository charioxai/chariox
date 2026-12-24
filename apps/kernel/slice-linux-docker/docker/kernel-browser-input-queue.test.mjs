import assert from 'node:assert/strict';
import test from 'node:test';
import { BusyInputQueue } from './kernel-browser-input-queue.mjs';

const busy = () => Object.assign(new Error('browser CDP method Page.getFrameTree timed out after 5000ms'), { code: 'browser_cdp_timeout' });

// r55: a page input parked behind a busy renderer is the head of its own lane. The person's address-bar keys need no
// renderer (they are admitted from the kernel's own record), so they must not wait behind it (r54: typed URL stalled ~38 s).
test('MP-08/MP-10/MP-11 a parked page input does not hold the same observer\'s band input behind it', async () => {
 const ran = []; let renderer = false;
 const run = async command => { if (command.lane === 'page' && !renderer) throw busy(); ran.push(command.id); return { ok: true }; };
 const queue = new BusyInputQueue(run, () => ({ parked: true }), { retryMs: 5, lane: command => command.lane });
 assert.deepEqual(await queue.submit('terminal:a', { id: 'wheel', lane: 'page' }), { parked: true });
 assert.deepEqual(await queue.submit('terminal:a', { id: 'key-1', lane: 'band' }), { ok: true }, 'the band key runs at once');
 assert.deepEqual(await queue.submit('terminal:a', { id: 'key-2', lane: 'band' }), { ok: true });
 assert.deepEqual(ran, ['key-1', 'key-2']);
 assert.deepEqual(await queue.submit('terminal:a', { id: 'wheel-2', lane: 'page' }), { parked: true }, 'later page input still queues in order behind the page head');
 assert.equal(queue.parked('terminal:a'), 2);
 assert.equal(queue.parked('terminal:b'), 0);
 renderer = true;
 for (let n = 0; n < 100 && ran.length < 4; n++) await new Promise(resolve => setTimeout(resolve, 5));
 assert.deepEqual(ran, ['key-1', 'key-2', 'wheel', 'wheel-2'], 'the page lane drains in order once the renderer answers');
 assert.equal(queue.parked('terminal:a'), 0);
});

test('MP-08/MP-10/MP-11 a retirement drops the parked input of every lane of the observer', async () => {
 const run = async () => { throw busy(); };
 const queue = new BusyInputQueue(run, () => ({ parked: true }), { retryMs: 5, lane: command => command.lane });
 await queue.submit('terminal:a', { id: 'w', lane: 'page' }); await queue.submit('terminal:a', { id: 'k', lane: 'band' }); await queue.submit('terminal:b', { id: 'w', lane: 'page' });
 assert.equal(queue.parked('terminal:a'), 2);
 queue.retire(key => key === 'terminal:a');
 assert.equal(queue.parked('terminal:a'), 0); assert.equal(queue.parked('terminal:b'), 1);
 queue.stop();
});

// Review 1037 P1: the first attempt is not in a queue yet; a retirement or cancel that lands while its fence waits must still win.
test('MP-08/MP-10/MP-11 a retirement or cancel during the first busy attempt keeps the input from parking and replaying', async () => {
 for (const cancel of [false, true]) {
  const ran = []; let release; const gate = new Promise(resolve => { release = resolve; });
  const run = async (command, options) => { ran.push(command.id); if (ran.length === 1) { await gate; throw busy(); } return { ok: true }; };
  const queue = new BusyInputQueue(run, () => ({ parked: true }), { retryMs: 5 });
  const controller = new AbortController();
  const submitted = queue.submit('terminal:a', { id: 'k' }, { signal: controller.signal });
  if (cancel) controller.abort(); else queue.retire(key => key === 'terminal:a');
  release();
  await assert.rejects(submitted, { code: 'browser_cdp_timeout' });
  await new Promise(resolve => setTimeout(resolve, 30));
  assert.deepEqual(ran, ['k'], 'the renderer answering later dispatches nothing');
  assert.equal(queue.queues.size, 0);
 }
});

test('MP-08/MP-10/MP-11 a retirement of another observer does not stop a first attempt from parking', async () => {
 const ran = []; let release; const gate = new Promise(resolve => { release = resolve; });
 const run = async command => { ran.push(command.id); if (ran.length === 1) { await gate; throw busy(); } return { ok: true }; };
 const queue = new BusyInputQueue(run, () => ({ parked: true }), { retryMs: 5 });
 const submitted = queue.submit('terminal:a', { id: 'k' });
 queue.retire(key => key === 'terminal:b'); release();
 assert.deepEqual(await submitted, { parked: true });
 for (let n = 0; n < 100 && ran.length < 2; n++) await new Promise(resolve => setTimeout(resolve, 5));
 assert.deepEqual(ran, ['k', 'k']);
});

// Review 1037 P2: stop() ends every wait, including a retry that has not started yet.
test('MP-08/MP-10/MP-11 retireAll drops parked and running retries and the queue works again afterwards', async () => {
 const ran = []; let busyNow = true;
 const run = async command => { ran.push(command.id); if (busyNow) throw busy(); return { ok: true }; };
 const queue = new BusyInputQueue(run, () => ({ parked: true }), { retryMs: 20 });
 await queue.submit('terminal:a', { id: 'a' }); await queue.submit('terminal:b', { id: 'b' });
 queue.retireAll(); busyNow = false;
 await new Promise(resolve => setTimeout(resolve, 80));
 assert.deepEqual(ran, ['a', 'b'], 'no retry runs after retireAll');
 assert.equal(queue.queues.size, 0);
 assert.deepEqual(await queue.submit('terminal:a', { id: 'later' }), { ok: true });
});

// r67: a wheel that timed out against a renderer busy with a 3 s snapshot parks in its own lane; the first key after it
// needs no renderer read (its focus is proven) and is admitted at once, not behind the wheel's retries.
test('MP-08/MP-10 r67 the first key after a parked wheel runs at once', async () => {
 const ran = []; let renderer = false;
 const run = async command => { if (command.input.kind === 'scroll' && !renderer) throw busy(); ran.push(command.input.kind); return { ok: true }; };
 const lane = command => command.input.kind === 'scroll' ? 'wheel' : 'page';
 const queue = new BusyInputQueue(run, () => ({ parked: true }), { retryMs: 5, lane });
 assert.deepEqual(await queue.submit('terminal:a', { input: { kind: 'scroll' } }), { parked: true });
 const at = performance.now();
 assert.deepEqual(await queue.submit('terminal:a', { input: { kind: 'key' } }), { ok: true });
 assert.ok(performance.now() - at < 150, 'the key does not wait for the wheel');
 assert.deepEqual(ran, ['key']);
 renderer = true;
 await new Promise(resolve => setTimeout(resolve, 60));
 assert.deepEqual(ran, ['key', 'scroll'], 'the wheel still lands once the renderer answers');
 queue.stop();
});

test('Row 1449: fresh input immediately after retire runs at once instead of parking behind a retired sleeping queue', async () => {
 const ran = [];
 let busyNow = true;
 const run = async command => {
  ran.push(command.id);
  if (busyNow) throw busy();
  return { ok: true };
 };
 const queue = new BusyInputQueue(run, () => ({ parked: true }), { retryMs: 500 });
 try {
  assert.deepEqual(await queue.submit('terminal:a', { id: 'old' }), { parked: true });
  queue.retire(key => key === 'terminal:a');
  busyNow = false;
  assert.equal(queue.queues.size, 0, 'emptied non-active queue must be removed immediately on retire');
  const reply = await queue.submit('terminal:a', { id: 'fresh' });
  assert.deepEqual(reply, { ok: true }, 'fresh input after retire must execute immediately, not park');
  assert.deepEqual(ran, ['old', 'fresh']);
 } finally {
  queue.stop();
 }
});

test('Row 1449: stop() aborts in-flight submit attempts and active draining retries', async () => {
 const aborted = [];
 let releaseAttempt;
 let releaseDrain;
 let calls = 0;
 const run = async (command, options) => {
  calls += 1;
  options.signal.addEventListener('abort', () => aborted.push(command.id), { once: true });
  if (command.id === 'parked-first' && calls === 1) throw busy();
  if (command.id === 'parked-first') {
   await new Promise(resolve => { releaseDrain = resolve; });
   throw Object.assign(new Error('aborted'), { code: 'browser_action_cancelled' });
  }
  await new Promise(resolve => { releaseAttempt = resolve; });
  throw busy();
 };
 const queue = new BusyInputQueue(run, () => ({ parked: true }), { retryMs: 5 });
 await queue.submit('terminal:a', { id: 'parked-first' });
 for (let i = 0; i < 40 && !releaseDrain; i++) await new Promise(resolve => setTimeout(resolve, 5));
 assert.ok(releaseDrain, 'drain must have started running parked-first');
 const inFlight = queue.submit('terminal:b', { id: 'live-attempt' });
 queue.stop();
 assert.ok(aborted.includes('parked-first'), 'stop() must abort active draining entry');
 assert.ok(aborted.includes('live-attempt'), 'stop() must abort in-flight submit attempt');
 releaseDrain();
 releaseAttempt();
 await assert.rejects(inFlight, { code: 'browser_cdp_timeout' });
});

// Row 1448: a held button while the page's renderer is busy. `entries` are what the page heard, in order.
function pressing({ busyFor = Infinity, limit } = {}) {
  const ran = [], state = { busy: true };
  const run = async (command, options) => {
    if (command.binding_id) return queue.submit('terminal:a', { ...command, binding_id: undefined }, { signal: options.signal }); // as a window crop does
    if (state.busy) throw busy();
    ran.push(command.input.kind === 'press' ? [command.input.phase, command.input.x] : [command.input.kind, command.input.x ?? command.input.key]); return { ok: true };
  };
  const queue = new BusyInputQueue(run, () => ({ parked: true }), { retryMs: 5, ...(limit ? { limit } : {}) });
  const send = (input, binding_id = 'crop') => queue.submit('terminal:a', { tab_id: 't', binding_id, input }, {});
  const press = (phase, x = 10, id = 1) => send({ kind: 'press', phase, press: id, x, y: 10 });
  const drained = async () => { state.busy = false; for (let n = 0; n < 200 && queue.queues.size; n++) await new Promise(resolve => setTimeout(resolve, 5)); return ran; };
  return { queue, send, press, drained, ran };
}

test('Row 1448: a long drag on a busy page keeps its release, and what is typed after it finds room', async () => {
  const { press, send, drained, queue } = pressing();
  await press('down'); // refused as busy: the first in the queue, and tried again from there
  queue.queues.values().next().value.active = queue.queues.values().next().value.entries[0];
  for (let x = 11; x <= 50; x++) await press('move', x);
  await press('hold', 50); await press('up', 60);
  for (const key of 'hello') await send({ kind: 'key', key });
  assert.equal(queue.parked('terminal:a'), 9, 'down, two moves, up and five keys');
  queue.queues.values().next().value.active = null;
  assert.deepEqual(await drained(), [['down', 10], ['move', 11], ['move', 50], ['up', 60], ['key', 'h'], ['key', 'e'], ['key', 'l'], ['key', 'l'], ['key', 'o']]);
});

test('Row 1448: a press that is over before the page could hear of it goes out as one click or drag', async () => {
  const click = pressing();
  await click.send({ kind: 'key', key: 'a' }); await click.press('down'); await click.press('hold'); await click.press('up', 12); await click.send({ kind: 'key', key: 'b' });
  assert.deepEqual(await click.drained(), [['key', 'a'], ['click', 10], ['key', 'b']]);
  const drag = pressing();
  await drag.send({ kind: 'key', key: 'a' }); await drag.press('down'); for (let x = 11; x < 60; x++) await drag.press('move', x); await drag.press('up', 60);
  assert.deepEqual(await drag.drained(), [['key', 'a'], ['drag', 10]]);
  const back = pressing();
  await back.send({ kind: 'key', key: 'a' }); await back.press('down'); for (const x of [11, 40, 90, 40, 11]) await back.press('move', x); await back.press('up', 10);
  assert.deepEqual(await back.drained(), [['key', 'a'], ['drag', 10]], 'a way there and back is no click');
  const given = pressing();
  await given.send({ kind: 'key', key: 'a' }); await given.press('down'); await given.press('move', 40); await given.press('cancel', 40);
  assert.deepEqual(await given.drained(), [['key', 'a']]);
});

test('Row 1448: a button that waited its turn goes down before its own release', async () => {
  const { press, send, drained, queue } = pressing();
  await send({ kind: 'key', key: 'a' }); await press('down');
  const line = queue.queues.values().next().value, [key, down] = line.entries;
  line.active = down; await press('up', 10); line.active = null; // the finger went up while the kernel tried the way down
  assert.deepEqual(line.entries.map(entry => entry.command.input.phase ?? 'key'), ['key', 'down', 'up']); assert.equal(line.entries[0], key);
  assert.deepEqual(await drained(), [['key', 'a'], ['down', 10], ['up', 10]]);
});

test('Row 1448: the end of a press finds room in a full queue, and no other input does', async () => {
  const { press, send, drained, queue } = pressing({ limit: 3 });
  await press('down'); const line = queue.queues.values().next().value; line.active = line.entries[0];
  await send({ kind: 'key', key: 'a' }); await send({ kind: 'key', key: 'b' });
  await assert.rejects(send({ kind: 'key', key: 'c' }), /queue full/);
  await press('up', 10); line.active = null;
  assert.deepEqual(await drained(), [['down', 10], ['key', 'a'], ['key', 'b'], ['up', 10]]);
});
