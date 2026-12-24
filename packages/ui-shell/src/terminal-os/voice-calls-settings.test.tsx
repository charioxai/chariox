// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, KernelLink, KernelRequest, OutlineKernel } from "@chariox/terminal-domain"
import { startKernelCalls } from "@chariox/terminal-domain/voice/kernel-calls"

import { VoiceCallsSettings } from "./voice-calls-settings.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })

const kernelId = "kernel-phone" as KernelId
const kernel: OutlineKernel = {
  id: kernelId,
  name: "Show phone",
  machineName: "Show phone",
  lastSeenAt: null,
  connectivity: { state: "connected", protocol: 1100 },
  connectivityLabel: "Connected",
  machinePresence: "online",
  availability: { listed: true, shown: true },
  roomList: { state: "ready" },
  unreadAgentCount: 0,
  projects: [],
} as unknown as OutlineKernel

async function mountCallsSettings(
  t: { after: (fn: () => Promise<void>) => void },
  initialPolicy: Record<string, unknown> = {
    inbound_mode: "ask_owner",
    allowed_numbers: ["+14155550101"],
    blocked_numbers: ["+14155550199"],
    max_call_duration_secs: 600,
    quiet_hours: null,
  },
) {
  let policy = { ...initialPolicy }
  const commands: Record<string, unknown>[] = []
  const link: KernelLink = {
    kernelId,
    async send<T>(request: KernelRequest) {
      const command = (request.Call as { command: Record<string, unknown> } | undefined)?.command ?? {}
      commands.push(command)
      if (command.op === "set_policy") policy = { ...(command.policy as Record<string, unknown>) }
      return {
        Call: {
          result: {
            event: "status",
            status: {
              modem: { state: "watching", modem_id: "0", model: "EG25-G" },
              policy,
              open_calls: [],
            },
          },
        },
      } as T
    },
    onEvent: () => () => {},
    async watchRoomList() {},
    async watchResources() { return [] },
    async watchSession() {},
    async unwatchSession() {},
    status: () => ({ state: "ready", protocol: 1100 }),
    onStatus: () => () => {},
    async close() {},
  }
  const calls = startKernelCalls(() => link)
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  await act(async () => { root.render(<VoiceCallsSettings calls={calls} kernel={kernel} />) })
  await settle()
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
    await calls.close()
  })
  return { host, commands }
}

test("Calls settings omit the removed Confirm outbound calls switch and keep inbound rules, quiet hours, and number lists", async t => {
  const { host, commands } = await mountCallsSettings(t)

  assert.ok(host.querySelector("[data-voice-calls-settings]"), "Phone calls settings mounted")
  assert.ok(host.querySelector('[data-calls-modem-status="present"]'), "modem status shown")
  assert.ok(host.querySelector("[data-calls-inbound-rule]"), "inbound rule selector shown")
  assert.ok(host.querySelector("[data-calls-quiet-hours-toggle]"), "quiet hours switch shown")
  assert.ok(host.querySelector('[data-calls-list="allowlist"]'), "allowed numbers editor shown")
  assert.ok(host.querySelector('[data-calls-list="blocklist"]'), "blocked numbers editor shown")

  assert.equal(host.querySelector("[data-calls-outbound-confirm]"), null, "Confirm outbound calls switch must be gone")
  assert.equal(/confirm outbound calls/i.test(host.textContent ?? ""), false, "Confirm outbound calls label must be gone")

  await act(async () => {
    host.querySelector<HTMLButtonElement>("[data-calls-quiet-hours-toggle]")!.click()
  })
  await settle()

  const setPolicy = commands.find(command => command.op === "set_policy") as { policy: Record<string, unknown> } | undefined
  assert.ok(setPolicy, "toggling quiet hours sends set_policy")
  assert.deepEqual(setPolicy.policy.quiet_hours, { start_minute: 22 * 60, end_minute: 7 * 60 })
  assert.equal("outbound_requires_confirmation" in setPolicy.policy, false, "must not send removed outbound_requires_confirmation")
  assert.equal("outbound_allowed_numbers" in setPolicy.policy, false, "must not send removed outbound_allowed_numbers")
})
