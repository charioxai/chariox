import { ISPDB_PROVIDERS } from './ispdb-snapshot.mjs';

const PROVIDER_DISPLAY_LABELS = new Set(
  [
    ...Object.values(ISPDB_PROVIDERS).map((p) => p.displayName),
    'IMAP/SMTP',
    'Exchange / Autodiscover',
    'Microsoft 365 / Exchange',
    'Microsoft 365',
    'Outlook.com',
    'Gmail',
    'Google',
    'Google Workspace',
    'iCloud',
    'Apple iCloud',
    'Yahoo',
    'Outlook',
    'Proton',
    'Zoho',
    'AOL',
    'GMX',
  ]
    .filter(Boolean)
    .map((label) => String(label).trim().toLowerCase()),
);

/**
 * Strips ISPDB / autoconfig provider labels (e.g. "Gmail / Google Workspace", "Gmail",
 * "IMAP/SMTP"), raw domain echoes, and bare email echoes so outgoing `From:` headers
 * never display a provider name instead of the person's own name.
 */
export function sanitizeSenderDisplayName(rawName, email) {
  const trimmed = String(rawName ?? '').trim();
  if (!trimmed) return '';
  const lower = trimmed.toLowerCase();
  const normEmail = String(email ?? '').trim().toLowerCase();
  if (normEmail) {
    if (lower === normEmail) return '';
    const at = normEmail.lastIndexOf('@');
    if (at > 0 && lower === normEmail.slice(at + 1)) return '';
  }
  if (PROVIDER_DISPLAY_LABELS.has(lower)) return '';
  return trimmed;
}

/**
 * Parses an RFC 5322 `From:` string (e.g. `"Gmail / Google Workspace <user@gmail.com>"` or
 * `"user@gmail.com"`) into `{ name, address }` with provider labels and bare email echoes stripped.
 */
export function parseSanitizedFromAddress(rawFrom, fallbackEmail = '') {
  const raw = String(rawFrom ?? '').trim();
  const angleMatch = /^(.*?)\s*<([^<>]+)>\s*$/.exec(raw);
  const address = (angleMatch ? angleMatch[2] : raw || String(fallbackEmail ?? '')).trim();
  const rawName = angleMatch ? angleMatch[1].replace(/^["']|["']$/g, '').trim() : '';
  return {
    name: sanitizeSenderDisplayName(rawName, address),
    address,
  };
}
