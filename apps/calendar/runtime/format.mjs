// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Formats event dates and hours in the local timezone and reader's language, using Chariox's 24-hour clock.
const clockParts = { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' };

function dateKey(ms, timeZone) {
  return new Intl.DateTimeFormat('en-CA', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    ...(timeZone ? { timeZone } : {}),
  }).format(ms);
}

function sameYear(a, b, timeZone) {
  return dateKey(a, timeZone).slice(0, 4) === dateKey(b, timeZone).slice(0, 4);
}

function formatDay(ms, referenceMs, timeZone) {
  return new Intl.DateTimeFormat(undefined, {
    ...(sameYear(ms, referenceMs, timeZone) ? {} : { year: 'numeric' }),
    month: 'short',
    day: 'numeric',
    ...(timeZone ? { timeZone } : {}),
  }).format(ms);
}

function formatDayAndClock(ms, referenceMs) {
  return new Intl.DateTimeFormat(undefined, {
    ...(sameYear(ms, referenceMs) ? {} : { year: 'numeric' }),
    month: 'short',
    day: 'numeric',
    ...clockParts,
  }).format(ms);
}

function formatClock(ms) {
  return new Intl.DateTimeFormat(undefined, clockParts).format(ms);
}

export function formatEventStart(event, referenceMs = Date.now()) {
  if (event.allDay) return formatDay(event.startMs, referenceMs, 'UTC');
  return formatDayAndClock(event.startMs, referenceMs);
}

export function formatEventRange(event, referenceMs = Date.now()) {
  if (event.allDay) {
    const lastDayMs = event.endMs - 86400000;
    if (lastDayMs <= event.startMs) return formatDay(event.startMs, referenceMs, 'UTC');
    return `${formatDay(event.startMs, referenceMs, 'UTC')} – ${formatDay(lastDayMs, referenceMs, 'UTC')}`;
  }
  const start = formatDayAndClock(event.startMs, referenceMs);
  if (dateKey(event.startMs) === dateKey(event.endMs)) {
    return `${start} – ${formatClock(event.endMs)}`;
  }
  return `${start} – ${formatDayAndClock(event.endMs, referenceMs)}`;
}
