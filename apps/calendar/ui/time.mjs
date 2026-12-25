export const systemZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
// Times read as everywhere in Chariox: 08:55, 21:05.
const clockParts = { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' };
export const clock = (ms) => new Date(ms).toLocaleTimeString(undefined, clockParts);
export const moment = (ms) =>
  new Date(ms).toLocaleString(undefined, { year: 'numeric', month: 'short', day: 'numeric', ...clockParts });
export function wall(ms, timeZone) {
  const parts = new Intl.DateTimeFormat('en-CA', {
    timeZone,
    hourCycle: 'h23',
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  }).formatToParts(ms);
  const fields = Object.fromEntries(parts.map(({ type, value }) => [type, value]));
  return fields.year + '-' + fields.month + '-' + fields.day + 'T' + fields.hour + ':' + fields.minute;
}
export function instant(text, zone, original) {
  const target = Date.parse(text + 'Z');
  // A datetime-local field omits the offset. Try the selected occurrence first.
  if (original != null) {
    const before = wall(original, zone);
    if (text === before) return original;
    const candidate = original - (original % 60000) + target - Date.parse(before + 'Z');
    if (wall(candidate, zone) === text) return candidate;
  }
  let ms = target;
  for (let i = 0; i < 3; i++) {
    const diff = target - Date.parse(wall(ms, zone) + 'Z');
    if (!diff) return ms;
    ms += diff;
  }
  throw Error('This time does not exist in the selected time zone.');
}
