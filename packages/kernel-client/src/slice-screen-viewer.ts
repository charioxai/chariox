import type { RoomEnvironmentSliceBinding } from "./kernel-types.js"

export type ScopedSliceViewerTarget = {
  sessionId: string
  agentId: string
  sliceId: string
}

function hasControlChar(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (code <= 0x1f || code === 0x7f) return true
  }
  return false
}

function assertValidTargetSegment(value: unknown, label: string): string {
  if (typeof value !== "string" || value.trim().length === 0 || value.includes(":") || hasControlChar(value)) {
    throw new Error(`Invalid hosted Cloud view ${label}`)
  }
  return value
}

export function buildHostedCloudViewUrl(apiUrl: string, target: ScopedSliceViewerTarget): string {
  if (typeof apiUrl !== "string" || apiUrl.trim().length === 0) {
    throw new Error("Invalid hosted Cloud API URL")
  }
  const url = new URL("/view", apiUrl)
  if ((url.protocol !== "http:" && url.protocol !== "https:") || url.username !== "" || url.password !== "") {
    throw new Error("Hosted Cloud view URL must use http or https without credentials")
  }
  const sessionId = assertValidTargetSegment(target?.sessionId, "sessionId")
  const agentId = assertValidTargetSegment(target?.agentId, "agentId")
  const sliceId = assertValidTargetSegment(target?.sliceId, "sliceId")
  url.searchParams.set("view_target", `${sessionId}:${agentId}:${sliceId}`)
  return url.toString()
}

export function scopedSliceViewerTarget(options: {
  sessionId?: string | null
  attachmentId?: string | null
  agentId?: string | null
  sliceId: string
  binding: RoomEnvironmentSliceBinding | null
}): { target: ScopedSliceViewerTarget; error: null } | { target: null; error: string } {
  if (!options.sessionId || !options.attachmentId || !options.agentId) {
    return { target: null, error: "Selkies slice screen requires an active Room session, attachment, and focused agent" }
  }
  if (typeof options.sliceId !== "string" || options.sliceId.trim().length === 0) {
    return { target: null, error: "Selkies slice screen requires a slice id" }
  }
  if (!options.binding) {
    return { target: null, error: "Room Environment has no bound slice to view" }
  }
  if (options.binding.session_id !== options.sessionId) {
    return { target: null, error: "Room Environment slice binding belongs to a different session" }
  }
  if (options.binding.slice_id !== options.sliceId) {
    return { target: null, error: `Room Environment is bound to slice ${options.binding.slice_id}, not ${options.sliceId}` }
  }
  return {
    target: { sessionId: options.sessionId, agentId: options.agentId, sliceId: options.sliceId },
    error: null,
  }
}
