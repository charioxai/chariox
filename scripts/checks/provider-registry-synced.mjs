import {
  CLIS_FIXTURE_PATH,
  DESCRIPTORS_PATH,
  DOC_BLOCK_END,
  DOC_BLOCK_START,
  REGENERATE_COMMAND,
  REGISTRY_FIXTURE_PATH,
  formatProviderRegistryJson,
  parseProviderDescriptors,
  refreshProviderRegistryDocBlocks,
  validateProviderClisManifest,
} from '../lib/provider-registry-source.mjs'

// State check: fixtures/provider-registry.json, fixtures/provider-clis.json, and any
// <!-- provider-registry:start/end --> doc blocks must stay in sync with
// apps/kernel/src/provider/descriptors.rs PROVIDERS.
export default {
  name: 'provider-registry-synced',
  ratchet: 'diff',
  rule: `One provider registry: ${REGISTRY_FIXTURE_PATH}, ${CLIS_FIXTURE_PATH}, and generated doc blocks stay synced with ${DESCRIPTORS_PATH}`,
  rootFix: `run ${REGENERATE_COMMAND}, update ${CLIS_FIXTURE_PATH} for every provider in ${DESCRIPTORS_PATH}, and commit the changes`,
  scan(ctx) {
    const descriptors = ctx.read(DESCRIPTORS_PATH)
    if (descriptors === null) return []
    const registry = parseProviderDescriptors(descriptors)
    const expectedJson = formatProviderRegistryJson(registry)
    const findings = []

    const actualJson = ctx.read(REGISTRY_FIXTURE_PATH)
    if (actualJson === null) {
      findings.push({
        file: REGISTRY_FIXTURE_PATH,
        line: 1,
        what: `missing generated provider registry fixture; run ${REGENERATE_COMMAND}`,
      })
    } else if (actualJson !== expectedJson) {
      findings.push({
        file: REGISTRY_FIXTURE_PATH,
        line: 1,
        what: `provider registry fixture is stale relative to ${DESCRIPTORS_PATH}; run ${REGENERATE_COMMAND}`,
      })
    }

    findings.push(...validateProviderClisManifest(ctx.read(CLIS_FIXTURE_PATH), registry))

    for (const file of ctx.files) {
      if (!file.endsWith('.md')) continue
      const text = ctx.read(file)
      if (text === null || (!text.includes(DOC_BLOCK_START) && !text.includes(DOC_BLOCK_END))) continue
      const markerOffset = text.indexOf(DOC_BLOCK_START) >= 0
        ? text.indexOf(DOC_BLOCK_START)
        : text.indexOf(DOC_BLOCK_END)
      const line = text.slice(0, markerOffset).split('\n').length
      let expectedDoc
      try {
        expectedDoc = refreshProviderRegistryDocBlocks(text, registry)
      } catch (error) {
        findings.push({
          file,
          line,
          what: `${error.message}; fix the markers and run ${REGENERATE_COMMAND}`,
        })
        continue
      }
      if (text !== expectedDoc) {
        findings.push({
          file,
          line,
          what: `generated provider registry doc block is stale; run ${REGENERATE_COMMAND}`,
        })
      }
    }

    return findings
  },
}
