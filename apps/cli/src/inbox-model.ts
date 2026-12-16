// Row 1247: the person's Notification Center for the CLI and outside MCP clients. Every machine answers
// `ListInboxCards` with its cards already sectioned, grouped and with their actions (the kernel decides those);
// this module only merges the machines' answers as the center shows them and turns one action into the request
// the center's own button sends.
import { CommandFailure } from "./agent-command-table.js"

export type InboxSection = "needs_you" | "apps" | "information"
export type InboxCardAction =
  | { kind: "answer"; choice_id: string; label: string; needs_passkey?: boolean }
  | { kind: "read" | "unread" | "dismiss" | "snooze" }
export type InboxCard = {
  card_id: string
  session_id: string
  origin: { kind: string; label: string; app_id?: string | null }
  body:
    | { needs_you: { interaction: { message: string; title?: string | null; requested_at_ms: number } } }
    | { notice: { title: string; body: string | null; read: boolean; created_at_ms: number } }
}
export type InboxCardEntry = { card: InboxCard; section: InboxSection; group?: string | null; actions: InboxCardAction[] }
export type MachineCards = { machine: string; kernelId: string; entries: InboxCardEntry[] }
export type InboxFilter = { origin?: string | undefined; app_id?: string | undefined; section?: InboxSection | undefined; unread?: true; card_id?: string }
export type Unavailable = { machine: string; reason: string }
export type Located = { machine: MachineCards; entry: InboxCardEntry }

const PREVIEW_CHARS = 200
const SECTIONS: readonly InboxSection[] = ["needs_you", "apps", "information"]

export function listInboxCardsRequest(filter: InboxFilter): Record<string, unknown> {
  return { ListInboxCards: { filter } }
}

/** One machine's `InboxCards` answer, named `label` (else as it names itself), or why it has none. */
export function machineCardsOf(label: string | null, response: unknown): MachineCards {
  const reply = (response as { InboxCards?: { kernel_id: string; machine: string; entries: InboxCardEntry[] } } | null)?.InboxCards
  if (!reply) throw new CommandFailure("kernel_not_available", `${label ?? "This machine"} did not list its Inbox cards; update its kernel.`)
  return { machine: label ?? reply.machine, kernelId: reply.kernel_id, entries: reply.entries }
}

/** This machine's answer and the gateway's per-kernel answers, one entry per kernel. */
export function mergeMachines(here: MachineCards, fanOut: unknown): { machines: MachineCards[]; unavailable: Unavailable[] } {
  const machines = [here]
  const unavailable: Unavailable[] = []
  const results = (fanOut as { GatewayFanOut?: { results: { kernel: string; kernel_id?: string; outcome: string; response?: unknown; reason?: string; error?: { message: string } }[] } }).GatewayFanOut?.results ?? []
  for (const result of results) {
    if (result.kernel_id === here.kernelId) continue
    if (result.outcome !== "answered") { unavailable.push({ machine: result.kernel, reason: result.error?.message ?? result.reason ?? result.outcome }); continue }
    try { machines.push(machineCardsOf(result.kernel, result.response)) }
    catch (error) { unavailable.push({ machine: result.kernel, reason: error instanceof Error ? error.message : String(error) }) }
  }
  return { machines, unavailable }
}

/** What the center calls the group when grouped by machine and Room. */
export function groupKey(machine: string, entry: InboxCardEntry): string {
  return entry.group ? `${machine} › ${entry.group}` : machine
}

function createdAt(entry: InboxCardEntry): number {
  const body = entry.card.body
  return "needs_you" in body ? body.needs_you.interaction.requested_at_ms : body.notice.created_at_ms
}

/** Needs you, then Apps, then For your information; newest first in each, as the center lists them. */
export function orderedRows(machines: readonly MachineCards[]): Located[] {
  return machines
    .flatMap(machine => machine.entries.map(entry => ({ machine, entry })))
    .sort((left, right) => SECTIONS.indexOf(left.entry.section) - SECTIONS.indexOf(right.entry.section) || createdAt(right.entry) - createdAt(left.entry))
}

export function actionName(action: InboxCardAction): string {
  if (action.kind !== "answer") return action.kind
  return action.needs_passkey ? `${action.label} (the person only)` : action.label
}

/** One list row: enough to choose a card; `show` gives the rest. */
export function rowOf({ machine, entry }: Located): Record<string, unknown> {
  const body = entry.card.body
  const [title, text, read] = "needs_you" in body
    ? [body.needs_you.interaction.title || body.needs_you.interaction.message, body.needs_you.interaction.message, null]
    : [body.notice.title, body.notice.body, body.notice.read]
  return {
    machine: machine.machine,
    card_id: entry.card.card_id,
    section: entry.section,
    group: groupKey(machine.machine, entry),
    from: entry.card.origin.label,
    title,
    preview: text && text !== title ? [...text].slice(0, PREVIEW_CHARS).join("") : null,
    read,
    created_at_ms: createdAt(entry),
    actions: entry.actions.map(actionName),
  }
}

/** The one card `cardId` among every machine's answer. */
export function locate(machines: readonly MachineCards[], unavailable: readonly Unavailable[], cardId: string): Located {
  const found = orderedRows(machines).filter(row => row.entry.card.card_id === cardId)
  if (found.length === 1) return found[0]!
  if (found.length > 1) throw new CommandFailure("usage", `Card ${cardId} is on several machines (${found.map(row => row.machine.machine).join(", ")}); name one with --kernel.`)
  const missing = unavailable.length ? ` These machines could not be asked: ${unavailable.map(entry => `${entry.machine} (${entry.reason})`).join("; ")}.` : ""
  throw new CommandFailure("inbox_card_not_found", `No card ${cardId} in the person's Inbox: it was answered, dismissed or withdrawn. List the Inbox again.${missing}`)
}

/** The request the center's button for `choice` sends, to the card's own machine. */
export function actionRequest(entry: InboxCardEntry, choice: string, reply?: string | undefined): Record<string, unknown> {
  const wanted = choice.trim()
  const change = (value: unknown) => ({ SetInboxCardState: { card_ids: [entry.card.card_id], change: value } })
  for (const action of entry.actions) {
    if (action.kind === "answer" && (action.choice_id === wanted || action.label.toLowerCase() === wanted.toLowerCase())) {
      if (action.needs_passkey) throw new CommandFailure("kernel_access_human_only", `"${action.label}" needs the person's Chariox passkey: ask them to answer this card in Chariox.`)
      return { RespondToInteraction: { session_id: entry.card.session_id, interaction_id: entry.card.card_id, choice_id: action.choice_id, ...reply?.trim() ? { custom_reply: reply } : {} } }
    }
    if (action.kind === "read" && wanted === "read") return change({ read: { read: true } })
    if (action.kind === "unread" && wanted === "unread") return change({ read: { read: false } })
    if (action.kind === "dismiss" && wanted === "dismiss") return change({ dismiss: {} })
  }
  const offered = entry.actions.filter(action => action.kind !== "snooze").map(actionName).join(", ")
  throw new CommandFailure("usage", `Card ${entry.card.card_id} has no action ${JSON.stringify(wanted)}. Its actions: ${offered}.`)
}

/** Clear on one group: every notice in it, by machine. Needs you has no Clear. */
export function clearRequests(machines: readonly MachineCards[], group: string): { machine: MachineCards; cardIds: string[] }[] {
  const rows = orderedRows(machines)
  const inGroup = rows.filter(row => groupKey(row.machine.machine, row.entry) === group)
  if (inGroup.length === 0) {
    const groups = [...new Set(rows.map(row => groupKey(row.machine.machine, row.entry)))]
    throw new CommandFailure("inbox_group_not_found", `No group ${JSON.stringify(group)} in the person's Inbox. Groups now: ${groups.join(", ")}.`)
  }
  const byMachine = new Map<MachineCards, string[]>()
  for (const { machine, entry } of inGroup) {
    if (entry.section === "needs_you" || !entry.actions.some(action => action.kind === "dismiss")) continue
    byMachine.set(machine, [...byMachine.get(machine) ?? [], entry.card.card_id])
  }
  if (byMachine.size === 0) throw new CommandFailure("usage", `Group ${JSON.stringify(group)} holds only cards that wait for an answer; answer them with chariox inbox act.`)
  return [...byMachine].map(([machine, cardIds]) => ({ machine, cardIds }))
}
