// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  runAgentSubAgentsVisibility,
  runAgentWaitCancelAll,
  runAgentWaitCancelOne,
  runAgentWaitCommand,
  runAgentWaitList,
} from "./agent-wait-command.js"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"

function mockSend(calls: Record<string, unknown>[]) {
  return async (body: Record<string, unknown>) => {
    calls.push(body)
    if ("ListSessions" in body) return { SessionsListed: { sessions: [{ id: "room-1" }] } }
    if ("ListAgents" in body) return { AgentsListed: { agents: [{ id: "agent-1", agent_ref: "agent-1", alias: "lead" }] } }
    if ("ListDescendants" in body) return { AgentTree: { tree: { nodes: [] } } }
    if ("GetSessionState" in body) {
      return {
        SessionState: {
          agent_activity: {
            "agent-1": {
              liveness: {
                waiting_events: [
                  { id: "wake-1", kind: "timer", label: "timer Check build", work_id: "w-1", wait_started_at_ms: 1000, cancel_wake_id: "wake-1" },
                  { id: "wake-2", kind: "background_command", label: "command pnpm build", work_id: "w-1", wait_started_at_ms: 1000, cancel_wake_id: "wake-2" },
                  { id: "wake-3", kind: "timer", label: "timer Nightly", work_id: "w-2", wait_started_at_ms: 2000, cancel_wake_id: "wake-3" },
                ],
              },
            },
          },
        },
      }
    }
    if ("CancelAgentWake" in body) return { AgentWaitCancelled: { cancelled: true } }
    if ("CancelAgentWait" in body) return { AgentWaitCancelled: { cancelled: true } }
    if ("HideSubAgents" in body) {
      const req = body.HideSubAgents as { session_id: string; agent_id: string; hidden: boolean }
      return { SubAgentsHidden: { ...req, affected_agent_ids: ["child-1", "child-2"] } }
    }
    throw new Error(`unexpected request: ${JSON.stringify(body)}`)
  }
}

test("row 1256: agent wait list, cancel one, and cancel-all send exact kernel requests", async () => {
  const calls: Record<string, unknown>[] = []
  const send = mockSend(calls)
  const listed = await runAgentWaitList("lead", "room-1", send) as { events: unknown[] }
  assert.equal(listed.events.length, 3)

  await runAgentWaitCancelOne("lead", "wake-2", "room-1", send)
  assert.deepEqual(calls.at(-1), {
    CancelAgentWake: { session_id: "room-1", attachment_id: "", wake_id: "wake-2" },
  })

  const all = await runAgentWaitCancelAll("lead", "room-1", send) as { cancelled: unknown[] }
  assert.deepEqual(all.cancelled, [
    { work_id: "w-1", started_at_ms: 1000 },
    { work_id: "w-2", started_at_ms: 2000 },
  ])
  const waitCancels = calls.filter(c => "CancelAgentWait" in c)
  assert.deepEqual(waitCancels, [
    { CancelAgentWait: { session_id: "room-1", attachment_id: "", work_id: "w-1", started_at_ms: 1000 } },
    { CancelAgentWait: { session_id: "room-1", attachment_id: "", work_id: "w-2", started_at_ms: 2000 } },
  ])
})

test("row 1256: agent sub-agents hide and show send HideSubAgents", async () => {
  const calls: Record<string, unknown>[] = []
  const send = mockSend(calls)
  await runAgentSubAgentsVisibility("lead", true, "room-1", send)
  assert.deepEqual(calls.at(-1), {
    HideSubAgents: { session_id: "room-1", agent_id: "agent-1", hidden: true },
  })
  await runAgentSubAgentsVisibility("lead", false, "room-1", send)
  assert.deepEqual(calls.at(-1), {
    HideSubAgents: { session_id: "room-1", agent_id: "agent-1", hidden: false },
  })
})

test("row 2391: agent wait list uses CHARIOX_DAEMON_SOCKET when CHARIOX_KERNEL_URL is unset", async t => {
  const kernel = await startFakeKernel((socket, frame) => {
    if ("ListAgents" in frame.request) {
      return replyWith(socket, frame, { response: { AgentsListed: { agents: [{ id: "agent-1", agent_ref: "agent-1", alias: "lead" }] } } })
    }
    if ("GetSessionState" in frame.request) {
      return replyWith(socket, frame, {
        response: {
          SessionState: {
            agent_activity: {
              "agent-1": {
                liveness: {
                  waiting_events: [{ id: "wake-1", kind: "timer", label: "timer Ping", work_id: "w-1", wait_started_at_ms: 1000 }],
                },
              },
            },
          },
        },
      })
    }
    replyWith(socket, frame, { response: { AgentTree: { tree: { nodes: [] } } } })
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
    assert.equal(await runAgentWaitCommand(["agent", "wait", "list", "lead", "--session", "room-1"]), true)
    assert.deepEqual(stderr, [])
    assert.equal(process.exitCode, undefined)
    assert.equal((output[0] as { events: unknown[] }).events.length, 1)
  } finally {
    if (saved.url === undefined) delete process.env.CHARIOX_KERNEL_URL; else process.env.CHARIOX_KERNEL_URL = saved.url
    if (saved.token === undefined) delete process.env.CHARIOX_AGENT_CLI_TOKEN; else process.env.CHARIOX_AGENT_CLI_TOKEN = saved.token
    if (saved.port === undefined) delete process.env.CHARIOX_KERNEL_PORT; else process.env.CHARIOX_KERNEL_PORT = saved.port
    if (saved.socket === undefined) delete process.env.CHARIOX_DAEMON_SOCKET; else process.env.CHARIOX_DAEMON_SOCKET = saved.socket
    process.exitCode = saved.exit
    await kernel.close()
  }
})

test("row 2725: agent wait list omits sub_agent waits and cancel-all never cancels sub-agent waits", async () => {
  const calls: Record<string, unknown>[] = []
  const send = async (body: Record<string, unknown>) => {
    calls.push(body)
    if ("ListSessions" in body) return { SessionsListed: { sessions: [{ id: "room-1" }] } }
    if ("ListAgents" in body) return { AgentsListed: { agents: [{ id: "agent-1", agent_ref: "agent-1", alias: "orch" }] } }
    if ("ListDescendants" in body) return { AgentTree: { tree: { nodes: [] } } }
    if ("GetSessionState" in body) {
      return {
        SessionState: {
          agent_activity: {
            "agent-1": {
              liveness: {
                waiting_events: [
                  { id: "sub-only", kind: "sub_agent", label: "sub-agent a1", work_id: "w-sub", wait_started_at_ms: 1000 },
                  { id: "sub-shared", kind: "sub_agent", label: "sub-agent a2", work_id: "w-mix", wait_started_at_ms: 2000 },
                  { id: "wake-mix", kind: "timer", label: "timer check", work_id: "w-mix", wait_started_at_ms: 2000, cancel_wake_id: "wake-mix" },
                  { id: "source-unstoppable", kind: "source", label: "workflow deploy", work_id: "w-mix", wait_started_at_ms: 2000 },
                  { id: "wake-task", kind: "timer", label: "timer build", work_id: "w-task", wait_started_at_ms: 3000, cancel_wake_id: "wake-task" },
                ],
              },
            },
          },
        },
      }
    }
    if ("CancelAgentWake" in body || "CancelAgentWait" in body) return { AgentWaitCancelled: { cancelled: true } }
    throw new Error(`unexpected request: ${JSON.stringify(body)}`)
  }

  const listed = await runAgentWaitList("orch", "room-1", send) as { events: Array<{ id: string; kind?: string }> }
  assert.deepEqual(listed.events.map(e => e.id), ["wake-mix", "source-unstoppable", "wake-task"], "agent wait list must exclude sub_agent waits")

  const result = await runAgentWaitCancelAll("orch", "room-1", send) as {
    cancelled: unknown[]
    skipped?: Array<{ id: string; work_id: string; reason: string }>
  }
  const waitCancels = calls.filter(c => "CancelAgentWait" in c)
  const wakeCancels = calls.filter(c => "CancelAgentWake" in c)
  assert.deepEqual(waitCancels, [
    { CancelAgentWait: { session_id: "room-1", attachment_id: "", work_id: "w-task", started_at_ms: 3000 } },
  ], "cancel-all must not call CancelAgentWait on sub-agent-only or shared work_id")
  assert.deepEqual(wakeCancels, [
    { CancelAgentWake: { session_id: "room-1", attachment_id: "", wake_id: "wake-mix" } },
  ], "cancel-all must cancel only the task wake on a shared work_id")
  assert.deepEqual(result.skipped, [
    { id: "source-unstoppable", label: "workflow deploy", work_id: "w-mix", reason: "shared_with_sub_agent_no_wake_id" },
  ], "cancel-all must explicitly report uncancellable non-sub-agent waits on a shared work_id")
})
