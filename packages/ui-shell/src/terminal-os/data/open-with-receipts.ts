// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Pure, zero-runtime-dependency claim table & persistent `{ id, acked }` receipt store for Desktop Open With
// deliveries. Shared cleanly between lazy `desktop-open-with.ts` and `use-app-file-handoff.ts` without pulling
// React or data-layer hooks into Desktop's SSE bridge chunk.
import type { ClientStorage, ClientStorageKey, KernelId } from "@chariox/terminal-domain"

const MAX_PRUNABLE_OPEN_WITH_RECEIPTS = 64

export interface OpenWithReceiptPersistenceResult {
  readonly persisted: boolean
  readonly reason?: string
}

export interface PersistedOpenWithReceipt {
  readonly id: string
  readonly acked: boolean
}

const openWithCompletedKey: ClientStorageKey<readonly PersistedOpenWithReceipt[]> = {
  name: "chariox.open_with.completed.v1",
  parse: raw => {
    if (!raw) return []
    try {
      const parsed = JSON.parse(raw) as unknown
      if (!Array.isArray(parsed)) return undefined
      const out: PersistedOpenWithReceipt[] = []
      const seen = new Set<string>()
      for (const entry of parsed) {
        if (typeof entry === "string" && entry.length > 0) {
          if (!seen.has(entry)) {
            seen.add(entry)
            out.push({ id: entry, acked: false })
          }
        } else if (entry && typeof entry === "object" && !Array.isArray(entry)) {
          const rec = entry as { id?: unknown; acked?: unknown }
          if (typeof rec.id === "string" && rec.id.length > 0 && !seen.has(rec.id)) {
            seen.add(rec.id)
            out.push({ id: rec.id, acked: rec.acked === true })
          }
        }
      }
      return out
    } catch {
      return undefined
    }
  },
  serialize: value => JSON.stringify(value),
}

const openWithClaims = new Map<string, string>()
const completedOpenWithDeliveries = new Set<string>()
const ackedOpenWithDeliveries = new Set<string>()
const unackedCompletedDeliveries = new Set<string>()
const unpersistedCompletedDeliveries = new Set<string>()

function readPersistedReceipts(storage: ClientStorage | null | undefined): readonly PersistedOpenWithReceipt[] {
  if (!storage) return []
  try {
    return storage.read(openWithCompletedKey) ?? []
  } catch {
    return []
  }
}

function mergeReceipts(
  existing: readonly PersistedOpenWithReceipt[],
  updates: readonly PersistedOpenWithReceipt[],
  authoritativePendingIds?: readonly string[],
): readonly PersistedOpenWithReceipt[] {
  const byId = new Map<string, boolean>()
  const order: string[] = []
  const put = (id: string, acked: boolean) => {
    if (!id) return
    if (!byId.has(id)) {
      order.push(id)
      byId.set(id, acked)
    } else if (acked) {
      byId.set(id, true)
    }
  }
  for (const rec of existing) {
    put(rec.id, rec.acked || ackedOpenWithDeliveries.has(rec.id))
  }
  for (const id of unackedCompletedDeliveries) put(id, false)
  for (const id of unpersistedCompletedDeliveries) put(id, ackedOpenWithDeliveries.has(id))
  for (const rec of updates) put(rec.id, rec.acked)

  const merged: PersistedOpenWithReceipt[] = order.map(id => ({
    id,
    acked: byId.get(id) === true && !unackedCompletedDeliveries.has(id),
  }))

  // Never evict ANY receipt without Desktop's authoritative full pending snapshot!
  if (authoritativePendingIds === undefined) {
    return merged
  }

  const pendingSet = new Set(authoritativePendingIds)
  // Protect every unacked receipt (including those persisted as `acked: false` before reload) AND any receipt
  // still present in Desktop's authoritative pending queue.
  const isProtected = (rec: PersistedOpenWithReceipt) => !rec.acked || pendingSet.has(rec.id)
  const protectedRecs = merged.filter(isProtected)
  const prunableRecs = merged.filter(rec => !isProtected(rec))
  const keptPrunable = prunableRecs.slice(-MAX_PRUNABLE_OPEN_WITH_RECEIPTS)
  return [...protectedRecs, ...keptPrunable]
}

function persistReceiptList(
  updates: readonly PersistedOpenWithReceipt[],
  storage: ClientStorage | null | undefined,
  authoritativePendingIds?: readonly string[],
): OpenWithReceiptPersistenceResult {
  if (!storage) {
    for (const rec of updates) {
      if (!rec.acked) unpersistedCompletedDeliveries.add(rec.id)
    }
    return { persisted: false, reason: "storage unavailable" }
  }
  try {
    const existing = readPersistedReceipts(storage)
    const next = mergeReceipts(existing, updates, authoritativePendingIds)
    const writeResult = storage.write(openWithCompletedKey, next)
    if (!writeResult.saved) {
      for (const rec of updates) {
        if (!rec.acked) unpersistedCompletedDeliveries.add(rec.id)
      }
      return { persisted: false, reason: writeResult.reason }
    }
    for (const rec of next) unpersistedCompletedDeliveries.delete(rec.id)
    return { persisted: true }
  } catch (error) {
    for (const rec of updates) {
      if (!rec.acked) unpersistedCompletedDeliveries.add(rec.id)
    }
    return { persisted: false, reason: error instanceof Error ? error.message : String(error) }
  }
}

export function isOpenWithCompleted(deliveryId: string, storage?: ClientStorage | null): boolean {
  if (completedOpenWithDeliveries.has(deliveryId)) return true
  const persisted = readPersistedReceipts(storage).find(rec => rec.id === deliveryId)
  if (persisted) {
    completedOpenWithDeliveries.add(deliveryId)
    if (!persisted.acked) unackedCompletedDeliveries.add(deliveryId)
    return true
  }
  return false
}

export function isOpenWithPersistedAcked(deliveryId: string, storage?: ClientStorage | null): boolean {
  const persisted = readPersistedReceipts(storage).find(rec => rec.id === deliveryId)
  return persisted?.acked === true
}

export function markOpenWithCompleted(
  deliveryId: string,
  storage?: ClientStorage | null,
): OpenWithReceiptPersistenceResult {
  completedOpenWithDeliveries.add(deliveryId)
  if (!ackedOpenWithDeliveries.has(deliveryId)) {
    unackedCompletedDeliveries.add(deliveryId)
  }
  return persistReceiptList([{ id: deliveryId, acked: ackedOpenWithDeliveries.has(deliveryId) }], storage)
}

export function isOpenWithAcked(deliveryId: string): boolean {
  return ackedOpenWithDeliveries.has(deliveryId)
}

export function markOpenWithAcked(
  deliveryId: string,
  storage?: ClientStorage | null,
): void {
  ackedOpenWithDeliveries.add(deliveryId)
  unackedCompletedDeliveries.delete(deliveryId)
  unpersistedCompletedDeliveries.delete(deliveryId)
  if (storage) {
    persistReceiptList([{ id: deliveryId, acked: true }], storage)
  }
}

/**
 * Reconciles persisted Open With receipts against Desktop's authoritative full pending-delivery snapshot
 * (`event: open-with-snapshot`). Only receipts already marked `acked: true` AND confirmed absent from
 * Desktop's full pending queue are eligible for pruning; unacked receipts survive indefinitely.
 */
export function syncOpenWithPendingSnapshot(
  pendingDeliveryIds: readonly string[],
  storage?: ClientStorage | null,
): OpenWithReceiptPersistenceResult {
  return persistReceiptList([], storage, pendingDeliveryIds)
}

export function hasUnpersistedOpenWithReceipts(): boolean {
  return unpersistedCompletedDeliveries.size > 0
}

export function retryUnpersistedOpenWithReceipts(
  storage?: ClientStorage | null,
): OpenWithReceiptPersistenceResult {
  if (unpersistedCompletedDeliveries.size === 0) return { persisted: true }
  const pendingUpdates: PersistedOpenWithReceipt[] = [...unpersistedCompletedDeliveries].map(id => ({
    id,
    acked: ackedOpenWithDeliveries.has(id),
  }))
  return persistReceiptList(pendingUpdates, storage)
}

export function claimOpenWithDelivery(
  deliveryId: string,
  kernelId: KernelId,
  windowId: string,
  storage?: ClientStorage | null,
): boolean {
  if (isOpenWithCompleted(deliveryId, storage)) return false
  const claimer = `${kernelId}\u0000${windowId}`
  const existing = openWithClaims.get(deliveryId)
  if (existing !== undefined) return false
  openWithClaims.set(deliveryId, claimer)
  return true
}

export function releaseOpenWithClaim(deliveryId: string, kernelId: KernelId, windowId: string): void {
  const claimer = `${kernelId}\u0000${windowId}`
  if (openWithClaims.get(deliveryId) === claimer) openWithClaims.delete(deliveryId)
}

export function clearOpenWithClaim(deliveryId: string): void {
  openWithClaims.delete(deliveryId)
}

export function resetOpenWithClaimsForTest(storage?: ClientStorage | null): void {
  openWithClaims.clear()
  completedOpenWithDeliveries.clear()
  ackedOpenWithDeliveries.clear()
  unackedCompletedDeliveries.clear()
  unpersistedCompletedDeliveries.clear()
  if (storage) {
    try { storage.write(openWithCompletedKey, []) } catch { /* ignore */ }
  }
}
