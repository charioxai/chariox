import assert from 'node:assert/strict'
import { test } from 'node:test'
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
