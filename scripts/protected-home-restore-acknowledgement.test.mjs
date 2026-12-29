// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { mkdtempSync, chmodSync, mkdirSync, rmSync } from "node:fs"
import { join } from "node:path"
import { createHomeGenerationStore } from "../apps/kernel/slice-linux-docker/protected-home-generation.mjs"
import { createManagedLayoutController } from "../apps/kernel/slice-linux-docker/protected-managed-layout.mjs"
import { retireFailedRestoreHome } from "../apps/kernel/slice-linux-docker/protected-home-retirement.mjs"
import { readProtectedLayoutReceipt, writeProtectedLayoutReceipt } from "../apps/kernel/slice-linux-docker/protected-layout-store.mjs"

const container = "chariox-slice-acknowledged"
const imageId = `sha256:${"a".repeat(64)}`
const sourceDigest = `sha256:${"e".repeat(64)}`

// Kernel-side resolution is durable before the broker hears about it. These
// cases cover a lost or failed acknowledgement followed by another restore.
test("a lost restore acknowledgement is retried idempotently before the next restore", () => {
  const root = mkdtempSync(join(process.env.HOME, ".chariox-restore-acknowledgement-test-"))
  chmodSync(root, 0o711)
  try {
    const receipts = join(root, "receipts")
    const origins = join(root, "capture-origins")
    mkdirSync(receipts, {mode: 0o700})
    mkdirSync(origins, {mode: 0o700})
    const controller = () => createManagedLayoutController({root, sourceDigest, dataOwner: process.getuid(),
      docker: () => { throw new Error("restore acknowledgement must not invoke Docker") }})
    const retainOrigin = (containerId, homeVolume, digest) => {
      const key = createHash("sha256").update(`${containerId}\0${digest}`).digest("hex")
      writeProtectedLayoutReceipt(origins, key, {version: 1, sliceId: key, container, containerId, homeVolume, digest})
      return readProtectedLayoutReceipt(origins, key)
    }
    const restore = (store, {oldContainerId, oldHomeVolume, digest, containerId}) => {
      const record = store.begin({container, oldHomeVolume, oldContainerId, archiveDigest: digest, imageId,
        targetOrigin: retainOrigin(oldContainerId, oldHomeVolume, digest)})
      const parameters = {container, token: record.token, volume: record.newHomeVolume, digest}
      store.complete(parameters)
      writeProtectedLayoutReceipt(receipts, container, {version: 1, sliceId: container, containerId,
        imageId, homeVolume: record.newHomeVolume})
      store.publish(parameters)
      return record
    }

    const firstDigest = "b".repeat(64)
    const first = restore(createHomeGenerationStore(root), {oldContainerId: "original-container",
      oldHomeVolume: `${container}-home`, digest: firstDigest, containerId: "first-container"})
    // Kernel crash after durable resolution: no acknowledgement reached the broker.
    const restarted = createHomeGenerationStore(root)
    assert.equal(restarted.read(container).phase, "published")
    assert.throws(() => restarted.begin({container, oldHomeVolume: first.newHomeVolume,
      oldContainerId: "first-container", archiveDigest: "c".repeat(64), imageId, targetOrigin: undefined}),
    /incomplete/, "an unacknowledged publication must not be replaced")

    // Broker failure during the acknowledgement leaves the publication pending.
    chmodSync(origins, 0o755)
    assert.throws(() => controller().resolveRestore(container, firstDigest))
    chmodSync(origins, 0o700)
    assert.equal(restarted.read(container).phase, "published")
    // Retry succeeds; a repeated acknowledgement (crash before the kernel
    // recorded it) is a no-op. A foreign digest is still refused.
    controller().resolveRestore(container, firstDigest)
    controller().resolveRestore(container, firstDigest)
    assert.throws(() => controller().resolveRestore(container, "d".repeat(64)))
    assert.equal(restarted.read(container).phase, "resolved")

    // The next restore begins a fresh generation instead of rolling back.
    const secondDigest = "c".repeat(64)
    const second = restore(restarted, {oldContainerId: "first-container", oldHomeVolume: first.newHomeVolume,
      digest: secondDigest, containerId: "second-container"})
    assert.equal(second.oldHomeVolume, first.newHomeVolume)
    assert.equal(restarted.read(container).failedHomeVolume, undefined)
    controller().resolveRestore(container, secondDigest)
    assert.equal(restarted.read(container).phase, "resolved")
    assert.ok(restarted.read(container).retainedPreviousHomes.includes(first.oldHomeVolume))
    assert.throws(() => controller().resolveRestore(container, firstDigest), Error,
      "a stale acknowledgement cannot resolve a later publication")
  } finally {
    rmSync(root, {recursive: true, force: true})
  }
})

test("row 2166: repeated rollback retries keep failedHomeVolume and retirement removes only it", () => {
  const root = mkdtempSync(join(process.env.HOME, ".chariox-restore-failed-volume-test-"))
  chmodSync(root, 0o711)
  try {
    const receipts = join(root, "receipts")
    const origins = join(root, "capture-origins")
    mkdirSync(receipts, {mode: 0o700})
    mkdirSync(origins, {mode: 0o700})
    const controller = () => createManagedLayoutController({root, sourceDigest, dataOwner: process.getuid(),
      docker: () => { throw new Error("restore acknowledgement must not invoke Docker") }})
    const oldHomeVolume = `${container}-home`
    const targetDigest = "b".repeat(64)
    const rollbackDigest = "c".repeat(64)
    const retainOrigin = (containerId, homeVolume, digest) => {
      const key = createHash("sha256").update(`${containerId}\0${digest}`).digest("hex")
      writeProtectedLayoutReceipt(origins, key, {version: 1, sliceId: key, container, containerId, homeVolume, digest})
      return readProtectedLayoutReceipt(origins, key)
    }
    const store = createHomeGenerationStore(root)
    const targetOrigin = retainOrigin("original-container", oldHomeVolume, targetDigest)
    const rollbackOrigin = retainOrigin("original-container", oldHomeVolume, rollbackDigest)
    const started = store.begin({container, oldHomeVolume, oldContainerId: "original-container",
      archiveDigest: targetDigest, imageId, targetOrigin})
    store.complete({container, token: started.token, volume: started.newHomeVolume, digest: targetDigest})

    // First automatic rollback fails (e.g. port held); second rollback retry runs after port clears.
    const firstRollback = store.prepareRollback({container, archiveDigest: rollbackDigest, imageId, origin: rollbackOrigin})
    assert.equal(firstRollback.failedHomeVolume, started.newHomeVolume)
    const secondRollback = store.prepareRollback({container, archiveDigest: rollbackDigest, imageId, origin: rollbackOrigin})
    assert.equal(secondRollback.failedHomeVolume, started.newHomeVolume,
      "a second rollback retry must not overwrite failedHomeVolume with oldHomeVolume")

    writeProtectedLayoutReceipt(receipts, container, {version: 1, sliceId: container, ownerSliceId: "slice-1",
      containerId: "rolled-back-container", imageId, homeVolume: oldHomeVolume})
    store.publish({container, token: secondRollback.token, volume: oldHomeVolume, digest: rollbackDigest})

    const resolved = controller().resolveRestore(container, rollbackDigest)
    assert.equal(resolved.activeHomeVolume, oldHomeVolume)
    assert.equal(resolved.failedHomeVolume, started.newHomeVolume)
    assert.equal(store.read(container).phase, "resolved")

    let failNextRm = true
    let failNextInspect = true
    const volumes = new Map([
      [oldHomeVolume, {Name: oldHomeVolume, Driver: "local", Labels: {"io.chariox.slice.id": "slice-1"}}],
      [started.newHomeVolume, {Name: started.newHomeVolume, Driver: "local", Labels: {
        "io.chariox.slice.id": "slice-1", "io.chariox.saved-home.archive-sha256": targetDigest}}],
    ])
    const docker = args => {
      const [kind, action, name] = args
      assert.equal(kind, "volume")
      if (action === "inspect") {
        if (failNextInspect) { failNextInspect = false; return {status: 1, stderr: "Cannot connect to the Docker daemon\n"} }
        return volumes.has(name)
          ? {status: 0, stdout: JSON.stringify([volumes.get(name)])}
          : {status: 1, stderr: `Error: No such volume: ${name}\n`}
      }
      assert.equal(action, "rm")
      if (failNextRm) { failNextRm = false; return {status: 1, stderr: "Error response from daemon: volume is in use\n"} }
      volumes.delete(name)
      return {status: 0}
    }
    // Docker inspect or removal failure throws so the broker rejects home_restore_resolve
    // and the kernel retains the owed acknowledgement for retry, while rollback stays resolved.
    assert.throws(() => retireFailedRestoreHome(container, resolved.failedHomeVolume, resolved.ownerSliceId, docker),
      /inspection failed/)
    assert.throws(() => retireFailedRestoreHome(container, resolved.failedHomeVolume, resolved.ownerSliceId, docker),
      /removal failed/)
    assert.equal(store.read(container).phase, "resolved", "failed retirement must never undo durable rollback resolution")
    assert.equal(volumes.has(started.newHomeVolume), true)

    // Retrying home_restore_resolve is idempotent and completes retirement once Docker succeeds.
    const retried = controller().resolveRestore(container, rollbackDigest)
    assert.equal(retried.failedHomeVolume, started.newHomeVolume)
    assert.equal(retireFailedRestoreHome(container, retried.failedHomeVolume, retried.ownerSliceId, docker), true)
    assert.equal(volumes.has(started.newHomeVolume), false, "abandoned failed-restore volume must be removed on retry")
    assert.equal(volumes.has(oldHomeVolume), true, "active rolled-back home volume must stay intact")
    assert.throws(() => retireFailedRestoreHome(container, oldHomeVolume, retried.ownerSliceId, docker),
      /invalid/, "retireFailedRestoreHome must refuse non-generation home volumes")
    assert.equal(retireFailedRestoreHome(container, retried.failedHomeVolume, retried.ownerSliceId, docker), false,
      "repeat retirement after removal is an idempotent no-op")
  } finally {
    rmSync(root, {recursive: true, force: true})
  }
})
