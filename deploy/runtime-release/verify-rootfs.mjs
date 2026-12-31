#!/usr/bin/env node

import { createHash, createPublicKey, verify } from "node:crypto"
import { createReadStream } from "node:fs"
import { lstat, readFile, readdir, realpath } from "node:fs/promises"
import { basename, dirname, join, relative, resolve, sep } from "node:path"

const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex")
const BUILD_TARGET = "x86_64-unknown-linux-gnu"
const SLICE_RELAY_PATH = "/usr/lib/chariox/slice-build-context/apps/kernel/slice-linux-docker/prebuilt/chariox-relay"
const BUILTIN_APPS_PATH = "/usr/local/share/chariox/apps"
// Rule for the signed list: begin. boot-release.mjs carries the same text, because each of the two files runs alone.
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

function fail(message) {
  throw new Error(message)
}

async function validateBuiltinAppsTree(directory) {
  const metadata = await lstat(directory).catch((error) =>
    fail(`built-in Apps tree cannot be read: ${error.message}`),
  )
  if (metadata.isSymbolicLink() || !metadata.isDirectory()) {
    fail("built-in Apps tree must be a directory, not a symlink")
  }
  if ((metadata.mode & 0o7777) !== 0o755) fail("built-in Apps tree has other rights than 0755")
  const entries = (await readdir(directory)).sort((left, right) => left < right ? -1 : left > right ? 1 : 0)
  const archives = new Set()
  const pins = new Set()
  const appIdPattern = /^[a-z0-9](?:[a-z0-9._-]*[a-z0-9])?$/
  for (const name of entries) {
    const entryMeta = await lstat(join(directory, name))
    if (entryMeta.isSymbolicLink() || !entryMeta.isFile()) {
      fail(`built-in Apps tree must be flat and contain only regular files: ${name}`)
    }
    if ((entryMeta.mode & 0o7777) !== 0o644) fail(`built-in Apps tree has a file with other rights than 0644: ${name}`)
    if (name.endsWith(".chariox-app")) {
      const appId = name.slice(0, -".chariox-app".length)
      if (!appIdPattern.test(appId) || appId.includes("..")) {
        fail(`built-in Apps tree contains unsupported file: ${name}`)
      }
      archives.add(appId)
    } else if (name.endsWith(".publisher.json")) {
      const appId = name.slice(0, -".publisher.json".length)
      if (!appIdPattern.test(appId) || appId.includes("..")) {
        fail(`built-in Apps tree contains unsupported file: ${name}`)
      }
      pins.add(appId)
    } else {
      fail(`built-in Apps tree contains unsupported file: ${name}`)
    }
  }
  for (const appId of archives) {
    if (!pins.has(appId)) fail(`built-in Apps tree is missing ${appId}.publisher.json`)
  }
  for (const appId of pins) {
    if (!archives.has(appId)) fail(`built-in Apps tree has stray ${appId}.publisher.json`)
  }
}

async function readRegularFile(path, label, maxBytes) {
  const metadata = await lstat(path).catch((error) => fail(`${label} cannot be read: ${error.message}`))
  if (metadata.isSymbolicLink() || !metadata.isFile() || metadata.size > maxBytes) {
    fail(`${label} must be a bounded regular file`)
  }
  return readFile(path)
}

async function rejectLinkedOrSpecialEntries(current, label) {
  for (const entry of await readdir(current, { withFileTypes: true })) {
    const path = join(current, entry.name)
    const metadata = await lstat(path).catch((error) =>
      fail(`${label} cannot be inspected: ${error.message}`),
    )
    if (metadata.isSymbolicLink()) fail(`${label} contains a symbolic link`)
    if (metadata.mode & 0o7000) fail(`${label} contains an entry with setuid, setgid or sticky rights`)
    if (metadata.isDirectory()) {
      await rejectLinkedOrSpecialEntries(path, label)
    } else if (!metadata.isFile()) {
      fail(`${label} contains an unsupported file type`)
    }
  }
}

// Tree artifacts already authenticate all their descendants.
// Outside them the release contains only declared artifacts, signature metadata,
// and the directories needed to reach those entries.
async function verifyReleaseRootInventory(rootfs, artifacts, treePaths) {
  const files = new Set([
    "usr/lib/chariox/release-manifest.json",
    "usr/lib/chariox/release-manifest.sig",
    "usr/lib/chariox/release-public-key",
    ...artifacts.map((artifact) => artifact.path.slice(1)),
  ])
  const trees = new Set(treePaths.map((path) => path.slice(1)))
  const directories = new Set(trees)
  for (const path of files) {
    for (let parent = dirname(path); parent !== "."; parent = dirname(parent)) {
      directories.add(parent)
    }
  }
  async function inspect(directory, prefix = "") {
    for (const entry of await readdir(directory, { withFileTypes: true })) {
      const path = prefix ? `${prefix}/${entry.name}` : entry.name
      if (entry.isDirectory() && directories.has(path)) {
        if (!trees.has(path)) await inspect(join(directory, entry.name), path)
      } else if (!entry.isFile() || !files.has(path) || trees.has(path)) {
        fail(`release root contains an undeclared entry: ${path}`)
      }
    }
  }
  await inspect(rootfs)
}

async function sha256File(path) {
  const hash = createHash("sha256")
  for await (const chunk of createReadStream(path)) hash.update(chunk)
  return `sha256:${hash.digest("hex")}`
}

async function updateTreeHash(root, current, hash) {
  for (const entry of await readdir(current, { withFileTypes: true }).then((entries) =>
    entries.sort((left, right) => left.name < right.name ? -1 : left.name > right.name ? 1 : 0),
  )) {
    const path = join(current, entry.name)
    const pathFromRoot = relative(root, path).split(sep).join("/")
    const metadata = await lstat(path)
    const mode = metadata.mode & 0o7777
    if (entry.isDirectory()) {
      hash.update(`directory:${Buffer.byteLength(pathFromRoot)}:${pathFromRoot}:${mode}:`)
      await updateTreeHash(root, path, hash)
      continue
    }
    if (!entry.isFile()) fail("release artifact tree contains an unsupported file type")
    hash.update(`file:${Buffer.byteLength(pathFromRoot)}:${pathFromRoot}:${mode}:${metadata.size}:`)
    for await (const chunk of createReadStream(path)) hash.update(chunk)
  }
}

async function sha256Tree(root) {
  const metadata = await lstat(root).catch((error) =>
    fail(`release artifact tree cannot be read: ${error.message}`),
  )
  if (metadata.isSymbolicLink() || !metadata.isDirectory()) {
    fail("release artifact tree must be a directory, not a symlink")
  }
  const hash = createHash("sha256")
  hash.update(`directory:1:.:${metadata.mode & 0o7777}:`)
  await updateTreeHash(root, root, hash)
  return `sha256:${hash.digest("hex")}`
}

function decodePublicKey(bytes, label) {
  const text = bytes.toString("utf8").trim()
  const raw = Buffer.from(text, "base64")
  if (raw.length !== 32 || raw.toString("base64") !== text) fail(`${label} is not canonical base64`)
  return raw
}

function artifactPath(rootfs, absolutePath) {
  if (!absolutePath.startsWith("/") || absolutePath.includes("..")) fail("release artifact path is unsafe")
  const path = resolve(rootfs, absolutePath.slice(1))
  const rootPrefix = `${resolve(rootfs)}${sep}`
  if (!path.startsWith(rootPrefix)) fail("release artifact path escapes the image root")
  return path
}

function validateObjectKeys(value, expected, label) {
  if (!value || typeof value !== "object" || Array.isArray(value)) fail(`${label} is invalid`)
  const actual = Object.keys(value).sort()
  if (actual.length !== expected.length || actual.some((key, index) => key !== expected[index])) {
    fail(`${label} contains unsupported fields`)
  }
}

async function verifyBuilderAttestation(
  rootfs,
  canonicalRootfs,
  manifest,
  verifiedArtifactDigests,
  trustedBuilderPublicKeyPath,
) {
  if (!trustedBuilderPublicKeyPath) {
    fail("Release verification requires an independently supplied trusted builder public key")
  }
  const canonicalTrustedBuilderKey = await realpath(trustedBuilderPublicKeyPath).catch((error) =>
    fail(`trusted builder public key cannot be resolved: ${error.message}`),
  )
  if (
    canonicalTrustedBuilderKey === canonicalRootfs ||
    canonicalTrustedBuilderKey.startsWith(`${canonicalRootfs}${sep}`)
  ) {
    fail("trusted builder public key must be supplied outside the image root")
  }

  const trustedBuilderRawKey = decodePublicKey(
    await readRegularFile(canonicalTrustedBuilderKey, "trusted builder public key", 1024),
    "trusted builder public key",
  )
  const packagedBuilderRawKey = decodePublicKey(
    await readRegularFile(join(rootfs, "/usr/lib/chariox/builder-public-key"), "packaged builder public key", 1024),
    "packaged builder public key",
  )
  if (!trustedBuilderRawKey.equals(packagedBuilderRawKey)) {
    fail("packaged builder public key is not independently trusted")
  }

  const attestationPath = join(rootfs, "/usr/lib/chariox/build-attestation.json")
  const attestationBytes = await readRegularFile(attestationPath, "builder attestation", 64 * 1024)
  let attestation
  try {
    attestation = JSON.parse(attestationBytes)
  } catch {
    fail("builder attestation is invalid JSON")
  }
  if (!Buffer.from(JSON.stringify(attestation)).equals(attestationBytes)) {
    fail("builder attestation is not canonical JSON")
  }
  validateObjectKeys(
    attestation,
    ["artifacts", "schemaVersion", "sourceCommit", "sourceTree", "target"],
    "builder attestation",
  )
  if (
    attestation.schemaVersion !== 1 ||
    attestation.sourceCommit !== manifest.sourceCommit ||
    attestation.sourceTree !== manifest.sourceTree ||
    attestation.target !== BUILD_TARGET ||
    !Array.isArray(attestation.artifacts)
  ) {
    fail("builder attestation source identity or target does not match the signed release")
  }

  // The record is compared with the signed list by name and sum. The relay lies inside a signed folder.
  const relayPath = artifactPath(rootfs, SLICE_RELAY_PATH)
  await readRegularFile(relayPath, "builder-attested slice relay", Number.MAX_SAFE_INTEGER)
  const signed = new Map([...verifiedArtifactDigests, ["chariox-relay", await sha256File(relayPath)]])
  const attested = new Set()
  for (const artifact of attestation.artifacts) {
    validateObjectKeys(artifact, ["name", "sha256"], "builder attestation artifact")
    const why = attested.has(artifact.name) ? "is in it twice"
      : !signed.has(artifact.name) ? "is not in the signed release"
      : signed.get(artifact.name) !== artifact.sha256 ? "has another sha256"
      : undefined
    if (why) fail(`builder attestation artifacts do not match the signed release: ${shown(artifact.name)} ${why}`)
    attested.add(artifact.name)
  }
  // Everything the builder makes must be in its record. Its own three files, services and folders of the slice are not.
  const built = manifest.artifacts.filter(({ path }) => /^\/usr\/local\/(bin|lib|share\/chariox)\//.test(path)).map(({ name }) => name)
  for (const name of [...built, "chariox-relay"]) {
    if (!attested.has(name)) fail(`builder attestation artifacts do not match the signed release: ${shown(name)} is missing in it`)
  }

  const signatureText = (
    await readRegularFile(
      join(rootfs, "/usr/lib/chariox/build-attestation.sig"),
      "builder attestation signature",
      1024,
    )
  ).toString("utf8").trim()
  const signature = Buffer.from(signatureText, "base64")
  if (signature.length !== 64 || signature.toString("base64") !== signatureText) {
    fail("builder attestation signature is not canonical base64")
  }
  const builderPublicKey = createPublicKey({
    key: Buffer.concat([ED25519_SPKI_PREFIX, trustedBuilderRawKey]),
    format: "der",
    type: "spki",
  })
  if (!verify(null, attestationBytes, builderPublicKey, signature)) {
    fail("builder attestation signature is invalid")
  }
}

async function verifyRootfs(rootfs, expectedDigest, trustedKeyPath, trustedBuilderPublicKeyPath) {
  if (!/^sha256:[a-f0-9]{64}$/.test(expectedDigest)) fail("expected release digest is invalid")
  const rootfsMetadata = await lstat(rootfs).catch((error) => fail(`image root cannot be read: ${error.message}`))
  if (rootfsMetadata.isSymbolicLink() || !rootfsMetadata.isDirectory()) {
    fail("image root must be a directory, not a symlink")
  }
  await rejectLinkedOrSpecialEntries(rootfs, "image root")
  const canonicalRootfs = await realpath(rootfs)
  const canonicalTrustedKey = await realpath(trustedKeyPath).catch((error) =>
    fail(`trusted release public key cannot be resolved: ${error.message}`),
  )
  if (
    canonicalTrustedKey === canonicalRootfs ||
    canonicalTrustedKey.startsWith(`${canonicalRootfs}${sep}`)
  ) {
    fail("trusted release public key must be supplied outside the image root")
  }
  const manifestPath = join(rootfs, "usr/lib/chariox/release-manifest.json")
  const signaturePath = join(rootfs, "usr/lib/chariox/release-manifest.sig")
  const packagedKeyPath = join(rootfs, "usr/lib/chariox/release-public-key")
  const manifestBytes = await readRegularFile(manifestPath, "release manifest", 64 * 1024)
  const actualDigest = `sha256:${createHash("sha256").update(manifestBytes).digest("hex")}`
  if (actualDigest !== expectedDigest) fail("release manifest digest does not match the expected image release")

  const trustedRawKey = decodePublicKey(
    await readRegularFile(canonicalTrustedKey, "trusted release public key", 1024),
    "trusted release public key",
  )
  const packagedRawKey = decodePublicKey(
    await readRegularFile(packagedKeyPath, "packaged release public key", 1024),
    "packaged release public key",
  )
  if (!trustedRawKey.equals(packagedRawKey)) fail("packaged release public key is not trusted")
  const signatureText = (
    await readRegularFile(signaturePath, "release signature", 1024)
  ).toString("utf8").trim()
  const signature = Buffer.from(signatureText, "base64")
  if (signature.length !== 64 || signature.toString("base64") !== signatureText) {
    fail("release signature is not canonical base64")
  }
  const publicKey = createPublicKey({
    key: Buffer.concat([ED25519_SPKI_PREFIX, trustedRawKey]),
    format: "der",
    type: "spki",
  })
  if (!verify(null, manifestBytes, publicKey, signature)) fail("release signature is invalid")

  let manifest
  try {
    manifest = JSON.parse(manifestBytes)
  } catch {
    fail("release manifest is invalid JSON")
  }
  validateObjectKeys(manifest, ["artifacts", "schemaVersion", "sourceCommit", "sourceTree"], "release manifest")
  if (manifest.schemaVersion !== 2 || !/^[a-f0-9]{40}$/.test(manifest.sourceCommit) || !/^[a-f0-9]{40}$/.test(manifest.sourceTree) || !Array.isArray(manifest.artifacts)) fail("release manifest schema is unsupported")
  const problem = releaseListProblem(manifest.artifacts, { shared: true })
  if (problem) fail(problem)
  const trees = [], verifiedArtifactDigests = new Map()
  for (const artifact of manifest.artifacts) {
    const path = artifactPath(rootfs, artifact.path)
    const metadata = await lstat(path).catch((error) => fail(`release file ${shown(artifact.name)} cannot be read: ${error.code}`))
    if (artifact.name === "chariox-builtin-apps") {
      if (artifact.path !== BUILTIN_APPS_PATH || !metadata.isDirectory()) {
        fail("chariox-builtin-apps must be a directory at /usr/local/share/chariox/apps")
      }
      await validateBuiltinAppsTree(path)
    }
    const digest = metadata.isDirectory() ? await sha256Tree(path) : await readRegularFile(path, "release artifact", Number.MAX_SAFE_INTEGER).then(() => sha256File(path))
    if (digest !== artifact.sha256) fail(`release artifact ${artifact.name} is corrupted`)
    if (metadata.isDirectory()) trees.push(artifact.path)
    verifiedArtifactDigests.set(artifact.name, digest)
  }
  await verifyReleaseRootInventory(rootfs, manifest.artifacts, trees)
  await verifyBuilderAttestation(rootfs, canonicalRootfs, manifest, verifiedArtifactDigests, trustedBuilderPublicKeyPath)
}
try {
  if (process.argv.length !== 6) fail("usage: verify-rootfs <rootfs> <expected-release-digest> <trusted-release-public-key> <trusted-builder-public-key>")
  await verifyRootfs(...process.argv.slice(2))
} catch (error) { process.stderr.write(`verify-rootfs: ${error.message}\n`); process.exitCode = 1 }
