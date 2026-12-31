// One provider registry (row 906): the kernel provider table (apps/kernel/base/src/provider/descriptors.rs) is the only
// list of providers. Production code and scripts read the registry instead of hand-writing lists or multi-provider gates.
// A listed file may keep today's count (scripts/checks/no-provider-name-list.allow.json); a new list or gate anywhere is red.
import { isTestOnlyAttribute, rustCode } from '../lib/rust-production-source.mjs'

const PRODUCTION_SOURCE = /^(apps\/kernel\/(?:[^/]+\/)?src|apps\/(?:cli|ui|desktop|server)\/src|apps\/setup|packages\/[^/]+\/src|scripts)\//
const SOURCE_EXT = /\.(rs|ts|tsx|mts|cts|js|jsx|mjs|cjs|py|sh)$/
const EXCLUDED = [
  /^scripts\/checks\//,
  /^apps\/kernel\/(?:base\/)?src\/provider\/(claude|codex|opencode|antigravity)([_/.]|$)/,
  /^apps\/kernel\/(?:base\/)?src\/app\/external_provider_session_discovery\/(claude|codex|opencode|antigravity)\.rs$/,
  /^apps\/kernel\/(?:base\/)?src\/provider\/(descriptors|registry)\.rs$/,
  /^packages\/ui-shell\/src\/terminal-os\/provider-icon-paths\.ts$/,
  /^packages\/ui-shell\/src\/ui\/provider-mark-assets\.ts$/,
  /(\.test\.|\.bun-test\.|\.spec\.|\.browser-test\.|\.test-support\.|\.fixture\.|\/tests?\/|\/__tests__\/|\/fixtures?\/|\/test_support\/|_tests\.rs$|_tests\/|\/tests\.rs$|\/test_support\.rs$|(?:^|\/)test_[^/]+\.py$|_test\.py$)/,
]

const ID_PATTERN = '(?:claude(?:-p|-headless)?|codex|opencode|antigravity)'
const LITERAL = new RegExp(`(['"])(${ID_PATTERN})\\1`, 'g')
const CLUSTER_GAP_LINES = 6

const WRAPPED_ID = `(?:Some\\s*\\(\\s*)?['"]${ID_PATTERN}['"](?:\\s*\\))?`

const TWO_NAME_GATES = [
  /\[[^[\]]{1,200}\]\s*\.(?:includes|contains)\s*\(/g,
  /\bnew\s+Set\s*\(\s*\[[^[\]]{1,200}\]\s*\)/g,
  new RegExp(`${WRAPPED_ID}(?:\\s*\\|\\s*${WRAPPED_ID})+`, 'g'),
  new RegExp(`(?:===?|!==?)\\s*['"]${ID_PATTERN}['"](?:\\s*(?:\\|\\||&&)\\s*\\(?\\s*[A-Za-z0-9_.()\\[\\]]+\\s*(?:===?|!==?)\\s*['"]${ID_PATTERN}['"]\\s*\\)?)+`, 'g'),
]

// Match Rust matches!(...) macro invocations with balanced parentheses so nested calls
// such as matches!(canonical_provider_family(p), Some("codex") | Some("claude")) are scanned completely.
function matchesMacroSpans(code) {
  const spans = []
  for (const match of code.matchAll(/\bmatches!\s*\(/g)) {
    const start = match.index
    let i = start + match[0].length
    let depth = 1
    const limit = Math.min(code.length, start + 400)
    while (i < limit && depth > 0) {
      const c = code[i]
      if (c === '"' || c === "'") {
        let j = i + 1
        while (j < limit) {
          if (code[j] === '\\') j += 2
          else if (code[j] === '\n') break
          else if (code[j++] === c) break
        }
        i = j
        continue
      }
      if (c === '(') depth++
      else if (c === ')') depth--
      i++
    }
    if (depth === 0) spans.push({ index: start, text: code.slice(start, i) })
  }
  return spans
}

const familyOf = id => (id === 'claude-p' || id === 'claude-headless' ? 'claude' : id)
const lineOf = (text, index) => text.slice(0, index).split('\n').length

// Strip #[cfg(test)] / #[test] items and comments from Rust while keeping string literals and line numbers intact.
function stripRustCommentsAndTests(source) {
  const masked = rustCode(source)
  const out = source.split('')
  const hide = (buf, from, to) => { for (let j = from; j < to; j++) if (buf[j] !== '\n') buf[j] = ' ' }
  for (let i = 0; i < masked.length; i++) {
    const len = isTestOnlyAttribute(source, masked, i)
    if (!len) continue
    let at = i + len
    while (/\s/.test(masked[at] ?? '') && at < masked.length) at++
    while (masked.startsWith('#[', at)) {
      at = masked.indexOf(']', at) + 1
      while (/\s/.test(masked[at] ?? '') && at < masked.length) at++
    }
    let depth = 0, end = at
    for (; end < masked.length; end++) {
      if (masked[end] === '{') depth++
      if (masked[end] === '}' && --depth === 0) { end++; break }
      if (masked[end] === ';' && depth === 0) { end++; break }
    }
    hide(out, i, end)
    i = Math.max(i, end - 1)
  }
  const text = out.join('')
  const res = text.split('')
  let i = 0
  while (i < text.length) {
    if (text.startsWith('//', i)) {
      let end = text.indexOf('\n', i)
      if (end < 0) end = text.length
      hide(res, i, end); i = end
    } else if (text.startsWith('/*', i)) {
      let depth = 1, j = i + 2
      while (j < text.length && depth) {
        if (text.startsWith('/*', j)) { depth++; j += 2 }
        else if (text.startsWith('*/', j)) { depth--; j += 2 }
        else j++
      }
      hide(res, i, j); i = j
    } else {
      const raw = text.slice(i).match(/^(?:br|r)(#{0,255})"/)
      if (raw) {
        const close = `"${raw[1]}`, at = text.indexOf(close, i + raw[0].length)
        i = at < 0 ? text.length : at + close.length
      } else if (text[i] === '"') {
        let j = i + 1
        while (j < text.length) { if (text[j] === '\\') j += 2; else if (text[j++] === '"') break }
        i = j
      } else if (text[i] === "'" && /^'(?:\\.|[^'\\\n])'/.test(text.slice(i))) {
        let j = i + 1
        while (j < text.length) { if (text[j] === '\\') j += 2; else if (text[j++] === "'") break }
        i = j
      } else i++
    }
  }
  return res.join('')
}

const REGEX_AFTER_WORD = new Set(['return', 'typeof', 'case', 'throw', 'else', 'do', 'void', 'yield', 'await', 'in', 'of', 'delete', 'new', 'instanceof'])
const CONTROL_WORD = new Set(['if', 'while', 'for', 'with'])
const REGEX_AFTER_PUNCTUATION = new Set('(,=:[!&|?{};+-*%<>~^'.split(''))
const WORD = /[A-Za-z0-9_$]/

// Strip JS/TS comments while keeping string literals, regex literals and line numbers intact.
function stripJsComments(source) {
  const out = source.split('')
  const hide = (from, to) => { for (let j = from; j < to; j++) if (out[j] !== '\n') out[j] = ' ' }
  let i = 0, previous = ''
  const parens = []
  const regexAllowed = () => previous === '' || previous === 'control)' || REGEX_AFTER_WORD.has(previous) || REGEX_AFTER_PUNCTUATION.has(previous)
  while (i < source.length) {
    const c = source[i]
    if (c === '/' && source[i + 1] === '/') {
      let end = source.indexOf('\n', i)
      if (end < 0) end = source.length
      hide(i, end); i = end; continue
    }
    if (c === '/' && source[i + 1] === '*') {
      let end = source.indexOf('*/', i + 2)
      end = end < 0 ? source.length : end + 2
      hide(i, end); i = end; continue
    }
    if (c === '"' || c === "'" || c === '`') {
      let j = i + 1
      while (j < source.length) {
        if (source[j] === '\\') j += 2
        else if (c !== '`' && source[j] === '\n') break
        else if (source[j++] === c) break
      }
      i = j; previous = 'literal'; continue
    }
    if (c === '/' && regexAllowed()) {
      let inClass = false, j = i + 1
      while (j < source.length && source[j] !== '\n') {
        if (source[j] === '\\') { j += 2; continue }
        if (source[j] === '[') inClass = true
        else if (source[j] === ']') inClass = false
        else if (source[j] === '/' && !inClass) break
        j++
      }
      if (source[j] === '/') { i = j + 1; previous = 'literal'; continue }
    }
    if (WORD.test(c)) {
      let j = i + 1
      while (j < source.length && WORD.test(source[j])) j++
      previous = source[i - 1] === '.' ? 'property' : source.slice(i, j)
      i = j; continue
    }
    if (c === '(') parens.push(CONTROL_WORD.has(previous))
    if (c === ')') previous = parens.pop() ? 'control)' : ')'
    else if (!/\s/.test(c)) previous = c
    i++
  }
  return out.join('')
}

function stripHashComments(source) {
  const out = source.split('')
  const hide = (from, to) => { for (let j = from; j < to; j++) if (out[j] !== '\n') out[j] = ' ' }
  let i = 0
  while (i < source.length) {
    const c = source[i]
    if (c === '#') {
      let end = source.indexOf('\n', i)
      if (end < 0) end = source.length
      hide(i, end); i = end
    } else if (c === '"' || c === "'") {
      let j = i + 1
      while (j < source.length) { if (source[j] === '\\') j += 2; else if (source[j++] === c) break }
      i = j
    } else i++
  }
  return out.join('')
}

function strippedSource(file, text) {
  if (file.endsWith('.rs')) return stripRustCommentsAndTests(text)
  if (file.endsWith('.py') || file.endsWith('.sh')) return stripHashComments(text)
  return stripJsComments(text)
}

export default {
  name: 'no-provider-name-list',
  why: 'hand-written provider list or gate from before the provider registry; read the provider registry instead',
  rule: 'One provider registry (row 906): the kernel provider table is the only list of providers; production code and scripts read the registry instead of listing provider ids',
  rootFix: 'read the provider registry (kernel provider table / provider_commands)',
  scan(ctx) {
    const findings = []
    for (const file of ctx.files) {
      if (!PRODUCTION_SOURCE.test(file) || !SOURCE_EXT.test(file) || EXCLUDED.some(re => re.test(file))) continue
      const text = ctx.read(file)
      if (text === null) continue
      const code = strippedSource(file, text)
      const hits = [...code.matchAll(LITERAL)].map(m => ({ family: familyOf(m[2]), index: m.index, line: lineOf(code, m.index) }))
      if (hits.length < 2) continue

      const fileFindings = []
      const covered = new Set()

      // 1. Explicit gates (2+ providers): matches!, [...].includes/contains, new Set([...]), pipe unions, ==/!= gates.
      const gated = new Set()
      const recordGate = (index, text) => {
        const matchHits = [...text.matchAll(LITERAL)].map(m => ({
          family: familyOf(m[2]),
          line: lineOf(code, index + m.index),
        }))
        const families = [...new Set(matchHits.map(h => h.family))].sort()
        const line = lineOf(code, index)
        const endLine = lineOf(code, index + text.length)
        if (
          families.length >= 2 &&
          !covered.has(line) &&
          !gated.has(line) &&
          matchHits.some(h => !covered.has(h.line))
        ) {
          gated.add(line)
          const what = families.length >= 3
            ? `lists ${families.length} providers (${families.join(', ')}) as string literals`
            : `gates on ${families.length} providers (${families.join(', ')}) by name`
          fileFindings.push({ file, line, what })
          for (let l = line; l <= endLine; l++) covered.add(l)
        }
      }
      for (const span of matchesMacroSpans(code)) recordGate(span.index, span.text)
      for (const pattern of TWO_NAME_GATES) {
        for (const match of code.matchAll(pattern)) recordGate(match.index, match[0])
      }

      // 2. Single lines with 3+ distinct uncovered provider ids as string literals.
      const byLine = new Map()
      for (const hit of hits) {
        if (covered.has(hit.line)) continue
        const list = byLine.get(hit.line) ?? []
        list.push(hit)
        byLine.set(hit.line, list)
      }
      for (const [line, lineHits] of byLine) {
        const families = [...new Set(lineHits.map(h => h.family))].sort()
        if (families.length >= 3) {
          fileFindings.push({ file, line, what: `lists ${families.length} providers (${families.join(', ')}) as string literals` })
          covered.add(line)
        }
      }

      // 3. Multi-line lists/switches: consecutive uncovered hits within CLUSTER_GAP_LINES with 3+ distinct providers.
      const remaining = hits.filter(h => !covered.has(h.line))
      let start = 0
      while (start < remaining.length) {
        let end = start
        while (end + 1 < remaining.length && remaining[end + 1].line - remaining[end].line <= CLUSTER_GAP_LINES) {
          let crossesCovered = false
          for (let l = remaining[end].line + 1; l < remaining[end + 1].line; l++) {
            if (covered.has(l)) { crossesCovered = true; break }
          }
          if (crossesCovered) break
          end++
        }
        const slice = remaining.slice(start, end + 1)
        const families = [...new Set(slice.map(h => h.family))].sort()
        if (families.length >= 3) {
          fileFindings.push({ file, line: slice[0].line, what: `lists ${families.length} providers (${families.join(', ')}) as string literals` })
        }
        start = end + 1
      }

      fileFindings.sort((a, b) => a.line - b.line)
      findings.push(...fileFindings)
    }
    return findings
  },
}
