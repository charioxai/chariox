// Preserve offsets while hiding comments, literals, and explicitly test-only items.
export function rustCode(source) {
  let out = source.split(''), i = 0;
  const hide = (start, end) => { for (let j = start; j < end; j++) if (out[j] !== '\n') out[j] = ' ' }
  while (i < source.length) {
    let end
    if (source.startsWith('//', i)) end = source.indexOf('\n', i)
    else if (source.startsWith('/*', i)) {
      let depth = 1, j = i + 2
      while (j < source.length && depth) {
        if (source.startsWith('/*', j)) { depth++; j += 2 }
        else if (source.startsWith('*/', j)) { depth--; j += 2 }
        else j++
      }
      end = j
    } else {
      const raw = source.slice(i).match(/^(?:br|r)(#{0,255})"/)
      if (raw) {
        const close = '"' + raw[1], at = source.indexOf(close, i + raw[0].length)
        end = at < 0 ? source.length : at + close.length
      } else if (source[i] === '"' || (source[i] === "'" && /^'(?:\\.|[^'\\\n])'/.test(source.slice(i)))) {
        const quote = source[i]; let j = i + 1
        while (j < source.length) { if (source[j] === '\\') j += 2; else if (source[j++] === quote) break }
        end = j
      }
    }
    if (end !== undefined) { if (end < 0) end = source.length; hide(i, end); i = end }
    else i++
  }
  return out.join('')
}

// Match test-only Rust attributes in raw source (while validating that the attribute starts in real code, not a comment/string):
// #[test], #[tokio::test(...)], #[cfg(test)], #[cfg(all(test, ...))], #[cfg(feature = "test-support")],
// #[cfg(any(test, feature = "test-support"))], #[cfg(all(any(test, feature = "test-support"), ...))].
const TEST_ONLY_CFG = /^#\[\s*(?:test|(?:tokio::)?test(?:\([^\]]*\))?|cfg\(\s*(?:test|feature\s*=\s*"test-support"|any\(\s*(?:test\s*,\s*feature\s*=\s*"test-support"|feature\s*=\s*"test-support"\s*,\s*test)\s*\)|all\(\s*(?:test|feature\s*=\s*"test-support"|any\(\s*(?:test\s*,\s*feature\s*=\s*"test-support"|feature\s*=\s*"test-support"\s*,\s*test)\s*\))(?=[,\s)])[^\]]*)\s*\))\s*\]/

export function isTestOnlyAttribute(source, code, index) {
  if (code[index] !== '#') return null
  const match = TEST_ONLY_CFG.exec(source.slice(index))
  return match ? match[0].length : null
}

export function productionSource(source, path = '') {
  if (/(?:^|\/)(?:tests?|test_support)(?:[\/. _]|$)|(?:_tests|_test_support)(?:\.rs$|\/)/.test(path)) return source.replace(/[^\n]/g, ' ')
  const code = rustCode(source), out = code.split('')
  for (let i = 0; i < code.length; i++) {
    const len = isTestOnlyAttribute(source, code, i)
    if (!len) continue
    let at = i + len
    // Skip any other attributes before the item.
    while (/\s/.test(code[at] ?? '') && at < code.length) at++
    while (code.startsWith('#[', at)) { at = code.indexOf(']', at) + 1; while (/\s/.test(code[at] ?? '') && at < code.length) at++ }
    let depth = 0, end = at
    for (; end < code.length; end++) {
      if (code[end] === '{') depth++
      if (code[end] === '}' && --depth === 0) { end++; break }
      if (code[end] === ';' && depth === 0) { end++; break }
    }
    for (let j = i; j < end; j++) if (out[j] !== '\n') out[j] = ' '
    i = Math.max(i, end - 1)
  }
  return out.join('')
}
