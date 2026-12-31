import { dragEvents } from './drag.mjs';
import { interfaceLocaleForRegion } from './time.mjs';
const minute = 60000;
const nextDay = (day) => new Date(day.getFullYear(), day.getMonth(), day.getDate() + 1);

// Count real elapsed minutes so the two occurrences of 01:15 are distinct.
export function positions(day, entries) {
  const tomorrow = nextDay(day);
  const items = entries
    .map((event) => {
      const start = Math.max(0, (event.startMs - day) / minute);
      const end = (Math.min(+tomorrow, event.endMs) - day) / minute;
      return { event, start, end: Math.max(start + 1, end) };
    })
    .sort((a, b) => a.start - b.start);
  // Overlaps share a width until the last concurrent event finishes.
  let group = [],
    ends = [];
  function finish() {
    for (const item of group) item.columns = ends.length;
    group = [];
    ends = [];
  }
  for (const item of items) {
    if (ends.every((end) => end <= item.start)) finish();
    const available = ends.findIndex((end) => end <= item.start);
    item.column = available < 0 ? ends.length : available;
    ends[item.column] = Math.max(item.end, item.start + 25);
    group.push(item);
  }
  finish();
  return items;
}

export function allDaySpans(days) {
  const seen = new Map();
  for (const [col, day] of days.entries()) {
    for (const event of day.entries) {
      if (!event.allDay) continue;
      const existing = seen.get(event.id);
      if (existing) existing.endCol = col;
      else seen.set(event.id, { event, startCol: col, endCol: col });
    }
  }
  const spans = [...seen.values()].sort(
    (a, b) =>
      a.startCol - b.startCol ||
      b.endCol - b.startCol - (a.endCol - a.startCol) ||
      (a.event.startMs ?? 0) - (b.event.startMs ?? 0) ||
      String(a.event.id).localeCompare(String(b.event.id)),
  );
  const laneEnds = [];
  for (const span of spans) {
    let lane = laneEnds.findIndex((end) => end < span.startCol);
    if (lane < 0) lane = laneEnds.length;
    laneEnds[lane] = span.endCol;
    span.lane = lane;
  }
  return spans;
}

// A week shares wall-clock rows. Leave gaps on days without that hour.
function dayHours(day) {
  const hours = new Map();
  const end = +nextDay(day);
  for (let ms = +day; ms < end;) {
    const date = new Date(ms);
    const key = date.getHours() * 2;
    const until = Math.min(end, ms + (60 - date.getMinutes()) * minute);
    hours.set(hours.has(key) ? key + 1 : key, {
      date,
      start: (ms - day) / minute,
      end: (until - day) / minute,
      label: date.toTimeString().slice(0, 5),
    });
    ms = until;
  }
  return hours;
}

// Split across an unavailable row instead of stretching through a clock change.
function segments(keys, hours, start, end) {
  const spans = [];
  for (const [index, key] of keys.entries()) {
    const hour = hours.get(key);
    if (!hour || start >= hour.end || end <= hour.start) continue;
    const top = index * 60 + hour.date.getMinutes() + Math.max(0, start - hour.start);
    const bottom = top + Math.min(end, hour.end) - Math.max(start, hour.start);
    if (spans.at(-1)?.bottom === top) spans.at(-1).bottom = bottom;
    else spans.push({ top, bottom });
  }
  return spans;
}

// One column's rows as times: the row a time falls in, and the time a row position names. A row for an hour
// this day does not have (a clock change elsewhere in the week) names no time. An end is drawn at the bottom of
// the row it closes, so where a gap follows, it sits above the gap rather than at the next row's top.
function clockOf(keys, plan) {
  const rows = keys.flatMap((key, index) => {
    const hour = plan.get(key);
    if (!hour) return [];
    const from = +hour.date;
    return [{ index, hour, from, to: from + (hour.end - hour.start) * minute }];
  });
  const at = ({ index, hour, from }, ms) => index * 60 + hour.date.getMinutes() + (ms - from) / minute;
  return {
    instantAt(position) {
      if (position >= keys.length * 60) return rows.at(-1).to;
      const index = Math.max(0, Math.floor(position / 60));
      const row = rows.find((row) => row.index === index);
      if (!row) return null;
      const into = position - index * 60 - row.hour.date.getMinutes();
      return Math.min(Math.max(row.from + into * minute, row.from), row.to);
    },
    rowMinuteOf(ms) {
      const row = rows.find(({ from, to }) => ms >= from && ms < to) ?? rows.find(({ to }) => ms === to);
      return row ? at(row, ms) : null;
    },
    endMinuteOf(ms) {
      const row = rows.find(({ from, to }) => ms > from && ms <= to) ?? rows.find(({ from }) => ms === from);
      return row ? at(row, ms) : null;
    },
  };
}

const zoneLabel = new Intl.DateTimeFormat(interfaceLocaleForRegion(), { timeZoneName: 'short' });
function zone(date) {
  return zoneLabel.formatToParts(date).find((part) => part.type === 'timeZoneName').value;
}

export function timeline(grid, days, { element, dateLabel, eventRow, add, now = null, drag = null }) {
  const allDay = element('div', '', 'all-day');
  const hours = element('div', '', 'hours');
  const axis = element('div', '', 'axis');
  const columns = days.map((day) => ({ ...day, hours: dayHours(day.date) }));
  const keys = [...new Set(columns.flatMap((column) => [...column.hours.keys()]))].sort((a, b) => a - b);
  hours.style.setProperty('--hour-count', String(keys.length));
  for (const key of keys) {
    const repeated = columns.find((col) => col.hours.has(key | 1));
    const col = repeated ?? columns.find((col) => col.hours.has(key));
    const hour = col.hours.get(key);
    const label = element('div', hour.label);
    if (repeated) label.append(element('small', zone(hour.date)));
    axis.append(label);
  }
  hours.append(axis);
  const spans = allDaySpans(columns);
  const laneCount = Math.max(1, spans.reduce((max, s) => Math.max(max, s.lane + 1), 0));
  const label = element('small', 'All day');
  label.style.gridColumn = '1';
  label.style.gridRow = '1 / span ' + laneCount;
  allDay.append(label);
  for (const [col, { date }] of columns.entries()) {
    const slot = element('button', '', 'all-day-slot');
    slot.type = 'button';
    slot.style.gridColumn = String(col + 2);
    slot.style.gridRow = '1 / span ' + laneCount;
    slot.setAttribute('aria-label', 'New all-day event · ' + dateLabel(date));
    slot.onclick = () => add(date, { allDay: true });
    allDay.append(slot);
  }
  for (const { event, startCol, endCol, lane } of spans) {
    const row = eventRow(event);
    row.style.gridColumn = startCol + 2 + ' / span ' + (endCol - startCol + 1);
    row.style.gridRow = String(lane + 1);
    row.dataset.span = String(endCol - startCol + 1);
    allDay.append(row);
  }
  const attach =
    drag && dragEvents(hours, { ...drag, clocks: columns.map((column) => clockOf(keys, column.hours)) });
  for (const [index, { date, entries, hours: plan }] of columns.entries()) {
    const slots = element('div', '', 'slots');
    const dayLabel = dateLabel(date);
    for (const key of keys) {
      const hour = plan.get(key);
      const slot = element(hour ? 'button' : 'div', '', hour ? 'slot' : 'gap');
      if (hour) {
        const suffix = plan.has(key | 1) ? ' ' + zone(hour.date) : '';
        slot.setAttribute('aria-label', 'New event · ' + dayLabel + ' · ' + hour.label + suffix);
        slot.onclick = (e) => {
          const rect = slot.getBoundingClientRect();
          const lowerHalf =
            e &&
            typeof e.clientY === 'number' &&
            e.clientY > 0 &&
            rect.height > 0 &&
            e.clientY - rect.top > rect.height / 2 &&
            hour.end - hour.start >= 60;
          add(lowerHalf ? new Date(+hour.date + 30 * minute) : hour.date);
        };
      }
      slots.append(slot);
    }
    for (const { event, start, end, column, columns } of positions(
      date,
      entries.filter((e) => !e.allDay),
    )) {
      const parts = segments(keys, plan, start, end);
      // Only an event that starts and ends on this day can be dragged as one block.
      const whole = parts.length === 1 && event.startMs >= +date && event.endMs <= +nextDay(date);
      for (const { top, bottom } of parts) {
        const row = eventRow(event);
        if (whole && attach && drag.movable(event)) attach(row, event, index);
        row.style.top = (top / (keys.length * 60)) * 100 + '%';
        row.style.height = ((bottom - top) / (keys.length * 60)) * 100 + '%';
        row.style.left = (column / columns) * 100 + '%';
        row.style.width = columns > 1 ? 'calc(' + 100 / columns + '% - 2px)' : '100%';
        slots.append(row);
      }
    }
    if (now && now >= date && now < nextDay(date)) {
      const elapsed = (now - date) / minute;
      const [line] = segments(keys, plan, elapsed, elapsed + 1);
      if (line) {
        const marker = element('div', '', 'now-line');
        marker.setAttribute('aria-hidden', 'true');
        marker.style.top = (line.top / (keys.length * 60)) * 100 + '%';
        slots.append(marker);
      }
    }
    hours.append(slots);
  }
  grid.append(allDay, hours);
  return hours;
}
