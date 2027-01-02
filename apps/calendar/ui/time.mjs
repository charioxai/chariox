export const systemZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
const SUNDAY_FIRST_REGIONS = new Set([
  'AG', 'AS', 'BR', 'BS', 'BT', 'BW', 'BZ', 'CA', 'CN', 'CO', 'DM', 'DO', 'ET', 'GT', 'GU',
  'HK', 'HN', 'ID', 'IL', 'IN', 'JM', 'JP', 'KE', 'KH', 'KR', 'LA', 'MH', 'MM', 'MO', 'MT',
  'MX', 'MZ', 'NI', 'NP', 'PA', 'PE', 'PH', 'PK', 'PR', 'PT', 'PY', 'SA', 'SG', 'SV', 'TH',
  'TT', 'TW', 'UM', 'US', 'VE', 'VI', 'WS', 'YE', 'ZA', 'ZW',
]);
const SATURDAY_FIRST_REGIONS = new Set([
  'AE', 'AF', 'BH', 'DJ', 'DZ', 'EG', 'IQ', 'IR', 'JO', 'KW', 'LY', 'MA', 'OM', 'QA', 'SD', 'SY',
]);

// Month and weekday names follow the interface language (English), while date order and 24-hour cycle follow the region.
export function interfaceLocaleForRegion(regionLocale) {
  const raw = regionLocale ?? Intl.DateTimeFormat().resolvedOptions().locale;
  let hc;
  try {
    const resolved = new Intl.DateTimeFormat(raw, { hour: 'numeric', minute: '2-digit' }).resolvedOptions().hourCycle;
    if (resolved === 'h11' || resolved === 'h12' || resolved === 'h23' || resolved === 'h24') hc = resolved;
  } catch {}
  let region;
  try {
    region = new Intl.Locale(raw).maximize().region?.toUpperCase();
  } catch {}
  const suffix = hc ? `-u-hc-${hc}` : '';
  let candidate = region ? `en-${region}${suffix}` : `en${suffix}`;
  try {
    const sample = new Date(2026, 11, 31);
    const dayBeforeMonth = (loc, opts) => {
      const parts = new Intl.DateTimeFormat(loc, opts).formatToParts(sample);
      const dayIdx = parts.findIndex((p) => p.type === 'day');
      const monthIdx = parts.findIndex((p) => p.type === 'month');
      return dayIdx >= 0 && monthIdx >= 0 && dayIdx < monthIdx;
    };
    const wantShortDmy = dayBeforeMonth(raw, { day: 'numeric', month: 'short' });
    const wantNumDmy = dayBeforeMonth(raw, { day: '2-digit', month: '2-digit' });
    if (
      (wantShortDmy && !dayBeforeMonth(candidate, { day: 'numeric', month: 'short' })) ||
      (wantNumDmy && !dayBeforeMonth(candidate, { day: '2-digit', month: '2-digit' }))
    ) {
      candidate = `en-150${suffix}`;
    }
  } catch {}
  return candidate;
}

export function firstDayOfWeek(regionLocale) {
  try {
    const tag = regionLocale ?? Intl.DateTimeFormat().resolvedOptions().locale;
    const parsed = new Intl.Locale(tag);
    const info = typeof parsed.getWeekInfo === 'function' ? parsed.getWeekInfo() : parsed.weekInfo;
    if (info && typeof info.firstDay === 'number' && info.firstDay >= 1 && info.firstDay <= 7) return info.firstDay % 7;
    const region = parsed.maximize().region?.toUpperCase();
    if (region && SUNDAY_FIRST_REGIONS.has(region)) return 0;
    if (region && SATURDAY_FIRST_REGIONS.has(region)) return 6;
  } catch {}
  return 1;
}

export const formatDate = (date, options, regionLocale) =>
  new Intl.DateTimeFormat(interfaceLocaleForRegion(regionLocale), options).format(date);

export function inputDateOrder(regionLocale) {
  try {
    const parts = new Intl.DateTimeFormat(interfaceLocaleForRegion(regionLocale), {
      year: 'numeric',
      month: '2-digit',
      day: '2-digit',
    }).formatToParts(new Date(2026, 11, 31));
    const order = parts.filter((p) => p.type === 'day' || p.type === 'month' || p.type === 'year').map((p) => p.type[0]).join('');
    if (order === 'dmy' || order === 'mdy' || order === 'ymd') return order;
  } catch {}
  return 'dmy';
}

export function inputDatePlaceholder(regionLocale) {
  const order = inputDateOrder(regionLocale);
  return order === 'mdy' ? 'MM/DD/YYYY' : order === 'ymd' ? 'YYYY-MM-DD' : 'DD/MM/YYYY';
}

export function formatInputDate(isoDate, regionLocale) {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(String(isoDate || '').trim());
  if (!match) return '';
  const [, y, m, d] = match;
  const order = inputDateOrder(regionLocale);
  if (order === 'mdy') return `${m}/${d}/${y}`;
  if (order === 'ymd') return `${y}-${m}-${d}`;
  return `${d}/${m}/${y}`;
}

export function parseInputDate(raw, regionLocale) {
  const trimmed = String(raw || '').trim();
  if (!trimmed) return '';
  let y, m, d;
  const iso = /^(\d{4})[-/.](\d{1,2})[-/.](\d{1,2})$/.exec(trimmed);
  if (iso) {
    [, y, m, d] = iso;
  } else {
    const regional = /^(\d{1,2})[/.\-\s](\d{1,2})[/.\-\s](\d{4})$/.exec(trimmed);
    if (regional) {
      if (inputDateOrder(regionLocale) === 'mdy') {
        [, m, d, y] = regional;
      } else {
        [, d, m, y] = regional;
      }
    } else if (/^\d{8}$/.test(trimmed)) {
      const order = inputDateOrder(regionLocale);
      if (order === 'mdy') {
        m = trimmed.slice(0, 2);
        d = trimmed.slice(2, 4);
        y = trimmed.slice(4, 8);
      } else if (order === 'ymd') {
        y = trimmed.slice(0, 4);
        m = trimmed.slice(4, 6);
        d = trimmed.slice(6, 8);
      } else {
        d = trimmed.slice(0, 2);
        m = trimmed.slice(2, 4);
        y = trimmed.slice(4, 8);
      }
    } else {
      return '';
    }
  }
  const year = Number(y), month = Number(m), day = Number(d);
  if (month < 1 || month > 12 || day < 1 || day > 31) return '';
  const check = new Date(Date.UTC(year, month - 1, day));
  if (check.getUTCFullYear() !== year || check.getUTCMonth() !== month - 1 || check.getUTCDate() !== day) return '';
  return `${String(year).padStart(4, '0')}-${String(month).padStart(2, '0')}-${String(day).padStart(2, '0')}`;
}

// Times read as everywhere in Chariox: 08:55, 21:05.
const clockParts = { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' };
export const clock = (ms, regionLocale) =>
  new Date(ms).toLocaleTimeString(interfaceLocaleForRegion(regionLocale), clockParts);
export const moment = (ms, regionLocale) =>
  new Date(ms).toLocaleString(interfaceLocaleForRegion(regionLocale), {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
    ...clockParts,
  });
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
