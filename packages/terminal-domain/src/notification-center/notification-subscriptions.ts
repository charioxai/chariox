// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person's subscriptions on one kernel (OSS docs/NOTIFICATION_CENTER_PLAN.md section 6): who hears about which source, what they
// picked, how often it fired and whether it still delivers. The kernel keeps them; the center lists, pauses, tests, moves and removes them.

import { mergeById, mergeValue } from "../data/merge.js"
import type { ResourceDecoder } from "../data/resource.js"
import { isRecord, text } from "../data/sanitize.js"

/** The one thing a subscription needs the person to know, the most pressing first. */
export type NotificationSubscriptionMode = "queue" | "steer"
const deliveryMode = (value: unknown): NotificationSubscriptionMode | null => value === "queue" || value === "steer" ? value : null
export type NotificationSubscriptionHealth = "ok" | "paused" | "loop_stopped" | "options_changed" | "subscriber_gone" | "source_gone"

export function readSubscriptionHealth(value: unknown): NotificationSubscriptionHealth | null {
  switch (value) {
    case "ok":
    case "paused":
    case "loop_stopped":
    case "options_changed":
    case "subscriber_gone":
    case "source_gone":
      return value
    default:
      return null
  }
}

/** Who a subscription wakes: an agent (a prompt), a workflow (a run), or an outside agent (an event on its grant). */
export type NotificationSubscriber =
  | { readonly kind: "agent"; readonly agentId: string }
  | { readonly kind: "workflow"; readonly workflowId: string }
  | { readonly kind: "outside_agent" }

/** The source as its kernel lists it. */
export interface NotificationSubscriptionSource {
  /** The kernel's id of the source: what stays the same when a subscription is made again. The name is only what the person reads. */
  readonly sourceId: string
  readonly feed?: { readonly id: string; readonly projectId: string; readonly securityOnly: boolean }
  readonly name: string
  readonly kind: string
  readonly kernelId: string
}

export interface NotificationSubscriptionRow {
  readonly subscriptionId: string
  readonly roomId: string
  readonly target: NotificationSubscriber
  /** None when the subscriber is gone. */
  readonly subscriberName: string | null
  /** None when the source is gone. */
  readonly source: NotificationSubscriptionSource | null
  /** Each picked option in the source's words: "PR number 976". Empty: every event. */
  readonly filter: readonly string[]
  /** What the agent was asked to do when the notification arrives. */
  readonly prompt: string | null
  readonly once: boolean
  readonly paused: boolean
  /** How an agent's notification arrives while it works: it waits for the turn to end, or joins the turn. Null for a workflow. */
  readonly mode: NotificationSubscriptionMode | null
  readonly fired: number
  readonly lastFiredAtMs: number | null
  /** The workflow whose finished runs this agent answers for. */
  readonly responsibleFor: string | null
  readonly health: NotificationSubscriptionHealth
}

/** A workflow whose runs that need the person come to their Inbox: the person is its subscriber. */
export interface PersonResponsibility {
  readonly roomId: string
  readonly workflowId: string
  readonly workflowName: string
  readonly fired: number
  readonly lastFiredAtMs: number | null
}

export interface NotificationSubscriptions {
  readonly subscriptions: readonly NotificationSubscriptionRow[]
  readonly responsibilities: readonly PersonResponsibility[]
}

export type NotificationTraceOutcome = "delivered" | "filtered" | "paused" | "options_changed" | "loop_stopped"

export interface NotificationTraceLine {
  readonly occurrenceId: string
  readonly atMs: number
  readonly outcome: NotificationTraceOutcome
  readonly title: string
  /** Why it was filtered out, in the picked option's words: "Not PR number 976". */
  readonly detail: string | null
  /** The turn the delivery queued: the agent it woke and the prompt it queued there. */
  readonly turn: NotificationTraceTurn | null
}

export interface NotificationTraceTurn { readonly agentId: string; readonly promptId: string }

function readTraceOutcome(value: unknown): NotificationTraceOutcome | undefined {
  switch (value) {
    case "delivered":
    case "filtered":
    case "paused":
    case "options_changed":
    case "loop_stopped":
      return value
    default:
      return undefined
  }
}

function readMappedRecords<T>(value: unknown, read: (row: Record<string, unknown>) => T | null): T[] {
  if (!Array.isArray(value)) return []
  const out: T[] = []
  for (let i = 0; i < value.length; i += 1) {
    const item = value[i]
    if (!isRecord(item)) continue
    const parsed = read(item)
    if (parsed !== null) out.push(parsed)
  }
  return out
}

const count = (value: unknown): number | null => typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : null
const optionValue = (value: unknown) => typeof value === "string" ? value : JSON.stringify(value)

function readSubscriber(value: Record<string, unknown>): NotificationSubscriber | null {
  if (value.target_kind === "outside_agent") return { kind: "outside_agent" }
  if (value.target_kind === "agent") { const agentId = text(value.agent_id) ?? text(value.endpoint_id); return agentId ? { kind: "agent", agentId } : null }
  const workflowId = text(value.workflow_id)
  return workflowId ? { kind: "workflow", workflowId } : null
}

function declaredOptionLabel(declared: unknown, name: string): string | null {
  if (!Array.isArray(declared)) return null
  for (let i = 0; i < declared.length; i += 1) {
    const entry = declared[i]
    if (isRecord(entry) && entry.name === name) return text(entry.label)
  }
  return null
}

function readRow(value: Record<string, unknown>): NotificationSubscriptionRow | null {
  const subscription = isRecord(value.subscription) ? value.subscription : null
  const subscriptionId = text(subscription?.subscription_id), roomId = text(subscription?.session_id), target = subscription ? readSubscriber(subscription) : null
  const health = readSubscriptionHealth(value.health), fired = count(value.fired)
  if (!subscriptionId || !roomId || !target || !health || fired === null) return null
  const source = isRecord(value.source) ? value.source : null
  const sourceName = text(source?.display_name) ?? text(source?.name), kernelId = text(source?.kernel_id), sourceId = text(source?.source_id)
  const projectId = text(source?.workflow_id), feedId = text(source?.exit_node_id)
  const declared = source?.options
  let securityOnly = false
  // An option the source no longer declares reads in its own name.
  const filter: string[] = []
  if (Array.isArray(value.options)) {
    for (let i = 0; i < value.options.length; i += 1) {
      const option = value.options[i]
      if (!isRecord(option)) continue
      const name = text(option.name)
      if (name === "security" && option.value === true) securityOnly = true
      if (name) filter.push(`${declaredOptionLabel(declared, name) ?? name} ${optionValue(option.value)}`)
    }
  }
  return {
    subscriptionId, roomId, target, subscriberName: text(value.subscriber_name) ?? null,
    source: sourceName && kernelId && sourceId ? {
      sourceId, name: sourceName, kind: text(source?.kind) ?? "", kernelId,
      ...(source?.kind === "feed" && projectId && feedId ? { feed: { id: feedId, projectId, securityOnly } } : {}),
    } : null,
    filter, prompt: text(value.prompt) ?? null, once: value.once === true, paused: value.paused === true, mode: deliveryMode(value.mode), fired, lastFiredAtMs: count(value.last_fired_at_ms),
    responsibleFor: text(value.responsible_for) ?? null, health,
  }
}

function readResponsibility(value: Record<string, unknown>): PersonResponsibility | null {
  const roomId = text(value.session_id), workflowId = text(value.workflow_id), workflowName = text(value.workflow_name), fired = count(value.fired)
  return roomId && workflowId && workflowName && fired !== null ? { roomId, workflowId, workflowName, fired, lastFiredAtMs: count(value.last_fired_at_ms) } : null
}

/** The kernel's answer to a list, a pause, a move or a removal; a row no client could show is left out. */
export function readNotificationSubscriptions(response: unknown): NotificationSubscriptions | null {
  const value = isRecord(response) && isRecord(response.NotificationSubscriptions) ? response.NotificationSubscriptions : null
  if (!value) return null
  return {
    subscriptions: readMappedRecords(value.subscriptions, readRow),
    responsibilities: readMappedRecords(value.responsibilities, readResponsibility),
  }
}

/** A dry run's words: who would be woken. Nothing was sent. */
export function readNotificationTest(response: unknown): string | null {
  return isRecord(response) && isRecord(response.NotificationSubscriptionTested) ? text(response.NotificationSubscriptionTested.result) ?? null : null
}

function readTraceLine(line: Record<string, unknown>): NotificationTraceLine | null {
  const occurrenceId = text(line.occurrence_id), atMs = count(line.at_ms), title = text(line.title), outcome = readTraceOutcome(line.outcome)
  if (!occurrenceId || atMs === null || !title || !outcome) return null
  const turn = isRecord(line.turn) ? line.turn : null, agentId = text(turn?.agent_id), promptId = text(turn?.prompt_id)
  return { occurrenceId, atMs, outcome, title, detail: text(line.detail) ?? null, turn: agentId && promptId ? { agentId, promptId } : null }
}

export function readNotificationTrace(response: unknown): readonly NotificationTraceLine[] | null {
  const value = isRecord(response) && isRecord(response.NotificationTrace) ? response.NotificationTrace : null
  if (!value) return null
  return readMappedRecords(value.lines, readTraceLine)
}

/** A remembered row as the center read it: every field rebuilt from an allowlist, so nothing else is stored. */
function rememberedRow(value: Record<string, unknown>): NotificationSubscriptionRow | null {
  const target = isRecord(value.target) ? value.target : null, source = isRecord(value.source) ? value.source : null
  let subscriber: NotificationSubscriber | null = null
  if (target?.kind === "outside_agent") {
    subscriber = { kind: "outside_agent" }
  } else if (target?.kind === "agent") {
    const agentId = text(target.agentId)
    if (agentId) subscriber = { kind: "agent", agentId }
  } else if (target?.kind === "workflow") {
    const workflowId = text(target.workflowId)
    if (workflowId) subscriber = { kind: "workflow", workflowId }
  }
  const subscriptionId = text(value.subscriptionId), roomId = text(value.roomId), health = readSubscriptionHealth(value.health), fired = count(value.fired)
  if (!subscriptionId || !roomId || !subscriber || !health || fired === null || !Array.isArray(value.filter)) return null
  const feed = isRecord(source?.feed) ? source.feed : null
  const projectId = text(feed?.projectId), feedId = text(feed?.id)
  const sourceName = text(source?.name), kernelId = text(source?.kernelId), sourceId = text(source?.sourceId)
  const filter: string[] = []
  for (let i = 0; i < value.filter.length; i += 1) {
    const entry = value.filter[i]
    if (typeof entry === "string") filter.push(entry)
  }
  return {
    subscriptionId, roomId, target: subscriber, subscriberName: text(value.subscriberName) ?? null,
    source: sourceName && kernelId && sourceId ? {
      sourceId, name: sourceName, kind: text(source?.kind) ?? "", kernelId,
      ...(source?.kind === "feed" && projectId && feedId ? { feed: { id: feedId, projectId, securityOnly: feed?.securityOnly === true } } : {}),
    } : null,
    filter, prompt: text(value.prompt) ?? null, once: value.once === true, paused: value.paused === true, mode: deliveryMode(value.mode),
    fired, lastFiredAtMs: count(value.lastFiredAtMs), responsibleFor: text(value.responsibleFor) ?? null, health,
  }
}

function rememberedResponsibility(value: Record<string, unknown>): PersonResponsibility | null {
  const roomId = text(value.roomId), workflowId = text(value.workflowId), workflowName = text(value.workflowName), fired = count(value.fired)
  return roomId && workflowId && workflowName && fired !== null ? { roomId, workflowId, workflowName, fired, lastFiredAtMs: count(value.lastFiredAtMs) } : null
}

const mergeRows = mergeById<NotificationSubscriptionRow>(row => row.subscriptionId)
const mergeResponsibilities = mergeById<PersonResponsibility>(row => `${row.roomId}\u0000${row.workflowId}`)

/** Reads `person_subscriptions` (data/window-resources.ts). */
export const personSubscriptionsDecoder: ResourceDecoder<NotificationSubscriptions> = {
  sanitize: value => {
    if (!isRecord(value) || !Array.isArray(value.subscriptions) || !Array.isArray(value.responsibilities)) return undefined
    return {
      subscriptions: readMappedRecords(value.subscriptions, rememberedRow),
      responsibilities: readMappedRecords(value.responsibilities, rememberedResponsibility),
    }
  },
  // Rows keep their place; a new subscription is added at the end.
  merge: (previous, next) => mergeValue(previous, { subscriptions: mergeRows(previous?.subscriptions, next.subscriptions), responsibilities: mergeResponsibilities(previous?.responsibilities, next.responsibilities) }),
}

export const listNotificationSubscriptionsRequest = () => ({ ListNotificationSubscriptions: null })
export const pauseNotificationSubscriptionRequest = (subscriptionId: string, paused: boolean) => ({ UpdateNotificationSubscription: { subscription_id: subscriptionId, change: { paused: { paused } } } })
/** Queue: the notice waits for the agent's turn to end. Steer: it joins the running turn. */
export const setNotificationSubscriptionModeRequest = (subscriptionId: string, mode: NotificationSubscriptionMode) => ({ UpdateNotificationSubscription: { subscription_id: subscriptionId, change: { mode: { mode } } } })
/** Another agent of the same Room takes the subscription over, with its prompt and options. */
export const changeNotificationSubscriberRequest = (subscriptionId: string, agentId: string) => ({ UpdateNotificationSubscription: { subscription_id: subscriptionId, change: { subscriber: { agent_id: agentId } } } })
export const removeNotificationSubscriptionRequest = (subscriptionId: string) => ({ RemoveNotificationSubscription: { subscription_id: subscriptionId } })
/** A dry run against the latest occurrence: nothing is sent and no counter moves. */
export const testNotificationSubscriptionRequest = (subscriptionId: string) => ({ TestNotificationSubscription: { subscription_id: subscriptionId } })
export const readNotificationTraceRequest = (subscriptionId: string) => ({ ReadNotificationTrace: { subscription_id: subscriptionId } })
