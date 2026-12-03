import { createHash } from 'node:crypto';
import { simpleParser } from 'mailparser';
import { sha256Hex } from './canonical.mjs';

/**
 * Parses an RFC 5322 / MIME message using `mailparser` (`simpleParser`) into
 * normalized metadata, text/HTML bodies, attachments, and RFC 8058 unsubscribe info.
 */
export async function parseMimeWithMailparser(rawInput) {
  const buf = Buffer.isBuffer(rawInput) ? rawInput : Buffer.from(rawInput ?? '', 'utf8');
  const parsed = await simpleParser(buf);

  const fromList = extractAddresses(parsed.from);
  const toList = extractAddresses(parsed.to);
  const ccList = extractAddresses(parsed.cc);
  const bccList = extractAddresses(parsed.bcc);

  const messageId = normalizeMessageId(parsed.messageId);
  const inReplyTo = normalizeMessageId(parsed.inReplyTo);
  const references = normalizeReferences(parsed.references);

  const textBody = typeof parsed.text === 'string' ? parsed.text : '';
  const htmlBody = typeof parsed.html === 'string' ? parsed.html : '';
  const snippetSource = (textBody || stripHtml(htmlBody)).replace(/\s+/g, ' ').trim();
  const snippet = snippetSource.slice(0, 220);

  const attachments = (parsed.attachments ?? []).map((att, idx) => {
    const content = Buffer.isBuffer(att.content) ? att.content : Buffer.from(att.content ?? '');
    const contentId = att.cid ? String(att.cid).replace(/^<|>$/g, '') : null;
    const isInline = att.contentDisposition === 'inline' || Boolean(att.related && contentId);
    return {
      partId: String(att.partId || idx + 1),
      filename: att.filename || (isInline ? `inline-${idx + 1}` : `attachment-${idx + 1}`),
      contentType: att.contentType || 'application/octet-stream',
      sizeBytes: content.length,
      sha256: sha256Hex(content),
      contentId,
      isInline,
      content,
    };
  });

  const rawHeaders = (parsed.headerLines ?? [])
    .map((h) => h.line)
    .join('\r\n');

  const listUnsubscribe = parseListUnsubscribe(parsed.headerLines, parsed.headers);

  return {
    messageId,
    inReplyTo,
    references,
    subject: parsed.subject || '',
    from: fromList[0] ?? { name: '', address: '' },
    to: toList,
    cc: ccList,
    bcc: bccList,
    dateMs: parsed.date instanceof Date && !Number.isNaN(parsed.date.getTime())
      ? parsed.date.getTime()
      : Date.now(),
    textBody,
    htmlBody,
    snippet,
    rawHeaders,
    attachments,
    listUnsubscribe,
  };
}

function extractAddresses(addrObj) {
  if (!addrObj) return [];
  const items = Array.isArray(addrObj)
    ? addrObj.flatMap((entry) => entry?.value ?? [])
    : addrObj.value ?? [];
  return items
    .filter((entry) => entry && entry.address)
    .map((entry) => ({
      name: String(entry.name || '').trim(),
      address: String(entry.address || '').trim().toLowerCase(),
    }));
}

function normalizeMessageId(val) {
  if (!val) return null;
  const s = String(val).trim();
  if (!s) return null;
  return s.startsWith('<') && s.endsWith('>') ? s : `<${s.replace(/^<|>$/g, '')}>`;
}

function normalizeReferences(refs) {
  if (!refs) return [];
  const list = Array.isArray(refs) ? refs : String(refs).split(/\s+/);
  return list
    .map((item) => normalizeMessageId(item))
    .filter(Boolean);
}

function parseListUnsubscribe(headerLines, headers) {
  let raw = '';
  let postRaw = '';
  for (const h of headerLines ?? []) {
    const key = String(h?.key ?? '').toLowerCase();
    const line = String(h?.line ?? '');
    const colon = line.indexOf(':');
    const val = colon >= 0 ? line.slice(colon + 1).trim() : line;
    if (key === 'list-unsubscribe') raw = val;
    if (key === 'list-unsubscribe-post') postRaw = val;
  }
  if (!raw) {
    const lu = headers?.get?.('list-unsubscribe');
    raw = typeof lu === 'string' ? lu : typeof lu?.text === 'string' ? lu.text : '';
  }
  if (!postRaw) {
    const luPost = headers?.get?.('list-unsubscribe-post');
    postRaw = typeof luPost === 'string' ? luPost : typeof luPost?.text === 'string' ? luPost.text : '';
  }
  if (!raw) return {};
  const httpMatch = raw.match(/<(https?:\/\/[^>]+)>/i);
  const mailtoMatch = raw.match(/<(mailto:[^>]+)>/i);
  return {
    ...(httpMatch ? { http: httpMatch[1] } : {}),
    ...(mailtoMatch ? { mailto: mailtoMatch[1] } : {}),
    oneClick: /List-Unsubscribe=One-Click/i.test(postRaw),
  };
}

function stripHtml(html) {
  return String(html || '')
    .replace(/<style[\s\S]*?<\/style>/gi, ' ')
    .replace(/<script[\s\S]*?<\/script>/gi, ' ')
    .replace(/<[^>]+>/g, ' ');
}

/**
 * Strips executable elements/handlers and blocks remote image URLs by default
 * (rewriting `src="https://..."` to `data-blocked-src="..."`).
 */
export function sanitizeHtml(html, { blockRemoteImages = true } = {}) {
  if (!html) return { html: '', blockedRemoteImages: 0 };
  let out = String(html)
    .replace(/<script\b[\s\S]*?<\/script>/gi, '')
    .replace(/<iframe\b[\s\S]*?<\/iframe>/gi, '')
    .replace(/<object\b[\s\S]*?<\/object>/gi, '')
    .replace(/<embed\b[^>]*>/gi, '')
    .replace(/\son[a-z]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, '')
    .replace(/href\s*=\s*(["'])\s*javascript:[^"']*\1/gi, 'href="#"');

  let blockedRemoteImages = 0;
  if (blockRemoteImages) {
    out = out.replace(
      /(<img\b[^>]*?)\bsrc\s*=\s*(["'])(https?:\/\/[^"']+)\2/gi,
      (_match, prefix, quote, url) => {
        blockedRemoteImages += 1;
        return `${prefix}data-blocked-src=${quote}${url}${quote}`;
      },
    );
  }
  return { html: out, blockedRemoteImages };
}

/**
 * Resolves a stable threadId using RFC 5256 / JWZ References & In-Reply-To
 * lookup against existing messages in the account, falling back to normalized
 * subject or messageId hash.
 */
export function resolveThreadId(db, accountId, parsed) {
  const candidates = [...(parsed.references ?? [])];
  if (parsed.inReplyTo && !candidates.includes(parsed.inReplyTo)) {
    candidates.push(parsed.inReplyTo);
  }
  if (parsed.messageId && !candidates.includes(parsed.messageId)) {
    candidates.push(parsed.messageId);
  }
  for (const ref of candidates) {
    const existing = db.db
      .prepare('SELECT thread_id FROM messages WHERE account_id = ? AND message_id = ? LIMIT 1')
      .get(accountId, ref);
    if (existing?.thread_id) return existing.thread_id;
  }
  const seed = candidates[0] || normalizeSubject(parsed.subject) || `${accountId}:${Date.now()}`;
  const digest = createHash('sha256').update(`${accountId}\0${seed}`).digest('hex').slice(0, 20);
  return `thr-${digest}`;
}

function normalizeSubject(subject) {
  return String(subject || '')
    .replace(/^(?:\s*(?:re|fwd?|aw|sv)\s*:\s*)+/i, '')
    .trim()
    .toLowerCase();
}
