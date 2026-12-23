// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import type { RoomSharedDisplayBinding } from "./room-display-types.js"
import type { UserAppKernelClient } from "./app-client.js"
import { connectRoomSharedDisplay } from "./browser-room-shared-display.js"

const binding: RoomSharedDisplayBinding = {
  generation: 1,
  subscription_id: "room-display-perf",
  codec: "avc1.420033",
  bitrate: 8_000_000,
  device_scale_factor: 2,
  source: {
    kind: "desktop",
    surface_id: "slice:perf",
    generation: "desktop-perf",
    width: 1920,
    height: 1080,
  },
}

const settle = async (check: () => boolean) => {
  for (let i = 0; i < 100 && !check(); i += 1) await new Promise((resolve) => setTimeout(resolve, 2))
  assert.ok(check())
}

test("connectRoomSharedDisplay deduplicates connected state and unchanged canvas dataset writes across video frames", async () => {
  const states: Array<{ status: string; message: string; retry: string }> = []
  const frames: Array<{ width: number; height: number }> = []
  const listeners = new Set<(event: unknown) => void>()
  const datasetWrites: Record<string, number> = {}
  const backingDataset: Record<string, string | undefined> = {}
  const dataset = new Proxy(backingDataset, {
    set(target, prop, value) {
      const key = String(prop)
      datasetWrites[key] = (datasetWrites[key] ?? 0) + 1
      target[key] = String(value)
      return true
    },
  })

  let emitFrame: ((seq: number) => void) | undefined
  const client = {
    localDaemonProtocolVersion: 535,
    resumeBrowserDisplay: async () => ({
      binding: { ...binding, subscription_id: "room-display-perf-2", resumed: true },
      release: async () => {},
      activate: async () => {},
    }),
    send: async <T>(): Promise<T> => ({ KernelBrowser: { result: binding } }) as T,
    onKernelEvent: (fn: (event: unknown) => void) => {
      listeners.add(fn)
      return () => { listeners.delete(fn) }
    },
    registerBrowserDisplay: async () => async () => {},
  } as unknown as UserAppKernelClient
  const canvas = {
    dataset,
    ownerDocument: { location: { href: "https://app.example/" } },
  } as unknown as HTMLCanvasElement

  let attachCount = 0
  const load = async () => ({
    attachBrowserDisplay: async (_canvas: unknown, _transport: unknown, _target: unknown, options: {
      onPresented: (frame: { width: number; height: number; sequence: number; subscription_id: string; kind: string }) => void
      onResumeHint: (hint: unknown) => void
    }) => {
      attachCount += 1
      const streamId = attachCount === 1 ? "room-display-perf" : "room-display-perf-2"
      return {
        error: null,
        start() {
          emitFrame = (sequence: number) => {
            options.onPresented({ width: 1920, height: 1080, sequence, subscription_id: streamId, kind: "video" })
          }
          for (let seq = 1; seq <= 20; seq += 1) emitFrame(seq)
        },
        async close(settings?: { preserveFrame?: boolean }) {
          options.onResumeHint(settings?.preserveFrame
            ? {
                subscription_id: streamId,
                generation: 1,
                targetKey: "k",
                desktop: true,
                device_scale_factor: 2,
                expiresAt: performance.now() + 5000,
              }
            : null)
        },
      }
    },
  })

  const session = connectRoomSharedDisplay(
    {
      endpoint: {
        url: "wss://relay.example/",
        streamProtocol: "CXD1",
        streamId: binding.subscription_id,
        peerPublicKey: "worker-key",
        sharedDisplay: binding,
      },
      sharedClient: async () => client,
      canvas,
      onState: (s) => states.push(s),
      onFrame: (f) => frames.push(f),
    },
    load,
  )

  try {
    await settle(() => frames.length === 20)
    const connectedCount = states.filter((s) => s.status === "connected").length
    assert.equal(connectedCount, 1, "steady-state video frames must emit connected state once, not per frame")
    assert.equal(datasetWrites.displayStreamId, 1, "unchanged displayStreamId must not be rewritten every frame")
    assert.equal(datasetWrites.displayKind, 1, "unchanged displayKind must not be rewritten every frame")
    assert.equal(datasetWrites.paintMode, 1, "unchanged paintMode must not be rewritten every frame")
    assert.equal(datasetWrites.displaySequence, 20, "displaySequence updates on every frame")

    // Transport loss triggers reconnect and re-emits connected once after recovery.
    for (const listener of listeners) listener({ event: "display_transport_lost", message: "closed" })
    await settle(() => frames.length === 40)
    assert.equal(
      states.filter((s) => s.status === "connected").length,
      2,
      "reconnecting must emit connected once more on the first resumed frame",
    )
    assert.equal(datasetWrites.displayStreamId, 2, "displayStreamId updates once when stream id changes")
    assert.equal(datasetWrites.paintMode, 1, "paintMode stays video and needs no redundant DOM write")
  } finally {
    await session.close()
  }
})
