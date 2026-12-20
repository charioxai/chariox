import test from 'node:test';
import assert from 'node:assert/strict';
import { positions } from '../ui/timeline.mjs';

const day = new Date(2030, 0, 2);
const ms = (hour, minute = 0) => +new Date(2030, 0, 2, hour, minute);
const entry = (start, end) => ({ startMs: ms(...start), endMs: ms(...end) });

test('overlapping appointments share a cluster and adjacent appointments reclaim its width', () => {
  const events = [entry([9], [10]), entry([9, 15], [12]), entry([10], [11, 45]), entry([12], [13])];
  assert.deepEqual(
    positions(day, events).map(({ start, end, column, columns }) => [start, end, column, columns]),
    [
      [540, 600, 0, 2],
      [555, 720, 1, 2],
      [600, 705, 0, 2],
      [720, 780, 0, 1],
    ],
  );
});

test('overnight appointments are clipped to civil-day edges', () => {
  const events = [entry([-1], [1]), entry([23], [25])];
  assert.deepEqual(
    positions(day, events).map(({ start, end }) => [start, end]),
    [
      [0, 60],
      [1380, 1440],
    ],
  );
});
