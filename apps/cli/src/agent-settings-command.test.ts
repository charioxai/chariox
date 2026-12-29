// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import type { AddressInfo } from "node:net"
import test from "node:test"
import { WebSocketServer } from "ws"
import { runAgentSettingsCommand } from "./agent-settings-command.js"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"

test("owner CLI reads a hidden agent and requests a turn-end update on the ordinary endpoint", async () => {
  const server = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  await new Promise<void>((resolve, reject) => {
    server.once("listening", resolve)
    server.once("error", reject)
  })
  const previous = { url: process.env.CHARIOX_KERNEL_URL, log: console.log, exit: process.exitCode }
  const agent = {
    id: "agent", session_id: "room", alias: "worker", agent_ref: "A2",
    provider: "codex", model: "current", effort: null, account_profile: "work",
  }
  const pending = { provider: "codex", model: "next", effort: null, account_profile: "work" }
  let accepted = false
  const requests: Record<string, unknown>[] = []
  const output: unknown[] = []
  server.on("connection", socket => socket.on("message", body => {
    const frame = JSON.parse(String(body))
    if (frame.type !== "request") return
    requests.push(frame.request)
    if ("UpdateAgentProfileAtTurnEnd" in frame.request) accepted = true
    const current = { ...agent, ...(accepted ? { pending_profile: pending } : {}) }
    const response = "GetAgentSettings" in frame.request
      ? { AgentSettings: { agent: current } }
      : { AgentProfileUpdated: { agent: current, applies: "at_turn_end" } }
    socket.send(JSON.stringify({ type: "response", request_id: frame.request_id, response, error: null }))
  }))
  try {
    process.env.CHARIOX_KERNEL_URL = `ws://127.0.0.1:${(server.address() as AddressInfo).port}`
    console.log = value => output.push(JSON.parse(String(value)))
    assert(await runAgentSettingsCommand(["agent", "settings", "set", "worker", "--model", "next", "--at-turn-end"]))
    assert(await runAgentSettingsCommand(["agent", "settings", "worker", "--session", "room"]))
    assert.deepEqual(requests, [
      { GetAgentSettings: { agent: "worker" } },
      { UpdateAgentProfileAtTurnEnd: { agent_id: "agent", session_id: "room", model: "next", clear_effort: false } },
      { GetAgentSettings: { session_id: "room", agent: "worker" } },
    ])
    assert.equal((output[0] as { status: string }).status, "pending until this turn ends")
    assert.deepEqual((output[1] as { pending: unknown }).pending, pending)
    assert.equal(process.exitCode, previous.exit)
  } finally {
    console.log = previous.log
    process.exitCode = previous.exit
    if (previous.url === undefined) delete process.env.CHARIOX_KERNEL_URL
    else process.env.CHARIOX_KERNEL_URL = previous.url
    await new Promise<void>(resolve => server.close(() => resolve()))
  }
})

test("the instructions of an agent are set alone and shown with who changed them", async () => {
  const server = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  await new Promise<void>(resolve => server.once("listening", resolve))
  const previous = { url: process.env.CHARIOX_KERNEL_URL, log: console.log, error: console.error, exit: process.exitCode }
  const agent = { id: "agent", session_id: "room", alias: "worker", agent_ref: "A2", provider: "codex", model: "current" }
  const requests: Record<string, unknown>[] = []
  const output: { settings: { instructions: unknown }; status?: string }[] = []
  let instructions: unknown = null
  server.on("connection", socket => socket.on("message", body => {
    const frame = JSON.parse(String(body))
    if (frame.type !== "request") return
    requests.push(frame.request)
    const update = frame.request.UpdateAgentConfig
    if (update) instructions = { text: update.instructions, changed_at_ms: 1, changed_by: { kind: "person" } }
    const response = update ? { AgentConfigUpdated: { agent } } : { AgentSettings: { agent: { ...agent, instructions } } }
    socket.send(JSON.stringify({ type: "response", request_id: frame.request_id, response, error: null }))
  }))
  try {
    process.env.CHARIOX_KERNEL_URL = `ws://127.0.0.1:${(server.address() as AddressInfo).port}`
    console.log = value => output.push(JSON.parse(String(value)))
    console.error = () => {}
    assert(await runAgentSettingsCommand(["agent", "settings", "set", "worker", "--instructions", "Be brief."]))
    assert(await runAgentSettingsCommand(["agent", "settings", "set", "worker", "--clear-instructions"]))
    assert.deepEqual(requests.filter(request => "UpdateAgentConfig" in request), [
      { UpdateAgentConfig: { session_id: "room", agent_id: "agent", instructions: "Be brief." } },
      { UpdateAgentConfig: { session_id: "room", agent_id: "agent", instructions: "" } },
    ])
    assert.deepEqual(output[0]!.settings.instructions, { text: "Be brief.", changed_at_ms: 1, changed_by: { kind: "person" } })
    assert.equal(output[0]!.status, "applies from the next message")
    const before = requests.length
    assert(await runAgentSettingsCommand(["agent", "settings", "set", "worker", "--instructions", "x", "--model", "next"]))
    assert.equal(requests.length, before, "together with another setting nothing is sent")
    assert.notEqual(process.exitCode ?? 0, 0)
  } finally {
    Object.assign(console, { log: previous.log, error: previous.error })
    process.exitCode = previous.exit
    if (previous.url === undefined) delete process.env.CHARIOX_KERNEL_URL
    else process.env.CHARIOX_KERNEL_URL = previous.url
    await new Promise<void>(resolve => server.close(() => resolve()))
  }
})

test("row 2391: agent settings uses CHARIOX_DAEMON_SOCKET when CHARIOX_KERNEL_URL is unset", async t => {
  const agent = {
    id: "agent-sock", session_id: "room", alias: "worker", agent_ref: "A2",
    provider: "codex", model: "current", effort: null, account_profile: "work",
  }
  const kernel = await startFakeKernel((socket, frame) => {
    replyWith(socket, frame, { response: { AgentSettings: { agent } } })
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
    assert.equal(await runAgentSettingsCommand(["agent", "settings", "worker", "--session", "room"]), true)
    assert.deepEqual(stderr, [])
    assert.equal(process.exitCode, undefined)
    assert.deepEqual(kernel.frames.map(frame => frame.request), [{ GetAgentSettings: { session_id: "room", agent: "worker" } }])
    assert.equal((output[0] as { agent: { id: string } }).agent.id, "agent-sock")
  } finally {
    if (saved.url === undefined) delete process.env.CHARIOX_KERNEL_URL; else process.env.CHARIOX_KERNEL_URL = saved.url
    if (saved.token === undefined) delete process.env.CHARIOX_AGENT_CLI_TOKEN; else process.env.CHARIOX_AGENT_CLI_TOKEN = saved.token
    if (saved.port === undefined) delete process.env.CHARIOX_KERNEL_PORT; else process.env.CHARIOX_KERNEL_PORT = saved.port
    if (saved.socket === undefined) delete process.env.CHARIOX_DAEMON_SOCKET; else process.env.CHARIOX_DAEMON_SOCKET = saved.socket
    process.exitCode = saved.exit
    await kernel.close()
  }
})
