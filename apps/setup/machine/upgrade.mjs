// MP-07 / MP-11: isolated signed release upgrade/rollback transaction.
import { randomBytes } from "node:crypto"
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
    begin: ({ operationId } = {}) => invoke(operationId ? ["--owner-managed-cutover-begin", operationId] : ["--owner-managed-cutover-begin"]),
    verify: ({ operationId } = {}) => invoke(operationId ? ["--owner-managed-cutover-verify", operationId] : ["--owner-managed-cutover-verify"]),
    abort: ({ operationId, handoffToken } = {}) => {
      const args = ["--owner-managed-cutover-abort"]
      if (operationId) args.push(operationId)
      if (operationId && handoffToken) args.push(handoffToken)
      return invoke(args)
    },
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

async function acquireAndStopWithFence({ barrier, serviceManager, service, phase = "upgrade", beforeStop = null, onFailure = null }) {
  const operationId = `cutover-op-${randomBytes(8).toString("hex")}`
  let handoffToken = null
  let fenced = false
  try {
    // Mark fenced before dispatching Begin: the kernel fences admission before replying,
    // so a lost or timed-out Begin reply must still trigger scoped Abort(operationId).
    fenced = true
    const begun = await barrier.begin({ operationId })
    const verification = await barrier.verify({ operationId })
    const begunOpId = begun?.state?.operationId ?? null
    const verifiedOpId = verification?.state?.operationId ?? null
    handoffToken = typeof verification?.state?.handoffToken === "string" && verification.state.handoffToken
      ? verification.state.handoffToken
      : null
    if (!verification?.ready
      || verification?.state?.admissionClosed !== true
      || (begunOpId && begunOpId !== operationId)
      || (verifiedOpId && verifiedOpId !== operationId)) {
      const summary = (verification?.blockers ?? []).map(b => b.message ?? b.kind).filter(Boolean).join("; ")
      fail(`App Tab cutover barrier held ${phase} before stopping the host${summary ? `: ${summary}` : ""}`)
    }
    if (beforeStop) await beforeStop()
    await serviceManager(["disable", "--now", service])
    fenced = false
    return { operationId, handoffToken }
  } catch (error) {
    if (onFailure) await onFailure().catch(() => {})
    if (fenced) await barrier.abort({ operationId, handoffToken }).catch(() => {})
    throw error
  }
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
        if (running) {
          // Whichever release is currently running (predecessor or started candidate)
          // may hold active App editors: never stop it without a fresh verified fence.
          if (r.offlineUpgrade === true) {
            fail("offline upgrade requires the existing kernel service to be stopped first; save and close open Apps, stop the service, then retry with --upgrade --offline-upgrade")
          }
          if (stillOnPredecessor && r.action === "upgrade" && marker.releaseDigest === journal.previous.releaseDigest) {
            // Do not stop the live predecessor during recovery; remove the stale pre-stop
            // journal so upgradeRelease() immediately runs a fresh attested cutover barrier.
            await rm(journalPath)
            return marker
          }
          const invoke = kernelCommand ?? (async args => JSON.parse(await command(join(root, "current", kernelPath), args, true, undefined, env)))
          const barrier = makeBarrier({ invoke, cutoverBarrier })
          if (stillOnPredecessor) {
            await checkPredecessorAttestation(invoke)
          }
          await acquireAndStopWithFence({
            barrier,
            serviceManager,
            service,
            phase: stillOnPredecessor ? "recovery" : "candidate rollback",
          })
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
      const writeJournal = () => writeFile(
        journalPath,
        JSON.stringify({ previous, target: r.releaseDigest, ...(offline ? { predecessorStopped: true } : {}) }),
        { flag: "wx", mode: 0o600 },
      )
      if (offline) {
        await writeJournal()
        await serviceManager(["disable", "--now", service])
      } else {
        let journalWritten = false
        await acquireAndStopWithFence({
          barrier,
          serviceManager,
          service,
          phase: "upgrade",
          beforeStop: async () => {
            await writeJournal()
            journalWritten = true
          },
          onFailure: async () => {
            if (journalWritten) await rm(journalPath).catch(() => {})
          },
        })
      }
      let candidateStarted = false
      try {
        await activate(root, r.releaseDigest)
        candidateStarted = true
        await serviceManager(["enable", "--now", service])
        // Upgrade/repair never re-enroll or replace mutable identity/state.
        const ready = await invoke(["--owner-managed-ready"])
        if (!ready?.connected || (previousIdentity && ["kernelId", "machineId", "userId", "publicKeyThumbprint"].some(key => ready[key] !== previousIdentity[key]))) fail("upgraded kernel did not become relay-ready")
        await replaceMarker(markerPath, { ...previous, releaseDigest: r.releaseDigest, sourceCommit: manifest.sourceCommit, sourceTree: manifest.sourceTree })
        await rm(journalPath)
        return { installId: r.installId, status: "upgraded", releaseDigest: r.releaseDigest }
      } catch (error) {
        if (candidateStarted && await isServiceRunning(serviceManager, service)) {
          // A running candidate may already have admitted App editors: acquire a fresh
          // verified cutover fence on the running candidate before stopping it. If held,
          // keep the candidate running and retain upgrade.json for later recovery.
          await acquireAndStopWithFence({ barrier, serviceManager, service, phase: "rollback" })
        } else {
          await serviceManager(["disable", "--now", service])
        }
        await activate(root, previous.releaseDigest)
        await replaceMarker(markerPath, previous)
        if (!offline) await serviceManager(["enable", "--now", service])
        await rm(journalPath)
        throw error
      }

}
