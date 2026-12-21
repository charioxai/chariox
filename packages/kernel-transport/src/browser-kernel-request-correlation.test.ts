// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  BrowserKernelRequestCorrelation,
  relayRequestErrorMessage,
  requestKind,
  safeRequestSummary,
} from "./browser-kernel-request-correlation.js"
import { RelayFrameReceiver, relayRequestProgressGraceMs } from "./browser-relay-frame-transport.js"

test("browser kernel request correlation tracks counts and rejected lanes", () => {
  const correlation = new BrowserKernelRequestCorrelation()
  const rejected: string[] = []
  correlation.register({
    lane: "control",
    requestId: "request-1",
    requestKind: "CreateSession",
    resolve: () => undefined,
    reject: (error) => rejected.push(error.message),
    relayPrivateKey: null,
    timeoutMs: 1_000,
    timeoutMessage: "timed out",
  })
  correlation.register({
    lane: "event",
    requestId: "request-2",
    requestKind: "ClientSubscribe",
    resolve: () => undefined,
    reject: (error) => rejected.push(error.message),
    relayPrivateKey: null,
    timeoutMs: 1_000,
    timeoutMessage: "timed out",
  })

  assert.equal(correlation.count(), 2)
  assert.equal(correlation.count("control"), 1)

  correlation.rejectAll("closed", "control")

  assert.deepEqual(rejected, ["closed"])
  assert.equal(correlation.count(), 1)
  correlation.delete("request-2")
  assert.equal(correlation.count(), 0)
})

test("browser kernel request correlation rejects matching pending requests", () => {
  const correlation = new BrowserKernelRequestCorrelation()
  const rejected: string[] = []
  const logged: string[] = []
  correlation.register({
    lane: "control",
    requestId: "request-1",
    requestKind: "GetSessionHistoryOutline",
    resolve: () => undefined,
    reject: (error) => rejected.push(`history:${error.message}`),
    relayPrivateKey: null,
    timeoutMs: 1_000,
    timeoutMessage: "timed out",
  })
  correlation.register({
    lane: "control",
    requestId: "request-2",
    requestKind: "CreateSession",
    resolve: () => undefined,
    reject: (error) => rejected.push(`create:${error.message}`),
    relayPrivateKey: null,
    timeoutMs: 1_000,
    timeoutMessage: "timed out",
  })

  const count = correlation.rejectWhere(
    (pending) => pending.requestKind === "CreateSession",
    "not replayable",
    (pending) => logged.push(pending.requestId),
  )

  assert.equal(count, 1)
  assert.deepEqual(rejected, ["create:not replayable"])
  assert.deepEqual(logged, ["request-2"])
  assert.equal(correlation.count("control"), 1)
  assert.equal(correlation.take("request-1")?.requestKind, "GetSessionHistoryOutline")
})

test("browser kernel request correlation returns pending requests once", () => {
  const correlation = new BrowserKernelRequestCorrelation()
  correlation.register({
    lane: "control",
    requestId: "request-1",
    requestKind: "GetSessionState",
    resolve: () => undefined,
    reject: () => undefined,
    relayPrivateKey: null,
    timeoutMs: 1_000,
    timeoutMessage: "timed out",
  })

  assert.equal(correlation.take("request-1")?.requestKind, "GetSessionState")
  assert.equal(correlation.take("request-1"), null)
})

test("browser kernel request correlation replaces duplicate request ids safely", async () => {
  const correlation = new BrowserKernelRequestCorrelation()
  const rejections: string[] = []
  correlation.register({
    lane: "control",
    requestId: "request-1",
    requestKind: "ListSessions",
    resolve: () => undefined,
    reject: (error) => rejections.push(`old:${error.message}`),
    relayPrivateKey: null,
    timeoutMs: 5,
    timeoutMessage: "old timed out",
  })
  correlation.register({
    lane: "control",
    requestId: "request-1",
    requestKind: "AttachToSession",
    resolve: () => undefined,
    reject: (error) => rejections.push(`new:${error.message}`),
    relayPrivateKey: null,
    timeoutMs: 50,
    timeoutMessage: "new timed out",
  })

  await delay(20)

  assert.deepEqual(rejections, ["old:kernel request replaced by duplicate request id"])
  assert.equal(correlation.count(), 1)
  assert.equal(correlation.take("request-1")?.requestKind, "AttachToSession")
})

test("browser kernel request correlation rebinds transport ids for replay", () => {
  const correlation = new BrowserKernelRequestCorrelation()
  const request = { ListSessions: {} }
  correlation.register({
    lane: "control",
    requestId: "request-1",
    commandId: "command-1",
    request,
    requestKind: "ListSessions",
    resolve: () => undefined,
    reject: () => undefined,
    relayPrivateKey: null,
    timeoutMs: 1_000,
    timeoutMessage: "timed out",
  })

  assert.equal(correlation.list("control").length, 1)
  const rebound = correlation.rebindTransport("request-1", {
    requestId: "request-2",
    relayPrivateKey: null,
  })

  assert.equal(rebound?.requestId, "request-2")
  assert.equal(rebound?.commandId, "command-1")
  assert.equal(rebound?.request, request)
  assert.equal(correlation.take("request-1"), null)
  assert.equal(correlation.take("request-2")?.commandId, "command-1")
})

test("browser kernel request correlation rejects request id collisions during replay rebind", async () => {
  const correlation = new BrowserKernelRequestCorrelation()
  const rejections: string[] = []
  correlation.register({
    lane: "control",
    requestId: "request-1",
    commandId: "command-1",
    request: { ListSessions: {} },
    requestKind: "ListSessions",
    resolve: () => undefined,
    reject: (error) => rejections.push(`replay:${error.message}`),
    relayPrivateKey: null,
    timeoutMs: 1_000,
    timeoutMessage: "replay timed out",
  })
  correlation.register({
    lane: "control",
    requestId: "request-2",
    commandId: "command-2",
    request: { GetSessionState: { session_id: "session-1" } },
    requestKind: "GetSessionState",
    resolve: () => undefined,
    reject: (error) => rejections.push(`existing:${error.message}`),
    relayPrivateKey: null,
    timeoutMs: 1_000,
    timeoutMessage: "existing timed out",
  })

  const rebound = correlation.rebindTransport("request-1", {
    requestId: "request-2",
    relayPrivateKey: null,
  })
  await Promise.resolve()

  assert.deepEqual(rejections, ["existing:kernel request replaced by duplicate request id"])
  assert.equal(rebound?.requestId, "request-2")
  assert.equal(rebound?.commandId, "command-1")
  assert.equal(correlation.count("control"), 1)
  assert.equal(correlation.take("request-2")?.commandId, "command-1")
})

test("browser kernel request correlation times out rebound transport ids", async () => {
  const correlation = new BrowserKernelRequestCorrelation()
  const rejections: string[] = []
  correlation.register({
    lane: "control",
    requestId: "request-1",
    commandId: "command-1",
    request: { ListSessions: {} },
    requestKind: "ListSessions",
    resolve: () => undefined,
    reject: (error) => rejections.push(error.message),
    relayPrivateKey: null,
    timeoutMs: 5,
    timeoutMessage: "timed out",
  })

  const rebound = correlation.rebindTransport("request-1", {
    requestId: "request-2",
    relayPrivateKey: null,
  })

  assert.equal(rebound?.requestId, "request-2")
  await delay(20)

  assert.deepEqual(rejections, ["timed out"])
  assert.equal(correlation.count(), 0)
})

test("browser kernel request diagnostics summarize request envelopes", () => {
  const request = {
    CreateSession: {
      workspace_id: "/repo",
      worktree_id: "/repo",
      alias: "session",
      agent_defaults: {
        provider: "codex",
        model: "demo-model-1",
        effort: "high",
        execution_mode: "build",
        permission_level: "required",
      },
    },
  }

  assert.equal(requestKind(request), "CreateSession")
  assert.deepEqual(safeRequestSummary(request), {
    workspace_id: "/repo",
    worktree_id: "/repo",
    has_alias: true,
    provider: "codex",
    model: "demo-model-1",
    effort: "high",
    execution_mode: "build",
    permission_level: "required",
  })
  assert.equal(relayRequestErrorMessage({ message: "denied", code: "forbidden", retryable: false }), "denied (code=forbidden retryable=false)")
})

function delay(delayMs: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, delayMs))
}

test('mirror diagnostics identify only the operation and credit metadata',()=>{
 assert.deepEqual(safeRequestSummary({KernelBrowser:{command:{op:'mirror_next',subscription_id:'private-binding',generation:1,after_sequence:0,wait_ms:2000,secret:'private-canary'}}}),{op:'mirror_next',after_sequence:0,wait_ms:2000})
 assert.deepEqual(safeRequestSummary({KernelBrowser:{command:{op:'mirror_input',action:{kind:'text',text:'private-canary'}}}}),{op:'mirror_input'})
})

// on a 512 kbit/s link a 3 MB catalog needs about 50 s. Its request must follow the bytes still arriving,
// not a fixed deadline that drops the request while its response is half delivered.
test("a request whose response is still arriving outlives its deadline and times out only once the bytes stop", (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"] })
  let receiving = true
  const correlation = new BrowserKernelRequestCorrelation({ receiving: lane => lane === "control" && receiving })
  const rejected: string[] = []
  const register = (lane: "control" | "event", requestId: string) => correlation.register({
    lane, requestId, requestKind: "GetClientCatalogSnapshot", resolve: () => undefined,
    reject: error => rejected.push(`${requestId}:${error.message}`), relayPrivateKey: null, timeoutMs: 8_000, timeoutMessage: "timed out",
  })
  register("control", "catalog"); register("event", "other-lane")
  t.mock.timers.tick(8_000)
  assert.deepEqual(rejected, ["other-lane:timed out"], "only the lane whose response is arriving is extended")
  t.mock.timers.tick(30_000)
  assert.equal(correlation.count("control"), 1, "still waiting after 38 s while chunks keep arriving")
  receiving = false
  t.mock.timers.tick(1_000)
  assert.deepEqual(rejected, ["other-lane:timed out", "catalog:timed out"])
  assert.equal(correlation.count(), 0)
})

test("progress never extends a request beyond the absolute cap", (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"] })
  const correlation = new BrowserKernelRequestCorrelation({ receiving: () => true })
  const rejected: string[] = []
  correlation.register({ lane: "control", requestId: "endless", requestKind: "x", resolve: () => undefined,
    reject: error => rejected.push(error.message), relayPrivateKey: null, timeoutMs: 8_000, timeoutMessage: "timed out" })
  t.mock.timers.tick(10 * 60_000 + 8_000)
  assert.deepEqual(rejected, ["timed out"])
})

// c#432: on a slow link the gap between two 16 KiB chunks can exceed the receiver's one-second "receiving" window. A deadline
// that falls inside such a gap must keep the request, and still drop it once the transfer really stalls.
test("a deadline falling in the gap between two chunks keeps the request; a stalled transfer still times out", (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"] })
  const receiver = new RelayFrameReceiver(undefined, () => Date.now())
  const chunk = (offset: number) => JSON.stringify({ kind: "transport_chunk", transfer_id: 1, offset, total_bytes: 40_000, payload: "x".repeat(10_000) })
  const correlation = new BrowserKernelRequestCorrelation({ receiving: lane => lane === "control" && receiver.receiving(relayRequestProgressGraceMs) })
  const rejected: string[] = []
  correlation.register({ lane: "control", requestId: "catalog", requestKind: "GetClientCatalogSnapshot", resolve: () => undefined,
    reject: error => rejected.push(error.message), relayPrivateKey: null, timeoutMs: 60_000, timeoutMessage: "timed out" })
  receiver.receive(chunk(0), () => undefined)
  t.mock.timers.tick(59_000)
  receiver.receive(chunk(10_000), () => undefined)
  t.mock.timers.tick(1_200)
  assert.equal(receiver.receiving(), false, "the one-second flag already reads idle inside the gap")
  assert.deepEqual(rejected, [], "the 60 s deadline fell 1.2 s after the last chunk and must not drop the request")
  receiver.receive(chunk(20_000), () => undefined)
  t.mock.timers.tick(relayRequestProgressGraceMs + 1_000)
  assert.deepEqual(rejected, ["timed out"], "no chunk for longer than the grace ends the request")
})
