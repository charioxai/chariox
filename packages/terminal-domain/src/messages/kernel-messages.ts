// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Cellular SMS Messages on the client (row 1039), as the shell reads them from its first frame: the message types and the memory-only
// `messages` feed's status (unread count and incoming-SMS rules) that the dock badge reads. The Messages window's client (threads,
// messages, actions, contacts lookup) is in `messages-client.ts`, loaded with the window.
// No SMS text, phone number, or contact name is ever written to browser storage.
import { mergeValue } from "../data/merge.js"
import { defineResource, noParams } from "../data/resource.js"
import { flag, given, isRecord, listOf, nullable, oneOf, whole, words, type Read } from "../data/sanitize.js"
import type { OutlineKernel } from "../navigator/outline.js"
import type { CallTextLock } from "../phone/kernel-phone.js"

/** Minimum protocol version where `Messages` (row 1039) is supported. */
export const messagesMinimumProtocolVersion = 1040

export type SmsDirection = "inbound" | "outbound"
export type SmsDeliveryState = "received" | "sending" | "uncertain" | "sent" | "failed"
export type SmsSenderKind = "person" | "agent" | "peer"
export type SmsAutoReplyMode = "off" | "ask_me" | "auto_reply"

export interface SmsRule {
  readonly mode: SmsAutoReplyMode
  readonly instruction: string
}

export interface SmsContactRule {
  readonly peer: string
  readonly mode: SmsAutoReplyMode
  readonly instruction: string
}

export interface MessagesAgentRef {
  readonly session_id: string
  readonly agent_id: string
}

export interface MessagesRules {
  readonly default_rule: SmsRule
  readonly contact_rules: readonly SmsContactRule[]
  readonly default_agent?: MessagesAgentRef | null
}

export interface SmsMessageRecord {
  readonly seq: number
  readonly message_id: string
  readonly thread_id: string
  readonly peer: string
  readonly direction: SmsDirection
  readonly state: SmsDeliveryState
  readonly body: string
  /** 0 when the modem does not know when the text came. */
  readonly timestamp_ms: number
  readonly read_at_ms?: number
  readonly sent_by: SmsSenderKind
  readonly agent_id?: string
  readonly session_id?: string
  readonly error_code?: string
  readonly error_message?: string
  /** Why `body` is empty (local 1081): a text that was read or sent opens only with the machine's Vault. */
  readonly text_locked?: CallTextLock
}

export interface SmsThreadSummary {
  readonly thread_id: string
  readonly peer: string
  readonly contact_name?: string
  readonly can_reply: boolean
  readonly last_message_preview: string
  /** 0 when the modem knows no time for any text of the thread. */
  readonly last_message_at_ms: number
  readonly unread_count: number
  readonly last_message_direction: SmsDirection
  /** Why `last_message_preview` is empty. */
  readonly text_locked?: CallTextLock
}

export interface MessagesStatus {
  readonly sms_capable: boolean
  readonly modem_name?: string
  readonly unread_count: number
  readonly threads_revision: number
  readonly rules: MessagesRules
}

export interface MessagesThreadsPage {
  readonly threads: readonly SmsThreadSummary[]
  readonly unread_count: number
}

export interface MessagesThreadDetail {
  readonly thread: SmsThreadSummary
  readonly messages: readonly SmsMessageRecord[]
}

export interface MessagesSentOutcome {
  readonly message: SmsMessageRecord
  readonly thread: SmsThreadSummary
}

const smsRuleMode = oneOf<SmsAutoReplyMode>("off", "ask_me", "auto_reply")

export const smsRuleOf: Read<SmsRule> = value => {
  if (!isRecord(value) || !smsRuleMode(value.mode)) return undefined
  const instruction = value.instruction === undefined ? "" : words(value.instruction) ? value.instruction : undefined
  if (instruction === undefined) return undefined
  return { mode: value.mode, instruction }
}

export const smsContactRuleOf: Read<SmsContactRule> = value => {
  if (!isRecord(value) || !words(value.peer) || !value.peer.trim() || !smsRuleMode(value.mode)) return undefined
  const instruction = value.instruction === undefined ? "" : words(value.instruction) ? value.instruction : undefined
  if (instruction === undefined) return undefined
  return { peer: value.peer, mode: value.mode, instruction }
}

export const messagesAgentRefOf: Read<MessagesAgentRef> = value => {
  if (!isRecord(value) || !words(value.session_id) || !words(value.agent_id)) return undefined
  if (!value.session_id.trim() || !value.agent_id.trim()) return undefined
  return { session_id: value.session_id, agent_id: value.agent_id }
}

export const messagesRulesOf: Read<MessagesRules> = value => {
  if (!isRecord(value)) return undefined
  const defaultRule = smsRuleOf(value.default_rule)
  if (!defaultRule) return undefined
  const contactRules = value.contact_rules === undefined ? [] : listOf(value.contact_rules, smsContactRuleOf)
  if (!contactRules) return undefined
  let defaultAgent: MessagesAgentRef | null | undefined = undefined
  if (value.default_agent === null) {
    defaultAgent = null
  } else if (value.default_agent !== undefined) {
    const parsed = messagesAgentRefOf(value.default_agent)
    if (!parsed) return undefined
    defaultAgent = parsed
  }
  return {
    default_rule: defaultRule,
    contact_rules: contactRules,
    ...(defaultAgent !== undefined ? { default_agent: defaultAgent } : {}),
  }
}

export const messagesStatusOf: Read<MessagesStatus> = value => {
  if (!isRecord(value)) return undefined
  // Accept unwrapped status or `{ result: { kind: "status", status } }` from kernel_resource_feed.
  const inner = isRecord(value.result) && isRecord(value.result.status)
    ? value.result.status
    : isRecord(value.status)
      ? value.status
      : value
  if (!flag(inner.sms_capable) || !whole(inner.unread_count) || !whole(inner.threads_revision)) return undefined
  if (!nullable(inner.modem_name, words)) return undefined
  const rules = messagesRulesOf(inner.rules)
  if (!rules) return undefined
  return {
    sms_capable: inner.sms_capable,
    ...given("modem_name", inner.modem_name ?? undefined),
    unread_count: inner.unread_count,
    threads_revision: inner.threads_revision,
    rules,
  }
}

export const messagesStatusResource = defineResource<MessagesStatus, undefined>({
  name: "messages.status",
  scope: "kernel",
  params: noParams,
  // Never persist SMS metadata, rules or counts to browser storage.
  cache: "memory",
  maxBytes: 64 * 1024,
  schema: 1,
  revision: "kernel-feed",
  feed: "messages",
  owners: ["messages"],
  sanitize: messagesStatusOf,
  merge: mergeValue,
})

export function messagesUnreadCount(status: MessagesStatus | null | undefined): number {
  return status?.unread_count ?? 0
}

export function kernelSupportsMessages(kernel: Pick<OutlineKernel, "connectivity" | "shared"> | null | undefined): boolean {
  if (!kernel || kernel.shared || kernel.connectivity.state !== "connected") return false
  return (kernel.connectivity.protocol ?? 0) >= messagesMinimumProtocolVersion
}
