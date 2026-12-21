// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What a person last picked for a New Room: the choices (provider, account, model, placement) and the machine they were made on. Kept per person in client
// storage so people sharing a browser never see each other's picks. The machine a New Room starts on is the selected machine (`selected-machine.ts`), never
// this record. What the kernels offer (providers, models, worktrees) is the data layer's `launch.catalog`.
import type { ClientStorage, ClientStorageKey } from "../platform/client-storage.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { NewRoomOptions, NewRoomPicks } from "./new-room-form.js"

export interface RememberedPicks {
  /** The machine the picks were made on: paths, accounts and placement mean something only there. */
  readonly on: KernelId | null
  readonly picks?: NewRoomPicks
}

export const noRememberedPicks: RememberedPicks = { on: null }
export const newRoomPicksStoragePrefix = "chariox.os.v1.new-room-picks."

const record = (value: unknown): Record<string, unknown> | null => typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null
const text = (value: unknown): string | null => typeof value === "string" && value !== "" ? value : null

const pickStringKeys = ["project", "projectName", "workspace", "provider", "account", "model", "variant", "serviceTier", "worktree", "slice"] as const

function readPicks(value: unknown): NewRoomPicks | undefined {
  const picks = record(value)
  if (!picks) return undefined
  const out: Record<string, unknown> = {}
  for (let i = 0; i < pickStringKeys.length; i += 1) {
    const key = pickStringKeys[i]!
    const item = picks[key]
    if (typeof item === "string") out[key] = item
  }
  if (picks.mode === "build" || picks.mode === "plan") out.mode = picks.mode
  if (picks.permission === "yolo" || picks.permission === "required") out.permission = picks.permission
  return out as NewRoomPicks
}

const picksKey = (principal: string): ClientStorageKey<RememberedPicks> => ({
  name: newRoomPicksStoragePrefix + principal,
  serialize: value => JSON.stringify(value),
  parse: stored => {
    try {
      const value = JSON.parse(stored) as { on?: unknown; picks?: unknown }
      return { on: text(value.on) as KernelId | null, picks: readPicks(value.picks) }
    } catch {
      return undefined
    }
  },
})

export const readNewRoomPicks = (storage: ClientStorage, principal: string): RememberedPicks => storage.read(picksKey(principal)) ?? noRememberedPicks

/** A failed save only costs the next page a slower first frame, so it is not worth a message. */
export const saveNewRoomPicks = (storage: ClientStorage, principal: string, picks: RememberedPicks) => { storage.write(picksKey(principal), picks) }

/** Remember requested placement, never the worktree or slice prepared for just this Room. Collaborators are chosen afresh. */
export function rememberCreatedRoom(storage: ClientStorage, principal: string, kernel: KernelId, options: NewRoomOptions, projectId?: string, directory?: string) {
  saveNewRoomPicks(storage, principal, { on: kernel, picks: {
    provider: options.provider, account: options.accountProfile, model: options.model, variant: options.effort,
    ...(options.serviceTier ? { serviceTier: options.serviceTier } : {}),
    mode: options.mode, permission: options.permission,
    project: options.project.kind === "existing" ? `existing:${options.project.project_id}` : options.project.kind === "new" && projectId ? `existing:${projectId}` : "default",
    workspace: directory ?? options.workspaceDirectory ?? options.workspaceId,
    worktree: options.worktree.kind === "existing" ? `existing:${options.worktree.path}` : "create-new-worktree",
    slice: options.slice?.kind === "existing" ? `existing:${options.slice.id}` : options.slice?.kind === "new" ? `new-${options.slice.display}` : "off",
  } })
}

const promptPickKeys = ["provider", "account", "model", "variant", "serviceTier", "mode", "permission"] as const

/**
 * The agent settings picked in the Prompt bar's line stay for the next page right away, not only once a Room is created with
 * them. They are saved with the machine the line is on: when that is another machine than the one the picks were made on, the
 * Project, workspace, worktree and slice of the earlier one are dropped. On the same machine what the line does not set is left as the last Room remembered it.
 */
export function rememberPromptPicks(storage: ClientStorage, principal: string, kernel: KernelId, picks: NewRoomPicks) {
  const previous = readNewRoomPicks(storage, principal)
  if (previous.on === kernel && previous.picks !== undefined) {
    let same = true
    for (let i = 0; i < promptPickKeys.length; i += 1) {
      const key = promptPickKeys[i]!
      if (previous.picks[key] !== picks[key]) { same = false; break }
    }
    if (same) return
  }
  const kept: Record<string, unknown> = previous.on === null || previous.on === kernel ? { ...(previous.picks ?? {}) } : {}
  for (let i = 0; i < promptPickKeys.length; i += 1) {
    const key = promptPickKeys[i]!
    if (picks[key] === undefined) delete kept[key]
    else kept[key] = picks[key]
  }
  saveNewRoomPicks(storage, principal, { on: kernel, picks: kept as NewRoomPicks })
}
