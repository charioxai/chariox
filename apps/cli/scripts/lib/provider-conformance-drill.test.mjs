import assert from 'node:assert/strict'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'
import { EXTENDED_CELLS } from './provider-conformance-cells-extended.mjs'
import { linkProfilesOnKernel, repoRoot, resolveDisposableAccountProfile } from './provider-conformance-harness.mjs'

test('PC-22 unwraps listed.page.sessions and returns N/A without live import parity', async () => {
  const res = await EXTENDED_CELLS['PC-22']({
    provider: 'antigravity',
    model: 'gemini-4-carbon',
    client: {
      async send(req) {
        if (req.RefreshExternalProviderSessions) return { Ok: null }
        if (req.ListExternalProviderSessions) {
          return {
            ExternalProviderSessionsListed: {
              page: {
                sessions: [
                  { external_session_id: 'ext-1', title: 'Sample external session' },
                ],
              },
            },
          }
        }
        throw new Error(`unexpected request: ${JSON.stringify(req)}`)
      },
    },
  })
  assert.equal(res.status, 'N/A')
  assert.equal(res.evidence.discoveredCount, 1)
  assert.equal(res.evidence.sampleId, 'ext-1')
  assert.equal(res.evidence.importParityVerified, false)
})

test('PC-30 fails when native TUI launcher is missing and returns N/A without live PTY when present', async () => {
  const missing = await EXTENDED_CELLS['PC-30']({
    provider: 'antigravity',
    model: 'gemini-4-carbon',
    repoRoot,
    cliBinary: null,
  })
  assert.equal(missing.status, 'FAIL')
  assert.equal(missing.evidence.hasLauncherSource, false)

  const present = await EXTENDED_CELLS['PC-30']({
    provider: 'codex',
    model: 'gpt-6-luna',
    repoRoot,
    cliBinary: null,
  })
  assert.equal(present.status, 'N/A')
  assert.equal(present.evidence.hasLauncherSource, true)
  assert.equal(present.evidence.livePtyVerified, false)
})

test('PC-31 returns N/A when --remote-machine is omitted even if remote aliases are advertised', async () => {
  const res = await EXTENDED_CELLS['PC-31']({
    provider: 'codex',
    model: 'gpt-6-luna',
    remoteMachine: null,
    client: {
      async send() {
        return {
          ProviderCatalog: {
            catalog: {
              all: [{ id: 'codex', remote_machine_aliases: ['worker-a'] }],
            },
          },
        }
      },
    },
  })
  assert.equal(res.status, 'N/A')
  assert.deepEqual(res.evidence.remoteAliases, ['worker-a'])
  assert.equal(res.evidence.liveLeasedTurnExecuted, false)
})

test('PC-32 returns N/A when --with-slice is omitted', async () => {
  const res = await EXTENDED_CELLS['PC-32']({
    provider: 'antigravity',
    model: 'gemini-4-carbon',
    withSlice: false,
  })
  assert.equal(res.status, 'N/A')
  assert.equal(res.evidence.withSlice, false)
})

test('Appendix A summary counts in docs/PROVIDER_CONFORMANCE.md match the 34-row table', async () => {
  const doc = await readFile(path.join(repoRoot, 'docs/PROVIDER_CONFORMANCE.md'), 'utf8')
  const lines = doc.split('\n')
  const cols = ['codex', 'claude-p', 'opencode', 'antigravity']
  const counts = Object.fromEntries(cols.map((c) => [c, { PASS: 0, FAIL: 0, 'N/A': 0 }]))
  let rowCount = 0
  for (const line of lines) {
    if (/^\| PC-\d{2} \|/.test(line)) {
      const cells = line.split('|').slice(1, -1).map((s) => s.trim().replaceAll('**', ''))
      rowCount += 1
      cols.forEach((col, i) => {
        counts[col][cells[2 + i]] += 1
      })
    }
  }
  assert.equal(rowCount, 34)
  for (const col of cols) {
    const c = counts[col]
    const expected = `**${c.PASS} PASS, ${c.FAIL} FAIL, ${c['N/A']} N/A**`
    assert.ok(doc.includes(expected), `summary missing ${col}: ${expected}`)
  }
})

test('linkProfilesOnKernel enrolls --claude-token-file cleanly and surfaces errors instead of swallowing them', async (t) => {
  const tmpDir = await mkdtemp(path.join(os.tmpdir(), 'pc-claude-tok-'))
  t.after(() => rm(tmpDir, { recursive: true, force: true }))
  const tokenFile = path.join(tmpDir, 'token.txt')
  await writeFile(tokenFile, 'sk-ant-oat01-test-token-value-1234567890\n')

  const calls = []
  const linked = await linkProfilesOnKernel(
    {
      async send(req) {
        const key = Object.keys(req)[0]
        calls.push(key)
        if (key === 'GetCredentialVaultStatus') return { CredentialVaultStatus: { status: { unlocked: true } } }
        if (key === 'CreateProviderAccountProfile') return { ProviderAccountProfile: { profile: { profile_id: 'claude-tok-1' } } }
        if (key === 'SetProviderAccountCredential') return { ProviderAccountCredentialStored: { profile_id: 'claude-tok-1' } }
        if (key === 'RefreshProviderAccountProfile') return { ProviderAccountProfile: { profile: { profile_id: 'claude-tok-1' } } }
        if (key === 'SetDefaultProviderAccountProfile') return { ProviderAccountProfile: { profile: { profile_id: 'claude-tok-1' } } }
        throw new Error(`unexpected ${key}`)
      },
    },
    {},
    tokenFile,
  )
  assert.equal(linked.claude, 'claude-tok-1')
  assert.deepEqual(calls, [
    'GetCredentialVaultStatus',
    'CreateProviderAccountProfile',
    'SetProviderAccountCredential',
    'RefreshProviderAccountProfile',
    'SetDefaultProviderAccountProfile',
  ])

  await assert.rejects(
    () => linkProfilesOnKernel(
      {
        async send(req) {
          const key = Object.keys(req)[0]
          if (key === 'GetCredentialVaultStatus') return { CredentialVaultStatus: { status: { unlocked: true } } }
          if (key === 'CreateProviderAccountProfile') return { ProviderAccountProfile: { profile: { profile_id: 'claude-tok-2' } } }
          if (key === 'SetProviderAccountCredential') return { Error: { code: 'vault_locked', message: 'vault locked' } }
          throw new Error(`unexpected ${key}`)
        },
      },
      {},
      tokenFile,
    ),
    /vault_locked|vault locked/,
  )
})

test('resolveDisposableAccountProfile keeps target-kernel --account out of disposable kernels and preserves linked/local IDs', async () => {
  const disposableProfiles = [
    { profile_id: 'drill-codex-local-1', auth_state: 'authenticated', is_default: true, usage: { meters: [] } },
    { profile_id: 'other-local-2', auth_state: 'authenticated', is_default: false, usage: { meters: [] } },
  ]
  const fakeDisposableClient = {
    async send(req) {
      if (req.ListProviderAccountProfiles) {
        return { ProviderAccountProfilesListed: { profiles: disposableProfiles } }
      }
      throw new Error(`unexpected ${JSON.stringify(req)}`)
    },
  }

  // Case 1: --kernel <existing> --account <existing-id> --link-profile codex=<dir>
  // Must use the disposable kernel's locally registered linked profile ID, NOT the target kernel's --account.
  const linkedChoice = await resolveDisposableAccountProfile(fakeDisposableClient, 'codex', {
    linked: { codex: 'drill-codex-local-1' },
    explicitAccount: 'existing-kernel-profile-999',
    usesExistingPrimaryKernel: true,
  })
  assert.equal(linkedChoice, 'drill-codex-local-1')

  // Case 2: --kernel <existing> --account <existing-id> (no --link-profile)
  // Must ignore the target kernel's --account ID and resolve a valid profile from the disposable kernel's registry.
  const fallbackChoice = await resolveDisposableAccountProfile(fakeDisposableClient, 'codex', {
    linked: {},
    explicitAccount: 'existing-kernel-profile-999',
    usesExistingPrimaryKernel: true,
  })
  assert.equal(fallbackChoice, 'drill-codex-local-1')

  // Case 3: --spawn-kernel --account other-local-2 (explicit ID exists on the disposable kernel)
  const localExplicit = await resolveDisposableAccountProfile(fakeDisposableClient, 'codex', {
    linked: {},
    explicitAccount: 'other-local-2',
    usesExistingPrimaryKernel: false,
  })
  assert.equal(localExplicit, 'other-local-2')
})
