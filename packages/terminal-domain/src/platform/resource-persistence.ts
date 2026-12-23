// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Where the data layer keeps its records between page loads: an async sibling of `ClientStorage`, which stays for small UI preferences.
// Only the browser adapter touches IndexedDB; the domain sees this port.

/** A record as stored. `data` is whatever the resource's `sanitize` returned; a reader checks it again before using it. */
export interface StoredRecord {
  readonly principal: string
  /** The kernel the record belongs to, or null for a Cloud-scoped resource. */
  readonly kernel: string | null
  readonly resource: string
  readonly params: string
  readonly data: unknown
  readonly revision: string | null
  readonly fetchedAt: number
  readonly confirmedAt: number
  readonly schema: number
}

export type RecordAddress = Pick<StoredRecord, "principal" | "kernel" | "resource" | "params">

export type StoredWrite =
  | { readonly kind: "put"; readonly record: StoredRecord }
  | { readonly kind: "delete"; readonly address: RecordAddress }

/** What another tab of the same browser profile did to the shared records. */
export type ExternalChange =
  | { readonly kind: "records"; readonly addresses: readonly RecordAddress[] }
  /** Every record not of `keep` is gone (`keep` null: every record is). */
  | { readonly kind: "purged"; readonly keep: string | null }

export interface ResourcePersistence {
  /** Every record of one principal. */
  readAll(principal: string): Promise<readonly StoredRecord[]>
  read(address: RecordAddress): Promise<StoredRecord | undefined>
  write(batch: readonly StoredWrite[]): Promise<void>
  /** Deletes every record not of `principal` (null: all of them). */
  deleteExcept(principal: string | null): Promise<void>
  /** Other tabs' changes; this tab's own writes are not reported back. */
  onExternalChange(listener: (change: ExternalChange) => void): () => void
}
