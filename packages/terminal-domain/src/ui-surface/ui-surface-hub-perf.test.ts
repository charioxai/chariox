// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { LOCAL_DAEMON_PROTOCOL_VERSION } from "@chariox/kernel-client/kernel-types"
import type { KernelId, KernelLink } from "../platform/kernel-link.js"
import { createUiSurfaceHub } from "./ui-surface-hub.js"

test("createUiSurfaceHub skips scheduling state updates when no UI surface is retained", () => {
  let scheduled = 0
  const hub = createUiSurfaceHub({
    openLink: () => ({}) as KernelLink,
    identity: { name: "Browser", kind: "desktop" },
    host: { declarations: async () => [], run: async () => null },
    schedule: (_run, _delayMs) => {
      scheduled += 1
      return () => {}
    },
  })

  try {
    hub.setState({ focused_at_ms: 1 })
    hub.setState({ focused_at_ms: 2 })
    assert.equal(scheduled, 0, "setState must not schedule UpdateUiState timers when no surfaces are retained")
  } finally {
    hub.close()
  }
})

test("createUiSurfaceHub handles retained surface events cleanly after state updates", async () => {
  const sent: Array<Record<string, unknown>> = []
  const link = {
    kernelId: "k-ui" as KernelId,
    openUiSurface: async () => "sub-1",
    send: async <T>(req: Record<string, unknown>): Promise<T> => {
      sent.push(req)
      if ("RegisterUiSurface" in req) return { UiSurfaceRegistered: { surface_id: "surf-1" } } as T
      return {} as T
    },
    onEvent: () => () => {},
    watchRoomList: async () => {},
    watchResources: async () => [],
    watchSession: async () => {},
    unwatchSession: async () => {},
    status: () => ({ state: "ready" }),
    onStatus: () => () => {},
    close: async () => {},
  } as unknown as KernelLink

  let pendingRun: (() => void) | null = null
  const hub = createUiSurfaceHub({
    openLink: () => link,
    identity: { name: "Browser", kind: "desktop" },
    host: { declarations: async () => [], run: async () => null },
    schedule: (run) => {
      pendingRun = run
      return () => { pendingRun = null }
    },
  })

  try {
    hub.setState({ focused_at_ms: 5 })
    assert.equal(pendingRun, null)
    const release = hub.retain("k-ui" as KernelId)
    await new Promise((resolve) => setTimeout(resolve, 10))
    const reg = sent.find((r) => "RegisterUiSurface" in r) as { RegisterUiSurface: { state: unknown } } | undefined
    assert.deepEqual(reg?.RegisterUiSurface.state, { focused_at_ms: 5, page_protocol: LOCAL_DAEMON_PROTOCOL_VERSION })

    hub.setState({ focused_at_ms: 9 })
    assert.ok(pendingRun, "setState with a retained surface must schedule UpdateUiState")
    ;(pendingRun as () => void)()
    const upd = sent.find((r) => "UpdateUiState" in r) as { UpdateUiState: { state: unknown } } | undefined
    assert.deepEqual(upd?.UpdateUiState.state, { focused_at_ms: 9 })
    release()
  } finally {
    hub.close()
  }
})
