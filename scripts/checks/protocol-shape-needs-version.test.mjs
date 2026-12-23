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
