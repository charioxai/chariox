// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Messages window's side of cellular SMS (row 1039), loaded with the window: typed thread and message requests with strict reply
// reading, thread and message actions, and incoming-SMS rules. What the shell reads from its first frame (the types and the `messages` feed's status) is in `kernel-messages.ts`.
// No SMS text, phone number, or contact name is ever written to browser storage.
import { mergeValue } from "../data/merge.js"
import { defineResource, noParams } from "../data/resource.js"
import { flag, given, isRecord, listOf, nullable, oneOf, whole, words, type Read } from "../data/sanitize.js"
import { deviceLockRefusal } from "../device/kernel-lock.js"
import { plainFailureText } from "../failure/plain-kernel-failure.js"
import type { KernelId, KernelLink, KernelRequest } from "../platform/kernel-link.js"
import { callTextLockOf } from "../phone/kernel-phone.js"
import {
  messagesRulesOf, messagesStatusOf,
  type MessagesRules, type MessagesSentOutcome, type MessagesStatus, type MessagesThreadDetail, type MessagesThreadsPage, type SmsDeliveryState,
  type SmsDirection, type SmsMessageRecord, type SmsSenderKind, type SmsThreadSummary,
} from "./kernel-messages.js"

const smsDirection = oneOf<SmsDirection>("inbound", "outbound")
const smsState = oneOf<SmsDeliveryState>("received", "sending", "sent", "failed")
const smsSender = oneOf<SmsSenderKind>("person", "agent", "peer")

export const smsMessageOf: Read<SmsMessageRecord> = value => {
  if (!isRecord(value)) return undefined
  if (!whole(value.seq) || !words(value.message_id) || !words(value.thread_id) || !words(value.peer)) return undefined
  if (!smsDirection(value.direction) || !smsState(value.state) || !words(value.body) || !whole(value.timestamp_ms)) return undefined
  if (!smsSender(value.sent_by)) return undefined
  if (!nullable(value.read_at_ms, whole)) return undefined
  if (!nullable(value.agent_id, words) || !nullable(value.session_id, words)) return undefined
  if (!nullable(value.error_code, words) || !nullable(value.error_message, words)) return undefined
  return {
    seq: value.seq,
    message_id: value.message_id,
    thread_id: value.thread_id,
    peer: value.peer,
    direction: value.direction,
    state: value.state,
    body: value.body,
    timestamp_ms: value.timestamp_ms,
    ...given("read_at_ms", value.read_at_ms ?? undefined),
    ...given("agent_id", value.agent_id ?? undefined),
    ...given("session_id", value.session_id ?? undefined),
    ...given("error_code", value.error_code ?? undefined),
    ...given("error_message", value.error_message ?? undefined),
    sent_by: value.sent_by,
    ...given("text_locked", callTextLockOf(value.text_locked)),
  }
}

export const smsThreadOf: Read<SmsThreadSummary> = value => {
  if (!isRecord(value)) return undefined
  if (!words(value.thread_id) || !words(value.peer) || !flag(value.can_reply)) return undefined
  if (!words(value.last_message_preview) || !whole(value.last_message_at_ms)) return undefined
  if (!whole(value.unread_count) || !smsDirection(value.last_message_direction)) return undefined
  if (!nullable(value.contact_name, words)) return undefined
  return {
    thread_id: value.thread_id,
    peer: value.peer,
    ...given("contact_name", value.contact_name ?? undefined),
    can_reply: value.can_reply,
    last_message_preview: value.last_message_preview,
    last_message_at_ms: value.last_message_at_ms,
    unread_count: value.unread_count,
    last_message_direction: value.last_message_direction,
    ...given("text_locked", callTextLockOf(value.text_locked)),
  }
}

export const smsThreadDetailOf: Read<MessagesThreadDetail> = value => {
  if (!isRecord(value)) return undefined
  const thread = smsThreadOf(value.thread)
  const messages = listOf(value.messages, smsMessageOf)
  if (!thread || !messages) return undefined
  return { thread, messages }
}

/** In-memory Messages thread list per kernel so reopening Messages draws immediately without a loading flash (row 1600). */
export const messagesThreadsResource = defineResource<readonly SmsThreadSummary[], undefined>({
  name: "messages.threads",
  scope: "kernel",
  params: noParams,
  // Never persist SMS previews, phone numbers or contact names to browser storage.
  cache: "memory",
  maxBytes: 256 * 1024,
  schema: 1,
  revision: "kernel-request",
  feed: null,
  owners: ["messages"],
  sanitize: value => listOf(value, smsThreadOf),
  merge: mergeValue,
})

const messagesThreadParams = { encode: (params: { readonly threadId: string }) => JSON.stringify([params.threadId]) }

/** In-memory Messages thread detail per (kernel, threadId) so switching back to a visited conversation draws immediately (row 1600). */
export const messagesThreadDetailResource = defineResource<MessagesThreadDetail, { readonly threadId: string }>({
  name: "messages.thread",
  scope: "kernel",
  params: messagesThreadParams,
  // Never persist SMS bodies, phone numbers or contact names to browser storage.
  cache: "memory",
  maxBytes: 512 * 1024,
  limit: 24,
  schema: 1,
  revision: "kernel-request",
  feed: null,
  owners: ["messages"],
  sanitize: smsThreadDetailOf,
  merge: mergeValue,
})

function messagesResult(response: unknown): Record<string, unknown> {
  if (!isRecord(response) || !isRecord(response.Messages) || !isRecord(response.Messages.result)) {
    throw new Error("The machine returned an unexpected Messages reply.")
  }
  return response.Messages.result
}

function messagesRequest(command: Record<string, unknown>): KernelRequest {
  return { Messages: { command } }
}

export function messagesStatusRequest(): KernelRequest {
  return messagesRequest({ op: "status" })
}

export function isSmsCapableKernel(status: MessagesStatus | null | undefined): boolean {
  return Boolean(status?.sms_capable)
}

export interface KernelMessagesClient {
  readonly kernelId: KernelId
  status(): Promise<MessagesStatus>
  listThreads(limit?: number, beforeMs?: number): Promise<MessagesThreadsPage>
  getThread(threadId: string, limit?: number, beforeSeq?: number): Promise<MessagesThreadDetail>
  send(to: string, body: string): Promise<MessagesSentOutcome>
  markRead(threadId: string, upToSeq?: number): Promise<{ readonly thread_id: string; readonly unread_count: number }>
  deleteMessage(messageId: string): Promise<{ readonly id: string; readonly unread_count: number }>
  deleteThread(threadId: string): Promise<{ readonly id: string; readonly unread_count: number }>
  getRules(): Promise<MessagesRules>
  setRules(rules: MessagesRules): Promise<MessagesRules>
}

// The kernel's own refusal arrives inside the sentence; the error itself then only says that a transport failed.
const relayedRefusal = /relay transport `messages` failed with code `([a-z_]+)`/

/** The sentence a person reads, with the machine's own code beside it: the caller tells a refusal by a lock from a failure. */
function normalizeFailure(error: unknown): Error {
  const failure = new Error(plainFailureText(error, "The Messages request failed."))
  const code = (error instanceof Error ? relayedRefusal.exec(error.message)?.[1] : undefined) ?? deviceLockRefusal(error).code
  return code ? Object.assign(failure, { code }) : failure
}

export function createKernelMessagesClient(kernelId: KernelId, link: Pick<KernelLink, "send">): KernelMessagesClient {
  const send = async <T>(command: Record<string, unknown>, parse: (result: Record<string, unknown>) => T): Promise<T> => {
    try {
      const response = await link.send<unknown>(messagesRequest(command))
      return parse(messagesResult(response))
    } catch (error) {
      throw normalizeFailure(error)
    }
  }

  return {
    kernelId,
    status: () => send({ op: "status" }, result => {
      const parsed = messagesStatusOf(result)
      if (!parsed) throw new Error("The machine returned an invalid Messages status.")
      return parsed
    }),
    listThreads: (limit, beforeMs) => send(
      { op: "list_threads", ...given("limit", limit), ...given("before_ms", beforeMs) },
      result => {
        if (result.kind !== "threads" || !whole(result.unread_count)) {
          throw new Error("The machine returned an invalid thread list.")
        }
        const threads = listOf(result.threads, smsThreadOf)
        if (!threads) throw new Error("The machine returned an invalid thread list.")
        return { threads, unread_count: result.unread_count }
      },
    ),
    getThread: (threadId, limit, beforeSeq) => send(
      { op: "get_thread", thread_id: threadId, ...given("limit", limit), ...given("before_seq", beforeSeq) },
      result => {
        if (result.kind !== "thread") throw new Error("The machine returned an invalid thread.")
        const thread = smsThreadOf(result.thread)
        const messages = listOf(result.messages, smsMessageOf)
        if (!thread || !messages) throw new Error("The machine returned an invalid thread.")
        return { thread, messages }
      },
    ),
    send: (to, body) => send(
      { op: "send", to, body },
      result => {
        if (result.kind !== "sent") throw new Error("The machine returned an invalid send reply.")
        const message = smsMessageOf(result.message)
        const thread = smsThreadOf(result.thread)
        if (!message || !thread) throw new Error("The machine returned an invalid send reply.")
        return { message, thread }
      },
    ),
    markRead: (threadId, upToSeq) => send(
      { op: "mark_read", thread_id: threadId, ...given("up_to_seq", upToSeq) },
      result => {
        if (result.kind !== "marked_read" || !words(result.thread_id) || !whole(result.unread_count)) {
          throw new Error("The machine returned an invalid mark-read reply.")
        }
        return { thread_id: result.thread_id, unread_count: result.unread_count }
      },
    ),
    deleteMessage: messageId => send(
      { op: "delete_message", message_id: messageId },
      result => {
        if (result.kind !== "deleted" || !words(result.id) || !whole(result.unread_count)) {
          throw new Error("The machine returned an invalid delete reply.")
        }
        return { id: result.id, unread_count: result.unread_count }
      },
    ),
    deleteThread: threadId => send(
      { op: "delete_thread", thread_id: threadId },
      result => {
        if (result.kind !== "deleted" || !words(result.id) || !whole(result.unread_count)) {
          throw new Error("The machine returned an invalid delete reply.")
        }
        return { id: result.id, unread_count: result.unread_count }
      },
    ),
    getRules: () => send({ op: "get_rules" }, result => {
      const rules = result.kind === "rules" ? messagesRulesOf(result.rules) : undefined
      if (!rules) throw new Error("The machine returned invalid Messages rules.")
      return rules
    }),
    setRules: rules => send({ op: "set_rules", rules }, result => {
      const saved = result.kind === "rules" ? messagesRulesOf(result.rules) : undefined
      if (!saved) throw new Error("The machine returned invalid Messages rules.")
      return saved
    }),
  }
}
