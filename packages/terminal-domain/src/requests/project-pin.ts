// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Pinning a Project is the kernel's: the client asks and waits for the kernel's own confirmation.

/** The request that pins or unpins a Project and the reply variant that confirms it. */
export function projectPinRequest(projectId: string, pinned: boolean): { readonly request: Record<string, unknown>; readonly confirmation: string; readonly field: string } {
  return { request: { SetProjectPinned: { project_id: projectId, pinned } }, confirmation: "ProjectPinned", field: "project" }
}
