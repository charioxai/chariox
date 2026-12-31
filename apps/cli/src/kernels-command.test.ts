import assert from "node:assert/strict"
import test from "node:test"
import { LocalIpcError } from "@chariox/kernel-client/ipc"
import { CommandFailure, exitCodeFor, parseArguments } from "./agent-command-table.js"
import { eventsMcpRoutes, failureOf, kernelTargetOf, lostConnectionFailure, parseRequestBody, runKernelsCommand, sendRequest, watchKernel, withAgentKernel, withKernel } from "./kernels-command.js"
import { PassThrough, Readable, Writable } from "node:stream"
import { runExec } from "./exec-command.js"
import type { WebSocket } from "ws"
import { replyWith, startFakeKernel, type FakeKernelFrame } from "./fake-unix-kernel.test-support.js"

const relayStatus = (capabilities?: string[]) => ({ response: { RelayStatus: { status: { daemon_id: "d", machine_id: "m", ...(capabilities ? { capabilities } : {}) } } } })
const requestNames = (frames: { request: Record<string, unknown> }[]) => frames.map(frame => Object.keys(frame.request)[0])

const refusal = (code: string) => ({ error: { code, message: `refused ${code}`, retryable: false } })

test("kernel errors keep their code and lose the transport wrapper; local connection loss is kernel_connection_lost", () => {
  const refused = failureOf(new LocalIpcError("handle kernel response", "Access ended.", "kernel_access_ended"))
  assert.deepEqual([refused.code, refused.message], ["kernel_access_ended", "Access ended."])
  const unauthenticated = failureOf(new LocalIpcError(
    "handle kernel response",
    "claude account `x`: not authenticated; choose Sign in for this account in Provider Accounts, then retry",
    "provider_profile_unauthenticated",
    false,
  ))
  assert.deepEqual(
    [unauthenticated.code, unauthenticated.message],
    ["provider_profile_unauthenticated", "Claude is signed out. Choose Sign in in Provider Accounts, then try again."],
  )
  for (const code of ["connection_closed", "outcome_unknown", "write_failed"]) {
    assert.equal(failureOf(new LocalIpcError("handle kernel response", "gone", code)).code, "kernel_connection_lost")
  }
  assert.equal(failureOf(new Error("Kernel socket not found")).code, "cli_error")
  const unreachable = failureOf(new LocalIpcError("connect kernel websocket", "connect ENOENT /k.sock", "connection_closed", true))
  assert.equal(unreachable.code, "kernel_unreachable")
  assert.match(unreachable.message, /start the kernel or pass --socket/)
  const usage = new CommandFailure("usage", "Usage: chariox request")
  assert.equal(failureOf(usage), usage)
})

test("a lost connection is definitive when a fresh probe says access ended or is not covered", () => {
  const ended = lostConnectionFailure(new LocalIpcError("handle kernel response", "Access ended.", "kernel_access_ended"))
  assert.equal(ended.code, "kernel_access_ended")
  assert.match(ended.message, /Access ended while the request was in flight/)
  assert.match(ended.message, /chariox access request --no-wait/)
  const uncovered = lostConnectionFailure(new LocalIpcError("handle kernel response", "no access", "kernel_access_not_covered"))
  assert.equal(uncovered.code, "kernel_access_not_covered")
  assert.match(uncovered.message, /chariox access reattach/)
  assert.equal(exitCodeFor(uncovered.code), 3)
  for (const probe of [null, new Error("ECONNREFUSED")]) {
    assert.equal(lostConnectionFailure(probe).code, "kernel_connection_lost")
  }
})

test("C1030-1: exec, watch, and gateway preflight fail fast with kernel_access_not_covered after a connection drop", async () => {
  let execReads = 0
  const execKernel = await startFakeKernel((socket, frame) => {
    if ("RunCommand" in frame.request) {
      const op = (frame.request.RunCommand as { operation: { operation: string } }).operation.operation
      if (op === "exec_open") return replyWith(socket, frame, { response: { RunCommand: { result: { result: "exec_opened", exec_id: "e-1" } } } })
      if (op === "exec_read") {
        execReads += 1
        socket.terminate()
        return
      }
      return replyWith(socket, frame, refusal("kernel_access_not_covered"))
    }
    if ("ListGatewayKernels" in frame.request) return replyWith(socket, frame, refusal("kernel_access_not_covered"))
  })
  try {
    const started = Date.now()
    await assert.rejects(
      withKernel({ socket: execKernel.path, timeoutSeconds: 30 }, send =>
        runExec({ command: ["echo", "hi"], timeoutSeconds: 30 }, send, { stdin: undefined, stdout: new PassThrough(), stderr: new PassThrough() })),
      (error: unknown) => failureOf(error).code === "kernel_access_not_covered",
    )
    assert.ok(Date.now() - started < 2000, "exec must fail fast instead of retrying for the command deadline")
    assert.equal(execReads, 1, "exec_read must not retry after kernel_access_not_covered")
  } finally { await execKernel.close() }

  let preflightCalls = 0
  const preflightKernel = await startFakeKernel((socket, frame) => {
    preflightCalls += 1
    if ("RelayStatus" in frame.request) {
      socket.terminate()
      return
    }
    if ("ListGatewayKernels" in frame.request) return replyWith(socket, frame, refusal("kernel_access_not_covered"))
  })
  try {
    await assert.rejects(
      sendRequest({ Ping: {} }, { socket: preflightKernel.path, kernel: "b3", timeoutSeconds: 5 }),
      (error: unknown) => failureOf(error).code === "kernel_access_not_covered",
    )
    assert.equal(preflightCalls, 2)
  } finally { await preflightKernel.close() }

  const watchSrv = await startFakeKernel((socket, frame) => {
    if (frame.type === "subscribe") {
      socket.send(JSON.stringify(subscribeAck(frame)))
      setTimeout(() => socket.terminate(), 20)
      return
    }
    if ("RelayStatus" in frame.request) return replyWith(socket, frame, relayStatus(["kernel_gateway_v1"]))
    if ("ListGatewayKernels" in frame.request) return replyWith(socket, frame, refusal("kernel_access_not_covered"))
  })
  try {
    await assert.rejects(
      watchKernel({ socket: watchSrv.path, kernel: "b3", sessionId: "s", attachmentId: "a", from: null }, () => {}),
      (error: unknown) => failureOf(error).code === "kernel_access_not_covered",
    )
  } finally { await watchSrv.close() }
})

test("request bodies must be one JSON object and not a subscription", () => {
  assert.deepEqual(parseRequestBody('{"ListSessions":{}}'), { ListSessions: {} })
  for (const text of ["", "[]", "null", "7", "{", '{"__kernel_transport":{"type":"unsubscribe"}}']) {
    assert.throws(() => parseRequestBody(text), (error: unknown) => error instanceof CommandFailure && error.code === "usage", text)
  }
})

test("a kernel request is never written when the local kernel cannot forward", async () => {
  for (const answer of [relayStatus(), relayStatus(["disposable_worker_control_v1"]), refusal("invalid_request")]) {
    const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, answer))
    try {
      await assert.rejects(sendRequest({ Ping: {} }, { socket: kernel.path, kernel: "b3", timeoutSeconds: 5 }), (error: unknown) => {
        const failure = failureOf(error)
        assert.equal(failure.code, "kernel_not_available")
        assert.equal(failure.message, "This computer's Chariox kernel cannot forward to other kernels; update it.")
        return true
      })
      assert.deepEqual(requestNames(kernel.frames), ["RelayStatus"])
    } finally { await kernel.close() }
  }
})

test("a grant refusal on the preflight is the answer, not an outdated kernel", async () => {
  for (const code of ["kernel_access_ended", "kernel_access_not_covered"]) {
    const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, refusal(code)))
    try {
      await assert.rejects(sendRequest({ Ping: {} }, { socket: kernel.path, kernel: "b3", timeoutSeconds: 5 }), (error: unknown) => failureOf(error).code === code)
      assert.deepEqual(requestNames(kernel.frames), ["RelayStatus"])
    } finally { await kernel.close() }
  }
})

test("a kernel request preflights the gateway capability on a client without kernel; local requests skip it", async () => {
  const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, "RelayStatus" in frame.request ? relayStatus(["kernel_gateway_v1"]) : { response: { Pong: {} } }))
  try {
    await sendRequest({ Ping: {} }, { socket: kernel.path, kernel: "b3", timeoutSeconds: 5 })
    assert.deepEqual(requestNames(kernel.frames), ["RelayStatus", "Ping"])
    assert.deepEqual(kernel.frames.map(frame => frame.kernel), [undefined, "b3"])
    await sendRequest({ Ping: {} }, { socket: kernel.path, timeoutSeconds: 5 })
    assert.deepEqual(requestNames(kernel.frames), ["RelayStatus", "Ping", "Ping"])
  } finally { await kernel.close() }
})

test("events mcp answers a decision of this computer's kernel locally and any other kernel through the gateway", async () => {
  const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, "RelayStatus" in frame.request ? relayStatus(["kernel_gateway_v1"]) : { response: { Pong: {} } }))
  try {
    await withKernel({ socket: kernel.path, timeoutSeconds: 5 }, async send => {
      const routes = eventsMcpRoutes(send, kernel.path, 5)
      assert.equal(await routes.isLocal("d"), true)
      assert.equal(await routes.isLocal("remote-id"), false)
      await routes.sendTo("remote-id", { Ping: {} })
    })
    assert.deepEqual(kernel.frames.filter(frame => "Ping" in frame.request).map(frame => frame.kernel), ["remote-id"])
  } finally { await kernel.close() }
})

test("a request carries kernel and command id and prints the kernel's answer", async () => {
  const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, "RelayStatus" in frame.request ? relayStatus(["kernel_gateway_v1"]) : { response: { Pong: {} } }))
  try {
    const response = await sendRequest({ Ping: {} }, { socket: kernel.path, kernel: "b3", commandId: "cmd-1", timeoutSeconds: 5 })
    assert.deepEqual(response, { Pong: {} })
    assert.equal(kernel.frames[1]!.kernel, "b3")
    assert.equal(kernel.frames[1]!.command_id, "cmd-1")
    await sendRequest({ Ping: {} }, { socket: kernel.path, timeoutSeconds: 5 })
    assert.equal(kernel.frames[2]!.kernel, undefined)
  } finally { await kernel.close() }
})

test("--kernel once is one kernel or all; repeated it is a list, and all cannot be mixed into a list", () => {
  const named = (...argv: string[]) => parseArguments("request", argv).repeated.get("--kernel") ?? []
  assert.equal(kernelTargetOf(named()), undefined)
  assert.equal(kernelTargetOf(named("--kernel", "b3")), "b3")
  assert.equal(kernelTargetOf(named("--kernel", "all")), "all")
  assert.deepEqual(kernelTargetOf(named("--kernel", "b3", "--kernel", "mac", "--kernel", "b3")), ["b3", "mac"])
  assert.throws(() => kernelTargetOf(named("--kernel", "all", "--kernel", "b3")), (error: unknown) => failureOf(error).code === "usage")
})

test("a request to several kernels or all of them is one frame whose answer lists every kernel", async () => {
  const fanOut = { GatewayFanOut: { results: [
    { kernel: "b3", outcome: "answered", response: { Pong: {} } },
    { kernel: "mac", outcome: "not_applicable", reason: "this computer has no modem" },
    { kernel: "pi", outcome: "failed", error: { code: "kernel_offline", message: "offline", retryable: false } },
  ] } }
  const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, "RelayStatus" in frame.request ? relayStatus(["kernel_gateway_v1"]) : { response: fanOut }))
  try {
    assert.deepEqual(await sendRequest({ Ping: {} }, { socket: kernel.path, kernel: ["b3", "mac", "pi"], timeoutSeconds: 5 }), fanOut)
    await sendRequest({ Ping: {} }, { socket: kernel.path, kernel: "all", timeoutSeconds: 5 })
    assert.deepEqual(requestNames(kernel.frames), ["RelayStatus", "Ping", "RelayStatus", "Ping"])
    assert.deepEqual(kernel.frames.filter(frame => "Ping" in frame.request).map(frame => frame.kernel), [["b3", "mac", "pi"], "all"])
  } finally { await kernel.close() }
})

test("AttachToSession requires an explicit command id before any connection", async () => {
  const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, "RelayStatus" in frame.request ? relayStatus(["kernel_gateway_v1"]) : { response: { SessionAttached: { attachment: { id: "unexpected" } } } }))
  try {
    await assert.rejects(sendRequest({ AttachToSession: { session_id: "room", client_id: "lane", capability_level: "FullTerminal" } }, { socket: kernel.path, kernel: "b3", timeoutSeconds: 5 }), (error: unknown) => error instanceof CommandFailure && error.code === "command_id_required" && error.message.includes("--command-id"))
    assert.equal(kernel.frames.length, 0)
  } finally { await kernel.close() }
})

test("kernel errors from the kernel arrive with their code", async () => {
  const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, "RelayStatus" in frame.request ? relayStatus(["kernel_gateway_v1"]) : refusal("kernel_offline")))
  try {
    await assert.rejects(sendRequest({ Ping: {} }, { socket: kernel.path, kernel: "b3", timeoutSeconds: 5 }), (error: unknown) => failureOf(error).code === "kernel_offline")
  } finally { await kernel.close() }
})

test("an unreachable kernel is not an in-flight loss and sends no probe", async () => {
  await assert.rejects(sendRequest({ Ping: {} }, { socket: "/nonexistent/k.sock", timeoutSeconds: 5 }), (error: unknown) => failureOf(error).code === "kernel_unreachable")
})

test("no answer within the timeout is kernel_request_timeout", async () => {
  const kernel = await startFakeKernel(() => {})
  try {
    await assert.rejects(sendRequest({ Ping: {} }, { socket: kernel.path, timeoutSeconds: 0.2 }), (error: unknown) => {
      const failure = failureOf(error)
      assert.equal(failure.code, "kernel_request_timeout")
      assert.match(failure.message, /retry once with the same --command-id/, "the message names the next step")
      return true
    })
  } finally { await kernel.close() }
})

test("a connection lost in flight is settled by a probe on a fresh connection", async () => {
  for (const [answer, code] of [[refusal("kernel_access_ended"), "kernel_access_ended"], [{ response: { GatewayKernelsListed: { kernels: [] } } }, "kernel_connection_lost"]] as const) {
    const kernel = await startFakeKernel((socket, frame) => {
      if ("Ping" in frame.request) socket.terminate()
      else replyWith(socket, frame, answer)
    })
    try {
      await assert.rejects(sendRequest({ Ping: {} }, { socket: kernel.path, timeoutSeconds: 5 }), (error: unknown) => {
        assert.equal(failureOf(error).code, code)
        return true
      })
      assert.deepEqual(kernel.frames.map(frame => Object.keys(frame.request)[0]), ["Ping", "ListGatewayKernels"])
    } finally { await kernel.close() }
  }
})

const watchOptions = { kernel: "b3", sessionId: "s-1", attachmentId: "att-1", from: 4, socket: "" }
const subscribeAck = (frame: { request_id: string }) => ({ type: "response", request_id: frame.request_id, kernel: "b3", response: { ok: true }, error: null })
const eventFrame = (eventId: number) => ({ type: "event", event_id: eventId, kernel: "b3", event: { event: "client_catalog_changed", revision: eventId } })

async function startWatchKernel(onSubscribe: (socket: WebSocket, frame: FakeKernelFrame) => void) {
  return startFakeKernel((socket, frame) => {
    if (frame.type === "subscribe") onSubscribe(socket, frame)
    else replyWith(socket, frame, relayStatus(["kernel_gateway_v1"]))
  })
}

test("a watch prints every event frame and ends with the kernel's kernel_connection_lost and its resume hint", async () => {
  const kernel = await startWatchKernel((socket, frame) => {
    socket.send(JSON.stringify(subscribeAck(frame)))
    socket.send(JSON.stringify(eventFrame(5)))
    socket.send(JSON.stringify(eventFrame(6)))
    socket.send(JSON.stringify({ type: "response", request_id: frame.request_id, kernel: "b3", response: null, error: { code: "kernel_connection_lost", message: "Connection to b3 lost. Subscribe again with resume_from_event_id 6.", retryable: true } }))
  })
  const lines: string[] = []
  try {
    await assert.rejects(watchKernel({ ...watchOptions, socket: kernel.path }, line => lines.push(line)), (error: unknown) => {
      const failure = failureOf(error)
      assert.equal(failure.code, "kernel_connection_lost")
      assert.match(failure.message, /^Connection to b3 lost\. Subscribe again with resume_from_event_id 6\.$/)
      assert.equal(exitCodeFor(failure.code), 5)
      return true
    })
    assert.deepEqual(lines.map(line => JSON.parse(line)), [eventFrame(5), eventFrame(6)])
    assert.deepEqual(requestNames(kernel.frames.filter(frame => frame.type === "request")), ["RelayStatus"])
    const subscribe = kernel.frames.find(frame => frame.type === "subscribe")!
    assert.deepEqual([subscribe.kernel, subscribe.resume_from_event_id], ["b3", 4])
  } finally { await kernel.close() }
})

test("a watch fails with the kernel error of a refused subscription", async () => {
  const kernel = await startWatchKernel((socket, frame) => replyWith(socket, frame, refusal("kernel_offline")))
  try {
    await assert.rejects(watchKernel({ ...watchOptions, socket: kernel.path }, () => {}), (error: unknown) => failureOf(error).code === "kernel_offline")
  } finally { await kernel.close() }
})

test("a watch is never subscribed when the local kernel cannot forward", async () => {
  const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, relayStatus()))
  try {
    await assert.rejects(watchKernel({ ...watchOptions, socket: kernel.path }, () => {}), (error: unknown) => failureOf(error).code === "kernel_not_available")
    assert.deepEqual(kernel.frames.map(frame => frame.type), ["request"])
  } finally { await kernel.close() }
})

test("a watch whose grant was revoked says the access ended, not that the connection was lost", async () => {
  const kernel = await startFakeKernel((socket, frame) => {
    if (frame.type === "subscribe") {
      socket.send(JSON.stringify(subscribeAck(frame)))
      setTimeout(() => socket.terminate(), 50)
    } else if ("RelayStatus" in frame.request) replyWith(socket, frame, relayStatus(["kernel_gateway_v1"]))
    else replyWith(socket, frame, refusal("kernel_access_ended"))
  })
  try {
    await assert.rejects(watchKernel({ ...watchOptions, socket: kernel.path }, () => {}), (error: unknown) => failureOf(error).code === "kernel_access_ended")
  } finally { await kernel.close() }
})

test("a watch whose local kernel connection drops names the last event to resume from", async () => {
  const kernel = await startWatchKernel((socket, frame) => {
    socket.send(JSON.stringify(subscribeAck(frame)))
    socket.send(JSON.stringify(eventFrame(9)))
    setTimeout(() => socket.terminate(), 50)
  })
  try {
    await assert.rejects(watchKernel({ ...watchOptions, socket: kernel.path }, () => {}), (error: unknown) => {
      const failure = failureOf(error)
      assert.equal(failure.code, "kernel_connection_lost")
      assert.match(failure.message, /--from 9/)
      return true
    })
  } finally { await kernel.close() }
})

test("terminal send --wait-ms keeps its request open for the whole wait, whatever the default deadline", async () => {
  const summary = { terminal_id: "t1", session_id: "s1", title: "ops", output_offset: 5 }
  const roomAnswer = (result: unknown) => ({ response: { RoomTerminal: { result } } })
  const kernel = await startFakeKernel((socket, frame) => {
    const operation = (frame.request as any).RoomTerminal?.operation?.operation
    if ("RelayStatus" in frame.request) replyWith(socket, frame, relayStatus(["kernel_gateway_v1"]))
    else if (operation === "snapshot") replyWith(socket, frame, roomAnswer({ result: "snapshot", snapshot: { terminal: summary, output_offset: 5, screen_text: "" } }))
    else if (operation === "input") replyWith(socket, frame, roomAnswer({ result: "input", input: { accepted: true, driver: {} } }))
    else setTimeout(() => replyWith(socket, frame, roomAnswer({ result: "output", output: { terminal: summary, data_base64: Buffer.from("done\r\n").toString("base64"), next_offset: 11, gap: false } })), 1500)
  })
  const printed: string[] = []
  const log = console.log
  console.log = (line: string) => { printed.push(line) }
  try {
    await runKernelsCommand(["terminal", "send", "ls", "--kernel", "b3", "--session", "s1", "--terminal", "t1", "--wait-ms", "3000", "--timeout", "1", "--socket", kernel.path])
  } finally { console.log = log; await kernel.close() }
  assert.equal(JSON.parse(printed.at(-1)!).text, "done\r\n")
})

test("workspace exec uses a kernel command in that directory without creating a Room", async () => {
  const kernel = await startFakeKernel((socket, frame) => {
    if ("RelayStatus" in frame.request) return replyWith(socket, frame, relayStatus(["kernel_gateway_v1", "run_command_v1"]))
    const request = frame.request.RunCommand as { target: unknown; operation: { operation: string; directory?: string; offset?: number } }
    assert.ok(request, "exec sends the unified command family")
    assert.deepEqual(request.target, { kind: "kernel" })
    const op = request.operation.operation
    if (op === "exec_open") assert.equal(request.operation.directory, "/work")
    const result = op === "exec_open" ? { result: "exec_opened", exec_id: "exec-workspace" }
      : op === "exec_read" ? { result: "exec_output", output: { chunks: [], next_cursor: 0, outcome: { kind: "exited", code: 0 } } }
      : op === "exec_stdin_close" ? { result: "exec_input", next_offset: request.operation.offset }
      : { result: "exec_closed" }
    replyWith(socket, frame, { response: { RunCommand: { result } } })
  })
  const sink = () => new Writable({ write(_chunk, _encoding, done) { done() } })
  try {
    for (const target of [undefined, "b3"]) {
      const exit = await withKernel({ socket: kernel.path, kernel: target, timeoutSeconds: 5 }, send => runExec(
        { workspace: "/work", command: ["true"] }, send,
        { stdin: Readable.from([]), stdout: sink(), stderr: sink() },
      ))
      assert.equal(exit, 0)
    }
    assert.equal(kernel.frames.filter(frame => "CreateSession" in frame.request || "EndSession" in frame.request || "RoomTerminal" in frame.request).length, 0)
  } finally { await kernel.close() }
})

for (const ended of [false, true]) test(`exec real socket loss preserves resume details and probes access (ended=${ended})`, async () => {
  let dropped = false
  const kernel = await startFakeKernel((socket, frame) => {
    if ("RelayStatus" in frame.request) return replyWith(socket, frame, relayStatus(["run_command_v1"]))
    if ("ListGatewayKernels" in frame.request) return replyWith(socket, frame, ended ? refusal("kernel_access_ended") : { response: { GatewayKernelsListed: {} } })
    const operation = (frame.request.RunCommand as { operation: { operation: string } }).operation.operation
    if (operation === "exec_read") { dropped = true; socket.close(); return }
    replyWith(socket, frame, { response: { RunCommand: { result: { result: "exec_opened", exec_id: "exec-live" } } } })
  })
  const sink = () => new Writable({ write(_chunk, _encoding, done) { done() } })
  try {
    // A short command deadline bounds the read recovery; the default 30 s only made the test slow.
    await assert.rejects(withKernel({ socket: kernel.path, timeoutSeconds: 5 }, send => runExec(
      { session: "room", command: ["cat"], timeoutSeconds: 3 }, send,
      { stdin: new Readable({ read() {} }), stdout: sink(), stderr: sink() },
    )), (error: unknown) => {
      assert.ok(error instanceof CommandFailure)
      assert.equal(error.code, ended ? "kernel_access_ended" : "kernel_connection_lost")
      assert.equal(error.details?.exec_id, "exec-live")
      assert.equal(error.details?.output_cursor, 0)
      assert.equal(exitCodeFor(error.code), ended ? 3 : 5)
      return true
    })
    assert.ok(dropped)
    assert.ok(requestNames(kernel.frames).includes("ListGatewayKernels"))
  } finally { await kernel.close() }
})

// `--help` is a success path: the usage on stdout, exit 0, for every command, without needing a kernel.
test("a bare `chariox terminal` is not usage: it reaches the attach to the kernel's own terminal", async () => {
  assert.equal(await runKernelsCommand(["terminal"]), false)
})

test("--help answers with usage and exit 0 for every agent command; bare terminal shows both families", async () => {
  const printed: string[] = []
  const log = console.log
  const previous = process.exitCode
  console.log = (line: string) => { printed.push(line) }
  try {
    for (const [argv, expected] of [
      [["events", "--help"], /Usage: chariox events subscribe\|/],
      [["events", "wait", "--help"], /Usage: chariox events wait/],
      [["files", "--help"], /Usage: chariox files stat\|/],
      [["request", "--help"], /Usage: chariox request/],
      [["kernels", "--help"], /Usage: chariox kernels/],
      [["terminal", "open", "--help"], /Usage: chariox terminal open/],
      // Row 514: a command's help says what it does, so exec states what ends with the command and --detach.
      [["exec", "--help"], /Usage: chariox exec [^]*\n {2}run argv after -- [^]*Everything the command starts ends when the command exits[^]*--detach instead starts it on the kernel as your job/],
      [["jobs", "show", "--help"], /Usage: chariox jobs show [^]*\n {2}the job, the end of its output/],
      [["terminal", "--help"], /chariox terminal \[--session[^]*chariox terminal open\|/],
    ] as const) {
      printed.length = 0
      process.exitCode = undefined
      assert.equal(await runKernelsCommand([...argv]), true, argv.join(" "))
      assert.match(printed.join("\n"), expected, argv.join(" "))
      assert.ok(!process.exitCode, `${argv.join(" ")} exits 0`)
    }
  } finally { console.log = log; process.exitCode = previous }
})

test("row 2955: chariox request with a positional argument explains stdin and shows the pipe line", async () => {
  const written: string[] = []
  const write = process.stderr.write.bind(process.stderr)
  const previous = process.exitCode
  process.stderr.write = ((chunk: string) => { written.push(String(chunk)); return true }) as typeof process.stderr.write
  try {
    for (const argv of [
      ["request", '{"Call":{"command":{"op":"status"}}}'],
      ["request", "--kernel", "phone", '{"ListSessions":null}'],
    ]) {
      written.length = 0
      process.exitCode = undefined
      assert.equal(await runKernelsCommand(argv), true, argv.join(" "))
      assert.equal(process.exitCode, 2, argv.join(" "))
      const payload = JSON.parse(written.join("")) as { error: { code: string; message: string } }
      assert.equal(payload.error.code, "usage")
      assert.match(payload.error.message, /standard input/i)
      assert.match(payload.error.message, /\|\s*chariox request\b/)
    }
  } finally { process.stderr.write = write; process.exitCode = previous }
})

test("exec place sends exec_place to this kernel and names the target in the operation, not as a route", async () => {
  const seen: { operation: unknown; kernel: unknown }[] = []
  const kernel = await startFakeKernel((socket, frame) => {
    const body = frame.request.RunCommand as { target: { session_id: string }; operation: unknown }
    seen.push({ operation: { session: body.target.session_id, ...(body.operation as object) }, kernel: (frame as { kernel?: unknown }).kernel })
    replyWith(socket, frame, { response: { RunCommand: { result: { result: "exec_opened", exec_id: "exec-held" } } } })
  })
  const printed: string[] = []
  const log = console.log
  console.log = (line: string) => { printed.push(line) }
  try {
    await runKernelsCommand(["exec", "place", "exec-held", "--session", "room-1", "--kernel", "b3", "--directory", "/srv/work", "--socket", kernel.path])
  } finally { console.log = log; await kernel.close() }
  assert.deepEqual(seen, [{ operation: { session: "room-1", operation: "exec_place", exec_id: "exec-held", kernel: "b3", directory: "/srv/work" }, kernel: undefined }])
  assert.deepEqual(JSON.parse(printed.at(-1)!), { exec_id: "exec-held" })
})

test("exec --detach starts the command as the owner's job on the kernel and prints it at once", async () => {
  const seen: unknown[] = []
  const job = { job_id: "job-7", agent_id: "owner", command: "make serve", state: "starting", placement: "local", started_at_ms: 1, deleted: false }
  const kernel = await startFakeKernel((socket, frame) => {
    seen.push(frame.request.RunCommand)
    replyWith(socket, frame, { response: { RunCommand: { result: { result: "job_started", job } } } })
  })
  const printed: string[] = []
  const written: string[] = []
  const log = console.log
  const write = process.stderr.write.bind(process.stderr)
  console.log = (line: string) => { printed.push(line) }
  process.stderr.write = ((chunk: string) => { written.push(String(chunk)); return true }) as typeof process.stderr.write
  try {
    await runKernelsCommand(["exec", "--detach", "--directory", "/srv/app", "--timeout", "600", "--socket", kernel.path, "--", "make", "serve"])
  } finally { console.log = log; process.stderr.write = write; await kernel.close() }
  assert.deepEqual(seen, [{ target: { kind: "kernel" }, operation: { operation: "job_run", command: ["make", "serve"], directory: "/srv/app", timeout_s: 600 } }])
  assert.deepEqual(JSON.parse(printed.at(-1)!), { job })
  assert.match(written.join(""), /started job job-7; it runs on after this call\. Read it with chariox jobs show job-7/)
})

test("exec --detach takes no Room and no stdin: a usage error that sends nothing", async () => {
  let sent = 0
  const kernel = await startFakeKernel(() => { sent += 1 })
  const written: string[] = []
  const write = process.stderr.write.bind(process.stderr)
  process.stderr.write = ((chunk: string) => { written.push(String(chunk)); return true }) as typeof process.stderr.write
  const code = process.exitCode
  try {
    for (const extra of [["--session", "room-1"], ["--workspace", "/srv"], ["--stdin"]]) {
      await runKernelsCommand(["exec", "--detach", ...extra, "--socket", kernel.path, "--", "true"])
    }
  } finally { process.stderr.write = write; process.exitCode = code; await kernel.close() }
  assert.equal(sent, 0)
  assert.equal(written.join("").match(/"code":"usage"/g)?.length, 3)
})

test("exec place without a target kernel is a usage error and sends nothing", async () => {
  let sent = 0
  const kernel = await startFakeKernel(() => { sent += 1 })
  const written: string[] = []
  const write = process.stderr.write.bind(process.stderr)
  process.stderr.write = ((chunk: string) => { written.push(String(chunk)); return true }) as typeof process.stderr.write
  const code = process.exitCode
  try {
    await runKernelsCommand(["exec", "place", "exec-held", "--session", "room-1", "--socket", kernel.path])
  } finally { process.stderr.write = write; process.exitCode = code; await kernel.close() }
  assert.equal(sent, 0)
  assert.match(written.join(""), /"code":"usage"/)
})

test("an owner's settings command on the ordinary endpoint sends its command id, so a retry replays the first result", async () => {
  const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, { response: { Pong: {} } }))
  const previous = process.env.CHARIOX_KERNEL_URL
  process.env.CHARIOX_KERNEL_URL = kernel.path
  try {
    await withAgentKernel({ socket: undefined, commandId: "owner-retry-1" }, send => send({ Ping: {} }))
    assert.equal(kernel.frames.at(-1)!.command_id, "owner-retry-1")
  } finally {
    if (previous === undefined) delete process.env.CHARIOX_KERNEL_URL
    else process.env.CHARIOX_KERNEL_URL = previous
    await kernel.close()
  }
})

test("Row 764: on the owner's own endpoint only a command that names a limit has one", async t => {
  const held: (() => void)[] = []
  const kernel = await startFakeKernel((socket, frame) => { held.push(() => replyWith(socket, frame, { response: { Pong: {} } })) })
  const previous = process.env.CHARIOX_KERNEL_URL
  process.env.CHARIOX_KERNEL_URL = kernel.path
  const answered = async () => { while (held.length === 0) await new Promise(resolve => setImmediate(resolve)) }
  try {
    // usage, agent settings, agent parent and agent deadline pass no limit: a slow local answer is still the answer.
    t.mock.timers.enable({ apis: ["setTimeout"] })
    const unlimited = withAgentKernel({ socket: undefined }, send => send({ Ping: {} }))
    await answered()
    t.mock.timers.tick(29_000)
    t.mock.timers.tick(2_000)
    held.shift()!()
    assert.deepEqual(await unlimited, { Pong: {} })
    // accounts copy passes its own limit, and that one applies.
    const limited = assert.rejects(
      withAgentKernel({ socket: undefined, timeoutSeconds: 5 }, send => send({ Ping: {} })),
      (error: unknown) => error instanceof CommandFailure && error.code === "kernel_request_timeout",
    )
    await answered()
    t.mock.timers.tick(5_001)
    await limited
  } finally {
    t.mock.timers.reset()
    if (previous === undefined) delete process.env.CHARIOX_KERNEL_URL
    else process.env.CHARIOX_KERNEL_URL = previous
    await kernel.close()
  }
})

test("kernels restart --browser asks the named kernel to restart its browser; without it the kernel restarts (row 551)", async () => {
  const kernel = await startFakeKernel((socket, frame) => {
    if ("RelayStatus" in frame.request) return replyWith(socket, frame, relayStatus(["kernel_gateway_v1"]))
    replyWith(socket, frame, { response: { KernelBrowser: { result: { state: "ready", tabs: [{ tab_id: "host-tab-1", opener_tab_id: "host-tab-0" }] } } } })
  })
  const printed: string[] = [], log = console.log, written = process.stderr.write.bind(process.stderr), errors: string[] = []
  console.log = (line: string) => { printed.push(line) }
  process.stderr.write = ((chunk: string | Uint8Array) => { errors.push(String(chunk)); return true }) as typeof process.stderr.write
  const exitCode = process.exitCode
  try {
    await runKernelsCommand(["kernels", "restart", "--kernel", "b3", "--browser", "--socket", kernel.path])
    assert.equal(JSON.parse(printed.at(-1)!).tabs[0].opener_tab_id, "host-tab-0")
    await runKernelsCommand(["kernels", "restart", "--kernel", "b3", "--socket", kernel.path])
    assert.deepEqual(errors, [], "a restart without --browser is the kernel's restart, not a usage error")
  } finally { console.log = log; process.stderr.write = written; process.exitCode = exitCode; await kernel.close() }
  const sent = kernel.frames.map(frame => frame.request).filter(request => "KernelBrowser" in request)
  assert.equal(sent.length, 1)
  assert.deepEqual(sent[0], { KernelBrowser: { command: { op: "restart" } } })
  assert.equal(kernel.frames.map(frame => frame.request).filter(request => "RestartKernel" in request).length, 1, "and the bare restart asked the kernel to restart")
})

test("kernels without an agent credential, or with an explicit --socket, still uses the grant socket", async () => {
  const grantSocket = await startFakeKernel((socket, frame) => {
    if ("RelayStatus" in frame.request) return replyWith(socket, frame, relayStatus(["kernel_gateway_v1"]))
    replyWith(socket, frame, { response: { GatewayKernelsListed: { kernels: [] } } })
  })
  const printed: string[] = [], log = console.log
  console.log = (line: string) => { printed.push(line) }
  try {
    await runKernelsCommand(["kernels", "--socket", grantSocket.path])
    assert.ok(requestNames(grantSocket.frames).includes("ListGatewayKernels"))
  } finally { console.log = log; await grantSocket.close() }
})

test("a process the kernel cannot confirm, inside an agent's shell, distinguishes missing token from grant-socket path", () => {
  const kernelText = "The kernel could not confirm this process or its host ancestry (for example, an ancestor process could not be inspected due to sandbox confinement, non-dumpable or hidden process visibility, or kernel shutdown); access has not changed. Run this command from an ordinary host shell outside that confinement, pass --holder-pid with a visible host ancestor PID, or connect through an authenticated kernel endpoint."
  const unconfirmed = () => failureOf(new LocalIpcError("handle kernel response", kernelText, "kernel_access_unconfirmed"))
  const names = ["CHARIOX_KERNEL_URL", "CHARIOX_KERNEL_STATE_CONFINED", "CHARIOX_AGENT_CLI_TOKEN"] as const
  const previous = names.map(name => process.env[name])
  try {
    for (const name of names) delete process.env[name]
    // Not in an agent's shell: the kernel's own words stand.
    assert.equal(unconfirmed().message, kernelText)
    // An agent's shell (the kernel's endpoint is named, or the process is confined) with no agent credential.
    for (const agentShell of [{ CHARIOX_KERNEL_URL: "ws://127.0.0.1:43118" }, { CHARIOX_KERNEL_STATE_CONFINED: "1" }]) {
      for (const name of names) delete process.env[name]
      Object.assign(process.env, agentShell)
      const failure = unconfirmed()
      assert.equal(failure.code, "kernel_access_unconfirmed")
      assert.match(failure.message, /agent's own shell/)
      assert.match(failure.message, /CHARIOX_AGENT_CLI_TOKEN/)
      assert.match(failure.message, /chariox access request/)
      assert.doesNotMatch(failure.message, /retry/i, "retrying cannot help here")
    }
    // Row 771: when CHARIOX_AGENT_CLI_TOKEN is present in an agent's shell, the refusal names the Unix grant
    // socket path instead of falsely claiming the token is missing.
    for (const agentShell of [
      { CHARIOX_KERNEL_URL: "ws://127.0.0.1:43118", CHARIOX_AGENT_CLI_TOKEN: "agent-token-present" },
      { CHARIOX_KERNEL_STATE_CONFINED: "1", CHARIOX_AGENT_CLI_TOKEN: "agent-token-present" },
    ]) {
      for (const name of names) delete process.env[name]
      Object.assign(process.env, agentShell)
      const failure = unconfirmed()
      assert.equal(failure.code, "kernel_access_unconfirmed")
      assert.match(failure.message, /Unix grant socket/)
      assert.doesNotMatch(failure.message, /without that agent's credential/i)
      assert.doesNotMatch(failure.message, /retry/i)
    }
  } finally {
    names.forEach((name, index) => { if (previous[index] === undefined) delete process.env[name]; else process.env[name] = previous[index] })
  }
})

test("a job without a kernel credential is told so instead of to start the kernel", () => {
  const names = ["CHARIOX_KERNEL_JOB", "CHARIOX_KERNEL_URL", "CHARIOX_KERNEL_STATE_CONFINED"] as const
  const previous = names.map(name => process.env[name])
  const refused = () => failureOf(new LocalIpcError("connect kernel websocket", "Unexpected server response: 401", "authentication_failed"))
  const unreachable = () => failureOf(new LocalIpcError("connect kernel websocket", "connect ECONNREFUSED 127.0.0.1:43118", "connection_closed", true))
  const undiscovered = () => failureOf(new CommandFailure("kernel_unreachable", "No Chariox kernel is running for this user."))
  try {
    for (const name of names) delete process.env[name]
    // Not a job: the usual advice stands.
    assert.match(refused().message, /start the kernel/)
    process.env.CHARIOX_KERNEL_JOB = "1"
    // A job the kernel gave no credential: whatever fails, the job is told it has none.
    for (const failure of [refused(), unreachable(), undiscovered()]) {
      assert.equal(failure.code, "kernel_unreachable")
      assert.match(failure.message, /This job has no kernel credential/)
      assert.doesNotMatch(failure.message, /start the kernel/)
    }
    // A job with a credential the kernel refused: its run or job ended.
    process.env.CHARIOX_KERNEL_URL = "ws://127.0.0.1:43118"
    assert.match(refused().message, /This job has no kernel credential/)
    // A job with a credential whose kernel is down is told to start it.
    assert.match(unreachable().message, /start the kernel/)
  } finally {
    names.forEach((name, index) => { if (previous[index] === undefined) delete process.env[name]; else process.env[name] = previous[index] })
  }
})

// The actual CLI entry and websocket timer must distinguish a typed kernel deadline
// from uncertain output after a dropped connection.
const execThroughFakeKernel = async (timeoutSeconds: number, onRead: (socket: WebSocket, frame: FakeKernelFrame, timeoutMs: number) => void) => {
  const operations: string[] = []
  let timeoutMs = 0
  const kernel = await startFakeKernel((socket, frame) => {
    if ("RelayStatus" in frame.request) return replyWith(socket, frame, relayStatus(["kernel_gateway_v1"]))
    if ("ListGatewayKernels" in frame.request) return replyWith(socket, frame, { response: { GatewayKernelsListed: { kernels: [] } } })
    assert.ok("RunCommand" in frame.request, "exec uses only the unified command family")
    const body = frame.request.RunCommand as { target: unknown; operation: { operation: string; timeout_ms?: number } }
    assert.deepEqual(body.target, { kind: "kernel" })
    const operation = body.operation.operation
    operations.push(operation)
    const answer = (result: unknown) => replyWith(socket, frame, { response: { RunCommand: { result } } })
    if (operation === "exec_open") {
      timeoutMs = body.operation.timeout_ms ?? 0
      return answer({ result: "exec_opened", exec_id: "exec-1" })
    }
    if (operation === "exec_read") return onRead(socket, frame, timeoutMs)
    if (operation === "exec_stdin_close") return answer({ result: "exec_input", next_offset: 0 })
    assert.equal(operation, "exec_close")
    answer({ result: "exec_closed" })
  })
  const written: string[] = []
  const write = process.stderr.write.bind(process.stderr)
  process.stderr.write = ((chunk: string) => { written.push(String(chunk)); return true }) as typeof process.stderr.write
  const code = process.exitCode
  const started = Date.now()
  try {
    await runKernelsCommand(["exec", "--kernel", "b3", "--timeout", String(timeoutSeconds), "--stdin-file", "input.bin", "--socket", kernel.path, "--", "sleep", "40"])
  } finally { process.stderr.write = write; process.exitCode = code; await kernel.close() }
  return { operations, timeoutMs, stderr: written.join(""), seconds: (Date.now() - started) / 1000 }
}

test("exec: a command still running at --timeout reports the kernel stop and collects it", async () => {
  const timedOut = (socket: WebSocket, frame: FakeKernelFrame, timeoutMs: number) => setTimeout(() => replyWith(socket, frame, {
    response: { RunCommand: { result: { result: "exec_output", output: { chunks: [], next_cursor: 0,
      outcome: { kind: "timed_out", timeout_ms: timeoutMs, exit: { kind: "signaled", signal: 15 } },
    } } } },
  }), timeoutMs + 150)
  const run = await execThroughFakeKernel(1, timedOut)
  assert.equal(run.timeoutMs, 1000)
  assert.match(run.stderr, /exec_timed_out/)
  assert.match(run.stderr, /didn't finish in 1 s and was stopped/)
  assert.doesNotMatch(run.stderr, /kernel_connection_lost|next_step/)
  assert.deepEqual(run.operations.filter(op => op !== "exec_stdin_close"), ["exec_open", "exec_read", "exec_close"])
})

test("exec: a dropped output connection keeps the admitted command resumable", async () => {
  const run = await execThroughFakeKernel(1, socket => socket.terminate())
  assert.match(run.stderr, /kernel_connection_lost/)
  assert.match(run.stderr, /"exec_id":"exec-1"/)
  assert.match(run.stderr, /resume this command with RunCommand exec_read/)
  assert.ok(!run.operations.includes("exec_close"), "an uncertain command is not restarted or discarded")
})

// Row 490: the list is the kernel's answer as it is: protocol and update state per kernel, null for a kernel too old
// to report one, no client logic and no error text.
test("kernels prints each kernel's protocol and update state exactly as the kernel listed them", async () => {
  const listed = [
    { name: "b3", kernel_id: "k-b3", label: "b3", machine_id: "m-b3", machine_alias: null, status: "online", last_seen_ms: 1, gateway_ready: true, via: "hosted", protocol: 1015, update: "current" },
    { name: "old", kernel_id: "k-old", label: "old", machine_id: "m-old", machine_alias: "old", status: "offline", last_seen_ms: 2, gateway_ready: false, via: "hosted", protocol: null, update: "update_needed" },
  ]
  const kernel = await startFakeKernel((socket, frame) => {
    if ("RelayStatus" in frame.request) return replyWith(socket, frame, relayStatus(["kernel_gateway_v1"]))
    replyWith(socket, frame, { response: { GatewayKernelsListed: { kernels: listed } } })
  })
  const printed: string[] = [], log = console.log
  console.log = (line: string) => { printed.push(line) }
  try {
    await runKernelsCommand(["kernels", "--socket", kernel.path])
  } finally { console.log = log; await kernel.close() }
  assert.equal(printed.length, 1)
  const { kernels } = JSON.parse(printed[0]!) as { kernels: typeof listed }
  assert.deepEqual(kernels, listed)
  assert.equal(kernels[1]!.protocol, null)
  assert.equal(kernels[1]!.update, "update_needed")
})

test("workspace binary output resumes through a fresh websocket without creating a Room", async () => {
  const cursors: number[] = []
  const chunks: Buffer[] = []
  const kernel = await startFakeKernel((socket, frame) => {
    if ("RelayStatus" in frame.request) return replyWith(socket, frame, relayStatus(["kernel_gateway_v1"]))
    if ("ListGatewayKernels" in frame.request) return replyWith(socket, frame, { response: { GatewayKernelsListed: { kernels: [] } } })
    assert.ok("RunCommand" in frame.request)
    const command = frame.request.RunCommand as { target: unknown; operation: Record<string, unknown> }
    assert.deepEqual(command.target, { kind: "kernel" })
    const op = command.operation
    const answer = (result: unknown) => replyWith(socket, frame, { response: { RunCommand: { result } } })
    if (op.operation === "exec_open") {
      assert.equal(op.directory, "/workspace")
      return answer({ result: "exec_opened", exec_id: "socket-recovery" })
    }
    if (op.operation === "exec_stdin_close") return answer({ result: "exec_input", next_offset: 0 })
    if (op.operation === "exec_close") return answer({ result: "exec_closed" })
    assert.equal(op.operation, "exec_read")
    cursors.push(Number(op.after_cursor))
    if (cursors.length === 2) return socket.terminate()
    const first = cursors.length === 1
    answer({ result: "exec_output", output: {
      chunks: [{ cursor: first ? 1 : 2, stream: "stdout", data_base64: (first ? Buffer.from([0, 255]) : Buffer.from([13, 10])).toString("base64") }],
      next_cursor: first ? 1 : 2, outcome: first ? null : { kind: "exited", code: 23 },
    } })
  })
  const stdout = new Writable({ write(bytes: Buffer, _encoding, done) { chunks.push(Buffer.from(bytes)); done() } })
  try {
    assert.equal(await withKernel({ socket: kernel.path, kernel: "b3", timeoutSeconds: 2 }, send => runExec(
      { workspace: "/workspace", command: ["/bin/cat"], timeoutSeconds: 10 }, send,
      { stdin: undefined, stdout, stderr: stdout },
    )), 23)
    assert.deepEqual(cursors, [0, 1, 1])
    assert.deepEqual(Buffer.concat(chunks), Buffer.from([0, 255, 13, 10]))
    assert.equal(kernel.frames.filter(frame => (frame.request.RunCommand as { operation?: { operation?: string } } | undefined)?.operation?.operation === "exec_open").length, 1)
    assert.ok(kernel.frames.every(frame => !('CreateSession' in frame.request) && !('EndSession' in frame.request)))
  } finally { await kernel.close() }
})


for (const args of [["--session", "room"], ["--workspace", "/workspace"]]) test(`exec sends EOF for interactive stdin on ${args[0]}`, async () => {
  const input = new PassThrough() as PassThrough & { isTTY: boolean }
  input.isTTY = true
  const saved = Object.getOwnPropertyDescriptor(process, "stdin")!
  Object.defineProperty(process, "stdin", { configurable: true, value: input })
  let closed = false
  const waiting: [WebSocket, FakeKernelFrame][] = []
  const finish = (socket: WebSocket, frame: FakeKernelFrame) => replyWith(socket, frame, { response: { RunCommand: {
    result: { result: "exec_output", output: { chunks: [], next_cursor: 0, outcome: { kind: "exited", code: 0 } } },
  } } })
  const kernel = await startFakeKernel((socket, frame) => {
    const request = frame.request.RunCommand as { operation: { operation: string } }
    assert.ok(request)
    const op = request.operation.operation
    const answer = (result: unknown) => replyWith(socket, frame, { response: { RunCommand: { result } } })
    if (op === "exec_open") return answer({ result: "exec_opened", exec_id: "tty" })
    if (op === "exec_stdin_close") {
      closed = true
      answer({ result: "exec_input", next_offset: 0 })
      for (const [reader, pending] of waiting) finish(reader, pending)
      return
    }
    if (op === "exec_read") { if (closed) finish(socket, frame); else waiting.push([socket, frame]); return }
    assert.equal(op, "exec_close")
    answer({ result: "exec_closed" })
  })
  const code = process.exitCode
  let timer: NodeJS.Timeout | undefined
  try {
    const running = runKernelsCommand(["exec", ...args, "--socket", kernel.path, "--", "/bin/cat"])
    const completed = await Promise.race([running.then(() => true), new Promise<boolean>(resolve => { timer = setTimeout(() => resolve(false), 500) })])
    clearTimeout(timer)
    // The old path is drained before asserting so a RED leaves no live input/socket.
    if (!completed) input.end()
    await running
    assert.ok(completed, "an interactive stdin stream is not awaited by a command reading EOF")
    assert.ok(closed)
  } finally {
    clearTimeout(timer)
    input.destroy()
    Object.defineProperty(process, "stdin", saved)
    process.exitCode = code
    await kernel.close()
  }
})

test("a stalled connection-loss probe still settles within the request timeout", async () => {
  const kernel = await startFakeKernel((socket, frame) => {
    if ("Ping" in frame.request) socket.terminate()
    // Leave ListGatewayKernels unanswered to simulate a stalled kernel during probe.
  })
  let guard: NodeJS.Timeout | undefined
  try {
    const settled = await Promise.race([
      sendRequest({ Ping: {} }, { socket: kernel.path, timeoutSeconds: 0.2 })
        .then(() => "resolved", error => failureOf(error).code),
      new Promise<string>(resolve => { guard = setTimeout(() => resolve("hung"), 1000) }),
    ])
    assert.equal(settled, "kernel_connection_lost")
  } finally {
    clearTimeout(guard)
    await kernel.close()
  }
})

test("row 11: kernels list --all, kernels unlink, and kernels undo-unlink route to CloudAccountKernels", async () => {
  const kernels = [
    { target_id: "t-online", kernel_id: "k-online", name: "Home", status: "online", last_seen_at: "2026-12-11T06:00:00.000Z" },
    { target_id: "t-offline", kernel_id: "k-offline", name: "Lab", status: "offline", last_seen_at: "2026-12-10T06:00:00.000Z" },
    { target_id: "t-pending", kernel_id: "k-pending", name: "Old", status: "pending_removal", last_seen_at: "2026-12-09T06:00:00.000Z", removed_at: "2026-12-11T05:00:00.000Z", undo_until: "2026-12-12T05:00:00.000Z" },
  ]
  const kernel = await startFakeKernel((socket, frame) => {
    const req = frame.request.CloudAccountKernels as { action: string; target_id?: string } | undefined
    if (req?.action === "list") return replyWith(socket, frame, { response: { AccountKernelsListed: { kernels } } })
    if (req?.action === "unlink") return replyWith(socket, frame, { response: { AccountKernelUnlinked: { target_id: req.target_id, removed_at: "2026-12-11T06:00:00.000Z", undo_until: "2026-12-12T06:00:00.000Z" } } })
    if (req?.action === "undo_unlink") return replyWith(socket, frame, { response: { AccountKernelRemovalUndone: { target_id: req.target_id } } })
    if ("ListGatewayKernels" in frame.request) return replyWith(socket, frame, { response: { GatewayKernelsListed: { kernels: [{ name: "Home" }] } } })
    throw new Error(`unexpected request: ${JSON.stringify(frame.request)}`)
  })
  const printed: string[] = []
  const errors: string[] = []
  const savedLog = console.log
  const savedErr = process.stderr.write.bind(process.stderr)
  const savedCode = process.exitCode
  console.log = (line: string) => { printed.push(line) }
  process.stderr.write = ((chunk: string | Uint8Array) => { errors.push(String(chunk)); return true }) as typeof process.stderr.write
  try {
    process.exitCode = undefined
    await runKernelsCommand(["kernels", "list", "--all", "--socket", kernel.path])
    assert.equal(process.exitCode, undefined, `stderr: ${errors.join("")}`)
    assert.deepEqual(JSON.parse(printed.pop()!), { kernels })

    await runKernelsCommand(["kernels", "--all", "--socket", kernel.path])
    assert.equal(process.exitCode, undefined, `stderr: ${errors.join("")}`)
    assert.deepEqual(JSON.parse(printed.pop()!), { kernels })

    await runKernelsCommand(["kernels", "list", "--socket", kernel.path])
    assert.equal(process.exitCode, undefined, `stderr: ${errors.join("")}`)
    assert.deepEqual(JSON.parse(printed.pop()!), { kernels: [{ name: "Home" }] })

    await runKernelsCommand(["kernels", "unlink", "t-offline", "--socket", kernel.path])
    assert.equal(process.exitCode, undefined, `stderr: ${errors.join("")}`)
    assert.deepEqual(JSON.parse(printed.pop()!), {
      target_id: "t-offline",
      removed_at: "2026-12-11T06:00:00.000Z",
      undo_until: "2026-12-12T06:00:00.000Z",
    })

    await runKernelsCommand(["kernels", "undo-unlink", "t-offline", "--socket", kernel.path])
    assert.equal(process.exitCode, undefined, `stderr: ${errors.join("")}`)
    assert.deepEqual(JSON.parse(printed.pop()!), { target_id: "t-offline" })

    // Missing target ID fails with usage error (exit 2).
    errors.length = 0
    await runKernelsCommand(["kernels", "unlink", "--socket", kernel.path])
    assert.equal(process.exitCode, 2)
    assert.match(errors.join(""), /usage/i)
  } finally {
    console.log = savedLog
    process.stderr.write = savedErr
    process.exitCode = savedCode
    await kernel.close()
  }
})

test("row 1486: exec --stdin streams chunks live before EOF and past 64 KiB instead of buffering", async () => {
  const input = new PassThrough()
  const received: Buffer[] = []
  const stdoutChunks: Buffer[] = []
  let resolveFirstWrite!: () => void
  const firstWrite = new Promise<void>(resolve => { resolveFirstWrite = resolve })
  let resolveStdinClosed!: () => void
  const stdinClosed = new Promise<void>(resolve => { resolveStdinClosed = resolve })
  let accepted = 0
  let cursor = 0
  const pendingOutput: { stream: "stdout"; data: Buffer }[] = []
  let wakeRead: (() => void) | undefined

  const kernel = await startFakeKernel((socket, frame) => {
    assert.ok("RunCommand" in frame.request)
    const command = frame.request.RunCommand as { target: unknown; operation: Record<string, unknown> }
    assert.deepEqual(command.target, { kind: "kernel" })
    const op = command.operation
    const answer = (result: unknown) => replyWith(socket, frame, { response: { RunCommand: { result } } })
    switch (op.operation) {
      case "exec_open":
        return answer({ result: "exec_opened", exec_id: "exec-stream-1486" })
      case "exec_write": {
        const bytes = Buffer.from(op.data_base64 as string, "base64")
        assert.equal(op.offset, accepted)
        accepted += bytes.length
        received.push(bytes)
        pendingOutput.push({ stream: "stdout", data: bytes })
        if (received.length === 1) resolveFirstWrite()
        wakeRead?.(); wakeRead = undefined
        return answer({ result: "exec_input", next_offset: accepted })
      }
      case "exec_stdin_close":
        assert.equal(op.offset, accepted)
        resolveStdinClosed()
        wakeRead?.(); wakeRead = undefined
        return answer({ result: "exec_input", next_offset: accepted })
      case "exec_read": {
        const respond = (done: boolean) => {
          const chunks = pendingOutput.splice(0).map(item => ({ cursor: ++cursor, stream: item.stream, data_base64: item.data.toString("base64") }))
          answer({ result: "exec_output", output: { chunks, next_cursor: cursor, outcome: done ? { kind: "exited", code: 0 } : null } })
        }
        if (pendingOutput.length > 0) return respond(false)
        void Promise.race([
          stdinClosed.then(() => true),
          new Promise<false>(resolve => { wakeRead = () => resolve(false) }),
        ]).then(done => respond(done && pendingOutput.length === 0))
        return
      }
      case "exec_close":
        return answer({ result: "exec_closed" })
      default:
        assert.fail(`unexpected operation: ${String(op.operation)}`)
    }
  })

  const stdinDesc = Object.getOwnPropertyDescriptor(process, "stdin")!
  const savedOut = process.stdout.write.bind(process.stdout)
  const savedErr = process.stderr.write.bind(process.stderr)
  const savedCode = process.exitCode
  const stderrChunks: string[] = []
  Object.defineProperty(process, "stdin", { configurable: true, get: () => input })
  process.stdout.write = ((chunk: string | Uint8Array, cb?: (err?: Error | null) => void) => {
    stdoutChunks.push(Buffer.isBuffer(chunk) ? Buffer.from(chunk) : Buffer.from(chunk))
    if (typeof cb === "function") cb(null)
    return true
  }) as typeof process.stdout.write
  process.stderr.write = ((chunk: string | Uint8Array) => { stderrChunks.push(String(chunk)); return true }) as typeof process.stderr.write

  try {
    process.exitCode = undefined
    const running = runKernelsCommand(["exec", "--stdin", "--timeout", "5", "--socket", kernel.path, "--", "cat"])
    const first = Buffer.from("chunk-1-before-eof\n")
    input.write(first)
    // Stdin is still open: exec_open and exec_write must arrive immediately without waiting for EOF.
    const streamedBeforeEof = await Promise.race([
      firstWrite.then(() => true),
      new Promise<false>(resolve => setTimeout(() => resolve(false), 1000)),
    ])
    if (!streamedBeforeEof) input.end()
    assert.equal(streamedBeforeEof, true, `exec --stdin buffered until EOF instead of streaming; stderr=${stderrChunks.join("")}`)
    assert.deepEqual(Buffer.concat(received), first)

    // Stream a second chunk larger than the old 64 KiB inline cap and then close stdin.
    const large = Buffer.alloc(80 * 1024, 0x78)
    input.end(large)
    await running
    assert.equal(process.exitCode, 0, `stderr: ${stderrChunks.join("")}`)
    assert.equal(Buffer.concat(received).length, first.length + large.length)
    assert.deepEqual(Buffer.concat(stdoutChunks), Buffer.concat([first, large]))
  } finally {
    Object.defineProperty(process, "stdin", stdinDesc)
    process.stdout.write = savedOut
    process.stderr.write = savedErr
    process.exitCode = savedCode
    input.destroy()
    await kernel.close()
  }
})

test("row 1486: exec --stdin exits cleanly and destroys open stdin when the remote command finishes early", async () => {
  const input = new PassThrough()
  const kernel = await startFakeKernel((socket, frame) => {
    const command = frame.request.RunCommand as { operation: { operation: string } }
    const op = command.operation.operation
    const answer = (result: unknown) => replyWith(socket, frame, { response: { RunCommand: { result } } })
    if (op === "exec_open") return answer({ result: "exec_opened", exec_id: "exec-early-1486" })
    if (op === "exec_read") return answer({ result: "exec_output", output: { chunks: [], next_cursor: 0, outcome: { kind: "exited", code: 0 } } })
    if (op === "exec_close") return answer({ result: "exec_closed" })
    answer({ result: "exec_input", next_offset: 0 })
  })
  const stdinDesc = Object.getOwnPropertyDescriptor(process, "stdin")!
  const savedCode = process.exitCode
  Object.defineProperty(process, "stdin", { configurable: true, get: () => input })
  try {
    process.exitCode = undefined
    const finished = await Promise.race([
      runKernelsCommand(["exec", "--stdin", "--timeout", "5", "--socket", kernel.path, "--", "true"]).then(() => true),
      new Promise<false>(resolve => setTimeout(() => resolve(false), 1000)),
    ])
    if (!finished) input.end()
    assert.equal(finished, true, "exec --stdin must not block waiting for stdin EOF when the remote command exits early")
    assert.equal(process.exitCode, 0)
    assert.equal(input.destroyed, true)
  } finally {
    Object.defineProperty(process, "stdin", stdinDesc)
    process.exitCode = savedCode
    input.destroy()
    await kernel.close()
  }
})
