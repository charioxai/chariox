// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-registered per-installation owner-approved kernel folder grants resource (FILES-FOLDER-01).
import { mergeById } from "./merge.js"
import { defineResource, installationParams } from "./resource.js"

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const text = (value: unknown): string | null => typeof value === "string" && value.length > 0 ? value : null

export type AppFolderAccessMode = "read_only" | "read_write"
export type AppFolderGrantStatus = "active" | "revoking" | "revoked"

export interface AppFolderGrant {
  readonly grantId: string
  readonly label: string
  readonly displayPath: string
  readonly accessMode: AppFolderAccessMode
  readonly status: AppFolderGrantStatus
  readonly grantedAtMs: number
  readonly pinnedIdentityValid: boolean
}

export interface AppFolderGrantRequest {
  readonly operationId: string
  readonly reason: string
  readonly requestedMode: AppFolderAccessMode
  readonly requestedAtMs: number
}

export interface AppFolderGrantsState {
  readonly grants: readonly AppFolderGrant[]
  readonly pendingRequests: readonly AppFolderGrantRequest[]
}

const isFolderMode = (v: unknown): v is AppFolderAccessMode => v === "read_only" || v === "read_write"

/** Redacts raw absolute host paths (POSIX `/...` or Windows `C:\...`) to their leaf folder name so raw host paths are never persisted. */
function safeFolderDisplayLabel(raw: string | null): string | null {
  const s = raw?.trim()
  if (!s) return null
  if (!s.startsWith("/") && !/^[A-Za-z]:[\\/]/.test(s)) return s
  const leaf = s.replaceAll("\\", "/").replace(/\/+$/, "").split("/").filter(Boolean).at(-1)
  return leaf && leaf !== "." && leaf !== ".." ? leaf : "Folder"
}

/** Per-installation owner-approved kernel folder grants and pending `host.pick_folder` requests (FILES-FOLDER-01). */
export const appFolderGrantsResource = defineResource<AppFolderGrantsState, { readonly installationId: string }>({
  name: "app.folder_grants", scope: "kernel", params: installationParams, cache: "persist", maxBytes: 64 * 1024, schema: 1, revision: "kernel-request", feed: null,
  owners: ["app-view"],
  sanitize: value => {
    if (!isRecord(value) || !Array.isArray(value.grants)) return undefined
    const num = (a: unknown, b: unknown) => typeof a === "number" ? a : typeof b === "number" ? b : 0
    const grants = value.grants.flatMap((e): AppFolderGrant[] => {
      if (!isRecord(e)) return []
      const grantId = text(e.grantId ?? e.grant_id), accessMode = text(e.accessMode ?? e.access_mode ?? e.mode), grantedAtMs = num(e.grantedAtMs, e.granted_at_ms)
      if (!grantId || !isFolderMode(accessMode) || !Number.isFinite(grantedAtMs)) return []
      const label = safeFolderDisplayLabel(text(e.label)), displayPath = safeFolderDisplayLabel(text(e.displayPath ?? e.display_path)), st = e.status
      return [{ grantId, label: label ?? displayPath ?? grantId, displayPath: displayPath ?? label ?? grantId, accessMode, status: st === "revoking" || st === "revoked" ? st : "active", grantedAtMs, pinnedIdentityValid: e.pinnedIdentityValid !== false && e.pinned_identity_valid !== false }]
    }).slice(0, 64)
    const rawPending = value.pendingRequests ?? value.pending_requests
    const pendingRequests = Array.isArray(rawPending) ? rawPending.flatMap((e): AppFolderGrantRequest[] => {
      if (!isRecord(e)) return []
      const operationId = text(e.operationId ?? e.operation_id), requestedAtMs = num(e.requestedAtMs, e.requested_at_ms), mode = text(e.requestedMode ?? e.requested_mode ?? e.mode)
      return operationId && Number.isFinite(requestedAtMs) ? [{ operationId, reason: text(e.reason) ?? "App requested folder access.", requestedMode: isFolderMode(mode) ? mode : "read_only", requestedAtMs }] : []
    }).slice(0, 16) : []
    return { grants, pendingRequests }
  },
  merge: (previous, next) => ({
    grants: mergeById<AppFolderGrant>(g => g.grantId)(previous?.grants, next.grants),
    pendingRequests: mergeById<AppFolderGrantRequest>(r => r.operationId)(previous?.pendingRequests, next.pendingRequests),
  }),
})
