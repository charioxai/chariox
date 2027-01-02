// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-11: isolated signed release upgrade/rollback transaction.
import { createHash } from "node:crypto"
import { lstat, readFile, readlink, rename, rm, symlink, writeFile } from "node:fs/promises"
import { join } from "node:path"
import { command, regular } from "./remote.mjs"
const FORMAT = "chariox.machine-install.v1"
const digestOf = bytes => `sha256:${createHash("sha256").update(bytes).digest("hex")}`
const fail = message => { throw new Error(message) }
const metadata = path => lstat(path).catch(error => error.code === "ENOENT" ? null : Promise.reject(error))
async function activate(root, digest) {
  const pending = join(root, ".current-new")
  if (await metadata(pending)) {
    const m = await lstat(pending)
    if (!m.isSymbolicLink() || !/^releases\/[a-f0-9]{64}$/.test(await readlink(pending))) fail("foreign activation scratch")
    await rm(pending)
  }
  await symlink(`releases/${digest.slice(7)}`, pending)
  await rename(pending, join(root, "current"))
}
async function replaceMarker(path, marker) {
  const pending = `${path}.new`
  if (await metadata(pending)) { await regular(pending); await rm(pending) }
  await writeFile(pending, JSON.stringify(marker), { mode: 0o600, flag: "wx" })
  await rename(pending, path)
}
async function replaceUnit(unitPath, content) {
  if (typeof content !== "string" || Buffer.byteLength(content) > 65536) fail("invalid service definition")
  const pending = `${unitPath}.new`
  if (await metadata(pending)) { await regular(pending); await rm(pending) }
  await writeFile(pending, content, { mode: 0o600, flag: "wx" })
  await rename(pending, unitPath)
}
const RELEASE = /^releases\/([a-f0-9]{64})$/
/** What the kernel's own update leaves when it is cut: its next link and its next note. */
export const updateLeftovers = [".current-new", "install.json.new"]
/** True for a leftover that an update makes; anything else under these names belongs to somebody. */
export async function ownLeftover(root, name) {
  const path = join(root, name)
  if (name === ".current-new") return (await lstat(path)).isSymbolicLink() && RELEASE.test(await readlink(path))
  return regular(path).then(() => true, () => false)
}
/**
 * The kernel's own update moves the link first and the note second. Cut in between, the link names the release that
 * runs and the note still names the other one. Returns that release, or null when link and note agree.
 */
export async function releaseOfCutUpdate(root, marker) {
  const link = await readlink(join(root, "current")).catch(() => null)
  const digest = RELEASE.exec(link ?? "")?.[1]
  if (!digest || `sha256:${digest}` === marker.releaseDigest || !await metadata(join(root, "releases", digest))) return null
  return `sha256:${digest}`
}
/** Writes the note that a cut update did not write any more. The caller has verified that release. */
export async function finishCutUpdate({ root, markerPath, marker, digest, manifestPath }) {
  const { sourceCommit, sourceTree } = JSON.parse(await readFile(join(root, "releases", digest.slice(7), manifestPath)))
  const finished = { ...marker, releaseDigest: digest, sourceCommit, sourceTree }
  await replaceMarker(markerPath, finished)
  return finished
}
export async function recoverUpgrade({ root, markerPath, marker, r, service, unitPath, stage, verify, serviceManager }) {
      const journalPath = join(root, "upgrade.json")
      if (await metadata(journalPath)) {
        const journal = JSON.parse(await regular(journalPath))
        const hasUnitUpdate = journal?.nextUnitDigest !== undefined
        const unitDigestMatches = journal?.previous?.unitDigest === marker.unitDigest
          || (hasUnitUpdate && journal.nextUnitDigest === marker.unitDigest)
        if (journal?.previous?.format !== FORMAT || journal.previous.installId !== r.installId || journal.previous.port !== r.port || journal.previous.service !== service || !unitDigestMatches || !/^sha256:[a-f0-9]{64}$/.test(journal.previous.releaseDigest) || !/^sha256:[a-f0-9]{64}$/.test(journal.target) || (hasUnitUpdate && !/^sha256:[a-f0-9]{64}$/.test(journal.nextUnitDigest))) fail("invalid upgrade recovery journal")
        if (hasUnitUpdate && (typeof journal.previous.unitContent !== "string" || digestOf(Buffer.from(journal.previous.unitContent)) !== journal.previous.unitDigest)) fail("invalid upgrade recovery journal")
        await verify(join(root, "releases", journal.previous.releaseDigest.slice(7)), journal.previous.releaseDigest, root, stage)
        await serviceManager(["disable", "--now", service])
        await activate(root, journal.previous.releaseDigest)
        if (hasUnitUpdate && unitPath) {
          await replaceUnit(unitPath, journal.previous.unitContent)
          await serviceManager(["daemon-reload"])
        }
        await replaceMarker(markerPath, journal.previous)
        marker = journal.previous
        await serviceManager(["enable", "--now", service])
        await rm(journalPath)
      }
  return marker
}
function readBootstrapError(error) {
  if (typeof error?.stdout !== "string" || !error.stdout.trim()) return null
  try {
    const parsed = JSON.parse(error.stdout.trim())
    return typeof parsed?.error === "string" ? parsed.error : null
  } catch {
    return null
  }
}
export async function upgradeRelease({ root, markerPath, marker, r, image, manifest, stage, verify, serviceManager, kernelCommand, kernelPath, env, service, unitPath, nextUnit }) {
      const invoke = kernelCommand ?? (async args => JSON.parse(await command(join(root, "current", kernelPath), args, true, undefined, env)))
      let previousIdentity
      try {
        previousIdentity = await invoke(["--owner-managed-ready"])
      } catch (error) {
        if (readBootstrapError(error) === "not_signed_in") {
          fail("this machine must be signed in before it can be upgraded; run Setup to sign it in first")
        }
        throw error
      }
      if (previousIdentity?.error === "not_signed_in") {
        fail("this machine must be signed in before it can be upgraded; run Setup to sign it in first")
      }
      if (!previousIdentity?.connected) fail("current kernel must be ready before upgrade")
      const journalPath = join(root, "upgrade.json")
      const destination = join(root, "releases", r.releaseDigest.slice(7))
      if (await metadata(destination)) await verify(destination, r.releaseDigest, root, stage)
      else await rename(image, destination)
      const previous = marker
      const updatingUnit = typeof nextUnit === "string" && unitPath && nextUnit !== previous.unitContent
      let nextUnitDigest
      if (updatingUnit) {
        if (Buffer.byteLength(nextUnit) > 65536) fail("invalid service definition")
        if (typeof previous.unitContent !== "string" || digestOf(Buffer.from(previous.unitContent)) !== previous.unitDigest) fail("cannot safely update service definition without verified prior unit")
        nextUnitDigest = digestOf(Buffer.from(nextUnit))
      }
      await writeFile(journalPath, JSON.stringify({ previous, target: r.releaseDigest, ...(updatingUnit ? { nextUnitDigest } : {}) }), { flag: "wx", mode: 0o600 })
      try {
        await serviceManager(["disable", "--now", service])
        await activate(root, r.releaseDigest)
        if (updatingUnit) {
          await replaceUnit(unitPath, nextUnit)
          await serviceManager(["daemon-reload"])
        }
        await serviceManager(["enable", "--now", service])
        // Upgrade/repair never re-enroll or replace mutable identity/state.
        const ready = await invoke(["--owner-managed-ready"])
        if (!ready?.connected || ["kernelId", "machineId", "userId", "publicKeyThumbprint"].some(key => ready[key] !== previousIdentity[key])) fail("upgraded kernel did not become relay-ready")
        await replaceMarker(markerPath, { ...previous, releaseDigest: r.releaseDigest, sourceCommit: manifest.sourceCommit, sourceTree: manifest.sourceTree, ...(updatingUnit ? { unitDigest: nextUnitDigest, unitContent: nextUnit } : {}) })
        await rm(journalPath)
        return { installId: r.installId, status: "upgraded", releaseDigest: r.releaseDigest }
      } catch (error) {
        await serviceManager(["disable", "--now", service])
        await activate(root, previous.releaseDigest)
        if (updatingUnit) {
          await replaceUnit(unitPath, previous.unitContent)
          await serviceManager(["daemon-reload"])
        }
        await replaceMarker(markerPath, previous)
        await serviceManager(["enable", "--now", service])
        await rm(journalPath)
        throw error
      }

}
