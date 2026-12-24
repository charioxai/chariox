import { runtimeCardClass } from "@chariox/kernel-client/runtime-card-types"
import { isApprovalShortcut } from "./approval-shortcuts.js"
import type { HandoffOutcome, HandoffResponseAction } from "@chariox/kernel-client/owner-handoff"
import type { RuntimeInteraction, RuntimeInteractionChoice, RuntimeSession } from "./cli-types.js"
import {
  createHandoffEntry, handoffChoices, handoffKeyText, handoffResultText, interactionHandoff,
  HANDOFF_CLICK_CHOICE, HANDOFF_ENTER_CHOICE, type HandoffEntryView,
} from "./kernel-handoff-entry.js"

/** Protocol 403: the passkey is typed only into the passkey popup. */
export const PASSKEY_IN_POPUP = "Approve this in the Chariox passkey popup. Only the decision's owner gets it."

export type KernelApprovalKey = {
  super?: boolean
  name: string
  ctrl?: boolean
  meta?: boolean
  alt?: boolean
  shift?: boolean
  sequence?: string
  eventType?: string
  defaultPrevented?: boolean
  preventDefault(): void
  stopPropagation(): void
}

export type KernelApprovalPaste = {
  text?: string
  rawText?: string | null
  preventDefault(): void
  stopPropagation(): void
}

export type KernelApprovalView = {
  open: boolean
  count: number
  criticalCount: number
  index: number
  interaction: RuntimeInteraction | null
  /** The interaction's choices; a hand-off adds its protected owner action. */
  choices: RuntimeInteractionChoice[]
  /** MP-11 A07: protected value entry; only the length leaves the controller. */
  handoffEntry: HandoffEntryView | null
  selected: number | null
  pending: boolean
  connected: boolean
  error: string | null
}

export function kernelApprovals(session: RuntimeSession, delegateSudoToPasskeyPopup = false): RuntimeInteraction[] {
  return kernelApprovalInteractions(session.active_interactions ?? [], delegateSudoToPasskeyPopup)
}

function kernelApprovalInteractions(interactions: readonly RuntimeInteraction[], delegateSudoToPasskeyPopup = false): RuntimeInteraction[] {
  const safeInteractions = Array.isArray(interactions) ? interactions : []
  const finiteMs = (value: number) => (typeof value === "number" && Number.isFinite(value) ? value : Number.MAX_SAFE_INTEGER)
  return safeInteractions.filter((item) =>
    item.surface === "card" && runtimeCardClass(item.card_type) !== undefined
    && typeof item.kernel_operation_id === "string" && item.kernel_operation_id.trim().length > 0
    && !Object.hasOwn(item, "agent_id") && item.kind === "permission"
    && item.custom_choice == null && item.default_on_timeout == null
    && !(delegateSudoToPasskeyPopup && item.kernel_operation_id.startsWith("sudo:")
      && Array.isArray(item.choices) && item.choices.some((choice: { requires_passkey?: boolean }) => Boolean(choice?.requires_passkey))),
  ).sort((a, b) => finiteMs(a.requested_at_ms) - finiteMs(b.requested_at_ms) || String(a.id ?? "").localeCompare(String(b.id ?? "")))
}

export function appHostOperationId(interaction: RuntimeInteraction): string | undefined {
  const operation = interaction.kernel_operation_id?.match(/^host_action:(.+)$/)?.[1]
  return operation && interaction.id === `app_host_${operation}` ? operation : undefined
}

/** What a text terminal types to take an App's request; the card itself says who asks for what. */
export function appRequestCommand(interaction: Pick<RuntimeInteraction, "id" | "kernel_operation_id">): string | undefined {
  const [, kind, operation] = interaction.kernel_operation_id?.match(/^(host_action|file_pick|file_export):(.+)$/) ?? []
  if (kind === "host_action") return `/app host accept ${operation}`
  if (kind === "file_pick") return `/app file grant ${operation} "FILE"`
  if (kind === "file_export") return `/app file save ${operation} "PATH"`
  return undefined
}

export function createKernelApprovalController(deps: {
  getSession(): RuntimeSession
  detachedInteractions?(): readonly RuntimeInteraction[]
  detachedBinding?(): number
  respondDetached?(interactionId: string, choiceId: string): Promise<void>
  /** Accept on an App's clipboard or link offer: the same request `/app host accept` sends, then the action here. */
  acceptHostOffer?(sessionId: string, operationId: string): Promise<void>
  /** MP-08 / MP-11: one sudo approval surface, shared with external access. */
  delegateSudoToPasskeyPopup?: boolean
  connected(): boolean
  onView(view: KernelApprovalView): void
  onOpen(): void
  onClose(): void
  scroll(direction: -1 | 1): void
  respond(sessionId: string, interactionId: string, choiceId: string): Promise<RuntimeSession>
  /** MP-11 A07: the owner's protected hand-off answer. */
  respondHandoff(sessionId: string, interactionId: string, action: HandoffResponseAction): Promise<HandoffOutcome>
  notify(message: string): void
  applySession(session: RuntimeSession): void
  /** Shows this terminal's passkey popup for a critical approval; false when
   * it has none (another user's decision). */
  showPasskeyPrompt(sessionId: string, interactionId: string): boolean
}) {
  let sessionId = ""
  let detachedBinding = deps.detachedBinding?.() ?? 0
  let epoch = 0
  let open = false
  let index = 0
  let selected: number | null = null
  let identity = ""
  let pending: object | null = null
  let error: string | null = null
  let disposed = false
  let claimedInputTurn = false
  let lastDisplayedHost: { sessionId: string; operation: string; identity: string } | null = null
  let entry: { interactionId: string; value: ReturnType<typeof createHandoffEntry> } | null = null
  const view = (): KernelApprovalView => {
    const items = kernelApprovalInteractions([...(deps.getSession().active_interactions ?? []), ...(deps.detachedInteractions?.() ?? [])], deps.delegateSudoToPasskeyPopup)
    index = Math.min(index, Math.max(0, items.length - 1))
    const interaction = items[index] ?? null
    if (entry && entry.interactionId !== interaction?.id) { entry.value.clear(); entry = null }
    return { open, count: items.length, criticalCount: items.filter(item => item.choices.some(choice => choice.requires_passkey)).length, index, interaction,
      choices: interaction ? handoffChoices(interaction) : [], handoffEntry: entry?.value.view() ?? null,
      selected, pending: pending !== null, connected: deps.connected(), error }
  }
  const render = () => {
    if (disposed) return
    const current = view()
    deps.onView(current)
    if (current.open) {
      const operation = current.interaction && appHostOperationId(current.interaction)
      lastDisplayedHost = operation ? { sessionId, operation, identity: JSON.stringify(current.interaction) } : null
    }
  }
  const close = () => {
    if (!open) return
    open = false
    selected = null
    entry?.value.clear()
    entry = null
    deps.onClose()
    render()
  }
  // A hand-off opens with its protected owner action selected, so Enter acts at
  // once; every other approval still opens with nothing selected.
  const openingSelection = (): number | null => (open && interactionHandoff(view().interaction) ? 0 : null)
  const sync = () => {
    const session = deps.getSession()
    if (sessionId !== session.id || detachedBinding !== (deps.detachedBinding?.() ?? 0)) {
      detachedBinding = deps.detachedBinding?.() ?? 0
      lastDisplayedHost = null
      sessionId = session.id
      epoch += 1
      pending = null
      index = 0
      error = null
      close()
    }
    if (!deps.connected()) { entry?.value.clear(); entry = null }
    const nextIdentity = JSON.stringify(view().interaction)
    if (identity !== nextIdentity) {
      identity = nextIdentity
      selected = openingSelection()
      error = null
    }
    if (!view().count) close()
    render()
  }
  const show = () => {
    sync()
    if (open || !view().count) return
    open = true
    selected = openingSelection()
    deps.onOpen()
    render()
  }
  const send = async (interactionId: string, choiceId: string, passkeyChoice = false) => {
    const requestEpoch = epoch
    const requestSession = sessionId
    const token = {}
    pending = token
    error = null
    render()
    try {
      if (deps.detachedInteractions?.().some(item => item.id === interactionId)) {
        if (!deps.respondDetached) throw new Error("The kernel approval connection is unavailable")
        await deps.respondDetached(interactionId, choiceId)
        return
      }
      const response = await deps.respond(requestSession, interactionId, choiceId)
      if (!disposed && requestEpoch === epoch && deps.getSession().id === requestSession) {
        if (response.id !== requestSession) throw new Error("interaction response session mismatch")
        deps.applySession(response)
      }
    } catch (failure) {
      if (!disposed && requestEpoch === epoch && deps.getSession().id === requestSession) {
        if (passkeyChoice && failure instanceof Error && failure.message.includes("PASSKEY_REQUIRED")
          && kernelApprovals(deps.getSession()).some(item => item.id === interactionId)) {
          error = deps.showPasskeyPrompt(requestSession, interactionId) ? null : PASSKEY_IN_POPUP
        } else {
          error = "The kernel did not confirm this choice. Check the pending approval before retrying."
        }
      }
    } finally {
      if (pending === token) pending = null
      if (!disposed) sync()
    }
  }
  const sendHandoff = async (interactionId: string, action: HandoffResponseAction) => {
    const requestEpoch = epoch
    const requestSession = sessionId
    const token = {}
    pending = token
    error = null
    render()
    try {
      const outcome = await deps.respondHandoff(requestSession, interactionId, action)
      deps.notify(handoffResultText(outcome, null))
    } catch (cause) {
      if (!disposed && requestEpoch === epoch && deps.getSession().id === requestSession) error = handoffResultText(null, cause)
    } finally {
      if (pending === token) pending = null
      if (!disposed) sync()
    }
  }
  const submitEntry = () => {
    const action = entry?.value.take()
    const interactionId = entry?.interactionId
    entry = null
    selected = null
    if (action && interactionId) void sendHandoff(interactionId, action)
    else render()
  }
  const detachedHostOffer = (id: string) => deps.detachedInteractions?.().some(item => item.id === id) === true
  const choose = async (interactionId: string, choiceId: string) => {
    sync()
    const current = view()
    const choice = current.choices.find((item) => item.id === choiceId)
    if (!current.open || !current.connected || pending || !current.interaction
      || current.interaction.id !== interactionId || !choice) return
    const handoff = interactionHandoff(current.interaction)
    if (handoff && choiceId === HANDOFF_CLICK_CHOICE) return sendHandoff(interactionId, { kind: "click" })
    if (handoff && choiceId === HANDOFF_ENTER_CHOICE) {
      entry = { interactionId, value: createHandoffEntry(handoff) }
      error = null
      render()
      return
    }
    // An App offer's Accept is its dedicated request, not a reply; the card in front of the person is the review.
    const hostOperation = choiceId === "accept_host_action" ? appHostOperationId(current.interaction) : undefined
    if (hostOperation && deps.acceptHostOffer) {
      const requestEpoch = epoch
      const requestSession = sessionId
      const token = {}
      pending = token
      error = null
      render()
      try { await deps.acceptHostOffer(detachedHostOffer(current.interaction.id) ? "" : requestSession, hostOperation) } catch (failure) {
        if (!disposed && requestEpoch === epoch) error = failure instanceof Error && failure.message ? failure.message : "The kernel did not take this offer. It may have expired."
      } finally {
        if (pending === token) pending = null
        if (!disposed) sync()
      }
      return
    }
    // Choosing or saving a file is done in the terminal with a path; the card says the command.
    if (choiceId === "choose_files" || choiceId === "save_file") {
      error = choiceId === "choose_files" ? "Choose files with the /app file grant command on this card." : "Save the file with the /app file save command on this card."
      render()
      return
    }
    // Fresh authority cannot reuse presence. Ordinary approvals first consult
    // the kernel's owner-wide remember window, including on a cold terminal.
    if (choice.requires_passkey && /^(sudo:|access-grant:|access-extension:)/.test(current.interaction.kernel_operation_id ?? "")) {
      error = deps.showPasskeyPrompt(sessionId, interactionId) ? null : PASSKEY_IN_POPUP
      render()
      return
    }
    await send(interactionId, choiceId, choice.requires_passkey === true)
  }
  // A paste never reaches the prompt while the panel is open.
  const handlePaste = (event: KernelApprovalPaste): boolean => {
    if (!open) return false
    event.preventDefault()
    event.stopPropagation()
    // In protected hand-off entry the paste is the value, refused whole when it
    // holds control characters; it never reaches the prompt.
    if (entry && !pending) {
      const text = (event.rawText ?? event.text ?? "").replace(/(?:\r\n|\r|\n)+$/, "")
      error = entry.value.add(text) ? null : "Paste not added: one line without control characters."
      render()
    }
    return true
  }
  return {
    sync, view, show, close, choose, handlePaste,
    lastViewedAppHostOperationId: (): string | undefined => {
      const session = deps.getSession()
      const displayed = lastDisplayedHost
      if (disposed || !displayed || session.id !== displayed.sessionId) return undefined
      const current = kernelApprovals(session).find(item => appHostOperationId(item) === displayed.operation)
      return current && JSON.stringify(current) === displayed.identity ? displayed.operation : undefined
    },
    isOpen: () => open,
    ownsInput: () => open || claimedInputTurn,
    dispose() { disposed = true; epoch += 1; entry?.value.clear(); entry = null; close() },
    handleKey(event: KernelApprovalKey): boolean {
      if (event.defaultPrevented) return true
      const shortcut = isApprovalShortcut(event)
      if (!open && !shortcut) return false
      if (!open && !view().count) return false
      event.preventDefault()
      event.stopPropagation()
      claimedInputTurn = true
      queueMicrotask(() => { claimedInputTurn = false })
      if (event.eventType === "release" || event.eventType === "repeat") return true
      if (shortcut || (event.name === "escape" && !entry)) {
        if (open) close(); else show()
        return true
      }
      if (entry && event.name === "escape") { entry.value.clear(); entry = null; render(); return true }
      if (event.ctrl || event.meta || event.alt) return true
      sync()
      const current = view()
      if (current.pending || !current.interaction) return true
      if (entry) {
        if (event.name === "return" || event.name === "enter") submitEntry()
        else if (event.name === "backspace") { entry.value.backspace(); render() }
        else if (event.name === "tab") { entry.value.toggleSave(); render() }
        else if (!entry.value.add(handoffKeyText(event))) render()
        else { error = null; render() }
        return true
      }
      if (event.name === "left" || event.name === "right") {
        index = (index + (event.name === "left" ? -1 : 1) + current.count) % current.count
        sync()
      } else if (event.name === "up" || event.name === "down" || event.name === "tab") {
        const count = current.choices.length
        if (count) {
          const step = event.name === "up" || event.shift ? -1 : 1
          selected = selected === null ? (step === 1 ? 0 : count - 1)
            : (selected + step + count) % count
          render()
        }
      } else if (event.name === "pageup" || event.name === "pagedown") {
        deps.scroll(event.name === "pageup" ? -1 : 1)
      } else if ((event.name === "return" || event.name === "enter") && selected !== null) {
        const choice = current.choices[selected]
        if (choice) void choose(current.interaction.id, choice.id)
      }
      return true
    },
  }
}
