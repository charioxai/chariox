// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { resources } from "../data/resources.js"
import { phoneHistoryResource } from "../data/window-resources.js"
import type { KernelEventRecord, KernelId, KernelLink, KernelLinkStatus, KernelRequest } from "../platform/kernel-link.js"
import { shareKernelLinks } from "../platform/shared-kernel-links.js"
import {
  callAgentUnavailableOf,
  callHandOverUnavailable,
  CALL_AGENT_PROMPT_ADDITIONS_MAX_CHARS,
  callAudioOwnerOf,
  callHandToAgentRequest,
  callHangupRequest,
  callInstructRequest,
  callAgentConfigOf,
  PhoneServiceError,
  phoneStatusOf,
  phoneStatusResource,
  readPhoneActionResponse,
  validateCallAgentPromptAdditions,
  type CallSnapshot,
  type PhoneContact,
  type PhoneEvent,
} from "./kernel-phone.js"
import {
  callAttachAudioRequest,
  callPushAudioRequest,
  callDetachAudioRequest,
  readCallAudioAttachedResponse,
  readCallAudioAcceptedResponse,
  remoteCallAudioFeedEventOf,
  kernelSupportsRemoteCallAudio,
  remoteCallAudioMinimumProtocolVersion,
  kernelSupportsHandToAgent,
  handToAgentMinimumProtocolVersion,
  handToAgentUpdateNeededMessage,
  deleteCallMinimumProtocolVersion,
  deleteCallUpdateNeededMessage,
  callAnswerRequest,
  callPlaceRequest,
  callSendDtmfRequest,
  callSetAudioRouteRequest,
  callSetPolicyRequest,
  callStatusRequest,
  contactsListRequest,
  contactsSearchRequest,
  createKernelPhoneClient,
  formatCallDuration,
  formatDialNumber,
  isCallMovedOn,
  isValidDtmfTones,
  isVoiceCapableKernel,
  matchContactForNumber,
  missedCallsCount,
  normalizeDialNumber,
  readContactsResponse,
  readPhoneEvent,
  readPhoneHistoryResponse,
  readPhoneStatusResponse,
} from "./phone-client.js"

const sampleContacts: readonly PhoneContact[] = [
  { id: "c1", name: "Anna Becker", phones: [{ number: "+49 170 555 0101", label: "mobile" }] },
  { id: "c2", name: "Dr. Weber", phones: [{ number: "030 555 0199", label: "work" }] },
]

test("normalizeDialNumber keeps digits, *, #, and a single leading +", () => {
  assert.equal(normalizeDialNumber(" +49 (170) 555-0101 "), "+491705550101")
  assert.equal(normalizeDialNumber("0170 555 0101"), "01705550101")
  assert.equal(normalizeDialNumber("*#06#"), "*#06#")
  assert.equal(normalizeDialNumber("112"), "112")
  assert.equal(normalizeDialNumber("++49+170"), "+49170")
})

test("formatDialNumber formats international and national numbers progressively as typed", () => {
  assert.equal(formatDialNumber("+491705550101"), "+49 170 5550101")
  assert.equal(formatDialNumber("+49"), "+49")
  assert.equal(formatDialNumber("+491"), "+49 1")
  assert.equal(formatDialNumber("+49170"), "+49 170")
  assert.equal(formatDialNumber("+14155550101"), "+1 415 555 0101")
  assert.equal(formatDialNumber("+15550105"), "+1 555 0105")
  assert.equal(formatDialNumber("+1 555 0105"), "+1 555 0105")
  assert.equal(formatDialNumber("+141555501"), "+1 415 555 01")
  assert.equal(formatDialNumber("+141555"), "+1 415 55")
  assert.equal(formatDialNumber("01705550101"), "0170 5550101")
  assert.equal(formatDialNumber("112"), "112")
  assert.equal(formatDialNumber("*#06#"), "*#06#")
})

test("isValidDtmfTones validates keypad sequences", () => {
  assert.equal(isValidDtmfTones("1"), true)
  assert.equal(isValidDtmfTones("*0#9"), true)
  assert.equal(isValidDtmfTones(""), false)
  assert.equal(isValidDtmfTones("12x"), false)
})

test("matchContactForNumber matches international and national numbers", () => {
  assert.equal(matchContactForNumber("+491705550101", sampleContacts)?.name, "Anna Becker")
  assert.equal(matchContactForNumber("1705550101", sampleContacts)?.name, "Anna Becker")
  assert.equal(matchContactForNumber("030-555-0199", sampleContacts)?.name, "Dr. Weber")
  assert.equal(matchContactForNumber("112", sampleContacts), null)
})

test("formatCallDuration formats minutes and hours cleanly", () => {
  assert.equal(formatCallDuration(1_000, 1_000), "0:00")
  assert.equal(formatCallDuration(1_000, 43_500), "0:42")
  assert.equal(formatCallDuration(0, 3_665_000), "1:01:05")
  assert.equal(formatCallDuration(5_000, 1_000), "0:00")
})

test("missedCallsCount counts only unseen missed calls", () => {
  const history: readonly CallSnapshot[] = [
    {
      call_id: "1",
      direction: "inbound",
      number: "+491705550101",
      state: "ended",
      handler: { kind: "none" },
      voice_mode: "none",
      muted: false,
      speaker: false,
      started_at_ms: 1_000,
      ended_at_ms: 1_500,
      missed: true,
    },
    {
      call_id: "2",
      direction: "inbound",
      number: "+491705550102",
      state: "ended",
      handler: { kind: "person" },
      voice_mode: "none",
      muted: false,
      speaker: false,
      started_at_ms: 2_000,
      answered_at_ms: 2_100,
      ended_at_ms: 3_000,
      missed: false,
    },
    {
      call_id: "3",
      direction: "inbound",
      number: "+491705550103",
      state: "ended",
      handler: { kind: "none" },
      voice_mode: "none",
      muted: false,
      speaker: false,
      started_at_ms: 4_000,
      ended_at_ms: 4_500,
      missed: true,
    },
  ]
  assert.equal(missedCallsCount(history, 0), 2)
  assert.equal(missedCallsCount(history, 2_000), 1)
  assert.equal(missedCallsCount(history, 5_000), 0)
})

test("strict kernel phone and contacts readers accept valid replies and reject malformed ones", () => {
  const status = readPhoneStatusResponse({
    Call: {
      result: {
        event: "status",
        status: {
          voice_capable: true,
          modem_name: "OnePlus 6",
          open_calls: [],
          missed_count: 2,
        },
      },
    },
  })
  assert.equal(isVoiceCapableKernel(status), true)
  assert.equal(status.missed_count, 2)

  assert.throws(
    () => readPhoneStatusResponse({ Call: { result: { event: "status", status: { voice_capable: "yes" } } } }),
    PhoneServiceError,
  )

  const placed = readPhoneActionResponse({
    Call: {
      result: {
        event: "call",
        call: {
          call_id: "c-42",
          direction: "outbound",
          number: "+491705550101",
          contact_name: "Anna Becker",
          state: "active",
          handler: { kind: "person" },
          voice_mode: "none",
          audio: { muted: true, speaker: true },
          started_at_ms: 10_000,
          answered_at_ms: 12_000,
        },
        lines: [{ seq: 1, speaker: "caller", text: "Hello?", at_ms: 13_000, final: true }],
        next_seq: 2,
      },
    },
  })
  assert.equal(placed.kind, "call")
  if (placed.kind === "call") {
    assert.equal(placed.detail.call.muted, true)
    assert.equal(placed.detail.call.speaker, true)
    assert.equal(placed.detail.lines.length, 1)
  }

  const history = readPhoneHistoryResponse({
    Call: {
      result: {
        event: "history",
        calls: [
          {
            call_id: "c-1",
            direction: "inbound",
            number: "+491705550101",
            state: "ended",
            handler: "none",
            started_at_ms: 1_000,
            ended_at_ms: 1_500,
          },
        ],
      },
    },
  })
  assert.equal(history.length, 1)
  assert.equal(history[0]?.missed, true)

  // Exact wire shape from o#2105 `protocol_shapes/device-1040.json` (`contacts_list`).
  const contacts = readContactsResponse({
    Device: {
      result: {
        op: "contacts",
        contacts: {
          kind: "list",
          contacts: [
            {
              id: "pas-id-675F1A2B00000001",
              name: "Ana García",
              phones: [
                { number: "+34 612 345 678", label: "mobile" },
                { number: "956 000 444" },
              ],
              emails: [{ address: "ana@example.org", label: "home" }],
            },
            {
              id: "pas-id-675F1A2B00000002",
              name: "",
              phones: [{ number: "+34 600 000 004" }],
              emails: [],
            },
          ],
          total: 37,
        },
      },
    },
  })
  assert.equal(contacts.length, 2)
  assert.equal(contacts[0]?.name, "Ana García")
  assert.equal(contacts[1]?.name, "")
  assert.throws(
    () => readContactsResponse({ Device: { event: "contacts", contacts: { contacts: [] } } }),
    PhoneServiceError,
    "rejects non-o#2105 envelope without Device.result.op=contacts and contacts.kind=list",
  )
})

test("createKernelPhoneClient sends exact Call and Device.Contacts commands and subscribes to live phone events", async () => {
  const sent: KernelRequest[] = []
  const eventListeners = new Set<(event: KernelEventRecord) => void>()
  const statusListeners = new Set<(status: KernelLinkStatus) => void>()
  const client = createKernelPhoneClient("phone-1" as KernelId, {
    async send<TResponse>(request: KernelRequest): Promise<TResponse> {
      sent.push(request)
      if ("Device" in request) {
        return {
          Device: {
            result: {
              op: "contacts",
              contacts: { kind: "list", contacts: sampleContacts, total: sampleContacts.length },
            },
          },
        } as TResponse
      }
      const cmd = (request as { Call: { command: { op: string } } }).Call.command
      if (cmd.op === "status") {
        return { Call: { result: { event: "status", status: { voice_capable: true, open_calls: [], missed_count: 1 } } } } as TResponse
      }
      return {
        Call: {
          result: {
            event: "call",
            call: {
              call_id: "call-9",
              direction: "outbound",
              number: "+491705550101",
              state: "active",
              handler: { kind: "person" },
              muted: cmd.op === "set_audio_route",
              speaker: false,
              started_at_ms: 500,
            },
            lines: [],
            next_seq: 0,
          },
        },
      } as TResponse
    },
    onEvent: handler => {
      eventListeners.add(handler)
      return () => { eventListeners.delete(handler) }
    },
    onStatus: handler => {
      statusListeners.add(handler)
      return () => { statusListeners.delete(handler) }
    },
  })

  await client.status()
  await client.contacts("Anna")
  await client.contacts()
  await client.place("+49 170 555 0101")
  await client.answer("call-9")
  await client.setAudioRoute("call-9", true, false)
  await client.sendDtmf("call-9", "5#")
  await client.hangup("call-9")

  assert.deepEqual(sent[0], callStatusRequest())
  assert.deepEqual(sent[1], { Device: { command: { op: "contacts", action: "list", query: "Anna", limit: 50 } } })
  assert.deepEqual(sent[1], contactsSearchRequest("Anna"))
  assert.deepEqual(sent[2], { Device: { command: { op: "contacts", action: "list", limit: 200 } } })
  assert.deepEqual(sent[2], contactsListRequest())
  assert.deepEqual(sent[3], callPlaceRequest("+491705550101"))
  assert.deepEqual(sent[4], callAnswerRequest("call-9"))
  assert.deepEqual(sent[5], callSetAudioRouteRequest("call-9", true, false))
  assert.deepEqual(sent[6], callSendDtmfRequest("call-9", "5#"))
  assert.deepEqual(sent[7], callHangupRequest("call-9"))

  const received: PhoneEvent[] = []
  const stop = client.onEvent(event => received.push(event))
  for (const listener of eventListeners) {
    listener({
      event: "call_transcript",
      call_id: "call-10",
      line: { seq: 1, speaker: "caller", text: "Hello?", at_ms: 1_500, final: true },
    } as KernelEventRecord)
    listener({ event: "replay_gap" } as KernelEventRecord)
  }
  for (const listener of statusListeners) listener({ state: "ready", protocol: 1038 })
  stop()

  assert.deepEqual(received.map(e => e.kind), ["call_transcript", "resync", "resync"])
  assert.equal(readPhoneEvent({ event: "other_event" } as KernelEventRecord), null)
})

test("createKernelPhoneClient establishes and renews watchRoomList over shareKernelLinks before events flow", async () => {
  assert.ok(resources.includes(phoneStatusResource), "phoneStatusResource is registered")
  assert.ok(resources.includes(phoneHistoryResource), "phoneHistoryResource is registered")
  assert.equal(phoneStatusResource.cache, "memory")
  assert.equal(phoneStatusResource.feed, "calls")
  assert.equal(phoneHistoryResource.cache, "memory")
  const fromFeed = phoneStatusResource.sanitize({
    result: {
      status: {
        modem: { state: "watching" },
        open_calls: [
          {
            call_id: "call-agent-1",
            direction: "outbound",
            number: "+491705550101",
            contact_name: null,
            state: { phase: "dialing" },
            handler: { kind: "agent", instruction: "Ask about hours" },
            audio: { muted: false, speaker: false },
            started_at_ms: 1000,
            answered_at_ms: null,
            ended_at_ms: null,
          },
        ],
      },
    },
  })
  assert.equal(fromFeed?.voice_capable, true)
  assert.equal(fromFeed?.open_calls.length, 1)
  assert.equal(fromFeed?.open_calls[0]?.state, "dialing")
  assert.equal(fromFeed?.open_calls[0]?.handler.kind, "agent")
  assert.equal(fromFeed?.open_calls[0]?.handler.kind === "agent" ? fromFeed.open_calls[0].handler.instruction : null, "Ask about hours")

  const eventHandlers = new Set<(event: KernelEventRecord) => void>()
  const statusHandlers = new Set<(status: KernelLinkStatus) => void>()
  let status: KernelLinkStatus = { state: "ready", protocol: 1038 }
  let watchCalls = 0
  let failNextWatch = true
  let subscribed = false

  const emitFromKernel = (event: KernelEventRecord) => {
    // Production kernel only delivers owner-stream events after watchRoomList succeeded.
    if (!subscribed) return
    for (const handler of eventHandlers) handler(event)
  }

  const shared = shareKernelLinks(
    kernelId => {
      const underlying: KernelLink = {
        kernelId,
        send: async () => ({} as never),
        onEvent: handler => { eventHandlers.add(handler); return () => { eventHandlers.delete(handler) } },
        onStatus: handler => { statusHandlers.add(handler); return () => { statusHandlers.delete(handler) } },
        status: () => status,
        watchRoomList: async () => {
          watchCalls++
          if (failNextWatch) {
            failNextWatch = false
            throw new Error("temporary subscription refusal")
          }
          subscribed = true
        },
        watchResources: async () => [],
        watchSession: async () => {},
        unwatchSession: async () => {},
        close: async () => { subscribed = false },
      }
      return underlying
    },
    { quietMs: 60_000, answerMs: 5_000, tickMs: 60_000, now: () => 1_000, every: () => () => {} },
  )

  const scheduled: Array<() => void> = []
  const lease = shared("phone-prod" as KernelId)
  const client = createKernelPhoneClient("phone-prod" as KernelId, lease, {
    schedule: run => { scheduled.push(run); return () => {} },
    retryDelaysMs: [10],
  })

  // Before onEvent, no subscription exists and kernel events are not delivered.
  assert.equal(watchCalls, 0)
  emitFromKernel({ event: "call_transcript", call_id: "early", line: { seq: 1, speaker: "caller", text: "Hi", at_ms: 1, final: true } } as KernelEventRecord)

  const received: PhoneEvent[] = []
  const stop = client.onEvent(event => received.push(event))
  await Promise.resolve()
  await Promise.resolve()
  // First watchRoomList attempt failed and scheduled a retry.
  assert.equal(watchCalls, 1)
  assert.equal(subscribed, false)
  assert.equal(scheduled.length, 1)

  // Retry establishes watchRoomList and emits a recovery resync.
  scheduled.shift()!()
  await Promise.resolve()
  await Promise.resolve()
  assert.equal(watchCalls, 2)
  assert.equal(subscribed, true)
  assert.deepEqual(received.map(e => e.kind), ["resync"])

  // Now live call_transcript lines flow through shareKernelLinks (call changes come on the calls feed, not as events).
  emitFromKernel({
    event: "call_transcript",
    call_id: "call-live",
    line: { seq: 1, speaker: "caller", text: "Can you hear me?", at_ms: 2_500, final: true },
  } as KernelEventRecord)
  assert.deepEqual(received.map(e => e.kind), ["resync", "call_transcript"])

  // Reconnect drops and re-establishes watchRoomList + emits resync.
  subscribed = false
  status = { state: "reconnecting", reason: "dropped" }
  for (const handler of statusHandlers) handler(status)
  status = { state: "ready", protocol: 1038 }
  for (const handler of statusHandlers) handler(status)
  await Promise.resolve()
  await Promise.resolve()
  assert.equal(watchCalls, 3)
  assert.equal(subscribed, true)
  assert.deepEqual(received.map(e => e.kind), ["resync", "call_transcript", "resync"])

  stop()
  await lease.close()
})

test("Phone keeps the call agent and rejects malformed policy fields", () => {
  const agent = { provider: "codex", model: "gpt-0-demo", account_id: null } as const
  assert.deepEqual(callAgentConfigOf(agent), agent)
  assert.deepEqual(callSetPolicyRequest({ call_agent: agent }), {
    Call: { command: { op: "set_policy", policy: { call_agent: agent } } },
  })
  for (const bad of [{ model: 1 }, { account_id: 2 }]) {
    assert.equal(callAgentConfigOf({ ...agent, ...bad }), undefined)
  }
})

test("designated call agent status, set_policy, and instruct requests match the phone protocol", () => {
  assert.deepEqual(callInstructRequest("call-7", "  say I'm not available  "), {
    Call: { command: { op: "instruct", call_id: "call-7", text: "say I'm not available" } },
  })
  assert.deepEqual(
    callSetPolicyRequest({
      inbound_mode: "ask_owner",
      call_agent: { provider: "claude", model: "claude-sonnet-5-5", account_id: "acct-1" },
    }),
    {
      Call: {
        command: {
          op: "set_policy",
          policy: {
            inbound_mode: "ask_owner",
            call_agent: { provider: "claude", model: "claude-sonnet-5-5", account_id: "acct-1" },
          },
        },
      },
    },
  )

  const parsedReady = phoneStatusOf({
    result: {
      status: {
        modem: { state: "watching", modem_id: "0" },
        open_calls: [],
        policy: {
          inbound_mode: "ask_owner",
          call_agent: { provider: "claude", model: "claude-sonnet-5-5", account_id: "acct-1" },
        },
        call_agent: {
          provider: "claude",
          model: "claude-sonnet-5-5",
          account_id: "acct-1",
          name: "Call agent",
          state: "ready",
        },
      },
    },
  })
  assert.equal(parsedReady?.voice_capable, true)
  assert.deepEqual(parsedReady?.policy?.call_agent, {
    provider: "claude",
    model: "claude-sonnet-5-5",
    account_id: "acct-1",
  })
  assert.deepEqual(parsedReady?.call_agent, {
    provider: "claude",
    model: "claude-sonnet-5-5",
    account_id: "acct-1",
    name: "Call agent",
    availability: { state: "ready" },
  })

  const parsedUnavailable = phoneStatusOf({
    voice_capable: true,
    open_calls: [],
    missed_count: 0,
    call_agent: {
      provider: "claude",
      model: "claude-sonnet-5-5",
      account_id: null,
      state: { unavailable: { reason: "Unlock the phone Vault to use this account." } },
    },
  })
  assert.deepEqual(parsedUnavailable?.call_agent?.availability, {
    state: "unavailable",
    reason: "Unlock the phone Vault to use this account.",
  })
})

test("row 1801: the reason and the page that helps come from the machine; an unknown page leaves the reason", () => {
  assert.deepEqual(callAgentUnavailableOf({ reason: "On Wi-Fi it can.", remedy: "wifi" }), { reason: "On Wi-Fi it can.", remedy: "wifi" })
  assert.deepEqual(callAgentUnavailableOf({ reason: "Later.", remedy: "new_page" }), { reason: "Later." })
  assert.equal(callAgentUnavailableOf({ reason: " " }), undefined)

  const agent = { provider: "claude", model: "m", account_id: null }
  const status = { voice_capable: true, open_calls: [], missed_count: 0 }
  assert.equal(callHandOverUnavailable(null), undefined, "not known yet")
  assert.equal(callHandOverUnavailable(status), undefined, "a machine that does not tell")
  assert.equal(callHandOverUnavailable({ ...status, policy: { call_agent: null }, call_agent: null })?.remedy, "call_agent")
  assert.equal(callHandOverUnavailable({ ...status, policy: { call_agent: agent }, call_agent: { ...agent, availability: { state: "ready" } } }), null)
  assert.equal(callHandOverUnavailable({ ...status, policy: { call_agent: agent } }), null, "an older machine that names only the choice")
  assert.deepEqual(
    callHandOverUnavailable({ ...status, call_agent: { ...agent, availability: { state: "unavailable", reason: "On Wi-Fi it can.", remedy: "wifi" } } }),
    { reason: "On Wi-Fi it can.", remedy: "wifi" },
  )
})

// What the web receives for a call refusal (OSS kernel_protocol.rs maps the calls `RelayTransport` refusal to `local_transport_error`
// and keeps its display text; browser-kernel-errors.ts appends the code suffix).
const callRefusal = (code: string, message: string, retryable: boolean) =>
  new Error(`relay transport \`calls\` failed with code \`${code}\` (retryable=${retryable}): ${message} (code=local_transport_error retryable=${retryable})`)

const answeredCall = {
  call_id: "call-f28fcb92b53a4fe0",
  direction: "inbound",
  number: "+491705550101",
  state: "active",
  handler: { kind: "person" },
  muted: false,
  speaker: false,
  started_at_ms: 500,
}

test("row 1038 call refusals: a busy call is waited out, a call that moved on is its state, other refusals read as the kernel's own sentence", async () => {
  const replies: Array<Error | "ok"> = []
  const sent: string[] = []
  const delays: number[] = []
  const client = createKernelPhoneClient("phone-1" as KernelId, {
    async send<TResponse>(request: KernelRequest): Promise<TResponse> {
      sent.push((request as { Call: { command: { op: string } } }).Call.command.op)
      const next = replies.shift() ?? "ok"
      if (next !== "ok") throw next
      return { Call: { result: { event: "call", call: answeredCall, lines: [], next_seq: 0 } } } as TResponse
    },
  }, { schedule: (run, delayMs) => { delays.push(delayMs); queueMicrotask(run); return () => {} }, busyRetryDelaysMs: [10, 20, 30] })

  // The card's answer still holds the call: the person's Answer waits it out and goes through, with no failure.
  replies.push(callRefusal("call_busy", "Another action on this call is still running.", true), callRefusal("call_busy", "Another action on this call is still running.", true))
  const outcome = await client.answer("call-f28fcb92b53a4fe0")
  assert.equal(outcome.detail.call.state, "active")
  assert.deepEqual(sent, ["answer", "answer", "answer"])
  assert.deepEqual(delays, [10, 20])

  // A call that is no longer ringing, or no longer open, is the call's state: the caller resyncs instead of showing a failure.
  replies.push(callRefusal("call_not_ringing", "The call is not ringing.", false))
  const notRinging = await client.answer("call-f28fcb92b53a4fe0").then(() => null, (error: unknown) => error)
  assert.ok(notRinging instanceof PhoneServiceError)
  assert.equal(isCallMovedOn(notRinging), true)
  replies.push(callRefusal("call_not_found", "There is no open call `call-f28fcb92b53a4fe0`.", false))
  const gone = await client.hangup("call-f28fcb92b53a4fe0").then(() => null, (error: unknown) => error)
  assert.equal(isCallMovedOn(gone), true)
  assert.equal(isCallMovedOn(new Error("link lost")), false)

  // A refusal that is not about the call's state reads as the kernel's own sentence, without codes.
  replies.push(callRefusal("call_not_agent", "No agent is talking on this call.", false))
  const refused = await client.takeOver("call-f28fcb92b53a4fe0").then(() => null, (error: unknown) => error)
  assert.ok(refused instanceof PhoneServiceError)
  assert.equal(refused.message, "No agent is talking on this call.")
  assert.equal(isCallMovedOn(refused), false)

  // A call that stays busy past the wait says so plainly; reads are never retried.
  delays.length = 0
  sent.length = 0
  replies.push(...Array.from({ length: 4 }, () => callRefusal("call_busy", "Another action on this call is still running.", true)))
  const stillBusy = await client.setAudioRoute("call-f28fcb92b53a4fe0", true, false).then(() => null, (error: unknown) => error)
  assert.ok(stillBusy instanceof PhoneServiceError)
  assert.equal(stillBusy.message, "Another action on this call is still running.")
  assert.deepEqual(delays, [10, 20, 30])
  assert.equal(sent.length, 4)
})

test("the phone alone identifies the call agent for Answer and Place", () => {
  const handler = { kind: "agent" as const, instruction: "Ask about hours" }
  const input = { ...handler, session_id: "room", agent_id: "other" }
  assert.deepEqual(callAnswerRequest("incoming", input), { Call: { command: { op: "answer", call_id: "incoming", handler } } })
  assert.deepEqual(callPlaceRequest("+491705550101", input), { Call: { command: { op: "place", number: "+491705550101", handler } } })
  assert.throws(() => callSetPolicyRequest({ call_agent: { provider: "codex", model: " ", account_id: null } }), /model/i)
})

test("open call details decode the same snapshot and speech on status, the calls feed and Call.read", async () => {
  // CallServiceStatus.open_calls and CallResult::Call in OSS calls-1040.json.
  const call = {
    call_id: "sim-open", direction: "incoming", number: null, contact_name: null, state: { phase: "active" },
    handler: { kind: "agent", session_id: "room", agent_id: "assistant", instruction: "Ask about hours" },
    audio: { muted: false, speaker: true }, started_at_ms: 1000, answered_at_ms: 1100, ended_at_ms: null,
    audit: { instruction: "Ask about hours", voice_mode: "cascade", voice_services: [], disclosure_played: true, tools_used: [], audio_kept: false },
  }
  const lines = [{ seq: 4, at_ms: 1200, speaker: "caller", text: "Hello", final: true }]
  const status = { modem: { state: "watching", modem_id: "0" }, policy: {}, open_calls: [{ call, lines }] }
  const result = { event: "status", status }
  const client = createKernelPhoneClient("phone" as KernelId, {
    send: async <T>(request: KernelRequest) => {
      if ("Call" in request && (request.Call as { command: { op: string } }).command.op === "status") return { Call: { result } } as T
      assert.deepEqual(request, { Call: { command: { op: "read", call_id: call.call_id, after_seq: 0 } } })
      return { Call: { result: { event: "call", call, lines, next_seq: 4 } } } as T
    },
  })
  const fromStatus = await client.status()
  const fromFeed = phoneStatusResource.sanitize({ result })
  assert.deepEqual(fromFeed, fromStatus)
  assert.deepEqual(phoneStatusResource.sanitize(fromStatus), fromStatus, "the memory store retains the decoded lines")
  const { detail } = await client.readCall(call.call_id)
  assert.deepEqual(fromStatus.open_calls, [{ ...detail.call, lines }])
  assert.equal(detail.call.voice_mode, "cascade")
  assert.equal(detail.call.instruction, "Ask about hours")
  assert.deepEqual(detail.call.handler, { kind: "agent", instruction: "Ask about hours" })
  assert.equal(detail.call.speaker, true)
  assert.equal(detail.call.number, "")
  assert.deepEqual(detail.lines, lines)
  assert.equal(detail.next_seq, 4)
  assert.equal(phoneStatusOf({ ...status, open_calls: [{ call }] }), undefined)
  assert.equal(phoneStatusOf({ ...status, open_calls: [{ call, lines: [{}] }] }), undefined)
  assert.throws(() => readPhoneActionResponse({ Call: { result: { event: "call", call, lines } } }), PhoneServiceError)
})

test("row 1052 remote call audio requests, responses, feed events, and Rust OpenCall snapshots", () => {
  assert.deepEqual(callAttachAudioRequest("call-42"), { Call: { command: { op: "attach_audio", call_id: "call-42" } } })
  assert.deepEqual(callPushAudioRequest("call-42", "stream-7", 1, 16_000, "AAAA"), {
    Call: { command: { op: "push_audio", call_id: "call-42", stream_id: "stream-7", seq: 1, sample_rate_hz: 16_000, pcm_base64: "AAAA" } },
  })
  assert.deepEqual(callDetachAudioRequest("call-42", "stream-7", true), {
    Call: { command: { op: "detach_audio", call_id: "call-42", stream_id: "stream-7", hand_to_phone: true } },
  })

  assert.deepEqual(callAudioOwnerOf({ kind: "phone" }), { kind: "phone" })
  assert.deepEqual(callAudioOwnerOf({ kind: "agent" }), { kind: "agent" })
  assert.deepEqual(callAudioOwnerOf({ kind: "remote", stream_id: "stream-7" }), { kind: "remote", stream_id: "stream-7" })
  assert.equal(callAudioOwnerOf({ kind: "remote" }), undefined)

  const attached = readCallAudioAttachedResponse({
    Call: {
      result: {
        event: "audio_attached",
        call_id: "call-42",
        stream_id: "stream-7",
        sample_rate_hz: 16_000,
        channels: 1,
      },
    },
  })
  assert.deepEqual(attached, { call_id: "call-42", stream_id: "stream-7", sample_rate_hz: 16_000, channels: 1 })
  assert.equal(readCallAudioAcceptedResponse({ Call: { result: { event: "audio_accepted", seq: 12 } } }), true)

  // Exact wire bodies from OSS `kernel_call_audio_feed.rs`: `ready` has IDs; `frame` and `ended` do NOT carry call_id/stream_id in body.
  assert.deepEqual(
    remoteCallAudioFeedEventOf({ kind: "ready", call_id: "call-42", stream_id: "stream-7", sample_rate_hz: 16_000, channels: 1 }),
    { kind: "ready", call_id: "call-42", stream_id: "stream-7", sample_rate_hz: 16_000, channels: 1 },
  )
  assert.deepEqual(
    remoteCallAudioFeedEventOf({ kind: "frame", seq: 3, sample_rate_hz: 16_000, channels: 1, pcm_base64: "AQID" }),
    { kind: "frame", seq: 3, sample_rate_hz: 16_000, channels: 1, pcm_base64: "AQID" },
  )
  assert.deepEqual(
    remoteCallAudioFeedEventOf({ kind: "ended", reason: "handed_to_phone" }),
    { kind: "ended", reason: "handed_to_phone" },
  )

  const parsedRustFeed = phoneStatusOf({
    result: {
      status: {
        modem: { state: "watching", modem_id: "0", model: "OnePlus 6" },
        open_calls: [
          {
            call: {
              call_id: "call-42",
              direction: "incoming",
              number: "+491701234567",
              contact_name: "Anna",
              state: { phase: "active" },
              handler: "person",
              audio: { muted: false, speaker: false },
              audio_owner: { kind: "remote", stream_id: "stream-7" },
              started_at_ms: 1000,
              answered_at_ms: 1500,
              ended_at_ms: null,
            },
            lines: [],
          },
        ],
      },
    },
  })
  assert.equal(parsedRustFeed?.open_calls.length, 1)
  assert.equal(parsedRustFeed?.open_calls[0]?.direction, "inbound")
  assert.deepEqual(parsedRustFeed?.open_calls[0]?.audio_owner, { kind: "remote", stream_id: "stream-7" })

  assert.equal(
    kernelSupportsRemoteCallAudio({ connectivity: { state: "connected", protocol: remoteCallAudioMinimumProtocolVersion } }),
    true,
  )
  assert.equal(
    kernelSupportsRemoteCallAudio({ connectivity: { state: "connected", protocol: remoteCallAudioMinimumProtocolVersion - 1 } }),
    false,
  )
})

test("row 1241: phoneHistoryResource keeps kernel newest-first order when new calls arrive on live updates", async () => {
  const older: CallSnapshot[] = Array.from({ length: 49 }, (_, i) => ({
    call_id: `old-${i + 1}`,
    direction: "inbound",
    number: "+491705550101",
    state: "ended",
    handler: { kind: "person" },
    voice_mode: "none",
    muted: false,
    speaker: false,
    started_at_ms: 1_700_000_000_000 - i * 60_000,
    ended_at_ms: 1_700_000_030_000 - i * 60_000,
    missed: i === 10,
  }))
  const newestMissed: CallSnapshot = {
    call_id: "new-missed-1",
    direction: "inbound",
    number: "+491705550999",
    state: "ended",
    handler: { kind: "none" },
    voice_mode: "none",
    muted: false,
    speaker: false,
    started_at_ms: 1_700_001_000_000,
    ended_at_ms: 1_700_001_020_000,
    missed: true,
  }
  await phoneHistoryResource.windowDecoder.load()
  const initial = phoneHistoryResource.merge(undefined, older)
  const updated = phoneHistoryResource.merge(initial, [newestMissed, ...older])
  assert.equal(updated[0]?.call_id, "new-missed-1", "new call must be at position 1 in All, not appended to the bottom")
  assert.equal(updated.filter(c => c.missed)[0]?.call_id, "new-missed-1", "new missed call must be at position 1 in Missed")
  assert.equal(updated.length, 50)
})

test("row 1281: phoneStatusOf parses versioned default_system_prompt, prompt additions, and audit system_prompt_version", () => {
  const defaultPrompt = {
    version: "call-agent-default-v1",
    prompt: "You are Chariox's phone call assistant.",
  }
  const parsed = phoneStatusOf({
    result: {
      event: "status",
      status: {
        modem: { state: "watching", modem_id: "0" },
        default_system_prompt: defaultPrompt,
        policy: {
          inbound_mode: "ask_owner",
          call_agent: {
            provider: "codex",
            model: "gpt-0-demo",
            account_id: "personal",
            system_prompt_additions: "Prefer Spanish when spoken to in Spanish.",
          },
          agent_prompt_additions: {
            "agent-1": "Always ask for an invoice number.",
          },
        },
        open_calls: [
          {
            call: {
              call_id: "call-1281",
              direction: "incoming",
              number: "+491701234567",
              state: { phase: "active" },
              handler: { kind: "agent", instruction: "Take a message" },
              audit: { voice_mode: "duplex", system_prompt_version: "call-agent-default-v1" },
              started_at_ms: 1000,
            },
            lines: [],
          },
        ],
      },
    },
  })
  assert.deepEqual(parsed?.default_system_prompt, defaultPrompt)
  assert.equal(parsed?.policy?.call_agent?.system_prompt_additions, "Prefer Spanish when spoken to in Spanish.")
  assert.deepEqual(parsed?.policy?.agent_prompt_additions, { "agent-1": "Always ask for an invoice number." })
  assert.equal(parsed?.open_calls[0]?.system_prompt_version, "call-agent-default-v1")

  // Validate additions helper matches kernel Rust bounds (4,000 Unicode scalar values, \n/\t allowed, other control chars rejected).
  assert.deepEqual(validateCallAgentPromptAdditions("   \r\n\t  "), { ok: true, value: null, chars: 0, maxChars: 4_000 })
  assert.deepEqual(validateCallAgentPromptAdditions("  Line 1\r\nLine 2\t!  "), { ok: true, value: "Line 1\nLine 2\t!", chars: 15, maxChars: 4_000 })
  assert.equal(validateCallAgentPromptAdditions("bad\u0007bell").ok, false)
  const atLimit = "😀".repeat(CALL_AGENT_PROMPT_ADDITIONS_MAX_CHARS)
  assert.equal(validateCallAgentPromptAdditions(atLimit).ok, true)
  const overLimit = "a".repeat(CALL_AGENT_PROMPT_ADDITIONS_MAX_CHARS + 1)
  assert.equal(validateCallAgentPromptAdditions(overLimit).ok, false)
})

test("row 1425: callHandToAgentRequest and KernelPhoneClient.handToAgent encode hand_to_agent and decode CallSnapshot", async () => {
  assert.deepEqual(callHandToAgentRequest("call-42"), {
    Call: { command: { op: "hand_to_agent", call_id: "call-42" } },
  })
  assert.deepEqual(callHandToAgentRequest("call-42", "  Take a message. "), {
    Call: { command: { op: "hand_to_agent", call_id: "call-42", instruction: "Take a message." } },
  })
  const sent: KernelRequest[] = []
  const client = createKernelPhoneClient("k1" as KernelId, {
    send: async <T,>(request: KernelRequest): Promise<T> => {
      sent.push(request)
      return {
        Call: {
          result: {
            event: "call",
            call: {
              call_id: "call-42",
              direction: "incoming",
              number: "+491705550101",
              state: { phase: "active" },
              handler: { kind: "agent", instruction: "Take a message." },
              audio: { muted: false, speaker: false },
              audio_owner: { kind: "agent" },
              voice_mode: "duplex",
              started_at_ms: 1_700_000_000_000,
              answered_at_ms: 1_700_000_002_000,
              ended_at_ms: null,
            },
            lines: [],
            next_seq: 0,
          },
        },
      } as T
    },
  })
  const outcome = await client.handToAgent("call-42")
  assert.deepEqual(sent[0], { Call: { command: { op: "hand_to_agent", call_id: "call-42" } } })
  assert.equal(outcome.detail.call.handler.kind, "agent")
  assert.equal(outcome.detail.call.audio_owner?.kind, "agent")

  assert.equal(
    kernelSupportsHandToAgent({ connectivity: { state: "connected", protocol: handToAgentMinimumProtocolVersion } }),
    true,
  )
  assert.equal(
    kernelSupportsHandToAgent({ connectivity: { state: "connected", protocol: handToAgentMinimumProtocolVersion - 1 } }),
    false,
  )

  // Older kernel (< 1042) refuses cleanly with an update-needed notice without sending an unsupported wire command.
  const sentOlder: KernelRequest[] = []
  const olderClient = createKernelPhoneClient("k-old" as KernelId, {
    status: () => ({ state: "ready", protocol: handToAgentMinimumProtocolVersion - 1 }),
    send: async <T,>(request: KernelRequest): Promise<T> => {
      sentOlder.push(request)
      return {} as T
    },
  })
  await assert.rejects(
    () => olderClient.handToAgent("call-42"),
    (error: unknown) =>
      error instanceof PhoneServiceError
      && error.code === "protocol_update_required"
      && error.message === handToAgentUpdateNeededMessage,
  )
  assert.equal(sentOlder.length, 0, "must not send hand_to_agent to a kernel reporting protocol < 1042")

  // Fallback when link omits protocol and an older kernel rejects unknown variant `hand_to_agent`.
  const unknownVariantClient = createKernelPhoneClient("k-old-wire" as KernelId, {
    send: async () => {
      throw Object.assign(new Error("unknown variant `hand_to_agent`"), { code: "invalid_request" })
    },
  })
  await assert.rejects(
    () => unknownVariantClient.handToAgent("call-42"),
    (error: unknown) =>
      error instanceof PhoneServiceError
      && error.code === "protocol_update_required"
      && error.message === handToAgentUpdateNeededMessage,
  )
})

test("row 1802: a machine that never answers a hand-over does not keep the person waiting", { timeout: 5_000 }, async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const client = createKernelPhoneClient("k-silent" as KernelId, { send: () => new Promise<never>(() => {}) })
  const handing = client.handToAgent("call-42")
  const refused = assert.rejects(handing, (error: unknown) =>
    error instanceof PhoneServiceError && error.message === "Your agent could not start. You are still on the call.")
  await Promise.resolve()
  t.mock.timers.tick(11_000)
  assert.equal(await Promise.race([handing.catch(() => "refused"), Promise.resolve("waits")]), "waits", "a slow machine still answers")
  t.mock.timers.tick(1_000)
  await refused
})

test("Row 1364: phoneStatusOf preserves CallAudit.voice_fallback from wire and memory-store re-sanitization", () => {
  const reason = "This call used Standard. Your OpenAI account has no API credit."
  const wire = phoneStatusOf({
    result: {
      event: "status",
      status: {
        modem: { state: "ready" },
        open_calls: [{
          call: {
            call_id: "c-fallback",
            direction: "incoming",
            number: "+15550101",
            state: "active",
            handler: { kind: "agent", instruction: "Take a message" },
            started_at_ms: 1_000,
            audit: {
              voice_mode: "cascade",
              voice_fallback: `  ${reason}  `,
            },
          },
          lines: [],
        }],
      },
    },
  })
  assert.ok(wire)
  assert.equal(wire.open_calls[0]?.voice_fallback, reason, "wire audit.voice_fallback is parsed and trimmed")

  // Re-sanitizing an already-decoded snapshot in memory must preserve voice_fallback too.
  const resanitized = phoneStatusOf(wire)
  assert.ok(resanitized)
  assert.equal(resanitized.open_calls[0]?.voice_fallback, reason, "decoded CallSnapshot keeps voice_fallback on re-sanitize")

  const withoutFallback = phoneStatusOf({
    result: {
      event: "status",
      status: {
        modem: { state: "ready" },
        open_calls: [{
          call: {
            call_id: "c-live",
            direction: "incoming",
            number: "+15550102",
            state: "active",
            handler: { kind: "agent", instruction: "Answer" },
            started_at_ms: 2_000,
            audit: { voice_mode: "duplex", voice_fallback: "   " },
          },
          lines: [],
        }],
      },
    },
  })
  assert.ok(withoutFallback)
  assert.equal(withoutFallback.open_calls[0]?.voice_fallback, undefined, "blank voice_fallback is omitted")
})

test("row 1802: deleting a call asks the phone once, and an older phone is named as the reason", async () => {
  const sent: unknown[] = []
  let reply: () => unknown = () => ({ Call: { result: { event: "deleted", call_id: "c-1" } } })
  let protocol = deleteCallMinimumProtocolVersion
  const client = createKernelPhoneClient("k" as KernelId, {
    send: async <T,>(request: KernelRequest): Promise<T> => { sent.push(request); return reply() as T },
    status: () => ({ state: "ready", protocol }) as KernelLinkStatus,
  })
  await client.deleteCall("c-1")
  assert.deepEqual(sent, [{ Call: { command: { op: "delete", call_id: "c-1" } } }])

  const updateNeeded = (error: unknown) =>
    error instanceof PhoneServiceError && error.code === "protocol_update_required" && error.message === deleteCallUpdateNeededMessage
  reply = () => { throw callRefusal("call_unsupported_operation", "This phone does not support that call action.", false) }
  await assert.rejects(client.deleteCall("c-1"), updateNeeded)
  protocol = deleteCallMinimumProtocolVersion - 1
  await assert.rejects(client.deleteCall("c-1"), updateNeeded)
  assert.equal(sent.length, 2, "an older phone is not asked")

  protocol = deleteCallMinimumProtocolVersion
  reply = () => { throw callRefusal("call_still_open", "This call is not over yet. Hang up, then delete it.", false) }
  await assert.rejects(client.deleteCall("c-1"), (error: unknown) =>
    error instanceof PhoneServiceError && error.code === "call_still_open" && /not over yet/.test(error.message))
})

test("row 1802: a call whose text is locked says why, also with a reason of a later phone", () => {
  const call = (text_locked?: unknown) => ({
    call_id: "c-1", direction: "incoming", number: "+12025550123", contact_name: null, state: { phase: "ended", reason: "remote_ended" },
    handler: { kind: "person" }, audio: { muted: false, speaker: false }, started_at_ms: 1, answered_at_ms: 2, ended_at_ms: 3,
    audit: { voice_mode: "none" }, ...(text_locked === undefined ? {} : { text_locked }),
  })
  const read = (text_locked?: unknown, texts_locked?: unknown) => {
    const status = phoneStatusOf({
      modem: { state: "watching" }, open_calls: [{ call: call(text_locked), lines: [] }],
      ...(texts_locked === undefined ? {} : { texts_locked }),
    })
    assert.ok(status)
    return status
  }
  assert.equal(read().open_calls[0]!.text_locked, undefined)
  assert.equal(read().texts_locked, undefined)
  assert.equal(read("vault").open_calls[0]!.text_locked, "vault")
  assert.equal(read("other_vault").open_calls[0]!.text_locked, "other_vault")
  assert.equal(read("later_reason").open_calls[0]!.text_locked, "vault")
  assert.equal(read("vault", true).texts_locked, true)
})
