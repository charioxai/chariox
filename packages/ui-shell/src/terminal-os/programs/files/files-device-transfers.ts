// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Uploads from, and downloads to, this device. They are not kernel jobs, so the registry does not list them; each Files window
// keeps the ones it started, and each has its own abort. The window that owns the Files view holds the store, not the view: a
// transfer goes on, and ends in its row, while another view of the tile is on the screen.
import { useState } from "react"
import { createStore, plainFailureText, type KernelId, type Store, type TransferProgress } from "@chariox/terminal-domain"
import { reportUiError } from "../../ui-error.js"

export interface DeviceTransfer {
  readonly id: string
  readonly direction: "upload" | "download"
  readonly name: string
  readonly kernelId: KernelId
  readonly state: "running" | "done" | "failed" | "canceled"
  readonly done: number
  readonly total: number
  readonly error: string | null
  readonly startedMs: number
}

/** The uploads and downloads of one Files window; the window calls this once and hands the store to its view. */
export const useDeviceTransfers = (): Store<readonly DeviceTransfer[]> => useState(() => createStore<readonly DeviceTransfer[]>([]))[0]

const aborts = new Map<string, AbortController>()
let counter = 0

export function abortDeviceTransfer(id: string): void { aborts.get(id)?.abort() }

/** Runs one transfer and keeps its row current; the row ends as done, failed with the kernel's words, or canceled. */
export async function runDeviceTransfer(store: Store<readonly DeviceTransfer[]>, start: Pick<DeviceTransfer, "direction" | "name" | "kernelId" | "total">, run: (signal: AbortSignal, progress: (read: TransferProgress) => void) => Promise<void>): Promise<void> {
  const id = `device-${++counter}`
  const controller = new AbortController()
  aborts.set(id, controller)
  const change = (patch: Partial<DeviceTransfer>) => store.update(rows => rows.map(row => row.id === id ? { ...row, ...patch } : row))
  store.update(rows => [{ ...start, id, state: "running", done: 0, error: null, startedMs: Date.now() }, ...rows])
  let settled = false
  try {
    await run(controller.signal, ({ done, total }) => {
      if (settled || controller.signal.aborted) return
      const safeDone = Number.isFinite(done) && done >= 0 ? done : 0
      const safeTotal = Number.isFinite(total) && total >= 0 ? total : 0
      change({ done: safeDone, total: safeTotal })
    })
    settled = true
    if (controller.signal.aborted) change({ state: "canceled" })
    else change({ state: "done", done: store.get().find(row => row.id === id)?.total ?? 0 })
  } catch (error) {
    settled = true
    if (controller.signal.aborted) change({ state: "canceled" })
    else { reportUiError("files.transfer", error); change({ state: "failed", error: plainFailureText(error, "The transfer did not finish. Try again.") }) }
  } finally { aborts.delete(id) }
}
