// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// This tab as a UI surface of each kernel it is linked to (UI plan part C, C0): it registers the actions it can run and its state,
// runs the calls an agent sends it, and answers each one. The kernel decides which surface a call goes to; this side never guesses.
import { uiSurfaceSentinel, type KernelEventRecord, type KernelId, type KernelLink } from "../platform/kernel-link.js"

/** The first local protocol whose kernel takes `RegisterUiSurface` with this shell's catalogue (C1, rows 883/908); an older
 *  kernel holds another catalogue and refuses the registration, so the tab does not try. */
export const uiSurfaceMinimumProtocolVersion = 1042

export type UiClientKind = "desktop" | "phone" | "tablet"

/** What a person calls this client and its kind, the same on every kernel. The kernel knows the client itself by its relay identity. */
export interface UiClientIdentity {
  readonly name: string
  readonly kind: UiClientKind
}

/** The agent behind a call, as the kernel names it; `colour` is its Actor colour token. */
export interface UiAgent {
  readonly id: string
  readonly name: string
  readonly colour: string
}

export interface UiCall {
  readonly kernelId: KernelId
  readonly callId: string
  readonly agent: UiAgent
  readonly action: string
  readonly input: Readonly<Record<string, unknown>>
}

/** A call the client could not carry out, with the stable code the agent reads. */
export class UiActionFailure extends Error {
  constructor(readonly code: string, message: string) {
    super(message)
    this.name = "UiActionFailure"
  }
}

/** What runs the calls: the shell's declared actions and the one function that carries out each call. */
export interface UiSurfaceHost {
  /** Read at each registration; the shell loads them then, not with its first paint. */
  readonly declarations: () => Promise<readonly unknown[]>
  /** Resolves with the call's value; rejects with `UiActionFailure`. `signal` aborts when the kernel gives the call up. */
  run(call: UiCall, signal: AbortSignal): Promise<unknown>
}

export interface UiSurfaceHubDeps {
  readonly openLink: (kernelId: KernelId) => KernelLink
  readonly identity: UiClientIdentity
  readonly host: UiSurfaceHost
  readonly log?: (message: string, detail: Readonly<Record<string, unknown>>) => void
  readonly retryDelaysMs?: readonly number[]
  readonly stateDelayMs?: number
  readonly schedule?: (run: () => void, delayMs: number) => () => void
}

export interface UiSurfaceHub {
  /** Registers this tab on a kernel until the returned release; several users of one kernel share it. */
  retain(kernelId: KernelId, protocol?: number): () => void
  /** The tab's current UI state; every registered kernel gets it (the latest one, after a short delay). */
  setState(state: Readonly<Record<string, unknown>>): void
  /** The page is going away: every surface is unregistered and nothing more is sent. */
  close(): void
}

const defaultRetryDelaysMs = [2_000, 4_000, 8_000, 15_000] as const
const defaultStateDelayMs = 150
const permanentRefusalCodes = new Set(["ui_action_mismatch", "invalid_ui_surface", "ui_surface_unsupported", "ui_surface_relay_only"])

/** The first local protocol whose kernel takes `RegisterUiSurface` with `resume_surface_id` (row 1523). */
export const uiSurfaceResumeMinimumProtocolVersion = 1078

type Surface = {
  readonly kernelId: KernelId
  readonly protocol: number | null
  readonly link: KernelLink
  users: number
  surfaceId: string | null
  revision: number
  registering: boolean
  pendingResume: boolean
  dirtyState: boolean
  refused: boolean
  failures: number
  stopRetry: (() => void) | null
  readonly running: Map<string, AbortController>
  readonly stopEvents: () => void
}

const refusalCode = (error: unknown): string | undefined => {
  const code = (error as { readonly code?: unknown } | null)?.code
  if (typeof code === "string" && permanentRefusalCodes.has(code)) return code
  const message = error instanceof Error ? error.message : typeof error === "string" ? error : ""
  const embedded = /\b(ui_action_mismatch|invalid_ui_surface|ui_surface_unsupported|ui_surface_relay_only|unknown_ui_surface)\b/.exec(message)?.[1]
  if (embedded) return embedded
  return typeof code === "string" ? code : undefined
}

const stringField = (value: unknown): string => (typeof value === "string" ? value : "")

function readCall(kernelId: KernelId, event: KernelEventRecord): UiCall | null {
  const record = event as unknown as Readonly<Record<string, unknown>>
  const agent = record.agent as Readonly<Record<string, unknown>> | undefined
  const input = record.input
  if (!stringField(record.call_id) || !stringField(record.action) || !agent || typeof input !== "object" || input === null || Array.isArray(input)) return null
  return {
    kernelId,
    callId: stringField(record.call_id),
    agent: { id: stringField(agent.id), name: stringField(agent.name) || "Agent", colour: stringField(agent.colour) || "slate" },
    action: stringField(record.action),
    input: input as Readonly<Record<string, unknown>>,
  }
}

export function createUiSurfaceHub(deps: UiSurfaceHubDeps): UiSurfaceHub {
  const schedule = deps.schedule ?? ((run, delayMs) => { const timer = setTimeout(run, delayMs); return () => clearTimeout(timer) })
  const retryDelays = deps.retryDelaysMs ?? defaultRetryDelaysMs
  const log = deps.log ?? (() => {})
  const surfaces = new Map<KernelId, Surface>()
  // Row 1466: permanent schema/protocol refusals survive release + re-retain for the same (kernelId, protocol)
  // so outline churn or reconnects against older kernels never spam RegisterUiSurface or console logs.
  const refusedProtocols = new Map<KernelId, number | null>()
  let state: Readonly<Record<string, unknown>> = {}
  let stopStateSend: (() => void) | null = null
  let closed = false

  const giveUpRunning = (surface: Surface) => {
    for (const controller of surface.running.values()) controller.abort()
    surface.running.clear()
  }

  const register = (surface: Surface, resumeSurfaceId?: string | null) => {
    if (closed || surface.refused || surfaces.get(surface.kernelId) !== surface) return
    if (surface.registering) {
      if (resumeSurfaceId !== undefined) surface.pendingResume = true
      return
    }
    surface.registering = true
    surface.pendingResume = false
    surface.stopRetry?.()
    surface.stopRetry = null
    const canResume = Boolean(resumeSurfaceId)
      && (surface.protocol === null || surface.protocol >= uiSurfaceResumeMinimumProtocolVersion)
    void (async () => {
      const subscriptionId = await surface.link.openUiSurface!()
      const registrations = await deps.host.declarations()
      const reply = await surface.link.send<{ readonly UiSurfaceRegistered?: { readonly surface_id?: unknown } }>({
        RegisterUiSurface: {
          subscription_request_id: subscriptionId,
          name: deps.identity.name,
          kind: deps.identity.kind,
          registrations,
          state,
          ...(canResume ? { resume_surface_id: resumeSurfaceId } : {}),
        },
      })
      const surfaceId = stringField(reply.UiSurfaceRegistered?.surface_id)
      if (!surfaceId) throw new Error("the machine did not answer the UI surface registration")
      return surfaceId
    })().then(surfaceId => {
      surface.registering = false
      const previousSurfaceId = surface.surfaceId
      const resumed = Boolean(resumeSurfaceId && surfaceId === resumeSurfaceId)
      surface.surfaceId = surfaceId
      // Released while the kernel was registering it: `end` kept the lease for this answer, so the new surface is unregistered.
      if (surfaces.get(surface.kernelId) !== surface) { giveBack(surface); return }
      if (resumed) {
        // Match the kernel's unconditional revision bump on resume so subsequent UpdateUiState
        // messages stay strictly ahead even when state changed while the link was switching.
        surface.revision += 1
      } else {
        if (previousSurfaceId !== null && previousSurfaceId !== surfaceId) giveUpRunning(surface)
        surface.revision = 0
      }
      surface.failures = 0
      if (surface.pendingResume) {
        surface.pendingResume = false
        register(surface, surface.surfaceId)
      } else if (surface.dirtyState) {
        surface.dirtyState = false
        pushState(surface)
      }
    }, error => {
      surface.registering = false
      if (surfaces.get(surface.kernelId) !== surface) { giveBack(surface); return }
      if (closed) return
      const code = refusalCode(error)
      log("ui_surface_register_failed", { kernelId: surface.kernelId, code: code ?? null, message: error instanceof Error ? error.message : String(error) })
      // A refused declaration is this build's bug, and a link that cannot carry a surface stays so: registering again cannot change the answer.
      if (code && permanentRefusalCodes.has(code)) {
        surface.refused = true
        refusedProtocols.set(surface.kernelId, surface.protocol)
        return
      }
      const delay = retryDelays[Math.min(surface.failures, retryDelays.length - 1)] ?? 15_000
      surface.failures += 1
      const retryResumeId = surface.surfaceId
      surface.stopRetry = schedule(() => { surface.stopRetry = null; register(surface, retryResumeId) }, delay)
    })
  }

  const answer = (surface: Surface, callId: string, body: Readonly<Record<string, unknown>>) => {
    void surface.link.send({ AnswerUiAction: { call_id: callId, ...body } }).catch(error => {
      log("ui_action_answer_failed", { kernelId: surface.kernelId, callId, code: refusalCode(error) ?? null })
    })
  }

  const run = (surface: Surface, call: UiCall) => {
    const controller = new AbortController()
    surface.running.set(call.callId, controller)
    void Promise.resolve().then(() => deps.host.run(call, controller.signal)).then(value => {
      if (surface.running.get(call.callId) !== controller) return
      surface.running.delete(call.callId)
      answer(surface, call.callId, { ok: true, value: value ?? null })
    }, error => {
      if (surface.running.get(call.callId) !== controller) return
      surface.running.delete(call.callId)
      const failure = error instanceof UiActionFailure ? error : new UiActionFailure("client_error", error instanceof Error ? error.message : String(error))
      answer(surface, call.callId, { ok: false, code: failure.code, message: failure.message })
    })
  }

  const onEvent = (surface: Surface) => (event: KernelEventRecord) => {
    const record = event as unknown as Readonly<Record<string, unknown>>
    if (record.event === "transport_resumed" && record.session_id === uiSurfaceSentinel) {
      // Try to resume the same surface on the new link so in-flight actions finish and answer once.
      // If the kernel already expired the surface, it returns a new surface_id and register() aborts stale calls.
      register(surface, surface.surfaceId)
      return
    }
    if (record.event === "ui_action_cancelled") {
      if (record.surface_id !== surface.surfaceId) return
      const callId = stringField(record.call_id)
      const controller = surface.running.get(callId)
      surface.running.delete(callId)
      controller?.abort()
      return
    }
    if (record.event !== "ui_action_requested" || surface.surfaceId === null || record.surface_id !== surface.surfaceId) return
    const call = readCall(surface.kernelId, event)
    if (!call) { log("ui_action_unreadable", { kernelId: surface.kernelId }); return }
    run(surface, call)
  }

  // Unregister the surface, then give the kernel-link lease back, so the shared link closes with its last view.
  const giveBack = (surface: Surface) => {
    const unregistered = surface.surfaceId ? surface.link.send({ UnregisterUiSurface: { surface_id: surface.surfaceId } }).catch(() => {}) : Promise.resolve()
    void unregistered.then(() => surface.link.close()).catch(() => {})
  }

  // The surface is gone. A registration still on its way gives the lease back itself, once the kernel has answered it.
  const end = (surface: Surface) => {
    surface.stopEvents()
    surface.stopRetry?.()
    giveUpRunning(surface)
    if (!surface.registering) giveBack(surface)
  }

  const pushState = (surface: Surface) => {
    if (surface.surfaceId === null) return
    const surfaceId = surface.surfaceId
    surface.revision += 1
    void surface.link.send({ UpdateUiState: { surface_id: surfaceId, revision: surface.revision, state } }).catch(error => {
      if (refusalCode(error) !== "unknown_ui_surface" || surface.surfaceId !== surfaceId) return
      surface.surfaceId = null
      register(surface)
    })
  }

  const sendState = () => {
    stopStateSend = null
    for (const surface of surfaces.values()) {
      if (surface.registering) { surface.dirtyState = true; continue }
      pushState(surface)
    }
  }

  return {
    retain(kernelId, protocol) {
      const normalizedProtocol = typeof protocol === "number" ? protocol : null
      if (refusedProtocols.has(kernelId)) {
        if (refusedProtocols.get(kernelId) === normalizedProtocol) return () => {}
        // Kernel upgraded to a different protocol: clear the stale refusal so it can register cleanly.
        refusedProtocols.delete(kernelId)
      }
      let surface = surfaces.get(kernelId)
      if (!surface) {
        const link = deps.openLink(kernelId)
        if (!link.openUiSurface) { void link.close().catch(() => {}); return () => {} }
        const created: Surface = { kernelId, protocol: normalizedProtocol, link, users: 0, surfaceId: null, revision: 0, registering: false, pendingResume: false, dirtyState: false, refused: false, failures: 0, stopRetry: null, running: new Map(), stopEvents: () => {} }
        const stopEvents = link.onEvent(onEvent(created))
        surface = Object.assign(created, { stopEvents })
        surfaces.set(kernelId, surface)
        register(surface)
      }
      const held = surface
      held.users += 1
      let released = false
      return () => {
        if (released) return
        released = true
        held.users -= 1
        if (held.users > 0 || surfaces.get(kernelId) !== held) return
        surfaces.delete(kernelId)
        end(held)
      }
    },
    setState(next) {
      state = next
      if (closed || stopStateSend || surfaces.size === 0) return
      stopStateSend = schedule(sendState, deps.stateDelayMs ?? defaultStateDelayMs)
    },
    close() {
      closed = true
      stopStateSend?.()
      for (const surface of surfaces.values()) end(surface)
      surfaces.clear()
      refusedProtocols.clear()
    },
  }
}
