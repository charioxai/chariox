// Row 614: an agent's shell has its own credential for the kernel's own endpoint. A process consumes that credential
// once for one endpoint (a second one is refused by design), so these cells share one endpoint and live in a file of
// their own: each test file runs in its own process.
import assert from "node:assert/strict"
import type { AddressInfo } from "node:net"
import test, { after } from "node:test"
import { WebSocketServer } from "ws"
import { runKernelsCommand, sendRequest, watchKernel, withKernel } from "./kernels-command.js"
import { runKernelExec } from "./kernel-exec.js"
import { Writable } from "node:stream"
import { runMachineCommand } from "./machine-command.js"
import { replyWith, startFakeKernel, type FakeKernelFrame } from "./fake-unix-kernel.test-support.js"

const refusal = (code: string) => ({ error: { code, message: `refused ${code}`, retryable: false } })
// Of a job: it names the job between run and signature. The command passes a credential on unread.
const TOKEN = "chx_act_run-1.exec-1.signature"

// The grant socket answers like a kernel that has not approved this process.
const grantSocket = await startFakeKernel((socket, frame) => replyWith(socket, frame, refusal("kernel_access_not_covered")))
// The kernel's own endpoint, which admits the run's credential.
const authorizations: (string | undefined)[] = []
const seen: string[] = []
const seenFrames: FakeKernelFrame[] = []
let answer: (frame: FakeKernelFrame) => unknown = () => ({})
const own = new WebSocketServer({ host: "127.0.0.1", port: 0 })
own.on("connection", (socket, request) => {
  authorizations.push(request.headers.authorization)
  socket.on("message", bytes => {
    const frame = JSON.parse(String(bytes)) as FakeKernelFrame
    seenFrames.push(frame)
    seen.push(frame.type === "subscribe" ? "subscribe" : Object.keys(frame.request)[0]!)
    replyWith(socket, frame, { response: answer(frame) })
  })
})
await new Promise<void>(resolve => own.once("listening", () => resolve()))
process.env.CHARIOX_AGENT_CLI_TOKEN = TOKEN
process.env.CHARIOX_KERNEL_URL = `ws://127.0.0.1:${(own.address() as AddressInfo).port}`
process.env.CHARIOX_DAEMON_SOCKET = grantSocket.path
after(async () => {
  for (const client of own.clients) client.terminate()
  await new Promise<void>(resolve => own.close(() => resolve()))
  await grantSocket.close()
})

async function printing(run: () => Promise<unknown>): Promise<string[]> {
  seen.length = 0
  seenFrames.length = 0
  authorizations.length = 0
  grantSocket.frames.length = 0
  const printed: string[] = [], log = console.log, code = process.exitCode
  console.log = (line: string) => { printed.push(line) }
  try { await run() } finally { console.log = log; process.exitCode = code }
  return printed
}

test("kernels from an agent's shell uses the agent credential on the kernel's own endpoint, not the grant socket", async () => {
  answer = () => ({ GatewayKernelsListed: { kernels: [{ kernel_id: "k1", name: "this" }] } })
  const printed = await printing(() => runKernelsCommand(["kernels"]))
  assert.deepEqual(seen, ["ListGatewayKernels"])
  assert.equal(authorizations[0], `Bearer ${TOKEN}`)
  assert.equal(grantSocket.frames.length, 0, "nothing is sent over the grant socket")
  assert.deepEqual(JSON.parse(printed.at(-1)!), { kernels: [{ kernel_id: "k1", name: "this" }] })
})

test("machine status from an agent's shell uses the agent credential, with no access grant", async () => {
  answer = () => ({ MachineAcquisition: { result: { kind: "machine", allocation_ref: "alloc-1", state: "ready" } } })
  const printed = await printing(() => runMachineCommand(["machine", "status", "alloc-1"]))
  assert.deepEqual(seen, ["MachineAcquisition"])
  assert.equal(authorizations[0], `Bearer ${TOKEN}`)
  assert.equal(grantSocket.frames.length, 0, "nothing is sent over the grant socket")
  assert.equal(JSON.parse(printed.join("\n")).state, "ready")
})

test("an explicit --socket still wins over the agent credential", async () => {
  await printing(() => runKernelsCommand(["kernels", "--socket", grantSocket.path]))
  assert.ok(grantSocket.frames.length > 0, "the named socket was used")
  assert.deepEqual(seen, [], "the agent endpoint was not used")
})

// Row 994: CLI --kernel <remote> from an agent shell uses the agent credential on the
// kernel's own endpoint (matching MCP chariox_kernel_request), never the ungranted Unix socket.
test("exec --kernel <remote> from an agent's shell routes through the agent credential, not the grant socket", async () => {
  seen.length = 0
  seenFrames.length = 0
  authorizations.length = 0
  grantSocket.frames.length = 0
  answer = frame => {
    if (frame.type === "request" && "RelayStatus" in frame.request) {
      return { RelayStatus: { status: { daemon_id: "local-kernel", capabilities: ["kernel_gateway_v1"] } } }
    }
    if (frame.type === "request" && "RunCommand" in frame.request) {
      const op = (frame.request.RunCommand as { operation: { operation: string } }).operation.operation
      if (op === "exec_open") return { RunCommand: { result: { result: "exec_opened", exec_id: "exec-994" } } }
      if (op === "exec_read") {
        return {
          RunCommand: {
            result: {
              result: "exec_output",
              output: {
                chunks: [{ cursor: 1, stream: "stdout", data_base64: Buffer.from("row994-ok\n").toString("base64") }],
                next_cursor: 1,
                outcome: { kind: "exited", code: 0 },
              },
            },
          },
        }
      }
      if (op === "exec_stdin_close") return { RunCommand: { result: { result: "exec_input", next_offset: 0 } } }
      if (op === "exec_close") return { RunCommand: { result: { result: "exec_closed" } } }
    }
    return {}
  }
  const stdoutChunks: string[] = []
  const stdout = new Writable({
    write(chunk, _encoding, callback) {
      stdoutChunks.push(String(chunk))
      callback()
    },
  })
  const directExit = await withKernel({ socket: undefined, kernel: "remote-b3", timeoutSeconds: 5 }, send =>
    runKernelExec({ command: ["echo", "row994-ok"], timeoutSeconds: 5 }, send, stdout))
  assert.equal(directExit, 0)
  assert.equal(stdoutChunks.join(""), "row994-ok\n")
  assert.equal(grantSocket.frames.length, 0, "nothing is sent over the grant socket")
  assert.equal(seen[0], "RelayStatus", "gateway capability is probed on the agent endpoint")
  assert.ok(seen.includes("RunCommand"), "RunCommand ran on the agent endpoint")
  assert.ok(authorizations.length >= 2 && authorizations.every(header => header === `Bearer ${TOKEN}`))
  const forwarded = seenFrames.filter(frame => frame.type === "request" && "RunCommand" in frame.request)
  assert.ok(forwarded.length > 0 && forwarded.every(frame => frame.kernel === "remote-b3"))

  // Also verify full CLI entry point (`chariox exec --kernel remote-b3 -- echo row994-ok`).
  seen.length = 0
  seenFrames.length = 0
  authorizations.length = 0
  grantSocket.frames.length = 0
  const previousCode = process.exitCode
  let cliExit: number | string | null | undefined
  try {
    await runKernelsCommand(["exec", "--kernel", "remote-b3", "--", "echo", "row994-ok"])
    cliExit = process.exitCode
  } finally {
    process.exitCode = previousCode
  }
  assert.equal(cliExit, 0)
  assert.equal(grantSocket.frames.length, 0, "CLI exec --kernel never touches the grant socket")
  assert.equal(seen[0], "RelayStatus")
  assert.ok(seen.includes("RunCommand"))
  assert.ok(authorizations.every(header => header === `Bearer ${TOKEN}`))
  assert.ok(seenFrames.filter(frame => frame.type === "request" && "RunCommand" in frame.request).every(frame => frame.kernel === "remote-b3"))
})

test("request and watch with --kernel <remote> from an agent's shell use the agent credential, while explicit --socket still wins", async () => {
  seen.length = 0
  seenFrames.length = 0
  authorizations.length = 0
  grantSocket.frames.length = 0
  answer = frame => {
    if (frame.type === "request" && "RelayStatus" in frame.request) {
      return { RelayStatus: { status: { daemon_id: "local-kernel", capabilities: ["kernel_gateway_v1"] } } }
    }
    return { DaemonHealth: { status: "ok" } }
  }
  const response = await sendRequest({ GetDaemonHealth: {} }, { socket: undefined, kernel: "remote-b3", timeoutSeconds: 5 })
  assert.deepEqual(response, { DaemonHealth: { status: "ok" } })
  assert.equal(grantSocket.frames.length, 0, "sendRequest --kernel never touches the grant socket")
  assert.equal(seenFrames.at(-1)?.kernel, "remote-b3")
  assert.ok(authorizations.every(header => header === `Bearer ${TOKEN}`))

  seen.length = 0
  seenFrames.length = 0
  authorizations.length = 0
  grantSocket.frames.length = 0
  answer = frame => {
    if (frame.type === "request" && "RelayStatus" in frame.request) {
      return { RelayStatus: { status: { daemon_id: "local-kernel", capabilities: ["kernel_gateway_v1"] } } }
    }
    if (frame.type === "subscribe") return { ok: true, subscription_id: "sub-994" }
    return {}
  }
  const watchPromise = watchKernel(
    { socket: undefined, kernel: "remote-b3", sessionId: "session-1", attachmentId: "att-1", from: null },
    () => undefined,
  )
  // Wait for subscribe frame on own endpoint, then terminate it to end watchKernel cleanly.
  await new Promise<void>(resolve => {
    const check = () => {
      if (seen.includes("subscribe")) resolve()
      else setTimeout(check, 10)
    }
    check()
  })
  for (const client of own.clients) client.terminate()
  await assert.rejects(watchPromise)
  assert.equal(grantSocket.frames.length, 0, "watchKernel never touches the grant socket")
  const subFrame = seenFrames.find(frame => frame.type === "subscribe")
  assert.equal(subFrame?.kernel, "remote-b3")
  assert.ok(authorizations.every(header => header === `Bearer ${TOKEN}`))

  seen.length = 0
  seenFrames.length = 0
  grantSocket.frames.length = 0
  await assert.rejects(
    sendRequest({ GetDaemonHealth: {} }, { socket: grantSocket.path, kernel: "remote-b3", timeoutSeconds: 5 }),
    (error: unknown) => error instanceof Error && /kernel_access_not_covered/.test(error.message),
  )
  assert.ok(grantSocket.frames.length > 0, "explicit --socket still wins with --kernel")
  assert.deepEqual(seen, [], "agent endpoint is not used when --socket is explicit")
})
