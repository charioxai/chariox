// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Where the client keeps the files the person document refers to (local 1031, "Person assets"): bytes by sha256, one set per signed-in
// person, shared by every tab of the browser profile. Only the browser adapter touches IndexedDB; the domain sees this port.

export interface PersonAssetStore {
  read(principal: string, sha256: string): Promise<Uint8Array<ArrayBuffer> | undefined>
  /** Keeps a file under its sha256; the caller has checked that the bytes hash to it. */
  write(principal: string, sha256: string, bytes: Uint8Array<ArrayBuffer>): Promise<void>
  delete(principal: string, sha256: string): Promise<void>
  /** Deletes the files of everyone but `principal` (or everyone when `principal` is null at sign-out). */
  deleteExcept(principal: string | null): Promise<void>
}

/** Files for this page only, for a browser without IndexedDB and for tests. */
export function memoryPersonAssetStore(): PersonAssetStore {
  const files = new Map<string, Map<string, Uint8Array<ArrayBuffer>>>()
  return {
    read: async (principal, sha256) => files.get(principal)?.get(sha256),
    write: async (principal, sha256, bytes) => {
      const own = files.get(principal) ?? new Map<string, Uint8Array<ArrayBuffer>>()
      own.set(sha256, bytes)
      files.set(principal, own)
    },
    delete: async (principal, sha256) => { files.get(principal)?.delete(sha256) },
    deleteExcept: async principal => { for (const owner of [...files.keys()]) if (owner !== principal) files.delete(owner) },
  }
}
