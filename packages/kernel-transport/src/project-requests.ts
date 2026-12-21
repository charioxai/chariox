// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { ProjectSelection } from "./runtime-types.js"

export function listProjectsRequest(includeArchived = false) {
  return { ListProjects: { include_archived: includeArchived } }
}

export function renameProjectRequest(projectId: string, name: string) {
  return { RenameProject: { project_id: projectId, name: name.trim() } }
}

export function archiveProjectRequest(projectId: string) {
  return { ArchiveProject: { project_id: projectId } }
}

export function deleteProjectRequest(projectId: string) {
  return { DeleteProject: { project_id: projectId } }
}

export function restoreProjectRequest(projectId: string) {
  return { RestoreProject: { project_id: projectId } }
}

export function projectSelectionPayload(selection: ProjectSelection): ProjectSelection | null {
  return selection.kind === "default" ? null : selection
}

export function setProjectPinnedRequest(projectId: string, pinned: boolean) {
  return { SetProjectPinned: { project_id: projectId, pinned } }
}
