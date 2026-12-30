// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/**
 * Chariox Mail UI — Pure Utilities & Contracts
 * Zero DOM coupling so every security, chunking, shortcut, search, and Outbox helper
 * is directly unit-testable in Node.
 */

import { LINK_REPORTER, LINK_REPORTER_HASH } from '../../../../packages/app-view-host/link-reporter.mjs';
import { readLink } from './link-address.mjs';

export const SUPPORTED_MAIL_PORTS = Object.freeze([143, 465, 587, 993, 2525]);
export const MAX_ATTACHMENT_CHUNK_BYTES = 256 * 1024;
export const MAX_DRAFT_SNAPSHOT_BYTES = 192 * 1024;
/** Written as text and as HTML, a quote of this size still fits a draft with room to write. */
export const MAX_QUOTED_BYTES = 72 * 1024;

export const ACTOR_COLORS = Object.freeze([
  { id: 'blue', label: 'Blue', hex: '#3b6fb6', token: 'var(--actor-blue)' },
  { id: 'green', label: 'Green', hex: '#34775e', token: 'var(--actor-green)' },
  { id: 'rose', label: 'Rose', hex: '#b44370', token: 'var(--actor-rose)' },
  { id: 'cyan', label: 'Cyan', hex: '#2b7f8c', token: 'var(--actor-cyan)' },
  { id: 'amber', label: 'Amber', hex: '#a8741a', token: 'var(--actor-amber)' },
  { id: 'orange', label: 'Orange', hex: '#b8591f', token: 'var(--actor-orange)' },
  { id: 'violet', label: 'Violet', hex: '#6f55b0', token: 'var(--actor-violet)' },
  { id: 'slate', label: 'Slate', hex: '#5b6573', token: 'var(--actor-slate)' },
]);

export const ACCOUNT_AVATAR_ICONS = Object.freeze([
  { id: 'mail', glyph: '✉', label: 'Envelope' },
  { id: 'briefcase', glyph: '⌘', label: 'Work' },
  { id: 'star', glyph: '★', label: 'Personal' },
  { id: 'shield', glyph: '◈', label: 'Secure' },
  { id: 'globe', glyph: '◎', label: 'Public' },
  { id: 'bolt', glyph: '⚡', label: 'Alerts' },
]);

export function escapeHtml(str) {
  return String(str ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

export function pluralize(count, singular, plural = `${singular}s`) {
  return Math.abs(Number(count)) === 1 ? singular : plural;
}

export function formatCount(count, singular, plural = `${singular}s`) {
  const n = Number(count) || 0;
  return `${n} ${pluralize(n, singular, plural)}`;
}

const CANONICAL_FOLDER_LABELS = Object.freeze({
  inbox: 'Inbox',
  drafts: 'Drafts',
  sent: 'Sent',
  archive: 'Archive',
  spam: 'Spam',
  trash: 'Trash',
  all: 'All Mail',
});

export function formatFolderDisplayName(folderKey) {
  const raw = String(folderKey || '').trim();
  if (!raw) return 'All Mail';
  const mapped = CANONICAL_FOLDER_LABELS[raw.toLowerCase()];
  return mapped || raw;
}

export function formatBytes(bytes) {
  const n = Number(bytes) || 0;
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KiB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MiB`;
}

export function formatAddress(addr) {
  if (!addr) return '';
  if (typeof addr === 'string') return addr;
  const name = String(addr.name || '').trim();
  const email = String(addr.address || '').trim();
  if (name && email && name !== email) return `${name} <${email}>`;
  return email || name || '(unknown)';
}

export function normalizeSenderEmail(from) {
  if (!from) return '';
  const raw = typeof from === 'string' ? from : from.address || '';
  const match = raw.match(/<([^>]+)>/);
  return (match ? match[1] : raw).trim().toLowerCase();
}

/** The addresses in what a person types or pastes: apart by comma, semicolon, line or space, with or without a name. */
export function readAddresses(text) {
  const entries = String(text ?? '').match(/(?:"[^"]*"|<[^>]*>|[^,;\n"<])+/g) ?? [];
  return entries.flatMap((entry) => {
    const named = /<([^>]*)>/.exec(entry);
    return named ? [named[1].trim()] : entry.trim().split(/\s+/);
  }).filter(Boolean);
}

export function isEmailAddress(address) {
  return /^[^\s@<>()[\],;:\\"]+@[^\s@<>()[\],;:\\".]+(?:\.[^\s@<>()[\],;:\\".]+)+$/.test(address) && !/^\.|\.\.|\.@/.test(address);
}

export function getMonogram(label) {
  const clean = String(label || '?').replace(/<[^>]*>/g, '').trim();
  if (!clean) return '?';
  const parts = clean.split(/[\s._-]+/).filter(Boolean);
  if (parts.length >= 2) return (parts[0][0] + parts[1][0]).toUpperCase();
  return clean.slice(0, 2).toUpperCase();
}

/** The colour of an account, the same everywhere it is shown. */
export const accountColor = (account) => account.color || colorForString(account.email || account.id);

export function colorForString(seed) {
  const s = String(seed || '');
  let hash = 0;
  for (let i = 0; i < s.length; i += 1) {
    hash = ((hash << 5) - hash + s.charCodeAt(i)) | 0;
  }
  return ACTOR_COLORS[Math.abs(hash) % ACTOR_COLORS.length].hex;
}

export function formatTimestamp(ms, mode = 'contextual', nowMs = Date.now()) {
  if (!ms) return '';
  const d = new Date(Number(ms));
  if (Number.isNaN(d.getTime())) return '';
  if (mode === 'iso') {
    return d.toISOString().replace('T', ' ').slice(0, 16) + 'Z';
  }
  const clock = { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' };
  if (mode === 'full') {
    return d.toLocaleString(undefined, {
      year: 'numeric',
      month: 'short',
      day: 'numeric',
      ...clock,
    });
  }
  const now = new Date(nowMs);
  const sameDay =
    d.getFullYear() === now.getFullYear() &&
    d.getMonth() === now.getMonth() &&
    d.getDate() === now.getDate();
  if (sameDay) {
    return d.toLocaleTimeString(undefined, clock);
  }
  if (d.getFullYear() === now.getFullYear()) {
    return d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
  }
  return d.toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' });
}

export function validateMailPort(port, role = 'mail') {
  const num = Number(port);
  if (!Number.isInteger(num) || !SUPPORTED_MAIL_PORTS.includes(num)) {
    return {
      ok: false,
      code: 'UNSUPPORTED_PORT',
      message: `Unsupported ${role} port ${port}. Allowed ports: ${SUPPORTED_MAIL_PORTS.join(', ')}.`,
    };
  }
  return { ok: true, port: num };
}

/**
 * Parses structured search tokens (`from:`, `to:`, `subject:`, `has:attachment`,
 * `is:unread`, `is:starred`, `before:YYYY-MM-DD`, `after:YYYY-MM-DD`, `in:`, `account:`)
 * alongside free-text FTS5 terms.
 */
/** A search looks in all folders, like the person expects. In Trash and Spam, or with `in:`, it stays in that folder. */
export function searchesEverywhere({ searchFilters: f, selectedFolder }) {
  const searching = Boolean(f?.query || f?.from || f?.to || f?.sinceMs || f?.beforeMs || f?.unreadOnly || f?.starredOnly || f?.hasAttachment);
  return searching && !f.folder && !['trash', 'spam'].includes(selectedFolder);
}

export function parseSearchQuery(rawQuery = '') {
  const result = {
    query: '',
    from: '',
    to: '',
    folder: '',
    accountId: '',
    unreadOnly: false,
    starredOnly: false,
    hasAttachment: false,
    sinceMs: null,
    beforeMs: null,
  };
  const freeTerms = [];
  const tokens = String(rawQuery || '').match(/(?:[^\s"]+|"[^"]*")+/g) ?? [];
  for (const raw of tokens) {
    const idx = raw.indexOf(':');
    if (idx <= 0) {
      freeTerms.push(raw);
      continue;
    }
    const key = raw.slice(0, idx).toLowerCase();
    const val = raw.slice(idx + 1).replace(/^"|"$/g, '');
    if (!val) continue;
    if (key === 'from') result.from = val;
    else if (key === 'to') result.to = val;
    else if (key === 'in' || key === 'folder') result.folder = val;
    else if (key === 'account') result.accountId = val;
    else if (key === 'is' && val.toLowerCase() === 'unread') result.unreadOnly = true;
    else if (key === 'is' && val.toLowerCase() === 'starred') result.starredOnly = true;
    else if (key === 'has' && val.toLowerCase().startsWith('attach')) result.hasAttachment = true;
    else if (key === 'after' || key === 'since') {
      const ts = Date.parse(val);
      if (!Number.isNaN(ts)) result.sinceMs = ts;
    } else if (key === 'before') {
      const ts = Date.parse(val);
      if (!Number.isNaN(ts)) result.beforeMs = ts;
    } else {
      freeTerms.push(raw);
    }
  }
  result.query = freeTerms.join(' ').trim();
  return result;
}

/**
 * Builds strict CSP + sanitized `<iframe sandbox="allow-scripts" referrerpolicy="no-referrer" srcdoc="...">`
 * document for HTML emails. The one script the CSP lets run is Chariox's own link reporter, by its fingerprint.
 */
export function buildSafeHtmlCsp() {
  // Remote images never load in the frame itself: the kernel fetches them on the
  // person's click and they arrive as data: URLs (chariox.images.load).
  return `default-src 'none'; script-src ${LINK_REPORTER_HASH}; style-src data:; img-src data: cid:; font-src data:;`;
}

/** The distinct remote image addresses a message keeps blocked, in document order. */
export function blockedImageUrls(rawHtml) {
  const urls = [];
  const re = /<img\b[^>]*?\s(?:data-blocked-src|src)\s*=\s*(["'])(https?:\/\/[^"']+)\1/gi;
  for (const match of String(rawHtml || '').matchAll(re)) {
    const url = decodeHtmlEntities(match[2]);
    if (!urls.includes(url)) urls.push(url);
  }
  return urls;
}

function decodeHtmlEntities(value) {
  return value.replace(/&amp;/g, '&').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&lt;/g, '<').replace(/&gt;/g, '>');
}

function encodeUtf8Base64(text) {
  const bytes = new TextEncoder().encode(String(text || ''));
  if (typeof Buffer !== 'undefined' && typeof Buffer.from === 'function') {
    return Buffer.from(bytes).toString('base64');
  }
  let binary = '';
  for (let i = 0; i < bytes.length; i += 8192) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 8192));
  }
  return btoa(binary);
}

function decodeHtmlAttrEntities(value) {
  return String(value || '')
    .replace(/&quot;/gi, '"')
    .replace(/&#39;|&apos;/gi, "'")
    .replace(/&lt;/gi, '<')
    .replace(/&gt;/gi, '>')
    .replace(/&amp;/gi, '&');
}

function sanitizeEmailCss(css) {
  return String(css || '')
    .replace(/@(?:import|charset)\b[^;{}]*(?:;|$)/gi, '')
    .replace(/expression\s*\([^)]*\)/gi, 'none')
    .replace(/(?:behavior|-moz-binding)\s*:[^;{}]+;?/gi, '')
    .replace(/url\(\s*(?:"([^"]*)"|'([^']*)'|([^)]*))\s*\)/gi, (match, q1, q2, q3) => {
      const target = (q1 ?? q2 ?? q3 ?? '').trim();
      if (/^(?:data:|cid:)/i.test(target)) return match;
      return 'none';
    })
    .trim();
}

function balanceCssBraces(css) {
  let out = '';
  let depth = 0;
  let quote = '';
  let inComment = false;
  for (let i = 0; i < css.length; i += 1) {
    const ch = css[i];
    const next = css[i + 1];
    if (inComment) {
      out += ch;
      if (ch === '*' && next === '/') {
        out += next;
        i += 1;
        inComment = false;
      }
      continue;
    }
    if (quote) {
      out += ch;
      if (ch === '\\' && next !== undefined) {
        out += next;
        i += 1;
      } else if (ch === quote) {
        quote = '';
      }
      continue;
    }
    if (ch === '/' && next === '*') {
      inComment = true;
      out += '/*';
      i += 1;
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      out += ch;
      continue;
    }
    if (ch === '{') {
      depth += 1;
      out += ch;
    } else if (ch === '}') {
      if (depth > 0) {
        depth -= 1;
        out += ch;
      }
    } else {
      out += ch;
    }
  }
  if (inComment) out += '*/';
  if (quote) out += quote;
  if (depth > 0) out += '}'.repeat(depth);
  return out.trim();
}

function parseTagAttributes(attrSource) {
  const attrs = new Map();
  const attrRe = /\s+([a-zA-Z_:][a-zA-Z0-9_.:-]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g;
  let match;
  while ((match = attrRe.exec(String(attrSource || ''))) !== null) {
    const lower = match[1].toLowerCase();
    const val = match[2] ?? match[3] ?? match[4] ?? '';
    attrs.set(lower, decodeHtmlAttrEntities(val));
  }
  return attrs;
}

function sanitizeMediaQuery(rawMedia) {
  const normalized = String(rawMedia || '').replace(/\s+/g, ' ').trim();
  if (!normalized || normalized.toLowerCase() === 'all') return '';
  if (normalized.includes('/*') || normalized.includes('*/')) return null;
  if (!/^[a-zA-Z0-9\s(),.:/+_-]+$/.test(normalized)) return null;
  let parens = 0;
  for (const ch of normalized) {
    if (ch === '(') parens += 1;
    else if (ch === ')') {
      parens -= 1;
      if (parens < 0) return null;
    }
  }
  return parens === 0 ? normalized : null;
}

function splitInlineStyleDeclarations(declText) {
  const normal = [];
  const important = [];
  let current = '';
  let quote = '';
  let parenDepth = 0;
  const pushDecl = (raw) => {
    const decl = raw.trim();
    if (!decl || !decl.includes(':')) return;
    if (/!\s*important\s*$/i.test(decl)) important.push(decl);
    else normal.push(decl);
  };
  for (let i = 0; i < declText.length; i += 1) {
    const ch = declText[i];
    const next = declText[i + 1];
    if (quote) {
      current += ch;
      if (ch === '\\' && next !== undefined) {
        current += next;
        i += 1;
      } else if (ch === quote) {
        quote = '';
      }
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      current += ch;
      continue;
    }
    if (ch === '(') {
      parenDepth += 1;
      current += ch;
      continue;
    }
    if (ch === ')' && parenDepth > 0) {
      parenDepth -= 1;
      current += ch;
      continue;
    }
    if (ch === ';' && parenDepth === 0) {
      pushDecl(current);
      current = '';
      continue;
    }
    current += ch;
  }
  pushDecl(current);
  return { normal, important };
}

export function sanitizeEmailHtmlForFrame(rawHtml, { loadedImages = null } = {}) {
  const styleBlockCssParts = [];
  const inlineNormalRules = [];
  const inlineImportantRules = [];
  const hrefs = new Map();
  let html = withRawTextEscaped(String(rawHtml || ''))
    // Where a script may run a browser hides what an email shows without one.
    .replace(/<(\/?)noscript(?=[\s/>])[^>]*>/gi, '<$1span>')
    .replace(/<script\b[\s\S]*?<\/script>/gi, '')
    .replace(/<iframe\b[\s\S]*?<\/iframe>/gi, '')
    .replace(/<object\b[\s\S]*?<\/object>/gi, '')
    .replace(/<embed\b[^>]*>/gi, '')
    .replace(/<link\b[^>]*>/gi, '')
    .replace(/<base\b[^>]*>/gi, '')
    .replace(/<meta\b[^>]*http-equiv\s*=\s*["']?refresh["']?[^>]*>/gi, '')
    .replace(/<style\b([^>]*)>([\s\S]*?)<\/style>/gi, (_m, rawAttrs, cssBody) => {
      const attrs = parseTagAttributes(rawAttrs);
      const styleType = (attrs.get('type') || '').trim().toLowerCase();
      if (styleType && styleType !== 'text/css') return '';
      const media = attrs.has('media') ? sanitizeMediaQuery(attrs.get('media')) : '';
      if (media === null) return '';
      const safeCss = balanceCssBraces(sanitizeEmailCss(cssBody));
      if (!safeCss) return '';
      styleBlockCssParts.push(media ? `@media ${media} {\n${safeCss}\n}` : safeCss);
      return '';
    })
    .replace(/\son[a-z]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, '')
    .replace(/href\s*=\s*(["'])\s*javascript:[^"']*\1/gi, 'data-blocked-href="#"')
    // No link navigates the frame. Mail gives each one it can open a number nobody can guess, so no email can point its
    // text at another link's number, and opens it when the frame reports that number. In front of everything the sender
    // wrote on the tag, because of two attributes with one name a browser reads the first.
    .replace(/<a\b([^>]*?)\shref\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/gi, (_m, before, q1, q2, q3) => {
      const href = decodeHtmlAttrEntities(q1 ?? q2 ?? q3 ?? '').trim();
      const link = readLink(href);
      if (!link) return `<a${before}`;
      const number = linkNumber(hrefs);
      hrefs.set(number, href);
      return `<a data-chx-link="${number}" title="${escapeHtml(link.shown)}" role="link" tabindex="0"${before}`;
    });

  // Every remote image is blocked in the frame; the ones the kernel loaded come back as data: URLs.
  html = html.replace(
    /(<img\b[^>]*?\s)src\s*=\s*(["'])(https?:\/\/[^"']+)\2/gi,
    (_m, prefix, quote, url) => `${prefix}data-blocked-src=${quote}${url}${quote}`,
  );
  let blockedCount = 0;
  html = html.replace(/<img\b([^>]*\sdata-blocked-src\s*=[^>]*)>/gi, (_m, attrs) => {
    const loaded = loadedImages?.get(decodeHtmlEntities(imageAttribute(attrs, 'data-blocked-src')));
    if (loaded?.status === 'loaded' && /^data:image\/[a-z0-9.+-]+;base64,[a-z0-9+/=]+$/i.test(loaded.data_url)) {
      return `<img src="${loaded.data_url}"${attrs.replace(/\sdata-blocked-src\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/i, '')}>`;
    }
    blockedCount += 1;
    return blockedImagePlaceholder(attrs, loaded?.status === 'too_large' ? 'Image too large to load' : '');
  });

  // Lift inline style="..." attributes into data: stylesheet classes placed in CSS cascade
  // layers so normal inline rules beat stylesheet selectors of any specificity, stylesheet
  // !important beats normal inline, and inline !important beats stylesheet !important.
  const inlineClassByDecl = new Map();
  let inlineCounter = 0;
  html = html.replace(/<([a-zA-Z][a-zA-Z0-9:-]*)((?:[^>"']|"[^"]*"|'[^']*')*)>/g, (full, tag, attrs) => {
    if (!/\bstyle\s*=/i.test(attrs)) return full;
    const selfClosing = /\/\s*$/.test(attrs);
    const attrSource = selfClosing ? attrs.replace(/\s*\/\s*$/, '') : attrs;
    const keptTokens = [];
    let classIndex = -1;
    let existingClasses = '';
    let extractedDecl = '';
    let sawStyleAttr = false;
    const attrRe = /\s+([a-zA-Z_:][a-zA-Z0-9_.:-]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g;
    let match;
    while ((match = attrRe.exec(attrSource)) !== null) {
      const name = match[1];
      const lower = name.toLowerCase();
      const hasVal = match[2] !== undefined || match[3] !== undefined || match[4] !== undefined;
      const val = match[2] ?? match[3] ?? match[4] ?? '';
      if (lower === 'style') {
        sawStyleAttr = true;
        if (hasVal) {
          const rawDecl = decodeHtmlAttrEntities(val);
          // Drop anything from the first brace onward so an inline style attribute cannot break
          // out of its generated class rule block.
          const singleRule = rawDecl.split(/[{}]/)[0];
          const cleanDecl = sanitizeEmailCss(singleRule);
          if (cleanDecl) {
            extractedDecl = extractedDecl ? `${extractedDecl}; ${cleanDecl}` : cleanDecl;
          }
        }
        continue;
      }
      if (lower === 'class') {
        if (classIndex === -1) {
          classIndex = keptTokens.length;
          existingClasses = decodeHtmlAttrEntities(val).trim();
          keptTokens.push(match[0]);
        } else {
          const extra = decodeHtmlAttrEntities(val).trim();
          if (extra) existingClasses = existingClasses ? `${existingClasses} ${extra}` : extra;
        }
        continue;
      }
      keptTokens.push(match[0]);
    }
    if (!sawStyleAttr) return full;
    if (extractedDecl) {
      const { normal, important } = splitInlineStyleDeclarations(extractedDecl);
      const normalCss = normal.join('; ');
      const importantCss = important.join('; ');
      if (normalCss || importantCss) {
        const key = `${normalCss}\0${importantCss}`;
        let cls = inlineClassByDecl.get(key);
        if (!cls) {
          cls = `cx-s-${inlineCounter++}`;
          inlineClassByDecl.set(key, cls);
          if (importantCss) inlineImportantRules.push(`.${cls}{${importantCss}}`);
          if (normalCss) inlineNormalRules.push(`.${cls}{${normalCss}}`);
        }
        const merged = existingClasses ? `${existingClasses} ${cls}` : cls;
        const classAttr = ` class="${escapeHtml(merged)}"`;
        if (classIndex >= 0) keptTokens[classIndex] = classAttr;
        else keptTokens.push(classAttr);
      }
    }
    return `<${tag}${keptTokens.join('')}${selfClosing ? ' /' : ''}>`;
  });

  const layeredCssParts = [];
  if (inlineImportantRules.length > 0) {
    layeredCssParts.push(`@layer email-inline-important {\n${inlineImportantRules.join('\n')}\n}`);
  }
  if (styleBlockCssParts.length > 0) {
    layeredCssParts.push(`@layer email-style {\n${styleBlockCssParts.join('\n')}\n}`);
  }
  if (inlineNormalRules.length > 0) {
    layeredCssParts.push(`@layer email-inline {\n${inlineNormalRules.join('\n')}\n}`);
  }

  return { html: withoutNavigationAttributeNames(html), blockedCount, extractedCss: layeredCssParts.join('\n'), hrefs };
}

function linkNumber(taken) {
  for (;;) {
    const [number] = crypto.getRandomValues(new Uint32Array(1));
    if (number > 0 && !taken.has(number)) return number;
  }
}

// Any element can carry a link (`<area>`, SVG `xlink:href`), a browser reads an attribute after `/` or a closing
// quote, a meta refresh or an SVG animation of `href` navigates without a click, and comments, raw-text elements and
// CDATA make a regex disagree with the browser about where a tag starts. A browser never decodes a character
// reference in an attribute name but always in text and attribute values, so writing these names' last letter as one
// leaves the email reading the same and no attribute that can navigate the frame (RD-01). An HTML CDATA-looking
// section is a comment that ends at its first `>`, so up to there nothing in it can be an attribute and it stays as
// written (SVG and MathML CDATA is already escaped text, see `withRawTextEscaped`).
function withoutNavigationAttributeNames(html) {
  return html.replace(/<!\[CDATA\[[^>]*|(data-blocked-)?(href|http-equiv|attributename)/gi, (match, ownMarker, name) =>
    !name || ownMarker ? match : `${name.slice(0, -1)}&#${name.charCodeAt(name.length - 1)};`);
}

// A browser decodes no character reference in raw text: `<xmp>`, `<plaintext>`, and CDATA inside `<svg>` or `<math>`
// (shown as text up to `]]>`). Turned into escaped text first (`<pre>` for the first two), they read the same, no later
// step rewrites what they show, and none of their content becomes markup. A wrong count of open `<svg>`/`<math>` only
// changes how a CDATA section reads, never what is live.
function withRawTextEscaped(html) {
  const asPre = html
    .replace(/<xmp(?=[\s/>])[^>]*>([\s\S]*?)(?:<\/xmp(?=[\s/>])[^>]*>|$)/gi, (_m, text) => `<pre>${escapeHtml(text)}</pre>`)
    .replace(/<plaintext(?=[\s/>])[^>]*>([\s\S]*)$/i, (_m, text) => `<pre>${escapeHtml(text)}</pre>`);
  let foreignDepth = 0;
  return asPre.replace(/<(\/?)(?:svg|math)(?=[\s/>])|<!\[CDATA\[([\s\S]*?)(?:\]\]>|$)/gi, (match, closing, cdata) => {
    if (cdata === undefined) {
      foreignDepth = Math.max(0, foreignDepth + (closing ? -1 : 1));
      return match;
    }
    return foreignDepth > 0 ? escapeHtml(cdata) : match;
  });
}

function imageAttribute(attrs, name) {
  const match = new RegExp(`\\s${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)'|([^\\s>]+))`, 'i').exec(attrs);
  return match ? (match[1] ?? match[2] ?? match[3] ?? '') : '';
}

/** A width/height attribute as a CSS length: pixels or a percentage. */
function imageLength(attrs, name) {
  const match = /^\s*(\d+(?:\.\d+)?)\s*(%|px)?\s*$/i.exec(imageAttribute(attrs, name));
  if (!match) return null;
  const percent = match[2] === '%';
  return { value: Math.min(Number(match[1]), percent ? 100 : 2000), unit: percent ? '%' : 'px' };
}

function blockedImagePlaceholder(attrs, notice = '') {
  const width = imageLength(attrs, 'width');
  const height = imageLength(attrs, 'height');
  // A hidden image or a 0-2px tracking pixel or spacer painted nothing before it was blocked,
  // so it stays invisible instead of turning into a box.
  const hidden = /(?:^|;)\s*(?:display\s*:\s*none|visibility\s*:\s*hidden)/i.test(imageAttribute(attrs, 'style'));
  const tiny = [width, height].some((length) => length?.unit === 'px' && length.value <= 2);
  if (!notice && (hidden || tiny)) return '';
  const css = [width && `width:${width.value}${width.unit};`, height && `height:${height.value}${height.unit};`].filter(Boolean).join('');
  const sized = width || height ? '' : ' chx-blocked-img-unsized';
  const alt = notice || decodeHtmlEntities(imageAttribute(attrs, 'alt'));
  const label = alt ? ` role="img" aria-label="${escapeHtml(alt)}" title="${escapeHtml(alt)}"` : ' aria-hidden="true"';
  const text = notice ? `<span class="chx-blocked-img-note">${escapeHtml(notice)}</span>` : '';
  return `<span class="chx-blocked-img${sized}"${label} style="${css}">${text}</span>`;
}

const SAFE_READER_COLOR_RE = /^[A-Za-z0-9#(),.%/ +-]{1,96}$/;
const UNSAFE_READER_COLOR_RE = /\b(?:url|import|expression|behavior|var)\b/i;

function safeReaderColor(value, fallback) {
  if (typeof value !== 'string') return fallback;
  const trimmed = value.trim();
  if (!SAFE_READER_COLOR_RE.test(trimmed) || UNSAFE_READER_COLOR_RE.test(trimmed)) return fallback;
  return trimmed;
}

export function buildReaderIframeSpec(rawHtml, {
  loadedImages = null,
  readerTheme = 'light',
  palette = null,
  fixedWidth = false,
  zoomPercent = 100,
  baseFontSizePx = 14,
} = {}) {
  const csp = buildSafeHtmlCsp();
  const { html, blockedCount, extractedCss, hrefs } = sanitizeEmailHtmlForFrame(rawHtml, { loadedImages });
  const isDark = readerTheme === 'dark';
  const bg = safeReaderColor(palette?.bg, isDark ? '#121212' : '#ffffff');
  const fg = safeReaderColor(palette?.fg, isDark ? '#f2f2f2' : '#111111');
  const link = safeReaderColor(palette?.link, isDark ? '#9dccff' : '#1f5fa8');
  const border = safeReaderColor(palette?.border, isDark ? '#292929' : '#dedede');
  const fontFamily = fixedWidth
    ? '"Bitstream Vera Sans Mono", "SFMono-Regular", ui-monospace, monospace'
    : '"Instrument Sans", "Avenir Next", -apple-system, BlinkMacSystemFont, "Helvetica Neue", system-ui, sans-serif';
  const basePx = Math.max(12, Number(baseFontSizePx) || 14);
  const fontSizePx = Math.round((basePx * Math.min(200, Math.max(50, Number(zoomPercent) || 100))) / 100);
  const noteFontSizePx = basePx >= 16 ? 14 : 11;

  const scheme = isDark ? 'dark' : 'light';
  const baseCss = [
    '@layer reader-base, email-inline-important, email-style, email-inline;',
    '@layer reader-base {',
    `html,body{margin:0;padding:0;height:auto!important;min-height:0!important;color-scheme:${scheme};background:${bg};color:${fg};font-family:${fontFamily};font-size:${fontSizePx}px;line-height:1.58;word-break:break-word;overflow-wrap:anywhere;}`,
    'body{display:flow-root;}',
    `a{color:${link};} [data-chx-link]{cursor:pointer;} @media (pointer:coarse){[data-chx-link]{-webkit-user-select:none;user-select:none;-webkit-touch-callout:none;}} img{max-width:100%;height:auto;} table{max-width:100%;border-collapse:collapse;}`,
    `.chx-blocked-img{display:inline-block;max-width:100%;vertical-align:middle;background:${border};border-radius:4px;overflow:hidden;} .chx-blocked-img-unsized{min-width:16px;min-height:16px;} .chx-blocked-img-note{display:block;padding:4px 6px;font-size:${noteFontSizePx}px;line-height:1.3;opacity:0.8;}`,
    `blockquote{margin:8px 0;padding-left:12px;border-left:2px solid ${border};opacity:0.85;}`,
    `pre,code{font-family:"Bitstream Vera Sans Mono","SFMono-Regular",ui-monospace,monospace;white-space:pre-wrap;}`,
    '}',
  ].join('\n');
  const stylesheetHref = `data:text/css;base64,${encodeUtf8Base64(extractedCss ? `${baseCss}\n${extractedCss}` : baseCss)}`;

  const srcdoc = [
    '<!doctype html>',
    '<html><head><meta charset="utf-8">',
    `<meta http-equiv="Content-Security-Policy" content="${escapeHtml(csp)}">`,
    '<meta name="referrer" content="no-referrer">',
    `<script>${LINK_REPORTER}</script>`,
    `<link rel="stylesheet" href="${stylesheetHref}">`,
    '</head>',
    `<body>${html}</body></html>`,
  ].join('');

  return {
    sandbox: 'allow-scripts',
    referrerPolicy: 'no-referrer',
    csp,
    srcdoc,
    blockedCount,
    html,
    hrefs,
  };
}

/**
 * Pure state machine for per-message "Load once" and per-sender "Always allow" remote images.
 */
export function createRemoteImagePolicy(initialAllowed = []) {
  const allowedKeys = new Set();
  const makeKey = (senderAddress, accountId = '*') => {
    const email = normalizeSenderEmail(senderAddress);
    if (!email) return '';
    const acct = String(accountId || '*').trim() || '*';
    return `${acct}\0${email}`;
  };
  const addInitial = (entry) => {
    if (typeof entry === 'string') {
      const k = makeKey(entry, '*');
      if (k) allowedKeys.add(k);
    } else if (entry && typeof entry === 'object') {
      const k = makeKey(entry.senderAddress || entry.sender, entry.accountId || '*');
      if (k) allowedKeys.add(k);
    }
  };
  for (const item of initialAllowed) addInitial(item);
  const loadOnceMessageIds = new Set();

  return {
    isAllowed(messageId, senderAddress, globalBlockRemoteImages = true, accountId = null) {
      if (!globalBlockRemoteImages) return true;
      if (messageId && loadOnceMessageIds.has(messageId)) return true;
      const email = normalizeSenderEmail(senderAddress);
      if (!email) return false;
      if (accountId && allowedKeys.has(`${String(accountId).trim()}\0${email}`)) return true;
      return allowedKeys.has(`*\0${email}`);
    },
    loadOnce(messageId) {
      if (messageId) loadOnceMessageIds.add(messageId);
    },
    allowSender(senderAddress, accountId = '*') {
      const k = makeKey(senderAddress, accountId);
      if (k) allowedKeys.add(k);
      return normalizeSenderEmail(senderAddress);
    },
    revokeSender(senderAddress, accountId = '*') {
      const k = makeKey(senderAddress, accountId);
      if (k) allowedKeys.delete(k);
      return normalizeSenderEmail(senderAddress);
    },
    replaceAllowedEntries(entries = []) {
      allowedKeys.clear();
      for (const item of entries) addInitial(item);
    },
    listAllowedSenders(accountId = null) {
      const out = [];
      for (const key of allowedKeys) {
        const [acct, email] = key.split('\0');
        if (!accountId || acct === accountId || acct === '*') {
          out.push(accountId ? email : (acct === '*' ? email : `${acct}:${email}`));
        }
      }
      return out.sort();
    },
    clearTransient() {
      loadOnceMessageIds.clear();
    },
  };
}

/** What `mail_draft` takes, from what `mail_draft_get` answered. */
export function draftInput({ draftId, accountId, identityId, to, cc, bcc, subject, replyTo, inReplyTo, references, textBody, htmlBody, stagedParts }) {
  return {
    draftId, accountId, identityId, openCompose: false, resolveContacts: false, to, cc, bcc, subject, references, textBody,
    ...(replyTo ? { replyTo } : {}),
    ...(inReplyTo ? { inReplyTo } : {}),
    ...(htmlBody ? { htmlBody } : {}),
    parts: stagedParts.map(({ stagedPartId, filename, contentType, disposition, contentId }) => ({ stagedPartId, filename, contentType, disposition, ...(contentId ? { contentId } : {}) })),
  };
}

/**
 * Chunks a Uint8Array attachment into `<= 256 KiB` raw chunks for `mail_attachment_stage`.
 */
export function encodeUint8ToBase64(bytes) {
  if (typeof Buffer !== 'undefined') {
    return Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString('base64');
  }
  let binary = '';
  for (let i = 0; i < bytes.length; i += 8192) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 8192));
  }
  return btoa(binary);
}

export function chunkBytesForStaging(bytes, {
  filename,
  contentType = 'application/octet-stream',
  disposition = 'attachment',
  contentId = undefined,
  chunkSize = MAX_ATTACHMENT_CHUNK_BYTES,
} = {}) {
  const data = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? []);
  const maxChunk = Math.min(Math.max(1, Number(chunkSize) || MAX_ATTACHMENT_CHUNK_BYTES), MAX_ATTACHMENT_CHUNK_BYTES);
  const chunks = [];
  if (data.length === 0) {
    chunks.push({
      filename,
      contentType,
      disposition,
      ...(contentId ? { contentId } : {}),
      offset: 0,
      dataBase64: '',
      final: true,
    });
    return chunks;
  }
  for (let offset = 0; offset < data.length; offset += maxChunk) {
    const end = Math.min(offset + maxChunk, data.length);
    const slice = data.subarray(offset, end);
    chunks.push({
      filename,
      contentType,
      disposition,
      ...(contentId ? { contentId } : {}),
      offset,
      dataBase64: encodeUint8ToBase64(slice),
      final: end >= data.length,
    });
  }
  return chunks;
}

export async function stageAttachmentChunks(callBackend, bytes, meta) {
  const chunks = chunkBytesForStaging(bytes, meta);
  let uploadId;
  let lastRes = null;
  for (const chunk of chunks) {
    const payload = uploadId ? { uploadId, ...chunk } : chunk;
    lastRes = await callBackend('mail_attachment_stage', payload);
    if (lastRes?.uploadId) uploadId = lastRes.uploadId;
  }
  return lastRes;
}

/**
 * Outbox status classification, counts, and recovery action mapping.
 */
const EDIT = { id: 'edit', label: 'Edit', resolution: 'to_draft', variant: 'secondary' };
const TO_DRAFTS = { id: 'to_drafts', label: 'Move to Drafts', resolution: 'to_draft', variant: 'secondary' };

export const OUTBOX_ACTION_MAP = Object.freeze({
  paused_rebind: Object.freeze([{ id: 'send_new_account', label: 'Send', resolution: 'send_again', variant: 'primary' }, EDIT, TO_DRAFTS]),
  partial_failure: Object.freeze([{ id: 'retry_failed', label: 'Try again', resolution: 'retry_rejected', variant: 'primary' }, TO_DRAFTS]),
  uncertain: Object.freeze([
    { id: 'mark_sent', label: 'It was sent', resolution: 'mark_sent', variant: 'secondary' },
    { id: 'send_again', label: 'Send again', resolution: 'send_again', variant: 'primary' },
    TO_DRAFTS,
  ]),
  queued: Object.freeze([{ id: 'send_now', label: 'Send now', resolution: 'send_again', variant: 'primary' }, EDIT, TO_DRAFTS]),
  failed: Object.freeze([{ id: 'send_again', label: 'Send again', resolution: 'send_again', variant: 'secondary' }, { ...EDIT, variant: 'primary' }, TO_DRAFTS]),
  sending: Object.freeze([]),
});

export function getOutboxActionsForRow(row) {
  const status = row?.status || 'queued';
  const outcomes = Object.values(row?.recipientOutcomes ?? {});
  // Who was refused for good is not asked again.
  const nobodyLeft = outcomes.length > 0 && !outcomes.some((outcome) => outcome.status === 'rejected_retryable');
  return (OUTBOX_ACTION_MAP[status] ?? []).filter((action) => !(action.id === 'retry_failed' && nobodyLeft));
}

export function buildOutboxReconcileInput(outboxId, actionId, status) {
  const actions = OUTBOX_ACTION_MAP[status] ?? [];
  const found = actions.find((a) => a.id === actionId);
  if (!found) return null;
  return {
    resolveOutboxId: outboxId,
    resolution: found.resolution,
  };
}

export function summarizeOutboxCounts(outboxRows = []) {
  const counts = {
    total: 0,
    queued: 0,
    sending: 0,
    partial_failure: 0,
    paused_rebind: 0,
    uncertain: 0,
    failed: 0,
    needsAttention: 0,
  };
  for (const row of outboxRows) {
    const st = row?.status;
    if (!st || st === 'sent') continue;
    counts.total += 1;
    if (st in counts) counts[st] += 1;
    if (st === 'partial_failure' || st === 'paused_rebind' || st === 'uncertain' || st === 'failed') {
      counts.needsAttention += 1;
    }
  }
  return counts;
}

/**
 * Keyboard shortcut dispatcher (`j`/`k`, `e`, `#`, `r`, `a`, `f`, `c`, `s`, `/`, `u`, `?`, `Escape`).
 */
export const KEYBOARD_SHORTCUT_MAP = Object.freeze({
  j: 'next_message',
  k: 'prev_message',
  e: 'archive',
  '#': 'delete',
  r: 'reply',
  a: 'reply_all',
  f: 'forward',
  c: 'compose',
  s: 'star',
  '/': 'focus_search',
  u: 'undo',
  '?': 'help',
  Escape: 'escape',
});

export function resolveKeyboardShortcut(event, { modalOpen = false } = {}) {
  if (!event || event.ctrlKey || event.metaKey || event.altKey) return null;
  const key = event.key;
  const target = event.target;
  const tag = String(target?.tagName || '').toUpperCase();
  const inEditableField =
    tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || Boolean(target?.isContentEditable);
  if (key === 'Escape') {
    // Ignore Escape when typing inside a form/composer field so we never silently
    // dismiss an in-progress message when cancelling autocomplete or IME input.
    if (inEditableField) return null;
    return 'escape';
  }
  if (modalOpen || inEditableField) return null;
  return KEYBOARD_SHORTCUT_MAP[key] ?? null;
}

/**
 * Builds a nested collapsible folder tree from flat IMAP folder paths.
 */
export function buildFolderTree(folders = [], filterText = '') {
  const q = String(filterText || '').trim().toLowerCase();
  const root = [];
  const byPath = new Map();

  const sorted = [...folders].sort((a, b) => {
    const order = { inbox: 0, drafts: 1, sent: 2, archive: 3, spam: 4, trash: 5 };
    const oa = a.specialUse && a.specialUse in order ? order[a.specialUse] : 99;
    const ob = b.specialUse && b.specialUse in order ? order[b.specialUse] : 99;
    if (oa !== ob) return oa - ob;
    return String(a.path || '').localeCompare(String(b.path || ''));
  });

  for (const f of sorted) {
    if (f.visible === false) continue;
    const delimiter = f.delimiter || '/';
    const rawPath = String(f.path || '');
    const parts = rawPath.split(delimiter).filter(Boolean);
    const label = f.label || parts[parts.length - 1] || rawPath;
    if (q && !rawPath.toLowerCase().includes(q) && !label.toLowerCase().includes(q)) {
      continue;
    }
    const node = {
      ...f,
      label,
      depth: Math.max(0, parts.length - 1),
      children: [],
    };
    byPath.set(rawPath, node);
    const parentPath = parts.length > 1 ? parts.slice(0, -1).join(delimiter) : null;
    if (parentPath && byPath.has(parentPath)) {
      byPath.get(parentPath).children.push(node);
    } else {
      root.push(node);
    }
  }
  return root;
}

/**
 * Extracts SPF / DKIM / DMARC pass/fail summary from RFC 5322 Authentication-Results headers.
 */
export function parseAuthResultsSummary(rawHeaders = '') {
  const text = String(rawHeaders || '');
  const extract = (mech) => {
    const m = text.match(new RegExp(`\\b${mech}=(pass|fail|softfail|neutral|none|temperror|permerror)\\b`, 'i'));
    return m ? m[1].toLowerCase() : null;
  };
  return {
    spf: extract('spf'),
    dkim: extract('dkim'),
    dmarc: extract('dmarc'),
  };
}

/**
 * Formats a quoted reply / forward block and inserts per-identity signature above or below quote.
 */
/** The text as a message can carry it. What does not fit is named in the text, so that nobody misses it unknowingly. */
export function quotable(text) {
  const size = (part) => new TextEncoder().encode(JSON.stringify(part)).length;
  if (size(text) <= MAX_QUOTED_BYTES) return text;
  let end = MAX_QUOTED_BYTES;
  while (size(text.slice(0, end)) > MAX_QUOTED_BYTES) end = Math.floor(end * 0.9);
  const lineEnd = text.lastIndexOf('\n', end);
  return `${text.slice(0, lineEnd > end / 2 ? lineEnd : end)}\n[The email is longer. The rest is missing here.]`;
}

export function composeBodyWithSignatureAndQuote({
  replyMode = 'new',
  originalMessage = null,
  signatureText = '',
  signaturePosition = 'below_quote',
  quotePrefix = '> ',
} = {}) {
  const sig = String(signatureText || '').trim();
  const sigBlock = sig ? `-- \n${sig}` : '';

  if (replyMode === 'new' || !originalMessage) {
    return sigBlock ? `\n\n${sigBlock}` : '';
  }

  const fromLabel = formatAddress(originalMessage.from);
  const dateLabel = formatTimestamp(originalMessage.dateMs, 'full');
  const origText = quotable(String(originalMessage.textBody || ''));

  let quoteBlock = '';
  if (replyMode === 'forward') {
    quoteBlock = [
      '---------- Forwarded message ----------',
      `From: ${fromLabel}`,
      `Date: ${dateLabel}`,
      `Subject: ${originalMessage.subject || ''}`,
      '',
      origText,
    ].join('\n');
  } else {
    const prefixed = origText
      .split('\n')
      .map((line) => `${quotePrefix}${line}`)
      .join('\n');
    quoteBlock = `On ${dateLabel}, ${fromLabel} wrote:\n${prefixed}`;
  }

  if (!sigBlock) return `\n\n${quoteBlock}`;
  if (signaturePosition === 'above_quote') {
    return `\n\n${sigBlock}\n\n${quoteBlock}`;
  }
  return `\n\n${quoteBlock}\n\n${sigBlock}`;
}

/**
 * Applies a local read/starred flag update to the currently selected reader message
 * and thread cards so toolbar buttons (`☆ Star` / `Mark unread`) reflect the new state immediately.
 */
export function applyFlagPatchToSelection(state, messageIds, flagPatch = {}) {
  if (!state || !Array.isArray(messageIds) || messageIds.length === 0) return;
  const idSet = new Set(messageIds);
  const patchOne = (msg) => {
    if (!msg || !idSet.has(msg.id)) return;
    if (typeof flagPatch.read === 'boolean') msg.unread = !flagPatch.read;
    if (typeof flagPatch.starred === 'boolean') msg.starred = flagPatch.starred;
  };
  patchOne(state.selectedMessage);
  if (Array.isArray(state.selectedThreadMessages)) {
    for (const m of state.selectedThreadMessages) patchOne(m);
  }
}

/**
 * Translates backend error codes into clean human-friendly guidance (zero raw IMAP/OAuth dumps).
 */
function describeAccountError(errorCode) {
  switch (errorCode) {
    case 'reauth_required':
      return 'The sign-in is no longer valid. Sign in again in Settings.';
    case 'app_password_required':
      return 'The mail server did not accept the password. Some providers want an app password: create one there and save it in Vault.';
    case 'imap_disabled_by_tenant':
      return 'Your organization does not let mail apps read this mailbox. Ask its administrator to allow IMAP.';
    case 'vault_locked':
      return 'Vault is locked. Unlock it, then sync again.';
    case 'cert_untrusted':
    case 'TLS_HANDSHAKE_FAILED':
      return 'The mail server could not prove that it is the right one. Check its name in Settings.';
    case 'CONNECT_FAILED':
    case 'TLS_HANDSHAKE_TIMEOUT':
      return 'The mail server does not answer. Check its name and port in Settings.';
    case 'ACCOUNT_UNKNOWN':
    case 'ACCOUNT_UNAVAILABLE':
    case 'ENDPOINT_NOT_BOUND':
      return 'Mail has no password for this server. Save it in Vault, or sign in again in Settings.';
    case 'ACCOUNT_REBOUND':
      return 'The account was signed in again. Look at the paused messages in the Outbox before you send them.';
    case 'UNSUPPORTED_PORT':
      return 'This port does not work. Use 143, 465, 587, 993 or 2525.';
    default:
      return errorCode ? 'The mail could not be fetched. Sync again, or check the account in Settings.' : '';
  }
}

/** What Mail's top bar says when mail does not come to an account, and what its button opens. */
export function accountTrouble(account) {
  const { email, server, trouble, lastErrorCode } = account;
  if (!lastErrorCode) return null;
  if (trouble === 'server_unreachable') {
    return {
      text: `Mail cannot reach ${server} for ${email}. Check the server in Account settings.`,
      action: 'Account settings',
      opens: 'accounts',
    };
  }
  if (trouble === 'server_refused') {
    return {
      text: `${server} did not accept the sign-in for ${email}. Sign in again with that address.`,
      action: 'Sign in again',
      opens: 'setup',
    };
  }
  if (lastErrorCode === 'reauth_required' || lastErrorCode === 'app_password_required') {
    return {
      text: `${account.displayName || email}: ${describeAccountError(lastErrorCode)}`,
      action: 'Sign in again',
      opens: 'setup',
    };
  }
  return {
    text: `${account.displayName || email}: ${describeAccountError(lastErrorCode)}`,
    action: 'Account settings',
    opens: 'accounts',
  };
}

const INTERNAL_IMAP_KEYWORDS_UI = new Set([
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

const INTERNAL_IMAP_PREFIXES_UI = [
  'oib-seen-',
  'x-gm-',
  'mailflagbit',
  'apple-mail-',
];

/**
 * Filters raw internal/non-user IMAP keywords (e.g. `$msa$delivery`, `$Forwarded`,
 * `NonJunk`, `\Seen`) so message list chips only render user-facing labels.
 */
export function filterVisibleMessageLabels(labels) {
  if (!Array.isArray(labels) || labels.length === 0) return [];
  const seen = new Set();
  const out = [];
  for (const raw of labels) {
    if (typeof raw !== 'string') continue;
    const trimmed = raw.trim();
    if (!trimmed || trimmed.startsWith('\\') || trimmed.startsWith('$')) continue;
    const lower = trimmed.toLowerCase();
    if (INTERNAL_IMAP_KEYWORDS_UI.has(lower)) continue;
    if (INTERNAL_IMAP_PREFIXES_UI.some((prefix) => lower.startsWith(prefix))) continue;
    if (seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
  }
  return out;
}
