// browserfidelity r19 F5: faces a page makes by script (new FontFace + document.fonts.add, as tldraw does) have no stylesheet
// rule, so the mirror had nothing to carry and the viewer drew their text in a fallback font. This main-world script records
// each script-made face in the document's own FontFaceSet and reports the current list through a CDP binding
// (browser-page-fonts.mjs). Like the permission shim (browser-page-permission-shim.mjs) it keeps Chromium's shapes: the
// same prototype objects, names, lengths and property flags, and native source text. Self-contained: injected as source.
export function installScriptFontRecorder(bindingName) {
  const binding = globalThis[bindingName];
  if (typeof binding !== 'function' || typeof globalThis.FontFace !== 'function' || !globalThis.document?.fonts) return;
  // The binding was only needed to capture the function; no page script can find it by name.
  delete globalThis[bindingName];
  const NativeFontFace = globalThis.FontFace, fontSet = Object.getPrototypeOf(document.fonts);
  // A page may replace these later; the recorder keeps the ones it started with.
  const stringify = JSON.stringify, encode = globalThis.btoa, fromCharCode = String.fromCharCode, later = globalThis.queueMicrotask, forEach = fontSet.forEach, toStringValue = String;
  const NativeMap = globalThis.Map, NativeWeakMap = globalThis.WeakMap;
  const mapGet = NativeMap.prototype.get, mapSet = NativeMap.prototype.set, mapDelete = NativeMap.prototype.delete, mapEntries = NativeMap.prototype.entries;
  const wmGet = NativeWeakMap.prototype.get, wmSet = NativeWeakMap.prototype.set, wmDelete = NativeWeakMap.prototype.delete;
  const nativeSource = new WeakMap();
  const define = (target, key, change) => {
    const descriptor = Object.getOwnPropertyDescriptor(target, key);
    if (!descriptor) return;
    change(descriptor);
    Object.defineProperty(target, key, descriptor);
  };
  const toString = Function.prototype.toString;
  const patchedToString = new Proxy(toString, {apply: (target, self, args) => nativeSource.get(self) ?? Reflect.apply(target, self, args)});
  nativeSource.set(patchedToString, 'function toString() { [native code] }');
  define(Function.prototype, 'toString', descriptor => { descriptor.value = patchedToString; });

  // Source of each face made here: a CSS src value (string) or its bytes (base64), read once at construction. Faces made in
  // another document (another frame) are not in this document's set and are never reported here.
  const sources = new WeakMap();
  const base64 = bytes => { let binary = ''; for (let i = 0; i < bytes.length; i += 32768) binary += fromCharCode(...bytes.subarray(i, i + 32768)); return encode(binary); };
  const MAX_BYTES = 3 * 1024 * 1024, MAX_SRC = 4 * 1024 * 1024; // a src string may be a data: URL of a font as large
  const sourceOf = value => {
    if (typeof value === 'string') return value.length <= MAX_SRC ? { src: value, base: document.baseURI } : null;
    const view = value instanceof ArrayBuffer ? new Uint8Array(value) : ArrayBuffer.isView(value) ? new Uint8Array(value.buffer, value.byteOffset, value.byteLength) : null;
    if (view) return view.byteLength <= MAX_BYTES ? { data: base64(view) } : null;
    if (value != null) {
      const text = toStringValue(value);
      return text.length <= MAX_SRC ? { src: text, base: document.baseURI } : null;
    }
    return null;
  };
  const RecordedFontFace = new Proxy(NativeFontFace, {
    construct(target, args, newTarget) {
      const face = Reflect.construct(target, args, newTarget === RecordedFontFace ? target : newTarget);
      try { const source = args.length >= 2 ? sourceOf(args[1]) : null; if (source) sources.set(face, source); } catch {}
      return face;
    },
  });
  nativeSource.set(RecordedFontFace, 'function FontFace() { [native code] }');
  define(globalThis, 'FontFace', descriptor => { descriptor.value = RecordedFontFace; });
  define(NativeFontFace.prototype, 'constructor', descriptor => { descriptor.value = RecordedFontFace; });

  // Registered CSS custom properties (CSS.registerProperty) have no stylesheet rule either, so record each valid call
  // alongside script-made faces and ship them together as @property rules in the document's adopted sheet.
  const properties = [];
  const MAX_PROPERTIES = 512;

  // Constructed CSSStyleSheets whose CSSOM serialization drops var() shorthands (e.g. `background: var(--bg);
  // background-size: cover;` -> `background-image: ; ...`): record their intact source keyed by lossy CSSOM text.
  const LOSSY = /[;{]\s*(?!--)[a-z][a-z-]*:\s*;/;
  const VAR_REF = /\b(?:var|env)\s*\(/i;
  const MAX_LOSSY_SHEETS = 64, MAX_LOSSY_SHEET_BYTES = 512 * 1024, MAX_LOSSY_TOTAL_BYTES = 2 * 1024 * 1024;
  const lossyMap = new NativeMap(), lossyCounts = new NativeMap(), sheetLossy = new NativeWeakMap(), ruleSources = new NativeWeakMap(), sheetGen = new NativeWeakMap();
  let lossyTotalBytes = 0;

  // The current list after each change of the set, property registry, or lossy constructed sheets, once per task.
  let queued = false;
  const report = () => {
    if (queued) return; queued = true;
    later(() => {
      queued = false;
      const faces = [];
      Reflect.apply(forEach, document.fonts, [face => {
        const source = sources.get(face); if (!source) return;
        faces[faces.length] = ({ ...source, family: face.family, style: face.style, weight: face.weight, stretch: face.stretch, unicodeRange: face.unicodeRange, variant: face.variant, featureSettings: face.featureSettings, variationSettings: face.variationSettings, display: face.display, ascentOverride: face.ascentOverride, descentOverride: face.descentOverride, lineGapOverride: face.lineGapOverride, sizeAdjust: face.sizeAdjust });
      }]);
      let lossySheets = null;
      if (lossyMap.size > 0) {
        lossySheets = [];
        for (const entry of Reflect.apply(mapEntries, lossyMap, [])) lossySheets[lossySheets.length] = entry;
      }
      const payload = properties.length || lossySheets
        ? { faces, ...(properties.length ? { properties } : {}), ...(lossySheets ? { lossySheets } : {}) }
        : faces;
      try { binding(stringify(payload)); } catch {}
    });
  };
  // A face already in the set can change its descriptors later with no set operation (#1617 review): a set on a script-made
  // face in the document's set reports the list again. The setters keep Chromium's shapes ('set family', length 1).
  const has = fontSet.has;
  for (const key of ['family', 'style', 'weight', 'width', 'stretch', 'unicodeRange', 'variant', 'featureSettings', 'variationSettings', 'display', 'ascentOverride', 'descentOverride', 'lineGapOverride', 'sizeAdjust']) {
    const original = Object.getOwnPropertyDescriptor(NativeFontFace.prototype, key)?.set;
    if (typeof original !== 'function') continue;
    const wrapped = Object.getOwnPropertyDescriptor({ set [key](value) { Reflect.apply(original, this, [value]); if (sources.has(this) && Reflect.apply(has, document.fonts, [this])) report(); } }, key).set;
    nativeSource.set(wrapped, `function set ${key}() { [native code] }`);
    define(NativeFontFace.prototype, key, descriptor => { descriptor.set = wrapped; });
  }
  const asMethod = (name, impl) => ({[name](...args) { return Reflect.apply(impl, this, args); }})[name];
  for (const key of ['add', 'delete', 'clear']) {
    const original = fontSet[key];
    if (typeof original !== 'function') continue;
    const wrapped = asMethod(key, function (...args) { const result = Reflect.apply(original, this, args); if (this === document.fonts && (key !== 'add' || sources.has(args[0]))) report(); return result; });
    Object.defineProperty(wrapped, 'length', { value: original.length, configurable: true });
    nativeSource.set(wrapped, `function ${key}() { [native code] }`);
    define(fontSet, key, descriptor => { descriptor.value = wrapped; });
  }
  const cssObj = globalThis.CSS, nativeRegisterProperty = cssObj?.registerProperty;
  if (typeof nativeRegisterProperty === 'function') {
    const wrappedRegisterProperty = asMethod('registerProperty', function (...args) {
      const result = Reflect.apply(nativeRegisterProperty, this, args);
      try {
        const def = args[0];
        if (def && typeof def === 'object' && properties.length < MAX_PROPERTIES) {
          const entry = {
            name: typeof def.name === 'string' ? def.name : toStringValue(def.name ?? ''),
            syntax: def.syntax === undefined ? '*' : toStringValue(def.syntax),
            inherits: !!def.inherits,
          };
          if (def.initialValue !== undefined) entry.initialValue = toStringValue(def.initialValue);
          properties[properties.length] = entry;
          report();
        }
      } catch {}
      return result;
    });
    Object.defineProperty(wrappedRegisterProperty, 'length', { value: nativeRegisterProperty.length, configurable: true });
    nativeSource.set(wrappedRegisterProperty, 'function registerProperty() { [native code] }');
    define(cssObj, 'registerProperty', descriptor => { descriptor.value = wrappedRegisterProperty; });
  }
  const NativeSheet = globalThis.CSSStyleSheet;
  const sheetProto = NativeSheet?.prototype;
  const nativeReplaceSync = sheetProto?.replaceSync, nativeReplace = sheetProto?.replace;
  const nativeInsertRule = sheetProto?.insertRule, nativeDeleteRule = sheetProto?.deleteRule;
  const cssRulesGet = sheetProto ? Object.getOwnPropertyDescriptor(sheetProto, 'cssRules')?.get : null;
  const ownerNodeGet = globalThis.StyleSheet?.prototype ? Object.getOwnPropertyDescriptor(globalThis.StyleSheet.prototype, 'ownerNode')?.get : null;
  const cssTextGet = globalThis.CSSRule?.prototype ? Object.getOwnPropertyDescriptor(globalThis.CSSRule.prototype, 'cssText')?.get : null;
  if (typeof NativeSheet === 'function' && typeof nativeReplaceSync === 'function' && typeof cssRulesGet === 'function' && typeof cssTextGet === 'function') {
    const isConstructed = sheet => typeof ownerNodeGet !== 'function' || Reflect.apply(ownerNodeGet, sheet, []) === null;
    const balancedCss = text => {
      let quote = '', depth = 0, inComment = false;
      for (let i = 0; i < text.length; i++) {
        const c = text[i];
        if (inComment) { if (c === '*' && text[i + 1] === '/') { inComment = false; i++; } continue; }
        if (quote) { if (c === '\\') i++; else if (c === quote) quote = ''; continue; }
        if (c === '\\') { i++; continue; }
        if (c === '"' || c === "'") { quote = c; continue; }
        if (c === '/' && text[i + 1] === '*') { inComment = true; i++; continue; }
        if (c === '{') depth++;
        else if (c === '}') { if (--depth < 0) return false; }
      }
      return !quote && !inComment && depth === 0;
    };
    const scanCss = (text, visit) => {
      let quote = '';
      for (let i = 0; i < text.length; i++) {
        const c = text[i];
        if (quote) { if (c === '\\') i++; else if (c === quote) quote = ''; }
        else if (c === '\\') i++;
        else if (c === '"' || c === "'") quote = c;
        else if (c === '/' && text[i + 1] === '*') { i = text.indexOf('*/', i + 2); if (i < 0) break; i++; }
        else if (visit(c, i)) return i;
      }
      return -1;
    };
    const stripComments = text => {
      let out = '', quote = '';
      for (let i = 0; i < text.length; i++) {
        const c = text[i];
        if (quote) { out += c; if (c === '\\' && i + 1 < text.length) out += text[++i]; else if (c === quote) quote = ''; }
        else if (c === '\\' && i + 1 < text.length) { out += c + text[++i]; }
        else if (c === '"' || c === "'") { quote = c; out += c; }
        else if (c === '/' && text[i + 1] === '*') { const end = text.indexOf('*/', i + 2); if (end < 0) break; out += ' '; i = end + 1; }
        else out += c;
      }
      return out;
    };
    const GROUPING_AT = /^\s*@(?:media|supports|layer|container|starting-style)\b/i;
    const splitChunks = text => {
      const out = []; let depth = 0, start = 0;
      scanCss(text, (c, i) => {
        if (c === '{') depth++;
        else if (c === '}') {
          if (depth > 0) { if (--depth === 0) { out[out.length] = text.slice(start, i + 1); start = i + 1; } }
          else { out[out.length] = text.slice(start, i + 1); start = i + 1; }
        } else if (c === ';' && depth === 0) { out[out.length] = text.slice(start, i + 1); start = i + 1; }
      });
      if (text.slice(start).trim()) out[out.length] = text.slice(start);
      return out;
    };
    const parseChunk = text => {
      const tmp = new NativeSheet();
      Reflect.apply(nativeReplaceSync, tmp, [text]);
      const list = Reflect.apply(cssRulesGet, tmp, []);
      let out = '';
      for (let i = 0; i < list.length; i++) out += Reflect.apply(cssTextGet, list[i], []) + '\n';
      return { count: list.length, text: out };
    };
    const serializeInner = text => {
      const parsed = parseChunk(text);
      if (parsed.count === 0) return text;
      if (!LOSSY.test(parsed.text)) return parsed.text;
      let result = '';
      for (const chunk of splitChunks(text)) {
        const one = parseChunk(chunk);
        if (one.count === 0) { result += chunk; continue; }
        if (!LOSSY.test(one.text)) { result += one.text; continue; }
        const stripped = stripComments(chunk);
        const open = scanCss(stripped, c => c === '{'), close = stripped.lastIndexOf('}');
        result += GROUPING_AT.test(stripped) && open >= 0 && close > open
          ? stripped.slice(0, open + 1) + serializeInner(stripped.slice(open + 1, close)) + '}\n'
          : stripped + '\n';
      }
      return result;
    };
    const releaseLossy = prev => {
      const count = (Reflect.apply(mapGet, lossyCounts, [prev.dumped]) ?? 1) - 1;
      if (count > 0) Reflect.apply(mapSet, lossyCounts, [prev.dumped, count]);
      else {
        Reflect.apply(mapDelete, lossyCounts, [prev.dumped]);
        const cur = Reflect.apply(mapGet, lossyMap, [prev.dumped]);
        if (cur !== undefined) {
          Reflect.apply(mapDelete, lossyMap, [prev.dumped]);
          lossyTotalBytes = Math.max(0, lossyTotalBytes - prev.dumped.length - cur.length);
        }
      }
    };
    const syncSheet = sheet => {
      const list = Reflect.apply(cssRulesGet, sheet, []);
      let dumped = '', clean = '', hasOverride = false;
      for (let i = 0; i < list.length; i++) {
        const rule = list[i], css = Reflect.apply(cssTextGet, rule, []);
        dumped += css + '\n';
        const src = Reflect.apply(wmGet, ruleSources, [rule]);
        if (src !== undefined && LOSSY.test(css)) { clean += src + '\n'; hasOverride = true; }
        else clean += css + '\n';
      }
      const prev = Reflect.apply(wmGet, sheetLossy, [sheet]);
      if (!hasOverride || dumped.length > MAX_LOSSY_SHEET_BYTES || clean.length > MAX_LOSSY_SHEET_BYTES || LOSSY.test(clean)) {
        if (prev) { releaseLossy(prev); Reflect.apply(wmDelete, sheetLossy, [sheet]); report(); }
        return;
      }
      if (prev && prev.dumped === dumped && prev.clean === clean) return;
      if (prev) releaseLossy(prev);
      const existing = Reflect.apply(mapGet, lossyMap, [dumped]);
      const addedBytes = existing === undefined ? dumped.length + clean.length : clean.length - existing.length;
      if ((existing !== undefined || lossyMap.size < MAX_LOSSY_SHEETS) && lossyTotalBytes + addedBytes <= MAX_LOSSY_TOTAL_BYTES) {
        Reflect.apply(mapSet, lossyMap, [dumped, clean]);
        Reflect.apply(mapSet, lossyCounts, [dumped, (Reflect.apply(mapGet, lossyCounts, [dumped]) ?? 0) + 1]);
        lossyTotalBytes = Math.max(0, lossyTotalBytes + addedBytes);
        Reflect.apply(wmSet, sheetLossy, [sheet, { dumped, clean }]);
        report();
      } else if (prev) {
        Reflect.apply(wmDelete, sheetLossy, [sheet]);
        report();
      }
    };
    const recordReplaced = (sheet, rawArg) => {
      const raw = typeof rawArg === 'string' ? rawArg : toStringValue(rawArg ?? '');
      if (raw.length > MAX_LOSSY_SHEET_BYTES || !VAR_REF.test(raw)) {
        if (Reflect.apply(wmGet, sheetLossy, [sheet])) syncSheet(sheet);
        return;
      }
      const list = Reflect.apply(cssRulesGet, sheet, []);
      let hasLossy = false;
      for (let i = 0; i < list.length; i++) {
        if (LOSSY.test(Reflect.apply(cssTextGet, list[i], []))) { hasLossy = true; break; }
      }
      if (!hasLossy) {
        if (Reflect.apply(wmGet, sheetLossy, [sheet])) syncSheet(sheet);
        return;
      }
      let ruleIndex = 0;
      for (const chunk of splitChunks(raw)) {
        const parsed = parseChunk(chunk);
        if (parsed.count === 0) continue;
        if (parsed.count === 1 && ruleIndex < list.length && LOSSY.test(parsed.text)
            && Reflect.apply(cssTextGet, list[ruleIndex], []) + '\n' === parsed.text) {
          const stripped = stripComments(chunk);
          const open = scanCss(stripped, c => c === '{'), close = stripped.lastIndexOf('}');
          const cleanChunk = GROUPING_AT.test(stripped) && open >= 0 && close > open
            ? stripped.slice(0, open + 1) + serializeInner(stripped.slice(open + 1, close)) + '}'
            : stripped.trim();
          if (!LOSSY.test(cleanChunk) && balancedCss(cleanChunk) && parseChunk(cleanChunk).count === 1) {
            Reflect.apply(wmSet, ruleSources, [list[ruleIndex], cleanChunk]);
          }
        }
        ruleIndex += parsed.count;
      }
      syncSheet(sheet);
    };
    const bumpGen = sheet => {
      const next = (Reflect.apply(wmGet, sheetGen, [sheet]) ?? 0) + 1;
      Reflect.apply(wmSet, sheetGen, [sheet, next]);
      return next;
    };
    const wrappedReplaceSync = asMethod('replaceSync', function (...args) {
      bumpGen(this);
      const result = Reflect.apply(nativeReplaceSync, this, args);
      try { recordReplaced(this, args[0]); } catch {}
      return result;
    });
    Object.defineProperty(wrappedReplaceSync, 'length', { value: nativeReplaceSync.length, configurable: true });
    nativeSource.set(wrappedReplaceSync, 'function replaceSync() { [native code] }');
    define(sheetProto, 'replaceSync', descriptor => { descriptor.value = wrappedReplaceSync; });
    if (typeof nativeReplace === 'function') {
      const wrappedReplace = asMethod('replace', function (...args) {
        const gen = bumpGen(this), self = this, rawArg = args[0];
        const promise = Reflect.apply(nativeReplace, this, args);
        if (promise && typeof promise.then === 'function') {
          promise.then(resolved => {
            try {
              const target = resolved ?? self;
              if (Reflect.apply(wmGet, sheetGen, [target]) === gen) recordReplaced(target, rawArg);
            } catch {}
          }, () => {});
        }
        return promise;
      });
      Object.defineProperty(wrappedReplace, 'length', { value: nativeReplace.length, configurable: true });
      nativeSource.set(wrappedReplace, 'function replace() { [native code] }');
      define(sheetProto, 'replace', descriptor => { descriptor.value = wrappedReplace; });
    }
    if (typeof nativeInsertRule === 'function') {
      const wrappedInsertRule = asMethod('insertRule', function (...args) {
        if (!isConstructed(this)) return Reflect.apply(nativeInsertRule, this, args);
        bumpGen(this);
        const idx = Reflect.apply(nativeInsertRule, this, args);
        try {
          const raw = typeof args[0] === 'string' ? args[0] : toStringValue(args[0] ?? '');
          const list = Reflect.apply(cssRulesGet, this, []);
          const rule = list?.[idx];
          let addedLossy = false;
          if (rule && raw.length <= MAX_LOSSY_SHEET_BYTES && VAR_REF.test(raw) && !LOSSY.test(raw) && balancedCss(raw.trim())) {
            const css = Reflect.apply(cssTextGet, rule, []);
            if (LOSSY.test(css)) { Reflect.apply(wmSet, ruleSources, [rule, raw.trim()]); addedLossy = true; }
          }
          if (addedLossy || Reflect.apply(wmGet, sheetLossy, [this])) syncSheet(this);
        } catch {}
        return idx;
      });
      Object.defineProperty(wrappedInsertRule, 'length', { value: nativeInsertRule.length, configurable: true });
      nativeSource.set(wrappedInsertRule, 'function insertRule() { [native code] }');
      define(sheetProto, 'insertRule', descriptor => { descriptor.value = wrappedInsertRule; });
    }
    if (typeof nativeDeleteRule === 'function') {
      const wrappedDeleteRule = asMethod('deleteRule', function (...args) {
        if (!isConstructed(this)) return Reflect.apply(nativeDeleteRule, this, args);
        bumpGen(this);
        const result = Reflect.apply(nativeDeleteRule, this, args);
        try { if (Reflect.apply(wmGet, sheetLossy, [this])) syncSheet(this); } catch {}
        return result;
      });
      Object.defineProperty(wrappedDeleteRule, 'length', { value: nativeDeleteRule.length, configurable: true });
      nativeSource.set(wrappedDeleteRule, 'function deleteRule() { [native code] }');
      define(sheetProto, 'deleteRule', descriptor => { descriptor.value = wrappedDeleteRule; });
    }
  }
}
