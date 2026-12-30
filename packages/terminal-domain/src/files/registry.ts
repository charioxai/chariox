// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { Navigator } from "../navigator/navigator.js"
import { filesFolderSyncsResource } from "../data/files-resources.js"
import { createStore, type Store } from "../store.js"
import { announcesUnlock, type KernelId, type KernelRequest } from "../platform/kernel-link.js"
import type { ClipboardItem, FileConflict, FilesClipboard, FilesRegistryApi, FileTransfer, PasteClash } from "./api.js"
import { KernelFilesModel, type FilesModelOptions } from "./kernel-files.js"
import { FileChanges } from "./file-changes.js"
import { joinPath } from "./requests.js"

const lostStates: readonly string[] = ["offline", "unreachable", "access-expired", "needs-update"]

/** One files model per machine, kept for as long as the window is open, and what the machines' Files windows share: the clipboard and the transfers. */
export class FilesRegistry implements FilesRegistryApi {
  readonly clipboard: Store<FilesClipboard | null> = createStore<FilesClipboard | null>(null)
  private readonly models = new Map<KernelId, KernelFilesModel>()
  private readonly changes = new Map<KernelId, FileChanges>()
  private readonly waiting = new Set<() => void>()
  private readonly resourceWatches: (() => void)[] = []

  constructor(private readonly source: Pick<Navigator, "kernels" | "requestKernel"> & Partial<Pick<Navigator, "openFileWatchLink" | "onMissedEvents" | "watchKernelResource">>, private readonly options: FilesModelOptions = {}) {}

  forKernel(kernelId: KernelId): KernelFilesModel {
    const known = this.models.get(kernelId)
    if (known) return known
    const watch = this.options.watch ?? ((path: string, changed: () => void) => {
      let feed = this.changes.get(kernelId)
      if (!feed) {
        if (!this.source.openFileWatchLink) throw Error("The navigator has no Files event link.")
        const open = this.source.openFileWatchLink
        const created = feed = new FileChanges(() => open(kernelId), this.options.visible ? { visible: this.options.visible } : undefined)
        // The kernel ended this watch when the device locked, and the dedicated link does not hear of the unlock.
        const stop = this.source.onMissedEvents?.(kernelId, event => { if (announcesUnlock(event)) created.renew() })
        if (stop) this.resourceWatches.push(stop)
        this.changes.set(kernelId, feed)
      }
      return feed.watch(path, changed)
    })
    const ownChange = (kernels: readonly KernelId[]): { readonly flush: () => void; readonly end: () => void } => {
      const started = new Map<KernelId, () => void>()
      for (const id of kernels) {
        const feed = this.changes.get(id)
        if (feed && !started.has(id)) started.set(id, feed.beginOwnChange())
      }
      return {
        flush: () => {
          for (const id of kernels) this.changes.get(id)?.flushPending()
        },
        end: () => {
          for (const end of started.values()) end()
          for (const id of kernels) {
            if (!started.has(id)) this.changes.get(id)?.beginOwnChange()()
          }
        },
      }
    }
    const model = new KernelFilesModel(kernelId, async request => { await this.reached(kernelId); return this.source.requestKernel(kernelId, request as KernelRequest) }, { ...this.options, watch, ownChange, away: () => this.awayReason(kernelId) })
    if (this.source.watchKernelResource) {
      this.resourceWatches.push(this.source.watchKernelResource(kernelId, filesFolderSyncsResource, undefined, {}, syncs => model.showFolderSyncs(syncs)))
    }
    this.models.set(kernelId, model)
    return model
  }

  /** Why the machine certainly cannot be reached, in words for the person; null while it answers or is still being reached. */
  private awayReason(kernelId: KernelId): string | null {
    const kernel = this.source.kernels.get().byId[kernelId]
    return kernel && lostStates.includes(kernel.connectivity.state) ? `${kernel.name} cannot be reached right now. Try again when it is back.` : null
  }

  /** Resolves once the machine answers (at once for one that does). A read waits for a machine that is being reached or is away, and goes out when it is back. */
  private reached(kernelId: KernelId): Promise<void> {
    const connected = () => { const kernel = this.source.kernels.get().byId[kernelId]; return !kernel || kernel.connectivity.state === "connected" }
    if (connected()) return Promise.resolve()
    return new Promise(resolve => {
      const stop = () => { unsubscribe(); this.waiting.delete(stop) }
      const unsubscribe = this.source.kernels.subscribe(() => { if (connected()) { stop(); resolve() } })
      this.waiting.add(stop)
    })
  }

  copy(items: readonly ClipboardItem[]): void {
    this.clipboard.update(() => items.length ? { mode: "copy", items: [...items] } : null)
  }

  cut(items: readonly ClipboardItem[]): void {
    this.clipboard.update(() => items.length ? { mode: "cut", items: [...items] } : null)
  }

  clearClipboard(): void {
    this.clipboard.update(() => null)
  }

  async clashes(kernelId: KernelId, folder: string, items: readonly ClipboardItem[]): Promise<readonly PasteClash[]> {
    const listing = await this.forKernel(kernelId).refresh(folder)
    const taken = new Map(listing.entries.map(entry => [entry.name, entry.path]))
    return items.flatMap(item => { const existing = taken.get(item.name); return existing === undefined ? [] : [{ item, existing }] })
  }

  async paste(kernelId: KernelId, folder: string, clipboard: FilesClipboard, options: { readonly conflict: FileConflict; readonly perItem?: ReadonlyMap<string, FileConflict> }): Promise<readonly FileTransfer[]> {
    if (!clipboard) throw Error("There is nothing to paste. Copy or cut a file or folder first.")
    const files = this.forKernel(kernelId)
    const move = clipboard.mode === "cut"
    const base = files.cached(folder)?.path ?? folder
    // A clipboard replaced while this paste waited belongs to the next paste.
    const consumed = move && this.clipboard.get() === clipboard
    if (consumed) this.clearClipboard()
    const started: FileTransfer[] = []
    try {
      for (const item of clipboard.items) {
        started.push(await files.startTransfer({ sourceKernel: item.kernelId, sourcePath: item.path, folder, conflict: options.perItem?.get(joinPath(base, item.name)) ?? options.conflict, move }))
      }
    } catch (error) {
      if (consumed && !this.clipboard.get()) this.clipboard.update(() => ({ mode: "cut", items: clipboard.items.slice(started.length) }))
      throw error
    }
    return started
  }

  close(): void {
    for (const stop of [...this.waiting]) stop()
    for (const stop of this.resourceWatches.splice(0)) stop()
    for (const model of this.models.values()) model.close()
    this.models.clear()
    for (const feed of this.changes.values()) feed.close()
    this.changes.clear()
  }
}
