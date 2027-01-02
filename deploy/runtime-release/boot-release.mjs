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

const run = promisify(execFile)
const spki = Buffer.from('302a300506032b6570032100', 'hex')
// Rule for the signed list: begin. verify-rootfs.mjs carries the same text, because each of the two files runs alone.
// The signature decides which files a release has. This rule decides only what a file of a release may be.
const maxReleaseFiles = 128
const releaseFolders = ['/usr/local/lib/chariox/', '/usr/local/share/chariox/', '/usr/local/share/doc/chariox/', '/usr/lib/chariox/']
// A machine cannot start without these three.
const startFiles = new Map([
  ['chariox-kernel', '/usr/local/bin/chariox-kernel'],
  ['chariox-managed-bootstrap', '/usr/local/bin/chariox-managed-bootstrap'],
  ['chariox-managed-bootstrap.service', '/etc/systemd/system/chariox-managed-bootstrap.service'],
])
// In /usr/lib/chariox/ the installer writes the first five itself, and the picture keeps its browser there.
const machineFiles = new Set(['release-manifest.json', 'release-manifest.sig', 'release-public-key', 'releases', 'current', 'browser'])
// A shared machine has more services than a rented one. New ones need no change here; settings of a service do.
const servicePath = /^\/etc\/systemd\/system\/(chariox(?:-[a-z0-9]+)+\.service)$/
const serviceSettings = new Set([
  '/etc/systemd/system/chariox-rootless-docker.service.d/50-chariox-data-volume.conf',
  '/etc/systemd/system/chariox-slice-disk-quota-allocator.service.d/50-chariox-data-volume.conf',
])
const retiredServices = new Set(['chariox-disposable-worker-bootstrap.service', 'chariox-kernel.service', 'chariox-relay.service'])
const appsName = 'chariox-builtin-apps'
const appsPath = '/usr/local/share/chariox/apps'
const shown = value => JSON.stringify(String(value).replace(/[^ -~]/g, '?').slice(0, 80))
function placeProblem(path, shared) {
  if (typeof path !== 'string' || path.length > 255 || !/^(\/[A-Za-z0-9_][A-Za-z0-9._+@-]*)+$/.test(path)) return 'its path is not a clean absolute path'
  if (path.endsWith('.boot-new') || path.includes('.boot-new/') || (path.startsWith('/usr/lib/chariox/') && machineFiles.has(path.split('/')[4]))) return `its path ${path} is kept for the machine itself`
  if (/^\/usr\/local\/bin\/chariox(-[A-Za-z0-9._+@-]+)?$/.test(path) || releaseFolders.some(folder => path.startsWith(folder)) ||
      path === startFiles.get('chariox-managed-bootstrap.service')) return
  const service = shared && servicePath.exec(path)?.[1]
  if (service && retiredServices.has(service)) return `its path ${path} is a service that Chariox no longer has`
  if (service || (shared && serviceSettings.has(path))) return
  return `its path ${path} is outside the folders of Chariox`
}
/** One sentence that names the first file which may not be in a release and says why; undefined when the list is good. */
export function releaseListProblem(artifacts, { shared = false } = {}) {
  if (!Array.isArray(artifacts)) return 'release list refused: it is not a list'
  if (artifacts.length > maxReleaseFiles) return `release list refused: it has ${artifacts.length} files, at most ${maxReleaseFiles} are allowed`
  const names = new Set()
  const paths = new Map()
  for (const artifact of artifacts) {
    const refused = why => `release file ${shown(artifact?.name)} refused: ${why}`
    if (!artifact || typeof artifact !== 'object' || Object.keys(artifact).sort().join(',') !== 'name,path,sha256') return refused('it must have exactly name, path and sha256')
    const { name, path, sha256 } = artifact
    if (typeof name !== 'string' || !/^[A-Za-z0-9_][A-Za-z0-9._+@-]{0,127}$/.test(name)) return refused('its name is not a plain file name')
    if (names.has(name)) return refused('its name is in the list twice')
    const problem = placeProblem(path, shared)
    if (problem) return refused(problem)
    if (startFiles.has(name) && startFiles.get(name) !== path) return refused(`it must be at ${startFiles.get(name)}`)
    if ((name === appsName) !== (path === appsPath)) return refused(`the built-in Apps are ${appsName} at ${appsPath}`)
    if (paths.has(path)) return refused('its path is in the list twice')
    if (typeof sha256 !== 'string' || !/^sha256:[0-9a-f]{64}$/.test(sha256)) return refused('its sha256 is not valid')
    names.add(name)
    paths.set(path, name)
  }
  for (const [path, name] of paths) {
    for (let end = path.lastIndexOf('/'); end > 0; end = path.lastIndexOf('/', end - 1)) {
      const outer = paths.get(path.slice(0, end))
      if (outer) return `release file ${shown(name)} refused: its path lies inside ${shown(outer)}`
    }
  }
  for (const name of startFiles.keys()) if (!names.has(name)) return `release list refused: ${name} is missing, the machine cannot start without it`
}
// Rule for the signed list: end.
const sha = bytes => `sha256:${createHash('sha256').update(bytes).digest('hex')}`
// Its message is safe to print: it holds only fixed words and what the signed list says, never data of a request.
class ReleaseRefused extends Error {}
const fail = message => { throw new ReleaseRefused(message) }
/** What the machine's log says about a failed install. */
export const failureLines = error => [
  ...(error instanceof ReleaseRefused ? [error.message] : []),
  // Network errors can contain request data; keep the public failure fixed.
  'authenticated boot install failed; do not enroll; inspect operator diagnostics and delete the failed allocation',
]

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
      !Array.isArray(manifest.artifacts)) fail('unsupported boot release manifest')
  const problem = releaseListProblem(manifest.artifacts)
  if (problem) fail(problem)
  return manifest
}
async function realDirectories(path) {
  const parent = dirname(path)
  if (parent !== path) await realDirectories(parent)
  try { await mkdir(path, { mode: 0o755 }) } catch (error) { if (error.code !== 'EEXIST') throw error }
  const stat = await lstat(path)
  if (!stat.isDirectory() || stat.isSymbolicLink()) fail('boot destination has an unsafe ancestor')
}
async function downloadArtifact(fetcher, url, path, { name, sha256 }) {
  await realDirectories(dirname(path))
  const notInstalled = why => fail(`release file ${shown(name)} not installed: ${why}`)
  const result = await fetcher(url, { redirect: 'error', signal: AbortSignal.timeout(120000) }).catch(() => notInstalled('the download failed'))
  if (result.status !== 200 || result.redirected || !result.body) notInstalled(`the download failed with status ${Number(result.status)}`)
  const hash = createHash('sha256')
  let bytes = 0
  const check = new Transform({ transform(chunk, encoding, callback) {
    bytes += chunk.length
    if (bytes > 1024 ** 3) return callback(new ReleaseRefused(`release file ${shown(name)} refused: it is larger than 1 GiB`))
    hash.update(chunk)
    callback(null, chunk)
  } })
  await pipeline(result.body, check, createWriteStream(path, { flags: 'wx', mode: 0o600 })).catch(error => {
    if (error instanceof ReleaseRefused) throw error
    notInstalled(error.code === 'ENOSPC' ? 'the disk is full' : 'the download failed')
  })
  if (`sha256:${hash.digest('hex')}` !== sha256) fail(`release file ${shown(name)} refused: its content does not have the signed sha256`)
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
    // The files of the picture are not the release's to replace.
    for (const { name, path } of manifest.artifacts) {
      const present = await lstat(join(root, path)).then(() => true, error => { if (error.code === 'ENOENT') return false; throw error })
      if (present) fail(`release file ${shown(name)} refused: the picture already has ${path}`)
    }
    const library = join(root, 'usr/lib/chariox')
    await realDirectories(join(library, 'releases'))
    staging = await mkdtemp(join(library, 'releases/.boot-'))
    for (const artifact of manifest.artifacts) {
      const path = join(staging, artifact.path)
      await downloadArtifact(fetcher, new URL(`artifacts/${artifact.name}`, base), path, artifact)
      // App workers are read-only so WasmRuntime::open / NodeRuntime::open trust them for a root or a service-user kernel.
      await chmod(path, /^\/usr\/local\/bin\/chariox-app-[a-z0-9-]+-worker$/.test(artifact.path) ? 0o555 : artifact.path.startsWith('/usr/local/bin/') ? 0o755 : 0o644)
    }
    // Pin the built-in Apps directory mode regardless of umask so its canonical tree digest matches build-attestation.json.
    if (manifest.artifacts.some(({ path }) => path.startsWith('/usr/local/share/chariox/apps/'))) await chmod(join(staging, 'usr/local/share/chariox/apps'), 0o755)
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
    installBootRelease({ url: process.argv[2], digest: process.argv[3] }).then(result => console.log(JSON.stringify(result))).catch(error => {
      for (const line of failureLines(error)) console.error(line)
      process.exitCode = 1
    })
  }
}
