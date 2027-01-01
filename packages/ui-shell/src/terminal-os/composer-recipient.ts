// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1135: who the Prompt bar writes to. A draft owns its recipient, a full address:
//  - `shell`: the Room agent, workflow node or New Room the shell had in front when the person chose it (`pin`);
//  - `assistant`: one assistant, by its key (machine and id), with the row it was chosen with;
//  - `initialAssistant`: the first prompt makes the default assistant of one machine (`kernelId`); `request` names this choice.
// Only the person changes it: navigating (a window, tab, desk, the phone's floating window, Start, the machine chip) or
// choosing. Everything that happens without them (assistants created or deleted elsewhere, a new default, a Room removed
// elsewhere and its window closing, inventory rows, reconnects, the New Room dialog opening and closing) can only mark the
// recipient gone: it keeps its draft and waits for the person to pick another. An empty composer has nothing to keep, so it
// follows the removed Room's window back to the desk (Row 1657). The one asynchronous step is the person's
// own: their first prompt's answer turns that very `initialAssistant` request into the assistant it made.
// On a desk with nothing in front, before the person first touches the composer, the recipient is only proposed and
// follows the live lists; the first touch (focus, typing, dictation, a file, Send) fixes it.
import { assistantKey, kernelIsListed, roomsOf, type KernelId, type KernelsState, type PersonAssistantRow, type PromptTarget, type RoomsState } from "@chariox/terminal-domain"

export type Recipient =
  | { readonly kind: "shell"; readonly pin: PromptTarget | null }
  | { readonly kind: "assistant"; readonly key: string; readonly row: PersonAssistantRow | null }
  | { readonly kind: "initialAssistant"; readonly request: number; readonly kernelId: KernelId | null }

/** What the shell has in front of the composer: an assistant the person chose (by key; its row when known), or its own target. */
export type RecipientFocus =
  | { readonly kind: "assistant"; readonly key: string; readonly row: PersonAssistantRow | null }
  | { readonly kind: "shell"; readonly target: PromptTarget; readonly unfocusedDesk: boolean; readonly machine: KernelId | null; /** After a reload: the assistant whose unsent text waits while its machine's list loads. */ readonly unsent?: string | null }

/** What the lists say now: a machine's default assistant, and whether this composer can make one. */
export interface RecipientLive {
  readonly defaultOn: (kernelId: KernelId | null) => PersonAssistantRow | null
  readonly canEnsure: boolean
}

export interface RecipientState {
  readonly recipient: Recipient
  /** False only while the person has not touched what the composer proposes. */
  readonly fixed: boolean
  /** The last `initialAssistant` request number handed out. */
  readonly requests: number
}

export type RecipientEvent =
  /** The person navigated or chose: the recipient is what is in front now. */
  | { readonly kind: "navigated"; readonly focus: RecipientFocus; readonly live: RecipientLive }
  /** The person acted on the composer (focus, typing, dictation, a file, Send). */
  | { readonly kind: "touched" }
  /** Something changed without the person: lists and rows, or the windows of a removed Room the shell took away. */
  | { readonly kind: "listsChanged"; readonly focus: RecipientFocus; readonly live: RecipientLive }
  /** The person's own first prompt made (or found) the default assistant. */
  | { readonly kind: "ensured"; readonly request: number; readonly row: PersonAssistantRow }


const chosenAssistant = (row: PersonAssistantRow) => ({ kind: "assistant", key: assistantKey(row), row }) as const

/** What is in front now, as a recipient: `fixed` once the person chose it (anything but a desk proposal). */
function propose(focus: RecipientFocus, live: RecipientLive, previous: RecipientState, fixed: boolean): RecipientState {
  const state = (recipient: Recipient, requests = previous.requests): RecipientState => ({ recipient, fixed, requests })
  if (focus.kind === "assistant") return state({ kind: "assistant", key: focus.key, row: focus.row })
  // What the person put in front is pinned even while it loads (a `none` target): it is not a proposal.
  if (!focus.unfocusedDesk) return state({ kind: "shell", pin: focus.target })
  if (focus.unsent) return state({ kind: "assistant", key: focus.unsent, row: null })
  const machineDefault = live.defaultOn(focus.machine)
  if (machineDefault) return state(chosenAssistant(machineDefault))
  if (!live.canEnsure) return state({ kind: "shell", pin: null })
  // The same machine's first prompt keeps its request number.
  const kept = previous.recipient
  return kept.kind === "initialAssistant" && kept.kernelId === focus.machine
    ? state(kept)
    : state({ kind: "initialAssistant", request: previous.requests + 1, kernelId: focus.machine }, previous.requests + 1)
}

/** Before the first render: as if the person had just navigated to what is in front. */
export const noRecipient: RecipientState = { recipient: { kind: "shell", pin: null }, fixed: true, requests: 0 }

export function stepRecipient(state: RecipientState, event: RecipientEvent): RecipientState {
  switch (event.kind) {
    case "navigated":
      return propose(event.focus, event.live, state, event.focus.kind === "assistant" || !event.focus.unfocusedDesk)
    case "touched":
      return state.fixed ? state : { ...state, fixed: true }
    case "listsChanged":
      return state.fixed ? state : propose(event.focus, event.live, state, false)
    case "ensured":
      return state.recipient.kind === "initialAssistant" && state.recipient.request === event.request
        ? { ...state, recipient: chosenAssistant(event.row), fixed: true }
        : state
  }
}

export type RecipientView =
  /** `target`: the live shell target (nothing pinned yet), the pinned one, or the pinned Room said to be removed. */
  | { readonly kind: "shell"; readonly target: PromptTarget; readonly pin: PromptTarget | null; readonly gone: boolean }
  | { readonly kind: "assistant"; readonly key: string; readonly row: PersonAssistantRow }
  /** The chosen assistant is no longer listed by its machine: its draft stays, Send waits for the person to pick another. */
  | { readonly kind: "removed"; readonly key: string; readonly row: PersonAssistantRow | null }
  /** The chosen assistant has not been listed yet and no row is known (a reload): Send waits for the list. */
  | { readonly kind: "pending"; readonly key: string; readonly row: PersonAssistantRow | null }
  /** The chosen assistant was not listed before and its machine is offline or failed to answer: Send waits without staying on Loading. */
  | { readonly kind: "unavailable"; readonly key: string; readonly row: PersonAssistantRow | null }
  | { readonly kind: "initialAssistant"; readonly request: number; readonly kernelId: KernelId | null }

export type PendingAssistantState = "loading" | "gone" | "offline"

/** Extracts the machine id from an assistant key (`<kernelId>/<assistantId>`). */
export function assistantKeyKernelId(key: string): KernelId | null {
  const slash = key.indexOf("/")
  return slash > 0 ? key.slice(0, slash) as KernelId : null
}

/** Shared state machine for a restored assistant key that has not been seen listed in this page load. */
export function pendingAssistantStateFromParts(
  directoryState: string,
  kernelState: "listed" | "unlisted" | "missing",
  roomsPhase: string,
): PendingAssistantState {
  if (directoryState === "loading") return "loading"
  if (kernelState === "missing") return directoryState === "ready" ? "gone" : "offline"
  if (kernelState === "unlisted") return "offline"
  if (roomsPhase === "loading") return "loading"
  return roomsPhase === "ready" ? "gone" : "offline"
}

/** Whether a restored assistant key not yet seen in this page load is still loading, confirmed gone, or on an offline machine. */
export function pendingAssistantState(
  key: string,
  directoryState: string,
  kernels: KernelsState,
  rooms: RoomsState,
): PendingAssistantState {
  if (directoryState === "loading") return "loading"
  const kernelId = assistantKeyKernelId(key)
  if (!kernelId) return "gone"
  const kernel = kernels.byId[kernelId]
  const kernelState = !kernel ? "missing" : kernelIsListed(kernel) ? "listed" : "unlisted"
  const roomsPhase = kernelState === "listed" ? roomsOf(rooms, kernelId).phase.state : ""
  return pendingAssistantStateFromParts(directoryState, kernelState, roomsPhase)
}

/**
 * `listedBefore`: every row this composer has seen listed, by key (a key in it that goes missing was removed);
 * `roomGone(pin)`: whether a pinned Room agent is gone from its machine; `shellTarget`: the live shell target;
 * `pendingState(key)`: whether an unseen restored key is still loading, confirmed gone, or on an offline machine.
 */
export function recipientView(
  recipient: Recipient, rows: readonly PersonAssistantRow[], listedBefore: ReadonlyMap<string, PersonAssistantRow>,
  roomGone: (pin: PromptTarget) => boolean, shellTarget: PromptTarget,
  pendingState?: (key: string) => PendingAssistantState,
): RecipientView {
  if (recipient.kind === "shell") {
    const pin = recipient.pin
    if (!pin) return { kind: "shell", target: shellTarget, pin: null, gone: false }
    const gone = roomGone(pin)
    // Nowhere to send is one place whatever its reason (its draft is one too), so moving from one such Room to another pins nothing new: the reason is always the live one.
    const nowhere = pin.kind === "none" && shellTarget.kind === "none" ? shellTarget : pin
    return { kind: "shell", target: gone ? { kind: "none", reason: REMOVED_ROOM_LINE } : nowhere, pin, gone }
  }
  if (recipient.kind !== "assistant") return recipient
  const row = rows.find(candidate => assistantKey(candidate) === recipient.key)
  if (row) return { kind: "assistant", key: recipient.key, row }
  // Not listed now. Listed before, it was removed: no row saved anywhere revives it. Never listed, a row the machine just
  // answered with (a new assistant) stands until the list catches up; with none (a reload), it waits only while loading.
  const before = listedBefore.get(recipient.key)
  if (before) return { kind: "removed", key: recipient.key, row: before }
  if (recipient.row) return { kind: "assistant", key: recipient.key, row: recipient.row }
  const state = pendingState?.(recipient.key) ?? "loading"
  if (state === "gone") return { kind: "removed", key: recipient.key, row: null }
  if (state === "offline") return { kind: "unavailable", key: recipient.key, row: null }
  return { kind: "pending", key: recipient.key, row: null }
}

/** What tests and drills read off the Prompt bar: `room`, `room-removed`, `initial:<machine>`, `assistant:<key>`, `removed:<key>`, `pending:<key>`, `unavailable:<key>`. */
export const recipientLabel = (view: RecipientView): string =>
  view.kind === "shell" ? (view.gone ? "room-removed" : "room") : view.kind === "initialAssistant" ? `initial:${view.kernelId}` : `${view.kind}:${view.key}`

export const REMOVED_ASSISTANT_LINE = "This assistant was removed"
export const UNAVAILABLE_ASSISTANT_LINE = "This assistant is not loaded. Its machine may be offline."
const REMOVED_ROOM_LINE = "This Room was removed"
