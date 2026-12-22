import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { createServer } from "node:http"
import type { Duplex } from "node:stream"
import test from "node:test"
import { resolvePublicationRunScope } from "./publication-run-access.js"
import { publicationStatusPayload } from "./publication-status.js"
import { DEFAULT_PUBLICATION_WAIT_TIMEOUT_MS, publicationWaitTimeoutMs } from "./publication-timeouts.js"
import { collectPublicationTraceEvents, createPublicationTraceStreamState } from "./publication-trace-events.js"
import type { WorkflowPublicationConfig, WorkflowRun } from "./publication-types.js"
import { visibleWorkflowRun } from "./publication-workflow-run-visibility.js"

function basePublication(overrides: Partial<WorkflowPublicationConfig> = {}): WorkflowPublicationConfig {
  return {
    publication_id: "pub-1",
    session_id: "sess-1",
    workflow_ref: "wf-alias",
    endpoint_ref: "ep-alias",
    ...overrides,
  }
}

test("resolvePublicationRunScope rejects empty endpoint refs and non-string workflow ids while matching case-insensitively", async () => {
  const runs: WorkflowRun[] = [{ id: "run-1", status: "Completed", workflow_id: "wf-canon", endpoint_id: "ep-canon" }]
  const client = {
    send: async () => ({
      WorkflowResolved: {
        workflow: {
          id: "wf-canon",
          endpoints: [{ id: "ep-canon", alias: "Primary" }],
        },
      },
    }),
  }

  await assert.rejects(
    () => resolvePublicationRunScope(client, basePublication({ endpoint_ref: "   " }), runs),
    /endpoint reference could not be resolved/,
  )

  const resolved = await resolvePublicationRunScope(client, basePublication({ endpoint_ref: "primary" }), runs)
  assert.equal(resolved.workflow_ref, "wf-canon")
  assert.equal(resolved.endpoint_ref, "ep-canon")

  const badWorkflowClient = {
    send: async () => ({ WorkflowResolved: { workflow: { id: 123, endpoints: [] } } }),
  }
  await assert.rejects(
    () => resolvePublicationRunScope(badWorkflowClient, basePublication({ endpoint_ref: "primary" }), runs),
    /workflow reference could not be resolved/,
  )
})

test("publicationWaitTimeoutMs rejects non-finite and non-positive timeouts", () => {
  for (const bad of [0, -100, Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
    assert.equal(publicationWaitTimeoutMs(basePublication({ sync_timeout_ms: bad })), DEFAULT_PUBLICATION_WAIT_TIMEOUT_MS)
  }
  assert.equal(publicationWaitTimeoutMs(basePublication({ sync_timeout_ms: 15_000 })), 15_000)
})

test("collectPublicationTraceEvents and visibleWorkflowRun guard prototype keys and NaN timestamps", () => {
  const publication = basePublication({
    trace_exposure: {
      nodes: {
        "node-ok": ["thinking", "output_summary"],
      },
    },
    trace_context: {
      nodes: {
        "node-ok": { node_id: "node-ok", node_label: "OK Node", agent_alias: "worker" },
      },
    },
  })

  const run: WorkflowRun = {
    id: "run-1",
    status: "Completed",
    created_at_ms: 10,
    completed_at_ms: 500,
    publication_invocation: {
      invocation_id: "inv-1",
      publication_id: "pub-1",
      endpoint_id: "ep-alias",
      transport: "human_http",
      mode: "sync",
      artifacts: [],
      caller: { type: "anonymous" },
      input: Object.assign(Object.create({ prompt: "proto-prompt" }), { text: "body" }),
    },
    node_runs: [
      {
        id: "nr-proto",
        node_id: "toString",
        agent_id: "agent-proto",
        status: "Completed",
        summary: "secret summary",
      },
      {
        id: "nr-ok",
        node_id: "node-ok",
        agent_id: "agent-ok",
        status: "Completed",
        summary: "visible summary",
        thinking_traces: [
          { id: "t-late", timestamp_ms: 200, message: "late" },
          { id: "t-nan", timestamp_ms: Number.NaN, message: "nan" },
          { id: "t-early", timestamp_ms: 100, message: "early" },
        ],
      },
    ],
    messages: [
      {
        id: "m-proto",
        source_node_run_id: "nr-proto",
        target_node_id: "toString",
        message_type: "assistant",
        summary: "secret message",
        handoff_payload: "",
        created_at_ms: 50,
      },
    ],
  }

  const events = collectPublicationTraceEvents(publication, run, createPublicationTraceStreamState())
  assert.equal(events.some((event) => event.node_id === "toString"), false)
  const thinkingMessages = events.filter((event) => event.level === "thinking").map((event) => event.message)
  assert.deepEqual(thinkingMessages, ["nan", "early", "late"])

  const visible = visibleWorkflowRun(publication, run)
  const protoNode = visible.node_runs?.find((nodeRun) => nodeRun.id === "nr-proto")
  assert.equal(protoNode?.summary, undefined)
  assert.deepEqual(visible.messages, [])
})

function sendWsText(socket: Duplex, text: string) {
  const payload = Buffer.from(text, "utf8")
  const header = payload.length < 126
    ? Buffer.from([0x81, payload.length])
    : Buffer.from([0x81, 126, (payload.length >> 8) & 0xff, payload.length & 0xff])
  socket.write(Buffer.concat([header, payload]))
}

function readWsFrames(socket: Duplex, onText: (text: string) => void) {
  let buf = Buffer.alloc(0)
  socket.on("data", (chunk: Buffer) => {
    buf = Buffer.concat([buf, chunk])
    while (buf.length >= 2) {
      const opcode = buf[0]! & 0x0f
      const masked = (buf[1]! & 0x80) !== 0
      let len = buf[1]! & 0x7f
      let offset = 2
      if (len === 126) {
        if (buf.length < 4) return
        len = buf.readUInt16BE(2)
        offset = 4
      }
      const need = offset + (masked ? 4 : 0) + len
      if (buf.length < need) return
      const mask = masked ? buf.subarray(offset, offset + 4) : null
      const data = Buffer.from(buf.subarray(offset + (masked ? 4 : 0), need))
      buf = buf.subarray(need)
      if (mask) {
        for (let i = 0; i < data.length; i += 1) data[i] = data[i]! ^ mask[i % 4]!
      }
      if (opcode === 0x8) { socket.end(); return }
      if (opcode === 0x1) onText(data.toString("utf8"))
    }
  })
}

test("publicationStatusPayload sorts runs and intermediate outputs deterministically when timestamps are non-finite", async () => {
  const server = createServer()
  server.on("upgrade", (req, socket) => {
    const key = req.headers["sec-websocket-key"]
    const accept = createHash("sha1").update(`${key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest("base64")
    socket.write(
      `HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`,
    )
    readWsFrames(socket, (raw) => {
      const frame = JSON.parse(raw) as { type?: string; request_id?: string; request?: Record<string, unknown> }
      if (frame.type !== "request" || !frame.request) return
      const reqBody = frame.request
      let response: Record<string, unknown> = {}
      if ("ListWorkflowWatchdogs" in reqBody) {
        response = { WorkflowWatchdogsListed: { watchdogs: [] } }
      } else if ("ListWorkflowRuns" in reqBody) {
        response = {
          WorkflowRunsListed: {
            workflow_runs: [
              { id: "run-old", status: "Completed", workflow_id: "wf-1", endpoint_id: "ep-1", created_at_ms: 100 },
              { id: "run-bad", status: "Completed", workflow_id: "wf-1", endpoint_id: "ep-1", created_at_ms: null },
              { id: "run-new", status: "Completed", workflow_id: "wf-1", endpoint_id: "ep-1", created_at_ms: 500 },
            ],
          },
        }
      } else if ("GetWorkflowRun" in reqBody) {
        response = {
          WorkflowRun: {
            workflow_run: {
              id: "run-new",
              status: "Running",
              workflow_id: "wf-1",
              endpoint_id: "ep-1",
              created_at_ms: 500,
              intermediate_outputs: [
                { id: "io-old", timestamp_ms: 100, output: { message: "older" } },
                { id: "io-bad", timestamp_ms: null, output: { message: "bad" } },
                { id: "io-new", timestamp_ms: 300, output: { message: "newest" } },
              ],
            },
          },
        }
      } else if ("ListQueuedWorkflowPrompts" in reqBody) {
        response = { QueuedWorkflowPromptsListed: { queued_prompts: [] } }
      } else if ("ListWorkflowPromptQueues" in reqBody) {
        response = { WorkflowPromptQueuesListed: { queues: [] } }
      }
      sendWsText(socket, JSON.stringify({ type: "response", request_id: frame.request_id, response, error: null }))
    })
  })
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve))
  const port = (server.address() as { port: number }).port
  try {
    const payload = await publicationStatusPayload(
      basePublication({ workflow_ref: "wf-1", endpoint_ref: "ep-1", kernel_endpoint: `ws://127.0.0.1:${port}` }),
      {},
    ) as unknown as { recent_runs: Array<{ id: string }>; latest_output: { message: string } | null }
    assert.deepEqual(payload.recent_runs.map((r) => r.id), ["run-new", "run-old", "run-bad"])
    assert.equal(payload.latest_output?.message, "newest")
  } finally {
    await new Promise<void>((resolve) => server.close(() => resolve()))
  }
})
