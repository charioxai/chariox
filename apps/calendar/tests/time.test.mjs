import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  clock,
  firstDayOfWeek,
  formatDate,
  formatInputDate,
  inputDatePlaceholder,
  interfaceLocaleForRegion,
  moment,
  parseInputDate,
} from '../ui/time.mjs';

test('Calendar writes a time as Chariox does: two digits, 24 hours, whatever the language', () => {
  assert.equal(clock(+new Date(2026, 11, 23, 8, 55)), '08:55');
  assert.equal(clock(+new Date(2026, 11, 23, 21, 5)), '21:05');
  assert.equal(clock(+new Date(2026, 11, 23, 0, 0)), '00:00');
  assert.match(moment(+new Date(2026, 11, 23, 21, 5)), /2026.*21:05$/);
});

test('row 1447: English interface with Spain region keeps English names with DMY order, Monday-first week, and regional editor dates', () => {
  assert.match(interfaceLocaleForRegion('es-ES'), /^en-(ES|150)-u-hc-h23$/);
  assert.equal(firstDayOfWeek('es-ES'), 1);
  assert.equal(firstDayOfWeek('en-US'), 0);

  const sample = new Date(2026, 11, 15, 20, 4);
  assert.equal(formatDate(sample, { weekday: 'long', month: 'short', day: 'numeric' }, 'es-ES'), 'Tuesday, 15 Dec');
  assert.equal(formatDate(sample, { month: 'long', year: 'numeric' }, 'es-ES'), 'December 2026');
  assert.equal(formatDate(sample, { weekday: 'short' }, 'es-ES'), 'Tue');
  assert.match(moment(+new Date(2026, 11, 23, 21, 5), 'es-ES'), /23 Dec 2026.*21:05$/);

  assert.equal(inputDatePlaceholder('es-ES'), 'DD/MM/YYYY');
  assert.equal(inputDatePlaceholder('en-US'), 'MM/DD/YYYY');
  assert.equal(formatInputDate('2026-12-15', 'es-ES'), '15/12/2026');
  assert.equal(formatInputDate('2026-12-15', 'en-US'), '12/15/2026');
  assert.equal(parseInputDate('15/12/2026', 'es-ES'), '2026-12-15');
  assert.equal(parseInputDate('12/15/2026', 'en-US'), '2026-12-15');
  assert.equal(parseInputDate('15122026', 'es-ES'), '2026-12-15');
  assert.equal(parseInputDate('12152026', 'en-US'), '2026-12-15');
  assert.equal(parseInputDate('2026-12-15', 'es-ES'), '2026-12-15');
  assert.equal(parseInputDate('31/02/2026', 'es-ES'), '');
  assert.equal(parseInputDate('31022026', 'es-ES'), '');
  assert.equal(parseInputDate('02312026', 'en-US'), '');
});
