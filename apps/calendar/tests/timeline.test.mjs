import test from 'node:test';
import assert from 'node:assert/strict';
import { positions, allDaySpans } from '../ui/timeline.mjs';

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

test('fall-back overlaps use elapsed minutes and spring-forward leaves no phantom hour', (t) => {
  const prior = process.env.TZ;
  process.env.TZ = 'America/New_York';
  t.after(() => {
    if (prior === undefined) delete process.env.TZ;
    else process.env.TZ = prior;
  });
  const entry = (start, end) => ({ startMs: Date.parse(start), endMs: Date.parse(end) });
  const fall = positions(new Date(2026, 10, 1), [
    entry('2026-11-01T01:45-04:00', '2026-11-01T01:15-05:00'),
    entry('2026-11-01T01:05-05:00', '2026-11-01T01:35-05:00'),
  ]);
  assert.deepEqual(
    fall.map(({ start, end, columns }) => [start, end, columns]),
    [
      [105, 135, 2],
      [125, 155, 2],
    ],
  );
  const [spring] = positions(new Date(2026, 2, 8), [
    entry('2026-03-08T01:45-05:00', '2026-03-08T03:15-04:00'),
  ]);
  assert.deepEqual([spring.start, spring.end], [105, 135]);
});

test('multi-day all-day events span contiguous week columns in minimal non-overlapping lanes', () => {
  const conf = { id: 'conf', title: 'Conference', allDay: true };
  const offsite = { id: 'offsite', title: 'Offsite', allDay: true };
  const sprint = { id: 'sprint', title: 'Sprint', allDay: true };
  const days = [
    { entries: [conf] },
    { entries: [conf, offsite] },
    { entries: [conf, offsite] },
    { entries: [offsite, sprint] },
    { entries: [sprint] },
    { entries: [] },
    { entries: [] },
  ];
  assert.deepEqual(
    allDaySpans(days).map(({ event, startCol, endCol, lane }) => [event.id, startCol, endCol, lane]),
    [
      ['conf', 0, 2, 0],
      ['offsite', 1, 3, 1],
      ['sprint', 3, 4, 0],
    ],
  );
});
