// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Chariox Store protocol helpers (LocalDaemonRequest::Store) and existing UninstallApp helper.
// Uninstall stays outside the Store: Desktop right-click Delete, Phone long-press Delete, Settings > Apps.
export { isKernelBegunUpdate } from "./passkeys/app-install-wire.js"
import { mergeById, mergeValue } from "./data/merge.js"
import type { ResourceDecoder } from "./data/resource.js"
import type { KernelRequest } from "./platform/kernel-link.js"

export type KernelRequester = (request: KernelRequest) => Promise<Record<string, unknown>>

export interface StorePublisherSummary {
  readonly id: string
  readonly name: string
  readonly keyId: string
  readonly verified: boolean
}

export type StoreAppInstallStatus = "not_installed" | "installed" | "update_available"

export interface StoreAppSummary {
  readonly appId: string
  readonly displayName: string
  readonly summary: string
  readonly category: string
  readonly version: string
  readonly publisher: StorePublisherSummary
  readonly runtimeEngine: string
  readonly iconDataUrl: string | null
  readonly status: StoreAppInstallStatus
  readonly installationId: string | null
  readonly installedVersion: string | null
  readonly generation: string | null
}

export interface StoreAppDetail extends StoreAppSummary {
  readonly description: string
  readonly minKernelProtocol: number
  readonly requiredFeatures: readonly string[]
  readonly packageBytes: number
  readonly accessSummary: readonly string[]
}

export interface StoreCatalogListing {
  readonly storeUrl: string
  readonly generatedAtMs: number
  readonly expiresAtMs: number
  readonly publisher: StorePublisherSummary
  readonly apps: readonly StoreAppSummary[]
  /** Present when the machine has no Store URL configured; shown as a calm empty state, not an error. */
  readonly notConfiguredMessage?: string | undefined
}

export interface StoreInstallOperation {
  readonly requestId: string
  readonly phase: string
  readonly installationId: string | null
  readonly generation: string | null
  readonly interactionId: string | null
  readonly failure: string | null
}

const installSteps = ["downloading", "checking", "preparing", "awaiting_approval", "queued", "starting", "installed", "cancelled", "failed"] as const
export type StoreInstallStep = (typeof installSteps)[number]

/** One Store install as the kernel measured it (`Store { action: "progress" }`). */
export interface StoreInstallProgress {
  readonly appId: string
  readonly requestId: string
  readonly step: StoreInstallStep
  readonly receivedBytes: number
  /** The package's length; null while the Store has not answered the download yet. */
  readonly totalBytes: number | null
  readonly failure: string | null
  readonly version: string | null
  /** The rights an update adds, in the kernel's words (protocol 1155): its owner was asked about them. */
  readonly newRights: readonly string[]
}

/** An update the kernel began by itself waits for its owner, for days if need be: it is a question, not a running install. */
export const waitsForOwner = (install: StoreInstallProgress): boolean =>
  install.step === "awaiting_approval" && install.newRights.length > 0

/** The new rights in one sentence, for the place where Update is pressed. */
export const newRightsSentence = (rights: readonly string[]): string => `New rights: ${rights.join("; ")}.`

/** The part of the ring the download fills; the kernel's own steps after it share the rest. */
const downloadShare = 0.8
/** How many of the kernel's four own steps (check, prepare, approve, start) are done when an install stands at a step. */
const stepsDone: Partial<Record<StoreInstallStep, number>> = { checking: 0, preparing: 1, awaiting_approval: 2, queued: 3, starting: 3, installed: 4 }

/** How full the install ring is, 0 to 1, from measured bytes and finished steps only; null when there is nothing measured to show. */
export function storeInstallFraction(install: StoreInstallProgress): number | null {
  if (install.step === "downloading") {
    return install.totalBytes ? downloadShare * Math.min(1, install.receivedBytes / install.totalBytes) : null
  }
  const done = stepsDone[install.step]
  return done === undefined ? null : downloadShare + (1 - downloadShare) * (done / 4)
}

const isRecord = (v: unknown): v is Record<string, unknown> => v !== null && typeof v === "object" && !Array.isArray(v)
const str = (v: unknown): string => (typeof v === "string" ? v : "")
const optStr = (v: unknown): string | null => (typeof v === "string" && v.length > 0 ? v : null)
const safeIconUrl = /^data:image\/(?:png|svg\+xml);base64,[A-Za-z0-9+/]+={0,2}$/

function parsePublisher(raw: unknown): StorePublisherSummary {
  const r = isRecord(raw) ? raw : {}
  return {
    id: str(r.id),
    name: str(r.name) || str(r.id),
    keyId: str(r.key_id ?? r.keyId),
    verified: Boolean(r.verified),
  }
}

function parseStatus(raw: unknown): StoreAppInstallStatus {
  if (raw === "installed" || raw === "update_available") return raw
  return "not_installed"
}

function parseSummary(raw: unknown): StoreAppSummary | null {
  if (!isRecord(raw)) return null
  const appId = optStr(raw.app_id ?? raw.appId)
  if (!appId) return null
  const icon = optStr(raw.icon_data_url ?? raw.iconDataUrl)
  return {
    appId,
    displayName: str(raw.display_name ?? raw.displayName) || appId,
    summary: str(raw.summary),
    category: str(raw.category) || "Productivity",
    version: str(raw.version),
    publisher: parsePublisher(raw.publisher),
    runtimeEngine: str(raw.runtime_engine ?? raw.runtimeEngine),
    iconDataUrl: icon && safeIconUrl.test(icon) ? icon : null,
    status: parseStatus(raw.status),
    installationId: optStr(raw.installation_id ?? raw.installationId),
    installedVersion: optStr(raw.installed_version ?? raw.installedVersion),
    generation: optStr(raw.generation),
  }
}

function parseDetail(raw: unknown): StoreAppDetail | null {
  const base = parseSummary(raw)
  if (!base || !isRecord(raw)) return null
  const minProto = raw.min_kernel_protocol ?? raw.minKernelProtocol
  const reqFeat = raw.required_features ?? raw.requiredFeatures
  const pkgBytes = raw.package_bytes ?? raw.packageBytes
  const access = raw.access_summary ?? raw.accessSummary
  return {
    ...base,
    description: str(raw.description) || base.summary,
    minKernelProtocol: typeof minProto === "number" ? minProto : 0,
    requiredFeatures: Array.isArray(reqFeat) ? reqFeat.filter((x): x is string => typeof x === "string") : [],
    packageBytes: typeof pkgBytes === "number" ? pkgBytes : 0,
    accessSummary: Array.isArray(access) ? access.filter((x): x is string => typeof x === "string") : [],
  }
}

function sanitizeStoreCatalogListing(value: unknown): StoreCatalogListing | undefined {
  if (!isRecord(value) || !Array.isArray(value.apps)) return undefined
  const generated = value.generatedAtMs ?? value.generated_at_ms
  const expires = value.expiresAtMs ?? value.expires_at_ms
  const notConfigured = optStr(value.notConfiguredMessage)
  return {
    storeUrl: str(value.storeUrl ?? value.store_url),
    generatedAtMs: typeof generated === "number" && Number.isFinite(generated) ? generated : 0,
    expiresAtMs: typeof expires === "number" && Number.isFinite(expires) ? expires : 0,
    publisher: parsePublisher(value.publisher),
    apps: value.apps.map(parseSummary).filter((a): a is StoreAppSummary => a !== null),
    ...(notConfigured ? { notConfiguredMessage: notConfigured } : {}),
  }
}

/** Reads `kernel.store.catalog` (data/window-resources.ts): apps keep their place as the listing is read again. */
export const storeCatalogDecoder: ResourceDecoder<StoreCatalogListing> = {
  sanitize: sanitizeStoreCatalogListing,
  merge: (previous, next) => previous ? { ...next, apps: mergeById<StoreAppSummary>(app => app.appId)(previous.apps, next.apps) } : next,
}

/** Reads `kernel.store.app` (data/window-resources.ts). */
export const storeAppDetailDecoder: ResourceDecoder<StoreAppDetail> = {
  sanitize: value => parseDetail(value) ?? undefined,
  merge: mergeValue,
}

export async function listStoreApps(
  request: KernelRequester,
  options: { readonly query?: string; readonly category?: string } = {},
): Promise<StoreCatalogListing> {
  const response = await request({
    Store: {
      action: "list",
      ...(options.query ? { query: options.query } : {}),
      ...(options.category ? { category: options.category } : {}),
    },
  })
  const store = isRecord(response) && isRecord(response.Store) ? response.Store : null
  const result = store && isRecord(store.result) ? store.result : null
  if (result && result.kind === "not_configured") {
    return {
      storeUrl: "",
      generatedAtMs: 0,
      expiresAtMs: 0,
      publisher: { id: "", name: "", keyId: "", verified: false },
      apps: [],
      notConfiguredMessage: optStr(result.message) ?? "No Store is set up on this machine.",
    }
  }
  if (!result || result.kind !== "listed" || !Array.isArray(result.apps)) {
    throw new Error("Unexpected Store catalog response from machine")
  }
  return {
    storeUrl: str(result.store_url),
    generatedAtMs: typeof result.generated_at_ms === "number" ? result.generated_at_ms : 0,
    expiresAtMs: typeof result.expires_at_ms === "number" ? result.expires_at_ms : 0,
    publisher: parsePublisher(result.publisher),
    apps: result.apps.map(parseSummary).filter((a): a is StoreAppSummary => a !== null),
  }
}

export async function getStoreApp(
  request: KernelRequester,
  appId: string,
): Promise<{ readonly storeUrl: string; readonly app: StoreAppDetail }> {
  const response = await request({
    Store: { action: "get", app_id: appId },
  })
  const store = isRecord(response) && isRecord(response.Store) ? response.Store : null
  const result = store && isRecord(store.result) ? store.result : null
  const app = result && result.kind === "app" ? parseDetail(result.app) : null
  if (!result || !app) {
    throw new Error("Could not load App details from Store")
  }
  return { storeUrl: str(result.store_url), app }
}

/** The owner's running Store installs on a machine, and those that ended in the last minutes. */
export async function readStoreInstalls(request: KernelRequester): Promise<readonly StoreInstallProgress[]> {
  const response = await request({ Store: { action: "progress" } })
  const store = isRecord(response) && isRecord(response.Store) ? response.Store : null
  const result = store && isRecord(store.result) ? store.result : null
  if (!result || result.kind !== "progress" || !Array.isArray(result.installs)) {
    throw new Error("Unexpected Store install progress response from machine")
  }
  return result.installs.flatMap((raw): StoreInstallProgress[] => {
    if (!isRecord(raw)) return []
    const appId = optStr(raw.app_id), requestId = optStr(raw.request_id)
    const step = installSteps.find(known => known === raw.step)
    if (!appId || !requestId || !step) return []
    return [{
      appId, requestId, step,
      receivedBytes: typeof raw.received_bytes === "number" ? raw.received_bytes : 0,
      totalBytes: typeof raw.total_bytes === "number" && raw.total_bytes > 0 ? raw.total_bytes : null,
      failure: optStr(raw.failure),
      version: optStr(raw.version),
      newRights: Array.isArray(raw.new_rights) ? raw.new_rights.filter((right): right is string => typeof right === "string" && right.length > 0) : [],
    }]
  })
}

export async function installStoreApp(
  request: KernelRequester,
  options: { readonly appId: string; readonly version?: string; readonly requestId: string; readonly sessionId?: string },
): Promise<StoreInstallOperation> {
  const response = await request({
    Store: {
      action: "install",
      app_id: options.appId,
      ...(options.version ? { version: options.version } : {}),
      request_id: options.requestId,
      ...(options.sessionId ? { session_id: options.sessionId } : {}),
    },
  })
  const store = isRecord(response) && isRecord(response.Store) ? response.Store : null
  const result = store && isRecord(store.result) ? store.result : null
  const op = result && result.kind === "install_started" && isRecord(result.operation) ? result.operation : null
  if (!op) {
    throw new Error("Could not start App installation")
  }
  return {
    requestId: str(op.request_id) || options.requestId,
    phase: str(op.phase) || "preparing",
    installationId: optStr(op.installation_id),
    generation: optStr(op.generation),
    interactionId: optStr(op.interaction_id),
    failure: optStr(op.failure),
  }
}
