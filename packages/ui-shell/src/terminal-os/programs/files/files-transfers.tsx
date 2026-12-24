// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../../design-system/ActionButton.js"
import { memo } from "react"
import { plainKernelFailure, type KernelId } from "@chariox/terminal-domain"
import { finishedTransferStates, type FileTransfer, type FileTransferState } from "@chariox/terminal-domain/files"

import { ActionControl } from "../../action-control.js"
import { byteLabel } from "./files-format.js"
import { nameOf } from "./files-paths.js"
import type { DeviceTransfer } from "./files-device-transfers.js"

export interface TransferRow {
  readonly id: string
  /** The machine that owns the job; null for an upload or download of this device. */
  readonly kernelId: KernelId | null
  readonly name: string
  /** Where it goes: the machine, or this device for a download. */
  readonly target: string
  readonly state: FileTransferState
  readonly done: number
  readonly total: number
  readonly files: { readonly done: number; readonly total: number } | null
  readonly error: string | null
  readonly startedMs: number
}

const stateLabel: Record<FileTransferState, string> = { scanning: "Scanning", copying: "Copying", finishing: "Finishing", done: "Done", failed: "Failed", canceled: "Canceled" }
const finishedStates: ReadonlySet<FileTransferState> = new Set(finishedTransferStates)

/** The kernel's jobs and this device's uploads and downloads as one list, newest first. */
export function transferRows(jobs: readonly FileTransfer[], device: readonly DeviceTransfer[], machineName: (id: KernelId) => string): readonly TransferRow[] {
  const kernel = jobs.map((job): TransferRow => ({ id: job.jobId, kernelId: job.kernelId, name: nameOf(job.sourcePath), target: machineName(job.kernelId), state: job.state, done: job.bytesDone, total: job.bytesTotal, files: job.filesTotal > 1 ? { done: job.filesDone, total: job.filesTotal } : null, error: job.error && plainKernelFailure(job.error), startedMs: job.startedMs }))
  const local = device.map((transfer): TransferRow => ({ id: transfer.id, kernelId: null, name: transfer.name, target: transfer.direction === "upload" ? machineName(transfer.kernelId) : "This device", state: transfer.state === "running" ? "copying" : transfer.state, done: transfer.done, total: transfer.total, files: null, error: transfer.error, startedMs: transfer.startedMs }))
  return [...kernel, ...local].sort((a, b) => b.startedMs - a.startedMs)
}

/** What the Transfers button shows while jobs run: null when none does, else the share of the bytes of the jobs that know their size (null when none does). */
export function runningProgress(rows: readonly TransferRow[]): { readonly percent: number | null } | null {
  let running = 0
  let total = 0
  let done = 0
  for (const row of rows) {
    if (finishedStates.has(row.state)) continue
    running += 1
    if (row.total > 0) {
      total += row.total
      done += row.done
    }
  }
  if (running === 0) return null
  return { percent: total > 0 ? Math.min(100, Math.floor(done * 100 / total)) : null }
}

const percentOf = (row: TransferRow) => row.total > 0 ? `${Math.min(100, Math.floor(row.done * 100 / row.total))}%` : null

export const FilesTransferList = memo(function FilesTransferList({ rows, cancel }: { readonly rows: readonly TransferRow[]; readonly cancel: (row: TransferRow) => void }) {
  return <div className="files-transfers" data-files-transfers>
    {rows.map(row => {
      const finished = finishedStates.has(row.state)
      const percent = finished ? null : percentOf(row)
      return <div key={row.id} className="files-transfer" data-files-transfer={row.id} data-files-transfer-state={row.state}>
        <div className="files-transfer-line"><span className="files-name" data-tooltip={`${row.name} → ${row.target}`} data-tooltip-overflow="">{row.name} → {row.target}</span><span className="files-transfer-state">{stateLabel[row.state]}{percent === null ? null : <> <span data-files-transfer-percent>{percent}</span></>}</span>{finished ? null : <ActionControl action="files.transfers"><ActionButton kind="secondary" compact data-files-transfer-cancel aria-label={`Cancel ${row.name}`} onClick={() => cancel(row)}>Cancel</ActionButton></ActionControl>}</div>
        {finished ? null : <><progress value={row.done} max={Math.max(row.total, 1)} aria-label={`Progress of ${row.name}`} /><div className="files-transfer-detail"><span>{byteLabel(row.done)} of {byteLabel(row.total)}</span>{row.files ? <span>{row.files.done}/{row.files.total} files</span> : null}</div></>}
        {row.error ? <p className="files-refusal" role="alert">{row.error}</p> : null}
      </div>
    })}
  </div>
})
