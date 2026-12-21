import assert from 'node:assert/strict'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import {
  buildProcessAdmissionSpawnChoice,
  initializeProcessAdmissionProviders,
  planProcessAdmissionProviders,
} from './drills/process-admission-providers.mjs'
import { providerNetwork } from './e2e-stack/context-switch/provider-proxy.mjs'
import {
  enrollResourceRegisterProviders,
  resolveResourceRegisterProviders,
} from './e2e-stack/resource-register/provider-setup.mjs'
import {
  enrollLoginSubmitProvider,
  resolveLoginSubmitProviderConfig,
} from './e2e-stack/vault-autonomy/login-submit-config.mjs'
import {
  PROVIDERS,
  PROVIDER_BACKEND_IDS,
  PROVIDER_DISPLAY_NAMES,
  PROVIDER_IDS,
  SORTED_PROVIDER_IDS,
  formatBackendChoices,
  formatProviderChoices,
  isProviderEnvKey,
  isRegisteredProvider,
  isRegisteredProviderOrBackend,
  partitionDrillProviders,
  providerDescriptor,
  providerEndpointUnhealthyPattern,
  providerEnvPrefixes,
  providerErrorPattern,
  providerFamilyForLaunchId,
  providerUnknownErrorPattern,
} from './lib/provider-registry.mjs'

test('loads registered providers from fixtures/provider-registry.json', () => {
  assert.deepEqual(PROVIDER_IDS, ['claude', 'codex', 'opencode', 'antigravity'])
  assert.deepEqual(SORTED_PROVIDER_IDS, ['antigravity', 'claude', 'codex', 'opencode'])
  assert.deepEqual(PROVIDER_BACKEND_IDS, ['claude-p', 'claude-headless', 'codex', 'opencode', 'antigravity'])
  assert.deepEqual(PROVIDER_DISPLAY_NAMES, ['Claude', 'Codex', 'OpenCode', 'Antigravity'])
  assert.equal(isRegisteredProvider('antigravity'), true)
  assert.equal(isRegisteredProvider('claude-p'), false)
  assert.equal(isRegisteredProviderOrBackend('claude-p'), true)
  assert.equal(providerFamilyForLaunchId('claude-headless'), 'claude')
  assert.equal(providerFamilyForLaunchId('antigravity'), 'antigravity')
  assert.equal(providerFamilyForLaunchId('unknown'), null)
  assert.equal(providerDescriptor('opencode')?.hosts_third_party_models, true)
  assert.equal(providerDescriptor('antigravity')?.display_name, 'Antigravity')
})

test('derives env prefixes, usage choices, and diagnostic patterns from registry', () => {
  assert.deepEqual(providerEnvPrefixes(), ['CLAUDE_', 'CODEX_', 'OPENCODE_', 'ANTIGRAVITY_'])
  assert.equal(isProviderEnvKey('ANTIGRAVITY_HOME'), true)
  assert.equal(isProviderEnvKey('PATH'), false)
  assert.equal(formatProviderChoices(), 'claude|codex|opencode|antigravity')
  assert.equal(formatProviderChoices(['dev-stub']), 'dev-stub|claude|codex|opencode|antigravity')
  assert.equal(formatBackendChoices(), 'claude-p|claude-headless|codex|opencode|antigravity')
  assert.match('Antigravity error: failed', providerErrorPattern())
  assert.match('antigravity_endpoint_unhealthy', providerEndpointUnhealthyPattern())
  assert.match('Antigravity reported an unknown session error', providerUnknownErrorPattern())
})

test('partitions drill providers so a registered provider without a drill is a named skip', () => {
  const withFifth = [
    ...PROVIDERS,
    { id: 'dev-fifth', display_name: 'Dev Fifth', backends: [{ id: 'dev-fifth', label: 'Dev Fifth' }], hosts_third_party_models: false },
  ]
  const result = partitionDrillProviders(
    ['claude', 'codex', 'opencode', 'antigravity', 'dev-fifth'],
    ['claude', 'codex', 'opencode'],
    { registryProviders: withFifth },
  )
  assert.deepEqual(result.runnable, ['claude', 'codex', 'opencode'])
  assert.deepEqual(result.skipped, [
    { provider: 'antigravity', status: 'skipped', reason: 'antigravity: no drill implemented' },
    { provider: 'dev-fifth', status: 'skipped', reason: 'dev-fifth: no drill implemented' },
  ])
  assert.throws(
    () => partitionDrillProviders(['codex', 'not-a-provider'], ['codex'], { registryProviders: withFifth }),
    /unknown provider "not-a-provider"/,
  )
})

test('providerNetwork accepts any registered provider dynamically and rejects unknown providers', async () => {
  const root = await mkdtemp(join(tmpdir(), 'chariox-provider-proxy-test-'))
  try {
    await assert.rejects(
      () => providerNetwork({ root, env: {}, record: async () => {}, provider: 'not-a-provider' }),
      /Unsupported isolated official provider/,
    )
    const env = { CHARIOX_ANTIGRAVITY_BIN: '/usr/local/bin/antigravity' }
    const recorded = []
    const proxy = await providerNetwork({
      root,
      env,
      record: async (name, data) => recorded.push({ name, data }),
      provider: 'antigravity',
    })
    try {
      assert.equal(env.CHARIOX_ANTIGRAVITY_BIN, join(root, 'antigravity-egress.sh'))
      const wrapper = await readFile(env.CHARIOX_ANTIGRAVITY_BIN, 'utf8')
      assert.match(wrapper, /exec '\/usr\/local\/bin\/antigravity' "\$@"/)
      assert.equal(recorded[0]?.data?.provider, 'antigravity')
    } finally {
      await proxy.close()
    }
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})

test('login-submit provider config wires opencode and antigravity to their own profiles, binaries, and models', async () => {
  const openCode = resolveLoginSubmitProviderConfig({
    LSUB_PROVIDER: 'opencode',
    LSUB_PROFILE_HOME: '/tmp/opencode-profile',
    CHARIOX_OPENCODE_BIN: '/usr/local/bin/opencode',
  })
  assert.equal(openCode.provider, 'opencode')
  assert.equal(openCode.executable, '/usr/local/bin/opencode')
  assert.equal(openCode.model, 'opencode-go/deepseek-v4.1-flash')
  assert.deepEqual(openCode.enrollment, {
    mode: 'link_profile',
    provider: 'opencode',
    profilePath: '/tmp/opencode-profile',
  })

  const sent = []
  const fixture = {
    async send(message) {
      sent.push(message)
      if (message.LinkProviderAccountProfile) {
        return { ProviderAccountProfile: { profile: { profile_id: 'oc-prof-1' } } }
      }
      if (message.RefreshProviderAccountProfile) {
        return { ProviderAccountProfile: { profile: { profile_id: 'oc-prof-1', auth_state: 'Authenticated' } } }
      }
      throw new Error(`unexpected RPC ${JSON.stringify(message)}`)
    },
  }
  const enrolled = await enrollLoginSubmitProvider(fixture, openCode, {
    readTokenFile: () => { throw new Error('must not read Claude token file for opencode') },
  })
  assert.equal(enrolled.profile.profile_id, 'oc-prof-1')
  assert.equal(enrolled.afterVaultUnlock, null)
  assert.equal(sent[0].LinkProviderAccountProfile.provider, 'opencode')
  assert.equal(sent[1].RefreshProviderAccountProfile.provider, 'opencode')

  assert.throws(
    () => resolveLoginSubmitProviderConfig({ LSUB_PROVIDER: 'antigravity', LSUB_PROFILE_HOME: '/tmp/agy-profile' }),
    /Set LSUB_MODEL for provider antigravity/,
  )
  const agy = resolveLoginSubmitProviderConfig({
    LSUB_PROVIDER: 'antigravity',
    LSUB_PROFILE_HOME: '/tmp/agy-profile',
    LSUB_MODEL: 'gemini-3-pro',
    LSUB_PROVIDER_BIN: '/opt/antigravity/bin/agy',
  })
  assert.equal(agy.executable, '/opt/antigravity/bin/agy')
  assert.equal(agy.model, 'gemini-3-pro')
  assert.equal(agy.kernelEnvironment.CHARIOX_ANTIGRAVITY_BIN, '/opt/antigravity/bin/agy')
  assert.equal(agy.kernelEnvironment.IS_SANDBOX, undefined)
})

test('resource-register provider setup enrolls and models non-Claude/Codex registry providers independently', async () => {
  const configs = resolveResourceRegisterProviders(new Map([
    ['--providers', 'opencode,antigravity'],
    ['--opencode-scope', '/tmp/oc-scope'],
    ['--antigravity-scope', '/tmp/agy-scope'],
    ['--antigravity-model', 'gemini-3-pro'],
  ]))
  assert.deepEqual(
    configs.map((entry) => ({ provider: entry.provider, family: entry.family, model: entry.model })),
    [
      { provider: 'opencode', family: 'opencode', model: 'opencode-go/deepseek-v4.1-flash' },
      { provider: 'antigravity', family: 'antigravity', model: 'gemini-3-pro' },
    ],
  )
  const calls = []
  const client = {
    async send(message) {
      calls.push(message)
      if (message.LinkProviderAccountProfile) {
        const provider = message.LinkProviderAccountProfile.provider
        return { ProviderAccountProfile: { profile: { profile_id: `${provider}-prof` } } }
      }
      if (message.RefreshProviderAccountProfile) {
        return { ProviderAccountProfile: { profile: { auth_state: 'Authenticated' } } }
      }
      throw new Error(`unexpected RPC ${JSON.stringify(message)}`)
    },
  }
  const byFamily = await enrollResourceRegisterProviders(client, configs, {
    readSetupToken: async () => { throw new Error('must not read Claude stdin token for opencode/antigravity') },
  })
  assert.equal(byFamily.get('opencode'), 'opencode-prof')
  assert.equal(byFamily.get('antigravity'), 'antigravity-prof')
  assert.equal(calls.filter((call) => call.LinkProviderAccountProfile).length, 2)

  assert.throws(
    () => resolveResourceRegisterProviders(new Map([['--providers', 'opencode']])),
    /set --opencode-scope for opencode/,
  )
  assert.throws(
    () => resolveResourceRegisterProviders(new Map([['--providers', 'antigravity'], ['--antigravity-scope', '/tmp/agy']])),
    /set --antigravity-model for antigravity/,
  )
})

test('process-admission provider planner initializes non-Claude default provider account and model', async () => {
  const plan = planProcessAdmissionProviders(new Map([
    ['--agents', '2'],
    ['--default-provider', 'codex'],
    ['--codex-profile-dir', '/tmp/codex-dir'],
    ['--opencode-agents', '2'],
    ['--opencode-profile-dir', '/tmp/opencode-dir'],
  ]))
  assert.equal(plan.providerSpecs.has('claude'), false)
  assert.equal(plan.providerSpecs.get('codex')?.model, 'gpt-6-luna')
  assert.equal(plan.providerSpecs.get('opencode')?.model, 'opencode-go/deepseek-v4.1-flash')

  const calls = []
  const profiles = await initializeProcessAdmissionProviders(plan, {
    rpc: async (message) => {
      calls.push(message)
      if (message.LinkProviderAccountProfile) {
        const provider = message.LinkProviderAccountProfile.provider
        return { ProviderAccountProfile: { profile: { profile_id: `${provider}-id` } } }
      }
      if (message.RefreshProviderAccountProfile) return {}
      if (message.ListProviderAccountProfiles) {
        return {
          ProviderAccountProfilesListed: {
            profiles: [{ label: 'drill-opencode', profile_id: 'opencode-resolved-id' }],
          },
        }
      }
      throw new Error(`unexpected RPC ${JSON.stringify(message)}`)
    },
    readLoginToken: () => { throw new Error('must not read Claude login file when default provider is codex') },
  })

  assert.equal(calls.some((call) => call.SetProviderAccountCredential), false)
  const agent1 = buildProcessAdmissionSpawnChoice(plan, profiles, 1)
  assert.deepEqual(agent1, {
    provider: 'codex',
    choice: { account_profile: 'drill-codex', model: 'gpt-6-luna', effort: 'low' },
  })
  const agent2 = buildProcessAdmissionSpawnChoice(plan, profiles, 2)
  assert.deepEqual(agent2, {
    provider: 'opencode',
    choice: { account_profile: 'opencode-resolved-id', model: 'opencode-go/deepseek-v4.1-flash' },
  })
})
