// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { validateSliceDiskQuotaIdentity } from "./slice-disk-quota-contract.mjs"
import { dockerObjectNotFound } from "./slice-disk-quota-admission.mjs"

// Explicit slice destruction retires only broker-retained, owner-labelled homes.
// Docker refuses removal of any volume still mounted by a container.
export function retireProtectedQuotaHomes(volumes, identity, docker) {
  for (const volume of volumes) {
    validateSliceDiskQuotaIdentity({...identity, homeVolumeName: volume})
    const result = docker(["volume", "inspect", volume])
    if (result.status === 1 && !result.error && !result.signal && dockerObjectNotFound(result.stderr, "volume", volume)) continue
    if (result.status !== 0) throw new Error("retained quota home inspection failed; reservation is preserved")
    const records = JSON.parse(result.stdout)
    const labels = records?.[0]?.Labels
    if (records.length !== 1 || records[0].Name !== volume || records[0].Driver !== "local"
        || labels?.["io.chariox.slice.id"] !== identity.sliceId
        || labels?.["io.chariox.slice.owner-kernel-id"] !== identity.ownerKernelId
        || labels?.["io.chariox.slice.owner-machine-id"] !== identity.ownerMachineId) {
      throw new Error("retained quota home ownership is unverified; reservation is preserved")
    }
    if (docker(["volume", "rm", volume]).status !== 0) {
      throw new Error("retained quota home is still in use; reservation is preserved")
    }
  }
}

// Separate retirement after durable rollback resolution: removes only the
// abandoned staging generation volume created by the failed restore, never the
// active or prior home volume. Already-absent volumes return false; actual
// Docker inspection/removal failures throw so the broker keeps the durable
// acknowledgement pending for retry while the committed rollback stays resolved.
export function retireFailedRestoreHome(container, volume, ownerSliceId, docker) {
  if (typeof container !== "string" || !/^chariox-slice-[A-Za-z0-9_.:-]+$/.test(container)) {
    throw new Error("failed-restore home container name is invalid; rollback remains resolved")
  }
  if (typeof volume !== "string" || !volume.startsWith(`${container}-home-g`)
      || !/^[a-f0-9]{32}$/.test(volume.slice(`${container}-home-g`.length))) {
    throw new Error("failed-restore home volume name is invalid; rollback remains resolved")
  }
  const inspected = docker(["volume", "inspect", volume])
  if (inspected.status === 1 && !inspected.error && !inspected.signal
      && dockerObjectNotFound(inspected.stderr, "volume", volume)) return false
  if (inspected.status !== 0) {
    throw new Error("failed-restore home inspection failed; rollback remains resolved")
  }
  const records = JSON.parse(inspected.stdout)
  const labels = records?.[0]?.Labels
  if (records.length !== 1 || records[0].Name !== volume || records[0].Driver !== "local"
      || !/^[a-f0-9]{64}$/.test(labels?.["io.chariox.saved-home.archive-sha256"] ?? "")
      || (ownerSliceId && labels?.["io.chariox.slice.id"] && labels["io.chariox.slice.id"] !== ownerSliceId)) {
    throw new Error("failed-restore home ownership is unverified; rollback remains resolved")
  }
  const removed = docker(["volume", "rm", volume])
  if (removed.status === 1 && !removed.error && !removed.signal
      && dockerObjectNotFound(removed.stderr, "volume", volume)) return false
  if (removed.status !== 0) {
    throw new Error("failed-restore home removal failed; rollback remains resolved")
  }
  return true
}
