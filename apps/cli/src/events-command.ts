// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08 / MP-09 / MP-10 / MP-11: one durable inbox, usable by any harness.
import { CommandFailure } from "./agent-command-table.js"
import type { SendRequest } from "./kernel-files.js"
import type { OutsideEvent, EventsBatch, EventSubscription, WorkflowNotificationSourceSummary } from "@chariox/kernel-client/kernel-types"

export const EVENT_VERBS = ["subscribe", "unsubscribe", "subscription", "sources", "list", "wait", "watch", "ack", "mcp"] as const
export type EventVerb = typeof EVENT_VERBS[number]
export type EventFlags = Map<string, string | true>

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function ownRecord(value: unknown, key: string): Record<string, unknown> | undefined {
  if (!isPlainRecord(value) || !Object.hasOwn(value, key)) return undefined
  const child = value[key]
  return isPlainRecord(child) ? child : undefined
}

function integer(value: string | true | undefined, fallback: number, flag: string, max = Number.MAX_SAFE_INTEGER): number {
  if (value === undefined) return fallback
  if (typeof value !== "string" || !/^\d+$/.test(value)) {
    throw new CommandFailure("usage", `${flag} needs an integer from 0 to ${max}`)
  }
  const number = Number(value)
  if (!Number.isSafeInteger(number) || number < 0 || number > max) throw new CommandFailure("usage", `${flag} needs an integer from 0 to ${max}`)
  return number
}
function since(flags: EventFlags): { since?: number } {
  return flags.has("--since") ? { since: integer(flags.get("--since"), 0, "--since") } : {}
}
function target(flags: EventFlags): { kernel: string; session_id: string; agent_id?: string } {
  const kernel = flags.get("--kernel") ?? "local"
  const session = flags.get("--session")
  const agent = flags.get("--agent")
  if (
    typeof kernel !== "string" || !kernel.trim()
    || typeof session !== "string" || !session.trim()
    || (agent !== undefined && (typeof agent !== "string" || !agent.trim()))
  ) {
    throw new CommandFailure("usage", "events subscribe/unsubscribe needs --session S [--kernel K] [--agent A], or unsubscribe --all")
  }
  return { kernel, session_id: session, ...(typeof agent === "string" ? { agent_id: agent } : {}) }
}
// The kernel caps each long poll. A CLI wait can span several polls on the same connection.
export const MAX_WAIT_SECONDS = 540
function waitSeconds(flags: EventFlags): number {
  return integer(flags.get("--timeout"), MAX_WAIT_SECONDS, "--timeout", Math.floor(Number.MAX_SAFE_INTEGER / 1000))
}
export function eventTimeoutSeconds(verb: EventVerb, flags: EventFlags): number {
  if (verb === "wait") return Math.min(waitSeconds(flags), MAX_WAIT_SECONDS)
  return verb === "watch" ? integer(flags.get("--timeout"), MAX_WAIT_SECONDS, "--timeout", MAX_WAIT_SECONDS) : 30
}
// What a grant that follows nothing is told, by `access` and `events subscription`. The kernel says the same to a wait or list.
export const FOLLOWS_NOTHING_NOTE = "this grant follows nothing: follow an agent with chariox events subscribe --kernel K --session S [--agent A], or take over an earlier grant's targets with chariox events subscribe --like <grant id> (chariox access list shows the ids)"
function batch(response: unknown): EventsBatch {
  if (!isPlainRecord(response)) throw new CommandFailure("events_response_invalid", "kernel returned an invalid event response; update Chariox")
  const expired = ownRecord(response, "EventsCursorExpired")
  if (expired) {
    const oldest = Object.hasOwn(expired, "oldest_cursor") && typeof expired.oldest_cursor === "number" && Number.isSafeInteger(expired.oldest_cursor) && expired.oldest_cursor >= 0
      ? expired.oldest_cursor
      : undefined
    if (oldest === undefined) throw new CommandFailure("events_response_invalid", "kernel returned an invalid expired cursor; update Chariox")
    throw new CommandFailure("cursor_expired", "event cursor expired; read the followed targets again, then resume from oldest_cursor - 1", { oldest_cursor: oldest })
  }
  const listed = ownRecord(response, "EventsListed")
  if (
    !listed
    || !Object.hasOwn(listed, "events") || !Array.isArray(listed.events)
    || !Object.hasOwn(listed, "next_cursor") || typeof listed.next_cursor !== "number" || !Number.isSafeInteger(listed.next_cursor) || listed.next_cursor < 0
  ) {
    throw new CommandFailure("events_response_invalid", "kernel returned no event batch; update Chariox")
  }
  return listed as unknown as EventsBatch
}
function ended(events: readonly OutsideEvent[]): boolean { return events.some(event => event.type === "subscription_ended") }

// Notification sources are followed by id; a person or model may name one by its display name instead.
export async function listSources(send: SendRequest): Promise<WorkflowNotificationSourceSummary[]> {
  const wire = await send({ ListNotificationSources: {} })
  const notificationSources = ownRecord(wire, "NotificationSources")
  if (!notificationSources || !Object.hasOwn(notificationSources, "sources") || !Array.isArray(notificationSources.sources)) {
    throw new CommandFailure("events_response_invalid", "kernel returned no source list; update Chariox")
  }
  return notificationSources.sources as WorkflowNotificationSourceSummary[]
}
// A source is named by id or, when no id matches, by display name or by the name `events sources` prints.
function resolveSource(sources: readonly { source_id: string; display_name: string; name?: string | undefined }[], reference: string, refused: string): string {
  if (sources.some(source => source.source_id === reference)) return reference
  const wanted = reference.toLowerCase()
  const byDisplay = sources.filter(source => source.display_name.toLowerCase() === wanted)
  const named = byDisplay.length ? byDisplay : sources.filter(source => source.name?.toLowerCase() === wanted)
  if (named.length > 1) throw new CommandFailure("usage", `several sources are named "${reference}"; name one by its source_id: ${named.map(source => source.source_id).join(", ")}`)
  if (!named[0]) throw new CommandFailure("events_refused", `source not available: "${reference}" ${refused}`)
  return named[0].source_id
}
// What the kernel answers to a subscription request: `{ subscription }`, printed as it is.
function subscriptionBody(response: unknown): { subscription: EventSubscription } {
  const eventSubscription = ownRecord(response, "EventSubscription")
  const subscription = ownRecord(eventSubscription, "subscription")
  if (!eventSubscription || !subscription || !Object.hasOwn(subscription, "targets") || !Array.isArray(subscription.targets)) {
    throw new CommandFailure("events_response_invalid", "kernel returned no subscription; update Chariox")
  }
  return eventSubscription as unknown as { subscription: EventSubscription }
}
function followsNothing(subscription: EventSubscription): boolean {
  return !subscription.ended && subscription.targets.length === 0 && !subscription.sources?.length
}
export async function followSource(send: SendRequest, reference: string): Promise<{ subscription: EventSubscription }> {
  const source = resolveSource(await listSources(send), reference, "is not a source you can follow; run chariox events sources")
  return subscriptionBody(await send({ SubscribeEvents: { targets: [], sources: [source] } }))
}
// Removal reads what the grant follows, not what the kernel offers: a disabled or unavailable source is gone from the
// offer but stays followed until it is detached. `all` ends every followed source and leaves followed targets alone.
export async function unfollowSource(send: SendRequest, reference: string): Promise<{ subscription: EventSubscription }> {
  const current = subscriptionBody(await send({ GetEventSubscription: {} }))
  const followed = current.subscription.sources ?? []
  if (reference === "all") return followed.length ? subscriptionBody(await send({ UnsubscribeEvents: { sources: followed.map(source => source.source_id) } })) : current
  // A follow row carries the display name only; the offer knows the name `events sources` prints.
  const names = new Map((await listSources(send)).map(source => [source.source_id, source.name]))
  const source = resolveSource(followed.map(follow => ({ ...follow, name: names.get(follow.source_id) })), reference, "is not followed; run chariox events subscription")
  return subscriptionBody(await send({ UnsubscribeEvents: { sources: [source] } }))
}

export async function runEventsVerb(verb: EventVerb, flags: EventFlags, args: readonly string[], send: SendRequest, write: (value: unknown) => void): Promise<number> {
  if (verb === "sources") {
    const kernel = flags.get("--kernel")
    if (kernel !== undefined && (typeof kernel !== "string" || !kernel.trim())) throw new CommandFailure("usage", "events sources --kernel needs a kernel id")
    const sources = await listSources(send)
    write({ sources: kernel === undefined ? sources : sources.filter(source => source.kernel_id === kernel) })
    return 0
  }
  if (verb === "subscribe" && flags.has("--like")) {
    const like = flags.get("--like")
    if (typeof like !== "string" || !like.trim() || ["--kernel", "--session", "--agent", "--source"].some(flag => flags.has(flag))) throw new CommandFailure("usage", "events subscribe --like takes an earlier grant id and no other target flag")
    write(subscriptionBody(await send({ SubscribeEvents: { targets: [], like } })))
    return 0
  }
  if ((verb === "subscribe" || verb === "unsubscribe") && flags.has("--source")) {
    const source = flags.get("--source")
    if (typeof source !== "string" || !source.trim() || ["--kernel", "--session", "--agent", "--all"].some(flag => flags.has(flag))) throw new CommandFailure("usage", `events ${verb} --source takes a source id or name and no other target flag`)
    write(await (verb === "subscribe" ? followSource : unfollowSource)(send, source))
    return 0
  }
  if (verb === "subscribe" || verb === "unsubscribe") {
    const all = flags.has("--all")
    if (all && (verb !== "unsubscribe" || flags.has("--kernel") || flags.has("--session") || flags.has("--agent"))) throw new CommandFailure("usage", "unsubscribe uses targets or --all")
    const response = await send(verb === "subscribe" ? { SubscribeEvents: { targets: [target(flags)] } } : { UnsubscribeEvents: all ? { all: true } : { targets: [target(flags)] } })
    write(subscriptionBody(response))
    return 0
  }
  if (verb === "subscription") {
    const { subscription } = subscriptionBody(await send({ GetEventSubscription: {} }))
    write({ subscription, ...(followsNothing(subscription) ? { note: FOLLOWS_NOTHING_NOTE } : {}) })
    return 0
  }
  if (verb === "mcp") throw new CommandFailure("usage", "events mcp serves a harness over stdio")
  if (verb === "ack") {
    if (args.length !== 1 || args[0] === undefined) throw new CommandFailure("usage", "events ack needs a non-negative integer cursor")
    const response = await send({ AckEvents: { cursor: integer(args[0], 0, "cursor") } })
    const acknowledged = ownRecord(response, "EventsAcknowledged")
    if (!acknowledged) throw new CommandFailure("events_response_invalid", "kernel returned no event acknowledgement; update Chariox")
    write(acknowledged)
    return 0
  }
  const limit = integer(flags.get("--limit"), 1000, "--limit", 1000)
  if (limit === 0) throw new CommandFailure("usage", "--limit needs an integer from 1 to 1000")
  let cursor = since(flags)
  if (verb === "list") {
    const response = batch(await send({ ListEvents: { ...cursor, limit } }))
    write(response)
    return ended(response.events) ? 3 : 0
  }
  const pollMs = eventTimeoutSeconds(verb, flags) * 1000
  if (verb === "watch") {
    for (;;) {
      const response = batch(await send({ WaitEvents: { ...cursor, limit, timeout_ms: pollMs } }))
      for (const event of response.events) write(event)
      if (ended(response.events)) return 3
      cursor = { since: response.next_cursor }
    }
  }

  const turnOnly = flags.has("--turn-end")
  let remaining = waitSeconds(flags) * 1000
  const deadline = performance.now() + remaining
  for (;;) {
    const timeout_ms = Math.min(remaining, pollMs)
    const response = batch(await send({ WaitEvents: { ...cursor, limit, timeout_ms } }))
    // Always surface a lost range or the end of the subscription. Filtering never acknowledges records.
    const events = turnOnly ? response.events.filter(event =>
      event.type === "subscription_ended" || event.type === "gap" ||
      (event.type === "agent" && event.value.outcome !== undefined)
    ) : response.events
    if (events.length) {
      write({ ...response, events })
      return ended(events) ? 3 : 0
    }
    if (response.timed_out) remaining -= timeout_ms
    remaining = Math.min(remaining, Math.ceil(deadline - performance.now()))
    if (remaining <= 0) {
      write({ ...response, events, timed_out: true })
      return 5
    }
    cursor = { since: response.next_cursor }
  }
}
