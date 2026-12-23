// Row 1448: the viewer's copy of a parked Tab display is kept current, so a switch to video needs only small pictures.
import test from 'node:test';
import assert from 'node:assert/strict';
import {DisplayStream} from './kernel-browser-display.mjs';
import {MotionEncoder} from './kernel-browser-motion.mjs';
import {displayPushCredit,nativePatchable} from './kernel-browser-display-credit.mjs';
import {packetChangesPage} from './kernel-browser-mirror2.mjs';

// A stream with a real picture producer; `clock` is moved by hand and `sizes` are the encoded sizes in order.
function rig({ sizes = [], masks = '[]' } = {}) {
  let clock = 1000, serial = 0, sample = null, encodes = 0; const listeners = new Set(), log = [], keys = [];
  const source = {
    closed: false, valid: () => true, rejected() {}, sample: () => sample, subscribe(f) { listeners.add(f); return () => listeners.delete(f); },
    park(parked) { log.push(parked ? 'pause' : 'run'); const was = this.running; this.running = !parked; if (parked) sample = null; else if (!was) this.capture(); },
    capture(identical = false) { if (!this.running) return; sample = { serial: ++serial, document_id: 'd', raw: { width: 8, height: 8, nativeEncode: true, damage: [0, 0, 8, 8], ...(identical || this.unchanged ? { identical: true } : {}) } }; for (const f of listeners) f(sample); },
  };
  const encoder = { liveRateControl: true, discard() {}, async encode(raw, bitrate, key) { keys.push(Boolean(key)); return { data_base64: 'x'.repeat(sizes[encodes++] ?? 100), key }; } };
  const stream = Object.assign(Object.create(DisplayStream.prototype), {
    now: () => clock, tab_id: 't', tabDisplay: true, dependencies: true, previous: { width: 8, height: 8 }, compositorMasks: masks, leases: false, sequence: 1,
    encoder, refiner: { invalidate() {}, active: null }, regionSource: source,
  });
  source.running = true;
  stream.producer = new MotionEncoder(source, encoder, { bitrate: 1e6, shouldEncode: (picture, producer) => !stream.standbyHolds(producer) && !stream.standbySkips(picture) });
  stream.producer.key = false; stream.producer.rowMode = false;
  const invalidated = []; const invalidate = DisplayStream.prototype.invalidate;
  stream.invalidate = function (...args) { invalidated.push(args[1]); return invalidate.apply(this, args); };
  // One credit of the kernel's pump, with the frame path reduced to "take the next encoded picture".
  const credit = async (push = {}) => {
    if (!stream.standbyDue({ push })) return null;
    stream.openStandby(); await new Promise(resolve => setImmediate(resolve));
    const frame = stream.producer.take(); if (!frame) return 'waiting';
    stream.standbySent(frame.encoded.data_base64.length); return frame.encoded.data_base64.length;
  };
  return { stream, source, log, keys, invalidated, credit, after: ms => { clock += ms; } };
}

test('row 1448 a parked display catches up in the background and pauses its source again', async () => {
  const r = rig({ sizes: [14000, 14000, 5000, 400] }); r.stream.park(true);
  assert.equal(await r.credit(), null, 'the page itself has the line first'); assert.deepEqual(r.log, ['pause']);
  r.after(150); const sent = []; for (let i = 0; i < 8; i++) { const size = await r.credit(); if (size > 0) sent.push(size); }
  assert.deepEqual(sent, [14000, 14000, 5000, 400], 'it ends with the first picture that only confirms the copy');
  assert.deepEqual(r.log, ['pause', 'run', 'pause']); assert(r.keys.every(key => !key)); assert.deepEqual(r.invalidated, []);
  r.after(60_000); assert.equal(await r.credit(), null, 'an unchanged page costs nothing more');
});

test('row 1448 a changing page is kept current at most once a second', async () => {
  const r = rig({ sizes: Array(400).fill(9000) }); r.stream.park(true); r.after(150);
  for (let i = 0; i < 10; i++) await r.credit();
  let sent = 0; const runs = r.log.filter(x => x === 'run').length;
  for (let t = 0; t < 5000; t += 50) { r.stream.requestStandby(); if (await r.credit() > 0) sent++; r.after(50); }
  assert(sent >= 6 && sent <= 12, `${sent} pictures in five seconds`); assert(r.log.filter(x => x === 'run').length - runs <= 6);
  assert.equal(r.log.at(-1), r.stream.standbyOpen ? 'run' : 'pause');
});

test('row 1448 a switch to video during the upkeep keeps the reference chain and shows the changed page', async () => {
  const r = rig({ sizes: [14000, 14000, 14000, 700] }); r.stream.park(true); r.after(150); await r.credit();
  r.source.capture(); await new Promise(resolve => setImmediate(resolve)); // the click's result, captured while a picture is still under way
  r.stream.park(false); assert.equal(r.stream.parked, false); assert.deepEqual(r.invalidated, []);
  const seen = []; for (let i = 0; i < 4; i++) { await new Promise(resolve => setImmediate(resolve)); const frame = r.stream.producer.take(); if (frame) seen.push(frame.serial); }
  assert.equal(seen.at(-1), r.source.sample().serial); assert(r.keys.every(key => !key)); assert.deepEqual(r.log, ['pause', 'run', 'run']);
});

test('MP-11 row 1448 masked, unwatched and congested displays get no upkeep', async () => {
  const masked = rig({ masks: '[[0,0,4,4]]' }); masked.stream.park(true); masked.after(5000); masked.stream.requestStandby(); masked.after(5000);
  assert.equal(await masked.credit(), null); assert.deepEqual(masked.log, ['pause']);
  const unwatched = rig({ sizes: [14000, 14000] }); unwatched.stream.park(true); unwatched.after(150); await unwatched.credit();
  unwatched.stream.park(true, true); assert.equal(unwatched.log.at(-1), 'pause'); unwatched.stream.requestStandby(); unwatched.after(5000);
  assert.equal(await unwatched.credit(), null); assert.equal(unwatched.log.at(-1), 'pause');
  const congested = rig(); congested.stream.park(true); congested.after(150); assert.equal(await congested.credit({ congested: true }), null); assert.deepEqual(congested.log, ['pause']);
});

test('row 1448 upkeep whose pictures never come ends by itself', async () => {
  const r = rig(); r.stream.encoder.encode = async () => { throw Object.assign(Error('busy'), { busy: true }); };
  r.stream.park(true); r.after(150); assert.equal(await r.credit(), 'waiting'); r.after(1000);
  assert.equal(await r.credit(), null); assert.deepEqual(r.log, ['pause', 'run', 'pause']);
});

test('row 1448 the push credit runs the upkeep and leaves the display parked', async () => {
  const r = rig(); r.stream.park(true); r.after(150);
  Object.assign(r.stream, { regionLease: { isAlive: () => true }, regionWindow: { isCurrent: () => true } });
  const opened = []; const open = r.stream.openStandby; r.stream.openStandby = function () { opened.push(1); return open.call(this); };
  await displayPushCredit({ generation: 1, timing() {}, tabs: new Map() }, r.stream, { generation: 1, after_sequence: 1, push: {} }, undefined, { budgetMs: 5 }).catch(() => {});
  assert.deepEqual(opened, [1]); assert.equal(r.stream.parked, true);
});

test('row 1448 only a packet that carries something counts as a change of the page', () => {
  assert.equal(packetChangesPage({ wire: 2, sequence: 7, ops: [] }), false);
  for (const change of [{ ops: [{ op: 'attr' }] }, { tiles: [{}] }, { resources: [{}] }, { scroll: [0, 40] }, { reset: true, nodes: [] }]) assert.equal(packetChangesPage({ wire: 2, sequence: 7, ops: [], ...change }), true, JSON.stringify(change));
});

test('row 1448 after a click the changed page is encoded and waits; the switch sends it at once', async () => {
  const r = rig({ sizes: [1700, 2800, 2600] }), turn = () => new Promise(resolve => setImmediate(resolve)); r.stream.park(true); r.after(100);
  r.stream.armForInput(); await turn(); r.source.capture(); await turn(); await turn();
  assert.deepEqual(r.log, ['pause', 'run']); assert.equal(await r.credit(), null, 'the page copy has the line until the switch');
  assert.equal(r.stream.producer.frames.length, 2); r.stream.park(false);
  assert.equal(r.stream.producer.take().encoded.data_base64.length, 1700); assert.equal(r.stream.producer.take().serial, r.source.sample().serial);
  await turn(); assert.equal(r.stream.producer.take(), null, 'nothing is encoded twice'); assert.deepEqual(r.invalidated, []); assert(r.keys.every(key => !key));
});

test('row 1448 a click that needs no video costs a few late pictures and no key', async () => {
  const r = rig({ sizes: Array(20).fill(5000) }), turn = () => new Promise(resolve => setImmediate(resolve)); r.stream.park(true); r.after(100); r.stream.armForInput();
  for (let i = 0; i < 6; i++) { r.source.capture(); await turn(); await turn(); }
  r.after(399); assert.equal(await r.credit(), null); r.after(1);
  let sent = 0; for (let i = 0; i < 10; i++) if (await r.credit() > 0) sent++;
  assert(sent >= 2 && sent <= 3, `${sent} pictures`); assert.equal(r.log.at(-1), 'pause'); assert.deepEqual(r.invalidated, []); assert(r.keys.every(key => !key));
  r.stream.armForInput(); assert.equal(r.log.at(-1), 'run', 'the next click arms again');
});

test('row 1448 parking stops the worker from encoding ahead, before any picture is left out', () => {
  const r = rig(), retired = []; Object.assign(r.stream.encoder, { nativeSession: 'n', nativeRetireState: encoder => retired.push(encoder) });
  r.stream.park(true); assert.deepEqual(retired, ['n']); r.stream.park(false); assert.deepEqual(retired, ['n']); assert.deepEqual(r.invalidated, []);
});

// Holds every encode until `release`.
function slow(r) { let open; const gate = new Promise(resolve => { open = resolve; }), encode = r.stream.encoder.encode; r.stream.encoder.encode = async (...args) => { const done = await encode(...args); await gate; return done; }; return open; }
const turn = () => new Promise(resolve => setImmediate(resolve));

test('row 1448 the end of the upkeep drops the pictures in hand and the one being encoded', async () => {
  for (const flight of [false, true]) {
    const r = rig(), dropped = []; r.stream.encoder.discard = encoded => dropped.push(encoded); const release = flight ? slow(r) : () => {};
    r.stream.park(true); r.after(150); assert.equal(r.stream.standbyDue({ push: {} }), true); r.stream.openStandby(); await turn();
    assert.equal(r.stream.producer.holdsVideo, true); r.stream.park(true, true); // nobody watches any more
    release(); await turn(); await turn();
    assert.equal(r.stream.producer.holdsVideo, false, flight ? 'in flight' : 'ready'); assert.equal(r.stream.producer.take(), null);
    assert.equal(dropped.length, 1); assert.equal(r.stream.producer.key, true, 'the chain is broken: the next picture is a key'); assert.equal(r.stream.keyReason, 'standby');
  }
});

test('row 1448 a waiting push credit sends nothing once the upkeep has ended or a click has come', async () => {
  for (const [name, change, kept] of [['nobody watches', r => r.stream.park(true, true), 0], ['a click', r => r.stream.armForInput(), 1]]) {
    const r = rig(), release = slow(r); r.stream.park(true); r.after(150);
    Object.assign(r.stream, { regionLease: { isAlive: () => true }, regionWindow: { isCurrent: () => true }, acceptsCredit: () => true,
      document_id: 'd', creditEpoch: 0, compositorSerial: 0, canPatchNative: () => false, shiftCandidate: () => false, refiner: { invalidate() {}, active: null, quietNativeMs: 10_000 } });
    // An admitted source whose picture is still being encoded: the credit waits.
    const sample = r.source.sample; Object.assign(r.source, { attested: true, allowed: () => true, changedAt: performance.now(), sample: () => { const now = sample(); return now && { ...now, tab_id: 't' }; } });
    let asked = 0; const host = { generation: 1, timing() {}, tabs: new Map(), compositors: new Map(), inputChangedAt: new Map(), inputEpochs: new Map(), displayTarget() { asked++; throw Error('asked for a picture'); }, get compositorFor() { asked++; throw Error('asked for a picture'); } };
    const reply = displayPushCredit(host, r.stream, { generation: 1, after_sequence: 1, push: {} }, undefined, { budgetMs: 200 });
    await turn(); assert.equal(r.stream.producer.holdsVideo, true, name); change(r); release();
    assert.deepEqual(await reply, { generation: 1, frame_sent: false, display_frame: null }, name);
    assert.equal(asked, 0, name); assert.equal(r.stream.producer.frames.length, kept, name);
  }
});

test('row 1448 the upkeep and the time after a click never take a patch', () => {
  const r = rig(); r.stream.canPatchNative = () => true; assert.equal(nativePatchable(r.stream, {}), true);
  r.stream.park(true); r.stream.armForInput(); assert.equal(nativePatchable(r.stream, {}, { holdsVideo: false }), false);
  r.stream.park(false); assert.equal(nativePatchable(r.stream, {}, { holdsVideo: false }), true, 'the switch itself allows patches again');
});

// Row 1448: the picture that a click's wake takes of the still unchanged page.
test('row 1448 right after a click the unchanged page is not encoded; the first picture is the changed one', async () => {
  const r = rig({ sizes: [2800] }), turn = () => new Promise(resolve => setImmediate(resolve)); r.stream.park(true); r.after(100);
  r.source.unchanged = true; r.stream.armForInput(); await turn(); assert.equal(r.keys.length, 0);
  r.source.unchanged = false; r.source.capture(); await turn(); await turn(); assert.equal(r.keys.length, 1);
  r.source.capture(true); await turn(); r.stream.park(false);
  await new Promise(resolve => setTimeout(resolve, 130)); await turn();
  assert.equal(r.stream.producer.take().encoded.data_base64.length, 2800); assert.equal(r.stream.producer.take(), null); assert.equal(r.keys.length, 1);
  assert.deepEqual(r.invalidated, []);
});

test('row 1448 a left out unchanged picture is made up for when no change follows', async () => {
  const turn = () => new Promise(resolve => setImmediate(resolve));
  const shown = rig({ sizes: [1700] }); shown.stream.park(true); shown.after(100); shown.source.unchanged = true; shown.stream.armForInput(); await turn();
  shown.stream.park(false); await turn(); assert.equal(shown.keys.length, 0, 'the change may still come');
  await new Promise(resolve => setTimeout(resolve, 130)); await turn();
  assert.equal(shown.stream.producer.take().encoded.data_base64.length, 1700); assert.deepEqual(shown.invalidated, []);
  const late = rig({ sizes: [1700] }); late.stream.park(true); late.after(100); late.source.unchanged = true; late.stream.armForInput(); await turn(); late.after(400);
  let sent = 0; for (let i = 0; i < 4; i++) if (await late.credit() > 0) sent++;
  assert.equal(sent, 1); assert.equal(late.log.at(-1), 'pause'); assert.deepEqual(late.invalidated, []);
});

test('row 1448 a second click before the switch does not forget the picture that was left out', async () => {
  const turn = () => new Promise(resolve => setImmediate(resolve));
  const r = rig({ sizes: [1700] }); r.stream.park(true); r.after(100); r.source.unchanged = true; r.stream.armForInput(); await turn();
  r.after(150); r.stream.armForInput(); await turn(); assert.equal(r.keys.length, 0, 'the capture already runs, so the second click brings no new picture');
  r.stream.park(false); await new Promise(resolve => setTimeout(resolve, 130)); await turn();
  assert.equal(r.stream.producer.take()?.encoded.data_base64.length, 1700); assert.deepEqual(r.invalidated, []);
});
