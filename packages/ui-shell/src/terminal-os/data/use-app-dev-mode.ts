// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Data-layer hook for the App Developer Mode panel (Stage 1 Plan Section 4.4).
// Reads remembered Room+installation-scoped dev state via `useOptionalResource(appDevModeResource)` and performs
// local (`BeginAppDevPush` / `GetAppDevPush`), remote chunked upload (`BeginAppPackageUpload` +
// `PutAppPackageUploadChunk` + `BeginAppInstall`/`BeginAppUpdate` with `source: "dev_push" | "register"`),
// retained operation resumption, targeted `InspectAppView`, and signed `.cxapp` Register strictly via `useAction`.
import { useCallback, useEffect, useRef } from "react"
import {
  type AppDevActionDeclaration,
  type AppDevInspectorProjection,
  type AppDevInspectorWarning,
  type AppDevModeState,
  type AppDevPendingOperation,
  type AppDevPushStatus,
  type AppDevRecentEvent,
  type AppDevRegistration,
  type AppDevSourceRevision,
  type AppDevToolDeclaration,
  type AppInstallationRecord,
  type KernelId,
  type Navigator,
  type ResourceView,
} from "@chariox/terminal-domain"
import { appDevModeResource, appInstallationsResource } from "@chariox/terminal-domain/dist/data/app-dev-mode-resource.js"

import { useAction } from "./use-action.js"
import { useOptionalDataStore } from "./data-context.js"
import { useOptionalResource } from "./use-resource.js"

const DEFAULT_UPLOAD_CHUNK_BYTES = 256 * 1024
const MAX_OPERATION_FOLLOW_STEPS = 20
const TAR_BLOCK = 512
const PACKAGE_CONTROL_ORDER = ["manifest.json", "integrity.json", "signatures/publisher.sig"] as const
const REGISTER_SIGNED_GUIDANCE = "Register requires an already-signed .cxapp release package. Sign this folder first with `chariox-app-package pack` and provide the .cxapp path."

export interface RemoteDevPackPayload {
  readonly appId: string
  readonly directory: string
  readonly digest: string
  readonly totalBytes: number
  readonly files: readonly { readonly path: string; readonly digest: string; readonly size: number; readonly bodyBase64: string }[]
  /** True only for already-signed `.cxapp` release packages (non-empty `integrity.json` & `signatures/publisher.sig`). */
  readonly signed?: boolean
  /** Pre-packed canonical USTAR archive bytes (raw or base64 from Desktop host). */
  readonly packageBytes?: Uint8Array
  readonly packageBase64?: string
}

export const defaultAppDevModeState: AppDevModeState = Object.freeze({
  enabled: false,
  mode: "local",
  directory: "",
  activeInstallationId: null,
  activeGeneration: null,
  pendingOperation: null,
  pushStatus: "idle",
  lastRequestId: null,
  buildErrors: [],
  inspector: null,
})

const isRecord = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value)

function readString(value: unknown): string | null {
  return typeof value === "string" && value.trim().length > 0 ? value.trim() : null
}

function encodeBase64(bytes: Uint8Array): string {
  if (typeof Buffer !== "undefined") return Buffer.from(bytes).toString("base64")
  let binary = ""
  const step = 0x8000
  for (let offset = 0; offset < bytes.length; offset += step) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + step))
  }
  return btoa(binary)
}

function decodeBase64(base64: string): Uint8Array {
  if (typeof Buffer !== "undefined") return new Uint8Array(Buffer.from(base64, "base64"))
  const binary = atob(base64)
  const out = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i++) out[i] = binary.charCodeAt(i)
  return out
}

const asciiEncoder = new TextEncoder()
const utf8Decoder = new TextDecoder()

function canonicalJson(value: unknown): string {
  if (value === null || typeof value !== "object") return JSON.stringify(value)
  if (Array.isArray(value)) return `[${value.map(item => canonicalJson(item)).join(",")}]`
  const record = value as Record<string, unknown>
  const keys = Object.keys(record).sort()
  return `{${keys.filter(key => record[key] !== undefined).map(key => `${JSON.stringify(key)}:${canonicalJson(record[key])}`).join(",")}}`
}

function writeTarAscii(target: Uint8Array, offset: number, value: string, maxLen: number): void {
  const bytes = asciiEncoder.encode(value)
  if (bytes.length > maxLen) throw new Error(`Archive path exceeds USTAR field limit: ${value}`)
  target.set(bytes, offset)
}

function writeTarOctal(target: Uint8Array, offset: number, length: number, value: number): void {
  const octal = value.toString(8).padStart(length - 1, "0")
  if (octal.length > length - 1) throw new Error(`USTAR octal overflow: ${value}`)
  target.set(asciiEncoder.encode(`${octal}\0`), offset)
}

function compareUtf8Paths(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0
}

function buildUstarHeader(path: string, size: number): Uint8Array {
  const header = new Uint8Array(TAR_BLOCK)
  const pathBytes = asciiEncoder.encode(path)
  if (pathBytes.length <= 100) {
    header.set(pathBytes, 0)
  } else {
    const slash = path.lastIndexOf("/", 155)
    if (slash <= 0 || path.length - slash - 1 > 100) throw new Error(`Path cannot be represented in USTAR: ${path}`)
    writeTarAscii(header, 0, path.slice(slash + 1), 100)
    writeTarAscii(header, 345, path.slice(0, slash), 155)
  }
  writeTarOctal(header, 100, 8, 0o644)
  writeTarOctal(header, 108, 8, 0)
  writeTarOctal(header, 116, 8, 0)
  writeTarOctal(header, 124, 12, size)
  writeTarOctal(header, 136, 12, 0)
  header.fill(0x20, 148, 156)
  header[156] = 0x30 // '0' regular file
  header.set(asciiEncoder.encode("ustar\0"), 257)
  header.set(asciiEncoder.encode("00"), 263)
  let checksum = 0
  for (let i = 0; i < TAR_BLOCK; i++) checksum += header[i]!
  // Match Rust `tar 0.4.46` (`Header::set_cksum`): 7 zero-padded octal digits + NUL.
  writeTarOctal(header, 148, 8, checksum)
  return header
}

function readTarCString(buf: Uint8Array, start: number, length: number): string {
  const slice = buf.subarray(start, start + length)
  const nul = slice.indexOf(0)
  return utf8Decoder.decode(nul === -1 ? slice : slice.subarray(0, nul))
}

/** Returns true iff `archive` is a valid USTAR archive with non-empty `manifest.json`, `integrity.json`, and `signatures/publisher.sig`. */
export function isSignedPackageArchive(archive: Uint8Array): boolean {
  if (archive.byteLength < TAR_BLOCK * 2 || archive.byteLength % TAR_BLOCK !== 0) return false
  const entries: { readonly path: string; readonly size: number }[] = []
  let offset = 0
  while (offset + TAR_BLOCK <= archive.byteLength && entries.length < 4) {
    const header = archive.subarray(offset, offset + TAR_BLOCK)
    if (header.every(byte => byte === 0)) break
    const magic = utf8Decoder.decode(header.subarray(257, 263))
    if (magic !== "ustar\0" && magic !== "ustar ") return false
    const name = readTarCString(header, 0, 100)
    const prefix = readTarCString(header, 345, 155)
    const fullPath = prefix ? `${prefix}/${name}` : name
    const size = Number.parseInt(readTarCString(header, 124, 12).trim(), 8)
    if (!Number.isSafeInteger(size) || size < 0) return false
    offset += TAR_BLOCK
    if (offset + size > archive.byteLength) return false
    entries.push({ path: fullPath, size })
    offset += Math.ceil(size / TAR_BLOCK) * TAR_BLOCK
  }
  return entries.length >= 3
    && entries[0]!.path === "manifest.json" && entries[0]!.size > 0
    && entries[1]!.path === "integrity.json" && entries[1]!.size > 0
    && entries[2]!.path === "signatures/publisher.sig" && entries[2]!.size > 0
}

/**
 * Encodes packed files as a canonical uncompressed USTAR tar archive matching OSS `packages/app-package/src/dev_bundle.rs`:
 *   1. `manifest.json` (canonical sorted-key JSON)
 *   2. `integrity.json` (empty unless supplied)
 *   3. `signatures/publisher.sig` (empty unless supplied)
 *   4..N. payload files with `bundle/` prefix stripped.
 */
export function encodeCanonicalUstarArchive(
  files: readonly { readonly path: string; readonly bodyBase64: string }[],
): Uint8Array {
  const byPath = new Map<string, Uint8Array>()
  for (const file of files) {
    const raw = decodeBase64(file.bodyBase64)
    if (file.path === "app.json" || file.path === "manifest.json") {
      try {
        const parsed = JSON.parse(utf8Decoder.decode(raw)) as unknown
        byPath.set("manifest.json", asciiEncoder.encode(canonicalJson(parsed)))
      } catch {
        byPath.set("manifest.json", raw)
      }
      continue
    }
    if (file.path === "integrity.json" || file.path === "signatures/publisher.sig") {
      byPath.set(file.path, raw)
      continue
    }
    const normalizedPath = file.path.startsWith("bundle/") ? file.path.slice("bundle/".length) : file.path
    if (normalizedPath) byPath.set(normalizedPath, raw)
  }
  if (!byPath.has("manifest.json")) byPath.set("manifest.json", new Uint8Array(0))
  if (!byPath.has("integrity.json")) byPath.set("integrity.json", new Uint8Array(0))
  if (!byPath.has("signatures/publisher.sig")) byPath.set("signatures/publisher.sig", new Uint8Array(0))

  const ordered = [...byPath.entries()].sort(([a], [b]) => {
    const ai = PACKAGE_CONTROL_ORDER.indexOf(a as (typeof PACKAGE_CONTROL_ORDER)[number])
    const bi = PACKAGE_CONTROL_ORDER.indexOf(b as (typeof PACKAGE_CONTROL_ORDER)[number])
    if (ai !== -1 || bi !== -1) return (ai === -1 ? 99 : ai) - (bi === -1 ? 99 : bi)
    return compareUtf8Paths(a, b)
  })
  const blocks: Uint8Array[] = []
  let total = TAR_BLOCK * 2
  for (const [path, data] of ordered) {
    const pad = (TAR_BLOCK - (data.byteLength % TAR_BLOCK)) % TAR_BLOCK
    blocks.push(buildUstarHeader(path, data.byteLength), data)
    if (pad > 0) blocks.push(new Uint8Array(pad))
    total += TAR_BLOCK + data.byteLength + pad
  }
  const out = new Uint8Array(total)
  let offset = 0
  for (const part of blocks) {
    out.set(part, offset)
    offset += part.byteLength
  }
  return out
}

async function sha256Digest(bytes: Uint8Array): Promise<string> {
  const copy = new Uint8Array(bytes.byteLength)
  copy.set(bytes)
  const digest = await crypto.subtle.digest("SHA-256", copy)
  const hex = Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, "0")).join("")
  return `sha256:${hex}`
}

function formatFailureEntry(entry: unknown): string | null {
  if (typeof entry === "string" && entry.trim()) return entry.trim()
  if (isRecord(entry)) {
    const message = readString(entry.message ?? entry.detail ?? entry.reason)
    const code = readString(entry.code)
    if (message) return code ? `${code}: ${message}` : message
    if (code) return code
  }
  return null
}

function parseOperationErrors(obj: Record<string, unknown>): readonly string[] {
  const rawErrors: unknown[] = []
  if (obj.failure !== undefined && obj.failure !== null) rawErrors.push(obj.failure)
  if (Array.isArray(obj.build_errors)) rawErrors.push(...obj.build_errors)
  else if (Array.isArray(obj.diagnostics)) rawErrors.push(...obj.diagnostics)
  else if (Array.isArray(obj.errors)) rawErrors.push(...obj.errors)
  else if (obj.error_message) rawErrors.push(obj.error_message)
  else if (obj.error) rawErrors.push(obj.error)
  else if (obj.message && obj.code) rawErrors.push({ code: obj.code, message: obj.message })
  return rawErrors.flatMap(entry => {
    const formatted = formatFailureEntry(entry)
    return formatted ? [formatted] : []
  })
}

const readyOperationPhases = new Set(["committed", "completed", "succeeded", "active", "ready", "installed", "updated"])
const buildingOperationPhases = new Set(["preparing", "queued", "starting", "pending", "building", "staging", "running", "verifying", "applying", "in_progress"])
const approvalOperationPhases = new Set(["awaiting_approval", "approval", "pending_approval", "approval_required"])
const failedOperationPhases = new Set(["failed", "cancelled", "canceled", "error", "rejected"])

/**
 * Decodes exact pinned kernel `AppDevPushBuilding`, `AppDevPushFailed`, `AppRequestFailed`,
 * and `AppInstallOperationStatus.operation` (`phase` + `failure`) replies; fails closed on unknown shapes.
 */
export function parseDevPushResponse(
  response: unknown,
  current: AppDevModeState,
  requestId: string,
  source?: "dev_push" | "register",
  appId?: string,
  isStatusRead = false,
): AppDevModeState {
  if (!isRecord(response)) {
    return { ...current, pushStatus: "failed", lastRequestId: requestId, pendingOperation: isStatusRead ? (current.pendingOperation ?? null) : null, buildErrors: ["Unexpected dev push response"] }
  }

  // Real kernel variant 1: AppDevPushBuilding { request_id }
  if (isRecord(response.AppDevPushBuilding)) {
    const req = readString(response.AppDevPushBuilding.request_id) ?? requestId
    return { ...current, pushStatus: "building", lastRequestId: req, buildErrors: [] }
  }

  // Real kernel variant 2: AppDevPushFailed { request_id, code, message }
  if (isRecord(response.AppDevPushFailed)) {
    const failed = response.AppDevPushFailed
    const req = readString(failed.request_id) ?? requestId
    const code = readString(failed.code)
    const msg = readString(failed.message) ?? "Dev push failed"
    return {
      ...current,
      pushStatus: "failed",
      lastRequestId: req,
      pendingOperation: null,
      buildErrors: [code ? `${code}: ${msg}` : msg],
    }
  }

const missingOperationCodes = new Set(["not_found", "unknown_operation", "operation_not_found"])

  // Real kernel variant 3: AppRequestFailed { code }
  // Transient refused status reads (e.g. `GetAppInstallOperation` returning `busy`) do NOT prove the
  // already-submitted operation failed; retain `pendingOperation` so Check status keeps polling the
  // original `request_id`. Clear `pendingOperation` on definitive `not_found` (allowing a fresh push
  // after an interrupted build or evicted failure record) or when `Begin*` itself is refused.
  if (isRecord(response.AppRequestFailed)) {
    const code = readString(response.AppRequestFailed.code) ?? "request_failed"
    const normalizedCode = code.toLowerCase().trim()
    const retainPending = isStatusRead && !missingOperationCodes.has(normalizedCode)
    return {
      ...current,
      pushStatus: "failed",
      lastRequestId: requestId,
      pendingOperation: retainPending ? (current.pendingOperation ?? null) : null,
      buildErrors: [`App request failed: ${code}`],
    }
  }

  // Real kernel variant 4: AppInstallOperationStatus { operation: { request_id, phase, installation_id, generation, failure, ... } }
  const operationWrap = isRecord(response.AppInstallOperationStatus) ? response.AppInstallOperationStatus : null
  const statusObj = operationWrap && isRecord(operationWrap.operation)
    ? operationWrap.operation
    : operationWrap
      ? operationWrap
      : isRecord(response.AppDevPushStatus)
        ? response.AppDevPushStatus
        : null

  if (!statusObj) {
    // Ambiguous/unrecognized status reply: retain pendingOperation so Check status can continue following the same request_id.
    return { ...current, pushStatus: "failed", lastRequestId: requestId, pendingOperation: current.pendingOperation ?? null, buildErrors: ["Unexpected dev push response"] }
  }

  const rawPhase = String(statusObj.phase ?? statusObj.state ?? statusObj.status ?? "").toLowerCase().trim()
  const installationId = readString(statusObj.installation_id ?? statusObj.installationId) ?? current.activeInstallationId
  const generation = readString(statusObj.generation ?? statusObj.target_generation ?? statusObj.active_generation) ?? current.activeGeneration
  const resolvedAppId = readString(statusObj.app_id ?? statusObj.appId) ?? appId
  const buildErrors = parseOperationErrors(statusObj)

  let pushStatus: AppDevPushStatus
  if (buildingOperationPhases.has(rawPhase)) pushStatus = "building"
  else if (approvalOperationPhases.has(rawPhase)) pushStatus = "awaiting_approval"
  else if (failedOperationPhases.has(rawPhase) || buildErrors.length > 0) pushStatus = "failed"
  else if (readyOperationPhases.has(rawPhase)) pushStatus = "ready"
  else {
    return {
      ...current,
      activeInstallationId: installationId,
      activeGeneration: generation,
      pushStatus: "failed",
      lastRequestId: requestId,
      pendingOperation: current.pendingOperation ?? null,
      buildErrors: [`Unrecognized operation phase: ${rawPhase || "missing"}`],
    }
  }

  const nextBySource = pushStatus === "ready" && source && installationId && generation
    ? { ...(current.bySource ?? {}), [source]: { installationId, generation, ...(resolvedAppId ? { appId: resolvedAppId } : {}) } }
    : current.bySource

  const retainPending = pushStatus === "building" || pushStatus === "awaiting_approval"

  return {
    ...current,
    activeInstallationId: installationId,
    activeGeneration: generation,
    ...(nextBySource ? { bySource: nextBySource } : {}),
    pendingOperation: retainPending ? (current.pendingOperation ?? null) : null,
    pushStatus,
    lastRequestId: readString(statusObj.request_id) ?? requestId,
    buildErrors: pushStatus === "failed" && buildErrors.length === 0
      ? [rawPhase === "cancelled" || rawPhase === "canceled" ? "Operation was cancelled on the machine." : "Dev push operation failed"]
      : buildErrors,
  }
}

export function parseInspectorResponse(response: unknown): AppDevInspectorProjection | null {
  if (!isRecord(response)) return null
  const view = isRecord(response.AppViewInspected) ? response.AppViewInspected : response
  const installationId = readString(view.installation_id ?? view.installationId)
  const generation = readString(view.generation)
  if (!installationId || !generation) return null
  const targetId = readString(view.target_id ?? view.targetId)

  let catalog: Record<string, unknown> = view
  if (typeof view.catalog_json === "string") {
    try {
      const parsed = JSON.parse(view.catalog_json) as unknown
      if (isRecord(parsed)) catalog = parsed
    } catch {
      return null
    }
  } else if (isRecord(view.catalog)) {
    catalog = view.catalog
  }

  const tools: AppDevToolDeclaration[] = Array.isArray(catalog.tools)
    ? catalog.tools.flatMap((entry): AppDevToolDeclaration[] => {
      if (!isRecord(entry)) return []
      const name = readString(entry.name)
      if (!name) return []
      const description = readString(entry.description)
      return [{ name, ...(description ? { description } : {}), ...(entry.inputSchema !== undefined ? { inputSchema: entry.inputSchema } : entry.input_schema !== undefined ? { inputSchema: entry.input_schema } : {}), ...(entry.idempotent === true ? { idempotent: true } : {}) }]
    })
    : []

  const rawActions = Array.isArray(catalog.uiActions) ? catalog.uiActions : Array.isArray(catalog.actions) ? catalog.actions : []
  const uiActions: AppDevActionDeclaration[] = rawActions.flatMap((entry): AppDevActionDeclaration[] => {
    if (!isRecord(entry)) return []
    const name = readString(entry.name)
    const rawEffect = readString(entry.effect) ?? "read"
    const effect: AppDevActionDeclaration["effect"] = rawEffect === "write" || rawEffect === "approval" || rawEffect === "person_confirmed" ? rawEffect : "read"
    if (!name) return []
    const description = readString(entry.description)
    return [{ name, effect, ...(description ? { description } : {}), ...(entry.inputSchema !== undefined ? { inputSchema: entry.inputSchema } : entry.input_schema !== undefined ? { inputSchema: entry.input_schema } : {}) }]
  })

  const registrations: AppDevRegistration[] = Array.isArray(catalog.registrations)
    ? catalog.registrations.flatMap((entry): AppDevRegistration[] => {
      if (!isRecord(entry)) return []
      const kind = readString(entry.kind ?? entry.type) ?? "registration"
      const id = readString(entry.id ?? entry.control_id ?? entry.selector)
      const action = readString(entry.action ?? entry.action_name ?? entry.name)
      const summary = readString(entry.summary ?? entry.label ?? entry.description)
      return [{ kind, ...(id ? { id } : {}), ...(action ? { action } : {}), ...(summary ? { summary } : {}) }]
    })
    : []

  const warnings: AppDevInspectorWarning[] = Array.isArray(catalog.warnings)
    ? catalog.warnings.flatMap((entry): AppDevInspectorWarning[] => {
      if (typeof entry === "string" && entry.trim()) return [{ code: "warning", message: entry.trim() }]
      if (!isRecord(entry)) return []
      const code = readString(entry.code)
      const message = readString(entry.message ?? entry.detail)
      if (!code && !message) return []
      return [{ code: code ?? "warning", message: message ?? code ?? "warning" }]
    })
    : []

  const rawIdempotent = Array.isArray(catalog.idempotentTools) ? catalog.idempotentTools : Array.isArray(catalog.idempotent_tools) ? catalog.idempotent_tools : []
  const idempotentTools = rawIdempotent.filter((name): name is string => typeof name === "string" && name.length > 0)

  const stateObj = isRecord(catalog.state) ? catalog.state : null
  const stateOk = stateObj && typeof stateObj.ok === "boolean" ? stateObj.ok : null
  const stateError = stateObj ? readString(stateObj.error ?? stateObj.message) : null
  const snapshot = stateObj && "value" in stateObj ? stateObj.value : (catalog.snapshot ?? catalog.view_snapshot ?? null)
  const changeCursor = readString(catalog.changeCursor ?? catalog.change_cursor ?? view.change_cursor)

  const rawEvents = Array.isArray(catalog.recentEvents) ? catalog.recentEvents : Array.isArray(catalog.recent_events) ? catalog.recent_events : []
  const recentEvents: AppDevRecentEvent[] = rawEvents.flatMap((entry, index): AppDevRecentEvent[] => {
    if (!isRecord(entry)) return []
    const kind = readString(entry.kind ?? entry.type)
    const summary = readString(entry.summary ?? entry.message) ?? kind
    if (!kind || !summary) return []
    const id = readString(entry.id) ?? `evt-${index}`
    const atMs = typeof entry.atMs === "number" ? entry.atMs : typeof entry.at_ms === "number" ? entry.at_ms : 0
    return [{ id, kind, summary, atMs }]
  })

  return {
    installationId,
    ...(targetId ? { targetId } : {}),
    generation,
    development: view.development === true,
    tools,
    uiActions,
    registrations,
    warnings,
    ...(stateOk !== null ? { stateOk } : {}),
    ...(stateError ? { stateError } : {}),
    idempotentTools,
    snapshot,
    changeCursor,
    recentEvents,
  }
}

/** Reads `AppPackageUploadStatus.upload.handle` (exact pinned kernel shape) as well as flat test shapes. */
export function readUploadHandle(response: unknown): { readonly handle: string; readonly chunkSize: number } | null {
  if (!isRecord(response)) return null
  const statusWrap = isRecord(response.AppPackageUploadStatus) ? response.AppPackageUploadStatus : null
  const startedWrap = isRecord(response.AppPackageUploadStarted) ? response.AppPackageUploadStarted : null
  const body = statusWrap && isRecord(statusWrap.upload)
    ? statusWrap.upload
    : startedWrap && isRecord(startedWrap.upload)
      ? startedWrap.upload
      : statusWrap
        ?? startedWrap
        ?? (isRecord(response.upload) ? response.upload : response)
  const handle = readString(body.handle ?? body.upload_handle)
  if (!handle) return null
  const rawChunk = Number(body.chunk_size ?? body.max_chunk_bytes ?? DEFAULT_UPLOAD_CHUNK_BYTES)
  const chunkSize = Number.isSafeInteger(rawChunk) && rawChunk > 0 ? Math.min(rawChunk, DEFAULT_UPLOAD_CHUNK_BYTES) : DEFAULT_UPLOAD_CHUNK_BYTES
  return { handle, chunkSize }
}

export interface ScopeToken {
  readonly kernelId: KernelId
  readonly roomId: string
  readonly installationId?: string
  readonly disableEpoch: number
}

export type DevSubmitOutcome = "accepted" | "pending_prior" | "deferred" | "dropped"

function newerGeneration(a: string | null | undefined, b: string | null | undefined): string | null {
  if (!a) return b ?? null
  if (!b) return a
  if (/^\d+$/.test(a) && /^\d+$/.test(b)) {
    return BigInt(a) >= BigInt(b) ? a : b
  }
  return a
}

type TargetInstallationResolution =
  | { readonly kind: "install" }
  | { readonly kind: "update"; readonly installationId: string; readonly expectedGeneration: string }
  | { readonly kind: "loading"; readonly message: string }
  | { readonly kind: "error"; readonly message: string }

function resolveAuthoritativeInstallation(
  view: ResourceView<readonly AppInstallationRecord[]>,
  appId: string,
  source: "dev_push" | "register",
  roomId: string,
  sourceRecord: AppDevSourceRevision | undefined,
): TargetInstallationResolution {
  if (view.state !== "data") {
    return {
      kind: "loading",
      message: "Installed Apps are still loading from the machine. Wait a moment and retry.",
    }
  }
  const sameApp = view.data.filter(app => app.appId === appId)
  if (sameApp.some(app => app.channel !== "dev" && app.channel !== "release")) {
    return {
      kind: "error",
      message: `Cannot determine installation channel for ${appId}; refresh installed Apps and retry.`,
    }
  }
  const matches = sameApp.filter(app =>
    source === "dev_push"
      ? app.channel === "dev" && app.devRoomId === roomId
      : app.channel === "release",
  )
  if (matches.length > 1) {
    return {
      kind: "error",
      message: `Found multiple matching ${source === "dev_push" ? "dev" : "release"} installations for ${appId}; resolve the ambiguity before pushing.`,
    }
  }
  if (matches.length === 1) {
    const match = matches[0]!
    const expectedGeneration = newerGeneration(
      match.generation,
      sourceRecord?.installationId === match.installationId ? sourceRecord.generation : null,
    )
    if (!expectedGeneration) {
      return {
        kind: "error",
        message: `Existing installation ${match.installationId} for ${appId} is missing its generation; refresh installed Apps and retry.`,
      }
    }
    return { kind: "update", installationId: match.installationId, expectedGeneration }
  }
  if (sourceRecord && (!sourceRecord.appId || sourceRecord.appId === appId)) {
    return { kind: "update", installationId: sourceRecord.installationId, expectedGeneration: sourceRecord.generation }
  }
  return { kind: "install" }
}

let devPushNonce = 0

export function useAppDevMode(
  navigator: Pick<Navigator, "requestKernel"> & Partial<Pick<Navigator, "watchKernelResource">>,
  kernelId: KernelId,
  roomId: string,
  options: {
    readonly installationId?: string
    readonly onHotReload?: (generation: string, committedInstallationId?: string | null, targetRoomId?: string | null) => void
    readonly followDelayMs?: number
    readonly maxFollowSteps?: number
  } = {},
) {
  const store = useOptionalDataStore()
  const installationId = options.installationId
  const params = installationId ? { roomId, installationId } : { roomId }
  const view = useOptionalResource(appDevModeResource, roomId ? kernelId : null, params)
  const installationsView = useOptionalResource(appInstallationsResource, kernelId, undefined)
  const installationsViewRef = useRef<ResourceView<readonly AppInstallationRecord[]>>(installationsView)
  installationsViewRef.current = installationsView
  useEffect(() => {
    if (!navigator.watchKernelResource) return
    return navigator.watchKernelResource(kernelId, appInstallationsResource, undefined, {}, () => {})
  }, [navigator, kernelId])
  const state = view.state === "data" ? view.data : defaultAppDevModeState
  const latestState = useRef(state)
  latestState.current = state

  // Scope + disable fence so Room switches, unmount, or turning Dev Mode off discard stale async writes.
  const currentScopeRef = useRef<ScopeToken>({ kernelId, roomId, installationId, disableEpoch: 0 })
  if (
    currentScopeRef.current.kernelId !== kernelId
    || currentScopeRef.current.roomId !== roomId
    || currentScopeRef.current.installationId !== installationId
  ) {
    currentScopeRef.current = { kernelId, roomId, installationId, disableEpoch: currentScopeRef.current.disableEpoch + 1 }
  }
  const mountedRef = useRef(true)
  useEffect(() => {
    mountedRef.current = true
    return () => { mountedRef.current = false }
  }, [])

  const captureScope = useCallback((): ScopeToken => ({ ...currentScopeRef.current }), [])
  const isScopeLive = useCallback((scope: ScopeToken, requireEnabled = false): boolean => {
    if (!mountedRef.current) return false
    const live = currentScopeRef.current
    if (
      live.kernelId !== scope.kernelId
      || live.roomId !== scope.roomId
      || live.installationId !== scope.installationId
      || live.disableEpoch !== scope.disableEpoch
    ) {
      return false
    }
    if (requireEnabled && !latestState.current.enabled) return false
    return true
  }, [])

  const followDelayMs = options.followDelayMs ?? 150
  const maxFollowSteps = options.maxFollowSteps ?? MAX_OPERATION_FOLLOW_STEPS

  const commitForScope = useCallback((scope: ScopeToken, next: AppDevModeState, requireEnabled = false): boolean => {
    if (!isScopeLive(scope, requireEnabled)) return false
    latestState.current = next
    if (store && scope.roomId) {
      const targetParams = scope.installationId ? { roomId: scope.roomId, installationId: scope.installationId } : { roomId: scope.roomId }
      store.put(appDevModeResource, scope.kernelId, targetParams, next)
    }
    return true
  }, [isScopeLive, store])

  const commit = useCallback((next: AppDevModeState) => {
    commitForScope(captureScope(), next, false)
  }, [captureScope, commitForScope])

  const setEnabled = useCallback((enabled: boolean) => {
    if (!enabled) {
      currentScopeRef.current = { ...currentScopeRef.current, disableEpoch: currentScopeRef.current.disableEpoch + 1 }
    }
    commit({ ...latestState.current, enabled })
  }, [commit])

  const setMode = useCallback((mode: "local" | "remote") => {
    commit({ ...latestState.current, mode })
  }, [commit])

  const setDirectory = useCallback((directory: string) => {
    commit({ ...latestState.current, directory })
  }, [commit])

  const reportError = useCallback((message: string, intent?: ScopeToken) => {
    const scope = intent ?? captureScope()
    commitForScope(scope, { ...latestState.current, pushStatus: "failed", buildErrors: [message] }, false)
  }, [captureScope, commitForScope])

  // Uploads a canonical USTAR App package archive through the kernel's chunked upload handle protocol.
  const uploadPackedBundle = useCallback(async (
    scope: ScopeToken,
    archiveBytes: Uint8Array,
    requestId: string,
  ): Promise<{ readonly uploadHandle: string; readonly expectedPackageDigest: string } | null> => {
    const expectedPackageDigest = await sha256Digest(archiveBytes)
    if (!isScopeLive(scope, true)) return null
    const started = await navigator.requestKernel(scope.kernelId, {
      BeginAppPackageUpload: {
        request_id: requestId,
        expected_size: archiveBytes.byteLength,
        sha256: expectedPackageDigest,
      },
    })
    if (!isScopeLive(scope, true)) return null
    const upload = readUploadHandle(started)
    if (!upload) throw new Error("Machine did not return an App package upload handle")

    for (let offset = 0; offset < archiveBytes.byteLength; offset += upload.chunkSize) {
      if (!isScopeLive(scope, true)) return null
      const slice = archiveBytes.subarray(offset, Math.min(archiveBytes.byteLength, offset + upload.chunkSize))
      const chunkReply = await navigator.requestKernel(scope.kernelId, {
        PutAppPackageUploadChunk: {
          handle: upload.handle,
          offset,
          data_base64: encodeBase64(slice),
          chunk_sha256: await sha256Digest(slice),
        },
      })
      if (!isScopeLive(scope, true)) return null
      if (isRecord(chunkReply) && isRecord(chunkReply.AppRequestFailed)) {
        throw new Error(`Upload chunk rejected: ${readString(chunkReply.AppRequestFailed.code) ?? "failed"}`)
      }
    }
    return { uploadHandle: upload.handle, expectedPackageDigest }
  }, [navigator])

  // Follows a retained dev-push or install operation until terminal/approval or bounded follow cap, retaining pendingOperation across slow builds and approval!
  const followOperation = useCallback(async (
    scope: ScopeToken,
    initialResponse: unknown | null,
    pending: AppDevPendingOperation,
  ): Promise<AppDevModeState | null> => {
    let next = initialResponse !== null
      ? parseDevPushResponse(initialResponse, { ...latestState.current, pendingOperation: pending }, pending.requestId, pending.source, pending.appId, false)
      : { ...latestState.current, pendingOperation: pending, pushStatus: "building" as const, lastRequestId: pending.requestId, buildErrors: [] }
    if (!commitForScope(scope, next, true)) return null

    const startStep = initialResponse === null ? 0 : 0
    for (let step = startStep; step < maxFollowSteps && next.pushStatus === "building"; step++) {
      if (initialResponse !== null || step > 0) {
        if (followDelayMs > 0) await new Promise(resolve => setTimeout(resolve, followDelayMs))
      }
      if (!isScopeLive(scope, true)) return null
      const reply = pending.kind === "dev_push"
        ? await navigator.requestKernel(scope.kernelId, { GetAppDevPush: { session_id: scope.roomId, request_id: pending.requestId } })
        : await navigator.requestKernel(scope.kernelId, { GetAppInstallOperation: { request_id: pending.requestId } })
      if (!isScopeLive(scope, true)) return null
      next = parseDevPushResponse(reply, { ...latestState.current, pendingOperation: pending }, pending.requestId, pending.source, pending.appId, true)
      if (!commitForScope(scope, next, true)) return null
    }

    if (next.pushStatus === "building") {
      // Retain pendingOperation so reopening the panel or clicking Check status polls the EXACT same request_id!
      next = {
        ...next,
        pendingOperation: pending,
        pushStatus: "failed",
        buildErrors: ["Build is still running on the machine. Use Check status to continue following this operation."],
      }
      if (!commitForScope(scope, next, true)) return null
      return next
    }
    if (next.pushStatus === "ready" && next.activeGeneration && next.activeGeneration !== pending.prevGeneration) {
      options.onHotReload?.(next.activeGeneration, next.activeInstallationId, scope.roomId)
    }
    return next
  }, [commitForScope, followDelayMs, maxFollowSteps, navigator, options])

  // Resumes polling an existing retained operation (e.g. after awaiting_approval or a slow build) using the EXACT same request_id.
  const resumePending = useAction("app-dev.resume", async () => {
    const pending = latestState.current.pendingOperation
    if (!roomId || !pending) return
    const scope = captureScope()
    commitForScope(scope, { ...latestState.current, enabled: true, pushStatus: "building", lastRequestId: pending.requestId, buildErrors: [] }, false)
    const activeScope = captureScope()
    try {
      await followOperation(activeScope, null, pending)
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      commitForScope(activeScope, { ...latestState.current, pendingOperation: pending, pushStatus: "failed", lastRequestId: pending.requestId, buildErrors: [message] }, true)
    }
  })

  const unsettledOperationMessage = (pending: AppDevPendingOperation, status: AppDevPushStatus): string => (
    status === "awaiting_approval"
      ? `Operation ${pending.requestId} is awaiting approval. Approve or decline it in the Room, or click Cancel here before starting another push or registration.`
      : `Operation ${pending.requestId} is still building or unsettled. Click Check status to refresh it before starting another push or registration.`
  )

  const cancelPending = useAction("app-dev.cancel-pending", async () => {
    const pending = latestState.current.pendingOperation
    if (!roomId || !pending) return
    const scope = captureScope()
    const statusAtCancel = latestState.current.pushStatus
    try {
      const response = await navigator.requestKernel(scope.kernelId, {
        CancelAppInstallOperation: { request_id: pending.requestId },
      })
      if (!isScopeLive(scope, false)) return
      if (isRecord(response) && isRecord(response.AppRequestFailed)) {
        const code = readString(response.AppRequestFailed.code) ?? "cancel_failed"
        const normalized = code.toLowerCase().trim()
        if (normalized === "not_found" || normalized === "unknown_operation" || normalized === "operation_not_found") {
          // During `building`, the kernel has not reserved an install operation yet so `not_found` does NOT prove completion.
          if (statusAtCancel === "building") {
            commitForScope(scope, {
              ...latestState.current,
              pendingOperation: pending,
              pushStatus: "building",
              buildErrors: [`Operation ${pending.requestId} is still building on the machine and cannot be cancelled yet. Click Check status once the build finishes.`],
            }, true)
            return
          }
          commitForScope(scope, { ...latestState.current, pendingOperation: null, pushStatus: "idle", buildErrors: [] }, true)
          return
        }
        commitForScope(scope, { ...latestState.current, pendingOperation: pending, buildErrors: [`Could not cancel operation ${pending.requestId}: ${code}`] }, true)
        return
      }
      const next = parseDevPushResponse(response, latestState.current, pending.requestId, pending.source, pending.appId, true)
      const cancelledCleanly = next.pendingOperation === null && next.pushStatus === "failed"
      commitForScope(scope, cancelledCleanly ? { ...next, pushStatus: "idle", buildErrors: [] } : next, true)
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      commitForScope(scope, { ...latestState.current, pendingOperation: pending, buildErrors: [message] }, true)
    }
  })

  // Local kernel dev push (`BeginAppDevPush` + `GetAppDevPush` follow), reusing a matching retained operation if still pending.
  const pushLocal = useAction("app-dev.push-local", async (directory: string) => {
    const trimmed = directory.trim()
    if (!roomId || !trimmed) return
    const existingPending = latestState.current.pendingOperation
    if (existingPending && existingPending.kind === "dev_push" && existingPending.source === "dev_push" && existingPending.directory === trimmed) {
      commit({ ...latestState.current, enabled: true, mode: "local", directory: trimmed, pushStatus: "building", lastRequestId: existingPending.requestId, buildErrors: [] })
      const scope = captureScope()
      try {
        await followOperation(scope, null, existingPending)
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error)
        commitForScope(scope, { ...latestState.current, pendingOperation: existingPending, pushStatus: "failed", lastRequestId: existingPending.requestId, buildErrors: [message] }, true)
      }
      return
    }
    if (existingPending) {
      // Never discard the handle of an unsettled operation (e.g. awaiting approval or follow limit) when switching folders or action types.
      commit({
        ...latestState.current,
        pushStatus: latestState.current.pushStatus,
        buildErrors: [unsettledOperationMessage(existingPending, latestState.current.pushStatus)],
      })
      return
    }
    const requestId = `dev-${Date.now().toString(36)}-${++devPushNonce}`
    const prevGeneration = latestState.current.bySource?.dev_push?.generation ?? null
    const pending: AppDevPendingOperation = { requestId, kind: "dev_push", source: "dev_push", directory: trimmed, prevGeneration }
    commit({ ...latestState.current, enabled: true, mode: "local", directory: trimmed, pendingOperation: pending, pushStatus: "building", lastRequestId: requestId, buildErrors: [] })
    const scope = captureScope()
    try {
      const begun = await navigator.requestKernel(scope.kernelId, { BeginAppDevPush: { session_id: scope.roomId, request_id: requestId, directory: trimmed } })
      await followOperation(scope, begun, pending)
    } catch (error) {
      // BeginAppDevPush was already sent over the transport: retain pendingOperation so Check status and subsequent pushes query the same request_id.
      const message = error instanceof Error ? error.message : String(error)
      commitForScope(scope, { ...latestState.current, pendingOperation: pending, pushStatus: "failed", lastRequestId: requestId, buildErrors: [message] }, true)
    }
  })

  // Shared chunked install/update flow strictly scoped by (appId, roomId, source: "dev_push" | "register") — NEVER cross-source fallback.
  const lastRemoteSubmitOutcomeRef = useRef<DevSubmitOutcome>("dropped")
  const submitUploadedPackage = useCallback(async (
    packed: RemoteDevPackPayload,
    source: "dev_push" | "register",
    capturedIntent?: ScopeToken,
  ): Promise<DevSubmitOutcome> => {
    const scope = capturedIntent ?? captureScope()
    if (!scope.roomId || !isScopeLive(scope, false)) {
      lastRemoteSubmitOutcomeRef.current = "dropped"
      return "dropped"
    }
    const archiveBytes = packed.packageBytes
      ?? (packed.packageBase64 ? decodeBase64(packed.packageBase64) : encodeCanonicalUstarArchive(packed.files))

    if (source === "register" && packed.signed !== true && !isSignedPackageArchive(archiveBytes)) {
      commitForScope(scope, { ...latestState.current, pushStatus: "failed", buildErrors: [REGISTER_SIGNED_GUIDANCE] }, false)
      lastRemoteSubmitOutcomeRef.current = "dropped"
      return "dropped"
    }

    // Preserve the entered folder path while active (never overwrite a relative/symlink input with Desktop's canonicalized realpath mid-watch,
    // which would restart the active watcher and discard queued watch saves).
    const stableDirectory = latestState.current.directory.trim() ? latestState.current.directory : packed.directory

    // Reuse an existing retained operation for the same (source, directory, appId) rather than allocating a duplicate upload/install.
    const existingPending = latestState.current.pendingOperation
    const matchesExistingDirectory = existingPending
      ? (existingPending.directory === packed.directory || existingPending.directory === stableDirectory.trim())
      : false
    if (
      existingPending
      && existingPending.kind === "install_op"
      && existingPending.source === source
      && matchesExistingDirectory
      && (!existingPending.appId || existingPending.appId === packed.appId)
    ) {
      if (!commitForScope(scope, { ...latestState.current, enabled: true, directory: stableDirectory, pushStatus: "building", lastRequestId: existingPending.requestId, buildErrors: [] }, false)) {
        lastRemoteSubmitOutcomeRef.current = "dropped"
        return "dropped"
      }
      try {
        await followOperation(scope, null, existingPending)
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error)
        commitForScope(scope, { ...latestState.current, pendingOperation: existingPending, pushStatus: "failed", lastRequestId: existingPending.requestId, buildErrors: [message] }, true)
      }
      lastRemoteSubmitOutcomeRef.current = "pending_prior"
      return "pending_prior"
    }
    if (existingPending) {
      // Never overwrite or discard the handle of an unsettled operation (e.g. awaiting approval or follow limit)
      // when switching folders or starting Register in this scope.
      commitForScope(
        scope,
        {
          ...latestState.current,
          buildErrors: [unsettledOperationMessage(existingPending, latestState.current.pushStatus)],
        },
        false,
      )
      lastRemoteSubmitOutcomeRef.current = "pending_prior"
      return "pending_prior"
    }

    const requestId = `${source === "register" ? "reg" : "dev-remote"}-${Date.now().toString(36)}-${++devPushNonce}`
    // Resolve existing installation strictly from the full authoritative kernel installation list
    // (including kept-data uninstalled installations where active_release is null); fail clearly while loading or ambiguous.
    const sourceRecord = latestState.current.bySource?.[source]
    const resolution = resolveAuthoritativeInstallation(installationsViewRef.current, packed.appId, source, scope.roomId, sourceRecord)
    if (resolution.kind === "loading") {
      commitForScope(scope, { ...latestState.current, pushStatus: "failed", buildErrors: [resolution.message] }, false)
      lastRemoteSubmitOutcomeRef.current = "deferred"
      return "deferred"
    }
    if (resolution.kind === "error") {
      commitForScope(scope, { ...latestState.current, pushStatus: "failed", buildErrors: [resolution.message] }, false)
      lastRemoteSubmitOutcomeRef.current = "dropped"
      return "dropped"
    }
    const targetInstallationId = resolution.kind === "update" ? resolution.installationId : null
    const prevGeneration = resolution.kind === "update" ? resolution.expectedGeneration : null
    const pending: AppDevPendingOperation = {
      requestId,
      kind: "install_op",
      source,
      directory: stableDirectory.trim() || packed.directory,
      prevGeneration,
      appId: packed.appId,
    }
    if (!commitForScope(scope, { ...latestState.current, enabled: true, mode: source === "dev_push" ? "remote" : latestState.current.mode, directory: stableDirectory, pendingOperation: pending, pushStatus: "building", lastRequestId: requestId, buildErrors: [] }, false)) {
      lastRemoteSubmitOutcomeRef.current = "dropped"
      return "dropped"
    }
    let beginSubmitted = false
    try {
      const uploaded = await uploadPackedBundle(scope, archiveBytes, requestId)
      if (!uploaded) {
        lastRemoteSubmitOutcomeRef.current = "dropped"
        return "dropped"
      }
      const request = targetInstallationId && prevGeneration
        ? {
          BeginAppUpdate: {
            source,
            session_id: scope.roomId,
            request_id: requestId,
            installation_id: targetInstallationId,
            expected_generation: prevGeneration,
            upload_handle: uploaded.uploadHandle,
            expected_package_digest: uploaded.expectedPackageDigest,
          },
        }
        : {
          BeginAppInstall: {
            source,
            session_id: scope.roomId,
            request_id: requestId,
            upload_handle: uploaded.uploadHandle,
            expected_package_digest: uploaded.expectedPackageDigest,
          },
        }
      beginSubmitted = true
      const begun = await navigator.requestKernel(scope.kernelId, request)
      await followOperation(scope, begun, pending)
      lastRemoteSubmitOutcomeRef.current = "accepted"
      return "accepted"
    } catch (error) {
      // Clear pendingOperation ONLY for definite pre-submission upload failures; once Begin* was sent,
      // retain pendingOperation so Check status and subsequent pushes follow the exact same request_id.
      const message = error instanceof Error ? error.message : String(error)
      commitForScope(scope, { ...latestState.current, pendingOperation: beginSubmitted ? pending : null, pushStatus: "failed", lastRequestId: requestId, buildErrors: [message] }, true)
      lastRemoteSubmitOutcomeRef.current = "accepted"
      return "accepted"
    }
  }, [captureScope, commitForScope, followOperation, isScopeLive, navigator, uploadPackedBundle])

  const pushRemoteBundle = useAction("app-dev.push-remote", async (packed: RemoteDevPackPayload, intent?: ScopeToken) => {
    const scope = intent ?? captureScope()
    if (!isScopeLive(scope, false)) {
      lastRemoteSubmitOutcomeRef.current = "dropped"
      return
    }
    await submitUploadedPackage(packed, "dev_push", scope)
  })

  // "As the agent sees it" inspector read via `InspectAppView`, targeting the mounted App view and verifying returned identity.
  const refreshInspector = useAction("app-dev.inspect", async (targetId?: string) => {
    if (!roomId) return
    const scope = captureScope()
    const effectiveTarget = readString(targetId)
    const response = await navigator.requestKernel(scope.kernelId, {
      InspectAppView: { session_id: scope.roomId, ...(effectiveTarget ? { target_id: effectiveTarget } : {}) },
    })
    if (!isScopeLive(scope, false)) return
    if (isRecord(response) && isRecord(response.AppRequestFailed)) {
      const code = readString(response.AppRequestFailed.code) ?? "inspect_failed"
      commitForScope(scope, { ...latestState.current, buildErrors: [`Inspect failed: ${code}`] }, false)
      return
    }
    const inspector = parseInspectorResponse(response)
    if (!inspector) {
      commitForScope(scope, { ...latestState.current, buildErrors: ["The machine returned an invalid App view inspection payload."] }, false)
      return
    }
    if (scope.installationId && inspector.installationId !== scope.installationId) {
      commitForScope(scope, {
        ...latestState.current,
        buildErrors: [`Inspected view belongs to installation ${inspector.installationId}, not ${scope.installationId}. Focus this App window and retry Inspect.`],
      }, false)
      return
    }
    if (effectiveTarget && inspector.targetId && inspector.targetId !== effectiveTarget) {
      commitForScope(scope, {
        ...latestState.current,
        buildErrors: [`Inspected target ${inspector.targetId} did not match requested view ${effectiveTarget}.`],
      }, false)
      return
    }
    commitForScope(scope, {
      ...latestState.current,
      activeInstallationId: inspector.installationId,
      activeGeneration: inspector.generation,
      buildErrors: [],
      inspector,
    }, false)
  })

  // One-action Register requiring an already-signed `.cxapp` release package (refuses unsigned folders).
  const registerLocally = useAction("app-dev.register", async (packed?: RemoteDevPackPayload, intent?: ScopeToken) => {
    const scope = intent ?? captureScope()
    if (!isScopeLive(scope, false)) return
    if (!scope.roomId || !packed) {
      commitForScope(scope, { ...latestState.current, pushStatus: "failed", buildErrors: [REGISTER_SIGNED_GUIDANCE] }, false)
      return
    }
    await submitUploadedPackage(packed, "register", scope)
  })

  return {
    state,
    busy: pushLocal.busy || pushRemoteBundle.busy || resumePending.busy || cancelPending.busy || refreshInspector.busy || registerLocally.busy,
    installationsReady: installationsView.state === "data",
    setEnabled,
    setMode,
    setDirectory,
    reportError,
    captureIntent: captureScope,
    isIntentLive: isScopeLive,
    lastRemoteSubmitOutcome: () => lastRemoteSubmitOutcomeRef.current,
    pushLocal,
    pushRemoteBundle,
    resumePending,
    cancelPending,
    refreshInspector,
    registerLocally,
  }
}
