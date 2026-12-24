// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import { createKernelMessagesClient, isSmsCapableKernel, smsMessageOf, smsThreadOf } from "./messages-client.js"
import {
  kernelSupportsMessages,
  messagesStatusOf,
  messagesStatusResource,
  messagesUnreadCount,
} from "./kernel-messages.js"

const sampleRules = {
  default_rule: { mode: "off" as const, instruction: "" },
  contact_rules: [{ peer: "+15550000100", mode: "auto_reply" as const, instruction: "Say I am driving" }],
  default_agent: { session_id: "sess-1", agent_id: "agent-1" },
}

test("messagesStatusResource parses both direct and kernel-feed wrapped status and stays memory-only", () => {
  assert.equal(messagesStatusResource.cache, "memory")
  assert.equal(messagesStatusResource.feed, "messages")

  const wrapped = {
    result: {
      kind: "status",
      status: {
        sms_capable: true,
        modem_name: "OnePlus 6",
        unread_count: 3,
        threads_revision: 7,
        rules: sampleRules,
        token: "secret-should-drop",
      },
    },
  }
  const parsed = messagesStatusOf(wrapped)
  assert.ok(parsed)
  assert.equal(parsed.sms_capable, true)
  assert.equal(parsed.modem_name, "OnePlus 6")
  assert.equal(parsed.unread_count, 3)
  assert.equal(parsed.threads_revision, 7)
  assert.equal(isSmsCapableKernel(parsed), true)
  assert.equal(messagesUnreadCount(parsed), 3)
  assert.equal("token" in parsed, false)
})

test("createKernelMessagesClient sends typed commands and parses replies", async () => {
  const sent: KernelRequest[] = []
  const client = createKernelMessagesClient("phone-1" as KernelId, {
    async send<T>(request: KernelRequest): Promise<T> {
      sent.push(request)
      const cmd = (request as { Messages?: { command?: Record<string, unknown> } }).Messages?.command
      if (cmd?.op === "status") {
        return { Messages: { result: { kind: "status", status: { sms_capable: true, modem_name: "OnePlus 6", unread_count: 1, threads_revision: 2, rules: sampleRules } } } } as T
      }
      if (cmd?.op === "list_threads") {
        return {
          Messages: {
            result: {
              kind: "threads",
              unread_count: 1,
              threads: [{
                thread_id: "sms-thread-abc",
                peer: "+15550000100",
                contact_name: "Alex",
                can_reply: true,
                last_message_preview: "On my way",
                last_message_at_ms: 1_700_000_001_000,
                unread_count: 1,
                last_message_direction: "inbound",
              }],
            },
          },
        } as T
      }
      if (cmd?.op === "send") {
        return {
          Messages: {
            result: {
              kind: "sent",
              message: {
                seq: 3,
                message_id: "sms-3",
                thread_id: "sms-thread-abc",
                peer: "+15550000100",
                direction: "outbound",
                state: "sent",
                body: String(cmd.body),
                timestamp_ms: 1_700_000_002_000,
                read_at_ms: 1_700_000_002_000,
                sent_by: "person",
              },
              thread: {
                thread_id: "sms-thread-abc",
                peer: "+15550000100",
                contact_name: "Alex",
                can_reply: true,
                last_message_preview: String(cmd.body),
                last_message_at_ms: 1_700_000_002_000,
                unread_count: 0,
                last_message_direction: "outbound",
              },
            },
          },
        } as T
      }
      if (cmd?.op === "mark_read") {
        return { Messages: { result: { kind: "marked_read", thread_id: String(cmd.thread_id), unread_count: 0 } } } as T
      }
      if (cmd?.op === "set_rules") {
        return { Messages: { result: { kind: "rules", rules: cmd.rules } } } as T
      }
      throw new Error(`unexpected request: ${JSON.stringify(request)}`)
    },
  })

  const status = await client.status()
  assert.equal(status.unread_count, 1)

  const page = await client.listThreads(25)
  assert.equal(page.threads.length, 1)
  assert.equal(page.threads[0]?.contact_name, "Alex")
  assert.equal(page.threads[0]?.last_message_direction, "inbound")

  const sentOutcome = await client.send("+15550000100", "See you soon")
  assert.equal(sentOutcome.message.body, "See you soon")
  assert.equal(sentOutcome.message.sent_by, "person")
  assert.equal(sentOutcome.thread.last_message_direction, "outbound")

  const marked = await client.markRead("sms-thread-abc")
  assert.equal(marked.unread_count, 0)

  await client.markRead("sms-thread-abc", 17)
  assert.deepEqual(sent.at(-1), { Messages: { command: { op: "mark_read", thread_id: "sms-thread-abc", up_to_seq: 17 } } })

  const updated = await client.setRules({ default_rule: { mode: "ask_me", instruction: "Draft politely" }, contact_rules: [] })
  assert.equal(updated.default_rule.mode, "ask_me")
  assert.equal(sent.length, 6)
})


test("a refusal of the machine keeps its own code and sentence", async () => {
  const client = createKernelMessagesClient("phone-1" as KernelId, {
    send: async () => {
      throw Object.assign(new Error("kernel transport `messages` failed: relay transport `messages` failed with code `messages_thread_not_found` (retryable=false): That message thread was not found."), { code: "local_transport_error" })
    },
  })
  await assert.rejects(client.getThread("sms-thread-abc"), { code: "messages_thread_not_found", message: "That message thread was not found." })
})

test("Messages is available to connected personal kernels from local protocol 1040", () => {
  const connectivity = { state: "connected" as const, protocol: 1040 }
  assert.equal(kernelSupportsMessages({ connectivity: { ...connectivity, protocol: 1039 } }), false)
  assert.equal(kernelSupportsMessages({ connectivity }), true)
  assert.equal(kernelSupportsMessages({ connectivity, shared: true }), false)
  assert.equal(kernelSupportsMessages({ connectivity: { state: "offline" } }), false)
})

test("row 1968: a text says why its words are missing, also for a reason a later machine adds", () => {
  const message = {
    seq: 1, message_id: "m1", thread_id: "t1", peer: "+15550000100", direction: "inbound", state: "received", body: "", timestamp_ms: 1, sent_by: "peer",
  }
  const thread = {
    thread_id: "t1", peer: "+15550000100", can_reply: true, last_message_preview: "", last_message_at_ms: 1, unread_count: 0, last_message_direction: "inbound",
  }
  for (const [sent, read] of [[undefined, undefined], [null, undefined], ["vault", "vault"], ["other_vault", "other_vault"], ["later", "vault"]] as const) {
    assert.equal(smsMessageOf({ ...message, text_locked: sent })?.text_locked, read)
    assert.equal(smsThreadOf({ ...thread, text_locked: sent })?.text_locked, read)
  }
})
