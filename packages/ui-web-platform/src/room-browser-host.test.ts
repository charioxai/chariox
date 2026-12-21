// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId, RoomBrowserBinding } from "@chariox/terminal-domain"
import { roomBrowserHost } from "./room-browser-host.js"
import type { BoundRoomBrowser } from "./room-browser-bound-host.js"

test("roomBrowserHost clears cached bound-host loader on transient import failure so subsequent openRoom calls recover", async () => {
  let loads = 0
  let opened = 0
  const fakeBound: BoundRoomBrowser = {
    page: Promise.resolve({} as never),
    display: async () => ({ close: async () => {} }),
    close: async () => {},
  }
  const host = roomBrowserHost({} as never, async () => {
    loads += 1
    if (loads === 1) throw new Error("chunk load failed")
    return {
      boundRoomBrowserHost: () => () => {
        opened += 1
        return fakeBound
      },
    } as never
  })

  const binding = { session_id: "r1", environment_id: "e1" } as unknown as RoomBrowserBinding
  await assert.rejects(
    Promise.resolve(host.openRoom!("k1" as KernelId, binding, "t1", { roomId: "r1", attachment: () => "a1" })),
    /chunk load failed/,
  )
  const first = await host.openRoom!("k1" as KernelId, binding, "t1", { roomId: "r1", attachment: () => "a1" })
  const second = await host.openRoom!("k1" as KernelId, binding, "t1", { roomId: "r1", attachment: () => "a1" })
  assert.equal(first, fakeBound)
  assert.equal(second, fakeBound)
  assert.equal(loads, 2, "failed load retried once and succeeded, then cached")
  assert.equal(opened, 2)
})

test("a cold page's first Room Browser loads the Room environment reads with its bound host and shows the Room's slice", async () => {
  const requests: Record<string, unknown>[] = [], connections: { endpoint: { url: string; streamId: string } }[] = []
  const environment = { session_id: "r1", environment_id: "e1", runtime_generation: 1, lifecycle: "ready", health: [], viewport: { css_width: 1280, css_height: 800, device_scale_factor: 1, desktop_pixel_width: 1280, desktop_pixel_height: 800, revision: 1, last_actor_id: null }, actors: [], tabs: [{ tab_id: "t1", url: "https://example.test", title: "Page", document_revision: 2, focused: true }], focused_tab_id: "t1", actions: [], input_ownership: [], event_cursor: 1 }
  const client = { localDaemonProtocolVersion: 1020, async send<T>(value: unknown): Promise<T> {
    const request = value as Record<string, unknown>
    requests.push(request)
    if (request.GetRoomEnvironmentState) return { RoomEnvironmentState: { environment } } as T
    if (request.GetRoomEnvironmentSlice) return { RoomEnvironmentSlice: { binding: { session_id: "r1", slice_id: "slice-1" } } } as T
    if (request.GetSliceDisplayEndpoint) return { SliceDisplayEndpoint: { endpoint: { slice_id: "slice-1", url: "wss://relay.example.test/display", stream_protocol: "CXD1", stream_id: "stream", peer_public_key: "worker-key", shared_display: { generation: 3, subscription_id: "stream", codec: "h264", bitrate: 8000000, device_scale_factor: 1, source: { kind: "desktop", surface_id: "desktop", generation: "3", width: 1280, height: 800 } } } } } as T
    throw Error("Unexpected request")
  } }
  const links = {
    open: () => ({ client: Promise.resolve(client), close: async () => {}, onStatus: () => () => {} }),
    display: { binding: async () => ({ viewerPublicKey: "viewer-key" }), connect: (options: { endpoint: { url: string; streamId: string } }) => { connections.push(options); return { close: async () => {} } } },
  }
  const host = roomBrowserHost(links as never)
  const binding = { session_id: "r1", environment_id: "e1" } as unknown as RoomBrowserBinding
  const bound = await host.openRoom!("k1" as KernelId, binding, "t1", { roomId: "r1", attachment: () => "a1" })
  await bound.display({ ownerDocument: { defaultView: { devicePixelRatio: 1 } } } as HTMLCanvasElement, () => {}, () => {})
  assert.deepEqual(requests.map(request => Object.keys(request)[0]).filter(name => name !== "GetRoomEnvironmentState"), ["GetRoomEnvironmentSlice", "GetSliceDisplayEndpoint"])
  assert.equal((requests.find(request => request.GetSliceDisplayEndpoint)!.GetSliceDisplayEndpoint as { slice_ref: string }).slice_ref, "slice-1", "the display opens the slice the Room environment read named")
  assert.deepEqual(connections.map(({ endpoint }) => [endpoint.url, endpoint.streamId]), [["wss://relay.example.test/display", "stream"]])
  await bound.close()
})
