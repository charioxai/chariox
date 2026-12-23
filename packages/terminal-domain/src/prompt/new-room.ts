// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelLink } from "../platform/kernel-link.js"
import { record, records, text } from "../room/room-state.js"

export interface RoomSetupProject {
  readonly id: string
  readonly name: string
  readonly workspaces: readonly string[]
}
export interface RoomSetup {
  readonly projects: readonly RoomSetupProject[]
  readonly workspace: string
  readonly worktree: string
}
export interface RoomWorktrees { readonly list: readonly RoomWorktree[]; readonly empty: boolean }
export interface RoomWorktree { readonly path: string; readonly branch: string }

export async function readRoomSetup(link: KernelLink): Promise<RoomSetup> {
  const reply = await link.send<Record<string, unknown>>({ GetRoomListSnapshot: null })
  const snapshot = record(record(reply.RoomListSnapshot)?.snapshot)
  if (!snapshot) throw new Error("The machine did not return Room setup. Reopen New Room to try again.")
  const target = record(snapshot.launch_target)
  const setup = {
    workspace: text(target?.workspace_id), worktree: text(target?.worktree_id),
    projects: records(snapshot.projects).filter(project => project.status !== "archived").flatMap(project => {
      const workspaces = [...new Set([text(project.workspace_id), ...(Array.isArray(project.workspace_ids) ? project.workspace_ids.filter((id): id is string => typeof id === "string") : [])].filter(Boolean))]
      return text(project.id) && workspaces.length ? [{ id: text(project.id), name: text(project.name) || text(project.id), workspaces }] : []
    }),
  }
  if (!setup.workspace && setup.projects.length === 0) throw new Error("This machine has no workspace ready for a new Room. Set up a workspace, then reopen New Room.")
  return setup
}

/** The name the kernel will give a Room created now in this workspace when the person names none. */
export async function suggestRoomName(link: KernelLink, workspace: string): Promise<string> {
  const reply = await link.send<Record<string, unknown>>({ SuggestSessionAlias: { workspace_id: workspace } })
  const alias = text(record(reply.SessionAliasSuggested)?.alias)
  if (!alias) throw new Error("The machine did not suggest a Room name.")
  return alias
}

export async function listRoomWorktrees(link: KernelLink, workspace: string): Promise<RoomWorktrees> {
  const reply = await link.send<Record<string, unknown>>({ ListWorkspaceWorktrees: { workspace_id: workspace } })
  const result = record(reply.WorkspaceWorktreesListed)
  if (!Array.isArray(result?.worktrees) || typeof result.workspace_empty !== "boolean") throw new Error("The machine did not return worktrees.")
  const list = result.worktrees.map(value => {
    const worktree = record(value), path = text(worktree?.path)
    if (!path) throw new Error("The machine returned an invalid worktree.")
    return { path, branch: text(worktree?.branch) }
  })
  return { list, empty: result.workspace_empty }
}
