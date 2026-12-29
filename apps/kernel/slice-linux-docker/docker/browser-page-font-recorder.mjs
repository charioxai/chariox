// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// browserfidelity r19 F5: faces a page makes by script (new FontFace + document.fonts.add, as tldraw does) have no stylesheet
// rule, so the mirror had nothing to carry and the viewer drew their text in a fallback font. This main-world script records
// each script-made face in the document's own FontFaceSet and reports the current list through a CDP binding
// (browser-page-fonts.mjs). Like the permission shim (browser-page-permission-shim.mjs) it keeps Chromium's shapes: the
// same prototype objects, names, lengths and property flags, and native source text. Self-contained: injected as source.
export function installScriptFontRecorder(bindingName, lossySlot) {
  const binding = globalThis[bindingName];
  if (typeof binding !== 'function' || typeof globalThis.FontFace !== 'function' || !globalThis.document?.fonts) return;
  // The binding was only needed to capture the function; no page script can find it by name.
  delete globalThis[bindingName];
  const NativeFontFace = globalThis.FontFace, fontSet = Object.getPrototypeOf(document.fonts);
  // A page may replace these later; the recorder keeps the ones it started with.
  const stringify = JSON.stringify, encode = globalThis.btoa, fromCharCode = String.fromCharCode, later = globalThis.queueMicrotask, forEach = fontSet.forEach, toStringValue = String;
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
  // Row 2553: Chrome's CSSOM serializes a var() shorthand partially overridden by a later longhand
  // (e.g. background: var(--bgImg); background-size: cover) as empty longhands. Record each affected
  // sheet's authored source in a WeakMap keyed by CSSStyleSheet identity so Mirror2 can recover it
  // per sheet without collisions when multiple sheets share the same lossy serialization.
  const sheetSources = new WeakMap(), sheetEpoch = new WeakMap();
  let lossyVersion = 0;
  const MAX_LOSSY_TEXT = 256 * 1024, MAX_LOSSY_BYTES = 2 * 1024 * 1024;
  const lossyPattern = /[;{]\s*(?!--)[a-z][a-z-]*:\s*;/;
  const lookupLossySheets = root => {
    const list = root?.adoptedStyleSheets;
    if (!list?.length) return null;
    const items = [];
    let totalBytes = 0;
    for (let i = 0; i < list.length; i++) {
      const rec = sheetSources.get(list[i]);
      if (!rec) continue;
      const added = rec.lossy.length + rec.raw.length;
      if (totalBytes + added > MAX_LOSSY_BYTES) break;
      totalBytes += added;
      items.push([i, rec.lossy, rec.raw]);
    }
    return items.length ? { len: list.length, items } : null;
  };
  if (typeof lossySlot === 'string' && lossySlot) {
    const slot = Symbol.for(lossySlot);
    if (!Object.hasOwn(globalThis, slot)) Object.defineProperty(globalThis, slot, { value: lookupLossySheets });
  }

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
      const payload = properties.length || lossyVersion
        ? { faces, ...(properties.length ? { properties } : {}), ...(lossyVersion ? { lossyVersion } : {}) }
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
  const sheetProto = globalThis.CSSStyleSheet?.prototype;
  if (sheetProto) {
    const recordLossySheet = (sheet, raw) => {
      if (!sheet || (typeof sheet !== 'object' && typeof sheet !== 'function')) return;
      const had = sheetSources.has(sheet);
      if (typeof raw !== 'string' || raw.length === 0 || raw.length > MAX_LOSSY_TEXT || !raw.includes('var(') || lossyPattern.test(raw)) {
        if (had) { sheetSources.delete(sheet); lossyVersion++; report(); }
        return;
      }
      const rules = sheet.cssRules;
      if (!rules) {
        if (had) { sheetSources.delete(sheet); lossyVersion++; report(); }
        return;
      }
      let serialized = '';
      for (let i = 0; i < rules.length; i++) serialized += rules[i].cssText + '\n';
      if (!lossyPattern.test(serialized)) {
        if (had) { sheetSources.delete(sheet); lossyVersion++; report(); }
        return;
      }
      const prev = sheetSources.get(sheet);
      if (prev && prev.lossy === serialized && prev.raw === raw) return;
      sheetSources.set(sheet, { lossy: serialized, raw });
      lossyVersion++;
      report();
    };
    const nativeReplaceSync = sheetProto.replaceSync;
    if (typeof nativeReplaceSync === 'function') {
      const wrappedReplaceSync = asMethod('replaceSync', function (...args) {
        const result = Reflect.apply(nativeReplaceSync, this, args);
        try {
          sheetEpoch.set(this, (sheetEpoch.get(this) ?? 0) + 1);
          const raw = typeof args[0] === 'string' ? args[0] : args[0] != null ? toStringValue(args[0]) : '';
          recordLossySheet(this, raw);
        } catch {}
        return result;
      });
      Object.defineProperty(wrappedReplaceSync, 'length', { value: nativeReplaceSync.length, configurable: true });
      nativeSource.set(wrappedReplaceSync, 'function replaceSync() { [native code] }');
      define(sheetProto, 'replaceSync', descriptor => { descriptor.value = wrappedReplaceSync; });
    }
    const nativeReplace = sheetProto.replace;
    if (typeof nativeReplace === 'function') {
      const wrappedReplace = asMethod('replace', function (...args) {
        const seq = (sheetEpoch.get(this) ?? 0) + 1;
        try { sheetEpoch.set(this, seq); } catch {}
        const promise = Reflect.apply(nativeReplace, this, args);
        try {
          const raw = typeof args[0] === 'string' ? args[0] : args[0] != null ? toStringValue(args[0]) : '';
          if (typeof promise?.then === 'function' && (raw.includes('var(') || sheetSources.has(this))) {
            promise.then(sheet => {
              try {
                const target = sheet ?? this;
                if (sheetEpoch.get(target) !== seq) return;
                recordLossySheet(target, raw);
              } catch {}
            }, () => {});
          }
        } catch {}
        return promise;
      });
      Object.defineProperty(wrappedReplace, 'length', { value: nativeReplace.length, configurable: true });
      nativeSource.set(wrappedReplace, 'function replace() { [native code] }');
      define(sheetProto, 'replace', descriptor => { descriptor.value = wrappedReplace; });
    }
  }
}
