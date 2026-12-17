import test from 'node:test';
import assert from 'node:assert/strict';
import { DisplayCpuGovernor } from './kernel-browser-cpu-governor.mjs';

test('row 871: under normal CPU load every watched view runs at full rate', () => {
  let clock = 1000;
  const gov = new DisplayCpuGovernor({ now: () => clock });
  gov.register('main', { focused: true });
  gov.register('room-1', { focused: false });
  gov.register('room-2', { focused: false });
  for (let i = 0; i < 30; i++) {
    clock += 33;
    gov.noteEncode(8, clock); // ~24% duty cycle across 3 streams
  }
  assert.equal(gov.cpuBound, false);
  assert.equal(gov.minIntervalMs('main', clock), 0);
  assert.equal(gov.minIntervalMs('room-1', clock), 0);
  assert.equal(gov.minIntervalMs('room-2', clock), 0);
});

test('row 871: when CPU-bound, focused view keeps full rate and unfocused views lower fps, recovering cleanly', () => {
  let clock = 1000;
  const gov = new DisplayCpuGovernor({ now: () => clock });
  gov.register('main', { focused: true });
  gov.register('room-1', { focused: false });
  gov.register('room-2', { focused: false });
  // Drive aggregate encode duty cycle to ~81% (>75% enter threshold)
  for (let i = 0; i < 19; i++) {
    clock += 50;
    gov.noteEncode(43, clock);
  }
  assert.equal(gov.cpuBound, true);
  assert.equal(gov.minIntervalMs('main', clock), 0, 'focused view must stay full rate');
  assert.equal(gov.minIntervalMs('room-1', clock), 100, 'unfocused view steps down to 10 fps');
  assert.equal(gov.minIntervalMs('room-2', clock), 100, 'second unfocused view steps down to 10 fps');

  // Switch focus to room-1 -> room-1 immediately gets full rate, main steps down.
  gov.setFocused('main', false);
  gov.setFocused('room-1', true);
  assert.equal(gov.minIntervalMs('room-1', clock), 0);
  assert.equal(gov.minIntervalMs('main', clock), 100);

  // CPU pressure subsides below 50% -> all views return to full rate.
  clock += 1100;
  gov.noteEncode(5, clock);
  assert.equal(gov.cpuBound, false);
  assert.equal(gov.minIntervalMs('main', clock), 0);
  assert.equal(gov.minIntervalMs('room-1', clock), 0);
  assert.equal(gov.minIntervalMs('room-2', clock), 0);
});

test('row 871: single active stream is never throttled even under heavy encode time', () => {
  let clock = 1000;
  const gov = new DisplayCpuGovernor({ now: () => clock });
  gov.register('main', { focused: false });
  gov.register('room-1', { focused: false, parked: true });
  for (let i = 0; i < 10; i++) {
    clock += 50;
    gov.noteEncode(90, clock);
  }
  assert.equal(gov.cpuBound, false);
  assert.equal(gov.minIntervalMs('main', clock), 0);
});
