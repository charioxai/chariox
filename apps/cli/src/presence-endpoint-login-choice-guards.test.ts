import assert from "node:assert/strict"
import { mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"

import { loadLocalKernelPresences, localKernelEndpoint } from "./local-kernel-presence.js"
import { isKernelEndpointReachable } from "./kernel-endpoint.js"
import { createProviderLoginInteractionController } from "./provider-login-interaction-controller.js"
import { customChoiceLine, renderInteractionCustomChoiceValue } from "./interaction-custom-choice-render.js"

test("local-kernel-presence rejects symlinks, invalid hosts, and non-finite heartbeats", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "chx-presence-guard-"))
  const outside = mkdtempSync(join(tmpdir(), "chx-presence-out-"))
  t.after(() => {
    rmSync(dir, { recursive: true, force: true })
    rmSync(outside, { recursive: true, force: true })
  })

  const outsideFile = join(outside, "lease.json")
  writeFileSync(outsideFile, JSON.stringify({
    schema_version: 1,
    kernel_id: "sym-kernel",
    machine_id: "m1",
    host: "127.0.0.1",
    port: 43121,
    heartbeat_at_ms: 100_000,
  }))
  symlinkSync(outsideFile, join(dir, "sym.json"))

  writeFileSync(join(dir, "bad-host.json"), JSON.stringify({
    schema_version: 1,
    kernel_id: "bad-host",
    machine_id: "m1",
    host: "127.0.0.1/evil",
    port: 43121,
    heartbeat_at_ms: 100_000,
  }))

  writeFileSync(join(dir, "good.json"), JSON.stringify({
    schema_version: 1,
    kernel_id: "good",
    machine_id: "m1",
    host: "127.0.0.1",
    port: 43121,
    heartbeat_at_ms: 100_000,
  }))

  const loaded = loadLocalKernelPresences(dir, 100_500)
  assert.deepEqual(loaded.map((p) => p.kernelId), ["good"])
  assert.deepEqual(loadLocalKernelPresences(dir, Number.NaN), [])
  assert.equal(
    localKernelEndpoint({
      kernelId: "v6",
      machineId: "m1",
      host: "[::1]",
      port: 43121,
      heartbeatAtMs: 100_000,
    }),
    "ws://[::1]:43121/kernel",
  )
})

test("kernel-endpoint handles unreachable port cleanly without throwing", async () => {
  assert.equal(await isKernelEndpointReachable("not-a-url"), true)
  assert.equal(await isKernelEndpointReachable("http://127.0.0.1:1"), true)
})

test("provider-login-interaction-controller suppresses late finish notices after dispose and ignores track after dispose", async () => {
  let resolveProfile!: (val: { identity_summary: string | null }) => void
  const profilePromise = new Promise<{ identity_summary: string | null }>((resolve) => { resolveProfile = resolve })
  const notices: string[] = []
  const timers: Array<() => void> = []

  const controller = createProviderLoginInteractionController({
    getKernelId: async () => "k1",
    getLoginStatus: async () => ({
      login_id: "login-1",
      provider: "codex",
      account_profile: "default",
      state: "succeeded",
      terminal_output_base64: "",
      message: null,
      started_at_ms: 1_000,
    } as never),
    getAccountProfile: async () => profilePromise,
    accountLabel: () => "Default",
    localDesktop: () => false,
    openUrl: async () => false,
    copyUrl: async () => "copied",
    appendNotice: (msg) => notices.push(msg),
    flashFooter: () => {},
    render: () => {},
    setTimer: (cb) => {
      timers.push(cb)
      return timers.length
    },
    clearTimer: () => {},
  })

  controller.track({ login_id: "login-1", provider: "codex", account_profile: "default", kernel_id: "k1" })
  assert.equal(timers.length, 1)
  timers[0]?.()
  await new Promise((resolve) => setTimeout(resolve, 5))

  controller.dispose()
  resolveProfile({ identity_summary: "me@example.com" })
  await new Promise((resolve) => setTimeout(resolve, 5))

  // Disposed controller must not emit notices or schedule new polls
  assert.deepEqual(notices, [])
  controller.track({ login_id: "login-2", provider: "codex", account_profile: "default", kernel_id: "k1" })
  assert.equal(timers.length, 1)
})

test("interaction-custom-choice-render handles non-string values and non-finite indices", () => {
  assert.equal(renderInteractionCustomChoiceValue(null as unknown as string, "hint", "secret"), "<hint>")
  assert.equal(customChoiceLine(Number.NaN, { label: "Code", placeholder: "123" }, "", false, false), "  1.Code: <123>")
})
