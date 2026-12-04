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

const CLIS_FIXTURE_PATH = 'fixtures/provider-clis.json'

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
  {
    id: 'antigravity',
    display_name: 'Antigravity',
    backends: [{ id: 'antigravity', label: 'Antigravity' }],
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

function cliFixtureFor(providers) {
  const entries = {}
  for (const provider of providers) {
    if (provider.id === 'antigravity') {
      entries[provider.id] = {
        install: 'not-npm',
        comment: 'Antigravity CLI is not distributed as an npm package.',
      }
    } else {
      entries[provider.id] = {
        package: `@example/${provider.id}`,
        binary: provider.id,
        version: '1.2.3',
        version_output: '{version}',
      }
    }
  }
  return `${JSON.stringify(entries, null, 2)}\n`
}

function syncedRepoFiles(providers) {
  const rust = descriptorsSource(providers)
  const parsed = parseProviderDescriptors(rust)
  return {
    [DESCRIPTORS_PATH]: rust,
    [REGISTRY_FIXTURE_PATH]: formatProviderRegistryJson(parsed),
    [CLIS_FIXTURE_PATH]: cliFixtureFor(providers),
    'docs/PROVIDER_ACCOUNTS.md': `# Provider accounts\n\n${renderProviderRegistryDocBlock(parsed)}\n`,
  }
}

test('synced fixture, provider CLI manifest, and doc block pass', () => {
  const r = makeRepo(syncedRepoFiles(BASE_PROVIDERS))
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('adding a provider in descriptors.rs without regenerating fails with the regenerate command and CLI fix', () => {
  const r = makeRepo(syncedRepoFiles(BASE_PROVIDERS))
  r.write(DESCRIPTORS_PATH, descriptorsSource(WITH_FIFTH))
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /fixtures\/provider-registry\.json:1:.*pnpm provider-registry:generate/)
  assert.match(result.text, /fixtures\/provider-clis\.json:1:.*dev-fifth.*fixtures\/provider-clis\.json/)
  assert.match(result.text, /docs\/PROVIDER_ACCOUNTS\.md:3:.*pnpm provider-registry:generate/)
  r.dispose()
})

test('missing fixtures/provider-registry.json fails with the regenerate command', () => {
  const r = makeRepo({
    [DESCRIPTORS_PATH]: descriptorsSource(BASE_PROVIDERS),
    [CLIS_FIXTURE_PATH]: cliFixtureFor(BASE_PROVIDERS),
  })
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /missing generated provider registry fixture; run pnpm provider-registry:generate/)
  r.dispose()
})

test('missing fixtures/provider-clis.json fails with actionable fix', () => {
  const files = syncedRepoFiles(BASE_PROVIDERS)
  delete files[CLIS_FIXTURE_PATH]
  const r = makeRepo(files)
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /fixtures\/provider-clis\.json:1:.*missing.*fixtures\/provider-clis\.json/)
  r.dispose()
})

test('provider in descriptors.rs missing from fixtures/provider-clis.json fails with fix', () => {
  const files = syncedRepoFiles(BASE_PROVIDERS)
  const clis = JSON.parse(files[CLIS_FIXTURE_PATH])
  delete clis.codex
  files[CLIS_FIXTURE_PATH] = `${JSON.stringify(clis, null, 2)}\n`
  const r = makeRepo(files)
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /fixtures\/provider-clis\.json:1:.*codex/)
  r.dispose()
})

test('extra provider in fixtures/provider-clis.json not in descriptors.rs fails with fix', () => {
  const files = syncedRepoFiles(BASE_PROVIDERS)
  const clis = JSON.parse(files[CLIS_FIXTURE_PATH])
  clis.ghost = { package: '@example/ghost', binary: 'ghost', version: '0.1.0' }
  files[CLIS_FIXTURE_PATH] = `${JSON.stringify(clis, null, 2)}\n`
  const r = makeRepo(files)
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /fixtures\/provider-clis\.json:\d+:.*ghost.*remove/)
  r.dispose()
})

test('malformed entry in fixtures/provider-clis.json fails clearly', () => {
  const files = syncedRepoFiles(BASE_PROVIDERS)
  const clis = JSON.parse(files[CLIS_FIXTURE_PATH])
  clis.codex = { package: '@openai/codex' }
  files[CLIS_FIXTURE_PATH] = `${JSON.stringify(clis, null, 2)}\n`
  const r = makeRepo(files)
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /fixtures\/provider-clis\.json:\d+:.*codex/)
  r.dispose()
})

test('regenerating fixture, CLI manifest, and doc block for a fifth provider passes', () => {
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
