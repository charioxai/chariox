// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, decodeWindowResources, deviceLockResource, KernelRefusal, type DeviceLockState, type KernelId, type KernelLink, type KernelRequest, type OutlineKernel } from "@chariox/terminal-domain"
import { startKernelCalls } from "@chariox/terminal-domain/voice/kernel-calls"

import { DataProvider } from "./data/data-context.js"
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

test("row 2588: Settings > Voice shows disclosure chevron on Quiet hours and aligns Interrupt while speaking flush-left", async t => {
  const { host } = await mountCallsSettings(t)

  const quietHoursBtn = host.querySelector<HTMLButtonElement>("[data-calls-quiet-hours-toggle]")
  assert.ok(quietHoursBtn, "Quiet hours row renders")
  assert.ok(
    quietHoursBtn.querySelector("[data-menu-anchor] .choice-row-chevron"),
    "Quiet hours row must render the disclosure chevron matching Inbound calls and Max call duration",
  )

  const { settingsWindowStyles } = await import("./settings-window-styles.js")
  const { terminalOsStyles } = await import("./styles.js")
  assert.match(
    settingsWindowStyles,
    /\[data-dictation-settings\][^{]*\.device-switch-row\s*\{[^}]*padding-inline:\s*0/,
    "settingsWindowStyles must zero horizontal padding on .device-switch-row inside [data-dictation-settings]",
  )
  assert.match(
    terminalOsStyles,
    /\[data-dictation-settings\][^{]*\.device-switch-row\s*\{[^}]*padding-inline:\s*0/,
    "terminalOsStyles must zero horizontal padding on .device-switch-row inside [data-dictation-settings]",
  )
})

test("row 2434: quiet hours labels omit (HH:MM), align fields on one line, and match locale clock format", async t => {
  const { host } = await mountCallsSettings(t, {
    inbound_mode: "ask_owner",
    allowed_numbers: [],
    blocked_numbers: [],
    max_call_duration_secs: 600,
    quiet_hours: { start_minute: 22 * 60, end_minute: 7 * 60 },
  })
  const form = host.querySelector<HTMLFormElement>("[data-calls-quiet-hours-form]")
  assert.ok(form, "quiet hours form rendered")
  const startInput = form.querySelector<HTMLInputElement>("[data-calls-quiet-start]")
  const endInput = form.querySelector<HTMLInputElement>("[data-calls-quiet-end]")
  assert.ok(startInput && endInput, "start and end time inputs rendered")
  assert.equal(startInput.value, "22:00")
  assert.equal(endInput.value, "07:00")
  const startLabel = startInput.closest("label")?.querySelector("span")?.textContent ?? ""
  const endLabel = endInput.closest("label")?.querySelector("span")?.textContent ?? ""
  assert.doesNotMatch(startLabel, /HH:MM/i, "time field label omits format hint")
  assert.doesNotMatch(endLabel, /HH:MM/i, "time field label omits format hint")
  const grid = startInput.closest("label")?.parentElement as HTMLElement | null
  assert.equal(grid?.style.alignItems, "end", "quiet hours fields align along their bottom edge")

  // Summary line must follow the browser locale clock format used by <input type="time"> instead of hardcoded 24h HH:MM.
  const { formatQuietHoursClock } = await import("@chariox/terminal-domain")
  assert.equal(formatQuietHoursClock(22, 0, "en-US"), "10:00 PM")
  assert.equal(formatQuietHoursClock(7, 0, "en-US"), "07:00 AM")
  assert.equal(formatQuietHoursClock(22, 0, "en-GB"), "22:00")
  assert.equal(formatQuietHoursClock(7, 0, "en-GB"), "07:00")
  const summary = host.querySelector("[data-calls-quiet-hours-toggle] .nav-row-count")?.textContent ?? ""
  assert.equal(summary, `${formatQuietHoursClock(22, 0)}–${formatQuietHoursClock(7, 0)}`)
})

test("row 3236 / 3237: Phone calls keeps cached values across reopen, preserves stale state offline, and isolates lock and sign-out", async t => {
  await decodeWindowResources()
  const store = createDataStore({ principal: "person-a", persistence: null })
  let stall = false
  let fail = false
  const policy = {
    inbound_mode: "ask_owner",
    allowed_numbers: ["+14155550101"],
    blocked_numbers: [],
    max_call_duration_secs: 600,
    quiet_hours: null,
  }
  const link: KernelLink = {
    kernelId,
    async send<T>(_request: KernelRequest) {
      if (fail) throw new Error("machine unreachable")
      if (stall) return new Promise<T>(() => {})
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
  t.after(async () => {
    store.close()
    await act(async () => { root.unmount() })
    host.remove()
    await calls.close()
  })

  // 1. Cold open loads Phone calls status.
  await act(async () => {
    root.render(<DataProvider store={store}><VoiceCallsSettings calls={calls} kernel={kernel} /></DataProvider>)
  })
  await settle()
  assert.equal(host.querySelector("[data-calls-inbound-rule] .nav-row-count")?.textContent, "Ask me")
  assert.match(host.querySelector('[data-calls-modem-status="present"]')?.textContent ?? "", /EG25-G/)

  // 2. Close and reopen while reads stall -> cached Phone calls values appear immediately on Frame 1, never Loading….
  await act(async () => { root.render(<DataProvider store={store}><div /></DataProvider>) })
  stall = true
  await act(async () => {
    root.render(<DataProvider store={store}><VoiceCallsSettings calls={calls} kernel={kernel} /></DataProvider>)
  })
  assert.equal(host.querySelector("[data-calls-inbound-rule] .nav-row-count")?.textContent, "Ask me", "reopen paints cached Inbound calls immediately")
  assert.equal(host.querySelector("[data-calls-quiet-hours-toggle] .nav-row-count")?.textContent, "Off", "reopen paints cached Quiet hours immediately")
  assert.match(host.querySelector('[data-calls-modem-status="present"]')?.textContent ?? "", /EG25-G/, "reopen paints cached modem immediately")
  assert.equal(host.querySelector('[data-setting-loading="true"]'), null, "reopen must not fall back to loading placeholders")

  // 3. Screen lock hides Phone calls synchronously; unlock restores; sign-out clears cache synchronously.
  const lockOf = (locked: boolean): DeviceLockState => ({
    pin_configured: true,
    locked,
    chariox_locked: locked,
    shell_locked: false,
    screen_blanked: false,
    auto_lock_secs: 300,
    failed_attempts: 0,
    retry_after_ms: 0,
    enforced_for_client: true,
  })
  await act(async () => { store.put(deviceLockResource, kernelId, undefined, lockOf(true)) })
  assert.equal(host.querySelector("[data-voice-calls-settings]"), null, "screen lock hides Phone calls synchronously")
  await act(async () => { store.put(deviceLockResource, kernelId, undefined, lockOf(false)) })
  assert.equal(host.querySelector("[data-calls-inbound-rule] .nav-row-count")?.textContent, "Ask me")
  await act(async () => { await store.purge() })
  assert.equal(host.querySelector("[data-voice-calls-settings]"), null, "sign-out/purge clears Phone calls synchronously")
})

test("row 3237: Phone calls recovers by itself after a failed first load once the machine reconnects", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const store = createDataStore({ principal: "person-b", persistence: null })
  let fail = true
  let openedLinks = 0
  const openLink = (): KernelLink => {
    openedLinks++
    return {
      kernelId,
      async send<T>(_request: KernelRequest) {
        if (fail) throw new Error("machine unreachable")
        return {
          Call: {
            result: {
              event: "status",
              status: {
                modem: { state: "no_modem" },
                policy: {
                  inbound_mode: "ask_owner",
                  allowed_numbers: [],
                  blocked_numbers: [],
                  max_call_duration_secs: 600,
                  quiet_hours: null,
                },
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
      status: () => (fail ? { state: "reconnecting", reason: "offline" } : { state: "ready", protocol: 1100 }),
      onStatus: () => () => {},
      async close() {},
    }
  }
  const calls = startKernelCalls(openLink)
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    store.close()
    await act(async () => { root.unmount() })
    host.remove()
    await calls.close()
  })

  await act(async () => {
    root.render(<DataProvider store={store}><VoiceCallsSettings calls={calls} kernel={kernel} /></DataProvider>)
  })
  await act(async () => { await Promise.resolve(); await Promise.resolve() })
  assert.ok(host.querySelector("[data-calls-load-error]"), "failed first load shows error row")

  // While reconnecting, polling must not thrash by closing and reopening the active link on every tick.
  await act(async () => { t.mock.timers.tick(2_000); await Promise.resolve(); await Promise.resolve() })
  assert.equal(openedLinks, 1, "active reconnecting link must not be closed and reopened while reconnecting")

  // Machine reconnects — Phone calls must recover by itself without pressing Try again.
  fail = false
  for (let step = 0; step < 6; step++) {
    await act(async () => {
      t.mock.timers.tick(5_000)
      await Promise.resolve()
      await Promise.resolve()
    })
    if (host.querySelector("[data-calls-inbound-rule]")) break
  }
  assert.equal(host.querySelector("[data-calls-load-error]"), null, "error clears automatically when machine reconnects")
  assert.equal(host.querySelector("[data-calls-inbound-rule] .nav-row-count")?.textContent, "Ask me")
  assert.equal(openedLinks, 1, "reconnected link is reused cleanly")
})

test("row 3237: explicit KernelRefusal clears cached Phone calls instead of showing offline stale and preserves the live link", async t => {
  const store = createDataStore({ principal: "person-refusal", persistence: null })
  let refuse = false
  let closes = 0
  const link: KernelLink = {
    kernelId,
    async send<T>(_request: KernelRequest) {
      if (refuse) throw new KernelRefusal("grant ended")
      return {
        Call: {
          result: {
            event: "status",
            status: {
              modem: { state: "no_modem" },
              policy: {
                inbound_mode: "ask_owner",
                allowed_numbers: [],
                blocked_numbers: [],
                max_call_duration_secs: 600,
                quiet_hours: null,
              },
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
    async close() { closes++ },
  }
  const calls = startKernelCalls(() => link)
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    store.close()
    await act(async () => { root.unmount() })
    host.remove()
    await calls.close()
  })

  await act(async () => {
    root.render(<DataProvider store={store}><VoiceCallsSettings calls={calls} kernel={kernel} /></DataProvider>)
  })
  await settle()
  assert.equal(host.querySelector("[data-calls-inbound-rule] .nav-row-count")?.textContent, "Ask me")

  // Explicit KernelRefusal (even with a non-keyword message like "grant ended") must clear cached values and keep the link alive.
  refuse = true
  await act(async () => { root.render(<DataProvider store={store}><div /></DataProvider>) })
  await act(async () => {
    root.render(<DataProvider store={store}><VoiceCallsSettings calls={calls} kernel={kernel} /></DataProvider>)
  })
  await settle()
  assert.ok(host.querySelector("[data-calls-load-error]"), "explicit kernel refusal clears stale Phone calls and shows error row")
  assert.equal(host.querySelector("[data-calls-stale='true']"), null, "explicit refusal must not label cached Phone calls as offline")
  assert.equal(closes, 0, "explicit kernel refusal must not tear down the live link")
})
