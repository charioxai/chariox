// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { DURABLE_LAYOUT_ROOT } from "./protected-authority.mjs"
import { randomUUID } from "node:crypto"
import { mkdirSync, existsSync } from "node:fs"
import { join } from "node:path"
import { readProtectedLayoutReceipt, writeProtectedLayoutReceipt } from "./protected-layout-store.mjs"
import { verifyPrivateHostDirectory } from "./protected-host-root.mjs"

function refuse() { throw new Error("Slice restore is incomplete; the previous home and retained identity are preserved") }
function identifier(value) { return typeof value === "string" && /^chariox-slice-[A-Za-z0-9_.:-]+$/.test(value) }
export function createHomeGenerationStore(root) {
  const directory = join(root, "home-transactions")
  function initialize() {
    verifyPrivateHostDirectory(root, process.getuid(), true)
    try { mkdirSync(directory, {mode: 0o700}) } catch (error) { if (error.code !== "EEXIST") throw error }
    verifyPrivateHostDirectory(directory, process.getuid())
  }
  function read(container) {
    if (!identifier(container)) refuse()
    initialize()
    return existsSync(join(directory, `${container}.json`)) ? readProtectedLayoutReceipt(directory, container) : null
  }
  function check(record, container, token, volume, digest) {
    if (!record || record.container !== container || record.token !== token
        || record.newHomeVolume !== volume || record.archiveDigest !== digest) refuse()
  }
  return {
    read,
    begin({container, oldHomeVolume, oldContainerId, archiveDigest, imageId, targetOrigin}) {
      if (!identifier(container) || !/^sha256:[a-f0-9]{64}$/.test(imageId)
          || !/^[a-f0-9]{64}$/.test(archiveDigest) || !identifier(oldHomeVolume)) refuse()
      const previous = read(container)
      if (previous && previous.phase !== "resolved") refuse() // Interruption requires explicit recovery, never reuse.
      const token = randomUUID().replaceAll("-", "")
      const record = {version: 1, sliceId: container, container, token,
        phase: "preparing", oldHomeVolume, oldContainerId, newHomeVolume: `${container}-home-g${token}`,
        archiveDigest, imageId, targetOrigin, retainedPreviousHomes: previous
          ? [...(previous.retainedPreviousHomes ?? []), previous.oldHomeVolume, previous.failedHomeVolume].filter(Boolean)
          : []}
      writeProtectedLayoutReceipt(directory, container, record)
      return record
    },
    complete({container, token, volume, digest}) {
      const record = read(container)
      check(record, container, token, volume, digest)
      if (record.phase !== "preparing") refuse()
      writeProtectedLayoutReceipt(directory, container, {...record, phase: "ready"})
    },
    requireReady({container, token, volume, digest}) {
      const record = read(container)
      check(record, container, token, volume, digest)
      if (!["ready", "rollback-ready"].includes(record.phase)) refuse()
      return record
    },
    publish({container, token, volume, digest}) {
      const record = this.requireReady({container, token, volume, digest})
      // Keep the old reference until kernel-owned durable publication resolves
      // the restore transaction. This store never deletes home/private data.
      writeProtectedLayoutReceipt(directory, container, {...record, phase: "published"})
    },
    resolveInitialization(container, publishedLayout) {
      const record = read(container)
      if (!record || record.phase === "resolved" || record.oldContainerId !== undefined) return
      // A fresh slice has no previous container to roll back. Its trusted,
      // durable layout receipt completes initialization, including recovery
      // after interruption between layout publication and journal publication.
      if (!["ready", "published"].includes(record.phase)
          || publishedLayout?.sliceId !== container
          || typeof publishedLayout.containerId !== "string" || !publishedLayout.containerId
          || publishedLayout.homeVolume !== record.newHomeVolume
          || publishedLayout.imageId !== record.imageId) refuse()
      writeProtectedLayoutReceipt(directory, container, {...record, phase: "resolved"})
    },
    prepareRollback({container, archiveDigest, imageId, origin}) {
      const record = read(container)
      if (!record || record.phase === "resolved" || origin?.container !== container
          || origin.homeVolume !== record.oldHomeVolume || origin.containerId !== record.oldContainerId
          || origin.digest !== archiveDigest || !/^sha256:[a-f0-9]{64}$/.test(imageId)) refuse()
      // Keep the original failed restore volume across repeated rollback retries;
      // a second prepareRollback already sees newHomeVolume === oldHomeVolume.
      const failedHomeVolume = record.failedHomeVolume
        ?? (record.newHomeVolume !== record.oldHomeVolume ? record.newHomeVolume : undefined)
      const restored = {...record, phase: "rollback-ready", failedHomeVolume,
        newHomeVolume: record.oldHomeVolume, archiveDigest, imageId, targetOrigin: origin}
      writeProtectedLayoutReceipt(directory, container, restored)
      return restored
    },
    resolve(container, activeHomeVolume) {
      const record = read(container)
      if (!record) return
      if (record.newHomeVolume !== activeHomeVolume) refuse()
      // The kernel retries its durable acknowledgement after a crash or broker
      // failure; repeating it for the same resolved publication is a no-op.
      if (record.phase === "resolved") return
      if (record.phase !== "published") refuse()
      // Preserve public ownership/history and all data references. Actual old
      // volume retirement is a separate operation after durable publication.
      writeProtectedLayoutReceipt(directory, container, {...record, phase: "resolved"})
    },
  }
}

if (process.argv[1]?.endsWith("/protected-home-generation.mjs")) {
  try {
    if (process.getuid() !== 0 || process.argv[2] !== "--require-ready") refuse()
    createHomeGenerationStore(DURABLE_LAYOUT_ROOT).requireReady({
      container: process.env.CHARIOX_SLICE_NAME,
      token: process.env.CHARIOX_SLICE_RESTORE_GENERATION,
      volume: process.env.CHARIOX_SLICE_HOME_VOLUME,
      digest: process.env.CHARIOX_SLICE_RESTORE_DIGEST,
    })
  } catch {
    console.error("Slice restore is incomplete; the previous home and retained identity are preserved")
    process.exitCode = 1
  }
}
