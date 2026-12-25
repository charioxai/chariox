import assert from 'node:assert/strict'
import test from 'node:test'
import check from './runtime-card-registry.mjs'
import { runtimeCardCopySource, runtimeCardTypesSource } from '../lib/runtime-card-types.mjs'
import { runInNewContext } from 'node:vm'

test('rejects a raw card push outside the registry', () => {
  const file = 'apps/kernel/src/runtime/rogue_card.rs'
  const source = [
    '// active_interactions.push(a_comment);',
    '#[cfg(test)]',
    'fn fixture() { session.add_active_interaction(a_test_card); }',
    'fn raise() { session.active_interactions.push(raw); }',
  ].join('\n')
  assert.deepEqual(check.scan({ files: [file], read: () => source }), [
    { file, line: 4, what: 'adds a card outside its registry' },
  ])
})

test('rejects LiveRoomInteraction::admitted calls outside card_registry.rs across split crates', () => {
  for (const [file, source] of [
    ['apps/kernel/src/runtime/rogue_card.rs', 'fn bypass(i: RuntimeInteraction) { let _ = LiveRoomInteraction::admitted(i); }'],
    ['apps/kernel/base/src/runtime/rogue_card.rs', 'fn bypass(i: RuntimeInteraction) { let _ = chariox_kernel_base::boundary_types::LiveRoomInteraction::admitted(i); }'],
    ['apps/kernel/state/src/runtime/rogue_card.rs', 'fn bypass(i: RuntimeInteraction) { let _ = LiveRoomInteraction::admitted(i); }'],
  ]) {
    assert.deepEqual(check.scan({ files: [file], read: () => source }), [
      { file, line: 1, what: 'adds a card outside its registry' },
    ])
  }
  const allowed = 'apps/kernel/state/src/runtime/state/runtime_interaction_owned_state/card_registry.rs'
  assert.deepEqual(
    check.scan({ files: [allowed], read: () => 'fn admit(i: RuntimeInteraction) { let _ = LiveRoomInteraction::admitted(i); }' }),
    [],
  )
})

// Decisions in these fixtures are synthetic; they are never production approvals.
const typesFile = 'docs/runtime-card-types.json'
const decisionsFile = 'docs/card-decisions.json'
const fixture = (types, decisions = [], before = []) => ({
  files: [typesFile, decisionsFile], base: 'fixture-base',
  read: file => JSON.stringify(file === typesFile ? types : decisions),
  readAtBase: file => JSON.stringify(file === typesFile ? before : []),
})
const syntheticDecision = (type, classification) => ({ id: `synthetic-${type}-${classification}`, types: [{ type, class: classification }], approved_by: 'Miguel', source: 'synthetic test fixture, not an owner approval' })

test('an unregistered test-PR type fails closed without its individual decision', () => {
  const entries = [{ type: 'fixture_new_card', class: 'person action or answer' }]
  assert.ok(check.scan(fixture(entries)).some(f => f.what.includes('fixture_new_card')))
})

test('an individually registered type with its exact class decision passes', () => {
  const entry = { type: 'fixture_cloud_only', class: 'asked-for notification' }
  assert.deepEqual(check.scan(fixture([entry], [syntheticDecision(entry.type, entry.class)])), [])
})

test('a class change needs a decision for that type and new class', () => {
  const before = { type: 'fixture_card', class: 'person action or answer' }
  const after = { ...before, class: 'live browser card' }
  assert.ok(check.scan(fixture([after], [syntheticDecision(before.type, before.class)], [before])).length)
  assert.deepEqual(check.scan(fixture([after], [syntheticDecision(after.type, after.class)], [before])), [])
})

test('a category policy is not an exact type approval', () => {
  assert.ok(check.scan(fixture([{ type: 'fixture_card', class: 'person action or answer' }], [syntheticDecision('*', 'person action or answer')])).length)
})

test('duplicate types and unknown classes fail closed', () => {
  const entry = { type: 'fixture_card', class: 'status' }
  assert.ok(check.scan(fixture([entry, entry])).length)
})


test('a test PR cannot emit a type it did not individually register', () => {
  const file = 'apps/kernel/src/runtime/new_card.rs'
  const ctx = fixture([])
  ctx.files.push(file)
  const read = ctx.read
  ctx.read = name => name === file ? 'fn raise() { interaction.with_card_type("fixture_unregistered"); }' : read(name)
  assert.ok(check.scan(ctx).some(f => f.file === file && f.what.includes('fixture_unregistered')))
})

test('an old approval cannot be rewritten to authorize a changed class', () => {
  const old = { type: 'fixture_immutable', class: 'person action or answer' }
  const next = { ...old, class: 'live browser card' }
  const approved = syntheticDecision(old.type, old.class)
  const edited = { ...approved, types: [next] }
  const ctx = fixture([next], [edited], [old])
  ctx.readAtBase = file => JSON.stringify(file === typesFile ? [old] : [approved])
  assert.ok(check.scan(ctx).some(finding => finding.what.includes('approval record')))
  const added = { ...syntheticDecision(next.type, next.class), id: 'synthetic-new-class-decision' }
  ctx.read = file => JSON.stringify(file === typesFile ? [next] : [approved, added])
  assert.deepEqual(check.scan(ctx), [])
})

test('direct card constructors and the native classifier also require registration', () => {
  for (const [file, code] of [
    ['apps/kernel/src/runtime/new_card.rs', 'fn raise() { InteractionSurface::Card("fixture_unregistered"); }'],
    ['apps/kernel/state/src/runtime/state/runtime_interaction_owned_state/card_registry.rs', 'fn native() { Self::named("fixture_unregistered"); }'],
  ]) {
    const ctx = fixture([])
    ctx.files.push(file)
    const read = ctx.read
    ctx.read = name => name === file ? code : read(name)
    assert.ok(check.scan(ctx).some(finding => finding.file === file && finding.what.includes('fixture_unregistered')))
  }
})


test('individual card copy projects from the same entry without changing its class or creating fallback copy', () => {
  const entry = { type: 'fixture_copy', class: 'live browser card', copy: { show_page: 'Synthetic show' } }
  const source = runtimeCardCopySource([entry])
  const start = source.indexOf('export const runtimeCardCopy =')
  assert.ok(start >= 0, 'the authoritative projection exports card copy')
  const copy = runInNewContext(source.slice(start).replace('export const runtimeCardCopy =', 'runtimeCardCopy ='))
  assert.equal(copy.fixture_copy.show_page, entry.copy.show_page)
  assert.equal(Object.hasOwn(copy, 'unregistered'), false)
  assert.equal(Object.isFrozen(copy), true)
  assert.equal(Object.isFrozen(copy.fixture_copy), true)
  assert.equal(runtimeCardTypesSource([entry]), runtimeCardTypesSource([{ type: entry.type, class: entry.class }]), 'its texts change nothing about its class')
})

test('the existing projection check rejects stale card copy while preserving exact type approval', () => {
  const entry = { type: 'fixture_copy', class: 'live browser card', copy: { show_page: 'Synthetic show' } }
  const generated = 'packages/kernel-client/src/runtime-card-copy.ts', types = 'packages/kernel-client/src/runtime-card-types.ts'
  const ctx = fixture([entry], [syntheticDecision(entry.type, entry.class)])
  ctx.root = true
  ctx.files.push(generated, types)
  const source = ctx.read, read = file => file === types ? runtimeCardTypesSource([entry]) : source(file), stale = runtimeCardCopySource([entry])
  ctx.read = file => file === generated ? stale : read(file)
  assert.deepEqual(check.scan(ctx), [])
  entry.copy.show_page = 'Synthetic changed'
  assert.ok(check.scan(ctx).some(f => f.file === generated && f.what.includes('projection')))
  ctx.read = file => file === generated ? runtimeCardCopySource([entry]) : read(file)
  assert.deepEqual(check.scan(ctx), [])
  ctx.read = file => file === generated ? runtimeCardCopySource([entry]) : file === decisionsFile ? '[]' : read(file)
  assert.ok(check.scan(ctx).some(f => f.what.includes("Miguel decision")))
})

test('card copy metadata rejects invalid or empty labels', () => {
  for (const copy of [null, [], { show_page: '' }, { show_page: 3 }]) {
    const entry = { type: 'fixture_copy', class: 'live browser card', copy }
    assert.ok(check.scan(fixture([entry], [syntheticDecision(entry.type, entry.class)])).some(f => f.what.includes('copy')))
  }
})

test('lower-half kernel files under apps/kernel/base/src are scanned and runtime_session exemption follows the move', () => {
  const rogue = 'apps/kernel/base/src/app/rogue_card.rs'
  const ctx = fixture([])
  ctx.files.push(rogue, 'apps/kernel/base/src/session/runtime_session.rs')
  const read = ctx.read
  ctx.read = name => {
    if (name === rogue) {
      return [
        'fn a() { session.active_interactions.push(raw); }',
        'fn b() { interaction.with_card_type("fixture_lower_unregistered"); }',
        'fn c() { let _ = InteractionSurface::PaneStatus; }',
      ].join('\n')
    }
    if (name === 'apps/kernel/base/src/session/runtime_session.rs') {
      return 'fn record(&mut self, card: LiveRoomInteraction) { self.active_interactions.push(card); }\n'
    }
    return read(name)
  }
  const findings = check.scan(ctx)
  assert.ok(findings.some(f => f.file === rogue && f.what === 'adds a card outside its registry'))
  assert.ok(findings.some(f => f.file === rogue && f.what.includes('fixture_lower_unregistered')))
  assert.ok(findings.some(f => f.file === rogue && f.what.includes('pane status admission')))
  assert.ok(!findings.some(f => f.file === 'apps/kernel/base/src/session/runtime_session.rs'))
})
