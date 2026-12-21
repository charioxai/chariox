// Row 1449: DesktopDisplay source retirement, cap enforcement, and epoch handoff regressions.
import test from 'node:test';
import assert from 'node:assert/strict';
import { DesktopDisplay } from './kernel-desktop-display.mjs';

const target = { surface_id: 'desktop-one', generation: 'native-one', width: 1280, height: 800 };
const command = { op: 'display_subscribe', ...target, codecs: ['avc1.420033'], bitrate: 8000000, device_scale_factor: 1 };

function makeHost() {
  return {
    generation: 1,
    protection: { values: [], targets: [], unknown: false },
    displays: new Map(),
    chromium: { desktop: { binding: () => target } },
    armDisplayExpiry: () => {},
    timing: () => {},
  };
}

test('Row 1449: removing the last desktop viewer during in-flight ensureSource retires the late source', async () => {
  const host = makeHost();
  let releaseCreate, created = 0, closed = 0;
  const createGate = new Promise(resolve => { releaseCreate = resolve; });
  const display = new DesktopDisplay(host, {
    createSource: async () => {
      created++;
      if (created === 2) await createGate;
      const s = { id: created, closed: false, sample: () => null, valid: () => !s.closed, close: async () => { closed++; s.closed = true; } };
      return s;
    },
    createProducer: () => ({ waitReady: async () => {}, take: () => null, feedback() {}, invalidate() {}, close: async () => {} }),
  });
  try {
    const sub = await display.subscribe(command, 'a');
    const stream = host.displays.get(sub.subscription_id);
    await display.park(stream, true);
    assert.equal(closed, 1);
    assert.equal(display.source, null);
    const req = display.request({ op: 'screenshot', display_subscription_id: sub.subscription_id, generation: 1, after_sequence: 0 }, 'a');
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(created, 2);
    let unsubDone = false;
    const unsub = display.remove(stream).then(() => { unsubDone = true; });
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.equal(unsubDone, false, 'remove() waits for the retired in-flight source to settle');
    releaseCreate();
    await unsub;
    await req.catch(() => {});
    assert.equal(display.source, null, 'no orphaned source after last viewer unsubscribes');
    assert.equal(closed, 2, 'late in-flight source must be closed');
  } finally {
    await display.close();
  }
});

test('Row 1449: concurrent subscribes enforce max display cap and failed subscribe retires orphaned source', async () => {
  const host = makeHost();
  let releaseCreate, created = 0, closed = 0;
  const createGate = new Promise(resolve => { releaseCreate = resolve; });
  const display = new DesktopDisplay(host, {
    createSource: async () => {
      created++;
      await createGate;
      const s = { id: created, closed: false, sample: () => null, valid: () => !s.closed, close: async () => { closed++; s.closed = true; } };
      return s;
    },
  });
  try {
    for (let i = 0; i < 7; i++) host.displays.set('tab-' + i, { source_kind: 'tab', close: async () => {} });
    const subA = display.subscribe(command, 'a');
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(created, 1);
    await assert.rejects(display.subscribe(command, 'b'), { code: 'user_domain_not_granted' });
    host.displays.set('tab-7', { source_kind: 'tab', close: async () => {} });
    releaseCreate();
    await assert.rejects(subA, { code: 'user_domain_not_granted' });
    assert.equal(display.source, null, 'failed subscribe leaves no orphaned source');
    assert.equal(closed, 1, 'source created for failed subscribe is closed');
  } finally {
    await display.close();
  }
});

test('Row 1449: ensureSource after retireSource does not reuse stale in-flight sourcePending or hand out retiring source', async () => {
  const host = makeHost();
  let releaseFirst, releaseProdClose, created = 0, closed = 0;
  const firstGate = new Promise(resolve => { releaseFirst = resolve; });
  const prodCloseGate = new Promise(resolve => { releaseProdClose = resolve; });
  const display = new DesktopDisplay(host, {
    createSource: async (_binding, policy) => {
      created++;
      if (created === 1) await firstGate;
      const s = { id: created, policy, closed: false, sample: () => null, valid: () => !s.closed, close: async () => { closed++; s.closed = true; } };
      return s;
    },
    createProducer: () => ({ waitReady: async () => {}, take: () => null, feedback() {}, invalidate() {}, close: () => prodCloseGate }),
  });
  try {
    const first = display.subscribe(command, 'a');
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(created, 1);
    const newPolicy = { values: ['v-new'], targets: [], unknown: false };
    host.protection = newPolicy;
    const retire = display.retireSource();
    const second = display.subscribe(command, 'b');
    releaseFirst();
    await assert.rejects(first, { code: 'user_domain_stale_reference' });
    await retire;
    const subB = await second;
    assert.ok(subB.subscription_id);
    assert.equal(display.source.policy, newPolicy);
    assert.equal(closed, 1);

    await display.request({ op: 'screenshot', display_subscription_id: subB.subscription_id, generation: 1, after_sequence: 0 }, 'b');
    const oldSource = display.source;
    const policy3 = { values: ['v-three'], targets: [], unknown: false };
    host.protection = policy3;
    const retire2 = display.retireSource();
    const nextEnsure = display.ensureSource();
    releaseProdClose();
    await retire2;
    const fresh = await nextEnsure;
    assert.notEqual(fresh, oldSource);
    assert.equal(fresh.policy, policy3);
    assert.equal(oldSource.closed, true);
  } finally {
    await display.close();
  }
});

test('Row 1449: removing the last active viewer retires source when only parked viewers remain, while preserving concurrent subscribe', async () => {
  const host = makeHost();
  let created = 0, closed = 0, releaseSecond;
  const secondGate = new Promise(resolve => { releaseSecond = resolve; });
  const display = new DesktopDisplay(host, {
    createSource: async () => {
      created++;
      if (created === 2) await secondGate;
      const s = { id: created, closed: false, sample: () => null, valid: () => !s.closed, close: async () => { closed++; s.closed = true; } };
      return s;
    },
  });
  try {
    const subA = await display.subscribe(command, 'a');
    const subB = await display.subscribe(command, 'b');
    await display.park(host.displays.get(subA.subscription_id), true);
    assert.equal(closed, 0, 'viewer B is still active');
    await display.remove(host.displays.get(subB.subscription_id));
    assert.equal(closed, 1, 'only parked viewer A remains so shared source retires');
    assert.equal(display.source, null);

    // Concurrent subscribe while parked viewer A is removed must succeed without being retired.
    const subC = display.subscribe(command, 'c');
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(created, 2);
    await display.remove(host.displays.get(subA.subscription_id));
    releaseSecond();
    const resC = await subC;
    assert.ok(resC.subscription_id);
    assert.equal(closed, 1, 'concurrent subscriber C kept the new source alive');
    assert.ok(display.source && !display.source.closed);
  } finally {
    await display.close();
  }
});
