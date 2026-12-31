// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Trusted-chrome bridge for an App view: intercepts reserved local UI/handoff calls over the
// private MessagePort before any call reaches the kernel, validates declarative commands strictly,
// and pushes canonical OSS host events (footer actions, beforeUpdate, handoff restore/input/abort)
// back to the App over the mounted `client.mjs` MessagePort handle.
import type { MountedAppView as MountedAppViewHandle } from "@chariox/app-view-host/client.mjs"
import type { AppViewCallOptions } from "../../user-app-views/native-app-view.js"
import { parseAgentPaneConfig, type AppAgentPaneConfig } from "./app-view-agent-pane.js"
import { emptyAppFooter, footerActionMessage, parseFooterCommand, parseFooterMessage, type AppFooterActionEvent, type AppFooterState } from "./app-view-footer.js"

export type AppDictationAction = "toggle" | "stop" | "cancel"

export interface AppDictationEventPayload {
  readonly phase: "idle" | "listening" | "transcribing"
  readonly partialText?: string
  readonly words?: string
  readonly error?: string | null
}

export type AppChromeOutgoingEvent =
  | { readonly type: "footer-action"; readonly id: string; readonly pressed?: boolean }
  | { readonly type: "dictation"; readonly payload: AppDictationEventPayload }
  | { readonly type: "navigate"; readonly route: string; readonly params: Readonly<Record<string, string>> }
  | { readonly type: "external-files"; readonly grantIds: readonly string[]; readonly files: readonly { readonly name: string; readonly bytes: number }[] }
  | { readonly type: "before-update"; readonly handoffId: string; readonly generation: string; readonly nextGeneration: string | null; readonly deadlineMs: number }
  | { readonly type: "handoff-restore"; readonly handoffId: string; readonly entityId: string; readonly baseRevision: string; readonly draft: string | null; readonly draftRef: { readonly refId: string; readonly totalBytes: number; readonly sha256: string } | null }
  | { readonly type: "handoff-input"; readonly handoffId: string; readonly seq: number; readonly payload: unknown }
  | { readonly type: "handoff-abort"; readonly handoffId: string }

/** The one agent the person chose for an App; the page never gets the list it came from. */
export interface AppPickedAgent {
  readonly id: string
  readonly kind: "assistant" | "agent"
  readonly name: string
  readonly roomId: string
  readonly roomName: string
  /** Only for an agent on another machine than the App's: where `agents.prompt` finds it. */
  readonly machineId?: string
  readonly machineName?: string
}

export interface AppPickedWorkflow {
  readonly kind: "workflow"
  readonly sessionId: string
  readonly publicationRef: string
  readonly queueRef?: string
  readonly name: string
  readonly roomName: string
}

export type AppRecipient = AppPickedAgent | AppPickedWorkflow
export interface AppKnownAgent {
  readonly id?: string
  readonly machineId?: string
  readonly includeWorkflows?: boolean
  readonly anchor?: Readonly<{ left: number; right: number; top: number; bottom: number }>
}

function knownAgent(input: unknown): AppKnownAgent | undefined {
  const { id, machineId, includeWorkflows } = (input ?? {}) as Record<string, unknown>
  const anchor = (input as AppKnownAgent | undefined)?.anchor
  const options = includeWorkflows === true ? { includeWorkflows: true, ...(anchor ? { anchor } : {}) } : undefined
  if (typeof id !== "string" || !id) return options
  return { ...options, id, ...(typeof machineId === "string" && machineId ? { machineId } : {}) }
}

export interface AppChromeBridgeCallbacks {
  readonly onSetFooter: (footer: AppFooterState) => void
  readonly onSetAgentPane: (config: AppAgentPaneConfig) => void
  readonly onDictation?: (action: AppDictationAction) => void | Promise<void>
  /** A link opened on a person's click in any App view; unsolicited calls fail with an error and no card. */
  readonly onOpenLink?: (input: unknown) => Promise<unknown>
  /** Text copied on a person's click in any App view; unsolicited calls fail with an error and no card. */
  readonly onClipboardWrite?: (input: unknown) => Promise<unknown>
  /** A file the person saves on click from an App view; unsolicited calls fail with an error and no card. */
  readonly onSaveFile?: (input: unknown) => unknown
  /** Lets the person choose one of their agents, or asks about the one the App knows; null when they closed it. */
  readonly onPickAgent?: (known?: AppKnownAgent) => Promise<AppRecipient | null>
  readonly onPrepareReady?: (input: unknown) => void | Promise<void>
  readonly onHandoffApplied?: (input: unknown) => void | Promise<void>
  readonly onDraftConflict?: (input: unknown) => void | Promise<void>
  /** Direct MessagePort push sink wired to `mountedHandle.send(envelope)`. */
  readonly pushToApp?: (message: Record<string, unknown>) => void
}

export interface AppChromeBridge {
  /** Wraps the kernel backend `call` function so reserved `chariox.ui.*` / `chariox.view.*` calls stay local in trusted chrome. */
  wrapCall(backendCall: (method: string, input: unknown, options?: AppViewCallOptions) => Promise<unknown>): (method: string, input: unknown, options?: AppViewCallOptions) => Promise<unknown>
  /** Attaches the mounted `client.mjs` handle so trusted-chrome and handoff events push over its validated MessagePort. */
  attachMount(handle: MountedAppViewHandle | null): void
  /** Handles an incoming raw MessagePort chrome frame (`setFooter`, `setAgentPane`). Returns true when handled. */
  handlePortMessage(data: unknown): boolean
  /** Dispatches a user-triggered declarative footer action back to the App over the bridge. */
  dispatchFooterAction(event: AppFooterActionEvent): void
  /** Dispatches host-owned dictation phase, partial text, final words, or plain error back to the App. */
  dispatchDictation(payload: AppDictationEventPayload): void
  /** Dispatches a deep-link route navigation event (`navigate({ route, params })`) to the App over the bridge. */
  dispatchNavigate(navigation: { readonly route: string; readonly params: Readonly<Record<string, string>> }): void
  /** Dispatches granted external-file opaque IDs + sanitized basenames (never host paths) to the App over the bridge. */
  dispatchExternalFiles(payload: { readonly grantIds: readonly string[]; readonly files: readonly { readonly name: string; readonly bytes: number }[] }): void
  /** Dispatches any trusted-chrome event (footer action, navigate, external files, beforeUpdate, handoff restore/input/abort) back to the App. */
  dispatchEvent(event: AppChromeOutgoingEvent): void
  /** Marks the bridge closed so subsequent events are ignored. */
  close(): void
}

function pushEventToHandle(handle: MountedAppViewHandle, event: AppChromeOutgoingEvent): void {
  if (event.type === "footer-action") {
    void handle.sendFooterAction({ id: event.id, ...(event.pressed !== undefined ? { pressed: event.pressed } : {}) }).catch(() => undefined)
    return
  }
  if (event.type === "dictation") {
    void handle.sendDictation(event.payload).catch(() => undefined)
    return
  }
  if (event.type === "navigate") {
    void handle.navigate({ route: event.route, params: event.params }).catch(() => undefined)
    return
  }
  if (event.type === "external-files") {
    void handle.sendExternalFiles({ grantIds: event.grantIds, files: event.files }).catch(() => undefined)
    return
  }
  if (event.type === "before-update") {
    void handle.requestBeforeUpdate({
      handoffId: event.handoffId,
      generation: event.generation,
      nextGeneration: event.nextGeneration,
      deadlineMs: event.deadlineMs,
    }).catch(() => undefined)
    return
  }
  if (event.type === "handoff-restore") {
    void handle.restoreHandoff({
      handoffId: event.handoffId,
      entityId: event.entityId,
      baseRevision: event.baseRevision,
      draft: event.draft,
      draftRef: event.draftRef,
    }).catch(() => undefined)
    return
  }
  if (event.type === "handoff-input") {
    void handle.sendHandoffInput({ handoffId: event.handoffId, seq: event.seq, payload: event.payload }).catch(() => undefined)
    return
  }
  void handle.abortHandoff(event.handoffId).catch(() => undefined)
}

function toPortEnvelope(event: AppChromeOutgoingEvent): Record<string, unknown> {
  if (event.type === "footer-action") return footerActionMessage({ id: event.id, pressed: event.pressed })
  if (event.type === "dictation") return { type: "chariox.app-view.dictation", ...event.payload }
  if (event.type === "navigate") return { type: "chariox.app-view.navigate", route: event.route, params: event.params }
  if (event.type === "external-files") return { type: "chariox.app-view.external-files", grant_ids: event.grantIds, files: event.files }
  if (event.type === "before-update") {
    return { type: "chariox.app-view.before-update", handoff_id: event.handoffId, generation: event.generation, next_generation: event.nextGeneration, deadline_ms: event.deadlineMs }
  }
  if (event.type === "handoff-restore") {
    return { type: "chariox.app-view.handoff-restore", handoff_id: event.handoffId, entity_id: event.entityId, base_revision: event.baseRevision, draft: event.draft, draft_ref: event.draftRef }
  }
  if (event.type === "handoff-input") {
    // Canonical OSS `readHostEvent` shape: strictly `{ type, handoff_id, seq, payload }`.
    return { type: "chariox.app-view.handoff-input", handoff_id: event.handoffId, seq: event.seq, payload: event.payload }
  }
  return { type: "chariox.app-view.handoff-abort", handoff_id: event.handoffId }
}

export function createAppChromeBridge(callbacks: AppChromeBridgeCallbacks): AppChromeBridge {
  let closed = false
  let mountedHandle: MountedAppViewHandle | null = null

  const dispatchEvent = (event: AppChromeOutgoingEvent) => {
    if (closed) return
    if (mountedHandle) pushEventToHandle(mountedHandle, event)
    callbacks.pushToApp?.(toPortEnvelope(event))
  }

  const handlePortMessage = (data: unknown): boolean => {
    const footer = parseFooterMessage(data)
    if (footer) {
      callbacks.onSetFooter(footer)
      return true
    }
    if (data !== null && typeof data === "object" && !Array.isArray(data)) {
      const record = data as Record<string, unknown>
      if (record.type === "chariox.app-view.clear-footer" || (record.type === "chariox.app-view.chrome" && record.command === "clearFooter")) {
        callbacks.onSetFooter(emptyAppFooter)
        return true
      }
      if (record.type === "chariox.app-view.set-agent-pane" || (record.type === "chariox.app-view.chrome" && (record.command === "setAgentPane" || record.command === "setAgentPanel"))) {
        const config = parseAgentPaneConfig(record.type === "chariox.app-view.chrome" ? record.input : record, true)
        if (config) callbacks.onSetAgentPane(config)
        return true
      }
    }
    return false
  }

  const wrapCall = (backendCall: (method: string, input: unknown, options?: AppViewCallOptions) => Promise<unknown>) => async (method: string, input: unknown, options?: AppViewCallOptions): Promise<unknown> => {
    if (method === "chariox.ui.setFooter") {
      const footer = parseFooterCommand(input)
      callbacks.onSetFooter(footer)
      return { ok: true, count: footer.items.length }
    }
    if (method === "chariox.ui.clearFooter") {
      callbacks.onSetFooter(emptyAppFooter)
      return { ok: true, count: 0 }
    }
    if (method === "chariox.ui.setAgentPane" || method === "chariox.ui.setAgentPanel") {
      const config = parseAgentPaneConfig(input, true)!
      callbacks.onSetAgentPane(config)
      return { ok: true, placement: config.placement, preset: config.preset, size: config.size }
    }
    if (method === "chariox.ui.dictation") {
      if (!callbacks.onDictation) {
        throw Object.assign(new Error("dictation is only available in trusted App views"), { code: "DICTATION_NOT_ALLOWED" })
      }
      const raw = input !== null && typeof input === "object" && !Array.isArray(input) ? (input as { action?: unknown }).action : input
      if (raw !== "toggle" && raw !== "stop" && raw !== "cancel") {
        throw Object.assign(new Error("dictation action must be toggle, stop, or cancel"), { code: "INVALID_DICTATION" })
      }
      await callbacks.onDictation(raw)
      return { ok: true }
    }
    if (method === "host.open_link" && callbacks.onOpenLink) return callbacks.onOpenLink(input)
    if (method === "host.clipboard_write" && callbacks.onClipboardWrite) return callbacks.onClipboardWrite(input)
    if (method === "host.save_file" && callbacks.onSaveFile) return callbacks.onSaveFile(input)
    if (method === "chariox.ui.pickAgent") {
      if (!callbacks.onPickAgent) {
        throw Object.assign(new Error("Only an App from Chariox can ask for one of the person's agents"), { code: "AGENT_PICK_NOT_ALLOWED" })
      }
      return { agent: await callbacks.onPickAgent(knownAgent(input)) }
    }
    if (method === "chariox.view.prepareReady") {
      await callbacks.onPrepareReady?.(input)
      return { ok: true }
    }
    if (method === "chariox.view.handoffApplied") {
      await callbacks.onHandoffApplied?.(input)
      return { ok: true }
    }
    if (method === "chariox.view.draftConflict") {
      await callbacks.onDraftConflict?.(input)
      return { ok: true }
    }
    return backendCall(method, input, options)
  }

  return {
    wrapCall,
    attachMount: handle => { mountedHandle = closed ? null : handle },
    handlePortMessage,
    dispatchFooterAction: event => dispatchEvent({ type: "footer-action", id: event.id, ...(event.pressed !== undefined ? { pressed: event.pressed } : {}) }),
    dispatchDictation: payload => dispatchEvent({ type: "dictation", payload }),
    dispatchNavigate: navigation => dispatchEvent({ type: "navigate", route: navigation.route, params: navigation.params }),
    dispatchExternalFiles: payload => dispatchEvent({ type: "external-files", grantIds: payload.grantIds, files: payload.files }),
    dispatchEvent,
    close: () => {
      closed = true
      mountedHandle = null
    },
  }
}
