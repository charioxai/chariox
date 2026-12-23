import { randomBytes } from "node:crypto"
import os from "node:os"
import path from "node:path"
import { mkdir, readFile, writeFile, rename, chmod } from "node:fs/promises"
import type { ThemeName } from "./theme-registry.js"

const FORBIDDEN_RECORD_KEYS = new Set(["__proto__", "constructor", "prototype"])

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function isSafeRecordKey(key: string): boolean {
  return typeof key === "string" && key.length > 0 && !FORBIDDEN_RECORD_KEYS.has(key)
}

function ownEntry<T>(record: Record<string, T> | undefined, key: string): T | undefined {
  if (!record || !isSafeRecordKey(key) || !Object.hasOwn(record, key)) return undefined
  return record[key]
}

export type CharioxPreferences = {
  providers?: Record<string, ProviderPreferences>
  relay?: RelayPreferences
  ui?: UiPreferences
  roomWorkflowPaneDismissed?: Record<string, boolean>
  sessions?: Record<string, SessionPreferences>
}

export type RelayPreferences = {
  cloud?: RelayCloudProfile | null
}

export type RelayCloudProfile = {
  apiUrl: string
  email: string
  accountId: string
  userId: string
  accountSlug: string
  realmId: string
  relayUrl: string
  issuerId: string
  clientId?: string
  clientAlias?: string
  machineId?: string
  kernelId?: string
  kernelEnrolled?: boolean
  tokenExpiresAtMs?: number
}

export type ProviderPreferences = {
  model?: string
  effort?: string
}

export type MultiAgentResponseLayout = "individual" | "split"

export type UiPreferences = {
  multiAgentResponseLayout?: MultiAgentResponseLayout
  maxAgentsPerScreen?: number
  theme?: ThemeName
  hiddenRemoteKernelIds?: string[]
}

export type SessionPreferences = {
  promptHistory?: string[]
  promptDraft?: string
}

export const DEFAULT_MAX_AGENTS_PER_SCREEN = 6
let preferencesSaveQueue: Promise<void> = Promise.resolve()

export function resolveMaxAgentsPerScreen(value?: number | null) {
  if (!Number.isFinite(value)) {
    return DEFAULT_MAX_AGENTS_PER_SCREEN
  }
  return Math.max(1, Math.floor(Number(value)))
}

export function mergeUiPreferences(
  current: CharioxPreferences,
  next: UiPreferences,
): CharioxPreferences {
  return {
    ...current,
    ui: {
      ...(current.ui ?? {}),
      ...next,
    },
  }
}

export function mergeSessionPromptHistory(
  current: CharioxPreferences,
  sessionId: string,
  entries: readonly string[],
): CharioxPreferences {
  if (!isSafeRecordKey(sessionId)) return current
  const existing = ownEntry(current.sessions, sessionId)
  return {
    ...current,
    sessions: {
      ...(current.sessions ?? {}),
      [sessionId]: {
        ...(existing ?? {}),
        promptHistory: normalizePromptHistoryEntries(entries),
      },
    },
  }
}

export function mergeSessionPromptState(
  current: CharioxPreferences,
  sessionId: string,
  next: {
    promptHistory?: readonly string[]
    promptDraft?: string | null
  },
): CharioxPreferences {
  if (!isSafeRecordKey(sessionId)) return current
  const existing = ownEntry(current.sessions, sessionId)
  const promptDraft = normalizePromptDraftEntry(next.promptDraft)
  return {
    ...current,
    sessions: {
      ...(current.sessions ?? {}),
      [sessionId]: {
        ...(existing ?? {}),
        ...(next.promptHistory ? { promptHistory: normalizePromptHistoryEntries(next.promptHistory) } : {}),
        ...(next.promptDraft !== undefined ? { promptDraft: promptDraft ?? "" } : {}),
      },
    },
  }
}

export function sessionPromptHistoryEntries(
  current: CharioxPreferences,
  sessionId: string,
): string[] {
  return normalizePromptHistoryEntries(ownEntry(current.sessions, sessionId)?.promptHistory ?? [])
}

export function sessionPromptDraftEntry(
  current: CharioxPreferences,
  sessionId: string,
): string {
  return normalizePromptDraftEntry(ownEntry(current.sessions, sessionId)?.promptDraft) ?? ""
}

export async function loadPreferences() {
  try {
    const filePath = preferencesPath()
    const raw = JSON.parse(await readFile(filePath, "utf8")) as unknown
    const safe = sanitizePreferences(raw)
    if (JSON.stringify(raw) !== JSON.stringify(safe)) await writePreferences(filePath, safe)
    await chmod(filePath, 0o600)
    return safe
  } catch {
    return {} as CharioxPreferences
  }
}

export async function saveProviderPreferences(provider: string, next: ProviderPreferences) {
  if (!isSafeRecordKey(provider)) return
  await updatePreferences((current) => ({
    ...current,
    providers: {
      ...(current.providers ?? {}),
      [provider]: {
        ...(ownEntry(current.providers, provider) ?? {}),
        ...next,
      },
    },
  }))
}

export async function saveUiPreferences(next: UiPreferences) {
  await updatePreferences((current) => mergeUiPreferences(current, next))
}

export function mergeRelayCloudProfile(
  current: CharioxPreferences,
  profile: RelayCloudProfile | null,
): CharioxPreferences {
  return {
    ...current,
    relay: {
      ...(current.relay ?? {}),
      cloud: publicRelayCloudProfile(profile),
    },
  }
}

export function relayCloudProfile(
  current: CharioxPreferences,
): RelayCloudProfile | null {
  return current.relay?.cloud ?? null
}

export async function saveRelayCloudProfile(profile: RelayCloudProfile | null) {
  const current = (await loadPreferences()).relay?.cloud
  const owner = (value: RelayCloudProfile | null | undefined) => JSON.stringify([value?.apiUrl, value?.userId, value?.accountId, value?.realmId])
  if (owner(current) !== owner(profile)) await (await import("./client-view-cache.js")).clearClientViews()
  await updatePreferences((current) => mergeRelayCloudProfile(current, profile))
}

export async function saveSessionPromptHistory(sessionId: string, entries: readonly string[]) {
  await updatePreferences((current) => mergeSessionPromptHistory(current, sessionId, entries))
}

export async function saveSessionPromptState(
  sessionId: string,
  next: {
    promptHistory?: readonly string[]
    promptDraft?: string | null
  },
) {
  await updatePreferences((current) => mergeSessionPromptState(current, sessionId, next))
}

export function preferencesPath() {
  const explicitHome = process.env.CHARIOX_HOME?.trim()
  if (explicitHome) return path.join(explicitHome, "config.json")
  const xdg = process.env.XDG_CONFIG_HOME?.trim()
  if (xdg) {
    return path.join(xdg, "chariox", "config.json")
  }
  return path.join(os.homedir(), ".chariox", "config.json")
}

async function updatePreferences(
  apply: (current: CharioxPreferences) => CharioxPreferences,
) {
  preferencesSaveQueue = preferencesSaveQueue
    .catch(() => {
      // Preserve the queue after prior save failures.
    })
    .then(async () => {
      const filePath = preferencesPath()
      const current = await loadPreferences()
      const next = apply(current)
      await writePreferences(filePath, sanitizePreferences(next))
    })
  await preferencesSaveQueue
}

function normalizePromptHistoryEntries(entries: readonly string[]) {
  return entries
    .filter((entry): entry is string => typeof entry === "string")
    .map((entry) => entry.trimEnd())
    .filter((entry) => entry.length > 0)
}

function normalizePromptDraftEntry(entry: unknown) {
  if (typeof entry !== "string") {
    return null
  }
  return entry
    .replace(/\r\n/g, "\n")
    .replace(/\r/g, "\n")
}

export function publicRelayCloudProfile(profile: RelayCloudProfile | null | undefined): RelayCloudProfile | null {
  if (!isPlainRecord(profile)) return null
  const keys = ["apiUrl", "email", "accountId", "userId", "accountSlug", "realmId", "relayUrl", "issuerId", "clientId", "clientAlias", "machineId", "kernelId", "kernelEnrolled", "tokenExpiresAtMs"] as const
  return Object.fromEntries(keys.filter(key => Object.hasOwn(profile, key) && profile[key] !== undefined).map(key => [key, profile[key]])) as RelayCloudProfile
}
function sanitizePreferences(current: unknown): CharioxPreferences {
  if (!isPlainRecord(current)) return {}
  const preferences = current as CharioxPreferences
  if (preferences.relay === undefined) return preferences
  if (!isPlainRecord(preferences.relay)) {
    const { relay: _malformed, ...rest } = preferences
    return rest
  }
  return { ...preferences, relay: { ...preferences.relay, cloud: publicRelayCloudProfile(preferences.relay.cloud) } }
}
async function writePreferences(filePath: string, preferences: CharioxPreferences) {
  await mkdir(path.dirname(filePath), { recursive: true, mode: 0o700 })
  const temporary = `${filePath}.${process.pid}.${randomBytes(8).toString("hex")}.tmp`
  try {
    await writeFile(temporary, JSON.stringify(preferences, null, 2), { mode: 0o600, flag: "wx" })
    await rename(temporary, filePath)
  } finally {
    const { rm } = await import("node:fs/promises")
    await rm(temporary, { force: true })
  }
}

export async function saveRoomWorkflowPaneDismissed(key: string, closed: boolean) {
  if (!isSafeRecordKey(key)) return
  await updatePreferences(current => {
    const dismissed = { ...current.roomWorkflowPaneDismissed }
    if (closed) dismissed[key] = true
    else delete dismissed[key]
    return { ...current, roomWorkflowPaneDismissed: dismissed }
  })
}
