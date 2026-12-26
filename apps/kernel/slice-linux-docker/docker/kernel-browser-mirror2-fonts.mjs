// MP-08/MP-10/MP-11: positive native font availability, scoped to a document.
// A failed, unused fallback is not a required font. Unknown/oversized state
// remains pending rather than certifying an incomplete requirement list.
export function nativeFontRequirements(document, descriptor, hash, only = null) {
  if (document.fonts.status !== 'loaded' || document.fonts.size > 4096) return null;
  const required = new Set();
  for (const font of document.fonts) {
    if (font.status !== 'loaded') continue;
    if (only && !only.has(font)) continue;
    const value = descriptor(font);
    if (value.length > 4096) return null;
    required.add(hash(value));
    if (required.size > 128) return null;
  }
  return [...required].sort();
}

// MP-08/MP-10/MP-11: families a document's font stacks name that the native machine does not have. The viewer shadows
// them, so its stack falls through exactly where the native one did instead of landing on a family only it installed.
// `installed` memoizes the per-machine answer. Self-contained: it is injected into the isolated world as source.
export function nativeAbsentFonts(root, installed) {
  const view = root.defaultView;
  if (!view || typeof view.getComputedStyle !== 'function' || root.fonts.size > 4096) return [];
  const generic = new Set(['serif', 'sans-serif', 'monospace', 'cursive', 'fantasy', 'system-ui', 'ui-serif', 'ui-sans-serif', 'ui-monospace', 'ui-rounded', 'math', 'emoji', 'fangsong', '-webkit-body', 'inherit', 'initial', 'unset']);
  // Elements that draw no text of their own: their style read is the scan's cost.
  const skip = new Set(['head', 'meta', 'link', 'style', 'script', 'noscript', 'template', 'title', 'base', 'param', 'source', 'track', 'br', 'hr', 'wbr', 'path', 'circle', 'ellipse', 'rect', 'line', 'polyline', 'polygon', 'defs', 'clippath', 'lineargradient', 'radialgradient', 'stop', 'use', 'g', 'mask', 'symbol', 'marker', 'pattern', 'filter']);
  const faces = new Set();
  // A face that failed to load draws nothing: its family counts only if the machine has it.
  for (const font of root.fonts) {
    if (font.status === 'error') continue;
    faces.add(font.family.replace(/^(['"])(.*)\1$/, '$2').trim().toLowerCase());
  }
  const stacks = new Set(), deadline = performance.now() + 30, roots = [root];
  let read = 0, scanned = 0;
  scan: for (let r = 0; r < roots.length; r++) {
    const scope = roots[r];
    const all = typeof scope.getElementsByTagName === 'function' ? scope.getElementsByTagName('*') : typeof scope.querySelectorAll === 'function' ? scope.querySelectorAll('*') : [];
    for (const el of all) {
      if (read >= 4000 || scanned >= 16000 || stacks.size >= 256) break scan;
      if ((scanned++ & 63) === 63 && performance.now() > deadline) break scan;
      if (el.shadowRoot && roots.length < 256) roots.push(el.shadowRoot);
      if (skip.has(el.localName?.toLowerCase())) continue;
      read++;
      stacks.add(view.getComputedStyle(el).fontFamily);
    }
  }
  let context = null, contextReady = false, mono = '', serif = '';
  // The height tells a font without Latin letters (Noto Sans Myanmar): those are drawn, and measured, in the next font of the stack.
  const look = family => { context.font = `64px ${family}`; const text = context.measureText('mmmmmmmmmmlliWi@#'); return [text.width, text.fontBoundingBoxAscent, text.fontBoundingBoxDescent].join(); };
  const present = name => {
    if (!installed.has(name)) {
      if (!contextReady) {
        contextReady = true;
        context = root.createElement('canvas').getContext('2d');
        if (context) { mono = look('monospace'); serif = look('serif'); }
      }
      const quoted = JSON.stringify(name);
      installed.set(name, !context || look(`${quoted}, monospace`) !== mono || look(`${quoted}, serif`) !== serif);
    }
    return installed.get(name);
  };
  const absent = new Set();
  for (const stack of stacks) {
    for (const [, dbl, sgl, bare] of stack.matchAll(/"((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)'|([^,\s][^,]*)/g)) {
      const name = (dbl ?? sgl ?? bare).trim().toLowerCase();
      if (!/^[^\x00-\x1f"'\\{}<>;`]{1,128}$/.test(name) || generic.has(name) || faces.has(name) || absent.has(name)) continue;
      if (!present(name)) absent.add(name);
      if (absent.size >= 64) return [...absent].sort();
    }
  }
  return [...absent].sort();
}
