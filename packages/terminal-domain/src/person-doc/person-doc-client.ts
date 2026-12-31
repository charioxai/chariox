// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The signed-in person's copy of the person document on this client: read from the client's store, changed by local writes, by other tabs
// of the browser and by the kernels the carrier syncs with. Every change of the copy is resolved once and handed on: into the data layer's
// `person_doc` record (what Settings reads) and to `onResolved` (what the shell paints). The person's files (theme images, fonts, cursors)
// are kept beside the copy and carried with it; `assets` is how the editor adds and shows them.
import type { DataStore } from "../data/store.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { PersonAssetStore } from "../platform/person-asset-store.js"
import type { PersonDocPersistence } from "../platform/person-doc-persistence.js"
import { personAssets, type ObjectUrls, type PersonAssets } from "./person-assets.js"
import { startPersonDocCarrier, type PersonDocKernels } from "./person-doc-carrier.js"
import {
  clearPersonDocDeviceOnly,
  markPersonDocDeviceOnly,
  newPersonDocCopy,
  personDocOutgoing,
  personDocSynced,
  resolvedPersonDoc,
  storedPersonDocPaths,
  storedPersonDocThemeIds,
  writePersonDoc,
  type PersonDocCopy,
  type PersonDocValue,
  type PersonDocWrite,
  type PersonDocWriteContext,
} from "./person-doc-copy.js"
import { personLayoutWrites, type PersonLayoutChange } from "./person-doc-layout.js"
import type { Resource } from "../data/resource.js"
import type { PersonDocRecord, ResolvedPersonDoc } from "./person-doc-resource.js"
import type { PersonDocPreview } from "@chariox/kernel-client/person-doc"

export interface PersonDocClient {
  /**
   * Newest-wins writes by the person; resolves once they are in this client's copy. A function gets the document as the copy holds it at
   * the moment of the write (Reset look clears the overrides that exist then). Nobody signed in: nothing is written.
   */
  set(values: readonly PersonDocValue[] | ((document: ResolvedPersonDoc) => readonly PersonDocValue[])): Promise<void>
  /**
   * General writes by the person (newest-wins `set`, plus add-wins set `op: "add"` and `op: "remove"` with automatic tombstones);
   * resolves once persisted in this client's copy and queued for sync. Nobody signed in: nothing is written.
   */
  write(writes: readonly PersonDocWrite[] | ((document: ResolvedPersonDoc, context: PersonDocWriteContext) => readonly PersonDocWrite[])): Promise<void>
  /** A dock or agents panel choice of one device kind's section, by the person. */
  layout(change: PersonLayoutChange): Promise<void>
  /** Keeps a layout field or the dock (`layout.<kind>.<field>`, `layout.<kind>.dock`) on this client only, or shares it again; nothing is sent either way. */
  deviceOnly(path: string, on: boolean): Promise<void>
  /** Reset look: `set` of these values, and the device-only layer cleared. */
  resetLook(values: (document: ResolvedPersonDoc) => readonly PersonDocValue[]): Promise<void>
  /** The resolved document of the signed-in person's copy, or null before it is read. */
  resolved(): ResolvedPersonDoc | null
  /** Resolves once the person's saved document is read locally (when non-empty) or the first kernel sync attempt completes. */
  readonly initialSync: Promise<void>
  /** Reads a person asset's bytes (from this browser's store or a linked kernel) as a Blob; null when unavailable. */
  assetBlob(reference: { readonly sha256: string; readonly type: string }): Promise<Blob | null>
  /** The person's files: put one the person picked, show one a reference names. */
  readonly assets: PersonAssets
  close(): void
}

export function startPersonDocClient(options: {
  /** Whose copy: the data layer's principal, which also follows a sign-out or an account switch. */
  readonly data: DataStore
  /** `personDocResource`, handed in so this client's code loads apart from the data layer's registry (it is not on the web's first load). */
  readonly resource: Resource<PersonDocRecord, undefined>
  readonly persistence: PersonDocPersistence
  /** Where the person's files are kept in this browser. */
  readonly assets: PersonAssetStore
  readonly objectUrls: ObjectUrls
  readonly kernels: PersonDocKernels
  /** A new random replica id (16 lowercase hex digits) for a copy made here. */
  readonly replica: () => string
  readonly onResolved?: (document: ResolvedPersonDoc, noLook: boolean) => void
  /** An agent's appearance preview on one of the kernels, or its end (null): shown over the document, never written to it. */
  readonly onPreview?: (kernel: KernelId, preview: PersonDocPreview | null) => void
  readonly now?: () => number
  readonly schedule?: (run: () => void, delayMs: number) => () => void
  readonly report?: (message: string, error?: unknown) => void
}): PersonDocClient {
  const { data, persistence } = options
  const now = options.now ?? Date.now
  const report = options.report ?? ((message, error) => { console.debug(`[chariox:person-doc] ${message}`, error ?? "") })
  let principal: string | null = null
  let shown: { readonly copy: PersonDocCopy; readonly document: ResolvedPersonDoc } | null = null
  let initialRead: { readonly owner: string; readonly promise: Promise<PersonDocCopy | undefined> } | null = null
  let closed = false
  let initialSettled = false
  let resolveInitial!: () => void
  const initialSync = new Promise<void>(resolve => {
    resolveInitial = () => {
      if (initialSettled) return
      initialSettled = true
      resolve()
    }
  })
  let carrierSettled = false
  let resolveCarrier!: () => void
  const carrierReady = new Promise<void>(resolve => {
    resolveCarrier = () => {
      if (carrierSettled) return
      carrierSettled = true
      resolve()
    }
  })

  /** Shows a copy that is the newest one read for the person signed in now; an older read finishing late is dropped. */
  const show = (copy: PersonDocCopy | undefined) => {
    if (closed || !copy || copy.principal !== data.principal()) return
    if (shown && shown.copy.principal === copy.principal && shown.copy.sequence >= copy.sequence) return
    const document = resolvedPersonDoc(copy)
    shown = { copy, document }
    data.put(options.resource, null, undefined, { ...document, deviceOnly: Object.keys(copy.deviceOnly) }, { revision: String(copy.sequence) })
    options.onResolved?.(document, !copy.entries.some(({ entry }) => entry.path.startsWith("appearance.") || entry.path.startsWith("themes.")))
  }
  const readInitial = (owner: string): Promise<PersonDocCopy | undefined> => {
    if (initialRead?.owner === owner) return initialRead.promise
    const promise = persistence.read(owner).catch(error => {
      report("the person document copy was not read", error)
      return undefined
    })
    initialRead = { owner, promise }
    return promise
  }
  // No stored copy is an empty document, which the person has: the record Settings reads then says so (the default theme).
  const reread = (owner: string) => {
    const read = initialRead?.owner === owner ? persistence.read(owner) : readInitial(owner)
    return read.then(copy => {
      show(copy ?? newPersonDocCopy(owner, options.replica()))
      if (copy && (copy.entries.length > 0 || Object.keys(copy.deviceOnly).length > 0)) resolveInitial()
    }, error => report("the person document copy was not read", error))
  }
  const update = (owner: string, change: (copy: PersonDocCopy) => PersonDocCopy) =>
    persistence.update(owner, stored => change(stored ?? newPersonDocCopy(owner, options.replica())))

  /** The signed-in person's files; with nobody signed in there are none, and none are kept. */
  const files = {
    read: async (sha256: string) => { const owner = data.principal(); return owner === null ? undefined : options.assets.read(owner, sha256) },
    write: async (sha256: string, bytes: Uint8Array<ArrayBuffer>) => { const owner = data.principal(); if (owner !== null) await options.assets.write(owner, sha256, bytes) },
    delete: async (sha256: string) => { const owner = data.principal(); if (owner !== null) await options.assets.delete(owner, sha256) },
  }
  const carrier = startPersonDocCarrier({
    kernels: options.kernels,
    files,
    report,
    onInitialAttempt: () => { resolveInitial(); resolveCarrier() },
    ...(options.onPreview ? { onPreview: options.onPreview } : {}),
    ...(options.schedule ? { schedule: options.schedule } : {}),
    copy: {
      outgoing: async (kernel: KernelId, firstContact = false) => {
        const owner = data.principal()
        if (owner === null) return null
        // Always read this browser's stored copy before first contact so persisted deviceOnly overrides
        // and unsent local edits are never skipped or clobbered when a local kernel answers first.
        const stored = firstContact ? await readInitial(owner) : await persistence.read(owner)
        const copy = stored ?? newPersonDocCopy(owner, options.replica())
        return personDocOutgoing(copy, kernel)
      },
      synced: async (kernel, upTo, synced) => {
        const owner = data.principal()
        if (owner === null) return null
        // Paint and resolve initialSync immediately before awaiting the IndexedDB write ONLY when this browser's
        // stored copy has been read and confirmed empty (no deviceOnly overrides and no unsent local edits).
        const localBefore = await readInitial(owner)
        const localEmpty = localBefore === undefined
          && (shown === null || (shown.copy.entries.length === 0 && Object.keys(shown.copy.deviceOnly).length === 0))
        if (!initialSettled && upTo === 0 && localEmpty) {
          const quick = personDocSynced(newPersonDocCopy(owner, options.replica()), kernel, 0, synced, now()).copy
          show(quick)
          resolveInitial()
          resolveCarrier()
        }
        let kernelReset = false, received = false
        const copy = await update(owner, stored => {
          const result = personDocSynced(stored, kernel, upTo, synced, now())
          kernelReset = result.kernelReset
          received = result.copy.sequence > stored.sequence
          return result.copy
        })
        show(copy)
        const hasUnsent = personDocOutgoing(copy, kernel).entries.length > 0
        return { kernelReset, received, hasUnsent }
      },
    },
  })

  /**
   * Changes the signed-in person's copy. The change shows at once, made on the copy shown last (a dock tile lands where it was dropped in
   * the same frame), and again as stored; the carrier hears of it when the change added entries to send.
   */
  const change = async (make: (copy: PersonDocCopy) => PersonDocCopy) => {
    const owner = data.principal()
    if (owner === null) { report("nobody is signed in: the person document was not changed"); return }
    if (shown?.copy.principal === owner) show(make(shown.copy))
    let sent = false
    show(await update(owner, copy => {
      const changed = make(copy)
      sent = changed.entries.length > copy.entries.length
      return changed
    }))
    if (sent) carrier.edited()
  }

  const assets = personAssets({ principal: () => data.principal(), write: options.assets.write, bytes: carrier.assetBytes, objectUrls: options.objectUrls })

  const follow = () => {
    const next = data.principal()
    if (next === principal) return
    principal = next
    shown = null
    initialRead = null
    assets.close()
    options.assets.deleteExcept(next).catch(error => report("another person's files were not deleted from this browser", error))
    if (next === null) return
    void reread(next)
  }
  const stopData = data.subscribe(follow)
  const stopExternal = persistence.onExternalChange(owner => { if (owner === data.principal()) void reread(owner) })
  follow()

  return {
    assets,
    initialSync,
    assetBlob: async reference => {
      const settledBefore = carrierSettled
      let bytes = await carrier.assetBytes(reference.sha256)
      if (!bytes && !settledBefore) {
        await carrierReady
        bytes = await carrier.assetBytes(reference.sha256)
      }
      return bytes ? new Blob([bytes], { type: reference.type }) : null
    },
    set: values => change(copy => writePersonDoc(copy, typeof values === "function" ? values(resolvedPersonDoc(copy)) : values, now())),
    write: writes => change(copy => writePersonDoc(copy, typeof writes === "function" ? writes(resolvedPersonDoc(copy), { storedPaths: prefix => storedPersonDocPaths(copy, prefix), storedThemeIds: storedPersonDocThemeIds(copy) }) : writes, now())),
    layout: layoutChange => change(copy => writePersonDoc(copy, personLayoutWrites(resolvedPersonDoc(copy), layoutChange), now())),
    deviceOnly: (path, on) => change(copy => markPersonDocDeviceOnly(copy, path, on)),
    resetLook: values => change(copy => writePersonDoc(clearPersonDocDeviceOnly(copy), values(resolvedPersonDoc(copy)), now())),
    resolved: () => shown?.copy.principal === data.principal() ? shown.document : null,
    close() {
      closed = true
      resolveInitial()
      resolveCarrier()
      stopData(); stopExternal(); carrier.close(); assets.close()
    },
  }
}
