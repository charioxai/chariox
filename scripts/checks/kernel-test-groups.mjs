// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Every unit test in apps/kernel/src must belong to exactly one of the three Cargo
// feature groups by module path:
//   - runtime::state::provider_output_runtime_tests (and submodules) -> test-group-runtime
//   - runtime::state (and all other submodules)                      -> test-group-state
//   - runtime (and all other submodules)                             -> test-group-runtime
//   - all non-runtime top-level modules                              -> test-group-surface
import { dirname, join, posix } from 'node:path'

const GROUPS = ['test-group-state', 'test-group-runtime', 'test-group-surface']
const KERNEL_SRC = 'apps/kernel/src'
const KERNEL_CARGO = 'apps/kernel/Cargo.toml'
const ROOT_CARGO = 'Cargo.toml'
const CI_WORKFLOW = '.github/workflows/ci.yml'
const RUN_RUST_TESTS = 'scripts/ci/run-rust-tests.py'

function expectedGroupForModule(modPath) {
  if (
    modPath === 'runtime::state::provider_output_runtime_tests' ||
    modPath.startsWith('runtime::state::provider_output_runtime_tests::')
  ) {
    return 'test-group-runtime'
  }
  if (modPath === 'runtime::state' || modPath.startsWith('runtime::state::')) {
    return 'test-group-state'
  }
  if (modPath === 'runtime' || modPath.startsWith('runtime::')) {
    return 'test-group-runtime'
  }
  return 'test-group-surface'
}

function stripRust(src) {
  const out = src.split('')
  const n = src.length
  let i = 0
  while (i < n) {
    const c = src[i]
    if (c === '/' && src[i + 1] === '/') {
      while (i < n && src[i] !== '\n') { out[i] = ' '; i++ }
      continue
    }
    if (c === '/' && src[i + 1] === '*') {
      let depth = 1
      out[i] = ' '; out[i + 1] = ' '; i += 2
      while (i < n && depth > 0) {
        if (src[i] === '/' && src[i + 1] === '*') { depth++; out[i] = ' '; out[i + 1] = ' '; i += 2 }
        else if (src[i] === '*' && src[i + 1] === '/') { depth--; out[i] = ' '; out[i + 1] = ' '; i += 2 }
        else { if (src[i] !== '\n') out[i] = ' '; i++ }
      }
      continue
    }
    if (c === 'r' && (i === 0 || !/[A-Za-z0-9_]/.test(src[i - 1]) || ((src[i - 1] === 'b' || src[i - 1] === 'c') && (i === 1 || !/[A-Za-z0-9_]/.test(src[i - 2]))))) {
      let j = i + 1
      while (j < n && src[j] === '#') j++
      if (j < n && src[j] === '"') {
        const endSeq = '"' + '#'.repeat(j - (i + 1))
        for (let k = i; k <= j; k++) out[k] = ' '
        i = j + 1
        const pos = src.indexOf(endSeq, i)
        const endPos = pos === -1 ? n : pos + endSeq.length
        for (let k = i; k < endPos; k++) if (src[k] !== '\n') out[k] = ' '
        i = endPos
        continue
      }
    }
    if (c === '"') {
      out[i] = ' '; i++
      while (i < n) {
        if (src[i] === '\\') {
          if (src[i] !== '\n') out[i] = ' '
          if (i + 1 < n && src[i + 1] !== '\n') out[i + 1] = ' '
          i += 2; continue
        }
        if (src[i] === '"') { out[i] = ' '; i++; break }
        if (src[i] !== '\n') out[i] = ' '
        i++
      }
      continue
    }
    if (c === "'" && i + 1 < n) {
      if (src[i + 1] === '\\') {
        let j = i + 2
        while (j < n && src[j] !== "'" && src[j] !== '\n') j++
        if (j < n && src[j] === "'") { for (let k = i; k <= j; k++) out[k] = ' '; i = j + 1; continue }
      } else if (i + 2 < n && src[i + 2] === "'" && src[i + 1] !== '\n') {
        out[i] = ' '; out[i + 1] = ' '; out[i + 2] = ' '; i += 3; continue
      }
    }
    i++
  }
  return out.join('')
}

function findMatching(s, openIdx, openCh, closeCh) {
  let depth = 0
  for (let i = openIdx; i < s.length; i++) {
    if (s[i] === openCh) depth++
    else if (s[i] === closeCh) { depth--; if (depth === 0) return i }
  }
  return -1
}

function parseCfg(expr) {
  const tokens = expr.match(/all|any|not|[(),]|"[^"]*"|[A-Za-z_][A-Za-z0-9_:= -]*/g) ?? []
  let pos = 0
  function parseOne() {
    if (pos >= tokens.length) return { kind: 'atom', val: '' }
    const tok = tokens[pos]
    if ((tok === 'all' || tok === 'any' || tok === 'not') && tokens[pos + 1] === '(') {
      pos += 2
      const args = []
      while (pos < tokens.length && tokens[pos] !== ')') {
        if (tokens[pos] === ',') { pos++; continue }
        args.push(parseOne())
      }
      if (tokens[pos] === ')') pos++
      return { kind: tok, args }
    }
    const parts = []
    while (pos < tokens.length && tokens[pos] !== ',' && tokens[pos] !== ')') parts.push(tokens[pos++])
    return { kind: 'atom', val: parts.join(' ').replace(/\s+/g, ' ').trim() }
  }
  return parseOne()
}

// 3-valued evaluation (true / false / null=unknown-platform-atom) with test=true and explicit group booleans.
function evalCfg(node, groupMap) {
  if (node.kind === 'atom') {
    if (node.val === 'test') return true
    const m = /^feature\s*=\s*"([^"]+)"$/.exec(node.val)
    if (m && Object.prototype.hasOwnProperty.call(groupMap, m[1])) return groupMap[m[1]]
    return null
  }
  if (node.kind === 'not') {
    const sub = node.args[0] ? evalCfg(node.args[0], groupMap) : null
    return sub === null ? null : !sub
  }
  if (node.kind === 'all') {
    let res = true
    for (const a of node.args) {
      const v = evalCfg(a, groupMap)
      if (v === false) return false
      if (v === null) res = null
    }
    return res
  }
  if (node.kind === 'any') {
    let res = false
    for (const a of node.args) {
      const v = evalCfg(a, groupMap)
      if (v === true) return true
      if (v === null) res = null
    }
    return res
  }
  return null
}

function evalChainSatisfiable(cfgAsts, activeGroup) {
  const map = Object.fromEntries(GROUPS.map(g => [g, activeGroup === g]))
  for (const ast of cfgAsts) {
    if (evalCfg(ast, map) === false) return false
  }
  return true
}

function attrsCfgs(attrs) {
  const out = []
  for (const a of attrs) {
    const m = /^#\[\s*cfg\s*\(([\s\S]*)\)\s*\]$/.exec(a.text.trim())
    if (m) out.push(parseCfg(m[1].trim()))
  }
  return out
}

function attrsPath(attrs) {
  for (const a of attrs) {
    const m = /^#\[\s*path\s*=\s*"([^"]+)"\s*\]$/.exec(a.text.trim())
    if (m) return m[1]
  }
  return null
}

function isTestAttr(text) {
  return /^#\[\s*(?:(?:core::prelude::v1::)?test|(?:tokio::)?test(?:\s*\([^\]]*\))?)\s*\]$/.test(text.trim())
}

function extractItems(raw, clean, start, end) {
  const items = []
  let i = start
  const attrs = []
  while (i < end) {
    while (i < end && /\s/.test(clean[i])) i++
    if (i >= end) break
    if (clean[i] === '#' && clean[i + 1] === '!') {
      const br = clean.indexOf('[', i + 2)
      if (br !== -1 && br < end) {
        const cl = findMatching(clean, br, '[', ']')
        if (cl !== -1) { i = cl + 1; continue }
      }
    }
    if (clean[i] === '#' && clean[i + 1] === '[') {
      const cl = findMatching(clean, i + 1, '[', ']')
      if (cl !== -1) {
        attrs.push({ start: i, end: cl + 1, text: raw.slice(i, cl + 1) })
        i = cl + 1
        continue
      }
    }
    const slice = clean.slice(i, end)
    const mInc = /^include!\s*\(/.exec(slice)
    if (mInc) {
      const op = i + mInc[0].length - 1
      const cl = findMatching(clean, op, '(', ')')
      if (cl !== -1) {
        const sm = /"([^"]+)"/.exec(raw.slice(op, cl + 1))
        if (sm) items.push({ kind: 'include', path: sm[1], attrs: [...attrs], start: attrs[0]?.start ?? i })
        attrs.length = 0
        i = cl + 1
        if (clean[i] === ';') i++
        continue
      }
    }
    const mMod = /^(?:pub(?:\s*\([^)]*\))?\s+)?(?:unsafe\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*([;{])/.exec(slice)
    if (mMod) {
      const name = mMod[1]
      const delim = mMod[2]
      if (delim === ';') {
        items.push({ kind: 'mod_ext', name, attrs: [...attrs], start: attrs[0]?.start ?? i })
        attrs.length = 0
        i += mMod[0].length
        continue
      }
      const ob = i + mMod[0].length - 1
      const cb = findMatching(clean, ob, '{', '}')
      if (cb === -1) break
      items.push({ kind: 'mod_inline', name, attrs: [...attrs], start: attrs[0]?.start ?? i, bodyStart: ob + 1, bodyEnd: cb })
      attrs.length = 0
      i = cb + 1
      continue
    }
    const hasTest = attrs.some(a => isTestAttr(a.text))
    const mMacro = /^macro_rules!\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{/.exec(slice)
    if (mMacro) {
      const ob = i + mMacro[0].length - 1
      const cb = findMatching(clean, ob, '{', '}')
      if (cb !== -1) {
        items.push({ kind: 'macro_rules', name: mMacro[1], attrs: [...attrs], start: attrs[0]?.start ?? i, bodyStart: ob + 1, bodyEnd: cb })
        attrs.length = 0
        i = cb + 1
        continue
      }
    }
    let fnName = '<unnamed>'
    if (hasTest) {
      const mFn = /^(?:pub(?:\s*\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)/.exec(slice)
      if (mFn) fnName = mFn[1]
    }
    const itemStart = attrs[0]?.start ?? i
    let j = i
    while (j < end) {
      const ch = clean[j]
      if (ch === ';') { j++; break }
      if (ch === '{') { const cb = findMatching(clean, j, '{', '}'); j = cb === -1 ? end : cb + 1; break }
      if (ch === '(') { const cp = findMatching(clean, j, '(', ')'); j = cp === -1 ? end : cp + 1; continue }
      if (ch === '[') { const cs = findMatching(clean, j, '[', ']'); j = cs === -1 ? end : cs + 1; continue }
      j++
    }
    if (hasTest) items.push({ kind: 'test_fn', name: fnName, attrs: [...attrs], start: itemStart })
    attrs.length = 0
    i = j
  }
  return items
}

function lineOfOffset(text, offset) {
  let line = 1
  for (let i = 0; i < offset && i < text.length; i++) if (text[i] === '\n') line++
  return line
}

export default {
  name: 'kernel-test-groups',
  ratchet: 'diff',
  why: 'every unit test in apps/kernel/src must belong to exactly one module test group (test-group-state, test-group-runtime, test-group-surface), and CI must build and run every kernel crate and test group exactly once',
  rule: 'apps/kernel/Cargo.toml: runtime::state (except provider_output_runtime_tests) -> test-group-state; other runtime::* + provider_output_runtime_tests -> test-group-runtime; non-runtime -> test-group-surface; CI (.github/workflows/ci.yml + scripts/ci/run-rust-tests.py) must cover every kernel workspace crate and every test-group-* feature once',
  rootFix: 'gate the enclosing #[cfg(test)] module with #[cfg(all(test, feature = "<expected-group>"))] matching its module path, and wire every kernel crate and test-group-* feature into .github/workflows/ci.yml and scripts/ci/run-rust-tests.py',
  scan(ctx) {
    const findings = []
    const fileSet = new Set(ctx.files)
    if (!fileSet.has(KERNEL_CARGO)) return findings

    const cargoText = ctx.read(KERNEL_CARGO) ?? ''
    for (const g of GROUPS) {
      if (!new RegExp(`^\\s*${g}\\s*=`, 'm').test(cargoText)) {
        findings.push({ file: KERNEL_CARGO, line: 1, what: `missing Cargo feature "${g}" in [features]` })
      }
    }

    if (fileSet.has(CI_WORKFLOW) && fileSet.has(RUN_RUST_TESTS)) {
      const ciText = ctx.read(CI_WORKFLOW) ?? ''
      const runnerText = ctx.read(RUN_RUST_TESTS) ?? ''
      const featuresStart = cargoText.indexOf('[features]\n')
      const featuresRest = featuresStart >= 0 ? cargoText.slice(featuresStart + '[features]\n'.length) : ''
      const nextSection = featuresRest.search(/\n\[/)
      const featuresSection = nextSection >= 0 ? featuresRest.slice(0, nextSection) : featuresRest
      const declaredGroups = [...featuresSection.matchAll(/^\s*(test-group-[a-z0-9_-]+)\s*=/gm)].map(m => m[1])
      const kernelJobIdx = ciText.indexOf('  rust-kernel:\n')
      const kernelJobEnd = kernelJobIdx >= 0 ? ciText.indexOf('\n  rust:\n', kernelJobIdx) : -1
      const kernelJob = kernelJobIdx >= 0 ? ciText.slice(kernelJobIdx, kernelJobEnd >= 0 ? kernelJobEnd : undefined) : ''
      const matrixMatch = kernelJob.match(/\n\s+include:\n([\s\S]*?)(?:\n {4}steps:|\n {2}[a-z]|$)/)
      const matrixBlock = matrixMatch ? matrixMatch[1] : kernelJob
      const entryBlocks = matrixBlock.split(/\n(?=\s+-\s+)/).filter(block => /^\s*(?:-\s+)?target:/m.test(block))
      const entriesByTarget = new Map()
      for (const block of entryBlocks) {
        const target = block.match(/^\s*(?:-\s+)?target:\s*([a-z0-9_-]+)\s*$/m)?.[1]
        if (!target) continue
        const shardRaw = block.match(/^\s*(?:-\s+)?shard:\s*(\S+)\s*$/m)?.[1]
        const shardsRaw = block.match(/^\s*(?:-\s+)?shards:\s*(\S+)\s*$/m)?.[1]
        if (shardRaw === undefined || shardsRaw === undefined) {
          findings.push({ file: CI_WORKFLOW, line: 1, what: `rust-kernel matrix entry for target "${target}" must declare explicit shard and shards` })
          if (!entriesByTarget.has(target)) entriesByTarget.set(target, [])
          continue
        }
        if (!/^\d+$/.test(shardRaw) || !/^\d+$/.test(shardsRaw)) {
          findings.push({ file: CI_WORKFLOW, line: 1, what: `invalid shard/shards (${shardRaw}/${shardsRaw}) for rust-kernel target "${target}"` })
          if (!entriesByTarget.has(target)) entriesByTarget.set(target, [])
          continue
        }
        const shard = Number(shardRaw)
        const shards = Number(shardsRaw)
        if (!entriesByTarget.has(target)) entriesByTarget.set(target, [])
        entriesByTarget.get(target).push({ shard, shards })
      }
      const seenTargets = new Set(entriesByTarget.keys())
      for (const [target, entries] of entriesByTarget.entries()) {
        if (entries.length === 0) continue
        const expectedShards = entries[0].shards
        if (!Number.isInteger(expectedShards) || expectedShards < 1) {
          findings.push({ file: CI_WORKFLOW, line: 1, what: `invalid shards count ${expectedShards} for rust-kernel target "${target}"` })
          continue
        }
        const seenShards = new Set()
        for (const entry of entries) {
          if (entry.shards !== expectedShards) {
            findings.push({ file: CI_WORKFLOW, line: 1, what: `inconsistent shards (${entry.shards} vs ${expectedShards}) for rust-kernel target "${target}"` })
          }
          if (!Number.isInteger(entry.shard) || entry.shard < 0 || entry.shard >= expectedShards) {
            findings.push({ file: CI_WORKFLOW, line: 1, what: `out-of-range shard ${entry.shard}/${expectedShards} for rust-kernel target "${target}"` })
          } else if (seenShards.has(entry.shard)) {
            findings.push({ file: CI_WORKFLOW, line: 1, what: `duplicate rust-kernel matrix shard ${entry.shard}/${expectedShards} for target "${target}"` })
          }
          seenShards.add(entry.shard)
        }
        for (let s = 0; s < expectedShards; s += 1) {
          if (!seenShards.has(s)) {
            findings.push({ file: CI_WORKFLOW, line: 1, what: `rust-kernel matrix is missing shard ${s}/${expectedShards} for target "${target}"` })
          }
        }
      }
      for (const group of declaredGroups) {
        const target = `group-${group.slice('test-group-'.length)}`
        if (!seenTargets.has(target)) {
          findings.push({ file: CI_WORKFLOW, line: 1, what: `rust-kernel matrix is missing target "${target}" for Cargo feature "${group}"` })
        }
        if (!runnerText.includes(`"${group}"`)) {
          findings.push({ file: RUN_RUST_TESTS, line: 1, what: `run-rust-tests.py is missing Cargo feature "${group}"` })
        }
      }
      if (fileSet.has(ROOT_CARGO)) {
        const rootCargo = ctx.read(ROOT_CARGO) ?? ''
        const members = rootCargo.match(/members\s*=\s*\[([\s\S]*?)\]/)?.[1] ?? ''
        const kernelCrates = [...members.matchAll(/"(apps\/kernel(?:\/([^"]+))?)"/g)].map(m =>
          m[2] ? `chariox-kernel-${m[2]}` : 'chariox-kernel',
        )
        const wsLine = ciText.match(/--workspace-command\s+([^\n]+)/)?.[1] ?? ''
        const excluded = new Set([...wsLine.matchAll(/--exclude\s+([a-z0-9_-]+)/g)].map(m => m[1]))
        if (kernelCrates.includes('chariox-kernel-state')) {
          if (!seenTargets.has('state')) {
            findings.push({ file: CI_WORKFLOW, line: 1, what: 'rust-kernel matrix is missing target "state" for chariox-kernel-state' })
          }
          if (!runnerText.includes('"chariox-kernel-state"')) {
            findings.push({ file: RUN_RUST_TESTS, line: 1, what: 'run-rust-tests.py is missing crate "chariox-kernel-state"' })
          }
          if (!excluded.has('chariox-kernel-state')) {
            findings.push({ file: CI_WORKFLOW, line: 1, what: 'workspace command must pass --exclude chariox-kernel-state so its lib tests do not run twice' })
          }
        }
        const dedicated = new Set(['chariox-kernel', ...(seenTargets.has('state') ? ['chariox-kernel-state'] : [])])
        for (const pkg of excluded) {
          if (kernelCrates.includes(pkg) && !dedicated.has(pkg)) {
            findings.push({ file: CI_WORKFLOW, line: 1, what: `workspace command excludes ${pkg} without a dedicated rust-kernel target` })
          }
        }
      }
    }

    const parsedCache = new Map()
    function load(file) {
      if (!parsedCache.has(file)) {
        const raw = ctx.read(file)
        if (raw === null) return null
        parsedCache.set(file, { raw, clean: stripRust(raw) })
      }
      return parsedCache.get(file)
    }

    function resolveMod(parentFile, modName, isRootLike, pathOverride, inlineDir) {
      const parentDir = posix.dirname(parentFile)
      if (pathOverride) {
        const c1 = inlineDir ? posix.normalize(posix.join(inlineDir, pathOverride)) : null
        if (c1 && fileSet.has(c1)) return { file: c1, isRootLike: true }
        const c2 = posix.normalize(posix.join(parentDir, pathOverride))
        if (fileSet.has(c2)) return { file: c2, isRootLike: true }
        return null
      }
      const stem = parentFile.endsWith('.rs') ? parentFile.slice(0, -3) : parentFile
      const baseDir = inlineDir ?? (isRootLike ? parentDir : stem)
      const f1 = posix.normalize(posix.join(baseDir, `${modName}.rs`))
      if (fileSet.has(f1)) return { file: f1, isRootLike: false }
      const f2 = posix.normalize(posix.join(baseDir, modName, 'mod.rs'))
      if (fileSet.has(f2)) return { file: f2, isRootLike: true }
      return null
    }

    function checkTest(file, raw, offset, label, modPath, cfgStack) {
      const expected = expectedGroupForModule(modPath)
      const onNone = evalChainSatisfiable(cfgStack, null)
      const active = GROUPS.filter(g => evalChainSatisfiable(cfgStack, g))
      if (onNone) {
        findings.push({
          file,
          line: lineOfOffset(raw, offset),
          what: `test ${label} is in 0 test groups (expected ${expected}; runs when no test-group-* feature is enabled)`,
        })
      } else if (active.length === 0) {
        findings.push({
          file,
          line: lineOfOffset(raw, offset),
          what: `test ${label} is in 0 test groups (expected ${expected}; unreachable under any single test-group-* feature)`,
        })
      } else if (active.length > 1) {
        findings.push({
          file,
          line: lineOfOffset(raw, offset),
          what: `test ${label} is in ${active.length} test groups (${active.join(', ')}); expected only ${expected}`,
        })
      } else if (active[0] !== expected) {
        findings.push({
          file,
          line: lineOfOffset(raw, offset),
          what: `test ${label} is in ${active[0]}, expected ${expected} by module rule`,
        })
      }
    }

    const visited = new Set()

    function walk(file, start, end, isRootLike, inlineDir, modPath, cfgStack) {
      const doc = load(file)
      if (!doc) return
      const { raw, clean } = doc
      for (const it of extractItems(raw, clean, start, end)) {
        const itemCfgs = [...cfgStack, ...attrsCfgs(it.attrs)]
        if (it.kind === 'test_fn') {
          checkTest(file, raw, it.start, `${modPath ? `${modPath}::` : ''}${it.name}`, modPath, itemCfgs)
        } else if (it.kind === 'macro_rules') {
          const bodyRaw = raw.slice(it.bodyStart, it.bodyEnd)
          const re = /(?:#\[\s*cfg\s*\(([^)]*(?:\([^)]*\)[^)]*)*)\)\s*\]\s*)*#\[\s*(?:tokio::)?test(?:\s*\([^\]]*\))?\s*\]/g
          let m
          while ((m = re.exec(bodyRaw)) !== null) {
            const localCfgs = [...itemCfgs]
            const cfgMatches = m[0].matchAll(/#\[\s*cfg\s*\(([\s\S]*?)\)\s*\]/g)
            for (const cm of cfgMatches) localCfgs.push(parseCfg(cm[1].trim()))
            checkTest(file, raw, it.bodyStart + m.index, `${modPath ? `${modPath}::` : ''}${it.name}!`, modPath, localCfgs)
          }
        } else if (it.kind === 'include') {
          const inc = posix.normalize(posix.join(posix.dirname(file), it.path))
          if (fileSet.has(inc)) {
            const idoc = load(inc)
            if (idoc) walk(inc, 0, idoc.raw.length, true, null, modPath, itemCfgs)
          }
        } else if (it.kind === 'mod_inline') {
          const stem = file.endsWith('.rs') ? file.slice(0, -3) : file
          const parentBase = inlineDir ?? (isRootLike ? posix.dirname(file) : stem)
          const nextInlineDir = posix.join(parentBase, it.name)
          const nextPath = modPath ? `${modPath}::${it.name}` : it.name
          walk(file, it.bodyStart, it.bodyEnd, false, nextInlineDir, nextPath, itemCfgs)
        } else if (it.kind === 'mod_ext') {
          const res = resolveMod(file, it.name, isRootLike, attrsPath(it.attrs), inlineDir)
          if (res) {
            const nextPath = modPath ? `${modPath}::${it.name}` : it.name
            const key = `${res.file}|${nextPath}|${itemCfgs.length}`
            if (!visited.has(key)) {
              visited.add(key)
              const cdoc = load(res.file)
              if (cdoc) walk(res.file, 0, cdoc.raw.length, res.isRootLike, null, nextPath, itemCfgs)
            }
          }
        }
      }
    }

    const roots = [
      `${KERNEL_SRC}/lib.rs`,
      `${KERNEL_SRC}/main.rs`,
      ...ctx.files.filter(f => /^apps\/kernel\/src\/bin\/[^/]+\.rs$/.test(f)),
    ]
    for (const rootFile of roots) {
      if (!fileSet.has(rootFile)) continue
      const doc = load(rootFile)
      if (!doc) continue
      const prefix = rootFile.endsWith('/lib.rs') ? '' : `bin::${posix.basename(rootFile, '.rs')}`
      walk(rootFile, 0, doc.raw.length, true, null, prefix, [])
    }

    return findings
  },
}
