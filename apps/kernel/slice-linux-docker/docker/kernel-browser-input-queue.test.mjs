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

// Row 1768: a parked input counts as done for its viewer, and is dropped with the old document. While the page is on its way to
// another document the input is answered only when Chrome answers its fences, so the viewer learns that it was refused.
test('Row 1768: an input for a page that is being left waits for its answer and is refused, not parked and lost', async () => {
 let leaving = true, asked = 0; const events = [];
 const run = async () => { asked++; if (leaving) throw busy(); throw Object.assign(new Error('stale'), { code: 'user_domain_stale_reference' }); };
 const queue = new BusyInputQueue(async (...args) => { await new Promise(resolve => setTimeout(resolve, 5)); return run(...args); }, () => ({ parked: true }), { retryMs: 5, leaving: () => leaving, event: name => events.push(name) });
 const submitted = queue.submit('terminal:a', { id: 'Z', input: { kind: 'mirror' } });
 submitted.catch(() => {});
 await new Promise(resolve => setTimeout(resolve, 40));
 assert.equal(queue.parked('terminal:a'), 0, 'nothing is parked while the page is being left');
 leaving = false;
 await assert.rejects(submitted, { code: 'user_domain_stale_reference' });
 assert.ok(asked > 1); assert.ok(events.includes('input_waits_for_page')); assert.ok(!events.some(name => name.startsWith('input_dropped')));
 queue.stop();
});

test('Row 1768: a load that comes to nothing admits the waiting input once', async () => {
 let answers = false; const ran = [];
 const run = async command => { await new Promise(resolve => setTimeout(resolve, 5)); if (!answers) throw busy(); ran.push(command.id); return { ok: true }; };
 const queue = new BusyInputQueue(run, () => ({ parked: true }), { retryMs: 5, leaving: () => !answers });
 const submitted = queue.submit('terminal:a', { id: 'Z' });
 await new Promise(resolve => setTimeout(resolve, 30)); answers = true;
 assert.deepEqual(await submitted, { ok: true }); assert.deepEqual(ran, ['Z']);
 queue.stop();
});

test('Row 1768: a retirement, a stop, a cancel and the time limit each end the wait without dispatching', async () => {
 for (const end of ['retire', 'stop', 'cancel', 'limit']) {
  let answers = false; const ran = [], controller = new AbortController();
  const run = async (command, { signal }) => { await new Promise(resolve => setTimeout(resolve, 5)); if (!answers) throw busy(); if (signal.aborted) throw Object.assign(new Error('cancelled'), { code: 'browser_action_cancelled' }); ran.push(command.id); };
  const queue = new BusyInputQueue(run, () => ({ parked: true }), { retryMs: 1000, ttlMs: end === 'limit' ? 20 : 60_000, leaving: () => true });
  const submitted = queue.submit('terminal:a', { id: 'Z' }, { signal: controller.signal });
  submitted.catch(() => {});
  await new Promise(resolve => setTimeout(resolve, 12));
  if (end === 'retire') queue.retire(key => key === 'terminal:a'); else if (end === 'stop') queue.stop(); else if (end === 'cancel') controller.abort();
  if (end === 'limit') assert.deepEqual(await submitted, { parked: true }, 'after the limit the input is parked as before');
  else await assert.rejects(submitted, { code: 'browser_cdp_timeout' });
  answers = true; queue.stop();
  await new Promise(resolve => setTimeout(resolve, 20));
  assert.deepEqual(ran, [], end);
 }
});
