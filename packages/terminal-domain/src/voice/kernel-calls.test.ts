// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId, KernelLink, KernelRequest } from "../platform/kernel-link.js"
import {
  CallServiceError,
  DEFAULT_CALL_POLICY,
  callsPort,
  kernelCallsFor,
  normalizeE164,
  startKernelCalls,
  validateCallPolicy,
  validateQuietHours,
  type CallPolicy,
} from "./kernel-calls.js"

const kernel = "kernel-phone" as KernelId

function callsLink(answer: (command: Record<string, unknown>, request: KernelRequest) => unknown): {
  link: KernelLink
  commands: Record<string, unknown>[]
  requests: KernelRequest[]
  closed: () => boolean
} {
  const commands: Record<string, unknown>[] = []
  const requests: KernelRequest[] = []
  let closed = false
  const link: KernelLink = {
    kernelId: kernel,
    async send<T>(request: KernelRequest) {
      requests.push(request)
      const command = (request.Call as { command: Record<string, unknown> } | undefined)?.command ?? {}
      if ("Call" in request) commands.push(command)
      return answer(command, request) as T
    },
    onEvent: () => () => {},
    async watchRoomList() {},
    async watchResources() { return [] },
    async watchSession() {},
    async unwatchSession() {},
    status: () => ({ state: "ready", protocol: 1040 }),
    onStatus: () => () => {},
    async close() { closed = true },
  }
  return { link, commands, requests, closed: () => closed }
}

const testNumber = (suffix: number) => "+" + "9".repeat(7) + suffix

const wirePolicy = {
  inbound_mode: "auto_answer_allowed",
  allowed_numbers: [testNumber(1)],
  blocked_numbers: [testNumber(2)],
  outbound_allowed_numbers: [testNumber(3)],
  outbound_requires_confirmation: true,
  max_call_duration_secs: 600,
  quiet_hours: { start_minute: 1320, end_minute: 420 },
  default_country_code: "+44",
  call_agent: { provider: "configured", model: "selected", account_id: "chosen" },
}

const statusReply = (overrides: Record<string, unknown> = {}) => ({
  Call: { result: { event: "status", status: {
    modem: { state: "watching", modem_id: "0", model: "EG25-G" },
    policy: wirePolicy,
    open_calls: [{ call: { call_id: "active", number: null, direction: "incoming", state: { phase: "active" } }, lines: [] }],
    ...overrides,
  } } },
})

test("DEFAULT_CALL_POLICY starts fail-safe", () => {
  assert.deepEqual(DEFAULT_CALL_POLICY, {
    inbound_rule: "reject_all",
    allowlist: [],
    blocklist: [],
    outbound_allowed_numbers: [],
    quiet_hours: null,
    outbound_requires_confirmation: true,
    max_call_duration_secs: 600,
  })
})

test("normalizeE164 strips formatting and enforces E.164 rules", () => {
  assert.deepEqual(normalizeE164("+1 (415) 555-2671"), { ok: true, value: "+14155552671" })
  assert.deepEqual(normalizeE164("+1234567"), { ok: true, value: "+1234567" })
  assert.deepEqual(normalizeE164("+123456789012345"), { ok: true, value: "+123456789012345" })

  for (const invalid of ["", "   ", "14155552671", "+123456", "+1234567890123456", "+1415-abc-1234", "+1415\n5552671", "++14155552671"]) {
    const result = normalizeE164(invalid)
    assert.equal(result.ok, false, `expected "${invalid}" to be rejected`)
  }
})

test("validateQuietHours supports midnight wrap-around and rejects equal or out-of-range times", () => {
  assert.deepEqual(
    validateQuietHours({ start_hour: 22, start_minute: 0, end_hour: 7, end_minute: 30 }),
    { ok: true, value: { start_hour: 22, start_minute: 0, end_hour: 7, end_minute: 30 } },
  )
  assert.equal(validateQuietHours({ start_hour: 22, start_minute: 0, end_hour: 22, end_minute: 0 }).ok, false)
  assert.equal(validateQuietHours({ start_hour: 24, start_minute: 0, end_hour: 7, end_minute: 0 }).ok, false)
  assert.equal(validateQuietHours({ start_hour: 22, start_minute: 60, end_hour: 7, end_minute: 0 }).ok, false)
  assert.equal(validateQuietHours({ start_hour: -1, start_minute: 0, end_hour: 7, end_minute: 0 }).ok, false)
})

test("validateCallPolicy normalizes lists and checks duration bounds 30..3600", () => {
  const valid = validateCallPolicy({
    inbound_rule: "allowlist_auto_answer",
    allowlist: ["+1 (415) 555-2671", "+44 7700 900123", "+14155552671"],
    blocklist: ["+1-415-555-0199"],
    quiet_hours: { start_hour: 23, start_minute: 0, end_hour: 6, end_minute: 0 },
    outbound_requires_confirmation: false,
    max_call_duration_secs: 1800,
  })
  assert.equal(valid.ok, true)
  if (valid.ok) {
    assert.deepEqual(valid.value.allowlist, ["+14155552671", "+447700900123"])
    assert.deepEqual(valid.value.blocklist, ["+14155550199"])
  }

  assert.equal(validateCallPolicy({ ...DEFAULT_CALL_POLICY, max_call_duration_secs: 29 }).ok, false)
  assert.equal(validateCallPolicy({ ...DEFAULT_CALL_POLICY, max_call_duration_secs: 3601 }).ok, false)
  assert.equal(validateCallPolicy({ ...DEFAULT_CALL_POLICY, max_call_duration_secs: 90.5 }).ok, false)
  assert.equal(validateCallPolicy({ ...DEFAULT_CALL_POLICY, allowlist: ["4155552671"] }).ok, false)
  assert.equal(validateCallPolicy({ ...DEFAULT_CALL_POLICY, blocklist: ["+123"] }).ok, false)
})

test("Phone settings read the modem and open calls and preserve the agent and country on save", async () => {
  const { link, commands } = callsLink(command => command.op === "hangup"
    ? { Call: { result: { event: "call", call: { call_id: "active" } } } }
    : statusReply(command.op === "set_policy" ? { policy: command.policy, open_calls: [] } : {}))
  const calls = startKernelCalls(() => link)
  const status = await calls.status(kernel)
  assert.deepEqual(status.modems, [{ modem_id: "0", model: "EG25-G" }])
  assert.deepEqual(status.active_calls, [{ call_id: "active", number: null, direction: "incoming", state: "active" }])
  assert.deepEqual(status.policy.quiet_hours, { start_hour: 22, start_minute: 0, end_hour: 7, end_minute: 0 })
  assert.equal(status.policy.inbound_rule, "allowlist_auto_answer")
  const saved = await calls.setPolicy(kernel, { ...status.policy, max_call_duration_secs: 1200 })
  assert.deepEqual(saved.active_calls, status.active_calls)
  assert.equal(saved.policy.max_call_duration_secs, 1200)
  for (const policy of [status.policy, saved.policy]) {
    assert.deepEqual(policy.allowlist, wirePolicy.allowed_numbers)
    assert.deepEqual(policy.blocklist, wirePolicy.blocked_numbers)
    assert.deepEqual(policy.outbound_allowed_numbers, wirePolicy.outbound_allowed_numbers)
  }
  await calls.hangupCall(kernel, "active")
  assert.deepEqual(commands, [
    { op: "status" },
    { op: "set_policy", policy: { ...wirePolicy, max_call_duration_secs: 1200 } },
    { op: "status" },
    { op: "hangup", call_id: "active" },
  ])
})

test("duration edits retain the call agent even on the default account", async () => {
  const agent = { provider: "configured", model: "selected" }
  for (const call_agent of [agent, { ...agent, account_id: null }, { ...agent, account_id: "chosen" }]) {
    let policy: unknown = { ...wirePolicy, call_agent }
    const { link, commands } = callsLink(command => {
      if (command.op === "set_policy") policy = command.policy
      return statusReply({ policy })
    })
    const calls = startKernelCalls(() => link)
    const status = await calls.status(kernel)
    const saved = await calls.setPolicy(kernel, { ...status.policy, max_call_duration_secs: 900 })
    assert.deepEqual(commands[1], { op: "set_policy", policy: { ...wirePolicy, call_agent, max_call_duration_secs: 900 } })
    assert.deepEqual(saved.policy.call_agent, call_agent)
    assert.deepEqual((await calls.status(kernel)).policy, saved.policy)
    await calls.close()
  }
})

test("an invalid call agent stops the edit before a policy can be overwritten", async () => {
  for (const bad of [{ model: 1 }, { account_id: 2 }]) {
    const policy = { ...wirePolicy, call_agent: { ...wirePolicy.call_agent, ...bad } }
    const { link, commands } = callsLink(() => statusReply({ policy }))
    const calls = startKernelCalls(() => link)
    await assert.rejects(calls.status(kernel), /incomplete phone settings/)
    assert.deepEqual(commands, [{ op: "status" }])
    await calls.close()
  }
})

test("a missing modem is distinct from an incomplete or unavailable policy", async () => {
  const desktop = callsPort(async () => statusReply({ modem: { state: "no_modem" }, open_calls: [] }))
  assert.deepEqual((await desktop.status()).modems, [])
  for (const policy of [null, {}, { ...wirePolicy, call_agent: {} }, { ...wirePolicy, blocked_numbers: null }]) {
    await assert.rejects(callsPort(async () => statusReply({ policy })).status(), /incomplete phone settings/)
  }
  await assert.rejects(callsPort(async () => { throw new Error("unreachable") }).status(), /unreachable/)
  await assert.rejects(desktop.setPolicy({ ...DEFAULT_CALL_POLICY, max_call_duration_secs: 1 }), /duration/)
  await assert.rejects(desktop.hangupCall("active"), /did not confirm/)
})

test("Phone rules keep quiet-hour minutes, Ask me and formatted numbers exact on the kernel wire", async () => {
  const policy = { ...wirePolicy, inbound_mode: "ask_owner", quiet_hours: { start_minute: 22 * 60 + 15, end_minute: 7 * 60 + 30 } }
  const { link, commands } = callsLink(command => statusReply({ policy: command.op === "set_policy" ? command.policy : policy }))
  const calls = startKernelCalls(() => link)
  const status = await calls.status(kernel)
  assert.equal(status.policy.inbound_rule, "ask_owner")
  assert.deepEqual(status.policy.quiet_hours, { start_hour: 22, start_minute: 15, end_hour: 7, end_minute: 30 })
  await calls.setPolicy(kernel, { ...status.policy, allowlist: ["+1 (415) 555-2671"], outbound_allowed_numbers: ["+44 7700 900123"] })
  assert.deepEqual(commands[1], {
    op: "set_policy",
    policy: { ...policy, allowed_numbers: ["+14155552671"], outbound_allowed_numbers: ["+447700900123"] },
  })
  assert.equal(validateCallPolicy({ ...DEFAULT_CALL_POLICY, inbound_rule: "auto_answer_all" as never }).ok, false)
})

test("kernel call failures keep their reason", async () => {
  const cases = [
    ["kernel error (code=calls_invalid_number retryable=false)", "invalidNumber"],
    ["kernel error (code=calls_policy_invalid retryable=false)", "invalidPolicy"],
    ["kernel error (code=calls_policy_denied retryable=false)", "policyDenied"],
    ["kernel error (code=calls_no_modem retryable=false)", "noModem"],
    ["kernel error (code=calls_not_found retryable=false)", "notFound"],
    ["kernel error (code=calls_invalid_state retryable=false)", "invalidState"],
    ["kernel error (code=calls_bridge_failed retryable=true)", "callFailed"],
    ["unknown variant `Call`, expected one of ...", "kernelOutdated"],
    ["request timed out", "kernelUnreachable"],
  ] as const
  for (const [message, expected] of cases) {
    await assert.rejects(
      callsPort(async () => { throw new Error(message) }).status(),
      error => error instanceof CallServiceError && error.failure === expected,
    )
  }
  await assert.rejects(
    callsPort(async () => ({ RoomListSnapshot: { snapshot: {} } })).status(),
    error => error instanceof CallServiceError && error.failure === "kernelOutdated",
  )
})

test("closing KernelCalls closes links and kernelCallsFor caches per navigator", async () => {
  const { link, closed } = callsLink(() => statusReply())
  const calls = startKernelCalls(() => link)
  await calls.status(kernel)
  await calls.close()
  assert.equal(closed(), true)
  await assert.rejects(calls.status(kernel), error => error instanceof CallServiceError && error.failure === "kernelUnreachable")

  const source = { openViewLink: () => link }
  assert.equal(kernelCallsFor(source), kernelCallsFor(source))
})

test("Voice keeps the default account and explicit duplex choice when saving duration", async () => {
  const agent = { ...wirePolicy.call_agent, account_id: null }
  const policy = { ...wirePolicy, call_agent: agent }
  const { link, commands } = callsLink(() => statusReply({ policy }))
  const calls = startKernelCalls(() => link)
  const current = await calls.status(kernel)
  await calls.setPolicy(kernel, { ...current.policy, max_call_duration_secs: 1200 })
  assert.deepEqual(commands[1], { op: "set_policy", policy: { ...policy, max_call_duration_secs: 1200 } })
})

test("row 1281: Voice preserves call_agent.system_prompt_additions and agent_prompt_additions when saving duration", async () => {
  const agent = { ...wirePolicy.call_agent, system_prompt_additions: "Speak calmly." }
  const policy = { ...wirePolicy, call_agent: agent, agent_prompt_additions: { "agent-2": "Ask for order ID." } }
  const { link, commands } = callsLink(() => statusReply({ policy }))
  const calls = startKernelCalls(() => link)
  const current = await calls.status(kernel)
  assert.equal(current.policy.call_agent?.system_prompt_additions, "Speak calmly.")
  assert.deepEqual(current.policy.agent_prompt_additions, { "agent-2": "Ask for order ID." })
  await calls.setPolicy(kernel, { ...current.policy, max_call_duration_secs: 900 })
  assert.deepEqual(commands[1], { op: "set_policy", policy: { ...policy, max_call_duration_secs: 900 } })
})
