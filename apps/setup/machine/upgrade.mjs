// MP-07 / MP-11: isolated signed release upgrade/rollback transaction.
import { lstat, readlink, readdir, rename, rm, symlink, writeFile } from "node:fs/promises"
import { join } from "node:path"
import { command, regular } from "./remote.mjs"
const FORMAT = "chariox.machine-install.v1"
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
export async function recoverUpgrade({ root, markerPath, marker, r, service, stage, verify, serviceManager }) {
      const journalPath = join(root, "upgrade.json")
      if (await metadata(journalPath)) {
        const journal = JSON.parse(await regular(journalPath))
        if (journal?.previous?.format !== FORMAT || journal.previous.installId !== r.installId || journal.previous.port !== r.port || journal.previous.service !== service || journal.previous.unitDigest !== marker.unitDigest || !/^sha256:[a-f0-9]{64}$/.test(journal.previous.releaseDigest) || !/^sha256:[a-f0-9]{64}$/.test(journal.target) || (journal.predecessorStopped !== undefined && typeof journal.predecessorStopped !== "boolean")) fail("invalid upgrade recovery journal")
        await verify(join(root, "releases", journal.previous.releaseDigest.slice(7)), journal.previous.releaseDigest, root, stage)
        await serviceManager(["disable", "--now", service])
        await activate(root, journal.previous.releaseDigest)
        await replaceMarker(markerPath, journal.previous)
        marker = journal.previous
        if (journal.predecessorStopped !== true) {
          await serviceManager(["enable", "--now", service])
        }
        await rm(journalPath)
      }
  return marker
}
async function assertServiceStopped(serviceManager, service) {
  const output = await serviceManager(["show", service, "--property=LoadState", "--property=ActiveState"], true)
  const fields = Object.fromEntries(String(output ?? "").split("\n").map(line => line.split("=", 2)))
  const stopped = fields.LoadState === "not-found" || ["inactive", "failed"].includes(fields.ActiveState)
  if (!stopped) {
    fail("offline upgrade requires the existing kernel service to be stopped first; save and close open Apps, stop the service, then retry with --upgrade --offline-upgrade")
  }
}

export async function upgradeRelease({ root, markerPath, marker, r, image, manifest, stage, verify, serviceManager, kernelCommand, kernelPath, env, service, cutoverBarrier }) {
      const invoke = kernelCommand ?? (async args => JSON.parse(await command(join(root, "current", kernelPath), args, true, undefined, env)))
      const offline = r.offlineUpgrade === true
      const barrier = cutoverBarrier ?? {
        begin: () => invoke(["--owner-managed-cutover-begin"]),
        verify: () => invoke(["--owner-managed-cutover-verify"]),
        abort: () => invoke(["--owner-managed-cutover-abort"]),
      }
      let previousIdentity = null
      let barrierAttempted = false
      const journalPath = join(root, "upgrade.json")
      const destination = join(root, "releases", r.releaseDigest.slice(7))
      const previous = marker
      try {
        if (offline) {
          await assertServiceStopped(serviceManager, service)
        } else {
          previousIdentity = await invoke(["--owner-managed-ready"])
          if (!previousIdentity?.connected) fail("current kernel must be ready before upgrade")
          if (previousIdentity.appTabCutoverBarrier !== true) {
            fail("cannot run automatic in-place upgrade from an unattested pre-L17 host without the App Tab cutover barrier (admission fencing, edit fencing, and background-Tab idle protection); save and close open Apps, stop the service, then run Setup with --upgrade --offline-upgrade or clean stop and re-provision onto L17")
          }
          // Mark attempted before dispatching Begin: the kernel fences admission before replying,
          // so a lost or timed-out Begin reply must still trigger Abort cleanup.
          barrierAttempted = true
          await barrier.begin()
          const verification = await barrier.verify()
          if (!verification?.ready) {
            const summary = (verification?.blockers ?? []).map(b => b.message ?? b.kind).filter(Boolean).join("; ")
            fail(`App Tab cutover barrier held upgrade before stopping the host${summary ? `: ${summary}` : ""}`)
          }
        }
        if (await metadata(destination)) await verify(destination, r.releaseDigest, root, stage)
        else await rename(image, destination)
        await writeFile(
          journalPath,
          JSON.stringify({ previous, target: r.releaseDigest, ...(offline ? { predecessorStopped: true } : {}) }),
          { flag: "wx", mode: 0o600 },
        )
      } catch (error) {
        if (barrierAttempted) {
          await barrier.abort().catch(() => {})
          barrierAttempted = false
        }
        throw error
      }
      try {
        await serviceManager(["disable", "--now", service])
        await activate(root, r.releaseDigest)
        await serviceManager(["enable", "--now", service])
        // Upgrade/repair never re-enroll or replace mutable identity/state.
        const ready = await invoke(["--owner-managed-ready"])
        if (!ready?.connected || (previousIdentity && ["kernelId", "machineId", "userId", "publicKeyThumbprint"].some(key => ready[key] !== previousIdentity[key]))) fail("upgraded kernel did not become relay-ready")
        await replaceMarker(markerPath, { ...previous, releaseDigest: r.releaseDigest, sourceCommit: manifest.sourceCommit, sourceTree: manifest.sourceTree })
        await rm(journalPath)
        return { installId: r.installId, status: "upgraded", releaseDigest: r.releaseDigest }
      } catch (error) {
        await serviceManager(["disable", "--now", service])
        await activate(root, previous.releaseDigest)
        await replaceMarker(markerPath, previous)
        if (!offline) await serviceManager(["enable", "--now", service])
        await rm(journalPath)
        if (barrierAttempted) await barrier.abort().catch(() => {})
        throw error
      }

}
