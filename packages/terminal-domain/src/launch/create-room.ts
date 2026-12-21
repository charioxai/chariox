// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The ordinary kernel launch sequence, shared by every New Room entry point.
import type { KernelLink } from "../platform/kernel-link.js"
import { record, text } from "../room/room-state.js"
import type { NewRoomOptions } from "./new-room-form.js"
import { prepareRoomSlice } from "./new-room-slices.js"
import type { Collaboration } from "../control-plane/control-plane.js"
import { inviteRoomCollaborators } from "./new-room-collaborations.js"
import { kernelSupportsServiceTier } from "@chariox/kernel-transport/agent-configuration"

/** Preparation succeeded, so correcting a refused Room need not create another slice or worktree. */
export class PreparedRoomCreationError extends Error {
  constructor(readonly prepared: NewRoomOptions, cause: unknown) {
    super(cause instanceof Error ? cause.message : String(cause), { cause })
  }
}

export async function createRoom(link: KernelLink, options: NewRoomOptions, progress?: (message: string | null) => void, collaboration?: Collaboration) {
  const issues: string[] = []
  let workspaceId = options.workspaceId
  if (options.workspaceDirectory !== undefined) {
    progress?.("Creating directory…")
    workspaceId = await createWorkspaceDirectory(link, options.workspaceDirectory)
    progress?.(null)
  }
  const startsIn = (path: string) => options.workspaceDirectory !== undefined && path === options.workspaceId ? workspaceId : path
  // A new worktree is the kernel's first setup step of the Room: the Room starts in the checkout it is made from.
  const worktreeId = startsIn(options.worktree.kind === "existing" ? options.worktree.path : options.worktree.from)
  const sliceRef = await prepareRoomSlice(link, options.slice, workspaceId, worktreeId, progress)
  const project = options.project.kind === "default" ? {} : { project_selection: options.project.kind === "new" ? { kind: "new" } : options.project }
  const setup = options.worktree.kind === "create" || options.initGit || options.publish
    ? { setup: { git_init: options.initGit === true, new_worktree: options.worktree.kind === "create", publish: options.publish === true } } : {}
  const prepared: NewRoomOptions = { ...options, workspaceId, workspaceDirectory: undefined, worktree: options.worktree.kind === "create" ? { kind: "create", from: worktreeId } : { kind: "existing", path: worktreeId }, slice: sliceRef ? { kind: "existing", id: sliceRef } : undefined }
  let created: ReturnType<typeof record>, agent: ReturnType<typeof record>
  try {
    const linkStatus = link.status()
    const supportsTier = kernelSupportsServiceTier(linkStatus.state === "ready" ? linkStatus.protocol : null)
    const explicitServiceTier = !options.followsKernelDefault ? options.serviceTier?.trim() || "" : ""
    if (explicitServiceTier && !supportsTier) {
      throw new Error("This machine needs an update before creating a Room with a speed tier.")
    }
    const reply = await link.send<Record<string, unknown>>({ CreateSession: {
      workspace_id: workspaceId, worktree_id: worktreeId, alias: options.alias.trim() || null,
      // The kernel stores an explicit selection as its default provider, model and effort, so a Room that follows the default sends none.
      ...(options.followsKernelDefault ? {} : { agent_defaults: { provider: options.provider, model: options.model, effort: options.effort, ...(explicitServiceTier ? { service_tier: explicitServiceTier } : {}), account_profile: options.accountProfile, execution_mode: options.mode, permission_level: options.permission } }),
      ...project, ...setup, ...(sliceRef ? { slice_ref: sliceRef } : {}),
    } })
    const value = record(reply.SessionCreated)
    created = record(value?.session); agent = record(value?.agent)
    if (!text(created?.id) || !text(agent?.id)) throw new Error("The machine did not confirm a new Room. Refresh the Navigator before trying again.")
  } catch (error) { throw new PreparedRoomCreationError(prepared, error) }
  if (options.project.kind === "new") {
    try {
      const projectId = text(created?.project_id)
      if (!projectId) throw new Error("The machine did not name the new Project. Open the Room's Project from the Sidebar to name it.")
      const renamed = record(record((await link.send<Record<string, unknown>>({ RenameProject: { project_id: projectId, name: options.project.name } })).ProjectRenamed)?.project)
      if (renamed?.id !== projectId || renamed.name !== options.project.name) throw new Error("The machine did not confirm the Project's name. Rename it from the Sidebar.")
    } catch (error) {
      issues.push(`Room created; Project naming failed: ${error instanceof Error ? error.message : String(error)}`)
    }
  }
  const agentName = options.agentName?.trim()
  if (agentName && agentName !== text(agent?.id)) {
    try {
      const named = record(record((await link.send<Record<string, unknown>>({ AliasAgent: { session_id: text(created?.id), agent_id: text(agent?.id), alias: agentName } })).AgentAliased)?.agent)
      if (text(named?.alias) !== agentName) throw new Error("The machine did not confirm the agent's name. Rename it from the Room.")
    } catch (error) {
      issues.push(`Room created; agent naming failed: ${error instanceof Error ? error.message : String(error)}`)
    }
  }
  issues.push(...await inviteRoomCollaborators(link, text(created?.id), text(created?.alias) || text(created?.id), options.collaborators ?? [], collaboration))
  return { created: created!, agent: agent!, issues, options: prepared }
}

/** Asks the kernel to create a workspace directory and returns the directory it made. */
export async function createWorkspaceDirectory(link: KernelLink, path: string): Promise<string> {
  const directory = text(record((await link.send<Record<string, unknown>>({ CreateWorkspaceDirectory: { path } })).WorkspaceDirectoryCreated)?.directory)
  if (!directory) throw new Error("The machine did not confirm the workspace directory. Check its path before retrying.")
  return directory
}

/** Asks the kernel for a new worktree of the workspace and returns its path, as the classic dialog does for "Create new worktree". */
export async function createWorkspaceWorktree(link: KernelLink, workspaceId: string): Promise<string> {
  const reply = await link.send<Record<string, unknown>>({ CreateWorkspaceWorktree: { workspace_id: workspaceId, path: null, branch: null, base_ref: null } })
  const path = text(record(record(reply.WorkspaceWorktreeCreated)?.worktree)?.path)
  if (!path) throw new Error("The machine did not create the worktree. Choose another worktree or try again.")
  return path
}
