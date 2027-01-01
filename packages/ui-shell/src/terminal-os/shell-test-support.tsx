// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { recordedKernelReply } from "@chariox/terminal-domain/dist/kernel-wire/recorded-kernel-wire.fixture.js"
import assert from "node:assert/strict"
import { JSDOM } from "jsdom"
import { act } from "react"

import {
  KernelRefusal,
  inventoryReadGapMs,
  personDocResource,
  startNavigator,
  createDataStore,
  type AssistantView,
  type DataStore,
  type StoredRecord,
  type ResourcePersistence,
  type Collaboration,
  type ClipboardPort,
  type ClientStorage,
  type ClientStorageKey,
  type KernelDirectory,
  type Navigator,
  type NavigatorDeps,
  type KernelEntry,
  type KernelEventRecord,
  type KernelEventSource,
  type KernelId,
  type KernelLink,
  type KernelResourceWatch,
  type KernelLinkStatus,
  type KernelRequest,
} from "@chariox/terminal-domain"
import { memoryPersonDocPersistence, type PersonDocPersistence } from "@chariox/terminal-domain/dist/platform/person-doc-persistence.js"
import { markPersonDocDeviceOnly, newPersonDocCopy, resolvedPersonDoc, writePersonDoc, type PersonDocCopy, type PersonDocWrite } from "@chariox/terminal-domain/dist/person-doc/person-doc-copy.js"
import type { PersonDocClient } from "@chariox/terminal-domain/dist/person-doc/person-doc-client.js"
import type { FakePersonDocKernel } from "@chariox/terminal-domain/dist/person-doc/fake-person-doc-kernel.testing.js"

import { addDesk, addWindowTab, initialShellState, lookKit, openWindow, saveShellState, switchDesk, type ShellState } from "@chariox/terminal-os-model"

import { browserClientStorage } from "@chariox/ui-web-platform/browser-client-storage"
import { browserLook } from "@chariox/ui-web-platform/browser-look"
import { navigatorPersonDocKernels, startPersonDoc } from "@chariox/ui-web-platform/person-doc-start"
import { startTerminalOs } from "./index.js"

// The Browser view's capture code reads the real browser's primitives once, when it first loads. A test window only
// has some of them, so the view loads here, before any test window, as it does in the classic browser's tests.
await import("react-dom/client")
const parkedWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
Reflect.deleteProperty(globalThis, "window")
try { await import("../kernel-browser/modal.js") } finally { if (parkedWindow) Object.defineProperty(globalThis, "window", parkedWindow) }


export const id = (value: string) => value as KernelId

let browsers = 0

/** A browser's storage, with its copy of person-1's person document. Unless `freshPanel`, the agents panel (pinned by default) is unpinned on
 * this browser only (the copy's device-only layer), so a shell test sees only what it opens and its document holds only what the test wrote;
 * the panel's own tests and the accessibility tests start from the default. */
/** One more tab of the browser that holds `storage`: it shares the saved values and keeps its own of every key marked `perTab`, across reloads of that tab. */
type BrowserTab = ReturnType<typeof memoryStorage> & { /** The same tab after a reload. */ readonly reloaded: () => BrowserTab; /** What the browser's Duplicate makes of it while it is open. */ readonly duplicated: () => BrowserTab }
export function tabOf(storage: ReturnType<typeof memoryStorage>, tabValues = new Map<string, string>()): BrowserTab {
  const web = (values: Map<string, string>): Storage => ({
    get length() { return values.size },
    clear: () => values.clear(),
    getItem: name => values.get(name) ?? null,
    key: index => [...values.keys()][index] ?? null,
    removeItem: name => { values.delete(name) },
    setItem: (name, value) => { values.set(name, value) },
  })
  const own = web(tabValues)
  const open = (): BrowserTab => ({ ...storage, ...browserClientStorage(() => web(storage.values), () => own, null), reloaded: open, duplicated: () => tabOf(storage, new Map(tabValues)) })
  return open()
}

export function memoryStorage({ freshPanel = false }: { readonly freshPanel?: boolean } = {}): ClientStorage & { values: Map<string, string>; local: Pick<Storage, "getItem" | "setItem" | "removeItem">; personDoc: PersonDocPersistence; remember(writes: readonly PersonDocWrite[]): void } {
  const values = new Map<string, string>()
  const personDoc = memoryPersonDocPersistence()
  const replica = (++browsers).toString(16).padStart(16, "f")
  // The memory copy changes synchronously, so what is remembered here is there before the shell starts.
  const change = (make: (copy: PersonDocCopy) => PersonDocCopy) => { void personDoc.update("person-1", stored => make(stored ?? newPersonDocCopy("person-1", replica))) }
  const remember = (writes: readonly PersonDocWrite[]) => change(copy => writePersonDoc(copy, writes, Date.now()))
  if (!freshPanel) {
    const unpinned = ["layout.desktop.panelPinned", "layout.phone.panelPinned"]
    change(copy => writePersonDoc(unpinned.reduce((marked, path) => markPersonDocDeviceOnly(marked, path, true), copy), unpinned.map(path => ({ path, value: false })), Date.now()))
  }
  return {
    values,
    /** The same values as the page's local storage, which the look host and the boot script use directly. */
    local: { getItem: name => values.get(name) ?? null, setItem: (name, value) => { values.set(name, value) }, removeItem: name => { values.delete(name) } },
    read: <T,>(key: ClientStorageKey<T>) => (values.has(key.name) ? key.parse(values.get(key.name)!) : undefined),
    write: (key, value) => { values.set(key.name, key.serialize(value)); return { saved: true } },
    personDoc,
    /** Writes to person-1's copy as an earlier page of this browser did. */
    remember,
  }
}

/** The events after which the Navigator reads the Room list again; a test's clock moves on when it announces one. */
const announcesChange = new Set(['room_list_rows_changed', 'client_catalog_changed', 'replay_gap', 'transport_resumed', 'transport_reconnect_completed'])
const timePassed = { ms: 0 }

export class FakeKernel implements KernelLink {
  statusValue: KernelLinkStatus = { state: "connecting" }
  /** Holds the answer to AttachSessionView until it is released: the Room is then drawn from the Room list alone. */
  attachGate: Promise<void> | null = null
  /** What the first agent's overrides say once the kernel answers. */
  agentSettings: { readonly provider?: string; readonly model?: string | null; readonly account_profile?: string; readonly remote_execution?: { readonly worker_kernel_id: string }; readonly agent_move?: Record<string, unknown>; readonly effort?: string; readonly service_tier?: string | null; readonly execution_mode_override?: string; readonly permission_level_override?: string } = {}
  requests: KernelRequest[] = []
  /** The installs the kernel reports for Software Update (`ComponentUpdateEntry` as the kernel sends it); Apply starts one at the next revision. */
  componentUpdates: Record<string, unknown>[] = []
  /** The sentence the kernel refuses `ApplyComponentUpdate` with. */
  applyRefusal: string | null = null
  /** The machines the kernel's relay lists now, and those it remembers as offline; removing one deletes it from the offline list. */
  remoteMachines: { machines: readonly { machine_id: string; display_name: string; presence: "online" | "reconnecting"; kernels?: readonly { kernel_id: string; local_protocol?: number }[] }[]; offline_machines: readonly { machine_id: string; display_name: string; last_seen_ms: number }[] } = { machines: [], offline_machines: [] }
  /** The kernel's refusal of a new agent trigger. */
  triggerRefusal: string | null = null
  /** Optional remote-job offload policy for tests exercising GetRemoteJobPolicy / SetRemoteJobPolicy. */
  remoteJobPolicy: { policy: "off" | "when_busy" | "always_heavy" | null; inherited_policy: "off" | "when_busy" | "always_heavy" } | null = null
  unread = true
  waiting = false
  waitingOn: unknown = undefined
  /** An agent whose provider run is busy. */
  pendingInteractions = 0
  working = false
  /** What the kernel does with a Stop: holds its answer until released, or refuses it with this sentence. */
  stopGate: Promise<void> | null = null
  stopRefusal: string | null = null
  /** The Stop request is lost on its way: no answer comes back, as when the link drops. */
  stopLost = false
  /** The sentence the kernel refuses SubmitPrompt with, as the relay words it. */
  submitRefusal: string | null = null
  /** The sentence the kernel refuses the extension audit read with. */
  auditRefusal: string | null = null
  /** Holds the answer to SubmitPrompt until it is released. */
  submitGate: Promise<void> | null = null
  /** The queued prompt the kernel goes on to when it stops the turn. */
  stopStartsNext = false
  /** The prompt the kernel has running for the first agent; the Stop receipt names prompt-1. */
  activePrompt: string | null = "prompt-1"
  /** Holds every answer, as a kernel still connecting does. */
  silent: Promise<void> | null = null
  /** Refuses every request at once, as a kernel whose request queue for this browser is full does (target_backpressure). */
  busy = false
  /** The provider, model and effort the kernel's user config names as default; null when none is configured. */
  userConfig: { readonly provider: string; readonly model: string; readonly effort: string } | null = null
  /** The kernel's "when an agent hits a usage limit" setting; null while the person never chose (the kernel then asks). */
  usageLimitResume: "ask" | "automatic" | null = null
  assistantToolLoading: "upfront" | "on_demand" | null = null
  roomAgentToolLoading: "upfront" | "on_demand" | null = null
  supportsToolLoading = true
  browserH264 = true
  userConfigRefusal: string | null = null
  /** The usage-limit stop the kernel keeps on the first agent, as its record carries it. */
  usageLimitStop: Record<string, unknown> | null = null
  /** The usage-limit stops the kernel keeps on the other agents of the Room (sub-agents), by agent id. */
  otherUsageLimitStops = new Map<string, Record<string, unknown>>()
  /** A refusal of the person's decision about a usage-limit stop. */
  usageLimitRefusal: string | null = null
  /** Holds the answer to GetUserConfig until it is released. */
  configGate: Promise<void> | null = null
  /** The agent defaults of the Room that CreateSession made, as the kernel keeps them. */
  agentDefaults: Record<string, unknown> | null = null
  /** Whether the kernel has a second, named Project. */
  docsProject = false
  /** A second folder of Main, as a Project with several repositories lists it. */
  mainSecondWorkspace = false
  /** Answers GetClientCatalogSnapshot from recorded kernel replies instead of the built-in catalog, by the account the request names. */
  catalogFor: ((scope: { readonly provider: string | null; readonly account_profiles: Readonly<Record<string, string>> }) => unknown) | null = null
  /** Holds the answer to GetClientCatalogSnapshot until it is released. */
  catalogGate: Promise<void> | null = null
  /** The kernel's catalog revision; a changed one is what `client_catalog_changed` announces. */
  catalogRevision = 1
  /** Holds the answer to CreateSession until it is released. */
  createGate: Promise<void> | null = null
  /** Holds the Room's state back, so a test sees the Room before its agents arrive. */
  stateGate: Promise<void> | null = null
  createdWorkflows: { id: string; alias: string; nodes?: { id: string; agent_id: string }[]; endpoints?: { id: string; entry_node_id: string }[]; responsible?: unknown; responsible_notice?: unknown }[] = []
  workflowRuns: Record<string, unknown>[] = []
  /** The kernel's refusal of SetWorkflowResponsible, and the labels it gives the agents a person picks. */
  responsibleRefusal: string | null = null
  agentLabels: Record<string, string> = {}
  /** A star's answer waits for this, or is refused with it. */
  starGate: Promise<void> | null = null
  starRefusal: string | null = null
  sliceGate: Promise<void> | null = null
  sliceRefusal: string | null = null
  directoryGate: Promise<void> | null = null
  directoryRefusal: string | null = null
  /** The refusal CreateSession answers with, as the relay words it. */
  createRefusal: string | null = null
  /** The refusal every attachment to a Room's view answers with while the Room cannot be reached. */
  attachRefusal: string | null = null
  /** The prompt the kernel starts for SubmitPrompt, and (once `openTurn` is set) the open turn its history shows. */
  startedPromptId: string | null = null
  /** When set, SubmitPrompt returns a Queued outcome (as when the agent is already working). */
  queuedPromptId: string | null = null
  /** Shared machine-local UI continuity store (row 1439 / row 1786) for ReadLocalUiState / SaveLocalUiState. */
  localUiState: { revision: number; state: Record<string, unknown> | null; saves: Record<string, unknown>[] } | null = null
  openTurn: { readonly id: string; readonly text: string } | null = null
  /** What the agent last answered, and the worktree the Room's agents work in. */
  answer = "Real answer with **markdown**"
  worktree: string | null = null
  /** Agents beyond the first that the Room has, with no history of their own. */
  moreAgents: readonly string[] = []
  /** Extra agents the Room list reports in error. */
  moreAgentErrors: ReadonlySet<string> = new Set()
  /** Sub-agents the kernel does not list among the Room's agents but answers a history read for, as the kernel does. */
  unlistedAgents: readonly string[] = []
  /** The sub-agents the kernel holds below each Room agent, as `ListDescendants` reads them; the read is lost while `treeLost` is set. */
  descendants = new Map<string, readonly { readonly id: string; readonly parent?: string; readonly state: string; readonly needsUser?: boolean; readonly unstarted?: boolean; readonly roomId?: string; readonly liveness?: Record<string, unknown> }[]>()
  /** The kernel's `liveness` of the Room agent, as its activity reports it. */
  agentLiveness: Record<string, unknown> | null = null
  /** Row 868: the Stop list the agent has by the time a 1024 Stop reaches the kernel; set once, cleared by that Stop. */
  stopEndsChangeTo: readonly { kind: string; label: string }[] | null = null
  /** Row 868 (1024): how many Stops naming a list find that a turn started first (a wait fired) and cancel nothing. */
  turnStartsBeforeStop = 0
  treeLost = false
  /** Holds the answer to ListDescendants until it is released: a Room opened cold has not read its sub-agents yet. */
  treeGate: Promise<void> | null = null
  private treeRevision = 0
  /** Agents the kernel has archived: the Room state keeps them flagged, the public snapshot and the active list leave them out. */
  archivedIds = new Set<string>()
  /** Agents hidden from the Room's panes: the kernel flags them and lets their work go on. */
  hiddenIds = new Set<string>()
  /** The kernel keeps a sub-agent out of the Room's agent list; the tree of its room agent names it. */
  isSubAgent(id: string) { return [...this.descendants.values()].some(nodes => nodes.some(node => node.id === id)) }
  /** Agents deleted from the Room, as another client's DestroyAgent leaves it. */
  removedIds = new Set<string>()
  /** What the kernel says of the first Room once it was renamed, or ended. */
  renamedTo: string | null = null
  ended = false
  /** Rooms the kernel has ended; the Room list leaves them out. */
  endedIds = new Set<string>()
  /** The prompts the kernel's first Room holds for its agents; answering one removes it. */
  /** The sudo windows the kernel's access list names. */
  sudoWindows: unknown[] = []
  accessGrants: { grant_id: string; [key: string]: unknown }[] = []
  /** Whether the kernel holds the first Project pinned. */
  projectPinned = false
  createdProjectId: string | null = null
  /** Whether the kernel holds the first Room starred; starred, its Desktop tile is how a test opens it (`openRoom`). */
  roomPinned: boolean | null = true
  /** Whether the kernel says this viewer owns the Room. */
  viewerOwnsRoom = true
  /** Where the first agent works, as the kernel's Room list names it. */
  place: { readonly repository?: "ready" | "not-repository"; readonly branch?: string; readonly directory?: string; readonly slice?: string; readonly kernel?: string } = {}
  /** A Room the kernel created that its Room list does not show yet, as in the moment after creation. */
  lateRoom: { readonly id: string; readonly alias: string; readonly agentId: string; listed: boolean; readonly pinned?: boolean } | null = null
  /** A listed Room nobody works in yet (a shared Room before its first agent). */
  emptyRoom: { readonly id: string; readonly alias: string; readonly pinned?: boolean } | null = null
  /** Kernel dictation: the model state, what a transcription answers and the audio the kernel received, and a gate that holds transcriptions until it resolves. */
  dictation: { configured: boolean; keyState: "not_required" | "locked" | "missing" | "saved"; service: "local" | "openai" | "elevenlabs"; languages: string[]; autoDetect: boolean; languagesChosen: boolean; setLanguagesFailure: string | null; failure: string | null; partialFailure: string | null; partialTexts: string[]; partialCalls: number; model: "not_downloaded" | "downloading" | "ready" | "failed"; receivedBytes: number; reason: string; text: string; audioBytes: number; transcribeGate: Promise<void> | null; statusGate: Promise<void> | null } = { configured: true, keyState: "missing", service: "local", languages: [], autoDetect: true, languagesChosen: false, setLanguagesFailure: null, failure: null, partialFailure: null, partialTexts: [], partialCalls: 0, model: "ready", receivedBytes: 0, reason: "", text: "", audioBytes: 0, transcribeGate: null, statusGate: null }
  /** The better speech model a phone offers (row 1974); null on a machine with one model. */
  betterDictation: { state: "not_downloaded" | "downloading" | "ready" | "failed"; inUse: boolean; smallReady: boolean; onWifi: boolean } | null = null
  /** Kernel voice (P1 Speak): model state, spoken audio bytes, chunk size, and gates for testing mute/cancel. */
  voice: { configured: boolean; keyState: "not_required" | "locked" | "missing" | "saved"; service: "local" | "openai" | "elevenlabs"; localSupported: boolean; failure: string | null; model: "not_downloaded" | "downloading" | "ready" | "failed"; receivedBytes: number; modelSizeBytes: number; reason: string; voice: string | null; language: string | null; sampleRateHz: number; spokenText: string; pcm: Uint8Array; chunkSize: number; speakGate: Promise<void> | null; chunkGate: Promise<void> | null; statusGate: Promise<void> | null; nextUtteranceSeq: number } = { configured: false, keyState: "missing", service: "local", localSupported: true, failure: null, model: "not_downloaded", receivedBytes: 0, modelSizeBytes: 90_177_536, reason: "", voice: "en_US-ljspeech-medium", language: "en", sampleRateHz: 22050, spokenText: "Done.", pcm: new Uint8Array([1, 0, 2, 0, 3, 0, 4, 0]), chunkSize: 128 * 1024, speakGate: null, chunkGate: null, statusGate: null, nextUtteranceSeq: 0 }
  voiceCapabilities: readonly { readonly id: string; readonly display_name: string; readonly capabilities: readonly string[]; readonly configured?: boolean }[] = [
    { id: "local-whisper", display_name: "On this machine (Whisper)", capabilities: ["listen"], configured: true },
    { id: "local-piper", display_name: "On this machine (Piper)", capabilities: ["speak"], configured: true },
    { id: "openai", display_name: "OpenAI", capabilities: ["listen", "speak", "duplex"], configured: false },
    { id: "elevenlabs", display_name: "ElevenLabs", capabilities: ["listen", "speak", "duplex"], configured: false },
    { id: "gemini", display_name: "Gemini", capabilities: ["duplex"], configured: false },
  ]
  interactions: readonly Record<string, unknown>[] = []
  lastCompletedTurnOutcome: Record<string, unknown> | null = null
  /** What the machine's history search answers (`SearchRecall`), and the texts it was asked for. */
  recall: readonly Record<string, unknown>[] = []
  recallSearches: string[] = []
  /** Kernel-wide access prompts (`session_id: "kernel-access"`), surfaced in Inbox rather than a Room. */
  kernelAccessInteractions: readonly Record<string, unknown>[] = []
  /** The Inbox's notices (`{card_id, session_id, snoozed_until_ms, body: {notice}}`), its snoozes and mutes, as the kernel keeps them. */
  notices: Record<string, unknown>[] = []
  inboxSnoozes = new Map<string, number>()
  inboxMutes: { session_id: string; agent_id: string }[] = []
  inboxAppRules: { app_id: string; display_name: string; rule: string }[] = [
    { app_id: "builtin:phone", display_name: "Phone", rule: "banner_and_sound" },
    { app_id: "builtin:messages", display_name: "Messages", rule: "banner_and_sound" },
    { app_id: "com.chariox.mail", display_name: "Mail", rule: "center_only" },
  ]
  inboxChanges: unknown[] = []
  /** The kernel's flags for the person's subscriptions that stopped delivering (`{subscription_id, ..., health}`). */
  inboxFlags: Record<string, unknown>[] = []
  /** The person's subscriptions as the kernel lists them (`{subscription: {...}, source, subscriber_name, ..., health}`). */
  notificationSubscriptions: Record<string, unknown>[] = []
  /** Workflows whose runs that need the person come to their Inbox. */
  notificationResponsibilities: Record<string, unknown>[] = []
  /** Each subscription's trace lines, by subscription id. */
  notificationTraces: Record<string, Record<string, unknown>[]> = {}
  /** What the launch target says of the default folder: a repository or not, and whether the machine has git. */
  launchRepository: "ready" | "not-repository" | "unborn" = "ready"
  gitAvailable = true
  /** Whether the default folder holds nothing at all, as the kernel reports with its worktrees. */
  launchFolderEmpty = false
  /** Optional device sound state for muted-microphone tests; null simulates desktops without Device.sound. */
  sound: { inputMuted: boolean; unmuteFail?: boolean } | null = null
  /** Set to the kernel's refusal: a RespondToInteraction then fails with it and the interaction stays. */
  refuseInteraction: string | null = null
  /** Row 1134 assistants hosted on this machine (included in RoomListSnapshot.assistants; their threads never enter sessions). */
  assistants: AssistantView[] = []
  private nextAssistantSeq = 0
  private nextDefaultStamp = 1_797_240_000_000
  onInteractionReply: (() => void) | null = null
  private readonly statusListeners = new Set<(status: KernelLinkStatus) => void>()
  readonly subscriptions = new Map<string, string>()
  private readonly eventListeners = new Set<(event: KernelEventRecord, source?: KernelEventSource) => void>()
  constructor(readonly kernelId: KernelId) {}
  snapshot() {
    return { RoomListSnapshot: { snapshot: {
      schema_version: 14, inventory_version: "v", structural_version: "s", activity_revision: "a",
      launch_target: { workspace_id: "workspace-1", worktree_id: "worktree-1", directory: "/work/studio", worktree_label: "studio / main", repository_state: this.launchRepository, git_available: this.gitAvailable },
      projects: [{ id: "p1", name: "Main", kind: "default", workspace_id: "workspace-1", ...(this.mainSecondWorkspace ? { workspace_ids: ["workspace-1", "workspace-2"] } : {}), status: "active", pinned: this.projectPinned }, ...(this.docsProject ? [{ id: "p2", name: "Docs", kind: "named", workspace_id: "workspace-1", status: "active" }] : [])],
      sessions: [...(this.emptyRoom ? [{ ...this.emptyRoom, project_id: "p1", status: "Active", last_activity_at_ms: 4, workflows: [], agents: [] }] : []), ...(this.lateRoom?.listed ? [{ id: this.lateRoom.id, ...(this.lateRoom.pinned === undefined ? {} : { pinned: this.lateRoom.pinned }), alias: this.lateRoom.alias, project_id: "p1", status: "Active", last_activity_at_ms: 6, workflows: [], agents: [{ id: this.lateRoom.agentId, alias: "starter", created_at_ms: 1, activity: { unread_idle_output: false } }] }] : []), {
        id: "room-1", ...(this.roomPinned === null ? {} : { pinned: this.roomPinned }), alias: this.renamedTo ?? "Release", project_id: this.createdProjectId ?? "p1", status: "Active", last_activity_at_ms: 5, repository_state: this.place.repository ?? null,
        activity: { pending_interaction_count: this.pendingInteractions },
        workflows: [{ id: "w1", alias: "Ship it" }],
        agents: [{ id: "agent-1", alias: "reviewer", provider: "codex", model: "demo-model", created_at_ms: 1, worktree_label: this.place.branch ?? null, directory: this.place.directory ?? null, runtime_placement: this.place.slice || this.place.kernel ? { slice_name: this.place.slice ?? null, kernel_id: this.place.kernel ?? null } : null, activity: { unread_idle_output: this.unread, waiting: this.waiting, working: this.working, ...(this.waitingOn === undefined ? {} : { waiting_on: this.waitingOn }) } }, ...this.moreAgents.map((agent, index) => ({ id: agent, alias: agent, created_at_ms: 2 + index, activity: { unread_idle_output: false, ...(this.moreAgentErrors.has(agent) ? { error: true } : {}) } }))].filter(agent => !this.archivedIds.has(agent.id) && !this.removedIds.has(agent.id)).map(agent => this.hiddenIds.has(agent.id) ? { ...agent, hidden: true } : agent),
      }].filter(session => !this.endedIds.has(session.id) && !(this.ended && session.id === "room-1")),
      ...(this.assistants.length > 0 ? { assistants: this.assistants } : {}),
    } } }
  }
  catalogReply() {
    // The pinned kernel's reply with Codex signed in (recorded), turned into this machine by values only: Codex lists two
    // models, Claude is signed in too, and Codex has a second, signed-out account. Every entry keeps a recorded entry's fields.
    const reply = recordedKernelReply("client-catalog-snapshot-codex-signed-in")
    const signedOut = recordedKernelReply("client-catalog-snapshot").ClientCatalogSnapshot.snapshot
    const snapshot = reply.ClientCatalogSnapshot.snapshot
    for (const name of Object.keys(snapshot.revisions)) snapshot.revisions[name] = `${name}-${this.catalogRevision}`
    const catalog = snapshot.provider_catalog
    const codex = catalog.all.find((entry: { id: string }) => entry.id === "codex")!
    const recordedModel = codex.models["demo-model"]!
    const model = (id: string, variants: readonly string[]) => [id, { ...recordedModel, id, name: id, variants: Object.fromEntries(variants.map(variant => [variant, {}])) }] as const
    codex.models = Object.fromEntries([model("demo-model", ["low", "medium", "high"]), model("demo-model", ["low", "high"])])
    const claude = catalog.all.find((entry: { id: string }) => entry.id === "claude-p")!
    const haiku = claude.models["claude-haiku-5-5"]!
    claude.models = { "claude-haiku-5-5": { ...haiku, variants: { low: haiku.variants?.low!, high: haiku.variants?.high! } } }
    catalog.default["claude-p"] = "claude-haiku-5-5"
    catalog.connected = ["codex", "claude-p"]
    const account = (recorded: Record<string, unknown>, profile_id: string, label: string, is_default: boolean, auth_state: string) =>
      ({ ...recorded, profile_id, label, is_default, auth_state, usage: { ...(recorded.usage as object), profile_id } })
    const recordedAccount = (accounts: readonly Record<string, unknown>[], provider: string) => accounts.find(entry => entry.provider === provider)!
    snapshot.provider_accounts = [
      account(recordedAccount(snapshot.provider_accounts, "codex"), "default", "codex-1", true, "authenticated"),
      account(recordedAccount(signedOut.provider_accounts, "codex"), "work", "work", false, "not_configured"),
      account(recordedAccount(signedOut.provider_accounts, "claude"), "claude-1", "claude-1", true, "authenticated"),
    ]
    return reply
  }
  /** What `GetAppInstallOperation` answers: where the install the owner approved stands. */
  installOperation: { phase: string; failure?: string; installation_id?: string } = { phase: "starting" }
  /** The kernel refuses `GrantAppAccount` (an entry that does not exist or is not made for the service). */
  refuseAccount = false
  /** The sentence the kernel refuses SetAgentParent with (a cycle, an agent of another Room). */
  parentRefusal: string | null = null
  /** What `ListAppAccounts` answers: the destinations the installed release declares and the accounts bound to the installation. */
  installedAccounts: { credentials: readonly Record<string, unknown>[]; accounts: readonly Record<string, unknown>[] } = { credentials: [], accounts: [] }
  /** The `archived_rooms` feed's Rooms (local 1030); `RestoreSession` takes one out, or is refused with `restoreRefusal`. */
  archivedRooms: readonly { readonly id: string; readonly alias: string; readonly project_id: string | null; readonly archived_at_ms: number | null }[] = []
  restoreRefusal: string | null = null
  /** Sessions answered for `ListSessions` (Row 1998 kernel-wide Addresses list); `UpdateAgentTrigger` updates enabled or throws `addressUpdateRefusal`. */
  listedSessions: Record<string, unknown>[] = []
  listSessionsGate: Promise<void> | null = null
  addressUpdateRefusal: string | null = null
  /** How many `ListNotificationSubscriptions` reads the kernel still refuses before it answers. */
  refuseSubscriptionLists = 0
  /** The kernel's copy of the person document and the person's files; a kernel without one does not know SyncPersonDoc. */
  personDoc: FakePersonDocKernel | null = null
  private stopPersonDoc: (() => void) | null = null
  /** The copy's `person_doc` resource as it stands. */
  private personDocData: unknown = null
  /** Gives the kernel a person document copy (several links may share one kernel's copy) and pushes its resource while it is watched. */
  holdPersonDoc(copy: FakePersonDocKernel) {
    this.stopPersonDoc?.()
    this.personDoc = copy
    this.stopPersonDoc = copy.watch(data => {
      this.personDocData = data
      if (!this.resourceWatches.some(watch => watch.resource === "person_doc")) return
      this.emit({ event: "kernel_resource_changed", resource: "person_doc", params: {}, revision: JSON.stringify(data), body: { snapshot: { data } } } as unknown as KernelEventRecord)
    })
  }
  async send<T>(request: KernelRequest): Promise<T> {
    if (("SyncPersonDoc" in request || "ReadPersonAsset" in request || "WritePersonAsset" in request) && this.personDoc) { this.requests.push(request); return this.personDoc.handle(request) as T }
    const answered = await this.respond<T>(request)
    // The kernel signals its resource feed after a request that changes a watched resource.
    if (/^(OwnerVault|CreateCredentialVault|UnlockCredentialVault|LockCredentialVault|UpsertCredential|RemoveCredential|SetDefaultProviderAccountProfile|RenameProviderAccountProfile|RemoveProviderAccountProfile|CopyProviderAccountFromKernel|UninstallApp|RestoreSession)$/.test(Object.keys(request)[0] ?? "")) queueMicrotask(() => { void this.pushResources() })
    return answered
  }
  private async respond<T>(request: KernelRequest): Promise<T> {
    this.requests.push(request)
    if (this.busy) throw new KernelRefusal("This machine is busy. Try again.")
    if ("GrantAppAccount" in request) {
      // The kernel answers a refused grant with a resolved `AppRequestFailed`, and a bound one with the installation's account list.
      if (this.refuseAccount) return { AppRequestFailed: { code: "invalid_request" } } as T
      const grant = request.GrantAppAccount as { installation_id: string; account: string; credential: string; vault_credential_id: string; allow: string }
      return { AppAccounts: { installation_id: grant.installation_id, credentials: [], accounts: [{ account: grant.account, credential: grant.credential, vault_credential_id: grant.vault_credential_id, allow: grant.allow, bound_at_ms: 1 }] } } as T
    }
    if ("ListAppAccounts" in request) return { AppAccounts: { installation_id: (request.ListAppAccounts as { installation_id: string }).installation_id, ...this.installedAccounts } } as T
    if ("GetAppInstallOperation" in request) return { AppInstallOperationStatus: { operation: { request_id: (request.GetAppInstallOperation as { request_id: string }).request_id, ...this.installOperation } } } as T
    if ("SetMachineName" in request) return { MachineNameSet: { name: (request.SetMachineName as { name: string | null }).name } } as T
    if ("RestartKernel" in request) return { KernelRestarting: { hot_reload: true } } as T
    if ("ListComponentUpdates" in request) return { ComponentUpdates: { entries: this.componentUpdates } } as T
    if ("ApplyComponentUpdate" in request) {
      if (this.applyRefusal) throw new Error(this.applyRefusal)
      const apply = request.ApplyComponentUpdate as { install_id: string; expected_available_version: string }
      this.componentUpdates = this.componentUpdates.map(entry => entry.install_id === apply.install_id && entry.available_version === apply.expected_available_version
        ? { ...entry, status: "applying", failure: null, revision: Number(entry.revision) + 1 } : entry)
      return { ComponentUpdates: { entries: this.componentUpdates } } as T
    }
    if (this.silent) await this.silent
    if ("ListRemoteMachines" in request) return { RemoteMachinesListed: this.remoteMachines } as T
    if ("ForgetRemoteMachine" in request) {
      const ref = (request.ForgetRemoteMachine as { machine_ref: string }).machine_ref
      const gone = this.remoteMachines.offline_machines.find(machine => machine.machine_id === ref)
      if (!gone) throw new KernelRefusal(`No machine ${ref}.`)
      this.remoteMachines = { ...this.remoteMachines, offline_machines: this.remoteMachines.offline_machines.filter(machine => machine !== gone) }
      return { RemoteMachineForgotten: { machine_id: gone.machine_id, display_name: gone.display_name } } as T
    }
    if ("GetAgentUsageSnapshot" in request) {
      const target = request.GetAgentUsageSnapshot as { session_id: string; agent_id: string }
      return { AgentUsageSnapshot: { snapshot: { ...target, route: { target: "Local kernel", target_kernel_id: "kernel-1" } } } } as T
    }
    if ("GetProviderUsageSnapshot" in request) return { ProviderUsageSnapshot: { accounts: [] } } as T
    const target = (request.AttachSessionView ?? request.GetSessionState ?? request.GetSessionHistoryOutline ?? request.ListWorkflows) as { session_id?: string } | undefined
    const fresh = this.lateRoom?.id === target?.session_id ? this.lateRoom : null
    const roomId = fresh?.id ?? target?.session_id ?? "room-1"
    const agentId = this.assistants.find(item => item.thread.session_id === roomId)?.thread.agent_id ?? fresh?.agentId ?? "agent-1"
    const entry = (sequence: number, kind: string, text: string, agent = agentId) => ({ entry_index: sequence, entry: { kind, text, agent_id: agent } })
    const history = { SessionHistoryOutline: { agents: [{ agent_id: agentId, turns: [{ turn_id: "turn-1", started_at_ms: 1, lifecycle: "completed", user_prompt: entry(1, "user_prompt", "A real prompt"), summary: entry(3, "provider_output", this.answer), blobs: [{ blob_id: "blob-1", kind: "provider_tool", title: "Shell", summary: "Read a file", sequence_start: 2, sequence_end: 2, entry_count: 1, total_chars: 8, timestamp_ms: 2 }] }, ...(this.openTurn ? [{ turn_id: this.openTurn.id, started_at_ms: 9, lifecycle: "open", user_prompt: entry(9, "user_prompt", this.openTurn.text), blobs: [] }] : [])], next_cursor: { before_sequence: 1 } }, ...this.unlistedAgents.filter(other => ((request.GetSessionHistoryOutline ?? request.AttachSessionView) as { agent_ids?: string[] } | undefined)?.agent_ids?.includes(other)).map(other => ({ agent_id: other, turns: [{ turn_id: `turn-${other}`, started_at_ms: 1, lifecycle: "completed", user_prompt: entry(1, "user_prompt", `Task for ${other}`, other), summary: entry(2, "provider_output", `Result of ${other}`, other), blobs: [] }], next_cursor: undefined }))] } }
    const roomWorkflows = { revision: JSON.stringify(this.createdWorkflows) }
    const sessionState = recordedKernelReply("session-state")
    sessionState.SessionState.room_workflows = roomWorkflows
    sessionState.SessionState.viewer_owns_room = this.viewerOwnsRoom
    sessionState.SessionState.session = { id: roomId, ...(this.roomPinned === null ? {} : { pinned: this.roomPinned }), alias: fresh?.alias ?? this.renamedTo ?? "Release", workflow_runs: this.workflowRuns, active_interactions: this.interactions, ...(this.agentDefaults ? { agent_defaults: this.agentDefaults } : {}), agents: [{ id: agentId, alias: fresh ? "starter" : "reviewer", provider: "codex", model: "demo-model", effort: "medium", ...this.agentSettings, ...(this.worktree ? { directory: this.worktree, worktree_id: this.worktree } : {}), ...(this.agentDefaults ? { effort: this.agentDefaults.effort } : {}), ...(this.usageLimitStop ? { usage_limit_stop: this.usageLimitStop } : {}) }, ...this.moreAgents.map(agent => ({ id: agent, alias: agent, provider: "codex", model: "demo-model", ...(this.otherUsageLimitStops.has(agent) ? { usage_limit_stop: this.otherUsageLimitStops.get(agent) } : {}) }))].filter(agent => !this.removedIds.has(agent.id) && !this.isSubAgent(agent.id)), prompt_states: { [agentId]: { active_prompt: this.activePrompt ? { id: this.activePrompt, status: "Running" } : null, queued_prompts: [{ id: "queued-1", prompt: "Queued prompt" }] } } }
    sessionState.SessionState.agent_activity = { [agentId]: { unread_idle_output: this.unread, waiting: this.waiting, working: this.working, ...(this.agentLiveness ? { liveness: this.agentLiveness } : {}), ...(this.lastCompletedTurnOutcome ? { last_completed_turn: { turn_id: "turn-1", outcome: this.lastCompletedTurnOutcome } } : {}) } }
    for (const agent of sessionState.SessionState.session.agents) if (this.archivedIds.has(agent.id)) (agent as { archived?: boolean }).archived = true
    for (const agent of sessionState.SessionState.session.agents) if (this.hiddenIds.has(agent.id)) (agent as { hidden?: boolean }).hidden = true
    if ("HideAgent" in request) {
      const value = request.HideAgent as { agent_id: string; hidden: boolean }
      if (value.hidden) this.hiddenIds.add(value.agent_id); else this.hiddenIds.delete(value.agent_id)
      const session = { ...sessionState.SessionState.session, agents: sessionState.SessionState.session.agents.map(({ hidden: _was, ...agent }: { hidden?: boolean; id: string }) => ({ ...agent, ...(this.hiddenIds.has(agent.id) ? { hidden: true } : {}) })) }
      return { AgentHidden: { session, agent: session.agents.find((agent: { id: string }) => agent.id === value.agent_id) } } as T
    }
    if ("SetAgentParent" in request) {
      const value = request.SetAgentParent as { agent_id: string; parent_agent_id: string | null }
      if (this.parentRefusal) throw new KernelRefusal(this.parentRefusal)
      return { AgentParentChanged: { agent: { id: value.agent_id, ...(value.parent_agent_id ? { parent_agent_id: { agent_id: value.parent_agent_id } } : {}) } } } as T
    }
    if ("ArchiveAgent" in request) {
      const value = request.ArchiveAgent as { agent_id: string; archived: boolean }
      if (value.archived) this.archivedIds.add(value.agent_id); else this.archivedIds.delete(value.agent_id)
      const session = { ...sessionState.SessionState.session, agents: sessionState.SessionState.session.agents.map((agent: { id: string }) => ({ ...agent, ...(this.archivedIds.has(agent.id) ? { archived: true } : { archived: false }) })) }
      return { AgentArchived: { session, agent: session.agents.find((agent: { id: string }) => agent.id === value.agent_id) } } as T
    }
    if ("SpawnAgent" in request) { const id = `spawned-${this.moreAgents.length + 1}`; this.moreAgents = [...this.moreAgents, id]; return { AgentSpawned: { agent: { id, session_id: "room-1" } } } as T }
    if ("AttachSessionView" in request && this.attachRefusal) throw new Error(this.attachRefusal)
    if ("AttachSessionView" in request) { await this.attachGate; await this.stateGate; return { SessionViewAttached: { attachment: { id: "attachment-1", session_id: roomId }, state: sessionState, history } } as T }
    if ("SetUserConfigValue" in request) {
      const { path, value } = request.SetUserConfigValue as { path: string; value: string }
      if (this.userConfigRefusal) throw new Error(this.userConfigRefusal)
      if (path === "agents.usage_limit_resume") this.usageLimitResume = value as "ask" | "automatic"
      if (path === "browser.h264") this.browserH264 = value === "true"
      if (path === "agents.assistant_tool_loading") this.assistantToolLoading = value as "upfront" | "on_demand"
      if (path === "agents.room_agent_tool_loading") this.roomAgentToolLoading = value as "upfront" | "on_demand"
      return { UserConfigUpdated: { path } } as T
    }
    if ("GetUserConfigSchema" in request) {
      return {
        UserConfigSchema: {
          entries: this.supportsToolLoading
            ? [
                { path: "agents.assistant_tool_loading", value_type: "enum", allowed_values: ["upfront", "on_demand"], settable: true, unsettable: true, effect: "runtime_config", status: "live", description: "" },
                { path: "agents.room_agent_tool_loading", value_type: "enum", allowed_values: ["on_demand", "upfront"], settable: true, unsettable: true, effect: "runtime_config", status: "live", description: "" },
              ]
            : [],
        },
      } as T
    }
    if ("GetUserConfig" in request) { await this.configGate; return { UserConfig: { config: { browser: { h264: this.browserH264 }, agents: { ...(this.usageLimitResume ? { usage_limit_resume: this.usageLimitResume } : {}), ...(this.assistantToolLoading ? { assistant_tool_loading: this.assistantToolLoading } : {}), ...(this.roomAgentToolLoading ? { room_agent_tool_loading: this.roomAgentToolLoading } : {}) }, providers: this.userConfig ? { default: this.userConfig.provider, model: this.userConfig.model, effort: this.userConfig.effort } : {} } } } as T }
    // Only the usage-limit decision is answered; other settings changes keep the refusal the tests of the Prompt bar rely on.
    if ("UpdateAgentConfig" in request && (request.UpdateAgentConfig as { usage_limit?: unknown }).usage_limit) {
      const value = request.UpdateAgentConfig as { session_id: string; agent_id: string; usage_limit: { action: string } }
      const child = [...this.descendants.values()].flat().find(node => node.id === value.agent_id)
      if (child?.roomId && child.roomId !== value.session_id) {
        throw new Error(`AgentNotInSession: ${value.agent_id} is in ${child.roomId}`)
      }
      if (this.usageLimitRefusal) throw new Error(this.usageLimitRefusal)
      const own = value.agent_id === "agent-1"
      const stop = own ? this.usageLimitStop : this.otherUsageLimitStops.get(value.agent_id) ?? null
      if (stop) {
        const resumesAt = typeof stop.resumes_at_ms === "number" ? stop.resumes_at_ms : Date.now() + 3_600_000
        const next = value.usage_limit.action === "resume_when_back" ? { ...stop, state: { state: "armed", at_ms: resumesAt } } : value.usage_limit.action === "continue_on" ? { ...stop, state: { state: "resuming", since_ms: Date.now() } } : { ...stop, state: { state: "declined" } }
        if (own) this.usageLimitStop = next; else this.otherUsageLimitStops.set(value.agent_id, next)
        // The kernel announces a changed tree: a sub-agent's stop is read with its node.
        const root = [...this.descendants].find(([, nodes]) => nodes.some(node => node.id === value.agent_id))?.[0]
        if (root) this.emit({ event: "agent_tree_changed", session_id: roomId, root, rev: this.treeRevision + 1 } as unknown as KernelEventRecord)
      }
      return { AgentConfigUpdated: { session: { id: roomId }, agent: { id: value.agent_id } } } as T
    }
    if ("GetClientCatalogSnapshot" in request) { await this.catalogGate; return (this.catalogFor?.((request.GetClientCatalogSnapshot as { scope: { provider: string | null; account_profiles: Record<string, string> } }).scope) ?? this.catalogReply()) as T }
    if ("AttachToSession" in request) return { SessionAttached: { attachment: { id: "workflow-attachment", session_id: (request.AttachToSession as { session_id: string }).session_id } } } as T
    if ("ListWorkflowRuns" in request) return { WorkflowRunsListed: { session_id: roomId, workflow_runs: [] } } as T
    if ("ApplyWorkflowDesignOp" in request) {
      const value = request.ApplyWorkflowDesignOp as { op_id: string; origin_client_id: string; op: { kind: string; workflow?: { id: string; alias: string } } }
      if (value.op.kind === "workflow_create" && value.op.workflow) this.createdWorkflows.push(value.op.workflow)
      return { WorkflowDesignOpAccepted: { session: sessionState.SessionState.session, event: { session_id: roomId, origin_client_id: value.origin_client_id, op_id: value.op_id, kernel_sequence: 1, op: value.op } } } as T
    }
    if ("GetSessionState" in request) return sessionState as T
    if ("ListWorkflows" in request) return { WorkflowsListed: { workflows: this.createdWorkflows } } as T
    // The kernel's answer to whoever is responsible for a workflow: it fills in the agent's label and clears a notice, then tells the Room.
    if ("SetWorkflowResponsible" in request) {
      const value = request.SetWorkflowResponsible as { workflow_ref: string; responsible: { kind: string; agent_id?: string } }
      if (this.responsibleRefusal) throw new Error(this.responsibleRefusal)
      const workflow = this.createdWorkflows.find(candidate => candidate.id === value.workflow_ref)!
      workflow.responsible = value.responsible.kind === "agent" ? { ...value.responsible, label: this.agentLabels[value.responsible.agent_id ?? ""] ?? "agent" } : value.responsible
      delete workflow.responsible_notice
      this.emit({ event: "room_workflows_changed", session_id: roomId } as never)
      return { WorkflowResponsibleSet: { workflow } } as T
    }
    if ("ClearWorkflowRunAttention" in request) {
      const run = this.workflowRuns.find(candidate => candidate.id === (request.ClearWorkflowRunAttention as { run_ref: string }).run_ref)!
      run.attention = false
      this.emit({ event: "workflow_run_updated", session_id: roomId, workflow_run: run } as never)
      queueMicrotask(() => { void this.pushResources() })
      return { WorkflowRunAttentionCleared: { run } } as T
    }
    if ("InvokeWorkflowEndpoint" in request) return { WorkflowEntryAccepted: {} } as T
    if ("GetPersonInbox" in request) return this.personInbox() as T
    if ("SearchRecall" in request) { this.recallSearches.push(String((request.SearchRecall as { query: string }).query)); return { RecallEvents: { events: this.recall, next_sequence: null } } as T }
    if ("ListNotificationSubscriptions" in request) {
      if (this.refuseSubscriptionLists > 0) { this.refuseSubscriptionLists -= 1; throw new Error("The machine did not answer in time.") }
      return this.subscriptionList() as T
    }
    if ("UpdateNotificationSubscription" in request) {
      const { subscription_id, change } = request.UpdateNotificationSubscription as { subscription_id: string; change: { paused?: { paused: boolean }; mode?: { mode: string }; subscriber?: { agent_id: string } } }
      this.notificationSubscriptions = this.notificationSubscriptions.map(row => {
        const subscription = row.subscription as Record<string, unknown>
        if (subscription.subscription_id !== subscription_id) return row
        if (change.paused) return { ...row, paused: change.paused.paused, health: change.paused.paused ? "paused" : "ok" }
        if (change.mode) return { ...row, mode: change.mode.mode }
        const agentId = change.subscriber!.agent_id
        return { ...row, subscription: { ...subscription, agent_id: agentId }, subscriber_name: agentId === "agent-1" ? "reviewer" : agentId, health: row.health === "subscriber_gone" ? "ok" : row.health }
      })
      return this.subscriptionList() as T
    }
    if ("RemoveNotificationSubscription" in request) {
      const { subscription_id } = request.RemoveNotificationSubscription as { subscription_id: string }
      this.notificationSubscriptions = this.notificationSubscriptions.filter(row => (row.subscription as Record<string, unknown>).subscription_id !== subscription_id)
      return this.subscriptionList() as T
    }
    if ("TestNotificationSubscription" in request) {
      const { subscription_id } = request.TestNotificationSubscription as { subscription_id: string }
      const row = this.notificationSubscriptions.find(entry => (entry.subscription as Record<string, unknown>).subscription_id === subscription_id)
      return { NotificationSubscriptionTested: { result: `"Review requested on PR #976" would wake ${String(row?.subscriber_name)}. Nothing was sent.` } } as T
    }
    if ("ReadNotificationTrace" in request) {
      const { subscription_id } = request.ReadNotificationTrace as { subscription_id: string }
      return { NotificationTrace: { subscription_id, lines: this.notificationTraces[subscription_id] ?? [] } } as T
    }
    if ("SetInboxCardState" in request || "SetInboxMute" in request || "SetAppNotificationRule" in request) {
      this.inboxChanges.push(request)
      if ("SetInboxMute" in request) {
        const { origin, muted } = request.SetInboxMute as { origin: { session_id: string; agent_id: string }; muted: boolean }
        this.inboxMutes = [...this.inboxMutes.filter(entry => entry.agent_id !== origin.agent_id || entry.session_id !== origin.session_id), ...(muted ? [origin] : [])]
      } else if ("SetAppNotificationRule" in request) {
        const { app_id, rule } = request.SetAppNotificationRule as { app_id: string; rule: string }
        const existing = this.inboxAppRules.find(r => r.app_id === app_id)
        if (existing) existing.rule = rule
        else this.inboxAppRules.push({ app_id, display_name: app_id, rule })
      } else {
        const { card_ids, change } = request.SetInboxCardState as { card_ids: string[]; change: { read?: { read: boolean }; seen?: Record<string, never>; snooze?: { until_ms: number | null }; dismiss?: Record<string, never> } }
        for (const cardId of card_ids) {
          if (change.dismiss) {
            this.notices = this.notices.filter(card => card.card_id !== cardId)
            this.inboxSnoozes.delete(cardId)
            continue
          }
          if (change.snooze) { if (change.snooze.until_ms === null) this.inboxSnoozes.delete(cardId); else this.inboxSnoozes.set(cardId, change.snooze.until_ms) }
          const notice = this.notices.find(card => card.card_id === cardId)
          if (change.read && notice) notice.body = { notice: { ...(notice.body as { notice: object }).notice, read: change.read.read } }
          if (change.seen && notice) {
            const inner = (notice.body as { notice: { seen_at_ms?: number | null } }).notice
            notice.body = { notice: { ...inner, seen_at_ms: inner.seen_at_ms ?? Date.now() } }
          }
        }
      }
      queueMicrotask(() => { void this.pushResources() })
      return this.personInbox() as T
    }
    if ("RespondToInteraction" in request) {
      const response = request.RespondToInteraction as { session_id?: string; interaction_id: string; choice_id: string }
      if (this.refuseInteraction !== null) throw new Error(this.refuseInteraction)
      if (response.session_id === "kernel-access") {
        this.kernelAccessInteractions = this.kernelAccessInteractions.filter(item => item.id !== response.interaction_id)
        this.onInteractionReply?.()
        queueMicrotask(() => { void this.pushResources() })
        return { KernelAccessDecisionResponded: { interaction_id: response.interaction_id } } as T
      }
      this.interactions = this.interactions.filter(item => item.id !== response.interaction_id)
      this.emit({ event: "runtime_interactions_changed", session_id: "room-1", active_interactions: this.interactions })
      this.onInteractionReply?.()
      queueMicrotask(() => { void this.pushResources() })
      return { InteractionResponded: { interaction_id: response.interaction_id, choice_id: response.choice_id, outcome: "answered" } } as T
    }
    // Asking before the latest page reaches the start of the history: the kernel names no older page.
    if ("GetSessionHistoryOutline" in request) {
      const { agent_ids: ids, cursor } = request.GetSessionHistoryOutline as { agent_ids?: string[]; cursor?: unknown }
      const agents = history.SessionHistoryOutline.agents.filter(agent => !ids || ids.includes(agent.agent_id))
      return { SessionHistoryOutline: { agents: cursor ? agents.map(({ next_cursor: _end, ...agent }) => agent) : agents } } as T
    }
    if ("CreateSessionInvite" in request) return { SessionInviteCreated: { session: { id: "room-1" }, invite: { invite_token: "test-only-invite", invite: { invite_id: "invite-1", session_id: "room-1" } } } } as T
    if ("RevokeSessionInvite" in request) return { SessionInviteRevoked: { session: { id: "room-1" } } } as T
    if ("ListSlices" in request) return { SlicesListed: { slices: [{ id: "slice-1", name: "qa-browser", status: "running", workspace_id: "workspace-1", worktree_id: "worktree-1" }] } } as T
    if ("CreateSlice" in request) { const value = request.CreateSlice as { workspace_id: string; worktree_id: string }; return { SliceCreated: { slice: { id: "slice-new", name: "New", status: "stopped", ...value } } } as T }
    if ("StartSlice" in request) { await this.sliceGate; if (this.sliceRefusal) throw new Error(this.sliceRefusal); return { SliceStarted: { slice: { id: "slice-new", status: "running", workspace_id: "workspace-1", worktree_id: "worktree-1" } } } as T }
    if ("SearchWorkspaceDirectories" in request) { await this.directoryGate; const query = (request.SearchWorkspaceDirectories as { query: string }).query; return { WorkspaceDirectoriesSearched: { directories: query.endsWith("/") ? query === "/work/studio/" ? ["/work/studio"] : [] : ["/work/studio", "/work/docs"] } } as T }
    if ("CreateWorkspaceDirectory" in request) { if (this.directoryRefusal) throw new Error(this.directoryRefusal); return { WorkspaceDirectoryCreated: { directory: (request.CreateWorkspaceDirectory as { path: string }).path } } as T }
    if ("RenameProject" in request) { const value = request.RenameProject as { project_id: string; name: string }; return { ProjectRenamed: { project: { id: value.project_id, name: value.name } } } as T }
    if ("CreateSession" in request) { await this.createGate; this.agentDefaults = (request.CreateSession as { agent_defaults: Record<string, unknown> }).agent_defaults; if (this.createRefusal) throw new Error(this.createRefusal); const late = this.lateRoom; const project = (request.CreateSession as { project_selection?: { kind?: string; project_id?: string } }).project_selection; this.createdProjectId = project?.kind === "new" ? "project-new" : project?.project_id ?? "p1"; return { SessionCreated: { session: { id: late?.id ?? "room-1", alias: late?.alias ?? "Release", project_id: this.createdProjectId }, agent: { id: late?.agentId ?? "agent-1" } } } as T }
    if ("ListWorkspaceWorktrees" in request) return { WorkspaceWorktreesListed: { workspace_empty: this.launchFolderEmpty, workspace_id: "workspace-1", worktrees: [{ path: "worktree-1", branch: "main", current: true }, { path: "worktree-2", branch: "feature" }] } } as T
    if ("ListHomeExtensionAudit" in request && this.auditRefusal) throw new Error(this.auditRefusal)
    if ("SubmitPrompt" in request) await this.submitGate
    if ("ListDescendants" in request) {
      const root = (request.ListDescendants as { agent_id: string }).agent_id
      await this.treeGate
      if (this.treeLost) throw new Error("websocket closed")
      const nodes = (this.descendants.get(root) ?? []).map((node, index) => ({ agent_id: node.id, parent_agent_id: node.parent ?? root, ...(node.roomId ? { room_id: node.roomId } : {}), kernel_id: null, alias: node.id, provider: "codex", model: null, depth: node.parent ? 2 : 1, state: node.state, outcome: node.state === "ended" || (node.state === "idle" && node.unstarted !== true) ? "completed" : null, needs_user: node.needsUser === true, ...(node.liveness ? { liveness: node.liveness } : {}), deadline_ms: null, created_at_ms: 1000 + index, ...(this.otherUsageLimitStops.has(node.id) ? { usage_limit_stop: this.otherUsageLimitStops.get(node.id) } : {}) }))
      const live = nodes.filter(node => node.state !== "ended" && node.state !== "error").length
      return { AgentTree: { tree: { root, rev: ++this.treeRevision, totals: { live, running: nodes.filter(node => node.state === "running" || node.state === "starting").length, needs_user: nodes.filter(node => node.needs_user).length }, nodes } } } as T
    }
    if ("SubmitPrompt" in request && this.submitRefusal) throw new Error(this.submitRefusal)
    if ("CancelActivePrompt" in request) {
      await this.stopGate; if (this.stopLost) throw new Error("websocket closed"); if (this.stopRefusal) throw new KernelRefusal(this.stopRefusal)
      const cancel = request.CancelActivePrompt as { session_id: string; target_agent_id: string; expected_prompt_id?: string; expected_stop_ends?: unknown }
      // Row 868 (1024): a Stop naming a list is checked against the agent's list as a set, as the kernel's changed_stop_scope does,
      // and cancels nothing when they differ; `stopEndsChangeTo` grows the list after the client's read.
      if (cancel.expected_stop_ends !== undefined) {
        const items = (list: unknown) => JSON.stringify(((list ?? []) as { kind: string; label: string }[]).map(end => `${end.kind}\u0000${end.label}`).sort())
        const stopEnds = this.stopEndsChangeTo ?? (this.agentLiveness?.stop_ends as unknown[] | undefined) ?? []
        if (this.turnStartsBeforeStop > 0 && cancel.expected_prompt_id === undefined) { this.turnStartsBeforeStop -= 1; return { StopScopeChanged: { session_id: cancel.session_id, agent_id: cancel.target_agent_id, stop_ends: stopEnds, active_prompt_id: "woken" } } as T }
        if (this.stopEndsChangeTo || items(stopEnds) !== items(cancel.expected_stop_ends)) {
          this.stopEndsChangeTo = null; this.agentLiveness = { ...this.agentLiveness, stop_ends: stopEnds }
          return { StopScopeChanged: { session_id: cancel.session_id, agent_id: cancel.target_agent_id, stop_ends: stopEnds, ...(this.activePrompt ? { active_prompt_id: this.activePrompt } : {}) } } as T
        }
      }
      // Unfenced with no turn running, the kernel ends the agent's parked tasks and what they hold.
      if (cancel.expected_prompt_id === undefined) { this.agentLiveness = null; return { AgentTaskUpdated: { session_id: cancel.session_id, task: { task_id: "task-1", agent_id: cancel.target_agent_id, state: "cancelled" } } } as T }
      return { PromptCancelled: { cancellation: { prompt: { id: "prompt-1", target_agent_id: (request.CancelActivePrompt as { target_agent_id: string }).target_agent_id, status: "Cancelling" }, started_next: this.stopStartsNext ? { id: "queued-1" } : null } } } as T }
    if ("SubmitPrompt" in request && this.queuedPromptId) return { PromptSubmitted: { session_id: (request.SubmitPrompt as { session_id: string }).session_id, outcome: { Queued: { prompt: { id: this.queuedPromptId } } } } } as T
    if ("SubmitPrompt" in request && this.startedPromptId) return { PromptSubmitted: { session_id: (request.SubmitPrompt as { session_id: string }).session_id, outcome: { Started: { prompt: { id: this.startedPromptId } } } } } as T
    if ("ReadLocalUiState" in request && this.localUiState) {
      return { LocalUiStateSnapshot: { revision: this.localUiState.revision, state: this.localUiState.state ? structuredClone(this.localUiState.state) : null } } as T
    }
    if ("SaveLocalUiState" in request && this.localUiState) {
      const body = request.SaveLocalUiState as { expected_revision: number; state: Record<string, unknown> }
      if (body.expected_revision !== this.localUiState.revision) {
        throw Object.assign(new Error("conflict"), { code: "local_ui_state_conflict" })
      }
      this.localUiState.revision += 1
      this.localUiState.state = structuredClone(body.state)
      this.localUiState.saves.push(structuredClone(body.state))
      return { LocalUiStateSaved: { revision: this.localUiState.revision } } as T
    }
    if ("ListKernelAccessGrants" in request) return { KernelAccessGrantsListed: { grants: this.accessGrants, sudo_turns: this.sudoWindows } } as T
    if ("ExtendKernelSudo" in request) { this.sudoWindows = this.sudoWindows.map(item => ({ ...(item as object), revision: 8, duration_minutes: 120 })); return { KernelSudoExtended: {} } as T }
    if ("RevokeKernelAccessGrant" in request) {
      const target = (request.RevokeKernelAccessGrant as { grant_id?: string | null } | undefined)?.grant_id ?? null
      if (target === null) this.accessGrants = []
      else this.accessGrants = this.accessGrants.filter(grant => grant.grant_id !== target)
      this.sudoWindows = []
      return { KernelAccessRevoked: {} } as T
    }
    if ("CreateAgentTrigger" in request) { if (this.triggerRefusal) throw new Error(this.triggerRefusal); return { AgentTriggerCreated: { trigger: { id: "trigger-1", ...(request.CreateAgentTrigger as object) }, session: { id: roomId } } } as T }
    if ("PreviewWorkflowSchedule" in request) return { WorkflowSchedulePreviewed: { preview: { trigger: (request.PreviewWorkflowSchedule as { trigger: unknown }).trigger, next_run_at_ms: [Date.UTC(2026, 10, 13, 8, 30), Date.UTC(2026, 10, 14, 8, 30), Date.UTC(2026, 10, 15, 8, 30)] } } } as T
    if ("DetachFromSession" in request) return {} as T
    if ("GetCredentialVaultStatus" in request) return { CredentialVaultStatus: { status: { unlocked: this.dictation.keyState !== "locked" }, unlock: { durations: [{ kind: "once" }, { kind: "minutes", minutes: 30 }, { kind: "minutes", minutes: 60 }, { kind: "until_kernel_stops" }], default: { kind: "minutes", minutes: 60 } } } } as T
    if ("GetRemoteJobPolicy" in request && this.remoteJobPolicy) return { RemoteJobPolicy: { result: { policy: this.remoteJobPolicy.policy, effective_policy: this.remoteJobPolicy.policy ?? this.remoteJobPolicy.inherited_policy, inherited_policy: this.remoteJobPolicy.inherited_policy, source: this.remoteJobPolicy.policy ? "session" : "project" } } } as T
    if ("SetRemoteJobPolicy" in request && this.remoteJobPolicy) {
      const next = (request.SetRemoteJobPolicy as { policy: "off" | "when_busy" | "always_heavy" | null }).policy
      this.remoteJobPolicy = { ...this.remoteJobPolicy, policy: next }
      return { RemoteJobPolicy: { result: { policy: next, effective_policy: next ?? this.remoteJobPolicy.inherited_policy, inherited_policy: this.remoteJobPolicy.inherited_policy, source: next ? "session" : "project" } } } as T
    }
    if ("SetCredentialSecret" in request) {
      const key = (request.SetCredentialSecret as { key: string }).key
      if (key.startsWith("voice-")) this.voice.keyState = "saved"
      else this.dictation.keyState = "saved"
      return { CredentialSecretStored: { key } } as T
    }
    if ("Dictation" in request) return await this.answerDictation((request.Dictation as { command: Record<string, unknown> }).command) as T
    if ("VoiceConversation" in request) return this.answerVoiceConversation((request.VoiceConversation as { command: Record<string, unknown> }).command) as T
    if ("Device" in request) {
      const cmd = (request.Device as { command: Record<string, unknown> }).command
      if (cmd?.op === "sound" && this.sound !== null) {
        if (cmd.action === "set_muted" && cmd.target === "input") {
          if (this.sound.unmuteFail) throw new Error("wpctl refused unmute")
          this.sound.inputMuted = Boolean(cmd.muted)
        }
        return { Device: { result: { op: "sound", sound: { outputs: [], inputs: [{ id: 52, name: "Built-in Audio Top Microphone", default: true, volume_percent: 100, muted: this.sound.inputMuted }] } } } } as T
      }
      throw new Error("unknown variant `Device`")
    }
    if ("Voice" in request) {
      const cmd = (request.Voice as { command: Record<string, unknown> }).command
      if (cmd?.op === "capabilities") {
        return { Voice: { result: { event: "capabilities", providers: this.voiceCapabilities } } } as T
      }
      if (cmd?.op === "bind_app_provider") {
        return { Voice: { result: { event: "app_provider_bound", installation_id: cmd.installation_id, provider_id: cmd.provider_id } } } as T
      }
      return await this.answerVoice(cmd) as T
    }
    if ("SuggestSessionAlias" in request) { const workspace = (request.SuggestSessionAlias as { workspace_id: string }).workspace_id; return { SessionAliasSuggested: { workspace_id: workspace, alias: `${workspace.split("/").filter(Boolean).at(-1) ?? "room"}-1` } } as T }
    if ("AliasAgent" in request) { const named = request.AliasAgent as { agent_id: string; alias: string }; return { AgentAliased: { agent: { id: named.agent_id, alias: named.alias }, session: { id: "room-1" } } } as T }
    if ("AliasSession" in request) { this.renamedTo = (request.AliasSession as { alias: string }).alias; return { SessionAliased: { session: { id: "room-1" } } } as T }
    if ("SetRoomPinned" in request || "SetProjectPinned" in request) { await this.starGate; if (this.starRefusal) throw new KernelRefusal(this.starRefusal) }
    if ("SetRoomPinned" in request) { this.roomPinned = (request.SetRoomPinned as { pinned: boolean }).pinned; return { RoomPinned: { session: { id: "room-1", pinned: this.roomPinned } } } as T }
    if ("SetProjectPinned" in request) { this.projectPinned = (request.SetProjectPinned as { pinned: boolean }).pinned; return { ProjectPinned: { project: { id: "p1", name: "Main", status: "active", pinned: this.projectPinned } } } as T }
    if ("EndSession" in request) {
      const roomId = (request.EndSession as { session_id: string }).session_id
      this.endedIds.add(roomId)
      if (roomId === "room-1") this.ended = true
      return { SessionEnded: { session: { id: roomId, status: "Ended", alias: roomId === "room-1" ? this.renamedTo ?? "Release" : this.lateRoom?.alias ?? roomId } } } as T
    }
    if ("RestoreSession" in request) {
      const roomId = (request.RestoreSession as { session_id: string }).session_id
      if (this.restoreRefusal) throw new KernelRefusal(this.restoreRefusal)
      const room = this.archivedRooms.find(each => each.id === roomId)
      this.archivedRooms = this.archivedRooms.filter(each => each.id !== roomId)
      return { SessionRestored: { session: { id: roomId, status: "Parked", alias: room?.alias ?? roomId } } } as T
    }
    if ("ListArchivedSessions" in request) {
      if (request.ListArchivedSessions !== null) throw new Error("invalid type: expected unit struct ListArchivedSessionsRequest (null)")
      return { ArchivedSessionsListed: { sessions: this.archivedRooms } } as T
    }
    if ("ListSessions" in request) {
      if (request.ListSessions !== null) throw new Error("invalid type: expected unit struct ListSessionsRequest (null)")
      if (this.listSessionsGate) await this.listSessionsGate
      return { SessionsListed: { sessions: this.listedSessions } } as T
    }
    if ("UpdateAgentTrigger" in request) {
      if (this.addressUpdateRefusal) throw new KernelRefusal(this.addressUpdateRefusal)
      const update = request.UpdateAgentTrigger as { session_id: string; trigger_id: string; enabled?: boolean }
      let updatedTrigger: Record<string, unknown> | undefined
      if (typeof update.enabled === "boolean") {
        for (const session of this.listedSessions) {
          if (session.id !== update.session_id || !Array.isArray(session.agent_triggers)) continue
          for (const trigger of session.agent_triggers as Record<string, unknown>[]) {
            if (trigger.id === update.trigger_id) {
              trigger.enabled = update.enabled
              updatedTrigger = { ...trigger }
            }
          }
        }
      }
      return { AgentTriggerUpdated: { ...(updatedTrigger ? { trigger: updatedTrigger } : {}) } } as T
    }
    if ("AcknowledgeAgentOutputSeen" in request) { this.unread = false; return {} as T }
    if ("Assistants" in request) return this.answerAssistants(request.Assistants as Record<string, unknown>) as T
    if ("RegisterUiSurface" in request) return { UiSurfaceRegistered: { surface_id: "uis-1" } } as T
    return this.snapshot() as T
  }
  private answerAssistants(command: Record<string, unknown>) {
    const makeAssistant = (input: Record<string, unknown>, makeDefault: boolean): AssistantView => {
      const seq = ++this.nextAssistantSeq
      const stamp = makeDefault ? ++this.nextDefaultStamp : null
      const name = typeof input.name === "string" && input.name.trim() ? input.name.trim() : this.assistants.length === 0 ? "Assistant" : `Assistant ${seq}`
      return {
        assistant_id: `assistant-${String(seq).padStart(32, "0")}`,
        name,
        provider: String(input.provider ?? "claude"),
        model: typeof input.model === "string" ? input.model : null,
        account_profile: typeof input.account_profile === "string" ? input.account_profile : null,
        effort: typeof input.effort === "string" ? input.effort : null,
        is_default: makeDefault,
        default_since_ms: stamp,
        thread: { session_id: `hidden-assistant-${seq}`, agent_id: `assistant-agent-${seq}` },
        machine_alias: "studio",
        activity: "idle",
        created_at_ms: 1_797_239_000_000 + seq,
      }
    }
    switch (command.action) {
      case "list":
        return { Assistants: { result: { kind: "listed", assistants: [...this.assistants] } } }
      case "create": {
        const makeDefault = command.make_default === true
        const created = makeAssistant(command, makeDefault)
        this.assistants = [...(makeDefault ? this.assistants.map(item => ({ ...item, is_default: false })) : this.assistants), created]
        return { Assistants: { result: { kind: "created", assistant: created } } }
      }
      case "ensure_default": {
        const existing = this.assistants.find(item => item.is_default)
        if (existing) return { Assistants: { result: { kind: "ensured", assistant: existing, created: false } } }
        const created = makeAssistant(command, true)
        this.assistants = [...this.assistants, created]
        return { Assistants: { result: { kind: "ensured", assistant: created, created: true } } }
      }
      case "set_default": {
        const id = String(command.assistant_id)
        const stamp = ++this.nextDefaultStamp
        let updated: AssistantView | null = null
        this.assistants = this.assistants.map(item => {
          if (item.assistant_id === id) {
            updated = { ...item, is_default: true, default_since_ms: stamp }
            return updated
          }
          return { ...item, is_default: false }
        })
        if (!updated) throw new KernelRefusal("assistant not found")
        return { Assistants: { result: { kind: "updated", assistant: updated } } }
      }
      case "clear_default": {
        const id = String(command.assistant_id)
        let updated: AssistantView | null = null
        this.assistants = this.assistants.map(item => {
          if (item.assistant_id !== id) return item
          updated = { ...item, is_default: false, default_since_ms: null }
          return updated
        })
        if (!updated) throw new KernelRefusal("assistant not found")
        return { Assistants: { result: { kind: "updated", assistant: updated } } }
      }
      case "rename": {
        const id = String(command.assistant_id)
        const name = String(command.name ?? "").trim()
        let updated: AssistantView | null = null
        this.assistants = this.assistants.map(item => {
          if (item.assistant_id !== id) return item
          updated = { ...item, name }
          return updated
        })
        if (!updated) throw new KernelRefusal("assistant not found")
        return { Assistants: { result: { kind: "updated", assistant: updated } } }
      }
      case "delete": {
        const id = String(command.assistant_id)
        this.assistants = this.assistants.filter(item => item.assistant_id !== id)
        return { Assistants: { result: { kind: "deleted", assistant_id: id } } }
      }
      default:
        throw new KernelRefusal(`unknown assistant action ${String(command.action)}`)
    }
  }
  private async answerDictation(command: Record<string, unknown>) {
    const state = this.dictation, better = this.betterDictation
    const status = () => ({ Dictation: { result: { event: "status", status: { configured: state.configured, key_state: state.service === "local" ? "not_required" : state.keyState, service: state.service, vault_key: state.service === "local" ? null : `dictation-user-${state.service}`, model_id: "whisper-base-q5_1", model_size_bytes: 59_707_625, languages: state.languages, auto_detect: state.autoDetect, languages_chosen: state.languagesChosen, model: state.model === "downloading" ? { state: "downloading", received_bytes: state.receivedBytes, total_bytes: 59_707_625 } : state.model === "failed" ? { state: "failed", reason: state.reason } : { state: state.model }, ...(better ? { better: { model_id: "parakeet-tdt-0.6b-v3-int8", size_bytes: 706_242_788, free_bytes_needed: 1_972_000_000, memory_bytes: 1_140_000_000, in_use: better.inUse, small_model_ready: better.smallReady, model: better.state === "downloading" ? { state: "downloading", received_bytes: 176_560_697, total_bytes: 706_242_788 } : better.state === "failed" ? { state: "failed", reason: "The download stopped for a call. Start it again to go on." } : { state: better.state } } } : {}) } } } })
    switch (command.op) {
      case "set_service": state.configured = true; state.service = command.service as typeof state.service; return status()
      case "clear_service": state.configured = false; state.service = "local"; return status()
      case "set_languages":
        if (state.setLanguagesFailure) throw new KernelRefusal(state.setLanguagesFailure)
        state.languages = Array.isArray(command.languages) ? command.languages.map(String) : []
        state.autoDetect = command.auto_detect === true
        state.languagesChosen = true
        return status()
      case "download_better_model":
        if (!better!.onWifi && command.mobile_data !== true) throw new KernelRefusal("This phone is not on Wi-Fi. (code=dictation_mobile_data)")
        better!.state = "downloading"
        return status()
      case "use_better_model": better!.inUse = command.on === true; return status()
      case "download_model": if (state.model === "not_downloaded" || state.model === "failed") state.model = "downloading"; return status()
      case "append_audio": state.audioBytes += atob(command.pcm_base64 as string).length; return { Dictation: { result: { event: "audio_accepted", upload_id: command.upload_id, received_bytes: state.audioBytes } } }
      case "discard_audio": return { Dictation: { result: { event: "audio_discarded", upload_id: command.upload_id } } }
      case "transcribe_partial": {
        if (state.partialFailure) throw new Error(state.partialFailure)
        state.partialCalls += 1
        const text = state.partialTexts.length > 0 ? state.partialTexts[Math.min(state.partialCalls - 1, state.partialTexts.length - 1)]! : state.text
        const stablePrefix = state.partialCalls > 1 && state.partialTexts.length > 1 ? state.partialTexts[Math.min(state.partialCalls - 2, state.partialTexts.length - 1)]! : ""
        return { Dictation: { result: { event: "partial_transcript", text, stable_prefix: stablePrefix, language: "en", processed_bytes: state.audioBytes } } }
      }
      case "transcribe": await state.transcribeGate; if (state.failure) throw new Error(`speech failed (code=dictation_${state.failure})`); return { Dictation: { result: { event: "transcript", text: state.text, language: "en" } } }
      default: await state.statusGate; return status()
    }
  }
  /** Live voice conversations and read-aloud (row 1248): what was asked, and the feed a test drives. */
  readonly voiceConversations: Record<string, unknown>[] = []
  private nextVoiceConversation = 0
  answerVoiceConversation(command: Record<string, unknown>) {
    this.voiceConversations.push(command)
    if (command.op === "read_aloud" || command.op === "start") {
      if (command.op === "read_aloud" && !this.voice.configured) {
        throw new KernelRefusal("No voice service is configured. Choose a voice service in Settings -> Voice, then try again.")
      }
      const target = command.target as { session_id: string; agent_id: string }
      const conversation = {
        conversation_id: `voice-${++this.nextVoiceConversation}`, target, agent_name: target.agent_id,
        engine: command.op === "read_aloud" ? { kind: "read_aloud", service: "local" } : { kind: "live", provider_id: "openai", stand_in: true },
        state: "listening", speaker: true, started_at_unix_ms: 1,
      }
      return { VoiceConversation: { result: { event: "conversation", conversation } } }
    }
    return { VoiceConversation: { result: { event: "ended", conversation_id: command.conversation_id } } }
  }
  /** One change on a conversation's `voice_conversation` feed. */
  emitVoiceConversation(conversationId: string, data: Record<string, unknown>) {
    this.emit({ event: "kernel_resource_changed", resource: "voice_conversation", params: { conversation_id: conversationId }, revision: JSON.stringify(data), body: { snapshot: { data } } } as unknown as KernelEventRecord)
  }
  /** The person's own voice on this machine; undefined on one that cannot check it. */
  ownerVoice: { recorded_at_ms: number | null; failure?: string } | undefined
  private async answerVoice(command: Record<string, unknown>) {
    if (this.statusValue.state === "ready" && this.statusValue.protocol !== null && this.statusValue.protocol < 603) {
      throw new Error("unknown variant `Voice`")
    }
    const state = this.voice
    const status = () => ({
      Voice: {
        result: {
          event: "status",
          status: {
            configured: state.configured,
            key_state: state.service === "local" ? "not_required" : state.keyState,
            service: state.service,
            local_supported: state.localSupported,
            vault_key: state.service === "local" ? null : `voice-user-${state.service}`,
            model_id: "en_US-ljspeech-medium",
            model_size_bytes: state.modelSizeBytes,
            voice: state.voice,
            language: state.language,
            model: state.model === "downloading"
              ? { state: "downloading", received_bytes: state.receivedBytes, total_bytes: state.modelSizeBytes }
              : state.model === "failed"
                ? { state: "failed", reason: state.reason }
                : { state: state.model },
            ...(this.ownerVoice ? { owner_voice: { recorded_at_ms: this.ownerVoice.recorded_at_ms } } : {}),
          },
        },
      },
    })
    switch (command.op) {
      case "record_owner_voice":
        if (this.ownerVoice?.failure) throw new Error(`refused (code=${this.ownerVoice.failure})`)
        this.ownerVoice = { recorded_at_ms: Date.UTC(2026, 11, 22, 12) }
        return status()
      case "delete_owner_voice": this.ownerVoice = { recorded_at_ms: null }; return status()
      case "set_service": state.configured = true; state.service = command.service as typeof state.service; return status()
      case "clear_service": state.configured = false; state.service = "local"; return status()
      case "set_voice": state.voice = (command.voice as string | null) ?? null; return status()
      case "set_language": state.language = (command.language as string | null) ?? null; return status()
      case "download_model": if (state.model === "not_downloaded" || state.model === "failed") state.model = "downloading"; return status()
      case "speak_text":
      case "speak_agent_answer": {
        await state.speakGate
        if (state.failure) throw new Error(`voice failed (code=voice_${state.failure})`)
        const utteranceId = `utt-${++state.nextUtteranceSeq}`
        return { Voice: { result: { event: "utterance_ready", utterance_id: utteranceId, spoken_text: state.spokenText, sample_rate_hz: state.sampleRateHz, total_bytes: state.pcm.byteLength, truncated: false } } }
      }
      case "read_audio_chunk": {
        await state.chunkGate
        const offset = Number(command.offset ?? 0)
        const slice = state.pcm.subarray(offset, offset + state.chunkSize)
        const eof = offset + slice.byteLength >= state.pcm.byteLength
        let binary = ""
        for (let index = 0; index < slice.byteLength; index++) binary += String.fromCharCode(slice[index]!)
        return { Voice: { result: { event: "audio_chunk", utterance_id: command.utterance_id, offset, pcm_base64: btoa(binary), eof } } }
      }
      case "cancel_speak":
        return { Voice: { result: { event: "cancelled", utterance_id: command.utterance_id ?? null } } }
      default:
        await state.statusGate
        return status()
    }
  }
  emit<T extends KernelEventRecord>(event: T, source?: KernelEventSource) {
    // A test announces a change as if it came later than the Room list read before it: the Navigator reads it at once, not after the gap between two reads.
    if (announcesChange.has(event.event)) timePassed.ms += inventoryReadGapMs
    for (const listener of [...this.eventListeners]) listener(event, source)
  }
  onEvent(handler: (event: KernelEventRecord, source?: KernelEventSource) => void) { this.eventListeners.add(handler); return () => { this.eventListeners.delete(handler) } }
  async watchSession(roomId: string, attachmentId: string) { this.subscriptions.set(attachmentId, roomId); this.emit({ event: "passkey_prompts_changed", prompts: [], kernel_now_ms: Date.now() } as never) }
  async unwatchSession(_roomId: string, attachmentId: string) { this.subscriptions.delete(attachmentId) }
  /** The UI surface subscription: a kernel at the UI surface protocol registers the shell and sends it agents' UI calls (`emit`). */
  async openUiSurface() { return "ui-surface-subscription" }
  async watchRoomList() {}
  /** The kernel resource feed as the kernel serves it: each new watch is read with the request it replaces and pushed, and pushed again after a change. */
  resourceWatches: readonly KernelResourceWatch[] = []
  async watchResources(watches: readonly KernelResourceWatch[]): ReturnType<KernelLink["watchResources"]> {
    const known = new Set(this.resourceWatches.map(watch => JSON.stringify([watch.resource, watch.params])))
    this.resourceWatches = watches
    const fresh = watches.filter(watch => !known.has(JSON.stringify([watch.resource, watch.params])))
    queueMicrotask(() => { void this.pushResources(fresh) })
    return []
  }
  subscriptionList() {
    return { NotificationSubscriptions: { subscriptions: this.notificationSubscriptions, responsibilities: this.notificationResponsibilities } }
  }

  personInbox() {
    const snoozed = (cardId: string) => this.inboxSnoozes.get(cardId) ?? null
    const needsYou = [
      ...this.interactions.map(interaction => ({ card_id: interaction.id, session_id: "room-1", snoozed_until_ms: snoozed(String(interaction.id)), body: { needs_you: { interaction } } })),
      ...this.kernelAccessInteractions.map(interaction => ({ card_id: interaction.id, session_id: "kernel-access", snoozed_until_ms: snoozed(String(interaction.id)), body: { needs_you: { interaction } } })),
    ]
    // As the kernel derives them: a finished run that still needs the person, and a subscription that stopped delivering.
    const runs = this.workflowRuns.filter(run => run.attention === true && run.outcome).map(run => ({ card_id: `run:${run.id}`, session_id: "room-1", snoozed_until_ms: snoozed(`run:${run.id}`),
      body: { workflow: { workflow_id: run.workflow_id, workflow_name: this.createdWorkflows.find(workflow => workflow.id === run.workflow_id)?.alias, run_id: run.id, run_number: run.number, outcome: run.outcome, at_ms: run.created_at_ms } } }))
    const flags = this.inboxFlags.map(flag => ({ card_id: `flag:${flag.subscription_id}`, session_id: "room-1", snoozed_until_ms: snoozed(`flag:${flag.subscription_id}`), body: { flag } }))
    return { PersonInbox: { cards: [...needsYou, ...this.notices.map(card => ({ ...card, snoozed_until_ms: snoozed(String(card.card_id)) })), ...runs, ...flags], mutes: this.inboxMutes, app_rules: this.inboxAppRules } }
  }
  async pushResources(watches: readonly KernelResourceWatch[] = this.resourceWatches) {
    const reads: Readonly<Record<string, (params: Readonly<Record<string, unknown>>) => KernelRequest>> = {
      vault_status: () => ({ GetCredentialVaultStatus: null }),
      vault_entries: () => ({ ListCredentials: null }),
      provider_accounts: () => ({ ListProviderAccountProfiles: {} }),
      provider_account_copies: () => ({ ListProviderAccountProfiles: {} }),
      app_installations: params => ({ ListAppInstallations: { session_id: params.session_id ?? null, after: null, limit: 100 } }),
      person_inbox: () => ({ GetPersonInbox: null }),
      device_areas: () => ({ Device: { command: { op: "areas" } } }),
      device_area: params => {
        if (params.area === "lock") return { Device: { command: { op: "lock", action: "status" } } }
        if (params.area === "network") return { Device: { command: { op: "wifi", action: "status" } } }
        if (params.area === "modem") return { Device: { command: { op: "mobile", action: "status" } } }
        return { Device: { command: { op: "areas" } } }
      },
    }
    for (const watch of watches) {
      if (watch.resource === "person_doc" && this.personDoc) {
        const data = this.personDocData
        this.emit({ event: "kernel_resource_changed", resource: "person_doc", params: {}, revision: JSON.stringify(data), body: { snapshot: { data } } } as unknown as KernelEventRecord)
        continue
      }
      if (watch.resource === "archived_rooms") {
        const data = { rooms: this.archivedRooms }
        this.emit({ event: "kernel_resource_changed", resource: watch.resource, params: watch.params, revision: JSON.stringify(data), body: { snapshot: { data } } } as unknown as KernelEventRecord)
        continue
      }
      const read = reads[watch.resource]
      if (!read) continue
      const response = await this.send<Record<string, unknown>>(read(watch.params)).catch(() => null)
      const payload = response ? Object.values(response)[0] : undefined
      const data = watch.resource === "provider_account_copies" ? (payload as { copies?: unknown } | undefined)?.copies ?? [] : payload
      if (data === undefined) continue
      this.emit({ event: "kernel_resource_changed", resource: watch.resource, params: watch.params, revision: JSON.stringify(data), body: { snapshot: { data } } } as unknown as KernelEventRecord)
    }
  }
  emitMachineRoomResources(processes: readonly unknown[], diskUsage: readonly unknown[] = [], roomId = "room-1") {
    const data = { processes, disk_usage: diskUsage }
    this.emit({ event: "kernel_resource_changed", resource: "machine_room_resources", params: { session_id: roomId },
      revision: JSON.stringify(data), body: { snapshot: { data } } } as unknown as KernelEventRecord)
  }
  status() { return this.statusValue }
  onStatus(listener: (status: KernelLinkStatus) => void) { this.statusListeners.add(listener); return () => { this.statusListeners.delete(listener) } }
  async close() {}
  setStatus(status: KernelLinkStatus) {
    if (status.state === "ready") timePassed.ms += inventoryReadGapMs
    this.statusValue = status; for (const listener of [...this.statusListeners]) listener(status) }
}

/** A Desk arrangement to start from: `windows` lists the tabs of each window; `desks` adds empty Desks after the first. */
export function arrangement(windows: readonly number[], desks = 1): ShellState {
  let state = initialShellState()
  let count = 0
  windows.forEach(tabs => {
    state = openWindow(state, { id: "", title: `Window ${++count}` })
    const windowId = state.desks[0]!.focusedWindowId!
    for (let extra = 1; extra < tabs; extra++) state = addWindowTab(state, windowId, { id: "", title: `Window ${++count}` })
  })
  for (let desk = 1; desk < desks; desk++) state = addDesk(state)
  return desks > 1 ? switchDesk(state, state.desks[0]!.id) : state
}

/** A kernel whose configured default provider is Codex: what a person who set it up with Codex has. */
export const codexConfigured = ({ kernel }: { readonly kernel: FakeKernel }) => { kernel.userConfig = { provider: "codex", model: "demo-model", effort: "high" } }

export async function mount(t: { after(fn: () => Promise<void>): void }, options: { kernels?: readonly FakeKernel[]; localKernelId?: KernelId | null; callScreenDrawn?: Parameters<typeof startTerminalOs>[1]["callScreenDrawn"]; ringingCalls?: unknown; screenLock?: unknown; machines?: Parameters<typeof startTerminalOs>[1]["machines"]; remoteJobs?: Parameters<typeof startTerminalOs>[1]["remoteJobs"] | null; now?: NavigatorDeps["now"]; schedule?: NavigatorDeps["schedule"]; /** How the page's link to the kernel checks it is alive; the browser clock when absent. */ liveness?: NavigatorDeps["liveness"]; directory?: KernelDirectory; collaboration?: Collaboration; clipboard?: ClipboardPort; /** The address the page is served from. */ url?: string; dictation?: Parameters<typeof startTerminalOs>[1]["dictation"]; voicePlayer?: Parameters<typeof startTerminalOs>[1]["voicePlayer"]; voiceAudioDriver?: Parameters<typeof startTerminalOs>[1]["voiceAudioDriver"]; shell?: ShellState; roomBrowser?: Parameters<typeof startTerminalOs>[1]["roomBrowser"]; entries?: KernelEntry[]; extensions?: Parameters<typeof startTerminalOs>[1]["extensions"]; signInHref?: string | (() => string); compact?: boolean; machineEnrollment?: Parameters<typeof startTerminalOs>[1]["machineEnrollment"]; promptCapture?: Parameters<typeof startTerminalOs>[1]["promptCapture"]; promptNotes?: Parameters<typeof startTerminalOs>[1]["promptNotes"]; invites?: Parameters<typeof startTerminalOs>[1]["invites"]; identity?: Parameters<typeof startTerminalOs>[1]["identity"]; principal?: string; /** What an earlier page remembered; a fresh, empty store when absent. */ data?: DataStore; /** Where the data layer keeps its records between pages; a new in-memory one when absent. */ persistence?: ResourcePersistence; /** The id the shell's viewer has for kernels. */ principalReady?: Promise<string>; principalDelay?: Promise<void>; storage?: ReturnType<typeof memoryStorage>; linkCarriers?: Parameters<typeof startTerminalOs>[1]["linkCarriers"]; assistants?: Parameters<typeof startTerminalOs>[1]["assistants"]; beforeStart?: (parts: { readonly doc: Document; readonly kernel: FakeKernel }) => void; afterStart?: (doc: Document) => void; /** Changes the navigator before the shell draws, so what the first frame opens on it goes through the change. */ navigatorReady?: (navigator: Navigator) => void; /** The `navigator.platform` the page reports; a Mac unless a test says otherwise. */ platform?: string; /** Where this browser keeps its person document copy; a new in-memory one when absent. */ personDoc?: PersonDocPersistence; /** The person-doc client (which loads after the first render) starts once this settles. */ personDocLoaded?: Promise<void> } = {}) {
  const dom = new JSDOM('<!doctype html><html data-theme="dark"><body><div id="app"></div></body></html>', { pretendToBeVisual: true, ...(options.url ? { url: options.url } : {}) })
  dom.window.HTMLElement.prototype.scrollIntoView = () => {}
  Object.defineProperty(dom.window.navigator, "platform", { value: options.platform ?? "MacIntel", configurable: true })
  dom.window.HTMLDialogElement.prototype.showModal = function () { this.setAttribute("open", "") }
  dom.window.HTMLDialogElement.prototype.close = function () { this.removeAttribute("open") }
  const previous = { window: globalThis.window, document: globalThis.document, HTMLElement: globalThis.HTMLElement, Node: globalThis.Node, FileReader: globalThis.FileReader }
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement, Node: dom.window.Node, FileReader: dom.window.FileReader, IS_REACT_ACT_ENVIRONMENT: true })
  // jsdom has no matchMedia: a wide screen shows the dock, a compact one shows a single window.
  Object.assign(dom.window, { matchMedia: () => ({ matches: options.compact === true, addEventListener: () => {}, removeEventListener: () => {} }) })
  const observers = new Set<{ target: Element | null; callback: IntersectionObserverCallback }>()
  Object.assign(dom.window, { IntersectionObserver: class {
    target: Element | null = null
    constructor(readonly callback: IntersectionObserverCallback) { observers.add(this) }
    observe(target: Element) { this.target = target }
    disconnect() { observers.delete(this) }
  } })
  const presentOutput = async (visible = true) => {
    await act(async () => {
      for (const observer of observers) {
        const target = observer.target
        if (!target) continue
        target.getBoundingClientRect = () => ({ x: 0, y: 0, left: 0, top: 0, right: 200, bottom: 2, width: 200, height: 2, toJSON: () => ({}) })
        Object.assign(dom.window.document, { elementFromPoint: () => target })
        // A hidden subtree (a view that is not showing) is not in the viewport.
        const showing = visible && !target.closest("[hidden]")
        observer.callback([{ target, isIntersecting: showing, intersectionRatio: showing ? 1 : 0 } as IntersectionObserverEntry], {} as IntersectionObserver)
      }
      await new Promise(resolve => setTimeout(resolve, 30))
    })
  }
  const kernel = new FakeKernel(id("k1"))
  options.beforeStart?.({ doc: dom.window.document, kernel })
  const entries = options.entries ?? [{ kernelId: id("k1"), displayName: "studio", issuer: "cloud", presence: "online" } satisfies KernelEntry]
  const directory: KernelDirectory = options.directory ?? { list: async () => entries, onChanged: () => () => {} }
  const storage = options.storage ?? memoryStorage()
  const persistence = options.persistence ?? memoryResourcePersistence()
  const data = options.data ?? createDataStore({ principal: options.principal ?? "person-1", persistence })
  const navigator = startNavigator({ directory, collaboration: options.collaboration, openKernelLink: kernelId => options.kernels?.find(item => item.kernelId === kernelId) ?? kernel, data, now: options.now ?? (() => Date.now() + timePassed.ms), ...(options.schedule ? { schedule: options.schedule } : {}), ...(options.liveness ? { liveness: options.liveness } : {}) })
  options.navigatorReady?.(navigator)
  if (options.shell) saveShellState(storage, options.principal ?? "person-1", options.shell)
  const personDoc = options.personDoc ?? storage.personDoc
  // The data layer remembers the document the last page showed (the browser reads its records before the first render).
  const remembered = await personDoc.read(options.principal ?? "person-1")
  if (remembered && data.view(personDocResource, null, undefined).state !== "data") data.put(personDocResource, null, undefined, { ...resolvedPersonDoc(remembered), deviceOnly: Object.keys(remembered.deviceOnly) })
  let unmount = () => {}
  let stopPersonDoc = () => {}
  let personDocClient: PersonDocClient | null = null
  await act(async () => {
    const look = browserLook(dom.window as unknown as Window, async (show, preview) => { await options.personDocLoaded; const client = startPersonDoc({ kernels: navigatorPersonDocKernels(navigator), data, resource: personDocResource, lookKit, show, preview, store: { persistence: personDoc } }); stopPersonDoc = client.close; personDocClient = client; return client }, () => storage.local)
    const pairingEnrollment = options.machineEnrollment
    const resolvedExtensions = options.extensions
    unmount = startTerminalOs(dom.window.document, {
      look,
      identity: options.identity ?? { principal: async () => { await options.principalDelay; return options.principalReady ?? options.principal ?? "person-1" }, lastPrincipal: () => null, userId: () => null },
      storage,
      navigator,
      data,
      ...(options.localKernelId !== undefined ? { localKernelId: options.localKernelId } : {}),
      ...(options.callScreenDrawn ? { callScreenDrawn: options.callScreenDrawn } : {}), ringingCalls: options.ringingCalls, screenLock: options.screenLock,
      ...(options.machines ? { machines: options.machines } : {}),
      ...(options.clipboard ? { clipboard: options.clipboard } : {}),
      ...(options.roomBrowser ? { roomBrowser: options.roomBrowser } : {}),
      ...(options.promptCapture ? { promptCapture: options.promptCapture } : {}),
      ...(options.promptNotes ? { promptNotes: options.promptNotes } : {}),
      ...(options.invites ? { invites: options.invites } : {}),
      ...(options.dictation ? { dictation: options.dictation } : {}),
      ...(options.voicePlayer ? { voicePlayer: options.voicePlayer } : {}),
      ...(options.voiceAudioDriver ? { voiceAudioDriver: options.voiceAudioDriver } : {}),
      ...(pairingEnrollment ? { machineEnrollment: pairingEnrollment } : {}),
      ...(options.remoteJobs ? { remoteJobs: options.remoteJobs } : {}),
      ...(options.linkCarriers ? { linkCarriers: options.linkCarriers } : {}),
      ...(options.assistants ? { assistants: options.assistants } : {}),
      ...(resolvedExtensions ? { extensions: resolvedExtensions } : {}),
    })
    options.afterStart?.(dom.window.document)
  })
  let disposed = false
  const dispose = async () => {
    if (disposed) return
    disposed = true
    await act(async () => { unmount() })
    stopPersonDoc()
    await navigator.close()
    Object.assign(globalThis, previous); delete (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT
    dom.window.close()
  }
  t.after(dispose)
  const doc = dom.window.document
  // A section is a landmark: axe `aria-allowed-role` rejects the menu role on it, so no menu a test opens may be one.
  const menusAreNotSections = () => assert.ok(doc.querySelector("section[role='menu']") === null, "a menu is a div, never a section")
  const click = async (selector: string, index = 0) => {
    const element = doc.querySelectorAll<HTMLElement>(selector)[index]
    assert.ok(element, `nothing matches ${selector}`)
    await act(async () => { element.click() })
    menusAreNotSections()
  }
  const text = (selector: string) => [...doc.querySelectorAll(selector)].map(element => element.textContent?.trim())
  const press = async (init: KeyboardEventInit, selector?: string) => {
    const target = selector ? doc.querySelector(selector) : doc
    assert.ok(target, `nothing matches ${selector}`)
    await act(async () => { target.dispatchEvent(new dom.window.KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init })) })
    menusAreNotSections()
  }
  const choose = async (selector: string, value: string) => {
    const select = doc.querySelector<HTMLSelectElement>(selector)
    assert.ok(select, `nothing matches ${selector}`)
    await act(async () => { select.value = value; select.dispatchEvent(new dom.window.Event("change", { bubbles: true })) })
  }
  /** Opens a starred Room from its Desktop tile, as a person opens an existing Room. */
  /** The person's way to a new Room: the dock's Rooms tile; while Rooms are open it shows them, and its New Room card starts one. */
  const openNewRoom = async () => {
    await click("[data-dock-item='room']")
    if (doc.querySelector(".service-window-overview [data-action='open-new-room']")) await click(".service-window-overview [data-action='open-new-room']")
  }
  const openRoom = (roomId = "room-1", kernelId = "k1") => click(`[data-desktop-tile-key='room:${kernelId}:${roomId}'] .desktop-tile-open`)
  /** Opens a pinned Project from its Desktop tile; the kernel holds no Project pinned unless the test pins it. */
  const openProject = (projectId = "p1", kernelId = "k1") => click(`[data-desktop-tile-key='project:${kernelId}:${projectId}'] .desktop-tile-open`)
  /** The page's person-doc client once it started (it loads after the first render), for what no UI does yet (a device-only mark). */
  const personDocStarted = () => { assert.ok(personDocClient, "the person-doc client has not started"); return personDocClient as PersonDocClient }
  return { doc, kernel, storage, navigator, data, persistence, personDoc, personDocStarted, click, text, press, choose, openRoom, openNewRoom, openProject, presentOutput, dispose }
}

/** A data store holding what an earlier page remembered: the kernels, and their Room lists when given. */
export function rememberedData(entries: readonly { readonly kernel: { readonly kernelId: string; readonly displayName: string; readonly issuer?: string; readonly machineName?: string | null; readonly machineId?: string | null }; readonly snapshot?: unknown; readonly confirmedAt?: number }[], principal = "person-1"): DataStore {
  const stored = (kernel: string | null, resource: string, data: unknown, confirmedAt = 1): StoredRecord => ({ principal, kernel, resource, params: "", data, revision: null, fetchedAt: confirmedAt, confirmedAt, schema: 1 })
  return createDataStore({ principal, persistence: null, remembered: [
    stored(null, "kernels", entries.map(({ kernel }) => ({ issuer: "cloud", machineName: null, machineId: null, ...kernel }))),
    ...entries.flatMap(entry => entry.snapshot ? [stored(entry.kernel.kernelId, "room_list", entry.snapshot, entry.confirmedAt)] : []),
  ] })
}

/** Records kept in memory behind the persistence port, for tests that reload a page. */
export function memoryResourcePersistence(): ResourcePersistence {
  const records = new Map<string, StoredRecord>()
  const key = (address: { readonly principal: string; readonly kernel: string | null; readonly resource: string; readonly params: string }) => JSON.stringify([address.principal, address.kernel ?? "", address.resource, address.params])
  return {
    readAll: async principal => [...records.values()].filter(record => record.principal === principal),
    read: async address => records.get(key(address)),
    write: async batch => { for (const write of batch) { if (write.kind === "put") records.set(key(write.record), write.record); else records.delete(key(write.address)) } },
    deleteExcept: async principal => { for (const [recordKey, record] of records) if (record.principal !== principal) records.delete(recordKey) },
    onExternalChange: () => () => {},
  }
}

/** The data layer as the next page load finds it: what the last page wrote, read back before anything renders. */
export async function reloadedData(last: { readonly data: DataStore; readonly persistence: ResourcePersistence }, principal = "person-1"): Promise<DataStore> {
  await last.data.flush()
  return createDataStore({ principal, persistence: last.persistence, remembered: await last.persistence.readAll(principal) })
}

/** The New Room row a label names. The rows are buttons that read as their label and value, so tests find them by key. */
export const roomRowKey = (label: string): string => ({ "Machine": "machine", "Project": "project", "Provider": "provider", "Account": "account", "Model": "model", "Variant": "variant", "Mode": "mode", "Permissions": "permission", "Room name": "alias", "Agent name": "agentName", "Workspace": "workspace", "Worktree": "worktree", "Slice": "slice", "Collaborations": "collaborations", "Set up a provider": "provider" } as Record<string, string>)[label] ?? (() => { throw Error(`no New Room row labelled ${label}`) })()

/** The person's one machine pick: the top-bar machine chip's menu, as every machine service reads it. */
export async function chooseSelectedMachine(shell: { click(selector: string): Promise<void> }, kernel: string): Promise<void> {
  await shell.click("[data-machine-chip]")
  await shell.click(`[data-new-room-choices] [data-value='${kernel}']`)
}
