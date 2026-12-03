import { createHash } from 'node:crypto';

/**
 * RFC 8785 deterministic canonical JSON encoding (sorted object keys, no extra
 * whitespace) for deterministic message digests.
 */
export function canonicalJson(value) {
  if (value === null || value === undefined) return 'null';
  if (typeof value === 'boolean') return value ? 'true' : 'false';
  if (typeof value === 'number') return Number.isFinite(value) ? String(value) : 'null';
  if (typeof value === 'string') return JSON.stringify(value);
  if (Array.isArray(value)) {
    return `[${value.map((item) => canonicalJson(item)).join(',')}]`;
  }
  const keys = Object.keys(value)
    .filter((k) => value[k] !== undefined)
    .sort();
  return `{${keys.map((k) => `${JSON.stringify(k)}:${canonicalJson(value[k])}`).join(',')}}`;
}

/**
 * Builds the exact canonical pinned message representation matching Rust
 * `PinnedMailMessage` (excluding draftId, draftVersion, messageDigest,
 * authorizationTicketId, and omitting undefined optional fields).
 */
export function canonicalPinnedMessage(input) {
  const obj = {
    accountId: String(input.accountId),
    identityId: String(input.identityId),
    from: String(input.from),
    to: Array.isArray(input.to) ? input.to.map(String) : [],
    cc: Array.isArray(input.cc) ? input.cc.map(String) : [],
    bcc: Array.isArray(input.bcc) ? input.bcc.map(String) : [],
    subject: String(input.subject ?? ''),
    hideUserAgent: Boolean(input.hideUserAgent),
    hideTimezone: Boolean(input.hideTimezone),
    textBody: String(input.textBody ?? ''),
    parts: Array.isArray(input.parts)
      ? input.parts.map((part) => {
          const p = {
            id: String(part.id),
            filename: String(part.filename),
            contentType: String(part.contentType),
            disposition: String(part.disposition),
            sizeBytes: Number(part.sizeBytes),
            sha256: String(part.sha256),
          };
          if (part.contentId != null && part.contentId !== '') {
            p.contentId = String(part.contentId);
          }
          return p;
        })
      : [],
  };
  if (input.vaultBindingId != null && input.vaultBindingId !== '') {
    obj.vaultBindingId = String(input.vaultBindingId);
  }
  if (input.replyTo != null && input.replyTo !== '') obj.replyTo = String(input.replyTo);
  if (input.inReplyTo != null && input.inReplyTo !== '') obj.inReplyTo = String(input.inReplyTo);
  if (Array.isArray(input.references) && input.references.length > 0) {
    obj.references = input.references.map(String);
  }
  if (input.dispositionNotificationTo != null && input.dispositionNotificationTo !== '') {
    obj.dispositionNotificationTo = String(input.dispositionNotificationTo);
  }
  if (input.htmlBody != null) {
    obj.htmlBody = String(input.htmlBody);
  }
  return obj;
}

export function computeMessageDigest(input) {
  const pinned = canonicalPinnedMessage(input);
  const canon = canonicalJson(pinned);
  return `sha256:${createHash('sha256').update(canon, 'utf8').digest('hex')}`;
}

/**
 * Binding- and folder-scoped outgoing broker occurrence ID matching
 * `packages/app-runtime/src/app_outbox/identity.rs`:
 * `evt1.<occurredAtMs>.<sha256(JSON.stringify(["chariox.app-occurrence-id.v1", sourceKey, occurredAtMs]))>`.
 */
export function computeOccurrenceId(
  accountId,
  folderId,
  uidValidity,
  uid,
  vaultBindingId = '',
  occurredAtMs = 0,
) {
  const sourceKey = `${accountId}\0${vaultBindingId || ''}\0${folderId}\0${uidValidity}\0${uid}`;
  const ts = Number.isSafeInteger(occurredAtMs) && occurredAtMs >= 0 ? occurredAtMs : 0;
  const encoded = JSON.stringify(['chariox.app-occurrence-id.v1', sourceKey, ts]);
  const digest = createHash('sha256').update(encoded, 'utf8').digest('hex');
  return `evt1.${ts}.${digest}`;
}

export function sha256Hex(buffer) {
  return `sha256:${createHash('sha256').update(buffer).digest('hex')}`;
}
