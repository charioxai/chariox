import { gitOut } from '../lib/ratchet.mjs'
import { declarationWireShape, declaresType, u32Constant, wireShapes } from '../lib/rust-wire-shapes.mjs'

// Protocol changes: a serialized shape a client depends on may not change without the version bump and the snapshot update.
// Diff-aware: it compares the change with its target/base commit (ctx.base), so there is no allow list to grow.
// A shape change is a field, variant, variant field or serde attribute that appeared or disappeared in a file (scripts/lib/rust-wire-shapes.mjs).
// The version must be strictly higher than at ctx.base (even when targeting a non-main landing branch that already bumped above main):
// an unchanged or lowered value, or a reformatted declaration, is not a bump.
// Only the local protocol pins its shapes in snapshots; the relay peer protocol has the bump alone.
const LOCAL = { constant: 'LOCAL_DAEMON_PROTOCOL_VERSION', snapshot: true, shapes: /^apps\/kernel\/(?:(?:base|device|state)\/)?src\/local\/api\/types(\.rs|\/.*\.rs)$/ }
const RELAY_PEER = { constant: 'RELAY_PEER_PROTOCOL_VERSION', snapshot: false, shapes: /^apps\/kernel\/(?:(?:base|device|state)\/)?src\/transport\/relay_peer(\.rs|\/.*\.rs)$/ }
const SNAPSHOT = /^apps\/kernel\/(?:(?:base|device|state)\/)?src\/(local\/api\/tests\/protocol_shapes\/|agent_move\/protocol-)/
// Only intra-kernel `crate::...::TypeName` paths can match a verified type move; external crate paths are never rewritten.
const CRATE_TYPE_PATH = /\bcrate::((?:[a-z_]\w*::)+)([A-Z]\w*)\b/g

export default {
  name: 'protocol-shape-needs-version',
  ratchet: 'diff',
  rule: 'AGENTS.md "Protocol changes": when a serialized shape a client depends on changes, bump the protocol version and update the snapshot and hash tests',
  rootFix: 'raise the protocol constant named here, regenerate with pnpm protocol:generate, and update the matching snapshot under protocol_shapes/ in the same change (a shape no snapshot pins needs a new one)',
  scan(ctx) {
    if (!ctx.base) return []
    const changes = ctx.diff()
    const snapshotChanged = [...changes.keys()].some(file => SNAPSHOT.test(file))
    const moveChecker = makeMoveChecker(ctx)
    const findings = []
    for (const { constant, snapshot, shapes } of [LOCAL, RELAY_PEER]) {
      // +1 for each shape in a changed file now, -1 for each at the base, netted across all changed files of the protocol:
      // a shape that moved or was reordered, even into another module, nets to nothing.
      const count = new Map()
      for (const [file, rows] of changes) {
        if (!shapes.test(file)) continue
        for (const [text, sign] of [[ctx.read(file), 1], [ctx.readAtBase(file), -1]]) {
          for (const s of text === null ? [] : wireShapes(text, file)) {
            const entry = count.get(s.key) ?? { balance: 0, where: null }
            entry.balance += sign
            // A removed shape is placed on its line in the diff; an added one on its line in the file.
            entry.where ??= { file, line: sign > 0 ? s.line : (rows.find(r => r.text.trim() === s.text)?.line ?? rows[0].line), text: s.text }
            count.set(s.key, entry)
          }
        }
      }
      cancelVerifiedCrateTypeMoves(count, moveChecker)
      const shape = [...count.values()].filter(c => c.balance !== 0).map(c => c.where)
      if (!shape.length) continue
      const first = shape[0]
      const { now, before } = versions(ctx, constant, shapes, changes)
      const values = `${constant} is ${now ?? 'not declared'} now, ${before ?? 'not declared'} at the base`
      const what = `changes a serialized shape (${shape.length} field, variant or serde line(s) added or removed, first: ${first.text.slice(0, 60)}; ${values})`
      if (now === null || before === null || now <= before) {
        findings.push({ file: first.file, line: first.line, what: `${what} without raising ${constant}` })
      } else if (snapshot && !snapshotChanged) findings.push({ file: first.file, line: first.line, what: `${what} and raises ${constant}, but no protocol snapshot changed` })
    }
    return findings
  },
}

function moduleFilesPattern(modPath) {
  const rel = modPath.replace(/::$/, '').split('::').join('/')
  return new RegExp(`^apps/kernel/(?:(?:base|device|state)/)?src/${rel}(?:\\.rs|/.*\\.rs)$`)
}

function makeMoveChecker(ctx) {
  let cachedBaseFiles = null
  const baseKernelFiles = () => {
    if (cachedBaseFiles !== null) return cachedBaseFiles
    try {
      const out = gitOut(ctx.root, 'ls-tree', '-r', '--name-only', ctx.base, '--', 'apps/kernel/src', 'apps/kernel/base/src', 'apps/kernel/device/src', 'apps/kernel/state/src')
      cachedBaseFiles = out ? out.split('\n').filter(f => f.endsWith('.rs')) : []
    } catch {
      cachedBaseFiles = []
    }
    return cachedBaseFiles
  }
  const cache = new Map()
  return (oldMod, newMod, typeName) => {
    const key = `${oldMod}->${newMod}::${typeName}`
    if (cache.has(key)) return cache.get(key)
    const oldRe = moduleFilesPattern(oldMod)
    const newRe = moduleFilesPattern(newMod)
    // 1. The old module must no longer declare `typeName` (deleted or re-export only).
    const stillDeclaredOld = ctx.files.some(file => oldRe.test(file) && declaresType(ctx.read(file) ?? '', file, typeName))
    if (stillDeclaredOld) { cache.set(key, false); return false }
    // 2. Find the unique declaration of `typeName` under the old module at ctx.base.
    const oldShapes = baseKernelFiles()
      .filter(file => oldRe.test(file))
      .map(file => declarationWireShape(ctx.readAtBase(file) ?? '', file, typeName))
      .filter(Boolean)
    if (oldShapes.length !== 1) { cache.set(key, false); return false }
    // 3. Find the unique declaration of `typeName` under the new module at HEAD.
    const newShapes = ctx.files
      .filter(file => newRe.test(file))
      .map(file => declarationWireShape(ctx.read(file) ?? '', file, typeName))
      .filter(Boolean)
    if (newShapes.length !== 1) { cache.set(key, false); return false }
    // 4. Both declarations must have the exact same serialized shape.
    const same = JSON.stringify(oldShapes[0]) === JSON.stringify(newShapes[0])
    cache.set(key, same)
    return same
  }
}

function movedCratePairs(removedKey, addedKey) {
  const skeleton = key => key.replace(CRATE_TYPE_PATH, 'crate::<MOVED>::$2')
  if (skeleton(removedKey) !== skeleton(addedKey)) return null
  const oldHits = [...removedKey.matchAll(CRATE_TYPE_PATH)]
  const newHits = [...addedKey.matchAll(CRATE_TYPE_PATH)]
  if (!oldHits.length || oldHits.length !== newHits.length) return null
  const moved = []
  for (let i = 0; i < oldHits.length; i++) {
    if (oldHits[i][2] !== newHits[i][2]) return null
    if (oldHits[i][1] !== newHits[i][1]) moved.push([oldHits[i][1], newHits[i][1], oldHits[i][2]])
  }
  return moved.length ? moved : null
}

function cancelVerifiedCrateTypeMoves(count, typeReallyMoved) {
  const added = [...count.entries()].filter(([, entry]) => entry.balance > 0)
  const removed = [...count.entries()].filter(([, entry]) => entry.balance < 0)
  for (const [addedKey, addEntry] of added) {
    if (addEntry.balance <= 0) continue
    for (const [removedKey, remEntry] of removed) {
      if (remEntry.balance >= 0) continue
      const pairs = movedCratePairs(removedKey, addedKey)
      if (!pairs) continue
      if (!pairs.every(([oldMod, newMod, typeName]) => typeReallyMoved(oldMod, newMod, typeName))) continue
      const matched = Math.min(addEntry.balance, -remEntry.balance)
      addEntry.balance -= matched
      remEntry.balance += matched
      if (addEntry.balance === 0) break
    }
  }
}

// Counterpart paths across split kernel crates (src, base/src, device/src, state/src).
function counterparts(file) {
  const match = /^apps\/kernel\/(?:(base|device|state)\/)?src\/(.*)$/.exec(file)
  if (!match) return []
  const rel = match[2]
  return ['apps/kernel/src/', 'apps/kernel/base/src/', 'apps/kernel/device/src/', 'apps/kernel/state/src/']
    .map(prefix => `${prefix}${rel}`)
    .filter(candidate => candidate !== file)
}

// The constant's value now and at ctx.base, read where it is declared (following moves across kernel crates or protocol files).
function versions(ctx, constant, shapes, changes) {
  const declaring = ctx.files.filter(f => shapes.test(f)).find(f => u32Constant(ctx.read(f) ?? '', constant) !== null)
  if (!declaring) return { now: null, before: null }
  const now = u32Constant(ctx.read(declaring), constant)
  const candidates = [declaring, ...counterparts(declaring), ...[...changes.keys()].filter(f => shapes.test(f))]
  let before = null
  for (const file of new Set(candidates.filter(Boolean))) {
    const value = u32Constant(ctx.readAtBase(file) ?? '', constant)
    if (value !== null) { before = value; break }
  }
  return { now, before }
}
