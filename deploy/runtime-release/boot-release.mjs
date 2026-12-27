#!/usr/bin/env node
// This verifier is installed in the base image, never downloaded with a release.
import { createHash, createPublicKey, verify } from 'node:crypto'
import { createWriteStream } from 'node:fs'
import { chmod, lstat, mkdir, mkdtemp, readFile, rename, rm, symlink, writeFile } from 'node:fs/promises'
import { dirname, join, relative, resolve } from 'node:path'
import { pipeline } from 'node:stream/promises'
import { Transform } from 'node:stream'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { execFile } from 'node:child_process'
import { gunzipSync } from 'node:zlib'

const run = promisify(execFile)
const spki = Buffer.from('302a300506032b6570032100', 'hex')
const GATEWAY_ARCHIVE_NAME = 'chariox-agent-trigger-gateway.tar.gz'
const GATEWAY_PATH = '/usr/local/share/chariox/agent-trigger-gateway'
const MAX_GATEWAY_ARCHIVE_BYTES = 32 * 1024 * 1024
const MAX_GATEWAY_EXTRACTED_BYTES = 64 * 1024 * 1024
const MAX_GATEWAY_FILES = 2048
const GATEWAY_REL_PATH = /^[A-Za-z0-9._-]+(?:\/[A-Za-z0-9._-]+)*$/
export const bootArtifacts = new Map([
  ['chariox-kernel', '/usr/local/bin/chariox-kernel'],
  ['chariox-managed-bootstrap', '/usr/local/bin/chariox-managed-bootstrap'],
  ['chariox-enrollment-observer', '/usr/lib/chariox/enrollment-evidence.mjs'],
  ['chariox-managed-bootstrap.service', '/etc/systemd/system/chariox-managed-bootstrap.service'],
  // The kernel opens its App workers beside its own executable (WasmRuntime::beside_kernel, NodeRuntime::beside_kernel)
  // and managed bootstrap verifies the complete three-binary App artifact set.
  ['chariox-app-package', '/usr/local/bin/chariox-app-package'],
  ['chariox-app-wasm-worker', '/usr/local/bin/chariox-app-wasm-worker'],
  ['chariox-app-node-worker', '/usr/local/bin/chariox-app-node-worker'],
  // The kernel loads its pinned FFmpeg and VAAPI codec libraries from <prefix>/lib/chariox/display-codecs/.
  ['libavcodec.so.61', '/usr/local/lib/chariox/display-codecs/libavcodec.so.61'],
  ['libavutil.so.59', '/usr/local/lib/chariox/display-codecs/libavutil.so.59'],
  ['libva.so.2', '/usr/local/lib/chariox/display-codecs/libva.so.2'],
  ['libva-drm.so.2', '/usr/local/lib/chariox/display-codecs/libva-drm.so.2'],
  ['libdrm.so.2', '/usr/local/lib/chariox/display-codecs/libdrm.so.2'],
  ['COPYING.LGPLv2.1', '/usr/local/lib/chariox/display-codecs/COPYING.LGPLv2.1'],
  ['COPYING.VAAPI-MIT', '/usr/local/lib/chariox/display-codecs/COPYING.VAAPI-MIT'],
  ['FFMPEG-NOTICE.txt', '/usr/local/lib/chariox/display-codecs/FFMPEG-NOTICE.txt'],
  // The signed built-in Apps of a machine that Chariox starts for its owner, scanned by
  // apps/kernel/state/src/runtime/builtin_apps.rs. The list is exact: the packager and the kernel refuse a missing and an
  // extra App (such a machine has no camera).
  ['com.chariox.calendar.chariox-app', '/usr/local/share/chariox/apps/com.chariox.calendar.chariox-app'],
  ['com.chariox.calendar.publisher.json', '/usr/local/share/chariox/apps/com.chariox.calendar.publisher.json'],
  ['com.chariox.mail.chariox-app', '/usr/local/share/chariox/apps/com.chariox.mail.chariox-app'],
  ['com.chariox.mail.publisher.json', '/usr/local/share/chariox/apps/com.chariox.mail.publisher.json'],
  // The bundled local HTTP agent-trigger gateway extracted to /usr/local/share/chariox/agent-trigger-gateway.
  [GATEWAY_ARCHIVE_NAME, GATEWAY_PATH],
  // The licence texts of Chariox and of every crate and package compiled into the binaries above.
  ['LICENSE', '/usr/local/share/doc/chariox/LICENSE'],
  ['THIRD_PARTY_LICENSES.md', '/usr/local/share/doc/chariox/THIRD_PARTY_LICENSES.md'],
  ['chariox-build-attestation', '/usr/lib/chariox/build-attestation.json'],
  ['chariox-build-attestation-signature', '/usr/lib/chariox/build-attestation.sig'],
  ['chariox-builder-public-key', '/usr/lib/chariox/builder-public-key'],
])
const sha = bytes => `sha256:${createHash('sha256').update(bytes).digest('hex')}`
const fail = message => { throw new Error(message) }

function releaseUrl(value) {
  const url = new URL(value)
  if (url.protocol !== 'https:' || url.username || url.password || url.search || url.hash || !url.pathname.endsWith('/')) {
    fail('release URL must be an immutable HTTPS directory without credentials, query or fragment')
  }
  return url
}
async function response(fetcher, url) {
  const result = await fetcher(url, { redirect: 'error', signal: AbortSignal.timeout(120000) })
  if (result.status !== 200 || result.redirected || !result.body) fail('release download failed; retry the pinned release')
  return result
}
async function bounded(fetcher, url, limit) {
  const result = await response(fetcher, url)
  const chunks = []
  let size = 0
  for await (const chunk of result.body) {
    size += chunk.length
    if (size > limit) fail('release metadata exceeds its limit')
    chunks.push(chunk)
  }
  return Buffer.concat(chunks)
}
function authenticate(bytes, signature, trusted, digest) {
  if (!/^sha256:[0-9a-f]{64}$/.test(digest) || sha(bytes) !== digest) fail('release manifest digest mismatch')
  const key = trusted.toString().trim()
  const sig = signature.toString().trim()
  if (!/^[A-Za-z0-9+/]{43}=$/.test(key) || !/^[A-Za-z0-9+/]{86}==$/.test(sig)) fail('invalid release trust material')
  const publicKey = createPublicKey({ key: Buffer.concat([spki, Buffer.from(key, 'base64')]), format: 'der', type: 'spki' })
  if (!verify(null, bytes, publicKey, Buffer.from(sig, 'base64'))) fail('release manifest signature mismatch')
  const manifest = JSON.parse(bytes)
  if (manifest.schemaVersion !== 2 || !/^[0-9a-f]{40}$/.test(manifest.sourceCommit) || !/^[0-9a-f]{40}$/.test(manifest.sourceTree) ||
      Object.keys(manifest).sort().join(',') !== 'artifacts,schemaVersion,sourceCommit,sourceTree' ||
      !Array.isArray(manifest.artifacts) || manifest.artifacts.length !== bootArtifacts.size) fail('unsupported boot release manifest')
  const seen = new Set()
  for (const artifact of manifest.artifacts) {
    if (Object.keys(artifact).sort().join(',') !== 'name,path,sha256' || seen.has(artifact.name) ||
        bootArtifacts.get(artifact.name) !== artifact.path || !/^sha256:[0-9a-f]{64}$/.test(artifact.sha256)) fail('invalid boot release artifact')
    seen.add(artifact.name)
  }
  for (const name of bootArtifacts.keys()) if (!seen.has(name)) fail('required boot artifact missing')
  return manifest
}
async function realDirectories(path) {
  const parent = dirname(path)
  if (parent !== path) await realDirectories(parent)
  try { await mkdir(path, { mode: 0o755 }) } catch (error) { if (error.code !== 'EEXIST') throw error }
  const stat = await lstat(path)
  if (!stat.isDirectory() || stat.isSymbolicLink()) fail('boot destination has an unsafe ancestor')
}
async function downloadArtifact(fetcher, url, path, digest) {
  const result = await response(fetcher, url)
  const hash = createHash('sha256')
  let bytes = 0
  const check = new Transform({ transform(chunk, encoding, callback) {
    bytes += chunk.length
    if (bytes > 1024 ** 3) return callback(new Error('release artifact exceeds its limit'))
    hash.update(chunk)
    callback(null, chunk)
  } })
  await realDirectories(dirname(path))
  await pipeline(result.body, check, createWriteStream(path, { flags: 'wx', mode: 0o600 }))
  if (`sha256:${hash.digest('hex')}` !== digest) fail('release artifact digest mismatch')
}
function tarString(block, start, length) {
  const slice = block.subarray(start, start + length)
  const nul = slice.indexOf(0)
  return slice.subarray(0, nul === -1 ? length : nul).toString('utf8')
}
function tarOctal(block, start, length) {
  const text = tarString(block, start, length).trim()
  if (!/^[0-7]+$/.test(text)) fail('gateway archive header has invalid octal field')
  return Number.parseInt(text, 8)
}
async function extractGatewayArchive(archiveBytes, destDir) {
  const tar = gunzipSync(archiveBytes, { maxOutputLength: MAX_GATEWAY_EXTRACTED_BYTES })
  if (tar.length === 0 || tar.length % 512 !== 0) fail('gateway archive is truncated')
  await realDirectories(destDir)
  await chmod(destDir, 0o755)
  const seen = new Set()
  const files = new Set()
  let totalBytes = 0
  let offset = 0
  while (offset < tar.length) {
    const header = tar.subarray(offset, offset + 512)
    offset += 512
    if (header.every(byte => byte === 0)) {
      for (let rest = offset; rest < tar.length; rest++) {
        if (tar[rest] !== 0) fail('gateway archive has trailing data after end marker')
      }
      break
    }
    const storedSum = tarOctal(header, 148, 8)
    let computedSum = 0
    for (let i = 0; i < 512; i++) computedSum += i >= 148 && i < 156 ? 0x20 : header[i]
    if (storedSum !== computedSum) fail('gateway archive header checksum mismatch')
    const type = String.fromCharCode(header[156])
    if (type !== '0' && type !== '\0' && type !== '5') fail('gateway archive contains unsupported entry type')
    const prefix = tarString(header, 345, 155)
    const rawName = tarString(header, 0, 100)
    const combined = (prefix ? `${prefix}/${rawName}` : rawName).replace(/\/+$/, '')
    if (!combined || !GATEWAY_REL_PATH.test(combined) || combined.split('/').some(part => part === '.' || part === '..')) {
      fail('gateway archive contains unsafe path')
    }
    if (seen.has(combined)) fail('gateway archive contains duplicate path')
    seen.add(combined)
    const size = tarOctal(header, 124, 12)
    if (type === '5') {
      if (size !== 0) fail('gateway archive directory has non-zero size')
      const dirPath = join(destDir, combined)
      await realDirectories(dirPath)
      await chmod(dirPath, 0o755)
      continue
    }
    if (files.size >= MAX_GATEWAY_FILES) fail('gateway archive exceeds file count limit')
    totalBytes += size
    if (totalBytes > MAX_GATEWAY_EXTRACTED_BYTES || offset + size > tar.length) fail('gateway archive exceeds size limit')
    const content = tar.subarray(offset, offset + size)
    offset += Math.ceil(size / 512) * 512
    const filePath = join(destDir, combined)
    await realDirectories(dirname(filePath))
    await chmod(dirname(filePath), 0o755)
    await writeFile(filePath, content, { flag: 'wx', mode: 0o644 })
    await chmod(filePath, 0o644)
    files.add(combined)
  }
  if (!files.has('agent-trigger-main.mjs') || !files.has('agent-trigger-assets/viewer.js')) {
    fail('gateway archive is missing required entrypoint or viewer assets')
  }
}

export async function installBootRelease({ url, digest, root = '/', fetcher = fetch, activate }) {
  const base = releaseUrl(url)
  root = resolve(root)
  const control = join(root, 'etc/chariox/boot')
  await realDirectories(control)
  const keyPath = join(control, 'release-public-key')
  const stat = await lstat(keyPath)
  if (stat.uid !== 0 || !stat.isFile() || stat.isSymbolicLink() || stat.size > 1024 || stat.mode & 0o022) fail('image-pinned public trust root is unsafe')
  const trusted = await readFile(keyPath)
  // One image-pinned lock serializes installs and prevents overlapping activation.
  const lock = join(control, 'install.lock')
  await mkdir(lock).catch(() => fail('boot install already active; inspect the previous install before retrying'))
  let staging
  try {
    for (const installed of ['usr/lib/chariox/current', 'usr/local/bin/chariox-kernel', 'usr/local/bin/chariox-managed-bootstrap']) {
      const present = await lstat(join(root, installed)).then(() => true, error => { if (error.code === 'ENOENT') return false; throw error })
      if (present) fail('allocation already has a release; reboot its pinned bootstrap unit instead of reinstalling')
    }
    const bytes = await bounded(fetcher, new URL('release-manifest.json', base), 65536)
    const signature = await bounded(fetcher, new URL('release-manifest.sig', base), 1024)
    const manifest = authenticate(bytes, signature, trusted, digest)
    const library = join(root, 'usr/lib/chariox')
    await realDirectories(join(library, 'releases'))
    staging = await mkdtemp(join(library, 'releases/.boot-'))
    for (const artifact of manifest.artifacts) {
      const path = join(staging, artifact.path)
      if (artifact.name === GATEWAY_ARCHIVE_NAME) {
        const archiveBytes = await bounded(fetcher, new URL(`artifacts/${artifact.name}`, base), MAX_GATEWAY_ARCHIVE_BYTES)
        if (sha(archiveBytes) !== artifact.sha256) fail('release artifact digest mismatch')
        await extractGatewayArchive(archiveBytes, path)
        continue
      }
      await downloadArtifact(fetcher, new URL(`artifacts/${artifact.name}`, base), path, artifact.sha256)
      // App workers are read-only so WasmRuntime::open / NodeRuntime::open trust them for a root or a service-user kernel.
      await chmod(path, artifact.name === 'chariox-app-wasm-worker' || artifact.name === 'chariox-app-node-worker' ? 0o555 : artifact.path.startsWith('/usr/local/bin/') ? 0o755 : 0o644)
    }
    // Pin the built-in Apps and gateway directory modes regardless of umask so their canonical tree digests match build-attestation.json.
    await chmod(join(staging, 'usr/local/share/chariox/apps'), 0o755)
    await chmod(join(staging, 'usr/local/share/chariox/agent-trigger-gateway'), 0o755)
    const metadata = join(staging, 'usr/lib/chariox')
    await realDirectories(metadata)
    await writeFile(join(metadata, 'release-manifest.json'), bytes, { mode: 0o644 })
    await writeFile(join(metadata, 'release-manifest.sig'), signature, { mode: 0o644 })
    await writeFile(join(metadata, 'release-public-key'), trusted, { mode: 0o644 })
    await chmod(staging, 0o755)
    const destination = join(library, 'releases', digest.slice(7))
    // A fresh allocation installs once. Reboots use the installed pinned release.
    await rename(staging, destination)
    staging = undefined
    const facades = [...manifest.artifacts.map(a => a.path), ...['release-manifest.json', 'release-manifest.sig', 'release-public-key'].map(n => `/usr/lib/chariox/${n}`)]
    for (const facade of facades) {
      const path = join(root, facade)
      await realDirectories(dirname(path))
      const target = relative(dirname(path), join(library, 'current', facade))
      await symlink(target, `${path}.boot-new`)
      await rename(`${path}.boot-new`, path)
    }
    await symlink(`releases/${digest.slice(7)}`, join(library, 'current.boot-new'))
    await rename(join(library, 'current.boot-new'), join(library, 'current'))
    if (activate) await activate()
    else {
      if (root !== '/') fail('service activation requires the real root')
      await run('/usr/bin/systemctl', ['daemon-reload'])
      await run('/usr/bin/systemctl', ['enable', '--now', 'chariox-managed-bootstrap.service'])
    }
    return { digest, sourceCommit: manifest.sourceCommit }
  } finally {
    if (staging) await rm(staging, { recursive: true, force: true })
    await rm(lock, { recursive: true })
  }
}
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (process.argv.length !== 4 || process.getuid() !== 0) {
    console.error('usage (root): boot-release.mjs <immutable-https-release-directory/> <sha256:manifest-digest>')
    process.exitCode = 1
  } else {
    installBootRelease({ url: process.argv[2], digest: process.argv[3] }).then(result => console.log(JSON.stringify(result))).catch(() => {
      // Network errors can contain request data; keep the public failure fixed.
      console.error('authenticated boot install failed; do not enroll; inspect operator diagnostics and delete the failed allocation')
      process.exitCode = 1
    })
  }
}
