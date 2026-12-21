// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The words the Environment window shows for what the kernel reports.
import type { OutlineKernel } from "../navigator/outline.js"
import { projectEnvironmentMinimumProtocolVersion, type EnvironmentEntryRef, type EnvironmentOperationView, type EnvironmentSecretPresence, type SetupState } from "./project-environment.js"

/** The kernels a Project's Environment can be read from: connected, new enough, and holding the Project. */
export function environmentKernels(kernels: readonly OutlineKernel[], projectId: string): readonly OutlineKernel[] {
  const result: OutlineKernel[] = []
  for (let i = 0; i < kernels.length; i++) {
    const kernel = kernels[i]!
    if (kernel.connectivity.state !== "connected" || (kernel.connectivity.protocol ?? 0) < projectEnvironmentMinimumProtocolVersion) continue
    for (let j = 0; j < kernel.projects.length; j++) {
      if (kernel.projects[j]!.id === projectId) {
        result.push(kernel)
        break
      }
    }
  }
  return result
}

const minute = 60_000, hour = 60 * minute, day = 24 * hour

/** "just now", "12 min ago", "3 h ago", "2 d ago". */
export function elapsedAgo(timestampMs: number, now: number): string {
  const elapsed = Math.max(0, now - timestampMs)
  if (elapsed < minute) return "just now"
  if (elapsed < hour) return `${Math.floor(elapsed / minute)} min ago`
  if (elapsed < day) return `${Math.floor(elapsed / hour)} h ago`
  return `${Math.floor(elapsed / day)} d ago`
}

export function setupStateText(state: SetupState, now: number): string {
  switch (state.state) {
    case "notRun": return "Setup not run"
    case "running": return "Running"
    case "ok": return `Setup ran ${elapsedAgo(state.endedAtMs, now)}`
    case "failed": return `Setup failed ${elapsedAgo(state.endedAtMs, now)}`
    case "cancelled": return `Setup cancelled ${elapsedAgo(state.endedAtMs, now)}`
  }
}

export const secretPresenceText: Readonly<Record<EnvironmentSecretPresence, string>> = { present: "In Vault", missing: "Missing here", locked: "Vault locked" }

const fileSizeUnits = ["KB", "MB", "GB"] as const

/** "310 B", "1.2 KB", "2.8 MB". */
export function fileSizeText(bytes: number): string {
  if (bytes < 1000) return `${bytes} B`
  let value = bytes / 1000, unit = 0
  while (value >= 999.95 && unit < fileSizeUnits.length - 1) { value /= 1000; unit++ }
  return `${value.toFixed(1)} ${fileSizeUnits[unit]}`
}

/**
 * "Updating from Owner's Mac · 2 of 4" while an Import runs, otherwise null. The kernel names its source once it has reached it;
 * until then the name the person chose it by stands in.
 */
export function updatingText(transfer: EnvironmentOperationView | null, chosenName: string | null = null): string | null {
  if (transfer?.kind !== "import" || transfer.state !== "running") return null
  let finished = 0
  for (let i = 0; i < transfer.entries.length; i++) {
    const state = transfer.entries[i]!.state
    if (state === "imported" || state === "failed") finished++
  }
  const source = transfer.sourceLabel ?? chosenName ?? "another machine"
  return transfer.entries.length === 0 ? `Updating from ${source}` : `Updating from ${source} · ${finished} of ${transfer.entries.length}`
}

/**
 * What a row says about the last Import: where it is coming from, where it came from, or why it did not arrive.
 * Null when the Import did not touch this row or was stopped before reaching it; `problem` rows take the warning colour like "Missing here".
 */
export function importRowText(transfer: EnvironmentOperationView | null, entry: EnvironmentEntryRef, chosenName: string | null = null): { readonly text: string; readonly problem: boolean } | null {
  if (transfer?.kind !== "import") return null
  let row: EnvironmentOperationView["entries"][number] | undefined
  for (let i = 0; i < transfer.entries.length; i++) {
    const candidate = transfer.entries[i]!
    if (candidate.kind === entry.kind && candidate.name === entry.name) {
      row = candidate
      break
    }
  }
  if (!row) return null
  const source = transfer.sourceLabel ?? chosenName ?? "another machine"
  switch (row.state) {
    // An operation that ended leaves unfinished rows as they were; they are still missing, not importing.
    case "pending": case "importing":
      if (transfer.state === "running") return { text: `Importing from ${source}`, problem: false }
      return transfer.state === "failed" ? { text: transfer.reason ?? "Import failed", problem: true } : null
    case "imported": return { text: `Imported from ${source}`, problem: false }
    case "failed": return { text: row.reason ?? "Import failed", problem: true }
  }
}

/** What a failed Import that never reached its rows says in the toolbar: the Update could not be done, and why. */
export function importFailureText(transfer: EnvironmentOperationView | null): string | null {
  return transfer?.kind === "import" && transfer.state === "failed" && transfer.entries.length === 0 ? transfer.reason ?? "Update failed" : null
}
