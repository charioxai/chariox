// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { readRecordField, readStringField } from "../platform/kernel-response.js"

type PublicationUrlField = "display_url" | "tunnel_url" | "public_url" | "local_url"

export type WorkflowPublicationAccessSource = {
  readonly enabled?: boolean | null
  readonly status?: string | null
  readonly open_url?: string | null
  readonly viewer_url?: string | null
  readonly display_url?: string | null
  readonly tunnel_url?: string | null
  readonly public_url?: string | null
  readonly local_url?: string | null
  readonly deployment?: Readonly<Record<string, unknown>> | string | null
  readonly runtime?: { readonly reachable?: boolean | null; readonly error?: string | null } | null
  readonly runtime_last_error?: string | null
}

export type WorkflowPublicationStatusTone = "warning" | "ready" | "working" | "error" | "idle"

export function isLoopbackHost(hostname: string): boolean {
  return hostname === "localhost" || hostname === "127.0.0.1" || hostname === "::1" || hostname === "[::1]"
}

export function publicationRuntimeError(publication: WorkflowPublicationAccessSource): string {
  const lastError = publication.runtime_last_error?.trim()
  if (lastError) return lastError
  if (publication.runtime?.reachable === false) return publication.runtime.error?.trim() || ""
  return ""
}

/** One plain sentence explaining why a workflow trigger failed to start, with no file path, command, or env var. */
export function plainPublicationRuntimeError(raw: unknown): string {
  const text = (raw instanceof Error ? raw.message : typeof raw === "string" ? raw : "").trim()
  if (!text) return ""
  const lower = text.toLowerCase()
  if (lower.includes("chariox-cli") || lower.includes("missing the workflow trigger server")) {
    return "This machine is missing the workflow trigger server; update or reinstall Chariox and try again."
  }
  if (lower.includes("node.js 22")) {
    return "Node.js 22 or newer is needed to start this trigger; install Node.js on this machine and try again."
  }
  if (lower.includes("address already in use") || lower.includes("eaddrinuse") || lower.includes("is already in use")) {
    return "That port is already in use; stop the other service or pick another port and try again."
  }
  if (lower.includes("no free") && lower.includes("port")) {
    return "No free local trigger port is available; stop another trigger and try again."
  }
  if (lower.includes("did not become ready") || lower.includes("did not listen")) {
    return "The trigger server did not become ready in time; try Start again."
  }
  if (
    /[`\\]|\/(?:usr|opt|home|root|tmp|var|etc|bin|lib|share|apps|Users)\b|\b(?:CHARIOX_[A-Z0-9_]+|pnpm|node|chariox-cli)\b/.test(text)
    || text.includes("\n")
  ) {
    return "The trigger could not start on this machine; try Start again."
  }
  return text.endsWith(".") ? text : `${text}.`
}

export function publicationStatus(publication: WorkflowPublicationAccessSource): { readonly label: string; readonly tone: WorkflowPublicationStatusTone } {
  if (publication.enabled === false) return { label: "disabled", tone: "warning" }
  const status = publication.status?.trim().toLowerCase()
  if (status === "running" || status === "ready") return { label: status, tone: "ready" }
  if (status === "starting") return { label: "starting", tone: "working" }
  if (status === "error" || status === "failed") return { label: status, tone: "error" }
  if (status === "stopped") return { label: "stopped", tone: "idle" }
  return { label: "configured", tone: "ready" }
}

export function publicationOpenUrl(publication: WorkflowPublicationAccessSource): string | null {
  const direct = publication.open_url?.trim()
  if (direct && !isLocalPublicationUrl(direct)) return direct
  return publicationRuntimeUrl(publication, ["tunnel_url", "public_url", "display_url"])
    ?? publicationDeploymentUrl(publication, ["tunnel_url", "public_url", "display_url", "url"], false)
    ?? direct
    ?? publicationRuntimeUrl(publication, ["local_url"])
    ?? publicationDeploymentUrl(publication, ["url", "local_url"])
}

export function publicationViewerUrl(publication: WorkflowPublicationAccessSource): string | null {
  const direct = publication.viewer_url?.trim()
  if (direct && !isLocalPublicationUrl(direct)) return direct
  return publicationRuntimeUrl(publication, ["tunnel_url", "display_url", "public_url"])
    ?? publicationDeploymentUrl(publication, ["viewer_url", "tunnel_url", "display_url", "public_url", "url"], false)
    ?? direct
    ?? publicationRuntimeUrl(publication, ["local_url"])
    ?? publicationDeploymentUrl(publication, ["viewer_url", "url", "local_url"])
    ?? publicationOpenUrl(publication)
}

export type WorkflowPublicationRuntimeOutcome = {
  readonly status: string
  readonly message: string | null
  readonly url: string | null
}

// The kernel answers a start/stop/restart/inspect with what it did and where the trigger listens.
export function workflowPublicationRuntimeOutcome(response: unknown, action: string): WorkflowPublicationRuntimeOutcome {
  const controlled = readRecordField(response, "WorkflowPublicationRuntimeControlled")
  return {
    status: readStringField(controlled, "status")?.trim() || `${action} requested`,
    message: readStringField(controlled, "message")?.trim() || null,
    url: readStringField(controlled, "viewer_url")?.trim() || readStringField(controlled, "open_url")?.trim() || readStringField(controlled, "local_url")?.trim() || null,
  }
}

function publicationRuntimeUrl(publication: WorkflowPublicationAccessSource, fields: readonly PublicationUrlField[]): string | null {
  for (const field of fields) {
    const value = publication[field]
    if (typeof value === "string" && value.trim()) return value.trim()
  }
  return null
}

function publicationDeploymentUrl(publication: WorkflowPublicationAccessSource, fields: readonly string[], allowLocal = true): string | null {
  if (!publication.deployment || typeof publication.deployment !== "object") return null
  for (const field of fields) {
    const value = publication.deployment[field]
    if (typeof value === "string" && value.trim() && (allowLocal || !isLocalPublicationUrl(value))) return value.trim()
  }
  return null
}

function isLocalPublicationUrl(value: string): boolean {
  try {
    const url = new URL(value)
    return url.protocol === "http:" && isLoopbackHost(url.hostname)
  } catch {
    return false
  }
}
