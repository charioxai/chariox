// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person's files as the editor uses them (local 1031, "Person assets"): `put` checks a file against the kernel's limits, names it by
// its sha256 and keeps it in this browser's store, and `url` shows the file a reference names. A file moves to the kernels once the document
// refers to it (person-asset-carrier.ts); nothing is uploaded here.
import { PERSON_ASSET_MAX_BYTES, isPersonAssetReference, type PersonAssetReference } from "@chariox/kernel-client/person-doc"

import { personAssetSha256 } from "./person-asset-moves.js"
import { sniffPersonAssetBytes } from "./person-asset-sniff.js"

export type PersonAssetPut =
  | { readonly ok: true; readonly reference: PersonAssetReference }
  | { readonly ok: false; readonly reason: "too-large" | "empty" | "type" | "signed-out"; readonly message: string }

export interface PersonAssets {
  /** Keeps a file the person picked; `type` is its media type (`image/…` or `font/…`), the file's own by default. */
  put(file: Blob, type?: string): Promise<PersonAssetPut>
  /** An object URL of the file `reference` names, from this browser or read from a linked kernel of the person; null when none has it. */
  url(reference: PersonAssetReference): Promise<string | null>
  /** Revokes the URLs handed out: they show nothing after this. */
  close(): void
}

/** How a page makes a URL of bytes: `URL.createObjectURL` and `URL.revokeObjectURL` in a browser. */
export interface ObjectUrls {
  create(blob: Blob): string
  revoke(url: string): void
}

const MiB = 1024 * 1024

export function personAssets(options: {
  /** Who the files belong to: the signed-in person, or null. */
  readonly principal: () => string | null
  readonly write: (principal: string, sha256: string, bytes: Uint8Array<ArrayBuffer>) => Promise<void>
  /** The file from this browser's store, or read from one of the person's linked kernels into it. */
  readonly bytes: (sha256: string) => Promise<Uint8Array<ArrayBuffer> | null>
  readonly objectUrls: ObjectUrls
}): PersonAssets {
  /** One URL per file and person; a sign-in of someone else starts over. */
  let urls = new Map<string, Promise<string | null>>()
  let urlsOf: string | null = null
  /** The URLs handed out and not revoked yet. */
  const made = new Set<string>()
  const revokeAll = () => {
    for (const url of made) options.objectUrls.revoke(url)
    made.clear()
    urls = new Map()
  }
  return {
    async put(file, type = file.type) {
      const principal = options.principal()
      if (principal === null) return { ok: false, reason: "signed-out", message: "Sign in to add files to your look." }
      if (file.size === 0) return { ok: false, reason: "empty", message: "The file is empty." }
      if (file.size > PERSON_ASSET_MAX_BYTES) {
        return { ok: false, reason: "too-large", message: `The file has ${file.size} bytes; a file may have at most ${PERSON_ASSET_MAX_BYTES / MiB} MiB.` }
      }
      const bytes = new Uint8Array(await file.arrayBuffer())
      if (bytes.length === 0) return { ok: false, reason: "empty", message: "The file is empty." }
      if (bytes.length > PERSON_ASSET_MAX_BYTES) {
        return { ok: false, reason: "too-large", message: `The file has ${bytes.length} bytes; a file may have at most ${PERSON_ASSET_MAX_BYTES / MiB} MiB.` }
      }
      const sniffed = sniffPersonAssetBytes(bytes, type)
      if (!sniffed.ok) return { ok: false, reason: "type", message: sniffed.message }
      if (!isPersonAssetReference({ sha256: "0".repeat(64), size: bytes.length, type: sniffed.type })) {
        return { ok: false, reason: "type", message: `A look holds images and fonts, not ${sniffed.type}.` }
      }
      const reference: PersonAssetReference = { sha256: await personAssetSha256(bytes), size: bytes.length, type: sniffed.type }
      await options.write(principal, reference.sha256, bytes)
      return { ok: true, reference }
    },
    url(reference) {
      const principal = options.principal()
      if (principal !== urlsOf) { revokeAll(); urlsOf = principal }
      const known = urls.get(reference.sha256)
      if (known) return known
      const of = urls
      const next = options.bytes(reference.sha256).then(bytes => {
        // Nothing to show now: a later call tries again (a kernel holding it may have linked since).
        if (bytes === null) { of.delete(reference.sha256); return null }
        const url = options.objectUrls.create(new Blob([bytes], { type: reference.type }))
        // Revoked while it was read (closed, or someone else signed in): it is not handed out.
        if (urls !== of) { options.objectUrls.revoke(url); return null }
        made.add(url)
        return url
      })
      urls.set(reference.sha256, next)
      return next
    },
    close: revokeAll,
  }
}
