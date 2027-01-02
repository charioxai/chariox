// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The resources of the client data layer (docs/CLIENT_DATA_PLANE.md section 5), in the order of the inventory. A slice that moves a window's data onto the layer adds its resources here.
import type { KernelEntry, PendingKernelRemoval } from "../control-plane/control-plane.js"
import type { KernelId } from "../platform/kernel-link.js"
import { inventorySnapshotSupported, type PublicSnapshot } from "../inventory/public-snapshot.js"
import { readCatalog, type LaunchCatalog, type LaunchWorktrees } from "../launch/launch-data.js"
import { readStoredProviderRegistry, type ProviderCatalog } from "../launch/provider-catalog.js"
import type { KernelLaunch } from "../navigator/launch-store.js"
import type { PromptAgentConfiguration } from "../prompt/prompt-service.js"
import { parseSessionHistoryBlobContentResponse, parseSessionHistoryOutlineResponse } from "../room/history.js"
import type { RoomViewSnapshot } from "../room/room-session.js"
import { mergeById, mergeValue } from "./merge.js"
import { noParams, pathParams, roomParams, defineResource, type AnyResource } from "./resource.js"
import type { RoomTerminalDriver, RoomTerminalOutcome, RoomTerminalStatus, RoomTerminalSummary, TerminalActor } from "@chariox/kernel-client/room-terminal-types"
import { isRecord, serializedSize, text, withoutSecretShapedFields } from "./sanitize.js"
import { remoteJobPolicyResource } from "../room/remote-jobs.js"
import { offloadWithoutAskingResource } from "../machine-acquisition/kernel-machine-acquisition.js"
import { browserH264Resource } from "../browser-video/kernel-browser-h264.js"
import { usageLimitResumeResource } from "../usage-limit/kernel-usage-limit-resume.js"
import { assistantToolLoadingResource, roomAgentToolLoadingResource } from "../tool-loading/kernel-tool-loading.js"
import { roomWorkflowsResource } from "../room/room-workflows.js"
import { withoutGap } from "../room/transcript-gap.js"
import { deviceLockResource } from "../device/kernel-lock.js"
import { ownerViewResource } from "./owner-view.js"
import { agentInstructionsResource } from "../agents/agent-instructions.js"
import { agentsSearchResource } from "../agents/agents-search.js"
import { personInboxResource } from "../notification-center/person-inbox.js"
import { skillsCatalogResource } from "../skills/skills-catalog.js"
import { deviceAreasResource, deviceLocationResource, deviceCameraResource } from "../device/device-feeds.js"
import { kernelAccessGrantsResource } from "../passkeys/kernel-access-grants.js"
import type { SliceRecord } from "@chariox/kernel-transport/slice-requests"
import { personDocResource } from "../person-doc/person-doc-resource.js"
import { componentUpdatesResource } from "../component-updates/component-updates.js"
import { phoneStatusResource } from "../phone/kernel-phone.js"
import { messagesStatusResource } from "../messages/kernel-messages.js"
import type { KernelSources } from "../watcher-sources.js"
import { windowResources } from "./window-resources.js"

/**
 * A kernel as the layer remembers it: who it is and what was last heard of it. The last known presence carries the time it was
 * confirmed, so a page draws it at once and reads its age; the directory then settles it.
 */
export type RememberedKernelEntry = Omit<KernelEntry, "presence" | "lastSeenAt"> & {
  readonly lastPresence?: "online" | "offline"
  /** When `lastPresence` was last confirmed (ms since the epoch, this client's clock). */
  readonly presenceAt?: number
  /**
   * Its running machine's list confirmed it stopped while this was Cloud's newest heartbeat for it (null: none): the next page keeps
   * the verdict until a newer heartbeat, a list naming it, or its ready link.
   */
  readonly stoppedHeartbeatAt?: number | null
  /** Last confirmed kernel protocol version so reconnects keep protocol-gated capabilities like Assistants. */
  readonly lastProtocol?: number
}

const issuers: readonly string[] = ["cloud", "kernel", "local", "pasted"]

export const kernelsResource = defineResource<readonly RememberedKernelEntry[], undefined>({
  name: "kernels", scope: "cloud", params: noParams, cache: "persist", maxBytes: 64 * 1024, schema: 1, revision: "cloud-directory", feed: null,
  owners: ["sidebar", "new-room", "machine-chip", "assistants"],
  sanitize: value => {
    if (!Array.isArray(value) || value.length > 64) return undefined
    return value.flatMap((entry): RememberedKernelEntry[] => {
      if (!isRecord(entry) || !text(entry.kernelId) || typeof entry.displayName !== "string" || entry.displayName.trim() === "" || !issuers.includes(String(entry.issuer))) return []
      return [{
        kernelId: entry.kernelId as KernelEntry["kernelId"], displayName: entry.displayName, issuer: entry.issuer as KernelEntry["issuer"],
        machineId: text(entry.machineId), machineName: text(entry.machineName), ...(entry.shared === true ? { shared: true } : {}),
        ...(entry.lastPresence === "online" || entry.lastPresence === "offline") && typeof entry.presenceAt === "number" && Number.isFinite(entry.presenceAt) ? { lastPresence: entry.lastPresence, presenceAt: entry.presenceAt } : {},
        ...entry.stoppedHeartbeatAt === null || typeof entry.stoppedHeartbeatAt === "number" && Number.isFinite(entry.stoppedHeartbeatAt) ? { stoppedHeartbeatAt: entry.stoppedHeartbeatAt } : {},
        ...typeof entry.lastProtocol === "number" && Number.isInteger(entry.lastProtocol) && entry.lastProtocol > 0 ? { lastProtocol: entry.lastProtocol } : {},
      }]
    })
  },
  merge: mergeById(entry => entry.kernelId),
})

export const pendingKernelRemovalsResource = defineResource<readonly PendingKernelRemoval[], undefined>({
  name: "pending_kernel_removals", scope: "cloud", params: noParams, cache: "memory",
  maxBytes: 64 * 1024, schema: 1, revision: "cloud-directory", feed: null, owners: ["settings", "machines"],
  sanitize: value => Array.isArray(value) ? value.flatMap((entry): PendingKernelRemoval[] => {
    if (!isRecord(entry) || !text(entry.targetId) || !text(entry.kernelName) ||
      typeof entry.removedAt !== "string" || !Number.isFinite(Date.parse(entry.removedAt)) ||
      typeof entry.undoUntil !== "string" || !Number.isFinite(Date.parse(entry.undoUntil))) return []
    return [{ targetId: String(entry.targetId), kernelName: String(entry.kernelName), removedAt: entry.removedAt, undoUntil: entry.undoUntil }]
  }) : undefined,
  merge: mergeById(entry => entry.targetId),
})

export const roomListResource = defineResource<PublicSnapshot, undefined>({
  name: "room_list", scope: "kernel", params: noParams, cache: "persist", maxBytes: 4 * 1024 * 1024, schema: 1, revision: "kernel-feed", feed: "room_list",
  owners: ["sidebar", "project", "room", "new-room"],
  sanitize: value => {
    const snapshot: unknown = withoutSecretShapedFields(value)
    // A list that is only a page of the kernel's Rooms is not remembered: a window would show a partial tree.
    if (!inventorySnapshotSupported(snapshot) || snapshot.sessions_next_cursor) return undefined
    if (snapshot.sessions_total !== undefined && snapshot.sessions_total !== snapshot.sessions.length) return undefined
    if (!(snapshot.projects ?? []).every(project => typeof project.name === "string" && project.name.trim() !== "")) return undefined
    return snapshot
  },
  merge: mergeValue,
})

/** Rooms whose last view is remembered, newest first; the oldest are forgotten beyond this. */
export const roomViewLimit = 30
export const roomViewBlockLimit = 50
const roomViewMaxBytes = 256 * 1024

const validAgent = (agent: unknown): boolean => isRecord(agent) && typeof agent.id === "string" && typeof agent.name === "string" && typeof agent.provider === "string" && typeof agent.model === "string"
  && typeof agent.unread === "boolean" && ["working", "idle", "unread", "waiting", "error"].includes(String(agent.status)) && Array.isArray(agent.banners)

function validTranscript(id: string, value: unknown): boolean {
  if (!isRecord(value) || !Array.isArray(value.turns) || typeof value.revision !== "string" || !isRecord(value.blobs) || !isRecord(value.blobErrors) || !Array.isArray(value.loadingBlobs)) return false
  parseSessionHistoryOutlineResponse({ SessionHistoryOutline: { agents: [{ agent_id: id, turns: value.turns, next_cursor: value.cursor }] } })
  return true
}

type Transcript = RoomViewSnapshot["transcripts"][string]
const blocksOf = (turn: Transcript["turns"][number]) => Math.max(1, (turn.entries?.length ?? 0) + (turn.blobs?.length ?? 0))

/** The newest turns of one agent that fit `roomViewBlockLimit` blocks (always at least the newest), with blob references only. Turns before a gap are not remembered. */
function newestBlocks(loaded: Transcript): Transcript {
  const transcript = withoutGap(loaded)
  let blocks = 0, first = transcript.turns.length
  while (first > 0 && (blocks + blocksOf(transcript.turns[first - 1]!) <= roomViewBlockLimit || first === transcript.turns.length)) { blocks += blocksOf(transcript.turns[first - 1]!); first-- }
  const turns = transcript.turns.slice(first)
  // The live session owns loaded contents. A remembered outline can fetch them again when the reader reaches them.
  const kept = { ...transcript, turns, blobs: {}, paging: false, loadingBlobs: [], blobErrors: {}, error: null }
  // The cursor reaches the turns before the oldest one loaded, which are no longer these: a trimmed transcript gets its cursor back from the kernel's first page.
  return first > 0 ? { ...kept, cursor: null, partial: true } : kept
}

export const roomViewResource = defineResource<RoomViewSnapshot, { readonly roomId: string }>({
  name: "room.view", scope: "room", params: roomParams, cache: "persist", maxBytes: roomViewMaxBytes, limit: roomViewLimit, schema: 1, revision: "session-events", feed: "room_view",
  owners: ["room"],
  sanitize: value => {
    try {
      if (!isRecord(value) || typeof value.title !== "string" || !Array.isArray(value.agents) || !isRecord(value.transcripts)) return undefined
      if (!value.agents.every(validAgent) || !Object.entries(value.transcripts).every(([id, transcript]) => validTranscript(id, transcript))) return undefined
      // Questions, grants, trigger controls and a usage-limit decision are live authority, never remembered (a stop can change in another client while this one is away); the queued prompts are the person's own words.
      const agents = (value.agents as RoomViewSnapshot["agents"]).map(({ usageLimit: _live, ...agent }) => ({ ...agent, banners: agent.banners.filter(banner => banner.queuedPromptId !== undefined), interactions: [], decisions: [] }))
      const loaded = value.transcripts as RoomViewSnapshot["transcripts"]
      const transcripts = Object.fromEntries(Object.entries(loaded).map(([id, transcript]) => [id, newestBlocks(transcript)]))
      const snapshot: RoomViewSnapshot = { title: value.title, agents, transcripts }
      // Measure each outline turn once. Removing the oldest also removes the comma before the next turn.
      const histories = Object.entries(transcripts).map(([id, transcript]) => {
        const sizes = transcript.turns.map(serializedSize)
        const header = serializedSize({ ...transcript, turns: [] })
        return { id, sizes, header, size: header + sizes.reduce((n, size) => n + size, 0) + Math.max(0, sizes.length - 1) }
      })
      let size = serializedSize({ ...snapshot, transcripts: {} }) + Math.max(0, histories.length - 1)
      for (const history of histories) size += serializedSize(history.id) + 1 + history.size
      while (size > roomViewMaxBytes) {
        const [longest] = histories.sort((a, b) => b.sizes.length - a.sizes.length)
        if (!longest || longest.sizes.length <= 1) {
          // One very long turn can still fill the whole Room cache. Keep its prompt and latest summary.
          for (const history of histories.sort((a, b) => b.size - a.size)) {
            const transcript = transcripts[history.id]!
            const brief = { ...transcript, partial: true as const, revision: "", turns: transcript.turns.map(({ entries: _entries, blobs: _blobs, ...turn }) => turn) }
            transcripts[history.id] = brief
            size += serializedSize(brief) - history.size
            if (size <= roomViewMaxBytes) break
          }
          if (size > roomViewMaxBytes) return undefined
          break
        }
        const transcript = transcripts[longest.id]!
        const trimmed = { ...transcript, turns: transcript.turns.slice(1), cursor: null, partial: true as const }
        const header = transcript.partial && transcript.cursor === null ? longest.header : serializedSize({ ...trimmed, turns: [] })
        const delta = header - longest.header - longest.sizes.shift()! - 1
        size += delta
        longest.size += delta
        longest.header = header
        transcripts[longest.id] = trimmed
      }
      // Never evict an outline to save text. Spend only the remaining space on complete
      // newest replies, so reopening at the bottom need not flash a truncated answer.
      for (const [id, transcript] of Object.entries(transcripts)) {
        const output = transcript.turns.at(-1)?.blobs?.filter(blob => blob.kind === "provider_output")
        if (!output?.length || output.reduce((n, blob) => n + blob.total_chars, 0) > roomViewMaxBytes - size) continue
        const contents = loaded[id]!.blobs
        if (!output.every(blob => contents[blob.blob_id]?.entries?.length)) continue
        const blobs = Object.fromEntries(output.map(({ blob_id }) => {
          const content = contents[blob_id]!
          parseSessionHistoryBlobContentResponse({ SessionHistoryBlobContent: { ...content, blob_id } }, blob_id)
          return [blob_id, content]
        }))
        const extra = serializedSize(blobs) - 2 // Replaces the empty object in the measured header.
        if (size + extra > roomViewMaxBytes) continue
        size += extra
        transcripts[id] = { ...transcript, blobs }
      }
      return withoutSecretShapedFields(snapshot)
    } catch { return undefined }
  },
  merge: mergeValue,
})

/** Only models a launch can offer are kept: deprecated ones and each variant's settings are not needed to show a choice. */
function compactCatalog(catalog: ProviderCatalog): ProviderCatalog {
  const connected = new Set(catalog.connected)
  return {
    ...catalog,
    all: catalog.all.filter(provider => connected.has(provider.id)).map(provider => ({
      ...provider,
      models: Object.fromEntries(Object.entries(provider.models).filter(([, model]) => model.status !== "deprecated")
        .map(([id, model]) => [id, { ...model, variants: Object.fromEntries(Object.keys(model.variants ?? {}).map(variant => [variant, {}])) }])),
    })),
  }
}

function launchCatalogOf(value: unknown): LaunchCatalog | null {
  const entry = isRecord(value) ? value : null, catalog = readCatalog(entry?.catalog)
  if (!entry || !catalog) return null
  const providers = readStoredProviderRegistry(entry.providers)
  return {
    catalog: compactCatalog(catalog),
    accounts: Array.isArray(entry.accounts) ? entry.accounts : null,
    revisions: isRecord(entry.revisions) ? entry.revisions : null,
    ...(providers ? { providers } : {}),
  } as unknown as LaunchCatalog
}

/** What a New Room needs from a kernel (defaults, providers with models and accounts, Projects, the launch worktree and its list). */
function sanitizedLaunch(value: unknown): Partial<KernelLaunch> | undefined {
  if (!isRecord(value)) return undefined
  const launch: { -readonly [Key in keyof KernelLaunch]?: KernelLaunch[Key] } = {}
  const defaults = isRecord(value.defaults) ? value.defaults : null
  if (defaults) launch.defaults = { provider: text(defaults.provider), model: text(defaults.model), effort: text(defaults.effort) }
  if (isRecord(value.target)) launch.target = value.target
  if (Array.isArray(value.projects)) launch.projects = value.projects.filter(project => typeof (isRecord(project) ? project.id : undefined) === "string") as KernelLaunch["projects"]
  const catalog = launchCatalogOf(value.catalog)
  if (catalog) launch.catalog = catalog
  if (isRecord(value.accountCatalogs)) {
    launch.accountCatalogs = Object.fromEntries(Object.entries(value.accountCatalogs).flatMap(([key, entry]) => {
      const found = launchCatalogOf(entry)
      try {
        const scope: unknown = JSON.parse(key)
        return Array.isArray(scope) && (scope.length === 2 || scope.length === 3) && scope.every(part => typeof part === "string") && found ? [[key, found]] : []
      } catch { return [] }
    }))
  }
  if (isRecord(value.agentConfigurations)) launch.agentConfigurations = Object.fromEntries(Object.entries(value.agentConfigurations).filter(([, entry]) => {
    const config = isRecord(entry) ? entry : null
    return config && ["accountProfile", "worktree", "provider", "model", "effort"].every(key => typeof config[key] === "string") && ["build", "plan"].includes(String(config.mode)) && ["required", "yolo"].includes(String(config.permission)) && (config.workspaceId === undefined || typeof config.workspaceId === "string") && (config.workerKernelId === undefined || typeof config.workerKernelId === "string")
  })) as Readonly<Record<string, PromptAgentConfiguration>>
  if (isRecord(value.workspaceWorktrees)) launch.workspaceWorktrees = Object.fromEntries(Object.entries(value.workspaceWorktrees).filter(([key, entry]) => isRecord(entry) && entry.workspaceId === key && typeof entry.empty === "boolean" && Array.isArray(entry.list) && entry.list.every(item => typeof (isRecord(item) ? item.path : undefined) === "string"))) as Readonly<Record<string, LaunchWorktrees>>
  if (isRecord(value.worktrees) && typeof value.worktrees.workspaceId === "string" && typeof value.worktrees.empty === "boolean" && Array.isArray(value.worktrees.list)) launch.worktrees = value.worktrees as unknown as KernelLaunch["worktrees"]
  if (isRecord(value.roomNames)) launch.roomNames = Object.fromEntries(Object.entries(value.roomNames).filter(([key, entry]) => key.length > 0 && typeof entry === "string" && entry.length > 0)) as Readonly<Record<string, string>>
  return withoutSecretShapedFields(launch)
}

export const launchCatalogResource = defineResource<Partial<KernelLaunch>, undefined>({
  name: "launch.catalog", scope: "kernel", params: noParams, cache: "persist", maxBytes: 512 * 1024, schema: 2, revision: "kernel-feed", feed: "provider_catalog",
  owners: ["new-room"],
  sanitize: sanitizedLaunch,
  merge: mergeValue,
})

/** A lookup of an ambiguous path named in a transcript. Only existence stays in memory. */
export const filesExistenceResource = defineResource<boolean, { readonly path: string }>({
  name: "files.existence", scope: "kernel", params: pathParams, cache: "memory", maxBytes: 16, limit: 256, schema: 1, revision: "kernel-poll", feed: null,
  owners: ["room"],
  sanitize: value => typeof value === "boolean" ? value : undefined,
  merge: mergeValue,
})

/** How opening an installed App behaves: focus the existing window (`single`) or open another instance (`multiple`). */
export type AppWindowMode = "single" | "multiple"

/** Normalizes manifest / kernel `windowMode` values (`single` | `singleton` | `multiple` | `multi`). */
export function readAppWindowMode(value: unknown): AppWindowMode | undefined {
  if (value === "multiple" || value === "multi") return "multiple"
  if (value === "single" || value === "singleton") return "single"
  return undefined
}

export function entryWindowMode(entry: Record<string, unknown>): AppWindowMode | undefined {
  const release = isRecord(entry.active_release) ? entry.active_release : null
  const releaseUi = release && isRecord(release.ui) ? release.ui : null
  const entryUi = isRecord(entry.ui) ? entry.ui : null
  return readAppWindowMode(entry.window_mode ?? entry.windowMode ?? entryUi?.window_mode ?? entryUi?.windowMode ?? release?.window_mode ?? release?.windowMode ?? releaseUi?.window_mode ?? releaseUi?.windowMode)
}

/** Whether an App installation declares a UI view; false for headless/background Apps (protocol 1040). */
export function entryHasView(entry: Record<string, unknown>): boolean {
  if (entry.has_view === false || entry.hasView === false) return false
  const release = isRecord(entry.active_release) ? entry.active_release : null
  if (release && (release.has_view === false || release.hasView === false)) return false
  return true
}

/** Human-readable App name: always prefers the signed `displayName`, and derives a clean title from a bundle id
 * when absent so raw reverse-DNS ids like `com.chariox.github-events` never appear on tiles. */
export function appDisplayName(displayName: string | null | undefined, appId: string): string {
  const explicit = typeof displayName === "string" ? displayName.trim() : ""
  if (explicit.length > 0) return explicit
  const trimmed = appId.trim()
  if (!trimmed) return "App"
  if (/\s/.test(trimmed)) return trimmed
  const parts = trimmed.split(".")
  let segment = trimmed
  for (let i = parts.length - 1; i >= 0; i -= 1) {
    if (parts[i]!.length > 0) { segment = parts[i]!; break }
  }
  const rawWords = segment.replace(/([a-z0-9])([A-Z])/g, "$1 $2").split(/[-_\s]+/)
  let out = ""
  for (let i = 0; i < rawWords.length; i += 1) {
    const word = rawWords[i]!
    if (word.length === 0) continue
    const formatted = word.toLowerCase() === "github" ? "GitHub" : word[0]!.toUpperCase() + word.slice(1)
    out = out.length === 0 ? formatted : `${out} ${formatted}`
  }
  return out.length > 0 ? out : "App"
}

/** An installed App a Room can open a view of. */
export interface RoomApp { readonly installationId: string; readonly name: string; readonly windowMode?: AppWindowMode }

/** The Apps with a view a Room's menu offers, in the kernel's order. */
export const roomAppsResource = defineResource<readonly RoomApp[], { readonly roomId: string }>({
  name: "room.apps", scope: "room", params: roomParams, cache: "persist", maxBytes: 64 * 1024, schema: 1, revision: "kernel-feed", feed: "app_installations",
  owners: ["room"],
  sanitize: value => {
    const item = (installationId: string, name: string, windowMode?: AppWindowMode): RoomApp => windowMode ? { installationId, name, windowMode } : { installationId, name }
    if (Array.isArray(value)) return value.filter((app): app is RoomApp => isRecord(app) && text(app.installationId) !== null && text(app.name) !== null && entryHasView(app)).map(app => item(app.installationId, app.name.includes(".") && !/\s/.test(app.name) ? appDisplayName(null, app.name) : app.name.trim(), readAppWindowMode(app.windowMode)))
    if (!isRecord(value) || !Array.isArray(value.installations)) return undefined
    return value.installations.flatMap((entry): RoomApp[] => {
      if (!isRecord(entry) || !text(entry.installation_id) || !text(entry.app_id) || !isRecord(entry.active_release) || !entryHasView(entry)) return []
      const release = entry.active_release
      return [item(entry.installation_id as string, appDisplayName(text(entry.display_name) ?? text(release.display_name), entry.app_id as string), entryWindowMode(entry))]
    })
  },
  merge: mergeById(app => app.installationId),
})

/** A manifest-declared App deep-link pattern (`ui.links`): canonical route plus optional HTTPS external URL matcher. */
export interface AppLinkPattern {
  readonly route: string
  readonly external?: string
  readonly title?: string
}

function readAppLinks(raw: unknown): readonly AppLinkPattern[] | undefined {
  if (!Array.isArray(raw)) return undefined
  const out: AppLinkPattern[] = []
  for (const item of raw) {
    if (out.length >= 16 || !isRecord(item)) continue
    const route = text(item.route), external = text(item.external), title = text(item.title)
    if (!route || !route.startsWith("/") || route.length > 256 || route.includes("..")) continue
    if (external !== null && (!external.startsWith("https://") || external.length > 256)) continue
    out.push({ route, ...(external ? { external } : {}), ...(title ? { title: title.slice(0, 80) } : {}) })
  }
  return out.length > 0 ? out : undefined
}

function entryAppLinks(entry: Record<string, unknown>): readonly AppLinkPattern[] | undefined {
  const release = isRecord(entry.active_release) ? entry.active_release : null
  const releaseUi = release && isRecord(release.ui) ? release.ui : null
  const entryUi = isRecord(entry.ui) ? entry.ui : null
  return readAppLinks(entry.links ?? entryUi?.links ?? release?.links ?? releaseUi?.links)
}

/** An installed App as the Desktop's tile shows it: the name and logo its signed package declares. */
export interface DesktopApp {
  readonly installationId: string
  readonly appId: string
  readonly name: string
  readonly icon: string | null
  readonly windowMode?: AppWindowMode
  readonly links?: readonly AppLinkPattern[]
  readonly channel?: "dev" | "release"
  readonly devRoomId?: string | null
  readonly generation?: string
}

/** A logo a tile may draw: the PNG or SVG `data:` URL the kernel builds from the verified package, and nothing else. */
export const appLogoDataUrl = /^data:image\/(?:png|svg\+xml);base64,[A-Za-z0-9+/]+={0,2}$/

const readAppChannel = (value: unknown): "dev" | "release" | undefined =>
  value === "dev" || value === "release" ? value : undefined

/** Fixed canonical order for Chariox built-in Apps so every machine shows them in the same order regardless of installation UUID. */
const BUILTIN_DESKTOP_APP_ORDER: Readonly<Record<string, number>> = {
  "com.chariox.mail": 0,
  "com.chariox.calendar": 1,
  "com.chariox.contacts": 2,
  "com.chariox.phone": 3,
  "com.chariox.camera": 4,
  "com.chariox.files": 5,
}

/** Deterministic order for built-in desktop Apps: Chariox built-in Apps always appear first in a fixed order, followed by other Apps in their existing order. */
export function sortDesktopApps(apps: readonly DesktopApp[]): readonly DesktopApp[] {
  let ordered = true
  let prevRank = -1
  for (let index = 0; index < apps.length; index += 1) {
    const rank = BUILTIN_DESKTOP_APP_ORDER[apps[index]!.appId] ?? Number.MAX_SAFE_INTEGER
    if (rank < prevRank || (rank !== Number.MAX_SAFE_INTEGER && rank === prevRank && apps[index]!.installationId.localeCompare(apps[index - 1]!.installationId, "en") < 0)) {
      ordered = false
      break
    }
    prevRank = rank
  }
  if (ordered) return apps
  return [...apps].sort((left, right) => {
    const lr = BUILTIN_DESKTOP_APP_ORDER[left.appId] ?? Number.MAX_SAFE_INTEGER
    const rr = BUILTIN_DESKTOP_APP_ORDER[right.appId] ?? Number.MAX_SAFE_INTEGER
    if (lr !== rr) return lr - rr
    if (lr !== Number.MAX_SAFE_INTEGER) return left.installationId.localeCompare(right.installationId, "en")
    return 0
  })
}

const mergeDesktopAppsById = mergeById<DesktopApp>(app => app.installationId)
const mergeDesktopApps = (previous: readonly DesktopApp[] | undefined, next: readonly DesktopApp[]): readonly DesktopApp[] => {
  const merged = mergeDesktopAppsById(previous, next)
  const sorted = sortDesktopApps(merged)
  if (previous && sorted.length === previous.length && sorted.every((item, index) => item === previous[index])) return previous
  return sorted
}

/** Every installed App with an active release and a view, in deterministic display order. Headless/background Apps
 * (`has_view: false`) stay out of the Desktop/launcher/phone home and live in Settings > Apps instead. */
export const desktopAppsResource = defineResource<readonly DesktopApp[], undefined>({
  name: "kernel.apps", scope: "kernel", params: noParams, cache: "persist", maxBytes: 256 * 1024, schema: 1, revision: "kernel-feed", feed: "app_installations",
  owners: ["sidebar"],
  sanitize: value => {
    const tile = (app: DesktopApp): DesktopApp => {
      const windowMode = readAppWindowMode(app.windowMode)
      const links = readAppLinks(app.links)
      const channel = readAppChannel(app.channel)
      const devRoomId = text(app.devRoomId)
      const generation = text(app.generation)
      return {
        installationId: app.installationId,
        appId: app.appId,
        name: appDisplayName(app.name === app.appId ? null : app.name, app.appId),
        icon: typeof app.icon === "string" && appLogoDataUrl.test(app.icon) ? app.icon : null,
        ...(windowMode ? { windowMode } : {}),
        ...(links ? { links } : {}),
        ...(channel ? { channel } : {}),
        ...(devRoomId ? { devRoomId } : {}),
        ...(generation ? { generation } : {}),
      }
    }
    if (Array.isArray(value)) return sortDesktopApps(value.filter((app): app is DesktopApp => isRecord(app) && text(app.installationId) !== null && text(app.appId) !== null && text(app.name) !== null && entryHasView(app)).map(tile))
    if (!isRecord(value) || !Array.isArray(value.installations)) return undefined
    return sortDesktopApps(value.installations.flatMap((entry): DesktopApp[] => {
      if (!isRecord(entry) || !text(entry.installation_id) || !text(entry.app_id) || !isRecord(entry.active_release) || !entryHasView(entry)) return []
      const release = entry.active_release
      const windowMode = entryWindowMode(entry)
      const links = entryAppLinks(entry)
      const channel = readAppChannel(entry.channel)
      const devRoomId = text(entry.dev_room_id)
      const generation = text(entry.generation)
      return [tile({
        installationId: entry.installation_id as string,
        appId: entry.app_id as string,
        name: appDisplayName(text(entry.display_name) ?? text(release.display_name), entry.app_id as string),
        icon: text(entry.icon) ?? text(release.icon),
        ...(windowMode ? { windowMode } : {}),
        ...(links ? { links } : {}),
        ...(channel ? { channel } : {}),
        ...(devRoomId ? { devRoomId } : {}),
        ...(generation ? { generation } : {}),
      })]
    }))
  },
  merge: mergeDesktopApps,
})

/** One finished piece of the Room's agent work, as `session work` (`FinishedRoomWork`) names it. */
export interface FinishedRoomWork {
  readonly work_id: string
  readonly agent_id: string
  readonly state: "completed" | "cancelled"
  readonly reason: string
  readonly last_progress_at_ms: number
}

function finishedWork(row: unknown): row is FinishedRoomWork {
  return isRecord(row) && typeof row.work_id === "string" && typeof row.agent_id === "string"
    && (row.state === "completed" || row.state === "cancelled") && typeof row.reason === "string"
    && typeof row.last_progress_at_ms === "number" && Number.isSafeInteger(row.last_progress_at_ms)
    && row.last_progress_at_ms >= 0 && row.last_progress_at_ms <= 8.64e15
}

export const finishedRoomWorkResource = defineResource<readonly FinishedRoomWork[], { readonly roomId: string }>({
  name: "room.finished_work", scope: "room", params: roomParams, cache: "memory", maxBytes: 256 * 1024,
  schema: 1, revision: "kernel-request", feed: null, owners: ["room"],
  sanitize: value => Array.isArray(value) && value.every(finishedWork) ? value.map(work => ({
    work_id: work.work_id, agent_id: work.agent_id, state: work.state, reason: work.reason, last_progress_at_ms: work.last_progress_at_ms,
  })) : undefined,
  merge: mergeValue,
})

const names = (value: unknown): value is readonly string[] => Array.isArray(value) && value.every(name => typeof name === "string")

/** The names of the people in a Room; read again whenever a window that shows them opens. */
export const roomCollaboratorsResource = defineResource<readonly string[], { readonly roomId: string }>({
  name: "room.collaborators", scope: "room", params: roomParams, cache: "memory", maxBytes: 64 * 1024,
  schema: 1, revision: "kernel-request", feed: null, owners: ["sidebar"],
  sanitize: value => names(value) ? [...value] : undefined,
  merge: mergeValue,
})

export type ExtensionRowKind = "mcp" | "script" | "connector"
/** What an agent's workspace has installed and which of it the agent may use, as the Room's Extensions view shows it. */
export interface RoomExtensions {
  readonly agents: readonly { readonly id: string; readonly label: string }[]
  readonly rows: readonly { readonly key: string; readonly kind: ExtensionRowKind; readonly name: string; readonly detail: string; readonly credentialRequired: boolean; readonly runtime: string | null }[]
  readonly applied: readonly string[]
}

export const roomExtensionsResource = defineResource<RoomExtensions, { readonly roomId: string; readonly agentId: string }>({
  name: "room.extensions", scope: "room", params: { encode: params => JSON.stringify([params.roomId, params.agentId]) }, cache: "memory", maxBytes: 256 * 1024,
  schema: 1, revision: "kernel-request", feed: null, owners: ["room", "workflow"],
  sanitize: value => {
    if (!isRecord(value) || !Array.isArray(value.agents) || !Array.isArray(value.rows) || !names(value.applied)) return undefined
    return {
      agents: value.agents.filter(isRecord).map(agent => ({ id: String(agent.id), label: String(agent.label) })),
      rows: value.rows.filter(isRecord).map(row => ({
        key: String(row.key), kind: row.kind as ExtensionRowKind, name: String(row.name), detail: String(row.detail ?? ""),
        credentialRequired: row.credentialRequired === true, runtime: typeof row.runtime === "string" ? row.runtime : null,
      })),
      applied: [...value.applied],
    }
  },
  merge: mergeValue,
})

export const machineRoomResources = defineResource<{
  readonly processes: readonly unknown[]
  readonly disk_usage: readonly unknown[]
}, { readonly roomId: string }>({
  name: "machine.room_resources", scope: "room", params: roomParams, cache: "memory", maxBytes: 1024 * 1024,
  schema: 1, revision: "kernel-feed", feed: "machine_room_resources", owners: ["machines"],
  sanitize: value => isRecord(value) && Array.isArray(value.processes) && Array.isArray(value.disk_usage)
    ? withoutSecretShapedFields({ processes: value.processes, disk_usage: value.disk_usage })
    : undefined,
  merge: mergeValue,
})

function readTerminalActor(value: unknown): TerminalActor | null {
  if (!isRecord(value)) return null
  if (value.kind === "user") return { kind: "user" }
  const agentId = value.kind === "agent" ? text(value.agent_id) : null
  return agentId ? { kind: "agent", agent_id: agentId } : null
}

function readTerminalDriver(value: unknown): RoomTerminalDriver | null {
  if (!isRecord(value)) return null
  if (value.state === "free") return { state: "free" }
  if (value.state !== "busy") return null
  const actor = readTerminalActor(value.driven_by)
  return actor ? { state: "busy", driven_by: actor } : null
}

function readTerminalOutcome(value: unknown): RoomTerminalOutcome | null {
  if (!isRecord(value)) return null
  if (value.reason === "outside_end") return { reason: "outside_end" }
  if (value.reason === "kernel_restarted") return { reason: "kernel_restarted" }
  if (value.reason === "memory_limit" && typeof value.limit_bytes === "number" && Number.isSafeInteger(value.limit_bytes) && value.limit_bytes >= 0) {
    return { reason: "memory_limit", limit_bytes: value.limit_bytes }
  }
  if (value.reason === "program_exited") {
    const exitCode = value.exit_code === null ? null : typeof value.exit_code === "number" && Number.isSafeInteger(value.exit_code) ? value.exit_code : undefined
    const signal = value.signal === null ? null : typeof value.signal === "string" ? value.signal : undefined
    if (exitCode !== undefined && signal !== undefined) return { reason: "program_exited", exit_code: exitCode, signal }
  }
  return null
}

function readTerminalStatus(value: unknown): RoomTerminalStatus | null {
  if (!isRecord(value)) return null
  if (value.state === "running") return { state: "running" }
  if (value.state !== "ended") return null
  const outcome = readTerminalOutcome(value.outcome)
  const description = typeof value.description === "string" ? value.description : null
  return outcome && description !== null ? { state: "ended", outcome, description } : null
}

function sanitizeTerminalSummaries(value: unknown): readonly RoomTerminalSummary[] | undefined {
  if (!Array.isArray(value) || value.length > 32) return undefined
  return value.flatMap((entry): RoomTerminalSummary[] => {
    if (!isRecord(entry)) return []
    const terminalId = text(entry.terminal_id)
    const scope = entry.scope === "room" || entry.scope === "kernel" ? entry.scope : null
    const title = text(entry.title)
    const program = typeof entry.program === "string" ? entry.program : null
    const workingDirectory = typeof entry.working_directory === "string" ? entry.working_directory : null
    const cols = typeof entry.cols === "number" && Number.isSafeInteger(entry.cols) && entry.cols > 0 ? entry.cols : null
    const rows = typeof entry.rows === "number" && Number.isSafeInteger(entry.rows) && entry.rows > 0 ? entry.rows : null
    const status = readTerminalStatus(entry.status)
    const driver = readTerminalDriver(entry.driver)
    const openedBy = readTerminalActor(entry.opened_by)
    const userInteracted = typeof entry.user_interacted === "boolean" ? entry.user_interacted : null
    const createdAtMs = typeof entry.created_at_ms === "number" && Number.isFinite(entry.created_at_ms) ? entry.created_at_ms : null
    const outputOffset = typeof entry.output_offset === "number" && Number.isSafeInteger(entry.output_offset) && entry.output_offset >= 0 ? entry.output_offset : null
    if (!terminalId || !scope || !title || program === null || workingDirectory === null || cols === null || rows === null || !status || !driver || !openedBy || userInteracted === null || createdAtMs === null || outputOffset === null) return []
    const sessionId = text(entry.session_id)
    const hostAgent = text(entry.host_agent)
    const droppedInputBytes = typeof entry.dropped_input_bytes === "number" && Number.isSafeInteger(entry.dropped_input_bytes) && entry.dropped_input_bytes >= 0 ? entry.dropped_input_bytes : undefined
    return [{
      terminal_id: terminalId,
      scope,
      ...(sessionId ? { session_id: sessionId } : {}),
      title,
      program,
      working_directory: workingDirectory,
      cols,
      rows,
      status,
      driver,
      opened_by: openedBy,
      user_interacted: userInteracted,
      created_at_ms: createdAtMs,
      output_offset: outputOffset,
      ...(droppedInputBytes !== undefined ? { dropped_input_bytes: droppedInputBytes } : {}),
      ...(hostAgent ? { host_agent: hostAgent } : {}),
    }]
  })
}

/** Open kernel-level terminals remembered per machine so the standalone Terminal window paints tabs on frame 0 across reloads. */
export const kernelTerminalsResource = defineResource<readonly RoomTerminalSummary[], undefined>({
  name: "kernel.terminals", scope: "kernel", params: noParams, cache: "persist", maxBytes: 64 * 1024,
  schema: 1, revision: "kernel-poll", feed: null, owners: ["terminal"],
  sanitize: sanitizeTerminalSummaries,
  merge: (previous, next) => mergeById<RoomTerminalSummary>(terminal => terminal.terminal_id)(previous, next),
})

/** Kept in memory only: what a source reads (a subject line) is the person's, not the browser's to store. Its reader is the
 *  Notification center's (watcher-sources.ts); the decoder is small enough to stay here. */
export const kernelSourcesResource = defineResource<KernelSources, undefined>({
  name: "notification.sources", scope: "kernel", params: noParams, cache: "memory", maxBytes: 512 * 1024, schema: 1, revision: "kernel-poll", feed: null,
  owners: ["notifications"],
  sanitize: value => isRecord(value) && Array.isArray(value.watchers) && Array.isArray(value.subscriptions) ? withoutSecretShapedFields(value) as unknown as KernelSources : undefined,
  merge: mergeValue,
})

export const slicesResource = defineResource<readonly SliceRecord[], undefined>({
  name: "kernel.slices", scope: "kernel", params: noParams, cache: "persist", maxBytes: 128 * 1024, schema: 1, revision: "kernel-request", feed: null, owners: ["settings", "room"],
  sanitize: value => Array.isArray(value) && value.length <= 256 && value.every(item => isRecord(item) && text(item.id) && text(item.name)) ? value.map(item => withoutSecretShapedFields(item) as unknown as SliceRecord) : undefined,
  merge: (previous, next) => mergeById<SliceRecord>(slice => slice.id)(previous, next),
})

/** Every resource the layer knows, by the name used in storage; the window resources' decoders load with their windows (window-resources.ts). */
export const resources: readonly AnyResource[] = [kernelsResource, pendingKernelRemovalsResource, roomListResource, roomViewResource, launchCatalogResource, filesExistenceResource, remoteJobPolicyResource, agentInstructionsResource, offloadWithoutAskingResource, usageLimitResumeResource, browserH264Resource, assistantToolLoadingResource, roomAgentToolLoadingResource, desktopAppsResource, roomAppsResource, roomWorkflowsResource, finishedRoomWorkResource, roomCollaboratorsResource, roomExtensionsResource, machineRoomResources, deviceLockResource, personInboxResource, ownerViewResource, skillsCatalogResource, slicesResource, agentsSearchResource, personDocResource, kernelTerminalsResource, componentUpdatesResource, kernelSourcesResource, kernelAccessGrantsResource, deviceAreasResource, deviceLocationResource, deviceCameraResource, phoneStatusResource, messagesStatusResource, ...windowResources]
