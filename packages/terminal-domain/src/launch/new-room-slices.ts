// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Slice selection and readiness use the kernel's ordinary slice protocol.
import type { KernelLink } from "../platform/kernel-link.js"
import { record, text } from "../room/room-state.js"
import type { NewRoomSlice, SliceChoice } from "./new-room-form.js"

const sliceNameUnsafePattern = /[^a-zA-Z0-9_.-]/g

function lastPathSegment(path: string): string {
  let end = path.length
  while (end > 0 && path.charCodeAt(end - 1) === 47) end -= 1
  if (end === 0) return "workspace"
  const slash = path.lastIndexOf("/", end - 1)
  return path.slice(slash + 1, end) || "workspace"
}

function readSlice(value: unknown): NewRoomSlice {
  const slice = record(value)
  const id = text(slice?.id)
  const status = text(slice?.status)
  if (!id || !status) throw new Error("The machine did not return a valid slice. Reopen Slice and try again.")
  return {
    id,
    name: text(slice?.name) || id,
    status,
    workspaceId: text(slice?.workspace_id) || null,
    worktreeId: text(slice?.worktree_id) || text(slice?.workspace_mount) || null,
  }
}

export function readRoomSlices(reply: unknown): readonly NewRoomSlice[] {
  const listed = record(record(reply)?.SlicesListed)
  if (!Array.isArray(listed?.slices)) throw new Error("The machine did not return its slices. Reopen Slice and try again.")
  const raw = listed.slices
  const out = new Array<NewRoomSlice>(raw.length)
  for (let i = 0; i < raw.length; i += 1) out[i] = readSlice(raw[i])
  return out
}

export async function prepareRoomSlice(link: KernelLink, selection: SliceChoice | undefined, workspaceId: string, worktreeId: string, progress?: (message: string | null) => void): Promise<string | null> {
  if (!selection) return null
  progress?.("Starting slice…")
  let slice: NewRoomSlice
  if (selection.kind === "new") {
    const leaf = lastPathSegment(worktreeId)
    const reply = await link.send<Record<string, unknown>>({ CreateSlice: {
      name: `${leaf}-slice-${Date.now().toString(36)}-${++sequence}`.replace(sliceNameUnsafePattern, "-"), backend: "local_docker", os: "linux", display_mode: selection.display,
      workspace_id: workspaceId, worktree_id: worktreeId, workspace_mount: worktreeId, provider_auth: [],
    } })
    slice = readSlice(record(reply.SliceCreated)?.slice)
  } else {
    const slices = readRoomSlices(await link.send({ ListSlices: null }))
    let selected: NewRoomSlice | undefined
    for (let i = 0; i < slices.length; i += 1) {
      if (slices[i]!.id === selection.id) { selected = slices[i]; break }
    }
    if (!selected) throw new Error("The selected slice no longer exists. Choose another slice.")
    slice = selected
  }
  const scoped = (slice: NewRoomSlice) => {
    if (slice.workspaceId !== workspaceId || slice.worktreeId !== worktreeId) throw new Error(`Slice ${slice.name} belongs to a different workspace or worktree. Choose another slice.`)
  }
  scoped(slice)
  if (slice.status !== "running") {
    const reply = await link.send<Record<string, unknown>>({ StartSlice: { slice_ref: slice.id } })
    const started = readSlice(record(reply.SliceStarted)?.slice)
    if (started.id !== slice.id || started.status !== "running") throw new Error("The machine did not confirm that the selected slice is running. Check it before retrying.")
    scoped(started)
  }
  progress?.(null)
  return slice.id
}
let sequence = 0
