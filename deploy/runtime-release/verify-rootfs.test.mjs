import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { createHash, generateKeyPairSync, sign } from 'node:crypto'
import { chmod, lstat, mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

const verifyScript = fileURLToPath(new URL('./verify-rootfs.mjs', import.meta.url))
const sha = bytes => `sha256:${createHash('sha256').update(bytes).digest('hex')}`
const rawPublicKey = key => key.export({ format: 'der', type: 'spki' }).subarray(-32).toString('base64')

async function put(root, relPath, bytes, mode = 0o644) {
  const dest = join(root, relPath.replace(/^\//, ''))
  await mkdir(dirname(dest), { recursive: true })
  await writeFile(dest, bytes)
  await chmod(dest, mode)
}

async function shaTree(dir) {
  const meta = await lstat(dir)
  const hash = createHash('sha256')
  hash.update(`directory:1:.:${meta.mode & 0o7777}:`)
  async function walk(current, prefix = '') {
    const entries = (await readdir(current, { withFileTypes: true })).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0)
    for (const entry of entries) {
      const full = join(current, entry.name)
      const rel = prefix ? `${prefix}/${entry.name}` : entry.name
      const stat = await lstat(full)
      const mode = stat.mode & 0o7777
      if (entry.isDirectory()) {
        hash.update(`directory:${Buffer.byteLength(rel)}:${rel}:${mode}:`)
        await walk(full, rel)
      } else {
        hash.update(`file:${Buffer.byteLength(rel)}:${rel}:${mode}:${stat.size}:`)
        hash.update(await (await import('node:fs/promises')).readFile(full))
      }
    }
  }
  await walk(dir)
  return `sha256:${hash.digest('hex')}`
}

async function makeRootfsFixture(t, {
  codecNames = ['libavcodec.so.61', 'libavutil.so.59', 'libva.so.2', 'libva-drm.so.2', 'libdrm.so.2', 'COPYING.LGPLv2.1', 'COPYING.VAAPI-MIT', 'FFMPEG-NOTICE.txt'],
  attestedCodecNames = codecNames,
  includeWorkflowGateway = false,
  includeAgentTriggerGateway = true,
  attestedAgentTriggerGateway = includeAgentTriggerGateway,
  agentTriggerGatewayPath = '/usr/local/share/chariox/agent-trigger-gateway/agent-trigger-main.mjs',
  tamperAgentTriggerGateway = false,
  includeBuiltinApps = true,
  managedBinaries = [],
  attestedManagedBinaries = managedBinaries,
  attestedBuiltinApps = includeBuiltinApps,
  builtinAppsFiles = [
    ['com.chariox.mail.chariox-app', Buffer.from('signed-mail-archive\n')],
    ['com.chariox.mail.publisher.json', Buffer.from('{"publisher_id":"com.chariox","key_id":"k1","public_key_base64":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="}\n')],
  ],
  corruptAttestationDigestFor = null,
  tamperDiskFile = null,
  tamperBuiltinApps = false,
} = {}) {
  const base = await mkdtemp(join(tmpdir(), 'chariox-verify-rootfs-codecs-'))
  t.after(() => rm(base, { recursive: true, force: true }))
  const rootfs = join(base, 'rootfs')
  await mkdir(rootfs)
  const releaseKeys = generateKeyPairSync('ed25519')
  const builderKeys = generateKeyPairSync('ed25519')
  const releasePin = join(base, 'release.pub')
  const builderPin = join(base, 'builder.pub')
  await writeFile(releasePin, rawPublicKey(releaseKeys.publicKey))
  await writeFile(builderPin, rawPublicKey(builderKeys.publicKey))

  const sourceCommit = 'a'.repeat(40)
  const sourceTree = 'b'.repeat(40)
  const files = new Map([
    ['chariox-kernel', Buffer.from('kernel-bytes\n')],
    ['chariox-managed-bootstrap', Buffer.from('bootstrap-bytes\n')],
    ['chariox-relay', Buffer.from('relay-bytes\n')],
    ['libavcodec.so.61', Buffer.from('avcodec-bytes\n')],
    ['libavutil.so.59', Buffer.from('avutil-bytes\n')],
    ['libva.so.2', Buffer.from('libva-bytes\n')],
    ['libva-drm.so.2', Buffer.from('libva-drm-bytes\n')],
    ['libdrm.so.2', Buffer.from('libdrm-bytes\n')],
    ['COPYING.LGPLv2.1', Buffer.from('GNU LESSER GENERAL PUBLIC LICENSE Version 2.1\n')],
    ['COPYING.VAAPI-MIT', Buffer.from('Permission is hereby granted, free of charge\n')],
    ['FFMPEG-NOTICE.txt', Buffer.from('FFmpeg 7.1.6 notice\n')],
    ['workflow-publication-main.mjs', Buffer.from('export {};\\n')],
    ['agent-trigger-main.mjs', Buffer.from('export {};\n')],
  ])

  for (const name of managedBinaries) files.set(name, Buffer.from(`${name}-bytes\n`))

  const relayPath = '/usr/lib/chariox/slice-build-context/apps/kernel/slice-linux-docker/prebuilt/chariox-relay'
  await put(rootfs, relayPath, files.get('chariox-relay'), 0o755)
  let builtinAppsDigest = null
  const builtinAppsPath = '/usr/local/share/chariox/apps'
  if (includeBuiltinApps) {
    const appsDir = join(rootfs, builtinAppsPath.slice(1))
    await mkdir(appsDir, { recursive: true, mode: 0o755 })
    await chmod(appsDir, 0o755)
    for (const [name, bytes] of builtinAppsFiles) {
      await put(rootfs, `${builtinAppsPath}/${name}`, bytes, 0o644)
    }
    builtinAppsDigest = await shaTree(appsDir)
  }
  const attestation = Buffer.from(JSON.stringify({
    schemaVersion: 1,
    sourceCommit,
    sourceTree,
    target: 'x86_64-unknown-linux-gnu',
    artifacts: [
      { name: 'chariox-kernel', sha256: sha(files.get('chariox-kernel')) },
      { name: 'chariox-managed-bootstrap', sha256: sha(files.get('chariox-managed-bootstrap')) },
      { name: 'chariox-relay', sha256: sha(files.get('chariox-relay')) },
      ...attestedManagedBinaries.map(name => ({
        name,
        sha256: name === corruptAttestationDigestFor ? `sha256:${'f'.repeat(64)}` : sha(files.get(name)),
      })),
      ...attestedCodecNames.map(name => ({
        name,
        sha256: name === corruptAttestationDigestFor ? `sha256:${'f'.repeat(64)}` : sha(files.get(name)),
      })),
      ...(includeWorkflowGateway ? [{
        name: 'workflow-publication-main.mjs',
        sha256: corruptAttestationDigestFor === 'workflow-publication-main.mjs' ? `sha256:${'f'.repeat(64)}` : sha(files.get('workflow-publication-main.mjs')),
      }] : []),
      ...(attestedAgentTriggerGateway ? [{
        name: 'agent-trigger-main.mjs',
        sha256: corruptAttestationDigestFor === 'agent-trigger-main.mjs' ? `sha256:${'f'.repeat(64)}` : sha(files.get('agent-trigger-main.mjs')),
      }] : []),
      ...(attestedBuiltinApps ? [{
        name: 'chariox-builtin-apps',
        sha256: corruptAttestationDigestFor === 'chariox-builtin-apps' ? `sha256:${'f'.repeat(64)}` : (builtinAppsDigest ?? `sha256:${'0'.repeat(64)}`),
      }] : []),
    ],
  }))
  const attestationSig = Buffer.from(sign(null, attestation, builderKeys.privateKey).toString('base64'))
  const builderPub = Buffer.from(rawPublicKey(builderKeys.publicKey))

  const manifestEntries = [
    ['chariox-kernel', '/usr/local/bin/chariox-kernel', files.get('chariox-kernel'), 0o755],
    ['chariox-managed-bootstrap', '/usr/local/bin/chariox-managed-bootstrap', files.get('chariox-managed-bootstrap'), 0o755],
    ['chariox-relay', relayPath, files.get('chariox-relay'), 0o755],
    ...managedBinaries.map(name => [name, `/usr/local/bin/${name}`, files.get(name), 0o755]),
    ...codecNames.map(name => [name, `/usr/local/lib/chariox/display-codecs/${name}`, files.get(name), 0o644]),
    ...(includeWorkflowGateway ? [['workflow-publication-main.mjs', '/usr/local/share/chariox/agent-trigger-gateway/workflow-publication-main.mjs', files.get('workflow-publication-main.mjs'), 0o644]] : []),
    ...(includeAgentTriggerGateway ? [['agent-trigger-main.mjs', agentTriggerGatewayPath, files.get('agent-trigger-main.mjs'), 0o644]] : []),
    ['chariox-build-attestation', '/usr/lib/chariox/build-attestation.json', attestation, 0o644],
    ['chariox-build-attestation-signature', '/usr/lib/chariox/build-attestation.sig', attestationSig, 0o644],
    ['chariox-builder-public-key', '/usr/lib/chariox/builder-public-key', builderPub, 0o644],
  ]
  const artifacts = []
  for (const [name, path, bytes, mode] of manifestEntries) {
    await put(rootfs, path, bytes, mode)
    artifacts.push({ name, path, sha256: sha(bytes) })
  }
  if (includeBuiltinApps) {
    artifacts.push({ name: 'chariox-builtin-apps', path: builtinAppsPath, sha256: builtinAppsDigest })
  }
  if (tamperDiskFile) {
    await put(rootfs, `/usr/local/lib/chariox/display-codecs/${tamperDiskFile}`, Buffer.from('tampered\n'), 0o644)
  }
  if (tamperAgentTriggerGateway) {
    await put(rootfs, agentTriggerGatewayPath, Buffer.from('tampered-gateway\n'), 0o644)
  }
  if (tamperBuiltinApps) {
    await put(rootfs, `${builtinAppsPath}/com.chariox.mail.chariox-app`, Buffer.from('tampered-mail\n'), 0o644)
  }

  const manifest = Buffer.from(JSON.stringify({ schemaVersion: 2, sourceCommit, sourceTree, artifacts }))
  await put(rootfs, '/usr/lib/chariox/release-manifest.json', manifest)
  await put(rootfs, '/usr/lib/chariox/release-manifest.sig', Buffer.from(sign(null, manifest, releaseKeys.privateKey).toString('base64')))
  await put(rootfs, '/usr/lib/chariox/release-public-key', Buffer.from(rawPublicKey(releaseKeys.publicKey)))

  return () => spawnSync(process.execPath, [verifyScript, rootfs, sha(manifest), releasePin, builderPin], { encoding: 'utf8' })
}

test('verify-rootfs accepts a complete display codec and LGPL notice set', async t => {
  const run = await makeRootfsFixture(t)
  const result = run()
  assert.equal(result.status, 0, result.stderr)
})

test('verify-rootfs refuses incomplete display codec or license sets and digest mismatches', async t => {
  const incompleteSets = [
    ['libavcodec.so.61'],
    ['libavutil.so.59'],
    ['libavcodec.so.61', 'libavutil.so.59'],
    ['libavcodec.so.61', 'libavutil.so.59', 'COPYING.LGPLv2.1', 'FFMPEG-NOTICE.txt'],
    ['libavcodec.so.61', 'libavutil.so.59', 'libva.so.2', 'libva-drm.so.2', 'libdrm.so.2', 'COPYING.LGPLv2.1', 'FFMPEG-NOTICE.txt'],
  ]
  for (const codecNames of incompleteSets) {
    const run = await makeRootfsFixture(t, { codecNames })
    const result = run()
    assert.notEqual(result.status, 0, `expected failure for ${codecNames.join(',')}`)
    assert.match(result.stderr, /incomplete display codec artifact set/)
  }

  const wrongDigest = await makeRootfsFixture(t, { corruptAttestationDigestFor: 'COPYING.LGPLv2.1' })
  const wrongDigestResult = wrongDigest()
  assert.notEqual(wrongDigestResult.status, 0)
  assert.match(wrongDigestResult.stderr, /builder attestation artifacts do not match/)

  const tampered = await makeRootfsFixture(t, { tamperDiskFile: 'FFMPEG-NOTICE.txt' })
  const tamperedResult = tampered()
  assert.notEqual(tamperedResult.status, 0)
  assert.match(tamperedResult.stderr, /release artifact FFMPEG-NOTICE\.txt is corrupted/)
})

test('verify-rootfs requires attested flat built-in Apps and refuses absence, invalid layout, or tamper', async t => {
  const absent = (await makeRootfsFixture(t, { includeBuiltinApps: false }))()
  assert.notEqual(absent.status, 0)
  assert.match(absent.stderr, /chariox-builtin-apps/)

  const unattested = (await makeRootfsFixture(t, { attestedBuiltinApps: false }))()
  assert.notEqual(unattested.status, 0)
  assert.match(unattested.stderr, /builder attestation/)

  const wrongDigest = (await makeRootfsFixture(t, { corruptAttestationDigestFor: 'chariox-builtin-apps' }))()
  assert.notEqual(wrongDigest.status, 0)
  assert.match(wrongDigest.stderr, /builder attestation artifacts do not match/)

  const tampered = (await makeRootfsFixture(t, { tamperBuiltinApps: true }))()
  assert.notEqual(tampered.status, 0)
  assert.match(tampered.stderr, /release artifact chariox-builtin-apps is corrupted/)

  const stray = (await makeRootfsFixture(t, {
    builtinAppsFiles: [
      ['com.chariox.mail.chariox-app', Buffer.from('signed-mail-archive\n')],
      ['com.chariox.mail.publisher.json', Buffer.from('{}\n')],
      ['stray.txt', Buffer.from('unexpected\n')],
    ],
  }))()
  assert.notEqual(stray.status, 0)
  assert.match(stray.stderr, /unsupported file|built-in Apps/)

  const nested = (await makeRootfsFixture(t, {
    builtinAppsFiles: [
      ['com.chariox.mail.chariox-app', Buffer.from('signed-mail-archive\n')],
      ['com.chariox.mail.publisher.json', Buffer.from('{}\n')],
      ['sub/extra.chariox-app', Buffer.from('nested\n')],
    ],
  }))()
  assert.notEqual(nested.status, 0)
  assert.match(nested.stderr, /flat|built-in Apps/)
})

test('verify-rootfs validates attested agent-trigger-main.mjs path, digest, and tamper', async t => {
  const unattested = (await makeRootfsFixture(t, { attestedAgentTriggerGateway: false }))()
  assert.notEqual(unattested.status, 0)
  assert.match(unattested.stderr, /builder attestation/)

  const wrongDigest = (await makeRootfsFixture(t, { corruptAttestationDigestFor: 'agent-trigger-main.mjs' }))()
  assert.notEqual(wrongDigest.status, 0)
  assert.match(wrongDigest.stderr, /builder attestation artifacts do not match/)

  const tampered = (await makeRootfsFixture(t, { tamperAgentTriggerGateway: true }))()
  assert.notEqual(tampered.status, 0)
  assert.match(tampered.stderr, /release artifact agent-trigger-main\.mjs is corrupted/)

  const wrongPath = (await makeRootfsFixture(t, { agentTriggerGatewayPath: '/usr/local/share/chariox/wrong/agent-trigger-main.mjs' }))()
  assert.notEqual(wrongPath.status, 0)
  assert.match(wrongPath.stderr, /agent-trigger-main\.mjs must be a regular file/)
})

test('verify-rootfs accepts the command-line program of a managed release only as the builder attested it', async t => {
  const managedBinaries = ['chariox-app-package', 'chariox-app-wasm-worker', 'chariox-app-node-worker', 'chariox']
  const attested = (await makeRootfsFixture(t, { managedBinaries }))()
  assert.equal(attested.status, 0, attested.stderr)

  const unattested = (await makeRootfsFixture(t, { managedBinaries, attestedManagedBinaries: managedBinaries.slice(0, -1) }))()
  assert.notEqual(unattested.status, 0)
  assert.match(unattested.stderr, /builder attestation/)

  const wrongDigest = (await makeRootfsFixture(t, { managedBinaries, corruptAttestationDigestFor: 'chariox' }))()
  assert.notEqual(wrongDigest.status, 0)
  assert.match(wrongDigest.stderr, /builder attestation artifacts do not match/)
})

test('verify-rootfs checks the full managed order with both gateways and the CLI', async t => {
  const managedBinaries = ['chariox-app-package', 'chariox-app-wasm-worker', 'chariox-app-node-worker', 'chariox']
  const full = { managedBinaries, includeWorkflowGateway: true }
  const attested = (await makeRootfsFixture(t, full))()
  assert.equal(attested.status, 0, attested.stderr)
  const mismatch = (await makeRootfsFixture(t, { ...full, corruptAttestationDigestFor: 'workflow-publication-main.mjs' }))()
  assert.notEqual(mismatch.status, 0)
  assert.match(mismatch.stderr, /builder attestation artifacts do not match/)
})
