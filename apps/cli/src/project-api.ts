import type { RuntimeProject } from "@chariox/kernel-client"

import type { LocalIpcClient } from "./ipc.js"
import {
  archiveProjectRequest,
  deleteProjectRequest,
  listProjectsRequest,
  renameProjectRequest,
  restoreProjectRequest,
  updateProjectWorkspacesRequest,
} from "./ipc-requests.js"
import { expectVariant } from "./ipc-response.js"

type ProjectMutationResult = {
  project: RuntimeProject
  sessions: Array<{ id: string; alias?: string | null }>
}

function requireNonBlank(value: string, label: string): void {
  if (!value.trim()) throw new Error(`${label} must not be empty`)
}

function ownObject(record: Record<string, unknown>, key: string, message: string): Record<string, unknown> {
  if (!Object.hasOwn(record, key)) throw new Error(message)
  const value = record[key]
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(message)
  return value as Record<string, unknown>
}

export async function listProjects(
  client: LocalIpcClient,
  includeArchived = true,
): Promise<RuntimeProject[]> {
  const response = await client.send<Record<string, unknown>>(listProjectsRequest(includeArchived))
  const envelope = expectVariant<Record<string, unknown>>(response, "ProjectsListed")
  if (!Object.hasOwn(envelope, "projects") || !Array.isArray(envelope.projects)) {
    throw new Error("The kernel returned an unexpected project list.")
  }
  return envelope.projects as RuntimeProject[]
}

export async function renameProject(
  client: LocalIpcClient,
  projectId: string,
  name: string,
): Promise<RuntimeProject> {
  requireNonBlank(projectId, "project ID")
  requireNonBlank(name, "project name")
  const response = await client.send<Record<string, unknown>>(renameProjectRequest(projectId, name))
  const envelope = expectVariant<Record<string, unknown>>(response, "ProjectRenamed")
  return ownObject(envelope, "project", "The kernel returned an unexpected renamed project.") as unknown as RuntimeProject
}

export async function updateProjectWorkspaces(
  client: LocalIpcClient,
  projectId: string,
  workspaceIds: string[],
): Promise<RuntimeProject> {
  requireNonBlank(projectId, "project ID")
  const response = await client.send<Record<string, unknown>>(
    updateProjectWorkspacesRequest(projectId, workspaceIds),
  )
  const envelope = expectVariant<Record<string, unknown>>(response, "ProjectWorkspacesUpdated")
  return ownObject(envelope, "project", "The kernel returned an unexpected updated project.") as unknown as RuntimeProject
}

export async function archiveProject(
  client: LocalIpcClient,
  projectId: string,
): Promise<ProjectMutationResult> {
  requireNonBlank(projectId, "project ID")
  const response = await client.send<Record<string, unknown>>(archiveProjectRequest(projectId))
  const envelope = expectVariant<Record<string, unknown>>(response, "ProjectArchived")
  const project = ownObject(envelope, "project", "The kernel returned an unexpected archived project.") as unknown as RuntimeProject
  const sessions = Object.hasOwn(envelope, "sessions") && Array.isArray(envelope.sessions)
    ? (envelope.sessions as ProjectMutationResult["sessions"])
    : undefined
  if (!sessions) throw new Error("The kernel returned an unexpected archived project sessions list.")
  return { project, sessions }
}

export async function deleteProject(
  client: LocalIpcClient,
  projectId: string,
): Promise<ProjectMutationResult> {
  requireNonBlank(projectId, "project ID")
  const response = await client.send<Record<string, unknown>>(deleteProjectRequest(projectId))
  const envelope = expectVariant<Record<string, unknown>>(response, "ProjectDeleted")
  const project = ownObject(envelope, "project", "The kernel returned an unexpected deleted project.") as unknown as RuntimeProject
  const sessions = Object.hasOwn(envelope, "sessions") && Array.isArray(envelope.sessions)
    ? (envelope.sessions as ProjectMutationResult["sessions"])
    : undefined
  if (!sessions) throw new Error("The kernel returned an unexpected deleted project sessions list.")
  return { project, sessions }
}

export async function restoreProject(
  client: LocalIpcClient,
  projectId: string,
): Promise<RuntimeProject> {
  requireNonBlank(projectId, "project ID")
  const response = await client.send<Record<string, unknown>>(restoreProjectRequest(projectId))
  const envelope = expectVariant<Record<string, unknown>>(response, "ProjectRestored")
  return ownObject(envelope, "project", "The kernel returned an unexpected restored project.") as unknown as RuntimeProject
}
