import assert from "node:assert/strict"
import test from "node:test"
import type { AssistantView } from "@chariox/kernel-client/kernel-types"
import { CommandFailure, parseArguments } from "./agent-command-table.js"
import { runAssistantVerb, type AssistantVerb } from "./assistant-command.js"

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

test("a machine older than protocol 1040 is named as incompatible", async () => {
  const send = async () => { throw new Error("invalid local request: unknown variant `Assistants`, expected one of `ListSessions`") }
  await assert.rejects(run("list", [], send),
    (error: CommandFailure) => error.code === "kernel_incompatible" && /Assistants requires kernel protocol 1040 or newer/.test(error.message))
})
