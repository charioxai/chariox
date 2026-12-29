// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { runAgentDelete, runAgentDeleteCommand } from "./agent-delete-command.js"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"

const kernel = (agents: Record<string, unknown>[], calls: Record<string, unknown>[] = []) => async (body: Record<string, unknown>) => {
  calls.push(body)
  if ("ListSessions" in body) return { SessionsListed: { sessions: [{ id: "room" }] } }
  if ("ListAgents" in body) return { AgentsListed: { agents } }
  if ("GetSessionState" in body) return { SessionState: { agent_activity: { "agent-1": { status: "idle" } } } }
  if ("ListDescendants" in body) return { AgentTree: { tree: { nodes: [{ agent_id: "kid", alias: "worker", state: "running", depth: 1 }] } } }
  if ("DestroyAgent" in body) return { AgentDestroyed: { agent: {} } }
  return { FinishedAgentsDeleted: { deleted: [], kept: [] } }
}

test("delete is the owner's delete: it lists the whole subtree, running agents included, then destroys", async () => {
  const calls: Record<string, unknown>[] = []
  const agents = [{ id: "agent-1", agent_ref: "a1", alias: "orch12", state: "Idle" }]
  const result = await runAgentDelete("orch12", undefined, kernel(agents, calls)) as { deleted: unknown[] }
  assert.deepEqual(result.deleted, [{ id: "agent-1", alias: "orch12", running: false }, { id: "kid", alias: "worker", running: true }])
  assert.deepEqual(calls.at(-1), { DestroyAgent: { session_id: "room", agent_id: "agent-1" } })
})

test("dry run prints what would go and deletes nothing", async () => {
  const calls: Record<string, unknown>[] = []
  const result = await runAgentDelete("a1", "room", kernel([{ id: "agent-1", agent_ref: "a1", state: "Working" }], calls), { dryRun: true }) as { dry_run: boolean; would_delete: { running: boolean }[] }
  assert.equal(result.dry_run, true)
  assert.equal(result.would_delete[0]!.running, true)
  assert.ok(calls.every(body => !("DestroyAgent" in body)))
})

test("delete refuses an unknown or ambiguous agent before sending anything", async () => {
  const sent: Record<string, unknown>[] = []
  await assert.rejects(runAgentDelete("ghost", undefined, kernel([], sent)), /not found/)
  await assert.rejects(runAgentDelete("twin", undefined, kernel([{ id: "1", alias: "twin" }, { id: "2", alias: "twin" }], sent)), /multiple agents/)
  assert.ok(sent.every(body => !("DestroyAgent" in body)))
})

test("a sub-agent in another Room is deleted through its own Room", async () => {
  const calls: Record<string, unknown>[] = []
  const send = async (body: Record<string, unknown>) => {
    calls.push(body)
    if ("ListSessions" in body) return { SessionsListed: { sessions: [{ id: "room" }] } }
    if ("ListAgents" in body) return { AgentsListed: { agents: [{ id: "agent-1", agent_ref: "a1", alias: "parent", state: "Idle" }] } }
    if ("GetSessionState" in body) return { SessionState: { agent_activity: {} } }
    if ("ListDescendants" in body) return { AgentTree: { tree: { nodes: [{ agent_id: "far", alias: "far-child", state: "idle", depth: 1, room_id: "other-room" }] } } }
    return { AgentDestroyed: { agent: {} } }
  }
  await runAgentDelete("far-child", undefined, send)
  assert.deepEqual(calls.at(-1), { DestroyAgent: { session_id: "other-room", agent_id: "far" } })
})

test("finished cleanup sends DeleteFinishedAgents with dry_run support and returns deleted/kept", async () => {
  const calls: Record<string, unknown>[] = []
  const send = async (body: Record<string, unknown>) => {
    calls.push(body)
    if ("ListSessions" in body) return { SessionsListed: { sessions: [{ id: "room" }] } }
    if ("ListAgents" in body) return { AgentsListed: { agents: [{ id: "agent-1", agent_ref: "a1", alias: "root", state: "Idle" }] } }
    if ("GetSessionState" in body) return { SessionState: { agent_activity: {} } }
    if ("ListDescendants" in body) return { AgentTree: { tree: { nodes: [] } } }
    const dry = Boolean((body.DeleteFinishedAgents as { dry_run?: boolean } | undefined)?.dry_run)
    return {
      FinishedAgentsDeleted: {
        ...(dry ? { dry_run: true } : {}),
        deleted: [{ agent_id: "leaf", alias: "done-leaf", session_id: "other-room" }],
        kept: [{ agent_id: "agent-1", alias: "root", session_id: "room", reason: "has active descendant `busy`" }],
      },
    }
  }
  const preview = await runAgentDelete("root", undefined, send, { finished: true, dryRun: true }) as { dry_run: boolean; would_delete: unknown[]; kept: unknown[] }
  assert.equal(preview.dry_run, true)
  assert.equal(preview.would_delete.length, 1)
  assert.equal(preview.kept.length, 1)
  assert.deepEqual(calls.at(-1), { DeleteFinishedAgents: { session_id: "room", agent_id: "agent-1", dry_run: true } })

  const applied = await runAgentDelete("root", undefined, send, { finished: true }) as { deleted: unknown[]; kept: unknown[] }
  assert.equal(applied.deleted.length, 1)
  assert.equal(applied.kept.length, 1)
  assert.deepEqual(calls.at(-1), { DeleteFinishedAgents: { session_id: "room", agent_id: "agent-1" } })
})

test("delete rejects empty references and handles missing IPC envelopes without prototype activity reads", async () => {
  await assert.rejects(runAgentDelete("", undefined, async () => ({})), /not found/)
  await assert.rejects(runAgentDelete("@", undefined, async () => ({})), /not found/)
  await assert.rejects(runAgentDelete("ghost", undefined, async () => ({})), /not found/)

  const sendProto = async (body: Record<string, unknown>) => {
    if ("ListAgents" in body) return { AgentsListed: { agents: [{ id: "toString", alias: "proto", state: "Idle" }] } }
    if ("GetSessionState" in body) {
      return { SessionState: { agent_activity: Object.create({ toString: { status: "working" } }) } }
    }
    if ("ListDescendants" in body) return {}
    return { AgentDestroyed: { agent: {} } }
  }
  const res = await runAgentDelete("proto", "room", sendProto, { dryRun: true }) as {
    would_delete: Array<{ id: string; running: boolean }>
  }
  assert.deepEqual(res.would_delete, [{ id: "toString", alias: "proto", running: false }])
})

test("row 2391: agent delete uses CHARIOX_DAEMON_SOCKET when CHARIOX_KERNEL_URL is unset", async t => {
  const kernel = await startFakeKernel((socket, frame) => {
    if ("ListAgents" in frame.request) {
      return replyWith(socket, frame, { response: { AgentsListed: { agents: [{ id: "agent-1", agent_ref: "a1", alias: "orch12", state: "Idle" }] } } })
    }
    if ("GetSessionState" in frame.request) {
      return replyWith(socket, frame, { response: { SessionState: { agent_activity: {} } } })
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
    assert.equal(await runAgentDeleteCommand(["agent", "delete", "orch12", "--session", "room", "--dry-run"]), true)
    assert.deepEqual(stderr, [])
    assert.equal(process.exitCode, undefined)
    assert.equal((output[0] as { dry_run: boolean }).dry_run, true)
  } finally {
    if (saved.url === undefined) delete process.env.CHARIOX_KERNEL_URL; else process.env.CHARIOX_KERNEL_URL = saved.url
    if (saved.token === undefined) delete process.env.CHARIOX_AGENT_CLI_TOKEN; else process.env.CHARIOX_AGENT_CLI_TOKEN = saved.token
    if (saved.port === undefined) delete process.env.CHARIOX_KERNEL_PORT; else process.env.CHARIOX_KERNEL_PORT = saved.port
    if (saved.socket === undefined) delete process.env.CHARIOX_DAEMON_SOCKET; else process.env.CHARIOX_DAEMON_SOCKET = saved.socket
    process.exitCode = saved.exit
    await kernel.close()
  }
})
