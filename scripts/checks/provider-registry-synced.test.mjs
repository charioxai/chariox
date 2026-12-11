import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import {
  DESCRIPTORS_PATH,
  REGISTRY_FIXTURE_PATH,
  formatProviderRegistryJson,
  parseProviderDescriptors,
  renderProviderRegistryDocBlock,
} from '../lib/provider-registry-source.mjs'
import check from './provider-registry-synced.mjs'

function descriptorsSource(providers) {
  const entries = providers.map(({ id, display_name, backends, hosts_third_party_models = false }) => {
    const backendRows = backends.map(
      ({ id: backendId, label }) => `            ProviderBackend { id: ${JSON.stringify(backendId)}, label: ${JSON.stringify(label)} },`,
    ).join('\n')
    return `    ProviderDescriptor {
        id: ${JSON.stringify(id)},
        display_name: ${JSON.stringify(display_name)},
        backends: &[
${backendRows}
        ],
        hosts_third_party_models: ${hosts_third_party_models},
        capabilities: ProviderCapabilities {
            native_login_command: true,
            waits_for_workflow_publication_completion: true,
            refreshes_mcp_catalog_by_notification: true,
        },
    },`
  }).join('\n')
  return `pub(crate) const PROVIDERS: [ProviderDescriptor; ${providers.length}] = [\n${entries}\n];\n`
}

const BASE_PROVIDERS = [
  {
    id: 'claude',
    display_name: 'Claude',
    backends: [
      { id: 'claude-p', label: 'Claude -p' },
      { id: 'claude-headless', label: 'Claude headless' },
    ],
  },
  {
    id: 'codex',
    display_name: 'Codex',
    backends: [{ id: 'codex', label: 'Codex' }],
  },
]

const WITH_FIFTH = [
  ...BASE_PROVIDERS,
  {
    id: 'dev-fifth',
    display_name: 'Dev Fifth',
    backends: [{ id: 'dev-fifth', label: 'Dev Fifth' }],
  },
]

function syncedRepoFiles(providers) {
  const rust = descriptorsSource(providers)
  const parsed = parseProviderDescriptors(rust)
  return {
    [DESCRIPTORS_PATH]: rust,
    [REGISTRY_FIXTURE_PATH]: formatProviderRegistryJson(parsed),
    'docs/PROVIDER_ACCOUNTS.md': `# Provider accounts\n\n${renderProviderRegistryDocBlock(parsed)}\n`,
  }
}

test('synced fixture and doc block pass', () => {
  const r = makeRepo(syncedRepoFiles(BASE_PROVIDERS))
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('adding a provider in descriptors.rs without regenerating fails with the regenerate command', () => {
  const r = makeRepo(syncedRepoFiles(BASE_PROVIDERS))
  r.write(DESCRIPTORS_PATH, descriptorsSource(WITH_FIFTH))
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /fixtures\/provider-registry\.json:1:.*pnpm provider-registry:generate/)
  assert.match(result.text, /docs\/PROVIDER_ACCOUNTS\.md:3:.*pnpm provider-registry:generate/)
  r.dispose()
})

test('missing fixtures/provider-registry.json fails with the regenerate command', () => {
  const r = makeRepo({ [DESCRIPTORS_PATH]: descriptorsSource(BASE_PROVIDERS) })
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /missing generated provider registry fixture; run pnpm provider-registry:generate/)
  r.dispose()
})

test('regenerating both fixture and doc block for a fifth provider passes', () => {
  const r = makeRepo(syncedRepoFiles(BASE_PROVIDERS))
  for (const [path, text] of Object.entries(syncedRepoFiles(WITH_FIFTH))) r.write(path, text)
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('unclosed doc block marker fails clearly', () => {
  const r = makeRepo(syncedRepoFiles(BASE_PROVIDERS))
  r.write('docs/PROVIDER_ACCOUNTS.md', '# Provider accounts\n\n<!-- provider-registry:start -->\nstale\n')
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /unclosed <!-- provider-registry:start -->/)
  r.dispose()
})

test('parseProviderDescriptors ignores nested ProviderBackend fields when reading descriptor fields', () => {
  const reordered = `pub(crate) const PROVIDERS: [ProviderDescriptor; 1] = [
    ProviderDescriptor {
        backends: &[
            ProviderBackend { id: "claude-p", label: "Claude -p" },
        ],
        id: "claude",
        display_name: "Claude",
        hosts_third_party_models: false,
    },
];\n`
  const parsed = parseProviderDescriptors(reordered)
  assert.equal(parsed.providers[0].id, 'claude')
  assert.equal(parsed.providers[0].display_name, 'Claude')
  assert.deepEqual(parsed.providers[0].backends, [{ id: 'claude-p', label: 'Claude -p' }])
})
