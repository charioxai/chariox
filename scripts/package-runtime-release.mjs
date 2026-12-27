#!/usr/bin/env node
import { createHash, createPrivateKey, createPublicKey, sign, verify } from 'node:crypto'
import { lstat, mkdir, readFile, readdir, rm, writeFile } from 'node:fs/promises'
import { execFileSync } from 'node:child_process'
import { join, relative, resolve, sep } from 'node:path'
import { gzipSync } from 'node:zlib'
import { bootArtifacts } from '../deploy/runtime-release/boot-release.mjs'
import { assertLinuxElfPortability } from './lib/linux-elf-portability.mjs'

// Inline mode runs on the release signer (or lane drills with an ephemeral TEST key).
// Split mode: `prepare` on the builder (no private key) -> `sign-runtime-release.mjs` on the offline signer
// (KB-sized request/signatures only) -> `assemble` on the builder (verifies signatures & local artifact hashes).

const ED25519_SPKI_PREFIX = Buffer.from('302a300506032b6570032100', 'hex')
const ATTESTATION_SIG_NAME = 'chariox-build-attestation-signature'
const GATEWAY_ARCHIVE_NAME = 'chariox-agent-trigger-gateway.tar.gz'
const GATEWAY_REL_PATH = /^[A-Za-z0-9._-]+(?:\/[A-Za-z0-9._-]+)*$/
// The built-in App files of a boot release: no other file, and none missing.
const BUILTIN_APP_FILES = [...bootArtifacts].filter(([, path]) => path.startsWith('/usr/local/share/chariox/apps/')).map(([name]) => name).sort()
const SUPPORTED_TARGETS = new Set(['x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu'])
const SHARED_OPTIONS = [
  'kernel', 'bootstrap', 'enrollment-observer', 'bootstrap-unit',
  'app-package', 'worker', 'node-worker', 'relay',
  'avcodec', 'avutil', 'libva', 'libva-drm', 'libdrm',
  'ffmpeg-license', 'vaapi-license', 'ffmpeg-notice',
  'builtin-apps-dir', 'agent-trigger-gateway', 'source', 'output',
]

const shaHex = bytes => createHash('sha256').update(bytes).digest('hex')
const sha = bytes => `sha256:${shaHex(bytes)}`

function parseCli(argv) {
  let mode = 'inline'
  let rest = argv
  if (argv[0] === 'prepare' || argv[0] === 'assemble') {
    mode = argv[0]
    rest = argv.slice(1)
  }
  if (rest.length % 2 !== 0) throw new Error('options must be --name value pairs')
  const options = {}
  for (let i = 0; i < rest.length; i += 2) {
    const flag = rest[i]
    const value = rest[i + 1]
    if (!flag.startsWith('--') || !value) throw new Error(`invalid option: ${flag}`)
    if (Object.hasOwn(options, flag)) throw new Error(`duplicate option: ${flag}`)
    options[flag] = value
  }
  return { mode, options }
}
async function requireRegularFile(path, label, maxBytes) {
  const meta = await lstat(path).catch((error) => {
    throw new Error(`${label} cannot be read: ${error.message}`)
  })
  if (meta.isSymbolicLink() || !meta.isFile() || (maxBytes !== undefined && meta.size > maxBytes)) {
    throw new Error(`${label} must be a bounded regular file`)
  }
  return meta
}

async function loadTrustedReleasePublicKey(path) {
  const resolved = resolve(path)
  await requireRegularFile(resolved, 'trusted release public key', 4096)
  const text = (await readFile(resolved, 'utf8')).trim()
  if (text.startsWith('-----BEGIN PUBLIC KEY-----')) {
    const key = createPublicKey(text)
    if (key.asymmetricKeyType !== 'ed25519') throw new Error('trusted release public key must be Ed25519')
    const der = key.export({ format: 'der', type: 'spki' })
    const raw = der.subarray(-32)
    return { base64: raw.toString('base64'), key }
  }
  if (!/^[A-Za-z0-9+/]{43}=$/.test(text)) {
    throw new Error('trusted release public key must be 44-char base64 or Ed25519 SPKI PEM')
  }
  const raw = Buffer.from(text, 'base64')
  if (raw.length !== 32 || raw.toString('base64') !== text) {
    throw new Error('trusted release public key is not canonical base64')
  }
  const key = createPublicKey({ key: Buffer.concat([ED25519_SPKI_PREFIX, raw]), format: 'der', type: 'spki' })
  return { base64: text, key }
}

function decodeSignatureBase64(bytes, label) {
  const text = bytes.toString('utf8').trim()
  if (!/^[A-Za-z0-9+/]{86}==$/.test(text)) throw new Error(`invalid ${label} format`)
  const decoded = Buffer.from(text, 'base64')
  if (decoded.length !== 64 || decoded.toString('base64') !== text) {
    throw new Error(`invalid ${label} encoding`)
  }
  return { raw: decoded, canonicalBytes: Buffer.from(`${text}\n`) }
}

function encodeUstarEntry(relPath, bytes, isDir) {
  const header = Buffer.alloc(512)
  let name = relPath
  let prefix = ''
  if (Buffer.byteLength(name) > 100) {
    const slash = name.lastIndexOf('/')
    if (slash <= 0) throw new Error(`--agent-trigger-gateway path is too long for USTAR: ${relPath}`)
    prefix = name.slice(0, slash)
    name = name.slice(slash + 1)
    if (Buffer.byteLength(prefix) > 155 || Buffer.byteLength(name) > 100) {
      throw new Error(`--agent-trigger-gateway path is too long for USTAR: ${relPath}`)
    }
  }
  header.write(name, 0, 100, 'utf8')
  header.write(isDir ? '0000755\0' : '0000644\0', 100, 8, 'ascii')
  header.write('0000000\0', 108, 8, 'ascii')
  header.write('0000000\0', 116, 8, 'ascii')
  header.write(`${(isDir ? 0 : bytes.length).toString(8).padStart(11, '0')}\0`, 124, 12, 'ascii')
  header.write('00000000000\0', 136, 12, 'ascii')
  header.fill(0x20, 148, 156)
  header.write(isDir ? '5' : '0', 156, 1, 'ascii')
  header.write('ustar\0', 257, 6, 'ascii')
  header.write('00', 263, 2, 'ascii')
  if (prefix) header.write(prefix, 345, 155, 'utf8')
  let sum = 0
  for (const byte of header) sum += byte
  header.write(`${sum.toString(8).padStart(6, '0')}\0 `, 148, 8, 'ascii')
  if (isDir || bytes.length === 0) return header
  const pad = (512 - (bytes.length % 512)) % 512
  return Buffer.concat([header, bytes, Buffer.alloc(pad)])
}

async function packAgentTriggerGateway(gatewayDir) {
  const meta = await lstat(gatewayDir)
  if (meta.isSymbolicLink() || !meta.isDirectory()) throw new Error('--agent-trigger-gateway must be a real directory')
  const treeHash = createHash('sha256')
  treeHash.update(`directory:1:.:${0o755}:`)
  const blocks = []
  const files = new Set()
  let totalBytes = 0
  async function walk(current) {
    const entries = (await readdir(current)).sort((a, b) => a < b ? -1 : a > b ? 1 : 0)
    for (const name of entries) {
      const full = join(current, name)
      const rel = relative(gatewayDir, full).split(sep).join('/')
      if (!GATEWAY_REL_PATH.test(rel) || rel.split('/').some(part => part === '.' || part === '..')) {
        throw new Error(`--agent-trigger-gateway contains unsafe path: ${rel}`)
      }
      const stat = await lstat(full)
      if (stat.isSymbolicLink()) throw new Error(`--agent-trigger-gateway contains a symbolic link: ${rel}`)
      if (stat.isDirectory()) {
        treeHash.update(`directory:${Buffer.byteLength(rel)}:${rel}:${0o755}:`)
        blocks.push(encodeUstarEntry(rel, Buffer.alloc(0), true))
        await walk(full)
      } else if (stat.isFile()) {
        const bytes = await readFile(full)
        totalBytes += bytes.length
        if (files.size >= 2048 || totalBytes > 64 * 1024 * 1024) {
          throw new Error('--agent-trigger-gateway exceeds size or file count limit')
        }
        treeHash.update(`file:${Buffer.byteLength(rel)}:${rel}:${0o644}:${bytes.length}:`)
        treeHash.update(bytes)
        blocks.push(encodeUstarEntry(rel, bytes, false))
        files.add(rel)
      } else {
        throw new Error(`--agent-trigger-gateway contains an unsupported file type: ${rel}`)
      }
    }
  }
  await walk(gatewayDir)
  for (const required of ['agent-trigger-main.mjs', 'agent-trigger-assets/viewer.js']) {
    if (!files.has(required)) {
      throw new Error(`--agent-trigger-gateway is missing required file ${required}`)
    }
  }
  const tar = Buffer.concat([...blocks, Buffer.alloc(1024)])
  const archive = gzipSync(tar, { level: 9 })
  archive[4] = archive[5] = archive[6] = archive[7] = 0
  archive[9] = 3
  return { archive, treeDigest: `sha256:${treeHash.digest('hex')}` }
}

async function collectArtifacts(options, publicKeyBase64) {
  const source = resolve(options['--source'])
  const git = args => execFileSync('git', ['-C', source, ...args], { encoding: 'utf8' }).trim()
  if (git(['status', '--porcelain']).length) throw new Error('release source worktree must be clean')
  const sourceCommit = git(['rev-parse', 'HEAD'])
  const sourceTree = git(['rev-parse', 'HEAD^{tree}'])

  const target = options['--target'] ?? 'x86_64-unknown-linux-gnu'
  if (!SUPPORTED_TARGETS.has(target)) {
    throw new Error('unsupported --target: expected x86_64-unknown-linux-gnu or aarch64-unknown-linux-gnu')
  }
  const elfPlatform = target === 'aarch64-unknown-linux-gnu' ? 'linux-arm64' : 'linux-x64'
  const glibcFloor = process.env.CHARIOX_GLIBC_FLOOR || undefined
  const glibcxxFloor = process.env.CHARIOX_GLIBCXX_FLOOR || undefined
  for (const [flag, kind] of [
    ['kernel', 'executable'], ['bootstrap', 'executable'], ['app-package', 'executable'],
    ['worker', 'executable'], ['node-worker', 'executable'], ['relay', 'executable'],
    ['avcodec', 'codec'], ['avutil', 'codec'], ['libva', 'codec'], ['libva-drm', 'codec'], ['libdrm', 'codec'],
  ]) {
    await assertLinuxElfPortability(options[`--${flag}`], {
      platform: elfPlatform,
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
  if (builtinEntries.length !== BUILTIN_APP_FILES.length || builtinEntries.some((entry, i) => entry !== BUILTIN_APP_FILES[i])) {
    throw new Error(`--builtin-apps-dir must be a flat directory containing exactly ${BUILTIN_APP_FILES.join(', ')}`)
  }
  const builtinApps = []
  for (const entry of builtinEntries) {
    const stat = await lstat(join(builtinAppsDir, entry))
    if (stat.isSymbolicLink() || !stat.isFile()) throw new Error(`--builtin-apps-dir entry must be a regular file: ${entry}`)
    builtinApps.push([entry, await readFile(join(builtinAppsDir, entry))])
  }
  const builtinTreeHash = createHash('sha256')
  builtinTreeHash.update(`directory:1:.:${0o755}:`)
  for (const [name, bytes] of builtinApps) {
    builtinTreeHash.update(`file:${Buffer.byteLength(name)}:${name}:${0o644}:${bytes.length}:`)
    builtinTreeHash.update(bytes)
  }
  const builtinAppsTreeDigest = `sha256:${builtinTreeHash.digest('hex')}`
  const gateway = await packAgentTriggerGateway(resolve(options['--agent-trigger-gateway']))
  const attestation = Buffer.from(JSON.stringify({
    schemaVersion: 1,
    sourceCommit,
    sourceTree,
    target,
    artifacts: [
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
      { name: 'chariox-agent-trigger-gateway', sha256: gateway.treeDigest },
    ],
  }) + '\n')

  const contents = new Map([
    ['chariox-kernel', kernel], ['chariox-managed-bootstrap', bootstrap],
    ['chariox-app-package', appPackage], ['chariox-app-wasm-worker', worker], ['chariox-app-node-worker', nodeWorker],
    ['libavcodec.so.61', avcodec], ['libavutil.so.59', avutil],
    ['libva.so.2', libva], ['libva-drm.so.2', libvaDrm], ['libdrm.so.2', libdrm],
    ['COPYING.LGPLv2.1', ffmpegLicense], ['COPYING.VAAPI-MIT', vaapiLicense], ['FFMPEG-NOTICE.txt', ffmpegNotice],
    ...builtinApps,
    [GATEWAY_ARCHIVE_NAME, gateway.archive],
    ['LICENSE', await readFile(join(source, 'LICENSE'))], ['THIRD_PARTY_LICENSES.md', await readFile(join(source, 'THIRD_PARTY_LICENSES.md'))],
    ['chariox-enrollment-observer', await readFile(options['--enrollment-observer'])],
    ['chariox-managed-bootstrap.service', await readFile(options['--bootstrap-unit'])],
    ['chariox-build-attestation', attestation],
    ['chariox-builder-public-key', Buffer.from(publicKeyBase64 + '\n')],
  ])
  return { sourceCommit, sourceTree, attestation, contents }
}

function assertExactOptions(options, required, optional = []) {
  const allowed = new Set([...required, ...optional].map(name => `--${name}`))
  for (const name of required) {
    if (!options[`--${name}`]) throw new Error(`missing --${name}`)
  }
  for (const flag of Object.keys(options)) {
    if (!allowed.has(flag)) throw new Error(`unexpected option: ${flag}`)
  }
}

const { mode, options } = parseCli(process.argv.slice(2))

if (mode === 'inline') {
  assertExactOptions(options, [...SHARED_OPTIONS, 'signing-key'], ['target'])
  const output = resolve(options['--output'])
  await mkdir(output, { recursive: false, mode: 0o755 })
  await mkdir(join(output, 'artifacts'))
  const key = createPrivateKey(await readFile(options['--signing-key']))
  if (key.asymmetricKeyType !== 'ed25519') throw new Error('Ed25519 release signing key required')
  const publicKey = createPublicKey(key).export({ format: 'der', type: 'spki' }).subarray(-32).toString('base64')
  const { sourceCommit, sourceTree, attestation, contents } = await collectArtifacts(options, publicKey)
  contents.set(ATTESTATION_SIG_NAME, Buffer.from(sign(null, attestation, key).toString('base64') + '\n'))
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
} else if (mode === 'prepare') {
  assertExactOptions(options, [...SHARED_OPTIONS, 'trusted-release-public-key'], ['target'])
  const trusted = await loadTrustedReleasePublicKey(options['--trusted-release-public-key'])
  const output = resolve(options['--output'])
  await mkdir(output, { recursive: false, mode: 0o755 })
  await mkdir(join(output, 'artifacts'))
  const signingRequestDir = join(output, 'signing-request')
  await mkdir(signingRequestDir, { recursive: false, mode: 0o755 })

  const { sourceCommit, sourceTree, attestation, contents } = await collectArtifacts(options, trusted.base64)
  const templateArtifacts = []
  for (const [name, path] of bootArtifacts) {
    if (name === ATTESTATION_SIG_NAME) continue
    const bytes = contents.get(name)
    await writeFile(join(output, 'artifacts', name), bytes, { mode: 0o644 })
    templateArtifacts.push({ name, path, sha256: sha(bytes) })
  }
  const templateBytes = Buffer.from(JSON.stringify({
    schemaVersion: 2,
    sourceCommit,
    sourceTree,
    artifacts: templateArtifacts,
  }) + '\n')
  const requestBytes = Buffer.from(JSON.stringify({
    schemaVersion: 1,
    sourceCommit,
    sourceTree,
    releasePublicKey: trusted.base64,
    attestationSha256: shaHex(attestation),
    manifestTemplateSha256: shaHex(templateBytes),
  }) + '\n')

  await writeFile(join(signingRequestDir, 'build-attestation.json'), attestation, { flag: 'wx', mode: 0o644 })
  await writeFile(join(signingRequestDir, 'release-manifest-template.json'), templateBytes, { flag: 'wx', mode: 0o644 })
  await writeFile(join(signingRequestDir, 'request.json'), requestBytes, { flag: 'wx', mode: 0o644 })
  console.log(JSON.stringify({
    mode: 'prepare',
    output,
    signingRequestDir,
    requestSha256: shaHex(requestBytes),
    sourceCommit,
    sourceTree,
  }))
} else {
  assertExactOptions(options, ['output', 'signed', 'trusted-release-public-key'])
  const trusted = await loadTrustedReleasePublicKey(options['--trusted-release-public-key'])
  const output = resolve(options['--output'])
  const signedDir = resolve(options['--signed'])
  const outMeta = await lstat(output)
  const signedMeta = await lstat(signedDir)
  if (outMeta.isSymbolicLink() || !outMeta.isDirectory()) throw new Error('--output must be a prepared release directory')
  if (signedMeta.isSymbolicLink() || !signedMeta.isDirectory()) throw new Error('--signed must be a signed output directory')

  const signedAttestationSigPath = join(signedDir, ATTESTATION_SIG_NAME)
  const signedManifestPath = join(signedDir, 'release-manifest.json')
  const signedManifestSigPath = join(signedDir, 'release-manifest.sig')
  await requireRegularFile(signedAttestationSigPath, 'signed attestation signature', 1024)
  await requireRegularFile(signedManifestPath, 'signed release manifest', 64 * 1024)
  await requireRegularFile(signedManifestSigPath, 'signed release manifest signature', 1024)

  const attestationSig = decodeSignatureBase64(await readFile(signedAttestationSigPath), 'attestation signature')
  const manifestBytes = await readFile(signedManifestPath)
  const manifestSig = decodeSignatureBase64(await readFile(signedManifestSigPath), 'release manifest signature')

  if (!verify(null, manifestBytes, trusted.key, manifestSig.raw)) {
    throw new Error('release manifest signature does not verify with trusted release public key')
  }
  const manifest = JSON.parse(manifestBytes.toString('utf8'))
  if (
    !Buffer.from(JSON.stringify(manifest) + '\n').equals(manifestBytes) ||
    manifest.schemaVersion !== 2 ||
    !/^[a-f0-9]{40}$/.test(manifest.sourceCommit ?? '') ||
    !/^[a-f0-9]{40}$/.test(manifest.sourceTree ?? '') ||
    !Array.isArray(manifest.artifacts) ||
    manifest.artifacts.length !== bootArtifacts.size
  ) {
    throw new Error('signed release manifest schema is invalid')
  }

  const artifactsDir = join(output, 'artifacts')
  const artifactsDirMeta = await lstat(artifactsDir)
  if (artifactsDirMeta.isSymbolicLink() || !artifactsDirMeta.isDirectory()) {
    throw new Error('prepared artifacts directory is missing or unsafe')
  }
  const attestationOnDisk = await readFile(join(artifactsDir, 'chariox-build-attestation'))
  if (!verify(null, attestationOnDisk, trusted.key, attestationSig.raw)) {
    throw new Error('build attestation signature does not verify with trusted release public key')
  }
  const pubKeyOnDisk = (await readFile(join(artifactsDir, 'chariox-builder-public-key'), 'utf8')).trim()
  if (pubKeyOnDisk !== trusted.base64) {
    throw new Error('prepared builder public key does not match trusted release public key')
  }

  const expectedOrder = [...bootArtifacts.entries()]
  for (let i = 0; i < expectedOrder.length; i++) {
    const [expectedName, expectedPath] = expectedOrder[i]
    const entry = manifest.artifacts[i]
    if (!entry || entry.name !== expectedName || entry.path !== expectedPath || !/^sha256:[a-f0-9]{64}$/.test(entry.sha256)) {
      throw new Error(`signed manifest artifact entry mismatch at ${expectedName}`)
    }
    const actualBytes = expectedName === ATTESTATION_SIG_NAME
      ? attestationSig.canonicalBytes
      : await readFile(join(artifactsDir, expectedName))
    if (sha(actualBytes) !== entry.sha256) {
      throw new Error(`artifact digest mismatch on disk for ${expectedName}`)
    }
  }

  await writeFile(join(artifactsDir, ATTESTATION_SIG_NAME), attestationSig.canonicalBytes, { flag: 'wx', mode: 0o644 })
  await writeFile(join(output, 'release-manifest.json'), manifestBytes, { flag: 'wx', mode: 0o644 })
  await writeFile(join(output, 'release-manifest.sig'), manifestSig.canonicalBytes, { flag: 'wx', mode: 0o644 })
  await rm(join(output, 'signing-request'), { recursive: true, force: true })
  console.log(JSON.stringify({ digest: sha(manifestBytes), sourceCommit: manifest.sourceCommit, sourceTree: manifest.sourceTree, output }))
}
