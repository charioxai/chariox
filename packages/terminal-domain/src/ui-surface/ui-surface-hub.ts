// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// This tab as a UI surface of each kernel it is linked to (UI plan part C, C0): it registers the actions it can run and its state,
// runs the calls an agent sends it, and answers each one. The kernel decides which surface a call goes to; this side never guesses.
import { announcesUnlock, uiSurfaceSentinel, type KernelEventRecord, type KernelId, type KernelLink, type KernelLinkStatus } from "../platform/kernel-link.js"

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
  readonly declarations: (protocol?: number | null) => Promise<readonly unknown[]>
  /** Resolves with the call's value; rejects with `UiActionFailure`. `signal` aborts when the kernel gives the call up. */
  run(call: UiCall, signal: AbortSignal): Promise<unknown>
}

export interface UiSurfaceMismatch {
  readonly kernelId: KernelId
  readonly protocol: number | null
  readonly code: string
  readonly message: string
}

export interface UiSurfaceHubDeps {
  readonly openLink: (kernelId: KernelId) => KernelLink
  readonly identity: UiClientIdentity
  readonly host: UiSurfaceHost
  readonly log?: (message: string, detail: Readonly<Record<string, unknown>>) => void
  readonly onMismatch?: (mismatch: UiSurfaceMismatch) => void
  readonly onMismatchCleared?: (kernelId: KernelId) => void
  readonly retryDelaysMs?: readonly number[]
  readonly slowRetryDelayMs?: number
  readonly stateDelayMs?: number
  readonly schedule?: (run: () => void, delayMs: number) => () => void
}

export interface UiSurfaceHub {
  /** Registers this tab on a kernel until the returned release; several users of one kernel share it. */
  retain(kernelId: KernelId, protocol?: number, program?: string | null): () => void
  /** The tab's current UI state; every registered kernel gets it (the latest one, after a short delay). */
  setState(state: Readonly<Record<string, unknown>>): void
  /** The page is going away: every surface is unregistered and nothing more is sent. */
  close(): void
}

const defaultRetryDelaysMs = [2_000, 4_000, 8_000, 15_000] as const
const defaultSlowRetryDelayMs = 60_000
const defaultStateDelayMs = 150
/** Refusals fixed for this (page build, kernel program): resending the same list to the same program cannot succeed. */
const permanentRefusalCodes = new Set([
  "ui_action_mismatch",
  "invalid_ui_surface",
  "ui_surface_unsupported",
  "ui_surface_relay_only",
  "request_too_large",
])
/** Permanent refusals caused by page/kernel version skew where reloading the page can resolve the mismatch. */
const versionMismatchCodes = new Set(["ui_action_mismatch", "invalid_request"])
/** Non-retryable refusals whose cause can clear without a new page or program (lock, access, dropped subscription, stale key, oversized state). */
const recoverableRefusalCodes = new Set([
  "device_locked",
  "authorization_denied",
  "unauthorized",
  "ui_surface_subscription_required",
  "ui_surface_not_yours",
  "ui_state_too_large",
])

/** The first local protocol whose kernel takes `RegisterUiSurface` with `resume_surface_id` (row 1523). */
export const uiSurfaceResumeMinimumProtocolVersion = 1078

type RefusedProgram = {
  readonly protocol: number | null
  program: string | null
}

type Surface = {
  readonly kernelId: KernelId
  protocol: number | null
  program: string | null
  readonly link: KernelLink
  users: number
  surfaceId: string | null
  revision: number
  registering: boolean
  pendingResume: boolean
  dirtyState: boolean
  refused: boolean
  slowRetry: boolean
  linkInterrupted: boolean
  checkingProgram: boolean
  failures: number
  stopRetry: (() => void) | null
  readonly running: Map<string, AbortController>
  readonly stopEvents: () => void
  readonly stopStatus: () => void
}

const errorMessage = (error: unknown): string => (error instanceof Error ? error.message : typeof error === "string" ? error : "")

const refusalCode = (error: unknown): string | undefined => {
  const code = (error as { readonly code?: unknown } | null)?.code
  if (typeof code === "string" && permanentRefusalCodes.has(code)) return code
  const message = errorMessage(error)
  const embedded = /\b(ui_action_mismatch|invalid_ui_surface|ui_surface_unsupported|ui_surface_relay_only|request_too_large|unknown_ui_surface)\b/.exec(message)?.[1]
  if (embedded) return embedded
  if (typeof code === "string") return code
  return /\bcode=([a-z0-9_]+)\b/i.exec(message)?.[1]
}

const explicitRetryable = (error: unknown): boolean | undefined => {
  const retryable = (error as { readonly retryable?: unknown } | null)?.retryable
  if (typeof retryable === "boolean") return retryable
  const message = errorMessage(error)
  const hasFalse = /\bretryable=false\b/i.test(message)
  const hasTrue = /\bretryable=true\b/i.test(message)
  if (hasFalse && !hasTrue) return false
  if (hasTrue && !hasFalse) return true
  return undefined
}

type RefusalKind = "program" | "recoverable" | "transient"

const classifyRefusal = (error: unknown, code: string | undefined): RefusalKind => {
  if (code && permanentRefusalCodes.has(code)) return "program"
  const retryable = explicitRetryable(error)
  const message = errorMessage(error)
  // `daemon_requests/prepare.rs` uses `"invalid relay request payload"` for decryption/stale-key errors (recoverable)
  // and `"invalid request:"` for schema/list decode refusals (fixed for this page + kernel program).
  if (code === "invalid_request" && retryable !== true && !/invalid relay request payload/i.test(message)) return "program"
  if (retryable === false || (code !== undefined && recoverableRefusalCodes.has(code))) return "recoverable"
  return "transient"
}

async function readProgramIdentity(link: KernelLink): Promise<string | null> {
  try {
    const reply = await link.send<{
      readonly RelayStatus?: {
        readonly status?: {
          readonly runtime_process_identity?: {
            readonly pid?: unknown
            readonly linux_boot_id?: unknown
            readonly start_time_ticks?: unknown
          }
        }
      }
    }>({ RelayStatus: null })
    const identity = reply?.RelayStatus?.status?.runtime_process_identity
    if (!identity || typeof identity.pid !== "number" || typeof identity.linux_boot_id !== "string" || typeof identity.start_time_ticks !== "string") return null
    return `${identity.pid}:${identity.linux_boot_id}:${identity.start_time_ticks}`
  } catch {
    return null
  }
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
  const slowRetryDelay = deps.slowRetryDelayMs ?? defaultSlowRetryDelayMs
  const log = deps.log ?? (() => {})
  const surfaces = new Map<KernelId, Surface>()
  // Row 1466 / 2234: permanent list/program refusals survive release + re-retain on the same healthy connection and program
  // so outline churn never spams RegisterUiSurface, and clear on a new connection, protocol change, or replaced kernel process.
  const refusedPrograms = new Map<KernelId, RefusedProgram>()
  let state: Readonly<Record<string, unknown>> = {}
  let stopStateSend: (() => void) | null = null
  let closed = false

  const giveUpRunning = (surface: Surface) => {
    for (const controller of surface.running.values()) controller.abort()
    surface.running.clear()
  }

  const scheduleRetry = (surface: Surface, slow = false) => {
    if (closed || surface.registering || surface.refused || surface.stopRetry || surfaces.get(surface.kernelId) !== surface) return
    surface.slowRetry = slow
    const delay = slow ? slowRetryDelay : (retryDelays[Math.min(surface.failures, retryDelays.length - 1)] ?? 15_000)
    if (!slow) surface.failures += 1
    const retryResumeId = surface.surfaceId
    surface.stopRetry = schedule(() => { surface.stopRetry = null; surface.slowRetry = false; register(surface, retryResumeId) }, delay)
  }

  const retryNow = (surface: Surface, resumeSurfaceId?: string | null) => {
    surface.slowRetry = false
    surface.stopRetry?.()
    surface.stopRetry = null
    register(surface, resumeSurfaceId)
  }

  const clearProgramRefusal = (surface: Surface) => {
    surface.refused = false
    refusedPrograms.delete(surface.kernelId)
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
      const registrations = await deps.host.declarations(surface.protocol)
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
      surface.slowRetry = false
      deps.onMismatchCleared?.(surface.kernelId)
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
      const kind = classifyRefusal(error, code)
      // A list/program refusal cannot change until the page reloads, the link reconnects, or the kernel program changes.
      if (kind === "program") {
        surface.refused = true
        const record: RefusedProgram = { protocol: surface.protocol, program: surface.program }
        refusedPrograms.set(surface.kernelId, record)
        if (code && versionMismatchCodes.has(code)) {
          deps.onMismatch?.({
            kernelId: surface.kernelId,
            protocol: surface.protocol,
            code,
            message: errorMessage(error),
          })
        }
        if (record.program === null) {
          void readProgramIdentity(surface.link).then(id => {
            if (!id || closed || refusedPrograms.get(surface.kernelId) !== record) return
            record.program = id
            if (surfaces.get(surface.kernelId) === surface) surface.program = id
          })
        }
        return
      }
      if (kind === "recoverable") {
        if (code === "ui_surface_not_yours" || code === "ui_surface_subscription_required") surface.surfaceId = null
        scheduleRetry(surface, true)
        return
      }
      scheduleRetry(surface)
    })
  }

  /** A refused surface asks again only when the kernel's program is another one than the one that refused it. */
  const checkProgram = (surface: Surface) => {
    const refused = refusedPrograms.get(surface.kernelId)
    if (!refused?.program || surface.checkingProgram) return
    surface.checkingProgram = true
    void readProgramIdentity(surface.link).then(currentProgram => {
      surface.checkingProgram = false
      if (closed || surfaces.get(surface.kernelId) !== surface || !surface.refused) return
      if (!currentProgram || currentProgram === refused.program) return
      surface.program = currentProgram
      clearProgramRefusal(surface)
      retryNow(surface)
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

  const onStatus = (surface: Surface) => (status: KernelLinkStatus) => {
    if (closed || surfaces.get(surface.kernelId) !== surface) return
    if (status.state !== "ready") {
      // Connection dropped or access ended: the next ready state is a new connection (possibly a replaced kernel program).
      surface.linkInterrupted = true
      if (surface.refused) clearProgramRefusal(surface)
      return
    }
    const protocolResolved = surface.protocol === null && status.protocol !== null
    const protocolChanged = surface.protocol !== null && status.protocol !== null && status.protocol !== surface.protocol
    if (status.protocol !== null && (!surface.refused || protocolChanged)) surface.protocol = status.protocol
    if (!surface.linkInterrupted && !protocolChanged && !protocolResolved) return
    surface.linkInterrupted = false
    if (surface.refused) clearProgramRefusal(surface)
    if (surface.surfaceId === null || surface.slowRetry || protocolChanged || protocolResolved) retryNow(surface, protocolResolved && !protocolChanged ? surface.surfaceId : undefined)
  }

  const onEvent = (surface: Surface) => (event: KernelEventRecord) => {
    const record = event as unknown as Readonly<Record<string, unknown>>
    if (record.event === "transport_reconnect_completed") {
      // A new transport connection completed: a replaced kernel (even with the same protocol) or newly authorized link must be asked again.
      if (surface.refused) clearProgramRefusal(surface)
      if (surface.surfaceId === null || surface.slowRetry) retryNow(surface)
      return
    }
    if (announcesUnlock(event)) {
      if (!surface.refused && (surface.slowRetry || surface.surfaceId === null)) retryNow(surface)
      return
    }
    if (record.event === "transport_resumed" && record.session_id === uiSurfaceSentinel) {
      if (surface.refused) { checkProgram(surface); return }
      if (surface.slowRetry) {
        retryNow(surface)
        return
      }
      // Try to resume the same surface on the new link so in-flight actions finish and answer once.
      // If the kernel already expired the surface, it returns a new surface_id and register() aborts stale calls.
      register(surface, surface.surfaceId)
      return
    }
    if (record.event === "transport_subscription_dropped" && record.session_id === uiSurfaceSentinel) {
      // The machine ended the UI surface subscription after reconnect; abort stale calls and reopen after a pause.
      giveUpRunning(surface)
      surface.surfaceId = null
      scheduleRetry(surface)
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
    surface.stopStatus()
    surface.stopRetry?.()
    if (surface.linkInterrupted || (typeof surface.link.status === "function" && surface.link.status().state !== "ready")) {
      refusedPrograms.delete(surface.kernelId)
    }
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
    retain(kernelId, protocol, program) {
      const normalizedProtocol = typeof protocol === "number" ? protocol : null
      const normalizedProgram = typeof program === "string" && program.length > 0 ? program : null
      const refused = refusedPrograms.get(kernelId)
      let stillRefused = false
      if (refused) {
        const sameProtocol = refused.protocol === normalizedProtocol
        const sameProgram = normalizedProgram === null || refused.program === normalizedProgram
        // The same refusal stands, but the surface still listens: the kernel may have been replaced meanwhile, or be later.
        if (sameProtocol && sameProgram) stillRefused = true
        // Kernel upgraded to a different protocol or replaced its program: clear the stale refusal so it can register cleanly.
        else refusedPrograms.delete(kernelId)
      }
      let surface = surfaces.get(kernelId)
      if (!surface) {
        const link = deps.openLink(kernelId)
        if (!link.openUiSurface) { void link.close().catch(() => {}); return () => {} }
        const created: Surface = {
          kernelId,
          protocol: normalizedProtocol,
          program: normalizedProgram,
          link,
          users: 0,
          surfaceId: null,
          revision: 0,
          registering: false,
          pendingResume: false,
          dirtyState: false,
          refused: stillRefused,
          slowRetry: false,
          linkInterrupted: false,
          checkingProgram: false,
          failures: 0,
          stopRetry: null,
          running: new Map(),
          stopEvents: () => {},
          stopStatus: () => {},
        }
        const stopEvents = link.onEvent(onEvent(created))
        const stopStatus = typeof link.onStatus === "function" ? link.onStatus(onStatus(created)) : () => {}
        surface = Object.assign(created, { stopEvents, stopStatus })
        surfaces.set(kernelId, surface)
        if (stillRefused) checkProgram(surface)
        else register(surface)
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
      refusedPrograms.clear()
    },
  }
}
