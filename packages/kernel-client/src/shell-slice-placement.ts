import { basename } from "node:path"

import type { ShellContext } from "./shell-core.js"
import {
  createSliceRequest,
  listSlicesRequest,
  startSliceRequest,
} from "./ipc-slice-requests.js"
import type { SliceRecord } from "./kernel-types.js"

type ShellKernelClient = {
  send: (request: Record<string, unknown>) => Promise<Record<string, unknown>>
}

export type ShellSlicePlacementDeps = {
  client: ShellKernelClient
}

export function shellSliceCreatesPlacement(sliceRef: string | undefined): boolean {
  return sliceRef === "new" || sliceRef === "new:headless" || sliceRef === "new:headed"
}

export async function resolveShellSliceRef(
  sliceSelection: string | undefined,
  context: Pick<ShellContext, "workspace" | "worktree">,
  worktree: string,
  deps: ShellSlicePlacementDeps,
  displayMode: "headless" | "headed" = "headless",
  workerKernelRef?: string | null,
): Promise<string | undefined> {
  if (!sliceSelection || sliceSelection === "off") {
    return undefined
  }
  if (!shellSliceCreatesPlacement(sliceSelection)) {
    const slice = await resolveExistingShellSlice(sliceSelection, context, worktree, deps)
    if (slice.status !== "running") {
      await deps.client.send(startSliceRequest(slice.id))
    }
    return slice.id
  }
  const created = await deps.client.send(createSliceRequest({
    name: defaultShellSliceName(worktree),
    displayMode: sliceSelection === "new:headed" ? "headed" : sliceSelection === "new:headless" ? "headless" : displayMode,
    workspaceId: context.workspace,
    worktreeId: worktree,
    workspaceMount: worktree,
    workerKernelRef: workerKernelRef ?? null,
  }))
  const slice = expectSliceRecord(expectVariant<Record<string, unknown>>(created, "SliceCreated"), "SliceCreated")
  const started = await deps.client.send(startSliceRequest(slice.id))
  return expectSliceRecord(expectVariant<Record<string, unknown>>(started, "SliceStarted"), "SliceStarted").id
}

async function resolveExistingShellSlice(
  sliceRef: string,
  context: Pick<ShellContext, "workspace">,
  worktree: string,
  deps: ShellSlicePlacementDeps,
): Promise<SliceRecord> {
  const response = await deps.client.send(listSlicesRequest())
  const listed = expectVariant<Record<string, unknown>>(response, "SlicesListed")
  const slices = Object.hasOwn(listed, "slices") && Array.isArray(listed.slices)
    ? listed.slices as SliceRecord[]
    : null
  if (!slices) {
    throw new Error("expected SlicesListed response")
  }
  const slice = slices.find((candidate) => candidate && typeof candidate === "object" && (candidate.id === sliceRef || candidate.name === sliceRef))
  if (!slice || typeof slice.id !== "string" || slice.id.length === 0) {
    throw new Error(`slice ${sliceRef} is not available for this kernel`)
  }
  if (slice.workspace_id !== context.workspace) {
    throw new Error(`slice ${sliceRef} is scoped to workspace ${slice.workspace_id ?? "unknown"}, not ${context.workspace}`)
  }
  const sliceWorktree = slice.worktree_id || slice.workspace_mount || ""
  if (sliceWorktree !== worktree) {
    throw new Error(`slice ${sliceRef} is scoped to worktree ${sliceWorktree || "unknown"}, not ${worktree}`)
  }
  return slice
}

function defaultShellSliceName(worktreePath: string): string {
  const leaf = basename(worktreePath) || "workspace"
  const suffix = Date.now().toString(36).slice(-5)
  return `${leaf}-slice-${suffix}`.replace(/[^a-zA-Z0-9_.-]/g, "-")
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function expectSliceRecord(payload: Record<string, unknown>, key: string): SliceRecord {
  const slice = Object.hasOwn(payload, "slice") ? payload.slice : undefined
  if (!isPlainRecord(slice) || typeof slice.id !== "string" || slice.id.length === 0) {
    throw new Error(`expected ${key} response`)
  }
  return slice as unknown as SliceRecord
}

function expectVariant<T>(response: Record<string, unknown>, key: string): T {
  if (!isPlainRecord(response) || !Object.hasOwn(response, key)) {
    throw new Error(`expected ${key} response`)
  }
  const value = response[key]
  if (!isPlainRecord(value)) {
    throw new Error(`expected ${key} response`)
  }
  return value as T
}
