// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: DOM mirror v2 observer (local protocol 489). Installed only
// in the controller's isolated world. One full snapshot per document, then
// MutationObserver deltas (rrweb's model): the page's own stylesheets and
// attributes travel instead of a computed-style dump. Page code never sees
// this object; raw mutation records, URLs and unsanitized values stay here.
import { nativeFontRequirements, nativeAbsentFonts } from './kernel-browser-mirror2-fonts.mjs';
// Single same-document fragment-ID character class shared with `packages/ui-shell/src/kernel/browser-mirror2-security.ts` (parity test enforced).
export const MIRROR2_FRAGMENT_BODY = '[\\p{L}\\p{N}_:.-]';
// `imageSetSpans` and `MIRROR2_FRAGMENT_BODY` are in scope for both functions there, as they are in this module.
export const mirror2ObserverExpression = () => `((imageSetSpans, MIRROR2_FRAGMENT_BODY) => (${installMirror2.toString()})(${sanitizeMirrorCss.toString()},${nativeFontRequirements.toString()},${nativeAbsentFonts.toString()},${densityMediaBlocks.toString()},${hasEffectiveMask.toString()}))(${imageSetSpans.toString()},${JSON.stringify(MIRROR2_FRAGMENT_BODY)})`;

// A computed CSS mask is a no-op only when every layer is a gradient of opaque rgb(r, g, b) stops
// with Chromium's initial full-box mask properties. Keep identical to `hasEffectiveMask` in
// packages/ui-shell/src/kernel/browser-mirror2-region-composite.ts (parity enforced by browser-mirror2-region-mask.test.ts).
export function hasEffectiveMask(style) {
  const img = style.maskImage, wImg = style.webkitMaskImage;
  if ((!img || img === 'none') && (!wImg || wImg === 'none')) return false;
  const isNone = v => !v || /^(?:none(?:\s*,\s*none)*)$/i.test(v.trim());
  if (isNone(img) && isNone(wImg)) return false;
  const all = (v, re) => !v || v.split(',').every(p => re.test(p.trim()));
  if (!all(style.maskMode, /^(?:alpha|match-source)$/i)
    || !all(style.maskComposite, /^add$/i) || !all(style.webkitMaskComposite, /^(?:add|source-over)$/i)
    || !all(style.maskSize, /^auto$/i) || !all(style.webkitMaskSize, /^auto$/i)
    || !all(style.maskRepeat, /^repeat$/i) || !all(style.webkitMaskRepeat, /^repeat$/i)
    || !all(style.maskPosition, /^0% 0%$/) || !all(style.webkitMaskPosition, /^0% 0%$/)
    || !all(style.maskClip, /^border-box$/i) || !all(style.webkitMaskClip, /^border-box$/i)
    || !all(style.maskOrigin, /^border-box$/i) || !all(style.webkitMaskOrigin, /^border-box$/i)) return true;
  const splitTop = s => {
    const out = []; let d = 0, p = 0;
    for (let i = 0; i < s.length; i++) {
      if (s[i] === '(') d++; else if (s[i] === ')' && --d < 0) return null;
      else if (s[i] === ',' && d === 0) { out.push(s.slice(p, i).trim()); p = i + 1; }
    }
    return d === 0 ? (out.push(s.slice(p).trim()), out) : null;
  };
  const RGB = /^rgb\(\s*\d+\s*,\s*\d+\s*,\s*\d+\s*\)(?:\s+(?:0|-?(?:\d+\.?\d*|\.\d+)(?:%|px|deg|rad|grad|turn))){0,2}$/;
  const PRE = /^(?:to|top|bottom|left|right|center|at|from|circle|ellipse|closest-side|farthest-side|closest-corner|farthest-corner|contain|cover|0|-?(?:\d+\.?\d*|\.\d+)(?:%|px|deg|rad|grad|turn))$/i;
  const opaqueGrad = raw => {
    const layers = splitTop(raw.trim());
    return Boolean(layers?.length) && layers.every(s => {
      const m = /^(?:(?:-webkit-)?(?:repeating-)?(?:linear|radial)|(?:repeating-)?conic)-gradient\((.+)\)$/i.exec(s);
      const args = m && splitTop(m[1]); let stops = 0;
      return Boolean(args) && args.every((a, i) => RGB.test(a) ? ++stops : i === 0 && a.split(/\s+/).every(t => PRE.test(t))) && stops >= 2;
    });
  };
  return (!isNone(img) && !opaqueGrad(img)) || (!isNone(wImg) && !opaqueGrad(wImg));
}

// Extract `@media` blocks that test device-pixel-ratio/resolution and contain mirrored `url("mr:r...")`
// image references, stripping `@font-face` and non-URL rules. Shared verbatim between kernel cross-origin
// sheet sanitization and the isolated-world observer (`loadViewerOptions`).
export function densityMediaBlocks(css) {
  if (!/@media\b/i.test(css) || !/(?:device-pixel-ratio|resolution)/i.test(css) || !/url\("mr:r\d+"\)/.test(css)) return [];
  const stripComments = text => {
    if (!text.includes('/*')) return text;
    let out = '', i = 0;
    while (i < text.length) {
      const c = text[i];
      if (c === '\\') { out += text.slice(i, i + 2); i += 2; continue; }
      if (c === '"' || c === "'") {
        const s = i;
        for (i++; i < text.length && text[i] !== c; i++) if (text[i] === '\\') i++;
        i = Math.min(i + 1, text.length);
        out += text.slice(s, i);
        continue;
      }
      if (c === '/' && text[i + 1] === '*') {
        const end = text.indexOf('*/', i + 2);
        i = end < 0 ? text.length : end + 2;
        continue;
      }
      out += c; i++;
    }
    return out;
  };
  const parseBody = text => {
    const blocks = [], declParts = [];
    let i = 0, start = 0, paren = 0;
    while (i < text.length) {
      const c = text[i];
      if (c === '\\') { i += 2; continue; }
      if (c === '"' || c === "'") { for (i++; i < text.length && text[i] !== c; i++) if (text[i] === '\\') i++; i++; continue; }
      if (c === '/' && text[i + 1] === '*') { const end = text.indexOf('*/', i + 2); i = end < 0 ? text.length : end + 2; continue; }
      if (c === '(') { paren++; i++; continue; }
      if (c === ')') { if (paren > 0) paren--; i++; continue; }
      if (c === ';' && paren === 0) {
        const stmt = stripComments(text.slice(start, i)).trim();
        if (stmt && !stmt.startsWith('@')) declParts.push(stmt);
        start = i + 1; i++; continue;
      }
      if (c === '{' && paren === 0) {
        const header = stripComments(text.slice(start, i)).trim();
        let depth = 1, j = i + 1;
        while (j < text.length && depth > 0) {
          const ch = text[j];
          if (ch === '\\') { j += 2; continue; }
          if (ch === '"' || ch === "'") { for (j++; j < text.length && text[j] !== ch; j++) if (text[j] === '\\') j++; j++; continue; }
          if (ch === '/' && text[j + 1] === '*') { const end = text.indexOf('*/', j + 2); j = end < 0 ? text.length : end + 2; continue; }
          if (ch === '{') depth++; else if (ch === '}') depth--;
          j++;
        }
        blocks.push({ header, body: text.slice(i + 1, Math.max(i + 1, j - 1)) });
        start = i = j; continue;
      }
      i++;
    }
    const tail = stripComments(text.slice(start)).trim();
    if (tail && !tail.startsWith('@')) declParts.push(tail);
    return { blocks, decls: declParts.join(';') };
  };
  const splitCommas = sel => {
    const out = []; let depth = 0, start = 0;
    for (let i = 0; i < sel.length; i++) {
      const c = sel[i];
      if (c === '\\') { i++; continue; }
      if (c === '"' || c === "'") { for (i++; i < sel.length && sel[i] !== c; i++) if (sel[i] === '\\') i++; continue; }
      if (c === '(' || c === '[') depth++;
      else if (c === ')' || c === ']') { if (depth > 0) depth--; }
      else if (c === ',' && depth === 0) { out.push(sel.slice(start, i).trim()); start = i + 1; }
    }
    out.push(sel.slice(start).trim());
    return out.filter(Boolean);
  };
  const replaceUnquoted = (text, fn) => {
    let out = '', segStart = 0;
    for (let i = 0; i < text.length; i++) {
      const c = text[i];
      if (c === '\\') {
        out += fn(text.slice(segStart, i)) + text.slice(i, i + 2);
        i++;
        segStart = Math.min(i + 1, text.length);
        continue;
      }
      if (c === '"' || c === "'") {
        out += fn(text.slice(segStart, i));
        const s = i;
        for (i++; i < text.length && text[i] !== c; i++) if (text[i] === '\\') i++;
        const end = Math.min(i + 1, text.length);
        out += text.slice(s, end);
        segStart = end;
      }
    }
    return out + fn(text.slice(segStart));
  };
  const scopeRootOf = header => {
    const rest = header.replace(/^@scope\b/i, '').trim();
    if (!rest.startsWith('(')) return '';
    let depth = 0;
    for (let i = 0; i < rest.length; i++) {
      const c = rest[i];
      if (c === '\\') { i++; continue; }
      if (c === '"' || c === "'") { for (i++; i < rest.length && rest[i] !== c; i++) if (rest[i] === '\\') i++; continue; }
      if (c === '(') depth++;
      else if (c === ')') { depth--; if (depth === 0) return rest.slice(1, i).trim(); }
    }
    return '';
  };
  const combineSelector = (parent, child, scope) => {
    const scopeTarget = scope ? (scope.root ? `:is(${scope.root})` : ':is(*)') : '';
    const hasScope = part => {
      let hit = false;
      replaceUnquoted(part, seg => { if (/(?:^|[^:]):scope(?![a-zA-Z0-9_-])/i.test(seg)) hit = true; return seg; });
      return hit;
    };
    const hasAmp = part => {
      let hit = false;
      replaceUnquoted(part, seg => { if (seg.includes('&')) hit = true; return seg; });
      return hit;
    };
    return splitCommas(child).map(part => {
      const usedScope = Boolean(scope && hasScope(part));
      const resolved = usedScope
        ? replaceUnquoted(part, seg => seg.replace(/(^|[^:]):scope(?![a-zA-Z0-9_-])/gi, `$1${scopeTarget}`))
        : part;
      if (parent && hasAmp(resolved)) {
        return resolved === '&' ? parent : replaceUnquoted(resolved, seg => seg.replace(/&/g, `:is(${parent})`));
      }
      if (scope?.own) {
        if (usedScope) return resolved;
        if (/^[>+~]/.test(resolved)) return `${scopeTarget} ${resolved}`;
        return scope.root ? `${scopeTarget}:is(${resolved}), ${scopeTarget} :is(${resolved})` : resolved;
      }
      if (parent) return `:is(${parent}) ${resolved}`;
      if (scope && /^[>+~]/.test(resolved)) return `${scopeTarget} ${resolved}`;
      return resolved;
    }).join(', ');
  };
  const enterScope = (header, parent, scope) => {
    const raw = scopeRootOf(header);
    if (!raw) return { root: '', own: true };
    const root = parent || scope ? combineSelector(parent, raw, scope) : raw;
    return { root, own: true };
  };
  const urlRules = (body, extraMedia = [], parent = '', scope = null) => {
    const rules = [];
    const { blocks, decls } = parseBody(body);
    if (decls && /url\("mr:r\d+"\)/.test(decls)) {
      const sel = scope?.own ? (scope.root ? `:is(${scope.root})` : '*') : parent;
      if (sel) rules.push({ selector: sel, decls, media: extraMedia });
    }
    for (const { header, body: inner } of blocks) {
      if (!header || !/url\("mr:r\d+"\)/.test(inner)) continue;
      if (/^@font-face\b/i.test(header)) continue;
      const nestedMedia = /^@media\s+([\s\S]+)$/i.exec(header);
      if (nestedMedia) { rules.push(...urlRules(inner, [...extraMedia, nestedMedia[1].trim()], parent, scope)); continue; }
      if (/^@scope\b/i.test(header)) { rules.push(...urlRules(inner, extraMedia, parent, enterScope(header, parent, scope))); continue; }
      if (/^@(?:supports|layer|container|starting-style)\b/i.test(header)) { rules.push(...urlRules(inner, extraMedia, parent, scope)); continue; }
      if (header.startsWith('@')) continue;
      const childScope = scope ? { root: scope.root, own: false } : null;
      rules.push(...urlRules(inner, extraMedia, combineSelector(parent, header, scope), childScope));
    }
    return rules;
  };
  const found = [];
  const walk = (text, outerMedia = [], parent = '', scope = null) => {
    for (const { header, body } of parseBody(text).blocks) {
      if (!header || !/url\("mr:r\d+"\)/.test(body)) continue;
      if (/^@font-face\b/i.test(header)) continue;
      const media = /^@media\s+([\s\S]+)$/i.exec(header);
      if (media && /(?:device-pixel-ratio|resolution)/i.test(media[1])) {
        const rules = urlRules(body, outerMedia, parent, scope);
        if (rules.length) found.push({ prelude: media[1].trim(), rules });
      } else if (media) {
        walk(body, [...outerMedia, media[1].trim()], parent, scope);
      } else if (/^@scope\b/i.test(header)) {
        walk(body, outerMedia, parent, enterScope(header, parent, scope));
      } else if (/^@(?:supports|layer|container|starting-style)\b/i.test(header)) {
        walk(body, outerMedia, parent, scope);
      } else if (!header.startsWith('@') && /@media\b/i.test(body)) {
        const childScope = scope ? { root: scope.root, own: false } : null;
        walk(body, outerMedia, combineSelector(parent, header, scope), childScope);
      }
    }
  };
  walk(css);
  return found;
}
export function densityMediaCss(css) {
  const blocks = densityMediaBlocks(css);
  if (!blocks.length) return '';
  return blocks.map(({ prelude, rules }) => {
    const body = rules.map(r => {
      let piece = `${r.selector}{${r.decls}}`;
      for (let i = r.media.length - 1; i >= 0; i--) piece = `@media ${r.media[i]}{${piece}}`;
      return piece;
    }).join('');
    return `@media ${prelude}{${body}}`;
  }).join('');
}

// Every image-set() of a sheet, past comments, strings and nested parentheses: where it and its options start and end.
export function imageSetSpans(text) {
  const spans = [], opening = /(?:-webkit-)?image-set\(/iy;
  if (!/image-set\(/i.test(text)) return spans;
  // The index after an escape, a string or a comment at `i`, else `i`.
  const skip = i => {
    const c = text[i];
    if (c === '\\') return i + 2;
    if (c === '"' || c === "'") { for (i++; i < text.length && text[i] !== c && text[i] !== '\n'; i++) if (text[i] === '\\') i++; return i + 1; }
    if (c === '/' && text[i + 1] === '*') { const end = text.indexOf('*/', i + 2); return end < 0 ? text.length : end + 2; }
    return i;
  };
  for (let i = 0; i < text.length;) {
    const next = skip(i);
    if (next !== i) { i = next; continue; }
    opening.lastIndex = i;
    const found = /[-i]/i.test(text[i]) && !/[\w-]/.test(text[i - 1] ?? '') && opening.exec(text);
    if (!found) { i++; continue; }
    const bodyStart = i + found[0].length;
    let end = bodyStart, depth = 1;
    while (end < text.length && depth) {
      const after = skip(end);
      if (after !== end) { end = after; continue; }
      if (text[end] === '(') depth++; else if (text[end] === ')') depth--;
      end++;
    }
    end = Math.min(end, text.length);
    spans.push({ start: i, bodyStart, bodyEnd: depth ? end : end - 1, end });
    i = end;
  }
  return spans;
}

// Pure CSS sanitizer, shared verbatim with the kernel (cross-origin sheets read
// through CDP). Every url() becomes a kernel resource key or `none`; nothing
// executable or network-addressable survives. Input must be CSSOM-serialized.
export function sanitizeMirrorCss(text, base, resource) {
  // Known namespace URIs are identifiers, never fetched; any other @namespace drops.
  const namespaces = new Set(['http://www.w3.org/1999/xhtml', 'http://www.w3.org/2000/svg', 'http://www.w3.org/1998/Math/MathML', 'http://www.w3.org/1999/xlink']);
  // Each rewrite runs only when its token occurs: most sheets have no escapes, namespaces or legacy constructs.
  let out = !/@namespace/i.test(text) ? text : text.replace(/@namespace\s+([a-zA-Z_][\w-]*\s+)?(?:url\(\s*)?["']?([^"')\s;]*)["']?\s*\)?\s*;/gi, (_, prefix = '', uri) => namespaces.has(uri) ? `@namespace ${prefix}"${uri}";` : '');
  const decodeEscapedFns = segment => !segment.includes('\\') ? segment : segment.replace(/(?<![a-zA-Z_-])((?:[a-zA-Z_-]|\\[0-9a-fA-F]{1,6}\s?|\\[^\n0-9a-fA-F])+)\(/g, (match, name) => {
    if (!name.includes('\\')) return match;
    const plain = name.replace(/\\(?:([0-9a-fA-F]{1,6})\s?|([\s\S]))/g, (_, hex, char) => hex ? String.fromCodePoint(Math.min(parseInt(hex, 16), 0x10ffff) || 0xfffd) : char);
    return /^[a-zA-Z_-]+$/.test(plain) ? `${plain}(` : 'x-invalid(';
  });
  // Escaped function names (custom properties keep raw tokens: `u\\72l(`) are
  // decoded first outside quoted strings and comments, so inline `url("data:image/svg+xml,...")`
  // keeps CSSOM-escaped XML quotes (`\"var(`, `\"translate(`) intact until url() extraction.
  if (out.includes('\\')) {
    const parts = [];
    let from = 0;
    for (let i = 0; i < out.length; i++) {
      const c = out[i];
      if (c === '\\') { i++; continue; }
      if (c === '"' || c === "'") {
        parts.push(decodeEscapedFns(out.slice(from, i)));
        const start = i;
        for (i++; i < out.length && out[i] !== c && out[i] !== '\n'; i++) if (out[i] === '\\') i++;
        const next = Math.min(i + 1, out.length);
        parts.push(out.slice(start, next));
        from = next;
      } else if (c === '/' && out[i + 1] === '*') {
        parts.push(decodeEscapedFns(out.slice(from, i)));
        const end = out.indexOf('*/', i + 2), next = end < 0 ? out.length : end + 2;
        parts.push(out.slice(i, next));
        i = next - 1; from = next;
      }
    }
    parts.push(decodeEscapedFns(out.slice(from)));
    out = parts.join('');
  }
  // An image-set() option given as a bare string is a URL; a string inside a function (`url("a")`, `type("image/webp")`)
  // stays as written (Chrome serializes `url(a)` as `url("a")`).
  const imageSetUrls = body => {
    let result = '', depth = 0;
    for (let i = 0; i < body.length; i++) {
      const c = body[i];
      if (c === '\\') { result += body.slice(i, i + 2); i++; continue; }
      if (c === '/' && body[i + 1] === '*') { const end = body.indexOf('*/', i + 2), next = end < 0 ? body.length : end + 2; result += body.slice(i, next); i = next - 1; continue; }
      if (c === '"' || c === "'") { let end = i + 1; while (end < body.length && body[end] !== c) end += body[end] === '\\' ? 2 : 1; const stop = Math.min(end + 1, body.length), string = body.slice(i, stop); result += depth ? string : `url(${string})`; i = stop - 1; continue; }
      if (c === '(') depth++; else if (c === ')') depth = Math.max(0, depth - 1);
      result += c;
    }
    return result;
  };
  // Custom properties and var()-bearing declarations keep their source tokens,
  // so every url() spelling occurs; image-set() strings are URLs too.
  let setFrom = 0, setOut = '';
  for (const { bodyStart, bodyEnd } of imageSetSpans(out)) { setOut += out.slice(setFrom, bodyStart) + imageSetUrls(out.slice(bodyStart, bodyEnd)); setFrom = bodyEnd; }
  out = setOut + out.slice(setFrom);
  // Every @font-face block of a sheet, in any letter case, past comments and strings: from its "{" to its end, and the body between.
  const fontFaceBlocks = text => {
    if (!/@font-face/i.test(text)) return [];
    const blocks = [];
    let quote = '';
    for (let i = 0; i < text.length; i++) {
      const c = text[i];
      if (c === '\\') { i++; continue; }
      if (quote) { if (c === quote || c === '\n') quote = ''; continue; }
      if (c === '"' || c === "'") { quote = c; continue; }
      if (c === '/' && text[i + 1] === '*') { const end = text.indexOf('*/', i + 2); i = end < 0 ? text.length : end + 1; continue; }
      if (c === '@' && /^@font-face(?![\w-])/i.test(text.slice(i, i + 11))) {
        let j = i + 10;
        while (j < text.length) {
          if (/\s/.test(text[j])) { j++; continue; }
          if (text[j] === '/' && text[j + 1] === '*') { const end = text.indexOf('*/', j + 2); j = end < 0 ? text.length : end + 2; continue; }
          break;
        }
        if (text[j] !== '{') { i = j - 1; continue; }
        const start = j;
        let depth = 1, q = '';
        for (j++; j < text.length && depth > 0; j++) {
          const ch = text[j];
          if (ch === '\\') { j++; continue; }
          if (q) { if (ch === q || ch === '\n') q = ''; continue; }
          if (ch === '"' || ch === "'") { q = ch; continue; }
          if (ch === '/' && text[j + 1] === '*') { const end = text.indexOf('*/', j + 2); j = end < 0 ? text.length : end + 1; continue; }
          if (ch === '{') depth++; else if (ch === '}') depth--;
        }
        blocks.push({ start, end: j, body: text.slice(start + 1, depth ? j : j - 1) });
        i = j - 1;
      }
    }
    return blocks;
  };
  // Legacy @font-face data: fallbacks (e.g. WOFF1/TTF/EOT after an unconditional WOFF2 data: source)
  // bypass Resource Timing and waste WAN packets on bytes Chromium never decodes.
  if (/url\(/i.test(out) && /data:/i.test(out) && /woff2/i.test(out)) {
    const splitTop = (text, sep) => {
      const parts = []; let start = 0, depth = 0;
      for (let i = 0; i < text.length; i++) {
        const c = text[i];
        if (c === '\\') { i++; continue; }
        if (c === '"' || c === "'") { for (i++; i < text.length && text[i] !== c; i++) if (text[i] === '\\') i++; continue; }
        if (c === '/' && text[i + 1] === '*') { const end = text.indexOf('*/', i + 2); i = end < 0 ? text.length : end + 1; continue; }
        if (c === '(') depth++; else if (c === ')') depth = Math.max(0, depth - 1);
        else if (c === sep && !depth) { parts.push(text.slice(start, i)); start = i + 1; }
      }
      parts.push(text.slice(start));
      return parts;
    };
    const dataUrlItem = item => {
      const clean = item.replace(/\/\*[\s\S]*?\*\//g, '');
      const m = /\burl\(\s*(?:"((?:[^"\\]|\\[\s\S])*)"|'((?:[^'\\]|\\[\s\S])*)'|((?:[^)\s"'\\]|\\[\s\S])*))\s*\)/i.exec(clean);
      if (!m) return null;
      const val = (m[1] ?? m[2] ?? m[3] ?? '').trim();
      if (!/^data:/i.test(val)) return null;
      return { val, rest: clean.slice(m.index + m[0].length) };
    };
    const unconditionalWoff2 = info => {
      if (!info) return false;
      const comma = info.val.indexOf(',');
      if (comma < 0 || info.val.slice(comma + 1).replace(/\s+/g, '').length < 4) return false;
      if (/\btech\s*\(/i.test(info.rest)) return false;
      const fmt = /\bformat\(\s*(?:"([^"]*)"|'([^']*)'|([^\s)]+))\s*\)/i.exec(info.rest);
      if (fmt) return (fmt[1] ?? fmt[2] ?? fmt[3] ?? '').toLowerCase() === 'woff2';
      return /^data:(?:font\/woff2|application\/(?:x-)?font-woff2)(?:[;,]|$)/i.test(info.val);
    };
    const pruneFallbacks = body => {
      if (!/data:/i.test(body) || !/woff2/i.test(body)) return body;
      const decls = splitTop(body, ';').map(raw => {
        const m = /^(\s*(?:\/\*[\s\S]*?\*\/\s*)*src\s*:)([\s\S]*)$/i.exec(raw);
        if (!m) return { raw, isSrc: false, important: false, hasWoff2: false, allData: false };
        const prefix = m[1], valRaw = m[2];
        const imp = /\s*!\s*important\s*$/i.exec(valRaw);
        const core = imp ? valRaw.slice(0, imp.index) : valRaw;
        const items = splitTop(core, ',');
        let hasWoff2 = false, allData = items.length > 0;
        const kept = [];
        for (const item of items) {
          const info = dataUrlItem(item);
          if (!info) allData = false;
          if (hasWoff2 && info) continue;
          kept.push(item);
          if (unconditionalWoff2(info)) hasWoff2 = true;
        }
        return { raw: `${prefix}${kept.join(',')}${imp ? imp[0] : ''}`, isSrc: true, important: Boolean(imp), hasWoff2, allData };
      });
      let laterWoff2 = false, laterImportant = false;
      for (let i = decls.length - 1; i >= 0; i--) {
        const d = decls[i];
        if (!d.isSrc) continue;
        if (d.allData && ((!d.important && laterWoff2) || (d.important && laterImportant))) { decls[i] = null; continue; }
        if (d.hasWoff2) { laterWoff2 = true; if (d.important) laterImportant = true; }
      }
      return decls.filter(Boolean).map(d => d.raw).join(';');
    };
    let at = 0, pruned = '';
    for (const { start, body } of fontFaceBlocks(out)) { pruned += out.slice(at, start + 1) + pruneFallbacks(body); at = start + 1 + body.length; }
    out = pruned + out.slice(at);
  }
  const fontFaceDescriptor = body => {
    const prop = name => {
      const match = new RegExp(`(?:^|[;\\s])${name}\\s*:\\s*([^;]+)`, 'i').exec(body);
      return match ? match[1].trim() : '';
    };
    const family = prop('font-family');
    if (!family) return null;
    return {
      family,
      style: prop('font-style') || 'normal',
      weight: prop('font-weight') || 'normal',
      stretch: prop('font-stretch') || 'normal',
      unicodeRange: prop('unicode-range') || 'U+0-10FFFF',
    };
  };
  const urls = /url\(/i.test(out), fontFaces = urls ? fontFaceBlocks(out).map(({ start, end, body }) => [start, end, fontFaceDescriptor(body)]) : [];
  const fragReq = urls ? new RegExp(`^#${MIRROR2_FRAGMENT_BODY}+$`, 'u') : null;
  const unescape = value => value.replace(/\\(?:([0-9a-fA-F]{1,6})\s?|([\s\S]))/g, (_, hex, char) => hex ? String.fromCodePoint(Math.min(parseInt(hex, 16), 0x10ffff) || 0xfffd) : char);
  if (urls) out = out.replace(/url\(\s*(?:"((?:[^"\\]|\\[\s\S])*)"|'((?:[^'\\]|\\[\s\S])*)'|((?:[^)\s"'\\]|\\[0-9a-fA-F]{1,6}\s?|\\[^\n])*))\s*\)/gi, (_, double, single, bare, at) => {
    const value = unescape(double ?? single ?? bare ?? '');
    if (!value) return 'none';
    if (value.startsWith('#')) return !/javascript:/i.test(value) && fragReq.test(value) ? `url("#${value.slice(1)}")` : 'none';
    const fontFace = fontFaces.find(([start, end]) => at >= start && at < end);
    const key = fontFace ? resource(value, base, 'font', fontFace[2]) : resource(value, base, 'image');
    return key ? `url("mr:${key}")` : 'none';
  });
  // Native pseudo state belongs to selectors, not escaped class names or page strings.
  // Keep candidate replacements until an opening block proves this segment is a selector.
  if (/:(?:target|defined|fullscreen|-webkit-full-screen|-moz-full-screen)/i.test(out)) {
    const pseudo = /:(target|defined|fullscreen|-webkit-full-screen|-moz-full-screen)(?![\w-])/iy, changes = [];
    let pending = [], brackets = 0, prevColon = false;
    for (let i = 0; i < out.length; i++) {
      const c = out[i];
      if (c === '\\') { i++; prevColon = false; }
      else if (c === '"' || c === "'") { prevColon = false; for (i++; i < out.length && out[i] !== c && out[i] !== '\n'; i++) if (out[i] === '\\') i++; }
      else if (c === '/' && out[i + 1] === '*') { prevColon = false; const end = out.indexOf('*/', i + 2); i = end < 0 ? out.length : end + 1; }
      else if (c === '[') { brackets++; prevColon = false; }
      else if (c === ']') { brackets = Math.max(0, brackets - 1); prevColon = false; }
      else if (c === ':') {
        if (!brackets && !prevColon) {
          pseudo.lastIndex = i;
          const match = pseudo.exec(out);
          if (match) {
            const name = match[1].toLowerCase();
            const value = name === 'target' ? '[chariox-target]' : name === 'defined' ? ':not([chariox-undefined])' : '[chariox-fullscreen]';
            pending.push({ at: i, length: match[0].length, value });
          }
        }
        prevColon = true;
      } else if (c === '{') { changes.push(...pending); pending = []; prevColon = false; }
      else if (c === ';' || c === '}') { pending = []; prevColon = false; }
      else prevColon = false;
    }
    let from = 0; const parts = [];
    for (const change of changes) { parts.push(out.slice(from, change.at), change.value); from = change.at + change.length; }
    parts.push(out.slice(from)); out = parts.join('');
  }
  // A link travels with href `#` (it never navigates) and its own value as inert `chariox-href`: a selector on the value
  // (`a[href*="cookie" i]`, `:not([href^="#"])`) reads that one, a presence test still the href. Only a selector changes:
  // a `[href=` in a string, a comment, another attribute's value or a declaration (a style attribute has only those)
  // stays as the page wrote it, so a statement's `[href=` is rewritten once its `{` shows it was a selector.
  // An element's src travels as a resource key, so a selector on its value (w3.org's `img[src*="logos/W3C"]`) reads
  // `chariox-src` the same way.
  if (/\[\s*(?:href|src)\s*[~|^$*]?=/i.test(out)) {
    const value = /\[(\s*)(href|src)(?=\s*[~|^$*]?=)/iy, selectors = [];
    let pending = [];
    for (let i = 0; i < out.length; i++) {
      const c = out[i];
      if (c === '\\') i++;
      else if (c === '"' || c === "'") { for (i++; i < out.length && out[i] !== c && out[i] !== '\n'; i++) if (out[i] === '\\') i++; }
      else if (c === '/' && out[i + 1] === '*') { const end = out.indexOf('*/', i + 2); i = end < 0 ? out.length : end + 1; }
      else if (c === '[') { value.lastIndex = i; if (value.test(out)) pending.push(i); }
      else if (c === '{') { selectors.push(...pending); pending = []; }
      else if (c === ';' || c === '}') pending = [];
    }
    let rewritten = '', from = 0;
    for (const at of selectors) {
      value.lastIndex = at;
      const [token, space, name] = value.exec(out);
      rewritten += `${out.slice(from, at)}[${space}chariox-${name.toLowerCase()}`;
      from = at + token.length;
    }
    out = rewritten + out.slice(from);
  }
  // Residual escaped function spellings (e.g. inside non-URL strings/comments) are decoded
  // before the legacy/url neutralization pass so the client validator never rejects the sheet;
  // all real url() strings have already been replaced with `url("mr:rN")`.
  if (out.includes('\\')) out = decodeEscapedFns(out);
  // Invalidates (never rewrites) legacy executable/binding constructs.
  if (/expression|behavior|-moz-binding|javascript/i.test(out)) out = out.replace(/expression\s*\(/gi, 'x-expr(').replace(/(^|[;{\s])behavior\s*:/gi, '$1x-behavior:').replace(/-moz-binding/gi, 'x-binding').replace(/javascript\s*:/gi, 'x-js:');
  if (/@import/i.test(out)) {
    const atImport = /@import(?![a-z0-9_-]|\\)/iy, parts = [];
    let from = 0, braceDepth = 0;
    for (let i = 0; i < out.length; i++) {
      const c = out[i];
      if (c === '\\') { i++; continue; }
      if (c === '"' || c === "'") { for (i++; i < out.length && out[i] !== c && out[i] !== '\n'; i++) if (out[i] === '\\') i++; continue; }
      if (c === '/' && out[i + 1] === '*') { const end = out.indexOf('*/', i + 2); i = end < 0 ? out.length : end + 1; continue; }
      if (c === '{') { braceDepth++; continue; }
      if (c === '}') { braceDepth = Math.max(0, braceDepth - 1); continue; }
      if (c === '@' && braceDepth === 0) {
        atImport.lastIndex = i;
        if (!atImport.test(out)) continue;
        let j = i + 7, parens = 0, closed = false;
        for (; j < out.length; j++) {
          const ch = out[j];
          if (ch === '\\') { j++; continue; }
          if (ch === '"' || ch === "'") { for (j++; j < out.length && out[j] !== ch && out[j] !== '\n'; j++) if (out[j] === '\\') j++; continue; }
          if (ch === '/' && out[j + 1] === '*') { const end = out.indexOf('*/', j + 2); j = end < 0 ? out.length : end + 1; continue; }
          if (ch === '(') parens++;
          else if (ch === ')') parens = Math.max(0, parens - 1);
          else if (parens === 0 && ch === ';') { closed = true; break; }
          else if (parens === 0 && (ch === '{' || ch === '}')) break;
        }
        if (closed) { parts.push(out.slice(from, i)); from = j + 1; i = j; }
      }
    }
    parts.push(out.slice(from));
    out = parts.join('');
  }
  // Residual spellings the rewrites cannot parse (an unterminated url( inside a
  // string, a bare @import) are neutralized; the client refuses any that remain.
  if (/url\s*\(|@import/i.test(out)) out = out.replace(new RegExp(`url(\\s*)\\((?!"(?:mr:r[0-9]{1,9}|#${MIRROR2_FRAGMENT_BODY}*)"\\))`, 'giu'), 'urlx$1(').replace(/@import/gi, '@x-import');
  return out;
}

// The sanitizer is passed in: the isolated world has no module scope.
export function installMirror2(sanitizeMirrorCss, fontRequirements = nativeFontRequirements, absentFonts = nativeAbsentFonts, densityMediaBlocks = () => [], effectiveMask = s => Boolean((s.maskImage && s.maskImage !== 'none') || (s.webkitMaskImage && s.webkitMaskImage !== 'none'))) {
  if (globalThis.__charioxMirror2) return true;
  // One independent observer per subscription (viewer): its own ids, mutation
  // journal and listeners, so one viewer's snapshot never resets another's.
  // Least recently used first; over the bound (twice the service's subscriptions:
  // only leaked instances) the oldest goes, and its subscription resyncs.
  const instances = new Map();
  // Vault fill targets by node, shared by every viewer's instance: { token (value hash and fill revision), hash,
  // state }. 'pending' until the field first holds the fill (registered before the insertion: masked), 'filled'
  // while it holds it, 'retired' once it no longer does (an edit): a plain field until a refill (new revision).
  const fills = new WeakMap();
  // F5: the @font-face rules of the faces the page made by script (browser-page-fonts.mjs), set by the kernel with the serial
  // of that state; every instance adds them to the top document as its last adopted sheet.
  let scriptFonts = { serial: 0, css: '', lossyVersion: 0 };
  globalThis.__charioxMirror2 = Object.freeze({
    get: id => {
      let instance = instances.get(id);
      if (instance) instances.delete(id);
      else { if (instances.size >= 16) { const [oldest, old] = instances.entries().next().value; old.dispose(); instances.delete(oldest); } instance = create(id); }
      instances.set(id, instance);
      return instance;
    },
    drop: id => { instances.get(id)?.dispose(); instances.delete(id); return true; },
    // CDP CSS events (kernel-browser-mirror2-css.mjs): a changed sheet's owner node, 'adopted' or 'imports'.
    sheetChanged: owner => { for (const instance of instances.values()) instance.sheetChanged(owner); return true; },
    scriptFonts: (serial, css, lossyVersion = 0) => {
      if (serial <= scriptFonts.serial) return true;
      const lossyChanged = lossyVersion !== scriptFonts.lossyVersion;
      scriptFonts = { serial, css, lossyVersion };
      for (const instance of instances.values()) instance.sheetChanged(lossyChanged ? 'lossy' : 'adopted');
      return true;
    },
  });
  return true;
  // SHA-256 hex of a string's UTF-8 bytes (synchronous: the drain is; crypto.subtle needs a secure context).
  function sha256(text) {
    const prime = n => { for (let d = 2; d * d <= n; d++) if (n % d === 0) return false; return true; }, primes = [];
    for (let n = 2; primes.length < 64; n++) if (prime(n)) primes.push(n);
    const K = primes.map(p => Math.floor((Math.cbrt(p) % 1) * 2 ** 32) | 0), H = primes.slice(0, 8).map(p => Math.floor((Math.sqrt(p) % 1) * 2 ** 32) | 0);
    const bytes = new TextEncoder().encode(text), total = Math.ceil((bytes.length + 9) / 64) * 64, data = new Uint8Array(total), view = new DataView(data.buffer), w = new Int32Array(64);
    data.set(bytes); data[bytes.length] = 0x80; view.setUint32(total - 8, Math.floor(bytes.length / 0x20000000)); view.setUint32(total - 4, bytes.length * 8);
    const rotr = (x, n) => x >>> n | x << (32 - n);
    for (let at = 0; at < total; at += 64) {
      for (let i = 0; i < 64; i++) w[i] = i < 16 ? view.getInt32(at + i * 4) : (rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ w[i - 2] >>> 10) + w[i - 7] + (rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ w[i - 15] >>> 3) + w[i - 16] | 0;
      let [a, b, c, d, e, f, g, h] = H;
      for (let i = 0; i < 64; i++) {
        const t1 = h + (rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)) + (e & f ^ ~e & g) + K[i] + w[i] | 0, t2 = (rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)) + (a & b ^ a & c ^ b & c) | 0;
        h = g; g = f; f = e; e = d + t1 | 0; d = c; c = b; b = a; a = t1 + t2 | 0;
      }
      [a, b, c, d, e, f, g, h].forEach((x, i) => { H[i] = H[i] + x | 0; });
    }
    return H.map(x => (x >>> 0).toString(16).padStart(8, '0')).join('');
  }
  function create(streamId) {
    const HTML = 'http://www.w3.org/1999/xhtml', SVG = 'http://www.w3.org/2000/svg', MATH = 'http://www.w3.org/1998/Math/MathML';
    // MP-08/MP-10/MP-11 M2: document bounds are distinct from per-task/packet
    // bounds. A public spec has >337k elements; no single CDP reply contains it.
    const NODE_BUDGET = 900000, BYTE_BUDGET = 64 * 1024 * 1024, CSS_BUDGET = 16 * 1024 * 1024, HEAD_BYTES = 2 * 1024 * 1024, RESOURCE_BUDGET = 4096, DEPTH = 512;
    const DROP = new Set('script noscript template meta base title param track'.split(' '));
    const OPAQUE = new Set('canvas video audio object embed applet frame frameset portal fencedframe'.split(' '));
    // Built-in elements that accept attachShadow(); custom elements are told apart by their tag.
    const SHADOW_HOSTS = new Set('article aside blockquote body div footer h1 h2 h3 h4 h5 h6 header main nav p section span'.split(' '));
    const SVG_TAGS = new Set('svg g path circle ellipse rect line polyline polygon text tspan textPath use defs symbol clipPath mask marker pattern linearGradient radialGradient stop title desc a image switch view filter feBlend feColorMatrix feComponentTransfer feComposite feConvolveMatrix feDiffuseLighting feDisplacementMap feDistantLight feDropShadow feFlood feFuncA feFuncB feFuncG feFuncR feGaussianBlur feMerge feMergeNode feMorphology feOffset fePointLight feSpecularLighting feSpotLight feTile feTurbulence style'.split(' '));
    const MATH_TAGS = new Set('math mi mo mn ms mtext mrow mfrac msqrt mroot msub msup msubsup munder mover munderover mtable mtr mtd mspace mstyle mpadded mphantom menclose semantics annotation merror'.split(' '));
    const DENY_ATTR = new Set('src srcset href xlink:href action formaction srcdoc ping data codebase nonce integrity poster background lowsrc dynsrc manifest autofocus target download http-equiv is sizes imagesrcset imagesizes chariox-target chariox-undefined chariox-href chariox-src chariox-density chariox-intrinsic chariox-sizes chariox-wheel chariox-password chariox-fullscreen'.split(' '));
    // Attribute denylist (audit 2026-10-10): every other attribute travels. Names the UA renders or
    // exposes keep values up to 64 KB; any other value up to 1 KB. Credential-like names never travel.
    const RENDERED = new Set('class id style title lang dir hidden tabindex role alt for placeholder width height colspan rowspan span type value checked selected disabled readonly multiple open start reversed size rows cols wrap label popover inert contenteditable slot part exportparts href align valign bgcolor border cellpadding cellspacing color face nowrap hspace vspace clear noshade frame rules text link vlink alink compact abbr scope summary datetime cite min max low high optimum media headers'.split(' '));
    const INPUT_TYPES = new Set('text search email url number tel checkbox radio range button submit reset date time datetime-local month week color hidden file image'.split(' '));
    const denied = lower => DENY_ATTR.has(lower) || lower.startsWith('on') || !RENDERED.has(lower) && !lower.startsWith('aria-') && /csrf|xsrf|token|nonce|secret|passw/.test(lower);
    const fragReq = new RegExp(`^#${MIRROR2_FRAGMENT_BODY}+$`, 'u');
    const fragOpt = new RegExp(`^#${MIRROR2_FRAGMENT_BODY}*$`, 'u');
    const attrFragUrl = new RegExp(`^\\s*url\\(\\s*(?:"(#${MIRROR2_FRAGMENT_BODY}+)"|'(#${MIRROR2_FRAGMENT_BODY}+)'|(#${MIRROR2_FRAGMENT_BODY}+))\\s*\\)\\s*$`, 'u');
    const isFragment = (value, allowEmpty = false) => typeof value === 'string' && !/javascript:/i.test(value) && (allowEmpty ? fragOpt : fragReq).test(value);
    const isAttrFragmentUrl = value => typeof value === 'string' && !/javascript:/i.test(value) && attrFragUrl.test(value);
    // Owner rule (MP-11, 2026-10-09/11): mask only the fields the kernel filled from the Vault, only while
    // they are plain text fields (a password field shows dots; its value never leaves) and only while they
    // hold the fill (fills). No page-text, attribute or CSS value scanning.
    let serial = 0, targets = new Set(), records = [], overflow = false, revision = 0;
    let ids = new WeakMap();
    let nodes = new Map(), parentOf = new Map();
    const kids = new Map(), kindOf = new Map(), resOf = new Map();
    // Row 1870: a snapshot gives every element a new id. What the ids of the last copies named stays known as long as an
    // input kept for a page that is being left may wait (60 s).
    let copyNumber = Math.floor(Math.random() * 1e9), copiesTimer = 0; const copies = [];
    const keepCopy = () => {
      if (nodes.size) copies.push({ copyNumber, nodes, parentOf });
      if (copies.length > 2) copies.shift();
      clearTimeout(copiesTimer); copiesTimer = setTimeout(() => { copies.length = 0; }, 65_000);
      nodes = new Map(); parentOf = new Map(); copyNumber++;
    };
    const styleNodes = new Map(), roots = new Map(), pendingHosts = new Map(), foreign = new Set(), shapes = new Map();
    const checkedClosed = new WeakMap(), closedTodo = new Set();
    const opaque = new Set(); // ids of opaque regions (tiles, foreign frames): none means the kernel has nothing to place
    // Protocol 503: each same-origin frame document's fragment (its `:target`) as last sent; the top document's is a header.
    // The HTML document mode, on snapshots only; limited-quirks (CSS1Compat) is told apart by its doctype, as the parser chose it.
    const documentMode = (doc = document) => doc.compatMode === 'BackCompat' ? 'quirks'
      : /^-\/\/W3C\/\/DTD XHTML 1\.0 (Frameset|Transitional)\/\//i.test(doc.doctype?.publicId ?? '')
        || !!doc.doctype?.systemId && /^-\/\/W3C\/\/DTD HTML 4\.01 (Frameset|Transitional)\/\//i.test(doc.doctype.publicId) ? 'limited-quirks' : 'no-quirks';
    const fragments = new Map(), fragmentOf = doc => { const hash = doc.location?.hash ?? ''; return hash.length > 1 ? hash.slice(1, 2049) : null; };
    // Hosts of closed shadow roots (found by the kernel's trusted DOMSnapshot pass):
    // this world cannot read their content, so they are opaque regions.
    const closedHosts = new WeakSet();
    // Each closed host's root, handed over by the kernel: only its geometry is read, for the region's still.
    const closedRoots = new WeakMap();
    // Resource keys by URL (and kind: an SVG sprite's bytes are its sanitized symbols, not the image), least
    // recently used first: over the budget the oldest mapping goes (a later use gets a new key). Keys are never
    // reused within a document, below the frame key slot.
    const urlKeys = new Map(), usedKeys = new Set(), cssKeys = new Set(); let snapshotted = false;
    let selectedDoc = null; // the document whose selection changed last
    const tileDeferredSince = new Map();
    let tileTimer = 0, focusCheckTimer = 0, clickFocusTimer = 0, scrollCheckTimer = 0, gutterTimer = 0, guttersDue = false, lastFocusedNode = null, lastFocusVisible = false, lastSelection = null, cachedScroll = [scrollX, scrollY];
    let newResources = [], pendingSheets = [], adoptedDirty = false, lastFormCheck = 0, formCursor = 0, lastStateCheck = 0, stateCursor = 0, lastHostCheck = 0, hostIterator = null, lastClosedCheck = 0, observerBornAt = performance.now(), pressedAt = -Infinity, clickedAt = -Infinity, lastInputAt = -Infinity;
    // Decision G (Row 1319): a pointer press holds focus/selection briefly (12 ms) while the button is down,
    // and a completed click holds a focus-only packet for one frame + timer margin (50 ms max) so an overlay
    // rendered a frame later (e.g. GitHub ref picker) travels with the click's focus in one packet.
    const PRESS_HOLD_MS = 12, CLICK_HOLD_MS = 50;
    const clickHoldMs = () => Math.max(0, Math.ceil(Math.max(pressedAt + PRESS_HOLD_MS, clickedAt + CLICK_HOLD_MS) - performance.now()));
    // `sheets`: the style element or its load changed; `cssom`: CDP reported a rule edit, or a non-reloading link attribute changed.
    const dirty = { children: new Set(), attrs: new Map(), text: new Set(), form: new Set(), state: new Set(), scroll: new Set(), replace: new Set(), sheets: new Set(), cssom: new Set(), frames: new Set(), masks: new Set() };
    let frameWakeRaf = 0, frameWakeTimer = 0, frameWakePost = 0;
    const frameCoalescing = () => Boolean(frameWakeRaf || frameWakeTimer || frameWakePost);
    const cancelFrameWake = () => {
      if (frameWakeRaf) { if (typeof cancelAnimationFrame === 'function') cancelAnimationFrame(frameWakeRaf); frameWakeRaf = 0; }
      if (frameWakeTimer) { clearTimeout(frameWakeTimer); frameWakeTimer = 0; }
      if (frameWakePost) { clearTimeout(frameWakePost); frameWakePost = 0; }
    };
    let waiters = [], pushTimer = 0, lastInteractiveAt = -Infinity, turn = 0; // `turn`: reads and pushes of this copy's changes, in order
    const wakeWaiters = () => {
      const list = waiters; waiters = [];
      for (const resolve of list) resolve(true);
      if (!list.length && snapshotted && typeof globalThis.__charioxMirror2Push === 'function' && performance.now() - lastInteractiveAt < 5000 && !pushTimer) {
        pushTimer = setTimeout(() => {
          pushTimer = 0;
          if (waiters.length || !snapshotted || !changed(true)) return;
          const notifyResync = () => {
            overflow = true;
            try { globalThis.__charioxMirror2Push(JSON.stringify({ id: String(streamId), copy: copyNumber, resync: true })); } catch {}
          };
          try {
            const delta = drain(true);
            if (delta.resync) { notifyResync(); return; }
            const payload = JSON.stringify({ id: String(streamId), copy: copyNumber, delta });
            if (payload.length <= 262_144) globalThis.__charioxMirror2Push(payload);
            else notifyResync();
          } catch {
            notifyResync();
          }
        }, 25);
      }
    };
    const wake = () => { cancelFrameWake(); wakeWaiters(); };
    // Coalesce non-input DOM mutations to after the animation frame's callbacks so frameworks that
    // flush CSS-in-JS asynchronously after committing DOM (e.g. Aphrodite asap/rAF) ship DOM + styles
    // in one packet as Chrome paints them, without adding latency to user input echoes.
    const wakeFrame = () => {
      if (typeof requestAnimationFrame !== 'function' || document.hidden) { wake(); return; }
      if (frameWakeRaf || frameWakeTimer || frameWakePost) return;
      const fire = () => { wake(); };
      frameWakeRaf = requestAnimationFrame(() => {
        frameWakeRaf = 0;
        if (!frameWakePost) frameWakePost = setTimeout(fire, 0);
      });
      frameWakeTimer = setTimeout(fire, 24);
    };
    const INTERACTIVE_BOX_TAGS = new Set(['input', 'textarea', 'select', 'button', 'a', 'label', 'summary', 'option', 'video', 'canvas']);
    const INTERACTIVE_BOX_ROLES = /^(?:button|checkbox|radio|textbox|combobox|searchbox|link|menuitem|option|switch|tab|slider|spinbutton)$/i;
    const isInteractiveBox = node => {
      if (!node || node.nodeType !== 1 || !node.isConnected || secretElement(node) || insideMask(node)) return false;
      if (INTERACTIVE_BOX_TAGS.has(node.localName) || node.isContentEditable || typeof node.onclick === 'function') return true;
      const role = node.getAttribute?.('role');
      if (role && INTERACTIVE_BOX_ROLES.test(role)) return true;
      const ti = node.getAttribute?.('tabindex');
      return ti !== null && ti !== '' && ti !== '-1';
    };
    const isScrollBox = node => {
      if (!node || node.nodeType !== 1 || !node.isConnected || secretElement(node) || insideMask(node)) return false;
      return node === document.documentElement || node === document.body || node.scrollHeight > node.clientHeight + 1 || node.scrollWidth > node.clientWidth + 1;
    };
    const collectBoxes = idList => {
      const out = {};
      let count = 0;
      const sx = scrollX, sy = scrollY;
      for (const nodeId of idList) {
        if (count >= 1024) break;
        const node = nodes.get(nodeId);
        if (!node || kindOf.get(nodeId) === 'mask') continue;
        const interactive = isInteractiveBox(node);
        const scrollOnly = !interactive && isScrollBox(node);
        if (!interactive && !scrollOnly) continue;
        const [bx, by, w, h] = topBox(node);
        if (!(w > 0 && h > 0)) continue;
        // 4-tuple: interactive control box; 5-tuple (trailing 1): scroll-only container box.
        out[nodeId] = scrollOnly
          ? [Math.round((bx + sx) * 10) / 10, Math.round((by + sy) * 10) / 10, Math.round(w * 10) / 10, Math.round(h * 10) / 10, 1]
          : [Math.round((bx + sx) * 10) / 10, Math.round((by + sy) * 10) / 10, Math.round(w * 10) / 10, Math.round(h * 10) / 10];
        count++;
      }
      return count ? out : undefined;
    };
    // While a snapshot continues, a record about a node it has not reached is moot (the walk reads that node
    // live) unless a protected box or a style element holds it; consecutive child-list changes of one parent are
    // one change. A parsing document (WHATWG, 15.8 MB) otherwise overflows and restarts its whole snapshot.
    const isStylesheetLink = node => node?.nodeType === 1 && node.namespaceURI === HTML && node.localName === 'link' && /(^|\s)stylesheet(\s|$)/i.test(node.rel) && !/(^|\s)alternate(\s|$)/i.test(node.rel);
    const moot = record => {
      if (!continuation || record.target.parentNode?.localName === 'style') return false;
      if (record.type === 'attributes' && record.attributeName === 'rel' && isStylesheetLink(record.target)) return false;
      for (let n = record.target, depth = 0; n && depth < DEPTH; depth++) { const id = mirrored(n); if (id) return n !== record.target && !['mask', 'tile'].includes(kindOf.get(id)); n = n.parentNode ?? n.host; }
      return true;
    };
    // The families a document's stacks name only settle with the document: a class/style/lang/face change or inserted
    // content marks the scan stale, and the next drain after a short settle sweeps again (never per keystroke or click).
    let stacksDirty = false, stacksScannedAt = -Infinity, stacksMarkedAt = -Infinity, stacksTimer = 0;
    const stacksDue = () => stacksDirty && performance.now() - stacksScannedAt >= 400 && performance.now() - stacksMarkedAt >= 400;
    const armStacks = () => { stacksTimer ||= setTimeout(() => { stacksTimer = 0; if (!stacksDirty) return; if (stacksDue()) { if (scanStacks()) wake(); } else armStacks(); }, 400); };
    const observer = new MutationObserver(list => {
      revision++;
      if (continuation && list.length) continuation.invalidateRank?.();
      if (list.some(record => record.type === 'attributes' ? (['class', 'style', 'lang', 'face'].includes(record.attributeName) || record.attributeName === 'rel' && isStylesheetLink(record.target)) : record.type === 'childList' && record.addedNodes.length)) {
        stacksDirty = true; stacksMarkedAt = performance.now(); armStacks();
      }
      for (const record of list) {
        const last = records.at(-1);
        if (record.type === 'childList' && last?.type === 'childList' && last.target === record.target || moot(record)) continue;
        if (records.length >= 100000) { overflow = true; break; }
        records.push(record);
      }
      if (overflow || performance.now() - lastInputAt < 250) wake();
      else wakeFrame();
    });
    const idOf = node => { let id = ids.get(node); if (!id) { if (serial >= 999999) throw new Error('mirror2:node_budget'); id = `n${++serial}`; ids.set(node, id); } return id; };
    const mirrored = node => { const id = ids.get(node); return id && nodes.get(id) === node ? id : null; };
    const resource = (raw, base, kind) => {
      let url; try { url = new URL(raw, base); } catch { return null; }
      if (!['http:', 'https:', 'data:'].includes(url.protocol) || url.href.length > 4 * 1024 * 1024) return null;
      if (url.protocol === 'data:' && !/^data:(image\/(png|apng|jpeg|jpg|pjpeg|gif|webp|avif|svg\+xml|bmp|x-icon|vnd\.microsoft\.icon)|font\/|application\/(font|x-font)|application\/octet-stream)/i.test(url.href)) return null;
      const slot = kind === 'sprite' ? `sprite:${url.href}` : url.href;
      const known = urlKeys.get(slot); if (known) { urlKeys.delete(slot); urlKeys.set(slot, known); return known.key; }
      if (usedKeys.size >= 999999) return null;
      if (urlKeys.size >= RESOURCE_BUDGET) { const oldest = urlKeys.keys().next().value, evicted = urlKeys.get(oldest); urlKeys.delete(oldest); if (evicted) cssKeys.delete(evicted.key); }
      // A URL's key derives from the URL (r1..r999999; frames rebase by slot), so a sheet that names the same
      // resources is the same text in every document of a site and the viewer's retained copy serves it.
      let number = 2166136261; for (let i = 0; i < slot.length; i++) number = Math.imul(number ^ slot.charCodeAt(i), 16777619);
      number = (number >>> 0) % 999999 + 1;
      while (usedKeys.has(`r${number}`)) number = number % 999999 + 1;
      const key = `r${number}`; usedKeys.add(key); urlKeys.set(slot, { key, kind, url: url.href }); newResources.push({ key, url: url.href, kind }); return key;
    };
    // CSS-referenced images (stylesheets and inline styles) cannot be deferred just because a
    // hidden or off-screen <img> preloads the same URL.
    const fontFaceDescriptors = new Map();
    const normalizeFontRange = value => value.replace(/^(\S+)\s+\1$/, '$1');
    const normalizeFontWeight = value => {
      const v = normalizeFontRange(String(value || '').trim().toLowerCase().replace(/\s+/g, ' '));
      if (!v || v === 'normal') return '400';
      if (v === 'bold') return '700';
      return v;
    };
    const normalizeFontStretch = value => {
      const v = normalizeFontRange(String(value || '').trim().toLowerCase().replace(/\s+/g, ' '));
      return !v || v === 'normal' ? '100%' : v;
    };
    const normalizeUnicodeRange = value => String(value || 'U+0-10FFFF').replace(/\s+/g, '').toUpperCase().replace(/(U\+|-)(?:0+(?=[0-9A-F]))/g, '$1');
    const fontFaceKey = face => JSON.stringify([
      String(face.family || '').replace(/^(['"])(.*)\1$/, '$2').trim().toLowerCase(),
      normalizeFontRange(String(face.style || '').trim().toLowerCase().replace(/\s+/g, ' ')) || 'normal',
      normalizeFontWeight(face.weight),
      normalizeFontStretch(face.stretch),
      normalizeUnicodeRange(face.unicodeRange),
    ]);
    const cssResource = (raw, base, kind, face = null) => {
      const key = resource(raw, base, kind);
      if (key && kind !== 'font') cssKeys.add(key);
      if (key && kind === 'font' && face && typeof face === 'object') {
        let set = fontFaceDescriptors.get(key);
        if (!set) fontFaceDescriptors.set(key, set = new Set());
        set.add(fontFaceKey(face));
      }
      return key;
    };
    // With `clean`, each sheet's own rules are sanitized against that sheet's base
    // (an imported sheet's url() is relative to the imported sheet).
    // An element's own href or src value travels (as `chariox-href`, `chariox-src`) only once a sheet of this document
    // selects on it: the sanitizer's rewrite shows that, once per sheet it cleans. The elements sent before then re-mark
    // as changes of that value at the next drain (a sheet can turn up in the middle of one, which ends by clearing what is dirty).
    const valueNames = new Set();
    let valueStale = [];
    const valuesSelected = names => {
      for (const name of names) if (!valueNames.has(name)) {
        valueNames.add(name);
        for (const node of nodes.values()) if (node.nodeType === 1 && node.hasAttribute(name)) valueStale.push([node, name === 'href' ? 'href' : 'chariox-src']);
        if (valueStale.length) wake();
      }
    };
    const sheetCss = (text, base, doc, scope = doc) => {
      const out = loadViewerOptions(sanitizeMirrorCss(text, base, cssResource), doc, scope);
      valuesSelected(['href', 'src'].filter(name => new RegExp(`\\[\\s*chariox-${name}\\s*[~|^$*]?=`, 'i').test(out)));
      return out;
    };
    // A cross-origin sheet the kernel sanitized itself (the same sanitizeMirrorCss, on its cached copy): each part's url()
    // occurrences register here in the sanitizer's own order, so the keys, this registry and its side effects are those of
    // sheetCss. Only the occurrences, the part's image-set() text (occurrence numbers `mr:r<n>`) and its href/src selectors come in.
    const sheetKeys = parts => parts.map(({ urls, imageSets, densityMedia, values }) => {
      const keys = urls.map(([value, base, kind, face]) => cssResource(String(value), String(base), String(kind), face && typeof face === 'object' ? face : null));
      const remap = text => String(text).replace(/url\("mr:r(\d+)"\)/g, (_, n) => keys[n - 1] ? `url("mr:${keys[n - 1]}")` : 'none');
      if (imageSets) loadViewerOptions(remap(imageSets), document);
      if (densityMedia) loadViewerOptions(remap(densityMedia), document);
      valuesSelected(values.filter(name => name === 'href' || name === 'src'));
      return keys;
    });
    const markValuesStale = () => {
      for (const [node, name] of valueStale) if (mirrored(node)) { if (!dirty.attrs.has(node)) dirty.attrs.set(node, new Set()); dirty.attrs.get(node).add(name); }
      valueStale = [];
    };
    // A sheet of another site that was read with CORS still loads its imports without: their rules cannot be read here.
    const unreadableImport = rule => { try { void rule.styleSheet.cssRules; return false; } catch { return true; } };
    const sheetText = (sheet, base, depth = 0, clean = null, keep = null, { rejectLossy = false, rejectUnread = false } = {}) => {
      let out = '', chunk = '';
      const flush = () => { out += clean && chunk ? clean(chunk, base) : chunk; chunk = ''; };
      for (const rule of sheet.cssRules) {
        if (rule.type === 3) { // @import: inline the imported sheet when readable, under its layer and conditions.
          if (depth < 8 && rule.styleSheet) {
            const unread = unreadableImport(rule); if (unread && rejectUnread) throw new Error('unreadable import');
            let inner = unread ? '' : sheetText(rule.styleSheet, rule.styleSheet.href ?? base, depth + 1, clean, keep, { rejectUnread });
            const media = rule.media?.mediaText, layer = rule.layerName, supports = rule.supportsText;
            if (media) inner = `@media ${media}{${inner}}`;
            if (supports) inner = `@supports (${supports}){${inner}}`;
            if (layer !== null && layer !== undefined) inner = `@layer ${layer}{${inner}}`; // '' is an anonymous layer
            flush(); out += `${inner}\n`;
          }
          continue;
        }
        const serialized = keep ? pruned(rule, keep) : rule.cssText + '\n';
        if (rejectLossy && LOSSY.test(serialized)) throw new Error('lossy CSSOM serialization');
        chunk += serialized;
      }
      flush();
      return out;
    };
    // GATE-bytes: a first paint carries only the style rules some node under the sheet's root matches now
    // (state pseudo-classes and pseudo-elements ignored; an unparseable selector is kept); every other rule
    // (@font-face, @keyframes, ...) stays. The kernel asks for the full text once the page is quiet.
    // Match backslash escapes first so escaped class names (e.g. `.hover\:bg-sky-500`, `.before\:absolute`)
    // and quoted values are preserved verbatim while unescaped dynamic pseudo-classes/pseudo-elements are stripped.
    const DYNAMIC = /\\[\s\S]|"(?:\\[\s\S]|[^"\\])*"|'(?:\\[\s\S]|[^'\\])*'|(::?(?:before|after|marker|placeholder|selection|first-line|first-letter|backdrop|file-selector-button|-webkit-[\w-]+|-moz-[\w-]+)(?![\w-])|:(?:hover|active|focus-visible|focus-within|focus|visited|target|fullscreen)(?![\w-]))/gi;
    const stripDynamic = selector => selector.replace(DYNAMIC, (match, dynamic) => (dynamic ? '' : match));
    const skipCssEscape = (text, i) => {
      if (/[0-9a-fA-F]/.test(text[i + 1] ?? '')) {
        let end = i + 1, count = 0;
        while (count < 6 && /[0-9a-fA-F]/.test(text[end] ?? '')) { end++; count++; }
        if (/[ \t\r\n\f]/.test(text[end] ?? '')) end++;
        return end - 1;
      }
      return Math.min(text.length - 1, i + 1);
    };
    // Top-level pieces of a selector, split where `at` says (commas, or combinators for the rightmost compound).
    const split = (text, at) => {
      const out = []; let depth = 0, start = 0, quote = '';
      for (let i = 0; i < text.length; i++) {
        const c = text[i];
        if (c === '\\') { i = skipCssEscape(text, i); continue; }
        if (quote) { if (c === quote) quote = ''; continue; }
        if (c === '"' || c === "'") { quote = c; continue; }
        if (c === '(' || c === '[') depth++;
        else if (c === ')' || c === ']') depth = Math.max(0, depth - 1);
        else if (!depth && at(c)) { out.push(text.slice(start, i)); start = i + 1; }
      }
      out.push(text.slice(start)); return out;
    };
    const IDENT = /(?:[\w-]|[^\x00-\x7f]|\\[\s\S])+/y;
    // The document's classes, ids and tags (per root, until the next mutation) reject most unused selectors
    // without a query: a member whose rightmost compound names one the document lacks cannot match. The index also
    // lists the elements per class, id and tag, so a member is checked against the few elements its rightmost compound
    // names instead of a whole-document query per selector (most of a large sheet's pruning time).
    let usedIndex = null;
    const usedBy = root => {
      if (usedIndex?.root !== root || usedIndex.revision !== revision) {
        const classes = new Map(), ids = new Map(), tags = new Map();
        const add = (map, key, element) => { const list = map.get(key); if (list) list.push(element); else map.set(key, [element]); };
        for (const element of root.querySelectorAll('*')) { add(tags, element.localName.toLowerCase(), element); if (element.id) add(ids, element.id, element); for (const name of element.classList) add(classes, name, element); }
        usedIndex = { root, revision, classes, ids, tags, cache: new Map() };
      }
      const { classes, ids, tags, cache } = usedIndex;
      // The shortest element list the member's rightmost compound names, [] when the document lacks one of its names,
      // or null when only a query can tell (hex-escaped or namespaced names, quirks mode, no tag, class or id).
      const candidates = member => {
        const last = split(member, c => /\s/.test(c) || c === '>' || c === '+' || c === '~').at(-1);
        if (!last || /\\[0-9a-fA-F]|\|/.test(last) || (root.ownerDocument ?? root).compatMode === 'BackCompat') return null;
        let flat = '', depth = 0, quote = '';
        for (let i = 0; i < last.length; i++) {
          const c = last[i];
          if (c === '\\') { if (!depth) flat += last.slice(i, i + 2); i++; continue; }
          if (quote) { if (c === quote) quote = ''; continue; }
          if (c === '"' || c === "'") { quote = c; continue; }
          if (c === '(' || c === '[') depth++;
          else if (c === ')' || c === ']') depth = Math.max(0, depth - 1);
          else if (!depth) flat += c;
        }
        if (depth || quote) return null;
        const name = token => token.replace(/\\([\s\S])/g, '$1');
        let best = null, pos = 0;
        const narrow = list => { if (!list) return false; if (!best || list.length < best.length) best = list; return true; };
        if (pos < flat.length && !'.#:*'.includes(flat[pos])) {
          IDENT.lastIndex = 0;
          const tag = IDENT.exec(flat)?.[0];
          if (!tag) return null;
          if (!narrow(tags.get(name(tag).toLowerCase()))) return [];
          pos = IDENT.lastIndex;
        }
        while (pos < flat.length) {
          const ch = flat[pos];
          if (ch === '.' || ch === '#') {
            IDENT.lastIndex = ++pos;
            const token = IDENT.exec(flat)?.[0];
            if (!token) return null;
            if (!narrow((ch === '.' ? classes : ids).get(name(token)))) return [];
            pos = IDENT.lastIndex;
          } else if (ch === ':') {
            while (flat[pos] === ':') pos++;
            IDENT.lastIndex = pos;
            if (IDENT.exec(flat)) pos = IDENT.lastIndex;
          } else if (ch === '*') {
            pos++;
          } else {
            return null;
          }
        }
        return best;
      };
      // `:scope` and pseudo-elements mean something else to Element.matches than to a document query. A long list
      // (a common tag or class) is cheaper to check in one native query than element by element.
      const used = member => {
        const list = /:scope|::/.test(member) ? null : candidates(member);
        return list === null || list.length > 64 ? root.querySelector(member) !== null : list.some(element => element.isConnected && element.matches(member));
      };
      const matches = selector => {
        // A cross-origin sheet is pruned after the sanitizer: its href values and `:target` read as the page wrote them.
        const plain = stripDynamic(selector.replace(/\[(\s*)chariox-(href|src)(?=\s*[~|^$*]?=)/gi, '[$1$2').replace(/\[chariox-(?:target|fullscreen)\]/g, ''));
        if (!plain.trim() || /(^|,)\s*(,|$)/.test(plain)) return true;
        try { return split(plain, c => c === ',').some(member => used(member.trim())); } catch { return true; }
      };
      return selector => { let used = cache.get(selector); if (used === undefined) cache.set(selector, used = matches(selector)); return used; };
    };
    const replaceUnquotedAmp = (text, replacement) => {
      let out = '', segStart = 0, hit = false;
      for (let i = 0; i < text.length; i++) {
        const c = text[i];
        if (c === '\\') { i++; continue; }
        if (c === '"' || c === "'") { for (i++; i < text.length && text[i] !== c; i++) if (text[i] === '\\') i++; continue; }
        if (c === '&') { hit = true; out += text.slice(segStart, i) + replacement; segStart = i + 1; }
      }
      return hit ? out + text.slice(segStart) : null;
    };
    const resolveNestedSelector = (parent, child) => split(child, c => c === ',').map(raw => {
      const part = raw.trim();
      if (!part) return '';
      const replaced = replaceUnquotedAmp(part, `:is(${parent})`);
      return replaced ?? `:is(${parent}) ${part}`;
    }).filter(Boolean).join(', ');
    const hasMatchedNested = (rules, parent, keep) => {
      for (const child of rules) {
        if (child instanceof CSSStyleRule) {
          const resolved = resolveNestedSelector(parent, child.selectorText);
          if (keep(resolved) || (child.cssRules?.length && hasMatchedNested(child.cssRules, resolved, keep))) return true;
        } else if (child instanceof CSSMediaRule || child instanceof CSSSupportsRule || child instanceof CSSContainerRule || child instanceof CSSLayerBlockRule || (typeof CSSStartingStyleRule !== 'undefined' && child instanceof CSSStartingStyleRule)) {
          if (child instanceof CSSLayerBlockRule || hasMatchedNested(child.cssRules, parent, keep)) return true;
        } else if (typeof CSSNestedDeclarations !== 'undefined' && child instanceof CSSNestedDeclarations) {
          continue;
        } else {
          return true;
        }
      }
      return false;
    };
    const pruned = (rule, keep) => {
      if (rule instanceof CSSStyleRule) return keep(rule.selectorText) || (rule.cssRules?.length && hasMatchedNested(rule.cssRules, rule.selectorText, keep)) ? rule.cssText + '\n' : '';
      if (!(rule instanceof CSSMediaRule || rule instanceof CSSSupportsRule || rule instanceof CSSContainerRule || rule instanceof CSSLayerBlockRule)) return rule.cssText + '\n';
      let inner = ''; for (const child of rule.cssRules) inner += pruned(child, keep);
      // A layer block keeps its place in the layer order.
      return inner || rule instanceof CSSLayerBlockRule ? rule.cssText.slice(0, rule.cssText.indexOf('{') + 1) + inner + '}\n' : '';
    };
    // Sheets the viewer retains (digests it advertised for this snapshot): they arrive by reference, never pruned.
    const FIRST_PAINT_SHEET = 32 * 1024, fullSheets = new Map(); let retained = new Set();
    const viewerRetains = text => retained.size > 0 && retained.has(sha256(text).slice(0, 24));
    // A sheet of the top document is pruned against that one document (see usedCss): the kernel reads a repeated link once.
    const topRoot = node => window === window.top && node.getRootNode?.() === document;
    const firstPaintCss = (node, sheet, base, text) => {
      const root = node.getRootNode?.();
      // Only the top document's own sheets: the kernel asks the top world for full sheets, and a shadow
      // root's :host rules cannot be checked by a query.
      if (text.length < FIRST_PAINT_SHEET || window !== window.top || document.readyState === 'loading' || root?.nodeType !== 9 || viewerRetains(text)) return text;
      const used = sheetText(sheet, base, 0, (chunk, at) => sheetCss(chunk, at, node.ownerDocument), usedBy(root));
      return used.length < text.length ? used : text;
    };
    // Chrome serializes a var() shorthand that a later declaration partly overrides as empty longhands; such
    // a linked sheet is read as source text through the kernel instead of through the CSSOM.
    const LOSSY = /[;{]\s*(?!--)[a-z][a-z-]*:\s*;/;
    // A copy that parses to fewer rules than the page's sheet (imports are inlined, unknown namespaces dropped) would
    // render a different page: a linked sheet is then read as source text through the kernel, an inline one is its own text.
    const wholeCopy = (sheet, text) => {
      let own = 0; for (const rule of sheet.cssRules) if (rule.type !== 3 && rule.type !== 10) own++;
      const copy = new CSSStyleSheet(); copy.replaceSync(text); return copy.cssRules.length >= own;
    };
    // The root (document or shadow root) a sheet belongs to: an imported sheet's is its importer's.
    const sheetScope = sheet => { while (sheet.parentStyleSheet) sheet = sheet.parentStyleSheet; return sheet.ownerNode?.getRootNode?.() ?? sheet.ownerNode?.ownerDocument ?? document; };
    const css = (sheet, base) => {
      const scope = sheetScope(sheet), doc = scope.nodeType === 9 ? scope : scope.ownerDocument ?? document;
      const text = sheetText(sheet, base, 0, (chunk, at) => sheetCss(chunk, at, doc, scope), null, { rejectLossy: Boolean(sheet.href), rejectUnread: true });
      if (!LOSSY.test(text) && (viewerRetains(text) || wholeCopy(sheet, text))) return text;
      if (sheet.href) throw new Error('incomplete CSSOM serialization');
      // An inline <style>: its own source text is not lossy.
      const source = sheet.ownerNode?.localName === 'style' && !sheet.ownerNode.sheet?.media?.length ? sheet.ownerNode.textContent : null;
      return source ? sheetCss(source, base, doc, scope) : text;
    };
    // What the kernel reads for a sheet `css` refuses: a linked one by its address, an inline one (it imports a sheet whose
    // rules cannot be read here) from its own text. Null for an inline sheet that is refused for another reason.
    const readByKernel = (sheet, base) => {
      if (sheet.href) return { url: sheet.href };
      if (![...sheet.cssRules].some(rule => rule.type === 3)) return null;
      const own = [...sheet.cssRules].map(rule => rule.cssText).join('\n');
      return { url: base, text: LOSSY.test(own) && sheet.ownerNode?.textContent || own };
    };
    const inlineStyle = (element, base) => { const live = element.style.cssText; return loadViewerOptions(sanitizeMirrorCss(LOSSY.test(live) ? element.getAttribute('style') ?? live : live, base, cssResource), element.ownerDocument); };
    const box = node => { const r = node.getBoundingClientRect(); return [r.x, r.y, r.width, r.height]; };
    // A fixed closed host with no box of its own (Vimeo's consent manager) sits where the document ends, and the viewer's
    // document ends elsewhere. Its content is fixed too, so its region is anchored at the viewport origin on both sides.
    const viewportHost = node => { if (!closedRoots.has(node) || getComputedStyle(node).position !== 'fixed') return false; const r = node.getBoundingClientRect(); return !(r.width > 0 && r.height > 0); };
    const hostBox = node => viewportHost(node) ? [0, 0, 0, 0] : box(node);
    // Layout size (untransformed: the mirrored DOM applies the same transforms); SVG/text boxes use the rendered box.
    const layoutSize = node => node.nodeType === 1 && node.offsetWidth !== undefined ? [node.offsetWidth, node.offsetHeight] : (node.nodeType === 1 ? box(node) : textBox(node)).slice(2);
    // Row 489: a document's body with no box of its own whose closed root paints (Chromium's PDF document: a 0-high body, its
    // viewer iframe absolute in the root) is laid out in the viewer at what it paints: a 0-high tile never gets a region there.
    // Only the body: any other host keeps its layout size (its painted overflow must not push the content after it).
    const tileSize = node => {
      let size = layoutSize(node);
      if (node.nodeType === 1 && node.offsetWidth !== undefined) {
        // offsetWidth rounds CSS pixels: an inward native crop can extend past
        // that smaller mirror surface when the real border box is fractional.
        const style = getComputedStyle(node);
        size = [['width', 'paddingLeft', 'paddingRight', 'borderLeftWidth', 'borderRightWidth'], ['height', 'paddingTop', 'paddingBottom', 'borderTopWidth', 'borderBottomWidth']].map(([axis, ...edges], index) => {
          const value = parseFloat(style[axis]);
          return Number.isFinite(value) ? value + (style.boxSizing === 'border-box' ? 0 : edges.reduce((total, edge) => total + parseFloat(style[edge]), 0)) : size[index];
        });
      }
      if (size[0] > 0 && size[1] > 0 || !closedRoots.has(node) || node !== node.ownerDocument.body) return size;
      const own = box(node), ink = closedInk(node, own);
      return ink && ink[0] === own[0] && ink[1] === own[1] ? [ink[2], ink[3]] : size;
    };
    const textBox = node => { const range = node.ownerDocument.createRange(); range.selectNodeContents(node); const r = range.getBoundingClientRect(); return [r.x, r.y, r.width, r.height]; };
    // Every non-password input counts, as on the pixel path (a filled month/date shows its value too).
    const plainText = node => node.localName === 'input' ? node.type !== 'password' : node.localName === 'textarea' || node.isContentEditable;
    // VAUDIT S3: a captured target may be page text (a revealed key): masked while it shows the value.
    const shownText = node => node.localName !== 'input' && node.localName !== 'textarea' && !node.isContentEditable;
    const secretElement = node => targets.has(node) && (plainText(node) || shownText(node)) && fills.get(node)?.state !== 'retired';
    // A target's fill state follows its value (sampled every drain; input events wake one).
    const verify = node => {
      const fill = fills.get(node); if (!fill?.hash || fill.state === 'retired' || !node.isConnected) return;
      const held = sha256(shownText(node) ? String(node.innerText ?? node.textContent ?? '').trim() : node.isContentEditable ? node.textContent : String(node.value ?? '')) === fill.hash;
      if (held) fill.state = 'filled'; else if (fill.state === 'filled') fill.state = 'retired';
    };
    const listened = new WeakSet(), listening = new AbortController();
    let viewportScrollGen = 0, scrolls = 0;
    const scrollCounts = new WeakMap();
    const recordScrollTarget = target => {
      scrolls++;
      if (!target || typeof target !== 'object') return;
      if (target === window || target === document || target === document.documentElement || target === document.body) {
        viewportScrollGen++;
        return;
      }
      const ownerDoc = target.nodeType === 9 ? target : target.document?.nodeType === 9 ? target.document : target.ownerDocument;
      if (ownerDoc && ownerDoc !== document && (target === ownerDoc || target === ownerDoc.defaultView || target === ownerDoc.documentElement || target === ownerDoc.body)) {
        scrollCounts.set(ownerDoc, (scrollCounts.get(ownerDoc) ?? 0) + 1);
        return;
      }
      scrollCounts.set(target, (scrollCounts.get(target) ?? 0) + 1);
    };
    // Loaded resource URLs: a PerformanceObserver still sees entries once the page's
    // Resource Timing buffer is full (250 by default, or whatever the page set).
    const timed = new Set();
    const timing = new PerformanceObserver(list => { for (const entry of list.getEntries()) { timed.delete(entry.name); timed.add(entry.name); if (timed.size > 20000) timed.delete(timed.values().next().value); } });
    try { timing.observe({ type: 'resource', buffered: true }); } catch {}
    const dispose = () => { cancelFrameWake(); clearTimeout(pushTimer); pushTimer = 0; clearTimeout(copiesTimer); copies.length = 0; continuation?.return(); continuation = null; open.clear(); deferred.clear(); partialOpen.clear(); closedPartials.clear(); viewportComplete = false; progressive = false; clearQuietTimer(); flushRequested = false; quietScreens = 0; observer.disconnect(); timing.disconnect(); listening.abort(); blockingWaitCancel?.(); blockingWaitCancel = null; importWaitCancel?.(); importWaitCancel = null; clearTimeout(stacksTimer); stacksTimer = 0; clearTimeout(gutterTimer); gutterTimer = 0; stacksDirty = false; pendingAbsentRoots.clear(); clearTimeout(tileTimer); clearTimeout(focusCheckTimer); clearTimeout(clickFocusTimer); clickFocusTimer = 0; clearTimeout(scrollCheckTimer); clearTimeout(waapiTimer); waapiTimer = 0; records = []; nodes.clear(); kids.clear(); sentWaapi.clear(); waapiDirty = false; snapshotted = false; wakeWaiters(); return true; };
    const changedForm = control => { dirty.form.add(control); if (control.multiple) for (const option of control.options ?? []) dirty.form.add(option); };
    const watch = (root, rootId) => {
      roots.set(rootId, root);
      if (root !== document && (root.nodeType === 9 || root.nodeType === 11) && collectWaapiRoot(root, waapiByNode, null, true)) armWaapiTimer();
      observer.observe(root, { subtree: true, childList: true, attributes: true, characterData: true });
      // Shadow roots too: scroll, change, reset and load events do not cross their boundary.
      if (!listened.has(root)) {
        listened.add(root);
        if (root.nodeType === 9) for (const type of ['loading', 'loadingdone', 'loadingerror']) root.fonts.addEventListener(type, wake, { signal: listening.signal });
        const listen = (type, fn) => root.addEventListener(type, fn, { capture: true, passive: true, signal: listening.signal });
        if (root.nodeType === 9) {
          listen('readystatechange', () => {
            if (root === document && viewportFirst && !deferral && continuation && !flushRequested && document.readyState !== 'loading') {
              try { const next = viewportScan(); next.walked = true; deferral = next; } catch {}
            }
            wake();
          });
          listen('fullscreenchange', wake);
          listen('webkitfullscreenchange', wake);
        }
        // Row 486: media events do not bubble; the capture listener sees play, pause and end of every mirrored element.
        for (const type of ['playing', 'pause', 'ended', 'emptied']) listen(type, wake);
        // Row 2842: wake once when a near-viewport or visible <video> finishes decoding its first frame.
        listen('loadeddata', event => {
          const target = event?.target;
          if (window === window.top && target?.namespaceURI === HTML && target.localName === 'video' && mirrored(target) && isReadyNearVideo(target)) {
            videoReadyGen++;
            wake();
          }
        });
        listen('scroll', event => { lastInputAt = performance.now(); const target = event.target; if (target === document || target === document.documentElement) { cachedScroll = [scrollX, scrollY]; noteRootScroll(); } recordScrollTarget(target); const scrollTarget = target.nodeType === 9 ? (target === document ? document.documentElement : target) : (target.ownerDocument && target.ownerDocument !== document && target === target.ownerDocument.documentElement ? target.ownerDocument : target); dirty.scroll.add(scrollTarget); wake(); });
        // A fragment navigation moves `:target` (the header, or a frame document's fragment op).
        if (root.nodeType === 9) {
          const bumpRootViewport = () => {
            if (root === document) { viewportScrollGen++; noteViewportChange(); }
            else scrollCounts.set(root, (scrollCounts.get(root) ?? 0) + 1);
          };
          const bumpViewport = () => { bumpRootViewport(); wake(); };
          const onHashChange = () => {
            if (root === document) {
              noteRootScroll();
              const hash = location.hash.slice(1);
              if (hash) {
                let name = hash;
                try { name = decodeURIComponent(hash); } catch {}
                const target = document.getElementById(name) ?? document.getElementsByName(name)[0] ?? null;
                if (target) continuation?.promoteNode?.(target);
              }
            }
            wake();
          };
          root.defaultView?.addEventListener('scroll', event => recordScrollTarget(event.target), { capture: true, passive: true, signal: listening.signal });
          root.defaultView?.addEventListener('hashchange', onHashChange, { passive: true, signal: listening.signal });
          const markPictureOnResize = () => {
            if (!pictureImages.size) return;
            const hostDpr = root.defaultView?.devicePixelRatio || 1;
            const mediaCache = new Map();
            const matchCached = (media, density, doc) => {
              const key = `${density}\0${media}`;
              let hit = mediaCache.get(key);
              if (hit === undefined) { hit = matchesMedia(media, density, doc); mediaCache.set(key, hit); }
              return hit;
            };
            for (const [id, img] of pictureImages) {
              if (!img.isConnected || img.ownerDocument !== root) continue;
              if (img.parentElement?.namespaceURI !== HTML || img.parentElement.localName !== 'picture') {
                pictureImages.delete(id); sourceOf.delete(id); continue;
              }
              let hasMedia = false, hasSizes = img.getAttribute('sizes') !== null;
              for (const child of img.parentElement.children) {
                if (child === img) break;
                if (child.namespaceURI !== HTML || child.localName !== 'source') continue;
                if (child.getAttribute('media')) hasMedia = true;
                if (child.getAttribute('sizes') !== null) hasSizes = true;
              }
              let changed = false;
              if (hasMedia) {
                const density = viewerDensity && viewerDensity !== hostDpr && testsDensity(img) ? viewerDensity : hostDpr;
                changed = pictureSource(img, density, matchCached) !== (sourceOf.get(id) ?? null);
              }
              if (!changed && hasSizes && viewerDensity && viewerDensity !== hostDpr) {
                const choice = imageChoice(img);
                const nextDen = choice.density !== 1 ? String(choice.density) : null;
                const nextUrl = choice.url ? (() => { try { return new URL(choice.url, img.baseURI).href; } catch { return ''; } })() : '';
                const nextKey = nextUrl ? (urlKeys.get(nextUrl)?.key ?? '') : null;
                changed = nextDen !== (densityOf.get(id) ?? null) || nextKey !== (resOf.get(id) ?? null);
              }
              if (!changed) continue;
              if (!dirty.attrs.has(img)) dirty.attrs.set(img, new Set());
              dirty.attrs.get(img).add('srcset');
            }
          };
          root.defaultView?.addEventListener('resize', markPictureOnResize, { passive: true, signal: listening.signal });
          root.defaultView?.addEventListener('resize', wake, { passive: true, signal: listening.signal });
          root.defaultView?.addEventListener('resize', bumpRootViewport, { passive: true, signal: listening.signal });
          root.defaultView?.visualViewport?.addEventListener('scroll', bumpViewport, { passive: true, signal: listening.signal });
          root.defaultView?.visualViewport?.addEventListener('resize', bumpViewport, { passive: true, signal: listening.signal });
        }
        // The composed target: a control inside an open shadow root, not its retargeted host.
        // State the page's own handlers set in reaction (setCustomValidity) is sampled again after them.
        // For radio/checkbox controls, let the page's synchronous change/click handler run in the same task
        // (its MutationObserver record wakes immediately) so toggled control + DOM theme/state travel in one packet.
        const formEvent = event => { lastInteractiveAt = lastInputAt = performance.now(); const target = event.composedPath()[0] ?? event.target; changedForm(target); if (stateNodes.has(mirrored(target))) { dirty.state.add(target); setTimeout(() => { dirty.state.add(target); wake(); }, 0); } if (target.type === 'radio' && target.name) for (const radio of target.getRootNode().querySelectorAll?.('input[type=radio]') ?? []) if (radio.name === target.name) dirty.form.add(radio); if (target.type === 'radio' || target.type === 'checkbox') setTimeout(wake, 0); else wake(); };
        listen('input', formEvent); listen('change', formEvent); listen('reset', event => { for (const control of event.target.elements ?? []) changedForm(control); wake(); });
        // Focus and selection taken by a pointer press wait briefly (12 ms) while down, and a completed
        // click holds focus-only wakes for one frame + timer margin (30 ms max) so an overlay rendered a
        // frame later leaves in the same packet. Synchronous DOM mutations wake immediately (0 ms delay).
        listen('pointerdown', () => { lastInteractiveAt = lastInputAt = performance.now(); pressedAt = performance.now(); clickedAt = -Infinity; });
        const moved = () => {
          clickFocusTimer = 0;
          const hold = clickHoldMs();
          if (hold > 0) {
            clearTimeout(clickFocusTimer);
            clickFocusTimer = setTimeout(moved, hold);
            return;
          }
          const activeEl = deepActive();
          if (activeEl && !mirrored(activeEl) && continuation?.promoteNode?.(activeEl)) { wake(); return; }
          const { focused, focus_visible, selection, range } = focusState();
          if (JSON.stringify([focused, focus_visible, selection, range]) !== reported) wake();
        };
        const later = () => { clearTimeout(clickFocusTimer); clickFocusTimer = setTimeout(moved, 0); };
        // Defer focusin/selectionchange past the current task (or active press/click hold) so click
        // handlers that focus a control and mutate the DOM (or render an overlay a frame later) ship in one packet.
        const soon = () => {
          const hold = clickHoldMs();
          clearTimeout(clickFocusTimer);
          clickFocusTimer = setTimeout(moved, hold);
        };
        listen('focusin', () => { lastInteractiveAt = performance.now(); soon(); });
        listen('focusout', () => { lastInteractiveAt = performance.now(); soon(); });
        // A key (or a press) can turn the focused element's ring on (off) without moving the focus.
        listen('keydown', () => { lastInteractiveAt = lastInputAt = performance.now(); clickedAt = -Infinity; later(); });
        listen('pointerup', () => { lastInteractiveAt = lastInputAt = performance.now(); pressedAt = -Infinity; later(); });
        listen('click', () => { lastInteractiveAt = lastInputAt = performance.now(); pressedAt = -Infinity; clickedAt = performance.now(); soon(); });
        // Popover and dialog transitions (toggle does not bubble: capture sees it); the cursor samples the rest.
        const stateEvent = event => { const target = event.composedPath()[0] ?? event.target; if (target?.nodeType === 1) { dirty.state.add(target); wake(); } };
        listen('toggle', stateEvent); listen('close', stateEvent); listen('selectionchange', event => { selectedDoc = event.target.nodeType === 9 ? event.target : event.target.ownerDocument; soon(); });
        // `load` and `error` both settle an image's intrinsic size.
        const imageEvent = event => {
          const target = event.target, image = target?.localName === 'img' || target?.namespaceURI === HTML && target?.localName === 'input' && target.type === 'image';
          if (!image) return false;
          if (!dirty.attrs.has(target)) dirty.attrs.set(target, new Set());
          dirty.attrs.get(target).add('src'); wake(); return true;
        };
        listen('load', event => { if (imageEvent(event)) return; const target = event.target; if (target?.localName === 'iframe') dirty.frames.add(target); else if (target?.localName === 'link' || target?.localName === 'style') dirty.sheets.add(target); else return; wake(); });
        listen('error', event => { if (imageEvent(event)) return; const target = event.target; if (target?.localName === 'link' || target?.localName === 'style') { failedImportOwners.add(target); if (target.localName === 'link') failedLinks.add(target); wake(); } });
      }
    };
    let budget = { nodes: 0, bytes: 0 }, continuation = null, progressive = false, yielded = false, viewportComplete = false;
    const partialOpen = new Set(), closedPartials = new Set();
    let scrollVelY = 0, lastScrollY = 0, lastScrollAt = 0, lastActivityAt = performance.now(), quietScreens = 0, quietTimer = 0, flushRequested = false;
    let promoted = new WeakSet();
    const bandBounds = () => {
      if (flushRequested) return { above: Infinity, below: Infinity };
      const scale = Math.max(0.25, Math.min(1, visualViewport?.scale ?? 1));
      const vh = Math.max((innerHeight || 0) / scale, 320), base = vh * 2;
      const moving = performance.now() - lastScrollAt < 400;
      const leadDown = moving && scrollVelY > 60 ? Math.min(vh * 8, scrollVelY * 0.9) : 0;
      const leadUp = moving && scrollVelY < -60 ? Math.min(vh * 8, -scrollVelY * 0.9) : 0;
      const quietExtra = !mediaPlaying() && !document.fullscreenElement ? quietScreens * vh : 0;
      return { above: base + leadUp, below: base + Math.max(leadDown, quietExtra) };
    };
    const clearQuietTimer = () => { clearTimeout(quietTimer); quietTimer = 0; };
    const noteViewportChange = () => {
      lastActivityAt = performance.now();
      if (quietScreens > 0) quietScreens = 0;
      clearQuietTimer();
    };
    const armQuietLookahead = () => {
      if (quietTimer || flushRequested || !continuation || !deferral?.walked || quietScreens >= 4 || mediaPlaying() || document.fullscreenElement) return;
      const delay = quietScreens === 0 ? Math.max(200, 3000 - (performance.now() - lastActivityAt)) : 1200;
      quietTimer = setTimeout(() => {
        quietTimer = 0;
        if (flushRequested || !continuation || !deferral?.walked || mediaPlaying() || document.fullscreenElement) return;
        if (performance.now() - lastActivityAt < 2800 && quietScreens === 0) { armQuietLookahead(); return; }
        quietScreens = Math.min(4, quietScreens + 1);
        wake();
        if (quietScreens < 4) armQuietLookahead();
      }, delay);
    };
    const noteRootScroll = () => {
      const now = performance.now(), y = scrollY, dt = now - lastScrollAt;
      if (lastScrollAt > 0 && dt > 0 && dt < 400) {
        const inst = ((y - lastScrollY) / dt) * 1000;
        scrollVelY = scrollVelY * 0.4 + inst * 0.6;
      } else {
        scrollVelY = 0;
      }
      lastScrollY = y; lastScrollAt = now; lastActivityAt = now;
      if (quietScreens > 0) quietScreens = 0;
      clearQuietTimer();
    };
    const flushAll = () => { flushRequested = true; clearQuietTimer(); wake(); return true; };
    // Nodes the continuation is still walking, and those whose children changed meanwhile: diffed once it leaves them.
    const open = new Set(), deferred = new Set();
    const spend = (bytes, max = 1024 * 1024) => { if (bytes > max) throw new Error('mirror2:byte_budget'); budget.nodes++; budget.bytes += bytes; if (budget.nodes > NODE_BUDGET) throw new Error('mirror2:node_budget'); if (budget.bytes > BYTE_BUDGET) throw new Error('mirror2:byte_budget'); };
    const forget = id => {
      const node = nodes.get(id);
      for (const child of kids.get(id) ?? []) forget(child);
      nodes.delete(id); kids.delete(id); parentOf.delete(id); kindOf.delete(id); resOf.delete(id); densityOf.delete(id); intrinsicOf.delete(id); dimOf.delete(id); pictureImages.delete(id); sourceOf.delete(id); formNodes.delete(id); controlShapes.delete(id); imageNodes.delete(id); scrolledIds.delete(id); stateNodes.delete(id); fullscreenIds.delete(id); sentStates.delete(id); sentWaapi.delete(id); shapes.delete(id); tileDeferredSince.delete(id); styleNodes.delete(id); roots.delete(id); gutters.delete(id); reportedRequirements.delete(id); pendingAbsentRoots.delete(id); pendingHosts.delete(id); if (node) closedTodo.delete(node); foreign.delete(id); opaque.delete(id); fragments.delete(id);
      if (node) ids.delete(node);
    };
    // Mirrored form controls: property writes (value, checked, selectedIndex) make no mutation record.
    // Each option of a multiple select carries its own selectedness (selectedIndex names only the first).
    const formNodes = new Map(), imageNodes = new Map(), scrolledIds = new Set();
    // The control shape recorded for the current serialized node identity.
    const controlShapes = new Map(), controlShape = node => node.localName === 'input' ? node.type : node.localName === 'select' ? node.multiple : undefined;
    const formControl = node => ['input', 'textarea', 'select'].includes(node.localName) || node.localName === 'option' && node.closest('select')?.multiple === true;
    // A lazy image Chromium has not started loading has no currentSrc yet, but it is laid out as an image (by its
    // width/height), never as its alt text: its src travels as the key until its bytes exist.
    // The capture-phase image load handler above rechecks a late currentSrc selection without an attribute mutation.
    const imageSource = node => imageChoice(node).url;
    // The kernel's page draws at its own density (1 on the owned desktop), the viewer at the subscription's: an image
    // with candidates is drawn from the one Blink picks at the viewer's density (a density-2 viewer drew the 1x one
    // blurred), and that candidate's density travels as inert `chariox-density`, the viewer's intrinsic size for it.
    let viewerDensity = 0;
    const IMAGE_TYPES = /^image\/(png|apng|jpeg|jpg|pjpeg|gif|webp|avif|svg\+xml|bmp|x-icon|vnd\.microsoft\.icon)$/i;
    // Comma-separated parts outside parentheses (a sizes list).
    const topLevel = text => { const out = []; let depth = 0, from = 0; for (let i = 0; i < text.length; i++) { if (text[i] === '(') depth++; else if (text[i] === ')') depth--; else if (text[i] === ',' && !depth) { out.push(text.slice(from, i)); from = i + 1; } } out.push(text.slice(from)); return out; };
    // HTML srcset parsing: a URL is a run of non-space (trailing commas end it), descriptors run to a comma outside parentheses.
    const srcsetEntries = text => {
      const out = []; let i = 0;
      while (i < text.length) {
        while (i < text.length && /[\s,]/.test(text[i])) i++;
        if (i >= text.length) break;
        let from = i; while (i < text.length && !/\s/.test(text[i])) i++;
        let url = text.slice(from, i), descriptors = '';
        if (url.endsWith(',')) url = url.replace(/,+$/, '');
        else { from = i; let depth = 0; while (i < text.length && (text[i] !== ',' || depth)) { if (text[i] === '(') depth++; else if (text[i] === ')') depth--; i++; } descriptors = text.slice(from, i).trim(); i++; }
        const descriptor = descriptors ? descriptors.split(/\s+/).find(part => /^\d*\.?\d+[wx]$/.test(part)) : '1x';
        if (url && descriptor) out.push({ url, value: Number(descriptor.slice(0, -1)), unit: descriptor.at(-1) });
      }
      return out;
    };
    // A sizes length as the image's own document resolves it: its media queries read lengths as sizes does (math
    // functions, the frame's own viewport, font-relative units at the initial font). `min-width: calc(length - X +
    // 100vw)` starts to match 1/64 px below X = length and `max-width` stops 1/64 px above it, so the length is the
    // middle of the two thresholds, held as a float as Blink holds it (a 600px size bisected to 600.00001 sent its
    // candidate's density as 1.9999999 instead of 2). Each (document, viewport, length) is bisected once.
    const lengthCache = new WeakMap();
    const threshold = (view, feature, text) => {
      let low = 0, high = 2 ** 24;
      for (let middle = high / 2; middle > low && middle < high; middle = (low + high) / 2) { if (view.matchMedia(`(${feature}: calc(${text} - ${middle}px + 100vw))`).matches === (feature === 'min-width')) high = middle; else low = middle; }
      return high;
    };
    const autoSizeWidth = node => {
      if (!node.getClientRects().length) return null;
      const cs = node.ownerDocument?.defaultView?.getComputedStyle?.(node);
      const w = cs ? parseFloat(cs.width) : NaN;
      if (!Number.isFinite(w)) return node.getBoundingClientRect().width || null;
      const inset = cs.boxSizing === 'border-box' ? ['paddingLeft', 'paddingRight', 'borderLeftWidth', 'borderRightWidth'].reduce((sum, prop) => sum + (parseFloat(cs[prop]) || 0), 0) : 0;
      const content = w - inset;
      return content > 0 ? content : null;
    };
    const lengthPx = (text, node) => {
      let length; try { length = CSSNumericValue.parse(text); } catch { return null; }
      const type = length.type(), literal = length instanceof CSSUnitValue;
      if (literal && length.unit === 'number') return length.value === 0 ? 0 : null;
      if (Object.keys(type).join() !== 'length' || type.length !== 1 || literal && length.value < 0) return null;
      const view = node.ownerDocument.defaultView;
      if (literal) {
        const value = length.value;
        switch (length.unit) {
          case 'px': return Math.fround(value);
          case 'vw': return Math.fround(value * view.innerWidth / 100);
          case 'vh': return Math.fround(value * view.innerHeight / 100);
          case 'vmin': return Math.fround(value * Math.min(view.innerWidth, view.innerHeight) / 100);
          case 'vmax': return Math.fround(value * Math.max(view.innerWidth, view.innerHeight) / 100);
          case 'in': return Math.fround(value * 96);
          case 'cm': return Math.fround(value * 96 / 2.54);
          case 'mm': return Math.fround(value * 96 / 25.4);
          case 'q': return Math.fround(value * 96 / 101.6);
          case 'pt': return Math.fround(value * 96 / 72);
          case 'pc': return Math.fround(value * 16);
        }
      }
      const key = `${view.innerWidth}x${view.innerHeight} ${text}`;
      if (!lengthCache.has(node.ownerDocument)) lengthCache.set(node.ownerDocument, new Map());
      const known = lengthCache.get(node.ownerDocument);
      if (!known.has(key)) known.set(key, Math.fround((threshold(view, 'min-width', text) + threshold(view, 'max-width', text)) / 2));
      return known.get(key);
    };
    const matchesMedia = (media, density, doc) => density === (doc.defaultView?.devicePixelRatio || 1) ? Boolean(doc.defaultView?.matchMedia(media).matches) : mediaMatchesAt(media, density, doc);
    // The source size: the first sizes entry whose media matches and whose length parses; else 100vw (all in the image's document).
    // An unconditioned `auto` (case-insensitive) uses the image's pre-transform content-box width only when `loading="lazy"`,
    // and otherwise terminates with the default 100vw (matching Blink's SizesAttributeParser).
    const sourceSize = (sizes, node, density) => {
      const view = node.ownerDocument.defaultView;
      for (const entry of topLevel(sizes ?? '')) {
        const text = entry.trim(); if (!text) continue;
        if (text.toLowerCase() === 'auto') {
          if (node.loading === 'lazy') { const width = autoSizeWidth(node); if (width !== null) return width; }
          return view.innerWidth;
        }
        let at = text.length;
        if (text.endsWith(')')) { let depth = 0; do { at--; if (text[at] === ')') depth++; else if (text[at] === '(') depth--; } while (at > 0 && depth); while (at > 0 && /[\w-]/.test(text[at - 1])) at--; }
        else at = text.search(/\S+$/);
        const media = text.slice(0, at).trim();
        if (media && !matchesMedia(media, density, node.ownerDocument)) continue;
        const size = lengthPx(text.slice(at), node);
        if (size !== null) return size;
      }
      return view.innerWidth;
    };
    // A <picture>'s first matching <source> before this <img> at `density`.
    const pictureSource = (node, density, match = matchesMedia) => {
      if (node.parentElement?.namespaceURI !== HTML || node.parentElement.localName !== 'picture') return null;
      for (const source of node.parentElement.children) {
        if (source === node) break;
        const media = source.getAttribute('media'), type = source.getAttribute('type'), mime = type?.split(';')[0].trim();
        if (source.namespaceURI !== HTML || source.localName !== 'source' || !source.getAttribute('srcset')?.trim() || media && !match(media, density, node.ownerDocument) || mime && !IMAGE_TYPES.test(mime)) continue;
        return source;
      }
      return null;
    };
    // HTML dimension attribute: valid when its first non-whitespace char is an ASCII digit.
    const validDimension = value => value !== null && /^\s*\d/.test(value);
    // Blink applies a selected <source>'s width/height as the <img>'s presentational hints:
    // if <source> carries either attribute, the other omits <img>'s fallback unless <source>'s
    // own attribute was present but unparseable; if <source> carries neither, <img>'s own stay.
    const pictureDimensions = (node, source) => {
      if (!source) return null;
      const hasW = source.getAttribute('width') !== null, hasH = source.getAttribute('height') !== null;
      if (!hasW && !hasH) return null;
      const pick = (has, name) => {
        if (!has) return null;
        const value = source.getAttribute(name);
        return validDimension(value) ? value : node.getAttribute(name);
      };
      return [pick(hasW, 'width'), pick(hasH, 'height')];
    };
    // An image's candidates with their densities: its picture's first matching source, else its own srcset (with src as 1x).
    const imageCandidates = (node, density, source = pictureSource(node, density)) => {
      // A source without its own sizes takes the img's.
      let set = source ? { srcset: source.getAttribute('srcset'), sizes: (source.getAttribute('sizes') !== null ? source : node).getAttribute('sizes'), src: null } : null;
      set ??= node.getAttribute('srcset') ? { srcset: node.getAttribute('srcset'), sizes: node.getAttribute('sizes'), src: node.getAttribute('src') } : null;
      if (!set) return null;
      const entries = srcsetEntries(set.srcset), widths = entries.some(entry => entry.unit === 'w'), size = widths ? sourceSize(set.sizes, node, density) : 1;
      const out = entries.map(entry => ({ url: entry.url, density: entry.unit === 'x' ? entry.value : entry.value / size })).filter(entry => entry.density > 0 && Number.isFinite(entry.density));
      if (set.src && !widths && !out.some(entry => entry.density === 1)) out.push({ url: set.src, density: 1 });
      return out.length ? out : null;
    };
    // Whether another density can change an image's candidates: its or its picture's media conditions test it.
    const testsDensity = node => [node, ...(node.parentElement?.localName === 'picture' ? node.parentElement.children : [])]
      .some(element => /device-pixel-ratio|resolution/i.test(`${element.getAttribute('media')} ${element.getAttribute('sizes')}`));
    // The candidate at the viewer's density, loaded as the image's own document loads images (its cookies, referrer
    // policy and CORS mode), once the page's own candidate is drawn. Its bytes count only once that load drew it; a
    // failed load (an auth page, an error) leaves the image on the page's candidate.
    const viewerLoads = new WeakMap();
    const viewerLoaded = (node, url) => {
      let load = viewerLoads.get(node);
      if (load?.url !== url) {
        const image = node.ownerDocument.createElement('img');
        image.addEventListener('load', () => { if (viewerLoads.get(node)?.image === image && mirrored(node)) { if (!dirty.attrs.has(node)) dirty.attrs.set(node, new Set()); dirty.attrs.get(node).add('src'); wake(); } });
        image.referrerPolicy = node.referrerPolicy; if (node.crossOrigin !== null) image.crossOrigin = node.crossOrigin;
        image.src = url; load = { url, image }; viewerLoads.set(node, load);
      }
      return load.image.complete && load.image.naturalWidth > 0;
    };
    // The viewer's engine draws an image-set() from the option its own density picks (Blink: the lowest resolution at
    // or above it, else the highest), which the page at its density never fetched. That option loads here, as the page
    // loads its CSS images: in the document that owns the CSS (its cookies, Referer and referrer policy; a same-origin
    // frame's sheets are serialized here too), so the page's loaded resources admit its bytes.
    const RESOLUTION = { x: 1, dppx: 1, dpi: 1 / 96, dpcm: 2.54 / 96 };
    const viewerOptions = new WeakMap();
    const toDppx = raw => {
      const s = String(raw).trim();
      const frac = /^(\d*\.?\d+)\s*\/\s*(\d*\.?\d+)$/.exec(s);
      if (frac) return Number(frac[2]) > 0 ? Number(frac[1]) / Number(frac[2]) : NaN;
      const m = /^(\d*\.?\d+)\s*(x|dppx|dpi|dpcm)?$/i.exec(s);
      if (!m) return NaN;
      return Number(m[1]) * (RESOLUTION[(m[2] || 'x').toLowerCase()] ?? NaN);
    };
    const cmpOp = (lhs, op, rhs) => op === '>=' ? lhs >= rhs : op === '>' ? lhs > rhs : op === '<=' ? lhs <= rhs : op === '<' ? lhs < rhs : Math.abs(lhs - rhs) < 1e-6;
    const densityFeatureTest = expr => {
      const inner = expr.slice(1, -1).trim();
      const colon = /^(-webkit-min-device-pixel-ratio|min--moz-device-pixel-ratio|min-device-pixel-ratio|-webkit-max-device-pixel-ratio|max--moz-device-pixel-ratio|max-device-pixel-ratio|-webkit-device-pixel-ratio|device-pixel-ratio|min-resolution|max-resolution|resolution)\s*:\s*(.+)$/i.exec(inner);
      if (colon) {
        const name = colon[1].toLowerCase(), val = toDppx(colon[2]);
        if (!Number.isFinite(val)) return null;
        if (name.includes('min-')) return d => d >= val;
        if (name.includes('max-')) return d => d <= val;
        return d => Math.abs(d - val) < 1e-6;
      }
      const right = /^resolution\s*(>=|<=|>|<|=)\s*(.+)$/i.exec(inner);
      if (right) { const val = toDppx(right[2]); return Number.isFinite(val) ? d => cmpOp(d, right[1], val) : null; }
      const left = /^(.+?)\s*(>=|<=|>|<|=)\s*resolution(?:\s*(>=|<=|>|<|=)\s*(.+))?$/i.exec(inner);
      if (left) {
        const lo = toDppx(left[1]), hi = left[4] ? toDppx(left[4]) : null;
        if (!Number.isFinite(lo) || left[4] && !Number.isFinite(hi)) return null;
        return d => cmpOp(lo, left[2], d) && (hi === null || cmpOp(d, left[3], hi));
      }
      return null;
    };
    const mediaMatchesAt = (condition, density, doc) => {
      const hostMatches = query => { try { return !doc.defaultView?.matchMedia || doc.defaultView.matchMedia(query).matches; } catch { return true; } };
      if (!/(?:device-pixel-ratio|resolution)/i.test(condition)) return hostMatches(condition);
      for (const rawBranch of topLevel(condition)) {
        const branch = rawBranch.trim();
        if (!branch) continue;
        if (!/(?:device-pixel-ratio|resolution)/i.test(branch)) { if (hostMatches(branch)) return true; continue; }
        const negated = /^not\s+/i.test(branch);
        const body = negated ? branch.replace(/^not\s+/i, '') : branch;
        const tests = [];
        let ok = true;
        const stripped = body.replace(/\([^()]*?(?:device-pixel-ratio|resolution)[^()]*\)/gi, token => {
          const fn = densityFeatureTest(token);
          if (!fn) ok = false; else tests.push(fn);
          return '';
        });
        if (!ok || !tests.length) continue;
        const rest = stripped.replace(/\band\s+and\b/gi, 'and').replace(/^\s*(?:only\s+)?(?:all\s+)?and\s+/i, '').replace(/\s+and\s*$/i, '').trim();
        const restMatches = !rest || /^(?:only\s+)?all$/i.test(rest) || hostMatches(rest);
        const bodyMatches = tests.every(fn => fn(density)) && restMatches;
        if (negated ? !bodyMatches : bodyMatches) return true;
      }
      return false;
    };
    const loadViewerOptions = (css, doc, scope = doc) => {
      if (!viewerDensity || viewerDensity === window.devicePixelRatio) return css;
      const preload = url => {
        if (!viewerOptions.has(doc)) viewerOptions.set(doc, new Map());
        const loads = viewerOptions.get(doc);
        if (!url || url.startsWith('data:') || loads.has(url) || loads.size >= 64) return;
        const image = doc.createElement('img'); image.onload = wake; image.src = url; loads.set(url, image);
      };
      const urlForKey = key => [...urlKeys.values()].find(entry => entry.key === key)?.url;
      for (const { bodyStart, bodyEnd } of imageSetSpans(css)) {
        const options = topLevel(css.slice(bodyStart, bodyEnd)).flatMap(option => {
          const key = /url\("mr:(r\d+)"\)/.exec(option)?.[1], type = /type\(\s*["']([^"']*)["']\s*\)/i.exec(option)?.[1];
          const mime = type?.split(';')[0].trim();
          const resolution = /(?:^|\s)(\d*\.?\d+)(x|dppx|dpi|dpcm)\s*$/i.exec(option.replace(/(?:url|type)\([^)]*\)/gi, ' '));
          return key && (!mime || IMAGE_TYPES.test(mime)) ? [{ key, scale: resolution ? resolution[1] * RESOLUTION[resolution[2].toLowerCase()] : 1 }] : [];
        }).sort((a, b) => a.scale - b.scale);
        const pick = options.find(option => option.scale >= viewerDensity) ?? options.at(-1);
        if (pick) preload(urlForKey(pick.key));
      }
      if (/@media\b/i.test(css) && /(?:device-pixel-ratio|resolution)/i.test(css) && /url\("mr:r\d+"\)/.test(css)) {
        let keep = null;
        const queryRoot = scope && typeof scope.querySelectorAll === 'function' ? scope : doc;
        const isShadow = queryRoot?.nodeType === 11;
        for (const { prelude, rules } of densityMediaBlocks(css)) {
          if (!mediaMatchesAt(prelude, viewerDensity, doc)) continue;
          if (!keep && typeof queryRoot?.querySelectorAll === 'function') keep = usedBy(queryRoot);
          const outerAtHost = mediaMatchesAt(prelude, window.devicePixelRatio, doc);
          for (const { selector, decls, media } of rules) {
            const extra = media ?? [];
            if (extra.some(m => !mediaMatchesAt(m, viewerDensity, doc))) continue;
            if (outerAtHost && extra.every(m => mediaMatchesAt(m, window.devicePixelRatio, doc))) continue;
            if (keep && !(isShadow && /(?:^|[\s,>+~(]):host(?:-context)?\b|::slotted\b/i.test(selector)) && !keep(selector)) continue;
            // An image-set() in the declarations was picked from above.
            let from = 0, plain = '';
            for (const { start, end } of imageSetSpans(decls)) { plain += decls.slice(from, start); from = end; }
            for (const [, key] of (plain + decls.slice(from)).matchAll(/url\("mr:(r\d+)"\)/g)) {
              preload(urlForKey(key));
            }
          }
        }
      }
      return css;
    };
    // Blink's MemoryCache keys ImageResource without its `#fragment`, so a second <img>
    // loading the same SVG stack with another (or empty) fragment exposes the first
    // cached request's fragment in `currentSrc` even though Blink paints the element's own.
    const stripFragment = url => { const at = url.indexOf('#'); return at < 0 ? url : url.slice(0, at); };
    // When the chosen candidate is already decoded on the source, travel its CSS intrinsic size as inert
    // `chariox-intrinsic` so the viewer reserves the same box while resource bytes are in transit, while
    // genuinely pending or broken source images keep no intrinsic size until decoded.
    const intrinsicFormat = (width, height, ratioOnly = false) => {
      if (!(width > 0 && height > 0 && Number.isFinite(width) && Number.isFinite(height))) return null;
      const w = Math.round(width * 1000) / 1000, h = Math.round(height * 1000) / 1000;
      return w > 0 && h > 0 ? `${w}${ratioOnly ? ':' : 'x'}${h}` : null;
    };
    // Row 2546: Blink reports naturalWidth/Height by fitting a viewBox-only SVG into 300x150 (e.g. 150x150 for 1:1),
    // even though the SVG has no definite intrinsic width/height and fills its CSS container. Emitting "W:H" lets
    // the viewer build a viewBox-only placeholder instead of inflating icons to 150x150 while bytes are in transit.
    const svgTagRatioOnly = text => {
      const open = /<svg(?:\s[^>]*)?>/i.exec(text.replace(/<!--[\s\S]*?-->/g, ''))?.[0];
      if (!open || !/\bviewBox\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/i.test(open)) return false;
      const hasDefinite = attr => {
        const m = new RegExp(`(?:^|\\s)${attr}\\s*=\\s*(?:"([^"]*)"|'([^']*)'|([^\\s>]+))`, 'i').exec(open);
        const v = (m?.[1] ?? m?.[2] ?? m?.[3] ?? '').trim();
        return v !== '' && !v.endsWith('%') && parseFloat(v) > 0;
      };
      if (hasDefinite('width') || hasDefinite('height')) return false;
      const styleAttr = /\bstyle\s*=\s*(?:"([^"]*)"|'([^']*)')/i.exec(open);
      const inlineStyle = styleAttr?.[1] ?? styleAttr?.[2] ?? '';
      for (const m of inlineStyle.matchAll(/(?:^|;)\s*(?:width|height)\s*:\s*([^;!]+)/gi)) {
        const v = m[1].trim();
        if (v !== '' && !v.endsWith('%') && parseFloat(v) > 0) return false;
      }
      return true;
    };
    const dataSvgRatioOnly = url => {
      if (!/^data:image\/svg\+xml\b/i.test(url)) return null;
      const comma = url.indexOf(',');
      if (comma < 0) return false;
      const meta = url.slice(0, comma);
      try {
        if (/;base64\b/i.test(meta)) {
          const clean = url.slice(comma + 1, comma + 8192).replace(/\s+/g, '');
          return svgTagRatioOnly(atob(clean.slice(0, clean.length - (clean.length % 4))));
        }
        const raw = url.slice(comma + 1, comma + 8192);
        let decoded;
        try { decoded = decodeURIComponent(raw.replace(/%[0-9a-fA-F]?$/, '')); }
        catch { decoded = raw.replace(/%[0-9a-fA-F]{2}/g, m => String.fromCharCode(parseInt(m.slice(1), 16))); }
        return svgTagRatioOnly(decoded);
      } catch { return false; }
    };
    const isExternalSvg = (doc, url) => {
      try {
        const perf = doc.defaultView?.performance;
        if (typeof perf?.getEntriesByName === 'function') {
          const entries = perf.getEntriesByName(stripFragment(url), 'resource');
          for (let i = entries.length - 1; i >= 0; i--) {
            const ct = entries[i]?.contentType;
            if (ct) return /^image\/svg\+xml\b/i.test(ct);
          }
        }
      } catch { /* fall back to URL extension */ }
      try { return /\.svg$/i.test(new URL(url, doc.baseURI).pathname); } catch { return false; }
    };
    const ratioOnlySvg = (img, url, layoutNode = img) => {
      if (img.naturalWidth !== 300 && img.naturalHeight !== 150) return false;
      const fromData = dataSvgRatioOnly(url);
      if (fromData !== null) return fromData;
      const doc = layoutNode.ownerDocument;
      if (!doc || !isExternalSvg(doc, url)) return false;
      const cs = styleOf(layoutNode);
      if (!cs || cs.display === 'none') return false;
      let cw = parseFloat(cs.width), ch = parseFloat(cs.height);
      if (!(cw > 0 && ch > 0)) return false;
      if (cs.boxSizing === 'border-box') {
        cw -= (parseFloat(cs.paddingLeft) || 0) + (parseFloat(cs.paddingRight) || 0) + (parseFloat(cs.borderLeftWidth) || 0) + (parseFloat(cs.borderRightWidth) || 0);
        ch -= (parseFloat(cs.paddingTop) || 0) + (parseFloat(cs.paddingBottom) || 0) + (parseFloat(cs.borderTopWidth) || 0) + (parseFloat(cs.borderBottomWidth) || 0);
      }
      return cw > 0 && ch > 0 && (Math.abs(cw - img.naturalWidth) > 1 || Math.abs(ch - img.naturalHeight) > 1);
    };
    // Blink's pick, as for image-set(): the lowest density at or above the screen's, else the highest.
    // The page's own candidate (and its density) travels until the viewer's has loaded.
    const imageChoice = node => {
      const hostDpr = node.ownerDocument.defaultView?.devicePixelRatio || 1;
      const target = viewerDensity || hostDpr;
      const hostSource = pictureSource(node, hostDpr);
      const targetSource = target === hostDpr || !testsDensity(node) ? hostSource : pictureSource(node, target);
      const hostCandidates = imageCandidates(node, hostDpr, hostSource);
      const targetCandidates = target === hostDpr || !testsDensity(node) ? hostCandidates : imageCandidates(node, target, targetSource);
      const hostDims = pictureDimensions(node, hostSource);
      const rawOwn = node.currentSrc || node.src;
      const ownIntrinsic = (url, scale = 1) => url && node.complete ? intrinsicFormat(node.naturalWidth * scale, node.naturalHeight * scale, ratioOnlySvg(node, url)) : null;
      if (!hostCandidates && !targetCandidates) {
        const url = node.currentSrc && node.src && stripFragment(node.currentSrc) === stripFragment(node.src) ? node.src : rawOwn;
        return { url, density: 1, intrinsic: ownIntrinsic(url), dims: hostDims, source: hostSource };
      }
      const resolve = entry => { try { return new URL(entry.url, node.baseURI).href; } catch { return null; } };
      let own = rawOwn, used = own && hostCandidates?.find(entry => resolve(entry) === own);
      if (!used && own && hostCandidates) {
        const baseOwn = stripFragment(own), sameFile = hostCandidates.filter(entry => { const r = resolve(entry); return r && stripFragment(r) === baseOwn; });
        if (sameFile.length) {
          const sortedSame = [...sameFile].sort((a, b) => a.density - b.density);
          used = sortedSame.find(entry => entry.density >= hostDpr) ?? sortedSame.at(-1);
          own = resolve(used) ?? own;
        }
      }
      const current = { url: own, density: used?.density ?? 1, intrinsic: ownIntrinsic(own), dims: hostDims, source: hostSource };
      if (target === hostDpr) return current;
      const effectiveTarget = targetCandidates ?? (hostCandidates && node.getAttribute('src') ? [{ url: node.getAttribute('src'), density: 1 }] : null);
      if (!effectiveTarget) return current;
      const sorted = effectiveTarget.sort((a, b) => a.density - b.density);
      const pick = sorted.find(entry => entry.density >= target) ?? sorted.at(-1), url = resolve(pick);
      const targetDims = targetSource === hostSource ? hostDims : pictureDimensions(node, targetSource);
      if (!url || url === own) return url ? { url: own, density: pick.density, intrinsic: ownIntrinsic(own, current.density / pick.density), dims: targetDims, source: targetSource } : current;
      if (node.complete && node.naturalWidth > 0 && viewerLoaded(node, url)) {
        const img = viewerLoads.get(node)?.image;
        return { ...pick, intrinsic: img?.complete ? intrinsicFormat(img.naturalWidth / pick.density, img.naturalHeight / pick.density, ratioOnlySvg(img, url, node)) : null, dims: targetDims, source: targetSource };
      }
      return current;
    };
    // For an attribute read that needs no image: choosing a candidate can be costly.
    const NO_IMAGE_CHOICE = Object.freeze({ url: '', density: 1, intrinsic: null, dims: null, source: null });
    const imageKey = (node, choice) => choice.url ? resource(choice.url, node.baseURI, 'image') : null;
    // `sizes="auto"` (WordPress writes it on every lazy image) is a layout rule too: Chrome sizes such an image without its picture
    // (contain: size), and pages style it by the attribute. The start those selectors read travels as inert `chariox-sizes`.
    const autoSizes = node => /^auto(?:,|$)/i.exec(node.getAttribute('sizes') ?? '')?.[0] ?? null;
    // The `chariox-density`, `chariox-intrinsic`, effective `width`/`height`, and active `<source>` each image record last sent.
    const densityOf = new Map(), intrinsicOf = new Map(), dimOf = new Map(), pictureImages = new Map(), sourceOf = new Map();
    const syncPictureTracking = (id, node, choice) => {
      if (node.parentElement?.namespaceURI === HTML && node.parentElement.localName === 'picture') {
        pictureImages.set(id, node);
        sourceOf.set(id, choice.source ?? null);
      } else {
        pictureImages.delete(id);
        sourceOf.delete(id);
      }
    };
    const densityOp = (id, attrs, ops) => { const value = attrs['chariox-density'] ?? null; if (value === (densityOf.get(id) ?? null)) return; if (value) densityOf.set(id, value); else densityOf.delete(id); ops.push({ op: 'attr', id, name: 'chariox-density', value }); };
    const intrinsicOp = (id, attrs, ops) => { const value = attrs['chariox-intrinsic'] ?? null; if (value === (intrinsicOf.get(id) ?? null)) return; if (value) intrinsicOf.set(id, value); else intrinsicOf.delete(id); ops.push({ op: 'attr', id, name: 'chariox-intrinsic', value }); };
    const dimOps = (id, attrs, ops) => {
      const w = Object.hasOwn(attrs, 'width') ? attrs.width : null, h = Object.hasOwn(attrs, 'height') ? attrs.height : null;
      const prev = dimOf.get(id);
      if ((prev?.[0] ?? null) !== w) ops.push({ op: 'attr', id, name: 'width', value: w });
      if ((prev?.[1] ?? null) !== h) ops.push({ op: 'attr', id, name: 'height', value: h });
      if (w !== null || h !== null) dimOf.set(id, [w, h]); else dimOf.delete(id);
    };
    // Web Animations API (`element.animate()`) applies in Blink's animation cascade without writing to the DOM
    // `style` attribute or stylesheets; mirror in-effect JS Animation properties onto `attrs.style` while leaving
    // CSSAnimation and CSSTransition to the viewer's own stylesheet engine.
    const WAAPI_META = new Set(['offset', 'computedOffset', 'easing', 'composite', 'iterationComposite']), WAAPI_MAX_NODES = 128;
    const isJsAnimation = anim => {
      if (!anim?.effect || anim.effect.pseudoElement) return false;
      const view = anim.effect.target?.ownerDocument?.defaultView ?? window;
      if (typeof view.CSSAnimation === 'function' && anim instanceof view.CSSAnimation) return false;
      if (typeof view.CSSTransition === 'function' && anim instanceof view.CSSTransition) return false;
      return anim.constructor?.name === 'Animation' || !('animationName' in anim) && !('transitionProperty' in anim);
    };
    const waapiProp = key => key === 'cssFloat' ? 'float' : key === 'cssOffset' ? 'offset' : key.startsWith('--') ? key : key.replace(/[A-Z]/g, ch => `-${ch.toLowerCase()}`);
    const safeWaapiProp = prop => /^--[a-zA-Z0-9_-]+$|^[a-z][-a-z0-9]*$/.test(prop);
    const safeWaapiValue = value => typeof value === 'string' && value.length > 0 && value.length <= 4096 && !/url\s*\(|javascript:|expression\s*\(|[;{}]|\/\*/i.test(value);
    let waapiByNode = new WeakMap(), waapiDirty = false, waapiTimer = 0;
    const sentWaapi = new Map(), watchedAnims = new WeakSet();
    const scanWaapiRoot = (root, propsByNode, watchAnim) => {
      let running = false;
      if (typeof root?.getAnimations !== 'function') return running;
      let anims;
      try { anims = root.getAnimations(); } catch { return running; }
      for (const anim of anims) {
        if (!isJsAnimation(anim)) continue;
        const target = anim.effect.target;
        if (!target || target.nodeType !== 1 || !target.isConnected) continue;
        let timing;
        try { timing = anim.effect.getComputedTiming?.(); } catch { continue; }
        if (typeof timing?.progress !== 'number') continue;
        if (anim.playState === 'running') {
          running = true;
          if (watchAnim && !watchedAnims.has(anim)) {
            watchedAnims.add(anim);
            try { anim.finished?.then?.(() => { waapiDirty = true; wake(); }, () => { waapiDirty = true; wake(); }); } catch {}
          }
        }
        let keyframes;
        try { keyframes = anim.effect.getKeyframes?.(); } catch { continue; }
        if (!Array.isArray(keyframes) || !keyframes.length) continue;
        let set = propsByNode.get(target);
        if (!set && propsByNode.size >= WAAPI_MAX_NODES) continue;
        for (const kf of keyframes) {
          if (!kf || typeof kf !== 'object') continue;
          for (const key of Object.keys(kf)) {
            if (WAAPI_META.has(key) || kf[key] === undefined || kf[key] === null) continue;
            const prop = waapiProp(key);
            if (!safeWaapiProp(prop)) continue;
            if (!set) { set = new Set(); propsByNode.set(target, set); }
            set.add(prop);
          }
        }
      }
      return running;
    };
    const resolveWaapiProps = (propsByNode, targetWeak, targetMap) => {
      for (const [target, props] of propsByNode) {
        const view = target.ownerDocument?.defaultView ?? window;
        let cs;
        try { cs = view.getComputedStyle(target); } catch { continue; }
        const decls = [];
        for (const prop of [...props].sort()) {
          const value = cs.getPropertyValue(prop).trim();
          if (safeWaapiValue(value)) decls.push(`${prop}:${value}`);
        }
        if (decls.length) { const cssText = decls.join(';'); targetWeak.set(target, cssText); targetMap?.set(target, cssText); }
      }
    };
    const armWaapiTimer = () => { if (!waapiTimer) waapiTimer = setTimeout(() => { waapiTimer = 0; waapiDirty = true; wake(); }, 100); };
    const collectWaapiRoot = (root, targetWeak, targetMap, watchAnim = false) => {
      const propsByNode = new Map();
      const running = scanWaapiRoot(root, propsByNode, watchAnim);
      resolveWaapiProps(propsByNode, targetWeak, targetMap);
      return running;
    };
    const collectWaapi = (watchAnim = false) => {
      const propsByNode = new Map();
      let running = false;
      for (const root of new Set([document, ...roots.values()])) if (scanWaapiRoot(root, propsByNode, watchAnim)) running = true;
      const next = new WeakMap(), byNode = new Map();
      resolveWaapiProps(propsByNode, next, byNode);
      waapiByNode = next;
      return { byNode, running };
    };
    const syncWaapi = (state, ops) => {
      const seen = new Set();
      for (const [node, cssText] of state.byNode) {
        const id = mirrored(node);
        if (!id || kindOf.get(id) === 'mask' || secretElement(node)) continue;
        seen.add(id);
        if (sentWaapi.get(id) === cssText) continue;
        sentWaapi.set(id, cssText);
        const attrs = attributes(node, node.baseURI, NO_IMAGE_CHOICE);
        ops.push({ op: 'attr', id, name: 'style', value: attrs.style ?? null });
      }
      for (const id of [...sentWaapi.keys()]) {
        if (seen.has(id)) continue;
        sentWaapi.delete(id);
        const node = nodes.get(id);
        if (!node?.isConnected || mirrored(node) !== id || kindOf.get(id) === 'mask' || secretElement(node)) continue;
        const attrs = attributes(node, node.baseURI, NO_IMAGE_CHOICE);
        ops.push({ op: 'attr', id, name: 'style', value: attrs.style ?? null });
      }
      if (state.running) armWaapiTimer();
    };
    // A CSS animation starts over in the viewer's rebuilt page. Each record carries how far the page's own has run (ms), so
    // the viewer moves its copy there instead of replaying a finished entrance. The root element always carries the attribute:
    // an animation no element lists is over (it finished without a fill). Scroll-driven clocks are not times and stay out.
    let clocks = new WeakMap();
    const collectClocks = root => {
      let running; try { running = root.getAnimations?.() ?? []; } catch { return; }
      for (const animation of running) {
        const target = animation.effect?.target;
        if (typeof animation.animationName !== 'string' || !target) continue;
        const known = clocks.get(target); if (!known) clocks.set(target, [animation]); else if (!known.includes(animation)) known.push(animation);
      }
    };
    const stampClocks = (node, attrs) => {
      const list = clocks.get(node); if (!list && node !== node.ownerDocument?.documentElement) return;
      const times = (list ?? []).filter(animation => typeof animation.currentTime === 'number').map(animation => {
        const pseudo = animation.effect?.pseudoElement, entry = [animation.animationName, Math.round(animation.currentTime)];
        return pseudo ? [...entry, pseudo] : entry;
      });
      attrs['chariox-animations'] = JSON.stringify(times);
    };
    const remember = (record, node) => { if (node.nodeType === 1 && formControl(node)) formNodes.set(record.id, node); if (node.localName === 'img') imageNodes.set(record.id, node); if (node.nodeType === 1 && ['input', 'select'].includes(node.localName)) controlShapes.set(record.id, controlShape(node)); nodes.set(record.id, node); parentOf.set(record.id, record.parent); kindOf.set(record.id, record.kind); if (record.kind !== 'mask') { const w = waapiByNode.get(node); if (w) sentWaapi.set(record.id, w); } if (record.kind === 'tile' || record.foreign) opaque.add(record.id); kids.set(record.id, []); if (record.parent && kids.has(record.parent)) kids.get(record.parent).push(record.id); };
    const opaqueRecord = (node, record, reason) => {
      const [width, height] = tileSize(node);
      record.kind = 'tile'; record.reason = reason; record.size = [width, height];
      record.tag = node.namespaceURI === HTML && !['object', 'embed', 'applet', 'frame', 'frameset', 'portal', 'fencedframe'].includes(node.localName) ? node.localName : 'div';
      shapes.set(record.id, { size: record.size, display: null });
      // MP-08/MP-11: opaque pixels still occupy the author's admitted DOM layout.
      record.attrs = attributes(node, node.baseURI); stampClocks(node, record.attrs);
    };
    const maskRecord = (node, record) => {
      const element = node.nodeType === 1;
      const [width, height] = layoutSize(node);
      record.kind = 'mask'; record.size = [width, height];
      record.tag = element && node.namespaceURI === HTML && /^[a-z][a-z0-9]*$/.test(node.localName) && !OPAQUE.has(node.localName) && !DROP.has(node.localName) && node.localName !== 'iframe' ? node.localName : 'span';
      if (element) { const attrs = {}; for (const name of ['class', 'id']) { const value = node.getAttribute(name); if (value !== null && value.length <= 4096) attrs[name] = value; } record.attrs = attrs; record.display = getComputedStyle(node).display; }
      else record.display = 'inline-block';
      shapes.set(record.id, { size: record.size, display: element ? record.display : null });
    };
    const attributes = (node, base, imgChoice = undefined) => {
      const attrs = {}, html = node.namespaceURI === HTML;
      for (const attribute of node.attributes) {
        // GATE-bytes: a tooltip shows far less than 1 KB (GitHub rows carry 64 KiB commit-message titles).
        const name = attribute.name, lower = name.toLowerCase(), value = lower === 'title' ? attribute.value.slice(0, 1024) : attribute.value;
        // A style's inline pictures travel as resources: the bound applies to what is left of it.
        if (lower === 'style') { const style = inlineStyle(node, base); if (style && style.length <= 65536) attrs.style = style; continue; }
        if (!/^[a-zA-Z_:][-a-zA-Z0-9_:.]*$/.test(name) || name.length > 256 || value.length > 65536) continue;
        // MP-08/MP-11: SVG geometry is rendered content, not arbitrary metadata.
        // Keep the common 64 KiB bound above; HTML and unknown attributes still
        // use the smaller privacy cap.
        const geometry = node.namespaceURI === SVG && (lower === 'd' || lower === 'points');
        if (denied(lower) || !RENDERED.has(lower) && !geometry && !lower.startsWith('aria-') && value.length > 1024) continue;
        // Password and hidden values never leave (form state carries dots / nothing).
        if (lower === 'value' && html && node.localName === 'input' && (node.type === 'password' || node.type === 'hidden')) continue;
        // Presentation attributes may reference paint servers by fragment only; `class` is a selector token list
        // (never fetched by the browser) and commonly carries Tailwind arbitrary `url(...)` utility classes.
        if (lower !== 'class' && /url\s*\(/i.test(value) && !isAttrFragmentUrl(value)) continue;
        if (/javascript:/i.test(value)) continue;
        attrs[name] = value;
      }
      const href = node.getAttribute('href') ?? node.getAttribute('xlink:href');
      if (href !== null) {
        if (!html && isFragment(href, true)) attrs.href = href;
        // An external sprite (protocol 501): the fragment travels; the file is a sanitized resource (`res`).
        else if (!html && node.localName === 'use' && spriteKey(node) && isFragment(href.slice(href.indexOf('#')))) attrs.href = href.slice(href.indexOf('#'));
        // `#` keeps :link and never navigates. Protocol 629: a link the kernel saw visited from this origin is sent as
        // `""` instead, which the viewer draws :visited (its own document's URL).
        else if (html && ['a', 'area'].includes(node.localName)) attrs.href = visitedLinks?.has(node.href) ? '' : '#';
        // The value a stylesheet's href selector reads (see sanitizeMirrorCss), under the bounds of any other attribute.
        const own = node.getAttribute('href');
        if (valueNames.has('href') && own !== null && own.length <= 1024 && !/javascript:|url\s*\(/i.test(own)) attrs['chariox-href'] = own;
      }
      const src = valueNames.has('src') ? node.getAttribute('src') : null;
      if (src !== null && src.length <= 1024 && !/javascript:|url\s*\(/i.test(src)) attrs['chariox-src'] = src;
      if (html && node.localName === 'img') {
        const { density, intrinsic, dims } = imgChoice ?? imageChoice(node);
        if (density !== 1) attrs['chariox-density'] = String(density);
        if (intrinsic) attrs['chariox-intrinsic'] = intrinsic;
        const auto = autoSizes(node); if (auto) attrs['chariox-sizes'] = auto;
        if (dims) {
          if (dims[0] !== null && dims[0].length <= 1024 && !/javascript:|url\s*\(/i.test(dims[0])) attrs.width = dims[0]; else delete attrs.width;
          if (dims[1] !== null && dims[1].length <= 1024 && !/javascript:|url\s*\(/i.test(dims[1])) attrs.height = dims[1]; else delete attrs.height;
        }
      }
      if (html && node.localName === 'input' && attrs.type !== undefined) {
        // Keep password inputs as type="text" (never emit type=password to the viewer, while preserving
        // login form input[type=text] rules); drop unknown types (e.g. type="query") instead of fabricating
        // type="text", which would falsely match input[type=text] selectors.
        const lowered = attrs.type.toLowerCase();
        if (lowered === 'password') { attrs.type = 'text'; attrs['chariox-password'] = '1'; }
        else if (!INPUT_TYPES.has(lowered)) delete attrs.type;
      }
      const waapi = waapiByNode.get(node);
      if (waapi) attrs.style = `${attrs.style ? `${attrs.style.replace(/;+$/, '')};` : ''}${waapi}`;
      if (viewportHost(node)) attrs.style = `${attrs.style ? `${attrs.style};` : ''}position:fixed!important;inset:0 auto auto 0!important`;
      if (node.hasAttribute('contenteditable')) attrs.contenteditable = ['true', 'false', 'plaintext-only'].includes(node.contentEditable) ? node.contentEditable : (node.isContentEditable ? 'true' : 'false');
      return attrs;
    };
    // A password field renders dots of the same length; a hidden input is never shown; a file input's path never leaves.
    const formValue = node => node.type === 'password' ? '\u2022'.repeat(Math.min(String(node.value ?? '').length, 65536)) : node.type === 'hidden' || node.type === 'file' ? '' : String(node.value ?? '').slice(0, 65536);
    const formState = node => ({ value: formValue(node), checked: node.localName === 'option' ? node.selected : !!node.checked, selected_index: node.selectedIndex ?? -1, selection_start: node.selectionStart ?? null, selection_end: node.selectionEnd ?? null });
    // Last form state sent per field: a form op travels only when it changed (a
    // focused field would otherwise answer every credit at once: a busy loop),
    // and carries only the changed properties (protocol 489).
    let sentForms = new WeakMap();
    const formRecord = node => { const form = formState(node); sentForms.set(node, form); return form; };
    const formOp = (node, id, ops) => {
      const form = formState(node), sent = sentForms.get(node), changed = Object.fromEntries(Object.entries(form).filter(([name, value]) => !sent || sent[name] !== value));
      if (!Object.keys(changed).length) return;
      sentForms.set(node, form); ops.push({ op: 'form', id, form: changed });
    };
    // Protocol 492: UA state without an attribute footprint (open popover, modal dialog, indeterminate
    // checkbox, custom element definition), sampled like form state; protocol 501: custom validity
    // (setCustomValidity: :invalid with no message travelling); Row 2423: fullscreen state across
    // documents, frames, tiles, and shadow roots. Records carry non-default values only.
    const stateNodes = new Map(), fullscreenIds = new Set(), STATE_DEFAULT = { popover_open: false, modal: false, indeterminate: false, defined: true, custom_invalid: false, fullscreen: false };
    const VALIDATED = new Set(['input', 'select', 'textarea', 'button']);
    let sentStates = new Map();
    const stateful = node => node.nodeType === 1 && node.namespaceURI === HTML && (node.hasAttribute('popover') || node.localName === 'dialog' || VALIDATED.has(node.localName) || node.localName.includes('-'));
    const isFullscreen = node => {
      if (!node || node.nodeType !== 1) return false;
      try { return node.matches(':fullscreen'); } catch { return false; }
    };
    const stateOf = (node, kind) => {
      const out = { fullscreen: isFullscreen(node) };
      if (kind === 'element' && node.namespaceURI === HTML) {
        if (VALIDATED.has(node.localName)) out.custom_invalid = node.validity.customError;
        if (node.hasAttribute('popover')) out.popover_open = node.matches(':popover-open');
        if (node.localName === 'dialog') out.modal = node.matches(':modal');
        if (node.localName === 'input' && node.type === 'checkbox') out.indeterminate = node.indeterminate;
        if (node.localName.includes('-')) out.defined = node.matches(':defined');
      }
      return out;
    };
    const stateRecord = (node, record) => {
      const htmlElement = record.kind === 'element' && stateful(node);
      const state = stateOf(node, record.kind), shown = Object.fromEntries(Object.entries(state).filter(([name, value]) => value !== STATE_DEFAULT[name]));
      if (htmlElement) stateNodes.set(record.id, node);
      if (state.fullscreen) fullscreenIds.add(record.id);
      if (htmlElement || state.fullscreen) sentStates.set(record.id, state);
      if (Object.keys(shown).length) record.state = shown;
    };
    const stateOp = (node, id, ops) => {
      const kind = kindOf.get(id), htmlElement = kind === 'element' && stateful(node);
      const state = stateOf(node, kind), sent = sentStates.get(id) ?? {}, changed = Object.fromEntries(Object.entries(state).filter(([name, value]) => (sent[name] ?? STATE_DEFAULT[name]) !== value));
      if (htmlElement) stateNodes.set(id, node); else stateNodes.delete(id);
      if (state.fullscreen) fullscreenIds.add(id); else fullscreenIds.delete(id);
      if (htmlElement || state.fullscreen) sentStates.set(id, state); else sentStates.delete(id);
      if (Object.keys(changed).length) ops.push({ op: 'state', id, state: changed });
    };
    const reconcileFullscreen = ops => {
      const liveFs = new Set();
      for (const root of roots.values()) {
        if (root.nodeType !== 9 && root.nodeType !== 11) continue;
        let fs = null;
        try { fs = root.fullscreenElement ?? root.webkitFullscreenElement ?? null; } catch {}
        while (fs && fs.nodeType === 1) {
          const fid = mirrored(fs);
          if (fid) liveFs.add(fid);
          let deeper = null;
          try { deeper = fs.shadowRoot?.fullscreenElement ?? null; } catch {}
          fs = deeper && deeper !== fs ? deeper : null;
        }
      }
      for (const fid of [...fullscreenIds]) {
        if (liveFs.has(fid)) continue;
        fullscreenIds.delete(fid);
        const node = nodes.get(fid), kind = kindOf.get(fid);
        if (node && (kind === 'element' || kind === 'tile' || kind === 'frame')) stateOp(node, fid, ops);
      }
      for (const fid of liveFs) {
        if (fullscreenIds.has(fid)) continue;
        const node = nodes.get(fid), kind = kindOf.get(fid);
        if (node && (kind === 'element' || kind === 'tile' || kind === 'frame')) stateOp(node, fid, ops);
      }
    };
    // Adopted sheets have no mutation records: identity + rule count + disabled state + media each
    // drain, and their rule text when CDP reports a constructed sheet changed (replaceSync, rule edits).
    // A disabled sheet keeps its ordered slot as an empty sheet; a sheet's media list is its @media condition.
    // Row 1449: cache sanitized adopted sheet text per snapshot/drain pass so shadow-heavy pages
    // (e.g. 166 Carbon web components sharing 47 unique sheets on ibm.com) sanitize each sheet once
    // and pack repeated large sheets into sheet_table before crossing the 16 MiB CDP pipe limit.
    const sheetIds = new WeakMap(), adoptedTexts = new WeakMap(); let sheetSerial = 0, adoptedPass = null;
    let resolvedConstructed = new WeakMap(), checkedConstructed = new WeakMap();
    const pendingLossyRoots = new Set();
    const withAdoptedPass = fn => {
      const prev = adoptedPass;
      adoptedPass = { bySheet: new Map(), byRaw: new Map() };
      try { return fn(); } finally { adoptedPass = prev; }
    };
    const packRepeatedSheets = payload => {
      const counts = new Map();
      const count = text => { if (typeof text === 'string' && text.length >= 2048) counts.set(text, (counts.get(text) ?? 0) + 1); };
      const countRecord = r => { count(r.css); if (r.adopted) for (const t of r.adopted) count(t); };
      for (const r of payload.nodes ?? []) countRecord(r);
      for (const op of payload.ops ?? []) {
        if (op.op === 'children') for (const r of op.nodes) countRecord(r);
        else if (op.op === 'css') count(op.css);
        else if (op.op === 'adopted') for (const t of op.sheets) count(t);
      }
      const table = [], index = new Map();
      const intern = text => {
        if (typeof text !== 'string' || text.length < 2048 || (counts.get(text) ?? 0) < 2) return -1;
        let idx = index.get(text);
        if (idx === undefined) { idx = table.length; index.set(text, idx); table.push(text); }
        return idx;
      };
      const packRecord = r => {
        const i = intern(r.css); if (i >= 0) { delete r.css; r.sheet_idx = i; }
        if (r.adopted) r.adopted = r.adopted.map(t => { const j = intern(t); return j >= 0 ? { sheet_idx: j } : t; });
      };
      for (const r of payload.nodes ?? []) packRecord(r);
      for (const op of payload.ops ?? []) {
        if (op.op === 'children') for (const r of op.nodes) packRecord(r);
        else if (op.op === 'css') { const i = intern(op.css); if (i >= 0) { delete op.css; op.sheet_idx = i; } }
        else if (op.op === 'adopted') op.sheets = op.sheets.map(t => { const j = intern(t); return j >= 0 ? { sheet_idx: j } : t; });
      }
      if (table.length) payload.sheet_table = table;
      return payload;
    };
    const adoptedSource = (rootId, sheet, base) => {
      const text = sheetText(sheet, base);
      if (!LOSSY.test(text)) return text;
      if (rootId && checkedConstructed.get(sheet) !== text) pendingLossyRoots.add(rootId);
      const resolved = resolvedConstructed.get(sheet);
      return resolved && resolved.lossy === text ? resolved.raw : text;
    };
    const adopted = (root, rootId = mirrored(root)) => {
      const sheets = [];
      for (const sheet of root.adoptedStyleSheets ?? []) {
        try {
          const base = root.baseURI ?? document.baseURI, media = sheet.media.mediaText;
          if (sheet.disabled) { adoptedTexts.set(sheet, sheetText(sheet, base)); sheets.push(''); continue; }
          const doc = root.ownerDocument ?? root;
          const sheetKey = `${doc === document ? '0' : idOf(doc)}\0${base}\0${media}`;
          let cssOut = adoptedPass?.bySheet.get(sheet)?.get(sheetKey), shared = true;
          if (cssOut === undefined) {
            const text = adoptedSource(rootId, sheet, base);
            adoptedTexts.set(sheet, text);
            const rawKey = `${sheetKey}\0${text}`;
            cssOut = adoptedPass?.byRaw.get(rawKey);
            if (cssOut === undefined) {
              cssOut = sheetCss(media ? `@media ${media}{${text}}` : text, base, doc, root); shared = false;
              adoptedPass?.byRaw.set(rawKey, cssOut);
            }
            if (adoptedPass) {
              let byKey = adoptedPass.bySheet.get(sheet);
              if (!byKey) { byKey = new Map(); adoptedPass.bySheet.set(sheet, byKey); }
              byKey.set(sheetKey, cssOut);
            }
          }
          // Which of a shared text's images the viewer's density needs still depends on this root's elements.
          if (shared) loadViewerOptions(cssOut, doc, root);
          sheets.push(cssOut);
        } catch { sheets.push(''); }
      }
      if (root === document && scriptFonts.css) sheets.push(sheetCss(scriptFonts.css, document.baseURI, document));
      return sheets;
    };
    const adoptedSignature = root => (root.adoptedStyleSheets ?? []).map(sheet => { let id = sheetIds.get(sheet); if (!id) sheetIds.set(sheet, id = ++sheetSerial); return `${id}:${sheetSignature(sheet)}`; }).join(',') + (root === document && scriptFonts.css ? `,fonts:${scriptFonts.serial}` : '');
    const adoptedEdited = (rootEntries = roots) => {
      const edited = new Map(), out = new Set();
      for (const [id, root] of rootEntries) for (const sheet of root.adoptedStyleSheets ?? []) {
        if (!edited.has(sheet)) { let text = adoptedTexts.get(sheet); try { text = adoptedSource(id, sheet, root.baseURI ?? document.baseURI); } catch {} edited.set(sheet, text !== adoptedTexts.get(sheet)); }
        if (edited.get(sheet)) out.add(id);
      }
      return out;
    };
    const lossyRootNodes = entries => (Array.isArray(entries) ? entries : []).map(entry => {
      if (!Array.isArray(entry)) return null;
      const [id, isDoc] = entry, root = nodes.get(id);
      const el = isDoc ? (root?.nodeType === 9 ? root.documentElement : null) : (root?.nodeType === 11 ? root.host : null);
      return el?.isConnected ? el : null;
    });
    const applyConstructedSources = entries => {
      const touched = new Set();
      for (const entry of Array.isArray(entries) ? entries : []) {
        if (!Array.isArray(entry)) continue;
        const [id, result] = entry, root = nodes.get(id);
        if (!root || (root.nodeType !== 9 && root.nodeType !== 11)) continue;
        const sheets = root.adoptedStyleSheets;
        if (!sheets?.length) continue;
        const base = root.baseURI ?? document.baseURI;
        const currentTexts = [];
        for (let i = 0; i < sheets.length; i++) {
          let text = '';
          try { text = sheetText(sheets[i], base); } catch {}
          currentTexts.push(text);
          if (LOSSY.test(text)) {
            checkedConstructed.set(sheets[i], text);
            resolvedConstructed.delete(sheets[i]);
          }
        }
        if (result && result.len === sheets.length && Array.isArray(result.items)) {
          for (const item of result.items) {
            if (!Array.isArray(item)) continue;
            const [idx, lossy, raw] = item;
            if (!Number.isInteger(idx) || idx < 0 || idx >= sheets.length || typeof lossy !== 'string' || typeof raw !== 'string') continue;
            if (currentTexts[idx] === lossy) resolvedConstructed.set(sheets[idx], { lossy, raw });
          }
        }
        touched.add(id);
      }
      if (!touched.size) return { ops: [], resources: [] };
      const allRoots = new Map(roots);
      for (const id of touched) { const r = nodes.get(id); if (r) allRoots.set(id, r); }
      return withAdoptedPass(() => {
        const edited = adoptedEdited(allRoots);
        const ops = [];
        for (const [id, root] of allRoots) {
          if (!edited.has(id)) continue;
          if (roots.has(id)) rootSignatures.set(id, adoptedSignature(root));
          ops.push({ op: 'adopted', id, sheets: adopted(root, id) });
        }
        const resources = newResources; newResources = [];
        return packRepeatedSheets({ ops, resources });
      });
    };
    // Rule count ('x' when cross-origin rules are unreadable) and, independently, the disabled state and the
    // CSSOM media list (`sheet.media.mediaText = ...` / appendMedium make no mutation and no CSS event).
    const ruleCount = sheet => { try { return String(sheet.cssRules.length); } catch { return 'x'; } };
    // Track loaded @import sub-sheets (depth-bounded) so drain() detects when a pending @import settles.
    const importState = (sheet, depth = 0, seen = new WeakSet()) => {
      if (!sheet || depth >= 8 || seen.has(sheet)) return '';
      seen.add(sheet);
      let rules;
      try { rules = sheet.cssRules; } catch { return ''; }
      const LayerRule = sheet.ownerNode?.ownerDocument?.defaultView?.CSSLayerStatementRule ?? (typeof CSSLayerStatementRule === 'function' ? CSSLayerStatementRule : null);
      let parts = '';
      for (const rule of rules) {
        if (rule.type === 3) {
          parts += rule.styleSheet ? `1(${importState(rule.styleSheet, depth + 1, seen)})` : '0';
          continue;
        }
        if (!(LayerRule && rule instanceof LayerRule)) break;
      }
      return parts;
    };
    const sheetSignature = sheet => `${ruleCount(sheet)}:${sheet.disabled}:${sheet.media.mediaText}:${importState(sheet)}`;
    // @import rules lead, after any @layer statements (`@layer a; @import ...`).
    const imports = sheet => { try { const LayerRule = sheet?.ownerNode?.ownerDocument?.defaultView?.CSSLayerStatementRule ?? CSSLayerStatementRule; for (const rule of sheet?.cssRules ?? []) { if (rule.type === 3) return true; if (!(rule instanceof LayerRule)) return false; } } catch {} return false; };
    const styleRecord = (node, record) => {
      record.tag = 'style'; record.attrs = {};
      const sheet = node.sheet, media = sheet ? sheet.media.mediaText : node.getAttribute('media'); record.css = '';
      if (media && media.length <= 4096) record.attrs.media = media;
      let external = null;
      if (sheet) {
        if (sheet.disabled) record.attrs.media = 'not all';
        try { record.css = css(sheet, sheet.href ?? node.baseURI); } catch { const from = readByKernel(sheet, node.baseURI); if (from) { pendingSheets.push({ id: record.id, ...from, top: topRoot(node) }); external = from.text ?? from.url; } }
      }
      if (record.css.length > CSS_BUDGET) throw new Error('mirror2:byte_budget');
      styleNodes.set(record.id, { node, signature: sheet ? sheetSignature(sheet) : '', text: record.css, media: record.attrs.media ?? null, imports: imports(sheet), external });
      if (sheet && record.css) { const used = firstPaintCss(node, sheet, sheet.href ?? node.baseURI, record.css); if (used !== record.css) { fullSheets.set(record.id, record.css); record.css = used; } }
    };
    // One node of a walk: its record (null when it is not mirrored) and, in `walk.then`, what follows it (its children).
    const visit = (node, parent, depth, walk) => {
      if (parent && (!nodes.has(parent) || ['tile', 'mask'].includes(kindOf.get(parent)))) return null;
      const type = node.nodeType;
      if (type !== 1 && type !== 3 && type !== 9 && type !== 11) return null;
      if (depth > DEPTH) return null;
      const id = idOf(node), record = { id, parent, kind: 'element' };
      if (type === 3) {
        if (node.parentNode?.localName === 'style') return null;
        record.kind = 'text'; record.text = node.data;
        spend(32 + (record.text?.length ?? 0)); remember(record, node); return record;
      }
      if (type === 9 || type === 11) {
        record.kind = type === 9 ? 'document' : 'shadow'; collectClocks(node);
        const sheets = adopted(node, id); if (sheets.length) record.adopted = sheets;
        // Protocol 981: a frame document's own mode (the viewer builds frame documents in no-quirks mode unless told).
        if (type === 9) { const mode = documentMode(node); if (mode !== 'no-quirks') record.document_mode = mode; }
        if (type === 9 && node !== document) { const fragment = fragmentOf(node); fragments.set(id, fragment); if (fragment) record.fragment = fragment; }
        spend(32); remember(record, node);
        walk.then = { node, id, kind: record.kind, depth, root: true }; return record;
      }
      const tag = node.localName, ns = node.namespaceURI, base = node.baseURI;
      if (ns === HTML) {
        if (DROP.has(tag)) return null;
        if (tag === 'link' && !isStylesheetLink(node)) return null;
      } else if (ns === SVG) { if (!SVG_TAGS.has(tag)) { if (tag !== 'foreignObject') return null; } }
      else if (ns === MATH) { if (!MATH_TAGS.has(tag)) return null; }
      else return null;
      if (secretElement(node)) { maskRecord(node, record); spend(64); remember(record, node); return record; }
      if (closedHosts.has(node)) { opaqueRecord(node, record, 'closed_shadow'); if (isFullscreen(node)) stateRecord(node, record); spend(64); remember(record, node); return record; }
      if (ns === HTML && (tag === 'style' || tag === 'link')) { styleRecord(node, record); spend(64 + record.css.length, 64 + CSS_BUDGET); remember(record, node); return record; }
      if (ns === SVG && tag === 'style') { styleRecord(node, record); record.ns = 'svg'; spend(64 + record.css.length, 64 + CSS_BUDGET); remember(record, node); return record; }
      if (ns === SVG && tag === 'foreignObject' || ns === HTML && OPAQUE.has(tag)) {
        opaqueRecord(node, record, tag === 'canvas' || tag === 'video' || tag === 'audio' ? 'opaque_media' : 'opaque_plugin');
        // A video's poster travels as a resource key, as an image's source does: a tile without a still (a transformed or
        // cross-origin video, airbnb's icons) shows what Chrome draws before playback instead of an empty box.
        const poster = posterKey(node); if (poster) { record.res = poster; resOf.set(id, poster); }
        if (isFullscreen(node)) stateRecord(node, record);
        spend(64); remember(record, node); return record;
      }
      if (ns === HTML && !/^[a-z][a-z0-9-]*$/.test(tag)) { record.tag = 'span'; } else record.tag = tag;
      if (ns === SVG) record.ns = 'svg'; else if (ns === MATH) record.ns = 'math';
      const imgChoice = ns === HTML && tag === 'img' ? imageChoice(node) : undefined;
      record.attrs = attributes(node, base, imgChoice); stampClocks(node, record.attrs);
      if (ns === HTML && tag === 'iframe') {
        let nested = null; try { nested = node.contentDocument; } catch {}
        // Cross-origin: the kernel mirrors it through the frame's own CDP session
        // (or paints it as a protected opaque region when that is unavailable).
        if (!nested?.documentElement) { const [, , width, height] = box(node); record.kind = 'frame'; record.foreign = true; record.size = [width, height]; if (isFullscreen(node)) stateRecord(node, record); spend(64); remember(record, node); foreign.add(id); return record; }
        record.kind = 'frame'; record.tag = 'iframe';
        if (isFullscreen(node)) stateRecord(node, record);
        spend(64); remember(record, node);
        walk.then = { id, depth, nested }; return record;
      }
      if (imgChoice) { const key = imageKey(node, imgChoice); if (key) { record.res = key; resOf.set(id, key); } }
      if (ns === HTML && tag === 'input' && node.type === 'image') { const key = inputImageKey(node); if (key) { record.res = key; resOf.set(id, key); } }
      if (record.attrs['chariox-density']) densityOf.set(id, record.attrs['chariox-density']);
      if (record.attrs['chariox-intrinsic']) intrinsicOf.set(id, record.attrs['chariox-intrinsic']);
      if (imgChoice && (Object.hasOwn(record.attrs, 'width') || Object.hasOwn(record.attrs, 'height'))) dimOf.set(id, [record.attrs.width ?? null, record.attrs.height ?? null]);
      if (imgChoice) syncPictureTracking(id, node, imgChoice);
      if (ns === SVG && (tag === 'image' || tag === 'use')) { const key = tag === 'image' ? svgImageKey(node) : spriteKey(node); if (key) { record.res = key; resOf.set(id, key); } }
      if (ns === HTML && formControl(node)) record.form = formRecord(node);
      if (stateful(node) || isFullscreen(node)) stateRecord(node, record);
      const scrollPos = node === node.ownerDocument?.documentElement && node.ownerDocument.defaultView ? [node.ownerDocument.defaultView.scrollX, node.ownerDocument.defaultView.scrollY] : [node.scrollLeft, node.scrollTop];
      if (scrollPos[0] || scrollPos[1]) { record.scroll = scrollPos; scrolledIds.add(id); }
      spend(64 + JSON.stringify(record.attrs).length);
      remember(record, node);
      if (tag.includes('-') && !node.shadowRoot) { pendingHosts.set(id, node); closedTodo.add(node); }
      // A built-in host's closed root leaves its light DOM empty (a consent manager's banner, for one): the kernel checks those once.
      // Row 489: empty includes whitespace text only (Chromium's PDF document is such a body, its viewer iframe in the closed root).
      else if (ns === HTML && SHADOW_HOSTS.has(tag) && !node.shadowRoot && !node.firstElementChild && !/\S/.test(node.textContent)) closedTodo.add(node);
      if (walk.defer && ns === HTML && node.firstChild && !formControl(node)) { const box = deferredBox(node, walk.defer); if (box) record.deferred = box; }
      else if (walk.stream && !walk.defer && deferral?.walked && !flushRequested && !promoted.has(node) && ns === HTML && node.firstChild && !formControl(node) && node !== document.documentElement && node !== document.body && node !== document.head && !node.shadowRoot && node.getRootNode() === document && !['style', 'link', 'script'].includes(tag)) {
        const b = bandBounds(), r = node.getBoundingClientRect();
        if (r.height > 0 && (r.top > innerHeight + b.below || r.bottom < -b.above)) {
          deferral.scanned.add(node);
          const box = deferredBox(node, deferral);
          if (box) record.deferred = box;
        }
      }
      walk.then = { node, id, kind: record.kind, depth, root: false, later: !!record.deferred }; return record;
    };
    // The children a walk reaches: a snapshot of the list, then those appended while it ran (a parsing document).
    // A child removed, moved or already serialized by a drain's diff meanwhile is skipped, never introduced twice.
    const nextChild = frame => {
      const { node, id, list } = frame;
      while (!frame.done) {
        if (frame.index === list.length) {
          // Children appended (or the list changed) while the walk was suspended: walk the ones not seen yet.
          const live = node.childNodes;
          if (live.length === list.length && list.every((child, i) => live[i] === child)) { frame.done = true; break; }
          frame.seen ??= new Set(); for (const child of list) frame.seen.add(child);
          frame.list = [...live]; frame.index = 0;
          return nextChild(frame);
        }
        if (nodes.get(id) !== node || kindOf.get(id) !== frame.kind) { frame.done = true; break; }
        const child = list[frame.index++];
        if (frame.seen?.has(child) || child.parentNode !== node || node.nodeType === 9 && child.nodeType !== 1) continue;
        // Published elsewhere and moved here: this parent's diff carries the move once the walk closes it.
        const existing = mirrored(child);
        if (existing) { if (parentOf.get(existing) !== id) dirty.children.add(node); continue; }
        return child;
      }
      if (frame.shadow) { frame.shadow = false; const root = node.shadowRoot; if (root && nodes.get(id) === node && !mirrored(root)) return root; }
      return null;
    };
    // Pre-order records; a record's children are the following records naming it. An explicit stack (not nested
    // generators, whose every record passes through each enclosing level). Each visit first yields null: even
    // dropped nodes consume a bounded amount of the caller's task.
    // A viewport-first walk (`defer`) queues the frames of deferred elements and walks them once the
    // initial viewport is serialized (`defer.walked`), prioritizing deferred subtrees currently
    // intersecting or nearest to the live viewport so scrolling ahead never waits on off-screen DOM.
    const serializeTree = (node, parent, depth = 0, defer = null, streamWalk = false) => {
      const stack = [], later = [], walk = { then: null, defer, stream: streamWalk };
      let pending = { node, parent, depth }, fresh = true;
      // Row 2134: the waiting frames are ranked together, nearest last, and taken from the end. Ranking all of them again for
      // each one taken made a list of 10,000 entries block its page for seconds per credit. A scroll or a new window size ranks
      // again at once; other layout changes do after a moment, so ranking stays a small part of the page's time.
      // Whenever `ranked !== null`, every entry in `later` has `rank` and `inBand` and `later` is sorted by `nearestLast`.
      let ranked = null, rankedAt = 0, rankCost = 0;
      const invalidateRank = () => { ranked = null; };
      const viewportRank = (el, id) => {
        if (!el?.isConnected || nodes.get(id) !== el || typeof el.getBoundingClientRect !== 'function') return [2, Infinity, 0];
        const r = el.getBoundingClientRect();
        if (!r.width && !r.height) return [2, Infinity, 0];
        if (r.bottom > 0 && r.top < innerHeight && r.right > 0 && r.left < innerWidth) return [0, 0, 0];
        const dy = r.bottom <= 0 ? -r.bottom : r.top >= innerHeight ? r.top - innerHeight : 0;
        const dx = r.right <= 0 ? -r.right : r.left >= innerWidth ? r.left - innerWidth : 0;
        const dir = r.bottom <= 0 ? -1 : r.top >= innerHeight ? 1 : 0;
        return [1, dy + dx, dir];
      };
      const entryInBand = entry => {
        if (!entry) return false;
        if (flushRequested || entry.urgent) return true;
        const [tier, dist, dir] = entry.rank ?? [2, Infinity, 0];
        if (tier === 0) return true;
        if (tier > 1) return false;
        const { above, below } = bandBounds();
        return dir < 0 ? dist <= above : dist <= below;
      };
      const rankOne = entry => {
        entry.rank = entry.urgent ? [0, 0, 0] : viewportRank(entry.node, entry.id);
        entry.inBand = entryInBand(entry);
      };
      const nearestLast = (a, b) => (a.inBand === b.inBand ? 0 : a.inBand ? 1 : -1) || b.rank[0] - a.rank[0] || (a.rank[1] === b.rank[1] ? b.order - a.order : a.rank[1] < b.rank[1] ? 1 : -1);
      const queueLater = entry => {
        if (ranked === null) { later.push(entry); return; }
        rankOne(entry);
        let lo = 0, hi = later.length;
        while (lo < hi) {
          const mid = (lo + hi) >> 1;
          if (nearestLast(later[mid], entry) <= 0) lo = mid + 1;
          else hi = mid;
        }
        later.splice(lo, 0, entry);
      };
      const close = frame => {
        if (!frame.opened) return;
        open.delete(frame.id);
        if (partialOpen.delete(frame.id)) closedPartials.add(frame.id);
      };
      const flushThen = () => {
        const then = walk.then;
        if (!then) return false;
        walk.then = null;
        if (then.nested) {
          if (nodes.get(then.id)?.contentDocument === then.nested && !mirrored(then.nested)) {
            open.add(then.id); stack.push({ id: then.id, depth: then.depth, nested: then.nested, opened: true });
          }
          return true;
        }
        if (nodes.get(then.id) !== then.node || !then.root && kindOf.get(then.id) !== then.kind) return true;
        if (then.root) { watch(then.node, then.id); rootSignatures.set(then.id, adoptedSignature(then.node)); }
        open.add(then.id);
        const frame = { order: later.length, node: then.node, id: then.id, kind: then.kind, depth: then.depth, list: [...then.node.childNodes], index: 0, seen: null, done: false, shadow: !then.root, opened: true };
        if (then.later) { partialOpen.add(then.id); queueLater(frame); }
        else stack.push(frame);
        return true;
      };
      // Promote any deferred ancestor of a newly focused/selected element (Tab, screen reader, anchor) immediately.
      const promoteNode = target => {
        if (!target || !later.length) return false;
        let hit = false;
        for (let cur = target, d = 0; cur && d < DEPTH; d++, cur = cur.parentNode ?? cur.host ?? null) {
          promoted.add(cur);
          const idx = later.findIndex(e => e.node === cur);
          if (idx >= 0) {
            const [entry] = later.splice(idx, 1);
            entry.urgent = true; entry.rank = [0, 0, 0]; entry.inBand = true;
            later.push(entry); ranked = null;
            hit = true;
          }
        }
        return hit;
      };
      const rankLater = () => {
        const now = performance.now(), b = bandBounds();
        const view = `${scrollX},${scrollY},${innerWidth},${innerHeight},${visualViewport?.scale ?? 1},${viewportScrollGen},${scrolls},${Math.round(b.above)},${Math.round(b.below)},${flushRequested ? 1 : 0}`;
        if (ranked === view && now - rankedAt < Math.max(100, rankCost * 10)) return;
        for (const entry of later) rankOne(entry);
        later.sort(nearestLast);
        ranked = view; rankedAt = performance.now(); rankCost = rankedAt - now;
      };
      const hasInBand = () => {
        if (flushRequested) return stack.length > 0 || Boolean(pending) || later.length > 0;
        if (stack.length > 0 || pending) return true;
        if (!later.length) return false;
        rankLater();
        return entryInBand(later.at(-1));
      };
      const reprioritize = () => {
        if (!deferral?.walked || !stack.length || !later.length || stack[0].node?.nodeType !== 1) return;
        flushThen();
        if (!stack.length || !later.length || stack[0].node?.nodeType !== 1) return;
        if (viewportRank(stack[0].node, stack[0].id)[0] === 0) return;
        rankLater();
        if (later.at(-1).rank[0] !== 0) return;
        queueLater({ node: stack[0].node, id: stack[0].id, order: stack[0].order, frames: stack.splice(0), pending, fresh });
        pending = null; fresh = false;
      };
      const hasInStack = () => stack.length > 0 || Boolean(pending);
      const iterator = {
        [Symbol.iterator]() { return iterator; },
        reprioritize,
        hasInBand,
        hasInStack,
        promoteNode,
        invalidateRank,
        next() {
          for (;;) {
            if (fresh) { fresh = false; return { value: null, done: false }; }
            if (flushThen()) continue;
            if (pending) {
              const { node: next, parent: under, depth: at } = pending; pending = null;
              const parentNode = under ? nodes.get(under) : null;
              if (under && (!parentNode || mirrored(next) || next.parentNode !== parentNode && !(next.nodeType === 11 && next.host === parentNode) && !(next.nodeType === 9 && parentNode.localName === 'iframe' && next === parentNode.contentDocument))) continue;
              const record = visit(next, under, at, walk);
              if (record) return { value: record, done: false };
              continue;
            }
            const frame = stack.at(-1);
            if (!frame) {
              if (defer && !defer.walked) {
                defer.walked = true; walk.defer = null;
                if (later.length) return { value: null, done: false };
                return { value: undefined, done: true };
              }
              if (later.length) {
                rankLater();
                if (streamWalk && deferral?.walked && !entryInBand(later.at(-1))) return { value: null, done: false, paused: true };
                const next = later.pop();
                if (next.frames) { stack.push(...next.frames); pending = next.pending; fresh = next.fresh; }
                else { next.list = [...next.node.childNodes]; stack.push(next); }
                continue;
              }
              return { value: undefined, done: true };
            }
            let child = null;
            if (frame.nested) { child = frame.nested; frame.nested = null; } else if (frame.list) child = nextChild(frame);
            if (child) { pending = { node: child, parent: frame.id, depth: frame.depth + 1 }; fresh = true; continue; }
            stack.pop(); close(frame);
          }
        },
        return() {
          for (const frame of stack) close(frame);
          for (const entry of later) {
            if (entry.frames) { for (const frame of entry.frames) close(frame); }
            else close(entry);
          }
          stack.length = 0; later.length = 0; pending = null; walk.then = null; fresh = false; ranked = null;
          return { value: undefined, done: true };
        },
      };
      return iterator;
    };
    // MP-08/MP-10 protocol 629: the elements whose box meets the viewport (a quarter screen above and below), with
    // their ancestors across shadow roots; every element the scan saw that is not among them may be deferred.
    // Sheets and SVG definitions style or paint what is on screen from anywhere: they and their ancestors are walked.
    let viewportFirst = false, deferral = null, visitedLinks = null;
    // Protocol 629: the kernel saw `url` visited from `origin` after the snapshot; this page's links to it re-mark as
    // ordinary href changes.
    const visited = (origin, url) => {
      if (!visitedLinks || origin !== location.origin || visitedLinks.has(url)) return false;
      visitedLinks.add(url);
      let marked = false;
      for (const root of roots.values()) for (const link of root.querySelectorAll?.('a[href], area[href]') ?? []) {
        if (link.href !== url || !mirrored(link)) continue;
        if (!dirty.attrs.has(link)) dirty.attrs.set(link, new Set());
        dirty.attrs.get(link).add('href'); marked = true;
      }
      if (marked) wake();
      return marked;
    };
    const unserializedAncestor = el => {
      let depth = 0;
      for (let n = el; n && n.nodeType === 1; n = n.parentNode?.nodeType === 1 ? n.parentNode : n.parentNode?.host ?? null) {
        if (++depth >= DEPTH) return true;
        const t = n.localName, ns = n.namespaceURI;
        if (ns === HTML && (DROP.has(t) || OPAQUE.has(t) || t === 'style' || t === 'iframe')) return true;
        if (ns === SVG && (t === 'style' || t === 'foreignObject' || !SVG_TAGS.has(t))) return true;
        if (ns === MATH && !MATH_TAGS.has(t)) return true;
        if (ns !== HTML && ns !== SVG && ns !== MATH) return true;
        if (secretElement(n) || closedHosts.has(n)) return true;
      }
      return false;
    };
    const viewportScan = () => {
      const scanned = new WeakSet(), shown = new WeakSet(), top = -innerHeight / 4, bottom = innerHeight * 1.25, right = innerWidth;
      const show = element => { for (let n = element; n && !shown.has(n); n = n.parentNode ?? n.host ?? null) shown.add(n); };
      let totalNodes = 0, totalText = 0;
      const scan = list => {
        for (const element of list) {
          totalNodes++;
          scanned.add(element);
          for (const child of element.childNodes ?? []) {
            if (child.nodeType !== 3) continue;
            const len = typeof child.length === 'number' ? child.length : (child.data?.length ?? 0);
            if (32 + len > 1024 * 1024 && !unserializedAncestor(element)) throw new Error('mirror2:byte_budget');
            totalText += len;
          }
          const r = element.getBoundingClientRect();
          if (r.bottom > top && r.top < bottom && r.right > 0 && r.left < right) show(element);
          if (element.shadowRoot) scan(element.shadowRoot.querySelectorAll('*'));
        }
      };
      scan(document.getElementsByTagName('*'));
      // Reject deferred over-budget documents before shipping a viewport-first snapshot + tiles packet
      // that continuation drain() would immediately discard with byte_budget / node_budget.
      if (totalNodes > NODE_BUDGET || totalText > BYTE_BUDGET) {
        let countedNodes = 0, countedBytes = 0;
        const verify = list => {
          for (const element of list) {
            if (unserializedAncestor(element)) continue;
            if (++countedNodes > NODE_BUDGET) throw new Error('mirror2:node_budget');
            for (const child of element.childNodes ?? []) {
              if (child.nodeType !== 3) continue;
              const len = typeof child.length === 'number' ? child.length : (child.data?.length ?? 0);
              countedNodes++;
              countedBytes += 32 + len;
              if (countedNodes > NODE_BUDGET) throw new Error('mirror2:node_budget');
              if (countedBytes > BYTE_BUDGET) throw new Error('mirror2:byte_budget');
            }
            if (element.shadowRoot) verify(element.shadowRoot.querySelectorAll('*'));
          }
        };
        verify(document.getElementsByTagName('*'));
      }
      if (document.head) show(document.head);
      for (const element of document.querySelectorAll('style, link[rel~="stylesheet" i], svg defs, svg symbol, svg linearGradient, svg radialGradient, svg clipPath, svg mask, svg filter, svg pattern, svg marker')) show(element);
      return { scanned, shown, flow: new Map(), walked: false };
    };
    // A deferred element keeps its box while its children wait: [x, y, width, height] in document CSS px, the CSS
    // height (its own box-sizing) that holds it, and its top and bottom margins with those of the children that
    // collapse through it; no box (null) for display: none. Only a block-level box in normal block flow whose
    // off-screen ancestors are too, so its width comes from what stays on screen; the viewer checks every box before
    // it hands over. Values are layout units (1/64 px): rounding would add up over hundreds of boxes.
    const isFlexColumn = style => style.display === 'flex' && style.flexDirection === 'column' && style.flexWrap === 'nowrap' && style.writingMode === 'horizontal-tb';
    const stretchedFlexItem = (style, parentStyle) => ['normal', 'stretch'].includes(style.alignSelf === 'auto' ? parentStyle.alignItems : style.alignSelf);
    const deferredBox = (node, defer) => {
      if (!defer.scanned.has(node) || defer.shown.has(node) || node.shadowRoot || node.getRootNode() !== document) return null;
      const style = getComputedStyle(node), round = v => Math.round(v * 64) / 64;
      if (style.display === 'none') return [0, 0, 0, 0, null, 0, 0];
      const parent = node.parentElement; if (!parent) return null;
      if (!inFlow(parent, defer) || !['block', 'flow-root', 'list-item', 'flex', 'grid', 'table'].includes(style.display) || style.float !== 'none' || !['static', 'relative'].includes(style.position) || style.transform !== 'none') return null;
      const r = node.getBoundingClientRect(); if (!r.height) return null;
      const parentStyle = getComputedStyle(parent);
      let top, bottom;
      if (isFlexColumn(parentStyle)) {
        // A flex-column item keeps its box when stretched across the column without flex-basis/grow/order overrides.
        // Flex items establish a formatting context, so descendant margins never collapse through them.
        if (!stretchedFlexItem(style, parentStyle) || style.flexBasis !== 'auto' || parseFloat(style.flexGrow) !== 0 || style.order !== '0' || style.writingMode !== 'horizontal-tb') return null;
        const pr = parent.getBoundingClientRect();
        const pContentW = pr.width - parseFloat(parentStyle.paddingLeft) - parseFloat(parentStyle.paddingRight) - parseFloat(parentStyle.borderLeftWidth) - parseFloat(parentStyle.borderRightWidth);
        const expectedW = pContentW - parseFloat(style.marginLeft) - parseFloat(style.marginRight);
        if (Math.abs(r.width - expectedW) > 1) return null;
        top = parseFloat(style.marginTop); bottom = parseFloat(style.marginBottom);
        if (!(top >= 0) || !(bottom >= 0)) return null;
      } else {
        top = collapsed(node, style, r, 'Top'); bottom = collapsed(node, style, r, 'Bottom');
        if (top === null || bottom === null) return null;
      }
      const edges = style.boxSizing === 'border-box' ? 0 : ['paddingTop', 'paddingBottom', 'borderTopWidth', 'borderBottomWidth'].reduce((sum, name) => sum + parseFloat(style[name]), 0);
      return [round(r.x + scrollX), round(r.y + scrollY), round(r.width), round(r.height), round(Math.max(0, r.height - edges)), round(top), round(bottom)];
    };
    // A container whose children's widths come from it: a block container or nowrap flex column, on screen or itself sized by such a one.
    const inFlow = (element, defer) => {
      let flow = defer.flow.get(element);
      if (flow === undefined) {
        const style = getComputedStyle(element), parent = element.parentElement, parentStyle = parent ? getComputedStyle(parent) : null;
        const stretched = !parentStyle || !isFlexColumn(parentStyle) || stretchedFlexItem(style, parentStyle);
        flow = (['block', 'flow-root', 'list-item'].includes(style.display) || isFlexColumn(style)) && stretched && (defer.shown.has(element) || !parent || style.float === 'none' && ['static', 'relative'].includes(style.position) && inFlow(parent, defer));
        defer.flow.set(element, flow);
      }
      return flow;
    };
    // The margin a box and its first (last) in-flow children share on one side: a child flush with that edge of a box
    // without padding or border there collapses through it. A negative margin in the chain is not deferred (null).
    const collapsed = (node, style, rect, side) => {
      let margin = parseFloat(style[`margin${side}`]), at = node, atStyle = style, atRect = rect;
      for (let depth = 0; depth < 32 && margin >= 0; depth++) {
        if (parseFloat(atStyle[`padding${side}`]) || parseFloat(atStyle[`border${side}Width`])) break;
        let child = side === 'Top' ? at.firstChild : at.lastChild;
        while (child && (child.nodeType === 8 || child.nodeType === 3 && !child.data.trim())) child = side === 'Top' ? child.nextSibling : child.previousSibling;
        if (child?.nodeType !== 1) break;
        const childStyle = getComputedStyle(child), childRect = child.getBoundingClientRect();
        if (!['block', 'flow-root', 'list-item', 'flex', 'grid', 'table'].includes(childStyle.display) || childStyle.float !== 'none' || !['static', 'relative'].includes(childStyle.position)) break;
        if (Math.abs(side === 'Top' ? childRect.top - atRect.top : childRect.bottom - atRect.bottom) > 0.01) break;
        const own = parseFloat(childStyle[`margin${side}`]); if (own < 0) return null;
        margin = Math.max(margin, own);
        at = child; atStyle = childStyle; atRect = childRect;
      }
      return margin >= 0 ? margin : null;
    };
    const serialize = (node, parent, out, depth = 0) => {
      for (const record of serializeTree(node, parent, depth)) if (record) out.push(record);
      return mirrored(node) ?? null;
    };
    // MP-08/MP-10: ordinary documents stay atomic up to 8 MiB of records. A
    // head/header prefix is not a usable navigation. Large documents keep the
    // bounded viewport prefix and viewer-driven continuations. The 532 transport
    // interleaves every reply in 16 KiB frames; atomic here never means one wire write.
    const chunk = (visits = 4096, minimum = 256) => {
      continuation?.reprioritize?.();
      const atomic = !progressive, limit = atomic ? 8 * 1024 * 1024 : 128 * 1024;
      const out = [], end = performance.now() + 8, viewport = deferral && !deferral.walked; let bytes = budget.bytes;
      for (let i = 0; continuation && i < (atomic ? 40000 : visits); i++) {
        const item = continuation.next();
        if (item.done) { continuation = null; break; }
        if (item.paused) break;
        if (item.value) out.push(item.value);
        // The viewport is complete: the deferred subtrees follow in bounded credits, after the handover.
        if (viewport && deferral.walked) { progressive = true; break; }
        // Carry bounded head CSS with the first large-document viewport prefix
        // (browserux 91599e472); ordinary resets count it inside their 8 MiB cap.
        if (!atomic && budget.bytes <= HEAD_BYTES && !(document.body && mirrored(document.body))) bytes = budget.bytes;
        // Open shadow trees are absent from the native element count. The node
        // backstop and byte cap switch those documents to bounded continuation too.
        if (budget.nodes >= 20000 || budget.bytes - bytes >= limit) progressive = true;
        if (!atomic && i >= minimum - 1 && performance.now() >= end || budget.bytes - bytes >= limit || atomic && budget.nodes >= 20000) break;
      }
      return out;
    };
    const continuationOps = records => {
      const ops = []; let op, fresh;
      for (const record of records) {
        if (!op || record.parent !== op.id && !fresh.has(record.parent)) {
          // The first build goes on: like a reset, these records list every animation their elements still have.
          op = { op: 'children', id: record.parent, children: [], nodes: [], continued: true };
          fresh = new Set(); ops.push(op);
        }
        op.nodes.push(record); fresh.add(record.id);
      }
      for (const op of ops) {
        op.children = [...kids.get(op.id) ?? []];
        if (open.has(op.id)) { op.partial = true; partialOpen.add(op.id); }
        else closedPartials.delete(op.id);
      }
      if (closedPartials.size) {
        for (const id of closedPartials) {
          if (nodes.has(id) && !open.has(id)) ops.push({ op: 'children', id, children: [...kids.get(id) ?? []], nodes: [], continued: true });
        }
        closedPartials.clear();
      }
      return ops;
    };
    const rootSignatures = new Map();
    const replaceNode = node => { const id = mirrored(node); if (!id) return; const parent = nodes.get(parentOf.get(id)); forget(id); if (parent) dirty.children.add(parent); };
    const insideMask = node => { for (let n = node, depth = 0; n && depth < DEPTH; depth++) { const id = mirrored(n); if (id && kindOf.get(id) === 'mask') return n; n = n.assignedSlot ?? n.parentNode ?? (n.nodeType === 11 ? n.host : null); } return null; };
    const deepActive = () => {
      let node = document.activeElement;
      for (let depth = 0; depth < 128; depth++) {
        let next = node?.shadowRoot?.activeElement;
        try { next ??= node?.localName === 'iframe' ? node.contentDocument?.activeElement : null; } catch {}
        if (!next || next === node) break;
        node = next;
      }
      return node;
    };
    const snapElementSelection = (doc, range, backward) => {
      const root = doc.documentElement ?? doc.body;
      if (!root || !range) return null;
      const texts = [];
      let state = 0;
      const isMirroredHost = node => node?.nodeType === 1 && !!node.shadowRoot && !!mirrored(node.shadowRoot);
      let partialHost = null, includedHostChildren = null, excludedHostChildren = null;
      if (isMirroredHost(range.startContainer) && range.startContainer === range.endContainer) {
        const len = range.startContainer.childNodes.length;
        if (range.startOffset > 0 || range.endOffset < len) {
          partialHost = range.startContainer;
          includedHostChildren = new Set(Array.from(partialHost.childNodes).slice(range.startOffset, range.endOffset));
        }
      } else {
        if (isMirroredHost(range.startContainer) && range.startOffset > 0 && range.startOffset < range.startContainer.childNodes.length) {
          partialHost = range.startContainer;
          includedHostChildren = new Set(Array.from(partialHost.childNodes).slice(range.startOffset));
        }
        if (isMirroredHost(range.endContainer) && range.endOffset > 0 && range.endOffset < range.endContainer.childNodes.length) {
          excludedHostChildren = new Set(Array.from(range.endContainer.childNodes).slice(range.endOffset));
        }
      }
      const visit = (node, depth) => {
        if (state === 2 || depth > 512 || !node) return;
        if (node === doc.head && !doc.head.contains(range.startContainer) && !doc.head.contains(range.endContainer)) return;
        if (excludedHostChildren?.has(node)) return;
        if (state === 0 && includedHostChildren?.has(node)) {
          state = 1;
          visit(node, depth);
          if (state < 2) state = 0;
          return;
        }
        if (node.nodeType === 3) {
          const isStart = node === range.startContainer, isEnd = node === range.endContainer;
          if (isStart) state = 1;
          if (state === 1) {
            const startOff = isStart ? range.startOffset : 0;
            const endOff = isEnd ? range.endOffset : node.length;
            const id = mirrored(node);
            if (id && kindOf.get(id) === 'text' && node.data.trim() && endOff > startOff) texts.push({ id, node });
          }
          if (isEnd) state = 2;
          return;
        }
        if (node.nodeType === 1) {
          const id = mirrored(node);
          if (id && kindOf.get(id) === 'mask') return;
        }
        const isStart = node === range.startContainer, isEnd = node === range.endContainer;
        if (isEnd && range.endOffset === 0) { state = 2; return; }
        const shadow = node.nodeType === 1 ? node.shadowRoot : null;
        if (shadow && mirrored(shadow)) {
          if (isStart && range.startOffset === 0 && node !== partialHost) state = 1;
          visit(shadow, depth + 1);
          if (isStart && state === 0) state = 1;
          if (isEnd) state = 2;
          return;
        }
        if (node.nodeType === 1 && node.localName === 'slot') {
          const assigned = node.assignedNodes?.();
          if (assigned && assigned.length) {
            if (isStart && range.startOffset === 0) state = 1;
            for (let i = 0; i < assigned.length && state < 2; i++) visit(assigned[i], depth + 1);
            if (isStart && range.startOffset > 0) state = 1;
            if (isEnd) state = 2;
            return;
          }
        }
        const children = node.childNodes;
        for (let i = 0; i < children.length && state < 2; i++) {
          if (isStart && i === range.startOffset) state = 1;
          if (isEnd && i === range.endOffset) { state = 2; return; }
          visit(children[i], depth + 1);
        }
        if (isStart && range.startOffset >= children.length) state = 1;
        if (isEnd && range.endOffset >= children.length) state = 2;
      };
      visit(root, 0);
      const first = texts[0], last = texts[texts.length - 1];
      if (!first || !last) return null;
      const start = first.node === range.startContainer ? range.startOffset : 0;
      const end = last.node === range.endContainer ? range.endOffset : last.node.length;
      if (first === last && start === end) return null;
      return backward
        ? { anchor_id: last.id, anchor_offset: end, focus_id: first.id, focus_offset: start }
        : { anchor_id: first.id, anchor_offset: start, focus_id: last.id, focus_offset: end };
    };
    const focusState = (deferStyleFlush = false) => {
      const focused = deepActive();
      // Same-origin child documents have their own selection: the one changed last, else any observed one (top first).
      // A collapsed one is the caret: it travels only inside editable content.
      // Reading Selection.rangeCount/isCollapsed or Element.matches(':focus-visible') immediately after a root/DOM
      // mutation forces Blink to run a synchronous full-document style+layout recalc (55-85 ms on large pages like
      // Wikipedia) ahead of the urgent echo; reuse the cached selection and :focus-visible state for this echo and
      // reconcile via a zero-delay timer once Blink's own task completes.
      let selection = null;
      if (deferStyleFlush) {
        if (lastSelection && nodes.has(lastSelection.anchor_id) && nodes.has(lastSelection.focus_id)) selection = lastSelection;
        if (!focusCheckTimer) focusCheckTimer = setTimeout(() => { focusCheckTimer = 0; const s = focusState(false); if (JSON.stringify([s.focused, s.focus_visible, s.selection, s.range]) !== reported) wake(); }, 0);
      } else {
        for (const doc of new Set([selectedDoc, document, ...roots.values()])) {
          const selected = doc?.nodeType === 9 ? doc.getSelection() : null;
          if (!selected) continue;
          let anchorNode = selected.anchorNode, anchorOffset = selected.anchorOffset, focusNode = selected.focusNode, focusOffset = selected.focusOffset, collapsed = selected.isCollapsed, hasRange = selected.rangeCount > 0;
          let composedRange = null;
          // In Chromium, a selection or caret inside an open ShadowRoot is retargeted to its host and
          // reported as collapsed on the light-DOM Selection; recover the real composed endpoints.
          const shadowRoots = [];
          for (const root of roots.values()) if (root?.nodeType === 11 && root.ownerDocument === doc && root.host?.isConnected) shadowRoots.push(root);
          if (shadowRoots.length && typeof selected.getComposedRanges === 'function') {
            const composed = selected.getComposedRanges({ shadowRoots })[0];
            if (composed && (!hasRange || collapsed || anchorNode !== composed.startContainer && anchorNode !== composed.endContainer || focusNode !== composed.startContainer && focusNode !== composed.endContainer)) {
              composedRange = composed;
              hasRange = true;
              collapsed = composed.collapsed;
              const backward = selected.direction === 'backward';
              anchorNode = backward ? composed.endContainer : composed.startContainer;
              anchorOffset = backward ? composed.endOffset : composed.startOffset;
              focusNode = backward ? composed.startContainer : composed.endContainer;
              focusOffset = backward ? composed.startOffset : composed.endOffset;
            }
          }
          if (!hasRange || collapsed && !anchorNode?.parentElement?.isContentEditable) continue;
          const anchor = mirrored(anchorNode), focus = mirrored(focusNode);
          if (anchor && focus && kindOf.get(anchor) === 'text' && kindOf.get(focus) === 'text') { selection = { anchor_id: anchor, anchor_offset: anchorOffset, focus_id: focus, focus_offset: focusOffset }; break; }
          if (!collapsed) {
            const range = composedRange ?? (selected.rangeCount > 0 ? selected.getRangeAt(0) : null);
            const snapped = snapElementSelection(doc, range, selected.direction === 'backward');
            if (snapped) { selection = snapped; break; }
          }
        }
        lastSelection = selection;
      }
      // Nothing focused (the page's body or root element) is null: the viewer blurs too (protocol 492).
      const focusId = focused && focused !== focused.ownerDocument.body && focused !== focused.ownerDocument.documentElement ? mirrored(focused) : null;
      // A focused text control's own range travels as a form op: part of the state a focus or selection event may move.
      const range = ['input', 'textarea'].includes(focused?.localName) ? [focused.selectionStart, focused.selectionEnd, focused.selectionDirection] : null;
      const shown = focusId && kindOf.get(focusId) !== 'mask' ? focusId : null;
      // Whether the page's browser draws its focus ring (:focus-visible: a key, not a mouse press, moved or followed it):
      // the viewer focuses its copy the same way instead of guessing from how the focus reached it.
      let focus_visible = false;
      if (shown !== null) {
        if (deferStyleFlush) {
          focus_visible = focused === lastFocusedNode ? lastFocusVisible : false;
        } else {
          focus_visible = focused.matches(':focus-visible');
          lastFocusedNode = focused;
          lastFocusVisible = focus_visible;
        }
      } else {
        lastFocusedNode = null;
        lastFocusVisible = false;
      }
      return { focused: shown, focus_visible, selection, range };
    };
    // MP-08/MP-10: the focus/selection state the last drain reported. A focus or selection event that leaves it
    // unchanged (focus emulation restoring the same element) does not end the long poll before the input it precedes.
    // MP-08/MP-10/MP-11: certify only descriptors for which every native
    // face failed. An unloaded/loading/loaded duplicate prevents certification.
    const fontDescriptor = font => JSON.stringify([font.family.replace(/^(['"])(.*)\1$/, '$2').trim().toLowerCase(), font.style.trim().replace(/\s+/g, ' '), font.weight === 'normal' ? '400' : font.weight.trim().replace(/\s+/g, ' '), font.stretch === 'normal' ? '100%' : font.stretch.trim(), font.unicodeRange.replace(/\s+/g, '').toUpperCase()]);
    const fontFailures = () => {
      if (document.fonts.size > 4096) return [];
      const groups = new Map();
      for (const font of document.fonts) { const key = fontDescriptor(font); if (key.length > 4096) continue; groups.set(key, (groups.get(key) ?? true) && font.status === 'error'); }
      return [...groups].filter(([, failed]) => failed).map(([key]) => sha256(key)).sort().slice(0, 128);
    };
    let reportedFonts = '[]';
    // Row 486: whether a mirrored video or audio element is playing (not paused or ended, with data to play, muted or not).
    // The viewer keeps such a Tab warm. A video or audio is an opaque tile, so only those are looked at.
    let reportedPlaying = false;
    let videoReadyGen = 0, reportedVideoReadyGen = 0;
    const mediaPlaying = () => { for (const id of opaque) { const node = nodes.get(id); if (node?.isConnected && node.namespaceURI === HTML && (node.localName === 'video' || node.localName === 'audio') && !node.paused && !node.ended && node.readyState > 2) return true; } return false; };
    // The room the page's own scrollbar takes beside each document, measured, and the axes whose bar the page itself hides. The
    // viewer gives its copy exactly this room; a document that was never named has neither.
    const gutters = new Map(), NO_GUTTER = JSON.stringify([0, [false, false]]);
    const gutterOf = root => {
      const view = root.defaultView, html = root.documentElement;
      if (!html || typeof view?.getComputedStyle !== 'function') return [0, [false, false]];
      const style = view.getComputedStyle(html), viewport = root.compatMode === 'BackCompat' ? root.body : html;
      const room = viewport ? view.innerWidth - viewport.clientWidth : 0; // 1 px is the rounding of a fractional page size
      const width = room > 1 ? room / (style.scrollbarGutter?.includes('both-edges') ? 2 : 1) : 0;
      if (style.scrollbarWidth === 'none') return [width, [true, true]];
      // Chrome takes the viewport's ::-webkit-scrollbar skin from the body before the root, and ignores it on an element whose
      // scrollbar-width or scrollbar-color is not auto.
      const skinOf = element => {
        if (!element) return null;
        const own = view.getComputedStyle(element);
        if (own.display === 'none' || own.display === 'contents' || own.scrollbarWidth !== 'auto' || own.scrollbarColor !== 'auto') return null;
        const skin = view.getComputedStyle(element, '::-webkit-scrollbar');
        return skin.display !== 'inline' || skin.width !== 'auto' || skin.height !== 'auto' ? skin : null;
      };
      const skin = style.scrollbarColor === 'auto' ? skinOf(root.body) ?? skinOf(html) : null;
      return [width, skin ? [skin.display === 'none' || skin.height === '0px', skin.display === 'none' || skin.width === '0px'] : [false, false]];
    };
    const gutterOps = ops => {
      guttersDue = false;
      for (const [id, root] of roots) {
        if (root.nodeType !== 9) continue;
        const [width, hidden] = gutterOf(root), signature = JSON.stringify([width, hidden]);
        if (signature !== (gutters.get(id) ?? NO_GUTTER)) { gutters.set(id, signature); ops.push({ op: 'gutter', id, width, hidden }); }
      }
      return ops;
    };
    // An urgent echo leaves without a layout read: the task after it looks whether its change moved a scrollbar.
    const watchGutters = () => {
      gutterTimer ||= setTimeout(() => {
        gutterTimer = 0;
        guttersDue = [...roots].some(([id, root]) => root.nodeType === 9 && JSON.stringify(gutterOf(root)) !== (gutters.get(id) ?? NO_GUTTER));
        if (guttersDue) wake();
      }, 0);
    };
    const reportedRequirements = new Map(), absentKeys = new Map(), absentOf = new Map(), installedFamilies = new Map(), pendingAbsentRoots = new Set();
    const updateAbsentRoot = (id, root, key) => {
      absentKeys.set(id, key);
      const absent = absentFonts(root, installedFamilies);
      const changed = JSON.stringify(absent) !== JSON.stringify(absentOf.get(id) ?? []);
      absentOf.set(id, absent);
      if (changed) pendingAbsentRoots.add(id);
      return changed;
    };
    // Row 1320: run the deferred stacks scan before waking an armed long poll so an unchanged
    // absent-font list does not trigger an empty delta round trip.
    const scanStacks = () => {
      stacksDirty = false; stacksScannedAt = performance.now();
      let anyChanged = false;
      for (const [id, root] of roots) {
        if (root.nodeType !== 9) continue;
        const required = fontRequirements(root, fontDescriptor, sha256), signature = JSON.stringify(required);
        const key = `${signature}|${complete()}`;
        if (updateAbsentRoot(id, root, key)) anyChanged = true;
      }
      return anyChanged;
    };
    const fontOps = (ops, force = false, scanAbsent = true) => {
      const due = scanAbsent && stacksDue();
      if (due || (force && scanAbsent)) { stacksDirty = false; stacksScannedAt = performance.now(); }
      else if (force && !scanAbsent) { stacksDirty = true; stacksMarkedAt = performance.now() - 350; armStacks(); }
      for (const [id, root] of roots) {
        if (root.nodeType !== 9) continue;
        const required = fontRequirements(root, fontDescriptor, sha256), signature = JSON.stringify(required);
        // The stacks in use only settle with the document: sweep again when the requirements or completeness change.
        const key = `${signature}|${complete()}`;
        if (scanAbsent && (force || due || absentKeys.get(id) !== key)) updateAbsentRoot(id, root, key);
        const absentChanged = pendingAbsentRoots.delete(id);
        if (force || absentChanged || reportedRequirements.get(id) !== signature) { reportedRequirements.set(id, signature); const absent = absentOf.get(id) ?? []; ops.push(absent.length ? { op: 'fonts', id, required, absent } : { op: 'fonts', id, required }); }
      }
      return ops;
    };
    const fontsChanged = () => [...roots].some(([id, root]) => root.nodeType === 9 && reportedRequirements.get(id) !== JSON.stringify(fontRequirements(root, fontDescriptor, sha256)));
    let reported = '', reportedComplete = false;
    const failedLinks = new WeakSet();
    let blockingWaitCancel = null;
    let reportedBlockingSheets = false;
    const BLOCKING_SHEET_HOLD_MS = 2000;
    const sheetFetchFailed = node => {
      try {
        const href = node.href;
        if (!href || typeof performance?.getEntriesByName !== 'function') return false;
        const entries = performance.getEntriesByName(href, 'resource');
        if (!entries.length) return false;
        const last = entries[entries.length - 1];
        return typeof last.responseStatus === 'number' && last.responseStatus >= 400;
      } catch { return false; }
    };
    const blockingSheetLink = node => {
      if (!isStylesheetLink(node) || !node.isConnected || node.disabled || failedLinks.has(node)) return false;
      const href = node.getAttribute('href')?.trim();
      if (!href) return false;
      const media = node.getAttribute('media')?.trim();
      if (media && !/^(?:all|screen)$/i.test(media)) {
        try { if (typeof matchMedia === 'function' && !matchMedia(media).matches) return false; } catch { return false; }
      }
      if (node.sheet) return false;
      if (sheetFetchFailed(node)) { failedLinks.add(node); return false; }
      return true;
    };
    const pendingBlockingLinks = () => {
      if (window !== window.top || document.readyState === 'complete') return [];
      const found = [], seen = new Set();
      for (const entry of styleNodes.values()) {
        const node = entry.node;
        if (node && !seen.has(node) && blockingSheetLink(node)) { seen.add(node); found.push(node); }
      }
      for (const node of document.querySelectorAll?.('link[rel]') ?? []) {
        if (!seen.has(node) && blockingSheetLink(node)) { seen.add(node); found.push(node); }
      }
      return found;
    };
    const blockingSheetBudgetMs = () => {
      // Bound against document navigation start (performance.now()) so a hung stylesheet never stacks
      // another hold on top of paintHoldExpression.
      const sinceNav = typeof performance?.now === 'function' ? performance.now() : 0;
      return Math.max(0, Math.ceil(BLOCKING_SHEET_HOLD_MS - sinceNav));
    };
    const blockingSheetsPending = () => blockingSheetBudgetMs() > 0 && pendingBlockingLinks().length > 0;
    const waitBlockingSheets = (ms = 1500) => {
      const links = pendingBlockingLinks();
      if (!links.length) return Promise.resolve(true);
      const waitMs = Math.max(0, Math.min(ms, blockingSheetBudgetMs()));
      if (waitMs <= 0) return Promise.resolve(false);
      blockingWaitCancel?.();
      return new Promise(resolve => {
        let done = false;
        const finish = ready => {
          if (done) return;
          done = true;
          clearTimeout(timer);
          clearInterval(poll);
          if (blockingWaitCancel === cancel) blockingWaitCancel = null;
          for (const link of links) { link.removeEventListener('load', check); link.removeEventListener('error', onErr); }
          document.removeEventListener('readystatechange', check);
          resolve(ready);
        };
        const cancel = () => finish(false);
        blockingWaitCancel = cancel;
        const anyLoaded = () => links.some(link => link.isConnected && Boolean(link.sheet));
        const check = () => { if (!pendingBlockingLinks().length) finish(true); };
        const onErr = ev => { if (ev?.target) failedLinks.add(ev.target); check(); };
        for (const link of links) { link.addEventListener('load', check, { once: true }); link.addEventListener('error', onErr, { once: true }); }
        document.addEventListener('readystatechange', check);
        const poll = setInterval(check, 25);
        const timer = setTimeout(() => finish(!pendingBlockingLinks().length || anyLoaded()), waitMs);
        check();
      });
    };
    const failedImportOwners = new WeakSet();
    let importWaitCancel = null;
    let reportedPendingImports = false;
    const IMPORT_SHEET_HOLD_MS = 2000;
    const importMediaMatches = media => {
      const text = media?.trim();
      if (!text || /^(?:all|screen)$/i.test(text)) return true;
      try { return typeof matchMedia === 'function' ? matchMedia(text).matches : true; } catch { return false; }
    };
    const importFetchFailed = (href, base) => {
      try {
        if (!href || typeof performance?.getEntriesByName !== 'function') return false;
        const url = new URL(href, base).href;
        const entries = performance.getEntriesByName(url, 'resource');
        if (!entries.length) return false;
        const last = entries[entries.length - 1];
        return typeof last.responseStatus === 'number' && last.responseStatus >= 400;
      } catch { return false; }
    };
    const hasPendingImport = (sheet, base, depth = 0, seen = new WeakSet()) => {
      if (!sheet || sheet.disabled || depth >= 8 || seen.has(sheet)) return false;
      seen.add(sheet);
      let rules;
      try { rules = sheet.cssRules; } catch { return false; }
      const LayerRule = sheet.ownerNode?.ownerDocument?.defaultView?.CSSLayerStatementRule ?? (typeof CSSLayerStatementRule === 'function' ? CSSLayerStatementRule : null);
      const sheetBase = sheet.href ?? base;
      for (const rule of rules) {
        if (rule.type === 3) {
          if (!importMediaMatches(rule.media?.mediaText)) continue;
          if (rule.supportsText && typeof CSS?.supports === 'function') {
            try { if (!CSS.supports(rule.supportsText)) continue; } catch {}
          }
          if (!rule.styleSheet) {
            if (importFetchFailed(rule.href, sheetBase)) continue;
            return true;
          }
          if (hasPendingImport(rule.styleSheet, rule.styleSheet.href ?? sheetBase, depth + 1, seen)) return true;
          continue;
        }
        if (!(LayerRule && rule instanceof LayerRule)) break;
      }
      return false;
    };
    const ownerHasPendingImport = node => {
      if (!node?.isConnected || node.disabled || failedImportOwners.has(node) || !node.sheet) return false;
      if (node.localName === 'link') { if (!isStylesheetLink(node)) return false; }
      else if (node.localName !== 'style') return false;
      if (!importMediaMatches(node.getAttribute('media'))) return false;
      return hasPendingImport(node.sheet, node.baseURI);
    };
    const pendingImportNodes = () => {
      if (window !== window.top || document.readyState === 'complete') return [];
      const found = [], seen = new Set();
      for (const entry of styleNodes.values()) {
        const node = entry.node;
        if (node && !seen.has(node) && ownerHasPendingImport(node)) { seen.add(node); found.push(node); }
      }
      for (const node of document.querySelectorAll?.('link[rel], style') ?? []) {
        if (!seen.has(node) && ownerHasPendingImport(node)) { seen.add(node); found.push(node); }
      }
      return found;
    };
    const pendingImportsBudgetMs = () => {
      const sinceNav = typeof performance?.now === 'function' ? performance.now() : 0;
      return Math.max(0, Math.ceil(IMPORT_SHEET_HOLD_MS - sinceNav));
    };
    const importsPending = () => pendingImportsBudgetMs() > 0 && pendingImportNodes().length > 0;
    const waitPendingImports = (ms = 1500) => {
      const owners = pendingImportNodes();
      if (!owners.length) return Promise.resolve(true);
      const waitMs = Math.max(0, Math.min(ms, pendingImportsBudgetMs()));
      if (waitMs <= 0) return Promise.resolve(false);
      importWaitCancel?.();
      return new Promise(resolve => {
        let done = false;
        const finish = ready => {
          if (done) return;
          done = true;
          clearTimeout(timer);
          clearInterval(poll);
          if (importWaitCancel === cancel) importWaitCancel = null;
          for (const node of owners) { node.removeEventListener('load', check); node.removeEventListener('error', onErr); }
          document.removeEventListener('readystatechange', check);
          resolve(ready);
        };
        const cancel = () => finish(false);
        importWaitCancel = cancel;
        const check = () => { if (!pendingImportNodes().length) finish(true); };
        const onErr = ev => { if (ev?.target) failedImportOwners.add(ev.target); check(); };
        for (const node of owners) { node.addEventListener('load', check, { once: true }); node.addEventListener('error', onErr, { once: true }); }
        document.addEventListener('readystatechange', check);
        const poll = setInterval(check, 25);
        const timer = setTimeout(() => finish(!pendingImportNodes().length), waitMs);
        check();
      });
    };
    const complete = () => continuation === null && document.readyState === 'complete';
    const header = (skipScrollLayout = false, deferFocusVisible = false) => {
      const { focused, focus_visible, selection, range } = focusState(deferFocusVisible); reported = JSON.stringify([focused, focus_visible, selection, range]);
      reportedComplete = complete(); const font_failures = fontFailures(); reportedFonts = JSON.stringify(font_failures); reportedPlaying = mediaPlaying(); reportedVideoReadyGen = videoReadyGen;
      const blockingSheets = blockingSheetsPending();
      reportedBlockingSheets = blockingSheets;
      const pendingImports = importsPending();
      reportedPendingImports = pendingImports;
      if (!skipScrollLayout) cachedScroll = [scrollX, scrollY];
      if (viewportFirst && !viewportComplete && document.readyState !== 'loading' && !blockingSheets && !pendingImports && (deferral ? deferral.walked && !continuation?.hasInStack?.() : continuation === null)) viewportComplete = true;
      const activeOpaqueCount = () => {
        let count = 0;
        for (const id of opaque) {
          const node = nodes.get(id);
          if (node?.isConnected && (kindOf.get(id) === 'tile' || foreign.has(id)) && !fullscreenOccluded(node)) count++;
        }
        return count;
      };
      return { title: document.title, snapshot_complete: reportedComplete, ...(viewportFirst ? { snapshot_viewport_complete: viewportComplete } : {}), ...(blockingSheets ? { blocking_sheets: true } : {}), ...(pendingImports ? { pending_imports: true } : {}), font_failures, scroll: cachedScroll, focused, focus_visible, selection, fragment: fragmentOf(document), revision, opaque: opaque.size > 0, opaque_count: activeOpaqueCount(), closed_candidates: closedTodo.size > 0, full_pending: fullSheets.size, media_playing: reportedPlaying, ...(videoReadyGen ? { video_ready_gen: videoReadyGen } : {}) };
    };
    // The next pruned sheet's full text, while its node still has that text (a changed sheet already sent its own).
    const fullSheet = () => { for (const [id, text] of fullSheets) { fullSheets.delete(id); if (styleNodes.get(id)?.text === text) return { id, css: text }; } return null; };
    const take = () => {
      const resources = newResources, sheets = pendingSheets;
      const lossy_roots = pendingLossyRoots.size ? [...pendingLossyRoots].map(id => [id, nodes.get(id)?.nodeType === 9 ? 1 : 0]) : undefined;
      newResources = []; pendingSheets = []; pendingLossyRoots.clear();
      return { resources, sheets, ...(lossy_roots ? { lossy_roots } : {}) };
    };
    const resetTargets = () => { targets = new Set(); return true; };
    // Full snapshot: forget every id. Resource keys stay stable per document.
    const snapshot = (known = [], options = {}) => {
      retained = new Set(known); viewportFirst = options.viewport_first === true; visitedLinks = Array.isArray(options.visited_links) ? new Set(options.visited_links) : null; viewerDensity = [1, 2].includes(options.density) ? options.density : 0;
      observer.disconnect(); records = []; overflow = false; sentForms = new WeakMap(); sentStates = new Map(); sentWaapi.clear(); waapiDirty = false; clearTimeout(waapiTimer); waapiTimer = 0; snapshotted = true;
      clearTimeout(focusCheckTimer); focusCheckTimer = 0; clearTimeout(clickFocusTimer); clickFocusTimer = 0; clearTimeout(stacksTimer); stacksTimer = 0; stacksDirty = false; pendingAbsentRoots.clear(); pressedAt = -Infinity; clickedAt = -Infinity; cancelFrameWake(); clearTimeout(scrollCheckTimer); scrollCheckTimer = 0; clearTimeout(gutterTimer); gutterTimer = 0; lastFocusedNode = null; lastFocusVisible = false; lastSelection = null;
      valueStale = [];
      for (const key of Object.keys(dirty)) dirty[key].clear();
      // The producer fences the old epoch before calling snapshot. Reclaim the
      // local id range without walking the previous (possibly huge) document.
      ids = new WeakMap(); clocks = new WeakMap(); serial = 0;
      gutters.clear(); reportedRequirements.clear(); absentKeys.clear(); absentOf.clear(); keepCopy(); kids.clear(); kindOf.clear(); resOf.clear(); densityOf.clear(); intrinsicOf.clear(); dimOf.clear(); pictureImages.clear(); sourceOf.clear(); cssKeys.clear(); formNodes.clear(); controlShapes.clear(); imageNodes.clear(); scrolledIds.clear(); stateNodes.clear(); fullscreenIds.clear(); shapes.clear(); styleNodes.clear(); roots.clear(); pendingHosts.clear(); closedTodo.clear(); rootSignatures.clear(); foreign.clear(); opaque.clear(); fragments.clear();
      pendingSheets = []; pendingLossyRoots.clear(); fullSheets.clear(); hostIterator = null; budget = { nodes: 0, bytes: 0 };
      if (collectWaapi(true).running) armWaapiTimer();
      newResources = [...urlKeys.values()].map(({ key, kind, url }) => ({ key, url, kind }));
      clearQuietTimer(); flushRequested = false; quietScreens = 0; scrollVelY = 0; lastScrollY = scrollY; lastScrollAt = 0; lastActivityAt = performance.now(); promoted = new WeakSet();
      // A parsing document (or one still fetching blocking or imported stylesheets) has no settled viewport: walk in document order.
      deferral = viewportFirst && document.readyState !== 'loading' && !blockingSheetsPending() && !importsPending() ? viewportScan() : null;
      continuation?.return(); open.clear(); deferred.clear(); partialOpen.clear(); closedPartials.clear(); viewportComplete = false; continuation = serializeTree(document, null, 0, deferral, true);
      progressive = document.getElementsByTagName('*').length > 10000;
      // A slow task must not publish only half a detailed viewport header.
      // The first prefix has a fixed 1024-visit ceiling; later credits yield
      // by time after 256 visits, with the same byte/document bounds.
      const root = idOf(document), out = withAdoptedPass(() => chunk(1024, 1024));
      if (continuation && deferral?.walked) armQuietLookahead();
      adoptedDirty = false;
      const boxes = collectBoxes(out.map(record => record.id));
      return packRepeatedSheets({ root, copy: copyNumber, nodes: out, ops: gutterOps(fontOps([], true, false)), ...(boxes ? { boxes } : {}), ...take(), ...header(), document_mode: documentMode() });
    };
    const svgImageKey = node => { const href = node.getAttribute('href') ?? node.getAttribute('xlink:href'); return href && !href.startsWith('#') ? resource(href, node.baseURI, 'image') : null; };
    // Protocol 501: `<use href="sprite.svg#icon">` names a symbol in another document (no fragment: nothing).
    const spriteKey = node => { const href = node.getAttribute('href') ?? node.getAttribute('xlink:href'), hash = href?.indexOf('#') ?? -1; return hash > 0 ? resource(href.slice(0, hash), node.baseURI, 'sprite') : null; };
    const posterKey = node => node.namespaceURI === HTML && node.localName === 'video' && node.getAttribute('poster') ? resource(node.getAttribute('poster'), node.baseURI, 'image') : null;
    const inputImageKey = node => { const src = node.namespaceURI === HTML && node.localName === 'input' && node.type === 'image' ? node.getAttribute('src')?.trim() : null; return src ? resource(src, node.baseURI, 'image') : null; };
    const imageOp = (node, id, ops, key) => { if ((key ?? null) === (resOf.get(id) ?? null)) return; if (key) resOf.set(id, key); else resOf.delete(id); ops.push({ op: 'res', id, res: key }); };
    // Morph (keystroke/typeahead bytes): a page that rebuilds a subtree with the
    // same shape (innerHTML of a suggestion list) keeps the viewer's nodes. A new
    // node of the same kind, id and class takes over a removed node's id; only
    // attribute, text and image differences travel. Different id or class signals
    // a component swap (e.g. skeleton to content): reusing the detached node's id
    // would invent layout shifts and CSS transitions in the viewer. Special kinds
    // (masks, form fields, frames, styles, opaque or custom elements, shadow hosts)
    // are never morphed.
    let rebound = [];
    const morphable = node => node.nodeType === 3 ? node.parentNode?.localName !== 'style' : node.nodeType === 1 && !node.shadowRoot && !node.localName.includes('-') && !secretElement(node) && !closedHosts.has(node)
      && (node.namespaceURI === HTML ? !DROP.has(node.localName) && !OPAQUE.has(node.localName) && !['style', 'link', 'iframe'].includes(node.localName) && !formControl(node) : node.namespaceURI === SVG && SVG_TAGS.has(node.localName) && !['style', 'image', 'use'].includes(node.localName));
    const morph = (oldId, node, ops, depth) => {
      const old = nodes.get(oldId), kind = kindOf.get(oldId);
      if (!old || old.isConnected || depth > DEPTH || !morphable(node) || node.nodeType !== old.nodeType || (node.nodeType === 3 ? kind !== 'text' : kind !== 'element' || node.localName !== old.localName || node.namespaceURI !== old.namespaceURI || (old.getAttribute('id') ?? '') !== (node.getAttribute('id') ?? '') || (old.getAttribute('class') ?? '') !== (node.getAttribute('class') ?? '') || (kids.get(oldId) ?? []).some(child => kindOf.get(child) === 'shadow'))) return false;
      rebound.push(oldId);
      if (node.nodeType === 3) { if (node.data !== old.data) ops.push({ op: 'text', id: oldId, text: node.data }); }
      else {
        const imgChoice = node.namespaceURI === HTML && node.localName === 'img' ? imageChoice(node) : undefined;
        const before = attributes(old, old.baseURI, NO_IMAGE_CHOICE), after = attributes(node, node.baseURI, imgChoice);
        for (const name of new Set([...Object.keys(before), ...Object.keys(after)])) if (before[name] !== after[name] && name !== 'chariox-density' && name !== 'chariox-intrinsic' && (!imgChoice || name !== 'width' && name !== 'height')) ops.push({ op: 'attr', id: oldId, name, value: after[name] ?? null });
        if (before.style !== after.style) { const w = waapiByNode.get(node); if (w) sentWaapi.set(oldId, w); else sentWaapi.delete(oldId); }
        if (imgChoice) { imageNodes.set(oldId, node); syncPictureTracking(oldId, node, imgChoice); densityOp(oldId, after, ops); intrinsicOp(oldId, after, ops); dimOps(oldId, after, ops); imageOp(node, oldId, ops, imageKey(node, imgChoice)); }
        if (stateful(node)) dirty.state.add(node); else { stateNodes.delete(oldId); if (!fullscreenIds.has(oldId)) sentStates.delete(oldId); }
        if (node.scrollLeft || node.scrollTop) { scrolledIds.add(oldId); ops.push({ op: 'scroll', id: oldId, scroll: [node.scrollLeft, node.scrollTop] }); }
        else if (scrolledIds.delete(oldId)) ops.push({ op: 'scroll', id: oldId, scroll: [0, 0] });
      }
      ids.delete(old); ids.set(node, oldId); nodes.set(oldId, node);
      if (node.localName === 'img') imageNodes.set(oldId, node);
      if (node.nodeType === 1) {
        // Children pair by position; the rest serialize fresh / are forgotten.
        const previous = kids.get(oldId) ?? [], list = [], out = [];
        [...node.childNodes].forEach((child, i) => {
          // Replacing an ancestor can move its still-live form and text nodes.
          // Re-serializing their IDs resets child lists and empties the viewer.
          const existing = mirrored(child);
          if (existing) {
            if (parentOf.get(existing) !== oldId) {
              const siblings = kids.get(parentOf.get(existing)), index = siblings?.indexOf(existing) ?? -1;
              if (index >= 0) siblings.splice(index, 1);
              parentOf.set(existing, oldId);
            }
            list.push(existing);
            return;
          }
          const reuse = previous[i] !== undefined && morph(previous[i], child, ops, depth + 1) ? previous[i] : null;
          const childId = reuse ?? serialize(child, oldId, out, depth + 1);
          if (childId) list.push(childId);
        });
        for (const child of previous) if (!list.includes(child) && parentOf.get(child) === oldId) forget(child);
        kids.set(oldId, list);
        if (out.length || list.length !== previous.length || list.some((child, i) => child !== previous[i])) ops.push({ op: 'children', id: oldId, children: list, nodes: out });
      }
      return true;
    };
    const childList = (node, out, ops) => {
      const id = mirrored(node), list = [];
      if (!id) return;
      const children = node.nodeType === 9 ? [...node.childNodes].filter(child => child.nodeType === 1) : [...node.childNodes];
      const previous = kids.get(id) ?? [];
      // Removed (detached) children of this parent, in order: morph candidates.
      const listed = new Set(children.map(child => mirrored(child)).filter(Boolean));
      const spare = previous.filter(old => !listed.has(old) && parentOf.get(old) === id && !nodes.get(old)?.isConnected);
      for (const child of children) {
        const existing = mirrored(child);
        if (existing && parentOf.get(existing) !== id) { // moved: record under its new parent
          const old = kids.get(parentOf.get(existing)); if (old) old.splice(old.indexOf(existing), 1);
          parentOf.set(existing, id);
        }
        let childId = existing;
        if (!childId && spare.length && morph(spare[0], child, ops, 1)) childId = spare.shift();
        childId ??= serialize(child, id, out, 1);
        if (childId) list.push(childId);
      }
      if (node.nodeType === 1 && node.shadowRoot) { const shadow = mirrored(node.shadowRoot) ?? serialize(node.shadowRoot, id, out, 1); if (shadow) list.push(shadow); pendingHosts.delete(id); }
      const kept = new Set(list); for (const old of previous) if (!kept.has(old) && parentOf.get(old) === id) forget(old);
      kids.set(id, list);
      // A child list that ends as it was (a node added and removed) sends nothing.
      if (!out.length && list.length === previous.length && list.every((child, i) => child === previous[i])) return;
      ops.push({ op: 'children', id, children: list, nodes: out.splice(0) });
    };
    const drain = (holdBulk = false, force = false) => {
      const defer = force !== true && frameCoalescing() && !overflow;
      if (!defer) cancelFrameWake();
      clearTimeout(pushTimer); pushTimer = 0;
      if (!snapshotted) return { resync: 'evicted' }; // a new instance for a running subscription
      if (overflow) return { resync: 'overflow' };
      if (!progressive && document.getElementsByTagName('*').length > 10000) return { resync: 'growing' };
      markValuesStale();
      waapiDirty = false;
      const waapiState = collectWaapi(true);
      const urgent = (!defer && records.length > 0) || Object.values(dirty).some(set => set.size > 0);
      if (!continuation) budget = { nodes: nodes.size, bytes: 0 };
      const batch = defer ? [] : records; if (!defer) records = [];
      const markPictureImages = (picture, extra = []) => {
        if (picture?.namespaceURI !== HTML || picture.localName !== 'picture') return;
        for (const child of [...(picture.children ?? []), ...extra]) {
          if (child?.isConnected && child.namespaceURI === HTML && child.localName === 'img') {
            if (!dirty.attrs.has(child)) dirty.attrs.set(child, new Set());
            dirty.attrs.get(child).add('srcset');
          }
        }
      };
      for (const record of batch) {
        const target = record.target;
        if (record.type === 'childList') {
          if (target.localName === 'style' || target.parentNode?.localName === 'style') { dirty.sheets.add(target.localName === 'style' ? target : target.parentNode); continue; }
          if (target.namespaceURI === HTML && target.localName === 'picture') markPictureImages(target, record.removedNodes ?? []);
          dirty.children.add(target);
        } else if (record.type === 'attributes') {
          if (!dirty.attrs.has(target)) dirty.attrs.set(target, new Set());
          dirty.attrs.get(target).add(record.attributeName);
          if (target.namespaceURI === HTML && target.localName === 'source' && ['srcset', 'sizes', 'media', 'type', 'width', 'height'].includes(record.attributeName?.toLowerCase())) markPictureImages(target.parentElement);
        } else if (record.type === 'characterData') {
          if (target.parentNode?.localName === 'style') dirty.sheets.add(target.parentNode); else dirty.text.add(target);
        }
      }
      return withAdoptedPass(() => {
      const ops = [], out = []; rebound = [];
      for (const node of targets) {
        verify(node);
        const id = mirrored(node);
        // Fill retirement is shared; each viewer still reconciles its own recorded mask.
        if (id && (kindOf.get(id) === 'mask') !== secretElement(node)) dirty.replace.add(node);
      }
      // Protection status and opaque-kind changes replace the node under a new id.
      for (const [node, names] of dirty.attrs) {
        const id = mirrored(node);
        if (!id) {
          const mask = insideMask(node);
          if (mask) dirty.masks.add(mask);
          else if (names.has('rel') && isStylesheetLink(node) && node.parentNode) dirty.children.add(node.parentNode);
          continue;
        }
        const kind = kindOf.get(id);
        if (node.nodeType !== 1) continue;
        if ((kind === 'mask') !== secretElement(node)) { dirty.replace.add(node); continue; }
        if (kind === 'mask') continue; // protected boxes retain only their admitted mask geometry
        if (styleNodes.has(id)) {
          if (node.localName !== 'link' || [...names].some(n => ['href', 'rel', 'crossorigin', 'integrity', 'type', 'as', 'referrerpolicy'].includes(n.toLowerCase()))) dirty.sheets.add(node);
          else dirty.cssom.add(node);
          continue;
        }
        const image = node.namespaceURI === HTML && node.localName === 'img' && (names.has('src') || names.has('srcset') || names.has('sizes') || names.has('width') || names.has('height'));
        const imgChoice = image ? imageChoice(node) : NO_IMAGE_CHOICE;
        if (image) imageOp(node, id, ops, imageKey(node, imgChoice));
        if (kind === 'tile' && node.localName === 'video' && names.has('poster')) imageOp(node, id, ops, posterKey(node));
        if (names.has('popover') || names.has('open')) { if (stateful(node)) dirty.state.add(node); else { stateNodes.delete(id); if (!fullscreenIds.has(id)) sentStates.delete(id); } }
        // A new input type, or a select gaining/losing `multiple` (its options become/stop being form controls), re-serializes.
        // Pages re-set the same type on every render (github.com): that keeps the viewer's node (and its focus/caret).
        if ((node.localName === 'input' && names.has('type') || node.localName === 'select' && names.has('multiple')) && controlShape(node) !== controlShapes.get(id)) { dirty.replace.add(node); continue; }
        if (node.namespaceURI === HTML && node.localName === 'input' && node.type === 'image' && names.has('src')) imageOp(node, id, ops, inputImageKey(node));
        const attrs = attributes(node, node.baseURI, imgChoice);
        if (image) { syncPictureTracking(id, node, imgChoice); densityOp(id, attrs, ops); intrinsicOp(id, attrs, ops); dimOps(id, attrs, ops); if (names.has('sizes')) ops.push({ op: 'attr', id, name: 'chariox-sizes', value: attrs['chariox-sizes'] ?? null }); }
        if (node.namespaceURI === HTML && node.localName === 'input' && (names.has('type') || names.has('chariox-password'))) ops.push({ op: 'attr', id, name: 'chariox-password', value: attrs['chariox-password'] ?? null });
        for (const name of names) {
          if (name === 'href' || name === 'xlink:href') {
            // An SVG image's external URL travels as a resource key (the viewer sets href to the bytes); a
            // sprite's as a key plus its fragment.
            const keyed = node.namespaceURI === SVG && ['image', 'use'].includes(node.localName), key = keyed ? (node.localName === 'image' ? svgImageKey(node) : spriteKey(node)) : null;
            if (keyed) imageOp(node, id, ops, key);
            if (!key || node.localName === 'use') ops.push({ op: 'attr', id, name: 'href', value: attrs.href ?? null });
            if (valueNames.has('href')) ops.push({ op: 'attr', id, name: 'chariox-href', value: attrs['chariox-href'] ?? null });
            continue;
          }
          if ((name === 'src' || name === 'chariox-src') && valueNames.has('src')) ops.push({ op: 'attr', id, name: 'chariox-src', value: attrs['chariox-src'] ?? null });
          if (image && (name === 'width' || name === 'height')) continue;
          if (denied(name.toLowerCase())) continue; // never travels (the viewer's own src/handlers stay)
          ops.push({ op: 'attr', id, name, value: Object.hasOwn(attrs, name) ? attrs[name] : null });
          if (name.toLowerCase() === 'style') { const w = waapiByNode.get(node); if (w) sentWaapi.set(id, w); else sentWaapi.delete(id); }
        }
      }
      for (const node of dirty.replace) replaceNode(node);
      for (const node of dirty.frames) replaceNode(node);
      for (const node of dirty.text) {
        const id = mirrored(node); if (!id) { const mask = insideMask(node); if (mask) dirty.masks.add(mask); continue; }
        if (kindOf.get(id) === 'text') ops.push({ op: 'text', id, text: node.data });
      }
      // Upgraded custom elements attach shadow roots without a mutation record; so do ordinary hosts
      // attaching one late (a bounded rotating check, 5000 nodes per 2 s).
      for (const [id, host] of pendingHosts) if (host.shadowRoot) dirty.children.add(host);
      const hostNow = performance.now();
      if (hostNow - lastHostCheck > (urgent ? 3000 : 2000) && nodes.size) { lastHostCheck = hostNow; for (let i = 0; i < Math.min(5000, nodes.size); i++) { hostIterator ??= nodes.keys(); let item = hostIterator.next(); if (item.done) { hostIterator = nodes.keys(); item = hostIterator.next(); } const id = item.value, node = nodes.get(id); if (node && kindOf.get(id) === 'element') { if (node.shadowRoot && !mirrored(node.shadowRoot)) dirty.children.add(node); else if (pendingHosts.has(id) && (checkedClosed.get(node) !== node.matches(':defined') || node.matches(':defined') && hostNow - lastClosedCheck >= 2000)) closedTodo.add(node); } } }
      else if (urgent && hostNow - lastHostCheck > 2000 && nodes.size && !tileTimer) tileTimer = setTimeout(() => { tileTimer = 0; wake(); }, 100);
      // A snapshot spanning tasks is never restarted by a mutation (MP-10, BROWSER-UX-09): the
      // continuation reads each node when it reaches it. Children of nodes it already left are diffed
      // now; those of a node it is still walking wait until it closes, but drop forgotten children now.
      for (const node of deferred) { const id = mirrored(node); if (!id) deferred.delete(node); else if (!open.has(id)) { deferred.delete(node); dirty.children.add(node); } }
      for (const node of dirty.children) {
        const id = mirrored(node); if (!id || !open.has(id)) continue;
        dirty.children.delete(node); deferred.add(node);
        const list = kids.get(id), kept = list.filter(child => nodes.has(child));
        if (kept.length !== list.length) { kids.set(id, kept); partialOpen.add(id); ops.push({ op: 'children', id, children: [...kept], nodes: [], partial: true }); }
      }
      for (const node of dirty.children) {
        if (!node.isConnected) continue;
        const id = mirrored(node);
        if (!id) { const mask = insideMask(node); if (mask) dirty.masks.add(mask); continue; }
        const kind = kindOf.get(id);
        if (kind === 'mask' || kind === 'tile') { dirty.masks.add(node); continue; }
        if (!['element', 'document', 'shadow'].includes(kind) || styleNodes.has(id)) continue;
        childList(node, out, ops);
      }
      syncWaapi(waapiState, ops);
      // Masks and opaque regions (few): their size, and a mask's display, follow layout and style without
      // records (a Vault-filled field toggling display, a canvas resized by CSS); a new display re-serializes.
      // Defer ordinary tile size reads during an urgent DOM echo so a root class/theme toggle does not
      // force a full-document synchronous layout in the kernel renderer before sending the echo; bound
      // continuous deferral to 400ms independently per tile (and measure immediately if that tile's own
      // attributes mutated or once the 100ms idle wake fires) so an active sibling cannot starve another
      // tile's geometry update, while Vault masks always remain checked immediately.
      const tileNow = performance.now();
      for (const id of shapes.keys()) {
        const node = nodes.get(id), kind = kindOf.get(id); if (!node?.isConnected) continue;
        if (kind === 'tile') {
          if (urgent && !dirty.attrs.has(node)) {
            const since = tileDeferredSince.get(id) ?? tileNow;
            if (!tileDeferredSince.has(id)) tileDeferredSince.set(id, since);
            if (tileNow - since < 400) {
              if (!tileTimer) tileTimer = setTimeout(() => { tileTimer = 0; wake(); }, 100);
              continue;
            }
          }
          tileDeferredSince.delete(id);
        }
        const size = kind === 'tile' ? tileSize(node) : layoutSize(node), display = kind === 'mask' && node.nodeType === 1 ? getComputedStyle(node).display : null, last = shapes.get(id);
        if (last && display !== last.display) { const parent = nodes.get(parentOf.get(id)); replaceNode(node); if (parent) childList(parent, out, ops); continue; }
        if (last && (last.size[0] !== size[0] || last.size[1] !== size[1])) ops.push({ op: 'size', id, size });
        shapes.set(id, { size, display });
      }
      // Bounded reconciliation, 2000 controls per check from a rotating cursor (every control is
      // eventually sampled); unchanged controls stay silent (formOp compares with the last sent state).
      const formNow = performance.now();
      const scanInterval = urgent ? 3000 : 2000;
      if (formNow - lastFormCheck > scanInterval && formNodes.size) { lastFormCheck = formNow; const list = [...formNodes.values()]; formCursor %= list.length; for (let i = 0; i < Math.min(2000, list.length); i++) dirty.form.add(list[(formCursor + i) % list.length]); formCursor += 2000; }
      else if (urgent && formNow - lastFormCheck > 2000 && formNodes.size && !tileTimer) tileTimer = setTimeout(() => { tileTimer = 0; wake(); }, 100);
      if (formNow - lastStateCheck > scanInterval && stateNodes.size) { lastStateCheck = formNow; const list = [...stateNodes.values()]; stateCursor %= list.length; for (let i = 0; i < Math.min(2000, list.length); i++) dirty.state.add(list[(stateCursor + i) % list.length]); stateCursor += 2000; }
      else if (urgent && formNow - lastStateCheck > 2000 && stateNodes.size && !tileTimer) tileTimer = setTimeout(() => { tileTimer = 0; wake(); }, 100);
      reconcileFullscreen(ops);
      for (const node of dirty.state) { const id = mirrored(node); if (id && kindOf.get(id) === 'element' && stateful(node)) stateOp(node, id, ops); }
      for (const node of dirty.form) { const id = mirrored(node); if (id && kindOf.get(id) === 'element' && formControl(node)) { if (secretElement(node)) { const parent = nodes.get(parentOf.get(id)); replaceNode(node); if (parent) childList(parent, out, ops); } else formOp(node, id, ops); } }
      // Live focus may change a value without input events (programmatic writes), including inside same-origin frames.
      const active = deepActive();
      const activeId = active && mirrored(active);
      if (activeId && kindOf.get(activeId) === 'element' && ['input', 'textarea'].includes(active.localName) && !dirty.form.has(active)) formOp(active, activeId, ops);
      for (const node of dirty.scroll) { const id = node && mirrored(node); if (!id || node === document.documentElement) continue; if (node.nodeType === 9 && node !== document && node.defaultView) ops.push({ op: 'scroll', id, scroll: [node.defaultView.scrollX, node.defaultView.scrollY] }); else if (kindOf.get(id) === 'element') { const scroll = node === node.ownerDocument?.documentElement && node.ownerDocument.defaultView ? [node.ownerDocument.defaultView.scrollX, node.ownerDocument.defaultView.scrollY] : [node.scrollLeft, node.scrollTop]; if (scroll[0] || scroll[1]) scrolledIds.add(id); else scrolledIds.delete(id); ops.push({ op: 'scroll', id, scroll }); } }
      // CSSOM edits (insertRule/replaceSync, rule.style writes) produce no mutation record: CDP reports
      // them (sheetChanged); the cheap signature (rule count, disabled) still runs every drain.
      for (const [id, entry] of styleNodes) {
        const sheet = entry.node.sheet, signature = sheet ? sheetSignature(sheet) : '';
        if (dirty.sheets.has(entry.node) || dirty.cssom.has(entry.node) || signature !== entry.signature) {
          const readElsewhere = entry.external !== null; // the viewer holds the text the kernel read, not `entry.text`
          let text = '', media = sheet ? sheet.media.mediaText : entry.node.getAttribute('media'); if (media && media.length > 4096) media = null;
          // An unreadable sheet is re-read through CDP when it (re)loaded or its URL changed, not when CDP first reports it
          // or only its disabled state changed. One that is disabled is read when it is turned on.
          if (sheet) {
            try { text = css(sheet, sheet.href ?? entry.node.baseURI); entry.external = null; } catch {
              if (dirty.sheets.has(entry.node)) entry.external = null;
              const from = sheet.disabled ? null : readByKernel(sheet, entry.node.baseURI);
              if (from && entry.external !== (from.text ?? from.url)) { pendingSheets.push({ id, ...from, top: topRoot(entry.node) }); entry.external = from.text ?? from.url; }
              text = entry.text;
            }
            if (sheet.disabled) media = 'not all';
          } else entry.external = null;
          entry.signature = signature; entry.imports = imports(sheet);
          if (text !== entry.text || readElsewhere && entry.external === null) { if (text.length > CSS_BUDGET) throw new Error('mirror2:byte_budget'); entry.text = text; ops.push({ op: 'css', id, css: text }); }
          // Effective media: the CSSOM media list and `sheet.disabled` change it without any mutation or event.
          if ((media || null) !== entry.media) { entry.media = media || null; ops.push({ op: 'attr', id, name: 'media', value: entry.media }); }
        }
      }
      const edited = adoptedDirty ? adoptedEdited() : new Set(); adoptedDirty = false;
      for (const [id, root] of roots) {
        const signature = adoptedSignature(root);
        if (signature !== rootSignatures.get(id) || edited.has(id)) { rootSignatures.set(id, signature); ops.push({ op: 'adopted', id, sheets: adopted(root, id) }); }
      }
      for (const [id, last] of fragments) { const doc = nodes.get(id), now = doc ? fragmentOf(doc) : last; if (now !== last) { fragments.set(id, now); ops.push({ op: 'fragment', id, fragment: now }); } }
      const scrolled = dirty.scroll.size > 0;
      const styleDirtied = dirty.attrs.size > 0 || dirty.children.size > 0 || dirty.sheets.size > 0 || dirty.cssom.size > 0 || dirty.replace.size > 0;
      if (styleDirtied && continuation) continuation.invalidateRank?.();
      for (const key of Object.keys(dirty)) dirty[key].clear();
      // Echoes and page changes go alone for one credit; the continuation then resumes even on a busy page.
      // When an earlier large packet is still unacknowledged on the wire (`holdBulk`), hold continuation
      // chunks so below-the-fold DOM never piles up behind the link ahead of echoes or navigations.
      const continuationReady = () => {
        if (!continuation) return false;
        if (flushRequested || !deferral?.walked) return true;
        const activeEl = deepActive();
        if (activeEl && !mirrored(activeEl) && continuation.promoteNode?.(activeEl)) return true;
        return continuation.hasInBand?.() ?? true;
      };
      if (!holdBulk && continuationReady() && (yielded || !urgent && !ops.length)) {
        yielded = false;
        for (const root of [document, ...roots.values()]) collectClocks(root);
        ops.push(...continuationOps(chunk(4096, flushRequested ? 1024 : 512)));
      } else if (!holdBulk && continuationReady()) yielded = true;
      if (continuation && deferral?.walked && !flushRequested) armQuietLookahead();
      // Keep urgent non-scroll attribute echoes free of synchronous scrollX/scrollY layout reads;
      // when scrolled and layout-affecting mutations arrive, reconcile any Blink scroll-anchor
      // adjustment in a zero-delay follow-up task once Blink's own task completes.
      if (urgent && !scrolled && styleDirtied && (cachedScroll[0] > 0 || cachedScroll[1] > 0) && !scrollCheckTimer) {
        scrollCheckTimer = setTimeout(() => {
          scrollCheckTimer = 0;
          const next = [scrollX, scrollY];
          if (next[0] !== cachedScroll[0] || next[1] !== cachedScroll[1]) {
            cachedScroll = next; dirty.scroll.add(document.documentElement); wake();
          }
        }, 0);
      }
      const finalOps = fontOps(ops);
      if (!urgent || scrolled || guttersDue) gutterOps(finalOps); else if (styleDirtied) watchGutters();
      if (finalOps.length > 0) { clickedAt = -Infinity; clearTimeout(clickFocusTimer); clickFocusTimer = 0; }
      const addedIds = finalOps.flatMap(op => op.op === 'children' ? op.nodes.map(record => record.id) : []);
      const boxes = addedIds.length ? collectBoxes(addedIds) : undefined;
      return packRepeatedSheets({ turn: ++turn, ops: finalOps, changed: rebound, ...(boxes ? { boxes } : {}), ...take(), ...header(urgent && !scrolled, urgent && styleDirtied), closed_candidates: closedTodo.size > 0, pressed: finalOps.length > 0 ? 0 : clickHoldMs(), loaded: loadedCount() });
      });
    };
    const topBox = node => {
      let [x, y, width, height] = hostBox(node);
      for (let view = node.ownerDocument.defaultView; view && view !== window; view = view.parent) {
        const owner = view.frameElement;
        if (!owner) break;
        const b = owner.getBoundingClientRect(), style = owner.ownerDocument?.defaultView?.getComputedStyle?.(owner);
        x += b.x + owner.clientLeft + (parseFloat(style?.paddingLeft) || 0);
        y += b.y + owner.clientTop + (parseFloat(style?.paddingTop) || 0);
      }
      return [x, y, width, height];
    };
    // What a closed root's content paints, which can lie outside its host's own box (a 0x0 host with fixed content),
    // in the host's coordinates; null when it adds nothing to the host's box.
    const closedInk = (node, [x, y, width, height]) => {
      const root = closedRoots.get(node); if (!root) return null;
      // The host's own frame offset (topBox) applies to its content as well.
      const [dx, dy] = [x - hostBox(node)[0], y - hostBox(node)[1]];
      let left = x, top = y, right = x + width, bottom = y + height, empty = !(width > 0 && height > 0), grown = false, seen = 0;
      for (const element of root.querySelectorAll('*')) {
        if (++seen > 4096) break;
        const r = element.getBoundingClientRect();
        if (!(r.width > 0 && r.height > 0) || invisible(element)) continue;
        const [l, t] = [r.x + dx, r.y + dy];
        if (empty) { [left, top, right, bottom, empty] = [l, t, l + r.width, t + r.height, false]; grown = true; continue; }
        if (l < left || t < top || l + r.width > right || t + r.height > bottom) grown = true;
        left = Math.min(left, l); top = Math.min(top, t); right = Math.max(right, l + r.width); bottom = Math.max(bottom, t + r.height);
      }
      return grown ? [left, top, right - left, bottom - top] : null;
    };
    // Row 1218 Fix 4: when a document has an active fullscreenElement (top layer), any opaque tile
    // outside that fullscreen subtree (e.g. YouTube #cinematics ambient canvases or background inline
    // players) is completely occluded and must not open/keep a live region video stream or still.
    const inSubtree = (root, target) => {
      for (let at = target, depth = 0; at && depth < DEPTH; depth++) {
        if (at === root) return true;
        at = at.assignedSlot ?? at.parentElement ?? (at.parentNode?.nodeType === 11 ? at.parentNode.host : null);
      }
      return false;
    };
    const fullscreenOccluded = node => {
      for (let at = node, depth = 0; at && depth < DEPTH; depth++) {
        const doc = at.ownerDocument;
        let fs = doc?.fullscreenElement ?? doc?.webkitFullscreenElement ?? null;
        for (let d = 0; fs && d < DEPTH; d++) {
          const deeper = fs.shadowRoot?.fullscreenElement ?? null;
          if (!deeper || deeper === fs) break;
          fs = deeper;
        }
        if (fs && !inSubtree(fs, at)) return true;
        const frame = doc?.defaultView?.frameElement;
        if (!frame || doc === document) break;
        at = frame;
      }
      return false;
    };
    // Row 2842: near-viewport pre-capture window for ready <video> elements so scrolling into a video
    // shows its decoded first frame immediately instead of an empty box while the stream attaches.
    const NEAR_VIDEO_VIEWPORTS = 1.25;
    const MAX_NEAR_VIDEO_STILLS = 4;
    const nearVideoBounds = box => {
      const [x, y, width, height] = box;
      if (!(width >= 2 && height >= 2)) return -1;
      const marginY = Math.max(240, Math.ceil(innerHeight * NEAR_VIDEO_VIEWPORTS));
      const marginX = Math.max(160, Math.ceil(innerWidth * 0.5));
      if (x + width <= -marginX || x >= innerWidth + marginX || y + height <= -marginY || y >= innerHeight + marginY) return -1;
      const dx = x + width <= 0 ? -(x + width) : x >= innerWidth ? x - innerWidth : 0;
      const dy = y + height <= 0 ? -(y + height) : y >= innerHeight ? y - innerHeight : 0;
      return dy * 10000 + dx;
    };
    const isReadyNearVideo = node => {
      if (!(node.readyState >= 2 && node.videoWidth > 0 && node.videoHeight > 0)) return false;
      if (invisible(node) || fullscreenOccluded(node)) return false;
      if (Boolean(posterKey(node)) && node.paused && node.currentTime === 0) return false;
      return nearVideoBounds(topBox(node)) >= 0;
    };
    // Opaque regions visible now, in top-level viewport CSS pixels. A closed root's region also gives the box its content
    // paints (ink), which its still covers. Also reports at most MAX_NEAR_VIDEO_STILLS nearest off-screen <video> tiles
    // within NEAR_VIDEO_VIEWPORTS that already hold a decoded frame (readyState >= 2), tagged `nearVideo: true`.
    const opaqueBoxes = () => {
      const out = [], nearVideos = [];
      for (const id of opaque) {
        const node = nodes.get(id);
        if (!node?.isConnected || kindOf.get(id) !== 'tile' && !foreign.has(id)) continue;
        if (fullscreenOccluded(node)) continue;
        const own = topBox(node), ink = closedInk(node, own), [x, y, width, height] = ink ?? own;
        const posterOnly = node.namespaceURI === HTML && node.localName === 'video' && node.readyState < 2 && !node.controls && Boolean(posterKey(node));
        if (width > 0 && height > 0 && x < innerWidth && y < innerHeight && x + width > 0 && y + height > 0 && !invisible(node)) {
          const cause = distorted(node), dropShadowOnly = cause === 'drop_shadow' || cause === 'drop_shadow_ancestor';
          const video = (!cause || dropShadowOnly) && !posterOnly && node.namespaceURI === HTML && node.localName === 'video';
          out.push({ id, box: own, ...(ink ? { ink } : {}), view: [innerWidth, innerHeight], ...(foreign.has(id) ? { foreign: true } : {}), ...(posterOnly ? { posterOnly: true } : {}), ...(cause ? { distorted: cause, tag: node.localName } : {}), ...(video ? { video: true, scroll: [Math.round(scrollX), Math.round(scrollY)] } : {}) });
        } else if (window === window.top && !foreign.has(id) && node.namespaceURI === HTML && node.localName === 'video' && node.readyState >= 2 && node.videoWidth > 0 && node.videoHeight > 0 && !invisible(node) && !(Boolean(posterKey(node)) && node.paused && node.currentTime === 0)) {
          const dist = nearVideoBounds(own);
          if (dist >= 0) {
            const cause = distorted(node);
            nearVideos.push({ dist, entry: { id, box: own, view: [innerWidth, innerHeight], video: true, nearVideo: true, ...(cause ? { distorted: cause, tag: node.localName } : {}) } });
          }
        }
      }
      if (nearVideos.length) {
        nearVideos.sort((a, b) => a.dist - b.dist);
        for (const item of nearVideos.slice(0, MAX_NEAR_VIDEO_STILLS)) out.push(item.entry);
      }
      return out;
    };
    // Closed-root hosts whose external ink still is no longer painted (dismissed, emptied, or hidden),
    // distinct from hosts that still paint ink outside the current viewport (scrolled offscreen).
    const emptyInk = ids => {
      const clear = [], gone = [];
      for (const id of ids) {
        const node = nodes.get(id);
        if (!node?.isConnected || kindOf.get(id) !== 'tile') { gone.push(id); continue; }
        if (invisible(node) || !closedInk(node, topBox(node))) clear.push(id);
      }
      return { clear, gone };
    };
    // §2a lease geometry: live protection/identity and every owning viewport.
    // Private values only; no new packet fields or client-selected rectangles.
    const intersect = (a,b) => { const x=Math.max(a[0],b[0]),y=Math.max(a[1],b[1]);return [x,y,Math.max(0,Math.min(a[0]+a[2],b[0]+b[2])-x),Math.max(0,Math.min(a[1]+a[3],b[1]+b[3])-y)]; };
    const clipsOverflow = v => v === 'hidden' || v === 'clip' || v === 'auto' || v === 'scroll';
    const createsContainingBlock = s =>
      (s.transform && s.transform !== 'none')
      || (s.translate && s.translate !== 'none')
      || (s.rotate && s.rotate !== 'none')
      || (s.scale && s.scale !== 'none')
      || (s.filter && s.filter !== 'none')
      || (s.perspective && s.perspective !== 'none')
      || (s.backdropFilter && s.backdropFilter !== 'none')
      || /\b(?:paint|layout|strict|content)\b/.test(s.contain ?? '')
      || s.contentVisibility === 'auto' || s.contentVisibility === 'hidden'
      || /(?:^|[\s,])(?:transform|translate|rotate|scale|filter|perspective|backdrop-filter|contain)(?=$|[\s,])/.test(s.willChange ?? '');
    const axisAlignedScale = el => {
      for (let at = el, depth = 0; at && depth < DEPTH; depth++, at = at.assignedSlot ?? at.parentElement ?? (at.getRootNode?.()?.nodeType === 11 ? at.getRootNode().host : null) ?? at.ownerDocument?.defaultView?.frameElement) {
        if (at.nodeType !== 1) continue;
        const s = at.ownerDocument?.defaultView?.getComputedStyle(at);
        if (!s || (at !== el && s.display === 'contents')) continue;
        if (s.rotate && s.rotate !== 'none') return false;
        if (s.scale && s.scale !== 'none') {
          const parts = s.scale.trim().split(/\s+/).map(Number);
          if (parts.some(n => !Number.isFinite(n) || n <= 0)) return false;
        }
        if (s.transform && s.transform !== 'none') {
          if (typeof DOMMatrixReadOnly === 'undefined') return false;
          const m = new DOMMatrixReadOnly(s.transform);
          if (!(m.is2D && m.b === 0 && m.c === 0 && m.a > 0 && m.d > 0)) return false;
        }
      }
      return true;
    };
    const clipAncestors = (target, rect) => {
      if (closedRoots.has(target) || topLayer(target)) return rect;
      const doc = target.ownerDocument, view = doc?.defaultView;
      let pos = view?.getComputedStyle(target).position ?? 'static';
      const step = el => el.assignedSlot ?? el.parentElement ?? (el.getRootNode?.()?.nodeType === 11 ? el.getRootNode().host : null);
      for (let at = step(target), depth = 0; at && depth < DEPTH; depth++, at = step(at)) {
        if (at.nodeType !== 1 || at === doc.documentElement || at === doc.body) continue;
        const s = view?.getComputedStyle(at);
        if (!s || s.display === 'contents') continue;
        const ancestorTopLayer = topLayer(at);
        if (pos === 'fixed') {
          if (!createsContainingBlock(s)) {
            if (ancestorTopLayer) break;
            continue;
          }
        } else if (pos === 'absolute') {
          if (s.position === 'static' && !createsContainingBlock(s)) {
            if (ancestorTopLayer) break;
            continue;
          }
        }
        if (s.display !== 'inline') {
          const cx = clipsOverflow(s.overflowX), cy = clipsOverflow(s.overflowY);
          if ((cx || cy) && axisAlignedScale(at)) {
            const r = at.getBoundingClientRect();
            const ow = at.offsetWidth, oh = at.offsetHeight;
            const sx = ow > 0 ? r.width / ow : (moved(at) ? 0 : 1);
            const sy = oh > 0 ? r.height / oh : (moved(at) ? 0 : 1);
            if (sx > 0 && sy > 0) {
              const left = r.x + (at.clientLeft || 0) * sx, top = r.y + (at.clientTop || 0) * sy;
              const width = at.clientWidth !== undefined ? at.clientWidth * sx : r.width;
              const height = at.clientHeight !== undefined ? at.clientHeight * sy : r.height;
              if (cx) rect = intersect(rect, [left, -1e9, width, 2e9]);
              if (cy) rect = intersect(rect, [-1e9, top, 2e9, height]);
            }
          }
        }
        if (ancestorTopLayer) break;
        pos = s.position || 'static';
      }
      return rect;
    };
    const regionShape = id => {
      const node = live(id), kind = kindOf.get(id);
      if (kind !== 'tile' && !(kind === 'frame' && foreign.has(id))) throw new Error('mirror2 region required');
      if (invisible(node) || fullscreenOccluded(node)) throw new Error('mirror2 region invisible');
      // Row 489: a closed root's content can paint outside its host's box (Chromium's PDF body is 0 high, its viewer
      // iframe absolute in the root): the region covers that ink, as opaqueBoxes reports it.
      // The host's own box stays the origin (element offset, input); only the captured area grows to the root's ink.
      let bounds=box(node),clip=clipAncestors(node,intersect(closedInk(node,bounds)??bounds,[0,0,node.ownerDocument.defaultView.innerWidth,node.ownerDocument.defaultView.innerHeight]));
      for(let view=node.ownerDocument.defaultView;view !== window;view=view.parent){
        const owner=view.frameElement;if(!owner)throw new Error('mirror2 frame unavailable');
        // The owner's origin maps the child by translation only: a rotated/scaled owner (or ancestor of it) would misplace the crop.
        if(moved(owner))throw new Error('mirror2 region frame transformed');
        const r=owner.getBoundingClientRect(),style=owner.ownerDocument?.defaultView?.getComputedStyle?.(owner)??getComputedStyle(owner),x=r.x+owner.clientLeft+(parseFloat(style.paddingLeft)||0),y=r.y+owner.clientTop+(parseFloat(style.paddingTop)||0);
        bounds=[bounds[0]+x,bounds[1]+y,bounds[2],bounds[3]];clip=[clip[0]+x,clip[1]+y,clip[2],clip[3]];
        clip=clipAncestors(owner,intersect(clip,[0,0,view.parent.innerWidth,view.parent.innerHeight]));
      }
      if(!(clip[2]>0&&clip[3]>0))throw new Error('mirror2 region offscreen');
      const vv=window.visualViewport;
      const pageX=Number.isFinite(vv?.pageLeft)?vv.pageLeft:(Number.isFinite(window.scrollX)?window.scrollX:0);
      const pageY=Number.isFinite(vv?.pageTop)?vv.pageTop:(Number.isFinite(window.scrollY)?window.scrollY:0);
      const pageScale=Number.isFinite(vv?.scale)?vv.scale:1;
      let scrollGen=viewportScrollGen;
      const seen=new Set();
      for(let at=node;at&&!seen.has(at);){
        seen.add(at);
        const count=scrollCounts.get(at);
        if(count)scrollGen+=count;
        if(at.nodeType===9)at=at!==document&&at.defaultView&&at.defaultView!==window?at.defaultView.frameElement:null;
        else at=at.assignedSlot??at.parentNode??at.host??null;
      }
      const out={id,box:bounds,clip,distorted:distorted(node),media:node.namespaceURI===HTML&&['video','canvas','object','embed'].includes(node.localName),page_origin:{pageX,pageY,scale:pageScale,scroll_gen:scrollGen}};
      if(foreign.has(id)){
        out.moved=moved(node);
        const style=getComputedStyle(node),left=node.clientLeft+(parseFloat(style.paddingLeft)||0),top=node.clientTop+(parseFloat(style.paddingTop)||0);
        const width=node.clientWidth-(parseFloat(style.paddingLeft)||0)-(parseFloat(style.paddingRight)||0),height=node.clientHeight-(parseFloat(style.paddingTop)||0)-(parseFloat(style.paddingBottom)||0);
        out.contentBox=[bounds[0]+left,bounds[1]+top,width,height];
      }
      return out;
    };
    const mediaNode = id => {
      const node=live(id);
      return kindOf.get(id)==='tile'&&node.namespaceURI===HTML&&['video','canvas','object','embed'].includes(node.localName)?node:null;
    };
    const opaqueElementColor = color => {
      if (!color || color === 'transparent') return false;
      const trimmed = color.trim();
      const rgba = /^rgba?\(\s*[\d.]+\s*[,\s]\s*[\d.]+\s*[,\s]\s*[\d.]+\s*(?:[,/]\s*([\d.]+%?)\s*)?\)$/.exec(trimmed);
      if (rgba) {
        if (rgba[1] === undefined) return true;
        const alpha = rgba[1].endsWith('%') ? parseFloat(rgba[1]) / 100 : parseFloat(rgba[1]);
        return Number.isFinite(alpha) && alpha >= 0.999;
      }
      const color4 = /^(?:ok(?:lab|lch)|lab|lch|color)\(([^()]+)\)$/i.exec(trimmed);
      if (!color4) return false;
      const slash = color4[1].indexOf('/');
      if (slash < 0) return true;
      const rawAlpha = color4[1].slice(slash + 1).trim();
      if (!/^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?%?$/i.test(rawAlpha)) return false;
      const alpha = rawAlpha.endsWith('%') ? parseFloat(rawAlpha) / 100 : parseFloat(rawAlpha);
      return Number.isFinite(alpha) && alpha >= 0.999;
    };
    const styleOf = node => (node?.ownerDocument?.defaultView ?? window).getComputedStyle(node);
    const flatAncestor = (node, acrossFrames = false) =>
      node.assignedSlot ?? node.parentElement ?? node.getRootNode?.()?.host ?? (acrossFrames ? node.ownerDocument?.defaultView?.frameElement : null);
    const styleHasMask = st => Boolean((st.maskImage && st.maskImage !== 'none') || (st.webkitMaskImage && st.webkitMaskImage !== 'none'));
    const layoutParentDisplay = e => {
      for (let a = flatAncestor(e), d = 0; a && d < DEPTH; d++, a = flatAncestor(a)) {
        const disp = styleOf(a).display;
        if (disp !== 'contents') return disp;
      }
      return '';
    };
    const makesContext = e => {
      if (e === e.ownerDocument.documentElement) return true;
      const st = styleOf(e);
      if (st.display === 'contents') return false;
      const parent = layoutParentDisplay(e);
      return st.position === 'fixed' || st.position === 'sticky' || st.zIndex !== 'auto' && (st.position !== 'static' || /flex|grid/.test(parent)) || st.opacity !== '1' || st.transform !== 'none' || Boolean(st.translate && st.translate !== 'none') || Boolean(st.rotate && st.rotate !== 'none') || Boolean(st.scale && st.scale !== 'none') || st.filter !== 'none' || st.backdropFilter !== 'none' || st.mixBlendMode !== 'normal' || st.isolation === 'isolate' || st.clipPath !== 'none' || styleHasMask(st) || st.perspective !== 'none' || Boolean(st.contentVisibility && st.contentVisibility !== 'visible') || /paint|layout|strict|content/.test(st.contain) || /\b(?:transform|translate|rotate|scale|opacity|filter|backdrop-filter|clip-path|mask|mask-image|isolation|mix-blend-mode|perspective|contain|z-index|position)\b/.test(st.willChange);
    };
    // Row 1218 Fix 7: CSS 2.1 Appendix E painting-order comparison between two same-document elements
    // (used when pointer-events:none omits a backdrop canvas from elementsFromPoint).
    const paintsBehind = (below, above) => {
      if (!below || !above || below === above || below.ownerDocument !== above.ownerDocument) return false;
      if (below.contains(above) || above.contains(below)) return false;
      const root = below.ownerDocument.documentElement;
      const chain = el => {
        const list = [];
        for (let at = el, d = 0; at && d < DEPTH; d++, at = flatAncestor(at)) {
          list.push(at);
          if (at === root) break;
        }
        return list;
      };
      const cb = chain(below), ca = chain(above), caSet = new Set(ca), cbSet = new Set(cb);
      if (caSet.has(below) || cbSet.has(above)) return false;
      let shared = root;
      for (const el of cb) {
        if (caSet.has(el) && makesContext(el)) { shared = el; break; }
      }
      const participant = (el, ch) => {
        let topCtx = null, topPos = null;
        for (const a of ch) {
          if (a === shared) break;
          if (makesContext(a)) topCtx = a;
          if (styleOf(a).position !== 'static') topPos = a;
        }
        const p = topCtx ?? topPos ?? el;
        const st = styleOf(p), pDisp = layoutParentDisplay(p);
        const hasZ = st.zIndex !== 'auto' && (st.position !== 'static' || /flex|grid/.test(pDisp));
        const z = hasZ ? parseInt(st.zIndex, 10) : 0;
        const tier = z < 0 ? -1 : z > 0 ? 2 : (st.position !== 'static' || makesContext(p)) ? 1 : 0;
        return { p, tier, z };
      };
      const pb = participant(below, cb), pa = participant(above, ca);
      if (pb.tier !== pa.tier) return pb.tier < pa.tier;
      if (pb.z !== pa.z) return pb.z < pa.z;
      if (pb.p === pa.p) return false;
      const cbP = cb.slice(cb.indexOf(pb.p)), caP = ca.slice(ca.indexOf(pa.p));
      let ib = cbP.length - 1, ia = caP.length - 1;
      if (cbP[ib] !== caP[ia]) return false;
      while (ib >= 0 && ia >= 0 && cbP[ib] === caP[ia]) { ib--; ia--; }
      if (ib < 0 || ia < 0) return false;
      const bNode = cbP[ib], aNode = caP[ia];
      if (bNode.getRootNode() !== aNode.getRootNode()) return false;
      return Boolean(bNode.compareDocumentPosition(aNode) & 4);
    };
    // Row 1218 Fix 4/7: detect when a background <canvas> (e.g. YouTube #cinematics ambient glow,
    // including pointer-events:none canvases omitted by elementsFromPoint) is completely hidden behind
    // an opaque solid-background container (e.g. #movie_player) at its center and four inset corners.
    const occludedByOpaqueElement = node => {
      if (node.namespaceURI !== HTML || node.localName !== 'canvas') return false;
      const doc = node.ownerDocument, view = doc?.defaultView;
      if (!view || typeof doc.elementsFromPoint !== 'function') return false;
      const r = node.getBoundingClientRect();
      if (!(r.width > 2 && r.height > 2)) return false;
      const left = Math.max(r.left + 1, 0), top = Math.max(r.top + 1, 0), right = Math.min(r.right - 1, view.innerWidth - 1), bottom = Math.min(r.bottom - 1, view.innerHeight - 1);
      if (right <= left || bottom <= top) return false;
      const nodeAncestors = new Set();
      for (let a = flatAncestor(node), d = 0; a && d < DEPTH; d++, a = flatAncestor(a)) nodeAncestors.add(a);
      let cover = null;
      for (const [x, y] of [[(left + right) / 2, (top + bottom) / 2], [left, top], [right, top], [left, bottom], [right, bottom]]) {
        const stack = doc.elementsFromPoint(x, y), at = stack.indexOf(node);
        // When node has pointer-events:none (at < 0), use CSS painting order (paintsBehind) so
        // front HUD overlay canvases are never mistaken as behind body/wrappers.
        if (at === 0) return false;
        const candidates = at > 0 ? stack.slice(0, at) : stack;
        const above = candidates.find(e => {
          if (e === node || nodeAncestors.has(e) || e.contains(node) || node.contains(e)) return false;
          if (at < 0 && !paintsBehind(node, e)) return false;
          const b = e.getBoundingClientRect();
          if (b.left > r.left + 0.5 || b.top > r.top + 0.5 || b.right < r.right - 0.5 || b.bottom < r.bottom - 0.5) return false;
          const st = view.getComputedStyle(e);
          if (st.visibility !== 'visible' || st.opacity !== '1' || st.mixBlendMode !== 'normal' || st.clipPath !== 'none' || styleHasMask(st)) return false;
          if ([st.borderTopLeftRadius, st.borderTopRightRadius, st.borderBottomLeftRadius, st.borderBottomRightRadius].some(v => parseFloat(v) > 0)) return false;
          return opaqueElementColor(st.backgroundColor);
        });
        if (!above || (cover && above !== cover)) return false;
        cover = above;
      }
      if (!cover) return false;
      for (let a = flatAncestor(cover), d = 0; a && d < DEPTH; d++, a = flatAncestor(a)) {
        if (a === node || nodeAncestors.has(a) || a.contains(node)) break;
        const st = view.getComputedStyle(a);
        if (st.opacity !== '1' || st.mixBlendMode !== 'normal' || st.clipPath !== 'none' || styleHasMask(st)) return false;
      }
      return true;
    };
    // Row 1218 Fix 7: exclude a pointer-events:none backdrop <canvas> that paints behind an overlapping
    // visible <video> (e.g. YouTube #cinematics ambient glow extending around #movie_player without CSS blur):
    // opening a region video for it would mount a top-layer popover over the playing <video> and run a second
    // 60 fps display subscription. Mirror2's opaqueBoxes() stills still paint it behind the player at 1 Hz.
    const backdropCanvasBehindVideo = (node, clip, videos) => {
      if (node.namespaceURI !== HTML || node.localName !== 'canvas') return false;
      if (styleOf(node).pointerEvents !== 'none') return false;
      for (const { node: videoNode, clip: vclip } of videos) {
        const ox = Math.min(clip[0] + clip[2], vclip[0] + vclip[2]) - Math.max(clip[0], vclip[0]);
        const oy = Math.min(clip[1] + clip[3], vclip[1] + vclip[3]) - Math.max(clip[1], vclip[1]);
        if (ox > 0 && oy > 0 && paintsBehind(node, videoNode)) return true;
      }
      return false;
    };
    const effectiveOpacity = node => {
      let op = 1;
      for (let at = node, depth = 0; at && depth < DEPTH; depth++, at = flatAncestor(at, true)) {
        if (at.nodeType !== 1) continue;
        const v = Number(styleOf(at).opacity);
        if (Number.isFinite(v)) op *= v;
        if (op <= 0) return 0;
      }
      return op;
    };
    // Row 1218 Fix 6: a purely decorative non-interactive blurred <canvas> backdrop (e.g. YouTube
    // #cinematics ambient glow, which crossfades two opacity-cycling canvases every 5 s behind the
    // player) must not open a 60 fps region video overlay or churn leases on opacity swaps; Mirror2's
    // opaqueBoxes() stills still paint it in its real CSS z-order behind the player.
    const blurredAmbientCanvas = node => {
      if (node.namespaceURI !== HTML || node.localName !== 'canvas') return false;
      if (styleOf(node).pointerEvents !== 'none') return false;
      for (let at = node, depth = 0; at && depth < DEPTH; depth++, at = flatAncestor(at, true)) {
        if (at.nodeType !== 1) continue;
        const filter = styleOf(at).filter;
        if (filter && filter !== 'none' && /\bblur\(\s*(?:[1-9]\d*(?:\.\d+)?|0?\.[1-9]\d*)/i.test(filter)) return true;
      }
      return false;
    };
    const measureRegion = id => {
      const node = nodes.get(id);
      if (!node?.isConnected || node.nodeType !== 1 && node.nodeType !== 3) return { missing: 'stale' };
      const kind = kindOf.get(id);
      if (kind !== 'tile' && !(kind === 'frame' && foreign.has(id))) return { missing: 'kind' };
      if (fullscreenOccluded(node)) return { missing: 'fullscreen' };
      if (invisible(node)) return { missing: 'invisible' };
      // Row 1218 Fix 7: recheck cheap canvas exclusions on already-active leases so a canvas admitted
      // before an opaque player or playing <video> appears above it retires cleanly on validation.
      if (blurredAmbientCanvas(node) || occludedByOpaqueElement(node)) return { missing: 'excluded' };
      let box;
      try {
        box = regionShape(id);
      } catch (error) {
        const msg = String(error?.message ?? '');
        if (msg.includes('offscreen')) return { missing: 'offscreen' };
        if (msg.includes('transformed')) return { missing: 'transformed' };
        if (msg.includes('frame unavailable')) return { missing: 'frame' };
        return { missing: 'shape' };
      }
      if (node.namespaceURI === HTML && node.localName === 'canvas' && styleOf(node).pointerEvents === 'none') {
        const videos = [];
        for (const otherId of opaque) {
          if (otherId === id || kindOf.get(otherId) !== 'tile') continue;
          const other = nodes.get(otherId);
          if (!other || other.namespaceURI !== HTML || other.localName !== 'video') continue;
          try { videos.push({ node: other, clip: regionShape(otherId).clip }); } catch {}
        }
        if (videos.length && backdropCanvasBehindVideo(node, box.clip, videos)) return { missing: 'excluded' };
      }
      return { box };
    };
    const regionBoxes = () => {
      const out=[];
      for(const id of opaque) if(kindOf.get(id)==='tile'||foreign.has(id)) {
        const node = nodes.get(id);
        if (node && (blurredAmbientCanvas(node) || occludedByOpaqueElement(node))) continue;
        try{out.push(regionShape(id));}catch{} // disconnected/protected/fully clipped/invisible => no capability
      }
      if (out.length <= 1) return out;
      // Row 1218 Fix 7: filter behind-video backdrop canvases BEFORE coveredBy() so single-video
      // pages with ambient canvases never trigger full-frame getImageData GPU readbacks.
      const videos = out.map(b => ({ node: nodes.get(b.id), clip: b.clip }))
        .filter(({ node }) => node && node.namespaceURI === HTML && node.localName === 'video');
      const unoccluded = out.filter(b => {
        const node = nodes.get(b.id);
        if (node && backdropCanvasBehindVideo(node, b.clip, videos)) return false;
        return true;
      });
      if (unoccluded.length <= 1) return unoccluded;
      const mainIds = unoccluded.filter(b => !foreign.has(b.id)).map(b => b.id);
      const covers = mainIds.length > 1 ? coveredBy(mainIds) : {};
      const visible = unoccluded.filter(b => !covers[b.id]);
      if (visible.length <= 1) return visible;
      // Row 1218 Fix 4/6: deduplicate stacked composited <canvas> regions sharing the exact same
      // viewport clip rect; break equal paintRank ties (e.g. pointer-events:none) by higher
      // effective opacity and keep the existing earlier canvas on ties instead of flipping.
      const sameClip = (a, b) => a.length === 4 && b.length === 4 && Math.abs(a[0] - b[0]) <= 2 && Math.abs(a[1] - b[1]) <= 2 && Math.abs(a[2] - b[2]) <= 2 && Math.abs(a[3] - b[3]) <= 2;
      const paintRank = b => {
        const node = nodes.get(b.id);
        const doc = node?.ownerDocument;
        if (!node || !doc || typeof doc.elementsFromPoint !== 'function') return Infinity;
        const stack = doc.elementsFromPoint(b.clip[0] + b.clip[2] / 2, b.clip[1] + b.clip[3] / 2);
        const idx = stack.indexOf(node);
        return idx >= 0 ? idx : Infinity;
      };
      const kept = [];
      for (const b of visible) {
        const node = nodes.get(b.id);
        const isCanvas = Boolean(node && node.namespaceURI === HTML && node.localName === 'canvas');
        if (!isCanvas) { kept.push(b); continue; }
        const dupIdx = kept.findIndex(other => {
          const onode = nodes.get(other.id);
          return onode && onode.namespaceURI === HTML && onode.localName === 'canvas' && sameClip(other.clip, b.clip);
        });
        if (dupIdx < 0) { kept.push(b); continue; }
        const prevNode = nodes.get(kept[dupIdx].id);
        const prevRank = paintRank(kept[dupIdx]), nextRank = paintRank(b);
        const prevOp = prevNode ? effectiveOpacity(prevNode) : 0, nextOp = node ? effectiveOpacity(node) : 0;
        if (nextRank < prevRank || (nextRank === prevRank && nextOp > prevOp)) kept[dupIdx] = b;
      }
      return kept;
    };
    // A viewport screenshot of a region already holds its compositing (any transform beyond a translation,
    // also size-preserving ones like rotate(180deg) or scaleX(-1); a filter; opacity or blending on it, an
    // ancestor or a same-origin frame owner), which the mirrored DOM applies again: such regions are flagged (the service then needs the
    // element's own pixels, else labelled video).
    const linear = transform => { if (transform === 'none') return false; const m = new DOMMatrixReadOnly(transform); return !(m.is2D && m.a === 1 && m.b === 0 && m.c === 0 && m.d === 1); };
    // A fully transparent or hidden element paints nothing: there is no pixel to capture, and the mirrored element
    // keeps its own opacity/visibility (DuckDuckGo result videos sit at opacity 0 until hovered).
    const invisible = node => {
      if (node.nodeType !== 1) return true;
      if (styleOf(node).visibility !== 'visible') return true;
      for (let at = node, depth = 0, crossedFrame = false; at && depth < DEPTH; depth++) {
        if (at.nodeType === 1) {
          const style = styleOf(at), op = style.opacity;
          if ((op !== '' && op !== undefined && Number(op) === 0) || (crossedFrame && style.visibility !== 'visible') || (at !== node && style.contentVisibility === 'hidden')) return true;
        }
        const nextInDoc = at.assignedSlot ?? at.parentElement ?? (at.getRootNode?.()?.nodeType === 11 ? at.getRootNode().host : null);
        if (nextInDoc) { at = nextInDoc; crossedFrame = false; continue; }
        const frame = at.ownerDocument?.defaultView?.frameElement ?? null;
        at = frame;
        crossedFrame = Boolean(frame);
      }
      return false;
    };
    // A pure drop-shadow() filter casts an outer shadow around alpha without warping or recoloring interior pixels.
    const isDropShadowOnly = filter => {
      if (!filter || filter === 'none') return false;
      let i = 0, count = 0;
      while (i < filter.length) {
        while (i < filter.length && /\s/.test(filter[i])) i++;
        if (i >= filter.length) break;
        if (!filter.slice(i).toLowerCase().startsWith('drop-shadow(')) return false;
        i += 'drop-shadow('.length;
        let depth = 1;
        while (i < filter.length && depth > 0) {
          if (filter[i] === '(') depth++;
          else if (filter[i] === ')') depth--;
          i++;
        }
        if (depth !== 0) return false;
        count++;
      }
      return count > 0;
    };
    const hasBorderRadius = s => [s.borderTopLeftRadius, s.borderTopRightRadius, s.borderBottomRightRadius, s.borderBottomLeftRadius].some(v => parseFloat(v) > 0);
    // The cause (a fixed token, never page text) or false: diagnostics and the service's settle window.
    const distorted = node => {
      const [, , width, height] = box(node), [layoutWidth, layoutHeight] = layoutSize(node);
      if (Math.abs(width - layoutWidth) > 1 || Math.abs(height - layoutHeight) > 1) return 'size';
      let dropShadow = '', clippedOrRounded = false;
      for (let at = node, depth = 0; at && depth < DEPTH; depth++, at = flatAncestor(at, true)) {
        if (at.nodeType !== 1) continue;
        const style = (at.ownerDocument?.defaultView ?? window).getComputedStyle(at);
        const filter = style.filter && style.filter !== 'none' ? (isDropShadowOnly(style.filter) ? 'drop_shadow' : 'filter') : '';
        const cause = (filter && filter !== 'drop_shadow') ? filter : linear(style.transform) ? 'transform' : style.rotate !== 'none' ? 'rotate' : style.scale !== 'none' ? 'scale' : Number(style.opacity) < 1 ? 'opacity' : style.mixBlendMode !== 'normal' ? 'blend' : effectiveMask(style) ? 'mask' : '';
        if (cause) return cause + (at === node ? '' : '_ancestor');
        if (style.clipPath && style.clipPath !== 'none') clippedOrRounded = true;
        else if (hasBorderRadius(style) && (at === node || clipsOverflow(style.overflowX) || clipsOverflow(style.overflowY) || filter === 'drop_shadow')) clippedOrRounded = true;
        if (filter === 'drop_shadow' && !dropShadow) dropShadow = 'drop_shadow' + (at === node ? '' : '_ancestor');
      }
      if (dropShadow) return clippedOrRounded ? (dropShadow === 'drop_shadow' ? 'filter' : 'filter_ancestor') : dropShadow;
      // A script-disabled mirror cannot reliably paint video inside canvas fallback content.
      // Its region is already composited by Chrome and must use a root video patch.
      return node.namespaceURI === HTML && node.localName === 'canvas' ? 'canvas' : false;
    };
    // Whether the node or an ancestor (through frame owners) moves or resizes pixels, independent of the one cause distorted() names:
    // a crop of the frame inside maps into the page by translation only.
    const moved = node => {
      const [, , width, height] = box(node), [layoutWidth, layoutHeight] = layoutSize(node);
      if (Math.abs(width - layoutWidth) > 1 || Math.abs(height - layoutHeight) > 1) return true;
      for (let at = node, depth = 0; at && depth < DEPTH; depth++, at = flatAncestor(at, true)) {
        if (at.nodeType !== 1) continue;
        const style = (at.ownerDocument?.defaultView ?? window).getComputedStyle(at);
        if (linear(style.transform) || style.rotate !== 'none' || style.scale !== 'none') return true;
      }
      return false;
    };
    // An opaque region's own pixels (a canvas bitmap, a video's current frame) at the viewer's scale:
    // overlays and sticky headers above it stay mirrored DOM, never baked in. Null when tainted
    // (cross-origin pixels never leave this way), blank (WebGL without preserveDrawingBuffer), without a
    // frame yet, or another kind (plugins, closed roots, frames: masked screenshots).
    // The still keeps its CSS box: past the packet's byte budget it travels at a lower pixel density, the one its measured size
    // predicts (side x 0.9 x sqrt(budget / bytes), drawn again from the full-size pixels), again until it fits. Halving left a
    // video frame that missed the budget by 1% at a quarter of its density (subvysion, T3).
    const drawnCanvases = new WeakSet();
    // The plain see-through layers a page lays over the whole of a video (a dark one under a title, anthropic.com; the one behind a
    // cookie window, cnn.com), lowest first, as [red, green, blue, alpha]. A still taken from the screen already holds them, and the
    // viewer's own copy draws them again. Only what is certain counts: one even colour over all of the video that shows.
    const layersOver = node => {
      const nbox = box(node), own = clipAncestors(node, nbox), left = Math.max(0, own[0]), top = Math.max(0, own[1]), right = Math.min(innerWidth, own[0] + own[2]), bottom = Math.min(innerHeight, own[1] + own[3]);
      if (!(right - left > 2 && bottom - top > 2)) return [];
      const styleAt = at => (at.ownerDocument?.defaultView ?? window).getComputedStyle(at), level = style => style.position === 'static' ? 0 : Number(style.zIndex) || 0;
      const COLOUR = /^rgba?\(([\d.]+), ([\d.]+), ([\d.]+)(?:, ([\d.]+))?\)$/, WIDE = /^color\(srgb ([\d.]+) ([\d.]+) ([\d.]+)(?: \/ ([\d.]+))?\)$/;
      const opaqueCover = at => {
        const style = styleAt(at);
        if (style.visibility !== 'visible') return false;
        let opacity = 1;
        for (let up = at; up?.nodeType === 1 && !up.contains(node); up = up.parentElement) {
          const raw = styleAt(up).opacity;
          opacity *= raw === '' || raw === undefined ? 1 : Number(raw);
        }
        if (opacity < 0.9) return false;
        if (at.localName === 'img' || at.localName === 'video' || at.localName === 'canvas' || at.localName === 'iframe' || closedHosts.has(at)) return true;
        const colour = COLOUR.exec(style.backgroundColor), wide = colour ? null : WIDE.exec(style.backgroundColor);
        return Boolean(colour || wide) && Number((colour ?? wide)[4] ?? 1) * opacity >= 0.9;
      };
      const layer = at => {
        const style = styleAt(at), [x, y, width, height] = box(at);
        if (style.visibility !== 'visible' || style.backgroundImage !== 'none' || x > left + 0.5 || y > top + 0.5 || x + width < right - 0.5 || y + height < bottom - 0.5 || parseFloat(style.borderTopLeftRadius) || parseFloat(style.borderBottomRightRadius)) return null;
        const colour = COLOUR.exec(style.backgroundColor), wide = colour ? null : WIDE.exec(style.backgroundColor);
        const parts = colour?.slice(1, 4).map(Number) ?? wide?.slice(1, 4).map(v => v * 255);
        let alpha = Number((colour ?? wide)?.[4] ?? 1);
        // What the layer shares with the video is not its own: a region faded by an ancestor is told by distorted().
        for (let up = at; up?.nodeType === 1 && !up.contains(node); up = up.parentElement) {
          const outer = styleAt(up);
          if (outer.filter !== 'none' || outer.mixBlendMode !== 'normal' || outer.clipPath !== 'none' || outer.maskImage && outer.maskImage !== 'none' || linear(outer.transform)) return null;
          alpha *= Number(outer.opacity);
        }
        return parts && alpha > 0.004 && alpha < 0.9 ? [...parts, alpha] : null;
      };
      // Layers that take no pointer are not in a hit test: a positioned box that comes after the video and is not below it.
      const found = [];
      for (let at = node, depth = 0, base = 0; at?.nodeType === 1 && depth < 8; depth++, at = at.parentElement) {
        // The video stands at its own level until a box above it orders its content by itself.
        const own = styleAt(at);
        if (at === node || own.position !== 'static' && own.zIndex !== 'auto' || own.position === 'fixed' || own.position === 'sticky' || Number(own.opacity) < 1 || own.transform !== 'none' || own.isolation === 'isolate') base = level(own);
        for (let next = at.nextElementSibling, n = 0; next && n < 32; n++, next = next.nextElementSibling) {
          const style = styleAt(next);
          if (style.position !== 'static' && style.pointerEvents === 'none' && level(style) >= base) found.push(next);
        }
      }
      const fixedOrSticky = at => {
        for (let up = at; up?.nodeType === 1 && !up.contains(node); up = up.parentElement) {
          const p = styleAt(up).position;
          if (p === 'fixed' || p === 'sticky') return true;
        }
        return false;
      };
      const hasDirectText = container => {
        const list = container?.childNodes;
        if (!list) return false;
        for (const child of list) if (child?.nodeType === 3 && /\S/.test(child.nodeValue ?? child.textContent ?? '')) return true;
        return false;
      };
      const hasPaintedText = (el, style, opacity) => {
        if (!hasDirectText(el)) return false;
        if (style.fontSize && parseFloat(style.fontSize) === 0) return false;
        const raw = style.color;
        if (!raw) return opacity > 0.01;
        const colour = COLOUR.exec(raw), wide = colour ? null : WIDE.exec(raw);
        return (colour || wide ? Number((colour ?? wide)[4] ?? 1) : 1) * opacity > 0.01;
      };
      const effectiveOpacity = at => {
        const style = styleAt(at);
        if (style.visibility !== 'visible') return 0;
        let opacity = 1;
        for (let up = at; up?.nodeType === 1 && !up.contains(node); up = flatAncestor(up)) {
          const raw = styleAt(up).opacity;
          opacity *= raw === '' || raw === undefined ? 1 : Number(raw);
        }
        return opacity;
      };
      const visibleCover = (at, allowText = false) => {
        const opacity = effectiveOpacity(at);
        if (opacity <= 0.01) return false;
        const style = styleAt(at);
        if (at.localName === 'img' || at.localName === 'video' || at.localName === 'canvas' || at.localName === 'iframe' || at.localName === 'svg') return true;
        if (style.backgroundImage && style.backgroundImage !== 'none') return true;
        if (style.backdropFilter && style.backdropFilter !== 'none') return true;
        if (allowText && hasPaintedText(at, style, opacity)) return true;
        const colour = COLOUR.exec(style.backgroundColor), wide = colour ? null : WIDE.exec(style.backgroundColor);
        return Boolean(colour || wide) && Number((colour ?? wide)[4] ?? 1) * opacity > 0.01;
      };
      // The others stand above the video in the hit tests at its middle, near its corners, and at edge midpoints.
      const over = [[0.5, 0.5], [0.05, 0.05], [0.95, 0.05], [0.05, 0.95], [0.95, 0.95], [0.5, 0.05], [0.5, 0.95], [0.05, 0.5], [0.95, 0.5]].map(([x, y]) => {
        const hits = node.getRootNode().elementsFromPoint(left + (right - left) * x, top + (bottom - top) * y), at = hits.indexOf(node);
        if (at >= 0) return hits.slice(0, at);
        return hits.filter(e => e && e !== node && !e.contains(node) && !node.contains(e) && paintsBehind(node, e));
      });
      // A solid cover (cookie dialog, consent iframe, banner) above a translucent backdrop must never be inverted by the
      // backdrop's alpha; full occlusion returns null so Mirror2.tiles skips baking the cover into the video still.
      // When no translucent backdrop is present, any opaque or visible fixed/sticky overlay (cookie notice, sticky header,
      // menu) partially covering the video also returns null so the overlay is never baked into a scrolling video still.
      const opaquePerPoint = over.map(hits => hits.filter(opaqueCover));
      const opaqueCount = opaquePerPoint.filter(list => list.length > 0).length;
      if (opaqueCount === over.length) return null;
      const allOpaque = new Set(opaquePerPoint.flat());
      const coversArea = at => {
        if (!at) return false;
        const [x, y, width, height] = box(at);
        const ow = Math.max(0, Math.min(right, x + width) - Math.max(left, x));
        const oh = Math.max(0, Math.min(bottom, y + height) - Math.max(top, y));
        return ow * oh >= (right - left) * (bottom - top) * 0.1;
      };
      for (const at of over[0].reverse()) if (!found.includes(at) && over.every(hits => hits.includes(at))) found.push(at);
      const layers = found.map(layer).filter(Boolean);
      const pushCoverRect = (list, rx, ry, rw, rh) => {
        if (!(rw > 0 && rh > 0)) return false;
        const pad = 4;
        const cx = Math.max(left, rx - pad), cy = Math.max(top, ry - pad);
        const cx2 = Math.min(right, rx + rw + pad), cy2 = Math.min(bottom, ry + rh + pad);
        if (cx2 > cx && cy2 > cy) {
          list.push([cx - nbox[0], cy - nbox[1], cx2 - cx, cy2 - cy]);
          return true;
        }
        return false;
      };
      const collectCoverRects = (list, at) => {
        let added = false;
        const [bx, by, bw, bh] = box(at);
        if (pushCoverRect(list, bx, by, bw, bh)) added = true;
        if (closedHosts.has(at)) {
          const cb = closedInk(at, topBox(at)) ?? topBox(at);
          if (pushCoverRect(list, cb[0], cb[1], cb[2], cb[3])) added = true;
        }
        return added;
      };
      if (!layers.length) {
        const covers = new Set();
        for (const list of opaquePerPoint) for (const at of list) covers.add(at);
        const NON_PAINT_TAGS = new Set(['style', 'script', 'template', 'link', 'meta', 'title', 'desc', 'defs', 'metadata']);
        const samplePts = [[0.5, 0.5], [0.05, 0.05], [0.95, 0.05], [0.05, 0.95], [0.95, 0.95], [0.5, 0.05], [0.5, 0.95], [0.05, 0.5], [0.95, 0.5]];
        const overlapsVideo = at => {
          const [x, y, w, h] = box(at);
          return w > 0 && h > 0 && x < right && x + w > left && y < bottom && y + h > top;
        };
        // Hit testing returns the host for custom player controls. A transparent
        // host can span the whole movie while only a small panel paints over it.
        for (const at of new Set(over.flat())) {
          if (!at || at.contains(node) || node.contains(at)) continue;
          if (closedHosts.has(at) || ((at.shadowRoot || fixedOrSticky(at)) && visibleCover(at, Boolean(at.shadowRoot)))) covers.add(at);
          if (!at.shadowRoot) continue;
          let count = 0;
          const seenRoots = new Set();
          const roots = [at.shadowRoot];
          for (const root of roots) {
            if (seenRoots.has(root)) continue;
            seenRoots.add(root);
            const host = root.host ?? at;
            const hostOp = effectiveOpacity(host);
            if (hostOp > 0.01 && hasPaintedText(root, styleAt(host), hostOp)) covers.add(host);
            // Sample points directly inside the shadow root so an opaque/painted cover over the video
            // is caught in O(1) even inside a very large (>512 element) shadow tree.
            // Cut at the video (or paintsBehind) so light-DOM posters/backgrounds behind the film are never treated as covers.
            if (typeof root.elementsFromPoint === 'function') {
              for (const [fx, fy] of samplePts) {
                const hits = root.elementsFromPoint(left + (right - left) * fx, top + (bottom - top) * fy);
                const atVideo = hits.indexOf(node);
                const above = atVideo >= 0
                  ? hits.slice(0, atVideo)
                  : hits.filter(e => e && e !== node && !e.contains(node) && !node.contains(e) && (e.getRootNode?.() === root || paintsBehind(node, e)));
                for (const hit of above) {
                  if (!hit || hit === host || hit.contains(node) || node.contains(hit)) continue;
                  if (hit.shadowRoot && !seenRoots.has(hit.shadowRoot)) roots.push(hit.shadowRoot);
                  if (visibleCover(hit, true) && overlapsVideo(hit)) covers.add(hit);
                }
              }
            }
            if (count >= 512) continue;
            const stack = root.children?.length ? [...root.children] : [...root.querySelectorAll('*')];
            const walkChildren = Boolean(root.children?.length);
            while (stack.length && count < 512) {
              const inner = stack.pop();
              if (!inner || inner.nodeType !== 1) continue;
              const tag = inner.localName;
              if (NON_PAINT_TAGS.has(tag)) continue;
              count++;
              if (inner.shadowRoot && !seenRoots.has(inner.shadowRoot)) roots.push(inner.shadowRoot);
              if (visibleCover(inner, true) && overlapsVideo(inner)) {
                covers.add(inner);
                if (tag === 'svg') continue;
              }
              if (walkChildren && tag !== 'svg' && inner.children?.length) {
                for (let i = inner.children.length - 1; i >= 0; i--) stack.push(inner.children[i]);
              }
            }
          }
        }
        for (const otherId of opaque) {
          const other = nodes.get(otherId);
          if (!other || other === node || !other.isConnected || !closedHosts.has(other) || other.contains(node) || node.contains(other) || invisible(other)) continue;
          const ob = closedInk(other, topBox(other)) ?? topBox(other);
          if (ob[2] > 0 && ob[3] > 0 && ob[0] < right && ob[0] + ob[2] > left && ob[1] < bottom && ob[1] + ob[3] > top) covers.add(other);
        }
        if (!covers.size) return [];
        const mask = [];
        for (const at of covers) {
          if (!collectCoverRects(mask, at)) return null;
        }
        const totalArea = (right - left) * (bottom - top);
        if (!mask.length || mask.some(([, , mw, mh]) => mw * mh >= totalArea * 0.95)) return null;
        return { layers: [], exclude: [], mask };
      }
      if (opaqueCount >= 3 || [...allOpaque].some(coversArea)) {
        const exclude = [];
        for (const at of allOpaque) {
          const [x, y, width, height] = box(at);
          const cx = Math.max(left, x), cy = Math.max(top, y), cx2 = Math.min(right, x + width), cy2 = Math.min(bottom, y + height);
          if (cx2 > cx && cy2 > cy) exclude.push([cx - nbox[0], cy - nbox[1], cx2 - cx, cy2 - cy]);
        }
        if (exclude.length) return { layers, exclude };
      }
      return layers;
    };
    const elementPixels = async (id, scale, budget) => {
      const node = nodes.get(id);
      if (!node?.isConnected || kindOf.get(id) !== 'tile' || node.namespaceURI !== HTML || !['canvas', 'video'].includes(node.localName) || node.localName === 'video' && node.readyState < 2) return null;
      const style = (node.ownerDocument?.defaultView ?? window).getComputedStyle(node), px = name => parseFloat(style[name]) || 0, video = node.localName === 'video';
      const x = node.clientLeft + px('paddingLeft'), y = node.clientTop + px('paddingTop'), width = node.clientWidth - px('paddingLeft') - px('paddingRight'), height = node.clientHeight - px('paddingTop') - px('paddingBottom');
      const sw = video ? node.videoWidth : node.width, sh = video ? node.videoHeight : node.height;
      if (!(width > 0 && height > 0 && sw > 0 && sh > 0)) return null;
      const W = Math.min(4096, Math.round(width * scale)), H = Math.min(4096, Math.round(height * scale));
      // Row 1100: Blink schedules OffscreenCanvas.convertToBlob() on the idle task queue, which is
      // suppressed for 500 ms after every user click/key. An unattached HTML canvas in this isolated
      // world encodes synchronously via toDataURL() in ~2-5 ms even immediately after input.
      const makeStill = (cw, ch) => {
        if (typeof document?.createElement === 'function') {
          const el = document.createElement('canvas');
          el.width = cw; el.height = ch;
          if (typeof el.toDataURL === 'function' && typeof el.getContext === 'function') return el;
        }
        return new OffscreenCanvas(cw, ch);
      };
      const canvas = makeStill(W, H), g = canvas.getContext('2d');
      const fit = style.objectFit, sx = W / width, sy = H / height;
      const [dw, dh] = fit === 'fill' ? [W, H]
        : fit === 'cover' ? (k => [sw * k, sh * k])(Math.max(W / sw, H / sh))
        : fit === 'none' || (fit === 'scale-down' && sw <= width && sh <= height) ? [sw * sx, sh * sy]
        : (k => [sw * k, sh * k])(Math.min(W / sw, H / sh));
      const parsePosAxis = (token, free, axisScale) => {
        if (!token) return free / 2;
        if (/^-?[\d.]+%$/.test(token)) return free * (parseFloat(token) / 100);
        if (/^-?[\d.]+px$/.test(token)) return parseFloat(token) * axisScale;
        const calc = /^calc\(\s*(-?[\d.]+)%\s*([+-])\s*(-?[\d.]+)px\s*\)$/.exec(token);
        if (calc) return free * (parseFloat(calc[1]) / 100) + (calc[2] === '-' ? -1 : 1) * parseFloat(calc[3]) * axisScale;
        return free / 2;
      };
      const posTokens = (style.objectPosition || '50% 50%').match(/calc\([^)]*\)|\S+/g) ?? [];
      const dx = parsePosAxis(posTokens[0], W - dw, sx), dy = parsePosAxis(posTokens[1] ?? posTokens[0], H - dh, sy);
      const covers = dx <= 0.5 && dy <= 0.5 && dx + dw >= W - 0.5 && dy + dh >= H - 0.5;
      try {
        // T3: the frame is read once, at its source size when that is within COVER_PROBE_PIXELS, and the still is drawn from that
        // copy: `opaque` (every source pixel's alpha, as coveredBy proves it) is then the opacity of exactly the frame that goes
        // out, even while a video plays on. A larger source is drawn directly and proves nothing.
        let source = node, opaque = false;
        if (sw * sh <= COVER_PROBE_PIXELS) {
          const copy = new OffscreenCanvas(sw, sh), c = copy.getContext('2d'); c.drawImage(node, 0, 0);
          const data = c.getImageData(0, 0, sw, sh).data; let all = true;
          for (let i = 3; i < data.length && all; i += 4) all = data[i] === 255;
          source = copy; opaque = all && covers;
        }
        g.drawImage(source, dx, dy, dw, dh);
        // WebGL's cleared buffer reads as all transparent, or all opaque black with alpha:false (three.js's default).
        // All black is the page's own pixels only on a 2D canvas (getContext('2d') returns its context, null for WebGL;
        // a canvas without a context read transparent above, so this creates none).
        if (!video) {
          const data = g.getImageData(0, 0, W, H).data; let clear = true, black = true;
          for (let i = 0; i < data.length && (clear || black); i += 4) { clear &&= !data[i + 3]; black &&= !data[i] && !data[i + 1] && !data[i + 2] && data[i + 3] === 255; }
          // Nothing drawn (or cleared to transparent): the page shows through, as natively. The kernel decides the still.
          // A composited WebGL buffer (preserveDrawingBuffer false) reads clear too, while the page still shows its frame:
          // a canvas that once read real pixels has a context, so asking for '2d' creates none and names a 2D one; any
          // other context keeps the still it has.
          // `flat`: proven a 2D canvas the page cleared (only asked of a canvas with a context): the kernel may then replace a real
          // still with a clear one; otherwise it keeps whatever real still it has (one from the rendered page included).
          if (clear) { if (drawnCanvases.has(node)) { let flat = false; try { flat = !!node.getContext('2d'); } catch {} return flat ? { clear: true, flat: true } : null; } return { clear: true }; }
          drawnCanvases.add(node);
          if (black) { let flat = false; try { flat = !!node.getContext('2d'); } catch {} if (!flat) return null; }
        }
        // Row 1449: an opaque <video> frame is already lossy video; encoding its Mirror2 still as WebP
        // preserves full DPR 2 sharpness while avoiding 512 KB PNG budget exhaustion and half-res downscaling.
        // Transparent videos (opaque === false) and canvases keep lossless PNG.
        const preferWebp = video && opaque;
        for (let still = canvas; ;) {
          let data_base64;
          if (typeof still.toDataURL === 'function') {
            let url = preferWebp ? still.toDataURL('image/webp', 0.85) : '';
            if (!url.startsWith('data:image/webp;base64,') && !url.startsWith('data:image/png;base64,')) url = still.toDataURL('image/png');
            const comma = url.indexOf(',');
            if (comma < 0) return null;
            data_base64 = url.slice(comma + 1);
          } else {
            const blob = preferWebp
              ? await still.convertToBlob({ type: 'image/webp', quality: 0.85 }).catch(() => still.convertToBlob({ type: 'image/png' }))
              : await still.convertToBlob({ type: 'image/png' });
            const bytes = new Uint8Array(await blob.arrayBuffer());
            let binary = ''; for (let i = 0; i < bytes.length; i += 32768) binary += String.fromCharCode(...bytes.subarray(i, i + 32768));
            data_base64 = btoa(binary);
          }
          const encoded = data_base64.length;
          if (encoded <= budget) return { x, y, width, height, data_base64, opaque };
          if (still.width === 1 && still.height === 1) return null;
          const ratio = 0.9 * Math.sqrt(Math.max(0, budget) / encoded);
          const smaller = makeStill(Math.max(1, Math.min(still.width - 1, Math.floor(still.width * ratio))), Math.max(1, Math.min(still.height - 1, Math.floor(still.height * ratio))));
          smaller.getContext('2d').drawImage(canvas, 0, 0, smaller.width, smaller.height); still = smaller;
        }
      } catch { return null; }
    };
    // T3 (subvysion): a region whose still would never show, because another region's opaque still covers all of it from above
    // (a page's hidden <video> under the canvas that paints its frames), names that cover; the kernel then spends the packet's
    // still budget on the cover alone. Only what is proven counts: the cover contains the box, is above it at its centre and four
    // inset corners, is fully opaque (a video frame or canvas bitmap filling its box, the canvas's readback opaque everywhere),
    // and it and its own wrappers draw without transparency (opacity, blending, alpha filters, clip, mask) or a rotation.
    // Anything else (unreadable pixels, a hole, a cover below) names no cover.
    // 4 MP: a 2560x1600 canvas (a full DPR2 viewport) is read whole; larger ones keep both stills.
    const COVER_PROBE_PIXELS = 4 * 1024 * 1024;
    const coveredBy = list => {
      const out = {};
      // Compositing that keeps every pixel's alpha: colour-only filter functions, no clip or effective mask, full opacity, normal blending.
      const alphaKept = style => style.opacity === '1' && style.mixBlendMode === 'normal' && style.clipPath === 'none' && !effectiveMask(style)
        && (style.filter === 'none' || /^(?:\s*(?:brightness|contrast|grayscale|hue-rotate|invert|saturate|sepia)\([^)]*\))+\s*$/.test(style.filter));
      const alignedStyle = style => {
        if (style.rotate && style.rotate !== 'none') return false;
        if (style.transform === 'none') return true;
        const m = /^matrix\(([^)]*)\)$/.exec(style.transform)?.[1].split(',').map(Number);
        return Boolean(m?.length === 6 && m[1] === 0 && m[2] === 0);
      };
      const inBoxPosition = raw => {
        const parts = (raw || '50% 50%').trim().split(/\s+/);
        return parts.length >= 1 && parts.length <= 2 && parts.every(p => /^-?[\d.]+%$/.test(p) && parseFloat(p) >= 0 && parseFloat(p) <= 100);
      };
      // The cover's pixels fill its whole box: no padding or border around them, no shifting object-position,
      // and a bitmap that object-fit stretches or crops over the box (contain only when aspect ratios match).
      const fillsBox = (node, style, w, h) => {
        if (['paddingLeft', 'paddingRight', 'paddingTop', 'paddingBottom', 'borderLeftWidth', 'borderRightWidth', 'borderTopWidth', 'borderBottomWidth'].some(name => parseFloat(style[name]) > 0)) return false;
        if (!inBoxPosition(style.objectPosition)) return false;
        if (['fill', 'cover'].includes(style.objectFit)) return true;
        return style.objectFit === 'contain' && w > 0 && h > 0 && node.clientWidth > 0 && node.clientHeight > 0 && Math.abs(w / h - node.clientWidth / node.clientHeight) < 0.005 * (w / h);
      };
      // Every ancestor of the cover below the one it shares with the covered region composites it the same way: a half-transparent,
      // rotated or filtered wrapper of the cover alone lets the covered region show through.
      const composedOpaque = (cover, below) => {
        const shared = new Set();
        for (let at = below, depth = 0; at && depth < DEPTH; depth++, at = flatAncestor(at)) shared.add(at);
        for (let at = flatAncestor(cover), depth = 0; at && depth < DEPTH && !shared.has(at); depth++, at = flatAncestor(at)) {
          const st = (at.ownerDocument?.defaultView ?? window).getComputedStyle(at);
          if (!alphaKept(st) || !alignedStyle(st)) return false;
        }
        return true;
      };
      const opaque = new Map(), isOpaque = (id, node) => {
        if (opaque.has(id)) return opaque.get(id);
        let yes = false;
        try {
          const style = (node.ownerDocument?.defaultView ?? window).getComputedStyle(node);
          // An axis-aligned transform (subvysion's canvas has matrix(1, 0, 0, 1, 0, 0)) paints exactly its bounding box.
          if (alphaKept(style) && alignedStyle(style) && style.visibility === 'visible') {
            // A video can carry transparency (VP9 with alpha): its current frame's alpha is proven like a canvas bitmap's.
            if (node.localName === 'video') {
              if (node.readyState >= 2 && ['fill', 'cover', 'contain'].includes(style.objectFit) && fillsBox(node, style, node.videoWidth, node.videoHeight)) {
                if (node.videoWidth * node.videoHeight > COVER_PROBE_PIXELS) throw Error('cover too large to prove');
                const probe = new OffscreenCanvas(node.videoWidth, node.videoHeight), g = probe.getContext('2d');
                g.drawImage(node, 0, 0); const data = g.getImageData(0, 0, node.videoWidth, node.videoHeight).data; let all = true;
                for (let i = 3; i < data.length && all; i += 4) all = data[i] === 255;
                yes = all;
              }
            }
            else if (node.localName === 'canvas' && node.width > 0 && node.height > 0 && fillsBox(node, style, node.width, node.height)) {
              // Every source pixel's alpha, never a resized probe (a narrow transparent strip can fall between its samples); a bitmap
              // too large to read whole within COVER_PROBE_PIXELS proves nothing and covers nothing.
              if (node.width * node.height > COVER_PROBE_PIXELS) throw Error('cover too large to prove');
              const w = node.width, h = node.height, probe = new OffscreenCanvas(w, h), g = probe.getContext('2d');
              g.drawImage(node, 0, 0); const data = g.getImageData(0, 0, w, h).data; let all = true, black = true;
              for (let i = 0; i < data.length && all; i += 4) { all = data[i + 3] === 255; black &&= !data[i] && !data[i + 1] && !data[i + 2]; }
              // An all-black readback of a WebGL canvas is its cleared buffer, not what it shows (as elementPixels).
              yes = all && !(black && !(() => { try { return !!node.getContext('2d'); } catch { return false; } })());
            }
          }
        } catch { yes = false; }
        opaque.set(id, yes); return yes;
      };
      // A region hit testing cannot see (pointer-events: none) is ordered by CSS painting order in one provable case: it paints at a
      // negative z-index directly in the root stacking context (no ancestor makes one), so anything whose root-level painter is
      // in flow or at z-index >= 0 paints above it (subvysion's fixed z-index -1 video under its z-index 4 canvas).
      const viewStyle = el => (el.ownerDocument?.defaultView ?? window).getComputedStyle(el);
      const rootPainter = e => { let out = e; for (let at = flatAncestor(e), d = 0; at && d < DEPTH && at !== e.ownerDocument.documentElement; d++, at = flatAncestor(at)) if (makesContext(at)) out = at; return out; };
      const belowAll = node => { const st = viewStyle(node); return st.position !== 'static' && parseInt(st.zIndex, 10) < 0 && rootPainter(node) === node; };
      const notBelow = e => { const p = rootPainter(e), st = viewStyle(p); return st.position === 'static' && !makesContext(p) || st.zIndex === 'auto' || parseInt(st.zIndex, 10) >= 0; };
      for (const id of list) {
        const node = nodes.get(id);
        if (!node?.isConnected || kindOf.get(id) !== 'tile' || node.namespaceURI !== HTML) continue;
        const r = node.getBoundingClientRect(), doc = node.ownerDocument, view = doc.defaultView;
        if (!(r.width > 2 && r.height > 2)) continue;
        const left = Math.max(r.left + 1, 0), top = Math.max(r.top + 1, 0), right = Math.min(r.right - 1, view.innerWidth - 1), bottom = Math.min(r.bottom - 1, view.innerHeight - 1);
        if (right <= left || bottom <= top) continue;
        let cover = null;
        for (const [x, y] of [[(left + right) / 2, (top + bottom) / 2], [left, top], [right, top], [left, bottom], [right, bottom]]) {
          const stack = doc.elementsFromPoint(x, y), at = stack.indexOf(node), hidden = at < 0 && belowAll(node);
          const above = at > 0 || hidden ? stack.slice(0, hidden ? stack.length : at).find(e => { if (hidden && !notBelow(e)) return false; const eid = mirrored(e); if (!eid || eid === id || kindOf.get(eid) !== 'tile' || e.namespaceURI !== HTML) return false; const b = e.getBoundingClientRect(); return b.left <= r.left + 0.5 && b.top <= r.top + 0.5 && b.right >= r.right - 0.5 && b.bottom >= r.bottom - 0.5 && isOpaque(eid, e); }) : null;
          if (!above || cover && above !== cover) { cover = null; break; }
          cover = above;
        }
        if (cover && composedOpaque(cover, node)) out[id] = mirrored(cover);
      }
      return out;
    };
    // MP-08 / MP-11: input follows live geometry; Vault protection applies to model observations.
    const live = (id, copy = copyNumber) => {
      const node = copyOf(copy)?.nodes.get(id);
      if (!node?.isConnected || node.nodeType !== 1 && node.nodeType !== 3) throw new Error('mirror2 stale node');
      return node;
    };
    const nonAxisAlignedTransform = style => {
      if (style.transform && style.transform !== 'none') {
        const m = new DOMMatrix(style.transform);
        const planar = m.is2D || (
          Math.abs(m.m13) <= 1e-6 && Math.abs(m.m23) <= 1e-6 &&
          Math.abs(m.m31) <= 1e-6 && Math.abs(m.m32) <= 1e-6 &&
          Math.abs(m.m14) <= 1e-6 && Math.abs(m.m24) <= 1e-6 &&
          Math.abs(m.m34) <= 1e-6 && Math.abs(m.m44 - 1) <= 1e-6
        );
        if (!planar || Math.abs(m.b) > 1e-6 || Math.abs(m.c) > 1e-6 || m.a <= 0 || m.d <= 0) return true;
      }
      if (style.rotate && style.rotate !== 'none') {
        const token = style.rotate.trim().split(/\s+/).at(-1) ?? '';
        const deg = /deg$/i.test(token) ? parseFloat(token) : NaN;
        const mod = Number.isFinite(deg) ? ((deg % 360) + 360) % 360 : NaN;
        if (!Number.isFinite(mod) || (mod > 1e-6 && 360 - mod > 1e-6)) return true;
      }
      if (style.scale && style.scale !== 'none') {
        const parts = style.scale.trim().split(/\s+/).map(s => Number(s.endsWith('%') ? s.slice(0, -1) : s));
        if (!parts.length || parts.some(n => !Number.isFinite(n) || n <= 0)) return true;
      }
      return false;
    };
    // One frame element's content box in its parent's viewport: origin and scale (a frame scaled by CSS maps its points
    // by that scale). A rotated, skewed, flipped or 3D-transformed frame (or ancestor) has no such map; its clicks are refused.
    const frameStep = owner => {
      const view = owner.ownerDocument?.defaultView ?? window;
      const b = owner.getBoundingClientRect(), style = view.getComputedStyle(owner);
      for (let a = owner, d = 0; a && d < DEPTH; d++, a = flatAncestor(a)) {
        const st = a === owner ? style : view.getComputedStyle(a);
        if (a !== owner && st.display === 'contents') continue;
        if (nonAxisAlignedTransform(st)) throw new Error('mirror2 transformed frame');
      }
      const sx = owner.offsetWidth > 0 ? b.width / owner.offsetWidth : 1, sy = owner.offsetHeight > 0 ? b.height / owner.offsetHeight : 1;
      return { x: b.x + (owner.clientLeft + (parseFloat(style.paddingLeft) || 0)) * sx, y: b.y + (owner.clientTop + (parseFloat(style.paddingTop) || 0)) * sy, sx, sy };
    };
    // The map from a node's own viewport to this (top) viewport: top = t + s * own, composed through every frame.
    const frameMap = node => {
      let tx = 0, ty = 0, sx = 1, sy = 1;
      for (let view = node.ownerDocument.defaultView; view !== window; view = view.parent) {
        const owner = view.frameElement; if (!owner) throw new Error('mirror2 frame unavailable');
        const step = frameStep(owner);
        tx = step.x + step.sx * tx; ty = step.y + step.sy * ty; sx *= step.sx; sy *= step.sy;
      }
      return { tx, ty, sx, sy };
    };
    // A point (in the node's own viewport) outside what its scrolling ancestors and every enclosing frame show is not
    // reachable as it stands: the page scrolls it into view first (reveal), as for a viewer that scrolled ahead.
    // Clip boxes are taken in viewport coordinates, so a CSS-scaled pane clips by its scaled padding box.
    // With `nearest` the point moves to the closest visible one instead (the step stays inside the same panes and frames).
    // Returns the point in the top viewport, or null when it is clipped.
    const fixedContainingBlock = style =>
      style.transform !== 'none' || style.perspective !== 'none' || style.filter !== 'none' ||
      style.backdropFilter !== 'none' || style.rotate !== 'none' || style.scale !== 'none' || style.translate !== 'none' ||
      /\b(?:paint|layout|strict|content)\b/.test(style.contain || '') ||
      /(?:^|[\s,])(?:transform|perspective|filter|backdrop-filter|rotate|scale|translate|contain)(?=$|[\s,])/.test(style.willChange || '') ||
      style.contentVisibility === 'auto' || style.contentVisibility === 'hidden';
    const topLayer = el => { try { return el.matches(':modal, :popover-open, :fullscreen'); } catch { return false; } };
    const clip = (node, x, y, nearest = false) => {
      const into = (value, low, high) => value >= low && value < high ? value : nearest ? Math.min(Math.max(value, low), high - 1) : null;
      for (let view = node.ownerDocument.defaultView; ; view = view.parent) {
        x = into(x, 0, view.innerWidth); y = into(y, 0, view.innerHeight);
        let pos = node.nodeType === 1 ? view.getComputedStyle(node).position : 'static';
        let escapedTopLayer = node.nodeType === 1 && topLayer(node);
        for (let el = flatAncestor(node), depth = 0; !escapedTopLayer && x !== null && y !== null && el && depth < DEPTH && el !== el.ownerDocument.documentElement && el !== el.ownerDocument.body; depth++, el = flatAncestor(el)) {
          const style = view.getComputedStyle(el);
          // A display:contents wrapper (e.g. a slot) generates no box: it neither clips nor contains.
          if (style.display === 'contents') continue;
          const isTopLayer = topLayer(el);
          if (pos === 'fixed') {
            if (!fixedContainingBlock(style)) {
              if (isTopLayer) { escapedTopLayer = true; break; }
              continue;
            }
          } else if (pos === 'absolute') {
            if (style.position === 'static' && !fixedContainingBlock(style)) {
              if (isTopLayer) { escapedTopLayer = true; break; }
              continue;
            }
          }
          const clipX = style.overflowX !== 'visible', clipY = style.overflowY !== 'visible';
          if (clipX || clipY) {
            const r = el.getBoundingClientRect(), sx = el.offsetWidth > 0 ? r.width / el.offsetWidth : 1, sy = el.offsetHeight > 0 ? r.height / el.offsetHeight : 1;
            const left = r.x + el.clientLeft * sx, top = r.y + el.clientTop * sy;
            if (clipX) x = into(x, left, left + el.clientWidth * sx);
            if (clipY) y = into(y, top, top + el.clientHeight * sy);
          }
          if (isTopLayer) { escapedTopLayer = true; break; }
          pos = style.position;
        }
        if (x === null || y === null) return null;
        if (view === window) return { x, y };
        node = view.frameElement; if (!node) throw new Error('mirror2 frame unavailable');
        const step = frameStep(node); x = step.x + step.sx * x; y = step.y + step.sy * y;
      }
    };
    // A point inside the live element at the viewer's offset (clamped). A node that lost its box since the
    // viewer's frame is clicked at the centre of its nearest boxed ancestor. Like Chrome, the click goes to whatever
    // the native page has at that point (an overlay included); only a protected target is refused.
    const point = request => {
      let node = live(request.node_id);
      if (node.nodeType !== 1) throw new Error('mirror2 element required');
      let [bx, by, width, height] = hostBox(node), moved = false;
      // A closed root's content can paint outside its host's box: the viewer's offset stays relative to the host.
      const ink = closedInk(node, [bx, by, width, height]), [ix, iy] = ink ? [ink[0] - bx, ink[1] - by] : [0, 0];
      if (ink) [bx, by, width, height] = ink;
      for (let up = 0; !(width > 0 && height > 0) && up < 32; up++) { const next = flatAncestor(node); if (!next) break; node = next; [bx, by, width, height] = box(node); moved = true; }
      if (!(width > 0 && height > 0)) throw new Error('mirror2 invisible node');
      const ox = !moved && Number.isFinite(request.x) ? Math.min(Math.max(request.x - ix, 0.5), width - 0.5) : width / 2;
      const oy = !moved && Number.isFinite(request.y) ? Math.min(Math.max(request.y - iy, 0.5), height - 0.5) : height / 2;
      let x = bx + ox, y = by + oy;
      // A wheel step aimed at a node the page has scrolled past goes to the nearest visible point of the same panes and
      // frames: the viewer's earlier steps moved the node, and showing it again would take them back.
      const at = clip(node, x, y, request.wheel === true);
      if (!at) throw new Error('mirror2 offscreen node');
      return { x: Math.floor(at.x), y: Math.floor(at.y), visible: document.visibilityState === 'visible' };
    };
    // The viewer is scrolled ahead of the native page: bring the node into the native viewport and say where the page now is.
    const reveal = request => {
      const node = live(request.node_id); if (node.nodeType !== 1) throw new Error('mirror2 element required');
      node.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
      return (cachedScroll = [scrollX, scrollY]);
    };
    // Re-validates at dispatch time: nothing protected is at the point now.
    const hitCheck = (pt, id) => {
      live(id);
      if (![pt.x, pt.y].every(Number.isFinite) || pt.x < 0 || pt.y < 0 || pt.x >= innerWidth || pt.y >= innerHeight) throw new Error('mirror2 offscreen node');
      return true;
    };
    // B4 / Row 662: Chrome's own menu would open in the kernel's window: the right click's contextmenu is cancelled in
    // the window of the document it fires in (a frame's contextmenu never reaches its parent), after the page's own
    // listeners run. The viewer's menu needs to know whether the page cancelled it (its own menu) and the link,
    // editability and selection of the node the click actually reached, which an overlay may cover since the frame.
    let pendingMenu = null;
    const startElement = node => node?.nodeType === 1 ? node : (node?.assignedSlot ?? node?.parentElement ?? (node?.parentNode?.nodeType === 11 ? node.parentNode.host : null));
    const isSecretTarget = node => {
      for (let at = startElement(node), depth = 0; at && depth < DEPTH; depth++, at = flatAncestor(at)) {
        if (at.localName === 'input' && at.type === 'password') return true;
        if (secretElement(at) || insideMask(at)) return true;
      }
      return false;
    };
    const menuLinkUrl = node => {
      for (let at = startElement(node), depth = 0; at && depth < DEPTH; depth++, at = flatAncestor(at)) {
        if ((at.localName === 'a' || at.localName === 'area') && (at.hasAttribute('href') || at.hasAttributeNS?.('http://www.w3.org/1999/xlink', 'href'))) {
          let href = typeof at.href === 'string' ? at.href : '';
          if (!href && typeof at.href?.baseVal === 'string') {
            try { href = new URL(at.href.baseVal, at.baseURI || document.baseURI).href; } catch { href = ''; }
          }
          if (/^https?:\/\//i.test(href) && href.length <= 4096) return href;
          return '';
        }
      }
      return '';
    };
    const menuEditable = node => {
      for (let at = startElement(node), depth = 0; at && depth < DEPTH; depth++, at = flatAncestor(at)) {
        if (at.localName === 'textarea') return !at.disabled && !at.readOnly;
        if (at.localName === 'input') return !at.disabled && !at.readOnly && !['button', 'submit', 'reset', 'checkbox', 'radio', 'file', 'image', 'range', 'color', 'hidden'].includes((at.type || 'text').toLowerCase());
        if (at.isContentEditable) return true;
      }
      return false;
    };
    const menuSelection = (node, view) => {
      if (isSecretTarget(node)) return '';
      if ((node.localName === 'input' || node.localName === 'textarea') && typeof node.selectionStart === 'number' && typeof node.selectionEnd === 'number' && node.selectionEnd > node.selectionStart) {
        return String(node.value ?? '').slice(node.selectionStart, node.selectionEnd).slice(0, 65536);
      }
      const sel = view.getSelection?.();
      if (!sel || sel.isCollapsed || !sel.rangeCount) return '';
      if (isSecretTarget(sel.anchorNode) || isSecretTarget(sel.focusNode)) return '';
      for (let i = 0; i < sel.rangeCount; i++) {
        const range = sel.getRangeAt(i);
        for (const t of targets) {
          if (!secretElement(t)) continue;
          try { if (range.intersectsNode(t)) return ''; } catch {}
        }
      }
      return sel.toString().slice(0, 65536);
    };
    const menuOff = id => {
      pendingMenu?.cleanup?.(); pendingMenu = null;
      const view = live(id).ownerDocument?.defaultView; if (!view) return false;
      const state = { event: null, target: null, cancelled: false, pageHandled: false };
      const cancel = () => {
        if (state.cancelled) return;
        state.cancelled = true; state.pageHandled = state.event.defaultPrevented; state.event.preventDefault();
      };
      // The event is kept: a page listener that only stops propagation keeps it from the bubble listener but leaves
      // Chrome's menu, so only its own cancellation makes it the page's menu.
      const capture = event => { state.event = event; state.target = event.composedPath()[0] ?? event.target; };
      const cleanup = () => {
        clearTimeout(timer);
        view.removeEventListener('contextmenu', capture, true);
        view.removeEventListener('contextmenu', cancel, false);
      };
      const timer = setTimeout(cleanup, 1000);
      view.addEventListener('contextmenu', capture, { capture: true, once: true });
      view.addEventListener('contextmenu', cancel, { once: true });
      pendingMenu = { state, cleanup, view };
      return true;
    };
    const menuResult = () => {
      const entry = pendingMenu; pendingMenu = null;
      if (!entry) return { handled: true, editable: false };
      entry.cleanup();
      const { event, target, cancelled, pageHandled } = entry.state;
      if (!event) return { handled: false, editable: false };
      const linkUrl = menuLinkUrl(target), selection = menuSelection(target, entry.view);
      return {
        handled: cancelled ? pageHandled : event.defaultPrevented,
        ...(linkUrl ? { link_url: linkUrl } : {}),
        editable: menuEditable(target),
        ...(selection ? { selection_text: selection } : {}),
      };
    };
    const activeTarget = (editable = true) => {
      const node = deepActive();
      const id = node && mirrored(node);
      if (!id || !node.isConnected || editable && !node.isContentEditable && !['input', 'textarea'].includes(node.localName)) throw new Error('mirror2 unavailable native text focus');
      return ancestry(id);
    };
    const focusedNode = () => {
      const node = deepActive();
      const id = node && node !== node.ownerDocument.body && node !== node.ownerDocument.documentElement ? mirrored(node) : null;
      return id && kindOf.get(id) !== 'mask' ? id : null;
    };
    // The target and every mirrored ancestor, leaf first (the kernel checks each against the viewer's epoch).
    const ancestry = id => { const out = []; for (let at = id; at && out.length < 4096; at = parentOf.get(at)) out.push(at); return out; };
    // Row 1870: whether an element of an earlier copy still stands inside the same elements, with the ids its viewer saw around it
    // and the id it has now (none while the stepwise walk of a long page has not reached it). Null once it is gone or moved.
    // `labels`: what its viewer read in this list, or in this option; other words there now mean another choice.
    const copyOf = number => number === copyNumber ? { nodes, parentOf } : copies.find(entry => entry.copyNumber === number);
    const above = node => node.parentNode ?? node.host ?? node.defaultView?.frameElement ?? null;
    const labelsOf = node => (node.localName === 'select' ? [...node.options] : [node]).map(option => (option.label ?? '').replace(/\s+/g, ' ').trim());
    const asSeen = (from, id, labels = null) => {
      const old = copyOf(from), node = old?.nodes.get(id), seen = [];
      if (!node?.isConnected) return null;
      let at = node, was = id;
      for (; at && was && seen.length < 4096; at = above(at), was = old.parentOf.get(was)) { if (old.nodes.get(was) !== at) return null; seen.push(was); }
      if (at || was || labels && JSON.stringify(labelsOf(node)) !== JSON.stringify(labels)) return null;
      return { id: mirrored(node), seen };
    };
    const requireSeen = (from, id, labels) => { if (!asSeen(from, id, labels)) throw new Error('mirror2:stale_node'); return true; };
    const focusedTarget = node => {
      let active = node.ownerDocument.activeElement;
      let delegated = false;
      for (let depth = 0; active && depth < 128; depth++) {
        if (active === node) delegated = Boolean(node.shadowRoot?.delegatesFocus);
        const deeper = active.shadowRoot?.activeElement;
        if (!deeper || deeper === active) break;
        if (delegated && !active.shadowRoot?.delegatesFocus) delegated = false;
        active = deeper;
      }
      return active === node || delegated ? active : null;
    };
    const focus = request => { lastInputAt = performance.now(); const node = live(request.node_id); if (node.nodeType !== 1) throw new Error('mirror2 element required'); node.focus({ preventScroll: true }); if (!focusedTarget(node)) throw new Error('mirror2 focus redirected'); return true; };
    // Protocol 492: the viewer's focus left this control; only while it is still the live focus.
    const blur = request => { lastInputAt = performance.now(); const node = live(request.node_id); const active = focusedTarget(node); if (!active) return false; active.blur(); return true; };
    // Protocol 492: control state committed by the viewer's own UI (select pick, date/color/range
    // picker, a multiple select's option). Written here; the page sees input + change.
    const PICKED = new Set('date time datetime-local month week color range'.split(' '));
    const set = request => {
      lastInputAt = performance.now();
      const node = live(request.node_id, request.copy), keys = ['value', 'checked', 'selected_index'].filter(key => request[key] !== undefined).join();
      const control = node.localName === 'option' ? node.closest('select') : node;
      if (node.nodeType !== 1 || !control || control.matches(':disabled') || node.matches?.(':disabled') || control.readOnly) throw new Error('mirror2 control unavailable');
      if (node.localName === 'select' && !node.multiple && keys === 'selected_index' && Number.isInteger(request.selected_index) && request.selected_index >= -1 && request.selected_index < node.options.length) node.selectedIndex = request.selected_index;
      else if (node.localName === 'option' && control.localName === 'select' && control.multiple && keys === 'checked' && typeof request.checked === 'boolean') node.selected = request.checked;
      else if (node.localName === 'input' && PICKED.has(node.type) && keys === 'value' && typeof request.value === 'string' && request.value.length <= 256) node.value = request.value;
      else throw new Error('mirror2 control state refused');
      control.dispatchEvent(new Event('input', { bubbles: true, composed: true })); control.dispatchEvent(new Event('change', { bubbles: true }));
      return true;
    };
    const select = request => {
      lastInputAt = performance.now();
      const a = live(request.anchor_id), b = live(request.focus_id);
      const offsets = [request.anchor_offset, request.focus_offset];
      // A text control's own range (select-all, a drag inside it): offsets into its value.
      if (a === b && a.nodeType === 1 && ['input', 'textarea'].includes(a.localName) && a.selectionStart !== null) {
        if (!offsets.every(offset => Number.isInteger(offset) && offset >= 0 && offset <= a.value.length)) throw new Error('mirror2 invalid selection');
        // It is the viewer's focused control (a drag focuses one without a click): the next text and keys edit it here too.
        focus({ node_id: request.anchor_id });
        a.setSelectionRange(Math.min(...offsets), Math.max(...offsets), offsets[0] > offsets[1] ? 'backward' : 'forward'); return true;
      }
      if (a.nodeType !== 3 || b.nodeType !== 3 || a.ownerDocument !== b.ownerDocument || !Number.isInteger(request.anchor_offset) || !Number.isInteger(request.focus_offset) || request.anchor_offset < 0 || request.anchor_offset > a.length || request.focus_offset < 0 || request.focus_offset > b.length) throw new Error('mirror2 invalid selection');
      const composedParent = node => node.assignedSlot ?? node.parentNode ?? (node.nodeType === 11 ? node.host : null);
      const composedContains = (ancestor, target) => {
        for (let cur = target, depth = 0; cur && depth < 4096; cur = composedParent(cur), depth++) if (cur === ancestor) return true;
        return false;
      };
      const composedPath = node => {
        const path = [];
        for (let cur = node, depth = 0; cur && depth < 4096; depth++) {
          if (cur.assignedSlot) {
            const assigned = cur.assignedSlot.assignedNodes?.() ?? [];
            const idx = assigned.indexOf(cur);
            path.push(idx >= 0 ? idx : 0);
            cur = cur.assignedSlot;
          } else if (cur.parentNode) {
            let idx = 0;
            for (let sib = cur.parentNode.firstChild; sib && sib !== cur; sib = sib.nextSibling) idx++;
            path.push(idx);
            cur = cur.parentNode;
          } else if (cur.nodeType === 11 && cur.host) {
            path.push(-1);
            cur = cur.host;
          } else break;
        }
        path.reverse();
        return path;
      };
      const cmp = (pa, pb) => {
        const len = Math.min(pa.length, pb.length);
        for (let i = 0; i < len; i++) if (pa[i] !== pb[i]) return pa[i] - pb[i];
        return pa.length - pb.length;
      };
      let flatSpan = null;
      const crossesCrossRootMask = node => {
        if (!flatSpan) {
          const pa = composedPath(a), pb = composedPath(b);
          flatSpan = cmp(pa, pb) > 0 ? [b, pb, a, pa] : [a, pa, b, pb];
        }
        const [first, firstPath, second, secondPath] = flatSpan;
        if (composedContains(node, first) || composedContains(node, second)) return true;
        const pm = composedPath(node);
        return cmp(firstPath, pm) <= 0 && cmp(pm, secondPath) <= 0;
      };
      const rootA = a.getRootNode();
      if (rootA === b.getRootNode()) {
        const range = a.ownerDocument.createRange(), pa = a.ownerDocument.createRange(), pb = a.ownerDocument.createRange(); pa.setStart(a, request.anchor_offset); pa.collapse(true); pb.setStart(b, request.focus_offset); pb.collapse(true);
        if (pa.compareBoundaryPoints(Range.START_TO_START, pb) > 0) { range.setStart(b, request.focus_offset); range.setEnd(a, request.anchor_offset); } else { range.setStart(a, request.anchor_offset); range.setEnd(b, request.focus_offset); }
        for (const [id, node] of nodes) {
          if (node.ownerDocument !== a.ownerDocument || kindOf.get(id) !== 'mask') continue;
          if (node.getRootNode() === rootA ? range.intersectsNode(node) : crossesCrossRootMask(node)) throw new Error('mirror2 selection intersects protected content');
        }
      } else {
        // Cross-shadow selection: Range.compareBoundaryPoints throws WrongDocumentError across root trees;
        // compare composed flat-tree paths so mask protection still covers every light and shadow node between endpoints.
        for (const [id, node] of nodes) {
          if (node.ownerDocument !== a.ownerDocument || kindOf.get(id) !== 'mask') continue;
          if (crossesCrossRootMask(node)) throw new Error('mirror2 selection intersects protected content');
        }
      }
      a.ownerDocument.getSelection().setBaseAndExtent(a, request.anchor_offset, b, request.focus_offset); return true;
    };
    // MP-08/MP-10 local scroll (viewer-owned): the kernel follows the viewer. Y3-R1 (6thsense, tensr): at once, whatever
    // scroll-behavior the page asks for. The viewer already moved its copy the page's way; a smooth kernel scroll lagged
    // behind it and its start position came back to the viewer as where the page stood.
    const at = (x, y) => ({ left: x, top: y, behavior: 'instant' });
    const scrollTo = request => {
      lastInputAt = performance.now();
      let pos, clamped;
      if (!request.node_id) {
        window.scrollTo(at(request.x, request.y));
        pos = (cachedScroll = [scrollX, scrollY]);
        const se = document.scrollingElement || document.documentElement;
        const maxX = se ? Math.max(0, se.scrollWidth - window.innerWidth) : 0;
        const maxY = se ? Math.max(0, se.scrollHeight - window.innerHeight) : 0;
        clamped = [
          request.x >= 0 && (Math.abs(request.x - pos[0]) <= 1 || (request.x > pos[0] && maxX > 0 && pos[0] >= maxX - 1.5)),
          request.y >= 0 && (Math.abs(request.y - pos[1]) <= 1 || (request.y > pos[1] && maxY > 0 && pos[1] >= maxY - 1.5)),
        ];
      }
      else {
        const node = copyOf(request.copy ?? copyNumber)?.nodes.get(request.node_id);
        // A document id scrolls that document's window (same-origin frames too).
        if (node?.nodeType === 9 && node.defaultView) { node.defaultView.scrollTo(at(request.x, request.y)); pos = [node.defaultView.scrollX, node.defaultView.scrollY]; if (node === document) cachedScroll = pos; }
        else { const element = live(request.node_id, request.copy), id = mirrored(element); if (element.nodeType !== 1) throw new Error('mirror2 element required'); element.scrollTo(at(request.x, request.y)); pos = [element.scrollLeft, element.scrollTop]; if (!id || !pos[0] && !pos[1]) scrolledIds.delete(id); else scrolledIds.add(id); }
      }
      if (!Array.isArray(request.watch) || !request.watch.length) return clamped ? { pos, clamped } : pos;
      const regions = [];
      for (const id of request.watch) { try { regions.push(regionShape(id)); } catch {} }
      return clamped ? { pos, clamped, regions } : { pos, regions };
    };
    // Trusted-side (DOM.resolveNode): the mirror id of a frame owner element.
    const idOfNode = function () { return this && mirrored(this) || null; };
    // Content-box origin of a cross-origin frame element in this viewport.
    // With the point the viewer clicked in that frame's own viewport, a frame clipped away at it is reported offscreen
    // (a wheel step moves to the nearest visible point instead); the point in this viewport follows the origin and scale.
    const frameOrigin = (id, local, wheel = false) => {
      const node = live(id); if (node.localName !== 'iframe' || !foreign.has(id)) throw new Error('mirror2 frame required');
      const up = frameMap(node), own = frameStep(node), origin = [up.tx + up.sx * own.x, up.ty + up.sy * own.y, up.sx * own.sx, up.sy * own.sy];
      if (!local) return origin;
      const at = clip(node, own.x + own.sx * local[0], own.y + own.sy * local[1], wheel);
      if (!at) throw new Error('mirror2 offscreen node');
      return [...origin, at.x, at.y];
    };
    // Live focus inside a cross-origin frame: the frame element's mirror id.
    const activeForeign = () => {
      const node = deepActive();
      const id = node && mirrored(node); return id && foreign.has(id) ? id : null;
    };
    // CDP describes only these already serialized hosts. Unpublished records
    // can become opaque under the same id before their packet leaves the kernel.
    const markClosedHost = function (fresh = false, root = null) {
      if (!this || this.nodeType !== 1) return true;
      closedHosts.add(this); closedTodo.delete(this); if (root) closedRoots.set(this, root);
      const id = mirrored(this);
      if (!fresh || !id) { replaceNode(this); return true; }
      const removed = [], collect = at => { removed.push(at); for (const child of kids.get(at) ?? []) collect(child); };
      for (const child of kids.get(id) ?? []) collect(child);
      for (const child of [...kids.get(id) ?? []]) forget(child);
      kids.set(id, []); pendingHosts.delete(id); stateNodes.delete(id); fullscreenIds.delete(id); sentStates.delete(id);
      const record = { id, parent: parentOf.get(id), kind: 'element' }; opaqueRecord(this, record, 'closed_shadow');
      kindOf.set(id, 'tile'); opaque.add(id);
      return { record, removed };
    };
    const customCandidates = () => {
      const hosts = [];
      for (const node of closedTodo) {
        if (!node.isConnected || node.shadowRoot || closedHosts.has(node)) { closedTodo.delete(node); continue; }
        hosts.push(node); if (hosts.length === 256) break;
      }
      return hosts;
    };
    const closedChecked = function () { lastClosedCheck = performance.now(); if (this?.nodeType === 1) { checkedClosed.set(this, this.matches(':defined')); closedTodo.delete(this); } return true; };
    // Trusted-side: resolveNode() hands Vault target nodes to this world, with the fill's value hash and revision.
    const protect = function (hash = null, fillRevision = null) {
      if (!this || this.nodeType !== 1) return true;
      const token = `${hash}:${fillRevision}`;
      if (fills.get(this)?.token !== token) fills.set(this, { token, hash: typeof hash === 'string' && /^[0-9a-f]{64}$/.test(hash) ? hash : null, state: 'pending' });
      targets.add(this); verify(this); replaceNode(this); return true;
    };
    // Diagnostics for the coverage oracle: viewport text runs of mirrored text.
    const textCoverage = () => {
      let mirroredText = 0, total = 0;
      const visit = (node, depth) => {
        if (depth > DEPTH) return;
        if (node.nodeType === 3) { if (!node.data.trim()) return; const [x, y, w, h] = textBox(node); if (w > 0 && h > 0 && x < innerWidth && y < innerHeight && x + w > 0 && y + h > 0) { total++; const id = mirrored(node); if (id && kindOf.get(id) === 'text') mirroredText++; } return; }
        if (node.nodeType === 1 && ['script', 'style', 'noscript', 'template'].includes(node.localName)) return;
        for (const child of node.childNodes) visit(child, depth + 1);
        if (node.shadowRoot) visit(node.shadowRoot, depth + 1);
      };
      visit(document, 0);
      return { mirrored: mirroredText, total };
    };
    // Every character the document can show now, for the font subsetter: text nodes (shadow roots too), the values
    // and placeholders of fields, and the text pseudo-elements generate (an icon font's glyphs). Bounded: past the
    // budget the rest of the text is not read.
    const textCodePoints = () => {
      const seen = new Set(), elements = []; let budget = 2_000_000;
      const take = text => { if (typeof text !== 'string') return; budget -= text.length; for (const char of text) seen.add(char.codePointAt(0)); };
      const visit = (node, depth) => {
        if (depth > DEPTH || budget <= 0) return;
        if (node.nodeType === 3) { take(node.data); return; }
        if (node.nodeType === 1) {
          if (['script', 'style', 'noscript', 'template'].includes(node.localName)) return;
          // A vault-filled field shows bullets, or its placeholder once it is emptied; its value is never read.
          if (secretElement(node)) { seen.add(0x2022); take(node.placeholder); return; }
          if (elements.length < 6000) elements.push(node);
          if (node.localName === 'input' || node.localName === 'textarea') {
            if (node.localName === 'input' && node.type === 'password') { if (node.value) seen.add(0x2022); }
            else if (node.localName !== 'input' || (node.type !== 'hidden' && node.type !== 'file')) take(node.value);
            take(node.placeholder);
          }
          if (node.localName === 'iframe') {
            try { const childDoc = node.contentDocument; if (childDoc) visit(childDoc, depth + 1); } catch { /* cross-origin iframe */ }
          }
        }
        for (const child of node.childNodes) visit(child, depth + 1);
        if (node.shadowRoot) visit(node.shadowRoot, depth + 1);
      };
      visit(document, 0);
      const deadline = performance.now() + 40;
      for (let at = 0; at < elements.length && budget > 0; at++) {
        if ((at & 63) === 63 && performance.now() > deadline) break;
        const el = elements[at], view = el.ownerDocument?.defaultView ?? window;
        const pseudos = el.localName === 'li' || el.localName === 'summary' ? ['::before', '::after', '::marker'] : ['::before', '::after'];
        for (const pseudo of pseudos) { const content = view.getComputedStyle(el, pseudo).content; if (content !== 'none' && content !== 'normal') take(content); }
      }
      return [...seen];
    };
    const sheetChanged = owner => {
      if (owner === 'adopted') adoptedDirty = true;
      else if (owner === 'lossy') { checkedConstructed = new WeakMap(); adoptedDirty = true; }
      else if (owner === 'imports') { for (const entry of styleNodes.values()) if (entry.imports) dirty.cssom.add(entry.node); }
      else { const id = owner && mirrored(owner); if (id && styleNodes.has(id)) dirty.cssom.add(owner); }
      wake(); return true;
    };
    const continuationDue = () => {
      if (!continuation) return false;
      if (flushRequested || !deferral?.walked) return true;
      const activeEl = deepActive();
      if (activeEl && !mirrored(activeEl) && continuation.promoteNode?.(activeEl)) return true;
      return continuation.hasInBand?.() ?? true;
    };
    // Credit long-poll: resolves on the next page change (or the bound).
    const changed = (holdBulk = false) => guttersDue || fontsChanged() || pendingAbsentRoots.size > 0 || (stacksDue() && scanStacks()) || mediaPlaying() !== reportedPlaying || videoReadyGen !== reportedVideoReadyGen || complete() !== reportedComplete || (reportedBlockingSheets && !blockingSheetsPending()) || (reportedPendingImports && !importsPending()) || JSON.stringify(fontFailures()) !== reportedFonts || (!holdBulk && continuationDue()) || deferred.size > 0 || (records.length > 0 && !frameCoalescing()) || overflow || adoptedDirty || waapiDirty || valueStale.length > 0 || Object.values(dirty).some(set => set.size > 0);
    // Credit long-poll. The delta is taken in the wake microtask, right after our
    // capture-phase listener or MutationObserver callback, so an echo does not
    // wait for the page's own handlers to finish their task. Non-input DOM mutations
    // coalesce until after the animation frame's callbacks so DOM + async CSS-in-JS flushes arrive together.
    const waitDrain = (ms, holdBulk = false) => new Promise((resolve, reject) => {
      clearTimeout(pushTimer); pushTimer = 0;
      let settled = false, timer = 0;
      const finish = (force = false) => { if (settled) return; settled = true; clearTimeout(timer); try { resolve(drain(holdBulk, force === true)); } catch (error) { reject(error); } };
      if (changed(holdBulk)) return finish(false);
      waiters.push(() => finish(false)); timer = setTimeout(() => finish(true), Math.min(Math.max(ms, 1), 2000));
    });
    // A sheet the kernel read is shared by URL across this world's documents: its viewer options load in this world's document.
    const sanitize = (text, base) => sheetCss(String(text), String(base), document);
    // A cross-origin sheet the kernel read (already sanitized): its rules in use now, as above.
    const usedCss = (id, text) => {
      const root = nodes.get(id)?.getRootNode?.();
      if (window !== window.top || document.readyState === 'loading' || root?.nodeType !== 9 || viewerRetains(String(text))) return null;
      const sheet = new CSSStyleSheet(); sheet.replaceSync(String(text));
      const keep = usedBy(root); let out = ''; for (const rule of sheet.cssRules) out += pruned(rule, keep);
      return out;
    };
    // The same check from a cross-origin sheet's selector list (the kernel holds the sheet and keeps the rules): '1' where
    // a selector is in use, '0' where not, as usedCss would keep or drop its rule. Null where usedCss answers null.
    const usedSelectors = (id, selectors) => {
      const root = nodes.get(id)?.getRootNode?.();
      if (window !== window.top || document.readyState === 'loading' || root?.nodeType !== 9) return null;
      const keep = usedBy(root); let out = ''; for (const selector of selectors) out += keep(String(selector)) ? '1' : '0';
      return out;
    };
    // URLs this document actually fetched (Resource Timing): the kernel reads
    // only those bytes, never a URL that a stylesheet merely mentions.
    const resourceDocuments = () => new Set([document, ...[...roots.values()].filter(root => root.nodeType === 9)]);
    const resourceEntries = () => [...resourceDocuments()].flatMap(doc => { try { return doc.defaultView?.performance.getEntriesByType('resource') ?? []; } catch { return []; } });
    const resourceImages = () => imageNodes.values();
    // W0-T1: a file loads once whatever fragments name it (an SVG stack's icons): each fragment's key counts as loaded with it.
    const unhashed = url => { const at = url.indexOf('#'); return at < 0 ? url : url.slice(0, at); };
    const activeFontKeys = () => {
      if (!fontFaceDescriptors.size) return { active: [] };
      const active = new Set();
      for (const doc of resourceDocuments()) {
        for (const font of doc.fonts ?? []) {
          if (font.status === 'loaded' || font.status === 'loading') active.add(fontFaceKey(font));
        }
      }
      if (!active.size) return { active: [] };
      const keys = [];
      for (const [key, descriptors] of fontFaceDescriptors) {
        for (const desc of descriptors) if (active.has(desc)) { keys.push(key); break; }
      }
      return { active: keys };
    };
    const loaded = () => { const names = new Set([...timed, ...resourceEntries().map(entry => entry.name)]); for (const img of resourceImages()) if (img.complete && img.naturalWidth && img.currentSrc) { names.add(img.currentSrc); try { names.add(new URL(imageSource(img), img.baseURI).href); } catch {} }
      const files = new Set([...names].map(unhashed)), keys = [];
      for (const [slot, entry] of urlKeys) if (files.has(unhashed(slot.startsWith('sprite:') ? slot.slice(7) : slot))) keys.push(entry.key);
      return keys; };
    // Changes when the page loads something (an image may complete without a new entry).
    const loadedCount = () => { let complete = 0; for (const img of resourceImages()) if (img.complete) complete++; return timed.size + resourceEntries().length + complete; };
    // SVG <image>/<use> inside non-rendered definition containers (<defs>, <pattern>,
    // <symbol>, <mask>, <marker>, <clipPath>) always have a 0x0 own rect; measure
    // their enclosing <svg> instead (or allow shared 0x0 def banks to stream once loaded).
    const SVG_DEFS = new Set(['defs', 'pattern', 'symbol', 'mask', 'marker', 'clipPath']);
    const svgDefRect = node => {
      if (node.namespaceURI !== SVG) return undefined;
      let insideDef = false;
      for (let p = node.parentElement; p && p.namespaceURI === SVG; p = p.parentElement) if (SVG_DEFS.has(p.localName)) { insideDef = true; break; }
      if (!insideDef) return undefined;
      for (let svg = node.ownerSVGElement; svg; svg = svg.ownerSVGElement) {
        const sr = svg.getBoundingClientRect();
        if (sr.width > 0 && sr.height > 0) return sr;
      }
      return null;
    };
    // The part of a box the viewer's screen shows, in CSS px², through every enclosing frame.
    const shownArea = (r, view) => {
      let left = r.left, top = r.top, right = r.right, bottom = r.bottom;
      for (let at = view; ; at = at.parent) {
        left = Math.max(left, 0); top = Math.max(top, 0); right = Math.min(right, at.innerWidth); bottom = Math.min(bottom, at.innerHeight);
        if (!(right > left && bottom > top)) return 0;
        const frame = at === window ? null : at.frameElement;
        if (!frame) return Math.max(1, Math.round((right - left) * (bottom - top)));
        const b = frame.getBoundingClientRect(), x = b.x + frame.clientLeft, y = b.y + frame.clientTop;
        left += x; right += x; top += y; bottom += y;
      }
    };
    // MP-10 wheel bytes: images (by element) near the viewport as [key, CSS width, CSS height, shown area], in the order
    // their bytes should travel: the largest shown area first, then the nearest to the view. Element images elsewhere
    // (`all` minus `near`) wait until the view comes near them. Near images that paint nothing (visibility:hidden or
    // opacity:0, e.g. rollover menus) are listed apart (`hidden`), so they never take packet budget ahead of what shows.
    const nearImages = margin => {
      const near = new Map(), hidden = new Map(), all = [], sharedDefKeys = new Set();
      for (const [id, key] of resOf) {
        const node = nodes.get(id); if (!node?.isConnected) continue;
        const defRect = svgDefRect(node);
        if (defRect === null) { sharedDefKeys.add(key); continue; }
        if (!cssKeys.has(key)) all.push(key);
        const r = defRect ?? node.getBoundingClientRect(), view = node.ownerDocument.defaultView ?? window;
        if (!(r.width > 0 && r.height > 0 && r.bottom > -margin && r.top < view.innerHeight + margin && r.right > -margin && r.left < view.innerWidth + margin)) continue;
        const width = Math.ceil(r.width), height = Math.ceil(r.height), area = shownArea(r, view);
        const distance = Math.max(0, -r.bottom, r.top - view.innerHeight) + Math.max(0, -r.right, r.left - view.innerWidth);
        const list = invisible(node) ? hidden : near, prev = list.get(key);
        if (!prev) list.set(key, { width, height, area, distance });
        else { prev.width = Math.max(prev.width, width); prev.height = Math.max(prev.height, height); prev.area = Math.max(prev.area, area); prev.distance = Math.min(prev.distance, distance); }
      }
      const ordered = list => [...list].sort(([, a], [, b]) => b.area - a.area || a.distance - b.distance).map(([key, { width, height, area }]) => [key, width, height, area]);
      return {
        near: ordered(near),
        hidden: ordered(hidden),
        all: sharedDefKeys.size ? all.filter(key => !sharedDefKeys.has(key)) : all,
      };
    };
    // How much of each frame element the viewer's screen shows, by id.
    const frameAreas = ids => Object.fromEntries(ids.map(id => {
      const frame = nodes.get(id);
      return [id, !frame?.isConnected || invisible(frame) ? 0 : shownArea(frame.getBoundingClientRect(), frame.ownerDocument.defaultView)];
    }));
    // Viewport-relative bounding box of each live, visible frame element, by id.
    const frameRects = ids => Object.fromEntries(ids.map(id => {
      const frame = nodes.get(id);
      if (!frame?.isConnected || invisible(frame)) return [id, null];
      const [x, y, width, height] = topBox(frame);
      return [id, width > 0 && height > 0 ? [x, y, width, height] : null];
    }));
    // Protocol 501: an external sprite file as the viewer may use it: its SVG shapes, paint servers and styles
    // rebuilt element by element (no scripts, foreign content, images, links or animation; url() only to
    // fragments; href only to fragments), parsed inert. Null when it is no SVG or over the bounds.
    const SPRITE_TAGS = new Set([...SVG_TAGS].filter(tag => !['image', 'a'].includes(tag)));
    const sprite = text => {
      const source = new DOMParser().parseFromString(String(text), 'image/svg+xml').documentElement;
      if (source?.namespaceURI !== SVG || source.localName !== 'svg') return null;
      const doc = document.implementation.createDocument(SVG, 'svg', null); let count = 0;
      const copyAttrs = (from, to) => {
        for (const { name, value } of from.attributes) {
          const lower = name.toLowerCase();
          if (lower === 'xmlns' || (!/^[a-zA-Z_][-a-zA-Z0-9_.]*$/.test(name) && lower !== 'xlink:href') || value.length > 65536 || lower.startsWith('on') || /javascript:/i.test(value)) continue;
          if (lower === 'href' || lower === 'xlink:href') { if (isFragment(value)) to.setAttribute('href', value); continue; }
          if (lower === 'style') { to.setAttribute('style', sanitizeMirrorCss(value, location.href, () => null)); continue; }
          if (DENY_ATTR.has(lower) || /url\s*\(/i.test(value) && !isAttrFragmentUrl(value)) continue;
          to.setAttribute(name, value);
        }
      };
      const copy = (from, to, depth) => {
        if (to.localName === 'style') {
          let rawCss = '';
          for (const child of from.childNodes) {
            if (++count > 20000 || depth > 64) throw new Error('mirror2:sprite_budget');
            if (child.nodeType === 3 || child.nodeType === 4) {
              rawCss += child.data;
              if (rawCss.length > 4 * 1024 * 1024) throw new Error('mirror2:sprite_budget');
            }
          }
          const clean = sanitizeMirrorCss(rawCss, location.href, () => null);
          if (clean) to.appendChild(doc.createTextNode(clean));
          return;
        }
        for (const child of from.childNodes) {
          if (++count > 20000 || depth > 64) throw new Error('mirror2:sprite_budget');
          if (child.nodeType === 3 || child.nodeType === 4) { to.appendChild(doc.createTextNode(child.data)); continue; }
          if (child.nodeType !== 1 || child.namespaceURI !== SVG || !SPRITE_TAGS.has(child.localName)) continue;
          const element = doc.createElementNS(SVG, child.localName);
          copyAttrs(child, element);
          to.appendChild(element); copy(child, element, depth + 1);
        }
      };
      copyAttrs(source, doc.documentElement);
      copy(source, doc.documentElement, 0);
      const out = new XMLSerializer().serializeToString(doc);
      return out.length <= 4 * 1024 * 1024 ? out : null;
    };
    // A low-detail stand-in for page image bytes while the view moves: decoded
    // here (the bytes the page loaded), downscaled to half its CSS size, WebP; the
    // SVG keeps the original pixel size so the mirrored layout does not change.
    const preview = async (data, type, width, height) => {
      const bitmap = await createImageBitmap(new Blob([Uint8Array.from(atob(data), c => c.charCodeAt(0))], { type }));
      const W = bitmap.width, H = bitmap.height, scale = Math.min(1, Math.max(8, width / 2) / W, Math.max(8, height / 2) / H);
      const canvas = new OffscreenCanvas(Math.max(1, Math.round(W * scale)), Math.max(1, Math.round(H * scale)));
      canvas.getContext('2d').drawImage(bitmap, 0, 0, canvas.width, canvas.height); bitmap.close();
      const bytes = new Uint8Array(await (await canvas.convertToBlob({ type: 'image/webp', quality: 0.5 })).arrayBuffer());
      let binary = ''; for (let i = 0; i < bytes.length; i += 32768) binary += String.fromCharCode(...bytes.subarray(i, i + 32768));
      return `<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}" viewBox="0 0 ${W} ${H}" preserveAspectRatio="none"><image width="${W}" height="${H}" preserveAspectRatio="none" href="data:image/webp;base64,${btoa(binary)}"/></svg>`;
    };
    // Transcode browser-specific formats (such as JPEG XL served to Chrome 155) to wire-safe WebP
    // at native dimensions while bounding decoded pixel area against decompression bombs.
    const transcode = async (data, type) => {
      const bitmap = await createImageBitmap(new Blob([Uint8Array.from(atob(data), c => c.charCodeAt(0))], { type }));
      const W = bitmap.width, H = bitmap.height;
      if (!W || !H || W > 16384 || H > 16384 || W * H > 33_554_432) { bitmap.close(); return null; }
      const canvas = new OffscreenCanvas(W, H), ctx = canvas.getContext('2d');
      if (!ctx) { bitmap.close(); return null; }
      ctx.drawImage(bitmap, 0, 0, W, H); bitmap.close();
      const bytes = new Uint8Array(await (await canvas.convertToBlob({ type: 'image/webp', quality: 0.92 })).arrayBuffer());
      let binary = ''; for (let i = 0; i < bytes.length; i += 32768) binary += String.fromCharCode(...bytes.subarray(i, i + 32768));
      return btoa(binary);
    };
    // Read back pixels from a connected, already-decoded same-origin/CORS <img> (including open Shadow DOM)
    // when Chromium evicted its response body and uncacheable/no-store fallback fetches fail. Cross-origin
    // tainted images throw SecurityError inside convertToBlob and return null cleanly.
    const imagePixels = async (key, expectedUrl) => {
      const target = typeof expectedUrl === 'string' ? unhashed(expectedUrl) : null;
      for (const [id, node] of imageNodes) {
        if (resOf.get(id) !== key || !node?.isConnected) continue;
        const candidate = viewerLoads.get(node);
        const source = candidate && target && unhashed(candidate.url) === target && candidate.image.complete && candidate.image.naturalWidth > 0
          ? candidate.image
          : node;
        if (!source.complete || !(source.naturalWidth > 0) || !(source.naturalHeight > 0)) continue;
        if (source === node && target) {
          const resolved = (() => { try { return new URL(imageSource(node), node.baseURI).href; } catch { return ''; } })();
          const cur = node.currentSrc ? unhashed(node.currentSrc) : '';
          if (cur !== target && unhashed(resolved) !== target) continue;
        }
        // Decode via createImageBitmap so srcset density-selected images (e.g. 2x) keep raw bitmap
        // dimensions rather than density-corrected naturalWidth/naturalHeight, matching chariox-density.
        let bitmap = null;
        try {
          if (typeof createImageBitmap === 'function') bitmap = await createImageBitmap(source);
          const draw = bitmap ?? source;
          const W = bitmap ? bitmap.width : source.naturalWidth;
          const H = bitmap ? bitmap.height : source.naturalHeight;
          if (!W || !H || W > 16384 || H > 16384 || W * H > 33_554_432) continue;
          if (typeof document?.createElement === 'function') {
            const canvas = document.createElement('canvas');
            canvas.width = W; canvas.height = H;
            const ctx = canvas.getContext('2d');
            if (!ctx) return null;
            ctx.drawImage(draw, 0, 0, W, H);
            const url = canvas.toDataURL('image/webp', 0.92);
            if (url.startsWith('data:image/webp;base64,')) return url.slice(23);
          }
          const canvas = new OffscreenCanvas(W, H), ctx = canvas.getContext('2d');
          if (!ctx) return null;
          ctx.drawImage(draw, 0, 0, W, H);
          const bytes = new Uint8Array(await (await canvas.convertToBlob({ type: 'image/webp', quality: 0.92 })).arrayBuffer());
          let binary = ''; for (let i = 0; i < bytes.length; i += 32768) binary += String.fromCharCode(...bytes.subarray(i, i + 32768));
          return btoa(binary);
        } catch { return null; } finally { bitmap?.close?.(); }
      }
      return null;
    };
    const videoLayers = id => {
      const node = nodes.get(id);
      return node?.isConnected && kindOf.get(id) === 'tile' && node.namespaceURI === HTML && node.localName === 'video' ? layersOver(node) : [];
    };
    return Object.freeze({ sheetChanged, dispose, snapshot, visited, drain, resetTargets, waitDrain, waitBlockingSheets, waitPendingImports, wake: wakeWaiters, flushAll, sanitize, sheetKeys, usedCss, usedSelectors, fullSheet, markClosedHost, reveal, customCandidates, closedChecked, lossyRootNodes, applyConstructedSources, activeFontKeys, loaded, loadedCount, nearImages, frameAreas, frameRects, preview, transcode, imagePixels, sprite, idOfNode, frameOrigin, activeForeign, opaqueBoxes, emptyInk, videoLayers, regionShape, measureRegion, regionBoxes, mediaNode, elementPixels, coveredBy, point, hitCheck, asSeen, requireSeen, menuOff, menuResult, activeTarget, focusedNode, ancestry, focus, blur, set, select, scrollTo, protect, textCoverage, textCodePoints, pending: () => continuationDue() || deferred.size > 0 || records.length > 0 || overflow });
  }
}
