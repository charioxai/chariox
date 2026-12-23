// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What a link of an email really leads to, and when Mail asks before it opens (docs/MAIL.md §6). One press opens a
// link. Mail asks first only when the link's text names another address, or when the address is no ordinary site name.
import { LATIN_LOOK_ALIKES, LOOK_ALIKES } from './look-alikes.mjs';

/**
 * A web or mail address from an email as something the person can open, or null for every other scheme.
 * `host` and `shown` are the site and the address for a person to read: an honest name in its own letters.
 * `ask` says why Mail asks first: `text` (the text names another address), `name` (a user name in front of the site),
 * `address` (an IP number, or a name without a dot), `letters` (letters that look like others), or '' (it opens).
 */
export function readLink(rawHref, text = '') {
  let parsed;
  try {
    parsed = new URL(rawHref);
  } catch {
    return null;
  }
  if (parsed.protocol === 'mailto:') {
    const compose = readMailto(parsed);
    if (!compose) return null;
    const named = text.match(/[^\s<>@]+@[^\s<>@]+\.[a-z]{2,}/i)?.[0].toLowerCase();
    const host = compose.to[0];
    return { href: parsed.href, shown: parsed.href, host, text: text || host, ask: named && !compose.to.some((to) => to.toLowerCase() === named) ? 'text' : '', compose };
  }
  if (!/^https?:\/\//i.test(rawHref)) return null;
  // Chariox opens no address with a user name in it: such a name only hides the site. Mail opens the site without it.
  const named = Boolean(parsed.username || parsed.password);
  parsed.username = '';
  parsed.password = '';
  const host = parsed.hostname;
  const odd = oddSite(host);
  const readable = odd ? host : readableSite(host);
  return { href: parsed.href, shown: parsed.href.replace(host, () => readable), host: readable, text: text || readable, ask: named ? 'name' : textNamesAnother(text, host) ? 'text' : odd };
}

/** Only what the person sees in the new message is taken from the link: no blind copies, no files. */
function readMailto(url) {
  const list = (value) => String(value || '').split(',').map((address) => address.trim()).filter((address) => /^[^\s<>@]+@[^\s<>@]+$/.test(address));
  const query = new URLSearchParams(url.search.replace(/\+/g, '%2B'));
  const field = (name) => [...query].filter(([key]) => key.toLowerCase() === name).map(([, value]) => value);
  let path;
  try {
    path = decodeURIComponent(url.pathname);
  } catch {
    return null;
  }
  const to = [...list(path), ...field('to').flatMap(list)];
  if (to.length === 0) return null;
  return { to, cc: field('cc').flatMap(list), subject: (field('subject')[0] ?? '').replace(/\s+/g, ' ').slice(0, 998), textBody: (field('body')[0] ?? '').slice(0, 64 * 1024) };
}

/** A plain-text body in pieces: text as it is, and each address in it as a link. */
export function splitTextLinks(body) {
  const parts = [];
  let from = 0;
  for (const match of String(body || '').matchAll(/\b(?:https?:\/\/|mailto:)[^\s<>"]+/gi)) {
    let address = match[0].replace(/[.,;:!?'*\]]+$/, '');
    while (address.endsWith(')') && address.split(')').length > address.split('(').length) address = address.slice(0, -1).replace(/[.,;:!?'*\]]+$/, '');
    const link = readLink(address, address);
    if (!link) continue;
    if (match.index > from) parts.push({ text: body.slice(from, match.index) });
    parts.push({ text: address, link });
    from = match.index + address.length;
  }
  if (from < String(body || '').length) parts.push({ text: body.slice(from) });
  return parts;
}

const plainSite = (host) => host.toLowerCase().replace(/\.$/, '').replace(/^www\./, '');
// File names a text often shows; none of these endings is the ending of a site.
const FILE_NAME = /\.(?:pdf|docx?|xlsx?|pptx?|odt|ods|txt|csv|jpe?g|png|gif|svg|heic|html?|ics)$/;
const SITE_IN_TEXT = /(?:[\p{L}\p{N}\p{M}_-]+\.)+(?:xn--[a-z0-9-]+|[\p{L}\p{M}]{2,})(?![\p{L}\p{N}\p{M}_])|(?<![\d.])\d{1,3}(?:\.\d{1,3}){3}(?![\d.])/gu;

/** Whether the text names a site and the link does not lead there. Every site it names has to be the real one. */
function textNamesAnother(text, host) {
  const real = plainSite(host);
  return sitesNamed(text).some((name) => {
    let named;
    try {
      named = plainSite(new URL(`http://${name}`).hostname);
    } catch {
      return true; // It looks like an address and cannot be compared.
    }
    return real !== named && !real.endsWith(`.${named}`);
  });
}

function sitesNamed(text) {
  const readable = String(text || '').normalize('NFKC').replace(/[\p{Cf}\p{Default_Ignorable_Code_Point}]/gu, '').toLowerCase()
    .replaceAll('\u3002', '.').replace(/\.{2,}/g, ' ').replace(/\s+\.(?=[\p{L}\p{N}])/gu, '.');
  const names = [];
  for (const piece of readable.split(/[\s<>()[\]{}"'\u201c-\u201e\u00ab\u00bb|,;]+/)) {
    const [, scheme, rest] = /^[^\p{L}\p{N}]*([a-z][a-z0-9+.-]*:\/\/|mailto:)?(.*)$/u.exec(piece);
    // Of a longer address only the site counts, with whatever stands in front of an `@`.
    const site = rest.split(/[/?#\\]/)[0];
    const found = site.match(SITE_IN_TEXT) ?? [];
    if (scheme && !found.length && /[\p{L}\p{N}]/u.test(site)) found.push(site.split('@').at(-1));
    names.push(...found.filter((name) => scheme || rest !== site || name.startsWith('www.') || !FILE_NAME.test(name)));
  }
  return names;
}

/** `address` or `letters` when this is no ordinary site name, else ''. The browser already wrote every IP number and foreign letter its one way. */
function oddSite(host) {
  const parts = host.replace(/\.$/, '').split('.');
  if (host.startsWith('[') || parts.length < 2 || /^\d+$/.test(parts.at(-1))) return 'address';
  const readable = parts.map(readPart);
  return readable.some((part) => part === null || looksLikeAnother(part, readable.at(-1))) ? 'letters' : '';
}

/** An honest name in its own letters; as the browser writes it (`xn--`) when a letter could pass for another Latin one. */
function readableSite(host) {
  const readable = host.split('.').map(readPart).join('.');
  return [...readable].some((letter) => LATIN_LOOK_ALIKES.has(letter)) ? host : readable;
}

// Unicode's rule for names (UTS #39, "highly restrictive"): one part of a name keeps to one alphabet of those in common use
// (UAX #31, table 5); only Chinese, Japanese and Korean are normally written together with Latin letters.
const only = (...scripts) => new RegExp(`^[${[...scripts, 'Common', 'Inherited'].map((script) => `\\p{Script_Extensions=${script}}`).join('')}]*$`, 'u');
const ONE_ALPHABET = ['Latin', 'Arabic', 'Armenian', 'Bengali', 'Bopomofo', 'Cyrillic', 'Devanagari', 'Ethiopic', 'Georgian', 'Greek', 'Gujarati', 'Gurmukhi', 'Han', 'Hangul',
  'Hebrew', 'Hiragana', 'Kannada', 'Katakana', 'Khmer', 'Lao', 'Malayalam', 'Myanmar', 'Oriya', 'Sinhala', 'Tamil', 'Telugu', 'Thaana', 'Thai', 'Tibetan'].map((script) => only(script));
const WRITTEN_TOGETHER = [only('Latin', 'Han', 'Hiragana', 'Katakana'), only('Latin', 'Han', 'Bopomofo'), only('Latin', 'Han', 'Hangul')];

function looksLikeAnother(part, ending) {
  if (/^[\p{ASCII}]*$/u.test(part)) return false;
  if (![...ONE_ALPHABET, ...WRITTEN_TOGETHER].some((alphabet) => alphabet.test(part))) return true;
  if (![...part].every((letter) => /^\p{ASCII}$/u.test(letter) || LOOK_ALIKES.has(letter))) return false;
  // A name in the alphabet of its own ending is an honest one: nobody takes it for a Latin name.
  return /^\p{ASCII}*$/u.test(ending) || !ONE_ALPHABET.some((alphabet) => alphabet.test(part) && alphabet.test(ending));
}

/** One part of a site name in its real letters (RFC 3492), or null when it cannot be read. */
export function readPart(part) {
  if (!part.startsWith('xn--')) return part;
  const code = part.slice(4), cut = code.lastIndexOf('-');
  const letters = cut > 0 ? [...code.slice(0, cut)].map((letter) => letter.codePointAt(0)) : [];
  let value = 128, index = 0, bias = 72;
  for (let at = cut + 1; at < code.length;) {
    const before = index;
    for (let weight = 1, step = 36; ; step += 36) {
      const digit = 'abcdefghijklmnopqrstuvwxyz0123456789'.indexOf(code[at++] ?? '-');
      if (digit < 0) return null;
      index += digit * weight;
      const limit = Math.min(26, Math.max(1, step - bias));
      if (digit < limit) break;
      weight *= 36 - limit;
      if (weight > 2 ** 31) return null;
    }
    const length = letters.length + 1;
    let delta = Math.floor((index - before) / (before === 0 ? 700 : 2));
    delta += Math.floor(delta / length);
    let rounds = 0;
    for (; delta > 455; rounds += 36) delta = Math.floor(delta / 35);
    bias = rounds + Math.floor((36 * delta) / (delta + 38));
    value += Math.floor(index / length);
    if (value > 0x10ffff) return null;
    index %= length;
    letters.splice(index++, 0, value);
  }
  const name = String.fromCodePoint(...letters);
  try {
    return new URL(`http://${name}.example`).hostname === `${part}.example` ? name : null;
  } catch {
    return null;
  }
}
