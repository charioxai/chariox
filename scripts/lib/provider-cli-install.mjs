#!/usr/bin/env node
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

export const PROVIDER_CLIS_PATH = fileURLToPath(new URL('../../fixtures/provider-clis.json', import.meta.url))

const SEMVER_PATTERN = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/

function validateEntry(id, entry, sourceLabel) {
  if (!entry || typeof entry !== 'object' || Array.isArray(entry)) {
    throw new Error(`${sourceLabel}: provider "${id}" entry must be an object`)
  }
  if (entry.install === 'not-npm') {
    if (typeof entry.comment !== 'string' || !entry.comment.trim()) {
      throw new Error(`${sourceLabel}: non-npm provider "${id}" must include a non-empty "comment"`)
    }
    return Object.freeze({ install: 'not-npm', comment: entry.comment })
  }
  if (typeof entry.package !== 'string' || !entry.package.trim()) {
    throw new Error(`${sourceLabel}: provider "${id}" must specify a non-empty npm "package" (or {"install": "not-npm", "comment": "..."})`)
  }
  if (typeof entry.binary !== 'string' || !entry.binary.trim()) {
    throw new Error(`${sourceLabel}: provider "${id}" must specify a non-empty "binary"`)
  }
  if (typeof entry.version !== 'string' || !SEMVER_PATTERN.test(entry.version)) {
    throw new Error(`${sourceLabel}: provider "${id}" must specify a semver "version"`)
  }
  const versionOutput = entry.version_output ?? '{version}'
  if (typeof versionOutput !== 'string' || !versionOutput.includes('{version}')) {
    throw new Error(`${sourceLabel}: provider "${id}" "version_output" must contain "{version}"`)
  }
  return Object.freeze({
    package: entry.package,
    binary: entry.binary,
    version: entry.version,
    version_output: versionOutput,
  })
}

export function loadProviderClis(clisPath = PROVIDER_CLIS_PATH) {
  const parsed = JSON.parse(readFileSync(clisPath, 'utf8'))
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw new Error(`invalid provider CLI manifest at ${clisPath}: expected a JSON object`)
  }
  const normalized = {}
  for (const [id, entry] of Object.entries(parsed)) {
    normalized[id] = validateEntry(id, entry, clisPath)
  }
  return Object.freeze(normalized)
}

export function npmProviderCliEntries(clis = loadProviderClis(), { providers } = {}) {
  if (providers && providers.length > 0) {
    return providers.map((rawId) => {
      const id = String(rawId).trim()
      if (!Object.prototype.hasOwnProperty.call(clis, id)) {
        throw new Error(`unknown provider "${id}" in provider CLI manifest`)
      }
      const entry = clis[id]
      if (entry.install === 'not-npm') {
        throw new Error(`provider "${id}" is marked install "not-npm" and cannot be installed from npm`)
      }
      return { id, ...entry }
    })
  }
  return Object.entries(clis)
    .filter(([, entry]) => entry.install !== 'not-npm')
    .map(([id, entry]) => ({ id, ...entry }))
}

export function npmInstallSpecs(clis = loadProviderClis(), { providers, pinned = true } = {}) {
  return npmProviderCliEntries(clis, { providers }).map((entry) =>
    pinned ? `${entry.package}@${entry.version}` : entry.package,
  )
}

export function expectedVersionOutput(entry) {
  return (entry.version_output ?? '{version}').replace('{version}', entry.version)
}

export function verifyInstalledProviderClis(clis = loadProviderClis(), {
  binDir,
  providers,
  exec = execFileSync,
} = {}) {
  for (const entry of npmProviderCliEntries(clis, { providers })) {
    const command = binDir ? join(binDir, entry.binary) : entry.binary
    const actual = String(exec(command, ['--version'], { encoding: 'utf8' })).trim()
    const expected = expectedVersionOutput(entry)
    if (actual !== expected) {
      throw new Error(`${entry.id} (${entry.binary} --version) expected "${expected}", got "${actual}"`)
    }
  }
}

function parseCliArgs(argv) {
  const options = {
    file: PROVIDER_CLIS_PATH,
    providers: [],
    verify: false,
    binDir: undefined,
  }
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]
    if (arg === '--verify') {
      options.verify = true
    } else if (arg === '--file') {
      if (!argv[i + 1]) throw new Error('--file requires a path')
      options.file = resolve(argv[++i])
    } else if (arg === '--bin-dir') {
      if (!argv[i + 1]) throw new Error('--bin-dir requires a directory')
      options.binDir = argv[++i]
    } else if (arg === '--providers') {
      if (!argv[i + 1]) throw new Error('--providers requires a comma-separated list')
      options.providers.push(...argv[++i].split(',').map((item) => item.trim()).filter(Boolean))
    } else if (arg === '--provider') {
      if (!argv[i + 1]) throw new Error('--provider requires a provider id')
      options.providers.push(argv[++i].trim())
    } else {
      throw new Error(`unknown argument: ${arg}`)
    }
  }
  return options
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const options = parseCliArgs(process.argv.slice(2))
    const clis = loadProviderClis(options.file)
    if (options.verify) {
      verifyInstalledProviderClis(clis, { binDir: options.binDir, providers: options.providers })
    } else {
      process.stdout.write(`${npmInstallSpecs(clis, { providers: options.providers }).join(' ')}\n`)
    }
  } catch (error) {
    process.stderr.write(`provider-cli-install: ${error instanceof Error ? error.message : String(error)}\n`)
    process.exitCode = 1
  }
}
