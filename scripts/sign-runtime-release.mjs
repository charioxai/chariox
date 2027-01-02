#!/usr/bin/env node
// Run on the offline release signer (e.g. Mac): signs only KB-sized boot release documents, never binary artifacts.
import { createHash, createPrivateKey, createPublicKey, sign, verify } from 'node:crypto'
import { lstat, mkdir, readFile, writeFile } from 'node:fs/promises'
import { basename, join, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { releaseFilesProblem, signedFiles } from '../deploy/runtime-release/release-files.mjs'

const ED25519_SPKI_PREFIX = Buffer.from('302a300506032b6570032100', 'hex')
const HEX40 = /^[a-f0-9]{40}$/
const HEX64 = /^[a-f0-9]{64}$/
const releaseFiles = signedFiles('rented')
const ATTESTATION_SIG_NAME = 'chariox-build-attestation-signature'

function usage() {
  return 'usage: sign-runtime-release.mjs <signing-request-dir> <request-sha256> <signing-key-pem> <signed-output-dir>'
}

async function requireRegularFile(path, label, maxBytes) {
  const meta = await lstat(path).catch((error) => {
    throw new Error(`${label} cannot be read: ${error.message}`)
  })
  if (meta.isSymbolicLink() || !meta.isFile() || meta.size > maxBytes) {
    throw new Error(`${label} must be a bounded regular file`)
  }
  return meta
}

function sha256Hex(bytes) {
  return createHash('sha256').update(bytes).digest('hex')
}

function sha256Prefixed(bytes) {
  return `sha256:${sha256Hex(bytes)}`
}

function validateObjectKeys(value, expected, label) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new Error(`${label} is invalid`)
  }
  const actual = Object.keys(value).sort()
  const sortedExpected = [...expected].sort()
  if (actual.length !== sortedExpected.length || actual.some((key, index) => key !== sortedExpected[index])) {
    throw new Error(`${label} contains unsupported fields`)
  }
}

function decodeCanonicalBase64(text, expectedLength, label) {
  if (typeof text !== 'string') throw new Error(`${label} is not canonical base64`)
  const trimmed = text.trim()
  const decoded = Buffer.from(trimmed, 'base64')
  if (decoded.length !== expectedLength || decoded.toString('base64') !== trimmed) {
    throw new Error(`${label} is not canonical base64`)
  }
  return decoded
}

function rawEd25519PublicKey(privateKey) {
  const der = createPublicKey(privateKey).export({ format: 'der', type: 'spki' })
  if (der.length !== ED25519_SPKI_PREFIX.length + 32 || !der.subarray(0, ED25519_SPKI_PREFIX.length).equals(ED25519_SPKI_PREFIX)) {
    throw new Error('signing key did not produce an Ed25519 public key')
  }
  return der.subarray(ED25519_SPKI_PREFIX.length)
}

export async function signRuntimeRelease({
  signingDirectory,
  expectedRequestSha256,
  signingKeyPath,
  outputDirectory,
}) {
  if (!signingDirectory || !HEX64.test(expectedRequestSha256 ?? '') || !signingKeyPath || !outputDirectory) {
    throw new Error(usage())
  }
  const resolvedSigningDir = resolve(signingDirectory)
  const dirMeta = await lstat(resolvedSigningDir).catch((error) => {
    throw new Error(`signing directory cannot be read: ${error.message}`)
  })
  if (dirMeta.isSymbolicLink() || !dirMeta.isDirectory()) {
    throw new Error('signing directory must be a directory, not a symlink')
  }

  const requestPath = join(resolvedSigningDir, 'request.json')
  const attestationPath = join(resolvedSigningDir, 'build-attestation.json')
  const templatePath = join(resolvedSigningDir, 'release-manifest-template.json')
  await requireRegularFile(requestPath, 'signing request', 64 * 1024)
  await requireRegularFile(attestationPath, 'build attestation', 64 * 1024)
  await requireRegularFile(templatePath, 'release manifest template', 64 * 1024)

  const requestBytes = await readFile(requestPath)
  if (sha256Hex(requestBytes) !== expectedRequestSha256) {
    throw new Error('signing request checksum mismatch')
  }
  let request
  try {
    request = JSON.parse(requestBytes.toString('utf8'))
  } catch {
    throw new Error('signing request is invalid JSON')
  }
  validateObjectKeys(
    request,
    ['schemaVersion', 'sourceCommit', 'sourceTree', 'releasePublicKey', 'attestationSha256', 'manifestTemplateSha256', 'releaseFilesSha256'],
    'signing request',
  )
  if (
    request.schemaVersion !== 1 ||
    !HEX40.test(request.sourceCommit ?? '') ||
    !HEX40.test(request.sourceTree ?? '') ||
    !HEX64.test(request.attestationSha256 ?? '') ||
    !HEX64.test(request.manifestTemplateSha256 ?? '') ||
    !HEX64.test(request.releaseFilesSha256 ?? '')
  ) {
    throw new Error('signing request fields are invalid')
  }
  const ownList = await readFile(new URL('../deploy/runtime-release/release-files.json', import.meta.url))
  if (sha256Hex(ownList) !== request.releaseFilesSha256) {
    throw new Error(`release-files.json of this signer is not the one of source commit ${request.sourceCommit}`)
  }
  const expectedPublicKey = decodeCanonicalBase64(request.releasePublicKey, 32, 'release public key')

  const attestationBytes = await readFile(attestationPath)
  if (sha256Hex(attestationBytes) !== request.attestationSha256) {
    throw new Error('build attestation checksum does not match signing request')
  }
  let attestation
  try {
    attestation = JSON.parse(attestationBytes.toString('utf8'))
  } catch {
    throw new Error('build attestation is invalid JSON')
  }
  if (
    !Buffer.from(JSON.stringify(attestation) + '\n').equals(attestationBytes) ||
    attestation.schemaVersion !== 1 ||
    attestation.sourceCommit !== request.sourceCommit ||
    attestation.sourceTree !== request.sourceTree ||
    !Array.isArray(attestation.artifacts) ||
    attestation.artifacts.length === 0
  ) {
    throw new Error('build attestation identity does not match signing request')
  }

  const templateBytes = await readFile(templatePath)
  if (sha256Hex(templateBytes) !== request.manifestTemplateSha256) {
    throw new Error('release manifest template checksum does not match signing request')
  }
  let template
  try {
    template = JSON.parse(templateBytes.toString('utf8'))
  } catch {
    throw new Error('release manifest template is invalid JSON')
  }
  validateObjectKeys(template, ['schemaVersion', 'sourceCommit', 'sourceTree', 'artifacts'], 'release manifest template')
  if (
    !Buffer.from(JSON.stringify(template) + '\n').equals(templateBytes) ||
    template.schemaVersion !== 2 ||
    template.sourceCommit !== request.sourceCommit ||
    template.sourceTree !== request.sourceTree ||
    !Array.isArray(template.artifacts)
  ) {
    throw new Error('release manifest template identity does not match signing request')
  }
  const problem = releaseFilesProblem(releaseFiles, [...template.artifacts.map(entry => entry?.name), ATTESTATION_SIG_NAME])
  if (problem) throw new Error(problem)

  const templateByName = new Map()
  for (const entry of template.artifacts) {
    validateObjectKeys(entry, ['name', 'path', 'sha256'], 'template artifact')
    if (
      entry.name === ATTESTATION_SIG_NAME ||
      releaseFiles.get(entry.name) !== entry.path ||
      templateByName.has(entry.name) ||
      !/^sha256:[a-f0-9]{64}$/.test(entry.sha256)
    ) {
      throw new Error(`invalid release manifest template entry: ${entry?.name ?? 'unknown'}`)
    }
    templateByName.set(entry.name, entry)
  }
  if (templateByName.get('chariox-build-attestation')?.sha256 !== sha256Prefixed(attestationBytes)) {
    throw new Error('template attestation digest does not match build-attestation.json')
  }
  const expectedPubKeyArtifactDigest = sha256Prefixed(Buffer.from(`${request.releasePublicKey}\n`))
  if (templateByName.get('chariox-builder-public-key')?.sha256 !== expectedPubKeyArtifactDigest) {
    throw new Error('template builder public key digest does not match signing request')
  }

  const resolvedKeyPath = resolve(signingKeyPath)
  const keyMeta = await requireRegularFile(resolvedKeyPath, 'release signing key', 64 * 1024)
  if (process.platform !== 'win32' && (keyMeta.mode & 0o077) !== 0) {
    throw new Error('release signing key must not be readable by group or other users')
  }
  const privateKey = createPrivateKey({
    key: await readFile(resolvedKeyPath),
    format: 'pem',
    type: 'pkcs8',
  })
  if (privateKey.asymmetricKeyType !== 'ed25519') {
    throw new Error('release signing key must be an Ed25519 PKCS8 private key')
  }
  const derivedPublicKey = rawEd25519PublicKey(privateKey)
  if (!derivedPublicKey.equals(expectedPublicKey)) {
    throw new Error('release signing key does not match the approved release public key')
  }
  const publicKey = createPublicKey(privateKey)

  const attestationSigRaw = sign(null, attestationBytes, privateKey)
  if (attestationSigRaw.length !== 64 || !verify(null, attestationBytes, publicKey, attestationSigRaw)) {
    throw new Error('generated attestation signature failed verification')
  }
  const attestationSigBytes = Buffer.from(`${attestationSigRaw.toString('base64')}\n`)

  // Reconstruct the exact releaseFiles order with the freshly signed attestation signature inserted.
  const finalArtifacts = []
  for (const [name, path] of releaseFiles) {
    if (name === ATTESTATION_SIG_NAME) {
      finalArtifacts.push({ name, path, sha256: sha256Prefixed(attestationSigBytes) })
    } else {
      const entry = templateByName.get(name)
      if (!entry) throw new Error(`missing boot artifact in template: ${name}`)
      finalArtifacts.push(entry)
    }
  }
  const manifestBytes = Buffer.from(JSON.stringify({
    schemaVersion: 2,
    sourceCommit: request.sourceCommit,
    sourceTree: request.sourceTree,
    artifacts: finalArtifacts,
  }) + '\n')

  const manifestSigRaw = sign(null, manifestBytes, privateKey)
  if (manifestSigRaw.length !== 64 || !verify(null, manifestBytes, publicKey, manifestSigRaw)) {
    throw new Error('generated release manifest signature failed verification')
  }
  const manifestSigBytes = Buffer.from(`${manifestSigRaw.toString('base64')}\n`)

  const resolvedOutputDir = resolve(outputDirectory)
  const existingOutput = await lstat(resolvedOutputDir).catch((error) => {
    if (error.code === 'ENOENT') return null
    throw error
  })
  if (existingOutput) {
    if (existingOutput.isSymbolicLink() || !existingOutput.isDirectory()) {
      throw new Error('signed output must be a directory, not a symlink')
    }
  } else {
    await mkdir(resolvedOutputDir, { recursive: true, mode: 0o755 })
  }

  const attestationSigPath = join(resolvedOutputDir, ATTESTATION_SIG_NAME)
  const manifestOutPath = join(resolvedOutputDir, 'release-manifest.json')
  const manifestSigPath = join(resolvedOutputDir, 'release-manifest.sig')
  await writeFile(attestationSigPath, attestationSigBytes, { flag: 'wx', mode: 0o644 })
  await writeFile(manifestOutPath, manifestBytes, { flag: 'wx', mode: 0o644 })
  await writeFile(manifestSigPath, manifestSigBytes, { flag: 'wx', mode: 0o644 })

  return {
    manifestDigest: sha256Prefixed(manifestBytes),
    requestSha256: expectedRequestSha256,
    outputDir: resolvedOutputDir,
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    if (process.argv.length !== 6) {
      throw new Error(usage())
    }
    const [signingDirectory, expectedRequestSha256, signingKeyPath, outputDirectory] = process.argv.slice(2)
    const result = await signRuntimeRelease({
      signingDirectory,
      expectedRequestSha256,
      signingKeyPath,
      outputDirectory,
    })
    process.stdout.write(`${JSON.stringify(result)}\n`)
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error)
    process.stderr.write(`${basename(process.argv[1])}: ${message}\n`)
    process.exitCode = 1
  }
}
