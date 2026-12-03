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
    commitStop: ({ operationId, handoffToken } = {}) => invoke(["--owner-managed-cutover-commit-stop", operationId, handoffToken]),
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

const DEFAULT_CUTOVER_LEASE_TTL_MS = 300_000
const MAX_STOP_HANDOFF_SAFETY_MARGIN_MS = 30_000
// Exceeds the single-Room worst case (15s version probe + 105s Begin = 120s) while bounding stalls.
const MAX_CUTOVER_CAPTURE_STALL_MS = 150_000

async function acquireAndStopWithFence({ barrier, serviceManager, service, phase = "upgrade", resumeOperationId = null, beforeStop = null, onFailure = null, now = () => performance.now() }) {
  const continuing = typeof resumeOperationId === "string" && resumeOperationId.length > 0
  const operationId = continuing ? resumeOperationId : `cutover-op-${randomBytes(8).toString("hex")}`
  let handoffToken = null
  let fenced = false
  let verifyDispatched = false
  let stopDispatched = false
  let shutdownCommitted = false
  const progressPhaseOf = (reply, fallback) => {
    if (typeof reply?.state?.phase === "string" && reply.state.phase) return reply.state.phase
    const kind = reply?.blockers?.[0]?.kind
    if (kind === "cutover_capture_in_progress") return "capture"
    if (kind === "cutover_verify_in_progress") return "verify"
    if (kind === "cutover_commit_stop_in_progress") return "commit_stop"
    return fallback
  }
  try {
    let lastPhase = null
    let lastCompletedHosts = -1
    let lastProgressAt = now()
    if (!continuing) {
      // Mark fenced before dispatching Begin: the kernel fences admission before replying,
      // so a lost or timed-out Begin reply must still trigger scoped Abort(operationId).
      fenced = true
      const begun = await barrier.begin({ operationId })
      const begunOpId = begun?.state?.operationId ?? null
      if (begunOpId && begunOpId !== operationId) {
        fail(`App Tab cutover barrier held ${phase} before stopping the host: Begin operation mismatch`)
      }
      if (begun?.state?.inProgress === true && typeof begun?.state?.completedHosts === "number") {
        lastPhase = progressPhaseOf(begun, "capture")
        lastCompletedHosts = begun.state.completedHosts
        lastProgressAt = now()
      }
    }
    const verifyOnce = async () => {
      if (verifyDispatched) {
        lastPhase = null
        lastCompletedHosts = -1
        lastProgressAt = now()
      }
      let startedAt = now()
      verifyDispatched = true
      let verification = await barrier.verify({ operationId })
      while (verification?.state?.inProgress === true) {
        const verifiedOpId = verification?.state?.operationId ?? null
        if (verifiedOpId && verifiedOpId !== operationId) {
          fail(`App Tab cutover barrier held ${phase} before stopping the host: Verify operation mismatch`)
        }
        const currentPhase = progressPhaseOf(verification, "verify")
        const completed = typeof verification?.state?.completedHosts === "number"
          ? verification.state.completedHosts
          : -1
        const currentAt = now()
        if (currentPhase !== lastPhase) {
          lastPhase = currentPhase
          lastCompletedHosts = completed
          lastProgressAt = currentAt
        } else if (completed > lastCompletedHosts) {
          lastCompletedHosts = completed
          lastProgressAt = currentAt
        } else if (currentAt - lastProgressAt > MAX_CUTOVER_CAPTURE_STALL_MS) {
          fail(`App Tab cutover barrier timed out waiting for multi-host capture progress (${phase})`)
        }
        startedAt = now()
        verification = await barrier.verify({ operationId })
      }
      const verifiedOpId = verification?.state?.operationId ?? null
      const token = typeof verification?.state?.handoffToken === "string" && verification.state.handoffToken
        ? verification.state.handoffToken
        : null
      if (token) handoffToken = token
      if (!verification?.ready
        || verification?.state?.admissionClosed !== true
        || (verifiedOpId && verifiedOpId !== operationId)) {
        const summary = (verification?.blockers ?? []).map(b => b.message ?? b.kind).filter(Boolean).join("; ")
        throw Object.assign(
          new Error(`App Tab cutover barrier held ${phase} before stopping the host${summary ? `: ${summary}` : ""}`),
          { cutoverStillHolding: true },
        )
      }
      // Once Verify succeeds (including on a resumed --cutover-operation), Setup owns the
      // verified stop-handoff token and MUST release the fence if a pre-stop step fails.
      fenced = true
      const rawRemaining = verification?.state?.leaseRemainingMs
      const remainingMs = typeof rawRemaining === "number" && Number.isFinite(rawRemaining)
        ? Math.max(0, rawRemaining)
        : DEFAULT_CUTOVER_LEASE_TTL_MS
      const safetyMarginMs = Math.min(MAX_STOP_HANDOFF_SAFETY_MARGIN_MS, Math.floor(remainingMs / 4))
      const deadline = startedAt + Math.max(0, remainingMs - safetyMarginMs)
      return { verification, deadline, remainingMs }
    }

    let check = await verifyOnce()
    if (beforeStop) await beforeStop()
    // At the shutdown boundary: if time elapsed during beforeStop (e.g. journal write pause)
    // or during Verify itself past the safe live-fence window, re-verify immediately before
    // consuming the fence for shutdown so expired fences or fresh edits NEVER bypass capture.
    if (now() >= check.deadline) {
      check = await verifyOnce()
      if (now() >= check.deadline || check.remainingMs <= 0) {
        fail(`App Tab cutover barrier fence expired before stopping the host (${phase})`)
      }
    }
    if (typeof barrier.commitStop === "function") {
      if (!handoffToken) {
        fail(`App Tab cutover barrier held ${phase}: Verify did not return a shutdown handoffToken`)
      }
      // Mark stopDispatched BEFORE awaiting commitStop: the kernel commits shutdown
      // and schedules exit BEFORE sending the reply, so a lost reply or CLI timeout
      // may leave the predecessor stopped. Clear stopDispatched ONLY on a definitive
      // refusal reply from a still-running kernel.
      stopDispatched = true
      let commitLastCompleted = -1
      let commitLastProgressAt = now()
      let committed = await barrier.commitStop({ operationId, handoffToken })
      while (committed?.state?.inProgress === true) {
        const committedOpId = committed?.state?.operationId ?? null
        if (committedOpId && committedOpId !== operationId) {
          stopDispatched = false
          fail(`App Tab cutover barrier refused shutdown commit (${phase}): operation mismatch`)
        }
        const completed = typeof committed?.state?.completedHosts === "number"
          ? committed.state.completedHosts
          : -1
        const currentAt = now()
        if (completed > commitLastCompleted) {
          commitLastCompleted = completed
          commitLastProgressAt = currentAt
        } else if (currentAt - commitLastProgressAt > MAX_CUTOVER_CAPTURE_STALL_MS) {
          stopDispatched = false
          fail(`App Tab cutover barrier timed out waiting for shutdown verification progress (${phase})`)
        }
        committed = await barrier.commitStop({ operationId, handoffToken })
      }
      const committedOpId = committed?.state?.operationId ?? null
      if (!committed?.ready
        || committed?.state?.committed !== true
        || committed?.state?.admissionClosed !== true
        || (committedOpId && committedOpId !== operationId)) {
        stopDispatched = false
        const summary = (committed?.blockers ?? []).map(b => b.message ?? b.kind).filter(Boolean).join("; ")
        fail(`App Tab cutover barrier refused shutdown commit (${phase})${summary ? `: ${summary}` : ""}`)
      }
      shutdownCommitted = true
    } else {
      stopDispatched = true
    }
    await serviceManager(["disable", "--now", service])
    fenced = false
    return { operationId, handoffToken }
  } catch (error) {
    if (onFailure) await onFailure({ stopDispatched }).catch(() => {})
    // On a resumed --cutover-operation: if Verify returned a structured hold (remaining blockers),
    // leave the owner's operation intact. Otherwise (Verify succeeded and journal/commitStop failed,
    // OR Verify's response was lost in transit), run scoped Abort + lost-handoff recovery.
    const shouldReleaseFence = !shutdownCommitted && (fenced || (verifyDispatched && !error?.cutoverStillHolding))
    if (shouldReleaseFence) {
      const aborted = await barrier.abort({ operationId, handoffToken }).catch(() => null)
      if (!handoffToken && aborted?.blockers?.some(b => b.kind === "cutover_stop_handoff_protected")) {
        // Verify succeeded server-side and minted a handoffToken before its reply was lost:
        // recover the handoffToken (or clear it if readiness changed) via Verify(operationId),
        // then release the fence cleanly.
        const recovered = await barrier.verify({ operationId }).catch(() => null)
        const recoveredToken = typeof recovered?.state?.handoffToken === "string" && recovered.state.handoffToken
          ? recovered.state.handoffToken
          : null
        await barrier.abort({ operationId, handoffToken: recoveredToken }).catch(() => {})
      }
    }
    throw error
  }
}

export async function recoverUpgrade({ root, markerPath, marker, r, service, stage, verify, serviceManager, kernelCommand, kernelPath, env, cutoverBarrier }) {
      const journalPath = join(root, "upgrade.json")
      let cutoverOperationConsumed = false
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
            return { marker, cutoverOperationConsumed: false }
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
            resumeOperationId: r.cutoverOperationId ?? null,
          })
          cutoverOperationConsumed = Boolean(r.cutoverOperationId)
        } else {
          await serviceManager(["disable", "--now", service])
          // Whenever recovery finds the kernel already stopped (whether candidate OR predecessor)
          // and restarts a fresh predecessor, any prior operationId belongs to the dead process.
          if (r.cutoverOperationId) {
            cutoverOperationConsumed = true
          }
        }
        await activate(root, journal.previous.releaseDigest)
        await replaceMarker(markerPath, journal.previous)
        marker = journal.previous
        if (journal.predecessorStopped !== true) {
          await serviceManager(["enable", "--now", service])
        }
        await rm(journalPath)
      }
  return { marker, cutoverOperationConsumed }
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
          resumeOperationId: r.cutoverOperationId ?? null,
          beforeStop: async () => {
            await writeJournal()
            journalWritten = true
          },
          onFailure: async ({ stopDispatched } = {}) => {
            // Only remove upgrade.json if stop was NEVER dispatched; once stop has been
            // dispatched (for example, macOS bootout stopped the service before launchctl
            // disable rejected), keep upgrade.json so the next Setup run recovers cleanly.
            if (journalWritten && !stopDispatched) await rm(journalPath).catch(() => {})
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
