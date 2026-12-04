#!/usr/bin/env node
import { execFileSync } from 'node:child_process'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  CLIS_FIXTURE_PATH,
  DESCRIPTORS_PATH,
  DOC_BLOCK_START,
  REGENERATE_COMMAND,
  REGISTRY_FIXTURE_PATH,
  formatProviderRegistryJson,
  parseProviderDescriptors,
  refreshProviderRegistryDocBlocks,
  validateProviderClisManifest,
} from './lib/provider-registry-source.mjs'

const repositoryRoot = resolve(fileURLToPath(new URL('..', import.meta.url)))
const check = process.argv.includes('--check')

function trackedMarkdownFiles(root) {
  const out = execFileSync('git', ['ls-files', '-z', '--', '*.md', 'docs/**/*.md'], {
    cwd: root,
    encoding: 'utf8',
    maxBuffer: 1 << 24,
  })
  return [...new Set(out.split('\u0000').filter(Boolean))].sort()
}

function update(relativePath, expected) {
  const fullPath = resolve(repositoryRoot, relativePath)
  const current = existsSync(fullPath) ? readFileSync(fullPath, 'utf8') : null
  if (check) {
    if (current !== expected) {
      throw new Error(`${relativePath} is stale; run ${REGENERATE_COMMAND}`)
    }
    return
  }
  if (current !== expected) {
    writeFileSync(fullPath, expected)
  }
}

const descriptorsSource = readFileSync(resolve(repositoryRoot, DESCRIPTORS_PATH), 'utf8')
const registry = parseProviderDescriptors(descriptorsSource)

update(REGISTRY_FIXTURE_PATH, formatProviderRegistryJson(registry))

for (const docPath of trackedMarkdownFiles(repositoryRoot)) {
  const fullPath = resolve(repositoryRoot, docPath)
  if (!existsSync(fullPath)) continue
  const text = readFileSync(fullPath, 'utf8')
  if (!text.includes(DOC_BLOCK_START)) continue
  update(docPath, refreshProviderRegistryDocBlocks(text, registry))
}

if (check) {
  const clisFullPath = resolve(repositoryRoot, CLIS_FIXTURE_PATH)
  const clisText = existsSync(clisFullPath) ? readFileSync(clisFullPath, 'utf8') : null
  const cliFindings = validateProviderClisManifest(clisText, registry)
  if (cliFindings.length > 0) {
    throw new Error(cliFindings.map((finding) => `${finding.file}:${finding.line}: ${finding.what}`).join('\n'))
  }
}
