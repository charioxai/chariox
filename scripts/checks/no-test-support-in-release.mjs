// The Cargo feature "test-support" exposes test helpers from the split kernel's lower half (chariox-kernel-base)
// and workspace crates. It must never be compiled into a released program: not in default (or non-test) features,
// not in a normal or build dependency, and not on a release build command line.
import { posix } from 'node:path'

const NON_DEV_DEP_SECTION = /^(?:workspace\.dependencies|(?:target\.[^.]+\.)?(?:build-)?dependencies)(?:\.|$)/
const RELEASE_PROFILE = /(?:--release\b|--profile(?:=|\s+)(?:['"]?)release\b)/
const CARGO_BUILD_VERB = /\b(?:build|check|install|rustc|run)\b/
const FEATURE_FLAG_TEST_SUPPORT = /(?:--features|-F)(?:=|\s+|['"]\s*,\s*['"])[^;\n&|\])]*\b(?<!\.)test-support\b(?!\.)/
const RELEASE_FILE = /^(?:\.github\/workflows\/release[^/]*\.ya?ml|docker\/.*Dockerfile[^/]*|deploy\/.*|scripts\/(?:.*release.*|build-.*|package-.*|check-kernel-nontest\.sh))$/
const BUILD_SCRIPT = /^(?:\.github\/|docker\/|deploy\/|scripts\/|package\.json$)/
const TEST_OR_DOC = /(?:^scripts\/checks\/|\.test\.|\.spec\.|_test\.py$|\/tests?\/|\.md$)/

function stripTomlComment(line) {
  let quote = null
  for (let i = 0; i < line.length; i++) {
    const ch = line[i]
    if (quote) {
      if (quote === '"' && ch === '\\') { i++; continue }
      if (ch === quote) quote = null
    } else if (ch === '"' || ch === "'") {
      quote = ch
    } else if (ch === '#') {
      return line.slice(0, i)
    }
  }
  return line
}

function scanCargoToml(file, text) {
  const findings = []
  const lines = text.split('\n')
  let section = ''
  let activeKey = null
  let bracketDepth = 0
  let braceDepth = 0

  const hasTestSupportFeature = raw => {
    for (const m of raw.matchAll(/["']([^"']+)["']/g)) {
      const value = m[1]
      if (value === 'test-support' || value.endsWith('/test-support')) return true
    }
    return false
  }

  for (let i = 0; i < lines.length; i++) {
    const lineNo = i + 1
    const clean = stripTomlComment(lines[i]).trim()
    if (!clean) continue
    const header = /^\[\[?\s*([^\]]+?)\s*\]\]?$/.exec(clean)
    if (header && bracketDepth === 0 && braceDepth === 0) {
      section = header[1].trim()
      activeKey = null
      continue
    }

    const assign = /^([A-Za-z0-9_.-]+|"[^"]+")\s*=\s*(.*)$/.exec(clean)
    if (bracketDepth === 0 && braceDepth === 0 && assign) {
      activeKey = assign[1].replace(/^"|"$/g, '')
    }

    if (section === 'features') {
      const target = activeKey ?? ''
      if (target && target !== 'test-support' && hasTestSupportFeature(clean)) {
        const what = target === 'default'
          ? 'enables Cargo feature "test-support" in [features] default'
          : `enables Cargo feature "test-support" from non-test feature "${target}"`
        findings.push({ file, line: lineNo, what })
      }
    } else if (NON_DEV_DEP_SECTION.test(section)) {
      const inFeatures = /\bfeatures\s*=/.test(clean) || (activeKey === 'features' && bracketDepth > 0) || (bracketDepth > 0 || braceDepth > 0)
      if (inFeatures && hasTestSupportFeature(clean)) {
        findings.push({ file, line: lineNo, what: `enables Cargo feature "test-support" in [${section}] (normal dependency, not [dev-dependencies])` })
      }
    }

    for (const ch of clean) {
      if (ch === '[') bracketDepth++
      else if (ch === ']') bracketDepth = Math.max(0, bracketDepth - 1)
      else if (ch === '{') braceDepth++
      else if (ch === '}') braceDepth = Math.max(0, braceDepth - 1)
    }
    if (bracketDepth === 0 && braceDepth === 0) activeKey = null
  }
  return findings
}

function stripLineComment(file, line) {
  if (/\.(?:[cm]?js|tsx?)$/.test(file)) return line.replace(/^\s*\/\/.*$/, '')
  return line.replace(/^\s*#.*$/, '')
}

function logicalLines(file, text) {
  const raw = text.split('\n')
  const out = []
  let start = 0
  let buf = ''
  for (let i = 0; i < raw.length; i++) {
    const stripped = stripLineComment(file, raw[i])
    if (!buf) start = i + 1
    if (/\\\s*$/.test(stripped)) {
      buf += stripped.replace(/\\\s*$/, ' ')
    } else {
      buf += stripped
      if (buf.trim()) out.push({ line: start, text: buf })
      buf = ''
    }
  }
  if (buf.trim()) out.push({ line: start, text: buf })
  return out
}

function scanReleaseBuildLines(file, text) {
  const findings = []
  const seenLines = new Set()
  const add = (line, what) => {
    if (seenLines.has(line)) return
    seenLines.add(line)
    findings.push({ file, line, what })
  }

  for (const { line, text: stmt } of logicalLines(file, text)) {
    const hasCargo = /\b(?:cargo|CARGO_BIN)\b/i.test(stmt) && CARGO_BUILD_VERB.test(stmt)
    if (hasCargo && RELEASE_PROFILE.test(stmt)) {
      if (/--all-features\b/.test(stmt)) {
        add(line, 'release cargo command passes --all-features, which enables "test-support"')
      } else if (FEATURE_FLAG_TEST_SUPPORT.test(stmt)) {
        add(line, 'release cargo command enables Cargo feature "test-support"')
      }
    } else if (RELEASE_FILE.test(file)) {
      if (FEATURE_FLAG_TEST_SUPPORT.test(stmt)) {
        add(line, 'release build configuration enables Cargo feature "test-support"')
      }
    }
  }

  // Catch multi-line argument arrays in JS/TS/Python scripts: ["cargo", "build", "--release", "--features", "test-support"].
  if (/\.(?:[cm]?js|tsx?|py)$/.test(file)) {
    const lines = text.split('\n')
    const joined = lines.map(l => stripLineComment(file, l)).join('\n')
    for (const match of joined.matchAll(/\[[^\]]*\]/g)) {
      const block = match[0]
      if (!RELEASE_PROFILE.test(block) || !CARGO_BUILD_VERB.test(block)) continue
      const line = joined.slice(0, match.index).split('\n').length
      if (/--all-features\b/.test(block)) {
        add(line, 'release cargo command passes --all-features, which enables "test-support"')
      } else if (/(?<!\.)test-support(?!\.)/.test(block)) {
        add(line, 'release cargo command enables Cargo feature "test-support"')
      }
    }
  }
  return findings
}

export default {
  name: 'no-test-support-in-release',
  ratchet: 'diff',
  rule: 'The Cargo feature "test-support" opens test helpers in chariox-kernel-base and must never be enabled in a released program',
  rootFix: 'enable "test-support" only under [dev-dependencies] and never in default/non-test features, normal dependencies, or release build commands',
  scan(ctx) {
    const findings = []
    for (const file of ctx.files) {
      if (file.startsWith('scripts/checks/')) continue
      const text = ctx.read(file)
      if (text === null) continue
      if (posix.basename(file) === 'Cargo.toml') {
        findings.push(...scanCargoToml(file, text))
      } else if (BUILD_SCRIPT.test(file) && !TEST_OR_DOC.test(file)) {
        findings.push(...scanReleaseBuildLines(file, text))
      }
    }
    return findings
  },
}
