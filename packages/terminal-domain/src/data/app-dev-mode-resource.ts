// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-registered App Developer Mode resources (kept out of the cold Room bundle until Dev Mode loads).
import type { AppAgentGroup } from "@chariox/kernel-client/kernel-types"
import { readAppAgentGroups } from "./app-agent-rules-resource.js"
import { mergeById, mergeValue } from "./merge.js"
import { defineResource, noParams } from "./resource.js"
import { appDisplayName, appLogoDataUrl, entryHasView, entryWindowMode, readAppWindowMode, type AppWindowMode } from "./resources.js"
import { withoutSecretShapedFields } from "./sanitize.js"

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const text = (value: unknown): string | null => typeof value === "string" && value.length > 0 ? value : null
const readAppChannel = (value: unknown): "dev" | "release" | undefined =>
  value === "dev" || value === "release" ? value : undefined

/** Full authoritative kernel installation record, including headless/background Apps and kept-data uninstalled installations. */
export interface AppInstallationRecord {
  readonly installationId: string
  readonly appId: string
  readonly name?: string
  readonly icon?: string | null
  readonly hasView?: boolean
  readonly windowMode?: AppWindowMode
  readonly admissionPaused?: boolean
  readonly version?: string
  readonly channel?: "dev" | "release"
  readonly devRoomId?: string | null
  readonly generation?: string
  readonly hasActiveRelease: boolean
  readonly dataKept: boolean
  /** Active release targets an older App contract and needs an update before it can run. */
  readonly needsUpdate?: boolean
  /** What agents can do with the active release, and where each switch stands; empty when it says nothing. */
  readonly agentGroups: readonly AppAgentGroup[]
}

/** Authoritative list of every App installation on a kernel, including headless/background Apps and kept-data uninstalled installations. */
export const appInstallationsResource = defineResource<readonly AppInstallationRecord[], undefined>({
  name: "kernel.app_installations", scope: "kernel", params: noParams, cache: "memory", maxBytes: 256 * 1024, schema: 1, revision: "kernel-feed", feed: "app_installations",
  owners: ["app-view", "settings"],
  sanitize: value => {
    const buildRecord = (
      installationId: string,
      appId: string,
      rawName: string | null,
      rawIcon: unknown,
      hasView: boolean,
      rawWindowMode: unknown,
      admissionPaused: boolean,
      rawVersion: unknown,
      rawChannel: unknown,
      rawDevRoomId: unknown,
      rawGeneration: unknown,
      hasActiveRelease: boolean,
      dataKept: boolean,
      needsUpdate: boolean,
      agentGroups: readonly AppAgentGroup[],
    ): AppInstallationRecord => {
      const channel = readAppChannel(rawChannel)
      const devRoomId = text(rawDevRoomId)
      const generation = text(rawGeneration)
      const version = text(rawVersion)
      const windowMode = readAppWindowMode(rawWindowMode)
      const icon = typeof rawIcon === "string" && appLogoDataUrl.test(rawIcon) ? rawIcon : null
      return {
        installationId,
        appId,
        name: appDisplayName(rawName === appId ? null : rawName, appId),
        icon,
        hasView,
        ...(windowMode ? { windowMode } : {}),
        admissionPaused,
        ...(version ? { version } : {}),
        ...(channel ? { channel } : {}),
        ...(devRoomId ? { devRoomId } : {}),
        ...(generation ? { generation } : {}),
        hasActiveRelease,
        dataKept,
        ...(needsUpdate ? { needsUpdate: true } : {}),
        agentGroups,
      }
    }
    if (Array.isArray(value)) {
      const out: AppInstallationRecord[] = []
      for (let i = 0; i < value.length; i += 1) {
        const item = value[i]
        if (!isRecord(item)) continue
        const installationId = text(item.installationId)
        const appId = text(item.appId)
        if (!installationId || !appId) continue
        out.push(buildRecord(
          installationId,
          appId,
          text(item.name),
          item.icon,
          item.hasView !== false,
          item.windowMode,
          item.admissionPaused === true,
          item.version,
          item.channel,
          item.devRoomId,
          item.generation,
          item.hasActiveRelease === true,
          item.dataKept === true,
          item.needsUpdate === true,
          readAppAgentGroups(item.agentGroups),
        ))
      }
      return out
    }
    if (!isRecord(value) || !Array.isArray(value.installations)) return undefined
    const out: AppInstallationRecord[] = []
    for (let i = 0; i < value.installations.length; i += 1) {
      const entry = value.installations[i]
      if (!isRecord(entry)) continue
      const installationId = text(entry.installation_id)
      const appId = text(entry.app_id)
      if (!installationId || !appId) continue
      const release = isRecord(entry.active_release) ? entry.active_release : null
      out.push(buildRecord(
        installationId,
        appId,
        text(entry.display_name) ?? text(release?.display_name),
        text(entry.icon) ?? text(release?.icon),
        entryHasView(entry),
        entryWindowMode(entry),
        entry.admission_paused === true,
        release?.version,
        entry.channel,
        entry.dev_room_id,
        entry.generation,
        release !== null,
        entry.data_kept === true,
        entry.needs_update === true,
        readAppAgentGroups(entry.agent_groups),
      ))
    }
    return out
  },
  merge: mergeById(item => item.installationId),
})

/** The machine's own sentence about built-in Apps it could not add (which, why, what to do); empty when none is missing. It comes with the same answer as the installations. */
export const builtinAppsMissingResource = defineResource<string, undefined>({
  name: "kernel.builtin_apps_missing", scope: "kernel", params: noParams, cache: "memory", maxBytes: 4 * 1024, schema: 1, revision: "kernel-feed", feed: "app_installations",
  owners: ["settings"],
  sanitize: value => typeof value === "string" ? value : isRecord(value) ? text(value.builtin_apps_missing) ?? "" : undefined,
  merge: mergeValue,
})

export interface AppDevToolDeclaration {
  readonly name: string
  readonly description?: string
  readonly inputSchema?: unknown
  readonly idempotent?: boolean
}

export interface AppDevActionDeclaration {
  readonly name: string
  readonly description?: string
  readonly inputSchema?: unknown
}

export interface AppDevRecentEvent {
  readonly id: string
  readonly kind: string
  readonly summary: string
  readonly atMs: number
}

export interface AppDevRegistration {
  readonly kind: string
  readonly id?: string
  readonly action?: string
  readonly summary?: string
}

export interface AppDevInspectorWarning {
  readonly code: string
  readonly message: string
}

export interface AppDevInspectorProjection {
  readonly installationId: string
  readonly targetId?: string
  readonly generation: string
  readonly development: boolean
  readonly tools: readonly AppDevToolDeclaration[]
  readonly uiActions: readonly AppDevActionDeclaration[]
  readonly registrations?: readonly AppDevRegistration[]
  readonly warnings?: readonly AppDevInspectorWarning[]
  readonly stateOk?: boolean | null
  readonly stateError?: string | null
  readonly idempotentTools: readonly string[]
  readonly snapshot: unknown
  readonly changeCursor: string | null
  readonly recentEvents: readonly AppDevRecentEvent[]
}

export type AppDevPushStatus = "idle" | "building" | "ready" | "failed" | "awaiting_approval"

export interface AppDevSourceRevision {
  readonly installationId: string
  readonly generation: string
  readonly appId?: string
}

export interface AppDevPendingOperation {
  readonly requestId: string
  readonly kind: "dev_push" | "install_op"
  readonly source: "dev_push" | "register"
  readonly directory: string
  readonly prevGeneration: string | null
  readonly appId?: string
}

export interface AppDevModeState {
  readonly enabled: boolean
  readonly mode: "local" | "remote"
  readonly directory: string
  readonly activeInstallationId: string | null
  readonly activeGeneration: string | null
  readonly bySource?: Readonly<Partial<Record<"dev_push" | "register", AppDevSourceRevision>>>
  readonly pendingOperation?: AppDevPendingOperation | null
  readonly pushStatus: AppDevPushStatus
  readonly lastRequestId: string | null
  readonly buildErrors: readonly string[]
  readonly inspector: AppDevInspectorProjection | null
}

const validPushStatuses = new Set<AppDevPushStatus>(["idle", "building", "ready", "failed", "awaiting_approval"])

function sanitizeAppDevInspector(value: unknown): AppDevInspectorProjection | null {
  if (!isRecord(value)) return null
  const installationId = text(value.installationId), generation = text(value.generation)
  if (!installationId || !generation) return null
  const rows = <T>(raw: unknown, map: (e: Record<string, unknown>) => T | null, limit?: number): T[] => {
    if (!Array.isArray(raw)) return []
    const out: T[] = []
    for (const item of raw) {
      if (!isRecord(item)) continue
      const next = map(item)
      if (next !== null) out.push(next)
      if (limit && limit > 0 && out.length >= limit) break
    }
    return limit && limit < 0 ? out.slice(limit) : out
  }
  const tools = rows<AppDevToolDeclaration>(value.tools, e => {
    const name = text(e.name), description = text(e.description)
    return name ? { name, ...(description ? { description } : {}), ...(e.inputSchema !== undefined ? { inputSchema: withoutSecretShapedFields(e.inputSchema) } : {}), ...(e.idempotent === true ? { idempotent: true } : {}) } : null
  })
  const uiActions = rows<AppDevActionDeclaration>(value.uiActions, e => {
    const name = text(e.name), description = text(e.description)
    return name ? { name, ...(description ? { description } : {}), ...(e.inputSchema !== undefined ? { inputSchema: withoutSecretShapedFields(e.inputSchema) } : {}) } : null
  })
  const registrations = Array.isArray(value.registrations) ? rows<AppDevRegistration>(value.registrations, e => {
    const id = text(e.id), action = text(e.action), summary = text(e.summary)
    return { kind: text(e.kind) ?? "registration", ...(id ? { id } : {}), ...(action ? { action } : {}), ...(summary ? { summary } : {}) }
  }, 64) : undefined
  const warnings = Array.isArray(value.warnings) ? rows<AppDevInspectorWarning>(value.warnings, e => {
    const code = text(e.code), message = text(e.message)
    return code || message ? { code: code ?? "warning", message: message ?? code ?? "warning" } : null
  }, 64) : undefined
  const recentEvents = rows<AppDevRecentEvent>(value.recentEvents, e => {
    const id = text(e.id), kind = text(e.kind), summary = text(e.summary)
    return id && kind && summary && typeof e.atMs === "number" && Number.isFinite(e.atMs) ? { id, kind, summary, atMs: e.atMs } : null
  }, -32)
  const idempotentTools: string[] = []
  if (Array.isArray(value.idempotentTools)) {
    for (let i = 0; i < value.idempotentTools.length; i += 1) {
      const toolName = value.idempotentTools[i]
      if (typeof toolName === "string" && toolName.length > 0) idempotentTools.push(toolName)
    }
  }
  const targetId = text(value.targetId), stateError = text(value.stateError)
  return {
    installationId,
    ...(targetId ? { targetId } : {}),
    generation,
    development: value.development === true,
    tools,
    uiActions,
    ...(registrations ? { registrations } : {}),
    ...(warnings ? { warnings } : {}),
    ...(typeof value.stateOk === "boolean" ? { stateOk: value.stateOk } : {}),
    ...(stateError ? { stateError } : {}),
    idempotentTools,
    snapshot: withoutSecretShapedFields(value.snapshot ?? null),
    changeCursor: text(value.changeCursor),
    recentEvents,
  }
}

const devModeParams = {
  encode: (params: { readonly roomId: string; readonly installationId?: string }) =>
    params.installationId ? `${params.roomId}\u0000${params.installationId}` : params.roomId,
}

const bySourceKeys = ["dev_push", "register"] as const

/** Room-scoped App Developer Mode state (build status, errors, active generation, and agent-view inspector). */
export const appDevModeResource = defineResource<AppDevModeState, { readonly roomId: string; readonly installationId?: string }>({
  name: "app.dev_mode", scope: "room", params: devModeParams, cache: "persist", maxBytes: 128 * 1024, schema: 1, revision: "kernel-request", feed: null,
  owners: ["app-view"],
  sanitize: value => {
    if (!isRecord(value) || typeof value.enabled !== "boolean") return undefined
    const bySource: Partial<Record<"dev_push" | "register", AppDevSourceRevision>> = {}
    let hasBySource = false
    if (isRecord(value.bySource)) {
      for (let i = 0; i < bySourceKeys.length; i += 1) {
        const k = bySourceKeys[i]!
        const e = value.bySource[k]
        if (!isRecord(e)) continue
        const installationId = text(e.installationId)
        const generation = text(e.generation)
        if (!installationId || !generation) continue
        const appId = text(e.appId)
        bySource[k] = { installationId, generation, ...(appId ? { appId } : {}) }
        hasBySource = true
      }
    }
    const p = isRecord(value.pendingOperation) ? value.pendingOperation : null
    const pendingRequestId = p ? text(p.requestId) : null
    const pendingAppId = p ? text(p.appId) : null
    const pendingOperation: AppDevPendingOperation | null = p && pendingRequestId
      && (p.kind === "dev_push" || p.kind === "install_op")
      && (p.source === "dev_push" || p.source === "register")
      ? {
        requestId: pendingRequestId, kind: p.kind, source: p.source,
        directory: typeof p.directory === "string" ? p.directory : "",
        prevGeneration: text(p.prevGeneration),
        ...(pendingAppId ? { appId: pendingAppId } : {}),
      }
      : null
    const buildErrors: string[] = []
    if (Array.isArray(value.buildErrors)) {
      for (let i = 0; i < value.buildErrors.length && buildErrors.length < 32; i += 1) {
        const line = value.buildErrors[i]
        if (typeof line === "string") buildErrors.push(line)
      }
    }
    return {
      enabled: value.enabled,
      mode: value.mode === "remote" ? "remote" : "local",
      directory: typeof value.directory === "string" ? value.directory : "",
      activeInstallationId: text(value.activeInstallationId),
      activeGeneration: text(value.activeGeneration),
      ...(hasBySource ? { bySource } : {}),
      ...(pendingOperation ? { pendingOperation } : {}),
      pushStatus: validPushStatuses.has(value.pushStatus as AppDevPushStatus) ? (value.pushStatus as AppDevPushStatus) : "idle",
      lastRequestId: text(value.lastRequestId),
      buildErrors,
      inspector: sanitizeAppDevInspector(value.inspector),
    }
  },
  merge: mergeValue,
})
