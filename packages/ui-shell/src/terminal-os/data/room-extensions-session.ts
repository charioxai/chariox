// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// One Room's Extensions view: the agents of the Room and what each one may use, changed one
// agent at a time. The kernel decides; this session lists what the agent's workspace has
// installed (MCPs, Scripts, Connectors), keeps the person's unapplied choice, and sends the
// grants and revokes the choice implies.
import { createStore, readCompletePublicSnapshot, type KernelLink, type Store, type AgentExtensionGrant, type ExtensionKind, type RoomExtensions } from "@chariox/terminal-domain"
import { grantAgentExtensionRequest, listConnectorsRequest, listCredentialsRequest, listEnvironmentsRequest, listMcpServersRequest, listScriptsRequest, revokeAgentExtensionRequest, readAgentExtensionGrants, activeHomeProxyGrantConfirmationMessage, activeHomeProxyGrantNeedsConfirmation } from "@chariox/terminal-domain/extensions"

import { defaultEnvironmentForScript, extensionAgentFromGrantResponse, extensionConnectorListFromResponse, extensionCredentialListFromResponse, extensionEnvironmentListFromResponse, extensionMcpListFromResponse, extensionScriptListFromResponse } from "@chariox/terminal-domain/extensions"
import { roomScopesFromSnapshot, type ScopeAgent } from "../programs/room-scope.js"
import { plainFailureText } from "@chariox/terminal-domain"
import { reportUiError } from "../ui-error.js"
import { isOfflineReadError } from "./offline-read-error.js"
import { watchWindowPointerRelease } from "./pointer-reorder-hold.js"

/** The groups the prototype's Node-extensions panel draws; skills are used through `$` in the prompt. */
export const extensionGroups = [
  { kind: "mcp", title: "MCPs", empty: "No MCPs" },
  { kind: "script", title: "Scripts", empty: "No scripts" },
  { kind: "connector", title: "Connectors", empty: "No connectors" },
] as const satisfies readonly { readonly kind: ExtensionKind; readonly title: string; readonly empty: string }[]

export type GroupedKind = (typeof extensionGroups)[number]["kind"]

export interface ExtensionRow {
  /** `kind:name`, the key of the choice. */
  readonly key: string
  readonly kind: GroupedKind
  readonly name: string
  readonly detail: string
  /** A connector that needs a credential the kernel has none for cannot be granted. */
  readonly credentialRequired: boolean
  readonly runtime: string | null
}

export interface RoomExtensionsState {
  readonly phase: "loading" | "ready" | "failed"
  readonly reason: string
  readonly agents: readonly { readonly id: string; readonly label: string }[]
  readonly agentId: string | null
  readonly rows: readonly ExtensionRow[]
  /** The rows are this agent's: read now, or remembered while they are read again. */
  readonly listed: boolean
  /** What the kernel says the chosen agent may use now. */
  readonly applied: readonly string[]
  /** What the person has ticked; differs from `applied` until Apply. */
  readonly draft: readonly string[]
  readonly search: string
  readonly applying: boolean
  /** True when the machine could not be reached and remembered extensions are kept readable. */
  readonly stale: boolean
  readonly notice: { readonly message: string; readonly phase: "ready" | "failed" } | null
}

export interface RoomExtensionsSession {
  readonly state: Store<RoomExtensionsState>
  chooseAgent(agentId: string): void
  toggle(key: string): void
  search(text: string): void
  holdReorder(holding: boolean): void
  apply(): Promise<void>
  retry(): void
  close(): void
}

const failure = (error: unknown, fallback: string) => { reportUiError("room-extensions", error); return plainFailureText(error, fallback) }
const loadFailure = (error: unknown) => failure(error, "The extensions could not be loaded. Try again.")
const changeFailure = (error: unknown) => failure(error, "The extensions could not be changed. Try again.")
const grantKey = (grant: Pick<AgentExtensionGrant, "kind" | "name">) => `${grant.kind}:${grant.name}`
function revokeAlreadyGone(error: unknown): boolean {
  const msg = error instanceof Error ? error.message : String(error)
  return /\b((grant|extension|agent|session)[_\s]+(was\s+)?(not found|already revoked|does not exist|no longer exists)|no such (grant|extension|agent|session)|already revoked)\b/i.test(msg)
}
function sameRows(a: readonly ExtensionRow[], b: readonly ExtensionRow[]): boolean {
  if (a === b) return true
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    const x = a[i]!, y = b[i]!
    if (x.key !== y.key || x.kind !== y.kind || x.name !== y.name || x.detail !== y.detail || x.credentialRequired !== y.credentialRequired || x.runtime !== y.runtime) return false
  }
  return true
}
function sameAgents(a: readonly { readonly id: string; readonly label: string }[], b: readonly { readonly id: string; readonly label: string }[]): boolean {
  if (a === b) return true
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    if (a[i]!.id !== b[i]!.id || a[i]!.label !== b[i]!.label) return false
  }
  return true
}
const sameSet = (a: readonly string[], b: readonly string[]) => {
  if (a === b) return true
  if (a.length !== b.length) return false
  if (a.length === 0) return true
  const bSet = new Set(b)
  for (const key of a) {
    if (!bSet.has(key)) return false
  }
  return true
}
export const extensionsChanged = (state: Pick<RoomExtensionsState, "applied" | "draft">) => !sameSet(state.applied, state.draft)

/** The data layer's copy of what each agent of the Room has: on screen while the machine is asked again, and replaced by every answer. */
export interface RememberedExtensions {
  read(agentId: string): RoomExtensions | null
  readAny?(): { readonly agentId: string; readonly extensions: RoomExtensions } | null
  save(agentId: string, extensions: RoomExtensions): void
  forget?(agentId: string): void
}

/** `changed` runs when the kernel has accepted at least one grant or revoke. */
export function startRoomExtensions(link: KernelLink, roomId: string, preferredAgentId: string | null, changed: () => void, fixedAgent = false, remembered?: RememberedExtensions): RoomExtensionsSession {
  const exactBefore = preferredAgentId === null ? null : remembered?.read(preferredAgentId) ?? null
  const anyBefore = preferredAgentId === null && !fixedAgent ? remembered?.readAny?.() ?? null : null
  const before = exactBefore ?? anyBefore?.extensions ?? null
  const seededAgentId = exactBefore ? preferredAgentId : anyBefore?.agentId ?? null
  const state = createStore<RoomExtensionsState>({
    phase: "loading",
    reason: "",
    agents: before?.agents ?? [],
    agentId: seededAgentId,
    rows: before?.rows ?? [],
    listed: before !== null,
    applied: before?.applied ?? [],
    draft: before?.applied ?? [],
    search: "",
    applying: false,
    stale: false,
    notice: null,
  })
  let closed = false
  let agents: readonly ScopeAgent[] = []
  let generation = 0
  let loadGeneration = 0
  let pointerHolding = false
  let stopPointerHold: (() => void) | null = null
  let pendingRows: { readonly agentId: string; readonly rows: readonly ExtensionRow[]; readonly draft: readonly string[] } | null = null
  /** The agent whose list the machine has not given yet: what the person ticks for it meanwhile stays, also when a read fails and is made again. */
  let unanswered = seededAgentId
  // Counts the times the link announced it is ready; a read that failed while one passed is read again.
  let readyAnnouncements = 0
  let environments: ReturnType<typeof extensionEnvironmentListFromResponse> = []
  let credentials: ReturnType<typeof extensionCredentialListFromResponse> = []
  let connectors: ReturnType<typeof extensionConnectorListFromResponse> = []
  let scripts: ReturnType<typeof extensionScriptListFromResponse> = []
  const set = (update: Partial<RoomExtensionsState>) => { if (!closed) state.update(previous => ({ ...previous, ...update })) }
  const keep = (agentId: string) => { const { agents, rows, applied } = state.get(); if (!closed) remembered?.save(agentId, { agents, rows, applied }) }
  const chosen = () => agents.find(agent => agent.id === state.get().agentId) ?? null

  async function listFor(agent: ScopeAgent): Promise<void> {
    const mine = ++generation
    const announced = readyAnnouncements
    const initial = agent.extensionGrants.map(grantKey)
    const current = state.get(), known = remembered?.read(agent.id) ?? null
    // What the person changed over the remembered list of this agent is changed in the machine's answer too, and nothing else is.
    const draft = unanswered !== agent.id ? initial : [
      ...initial.filter(key => !current.applied.includes(key) || current.draft.includes(key)),
      ...current.draft.filter(key => !current.applied.includes(key) && !initial.includes(key)),
    ]
    unanswered = agent.id
    set({ phase: "loading", reason: "", rows: known?.rows ?? [], listed: known !== null, applied: initial, draft, notice: null })
    try {
      if (agent.directory === "") throw new Error("The machine names no workspace for this agent, so its extensions cannot be listed.")
      const [mcpResponse, scriptResponse, connectorResponse, environmentResponse, credentialResponse] = await Promise.all([
        link.send<Record<string, unknown>>(listMcpServersRequest(agent.directory)),
        link.send<Record<string, unknown>>(listScriptsRequest(agent.directory)),
        link.send<Record<string, unknown>>(listConnectorsRequest()),
        link.send<Record<string, unknown>>(listEnvironmentsRequest(agent.directory)),
        link.send<Record<string, unknown>>(listCredentialsRequest()),
      ])
      if (closed || mine !== generation) return
      scripts = extensionScriptListFromResponse(scriptResponse)
      connectors = extensionConnectorListFromResponse(connectorResponse)
      environments = extensionEnvironmentListFromResponse(environmentResponse)
      credentials = extensionCredentialListFromResponse(credentialResponse)
      const rows: ExtensionRow[] = [
        ...extensionMcpListFromResponse(mcpResponse).map((mcp): ExtensionRow => ({ key: `mcp:${mcp.name}`, kind: "mcp", name: mcp.name, detail: mcp.description ?? "", credentialRequired: false, runtime: null })),
        ...scripts.map((script): ExtensionRow => ({ key: `script:${script.name}`, kind: "script", name: script.name, detail: script.description ?? script.runtime ?? "", credentialRequired: false, runtime: script.runtime ?? null })),
        ...connectors.map((connector): ExtensionRow => ({ key: `connector:${connector.name}`, kind: "connector", name: connector.name, detail: connector.description ?? "", credentialRequired: connector.credential?.required === true, runtime: null })),
      ]
      // A tick on something that is no longer installed has no row any more and cannot be applied.
      const { applied, draft, rows: previousRows } = state.get()
      unanswered = null
      const nextDraft = draft.filter(key => applied.includes(key) || rows.some(row => row.key === key))
      const stableRows = sameRows(previousRows, rows) ? previousRows : rows
      if (pointerHolding && state.get().listed && !sameRows(previousRows, rows)) {
        pendingRows = { agentId: agent.id, rows: stableRows, draft: nextDraft }
        set({ phase: "ready", stale: false })
        remembered?.save(agent.id, { agents: state.get().agents, rows: stableRows, applied })
      } else {
        pendingRows = null
        set({ phase: "ready", stale: false, rows: stableRows, listed: true, draft: nextDraft })
        keep(agent.id)
      }
    } catch (error) {
      if (closed || mine !== generation) return
      if (state.get().listed && isOfflineReadError(error)) {
        set({ phase: "ready", stale: true, reason: "" })
        if (announced !== readyAnnouncements) void load()
        return
      }
      const targetId = state.get().agentId ?? preferredAgentId
      if (targetId) remembered?.forget?.(targetId)
      set({ phase: "failed", stale: false, rows: [], listed: false, reason: loadFailure(error) })
      if (announced !== readyAnnouncements) void load()
    }
  }

  async function load(): Promise<void> {
    const mine = ++loadGeneration
    const announced = readyAnnouncements
    set({ phase: "loading", reason: "" })
    try {
      const reading = roomScopesFromSnapshot(await readCompletePublicSnapshot(link))
      if (closed || mine !== loadGeneration) return
      if (reading.kind === "unsupported") throw new Error(reading.reason)
      const scope = reading.scopes.find(candidate => candidate.roomId === roomId)
      if (!scope) throw new Error("The machine no longer lists this Room.")
      agents = scope.agents
      const selected = agents.find(agent => agent.id === (state.get().agentId ?? preferredAgentId))
      // A node inspector hides the agent picker: its grants must never drift to another agent.
      if (fixedAgent && (!selected || selected.id !== preferredAgentId)) {
        set({ agentId: null, rows: [], listed: false, applied: [], draft: [], stale: false })
        throw new Error("This workflow node's agent is no longer in the Room. Reopen its workflow.")
      }
      const first = selected ?? agents[0] ?? null
      const nextAgents = agents.map(agent => ({ id: agent.id, label: agent.alias ?? agent.id }))
      const stableAgents = sameAgents(state.get().agents, nextAgents) ? state.get().agents : nextAgents
      set({ agents: stableAgents, agentId: first?.id ?? null, stale: false })
      if (first) await listFor(first)
      else set({ phase: "ready", stale: false, rows: [], listed: true, applied: [], draft: [] })
    } catch (error) {
      if (closed || mine !== loadGeneration) return
      if (state.get().listed && isOfflineReadError(error)) {
        set({ phase: "ready", stale: true, reason: "" })
        if (announced !== readyAnnouncements) void load()
        return
      }
      const targetId = state.get().agentId ?? preferredAgentId
      if (targetId) remembered?.forget?.(targetId)
      set({ phase: "failed", stale: false, rows: [], listed: false, reason: loadFailure(error) })
      if (announced !== readyAnnouncements) void load()
    }
  }

  function grantFor(row: ExtensionRow): AgentExtensionGrant {
    if (row.kind === "script") return { kind: "script", name: row.name, environment: defaultEnvironmentForScript(scripts.find(script => script.name === row.name) ?? null, environments) }
    if (row.kind === "connector") {
      if (!row.credentialRequired) return { kind: "connector", name: row.name, max_safety: "read" }
      const fitting = credentials.filter(candidate => !candidate.allowed_uses?.length || candidate.allowed_uses.includes("connector"))
      if (fitting.length === 0) throw new Error(`${row.name} needs a credential and the machine has none for connectors. Add one in Extensions first.`)
      if (fitting.length > 1) throw new Error(`${row.name} needs a credential and the machine has ${fitting.length} that fit. Choose one in Extensions.`)
      return { kind: "connector", name: row.name, max_safety: "read", credential: fitting[0]!.id }
    }
    return { kind: "mcp", name: row.name }
  }

  let confirmedExposure: string | null = null

  async function apply(): Promise<void> {
    const agent = chosen()
    const current = state.get()
    if (!agent || current.applying || !extensionsChanged(current)) return
    const appliedSet = new Set(current.applied)
    const draftSet = new Set(current.draft)
    const grants = current.draft.filter(key => !appliedSet.has(key))
    const revokes = current.applied.filter(key => !draftSet.has(key))
    // Exposing an extension to an agent on another machine is confirmed by applying the same choice twice; any other choice asks again.
    const exposures = grants.filter(key => activeHomeProxyGrantNeedsConfirmation(key.slice(0, key.indexOf(":")) as ExtensionKind, "grant", agent.remoteExecution))
    const exposed = exposures.join(",")
    if (exposures.length > 0 && confirmedExposure !== `${agent.id}\u001f${exposed}`) {
      confirmedExposure = `${agent.id}\u001f${exposed}`
      const first = exposures[0]!
      set({ notice: { message: `${activeHomeProxyGrantConfirmationMessage(first.slice(0, first.indexOf(":")) as ExtensionKind, first.slice(first.indexOf(":") + 1), agent.agentRef)}${exposures.length > 1 ? ` (${exposures.length} extensions in this change)` : ""} Apply again to confirm.`, phase: "ready" } })
      return
    }
    // Everything that can be refused here is refused before the first request, so a refusal never leaves half of a change applied.
    let operations: { readonly action: "grant" | "revoke"; readonly request: ReturnType<typeof revokeAgentExtensionRequest> | ReturnType<typeof grantAgentExtensionRequest> }[]
    try {
      const rowsByKey = grants.length > 0 ? new Map(current.rows.map(candidate => [candidate.key, candidate] as const)) : null
      operations = [...grants.map(key => ["grant", key] as const), ...revokes.map(key => ["revoke", key] as const)].map(([action, key]) => {
        const kind = key.slice(0, key.indexOf(":")) as ExtensionKind
        const name = key.slice(key.indexOf(":") + 1)
        if (action === "revoke") return { action, request: revokeAgentExtensionRequest(agent.agentRef, kind, name) }
        const row = rowsByKey?.get(key)
        if (!row) throw new Error(`${name} is no longer installed. Reload the list.`)
        return { action, request: grantAgentExtensionRequest(agent.directory, agent.agentRef, grantFor(row)) }
      })
    } catch (error) {
      set({ notice: { message: `${changeFailure(error).replace(/\.$/, "")}. Nothing was changed.`, phase: "failed" } })
      return
    }
    confirmedExposure = null
    set({ applying: true, notice: null })
    let done = 0
    try {
      let latest: Record<string, unknown> | null = null
      for (const operation of operations) {
        try {
          latest = extensionAgentFromGrantResponse(await link.send<Record<string, unknown>>(operation.request), operation.action)
          done += 1
        } catch (opError) {
          // If an extension grant was already revoked elsewhere, treat the revoke quietly without an error banner.
          if (operation.action === "revoke" && revokeAlreadyGone(opError)) {
            done += 1
            continue
          }
          throw opError
        }
      }
      const after = latest ? readAgentExtensionGrants(latest).map(grantKey) : current.draft
      if (latest) agents = agents.map(candidate => candidate.id === agent.id ? { ...candidate, extensionGrants: readAgentExtensionGrants(latest) } : candidate)
      set({ applying: false, applied: after, draft: after, notice: { message: `${done} change${done === 1 ? "" : "s"} applied to ${agent.alias ?? agent.id}.`, phase: "ready" } })
      if (state.get().agentId === agent.id) keep(agent.id)
      changed()
    } catch (error) {
      // What the kernel accepted before the failure is real: read the agent again, then say what happened.
      const message = `${changeFailure(error).replace(/\.$/, "")}.${done > 0 ? ` ${done} earlier change${done === 1 ? " was" : "s were"} applied.` : ""}`
      if (done === 0) { set({ applying: false, notice: { message, phase: "failed" } }); return }
      set({ applying: false })
      changed()
      await load()
      set({ notice: { message, phase: "failed" } })
    }
  }

  // A link that was away answers again: a read that failed meanwhile is read again, a panel that is ready keeps its draft.
  const stopStatus = link.onStatus(status => {
    if (closed || status.state !== "ready") return
    readyAnnouncements += 1
    if (state.get().phase === "failed" || state.get().stale) void load()
  })
  void load()
  return {
    state,
    chooseAgent(agentId) {
      if (fixedAgent && agentId !== preferredAgentId) return
      if (agentId === state.get().agentId) return
      pendingRows = null
      const agent = agents.find(candidate => candidate.id === agentId)
      if (agent) {
        loadGeneration += 1
        set({ agentId })
        void listFor(agent)
      } else if (agents.length === 0 && state.get().agents.some(candidate => candidate.id === agentId)) {
        // Chosen among the remembered agents before the machine answered: its answer then lists this one.
        const known = remembered?.read(agentId) ?? null
        unanswered = agentId
        set({ agentId, rows: known?.rows ?? [], listed: known !== null, applied: known?.applied ?? [], draft: known?.applied ?? [], notice: null })
      }
    },
    toggle(key) { set({ draft: state.get().draft.includes(key) ? state.get().draft.filter(candidate => candidate !== key) : [...state.get().draft, key], notice: null }) },
    search(text) { if (text !== state.get().search) set({ search: text }) },
    holdReorder(holding) {
      stopPointerHold?.()
      stopPointerHold = null
      pointerHolding = holding
      const flush = () => {
        if (pendingRows && !closed) {
          const queued = pendingRows
          pendingRows = null
          if (state.get().agentId === queued.agentId) {
            set({ rows: queued.rows, listed: true, draft: queued.draft })
            keep(queued.agentId)
          }
        }
      }
      if (holding) {
        stopPointerHold = watchWindowPointerRelease(() => {
          stopPointerHold = null
          pointerHolding = false
          flush()
        })
      } else {
        flush()
      }
    },
    apply,
    retry() { if (!closed && (state.get().phase === "failed" || state.get().stale)) void load() },
    close() { closed = true; stopPointerHold?.(); stopPointerHold = null; pointerHolding = false; pendingRows = null; stopStatus() },
  }
}
