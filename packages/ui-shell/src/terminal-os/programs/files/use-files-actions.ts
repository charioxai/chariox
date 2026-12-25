// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState } from "react"
import { FileMissing, plainFailureText, plainKernelFailure, type ClipboardItem, type FileConflict, type FileEntry, type FileInfo, type FilesClipboard, type FilesRegistryApi, type KernelFiles, type KernelId, type Store, type TrashedFile, type TrashResult } from "@chariox/terminal-domain"
import { reportUiError } from "../../ui-error.js"

import type { DropMode } from "./files-drag.js"
import { runDeviceTransfer, type DeviceTransfer } from "./files-device-transfers.js"
import { nameOf, parentOf } from "./files-paths.js"
import { fromHome, typedPath } from "./files-typed-path.js"
import { saveBlob } from "./save-blob.js"

const message = (error: unknown) => { reportUiError("files.action", error); return plainFailureText(error, "That did not work. Try again.") }

/** Why some of several items stayed. The machine's sentence names its item; where a plain sentence takes its place, the item's name goes before it. */
export const refusalsOf = (failed: TrashResult["failed"], between: string): string => failed.map(({ path, message }) => {
  const words = plainKernelFailure(message)
  return words === message ? message : `${nameOf(path)}: ${words}`
}).join(between)

const undoWindowMs = 15_000

/** What a move to the Trash took, and the machine it took it from: Undo goes back there, whichever machine the window shows later. */
export interface TrashedBatch {
  readonly files: KernelFiles
  readonly kernelId: KernelId
  readonly items: readonly TrashedFile[]
}

/** Names waiting for an answer to Replace / Keep both / Skip, one at a time unless the person answers for all. */
export interface Asking {
  readonly names: readonly { readonly key: string; readonly name: string }[]
  readonly index: number
  readonly answers: ReadonlyMap<string, FileConflict>
  /** One answer for each name that was asked about; a name that was not asked about (it is new) has none. */
  readonly finish: (answers: ReadonlyMap<string, FileConflict>) => void
}

const listingIndexCache = new WeakMap<readonly FileEntry[], Map<string, FileEntry>>()
function entryByPath(entries: readonly FileEntry[] | undefined, path: string): FileEntry | undefined {
  if (!entries?.length) return undefined
  let index = listingIndexCache.get(entries)
  if (!index) {
    index = new Map()
    for (const candidate of entries) if (!index.has(candidate.path)) index.set(candidate.path, candidate)
    listingIndexCache.set(entries, index)
  }
  return index.get(path)
}

/** Copy, cut, paste, upload and download of one machine's window. What is asked of the kernel is the registry's and the model's; this keeps the person's side of it. */
export function useFilesActions(registry: FilesRegistryApi, files: KernelFiles, kernelId: KernelId, device: Store<readonly DeviceTransfer[]>) {
  const [notice, setNotice] = useState<string | null>(null)
  const [asking, setAsking] = useState<Asking | null>(null)
  const [trashed, setTrashed] = useState<TrashedBatch | null>(null)
  const fail = (error: unknown) => setNotice(message(error))
  // "Moved to Trash" stays long enough to be undone, then goes.
  useEffect(() => {
    if (!trashed) return
    const timer = setTimeout(() => setTrashed(null), undoWindowMs)
    return () => clearTimeout(timer)
  }, [trashed])

  const itemsOf = (paths: readonly string[]): ClipboardItem[] => paths.flatMap(path => {
    const entry = entryByPath(files.cached(parentOf(path))?.entries, path)
    return entry?.kind === "other" ? [] : [{ kernelId, path, name: nameOf(path), kind: entry?.kind === "directory" ? "directory" as const : "file" as const }]
  })
  const ask = (names: Asking["names"], finish: Asking["finish"]) => setAsking({ names, index: 0, answers: new Map(), finish })

  const bring = async (clipboard: FilesClipboard, folder: string) => {
    setNotice(null)
    const start = (conflict: FileConflict, perItem?: ReadonlyMap<string, FileConflict>) => registry.paste(kernelId, folder, clipboard, perItem ? { conflict, perItem } : { conflict }).then(() => undefined, fail)
    try {
      const clashes = await registry.clashes(kernelId, folder, clipboard.items)
      if (clashes.length === 0) await start("fail")
      else ask(clashes.map(clash => ({ key: clash.existing, name: clash.item.name })), answers => { void start("fail", answers) })
    } catch (error) { fail(error) }
  }

  return {
    notice,
    /** What the last move to the Trash took, while it can still be undone. */
    trashed,
    /** Moves the paths to the machine's Trash; `gone` is told which of them moved, so the window lets go of them. */
    trash: async (paths: readonly string[], gone: (moved: readonly string[]) => void) => {
      if (paths.length === 0) return
      setNotice(null)
      setTrashed(null)
      try {
        const result = await files.trash(paths)
        setTrashed({ files, kernelId, items: result.trashed })
        gone(result.trashed.map(item => item.path))
        if (result.failed.length) setNotice(refusalsOf(result.failed, " "))
      } catch (error) { fail(error) }
    },
    /** Puts back what Undo still holds, on the machine it was moved from. What came back is let go; what did not stays, with the reason, so the person can try again. */
    undoTrash: async () => {
      const batch = trashed
      if (!batch) return
      setNotice(null)
      try {
        const result = await batch.files.restore(batch.items)
        const left = batch.items.filter(item => !result.restored.includes(item.path))
        // A newer move to the Trash may have replaced this batch while the restore ran: only this batch's own record changes.
        setTrashed(current => current !== batch ? current : left.length > 0 ? { ...batch, items: left } : null)
        if (result.failed.length) setNotice(refusalsOf(result.failed, "\n"))
      } catch (error) { fail(error) }
    },
    /** What is at a path the person typed, from `folder`; null, with the reason in the notice, when there is nothing to go to.
     *  Also null once `current` says the person closed the field meanwhile: a late answer then says and does nothing. */
    reach: async (typed: string, folder: string, current: () => boolean): Promise<FileInfo | null> => {
      setNotice(null)
      let path = typed
      try {
        path = typedPath(typed, folder, fromHome(typed) ? await files.home() : "")
        const info = await files.stat(path)
        return current() ? info : null
      } catch (error) {
        if (!current()) return null
        if (error instanceof FileMissing) setNotice(`There is no file or folder at ${path}.`)
        else fail(error)
        return null
      }
    },
    dismiss: () => setNotice(null),
    asking,
    cancelAsking: () => setAsking(null),
    answer: (choice: Exclude<FileConflict, "fail">, all: boolean) => {
      if (!asking) return
      // "Apply to all" covers the names still waiting for an answer, which are the names that clash and no others.
      const answers = new Map(asking.answers)
      for (const { key } of all ? asking.names.slice(asking.index) : [asking.names[asking.index]!]) answers.set(key, choice)
      if (all || asking.index + 1 >= asking.names.length) { setAsking(null); asking.finish(answers) }
      else setAsking({ ...asking, index: asking.index + 1, answers })
    },
    copy: (items: readonly ClipboardItem[]) => { if (items.length) { setNotice(null); registry.copy(items) } },
    cut: (items: readonly ClipboardItem[]) => { if (items.length) { setNotice(null); registry.cut(items) } },
    items: itemsOf,
    paste: async (folder: string) => { const clipboard = registry.clipboard.get(); if (clipboard) await bring(clipboard, folder) },
    /** What is dragged into `folder` goes as a paste of its own, so the person's clipboard stays as it was. */
    drop: (items: readonly ClipboardItem[], mode: DropMode, folder: string) => bring({ mode: mode === "move" ? "cut" : "copy", items }, folder),
    upload: (list: readonly File[], folder: string) => {
      setNotice(null)
      const taken = new Set(files.cached(folder)?.entries.map(entry => entry.name))
      const run = async (answers: ReadonlyMap<string, FileConflict>) => {
        for (const file of list) {
          const conflict = answers.get(file.name) ?? "fail"
          if (conflict === "skip") continue
          await runDeviceTransfer(device, { direction: "upload", name: file.name, kernelId, total: file.size }, async (signal, progress) => { await files.upload(file, folder, { conflict, signal, progress }) })
        }
      }
      const clashing = list.filter(file => taken.has(file.name))
      if (clashing.length === 0) void run(new Map())
      else ask(clashing.map(file => ({ key: file.name, name: file.name })), answers => { void run(answers) })
    },
    download: (path: string, name = nameOf(path)) => runDeviceTransfer(device, { direction: "download", name, kernelId, total: 0 }, async (signal, progress) => {
      const { size } = await files.stat(path)
      saveBlob(await files.download(path, size, { signal, progress }), name)
    }),
  }
}
