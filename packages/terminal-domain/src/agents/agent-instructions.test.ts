// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { AgentRef } from "../prompt-target.js"
import { agentInstructionsBytes, loadAgentInstructions, readAgentInstructions, saveAgentInstructions } from "./agent-instructions.js"

const agent = { kernelId: "k1", sessionId: "room", agentId: "a1" } as unknown as AgentRef
const settings = (instructions?: unknown, id = "a1") => ({ AgentSettings: { agent: { id, session_id: "room", ...(instructions === undefined ? {} : { instructions }) } } })

test("the machine's answer names the text and who changed it last", () => {
  assert.deepEqual(readAgentInstructions(settings(), "a1"), { text: "", changed: null })
  assert.deepEqual(readAgentInstructions(settings({ text: "Answer in French.", changed_at_ms: 5, changed_by: { kind: "agent", agent_id: "a2", name: "Planner" } }), "a1"),
    { text: "Answer in French.", changed: { atMs: 5, by: { kind: "agent", agent_id: "a2", name: "Planner" } } })
  assert.equal(readAgentInstructions(settings({ text: "x", changed_at_ms: 5, changed_by: { kind: "someone" } }), "a1"), undefined)
  assert.equal(readAgentInstructions(settings(undefined, "a2"), "a1"), undefined, "another agent's settings")
})

test("saving sends the text alone and reads back what the machine stored", async () => {
  const sent: Record<string, unknown>[] = []
  let stored: unknown
  const machine = { requestKernel: async (_kernel: string, request: Record<string, unknown>) => {
    sent.push(request)
    if (!("UpdateAgentConfig" in request)) return settings(stored)
    stored = { text: (request.UpdateAgentConfig as { instructions: string }).instructions.trim(), changed_at_ms: 7, changed_by: { kind: "person" } }
    return { AgentConfigUpdated: {} }
  } }
  assert.deepEqual(await saveAgentInstructions(machine, agent, " Be brief. "), { text: "Be brief.", changed: { atMs: 7, by: { kind: "person" } } })
  const update = (sent[0]!.UpdateAgentConfig ?? {}) as Record<string, unknown>
  assert.deepEqual(Object.keys(update).filter(key => update[key] != null && update[key] !== false).sort(), ["agent_id", "instructions", "session_id"])
  await saveAgentInstructions(machine, agent, "")
  assert.equal((sent[2]!.UpdateAgentConfig as Record<string, unknown>).instructions, "", "an empty text removes them")
  await assert.rejects(loadAgentInstructions({ requestKernel: async () => ({}) }, agent), /did not answer/)
})

test("the length counts bytes, without outer blank space, as the machine does", () => {
  assert.equal(agentInstructionsBytes("  é \n"), 2)
})
