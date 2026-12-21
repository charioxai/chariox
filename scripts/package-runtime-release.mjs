#!/usr/bin/env node
import { createHash, createPrivateKey, createPublicKey, sign } from 'node:crypto'
import { lstat, mkdir, readFile, readdir, writeFile } from 'node:fs/promises'
import { execFileSync } from 'node:child_process'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { bootArtifacts } from '../deploy/runtime-release/boot-release.mjs'
import { assertLinuxElfPortability } from './lib/linux-elf-portability.mjs'

// Run on the release signer. Lane drills use an ephemeral TEST key only.
const options = Object.fromEntries(process.argv.slice(2).reduce((pairs, arg, i, args) => i % 2 ? pairs : [...pairs, [arg, args[i + 1]]], []))
for (const name of ['kernel', 'bootstrap', 'enrollment-observer', 'bootstrap-unit', 'app-package', 'worker', 'node-worker', 'relay', 'avcodec', 'avutil', 'libva', 'libva-drm', 'libdrm', 'ffmpeg-license', 'vaapi-license', 'ffmpeg-notice', 'builtin-apps-dir', 'signing-key', 'source', 'output']) {
  if (!options[`--${name}`]) throw new Error(`missing --${name}`)
}
const output = resolve(options['--output'])
await mkdir(output, { recursive: false, mode: 0o755 })
await mkdir(join(output, 'artifacts'))
const key = createPrivateKey(await readFile(options['--signing-key']))
if (key.asymmetricKeyType !== 'ed25519') throw new Error('Ed25519 release signing key required')
const publicKey = createPublicKey(key).export({ format: 'der', type: 'spki' }).subarray(-32).toString('base64')
const source = resolve(options['--source'])
const git = args => execFileSync('git', ['-C', source, ...args], { encoding: 'utf8' }).trim()
if (git(['status', '--porcelain']).length) throw new Error('release source worktree must be clean')
const sourceCommit = git(['rev-parse', 'HEAD'])
const sourceTree = git(['rev-parse', 'HEAD^{tree}'])
const sha = bytes => `sha256:${createHash('sha256').update(bytes).digest('hex')}`
const glibcFloor = process.env.CHARIOX_GLIBC_FLOOR || undefined
const glibcxxFloor = process.env.CHARIOX_GLIBCXX_FLOOR || undefined
for (const [flag, kind] of [
  ['kernel', 'executable'], ['bootstrap', 'executable'], ['app-package', 'executable'],
  ['worker', 'executable'], ['node-worker', 'executable'], ['relay', 'executable'],
  ['avcodec', 'codec'], ['avutil', 'codec'], ['libva', 'codec'], ['libva-drm', 'codec'], ['libdrm', 'codec'],
]) {
  await assertLinuxElfPortability(options[`--${flag}`], {
    platform: 'linux-x64',
    glibcFloor,
    glibcxxFloor,
    kind,
    label: flag,
  })
}
const kernel = await readFile(options['--kernel'])
const bootstrap = await readFile(options['--bootstrap'])
const appPackage = await readFile(options['--app-package'])
const worker = await readFile(options['--worker'])
const nodeWorker = await readFile(options['--node-worker'])
const relay = await readFile(options['--relay'])
const avcodec = await readFile(options['--avcodec'])
const avutil = await readFile(options['--avutil'])
const libva = await readFile(options['--libva'])
const libvaDrm = await readFile(options['--libva-drm'])
const libdrm = await readFile(options['--libdrm'])
const ffmpegLicense = await readFile(options['--ffmpeg-license'])
const vaapiLicense = await readFile(options['--vaapi-license'])
const ffmpegNotice = await readFile(options['--ffmpeg-notice'])
const builtinAppsDir = resolve(options['--builtin-apps-dir'])
const builtinAppsMeta = await lstat(builtinAppsDir)
if (builtinAppsMeta.isSymbolicLink() || !builtinAppsMeta.isDirectory()) throw new Error('--builtin-apps-dir must be a real directory')
const builtinEntries = (await readdir(builtinAppsDir)).sort((a, b) => a < b ? -1 : a > b ? 1 : 0)
const expectedBuiltinEntries = ['com.chariox.mail.chariox-app', 'com.chariox.mail.publisher.json']
if (builtinEntries.length !== expectedBuiltinEntries.length || builtinEntries.some((entry, i) => entry !== expectedBuiltinEntries[i])) {
  throw new Error('--builtin-apps-dir must be a flat directory containing exactly com.chariox.mail.chariox-app and com.chariox.mail.publisher.json')
}
for (const entry of builtinEntries) {
  const stat = await lstat(join(builtinAppsDir, entry))
  if (stat.isSymbolicLink() || !stat.isFile()) throw new Error(`--builtin-apps-dir entry must be a regular file: ${entry}`)
}
const mailArchive = await readFile(join(builtinAppsDir, 'com.chariox.mail.chariox-app'))
const mailPin = await readFile(join(builtinAppsDir, 'com.chariox.mail.publisher.json'))
const builtinTreeHash = createHash('sha256')
builtinTreeHash.update(`directory:1:.:${0o755}:`)
for (const [name, bytes] of [['com.chariox.mail.chariox-app', mailArchive], ['com.chariox.mail.publisher.json', mailPin]]) {
  builtinTreeHash.update(`file:${Buffer.byteLength(name)}:${name}:${0o644}:${bytes.length}:`)
  builtinTreeHash.update(bytes)
}
const builtinAppsTreeDigest = `sha256:${builtinTreeHash.digest('hex')}`
const SUPPORTED_TARGETS = new Set(['x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu'])
const target = options['--target'] ?? 'x86_64-unknown-linux-gnu'
if (!SUPPORTED_TARGETS.has(target)) {
  throw new Error('unsupported --target: expected x86_64-unknown-linux-gnu or aarch64-unknown-linux-gnu')
}
const attestation = Buffer.from(JSON.stringify({ schemaVersion: 1, sourceCommit, sourceTree, target, artifacts: [
  { name: 'chariox-kernel', sha256: sha(kernel) },
  { name: 'chariox-managed-bootstrap', sha256: sha(bootstrap) },
  { name: 'chariox-relay', sha256: sha(relay) },
  { name: 'chariox-app-package', sha256: sha(appPackage) },
  { name: 'chariox-app-wasm-worker', sha256: sha(worker) },
  { name: 'chariox-app-node-worker', sha256: sha(nodeWorker) },
  { name: 'libavcodec.so.61', sha256: sha(avcodec) }, { name: 'libavutil.so.59', sha256: sha(avutil) },
  { name: 'libva.so.2', sha256: sha(libva) }, { name: 'libva-drm.so.2', sha256: sha(libvaDrm) }, { name: 'libdrm.so.2', sha256: sha(libdrm) },
  { name: 'COPYING.LGPLv2.1', sha256: sha(ffmpegLicense) }, { name: 'COPYING.VAAPI-MIT', sha256: sha(vaapiLicense) }, { name: 'FFMPEG-NOTICE.txt', sha256: sha(ffmpegNotice) },
  { name: 'chariox-builtin-apps', sha256: builtinAppsTreeDigest },
] }) + '\n')
const directory = dirname(fileURLToPath(import.meta.url))
const contents = new Map([
  ['chariox-kernel', kernel], ['chariox-managed-bootstrap', bootstrap],
  ['chariox-app-package', appPackage], ['chariox-app-wasm-worker', worker], ['chariox-app-node-worker', nodeWorker],
  ['libavcodec.so.61', avcodec], ['libavutil.so.59', avutil],
  ['libva.so.2', libva], ['libva-drm.so.2', libvaDrm], ['libdrm.so.2', libdrm],
  ['COPYING.LGPLv2.1', ffmpegLicense], ['COPYING.VAAPI-MIT', vaapiLicense], ['FFMPEG-NOTICE.txt', ffmpegNotice],
  ['com.chariox.mail.chariox-app', mailArchive], ['com.chariox.mail.publisher.json', mailPin],
  ['chariox-enrollment-observer', await readFile(options['--enrollment-observer'])],
  ['chariox-managed-bootstrap.service', await readFile(options['--bootstrap-unit'])],
  ['chariox-build-attestation', attestation],
  ['chariox-build-attestation-signature', Buffer.from(sign(null, attestation, key).toString('base64') + '\n')],
  ['chariox-builder-public-key', Buffer.from(publicKey + '\n')],
])
const artifacts = []
for (const [name, path] of bootArtifacts) {
  const bytes = contents.get(name)
  await writeFile(join(output, 'artifacts', name), bytes, { mode: 0o644 })
  artifacts.push({ name, path, sha256: sha(bytes) })
}
const manifest = Buffer.from(JSON.stringify({ schemaVersion: 2, sourceCommit, sourceTree, artifacts }) + '\n')
await writeFile(join(output, 'release-manifest.json'), manifest)
await writeFile(join(output, 'release-manifest.sig'), sign(null, manifest, key).toString('base64') + '\n')
console.log(JSON.stringify({ digest: sha(manifest), sourceCommit, sourceTree, output }))
