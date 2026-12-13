// Row 994 (coordinator 17:22Z phone2 evidence): an owner Room background job inherits
// CHARIOX_KERNEL_JOB=1 + CHARIOX_AGENT_CLI_TOKEN=chx_job_... + CHARIOX_KERNEL_URL.
// Both untargeted requests and `--kernel <peer>` request/exec/watch must use that
// inherited job identity on CHARIOX_KERNEL_URL rather than the grant socket.
import assert from "node:assert/strict"
import type { AddressInfo } from "node:net"
import test, { after } from "node:test"
import { Writable } from "node:stream"
import { WebSocketServer } from "ws"
import { runKernelsCommand, sendRequest, withKernel } from "./kernels-command.js"
import { runKernelExec } from "./kernel-exec.js"
import { replyWith, startFakeKernel, type FakeKernelFrame } from "./fake-unix-kernel.test-support.js"

const refusal = (code: string) => ({ error: { code, message: `refused ${code}`, retryable: false } })
const JOB_TOKEN = "chx_job_exec-owner-994.signature"

const grantSocket = await startFakeKernel((socket, frame) => replyWith(socket, frame, refusal("kernel_access_not_covered")))
const authorizations: (string | undefined)[] = []
const seenFrames: FakeKernelFrame[] = []
let answer: (frame: FakeKernelFrame) => unknown = () => ({})
const own = new WebSocketServer({ host: "127.0.0.1", port: 0 })
own.on("connection", (socket, request) => {
  authorizations.push(request.headers.authorization)
  socket.on("message", bytes => {
    const frame = JSON.parse(String(bytes)) as FakeKernelFrame
    seenFrames.push(frame)
    replyWith(socket, frame, { response: answer(frame) })
  })
})
await new Promise<void>(resolve => own.once("listening", () => resolve()))
process.env.CHARIOX_KERNEL_JOB = "1"
process.env.CHARIOX_AGENT_CLI_TOKEN = JOB_TOKEN
process.env.CHARIOX_KERNEL_URL = `ws://127.0.0.1:${(own.address() as AddressInfo).port}`
process.env.CHARIOX_DAEMON_SOCKET = grantSocket.path
after(async () => {
  for (const client of own.clients) client.terminate()
  await new Promise<void>(resolve => own.close(() => resolve()))
  await grantSocket.close()
})

test("row 994: inherited job identity routes untargeted and --kernel request/exec over CHARIOX_KERNEL_URL", async () => {
  // 1. Untargeted `chariox kernels`
  answer = () => ({ GatewayKernelsListed: { kernels: [{ kernel_id: "phone-1", name: "mobian" }] } })
  const lines: string[] = []
  const origLog = console.log
  console.log = (line: string) => { lines.push(line) }
  try { await runKernelsCommand(["kernels"]) } finally { console.log = origLog }
  assert.equal(grantSocket.frames.length, 0, "untargeted kernels never touches grant socket")
  assert.ok(authorizations.every(header => header === `Bearer ${JOB_TOKEN}`))

  // 2. Targeted `chariox request --kernel mobian`
  seenFrames.length = 0
  authorizations.length = 0
  grantSocket.frames.length = 0
  answer = frame => {
    if (frame.type === "request" && "RelayStatus" in frame.request) {
      return { RelayStatus: { status: { daemon_id: "home-kernel", capabilities: ["kernel_gateway_v1"] } } }
    }
    return { DaemonHealth: { status: "ok" } }
  }
  const resp = await sendRequest({ GetDaemonHealth: {} }, { socket: undefined, kernel: "mobian", timeoutSeconds: 5 })
  assert.deepEqual(resp, { DaemonHealth: { status: "ok" } })
  assert.equal(grantSocket.frames.length, 0, "request --kernel never touches grant socket")
  assert.equal(seenFrames.find(f => f.type === "request" && "GetDaemonHealth" in f.request)?.kernel, "mobian")
  assert.ok(authorizations.every(header => header === `Bearer ${JOB_TOKEN}`))

  // 3. Targeted `chariox exec --kernel mobian`
  seenFrames.length = 0
  authorizations.length = 0
  grantSocket.frames.length = 0
  let readCount = 0
  answer = frame => {
    if (frame.type === "request" && "RelayStatus" in frame.request) {
      return { RelayStatus: { status: { daemon_id: "home-kernel", capabilities: ["kernel_gateway_v1"] } } }
    }
    if (frame.type === "request" && "RunCommand" in frame.request) {
      const op = (frame.request.RunCommand as { operation?: { operation?: string } })?.operation?.operation
      if (op === "exec_open") return { RunCommand: { result: { result: "exec_opened", exec_id: "exec-peer-994" } } }
      if (op === "exec_read") {
        readCount += 1
        return {
          RunCommand: {
            result: {
              result: "exec_output",
              output: {
                chunks: readCount === 1 ? [{ cursor: 1, stream: "stdout", data_base64: Buffer.from("JOB_EXEC_OK\n").toString("base64") }] : [],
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
  let stdout = ""
  const out = new Writable({ write(chunk, _enc, cb) { stdout += String(chunk); cb() } })
  const err = new Writable({ write(_chunk, _enc, cb) { cb() } })
  const code = await withKernel({ socket: undefined, kernel: "mobian", timeoutSeconds: 5 }, send =>
    runKernelExec({ command: ["/usr/bin/sha256sum", "/dev/null"], directory: undefined, timeoutSeconds: 5, input: null }, send, out, err),
  )
  assert.equal(code, 0)
  assert.equal(stdout, "JOB_EXEC_OK\n")
  assert.equal(grantSocket.frames.length, 0, "exec --kernel never touches grant socket")
  assert.equal(seenFrames.find(f => f.type === "request" && "RunCommand" in f.request)?.kernel, "mobian")
  assert.ok(authorizations.every(header => header === `Bearer ${JOB_TOKEN}`))
})
