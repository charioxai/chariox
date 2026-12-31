// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
import {
  createDataStore,
  deviceLockResource,
  type ClientStorage,
  type KernelId,
  type Navigator,
  type OutlineKernel,
  type SliceRecord,
} from "@chariox/terminal-domain"
import { AgentPicker } from "./agents-panel/agent-picker.js"
import { ActionNoticeProvider, DataProvider } from "./data/data-context.js"
import LockSettingsPage from "./lock-settings.js"
import { loaderDelayMs } from "./programs/files/delayed-loading-mark.js"
import { SlicesWindow } from "./programs/slices-window.js"
import { RoomTaskHistory } from "./room-task-history.js"
import type { TaskHistoryRoom } from "./data/use-room-task-history.js"

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (error: unknown) => void
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej })
  return { promise, resolve, reject }
}

const wait = (ms: number) => act(async () => { await new Promise(done => setTimeout(done, ms)) })

const memoryStorage = (): ClientStorage => {
  const map = new Map<string, string>()
  return {
    read: key => {
      const raw = map.get(key.name)
      return raw === undefined ? undefined : key.parse(raw)
    },
    write: (key, value) => {
      map.set(key.name, key.serialize(value))
      return { saved: true }
    },
  }
}

const k1 = "k1" as KernelId

const outlineKernel: OutlineKernel = {
  id: k1,
  name: "Phone",
  machineName: "Phone",
  lastSeenAt: null,
  connectivity: { state: "connected", protocol: 1051 },
  connectivityLabel: "Connected",
  machinePresence: "online",
  availability: { machineUp: true, shown: true, listed: true },
  roomList: { state: "ready" },
  unreadAgentCount: 0,
  projects: [],
}

test("LockSettingsPage stays quiet on fast open without flashing Checking lock status, Set PIN, or Off", async t => {
  const store = createDataStore({ principal: "person", persistence: null })
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel: async () => ({ VoiceStatus: { owner_voice_recorded: false } }),
  } as unknown as Navigator

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <LockSettingsPage navigator={navigator} kernels={[outlineKernel]} storage={memoryStorage()} principal="person" />
      </DataProvider>,
    )
  })

  const meta = host.querySelector<HTMLElement>("[data-lock-status-row] .device-lock-settings-meta")
  assert.ok(meta !== null)
  assert.doesNotMatch(meta.textContent ?? "", /Checking lock status/, "fast open does not flash Checking lock status…")
  assert.equal(meta.textContent, "\u00a0", "reserves single-line height before delay")
  assert.ok(host.querySelector("[data-action='lock-set-pin']") === null, "never flashes Set PIN before lock state arrives")
  const autoLock = host.querySelector<HTMLButtonElement>("[data-lock-auto-lock]")
  assert.ok(autoLock !== null)
  assert.equal(autoLock.querySelector(".nav-row-count")?.textContent, "", "Auto-lock stays blank instead of flashing Off")

  await wait(loaderDelayMs + 40)
  assert.match(meta.textContent ?? "", /Checking lock status…/, "slow read reveals Checking lock status… after loaderDelayMs")

  await act(async () => {
    store.put(deviceLockResource, k1, undefined, {
      pin_configured: true,
      locked: false,
      chariox_locked: false,
      shell_locked: false,
      screen_blanked: false,
      failed_attempts: 0,
      enforced_for_client: true,
      auto_lock_secs: 300,
    })
  })
  assert.equal(meta.textContent, "PIN set · Auto-lock 5 minutes")
  assert.ok(host.querySelector("[data-action='lock-change-pin']") !== null)
  assert.ok(host.querySelector("[data-action='lock-clear-pin']") !== null)
  assert.equal(autoLock.querySelector(".nav-row-count")?.textContent, "5 minutes")
})

test("LockSettingsPage follows unknown-value rule across held, slow, failed (+ Try again), known On and known Off for every row including phone Talk/Hey phone/Lock this device", async t => {
  const prevStorage = Object.getOwnPropertyDescriptor(window, "sessionStorage")
  const sessionMap = new Map<string, string>([["chariox.kiosk", "1"]])
  Object.defineProperty(window, "sessionStorage", {
    configurable: true,
    value: {
      getItem: (key: string) => sessionMap.get(key) ?? null,
      setItem: (key: string, value: string) => { sessionMap.set(key, value) },
      removeItem: (key: string) => { sessionMap.delete(key) },
    },
  })
  t.after(() => {
    if (prevStorage) Object.defineProperty(window, "sessionStorage", prevStorage)
  })

  const phoneKernel: OutlineKernel = {
    ...outlineKernel,
    connectivity: { state: "connected", protocol: 1124 },
  }
  const store = createDataStore({ principal: "person", persistence: null })
  let failRefresh = true
  let nextState: Record<string, unknown> = {
    pin_configured: true,
    locked: false,
    chariox_locked: false,
    shell_locked: false,
    screen_blanked: false,
    failed_attempts: 0,
    enforced_for_client: true,
    auto_lock_secs: 60,
    talk_while_locked: true,
    hey_phone_while_locked: true,
  }
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel: async (_id: KernelId, req: Record<string, unknown>) => {
      if ("Device" in req) {
        if (failRefresh) throw new Error("device unreachable")
        return { Device: { result: { op: "lock", lock: nextState } } }
      }
      return { VoiceStatus: { owner_voice_recorded: false } }
    },
  } as unknown as Navigator

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <LockSettingsPage navigator={navigator} kernels={[phoneKernel]} storage={memoryStorage()} principal="person" />
      </DataProvider>,
    )
  })

  // 1. Held (t=0): no "Off", no "Set PIN", no "Swipe up to unlock", no "Checking lock status…".
  const textHeld = host.textContent ?? ""
  assert.doesNotMatch(textHeld, /Checking lock status|Set PIN|No PIN set|Swipe up to unlock/, "held state shows no value-dependent copy")
  assert.ok(host.querySelector("[data-lock-talk-while-locked]") === null, "Talk while locked must not render Off button before known")
  assert.ok(host.querySelector("[data-lock-hey-phone-while-locked]") === null, "Hey phone while locked must not render Off button before known")
  assert.ok(host.querySelector("[data-setting-pending='lock-talk']") !== null, "Talk while locked reserves button slot while pending")
  assert.ok(host.querySelector("[data-setting-pending='lock-hey-phone']") !== null, "Hey phone while locked reserves button slot while pending")
  assert.equal(host.querySelector("[data-lock-auto-lock] .nav-row-count")?.textContent, "")

  // 2. Slow (> loaderDelayMs): calm loading words appear in rows; still no "Off" or "Set PIN".
  await wait(loaderDelayMs + 50)
  assert.match(host.querySelector("[data-lock-status-row] .device-lock-settings-meta")?.textContent ?? "", /Checking lock status…/)
  assert.equal(host.querySelector("[data-lock-auto-lock] .nav-row-count")?.textContent, "Loading…")
  assert.equal(host.querySelector("[data-setting-loading-text='lock-talk']")?.textContent, "Loading…")
  assert.equal(host.querySelector("[data-setting-loading-text='lock-hey-phone']")?.textContent, "Loading…")
  assert.ok(host.querySelector("[data-lock-talk-while-locked]") === null)
  assert.ok(host.querySelector("[data-lock-hey-phone-while-locked]") === null)

  // 3. Failed first read: trigger refresh while offline -> error + Try again, NEVER "No PIN set", "Set PIN", "Off", or "Swipe up to unlock".
  const retrySlow = host.querySelector<HTMLButtonElement>("[data-action='lock-retry-status']")
  assert.ok(retrySlow !== null, "slow lock row exposes Try again")
  await act(async () => { retrySlow.click() })
  await wait(25)
  const textFailed = host.textContent ?? ""
  assert.ok(host.querySelector("[role='alert']") !== null, "failed read shows alert with Try again")
  assert.doesNotMatch(textFailed, /No PIN set|Swipe up to unlock|Auto-lock Off/, "failed read must never render unset PIN or Auto-lock Off")
  assert.ok(host.querySelector("[data-action='lock-set-pin']") === null, "failed read must never offer Set PIN")
  assert.ok(host.querySelector("[data-lock-talk-while-locked]") === null, "failed read must never render Talk Off button")
  assert.ok(host.querySelector("[data-lock-hey-phone-while-locked]") === null, "failed read must never render Hey phone Off button")
  assert.equal(host.querySelector("[data-lock-auto-lock] .nav-row-count")?.textContent, "Could not read")

  // 4. Known ON via Try again: all rows populate to ON / PIN set.
  failRefresh = false
  const retryAlert = host.querySelector<HTMLButtonElement>("[role='alert'] button")
  assert.ok(retryAlert !== null)
  await act(async () => { retryAlert.click() })
  await wait(25)
  assert.equal(host.querySelector("[data-lock-status-row] .device-lock-settings-meta")?.textContent, "PIN set · Auto-lock 1 minute")
  assert.equal(host.querySelector("[data-lock-auto-lock] .nav-row-count")?.textContent, "1 minute")
  assert.equal(host.querySelector("[data-lock-talk-while-locked]")?.textContent, "On")
  assert.equal(host.querySelector("[data-lock-hey-phone-while-locked]")?.textContent, "On")
  assert.match(host.querySelector("[data-lock-now-row]")?.textContent ?? "", /Refuses agent and data requests/)

  // 5. Known OFF: updates cleanly to No PIN set / Off / Swipe up to unlock.
  await act(async () => {
    store.put(deviceLockResource, k1, undefined, {
      pin_configured: false,
      locked: false,
      chariox_locked: false,
      shell_locked: false,
      screen_blanked: false,
      failed_attempts: 0,
      enforced_for_client: true,
      auto_lock_secs: 0,
      talk_while_locked: false,
      hey_phone_while_locked: false,
    })
  })
  assert.equal(host.querySelector("[data-lock-status-row] .device-lock-settings-meta")?.textContent, "No PIN set · Swipe to unlock · Auto-lock Off")
  assert.ok(host.querySelector("[data-action='lock-set-pin']") !== null)
  assert.equal(host.querySelector("[data-lock-auto-lock] .nav-row-count")?.textContent, "Off")
  assert.equal(host.querySelector("[data-lock-talk-while-locked]")?.textContent, "Off")
  assert.equal(host.querySelector("[data-lock-hey-phone-while-locked]")?.textContent, "Off")
  assert.match(host.querySelector("[data-lock-now-row]")?.textContent ?? "", /Swipe up to unlock, or set a PIN above\./)
})

test("LockSettingsPage clears unavailable alert once live feed arrives and never lets a stale Try again overwrite newer feed state (l22after F1 & F2)", async t => {
  const prevStorage = Object.getOwnPropertyDescriptor(window, "sessionStorage")
  const sessionMap = new Map<string, string>([["chariox.kiosk", "1"]])
  Object.defineProperty(window, "sessionStorage", {
    configurable: true,
    value: {
      getItem: (key: string) => sessionMap.get(key) ?? null,
      setItem: (key: string, value: string) => { sessionMap.set(key, value) },
      removeItem: (key: string) => { sessionMap.delete(key) },
    },
  })
  t.after(() => {
    if (prevStorage) Object.defineProperty(window, "sessionStorage", prevStorage)
  })

  const lockState = (over: Record<string, unknown> = {}) => ({
    pin_configured: true,
    locked: false,
    chariox_locked: false,
    shell_locked: false,
    screen_blanked: false,
    failed_attempts: 0,
    enforced_for_client: true,
    auto_lock_secs: 60,
    talk_while_locked: false,
    hey_phone_while_locked: false,
    ...over,
  })
  const phoneKernel: OutlineKernel = {
    ...outlineKernel,
    connectivity: { state: "connected", protocol: 1124 },
  }

  // Case F1: failed Try again -> feed delivers real state -> red "Lock status unavailable" alert must disappear.
  {
    const store = createDataStore({ principal: "person", persistence: null })
    const gate = deferred<Record<string, unknown>>()
    const navigator = {
      watchKernelResource: () => () => {},
      requestKernel: (_id: KernelId, req: Record<string, unknown>) =>
        "Device" in req ? gate.promise : Promise.resolve({ VoiceStatus: { owner_voice_recorded: false } }),
    } as unknown as Navigator
    const host = document.createElement("div")
    document.body.appendChild(host)
    const root = createRoot(host)
    t.after(async () => { await act(async () => { root.unmount() }); host.remove() })

    await act(async () => {
      root.render(
        <DataProvider store={store}>
          <LockSettingsPage navigator={navigator} kernels={[phoneKernel]} storage={memoryStorage()} principal="person" />
        </DataProvider>,
      )
    })
    await wait(loaderDelayMs + 50)
    const retrySlow = host.querySelector<HTMLButtonElement>("[data-action='lock-retry-status']")
    assert.ok(retrySlow !== null, "slow initial load exposes Try again")
    await act(async () => { retrySlow.click() })
    await act(async () => { gate.reject(new Error("The machine did not answer in time")) })
    await wait(15)
    assert.ok(host.querySelector("[role='alert']") !== null, "failed Try again shows unavailable alert while unknown")

    await act(async () => {
      store.put(deviceLockResource, k1, undefined, lockState(), { revision: "r1" })
    })
    await wait(15)
    assert.ok(host.querySelector("[role='alert']") === null, "alert must disappear once live feed brings known state")
    assert.equal(host.querySelector("[data-lock-status-row] .device-lock-settings-meta")?.textContent, "PIN set · Auto-lock 1 minute")
    await act(async () => { root.unmount() })
    host.remove()
  }

  // Case F2: Try again in flight -> live feed brings newer locked=true -> stale Try again resolves locked=false -> newer locked=true MUST stay.
  {
    const store = createDataStore({ principal: "person", persistence: null })
    const gate = deferred<Record<string, unknown>>()
    const navigator = {
      watchKernelResource: () => () => {},
      requestKernel: (_id: KernelId, req: Record<string, unknown>) =>
        "Device" in req ? gate.promise : Promise.resolve({ VoiceStatus: { owner_voice_recorded: false } }),
    } as unknown as Navigator
    const host = document.createElement("div")
    document.body.appendChild(host)
    const root = createRoot(host)
    t.after(async () => { await act(async () => { root.unmount() }); host.remove() })

    await act(async () => {
      root.render(
        <DataProvider store={store}>
          <LockSettingsPage navigator={navigator} kernels={[phoneKernel]} storage={memoryStorage()} principal="person" />
        </DataProvider>,
      )
    })
    await wait(loaderDelayMs + 50)
    const retrySlow = host.querySelector<HTMLButtonElement>("[data-action='lock-retry-status']")
    assert.ok(retrySlow !== null, "slow initial load exposes Try again")
    await act(async () => { retrySlow.click() })

    // Live feed delivers newer locked=true while Try again is still in flight
    await act(async () => {
      store.put(deviceLockResource, k1, undefined, lockState({ locked: true, chariox_locked: true }), { revision: "r2" })
    })
    await wait(15)
    assert.equal(host.querySelector("[data-lock-status-row] .device-lock-settings-meta")?.textContent, "PIN set · Device is locked")

    // Stale Try again answer arrives with locked=false — must NOT overwrite the newer feed state
    await act(async () => { gate.resolve({ Device: { result: { op: "lock", lock: lockState({ locked: false, chariox_locked: false }) } } }) })
    await wait(15)
    const view = store.view(deviceLockResource, k1, undefined)
    assert.equal(view.state, "data")
    assert.equal(view.data.locked, true, "stale Try again answer must not overwrite newer locked=true feed state")
    assert.equal(host.querySelector("[data-lock-status-row] .device-lock-settings-meta")?.textContent, "PIN set · Device is locked")
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("LockSettingsPage keeps Lock now and Auto-lock disabled during first read, then pressable after a failed read so Lock now sends one lock request (orch21 1012632)", async t => {
  const prevStorage = Object.getOwnPropertyDescriptor(window, "sessionStorage")
  const sessionMap = new Map<string, string>([["chariox.kiosk", "1"]])
  Object.defineProperty(window, "sessionStorage", {
    configurable: true,
    value: {
      getItem: (key: string) => sessionMap.get(key) ?? null,
      setItem: (key: string, value: string) => { sessionMap.set(key, value) },
      removeItem: (key: string) => { sessionMap.delete(key) },
    },
  })
  t.after(() => {
    if (prevStorage) Object.defineProperty(window, "sessionStorage", prevStorage)
  })

  const store = createDataStore({ principal: "person", persistence: null })
  const lockRequests: Record<string, unknown>[] = []
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel: (_id: KernelId, req: Record<string, unknown>) => {
      if ("Device" in req) {
        const device = req.Device as Record<string, unknown>
        const lockReq = (device.action ?? device.op ?? device) as Record<string, unknown>
        if (JSON.stringify(req).includes("\"lock_now\"") || JSON.stringify(req).includes("\"lock\"")) {
          if (JSON.stringify(req).includes("\"get\"") || JSON.stringify(req).includes("\"status\"")) {
            return Promise.reject(new Error("The machine did not answer in time"))
          }
          lockRequests.push(lockReq)
          return Promise.reject(new Error("Device is busy"))
        }
        return Promise.reject(new Error("The machine did not answer in time"))
      }
      return Promise.resolve({ VoiceStatus: { owner_voice_recorded: false } })
    },
  } as unknown as Navigator
  const phoneKernel: OutlineKernel = { ...outlineKernel, connectivity: { state: "connected", protocol: 1124 } }
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <LockSettingsPage navigator={navigator} kernels={[phoneKernel]} storage={memoryStorage()} principal="person" />
      </DataProvider>,
    )
  })

  const lockNow = host.querySelector<HTMLButtonElement>("[data-action='lock-now']")
  const autoLockBtn = [...host.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.includes("Auto-lock")) ?? null
  assert.ok(lockNow !== null, "Lock now button mounted")
  assert.ok(autoLockBtn !== null, "Auto-lock button mounted")
  assert.equal(lockNow.disabled, true, "Lock now stays disabled while first read is pending")
  assert.equal(autoLockBtn.disabled, true, "Auto-lock stays disabled while first read is pending")

  // Trigger initial read failure via slow Try again.
  await wait(loaderDelayMs + 50)
  const retrySlow = host.querySelector<HTMLButtonElement>("[data-action='lock-retry-status']")
  assert.ok(retrySlow !== null)
  await act(async () => { retrySlow.click() })
  await wait(20)
  assert.ok(host.querySelector("[role='alert']") !== null, "failed read shows alert")

  // After failed read: Lock now and Auto-lock must be pressable, Auto-lock still shows "Could not read".
  assert.equal(lockNow.disabled, false, "Lock now must be pressable after a failed status read")
  assert.equal(autoLockBtn.disabled, false, "Auto-lock must be pressable after a failed status read")
  assert.match(autoLockBtn.textContent ?? "", /Could not read/, "Auto-lock keeps 'Could not read' until chosen or read")

  // Press Lock now -> exactly one lock request goes out; refusal appears below.
  await act(async () => { lockNow.click() })
  await wait(20)
  assert.equal(lockRequests.length, 1, "pressing Lock now after failed read must send exactly one lock request")
  assert.match(host.querySelector("[data-lock-settings-note]")?.textContent ?? "", /Device is busy/, "refusal from Lock now appears below as today")
})

test("SlicesWindow defers Loading slices and Loading logs flashes until loaderDelayMs", async t => {
  const listGate = deferred<Record<string, unknown>>()
  const logsGate = deferred<Record<string, unknown>>()
  const slice: SliceRecord = {
    id: "slice-1",
    name: "dev-box",
    backend: "local_docker",
    os: "linux",
    status: "running",
    worker_kernel_ref: "local",
  }
  const navigator = {
    kernels: { get: () => ({ order: [k1], byId: { [k1]: { id: k1, name: "Workstation" } } }), subscribe: () => () => {} },
    requestKernel: async (_kernelId: KernelId, request: Record<string, unknown>) => {
      if ("ListSlices" in request) return listGate.promise
      if ("GetSlice" in request) return { Slice: { slice } }
      if ("GetSliceLogs" in request) return logsGate.promise
      return {}
    },
  } as unknown as Navigator

  const store = createDataStore({ principal: "person", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <ActionNoticeProvider notify={() => {}}>
          <SlicesWindow navigator={navigator} kernelId={k1} title="Slices" current />
        </ActionNoticeProvider>
      </DataProvider>,
    )
  })

  const summary = host.querySelector<HTMLElement>(".slices-summary")
  assert.ok(summary !== null)
  assert.doesNotMatch(summary.textContent ?? "", /Loading slices/, "fast open does not flash Loading slices…")
  assert.equal(summary.textContent, "\u00a0", "summary reserves single-line height")

  await wait(loaderDelayMs + 40)
  assert.equal(summary.textContent, "Loading slices…", "slow load reveals Loading slices… after loaderDelayMs")

  await act(async () => { listGate.resolve({ SlicesListed: { slices: [slice], starts: [] } }) })
  await wait(15)
  assert.equal(summary.textContent, "1 slice")

  const inspectBtn = host.querySelector<HTMLButtonElement>("[data-slice-inspect='slice-1']")
  assert.ok(inspectBtn !== null)
  await act(async () => { inspectBtn.click() })

  const logs = host.querySelector<HTMLElement>("[data-slice-logs]")
  assert.ok(logs !== null)
  assert.doesNotMatch(logs.textContent ?? "", /Loading logs/, "fast log inspection does not flash Loading logs…")

  await wait(loaderDelayMs + 40)
  assert.match(logs.textContent ?? "", /Loading logs…/, "slow log read reveals Loading logs… after loaderDelayMs")

  await act(async () => {
    logsGate.resolve({ SliceLogs: { slice, entries: [{ source: "stdout", text: "ready" }] } })
  })
  await wait(15)
  assert.match(logs.textContent ?? "", /\[stdout\] ready/)
})

test("RoomTaskHistory defers Loading history flash until loaderDelayMs", async t => {
  const gate = deferred<Record<string, unknown>>()
  const navigator = {
    requestKernel: async () => gate.promise,
  } as unknown as Navigator
  const room: TaskHistoryRoom = {
    kernelId: k1,
    roomId: "room-1",
    knownSessionState: () => null,
    state: { subscribe: () => () => {} },
  }
  const store = createDataStore({ principal: "person", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <RoomTaskHistory navigator={navigator} room={room} agents={[{ id: "a1", name: "Helper" }]} />
      </DataProvider>,
    )
  })

  assert.doesNotMatch(host.textContent ?? "", /Loading history/, "fast open does not flash Loading history…")

  await wait(loaderDelayMs + 40)
  assert.match(host.textContent ?? "", /Loading history…/, "slow open reveals Loading history… after loaderDelayMs")

  await act(async () => {
    gate.resolve({
      FinishedRoomWork: {
        work: [{ work_id: "w1", agent_id: "a1", state: "completed", revision: 1, last_progress_at_ms: 1700000000000, reason: "Finished check" }],
        next_before: null,
      },
    })
  })
  await wait(15)
  assert.match(host.textContent ?? "", /Finished check/)
})

test("AgentPicker uses DelayedLoadingMark so fast permission lookup never flashes LoadingMark", async t => {
  const permGate = deferred<Record<string, unknown>>()
  const still = <T,>(value: T) => ({ get: () => value, subscribe: () => () => {} })
  const navigator = {
    requestKernel: async () => permGate.promise,
    directoryPhase: still({ state: "ready" }),
    kernels: still({
      order: [k1],
      byId: {
        [k1]: {
          id: k1, name: "Laptop", machineName: "Laptop", presence: "online", machinePresence: "online",
          link: { state: "ready", protocol: 1051 }, connectivity: { state: "connected", protocol: 1051 },
          heartbeatAt: null, lastSeenAt: null,
        },
      },
    }),
    rooms: still({ [k1]: { phase: { state: "ready" }, projects: [], rooms: [] } }),
    agents: still({ [k1]: {} }),
    assistants: still({ [k1]: [] }),
    prompts: { pendingDeletes: still([]) },
  } as unknown as Navigator

  const store = createDataStore({ principal: "person", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <AgentPicker
          navigator={navigator}
          kernelId={k1}
          installationId="app-demo"
          appName="Demo"
          phone={false}
          known={{ id: "a1", machineId: k1 }}
          done={() => {}}
        />
      </DataProvider>,
    )
  })

  assert.ok(host.querySelector("[data-loading-mark]") === null, "fast lookup does not flash LoadingMark")

  await wait(loaderDelayMs + 40)
  assert.ok(host.querySelector("[data-loading-mark]") !== null, "slow lookup reveals LoadingMark after loaderDelayMs")

  await act(async () => { permGate.resolve({ AppAgentPermissions: { installation_id: "app-demo", permissions: [] } }) })
  await wait(15)
  assert.ok(host.querySelector("[data-loading-mark]") === null)
})
