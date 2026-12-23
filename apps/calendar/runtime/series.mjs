import ICAL from 'ical.js';
import { instant, wall } from '../ui/time.mjs';
import { key } from './store.mjs';

// Materialize local series in wall time so each occurrence can independently
// own reminders and appear in overlap queries even across DST boundaries.
export function occurrences(event) {
  if (!event.repeat) return [event];
  const zone = event.allDay ? 'UTC' : event.timeZone || 'UTC';
  const first = wall(event.startMs, zone);
  if (
    !/^\d{4}-\d{2}-\d{2}$/.test(event.until) ||
    event.until < first.slice(0, 10) ||
    !Number.isFinite(Date.parse(event.until))
  ) {
    throw Error('Choose an end date on or after the first event.');
  }
  const iterator = ICAL.Recur.fromString('FREQ=' + event.repeat).iterator(
    ICAL.Time.fromString(first + ':00'),
  );
  const series = [];
  for (let next = iterator.next(); next; next = iterator.next()) {
    const date = next.toString().slice(0, 16);
    if (date.slice(0, 10) > event.until) break;
    if (series.length >= 1000) throw Error('Choose an earlier end date for this series.');
    const startMs = series.length ? instant(date, zone) : event.startMs;
    series.push({
      ...event,
      seriesId: event.id,
      id: series.length ? key(event.id, date) : event.id,
      startMs,
      endMs: startMs + event.endMs - event.startMs,
    });
  }
  return series;
}
