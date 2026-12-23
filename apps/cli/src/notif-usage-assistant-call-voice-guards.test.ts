import assert from "node:assert/strict"
import test from "node:test"
import { CommandFailure, parseArguments } from "./agent-command-table.js"
import { runAssistantVerb } from "./assistant-command.js"
import { callCommandOf, parseCallArguments, runCall } from "./call-command.js"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"
import { runNotificationSubscriptionCommand } from "./notification-subscription-command.js"
import { runUsageRequest } from "./usage-command.js"
import { parseVoiceArguments, runVoice, voiceCommandOf } from "./voice-command.js"

test("notification subscriptions command rejects malformed envelopes and blank connection flags", async () => {
  const kernel = await startFakeKernel((socket, frame) => {
    replyWith(socket, frame, { response: { NotificationSubscriptions: { subscriptions: "not-an-array" } } })
  })
  const originalExit = process.exitCode
  const originalWrite = process.stderr.write.bind(process.stderr)
  const errors: string[] = []
  process.stderr.write = ((chunk: string | Uint8Array) => {
    errors.push(typeof chunk === "string" ? chunk : Buffer.from(chunk).toString("utf8"))
    return true
  }) as typeof process.stderr.write
  try {
    process.exitCode = undefined
    assert.equal(await runNotificationSubscriptionCommand(["notifications", "list", "--socket", kernel.path]), true)
    assert.equal(process.exitCode, 1)
    assert.match(errors.at(-1) ?? "", /unexpected notification subscriptions response/i)

    process.exitCode = undefined
    assert.equal(await runNotificationSubscriptionCommand(["notifications", "list", "--kernel", "   "]), true)
    assert.equal(process.exitCode, 2)
    assert.match(errors.at(-1) ?? "", /--kernel must not be empty/)
  } finally {
    process.exitCode = originalExit
    process.stderr.write = originalWrite
    await kernel.close()
  }
})

test("usage command rejects blank targets and malformed or prototype-inherited responses", async () => {
  const neverSend = async () => { throw new Error("should not send") }
  await assert.rejects(
    runUsageRequest(parseArguments("usage", ["--agent", "   "]), neverSend),
    (error: CommandFailure) => error.code === "usage" && /--agent must not be empty/.test(error.message),
  )
  await assert.rejects(
    runUsageRequest(parseArguments("usage", ["   "]), neverSend),
    (error: CommandFailure) => error.code === "usage" && /agent target must not be empty/.test(error.message),
  )
  await assert.rejects(
    runUsageRequest(parseArguments("usage", ["worker-1", "--session", "  "]), neverSend),
    (error: CommandFailure) => error.code === "usage" && /--session must not be empty/.test(error.message),
  )

  const inheritedAccounts = Object.create({ ProviderUsageSnapshot: { accounts: [] } })
  await assert.rejects(
    runUsageRequest(parseArguments("usage", []), async () => inheritedAccounts),
    (error: CommandFailure) => error.code === "kernel_error",
  )
  await assert.rejects(
    runUsageRequest(parseArguments("usage", ["worker-1"]), async () => ({ AgentSettings: { agent: { id: "  ", session_id: "r1" } } })),
    (error: CommandFailure) => error.code === "kernel_error",
  )
  await assert.rejects(
    runUsageRequest(parseArguments("usage", ["worker-1"]), async body => {
      if ("GetAgentSettings" in body) return { AgentSettings: { agent: { id: "a1", session_id: "r1" } } }
      return { AgentUsageSnapshot: { snapshot: null } }
    }),
    (error: CommandFailure) => error.code === "kernel_error",
  )
})

test("assistant command rejects blank identifiers and prototype-inherited or malformed payloads", async () => {
  const neverSend = async () => { throw new Error("should not send") }
  await assert.rejects(
    runAssistantVerb("default", parseArguments("assistant default", ["   "]), [], neverSend),
    (error: CommandFailure) => error.code === "usage",
  )
  await assert.rejects(
    runAssistantVerb("rename", parseArguments("assistant rename", ["asst-1", "   "]), [], neverSend),
    (error: CommandFailure) => error.code === "usage",
  )
  await assert.rejects(
    runAssistantVerb("delete", parseArguments("assistant delete", ["  "]), [], neverSend),
    (error: CommandFailure) => error.code === "usage",
  )
  await assert.rejects(
    runAssistantVerb("prompt", parseArguments("assistant prompt", ["   "]), ["hello"], neverSend),
    (error: CommandFailure) => error.code === "usage",
  )

  const inherited = Object.create({ Assistants: { result: { kind: "listed", assistants: [] } } })
  await assert.rejects(
    runAssistantVerb("list", parseArguments("assistant list", []), [], async () => inherited),
    (error: CommandFailure) => error.code === "kernel_error",
  )
  await assert.rejects(
    runAssistantVerb("list", parseArguments("assistant list", []), [], async () => ({ Assistants: { result: { kind: "listed", assistants: "bad" } } })),
    (error: CommandFailure) => error.code === "kernel_error",
  )
  await assert.rejects(
    runAssistantVerb("prompt", parseArguments("assistant prompt", []), ["hi"], async () => ({
      Assistants: { result: { kind: "listed", assistants: [{ assistant_id: "a1", is_default: true, thread: { session_id: "", agent_id: "ag1" } }] } },
    })),
    (error: CommandFailure) => error.code === "kernel_error" && /valid thread/.test(error.message),
  )
})

test("call command rejects non-decimal integers, blank ids/flags, and malformed envelopes", async () => {
  for (const argv of [
    ["history", "--limit", "0x10"],
    ["history", "--limit", "1e2"],
    ["history", "--before", " 100 "],
    ["answer", "   "],
    ["place", "   "],
    ["status", "--kernel", "   "],
    ["status", "--socket", ""],
  ]) {
    assert.throws(() => callCommandOf(parseCallArguments(argv)), CommandFailure, argv.join(" "))
  }

  const neverSend = async () => { throw new Error("should not send") }
  for (const argv of [
    ["agent", "none", ""],
    ["agent", "   ", "gpt-5"],
    ["agent", "claude", "   "],
    ["agent", "claude", "sonnet", "   "],
    ["agent", "none", "--muted"],
  ]) {
    await assert.rejects(runCall(parseCallArguments(argv), neverSend), CommandFailure, argv.join(" "))
  }

  const inheritedCall = Object.create({ Call: { result: { ok: true } } })
  await assert.rejects(
    runCall(parseCallArguments(["status"]), async () => inheritedCall),
    (error: CommandFailure) => error.code === "kernel_error",
  )
  await assert.rejects(
    runCall(parseCallArguments(["agent", "none"]), async () => ({ Call: { result: { event: "status", status: {} } } })),
    (error: CommandFailure) => error.code === "kernel_error" && /status policy/.test(error.message),
  )
})

test("voice command rejects blank ids/flags and malformed or prototype-inherited responses", async () => {
  for (const argv of [
    ["end", "   "],
    ["speaker", "   ", "on"],
    ["conversations", "--kernel", "   "],
    ["conversations", "--socket", ""],
  ]) {
    assert.throws(() => voiceCommandOf(parseVoiceArguments(argv)), CommandFailure, argv.join(" "))
  }

  const inheritedVoice = Object.create({ VoiceConversation: { result: { event: "list" } } })
  await assert.rejects(
    runVoice(parseVoiceArguments(["conversations"]), async () => inheritedVoice),
    (error: CommandFailure) => error.code === "kernel_error",
  )
  await assert.rejects(
    runVoice(parseVoiceArguments(["conversations"]), async () => ({ VoiceConversation: {} })),
    (error: CommandFailure) => error.code === "kernel_error",
  )
})
