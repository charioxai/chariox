import { installScriptFontRecorder } from './browser-page-font-recorder.mjs';

// browserfidelity r19 F5: the faces a page made by script, per page target, as @font-face rules the mirror adds to its
// document as one more adopted sheet (kernel-browser-mirror2.mjs), so their bytes travel the font path of any sheet.
export const scriptFontsBinding = '__charioxScriptFonts';
const MAX_FACES = 256, MAX_PROPERTIES = 512, MAX_CSS = 24 * 1024 * 1024, MAX_SRC = 4 * 1024 * 1024; // MAX_SRC: a data: URL of a 3 MB font (the bytes limit)
const LOSSY_CSS = /[;{]\s*(?!--)[a-z][a-z-]*:\s*;/;
const MAX_LOSSY_SHEETS = 64, MAX_LOSSY_SHEET_BYTES = 512 * 1024, MAX_LOSSY_TOTAL_BYTES = 2 * 1024 * 1024;
function validLossySheets(raw) {
  if (!Array.isArray(raw)) return [];
  const out = [];
  let bytes = 0;
  for (const pair of raw.slice(0, MAX_LOSSY_SHEETS)) {
    if (!Array.isArray(pair) || pair.length !== 2) continue;
    const [dumped, clean] = pair;
    if (typeof dumped !== 'string' || typeof clean !== 'string') continue;
    if (!dumped.length || !clean.length || dumped.length > MAX_LOSSY_SHEET_BYTES || clean.length > MAX_LOSSY_SHEET_BYTES) continue;
    if (!LOSSY_CSS.test(dumped) || LOSSY_CSS.test(clean)) continue;
    if (bytes + dumped.length + clean.length > MAX_LOSSY_TOTAL_BYTES) break;
    bytes += dumped.length + clean.length;
    out.push([dumped, clean]);
  }
  return out;
}
const propertyName = /^--[^\s{};<\\/*"'(),:[\]\x00-\x1f\x7f]+$/;
const unsafePropertyValue = /[{};<\\]|\/\*|[\n\r\f]|@import|expression\s*\(|javascript:|-moz-binding|(?:^|[;{\s])behavior\s*:/i;
function balancedPropertyValue(value) {
  let quote = '', parens = 0, brackets = 0;
  for (let i = 0; i < value.length; i++) {
    const c = value[i];
    if (quote) { if (c === quote) quote = ''; continue; }
    if (c === '"' || c === "'") quote = c;
    else if (c === '(') parens++;
    else if (c === ')') { if (--parens < 0) return false; }
    else if (c === '[') brackets++;
    else if (c === ']') { if (--brackets < 0) return false; }
  }
  return !quote && parens === 0 && brackets === 0;
}

const cssString = value => `"${value.replace(/[\\"\n\r\f]/g, c => `\\${c.charCodeAt(0).toString(16)} `)}"`;
// A descriptor value is page text placed inside a rule: anything that could end the rule or open a comment is refused.
const plain = value => typeof value === 'string' && value.length > 0 && value.length <= 65536 && !/[{};<\\]|\/\*/.test(value);
// A src value is a list of url(...) or local(...) items, each with optional format(...) and tech(...) hints (#1617 review: a
// data: URL holds ';' and ','). Each item is written back from its parts, its URL made absolute and every URL and name quoted by
// cssString, so nothing in them can end the rule. A value outside that grammar gives no face, as Chrome gives it no font.
function srcCss(src, base) {
  if (typeof src !== 'string' || src.length === 0 || src.length > MAX_SRC || typeof base !== 'string') return null;
  const items = [];
  let depth = 0, quote = '', start = 0;
  for (let i = 0; i <= src.length; i++) {
    const c = src[i];
    if (quote) { if (c === quote) quote = ''; continue; }
    if (c === '"' || c === "'") quote = c;
    else if (c === '(') depth++;
    else if (c === ')') depth--;
    else if ((c === ',' && depth === 0) || i === src.length) { const item = srcItem(src.slice(start, i), base); if (!item) return null; items.push(item); start = i + 1; }
    if (depth < 0) return null;
  }
  return quote || depth ? null : items.join(',');
}
const sourcePart = /^\s*(url|local)\(\s*(?:"([^"\\]*)"|'([^'\\]*)'|([^'"()\\]*?))\s*\)/i, hintPart = /^\s*(format|tech)\(([^()]*)\)/i;
function srcItem(text, base) {
  const source = sourcePart.exec(text);
  if (!source) return null;
  const value = source[2] ?? source[3] ?? source[4], kind = source[1].toLowerCase();
  if (kind === 'url' && /\s/.test(source[4] ?? '')) return null;
  let css;
  if (kind === 'local') css = `local(${cssString(value)})`;
  else { try { css = `url(${cssString(new URL(value, base).href)})`; } catch { return null; } }
  let rest = text.slice(source[0].length);
  for (let hint; (hint = hintPart.exec(rest)); rest = rest.slice(hint[0].length)) {
    const hintKind = hint[1].toLowerCase();
    const names = [];
    for (const raw of hint[2].split(',')) {
      const trimmed = raw.trim();
      const quoted = /^(['"])([\w. \t-]*)\1$/.exec(trimmed);
      const name = quoted ? quoted[2].trim().replace(/[ \t]+/g, ' ') : trimmed;
      const valid = hintKind === 'format' && quoted ? /^[\w.-]+(?: [\w.-]+)*$/ : /^[\w.-]+$/;
      if (!valid.test(name)) return null;
      names.push(name);
    }
    css += hintKind === 'format' ? ` format(${names.map(cssString).join(',')})` : ` tech(${names.join(',')})`;
  }
  return rest.trim() === '' ? css : null;
}
const descriptors = [['style', 'font-style'], ['weight', 'font-weight'], ['stretch', 'font-stretch'], ['unicodeRange', 'unicode-range'], ['variant', 'font-variant'], ['featureSettings', 'font-feature-settings'], ['variationSettings', 'font-variation-settings'], ['display', 'font-display'],
  // #1617 review 2: the metric overrides set the face's baseline and line height.
  ['ascentOverride', 'ascent-override'], ['descentOverride', 'descent-override'], ['lineGapOverride', 'line-gap-override'], ['sizeAdjust', 'size-adjust']];

/** @font-face and @property rules for script-made faces and CSS.registerProperty calls (browser-page-font-recorder.mjs). */
export function scriptFontsCss(faces, properties = []) {
  const rules = [];
  let totalLength = 0;
  const appendRule = rule => {
    const added = rule.length + (rules.length ? 1 : 0);
    if (totalLength + added > MAX_CSS) return;
    rules.push(rule);
    totalLength += added;
  };
  for (const face of faces.slice(0, MAX_FACES)) {
    if (!face || typeof face !== 'object') continue;
    const family = typeof face.family === 'string' ? face.family.trim().replace(/^(['"])(.*)\1$/, '$2') : '';
    if (!family || family.length > 256 || /[\n\r\f]/.test(family)) continue;
    let src;
    if (typeof face.data === 'string') { if (!/^[A-Za-z0-9+/]+=*$/.test(face.data)) continue; src = `url("data:application/octet-stream;base64,${face.data}")`; }
    else if (!(src = srcCss(face.src, face.base))) continue;
    const parts = [`font-family:${cssString(family)}`, `src:${src}`];
    for (const [key, property] of descriptors) if (plain(face[key])) parts.push(`${property}:${face[key]}`);
    appendRule(`@font-face{${parts.join(';')}}`);
  }
  for (const prop of (Array.isArray(properties) ? properties : []).slice(0, MAX_PROPERTIES)) {
    if (!prop || typeof prop !== 'object') continue;
    if (typeof prop.name !== 'string' || prop.name.length < 3 || prop.name.length > 256 || !propertyName.test(prop.name)) continue;
    if (typeof prop.syntax !== 'string' || prop.syntax.length === 0 || prop.syntax.length > 1024) continue;
    if (typeof prop.inherits !== 'boolean') continue;
    const parts = [`syntax:${cssString(prop.syntax)}`, `inherits:${prop.inherits ? 'true' : 'false'}`];
    if (prop.initialValue !== undefined && prop.initialValue !== '') {
      if (typeof prop.initialValue !== 'string' || prop.initialValue.length > 4096 || unsafePropertyValue.test(prop.initialValue) || !balancedPropertyValue(prop.initialValue)) continue;
      if (prop.initialValue.trim() !== '') parts.push(`initial-value:${prop.initialValue}`);
    }
    appendRule(`@property ${prop.name}{${parts.join(';')}}`);
  }
  return rules.join('\n');
}

// Owned by the kernel browser's CDP client, beside BrowserPagePermissions. Only the main frame's page world reports: a page
// target's main frame id is its target id. A new document starts empty; `serial` grows with every change of any target.
export class BrowserPageFonts {
  constructor(owner) { this.owner = owner; this.contexts = new Map(); this.lossyByContext = new Map(); this.byTarget = new Map(); this.serial = 0; }
  async install(connection, sessionId) {
    await Promise.all([
      connection.send('Runtime.addBinding', { name: scriptFontsBinding }, sessionId),
      connection.send('Page.addScriptToEvaluateOnNewDocument', { source: `(${installScriptFontRecorder})(${JSON.stringify(scriptFontsBinding)})`, runImmediately: true }, sessionId),
    ]);
  }
  mergedAdopted(target) {
    const merged = new Map();
    let bytes = 0;
    for (const entry of this.lossyByContext.values()) {
      if (entry.target !== target) continue;
      for (const [dumped, clean] of entry.entries) {
        if (!merged.has(dumped) && merged.size >= MAX_LOSSY_SHEETS) break;
        const prev = merged.get(dumped);
        const delta = prev === undefined ? dumped.length + clean.length : clean.length - prev.length;
        if (bytes + delta > MAX_LOSSY_TOTAL_BYTES) continue;
        merged.set(dumped, clean);
        bytes = Math.max(0, bytes + delta);
      }
    }
    return [...merged.entries()];
  }
  observe(message) {
    const { method, params = {}, sessionId } = message ?? {};
    if (method === 'Runtime.executionContextCreated') {
      const context = params.context, target = this.owner.targetsBySession?.get(sessionId);
      if (target && context?.auxData?.isDefault) this.contexts.set(`${sessionId}:${context.id}`, { target, main: context.auxData.frameId === target });
    } else if (method === 'Runtime.executionContextDestroyed') this.dropContext(`${sessionId}:${params.executionContextId}`);
    else if (method === 'Runtime.executionContextsCleared') { for (const key of [...this.contexts.keys()]) if (key.startsWith(`${sessionId}:`)) this.dropContext(key); }
    else if (method === 'Runtime.bindingCalled' && params.name === scriptFontsBinding) {
      const key = `${sessionId}:${params.executionContextId}`, ctx = this.contexts.get(key);
      if (!ctx || typeof params.payload !== 'string' || params.payload.length > MAX_CSS) return;
      let payload; try { payload = JSON.parse(params.payload); } catch { return; }
      const faces = Array.isArray(payload) ? payload : Array.isArray(payload?.faces) ? payload.faces : null;
      const properties = Array.isArray(payload?.properties) ? payload.properties : [];
      const lossy = validLossySheets(payload?.lossySheets);
      if (lossy.length) this.lossyByContext.set(key, { target: ctx.target, entries: lossy });
      else this.lossyByContext.delete(key);
      const current = this.byTarget.get(ctx.target);
      const adopted = this.mergedAdopted(ctx.target);
      const adoptedKey = adopted.length ? JSON.stringify(adopted) : '';
      if (!ctx.main) {
        if ((current?.adoptedKey ?? '') !== adoptedKey) {
          this.byTarget.set(ctx.target, { context: current?.context ?? null, serial: ++this.serial, css: current?.css ?? '', adopted, adoptedKey });
        }
        return;
      }
      if (!faces) return;
      const css = scriptFontsCss(faces, properties);
      if (current?.context !== key || current.css !== css || (current.adoptedKey ?? '') !== adoptedKey) {
        this.byTarget.set(ctx.target, { context: key, serial: ++this.serial, css, adopted, adoptedKey });
      }
    }
  }
  dropContext(key) {
    const ctx = this.contexts.get(key); this.contexts.delete(key);
    const hadLossy = this.lossyByContext.delete(key);
    if (!ctx) return;
    const current = this.byTarget.get(ctx.target);
    if (!current) return;
    const mainDropped = current.context === key;
    if (!mainDropped && !hadLossy) return;
    const adopted = this.mergedAdopted(ctx.target);
    const adoptedKey = adopted.length ? JSON.stringify(adopted) : '';
    const css = mainDropped ? '' : current.css;
    if (mainDropped || (current.adoptedKey ?? '') !== adoptedKey) {
      this.byTarget.set(ctx.target, { context: mainDropped ? null : current.context, serial: ++this.serial, css, adopted, adoptedKey });
    }
  }
  dropTarget(target) {
    this.byTarget.delete(target);
    for (const [key, ctx] of this.contexts) if (ctx.target === target) this.contexts.delete(key);
    for (const [key, entry] of this.lossyByContext) if (entry.target === target) this.lossyByContext.delete(key);
  }
  /** The target's current script-made faces as CSS and the serial of that state, or null when its page made none. */
  of(target) { return this.byTarget.get(target) ?? null; }
  clear() { this.contexts.clear(); this.lossyByContext.clear(); this.byTarget.clear(); }
}
