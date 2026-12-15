import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './protocol-shape-needs-version.mjs'

const TYPES = 'apps/kernel/src/local/api/types/agent.rs'
const VERSION = 'apps/kernel/src/local/api/types.rs'
const SNAPSHOT = 'apps/kernel/src/local/api/tests/protocol_shapes/agent-1.json'
const struct = fields => `#[derive(Serialize)]\npub struct Agent {\n${fields.map(f => `    pub ${f}: u32,\n`).join('')}}\n`
const version = n => `pub const LOCAL_DAEMON_PROTOCOL_VERSION: u32 = ${n};\n`
const base = () => ({ [TYPES]: struct(['id']), [VERSION]: version(10), [SNAPSHOT]: '{"hash":"a"}\n' })

test('a change that leaves the wire alone passes', () => {
  const r = makeRepo(base())
  r.write(TYPES, `// the agent\n${struct(['id'])}`)
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('a new serialized field without a version bump is red and names the constant', () => {
  const r = makeRepo(base())
  r.write(TYPES, struct(['id', 'done_text']))
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /types\/agent\.rs:4: changes a serialized shape .*without raising LOCAL_DAEMON_PROTOCOL_VERSION\. Root fix: raise the protocol constant named here/)
  r.dispose()
})

test('a bump without a snapshot update is red', () => {
  const r = makeRepo(base())
  r.write(TYPES, struct(['id', 'done_text']))
  r.write(VERSION, version(11))
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /raises LOCAL_DAEMON_PROTOCOL_VERSION, but no protocol snapshot changed/)
  r.dispose()
})

test('a field, the bump and the snapshot together pass', () => {
  const r = makeRepo(base())
  r.write(TYPES, struct(['id', 'done_text']))
  r.write(VERSION, version(11))
  r.write(SNAPSHOT, '{"hash":"b"}\n')
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('the relay peer protocol has its own constant', () => {
  const peer = 'apps/kernel/src/transport/relay_peer.rs'
  const r = makeRepo({ [peer]: `${struct(['id'])}pub const RELAY_PEER_PROTOCOL_VERSION: u32 = 5;\n` })
  r.write(peer, `${struct(['id', 'extra'])}pub const RELAY_PEER_PROTOCOL_VERSION: u32 = 5;\n`)
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /without raising RELAY_PEER_PROTOCOL_VERSION/)
  r.dispose()
})

test('a change committed on a branch is judged against the merge base too', () => {
  const r = makeRepo(base())
  r.write(TYPES, struct(['id', 'done_text']))
  r.commit('add field')
  assert.equal(r.run(check.name).status, 1)
  r.dispose()
})

const PEER = 'apps/kernel/src/transport/relay_peer.rs'
const peerFile = (variantFields, constant = 447) => `pub const RELAY_PEER_PROTOCOL_VERSION: u32 = ${constant};
#[derive(Serialize, Deserialize)]
pub enum LeasedWatchedProcessAction {
    Start {
${variantFields.map(f => `        ${f},\n`).join('')}    },
    Query {
        wake_id: String,
    },
}
impl LeasedWatchedProcessAction {
    fn describe(&self) -> String {
        let cwd: Option<String> = None;
        format!("{cwd:?}")
    }
}
`
const peerBase = () => ({ [PEER]: peerFile(['wake: AgentWake', 'cwd: Option<String>']) })

test('a field-only edit inside an existing enum variant without a bump is red', () => {
  for (const edited of [['wake: AgentWake', 'cwd: Option<PathBuf>'], ['wake: AgentWake', 'cwd: Option<String>', 'binding: Binding'], ['wake: AgentWake']]) {
    const r = makeRepo(peerBase())
    r.write(PEER, peerFile(edited))
    const result = r.run(check.name)
    assert.equal(result.status, 1, edited.join())
    assert.match(result.text, /relay_peer\.rs:\d+: changes a serialized shape .*without raising RELAY_PEER_PROTOCOL_VERSION/)
    r.dispose()
  }
})

test('a variant field edit with the version raised passes, and reordering its fields or editing a function body does not need one', () => {
  let r = makeRepo(peerBase())
  r.write(PEER, peerFile(['wake: AgentWake', 'cwd: Option<PathBuf>'], 448))
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
  r = makeRepo(peerBase())
  r.write(PEER, peerFile(['cwd: Option<String>', 'wake: AgentWake']).replace('let cwd: Option<String> = None;', 'let cwd: Option<u8> = None;'))
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('a version that is not higher than at the base is not a bump', () => {
  const snapshotRepo = (value, reformat) => {
    const r = makeRepo({ ...base(), [VERSION]: version(value) })
    r.write(TYPES, struct(['id', 'done_text']))
    r.write(VERSION, reformat ? `pub const LOCAL_DAEMON_PROTOCOL_VERSION : u32   = ${value} ;\n` : version(value === 10 ? 9 : value))
    r.write(SNAPSHOT, '{"hash":"b"}\n')
    return r
  }
  const same = snapshotRepo(10, true)
  assert.match(same.run(check.name).text, /LOCAL_DAEMON_PROTOCOL_VERSION is 10 now, 10 at the base\).*without raising LOCAL_DAEMON_PROTOCOL_VERSION/)
  same.dispose()
  const lowered = snapshotRepo(10, false)
  assert.match(lowered.run(check.name).text, /LOCAL_DAEMON_PROTOCOL_VERSION is 9 now, 10 at the base\).*without raising/)
  lowered.dispose()
})

test('a serialized type moved between protocol modules passes, a field changed in the move is red', () => {
  const other = 'apps/kernel/src/local/api/types/agent_lifecycle.rs'
  const r = makeRepo({ ...base(), [other]: '// lifecycle\n' })
  r.write(TYPES, '// the agent type moved out\n')
  r.write(other, struct(['id']))
  assert.equal(r.run(check.name).status, 0)
  r.write(other, struct(['id', 'done_text']))
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /agent_lifecycle\.rs:4: changes a serialized shape \(1 field/)
  r.dispose()
})

function makeUnionRepo({ mainVersion = 10, unionVersion = 11 } = {}) {
  const r = makeRepo({ ...base(), [VERSION]: version(mainVersion) })
  r.git('switch', '-c', 'landing18-oss')
  r.write(TYPES, struct(['id', 'union_field']))
  r.write(VERSION, version(unionVersion))
  r.write(SNAPSHOT, '{"hash":"u1"}\n')
  const union = r.commit('union protocol change')
  r.git('switch', '-c', 'pr-feature')
  return { r, union }
}

test('a union-based PR does not need a redundant bump when the union already bumped above main, but still needs a snapshot update', t => {
  const { r, union } = makeUnionRepo({ mainVersion: 10, unionVersion: 11 })
  t.after(r.dispose)
  r.write(TYPES, struct(['id', 'union_field', 'pr_field']))
  const noSnapshot = r.run(check.name, { base: union })
  assert.equal(noSnapshot.status, 1, noSnapshot.text)
  assert.match(noSnapshot.text, /LOCAL_DAEMON_PROTOCOL_VERSION is 11 now, 10 at main\).*but no protocol snapshot changed/)

  r.write(SNAPSHOT, '{"hash":"u2"}\n')
  const withSnapshot = r.run(check.name, { base: union })
  assert.equal(withSnapshot.status, 0, withSnapshot.text)

  r.write(VERSION, version(10))
  const lowered = r.run(check.name, { base: union })
  assert.equal(lowered.status, 1, lowered.text)
  assert.match(lowered.text, /LOCAL_DAEMON_PROTOCOL_VERSION is 10 now, 10 at main\).*without raising LOCAL_DAEMON_PROTOCOL_VERSION/)
})

test('a union-based PR still fails when the union has not bumped above main or main caught up', t => {
  const unbumped = makeUnionRepo({ mainVersion: 10, unionVersion: 10 })
  t.after(unbumped.r.dispose)
  unbumped.r.write(TYPES, struct(['id', 'union_field', 'pr_field']))
  unbumped.r.write(SNAPSHOT, '{"hash":"u2"}\n')
  const unbumpedResult = unbumped.r.run(check.name, { base: unbumped.union })
  assert.equal(unbumpedResult.status, 1, unbumpedResult.text)
  assert.match(unbumpedResult.text, /LOCAL_DAEMON_PROTOCOL_VERSION is 10 now, 10 at main\).*without raising LOCAL_DAEMON_PROTOCOL_VERSION/)

  const caughtUp = makeUnionRepo({ mainVersion: 10, unionVersion: 11 })
  t.after(caughtUp.r.dispose)
  caughtUp.r.git('switch', 'main')
  caughtUp.r.write(VERSION, version(11))
  caughtUp.r.commit('main also bumped to 11')
  caughtUp.r.git('switch', 'pr-feature')
  caughtUp.r.write(TYPES, struct(['id', 'union_field', 'pr_field']))
  caughtUp.r.write(SNAPSHOT, '{"hash":"u2"}\n')
  const staleUnion = caughtUp.r.run(check.name, { base: caughtUp.union })
  assert.equal(staleUnion.status, 1, staleUnion.text)
  assert.match(staleUnion.text, /LOCAL_DAEMON_PROTOCOL_VERSION is 11 now, 11 at main\).*without raising LOCAL_DAEMON_PROTOCOL_VERSION/)

  caughtUp.r.write(VERSION, version(12))
  assert.equal(caughtUp.r.run(check.name, { base: caughtUp.union }).status, 0)
})

test('a push to main still compares against the previous main commit, not main itself', t => {
  const r = makeRepo(base())
  t.after(r.dispose)
  const before = r.base
  r.write(TYPES, struct(['id', 'done_text']))
  r.write(VERSION, version(11))
  r.write(SNAPSHOT, '{"hash":"b"}\n')
  r.commit('bump on main')
  assert.equal(r.run(check.name, { base: before }).status, 0)
})

test('a union-based PR checks RELAY_PEER_PROTOCOL_VERSION against main too', t => {
  const r = makeRepo(peerBase())
  t.after(r.dispose)
  r.git('switch', '-c', 'landing18-oss')
  r.write(PEER, peerFile(['wake: AgentWake', 'cwd: Option<PathBuf>'], 448))
  const union = r.commit('union relay peer bump')
  r.git('switch', '-c', 'pr-relay')
  r.write(PEER, peerFile(['wake: AgentWake', 'cwd: Option<PathBuf>', 'binding: Binding'], 448))
  assert.equal(r.run(check.name, { base: union }).status, 0)

  r.write(PEER, peerFile(['wake: AgentWake', 'cwd: Option<PathBuf>', 'binding: Binding'], 447))
  const lowered = r.run(check.name, { base: union })
  assert.equal(lowered.status, 1, lowered.text)
  assert.match(lowered.text, /RELAY_PEER_PROTOCOL_VERSION is 447 now, 447 at main\).*without raising RELAY_PEER_PROTOCOL_VERSION/)
})

test('a union-based PR in a clone compares against origin/main even without a local main branch', t => {
  const { r, union } = makeUnionRepo({ mainVersion: 10, unionVersion: 11 })
  t.after(r.dispose)
  r.write(TYPES, struct(['id', 'union_field', 'pr_field']))
  r.write(SNAPSHOT, '{"hash":"u2"}\n')
  r.commit('pr adds field and snapshot on union')

  const clone = mkdtempSync(join(tmpdir(), 'rule-check-union-clone-'))
  t.after(() => rmSync(clone, { recursive: true, force: true }))
  const git = (...args) => execFileSync('git', args, { cwd: clone, encoding: 'utf8', stdio: 'pipe' }).trim()
  git('clone', '-q', '--single-branch', '--branch', 'pr-feature', r.root, '.')
  assert.throws(() => git('rev-parse', '--verify', 'refs/heads/main'))
  assert.throws(() => git('rev-parse', '--verify', 'refs/remotes/origin/main'))

  const out = execFileSync(process.execPath, [new URL('./run.mjs', import.meta.url).pathname, '--root', clone, '--only', check.name], {
    env: { ...process.env, CI: 'true', CHARIOX_BOUNDARY_BASE: union },
    encoding: 'utf8',
    stdio: 'pipe',
  })
  assert.match(out, /lint:rules: ok/)
})

test('a stale origin/main fails closed for both union-based and explicit-main checks instead of relaxing the baseline', t => {
  const { r, union } = makeUnionRepo({ mainVersion: 10, unionVersion: 11 })
  t.after(r.dispose)
  r.write(TYPES, struct(['id', 'union_field', 'pr_field']))
  r.write(SNAPSHOT, '{"hash":"u2"}\n')
  r.commit('pr adds field and snapshot on union')

  const clone = mkdtempSync(join(tmpdir(), 'rule-check-stale-origin-'))
  t.after(() => rmSync(clone, { recursive: true, force: true }))
  const git = (...args) => execFileSync('git', args, { cwd: clone, encoding: 'utf8', stdio: 'pipe' }).trim()
  git('clone', '-q', r.root, '.')
  git('checkout', '-q', 'pr-feature')

  // Advance remote main to v11 (catching up to the union) without fetching in clone.
  r.git('switch', 'main')
  r.write(VERSION, version(11))
  const newMain = r.commit('remote main caught up to 11')

  const runCheck = baseCommit => {
    try {
      const stdout = execFileSync(process.execPath, [new URL('./run.mjs', import.meta.url).pathname, '--root', clone, '--only', check.name], {
        env: { ...process.env, CHARIOX_BOUNDARY_BASE: baseCommit },
        encoding: 'utf8',
        stdio: 'pipe',
      })
      return { status: 0, text: stdout }
    } catch (error) {
      return { status: error.status ?? 1, text: `${error.stdout ?? ''}${error.stderr ?? ''}` }
    }
  }

  // Case 1: union-based check must reject stale origin/main rather than falsely passing against v10.
  const staleUnion = runCheck(union)
  assert.equal(staleUnion.status, 1, staleUnion.text)
  assert.match(staleUnion.text, /origin\/main is stale/)

  // Case 2: explicit newer main commit with stale origin/main must also fail closed rather than comparing against stale M1.
  git('fetch', '-q', 'origin', newMain)
  git('checkout', '-q', '-b', 'pr-on-new-main', newMain)
  execFileSync(process.execPath, ['-e', `require('node:fs').writeFileSync(${JSON.stringify(join(clone, TYPES))}, ${JSON.stringify(struct(['id', 'after_m2']))})`])
  execFileSync(process.execPath, ['-e', `require('node:fs').writeFileSync(${JSON.stringify(join(clone, SNAPSHOT))}, '{"hash":"m2"}\\n')`])
  const staleExplicitMain = runCheck(newMain)
  assert.equal(staleExplicitMain.status, 1, staleExplicitMain.text)
  assert.match(staleExplicitMain.text, /origin\/main is stale/)

  // Once origin/main is fetched, the explicit-main unbumped wire change is properly caught as missing a version bump.
  git('fetch', '-q', '--no-tags', 'origin', '+refs/heads/main:refs/remotes/origin/main')
  const freshExplicitMain = runCheck(newMain)
  assert.equal(freshExplicitMain.status, 1, freshExplicitMain.text)
  assert.match(freshExplicitMain.text, /LOCAL_DAEMON_PROTOCOL_VERSION is 11 now, 11 at the base\).*without raising/)

  // Case 3: when origin is configured but unreachable, do not fall back to local refs/heads/main.
  git('remote', 'set-url', 'origin', join(clone, 'missing-remote.git'))
  git('update-ref', '-d', 'refs/remotes/origin/main')
  const brokenOrigin = runCheck(newMain)
  assert.equal(brokenOrigin.status, 1, brokenOrigin.text)
  assert.match(brokenOrigin.text, /Cannot (resolve local baseline|verify the baseline)/)
})
