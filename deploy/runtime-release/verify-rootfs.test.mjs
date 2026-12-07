import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { createHash, generateKeyPairSync, sign } from 'node:crypto'
import { chmod, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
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

async function makeRootfsFixture(t, {
  codecNames = ['libavcodec.so.61', 'libavutil.so.59', 'COPYING.LGPLv2.1', 'FFMPEG-NOTICE.txt'],
  attestedCodecNames = codecNames,
  corruptAttestationDigestFor = null,
  tamperDiskFile = null,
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
    ['COPYING.LGPLv2.1', Buffer.from('GNU LESSER GENERAL PUBLIC LICENSE Version 2.1\n')],
    ['FFMPEG-NOTICE.txt', Buffer.from('FFmpeg 7.1.6 notice\n')],
  ])

  const relayPath = '/usr/lib/chariox/slice-build-context/apps/kernel/slice-linux-docker/prebuilt/chariox-relay'
  await put(rootfs, relayPath, files.get('chariox-relay'), 0o755)
  const attestation = Buffer.from(JSON.stringify({
    schemaVersion: 1,
    sourceCommit,
    sourceTree,
    target: 'x86_64-unknown-linux-gnu',
    artifacts: [
      { name: 'chariox-kernel', sha256: sha(files.get('chariox-kernel')) },
      { name: 'chariox-managed-bootstrap', sha256: sha(files.get('chariox-managed-bootstrap')) },
      { name: 'chariox-relay', sha256: sha(files.get('chariox-relay')) },
      ...attestedCodecNames.map(name => ({
        name,
        sha256: name === corruptAttestationDigestFor ? `sha256:${'f'.repeat(64)}` : sha(files.get(name)),
      })),
    ],
  }))
  const attestationSig = Buffer.from(sign(null, attestation, builderKeys.privateKey).toString('base64'))
  const builderPub = Buffer.from(rawPublicKey(builderKeys.publicKey))

  const manifestEntries = [
    ['chariox-kernel', '/usr/local/bin/chariox-kernel', files.get('chariox-kernel'), 0o755],
    ['chariox-managed-bootstrap', '/usr/local/bin/chariox-managed-bootstrap', files.get('chariox-managed-bootstrap'), 0o755],
    ['chariox-relay', relayPath, files.get('chariox-relay'), 0o755],
    ...codecNames.map(name => [name, `/usr/local/lib/chariox/display-codecs/${name}`, files.get(name), 0o644]),
    ['chariox-build-attestation', '/usr/lib/chariox/build-attestation.json', attestation, 0o644],
    ['chariox-build-attestation-signature', '/usr/lib/chariox/build-attestation.sig', attestationSig, 0o644],
    ['chariox-builder-public-key', '/usr/lib/chariox/builder-public-key', builderPub, 0o644],
  ]
  const artifacts = []
  for (const [name, path, bytes, mode] of manifestEntries) {
    await put(rootfs, path, bytes, mode)
    artifacts.push({ name, path, sha256: sha(bytes) })
  }
  if (tamperDiskFile) {
    await put(rootfs, `/usr/local/lib/chariox/display-codecs/${tamperDiskFile}`, Buffer.from('tampered\n'), 0o644)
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
    ['libavcodec.so.61', 'libavutil.so.59', 'COPYING.LGPLv2.1'],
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
