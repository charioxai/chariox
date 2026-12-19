import assert from "node:assert/strict"
import { createServer } from "node:http"
import { mkdir, mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test } from "node:test"
import { WebSocketServer } from "ws"
import { LocalIpcClient, type LocalIpcError } from "./ipc.js"
import type { KernelEvent } from "./kernel-events.js"

test("a kernel subscription routes, resumes from the given event and surfaces frames and a later loss", async () => {
  const root = await mkdtemp(join(tmpdir(), "chx-unix-"))
  await mkdir(join(root, "run"), { mode: 0o700 })
  const path = join(root, "run", "k.sock")
  const server = createServer()
  const websocket = new WebSocketServer({ server })
  const frames: Record<string, unknown>[] = []
  websocket.on("connection", (socket) => {
    socket.on("message", (bytes) => {
      const frame = JSON.parse(String(bytes))
      frames.push(frame)
      socket.send(JSON.stringify({ type: "response", request_id: frame.request_id, kernel: "b3", response: { ok: true }, error: null }))
      socket.send(JSON.stringify({ type: "event", event_id: 8, kernel: "b3", event: { event: "client_catalog_changed", revision: 1 } }))
      socket.send(JSON.stringify({
        type: "response", request_id: frame.request_id, kernel: "b3", response: null,
        error: { code: "kernel_connection_lost", message: "Subscribe again with resume_from_event_id 8.", retryable: true },
      }))
    })
  })
  await new Promise<void>(resolve => server.listen(path, resolve))
  const ended: LocalIpcError[] = []
  const client = new LocalIpcClient(`ws+unix://${path}`, { kernel: "b3", onSubscriptionEnded: error => { ended.push(error) } })
  const seen: Array<[KernelEvent, unknown]> = []
  client.onKernelEvent((event, frame) => { seen.push([event, frame]) })
  try {
    await client.subscribeToKernelEvents("s-1", "att-1", { resumeFromEventId: 7 })
    await new Promise<void>(resolve => setTimeout(resolve, 100))
    assert.equal(frames.length, 1)
    assert.deepEqual([frames[0]!.type, frames[0]!.kernel, frames[0]!.resume_from_event_id], ["subscribe", "b3", 7])
    assert.deepEqual(seen, [[{ event: "client_catalog_changed", revision: 1 }, { type: "event", event_id: 8, kernel: "b3", event: { event: "client_catalog_changed", revision: 1 } }]])
    assert.deepEqual(ended.map(error => error.code), ["kernel_connection_lost"])
    assert.match(ended[0]!.message, /Subscribe again with resume_from_event_id 8\./)
  } finally {
    await client.close()
    for (const socket of websocket.clients) socket.terminate()
    await new Promise<void>(resolve => websocket.close(() => resolve()))
    await new Promise<void>(resolve => server.close(() => resolve()))
    await rm(root, { recursive: true, force: true })
  }
})

test("row 1428: typed attachment_not_found on subscribe or reconnect drops dead subscription without looping", async () => {
  const root = await mkdtemp(join(tmpdir(), "chx-unix-1428-"))
  await mkdir(join(root, "run"), { mode: 0o700 })
  const path = join(root, "run", "k.sock")
  const server = createServer()
  const websocket = new WebSocketServer({ server })
  const subscribedAttachments: string[] = []
  let mode: "reject_initial" | "accept_then_drop_then_reject" = "reject_initial"
  let seenOnSecondMode = 0
  websocket.on("connection", (socket) => {
    socket.on("message", (bytes) => {
      const frame = JSON.parse(String(bytes))
      if (frame.type !== "subscribe") return
      subscribedAttachments.push(String(frame.attachment_id))
      if (mode === "reject_initial") {
        socket.send(JSON.stringify({
          type: "response", request_id: frame.request_id, response: null,
          error: { code: "attachment_not_found", message: "attachment gone", retryable: false },
        }))
        return
      }
      seenOnSecondMode += 1
      if (seenOnSecondMode === 1) {
        socket.send(JSON.stringify({ type: "response", request_id: frame.request_id, response: { ok: true }, error: null }))
        setTimeout(() => socket.close(1011, "relay drop"), 20)
      } else {
        socket.send(JSON.stringify({
          type: "response", request_id: frame.request_id, response: null,
          error: { code: "attachment_not_found", message: "attachment gone", retryable: false },
        }))
      }
    })
  })
  await new Promise<void>(resolve => server.listen(path, resolve))

  try {
    // Case 1: initial subscribeToKernelEvents rejected with typed attachment_not_found must not arm a dead reconnect timer.
    const client1 = new LocalIpcClient(`ws+unix://${path}`)
    client1.onKernelEvent(() => {})
    try {
      await assert.rejects(
        client1.subscribeToKernelEvents("s-1", "att-stale-initial"),
        (error: unknown) => (error as { code?: unknown }).code === "attachment_not_found",
      )
      await new Promise<void>(resolve => setTimeout(resolve, 650))
      assert.deepEqual(subscribedAttachments, ["att-stale-initial"], "initial attachment_not_found must not schedule a reconnect retry on the dead attachment")
    } finally {
      await client1.close()
    }

    // Case 2: after socket drop, reconnect subscribe rejected with typed attachment_not_found (even with custom message) drops dead subscription and emits session_unavailable.
    mode = "accept_then_drop_then_reject"
    subscribedAttachments.length = 0
    const events: KernelEvent[] = []
    const client2 = new LocalIpcClient(`ws+unix://${path}`)
    client2.onKernelEvent((event) => { events.push(event) })
    try {
      await client2.subscribeToKernelEvents("s-1", "att-stale-reconnect")
      await new Promise<void>(resolve => setTimeout(resolve, 1_100))
      assert.deepEqual(subscribedAttachments, ["att-stale-reconnect", "att-stale-reconnect"], "must attempt resume once after drop, then stop on attachment_not_found")
      assert.equal(events.some(e => e.event === "session_unavailable"), true, "must emit session_unavailable so caller re-attaches")
    } finally {
      await client2.close()
    }
  } finally {
    for (const socket of websocket.clients) socket.terminate()
    await new Promise<void>(resolve => websocket.close(() => resolve()))
    await new Promise<void>(resolve => server.close(() => resolve()))
    await rm(root, { recursive: true, force: true })
  }
})
