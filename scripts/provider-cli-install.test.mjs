import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'
import {
  expectedVersionOutput,
  loadProviderClis,
  npmInstallSpecs,
  npmProviderCliEntries,
  verifyInstalledProviderClis,
} from './lib/provider-cli-install.mjs'

const HELPER_PATH = fileURLToPath(new URL('./lib/provider-cli-install.mjs', import.meta.url))

test('loads fixtures/provider-clis.json and prints pinned npm install specs skipping non-npm providers', () => {
  const clis = loadProviderClis()
  assert.equal(clis.antigravity.install, 'not-npm')
  assert.equal(typeof clis.antigravity.comment, 'string')
  assert.ok(clis.antigravity.comment.length > 0)

  assert.deepEqual(npmInstallSpecs(clis), [
    '@anthropic-ai/claude-code@2.1.296',
    '@openai/codex@0.159.3',
    'opencode-ai@1.19.0',
  ])
  assert.deepEqual(npmInstallSpecs(clis, { providers: ['codex', 'opencode'] }), [
    '@openai/codex@0.159.3',
    'opencode-ai@1.19.0',
  ])

  const stdout = execFileSync(process.execPath, [HELPER_PATH], { encoding: 'utf8' }).trim()
  assert.equal(stdout, '@anthropic-ai/claude-code@2.1.296 @openai/codex@0.159.3 opencode-ai@1.19.0')

  const filtered = execFileSync(process.execPath, [HELPER_PATH, '--providers', 'codex,opencode'], {
    encoding: 'utf8',
  }).trim()
  assert.equal(filtered, '@openai/codex@0.159.3 opencode-ai@1.19.0')
})

test('rejects unknown or non-npm provider ids when explicitly requested', () => {
  const clis = loadProviderClis()
  assert.throws(() => npmProviderCliEntries(clis, { providers: ['antigravity'] }), /not-npm/)
  assert.throws(() => npmProviderCliEntries(clis, { providers: ['does-not-exist'] }), /unknown provider/)
})

test('--verify checks installed binary --version output against fixtures/provider-clis.json', () => {
  const clis = loadProviderClis()
  const binDir = mkdtempSync(join(tmpdir(), 'chariox-provider-cli-verify-'))
  try {
    for (const entry of npmProviderCliEntries(clis)) {
      const bin = join(binDir, entry.binary)
      writeFileSync(bin, `#!/bin/sh\nprintf '%s\\n' ${JSON.stringify(expectedVersionOutput(entry))}\n`)
      chmodSync(bin, 0o755)
    }

    verifyInstalledProviderClis(clis, { binDir })
    execFileSync(process.execPath, [HELPER_PATH, '--verify', '--bin-dir', binDir], { encoding: 'utf8' })

    const opencodeBin = join(binDir, 'opencode')
    writeFileSync(opencodeBin, '#!/bin/sh\nprintf "%s\\n" "1.18.23"\n')
    chmodSync(opencodeBin, 0o755)

    assert.throws(
      () => verifyInstalledProviderClis(clis, { binDir }),
      /opencode.*1\.19\.0.*1\.18\.23/,
    )
  } finally {
    rmSync(binDir, { recursive: true, force: true })
  }
})
