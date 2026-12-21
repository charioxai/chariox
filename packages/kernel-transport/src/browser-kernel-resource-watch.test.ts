// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { BrowserKernelClient, type BrowserKernelBootstrap } from "./browser-kernel-client.js"
import { relayCommandEnvelopeMinimumProtocolVersion } from "./browser-kernel-request-sender.js"
import {
  createRelayKeypair,
  decryptRelayPayload,
  encryptRelayPayloadWithKeypair,
  type EncryptedRelayPayload,
  type RelayKeypair,
} from "./relay-crypto.js"

// A direct carrier admits each lane as its own data channel, and the kernel keeps one
// subscription registry per channel (transport/relay_client/local_browser/session.rs):
// a watch is answered only on the channel that holds its subscription.
test("a resource watch travels on the channel that holds the resource subscription", async () => {
  const kernel = await FakeDirectKernel.create()
  const restore = installBrowser(kernel)
  const client = new BrowserKernelClient(bootstrap())
  try {
    const refused = await client.watchKernelResources([
      { resource: "file_changes", params: { paths: ["/work"] }, known_revision: null },
    ])
    assert.deepEqual(refused, [])
    assert.equal(kernel.watchChannel, kernel.subscriptionChannel, "the watch rides the subscription's channel")
    assert.notEqual(kernel.subscriptionChannel, "control")
    assert.deepEqual(kernel.refusals, [])
  } finally {
    await client.close()
    restore()
  }
})

test("a resource watch is replaced on the same channel by the next watch set", async () => {
  const kernel = await FakeDirectKernel.create()
  const restore = installBrowser(kernel)
  const client = new BrowserKernelClient(bootstrap())
  try {
    await client.watchKernelResources([{ resource: "file_changes", params: { paths: ["/a"] }, known_revision: null }])
    await client.watchKernelResources([{ resource: "file_changes", params: { paths: ["/b"] }, known_revision: null }])
    assert.equal(kernel.watchCount, 2)
    assert.equal(kernel.channelsOpened("inventory_event"), 1, "one inventory channel serves the subscription and every watch")
    assert.deepEqual(kernel.refusals, [])
  } finally {
    await client.close()
    restore()
  }
})

function bootstrap(): BrowserKernelBootstrap {
  return {
    relayUrl: "wss://fake-relay.test/socket",
    relayToken: "test-relay-token",
    relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
    target: {
      kernelRef: "kernel-watch",
      daemonId: "daemon-watch",
      name: "watch",
      status: "online",
      localDaemonProtocolVersion: relayCommandEnvelopeMinimumProtocolVersion,
    },
  }
}

function installBrowser(kernel: FakeDirectKernel): () => void {
  const globals = globalThis as unknown as { WebSocket: unknown; window?: unknown }
  const previousWebSocket = globals.WebSocket
  const previousWindow = globals.window
  FakeChannel.kernel = kernel
  globals.WebSocket = FakeChannel
  globals.window = {
    setTimeout: (callback: () => void, delayMs: number) => globalThis.setTimeout(callback, delayMs),
    clearTimeout: (timerId: number) => globalThis.clearTimeout(timerId),
    location: { hostname: "fake-relay.test" },
  }
  return () => {
    FakeChannel.kernel = null
    globals.WebSocket = previousWebSocket
    globals.window = previousWindow
  }
}

type Lane = "control" | "event" | "inventory_event"

class FakeDirectKernel {
  readonly refusals: string[] = []
  watchChannel: Lane | null = null
  subscriptionChannel: Lane | null = null
  watchCount = 0
  private readonly channels = new Set<FakeChannel>()

  private constructor(readonly keypair: RelayKeypair) {}

  static async create(): Promise<FakeDirectKernel> {
    return new FakeDirectKernel(await createRelayKeypair())
  }

  register(channel: FakeChannel): void { this.channels.add(channel) }

  channelsOpened(lane: Lane): number {
    return [...this.channels].filter(channel => channel.lane === lane).length
  }

  receive(channel: FakeChannel, frame: Record<string, unknown>): void {
    if (frame.kind === "client_connect") {
      channel.deliver({ kind: "client_connected", target: frame.target, daemon_public_key: this.keypair.publicKeyBase64 })
    } else if (frame.kind === "client_subscribe") {
      channel.lane = "inventory_event"
      channel.owned.add(String(frame.subscription_id))
      this.subscriptionChannel = "inventory_event"
      void this.answer(channel, String(frame.request_id), String(frame.client_public_key), {})
    } else if (frame.kind === "client_request") {
      channel.lane ??= "control"
      void this.request(channel, frame)
    }
  }

  private async request(channel: FakeChannel, frame: Record<string, unknown>): Promise<void> {
    const decoded = JSON.parse(await decryptRelayPayload(this.keypair.privateKey, frame.encrypted_request as EncryptedRelayPayload)) as {
      request: { WatchKernelResources?: { subscription_request_id: string } }
    }
    const watch = decoded.request.WatchKernelResources
    const requestId = String(frame.request_id)
    const publicKey = (frame.encrypted_request as EncryptedRelayPayload).sender_public_key
    if (!watch) return void this.answer(channel, requestId, publicKey, {})
    this.watchCount += 1
    if (!channel.owned.has(watch.subscription_request_id)) {
      this.refusals.push("kernel_resources_subscription_required")
      channel.deliver({
        kind: "client_response",
        request_id: requestId,
        encrypted_response: null,
        error: { code: "kernel_resources_subscription_required", message: "open a kernel_resources subscription with this id, then watch", retryable: false },
      })
      return
    }
    this.watchChannel = channel.lane
    await this.answer(channel, requestId, publicKey, { KernelResourcesWatched: { refused: [] } })
  }

  private async answer(channel: FakeChannel, requestId: string, publicKey: string, response: Record<string, unknown>): Promise<void> {
    channel.deliver({
      kind: "client_response",
      request_id: requestId,
      encrypted_response: await encryptRelayPayloadWithKeypair(publicKey, this.keypair, JSON.stringify(response)),
      error: null,
    })
  }
}

class FakeChannel {
  static readonly CONNECTING = 0
  static readonly OPEN = 1
  static readonly CLOSED = 3
  static kernel: FakeDirectKernel | null = null

  readyState = FakeChannel.CONNECTING
  lane: Lane | null = null
  readonly owned = new Set<string>()
  private readonly handlers = new Map<string, Set<(event: unknown) => void>>()

  constructor(readonly url: string) {
    FakeChannel.kernel?.register(this)
    queueMicrotask(() => {
      this.readyState = FakeChannel.OPEN
      this.emit("open", {})
    })
  }

  addEventListener(type: string, handler: (event: unknown) => void): void {
    this.handlers.set(type, (this.handlers.get(type) ?? new Set()).add(handler))
  }

  removeEventListener(type: string, handler: (event: unknown) => void): void {
    this.handlers.get(type)?.delete(handler)
  }

  send(payload: string): void {
    FakeChannel.kernel?.receive(this, JSON.parse(payload) as Record<string, unknown>)
  }

  close(): void {
    if (this.readyState === FakeChannel.CLOSED) return
    this.readyState = FakeChannel.CLOSED
    this.emit("close", { code: 1000, reason: "", wasClean: true })
  }

  deliver(frame: Record<string, unknown>): void {
    queueMicrotask(() => {
      if (this.readyState !== FakeChannel.CLOSED) this.emit("message", { data: JSON.stringify(frame) })
    })
  }

  private emit(type: string, event: unknown): void {
    for (const handler of [...(this.handlers.get(type) ?? [])]) handler(event)
  }
}
