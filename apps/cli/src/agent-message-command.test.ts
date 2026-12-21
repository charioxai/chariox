import assert from "node:assert/strict"
import test from "node:test"
import { COMMANDS, CommandFailure, usageOf } from "./agent-command-table.js"
import { runAgentMessage } from "./agent-message-command.js"

function makeKernel(options: { failAgent?: string; activePromptByAgent?: Record<string, string>; sessions?: { id: string }[] } = {}) {
  const calls: Record<string, unknown>[] = []
  let seq = 0
  const send = async (body: Record<string, unknown>) => {
    calls.push(body)
    if ("ListSessions" in body) {
      return { SessionsListed: { sessions: options.sessions ?? [{ id: "room-1" }] } }
    }
    if ("ListAgents" in body) {
      return {
        AgentsListed: {
          agents: [
            { id: "agent-parent", alias: "parent" },
            { id: "agent-sibling", alias: "sibling" },
          ],
        },
      }
    }
    if ("ListDescendants" in body) {
      const req = body.ListDescendants as { agent_id: string }
      if (req.agent_id === "agent-parent") {
        return {
          AgentTree: {
            tree: {
              nodes: [
                { agent_id: "agent-child", alias: "child", room_id: "room-1" },
                { agent_id: "agent-grandchild", alias: "grandchild", room_id: "room-1" },
              ],
            },
          },
        }
      }
      return { AgentTree: { tree: { nodes: [] } } }
    }
    if ("GetSessionState" in body) {
      return {
        SessionState: {
          session: {
            id: "room-1",
            prompt_states: Object.fromEntries(
              Object.entries(options.activePromptByAgent ?? {}).map(([id, promptId]) => [
                id,
                { active_prompt: { id: promptId, status: "running" } },
              ]),
            ),
          },
        },
      }
    }
    if ("AttachToSession" in body) {
      return { SessionAttached: { attachment: { id: "att-1" } } }
    }
    if ("DetachFromSession" in body) {
      return { SessionDetached: {} }
    }
    if ("SubmitPrompt" in body) {
      const req = body.SubmitPrompt as { target_agent_id: string }
      if (req.target_agent_id === options.failAgent) {
        throw new CommandFailure("permission_denied", `cannot message ${req.target_agent_id}`)
      }
      seq += 1
      return {
        PromptSubmitted: {
          outcome: req.target_agent_id === "agent-sibling"
            ? { Queued: { prompt: { id: `prompt-${seq}` } } }
            : { Started: { prompt: { id: `prompt-${seq}` } } },
        },
      }
    }
    if ("SteerActivePrompt" in body) {
      const req = body.SteerActivePrompt as { target_agent_id: string; expected_active_prompt_id: string }
      if (req.target_agent_id === options.failAgent) {
        throw new CommandFailure("permission_denied", `cannot steer ${req.target_agent_id}`)
      }
      seq += 1
      if (options.activePromptByAgent?.[req.target_agent_id]) {
        return {
          ActivePromptSteered: {
            session_id: "room-1",
            agent_id: req.target_agent_id,
            active_prompt_id: options.activePromptByAgent[req.target_agent_id],
            steer_id: `steer-${seq}`,
            accepted_at_ms: 1000,
          },
        }
      }
      return {
        PromptSubmitted: {
          outcome: { Started: { prompt: { id: `prompt-${seq}` } } },
        },
      }
    }
    throw new Error(`unexpected request: ${JSON.stringify(body)}`)
  }
  return { calls, send }
}

test("agent message --to dedupes named targets and reports partial failure cleanly", async () => {
  const { calls, send } = makeKernel()
  const result = await runAgentMessage(
    { mode: "message", to: ["child,sibling", "@child", "nobody"], room: "room-1", message: "Fleet rule" },
    send,
  )
  assert.equal(result.status, "partial")
  assert.equal(result.recipient_count, 3)
  assert.equal(result.delivered_count, 2)
  assert.equal(result.failed_count, 1)
  assert.deepEqual(
    result.recipients.map(r => [r.agent_id ?? r.target, r.ok, r.status]),
    [
      ["agent-child", true, "started"],
      ["agent-sibling", true, "queued"],
      ["nobody", false, "refused"],
    ],
  )
  assert.equal(calls.filter(c => "SubmitPrompt" in c).length, 2)
  assert.equal(calls.filter(c => "DetachFromSession" in c).length, 1)
})

test("agent message --descendants delivers only to descendants of the named root", async () => {
  const { calls, send } = makeKernel()
  const result = await runAgentMessage(
    { mode: "message", descendantsOf: "parent", room: "room-1", message: "Update workers" },
    send,
  )
  assert.equal(result.status, "ok")
  assert.equal(result.scope, "descendants")
  assert.equal(result.delivered_count, 2)
  assert.deepEqual(
    result.recipients.map(r => r.agent_id),
    ["agent-child", "agent-grandchild"],
  )
  assert.equal(calls.filter(c => "SubmitPrompt" in c).length, 2)
})

test("agent steer --all-room sends to every agent in the Room and reports steered vs started", async () => {
  const { calls, send } = makeKernel({ activePromptByAgent: { "agent-child": "p-active" } })
  const result = await runAgentMessage(
    { mode: "steer", allRoom: true, room: "room-1", message: "Stop and sync" },
    send,
  )
  assert.equal(result.status, "ok")
  assert.equal(result.mode, "steer")
  assert.equal(result.scope, "room")
  assert.equal(result.recipient_count, 4)
  assert.equal(result.delivered_count, 4)
  const child = result.recipients.find(r => r.agent_id === "agent-child")!
  const parent = result.recipients.find(r => r.agent_id === "agent-parent")!
  assert.equal(child.status, "steered")
  assert.equal(parent.status, "started")
  assert.equal(calls.filter(c => "SteerActivePrompt" in c).length, 4)
})

test("agent message enforces recipient cap and registers in COMMANDS", async () => {
  const { send } = makeKernel()
  const tooMany = Array.from({ length: 65 }, (_, i) => `worker-${i}`)
  await assert.rejects(
    runAgentMessage({ mode: "message", to: tooMany, room: "room-1", message: "Too many" }, send),
    /at most 64/,
  )
  for (const name of ["agent message", "agent steer"]) {
    assert.ok(COMMANDS.some(c => c.name === name), `${name} must be registered`)
    assert.match(usageOf(name), /--all-room/)
    assert.match(usageOf(name), /--descendants/)
    assert.match(usageOf(name), /--to/)
  }
})

test("agent message --descendants and --all-room skip ended/archived descendants", async () => {
  const send = async (request: Record<string, unknown>) => {
    if ("ListAgents" in request) {
      return { AgentsListed: { agents: [{ id: "agent-parent", alias: "parent" }] } }
    }
    if ("ListDescendants" in request) {
      return {
        AgentTree: {
          tree: {
            nodes: [
              { agent_id: "agent-parent", alias: "parent", room_id: "room-1", state: "idle" },
              { agent_id: "agent-live", alias: "live", room_id: "room-1", state: "idle" },
              { agent_id: "agent-archived", alias: "archived", room_id: "room-1", state: "ended" },
            ],
          },
        },
      }
    }
    if ("AttachToSession" in request) return { SessionAttached: { attachment: { id: "att-1" } } }
    if ("DetachFromSession" in request) return { SessionDetached: {} }
    if ("SubmitPrompt" in request) {
      const target = (request.SubmitPrompt as { target_agent_id: string }).target_agent_id
      return { PromptSubmitted: { outcome: { Started: { prompt: { id: `p-${target}` } } } } }
    }
    throw new Error(`unexpected ${JSON.stringify(request)}`)
  }
  const desc = await runAgentMessage({ mode: "message", descendantsOf: "parent", room: "room-1", message: "Active only" }, send)
  assert.deepEqual(desc.recipients.map(r => r.agent_id), ["agent-live"])
  const all = await runAgentMessage({ mode: "message", allRoom: true, room: "room-1", message: "Active only" }, send)
  assert.deepEqual(all.recipients.map(r => r.agent_id), ["agent-parent", "agent-live"])
})

test("agent message guards non-object submit outcomes, missing list envelopes, and invalid attachment ids", async () => {
  const sendPrimitiveOutcome = async (request: Record<string, unknown>) => {
    if ("ListAgents" in request) return { AgentsListed: { agents: [{ id: "agent-1", alias: "one" }] } }
    if ("ListDescendants" in request) return {}
    if ("AttachToSession" in request) return { SessionAttached: { attachment: { id: "att-1" } } }
    if ("DetachFromSession" in request) return { SessionDetached: {} }
    if ("SubmitPrompt" in request) return { PromptSubmitted: { outcome: "Started" } }
    return {}
  }
  const res = await runAgentMessage({ mode: "message", agent: "one", room: "room-1", message: "Hi" }, sendPrimitiveOutcome)
  assert.equal(res.status, "ok")
  assert.equal(res.recipients[0]?.status, "queued")

  await assert.rejects(
    runAgentMessage({ mode: "message", allRoom: true, message: "Hi" }, async () => ({})),
    /no active Room found/,
  )

  const sendBadAttach = async (request: Record<string, unknown>) => {
    if ("ListAgents" in request) return { AgentsListed: { agents: [{ id: "agent-1", alias: "one" }] } }
    if ("ListDescendants" in request) return {}
    if ("AttachToSession" in request) return { SessionAttached: {} }
    return {}
  }
  await assert.rejects(
    runAgentMessage({ mode: "message", agent: "one", room: "room-1", message: "Hi" }, sendBadAttach),
    /invalid session attachment/,
  )
})
