import crypto from 'node:crypto';

// Standard GSM-7 basic character set + extension chars.
const GSM7_BASIC = new Set(
  '@£$¥èéùìòÇ\nØø\rÅåΔ_ΦΓΛΩΠΨΣΘΞÆæßÉ !"#¤%&\'()*+,-./0123456789:;<=>?¡ABCDEFGHIJKLMNOPQRSTUVWXYZÄÖÑÜ§¿abcdefghijklmnopqrstuvwxyzäöñüà',
);
const GSM7_EXTENDED = new Set('^{}\\[~]|€');

/**
 * Normalize a phone number to canonical digits with optional leading `+`.
 * Keeps alphanumeric short-codes (e.g. "DHL", "Vodafone") trimmed and case-preserved.
 */
export function normalizePhoneNumber(raw) {
  const trimmed = String(raw ?? '').trim();
  if (!trimmed) return '';
  if (/[a-zA-Z]/.test(trimmed)) return trimmed;
  const leadingPlus = trimmed.startsWith('+');
  const digits = trimmed.replace(/\D/g, '');
  if (!digits) return trimmed;
  if (!leadingPlus && digits.startsWith('00') && digits.length > 4) {
    return `+${digits.slice(2)}`;
  }
  return leadingPlus ? `+${digits}` : digits;
}

/**
 * Strip leading `+` and national trunk `0`s for tail comparison, matching `contacts.rs`.
 */
export function comparableDigits(raw) {
  const digits = String(raw ?? '').replace(/\D/g, '');
  return digits.replace(/^0+/, '');
}

/**
 * Whether two phone numbers represent the same line (exact normalized match, or one is the
 * national form of the other's E.164 country-code form with at least 7 matching trailing digits).
 */
export function phoneNumbersMatch(a, b) {
  const na = normalizePhoneNumber(a);
  const nb = normalizePhoneNumber(b);
  if (!na || !nb) return false;
  if (na.toLowerCase() === nb.toLowerCase()) return true;
  if (/[a-zA-Z]/.test(na) || /[a-zA-Z]/.test(nb)) return false;
  const da = comparableDigits(na);
  const db = comparableDigits(nb);
  if (!da || !db) return false;
  if (da === db) return true;
  const shorter = da.length <= db.length ? da : db;
  const longer = da.length <= db.length ? db : da;
  return shorter.length >= 7 && longer.endsWith(shorter);
}

/**
 * Stable thread key for a contact or phone number.
 */
export function threadIdFor({ contactId, number }) {
  if (contactId) return `contact:${contactId}`;
  const normalized = normalizePhoneNumber(number);
  const key = /[a-zA-Z]/.test(normalized)
    ? normalized.toLowerCase()
    : normalized || String(number ?? '').trim().toLowerCase();
  return `num:${key}`;
}

/**
 * Deterministic SHA-256 fingerprint for deduplicating incoming SMS across restarts.
 */
export function smsFingerprint(number, timestamp, text) {
  const norm = normalizePhoneNumber(number);
  return crypto
    .createHash('sha256')
    .update(norm)
    .update('\0')
    .update(String(timestamp ?? ''))
    .update('\0')
    .update(String(text ?? ''))
    .digest('hex')
    .slice(0, 16);
}

/**
 * Compute SMS encoding (`gsm7` or `ucs2`), character units, and segment count.
 */
export function measureSmsSegments(text) {
  const str = String(text ?? '');
  let gsmUnits = 0;
  let isGsm = true;
  for (const ch of str) {
    if (GSM7_BASIC.has(ch)) {
      gsmUnits += 1;
    } else if (GSM7_EXTENDED.has(ch)) {
      gsmUnits += 2;
    } else {
      isGsm = false;
      break;
    }
  }
  if (isGsm) {
    const segments = gsmUnits === 0 ? 0 : gsmUnits <= 160 ? 1 : Math.ceil(gsmUnits / 153);
    const maxSingle = 160;
    const maxMulti = 153;
    const remaining = segments <= 1 ? maxSingle - gsmUnits : segments * maxMulti - gsmUnits;
    return { encoding: 'gsm7', length: gsmUnits, segments, remaining };
  }
  const codeUnits = str.length;
  const segments = codeUnits === 0 ? 0 : codeUnits <= 70 ? 1 : Math.ceil(codeUnits / 67);
  const remaining = segments <= 1 ? 70 - codeUnits : segments * 67 - codeUnits;
  return { encoding: 'ucs2', length: codeUnits, segments, remaining };
}

export function buildSnippet(text, maxChars = 140) {
  const collapsed = String(text ?? '')
    .replace(/[\x00-\x1f\x7f]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
  if (collapsed.length <= maxChars) return collapsed;
  return `${collapsed.slice(0, maxChars)}…`;
}

export function parseTimestampMs(isoOrNull, fallbackMs = Date.now()) {
  if (typeof isoOrNull === 'number' && Number.isFinite(isoOrNull)) return Math.trunc(isoOrNull);
  if (typeof isoOrNull === 'string' && isoOrNull.trim()) {
    const parsed = Date.parse(isoOrNull);
    if (Number.isFinite(parsed)) return parsed;
  }
  return fallbackMs;
}
