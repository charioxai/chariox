import { test } from 'node:test';
import assert from 'node:assert/strict';
import { clock, moment } from '../ui/time.mjs';

test('Calendar writes a time as Chariox does: two digits, 24 hours, whatever the language', () => {
  assert.equal(clock(+new Date(2026, 11, 23, 8, 55)), '08:55');
  assert.equal(clock(+new Date(2026, 11, 23, 21, 5)), '21:05');
  assert.equal(clock(+new Date(2026, 11, 23, 0, 0)), '00:00');
  assert.match(moment(+new Date(2026, 11, 23, 21, 5)), /2026.*21:05$/);
});
