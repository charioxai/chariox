// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// pnpm protocol:rehash: after a protocol bump (pnpm protocol:generate), rewrite every pinned snapshot hash the bump changed.
// It runs the tests of every kernel module that pins a SHA-256 literal, replaces each hash literal that no longer matches with the computed one, repeats until
// they pass, then records the protocol pair in fixtures/protocol-hash-pins.json. It refuses to bless a mismatch at an unchanged
// protocol pair: that is a shape change, and a shape change needs the bump first (AGENTS.md "Protocol changes").
// Plain cargo runs underneath, so wrap the whole command like any other cargo job: cargo-slot.sh pnpm protocol:rehash
import { spawnSync } from 'node:child_process'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { HASH_PINS_PATH, parseHashPins } from './lib/protocol-hash-pins.mjs'
import { localProtocolVersion, relayPeerProtocolVersion, repositoryRoot } from './lib/protocol-versions.mjs'
import { rustCode } from './lib/rust-production-source.mjs'
import { closing } from './lib/rust-scan.mjs'

// A URL path is percent-encoded (My%20Projects); the working directory and the file paths below must be the decoded filesystem path.
const root = fileURLToPath(repositoryRoot)
const ROUNDS = 3
// Older toolchains print "assertion `left == right` failed" before the two values; newer ones print the values at once.
const MISMATCH = /panicked at (\S+?):(\d+):\d+:\n(?:assertion `left == right` failed(?:: [^\n]*)?\n)?  left: "([0-9a-f]{64})"\n right: "([0-9a-f]{64})"/g

// Pure: the file text with the one pinned literal replaced, or null when the file does not hold it exactly once.
export function replaceLiteral(text, computed, pinned) {
  return text.split(`"${pinned}"`).length === 2 ? text.replace(`"${pinned}"`, `"${computed}"`) : null
}

export function mismatches(output) {
  return [...output.matchAll(MISMATCH)].map(match => {
    const [, file, line, left, right] = match
    const prefix = output.slice(0, match.index)
    // Under --no-fail-fast each crate prints its own `test result:` footer; keep section lookup inside the current crate.
    const crateStart = prefix.lastIndexOf('\ntest result:')
    const cratePrefix = crateStart >= 0 ? prefix.slice(crateStart) : prefix
    // A large-stack test may panic on a named child thread. Libtest's section
    // identifies the registered test whose failure must remain accounted for.
    const section = [...cratePrefix.matchAll(/^---- ([A-Za-z_]\w*(?:::[A-Za-z_]\w*)+) stdout ----$/gm)].at(-1)
    const thread = prefix.match(/thread '([A-Za-z_]\w*(?:::[A-Za-z_]\w*)+)'(?: \(\d+\))? $/)
    return { file, line: Number(line), left, right, test: section?.[1] ?? thread?.[1] }
  })
}

// The test filter of a module path for a kernel source file: apps/kernel/(base/|state/)src/a/b.rs -> a::b, a/mod.rs -> a.
export function modulePath(file) {
  // Rust registers this sibling file under relay_peer's explicit module alias.
  // Verify the declaration so collection and failure ownership cannot silently
  // authorize the physical filename if that wiring changes.
  if (file === 'apps/kernel/base/src/transport/room_browser_snapshot_wire.rs') {
    const peerFile = file.replace(/room_browser_snapshot_wire\.rs$/, 'relay_peer.rs')
    const source = readFileSync(new URL(peerFile, repositoryRoot), 'utf8')
    const declaration = /#\[\s*path\s*=\s*"room_browser_snapshot_wire\.rs"\s*\]\s*mod\s+snapshot_wire\s*;/g
    const code = rustCode(source)
    const matches = [...source.matchAll(declaration)].filter(match => code[match.index] === '#')
    if (matches.length !== 1) throw new Error(`cannot verify the Rust module declaration for ${file}`)
    return 'transport::relay_peer::snapshot_wire'
  }
  const parts = file.replace(/^apps\/kernel\/(?:(?:base|state)\/)?src\//, '').replace(/\.rs$/, '').split('/')
  if (parts.at(-1) === 'mod') parts.pop()
  return parts.join('::')
}

// Collect exact string-literal offsets of 64-hex SHA-256 digests, skipping comments so a comment never triggers a filter.
function hashLiteralOffsets(source) {
  const literals = []
  let i = 0
  while (i < source.length) {
    if (source.startsWith('//', i)) {
      const nl = source.indexOf('\n', i)
      i = nl < 0 ? source.length : nl + 1
    } else if (source.startsWith('/*', i)) {
      let depth = 1, j = i + 2
      while (j < source.length && depth) {
        if (source.startsWith('/*', j)) { depth++; j += 2 }
        else if (source.startsWith('*/', j)) { depth--; j += 2 }
        else j++
      }
      i = j
    } else {
      const raw = source.slice(i).match(/^(?:br|r)(#{0,255})"/)
      if (raw) {
        const bodyStart = i + raw[0].length, close = '"' + raw[1], at = source.indexOf(close, bodyStart)
        if (at < 0) break
        const value = source.slice(bodyStart, at)
        if (/^[0-9a-f]{64}$/.test(value)) literals.push({ index: i, hash: value })
        i = at + close.length
      } else if (source[i] === '"') {
        const start = i
        let j = i + 1
        while (j < source.length) {
          if (source[j] === '\\') j += 2
          else if (source[j] === '"') break
          else j++
        }
        const value = source.slice(start + 1, j)
        if (/^[0-9a-f]{64}$/.test(value)) literals.push({ index: start, hash: value })
        i = j < source.length ? j + 1 : source.length
      } else if (source[i] === "'" && /^'(?:\\.|[^'\\\n])'/.test(source.slice(i))) {
        i += source[i + 1] === '\\' ? 4 : 3
      } else {
        i++
      }
    }
  }
  return literals
}

function itemAttributePrefix(code, index) {
  let depth = 0, i = index - 1
  for (; i >= 0; i--) {
    const ch = code[i]
    if (ch === ']' || ch === ')') depth++
    else if (ch === '[' || ch === '(') { if (depth > 0) depth--; else break }
    else if (depth === 0 && (ch === ';' || ch === '{' || ch === '}')) break
  }
  return code.slice(i + 1, index)
}

// Narrow parent module files (those declaring external child `mod foo;` or `mod.rs`) to the specific
// hash-bearing test functions / inline test modules inside that file, so libtest prefix matching does
// not pull hundreds of unrelated integration tests from child submodules into `pnpm protocol:rehash`.
export function fileTestFilters(file, source) {
  const mod = modulePath(file)
  const code = rustCode(source)
  const hasChildModules = file.endsWith('/mod.rs') || /\bmod\s+[A-Za-z_]\w*\s*;/.test(code)
  if (!hasChildModules) return [mod]

  const inlineMods = []
  for (const match of code.matchAll(/\bmod\s+([A-Za-z_]\w*)\s*\{/g)) {
    const open = code.indexOf('{', match.index), end = closing(code, open)
    if (open >= 0 && end > open) {
      const prefix = itemAttributePrefix(code, match.index)
      const isCfgTest = /#\[\s*cfg\(\s*(?:test\s*|all\(\s*test\b[^\]]*)\)\s*\]/.test(prefix)
      inlineMods.push({ name: match[1], open, end, isCfgTest })
    }
  }

  const fns = []
  for (const match of code.matchAll(/\bfn\s+([A-Za-z_]\w*)\s*\(/g)) {
    const argsOpen = code.indexOf('(', match.index), argsEnd = closing(code, argsOpen)
    const open = argsEnd >= 0 ? code.indexOf('{', argsEnd + 1) : -1
    const end = open >= 0 ? closing(code, open) : -1
    if (argsEnd < 0 || open < 0 || end <= open || code.slice(argsEnd, open).includes(';')) continue
    const prefix = itemAttributePrefix(code, match.index)
    const isTest = /#\[\s*(?:[A-Za-z_]\w*::)*test\b/.test(prefix)
    const isCfgTest = /#\[\s*cfg\(\s*(?:test\s*|all\(\s*test\b[^\]]*)\)\s*\]/.test(prefix)
    fns.push({ name: match[1], open, end, isTest, isCfgTest })
  }

  const isTestFile = /(?:^|\/)tests?(?:[/.]|$)|_tests\.rs$/.test(file)
  const filters = new Set()
  for (const { index: at, hash } of hashLiteralOffsets(source)) {
    const enclosingMods = inlineMods.filter(m => at > m.open && at < m.end)
    const owner = fns.filter(f => at > f.open && at < f.end).at(-1)
    if (owner?.isTest) {
      filters.add([mod, ...enclosingMods.map(m => m.name), owner.name].join('::'))
    } else if (owner) {
      if (enclosingMods.length > 0) filters.add([mod, ...enclosingMods.map(m => m.name)].join('::'))
      else if (isTestFile || owner.isCfgTest) return [mod]
      else {
        const expected = protocolExpectation(file, source, hash)
        if (expected) filters.add(expected)
      }
    } else if (enclosingMods.some(m => m.isCfgTest)) {
      filters.add([mod, ...enclosingMods.map(m => m.name)].join('::'))
    } else {
      const expected = protocolExpectation(file, source, hash)
      if (expected) filters.add(expected)
      else if (isTestFile) return [mod]
    }
  }
  return [...filters]
}

// Every kernel module that pins a SHA-256 literal: whatever the bump changes, one of these tests pins it. A name filter would miss
// a hash test called xroom_02_owner_lists_pending_cards_with_their_choices.
export function hashModules() {
  const found = spawnSync('git', ['grep', '-lE', '"[0-9a-f]{64}"', '--', 'apps/kernel/src/*.rs', 'apps/kernel/base/src/*.rs', 'apps/kernel/state/src/*.rs'], { cwd: root, encoding: 'utf8' })
  if (found.error) throw found.error
  if (found.status !== 0) throw new Error(`cannot identify pinned modules: ${found.stderr || 'no tracked hash expectations found'}`)
  const filters = new Set()
  for (const file of found.stdout.split('\n').filter(Boolean)) {
    const source = readFileSync(`${root}${file}`, 'utf8')
    for (const filter of fileTestFilters(file, source)) filters.add(filter)
  }
  return [...filters]
}

function runTests(modules) {
  const packages = [
    ...(existsSync(`${root}apps/kernel/base/Cargo.toml`) ? ['-p', 'chariox-kernel-base'] : []),
    ...(existsSync(`${root}apps/kernel/state/Cargo.toml`) ? ['-p', 'chariox-kernel-state'] : []),
    '-p', 'chariox-kernel',
  ]
  // --no-fail-fast runs all kernel crates in one pass so round 1 collects every mismatch and round 2 only confirms.
  const result = spawnSync('cargo', ['test', '-q', '--no-fail-fast', ...packages, '--lib', '--', ...modules], { cwd: root, encoding: 'utf8', maxBuffer: 1 << 28, stdio: ['ignore', 'pipe', 'pipe'] })
  if (result.error) throw result.error
  if (result.status !== 0) {
    process.stdout.write(result.stdout)
    process.stderr.write(result.stderr)
  }
  return { status: result.status, output: `${result.stdout}\n${result.stderr}` }
}

// A split digest test inherits a fixture's version only from a registered
// round-trip test that parses those same bytes and checks their actual local field.
function versionedFixtureCompanion(source, code, fixturePath) {
  for (const fn of code.matchAll(/#\[test\]\s*fn\s+\w+\s*\(/g)) {
    const args = code.indexOf('(', fn.index), argsEnd = closing(code, args)
    const open = code.indexOf('{', argsEnd + 1), end = closing(code, open)
    if (open < 0 || end < 0) continue
    const body = code.slice(open, end)
    if (!/LocalDaemonRequest/.test(body) || !/LocalDaemonResponse/.test(body)
        || !/serde_json::from_value/.test(body) || !/serde_json::to_value/.test(body)) continue
    for (const binding of body.matchAll(/\blet\s+(\w+)\s*=\s*include_bytes!\s*\(/g)) {
      const start = open + binding.index, call = code.indexOf('(', start), close = closing(code, call)
      const path = source.slice(call, close + 1).match(/^\(\s*"([^"\n]+\.json)"\s*,?\s*\)$/)?.[1]
      if (path !== fixturePath) continue
      const parsed = body.match(new RegExp(`\\blet\\s+(\\w+)\\s*:\\s*serde_json::Value\\s*=\\s*serde_json::from_slice\\(\\s*${binding[1]}\\s*\\)`))
      if (!parsed) continue
      for (const assertion of body.matchAll(/\bassert_eq!\s*\(/g)) {
        const call = code.indexOf('(', open + assertion.index), close = closing(code, call)
        const raw = source.slice(call, close + 1)
        if (new RegExp(`^\\(\\s*${parsed[1]}\\[\\s*"local"\\s*\\]\\s*,\\s*(?:crate::local::)?LOCAL_DAEMON_PROTOCOL_VERSION\\s*,?\\s*\\)$`).test(raw)) return true
      }
    }
  }
  return false
}

// A version bump may update a protocol serialization expectation, never an arbitrary
// digest elsewhere in the same module. Inspect the assertion that owns this literal.
export function protocolExpectation(file, source, pinned) {
  const at = source.indexOf(`"${pinned}"`)
  if (at < 0 || source.indexOf(`"${pinned}"`, at + 1) >= 0) return null
  const code = rustCode(source)
  let owner
  for (const fn of code.matchAll(/\bfn\s+([A-Za-z_]\w*)\s*\(/g)) {
    const args = code.indexOf('(', fn.index), argsEnd = closing(code, args)
    const open = code.indexOf('{', argsEnd + 1), end = closing(code, open)
    if (argsEnd >= 0 && open >= 0 && !code.slice(argsEnd, open).includes(';') && at > open && at < end) {
      owner = { name: fn[1], open, end }
    }
  }
  if (!owner) return null
  const body = code.slice(owner.open, owner.end)
  const versioned = text => /\b(?:LOCAL_DAEMON_PROTOCOL_VERSION|RELAY_PEER_PROTOCOL_VERSION)\b/.test(text)
  const versionInOwner = versioned(body)
  for (const call of code.slice(owner.open, owner.end).matchAll(/\b(assert_eq|assert_round_trip|assert_hash)\s*!?\s*\(/g)) {
    const start = owner.open + call.index, open = code.indexOf('(', start), end = closing(code, open)
    if (!(at > open && at < end)) continue
    const assertion = code.slice(start, end)
    if (call[1] !== 'assert_eq') {
      if (versionInOwner && /LocalDaemon(?:Request|Response)/.test(code) && /Sha256::digest/.test(code)) return `${modulePath(file)}::${owner.name}`
      continue
    }
    if (!/Sha256::digest/.test(assertion)) continue
    const serialized = assertion.match(/serde_json::to_(?:vec|string)\(\s*&?\s*([A-Za-z_]\w*)\s*\)/)
    const bytes = assertion.match(/Sha256::digest\(\s*&?\s*([A-Za-z_]\w*)\s*\)/)
    const variable = serialized?.[1] ?? bytes?.[1]
    if (!variable) {
      if (/serde_json::to_(?:vec|string)/.test(assertion) && versioned(assertion)) return `${modulePath(file)}::${owner.name}`
      continue
    }
    const prefix = code.slice(owner.open, start)
    const binding = [...prefix.matchAll(new RegExp(`\\blet\\s+(?:mut\\s+)?${variable}\\s*(?::[^=;]+)?=`, 'g'))].at(-1)
    if (!binding) continue
    const from = owner.open + binding.index, to = code.indexOf(';', from)
    if (to < 0 || to > start) continue
    const initializer = code.slice(from, to)
    if (serialized && versioned(initializer)) return `${modulePath(file)}::${owner.name}`
    const fixture = source.slice(from, to).match(/include_(?:str|bytes)!\s*\(\s*"([^"\n]+\.json)"\s*\)/)?.[1]
    if (fixture && (versionInOwner || versionedFixtureCompanion(source, code, fixture))) return `${modulePath(file)}::${owner.name}`
  }
  return dataflowExpectation(file, source, code, owner, at)
}

// Follow the bytes of the failed assertion, including named digests and fixture
// constants. A version check elsewhere does not authorize an unrelated digest.
function dataflowExpectation(file, source, code, owner, at) {
  const body = code.slice(owner.open, owner.end)
  const versioned = text => /\b(?:LOCAL_DAEMON_PROTOCOL_VERSION|RELAY_PEER_PROTOCOL_VERSION)\b/.test(text)
  const versionInOwner = versioned(body)
  const name = `${modulePath(file)}::${owner.name}`
  const statementEnd = start => {
    for (let i = start; i < owner.end; i++) {
      if ('([{'.includes(code[i])) { const end = closing(code, i); if (end < 0) return -1; i = end }
      else if (code[i] === ';') return i
    }
    return -1
  }
  const binding = (variable, before) => {
    const pattern = new RegExp(`\\b(?:let\\s+(?:mut\\s+)?|const\\s+)${variable}\\s*(?::[^=;]+)?=`, 'g')
    // Only constants may come from module scope; locals are confined to this owner.
    const from = /^[A-Z_][A-Z_0-9]*$/.test(variable) ? 0 : owner.open
    const matches = [...code.slice(from, before).matchAll(pattern)]
    const found = matches.at(-1)
    if (!found) return null
    const start = from + found.index + found[0].length, end = statementEnd(start)
    return end >= 0 && end < before ? { start, declaration: code.slice(from + found.index, start), expression: source.slice(start, end) } : null
  }
  const fixtureIsVersioned = variable => {
    const parsed = [...body.matchAll(new RegExp(`\\blet\\s+(\\w+)\\s*:\\s*serde_json::Value\\s*=\\s*serde_json::from_(?:slice|str)\\(\\s*${variable}\\s*\\)`, 'g'))]
    return parsed.some(match => {
      for (const call of body.matchAll(/\bassert(?:_eq)?!\s*\(/g)) {
        const open = code.indexOf('(', owner.open + call.index), end = closing(code, open)
        const raw = source.slice(open, end + 1)
        if (versioned(code.slice(open, end)) && new RegExp(`\\b${match[1]}\\s*\\[\\s*"(?:local|local_protocol|protocol_version)"\\s*\\]`).test(raw)) return true
      }
      return false
    })
  }
  const wireSource = path => {
    if (!versionInOwner || !/LocalDaemon(?:Request|Response)/.test(body) || !/serde_json::from_value/.test(body)) return false
    const url = new URL(path, new URL(file, repositoryRoot))
    const inKernelSrc = url.href.startsWith(new URL('apps/kernel/src/', repositoryRoot).href)
      || url.href.startsWith(new URL('apps/kernel/base/src/', repositoryRoot).href)
      || url.href.startsWith(new URL('apps/kernel/state/src/', repositoryRoot).href)
    if (!inKernelSrc || !url.pathname.endsWith('.rs')) return false
    let included
    try { included = rustCode(readFileSync(url, 'utf8')) } catch { return false }
    // Merely mentioning a declared type is insufficient: a value of that type
    // must flow into this owner's JSON serialization.
    const types = [...included.matchAll(/\bpub(?:\(crate\))?\s+(?:struct|enum)\s+(\w+)/g)].map(match => match[1])
    const constructed = (expression, type, nested = false) => {
      const text = expression.trim()
      const direct = new RegExp(`^(?:\\w+::)*${type}\\s*([({])`).exec(text)
      if (direct) return closing(text, direct[0].length - 1) === text.length - 1
      // A declared request payload may be directly wrapped in its wire enum.
      const wrapper = /^(?:\w+::)*LocalDaemon(?:Request|Response)::\w+\s*\(/.exec(text)
      if (nested || !wrapper || closing(text, wrapper[0].length - 1) !== text.length - 1) return false
      return constructed(text.slice(wrapper[0].length, -1).replace(/,\s*$/, ''), type, true)
    }
    for (const value of body.matchAll(/\blet\s+(?:mut\s+)?(\w+)\s*(?::[^=;]+)?=/g)) {
      const start = owner.open + value.index, initializer = start + value[0].length, end = statementEnd(initializer)
      if (end < 0) continue
      const declaration = code.slice(start, initializer), expression = code.slice(initializer, end)
      const decoded = type => new RegExp(`:\\s*(?:\\w+::)*${type}\\s*=`).test(declaration)
        && /^\s*serde_json::from_value\s*\(/.test(expression)
      if (!types.some(type => constructed(expression, type) || decoded(type))) continue
      for (const call of code.slice(end, owner.end).matchAll(/serde_json::(?:json!|to_value|to_vec|to_string)\s*\(/g)) {
        const callAt = end + call.index, open = code.indexOf('(', callAt), close = closing(code, open)
        const current = binding(value[1], callAt)
        const reassigned = new RegExp(`\\b${value[1]}\\s*=(?!=)`).test(code.slice(end + 1, callAt))
        if (current?.start !== initializer || reassigned) continue
        if (close > open && new RegExp(`\\b${value[1]}\\b`).test(code.slice(open, close))) return true
      }
    }
    return false
  }
  const input = (expression, before, depth = 0, seen = new Set(), variable, serialized = false) => {
    if (depth > 16) return false
    const clean = rustCode(expression)
    serialized ||= /serde_json::(?:json!|to_value|to_vec|to_string)/.test(clean)
    const include = expression.match(/include_(?:str|bytes)!\s*\(\s*"([^"\n]+)"\s*\)/)
    if (include) {
      if (include[1].endsWith('.rs')) return wireSource(include[1])
      return include[1].endsWith('.json') && variable !== undefined && fixtureIsVersioned(variable)
    }
    if (/serde_json::(?:json!|to_value|to_vec|to_string)/.test(clean) && versioned(clean)) return true
    if (serialized && versionInOwner && /\b(?:LocalDaemonRequest|LocalDaemonResponse|KernelIncomingFrame|KernelOutgoingFrame|RuntimeInteraction)::/.test(clean)) return true
    for (const match of clean.matchAll(/\b[A-Za-z_]\w*\b/g)) {
      const next = binding(match[0], before)
      if (!next) continue
      const key = `${match[0]}:${next.start}`
      if (seen.has(key)) continue
      const visited = new Set(seen); visited.add(key)
      if (serialized && versionInOwner && /(?:LocalDaemonRequest|LocalDaemonResponse|crate::(?:local|session|session_history_page|terminal)::[A-Z]\w*)/.test(next.declaration) && /serde_json::from_value/.test(rustCode(next.expression))) return true
      if (input(next.expression, next.start, depth + 1, visited, match[0], serialized)) return true
    }
    return false
  }
  const digest = (expression, before, depth = 0) => {
    if (depth > 8) return false
    const clean = rustCode(expression), call = /\bSha256::digest\s*\(/.exec(clean)
    if (call) {
      const open = clean.indexOf('(', call.index), end = closing(clean, open)
      return end >= 0 && input(expression.slice(open + 1, end), before)
    }
    const formatted = expression.match(/format!\s*\(\s*"\{(\w+):x\}"/)
    const variable = formatted?.[1] ?? clean.trim().match(/^([A-Za-z_]\w*)$/)?.[1]
    const next = variable && binding(variable, before)
    return next ? digest(next.expression, next.start, depth + 1) : false
  }
  for (const call of body.matchAll(/\bassert_eq!\s*\(/g)) {
    const open = code.indexOf('(', owner.open + call.index), end = closing(code, open)
    if (!(at > open && at < end)) continue
    let comma = open + 1
    for (; comma < end; comma++) {
      if ('([{'.includes(code[comma])) { const close = closing(code, comma); if (close < 0) break; comma = close }
      else if (code[comma] === ',') break
    }
    if (digest(source.slice(open + 1, comma), open)) return name
  }
  // A tuple binds each definition to its own expected hash before a shared loop
  // assertion. Verify both loop variables and the serialized types it exercises.
  for (const loop of body.matchAll(/\bfor\s*\(\s*(\w+)\s*,\s*(\w+)\s*\)\s+in\s*\[/g)) {
    const array = code.indexOf('[', owner.open + loop.index), arrayEnd = closing(code, array)
    if (!(at > array && at < arrayEnd)) continue
    const tupleStart = [...code.slice(array, at).matchAll(/\(/g)].map(match => array + match.index).filter(open => closing(code, open) > at).at(-1)
    if (tupleStart === undefined) continue
    const tupleEnd = closing(code, tupleStart)
    const include = source.slice(tupleStart, tupleEnd).match(/include_str!\s*\(\s*"([^"\n]+\.rs)"\s*\)/)
    if (!include || !wireSource(include[1])) continue
    const open = code.indexOf('{', arrayEnd), end = closing(code, open)
    const loopBody = code.slice(open, end)
    if (new RegExp(`Sha256::digest\\(\\s*${loop[1]}\\.as_bytes\\(\\)\\s*\\)`).test(loopBody)
        && new RegExp(`\\b${loop[2]}\\s*,`).test(loopBody)) return name
  }
  return null
}

// Collect failed test names from every crate's libtest `failures:` summary block
// (under --no-fail-fast, cargo test emits one summary block per failing package).
export function failedTests(output) {
  const failed = []
  for (const section of output.split(/(?:^|\n)failures:\n/).slice(1)) {
    for (const line of section.split('\n')) {
      if (line === '') break
      if (/^    [A-Za-z_]\w*(?:::[A-Za-z_]\w*)*$/.test(line)) failed.push(line.trim())
    }
  }
  return failed
}

function main() {
  let pins
  try { pins = parseHashPins(readFileSync(new URL(HASH_PINS_PATH, repositoryRoot), 'utf8')) } catch (failure) {
    console.error(`protocol:rehash: ${HASH_PINS_PATH}: cannot validate the known baseline (${failure.code ?? failure.message}); restore valid pins before running pnpm protocol:rehash`)
    process.exit(1)
  }
  const bumped = pins.local !== localProtocolVersion || pins.relayPeer !== relayPeerProtocolVersion
  if (localProtocolVersion < pins.local || relayPeerProtocolVersion < pins.relayPeer) {
    console.error('protocol:rehash: a protocol decrease is not an intended bump; restore the known baseline')
    process.exit(1)
  }
  const modules = hashModules()
  let rewritten = 0
  for (let round = 1; round <= ROUNDS; round++) {
    const { status, output } = runTests(modules)
    if (status === 0) {
      if (bumped) writeFileSync(new URL(HASH_PINS_PATH, repositoryRoot), JSON.stringify({ local: localProtocolVersion, relayPeer: relayPeerProtocolVersion }, null, 2) + '\n')
      console.log(`protocol:rehash: ${rewritten} hash(es) rewritten; the protocol tests pass for ${localProtocolVersion}/${relayPeerProtocolVersion}`)
      return
    }
    const found = mismatches(output)
    if (!bumped) {
      console.error(`protocol:rehash: the protocol tests fail at the unchanged protocol ${localProtocolVersion}/${relayPeerProtocolVersion}. A changed hash without a bump is a shape change: raise LOCAL_DAEMON_PROTOCOL_VERSION / RELAY_PEER_PROTOCOL_VERSION, run pnpm protocol:generate, then pnpm protocol:rehash.\n${failedTests(output).join('\n')}`)
      process.exit(1)
    }
    if (!found.length) {
      console.error(`protocol:rehash: ${failedTests(output).length || 'some'} test(s) fail and none is a hash mismatch it can rewrite:\n${failedTests(output).join('\n')}\n${output.slice(-3000)}`)
      process.exit(1)
    }
    const edits = new Map(), expectedCounts = new Map()
    for (const { file, line, left, right, test: reportedTest } of found) {
      if (!/^apps\/kernel\/(?:(?:base|state)\/)?src\/.*\.rs$/.test(file) || file.split('/').includes('..')) {
        console.error(`protocol:rehash: ${file}:${line}: not a tracked kernel protocol expectation`); process.exit(1)
      }
      const text = edits.get(file) ?? readFileSync(`${root}${file}`, 'utf8')
      const test = protocolExpectation(file, text, right)
      const baseline = spawnSync('git', ['show', `HEAD:${file}`], { cwd: root, encoding: 'utf8' })
      if (!test || baseline.status !== 0 || baseline.stdout.split(`"${right}"`).length !== 2) {
        console.error(`protocol:rehash: ${file}:${line}: not a known, version-related protocol expectation; keep this failure and fix it at its source`); process.exit(1)
      }
      if (reportedTest && (!reportedTest.startsWith(`${modulePath(file)}::`) || !new RegExp(`\\bfn\\s+${reportedTest.split('::').at(-1)}\\s*\\(`).test(rustCode(text)))) {
        console.error(`protocol:rehash: ${file}:${line}: the failed test does not belong to this protocol fixture`); process.exit(1)
      }
      const ownerTest = reportedTest ?? test
      expectedCounts.set(ownerTest, (expectedCounts.get(ownerTest) ?? 0) + 1)
      const next = replaceLiteral(text, left, right)
      if (next === null) { console.error(`protocol:rehash: ${file}:${line}: the pinned hash ${right} is not one literal of that file; edit it by hand to ${left}`); process.exit(1) }
      edits.set(file, next)
    }
    const failures = failedTests(output)
    const failureCounts = new Map()
    for (const test of failures) failureCounts.set(test, (failureCounts.get(test) ?? 0) + 1)
    const unexpected = [...failureCounts.entries()].some(([test, count]) => (expectedCounts.get(test) ?? 0) < count)
    if (!failures.length || unexpected) {
      console.error(`protocol:rehash: unrelated or unidentified tests still fail; no expectations changed:\n${failures.join('\n')}`); process.exit(1)
    }
    for (const [file, next] of edits) writeFileSync(`${root}${file}`, next)
    rewritten += found.length
  }
  console.error(`protocol:rehash: still failing after ${ROUNDS} rounds; run cargo test -p chariox-kernel --lib -- <the modules named in scripts/rehash-protocol-snapshots.mjs>`)
  process.exit(1)
}

// process.argv[1] is a filesystem path and import.meta.url a URL: compare them as URLs, so a checkout path with a space still matches.
export const isEntryPoint = (metaUrl, argv1) => argv1 !== undefined && metaUrl === pathToFileURL(argv1).href

if (isEntryPoint(import.meta.url, process.argv[1])) main()
