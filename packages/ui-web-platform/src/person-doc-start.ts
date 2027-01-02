// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person-doc client of a browser page, loaded after the first render (the engine, the copy's store and the carrier are not on the
// first load): the signed-in person's copy in IndexedDB, synced with every kernel the page links to, each merged document handed to the
// look host. What the first load already holds (the data layer's resource, the database it opened, the registry and the built-in themes)
// is handed in rather than imported, so this chunk shares no module with the first load. An agent's preview on one of the kernels is
// painted over the document's look until it ends (person-doc-preview.ts). The person's files are kept in a database of their own, opened
// here (indexeddb-person-asset-store.ts); the client's `assets` is what the editor calls.
import { readPersonDocSynced } from "@chariox/kernel-client/person-doc"
import type { DataStore, KernelId, PersonDocRecord, ResolvedPersonDoc, Resource } from "@chariox/terminal-domain"
import type { PersonDocKernels } from "@chariox/terminal-domain/dist/person-doc/person-doc-carrier.js"
import { startPersonDocClient, type PersonDocClient } from "@chariox/terminal-domain/dist/person-doc/person-doc-client.js"
import { newPersonDocCopy, personDocSynced, resolvedPersonDoc } from "@chariox/terminal-domain/dist/person-doc/person-doc-copy.js"
import { memoryPersonAssetStore, type PersonAssetStore } from "@chariox/terminal-domain/dist/platform/person-asset-store.js"
import { memoryPersonDocPersistence, type PersonDocPersistence } from "@chariox/terminal-domain/dist/platform/person-doc-persistence.js"

import { indexedDbPersonAssetStore } from "./indexeddb-person-asset-store.js"
import { indexedDbPersonDocPersistence } from "./indexeddb-person-doc-persistence.js"
import type { PersonDocDatabase } from "./indexeddb-resource-persistence.js"
import type { PersonLook } from "@chariox/terminal-os-model"
import { lookOfDocument, lookWithPreview, type LookKit } from "@chariox/terminal-os-model/dist/person-look-document.js"

import { personDocPreviews } from "./person-doc-preview.js"

export { navigatorPersonDocKernels } from "@chariox/terminal-domain/dist/person-doc/navigator-person-doc-kernels.js"

/** A replica id made once per copy: random, so it names no device. */
const replica = () => Array.from(crypto.getRandomValues(new Uint8Array(8)), byte => byte.toString(16).padStart(2, "0")).join("")

/** Derives the initial confirmed PersonLook directly from an early `SyncPersonDoc(0, [])` reply on a brand-new browser. */
export function lookFromSyncedReply(reply: unknown, kernelId: KernelId, lookKit: LookKit): PersonLook | null {
  try {
    const raw = (reply as { readonly PersonDocSynced?: unknown } | null)?.PersonDocSynced
    if (!raw) return null
    const synced = readPersonDocSynced(raw)
    const merged = personDocSynced(newPersonDocCopy("early", "0000000000000000"), kernelId, 0, synced, Date.now()).copy
    return lookOfDocument(resolvedPersonDoc(merged), lookKit)
  } catch {
    return null
  }
}

export function startPersonDoc(options: {
  /** The page's live kernel links (`navigatorPersonDocKernels`). */
  readonly kernels: PersonDocKernels
  readonly data: DataStore
  /** `personDocResource`: the record Settings reads. */
  readonly resource: Resource<PersonDocRecord, undefined>
  /** `lookKit`: the registry and built-in themes the look of a document is made from. */
  readonly lookKit: LookKit
  /** The look of the document as it is now; `noLook` says that the document holds nothing about it. */
  readonly show: (look: PersonLook, noLook: boolean) => void
  /** The look with an agent's preview over it, or null when the preview ended. */
  readonly preview: (look: PersonLook | null) => void
  /**
   * Where the copy is kept: the data layer's database when the browser has IndexedDB (the files then in their own database), else (or in a
   * test) stores of its own.
   */
  readonly store: { readonly database: PersonDocDatabase } | { readonly persistence: PersonDocPersistence; readonly assets?: PersonAssetStore } | null
}): PersonDocClient {
  let document: ResolvedPersonDoc | null = null
  const paintPreview = () => {
    const tokens = previews.current()
    options.preview(tokens && document ? lookWithPreview(document, tokens, options.lookKit) : null)
  }
  const previews = personDocPreviews({ changed: paintPreview })
  const { store } = options
  return startPersonDocClient({
    data: options.data,
    resource: options.resource,
    persistence: store === null ? memoryPersonDocPersistence() : "persistence" in store ? store.persistence : indexedDbPersonDocPersistence(store.database),
    assets: store === null ? memoryPersonAssetStore() : "persistence" in store ? store.assets ?? memoryPersonAssetStore() : indexedDbPersonAssetStore(),
    objectUrls: { create: blob => URL.createObjectURL(blob), revoke: url => URL.revokeObjectURL(url) },
    kernels: options.kernels,
    replica,
    onResolved: (resolved, noLook) => {
      document = resolved
      options.show(lookOfDocument(resolved, options.lookKit), noLook)
      // The document changed under a preview: the preview stays painted over the new look.
      if (previews.current()) paintPreview()
    },
    onPreview: previews.heard,
  })
}
