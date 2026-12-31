// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { AssistantView } from "@chariox/kernel-client/kernel-types"
import { CommandFailure, parseArguments } from "./agent-command-table.js"
import { runAssistantCommand, runAssistantVerb, type AssistantVerb } from "./assistant-command.js"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"

function assistant(id: string, isDefault: boolean): AssistantView {
  return {
    assistant_id: id, name: "Assistant", provider: "claude", model: null, account_profile: null, effort: null,
    is_default: isDefault, default_since_ms: isDefault ? 1 : null, thread: { session_id: `room-${id}`, agent_id: `agent-${id}` },
    machine_alias: "studio", activity: "idle", created_at_ms: 1,
  }
}

/** A machine that answers `Assistants` with `listed` and records every request. */
function machine(assistants: readonly AssistantView[]) {
  const sent: Record<string, unknown>[] = []
  const send = async (body: Record<string, unknown>) => {
    sent.push(body)
    const action = (body.Assistants as { action?: string } | undefined)?.action
    if (action === "list") return { Assistants: { result: { kind: "listed", assistants } } }
    if (action === "create") return { Assistants: { result: { kind: "created", assistant: { ...assistant("assistant-new", true), name: "Helper" } } } }
    if (action === "clear_default") {
      const targetId = String((body.Assistants as { assistant_id?: string }).assistant_id ?? "")
      const found = assistants.find(entry => entry.assistant_id === targetId) ?? assistant(targetId, false)
      return { Assistants: { result: { kind: "updated", assistant: { ...found, is_default: false, default_since_ms: null } } } }
    }
    if ("AttachToSession" in body) return { SessionAttached: { attachment: { id: "attachment-1" } } }
    if ("SubmitPrompt" in body) return { PromptSubmitted: { session_id: "room-assistant-b", outcome: { Started: {} } } }
    if ("DetachFromSession" in body) return { SessionDetached: {} }
    throw new Error(`unexpected request ${JSON.stringify(body)}`)
  }
  return { sent, send }
}

function run(verb: AssistantVerb, argv: string[], send: (body: Record<string, unknown>) => Promise<unknown>, prompt: string[] = []) {
  return runAssistantVerb(verb, parseArguments(`assistant ${verb}`, argv), prompt, send)
}

test("assistant list prints the machine's assistants", async () => {
  const { sent, send } = machine([assistant("assistant-a", true)])
  assert.deepEqual(await run("list", [], send), { assistants: [assistant("assistant-a", true)] })
  assert.deepEqual(sent, [{ Assistants: { action: "list" } }])
})

test("assistant new --default sends the composer's choices and prints the created assistant", async () => {
  const { sent, send } = machine([])
  const created = await run("new", ["--provider", "codex", "--model", "gpt-5", "--account", "work", "--name", "Helper", "--default"], send)
  assert.equal((created as AssistantView).name, "Helper")
  assert.deepEqual(sent, [{ Assistants: { action: "create", provider: "codex", model: "gpt-5", account_profile: "work", name: "Helper", make_default: true } }])
  await assert.rejects(run("new", [], send), (error: CommandFailure) => error.code === "usage" && /--provider PROVIDER/.test(error.message))
})

test("assistant prompt without an id attaches to the default's thread and submits to its agent", async () => {
  const { sent, send } = machine([assistant("assistant-a", false), assistant("assistant-b", true)])
  const result = await run("prompt", [], send, ["what", "changed?"])
  assert.deepEqual(result, { assistant_id: "assistant-b", session_id: "room-assistant-b", agent_id: "agent-assistant-b", submitted: true })
  assert.deepEqual(sent, [
    { Assistants: { action: "list" } },
    { AttachToSession: { session_id: "room-assistant-b", client_id: "chariox-cli-assistant", capability_level: "FullTerminal" } },
    { SubmitPrompt: { session_id: "room-assistant-b", attachment_id: "attachment-1", target_agent_id: "agent-assistant-b", prompt: "what changed?", attachments: [] } },
    { DetachFromSession: { attachment_id: "attachment-1" } },
  ])
})

test("assistant prompt with no default says how to make one and sends nothing else", async () => {
  const { sent, send } = machine([assistant("assistant-a", false)])
  await assert.rejects(run("prompt", [], send, ["hello"]),
    (error: CommandFailure) => error.code === "usage" && /no default assistant/.test(error.message) && /chariox assistant new .*--default/.test(error.message))
  assert.deepEqual(sent, [{ Assistants: { action: "list" } }])
})

test("row 2739: assistant default --clear clears the current default without assigning another assistant", async () => {
  const { sent, send } = machine([assistant("assistant-a", false), assistant("assistant-b", true)])
  const cleared = await run("default", ["--clear"], send) as AssistantView
  assert.equal(cleared.assistant_id, "assistant-b")
  assert.equal(cleared.is_default, false)
  assert.equal(cleared.default_since_ms, null)
  assert.deepEqual(sent, [
    { Assistants: { action: "list" } },
    { Assistants: { action: "clear_default", assistant_id: "assistant-b" } },
  ])

  const explicit = machine([assistant("assistant-a", true)])
  await run("default", ["--clear", "assistant-a"], explicit.send)
  assert.deepEqual(explicit.sent, [{ Assistants: { action: "clear_default", assistant_id: "assistant-a" } }])

  const empty = machine([assistant("assistant-a", false)])
  await assert.rejects(
    run("default", ["--clear"], empty.send),
    (error: CommandFailure) => error.code === "usage" && /no default assistant/.test(error.message),
  )

  const v1134Send = async (body: Record<string, unknown>) => {
    const action = (body.Assistants as { action?: string } | undefined)?.action
    if (action === "clear_default") {
      return {
        Assistants: {
          result: {
            kind: "default_cleared",
            assistant: assistant("assistant-a", false),
            default_cleared_at_ms: 99_000,
          },
        },
      }
    }
    throw new Error(`unexpected request ${JSON.stringify(body)}`)
  }
  const v1134Cleared = await run("default", ["--clear", "assistant-a"], v1134Send) as {
    assistant: AssistantView
    default_cleared_at_ms: number
  }
  assert.equal(v1134Cleared.assistant.assistant_id, "assistant-a")
  assert.equal(v1134Cleared.assistant.is_default, false)
  assert.equal(v1134Cleared.default_cleared_at_ms, 99_000)
})

test("a machine older than protocol 1040 is named as incompatible", async () => {
  const send = async () => { throw new Error("invalid local request: unknown variant `Assistants`, expected one of `ListSessions`") }
  await assert.rejects(run("list", [], send),
    (error: CommandFailure) => error.code === "kernel_incompatible" && /Assistants requires kernel protocol 1040 or newer/.test(error.message))
})

test("row 2391: assistant list uses CHARIOX_DAEMON_SOCKET when CHARIOX_KERNEL_URL is unset", async t => {
  const kernel = await startFakeKernel((socket, frame) => {
    replyWith(socket, frame, { response: { Assistants: { result: { kind: "listed", assistants: [assistant("assistant-sock", true)] } } } })
  })
  const output: unknown[] = []
  const stderr: string[] = []
  const saved = {
    url: process.env.CHARIOX_KERNEL_URL,
    token: process.env.CHARIOX_AGENT_CLI_TOKEN,
    port: process.env.CHARIOX_KERNEL_PORT,
    socket: process.env.CHARIOX_DAEMON_SOCKET,
    exit: process.exitCode,
  }
  t.mock.method(console, "log", (value: unknown) => { output.push(JSON.parse(String(value))) })
  t.mock.method(process.stderr, "write", (chunk: string | Uint8Array) => { stderr.push(String(chunk)); return true })
  try {
    delete process.env.CHARIOX_KERNEL_URL
    delete process.env.CHARIOX_AGENT_CLI_TOKEN
    process.env.CHARIOX_KERNEL_PORT = "1"
    process.env.CHARIOX_DAEMON_SOCKET = kernel.path
    process.exitCode = undefined
    assert.equal(await runAssistantCommand(["assistant", "list"]), true)
    assert.deepEqual(stderr, [])
    assert.equal(process.exitCode, undefined)
    assert.deepEqual(kernel.frames.map(frame => frame.request), [{ Assistants: { action: "list" } }])
    assert.deepEqual(output, [{ assistants: [assistant("assistant-sock", true)] }])
    // Explicit --socket overrides both CHARIOX_KERNEL_URL and CHARIOX_DAEMON_SOCKET.
    process.env.CHARIOX_KERNEL_URL = "ws://127.0.0.1:1/kernel"
    process.env.CHARIOX_DAEMON_SOCKET = "/tmp/nonexistent-row2391.sock"
    assert.equal(await runAssistantCommand(["assistant", "list", "--socket", kernel.path]), true)
    assert.deepEqual(stderr, [])
    assert.equal(kernel.frames.length, 2)
  } finally {
    if (saved.url === undefined) delete process.env.CHARIOX_KERNEL_URL; else process.env.CHARIOX_KERNEL_URL = saved.url
    if (saved.token === undefined) delete process.env.CHARIOX_AGENT_CLI_TOKEN; else process.env.CHARIOX_AGENT_CLI_TOKEN = saved.token
    if (saved.port === undefined) delete process.env.CHARIOX_KERNEL_PORT; else process.env.CHARIOX_KERNEL_PORT = saved.port
    if (saved.socket === undefined) delete process.env.CHARIOX_DAEMON_SOCKET; else process.env.CHARIOX_DAEMON_SOCKET = saved.socket
    process.exitCode = saved.exit
    await kernel.close()
  }
})
