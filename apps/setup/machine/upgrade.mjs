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
async function isServiceRunning(serviceManager, service) {
  const output = await serviceManager(["show", service, "--property=LoadState", "--property=ActiveState"], true)
  const fields = Object.fromEntries(String(output ?? "").split("\n").map(line => line.split("=", 2)))
  return !(fields.LoadState === "not-found" || ["inactive", "failed"].includes(fields.ActiveState))
}

async function assertServiceStopped(serviceManager, service) {
  if (await isServiceRunning(serviceManager, service)) {
    fail("offline upgrade requires the existing kernel service to be stopped first; save and close open Apps, stop the service, then retry with --upgrade --offline-upgrade")
  }
}

function makeBarrier({ invoke, cutoverBarrier }) {
  return cutoverBarrier ?? {
    begin: () => invoke(["--owner-managed-cutover-begin"]),
    verify: () => invoke(["--owner-managed-cutover-verify"]),
    abort: () => invoke(["--owner-managed-cutover-abort"]),
  }
}

async function checkPredecessorAttestation(invoke) {
  const previousIdentity = await invoke(["--owner-managed-ready"])
  if (!previousIdentity?.connected) fail("current kernel must be ready before upgrade")
  if (previousIdentity.appTabCutoverBarrier !== true) {
    fail("cannot run automatic in-place upgrade from an unattested pre-L17 host without the App Tab cutover barrier (admission fencing, edit fencing, and background-Tab idle protection); save and close open Apps, stop the service, then run Setup with --upgrade --offline-upgrade or clean stop and re-provision onto L17")
  }
  return previousIdentity
}

async function beginAndVerifyCutoverFence(barrier) {
  const begun = await barrier.begin()
  const verification = await barrier.verify()
  const begunOpId = begun?.state?.operationId ?? null
  const verifiedOpId = verification?.state?.operationId ?? null
  if (!verification?.ready
    || verification?.state?.admissionClosed !== true
    || (begunOpId && verifiedOpId && begunOpId !== verifiedOpId)) {
    const summary = (verification?.blockers ?? []).map(b => b.message ?? b.kind).filter(Boolean).join("; ")
    fail(`App Tab cutover barrier held upgrade before stopping the host${summary ? `: ${summary}` : ""}`)
  }
  return { operationId: verifiedOpId ?? begunOpId }
}

async function acquireVerifiedCutoverFence({ invoke, barrier }) {
  const previousIdentity = await checkPredecessorAttestation(invoke)
  const { operationId } = await beginAndVerifyCutoverFence(barrier)
  return { previousIdentity, operationId }
}

export async function recoverUpgrade({ root, markerPath, marker, r, service, stage, verify, serviceManager, kernelCommand, kernelPath, env, cutoverBarrier }) {
      const journalPath = join(root, "upgrade.json")
      if (await metadata(journalPath)) {
        const journal = JSON.parse(await regular(journalPath))
        if (journal?.previous?.format !== FORMAT || journal.previous.installId !== r.installId || journal.previous.port !== r.port || journal.previous.service !== service || journal.previous.unitDigest !== marker.unitDigest || !/^sha256:[a-f0-9]{64}$/.test(journal.previous.releaseDigest) || !/^sha256:[a-f0-9]{64}$/.test(journal.target) || (journal.predecessorStopped !== undefined && typeof journal.predecessorStopped !== "boolean")) fail("invalid upgrade recovery journal")
        await verify(join(root, "releases", journal.previous.releaseDigest.slice(7)), journal.previous.releaseDigest, root, stage)
        const currentTarget = await readlink(join(root, "current")).catch(() => null)
        const stillOnPredecessor = currentTarget === `releases/${journal.previous.releaseDigest.slice(7)}`
        const running = await isServiceRunning(serviceManager, service)
        if (stillOnPredecessor && running) {
          // Setup exited after creating upgrade.json before stopping the live predecessor:
          // its cutover lease may have expired and the owner may have resumed editing.
          if (r.offlineUpgrade === true) {
            fail("offline upgrade requires the existing kernel service to be stopped first; save and close open Apps, stop the service, then retry with --upgrade --offline-upgrade")
          }
          if (r.action === "upgrade" && marker.releaseDigest === journal.previous.releaseDigest) {
            // Do not stop the live predecessor during recovery; remove the stale pre-stop
            // journal so upgradeRelease() immediately runs a fresh attested cutover barrier.
            await rm(journalPath)
            return marker
          }
          // Non-upgrade recovery that will stop a live predecessor must acquire a fresh verified fence first.
          const invoke = kernelCommand ?? (async args => JSON.parse(await command(join(root, "current", kernelPath), args, true, undefined, env)))
          const barrier = makeBarrier({ invoke, cutoverBarrier })
          let barrierAttempted = false
          try {
            barrierAttempted = true
            await acquireVerifiedCutoverFence({ invoke, barrier })
          } catch (error) {
            if (barrierAttempted) await barrier.abort().catch(() => {})
            throw error
          }
          try {
            await serviceManager(["disable", "--now", service])
          } catch (error) {
            await barrier.abort().catch(() => {})
            throw error
          }
        } else {
          await serviceManager(["disable", "--now", service])
        }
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

export async function upgradeRelease({ root, markerPath, marker, r, image, manifest, stage, verify, serviceManager, kernelCommand, kernelPath, env, service, cutoverBarrier }) {
      const invoke = kernelCommand ?? (async args => JSON.parse(await command(join(root, "current", kernelPath), args, true, undefined, env)))
      const offline = r.offlineUpgrade === true
      const barrier = makeBarrier({ invoke, cutoverBarrier })
      let previousIdentity = null
      let barrierAttempted = false
      const journalPath = join(root, "upgrade.json")
      const destination = join(root, "releases", r.releaseDigest.slice(7))
      const previous = marker
      if (offline) {
        await assertServiceStopped(serviceManager, service)
      } else {
        // Check predecessor attestation while staged image is still untouched, then stage/verify
        // the candidate release BEFORE acquiring the live cutover lease so Verify runs right before stop.
        previousIdentity = await checkPredecessorAttestation(invoke)
      }
      if (await metadata(destination)) await verify(destination, r.releaseDigest, root, stage)
      else await rename(image, destination)
      try {
        if (!offline) {
          // Mark attempted before dispatching Begin: the kernel fences admission before replying,
          // so a lost or timed-out Begin reply must still trigger Abort cleanup.
          barrierAttempted = true
          await beginAndVerifyCutoverFence(barrier)
        }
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
