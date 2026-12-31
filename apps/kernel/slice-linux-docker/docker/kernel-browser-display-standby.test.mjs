// Row 1448: the viewer's copy of a parked Tab display is kept current, so a switch to video needs only small pictures.
import test from 'node:test';
import assert from 'node:assert/strict';
import {DisplayStream} from './kernel-browser-display.mjs';
import {MotionEncoder} from './kernel-browser-motion.mjs';
import {displayPushCredit,nativePatchable} from './kernel-browser-display-credit.mjs';
import {Mirror2, packetChangesPage} from './kernel-browser-mirror2.mjs';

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

// Row 3238: stop parked standby H.264 captures during active Mirror2 scrolling without any time limit,
// while preserving live captures for a second video viewer, an agent screenshot, a newcomer's first picture,
// and a mid-scroll switch to video.
function mirrorRig(displays = []) {
  const tab = { tab_id: 't', target_id: 'tgt-1', document_id: 'd', url: 'https://example.test/' };
  const connection = {
    isOpen: () => true,
    send: async method => method === 'Page.getFrameTree' ? { frameTree: { frame: { id: 'f1', loaderId: 'd', url: tab.url } } } : {},
  };
  const world = { connection, sessionId: 's1', ref: 'm', frame: { id: 'f1', loaderId: 'd', url: tab.url }, patience: 1000 };
  const host = {
    generation: 1,
    protection: 'none',
    tabs: new Map([['t', tab]]),
    displays: new Map(displays.map((d, i) => [`disp-${i}`, d])),
    browser: { connection, documentIdsByTarget: new Map([['tgt-1', 'd']]), sessionsByTarget: new Map([['tgt-1', 's1']]) },
    pageSize: () => ({ width: 1280, height: 800 }),
    scales: new Map([['t', 1]]),
    layoutRevision: () => 1,
    compositors: new Map(),
    timing() {},
    screenshot: async () => ({ width: 1280, height: 800, format: 'png', data_base64: 'iVBORw0KGgo=' }),
  };
  const stream = {
    id: 'm1', wire: 2, tab_id: 't', observed_by: 'viewer-1', document_id: 'd', policy: 'none',
    issued: 1, resetAt: 1, fallback: null, world,
    introduced: new Map([['n1', 1]]), identity: new Map(), attrSequence: new Map(), clickSequence: new Map(),
    ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), resources: new Map(),
    header: { snapshot_complete: 'true', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' },
    pageScroll: '[0,0]', sentScroll: [0, 0], layoutKey: '1280x800#1',
  };
  const service = { host, streams: new Map([['m1', stream]]), require: () => stream };
  const mirror = new Mirror2(service);
  let nextScrollY = 0;
  let nextOps = [];
  mirror.world = async () => world;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.scrollTo(')) return [0, nextScrollY];
    if (expr.includes('.drain(')) {
      const ops = nextOps; nextOps = [];
      return { ops, resources: [], changed: [], scroll: [0, nextScrollY], snapshot_complete: true, focused: null, focus_visible: false, selection: null, fragment: null, media_playing: false };
    }
    return {};
  };
  mirror.tiles = async () => [];
  mirror.resources = async () => [];
  return {
    mirror, host, tab, stream,
    scrollTo: async y => {
      nextScrollY = y;
      const plan = await mirror.resolveInput(stream, tab, { subscription_id: 'm1', sequence: stream.issued, action: { kind: 'scroll_to', node_id: null, x: 0, y } }, 'viewer-1');
      if (plan.perform) await plan.perform();
    },
    wheelScroll: async (dy = 120) => {
      const plan = await mirror.resolveInput(stream, tab, { subscription_id: 'm1', sequence: stream.issued, action: { kind: 'scroll', node_id: 'n1', delta_x: 0, delta_y: dy } }, 'viewer-1');
      assert.equal(stream.scrollToInFlight ?? 0, 0, 'native wheel scroll path keeps scrollToInFlight at 0');
      if (plan.perform) await plan.perform();
    },
    keyInput: async (key = 'Escape') => {
      const plan = await mirror.resolveInput(stream, tab, { subscription_id: 'm1', sequence: stream.issued, action: { kind: 'key', key } }, 'viewer-1');
      if (plan.perform) await plan.perform();
    },
    drainPacket: async (ops = [{ op: 'attr', id: 'n1', name: 'class', value: 'sticky' }], { scrollY = nextScrollY, waitMs = 0 } = {}) => {
      nextScrollY = scrollY;
      nextOps = ops;
      return mirror.packet(stream, { subscription_id: 'm1', generation: 1, after_sequence: stream.issued, wait_ms: waitMs }, 'viewer-1', undefined, Date.now() + waitMs);
    },
  };
}

test('row 3238 active Mirror2 scrolling stops parked standby captures without a time limit, and non-scroll changes resume after', async () => {
  const parked = rig({ sizes: Array(20).fill(9000) });
  parked.stream.park(true);
  // Settle initial catch-up first.
  parked.after(150);
  for (let i = 0; i < 6; i++) await parked.credit();
  assert.equal(parked.log.at(-1), 'pause');
  const runsBefore = parked.log.filter(x => x === 'run').length;
  const encodesBefore = parked.keys.length;

  const m = mirrorRig([parked.stream]);
  // Simulate 5 seconds of active scrolling with MULTIPLE scroll-caused packets per input
  // (smooth scrolling, sticky elements, lazy content), including the native wheel path where
  // scrollToInFlight is zero, advancing display credit past the 150 ms standby delay before the next input.
  for (let step = 1; step <= 25; step++) {
    if (step % 2 === 1) await m.wheelScroll(120);
    else await m.scrollTo(step * 120);
    // Packet 1: initial scroll/sticky update
    await m.drainPacket([{ op: 'attr', id: 'n1', name: 'class', value: `sticky-${step}` }], { scrollY: step * 120 });
    parked.after(20);
    assert.equal(await parked.credit(), null, `no standby on first drain of step ${step}`);
    // Packet 2: follow-up lazy-content / DOM mutation caused by the same scroll (no new scroll coordinate)
    await m.drainPacket([{ op: 'attr', id: 'n1', name: 'class', value: `lazy-${step}` }], { scrollY: step * 120 });
    // Packet 3: third follow-up mutation from the same scroll, then advance past 150 ms STANDBY_DELAY_MS
    await m.drainPacket([{ op: 'attr', id: 'n1', name: 'class', value: `settled-${step}` }], { scrollY: step * 120 });
    parked.after(180);
    assert.equal(await parked.credit(), null, `no standby capture after multiple drains and 180 ms delay on step ${step}`);
  }
  assert.equal(parked.log.filter(x => x === 'run').length, runsBefore, 'source stayed paused during entire scroll');
  assert.equal(parked.keys.length, encodesBefore, 'zero H.264 encodes during active scroll');

  // Once scrolling actually settles to quiet (empty drain), a later non-scroll DOM change resumes standby upkeep.
  await m.drainPacket([], { scrollY: 25 * 120 });
  await m.drainPacket([{ op: 'text', id: 'n1', value: 'non-scroll update' }], { scrollY: 25 * 120 });
  assert.notEqual(parked.stream.standbyDueAt, undefined, 'non-scroll delta queues standby again after scrolling settles');
  await m.scrollTo(3200);
  assert.equal(parked.stream.standbyDueAt, undefined, 'new scroll immediately defers queued standby');
  // A non-scroll interactive input (e.g. key) also ends scroll suppression immediately.
  await m.keyInput('Escape');
  await m.drainPacket([{ op: 'text', id: 'n1', value: 'after key' }], { scrollY: 3200 });
  assert.notEqual(parked.stream.standbyDueAt, undefined, 'non-scroll input ends scroll suppression immediately');
  assert.deepEqual(parked.invalidated, [], 'deferring standby never invalidates the codec chain');
});

test('row 3238 invariant 1: a second viewer watching video still receives pictures continuously during Mirror2 scrolling', async () => {
  const viewer1Parked = rig({ sizes: Array(10).fill(9000) });
  viewer1Parked.stream.observed_by = 'viewer-1';
  viewer1Parked.stream.park(true);
  const viewer2Video = rig({ sizes: Array(10).fill(9000) });
  viewer2Video.stream.observed_by = 'viewer-2';
  // viewer-2 is NOT parked (watching live video).
  assert.equal(viewer2Video.stream.parked, false);

  const m = mirrorRig([viewer1Parked.stream, viewer2Video.stream]);
  await m.scrollTo(240);
  await m.drainPacket();
  assert.equal(viewer1Parked.stream.standbyDueAt, undefined, 'parked viewer-1 standby stays deferred');
  assert.equal(viewer2Video.stream.parked, false, 'unparked viewer-2 stays active');
  assert.equal(viewer2Video.source.running, true, 'viewer-2 capture source never pauses during viewer-1 scroll');
  viewer2Video.source.capture();
  await turn();
  const frame = viewer2Video.stream.producer.take();
  assert.ok(frame && frame.encoded.data_base64.length === 9000, 'second video viewer keeps getting live frames');
});

test('row 3238 invariant 2: an agent asking for a picture during active Mirror2 scrolling gets its screenshot as now', async () => {
  const viewer1Parked = rig({ sizes: Array(10).fill(9000) });
  viewer1Parked.stream.park(true);
  const m = mirrorRig([viewer1Parked.stream]);

  await m.scrollTo(480);
  await m.drainPacket();
  const shot = await m.host.screenshot(m.tab, null, true);
  assert.equal(shot.format, 'png');
  assert.equal(shot.width, 1280);
  assert.equal(shot.data_base64, 'iVBORw0KGgo=');
  assert.equal(viewer1Parked.stream.standbyDueAt, undefined, 'parked viewer standby remains deferred');
});

test('row 3238 invariant 3: a newcomer joining during active Mirror2 scrolling gets its first picture immediately', async () => {
  const viewer1Parked = rig({ sizes: Array(10).fill(9000) });
  viewer1Parked.stream.observed_by = 'viewer-1';
  viewer1Parked.stream.park(true);
  const m = mirrorRig([viewer1Parked.stream]);

  await m.scrollTo(360);
  await m.drainPacket();

  // Newcomer subscribes unparked mid-scroll.
  const newcomer = rig({ sizes: [12000] });
  newcomer.stream.observed_by = 'newcomer';
  newcomer.stream.producer.key = true;
  m.host.displays.set('disp-newcomer', newcomer.stream);

  // Another scroll step arrives right after newcomer joins: must NOT defer or pause newcomer.
  await m.scrollTo(720);
  assert.equal(newcomer.stream.parked, false);
  assert.equal(newcomer.source.running, true, 'newcomer source stays running during active scroll');
  newcomer.source.capture();
  await turn();
  const firstFrame = newcomer.stream.producer.take();
  assert.ok(firstFrame && firstFrame.encoded.key === true && firstFrame.encoded.data_base64.length === 12000, 'newcomer receives its initial key picture immediately');
});

test('row 3238 invariant 4: a page switching over to video in the middle of scrolling gets live video immediately', async () => {
  const r = rig({ sizes: [14000, 500, 6000] });
  r.stream.park(true);
  r.after(150);
  await r.credit();
  await r.credit();
  assert.equal(r.log.at(-1), 'pause');

  const m = mirrorRig([r.stream]);
  // Mid-scroll: standby is suppressed while parked.
  await m.scrollTo(600);
  await m.drainPacket();
  assert.equal(r.stream.standbyDueAt, undefined);
  assert.equal(r.source.running, false);

  // Page switches to video in the middle of scrolling (display_park { parked: false }).
  let unparkedWoke = false;
  const waiter = r.stream.waitUnparked(5000).then(() => { unparkedWoke = true; });
  r.stream.park(false);
  await waiter;
  assert.equal(unparkedWoke, true, 'waitUnparked wakes immediately on mid-scroll video switch');
  assert.equal(r.stream.parked, false);
  assert.equal(r.source.running, true, 'capture source resumes immediately on mid-scroll video switch');
  assert.deepEqual(r.invalidated, [], 'mid-scroll switch keeps the codec chain intact');
  await turn();
  const live = r.stream.producer.take();
  assert.ok(live && live.encoded.data_base64.length === 6000, 'mid-scroll video switch delivers live frame immediately');
});
