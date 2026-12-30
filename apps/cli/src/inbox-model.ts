// Row 1247: the person's Notification Center for the CLI and outside MCP clients. Every machine answers
// `ListInboxCards` with its cards already sectioned, grouped, ranked and with each action's request (the kernel
// decides all of that); this module only merges the machines' answers by rank, finds a card, and hands back
// the request its kernel listed.
import { formatCalendarReminderBody } from "@chariox/kernel-client/local-clock"
import { CommandFailure } from "./agent-command-table.js"

export type InboxSection = "needs_you" | "apps" | "information"
export type InboxCardAction = {
  id: string
  label: string
  run: { send: { request: Record<string, unknown>; takes_reply?: boolean } } | { person_only: { reason: string } }
}
export type InboxCard = {
  card_id: string
  session_id: string
  snoozed_until_ms?: number | null
  origin: { kind: string; label: string; app_id?: string | null; item_target?: { kind?: string; item_data?: unknown } | null }
  body:
    | { needs_you: { interaction: { message: string; title?: string | null; requested_at_ms: number } } }
    | { notice: { title: string; body: string | null; read: boolean; created_at_ms: number; action?: { kind?: string; item_data?: unknown } | null } }
}
export type InboxCardEntry = { card: InboxCard; section: InboxSection; group?: string | null; rank: [number, number, number]; actions: InboxCardAction[] }
export type Mute = { session_id: string; agent_id: string }
/** One machine's cards under the name the gateway knows it by (this machine: its own name); `route` reaches it (absent for this machine). */
export type MachineCards = { machine: string; kernelId: string; route?: string | undefined; entries: InboxCardEntry[]; mutes: Mute[] }
export type InboxFilter = { origin?: string | undefined; app_id?: string | undefined; section?: InboxSection | undefined; unread?: true; snoozed?: true; card_ids?: string[] }
export type Unavailable = { machine: string; reason: string }
export type Located = { machine: MachineCards; entry: InboxCardEntry }

const PREVIEW_CHARS = 200

export function listInboxCardsRequest(filter: InboxFilter): Record<string, unknown> {
  return { ListInboxCards: { filter } }
}

/** One machine's `InboxCards` answer under `label` (else the name it gives itself), reached by `route`, or why it has none. */
export function machineCardsOf(label: string | undefined, route: string | undefined, response: unknown): MachineCards {
  const reply = (response as { InboxCards?: { kernel_id: string; machine: string; entries: InboxCardEntry[]; mutes: Mute[] } } | null)?.InboxCards
  if (!reply) throw new CommandFailure("kernel_not_available", `${label ?? "This machine"} did not list its Inbox cards; update its kernel.`)
  return { machine: label ?? reply.machine, kernelId: reply.kernel_id, route, entries: reply.entries, mutes: reply.mutes }
}

/** What the center calls a card's group when grouped by machine and Room. */
export function groupKey(machine: string, entry: InboxCardEntry): string {
  return entry.group ? `${machine} › ${entry.group}` : machine
}

/** The gateway's answers from the person's other machines, each reached by the kernel id the gateway gave it. */
export function otherMachines(here: MachineCards, fanOut: unknown): { machines: MachineCards[]; unavailable: Unavailable[] } {
  const machines: MachineCards[] = []
  const unavailable: Unavailable[] = []
  const results = (fanOut as { GatewayFanOut?: { results: { kernel: string; kernel_id?: string; outcome: string; response?: unknown; reason?: string; error?: { message: string } }[] } }).GatewayFanOut?.results ?? []
  for (const result of results) {
    if (result.kernel_id === here.kernelId) continue
    if (result.outcome !== "answered") { unavailable.push({ machine: result.kernel, reason: result.error?.message ?? result.reason ?? result.outcome }); continue }
    try { machines.push(machineCardsOf(result.kernel, result.kernel_id ?? result.kernel, result.response)) }
    catch (error) { unavailable.push({ machine: result.kernel, reason: error instanceof Error ? error.message : String(error) }) }
  }
  return { machines, unavailable }
}

/** Every card in the center's order: by the rank its kernel gave it. */
export function orderedRows(machines: readonly MachineCards[]): Located[] {
  const rank = (entry: InboxCardEntry) => entry.rank
  return machines
    .flatMap(machine => machine.entries.map(entry => ({ machine, entry })))
    .sort((left, right) => rank(left.entry)[0] - rank(right.entry)[0] || rank(left.entry)[1] - rank(right.entry)[1] || rank(left.entry)[2] - rank(right.entry)[2])
}

export function actionName(action: InboxCardAction): string {
  if ("person_only" in action.run) return `${action.label} (the person only: ${action.run.person_only.reason})`
  return action.run.send.takes_reply ? `${action.label} (id ${action.id}, with reply)` : `${action.label} (id ${action.id})`
}

/** One list row: enough to choose a card; `show` gives the rest. */
export function rowOf({ machine, entry }: Located): Record<string, unknown> {
  const body = entry.card.body
  const noticeBody = "needs_you" in body
    ? null
    : entry.card.origin.app_id === "com.chariox.calendar"
      ? formatCalendarReminderBody(
          body.notice.body,
          entry.card.origin.item_target?.item_data ?? body.notice.action?.item_data ?? null,
          body.notice.created_at_ms,
        )
      : body.notice.body
  const [title, text, read, createdAt] = "needs_you" in body
    ? [body.needs_you.interaction.title || body.needs_you.interaction.message, body.needs_you.interaction.message, null, body.needs_you.interaction.requested_at_ms]
    : [body.notice.title, noticeBody, body.notice.read, body.notice.created_at_ms]
  return {
    machine: machine.machine,
    card_id: entry.card.card_id,
    section: entry.section,
    group: groupKey(machine.machine, entry),
    from: entry.card.origin.label,
    title,
    preview: text && text !== title ? [...text].slice(0, PREVIEW_CHARS).join("") : null,
    read,
    created_at_ms: createdAt,
    snoozed_until_ms: entry.card.snoozed_until_ms ?? null,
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

/** The request the card's kernel listed for `choice` (an action id or label), to send to that kernel. */
export function actionRequest(entry: InboxCardEntry, choice: string, reply?: string | undefined): Record<string, unknown> {
  const wanted = choice.trim()
  const action = entry.actions.find(action => action.id === wanted || action.label.toLowerCase() === wanted.toLowerCase())
  if (!action) throw new CommandFailure("usage", `Card ${entry.card.card_id} has no action ${JSON.stringify(wanted)}. Its actions: ${entry.actions.map(actionName).join(", ")}.`)
  if ("person_only" in action.run) throw new CommandFailure("kernel_access_human_only", `Only the person can answer this card (${action.run.person_only.reason}): ask them to answer it in Chariox.`)
  const { request, takes_reply } = action.run.send
  if (!takes_reply) {
    if (reply?.trim()) throw new CommandFailure("usage", `"${action.label}" takes no typed answer: leave --reply out, or choose the action that takes one.`)
    return request
  }
  if (!reply?.trim()) throw new CommandFailure("usage", `"${action.label}" takes a typed answer: pass it with --reply.`)
  const respond = request.RespondToInteraction as Record<string, unknown>
  return { RespondToInteraction: { ...respond, custom_reply: reply } }
}

/** Clear on one group: every card id its cards' listed dismiss names, batched by machine. A card that waits for an answer lists none. */
export function clearRequests(machines: readonly MachineCards[], group: string): { machine: MachineCards; cardIds: string[] }[] {
  const rows = orderedRows(machines)
  const inGroup = rows.filter(row => groupKey(row.machine.machine, row.entry) === group.trim())
  if (inGroup.length === 0) {
    const groups = [...new Set(rows.map(row => groupKey(row.machine.machine, row.entry)))]
    throw new CommandFailure("inbox_group_not_found", `No group ${JSON.stringify(group)} in the person's Inbox. Groups now: ${groups.join(", ")}.`)
  }
  const byMachine = new Map<MachineCards, string[]>()
  for (const { machine, entry } of inGroup) {
    const dismiss = entry.actions.find(action => action.id === "dismiss")?.run
    const ids = dismiss && "send" in dismiss ? (dismiss.send.request.SetInboxCardState as { card_ids?: string[] } | undefined)?.card_ids : undefined
    if (ids) byMachine.set(machine, [...byMachine.get(machine) ?? [], ...ids])
  }
  if (byMachine.size === 0) throw new CommandFailure("usage", `Group ${JSON.stringify(group)} holds only cards that wait for an answer; answer them with chariox inbox act.`)
  return [...byMachine].map(([machine, cardIds]) => ({ machine, cardIds }))
}
