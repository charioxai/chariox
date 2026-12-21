/**
 * Filters raw internal/non-user IMAP flags and keywords (such as `$msa$delivery`,
 * `$Forwarded`, `$MDNSent`, `$Junk`, `NonJunk`, `\Seen`, etc.) so they never
 * surface as user-visible label chips in Mail (Row 1458).
 */

const INTERNAL_IMAP_KEYWORDS = new Set([
  'seen',
  'answered',
  'flagged',
  'deleted',
  'recent',
  'junk',
  'notjunk',
  'nonjunk',
  'junkrecorded',
  'forwarded',
  'mdnsent',
  'hasattachment',
  'hasnoattachment',
  'loadremoteimages',
]);

const INTERNAL_IMAP_PREFIXES = [
  'oib-seen-',
  'x-gm-',
  'mailflagbit',
  'apple-mail-',
];

export function isInternalImapKeyword(raw) {
  if (typeof raw !== 'string') return true;
  const trimmed = raw.trim();
  if (!trimmed) return true;
  if (trimmed.startsWith('\\') || trimmed.startsWith('$')) return true;
  const lower = trimmed.toLowerCase();
  if (INTERNAL_IMAP_KEYWORDS.has(lower)) return true;
  return INTERNAL_IMAP_PREFIXES.some((prefix) => lower.startsWith(prefix));
}

export function filterUserLabels(rawLabels) {
  if (!rawLabels) return [];
  const seen = new Set();
  const out = [];
  for (const item of rawLabels) {
    if (typeof item !== 'string') continue;
    const trimmed = item.trim();
    if (!trimmed || isInternalImapKeyword(trimmed) || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
  }
  return out;
}
