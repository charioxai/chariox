import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './protocol-shape-needs-version.mjs'

const TYPES = 'apps/kernel/base/src/local/api/types/agent.rs'
const VERSION = 'apps/kernel/base/src/local/api/types.rs'
const SNAPSHOT = 'apps/kernel/base/src/local/api/tests/protocol_shapes/agent-1.json'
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
  const peer = 'apps/kernel/base/src/transport/relay_peer.rs'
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

const PEER = 'apps/kernel/base/src/transport/relay_peer.rs'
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
  const other = 'apps/kernel/base/src/local/api/types/agent_lifecycle.rs'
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

function makeUnionRepo({ mainVersion = 1040, unionVersion = 1041 } = {}) {
  const r = makeRepo({ ...base(), [VERSION]: version(mainVersion) })
  r.git('switch', '-c', 'landing21-oss')
  r.write(TYPES, struct(['id', 'union_field']))
  r.write(VERSION, version(unionVersion))
  r.write(SNAPSHOT, '{"hash":"u1"}\n')
  const union = r.commit('landing branch protocol change')
  r.git('switch', '-c', 'pr-feature')
  return { r, union }
}

test('a PR targeting a non-main landing branch at 1041 must bump to 1042 when changing a wire shape (1041 -> 1041 fails even while main is 1040)', t => {
  const { r, union } = makeUnionRepo({ mainVersion: 1040, unionVersion: 1041 })
  t.after(r.dispose)
  r.write(TYPES, struct(['id', 'union_field', 'pr_field']))
  r.write(SNAPSHOT, '{"hash":"u2"}\n')
  const unbumped = r.run(check.name, { base: union })
  assert.equal(unbumped.status, 1, unbumped.text)
  assert.match(unbumped.text, /LOCAL_DAEMON_PROTOCOL_VERSION is 1041 now, 1041 at the base\).*without raising LOCAL_DAEMON_PROTOCOL_VERSION/)

  r.write(VERSION, version(1042))
  const bumped = r.run(check.name, { base: union })
  assert.equal(bumped.status, 0, bumped.text)
})

test('a PR targeting a non-main landing branch at 1041 with a bump to 1042 still requires a snapshot update', t => {
  const { r, union } = makeUnionRepo({ mainVersion: 1040, unionVersion: 1041 })
  t.after(r.dispose)
  r.write(TYPES, struct(['id', 'union_field', 'pr_field']))
  r.write(VERSION, version(1042))
  const noSnapshot = r.run(check.name, { base: union })
  assert.equal(noSnapshot.status, 1, noSnapshot.text)
  assert.match(noSnapshot.text, /LOCAL_DAEMON_PROTOCOL_VERSION is 1042 now, 1041 at the base\).*but no protocol snapshot changed/)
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

test('a PR targeting a non-main landing branch checks RELAY_PEER_PROTOCOL_VERSION against its target base too', t => {
  const r = makeRepo(peerBase())
  t.after(r.dispose)
  r.git('switch', '-c', 'landing21-oss')
  r.write(PEER, peerFile(['wake: AgentWake', 'cwd: Option<PathBuf>'], 448))
  const union = r.commit('landing branch relay peer bump')
  r.git('switch', '-c', 'pr-relay')
  r.write(PEER, peerFile(['wake: AgentWake', 'cwd: Option<PathBuf>', 'binding: Binding'], 448))
  const unbumped = r.run(check.name, { base: union })
  assert.equal(unbumped.status, 1, unbumped.text)
  assert.match(unbumped.text, /RELAY_PEER_PROTOCOL_VERSION is 448 now, 448 at the base\).*without raising RELAY_PEER_PROTOCOL_VERSION/)

  r.write(PEER, peerFile(['wake: AgentWake', 'cwd: Option<PathBuf>', 'binding: Binding'], 449))
  assert.equal(r.run(check.name, { base: union }).status, 0)
})

test('a PR in a single-branch clone targeting a non-main landing branch checks against CHARIOX_BOUNDARY_BASE without local main', t => {
  const { r, union } = makeUnionRepo({ mainVersion: 1040, unionVersion: 1041 })
  t.after(r.dispose)
  r.write(TYPES, struct(['id', 'union_field', 'pr_field']))
  r.write(SNAPSHOT, '{"hash":"u2"}\n')
  r.commit('pr adds field without bumping above 1041')

  const clone = mkdtempSync(join(tmpdir(), 'rule-check-union-clone-'))
  t.after(() => rmSync(clone, { recursive: true, force: true }))
  const git = (...args) => execFileSync('git', args, { cwd: clone, encoding: 'utf8', stdio: 'pipe' }).trim()
  git('clone', '-q', '--single-branch', '--branch', 'pr-feature', r.root, '.')
  assert.throws(() => git('rev-parse', '--verify', 'refs/heads/main'))
  assert.throws(() => git('rev-parse', '--verify', 'refs/remotes/origin/main'))

  const runCheck = () => {
    try {
      const stdout = execFileSync(process.execPath, [new URL('./run.mjs', import.meta.url).pathname, '--root', clone, '--only', check.name], {
        env: { ...process.env, CI: 'true', CHARIOX_BOUNDARY_BASE: union },
        encoding: 'utf8',
        stdio: 'pipe',
      })
      return { status: 0, text: stdout }
    } catch (error) {
      return { status: error.status ?? 1, text: `${error.stdout ?? ''}${error.stderr ?? ''}` }
    }
  }

  const unbumped = runCheck()
  assert.equal(unbumped.status, 1, unbumped.text)
  assert.match(unbumped.text, /LOCAL_DAEMON_PROTOCOL_VERSION is 1041 now, 1041 at the base\).*without raising/)

  execFileSync(process.execPath, ['-e', `require('node:fs').writeFileSync(${JSON.stringify(join(clone, VERSION))}, ${JSON.stringify(version(1042))})`])
  const bumped = runCheck()
  assert.equal(bumped.status, 0, bumped.text)
  assert.match(bumped.text, /lint:rules: ok/)
})

test('a stale origin/main fails closed when the check uses origin/main as its baseline', t => {
  const { r } = makeUnionRepo({ mainVersion: 1040, unionVersion: 1041 })
  t.after(r.dispose)

  const clone = mkdtempSync(join(tmpdir(), 'rule-check-stale-origin-'))
  t.after(() => rmSync(clone, { recursive: true, force: true }))
  const git = (...args) => execFileSync('git', args, { cwd: clone, encoding: 'utf8', stdio: 'pipe' }).trim()
  git('clone', '-q', r.root, '.')
  git('checkout', '-q', '-b', 'pr-on-main', 'origin/main')
  execFileSync(process.execPath, ['-e', `require('node:fs').writeFileSync(${JSON.stringify(join(clone, TYPES))}, ${JSON.stringify(struct(['id', 'after_m1']))})`])
  execFileSync(process.execPath, ['-e', `require('node:fs').writeFileSync(${JSON.stringify(join(clone, SNAPSHOT))}, '{"hash":"m1"}\\n')`])

  // Advance remote main to v1041 without fetching in clone.
  r.git('switch', 'main')
  r.write(VERSION, version(1041))
  r.commit('remote main advanced to 1041')

  const runCheck = envExtra => {
    try {
      const stdout = execFileSync(process.execPath, [new URL('./run.mjs', import.meta.url).pathname, '--root', clone, '--only', check.name], {
        env: { ...process.env, ...envExtra },
        encoding: 'utf8',
        stdio: 'pipe',
      })
      return { status: 0, text: stdout }
    } catch (error) {
      return { status: error.status ?? 1, text: `${error.stdout ?? ''}${error.stderr ?? ''}` }
    }
  }

  const stale = runCheck({ CHARIOX_BOUNDARY_BASE: 'origin/main' })
  assert.equal(stale.status, 1, stale.text)
  assert.match(stale.text, /origin\/main is stale/)

  git('fetch', '-q', '--no-tags', 'origin', '+refs/heads/main:refs/remotes/origin/main')
  const fresh = runCheck({ CHARIOX_BOUNDARY_BASE: 'origin/main' })
  assert.equal(fresh.status, 1, fresh.text)
  assert.match(fresh.text, /LOCAL_DAEMON_PROTOCOL_VERSION is 1040 now, 1041 at the base\).*without raising/)
})

test('moving protocol files into apps/kernel/base/src and widening pub(crate) to pub passes, while a real field change in the moved file stays red', t => {
  const oldVersion = 'apps/kernel/src/local/api/types.rs'
  const newVersion = 'apps/kernel/base/src/local/api/types.rs'
  const oldTypes = 'apps/kernel/src/local/api/types/agent.rs'
  const newTypes = 'apps/kernel/base/src/local/api/types/agent.rs'
  const oldPeer = 'apps/kernel/src/transport/relay_peer.rs'
  const newPeer = 'apps/kernel/base/src/transport/relay_peer.rs'
  const oldSnapshot = 'apps/kernel/src/local/api/tests/protocol_shapes/agent-1.json'
  const newSnapshot = 'apps/kernel/base/src/local/api/tests/protocol_shapes/agent-1.json'
  const oldGrant = 'apps/kernel/src/runtime/state/sudo/limit_grant.rs'
  const newGrant = 'apps/kernel/base/src/boundary_types.rs'
  const grantDecl = 'pub struct LimitGrant {\n    pub scope: LimitScope,\n    pub machines_at_once: Option<u32>,\n}\n'
  const beforeStruct = '#[derive(Serialize)]\npub struct Agent {\n    pub(crate) id: u32,\n    pub grant: Option<crate::runtime::state::LimitGrant>,\n}\n'
  const movedStruct = '#[derive(Serialize)]\npub struct Agent {\n    pub id: u32,\n    pub grant: Option<crate::boundary_types::LimitGrant>,\n}\n'
  const beforePeer = 'pub const RELAY_PEER_PROTOCOL_VERSION: u32 = 469;\n#[derive(Serialize)]\npub struct PeerInfo {\n    pub(crate) id: String,\n}\n'
  const movedPeer = 'pub const RELAY_PEER_PROTOCOL_VERSION: u32 = 469;\n#[derive(Serialize)]\npub struct PeerInfo {\n    pub id: String,\n}\n'

  const r = makeRepo({
    [oldVersion]: version(1099),
    [oldTypes]: beforeStruct,
    [oldPeer]: beforePeer,
    [oldSnapshot]: '{"hash":"a"}\n',
    [oldGrant]: grantDecl,
  })
  t.after(r.dispose)

  for (const [from, to, content] of [
    [oldVersion, newVersion, version(1099)],
    [oldTypes, newTypes, movedStruct],
    [oldPeer, newPeer, movedPeer],
    [oldSnapshot, newSnapshot, '{"hash":"a"}\n'],
  ]) {
    r.git('rm', '-q', from)
    r.write(to, content)
  }
  // Old path becomes a re-export and new path holds the identical declaration.
  r.write(oldGrant, 'pub use chariox_kernel_base::boundary_types::LimitGrant;\n')
  r.write(newGrant, grantDecl)
  const pureMove = r.run(check.name)
  assert.equal(pureMove.status, 0, pureMove.text)

  // Adding a field in the moved lower-half file must still require raising LOCAL_DAEMON_PROTOCOL_VERSION (knowing base=1099).
  r.write(newTypes, movedStruct.replace('}\n', '    pub extra: String,\n}\n'))
  const added = r.run(check.name)
  assert.equal(added.status, 1, added.text)
  assert.match(added.text, /base\/src\/local\/api\/types\/agent\.rs:5: changes a serialized shape .*LOCAL_DAEMON_PROTOCOL_VERSION is 1099 now, 1099 at the base.*without raising LOCAL_DAEMON_PROTOCOL_VERSION/)

  // Changing a field type in the moved lower-half file must stay red.
  r.write(newTypes, movedStruct.replace('pub id: u32,', 'pub id: u64,'))
  const changed = r.run(check.name)
  assert.equal(changed.status, 1, changed.text)
  assert.match(changed.text, /LOCAL_DAEMON_PROTOCOL_VERSION is 1099 now, 1099 at the base.*without raising/)

  // Removing a field in the moved lower-half file must stay red.
  r.write(newTypes, '#[derive(Serialize)]\npub struct Agent {\n    pub id: u32,\n}\n')
  const removed = r.run(check.name)
  assert.equal(removed.status, 1, removed.text)
  assert.match(removed.text, /without raising LOCAL_DAEMON_PROTOCOL_VERSION/)

  // Raising LOCAL_DAEMON_PROTOCOL_VERSION in the moved file + updating the moved snapshot passes.
  r.write(newVersion, version(1100))
  r.write(newSnapshot, '{"hash":"b"}\n')
  assert.equal(r.run(check.name).status, 0)

  // A real field addition in the moved relay_peer.rs must still require raising RELAY_PEER_PROTOCOL_VERSION (knowing base=469).
  r.write(newPeer, movedPeer.replace('}\n', '    pub added: bool,\n}\n'))
  const peerRed = r.run(check.name)
  assert.equal(peerRed.status, 1, peerRed.text)
  assert.match(peerRed.text, /RELAY_PEER_PROTOCOL_VERSION is 469 now, 469 at the base.*without raising RELAY_PEER_PROTOCOL_VERSION/)
})

test('switching external crate paths or same-named kernel types stays red, while a verified type move with identical shape passes', t => {
  // 1. External crate path change (`chrono::DateTime` -> `time::DateTime`) must stay red.
  const ext = makeRepo({
    [VERSION]: version(10),
    [TYPES]: '#[derive(Serialize)]\npub struct Event {\n    pub at: chrono::DateTime<Utc>,\n}\n',
    [SNAPSHOT]: '{"hash":"a"}\n',
  })
  t.after(ext.dispose)
  ext.write(TYPES, '#[derive(Serialize)]\npub struct Event {\n    pub at: time::DateTime<Utc>,\n}\n')
  const extRed = ext.run(check.name)
  assert.equal(extRed.status, 1, extRed.text)
  assert.match(extRed.text, /without raising LOCAL_DAEMON_PROTOCOL_VERSION/)

  // 2. Switching `crate::a::Kind` to `crate::b::Kind` when `crate::a::Kind` still exists (different type, same name) must stay red.
  const sameName = makeRepo({
    [VERSION]: version(10),
    [TYPES]: '#[derive(Serialize)]\npub struct Item {\n    pub kind: crate::a::Kind,\n}\n',
    [SNAPSHOT]: '{"hash":"a"}\n',
    'apps/kernel/base/src/a.rs': 'pub enum Kind {\n    Alpha,\n}\n',
    'apps/kernel/base/src/b.rs': 'pub enum Kind {\n    Alpha,\n}\n',
  })
  t.after(sameName.dispose)
  sameName.write(TYPES, '#[derive(Serialize)]\npub struct Item {\n    pub kind: crate::b::Kind,\n}\n')
  const sameNameRed = sameName.run(check.name)
  assert.equal(sameNameRed.status, 1, sameNameRed.text)
  assert.match(sameNameRed.text, /without raising LOCAL_DAEMON_PROTOCOL_VERSION/)

  // 3. Moving `crate::a::Kind` to `crate::b::Kind` while changing Kind's own wire shape must stay red.
  const changedMove = makeRepo({
    [VERSION]: version(10),
    [TYPES]: '#[derive(Serialize)]\npub struct Item {\n    pub kind: crate::a::Kind,\n}\n',
    [SNAPSHOT]: '{"hash":"a"}\n',
    'apps/kernel/src/a.rs': 'pub enum Kind {\n    Alpha,\n}\n',
  })
  t.after(changedMove.dispose)
  changedMove.git('rm', '-q', 'apps/kernel/src/a.rs')
  changedMove.write('apps/kernel/base/src/b.rs', 'pub enum Kind {\n    Alpha,\n    Beta,\n}\n')
  changedMove.write(TYPES, '#[derive(Serialize)]\npub struct Item {\n    pub kind: crate::b::Kind,\n}\n')
  const changedMoveRed = changedMove.run(check.name)
  assert.equal(changedMoveRed.status, 1, changedMoveRed.text)
  assert.match(changedMoveRed.text, /without raising LOCAL_DAEMON_PROTOCOL_VERSION/)

  // 4. Deleting `crate::a::Kind` and moving the identical declaration to `crate::b::Kind` passes.
  changedMove.write('apps/kernel/base/src/b.rs', 'pub enum Kind {\n    Alpha,\n}\n')
  const verifiedMove = changedMove.run(check.name)
  assert.equal(verifiedMove.status, 0, verifiedMove.text)
})
