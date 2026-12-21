// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { createServer } from "node:http"
import type { AddressInfo } from "node:net"
import type { Duplex } from "node:stream"
import test from "node:test"

import { openRelaySocket } from "./browser-relay-frame-transport.js"

// a relay selects exactly one subprotocol; a browser offering only a
// generation that relay lacks fails the handshake before any JSON exchange.
async function connect(selects: string | null): Promise<{ protocol: string } | { error: true }> {
  const sockets = new Set<Duplex>()
  const server = createServer()
  server.on("upgrade", (request, socket) => {
    sockets.add(socket)
    const offered = String(request.headers["sec-websocket-protocol"] ?? "").split(",").map(value => value.trim())
    const accept = createHash("sha1").update(String(request.headers["sec-websocket-key"]) + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest("base64")
    socket.write(["HTTP/1.1 101 Switching Protocols", "Upgrade: websocket", "Connection: Upgrade", `Sec-WebSocket-Accept: ${accept}`,
      ...(selects !== null && offered.includes(selects) ? [`Sec-WebSocket-Protocol: ${selects}`] : []), "", ""].join("\r\n"))
  })
  await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve))
  const socket = openRelaySocket(`ws://127.0.0.1:${(server.address() as AddressInfo).port}/relay`)
  try {
    return await new Promise((resolve) => {
      socket.addEventListener("open", () => resolve({ protocol: socket.protocol }), { once: true })
      socket.addEventListener("error", () => resolve({ error: true }), { once: true })
    })
  } finally {
    socket.close()
    for (const open of sockets) open.destroy()
    await new Promise<void>(resolve => server.close(() => resolve()))
  }
}

test("the browser connects to a relay selecting the current generation (98)", async () => {
  assert.deepEqual(await connect("chariox-relay-binary-v98"), { protocol: "chariox-relay-binary-v98" })
})

test("the browser connects to a relay selecting the previous generation (96)", async () => {
  assert.deepEqual(await connect("chariox-relay-binary-v96"), { protocol: "chariox-relay-binary-v96" })
})

test("a relay selecting neither generation is refused", async () => {
  assert.deepEqual(await connect(null), { error: true })
})
