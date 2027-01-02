// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { appears } from "./appears-test-support.js"
import { phoneQuickStyles } from "./phone-quick-styles.js"
import { codexConfigured, id, mount } from "./shell-test-support.js"
import { setPhoneKeyboardActive, setPhoneKeyboardVisible } from "../kernel-browser/phone-keyboard-sink.js"

const kiosk = {
  compact: true, url: "https://app.test/terminal?kiosk=1&top_inset=32&machine=k1",
  entries: [{ kernelId: id("k1"), machineId: "machine-1", displayName: "Phone", issuer: "cloud", presence: "online" } as const],
}

function swipe(element: Element, y: number, end: number, dx = 0, cancel = false) {
  function fire(type: string, clientX: number, clientY: number) {
    const event = new element.ownerDocument.defaultView!.Event(type, { bubbles: true, cancelable: true })
    const changedTouches = [{ clientX, clientY, identifier: 1 }]
    Object.assign(event, { touches: type === "touchstart" ? changedTouches : [], changedTouches })
    return element.dispatchEvent(event)
  }
  const unhandled = fire("touchstart", 120, y)
  fire(cancel ? "touchcancel" : "touchend", 120 + dx, end)
  return unhandled
}

test("1090 only deliberate swipes from the kiosk edges open Quick settings or return to Desk", async t => {
  const { doc, openRoom, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await openRoom()
  const bar = await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
  const panel = () => doc.querySelector("dialog[aria-label='Quick settings']")
  const frame = doc.querySelector("[data-window-id]")!
  const inWindow = () => doc.querySelector(".shell")!.getAttribute("data-phone-window")
  await act(async () => {
    assert.ok(swipe(frame, 33, 180))
    assert.ok(swipe(frame, 870, 600))
    swipe(bar, 5, 25)
    swipe(bar, 5, 100, 160)
    swipe(bar, 5, 150, 0, true)
  })
  assert.ok(panel() === null)
  assert.equal(inWindow(), "true")
  await act(async () => { swipe(bar, 10, 112) })
  await appears(panel, "down from the status bar opens Quick settings")
  await act(async () => { swipe(panel()!, 190, 60) })
  assert.ok(panel() === null)
  assert.equal(inWindow(), "true")
  await act(async () => { swipe(doc.querySelector(".phone-home-edge")!, 909, 720) })
  assert.equal(inWindow(), null)
  assert.ok(frame.isConnected, "Desk retains the Room")
})

test("1090 Quick settings and status share live device areas and send one typed command per tap", async t => {
  const { doc, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
  const push = async (area: string, result: unknown) => act(async () => {
    kernel.emit({ event: "kernel_resource_changed", resource: area ? "device_area" : "device_areas",
      params: area ? { area } : {}, revision: JSON.stringify(result), body: { snapshot: { data: { result } } } } as never)
  })
  const areas = (names: string[]) => push("", { op: "areas", areas: names.map(area => ({ area, availability: { state: "available", service: "test" } })) })
  await areas(["network", "bluetooth", "modem", "airplane", "notifications", "sound", "display", "power"])
  const values = {
    wifi: { enabled: true, radio_available: true, networks: [] },
    bluetooth: { enabled: false, devices: [], discovering: false },
    mobile: { sim: { state: "ready" }, registration: "home", signal_percent: 66, data_enabled: false, data_connected: false, data_roaming_allowed: false },
    airplane: { enabled: false, wifi: true, mobile: true, bluetooth: false },
    notifications: { do_not_disturb: false },
  }
  for (const [op, state] of Object.entries(values)) await push(op === "wifi" ? "network" : op === "mobile" ? "modem" : op, { op, [op]: state })
  await push("power", { op: "power", power: { battery_percent: 78, state: "charging", warning: "none", on_external_power: true } })
  await push("sound", { op: "sound", sound: { outputs: [{ id: 1, name: "Speaker", default: true, volume_percent: 40, muted: false }], inputs: [] } })
  await push("display", { op: "display", display: { brightness_percent: 60 } })
  await act(async () => { swipe(doc.querySelector(".phone-status-bar")!, 8, 105) })
  const panel = await appears(() => doc.querySelector("dialog[aria-label='Quick settings']"), "down from the status bar opens Quick settings")
  const sent: unknown[] = []
  const send = kernel.send.bind(kernel)
  kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    if (!("Device" in request)) return send<T>(request)
    const { command } = request.Device as { command: { op: keyof typeof values; enabled?: boolean; on?: boolean } }
    sent.push(command)
    const key = command.op === "mobile" ? "data_enabled" : command.op === "notifications" ? "do_not_disturb" : "enabled"
    const result = { op: command.op, [command.op]: { ...values[command.op], [key]: command.enabled ?? command.on } }
    return { Device: { result } } as T
  }
  assert.equal(panel.querySelectorAll("[role=switch]").length, 5)
  assert.match(panel.textContent!, /78%/)
  assert.equal(panel.querySelector<HTMLInputElement>("[aria-label=Volume]")?.value, "40")
  assert.equal(panel.querySelector<HTMLInputElement>("[aria-label=Brightness]")?.value, "60")
  for (const [name, op, enabled] of [["Wi-Fi", "wifi", false], ["Bluetooth", "bluetooth", true], ["Mobile data", "mobile", true], ["Do not disturb", "notifications", true], ["Airplane mode", "airplane", true]] as const) {
    const button: HTMLButtonElement = panel.querySelector<HTMLButtonElement>(`[role=switch][aria-label="${name}"]`)!
    assert.equal(button.getAttribute("aria-checked"), String(!enabled))
    await act(async () => button.click())
    assert.equal(button.getAttribute("aria-checked"), String(enabled))
    assert.deepEqual(sent.at(-1), op === "mobile" ? { op, action: "set_data_enabled", on: true } :
      { op, action: op === "notifications" ? "set_do_not_disturb" : "set_enabled", enabled })
  }
  assert.equal(sent.length, 5)
  assert.ok(doc.querySelector(".phone-status-bar [aria-label='Do not disturb on']"))
  await push("notifications", { op: "notifications", notifications: { do_not_disturb: false } })
  assert.equal(panel.querySelector("[aria-label='Do not disturb']")?.getAttribute("aria-checked"), "false")
  assert.ok(doc.querySelector(".phone-status-bar [aria-label='Do not disturb on']") === null)
  await areas(["power"])
  assert.equal(panel.querySelectorAll("[role=switch],input").length, 0)
})

test("1090 the bar and Quick settings show the same battery fill and charging bolt as power changes", async t => {
  const { doc, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
  const publish = async (result: unknown, area?: string) => act(async () => {
    kernel.emit({ event: "kernel_resource_changed", resource: area ? "device_area" : "device_areas",
      params: area ? { area } : {}, revision: JSON.stringify(result), body: { snapshot: { data: { result } } } } as never)
  })
  await publish({ op: "areas", areas: [{ area: "power", availability: { state: "available", service: "test" } }] })
  await act(async () => { swipe(doc.querySelector(".phone-status-bar")!, 8, 105) })
  for (const [percent, state] of [[74, "charging"], [74, "discharging"], [5, "discharging"], [0, "discharging"], [100, "full"]] as const) {
    await publish({ op: "power", power: { battery_percent: percent, state, warning: "none", on_external_power: state === "charging" } }, "power")
    const icons = doc.querySelectorAll(".phone-status-bar .phone-battery, .quick-battery .phone-battery")
    assert.equal(icons.length, 2)
    assert.equal(icons[0]!.innerHTML, icons[1]!.innerHTML)
    const fill = icons[0]!.querySelector(".battery-level")
    assert.ok(fill)
    assert.equal(Number(fill.getAttribute("width")), 16 * percent / 100)
    assert.equal(Boolean(icons[0]!.querySelector("polygon")), state === "charging")
    assert.ok(doc.querySelector(".quick-battery")!.textContent!.includes(percent + "%"))
  }
})

for (const [source, draft] of [["room", ""], ["room", "Room draft"], ["files", "Files draft"], ["browser", "Browser draft"]] as const) {
  test(`1090 the Desk after ${source} keeps the open Room ${draft ? "and preserves the original draft" : "with no draft"}`, async t => {
    const shell = await mount(t, { ...kiosk, beforeStart: codexConfigured })
    const { doc, kernel } = shell
    await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
    await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
    const field = () => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    const type = (value: string) => act(async () => {
      field().value = value
      field().dispatchEvent(new doc.defaultView!.Event("input", { bubbles: true }))
    })
    const home = async (expectedDraft = draft) => {
      await act(async () => { swipe(doc.querySelector(".phone-home-edge")!, 907, 680) })
      assert.equal(field().placeholder, "reviewer")
      assert.equal(field().value, expectedDraft)
    }
    await shell.openRoom()
    assert.equal(field().placeholder, "reviewer")
    if (draft) await type(draft)
    await home()
    if (source !== "room") {
      await shell.click(`[data-dock-item=${source}]`)
      await home()
    }
    kernel.startedPromptId = "desk-turn"
    const start = kernel.requests.length
    const text = `Desk check after ${source} ${draft ? "with draft" : "without draft"}`
    await type(text)
    await shell.click("[data-action=send-prompt]")
    await appears(() => kernel.requests.slice(start).find(request => "SubmitPrompt" in request), "the prompt goes to the Room")
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
    const requests = kernel.requests.slice(start)
    assert.equal(requests.filter(request => "Assistants" in request).length, 0)
    const sends = requests.flatMap(request => "SubmitPrompt" in request ? [request.SubmitPrompt as { session_id: string; target_agent_id: string; prompt: string }] : [])
    assert.deepEqual(sends.map(send => [send.session_id, send.target_agent_id, send.prompt]), [["room-1", "agent-1", text]])
    await home("")
    await shell.openRoom()
    assert.equal(field().placeholder, "reviewer")
    assert.equal(field().value, "")
  })
}

test("1586 a second person's home prompt never goes to the first person's Assistant and ensures one of their own", async t => {
  const firstPersons = {
    assistant_id: "asst-first",
    name: "First",
    is_default: false,
    default_since_ms: null,
    machine_name: "k1",
    provider: "codex",
    model: "gpt-5",
    account_profile: null,
    status: "idle" as const,
    last_active_ms: null,
    thread: { session_id: "hidden-first", agent_id: "agent-first" },
    created_at_ms: 1000,
  }
  const shell = await mount(t, {
    ...kiosk,
    beforeStart: parts => {
      codexConfigured(parts)
      // First person's Assistant is listed by the phone without the default mark for the second person.
      parts.kernel.assistants = [firstPersons]
    },
  })
  const { doc, kernel } = shell
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })

  const field = () => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(field().placeholder, "Ask an assistant…", "never pre-selects another person's Assistant")
  kernel.startedPromptId = "second-person-turn"
  const start = kernel.requests.length
  await act(async () => {
    field().value = "Hello from second person"
    field().dispatchEvent(new doc.defaultView!.Event("input", { bubbles: true }))
  })
  await shell.click("[data-action=send-prompt]")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })

  const requests = kernel.requests.slice(start)
  assert.ok(requests.some(request => "Assistants" in request && (request.Assistants as { action?: string }).action === "ensure_default"))
  const sends = requests.flatMap(request => "SubmitPrompt" in request ? [request.SubmitPrompt as { session_id: string; target_agent_id: string; prompt: string }] : [])
  assert.equal(sends.length, 1)
  assert.notEqual(sends[0]!.session_id, firstPersons.thread.session_id, "must never submit to the first person's Assistant")
  assert.notEqual(sends[0]!.target_agent_id, firstPersons.thread.agent_id)
  assert.equal(sends[0]!.prompt, "Hello from second person")
})

test("1586 hiding a person's default Assistant sends their home prompt to their first visible Assistant without offering a new one", async t => {
  // When the stored default is hidden, the kernel marks the person's first visible Assistant as default (default_since_ms: 0).
  const firstVisible = {
    assistant_id: "asst-visible",
    name: "Second",
    is_default: true,
    default_since_ms: 0,
    machine_name: "k1",
    provider: "codex",
    model: "gpt-5",
    account_profile: null,
    status: "idle" as const,
    last_active_ms: null,
    thread: { session_id: "hidden-visible", agent_id: "agent-visible" },
    created_at_ms: 1500,
  }
  const shell = await mount(t, {
    ...kiosk,
    beforeStart: parts => {
      codexConfigured(parts)
      parts.kernel.assistants = [firstVisible]
    },
  })
  const { doc, kernel } = shell
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })

  const field = () => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(field().placeholder, "Second", "home prompt targets the first visible Assistant directly")
  kernel.startedPromptId = "visible-fallback-turn"
  const start = kernel.requests.length
  await act(async () => {
    field().value = "Go to the visible one"
    field().dispatchEvent(new doc.defaultView!.Event("input", { bubbles: true }))
  })
  await shell.click("[data-action=send-prompt]")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })

  const requests = kernel.requests.slice(start)
  assert.equal(requests.filter(request => "Assistants" in request && (request.Assistants as { action?: string }).action === "ensure_default").length, 0, "does not ask to create a new Assistant")
  const sends = requests.flatMap(request => "SubmitPrompt" in request ? [request.SubmitPrompt as { session_id: string; target_agent_id: string; prompt: string }] : [])
  assert.deepEqual(sends.map(s => [s.session_id, s.target_agent_id, s.prompt]), [["hidden-visible", "agent-visible", "Go to the visible one"]])
})

for (const [area, label] of [["airplane", "Airplane mode"], ["notifications", "Do not disturb"]] as const) {
  test("1090 " + label + " opens a live Settings switch without toggling and follows capability loss", async t => {
    const { doc, kernel } = await mount(t, kiosk)
    await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
    await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
    const publish = async (result: unknown, detail = false) => act(async () => {
      kernel.emit({ event: "kernel_resource_changed", resource: detail ? "device_area" : "device_areas",
        params: detail ? { area } : {}, revision: JSON.stringify(result), body: { snapshot: { data: { result } } } } as never)
    })
    const result = (on: boolean) => area === "airplane"
      ? { op: area, airplane: { enabled: on, wifi: !on, mobile: !on, bluetooth: false } }
      : { op: area, notifications: { do_not_disturb: on } }
    await publish({ op: "areas", areas: [{ area, availability: { state: "available", service: "test" } }] })
    await publish(result(false), true)
    const writes: unknown[] = []
    const send = kernel.send.bind(kernel)
    kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
      if (!("Device" in request)) return send<T>(request)
      writes.push(request.Device)
      return { Device: { result: result(false) } } as T
    }
    await act(async () => { swipe(doc.querySelector(".phone-status-bar")!, 8, 205) })
    await act(async () => {
      doc.querySelector(`.quick-tile[aria-label="${label}"]`)!.dispatchEvent(new doc.defaultView!.KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }))
    })
    const selector = `[data-device-kernel=k1] [data-device-panel=${area}] [role=switch]`
    const toggle = () => doc.querySelector<HTMLInputElement>(selector)
    assert.ok(toggle(), selector)
    assert.equal(toggle()!.checked, false)
    await publish(result(true), true)
    assert.equal(toggle()!.checked, true)
    assert.deepEqual(writes, [])
    await act(async () => toggle()!.click())
    assert.deepEqual(writes, [{ command: { op: area, action: area === "airplane" ? "set_enabled" : "set_do_not_disturb", enabled: false } }])
    assert.equal(toggle()!.checked, false)
    await publish({ op: "areas", areas: [{ area, availability: { state: "absent", reason: "Unavailable" } }] })
    assert.ok(!toggle())
    assert.ok(doc.querySelector(`[data-settings-section=${area}]`) === null)
    assert.ok(doc.querySelector("[aria-label='Settings sections']")?.closest("[hidden]") === null)
  })
}

test("the local Wi-Fi shortcut opens without waiting for any radio feed", async t => {
  const { doc, kernel, click } = await mount(t, { ...kiosk, url: kiosk.url + "&local_wifi=1" })
  await act(async () => kernel.setStatus({ state: "reconnecting", reason: "USB unplugged" }))
  await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
  await act(async () => { swipe(doc.querySelector(".phone-status-bar")!, 8, 105) })
  assert.ok(doc.querySelector("#chariox-wifi-quick"), "Wi-Fi must remain reachable while disconnected")
  await click("#chariox-wifi-quick")
  assert.ok(doc.querySelector("#chariox-wifi-quick[aria-expanded=true]"))
})

test("Quick settings keeps stable tile grid slots during hydration and transient radio toggles", async t => {
  const { doc, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
  const push = async (area: string, result: unknown) => act(async () => {
    kernel.emit({ event: "kernel_resource_changed", resource: area ? "device_area" : "device_areas",
      params: area ? { area } : {}, revision: JSON.stringify(result), body: { snapshot: { data: { result } } } } as never)
  })
  const areas = (names: string[]) => push("", { op: "areas", areas: names.map(area => ({ area, availability: { state: "available", service: "test" } })) })

  await areas(["network", "bluetooth", "modem", "airplane", "notifications"])
  // Airplane snapshot arrives before Wi-Fi, Bluetooth, and Mobile data finish hydrating.
  await push("airplane", { op: "airplane", airplane: { enabled: false, wifi: true, mobile: true, bluetooth: false } })
  await act(async () => { swipe(doc.querySelector(".phone-status-bar")!, 8, 105) })

  const grid = () => doc.querySelector("dialog[aria-label='Quick settings'] .quick-tiles")!
  const slotLabels = () => Array.from(grid().children).map(node => node.getAttribute("aria-label") ?? `slot:${node.getAttribute("data-quick-slot")}`)

  assert.deepEqual(slotLabels(), ["slot:network", "slot:bluetooth", "slot:modem", "Airplane mode", "slot:notifications"])
  assert.equal(grid().querySelectorAll("[role=switch]").length, 1)

  // Dropping network availability BEFORE its Wi-Fi value hydrates must still keep slot 0 reserved so Airplane mode stays at slot 3.
  await areas(["bluetooth", "modem", "airplane", "notifications"])
  assert.deepEqual(slotLabels(), ["slot:network", "slot:bluetooth", "slot:modem", "Airplane mode", "slot:notifications"])
  await areas(["network", "bluetooth", "modem", "airplane", "notifications"])

  // Remaining snapshots hydrate into their reserved slots without shifting Airplane mode.
  await push("network", { op: "wifi", wifi: { enabled: true, radio_available: true, networks: [] } })
  await push("bluetooth", { op: "bluetooth", bluetooth: { enabled: false, devices: [], discovering: false } })
  await push("modem", { op: "mobile", mobile: { sim: { state: "ready" }, registration: "home", signal_percent: 66, data_enabled: true, data_connected: true, data_roaming_allowed: false } })
  await push("notifications", { op: "notifications", notifications: { do_not_disturb: false } })
  assert.deepEqual(slotLabels(), ["Wi-Fi", "Bluetooth", "Mobile data", "Airplane mode", "Do not disturb"])

  // Transient modem drop during a radio toggle keeps slot 2 reserved so Airplane mode stays in slot 3.
  await areas(["network", "bluetooth", "airplane", "notifications"])
  assert.deepEqual(slotLabels(), ["Wi-Fi", "Bluetooth", "slot:modem", "Airplane mode", "Do not disturb"])
  assert.equal(grid().children[2]!.getAttribute("aria-hidden"), "true")
  assert.equal(grid().children[2]!.getAttribute("role"), null)

  // Transient Wi-Fi drop too: Bluetooth stays at slot 1 and Airplane mode stays at slot 3.
  await areas(["bluetooth", "airplane", "notifications"])
  assert.deepEqual(slotLabels(), ["slot:network", "Bluetooth", "slot:modem", "Airplane mode", "Do not disturb"])

  // When all switch areas are gone, the tile grid clears cleanly.
  await areas(["power"])
  assert.equal(grid().children.length, 0)
  assert.equal(doc.querySelectorAll("dialog[aria-label='Quick settings'] [role=switch], dialog[aria-label='Quick settings'] input").length, 0)
})

test("Location and agent access share two switches across Control Center and Settings", async t => {
  const { doc, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1047 }))
  await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
  const publish = async (result: unknown, detail = false) => act(async () => {
    kernel.emit({ event: "kernel_resource_changed", resource: detail ? "device_area" : "device_areas",
      params: detail ? { area: "location" } : {}, revision: JSON.stringify(result), body: { snapshot: { data: { result } } } } as never)
  })
  const locationState = { enabled: false, allow_agents: false, tracking: false, in_use: false, actor: null, interval_s: null, issue: null }
  await publish({ op: "areas", areas: [{ area: "location", availability: { state: "available", service: "ModemManager" } }] })
  await publish({ op: "location", location: locationState }, true)
  let storageAvailable = true
  const receiverLost = () => publish({ op: "areas", areas: [{ area: "location", availability: { state: "absent", reason: "Receiver disconnected" } }] })
  const writes: unknown[] = []
  const send = kernel.send.bind(kernel)
  kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    if (!("Device" in request)) return send<T>(request)
    const { command } = request.Device as { command: { enabled?: boolean; allowed?: boolean } }
    writes.push(command)
    locationState.enabled = command.enabled ?? locationState.enabled
    locationState.allow_agents = command.allowed ?? locationState.allow_agents
    if (!storageAvailable) throw new Error("Could not save device settings.")
    return { Device: { result: { op: "location", location: { ...locationState } } } } as T
  }
  await act(async () => { swipe(doc.querySelector(".phone-status-bar")!, 8, 205) })
  const tile = (name: string) => doc.querySelector<HTMLButtonElement>(`.quick-tile[aria-label="${name}"]`)!
  await act(async () => tile("Location").click())
  await act(async () => tile("Agent location").click())
  await receiverLost()
  assert.equal(tile("Location").getAttribute("aria-checked"), "true")
  assert.equal(tile("Agent location").getAttribute("aria-checked"), "true")
  await act(async () => {
    tile("Agent location").dispatchEvent(new doc.defaultView!.KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }))
  })
  await appears(() => doc.querySelector("[data-device-panel=location]"), "Settings shows the Location panel")
  assert.match(doc.querySelector("[data-device-panel=location]")!.textContent!, /Receiver disconnected/)
  await publish({ op: "areas", areas: [{ area: "location", availability: { state: "available", service: "ModemManager" } }] })
  const switches = doc.querySelectorAll<HTMLInputElement>("[data-device-panel=location] [role=switch]")
  assert.equal(switches.length, 2)
  assert.ok(switches[0]!.checked && switches[1]!.checked)
  const indicator = () => doc.querySelector(".phone-status-bar [data-location-indicator]")
  assert.ok(indicator() === null)
  await publish({ op: "location", location: { ...locationState, actor: "Assistant", in_use: true, tracking: true, interval_s: 60 } }, true)
  assert.match(indicator()!.getAttribute("aria-label")!, /Location in use.*Assistant/)
  await receiverLost()
  assert.ok(indicator(), "An active run stays visible while its receiver is unavailable")
  assert.ok(switches[1]!.isConnected)
  assert.match(doc.querySelector("[data-device-panel=location]")!.textContent!, /Stop/)
  const retryDenied = async (label: string) => {
    const retry = () => doc.querySelector<HTMLButtonElement>("[data-device-panel=location] button[data-retry-off]")
    await publish({ op: "location", location: { ...locationState, issue: "Location settings were not saved. Check storage and retry before restarting." } }, true)
    assert.ok(retry(), "Settings needs a retry that never grants access")
    assert.equal(retry()!.textContent, label)
    await act(async () => retry()!.click())
    assert.equal(retry()!.textContent, label)
    assert.ok(indicator() === null)
    storageAvailable = true
    await act(async () => retry()!.click())
    assert.ok(retry() === null)
    assert.ok(indicator() === null)
  }
  storageAvailable = false
  await act(async () => switches[1]!.click())
  await retryDenied("Keep agent access off")
  assert.ok(switches[0]!.checked && !switches[1]!.checked)
  assert.ok(indicator() === null)
  assert.ok(switches[0]!.isConnected)
  storageAvailable = false
  await act(async () => switches[0]!.click())
  await retryDenied("Keep Location off")
  assert.ok(!switches[0]!.checked && !switches[1]!.checked)
  await publish({ op: "areas", areas: [{ area: "location", availability: { state: "available", service: "ModemManager" } }] })
  await publish({ op: "location", location: { ...locationState } }, true)
  assert.ok(indicator() === null)
  assert.equal(locationState.enabled, false)
  assert.equal(locationState.allow_agents, false)
  assert.deepEqual(writes, [
    { op: "location", action: "set_enabled", enabled: true },
    { op: "location", action: "set_agents", allowed: true },
    { op: "location", action: "set_agents", allowed: false },
    { op: "location", action: "set_agents", allowed: false },
    { op: "location", action: "set_agents", allowed: false },
    { op: "location", action: "set_enabled", enabled: false },
    { op: "location", action: "set_enabled", enabled: false },
    { op: "location", action: "set_enabled", enabled: false },
  ])
})

test("Location settings actions surface a visible reason when a request fails without a feed update", async t => {
  const { doc, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1047 }))
  await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
  const publish = async (result: unknown, detail = false) => act(async () => {
    kernel.emit({ event: "kernel_resource_changed", resource: detail ? "device_area" : "device_areas",
      params: detail ? { area: "location" } : {}, revision: JSON.stringify(result), body: { snapshot: { data: { result } } } } as never)
  })
  const locationState = { enabled: true, allow_agents: true, tracking: true, in_use: true, actor: "Assistant", interval_s: 60, issue: null as string | null }
  await publish({ op: "areas", areas: [{ area: "location", availability: { state: "available", service: "ModemManager" } }] })
  await publish({ op: "location", location: { ...locationState } }, true)
  let failure: Error | null = null
  const send = kernel.send.bind(kernel)
  kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    if ("Device" in request && failure) throw failure
    return send<T>(request)
  }
  await act(async () => { swipe(doc.querySelector(".phone-status-bar")!, 8, 205) })
  await act(async () => {
    doc.querySelector<HTMLButtonElement>('.quick-tile[aria-label="Location"]')!
      .dispatchEvent(new doc.defaultView!.KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }))
  })
  const panel = () => doc.querySelector("[data-device-panel=location]")!
  await appears(panel, "Settings shows the Location panel")
  const toast = () => doc.querySelector<HTMLElement>(".toast")
  const switches = () => panel().querySelectorAll<HTMLInputElement>("[role=switch]")
  const stopButton = () => Array.from(panel().querySelectorAll<HTMLButtonElement>("button")).find(btn => btn.textContent === "Stop")!

  failure = new Error("Request timed out")
  await act(async () => stopButton().click())
  assert.ok(toast(), "Stop rejection without a feed update must show a visible notice")
  assert.match(toast()!.textContent!, /Couldn’t stop Location.*didn’t answer in time/)
  assert.ok(stopButton().isConnected, "active run remains visible until the machine confirms stop")

  failure = new Error("Permission denied")
  await act(async () => switches()[1]!.click())
  assert.match(toast()!.textContent!, /Couldn’t turn off agent location access.*Permission denied/)

  failure = new Error("Location service busy")
  await act(async () => switches()[0]!.click())
  assert.match(toast()!.textContent!, /Couldn’t turn off Location.*Location service busy/)

  await publish({ op: "location", location: { ...locationState, enabled: true, allow_agents: false, in_use: false, tracking: false, actor: null, interval_s: null,
    issue: "Location settings were not saved. Check storage and retry before restarting." } }, true)
  failure = new Error("Storage read-only")
  await act(async () => panel().querySelector<HTMLButtonElement>("button[data-retry-off]")!.click())
  assert.match(toast()!.textContent!, /Couldn’t turn off agent location access.*Storage read-only/)

  failure = new Error("Policy blocked")
  await act(async () => switches()[1]!.click())
  assert.match(toast()!.textContent!, /Couldn’t allow agents to use location.*Policy blocked/)

  await publish({ op: "location", location: { ...locationState, enabled: false, allow_agents: false, in_use: false, tracking: false, actor: null, interval_s: null,
    issue: "Location settings were not saved. Check storage and retry before restarting." } }, true)
  failure = new Error("Disk full")
  await act(async () => panel().querySelector<HTMLButtonElement>("button[data-retry-off]")!.click())
  assert.match(toast()!.textContent!, /Couldn’t turn off Location.*Disk full/)

  failure = new Error("Receiver unavailable")
  await act(async () => switches()[0]!.click())
  assert.match(toast()!.textContent!, /Couldn’t turn on Location.*Receiver unavailable/)
})

test("Location Quick Settings tiles surface failure notices and save/retry issues", async t => {
  const { doc, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1047 }))
  await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
  const publish = async (result: unknown, detail = false) => act(async () => {
    kernel.emit({ event: "kernel_resource_changed", resource: detail ? "device_area" : "device_areas",
      params: detail ? { area: "location" } : {}, revision: JSON.stringify(result), body: { snapshot: { data: { result } } } } as never)
  })
  const locationState = { enabled: true, allow_agents: true, tracking: false, in_use: false, actor: null as string | null, interval_s: null as number | null, issue: null as string | null }
  await publish({ op: "areas", areas: [{ area: "location", availability: { state: "available", service: "ModemManager" } }] })
  await publish({ op: "location", location: { ...locationState } }, true)
  let failure: Error | null = null
  const writes: unknown[] = []
  const send = kernel.send.bind(kernel)
  kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    if ("Device" in request) {
      writes.push((request.Device as { readonly command: unknown }).command)
      if (failure) throw failure
      return {
        Device: {
          result: {
            op: "location",
            location: { ...locationState, enabled: true, allow_agents: false, issue: null },
          },
        },
      } as T
    }
    return send<T>(request)
  }
  await act(async () => { swipe(doc.querySelector(".phone-status-bar")!, 8, 205) })
  const dialog = () => doc.querySelector<HTMLDialogElement>("dialog.phone-quick")!
  const tile = (label: string) => dialog().querySelector<HTMLButtonElement>(`.quick-tile[aria-label="${label}"]`)!
  const toast = () => doc.querySelector<HTMLElement>(".toast")

  failure = new Error("Request timed out")
  await act(async () => tile("Location").click())
  assert.ok(toast(), "Quick Settings Location tile failure must surface a visible notice")
  assert.match(toast()!.textContent!, /Couldn’t turn off Location.*didn’t answer in time/)

  failure = new Error("Permission denied")
  await act(async () => tile("Agent location").click())
  assert.match(toast()!.textContent!, /Couldn’t turn off agent location access.*Permission denied/)

  await publish({
    op: "location",
    location: {
      ...locationState,
      enabled: true,
      allow_agents: false,
      issue: "Location settings were not saved. Check storage and retry before restarting.",
    },
  }, true)
  const alert = dialog().querySelector<HTMLElement>('[role="alert"]')
  assert.ok(alert, "Quick Settings must display locationState.issue")
  assert.match(alert!.textContent!, /Location settings were not saved/)
  const retry = () => dialog().querySelector<HTMLButtonElement>("button[data-retry-off]")
  assert.ok(retry(), "Quick Settings must offer a retry-off button when revocation failed to save")
  assert.equal(retry()!.textContent, "Keep agent access off")

  failure = new Error("Storage read-only")
  await act(async () => retry()!.click())
  assert.match(toast()!.textContent!, /Couldn’t turn off agent location access.*Storage read-only/)

  failure = null
  const toastBeforeRetry = toast()?.textContent ?? null
  await act(async () => retry()!.click())
  assert.deepEqual(writes.at(-1), { op: "location", action: "set_agents", allowed: false })
  assert.equal(toast()?.textContent ?? null, toastBeforeRetry, "successful retry must not emit a new failure notice")
  assert.equal(dialog().querySelector('[role="alert"]'), null)
  assert.equal(retry(), null)
})

test("1365 Wave 10: edge swipes trigger on touchmove threshold without waiting for touchend", async t => {
  const { doc, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  const bar = await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
  const panel = () => doc.querySelector("dialog[aria-label='Quick settings']")
  const fire = (el: Element, type: string, clientX: number, clientY: number) => {
    const event = new el.ownerDocument.defaultView!.Event(type, { bubbles: true, cancelable: true })
    const changedTouches = [{ clientX, clientY, identifier: 1 }]
    Object.assign(event, { touches: type === "touchend" ? [] : changedTouches, changedTouches })
    el.dispatchEvent(event)
  }
  await act(async () => {
    fire(bar, "touchstart", 120, 8)
    fire(bar, "touchmove", 120, 32)
  })
  assert.equal(panel(), null, "below 48px threshold does not open early")
  await act(async () => { fire(bar, "touchmove", 120, 70) })
  assert.ok(panel(), "crossing 48px in touchmove opens Quick settings before touchend")
  await act(async () => { fire(bar, "touchend", 120, 140) })
  assert.ok(panel(), "subsequent touchend does not double-fire or close Quick settings")
  await act(async () => {
    fire(panel()!, "touchstart", 120, 190)
    fire(panel()!, "touchmove", 120, 120)
  })
  assert.equal(panel(), null, "crossing 48px upward in touchmove closes Quick settings before touchend")
})

test("1394 Wave 24: PhoneStatusBar bottom home-edge drag targets the active Desk when multiple Desks are retained", async t => {
  const prevMatchMedia = window.matchMedia
  const { doc, openRoom, kernel } = await mount(t, kiosk)
  t.after(() => { window.matchMedia = prevMatchMedia })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await openRoom()

  // Simulate a retained inactive Desk 1 sitting ahead of the active Desk 2 in DOM order, both with unhidden focused frames.
  const shell = doc.querySelector<HTMLElement>(".shell")!
  const activeDesktop = shell.querySelector<HTMLElement>(":scope > .desktop[data-desk-active='true']")!
  const activeFrame = activeDesktop.querySelector<HTMLElement>(":scope > .window-layer > .window-frame:not([hidden])")!
  const activeHome = activeDesktop.querySelector<HTMLElement>(":scope > .desktop-home")!
  const inactiveDesktop = doc.createElement("main")
  inactiveDesktop.className = "desktop"
  inactiveDesktop.dataset.deskActive = "false"
  inactiveDesktop.inert = true
  inactiveDesktop.innerHTML = `<div class="desktop-home" inert></div><div class="window-layer"><section class="window-frame" data-window-id="retained-desk-1"></section></div>`
  shell.insertBefore(inactiveDesktop, activeDesktop)
  const inactiveHome = inactiveDesktop.querySelector<HTMLElement>(".desktop-home")!
  const inactiveFrame = inactiveDesktop.querySelector<HTMLElement>(".window-frame")!
  Object.defineProperty(inactiveFrame, "offsetHeight", { configurable: true, value: 800 })
  Object.defineProperty(activeFrame, "offsetHeight", { configurable: true, value: 800 })

  const edge = doc.querySelector<HTMLElement>(".phone-home-edge")!
  edge.getBoundingClientRect = () => ({ top: 896, bottom: 912, left: 0, right: 432, width: 432, height: 16, x: 0, y: 896, toJSON() {} })
  window.matchMedia = ((query: string) => ({
    matches: query.includes("prefers-reduced-motion: no-preference") || query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const fire = (type: string, x: number, y: number, ts: number) => {
    const ev = new doc.defaultView!.Event(type, { bubbles: true, cancelable: true })
    const list = [{ clientX: x, clientY: y, identifier: 1 }]
    Object.defineProperty(ev, "timeStamp", { configurable: true, value: ts })
    Object.assign(ev, { touches: type === "touchend" ? [] : list, changedTouches: list })
    edge.dispatchEvent(ev)
  }

  await act(async () => {
    fire("touchstart", 216, 904, 100)
    fire("touchmove", 216, 840, 220)
  })
  assert.equal(activeHome.dataset.homeDragging, "true", "active Desk 2 inert home layer must enter dragging state")
  assert.equal(activeHome.hasAttribute("inert"), true, "active Desk 2 home layer stays inert while dragging")
  assert.equal(activeFrame.dataset.homeDragging, "true", "active Desk 2 frame must enter dragging state")
  assert.match(activeFrame.style.transform, /translate3d\(0, -\d+px, 0\) scale\(0\.\d+\)/)
  assert.equal(inactiveHome.dataset.homeDragging, undefined, "retained Desk 1 home must not be modified")
  assert.equal(inactiveFrame.dataset.homeDragging, undefined, "retained Desk 1 frame must not be modified")
  assert.equal(inactiveFrame.style.transform, "")

  const dock = shell.querySelector<HTMLElement>(":scope > .dock")!, prompt = shell.querySelector<HTMLElement>(":scope > .prompt-bar")!
  const bars = () => [dock.style.transform, dock.style.opacity, prompt.style.transform]
  await act(async () => {
    fire("touchmove", 216, 890, 400)
    fire("touchend", 216, 890, 600)
  })
  assert.deepEqual(bars(), ["", "", ""], "a swipe taken back leaves the Dock and the input bar with the window")
  await act(async () => {
    const back = new doc.defaultView!.Event("transitionend", { bubbles: true })
    activeFrame.dispatchEvent(Object.assign(back, { propertyName: "transform" }))
  })
  assert.equal(shell.getAttribute("data-phone-window"), "true", "a swipe taken back keeps the window")
  await act(async () => {
    fire("touchstart", 216, 904, 700)
    fire("touchmove", 216, 800, 780)
  })
  await act(async () => { fire("touchend", 216, 720, 840) })
  assert.equal(shell.getAttribute("data-phone-window"), "true", "the page has not drawn the Desk yet")
  assert.equal(dock.style.transform, "none", "the Dock comes in with the finger's lift")
  assert.equal(prompt.style.transform, "var(--prompt-desk-place)", "the input bar goes to its place on the Desk with the finger's lift")
  await act(async () => { fire("touchstart", 216, 904, 900) })
  assert.equal(shell.getAttribute("data-phone-window"), null, "a second touch on the way brings the Desk at once")
  assert.deepEqual(bars(), ["", "", ""], "the Desk's own rules hold the bars again")
  assert.equal(activeHome.dataset.homeDragging, undefined)
  assert.equal(activeFrame.dataset.homeDragging, undefined)
})

test("Location settings offers the keep-off retry only for a failed save, never under a GPS issue", async t => {
  const { doc, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1047 }))
  await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
  const publish = async (result: unknown, detail = false) => act(async () => {
    kernel.emit({ event: "kernel_resource_changed", resource: detail ? "device_area" : "device_areas",
      params: detail ? { area: "location" } : {}, revision: JSON.stringify(result), body: { snapshot: { data: { result } } } } as never)
  })
  const idle = { enabled: true, allow_agents: false, tracking: false, in_use: false, actor: null, interval_s: null }
  await publish({ op: "areas", areas: [{ area: "location", availability: { state: "available", service: "ModemManager" } }] })
  await publish({ op: "location", location: { ...idle, issue: null } }, true)
  const writes: unknown[] = []
  const send = kernel.send.bind(kernel)
  kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    if (!("Device" in request)) return send<T>(request)
    writes.push((request.Device as { command: unknown }).command)
    return { Device: { result: { op: "location", location: { ...idle, issue: null } } } } as T
  }
  await act(async () => { swipe(doc.querySelector(".phone-status-bar")!, 8, 205) })
  await act(async () => {
    doc.querySelector<HTMLButtonElement>('.quick-tile[aria-label="Location"]')!
      .dispatchEvent(new doc.defaultView!.KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }))
  })
  const panel = () => doc.querySelector("[data-device-panel=location]")!
  await appears(panel, "Settings shows the Location panel")
  const retry = () => panel().querySelector<HTMLButtonElement>("button[data-retry-off]")
  const alert = () => panel().querySelector<HTMLElement>("[role=alert]")

  for (const issue of ["No fresh location fix. Move outdoors and try again.", "No GPS receiver found. Connect a modem or configure GeoClue’s local location file."]) {
    await publish({ op: "location", location: { ...idle, issue } }, true)
    assert.equal(alert()?.textContent, issue)
    assert.ok(retry() === null, `a GPS issue must not offer a settings retry: ${issue}`)
    await publish({ op: "location", location: { ...idle, enabled: false, issue } }, true)
    assert.ok(retry() === null, `a GPS issue must not offer a settings retry with Location off: ${issue}`)
  }

  await publish({ op: "location", location: { ...idle, issue: "Location settings were not saved. Check storage and retry before restarting." } }, true)
  assert.equal(retry()?.textContent, "Keep agent access off", "a failed agent-access save still offers its retry")
  await act(async () => retry()!.click())
  assert.ok(retry() === null)
  await publish({ op: "location", location: { ...idle, enabled: false, allow_agents: false,
    issue: "Could not read Location settings. Both switches are off. Check storage and save again." } }, true)
  assert.equal(retry()?.textContent, "Keep Location off", "an unreadable settings file still offers its retry")
  assert.deepEqual(writes, [{ op: "location", action: "set_agents", allowed: false }])
})

test("Location Quick Settings offers the keep-off retry only for a failed save, never under a GPS issue", async t => {
  const { doc, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1047 }))
  await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
  const publish = async (result: unknown, detail = false) => act(async () => {
    kernel.emit({ event: "kernel_resource_changed", resource: detail ? "device_area" : "device_areas",
      params: detail ? { area: "location" } : {}, revision: JSON.stringify(result), body: { snapshot: { data: { result } } } } as never)
  })
  const idle = { enabled: true, allow_agents: false, tracking: false, in_use: false, actor: null, interval_s: null }
  await publish({ op: "areas", areas: [{ area: "location", availability: { state: "available", service: "ModemManager" } }] })
  await publish({ op: "location", location: { ...idle, issue: null } }, true)
  await act(async () => { swipe(doc.querySelector(".phone-status-bar")!, 8, 205) })
  const issueRow = () => doc.querySelector<HTMLElement>(".quick-location-issue")
  const retry = () => issueRow()?.querySelector<HTMLButtonElement>("button[data-retry-off]") ?? null
  for (const enabled of [true, false]) {
    const issue = "No fresh location fix. Move outdoors and try again."
    await publish({ op: "location", location: { ...idle, enabled, issue } }, true)
    assert.equal(issueRow()?.querySelector("[role=alert]")?.textContent, issue, "the GPS issue itself stays visible")
    assert.ok(retry() === null, `a GPS issue must not offer a settings retry (Location ${enabled ? "on" : "off"})`)
  }
  await publish({ op: "location", location: { ...idle, issue: "Location settings were not saved. Check storage and retry before restarting." } }, true)
  assert.equal(retry()?.textContent, "Keep agent access off", "a failed save still offers its retry")
})

test("row 2249: home bar stays visible when Terminal keeps focus with keyboard closed, and chariox:phone-home returns to Desk", async t => {
  const { doc, openRoom, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1047 }))
  await openRoom()
  const edge = doc.querySelector<HTMLElement>(".phone-home-edge")!
  assert.ok(edge, "phone home edge renders")
  const term = doc.createElement("div")
  term.setAttribute("data-room-terminal-screen", "term-2249")
  const textarea = doc.createElement("textarea")
  term.append(textarea)
  doc.querySelector(".shell")!.append(term)
  t.after(() => {
    setPhoneKeyboardActive(false)
    term.remove()
  })

  await act(async () => {
    setPhoneKeyboardActive(true)
    setPhoneKeyboardVisible(true)
    textarea.focus()
  })
  assert.equal(edge.dataset.fieldFocused, "true", "home bar hides while in-app keyboard is open")
  await act(async () => {
    setPhoneKeyboardVisible(false)
  })
  assert.equal(doc.activeElement, textarea, "Terminal still holds typing focus")
  assert.equal(edge.dataset.fieldFocused, undefined, "home bar stays available when keyboard is closed")

  // Same rule for any ordinary text field (e.g. Contacts search): bar follows keyboard open state, not focus alone.
  const search = doc.createElement("input")
  search.type = "search"
  search.setAttribute("aria-label", "Search contacts")
  doc.querySelector(".shell")!.append(search)
  t.after(() => { search.remove() })
  await act(async () => {
    search.focus()
  })
  assert.equal(doc.activeElement, search, "ordinary search input holds focus")
  assert.equal(edge.dataset.fieldFocused, "true", "home bar hides while in-app keyboard opens for search input")
  // Closing the keyboard without blurring the input (e.g. Escape / hardware typing) restores the home bar while focus remains.
  await act(async () => {
    doc.dispatchEvent(new doc.defaultView!.KeyboardEvent("keydown", { key: "Escape", bubbles: true }))
  })
  assert.equal(doc.activeElement, search, "search input still holds focus after keyboard closes")
  assert.equal(edge.dataset.fieldFocused, undefined, "home bar returns when keyboard closes even while search input stays focused")

  // Prompt bar textarea: dismissing the in-app keyboard while the prompt keeps focus must clear data-phone-typing on .prompt-bar, .dock, and .phone-home-edge together.
  const promptBar = doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const promptField = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const dock = doc.querySelector<HTMLElement>(".shell > .dock")!
  await act(async () => { promptField.focus() })
  assert.equal(edge.dataset.phoneTyping, "true", "home bar hides while in-app keyboard is open for prompt")
  assert.equal(promptBar.dataset.phoneTyping, "true", "prompt bar enters typing state while in-app keyboard is open")
  assert.equal(dock.dataset.phoneTyping, "true", "dock hides while in-app keyboard is open for prompt")
  await act(async () => {
    doc.dispatchEvent(new doc.defaultView!.KeyboardEvent("keydown", { key: "Escape", bubbles: true }))
  })
  assert.equal(doc.activeElement, promptField, "prompt textarea still holds focus after Escape")
  assert.equal(edge.dataset.fieldFocused, undefined, "home bar clears fieldFocused after prompt keyboard closes")
  assert.equal(edge.dataset.phoneTyping, undefined, "home bar clears phoneTyping after prompt keyboard closes")
  assert.equal(dock.dataset.phoneTyping, undefined, "dock clears phoneTyping after prompt keyboard closes")
  assert.equal(promptBar.dataset.phoneTyping, "false", "prompt bar clears phoneTyping after keyboard closes so it stays above home bar and Desk dock")

  assert.equal(doc.querySelector(".shell")!.getAttribute("data-phone-window"), "true")
  await act(async () => {
    doc.dispatchEvent(new doc.defaultView!.Event("chariox:phone-home"))
  })
  assert.equal(doc.querySelector(".shell")!.getAttribute("data-phone-window"), null, "chariox:phone-home returns to Desk")
  // On Desk with prompt focused and Escape closing the keyboard, prompt bar and dock stay in sync (dock never covers prompt bar).
  await act(async () => { promptField.blur() })
  await act(async () => { promptField.focus() })
  assert.equal(promptBar.dataset.phoneTyping, "true", "Desk prompt enters typing state when keyboard opens")
  assert.equal(dock.dataset.phoneTyping, "true", "Desk dock hides when keyboard opens")
  await act(async () => {
    doc.dispatchEvent(new doc.defaultView!.KeyboardEvent("keydown", { key: "Escape", bubbles: true }))
  })
  assert.equal(promptBar.dataset.phoneTyping, "false", "Desk prompt returns above dock when keyboard closes")
  assert.equal(dock.dataset.phoneTyping, undefined, "Desk dock reappears when keyboard closes")
})

test("row 2249: Rooms overview shows the home bar above the sheet and closes on home swipe without Back", async t => {
  const { doc, openRoom, kernel, click } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1047 }))
  await openRoom()
  const edge = doc.querySelector<HTMLElement>(".phone-home-edge")!
  const host = doc.querySelector<HTMLElement>(".terminal-os")!

  // Return to Desk so no window is focused, then open Rooms overview from the Desk dock.
  await act(async () => { doc.dispatchEvent(new doc.defaultView!.Event("chariox:phone-home")) })
  assert.equal(host.dataset.phoneWindow, undefined, "back on Desk with no focused window")
  await click('[data-dock-item="room"]')
  assert.equal(Boolean(doc.querySelector('.service-window-overview [aria-label="Rooms"]')), true, "Rooms overview opens")

  assert.equal(host.dataset.phoneOverlay, "true", "host marks active phone overlay so home bar renders")
  assert.match(phoneQuickStyles, /\[data-phone-overlay="true"\][^}]*\.phone-home-edge/, "phoneQuickStyles shows .phone-home-edge over phone overlays")
  edge.getBoundingClientRect = () => ({ top: 896, bottom: 912, left: 0, right: 432, width: 432, height: 16, x: 0, y: 896, toJSON() {} })
  await act(async () => { swipe(edge, 908, 720) })
  assert.equal(Boolean(doc.querySelector('.service-window-overview [aria-label="Rooms"]')), false, "home swipe closes Rooms overview without pressing Back")
  assert.equal(host.dataset.phoneOverlay, undefined, "overlay marker clears after home swipe")
})

test("row 2387: memo PhoneStatusBar started locked still runs edge swipes and latest onDesk after unlock", async t => {
  const { createRoot } = await import("react-dom/client")
  const { DataProvider } = await import("./data/data-context.js")
  const { default: PhoneStatusBar } = await import("./phone-status-bar.js")
  const prevAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  const dialogProto = window.HTMLDialogElement?.prototype as (HTMLDialogElement & { showModal?: () => void; close?: () => void }) | undefined
  const prevShowModal = dialogProto?.showModal
  const prevClose = dialogProto?.close
  if (dialogProto && !dialogProto.showModal) {
    dialogProto.showModal = function showModal() { this.setAttribute("open", "") }
    dialogProto.close = function close() { this.removeAttribute("open") }
  }
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.dataset.phoneWindow = "true"
  host.innerHTML = `<div class="shell" data-phone-window="true"><main class="desktop" data-desk-active="true"><div class="desktop-home" inert></div><div class="window-layer"><section class="window-frame" data-window-id="w-locked"></section></div></main><aside class="dock"></aside><div class="prompt-bar"></div></div>`
  document.body.appendChild(host)
  const mountNode = document.createElement("div")
  host.prepend(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    if (dialogProto) {
      if (prevShowModal) dialogProto.showModal = prevShowModal
      else delete (dialogProto as Partial<HTMLDialogElement>).showModal
      if (prevClose) dialogProto.close = prevClose
      else delete (dialogProto as Partial<HTMLDialogElement>).close
    }
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = prevAct
  })

  const none = { state: "missing" as const }
  const holders: readonly never[] = []
  const store = { view: () => none, holders: () => holders, subscribe: () => () => {}, put: () => {} } as unknown as Parameters<typeof DataProvider>[0]["store"]
  const navigator = {
    kernels: { subscribe: () => () => {}, get: () => ({ byId: {} }) },
    watchKernelResource: () => () => {},
    requestKernel: async () => ({ Device: { result: { op: "areas", areas: [] } } }),
  } as unknown as Parameters<typeof PhoneStatusBar>[0]["navigator"]
  const kernelId = id("k1")

  let firstDeskCalls = 0
  let secondDeskCalls = 0
  const firstDesk = () => { firstDeskCalls += 1 }
  const secondDesk = () => { secondDeskCalls += 1 }

  const renderBar = (locked: boolean, onDesk: () => void) => (
    <DataProvider store={store}>
      <PhoneStatusBar
        navigator={navigator}
        kernel={kernelId}
        height={32}
        locked={locked}
        onDesk={onDesk}
        onSettings={() => {}}
        cards={[]}
        openApp={() => {}}
      />
    </DataProvider>
  )

  // First render with locked=true (page started while the phone is locked).
  await act(async () => { root.render(renderBar(true, firstDesk)) })
  // Unlock and update onDesk (as happens when the page unlocks or re-renders).
  await act(async () => { root.render(renderBar(false, secondDesk)) })

  const edge = host.querySelector<HTMLElement>(".phone-home-edge")!
  const bar = host.querySelector<HTMLElement>(".phone-status-bar")!
  assert.ok(edge && bar, "PhoneStatusBar mounted edge and status bar")
  edge.getBoundingClientRect = () => ({ top: 896, bottom: 912, left: 0, right: 432, width: 432, height: 16, x: 0, y: 896, toJSON() {} })

  await act(async () => { swipe(edge, 908, 720) })
  assert.equal(firstDeskCalls, 0, "stale first onDesk must not be called")
  assert.equal(secondDeskCalls, 1, "bottom home swipe after unlock must call latest onDesk")

  await act(async () => { swipe(bar, 10, 112) })
  assert.ok(host.querySelector("dialog[aria-label='Quick settings']"), "top pull-down after unlock must open Quick settings")
})

test("row 2405: App-opened Overlay and standalone PhoneSheet mark data-phone-overlay and close in one home swipe", async t => {
  const { Overlay } = await import("./overlay.js")
  const { PhoneSheet } = await import("./phone-sheet.js")
  const { createRoot } = await import("react-dom/client")
  const { doc, openRoom, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1047 }))
  await openRoom()
  const host = doc.querySelector<HTMLElement>(".terminal-os")!
  const shell = doc.querySelector<HTMLElement>(".shell")!
  const edge = doc.querySelector<HTMLElement>(".phone-home-edge")!
  edge.getBoundingClientRect = () => ({ top: 896, bottom: 912, left: 0, right: 432, width: 432, height: 16, x: 0, y: 896, toJSON() {} })

  // Mount an App-owned Overlay (like Browser tabs) and a standalone PhoneSheet menu inside the shell.
  const portalContainer = doc.createElement("div")
  shell.appendChild(portalContainer)
  const root = createRoot(portalContainer)
  t.after(async () => {
    await act(async () => root.unmount())
    portalContainer.remove()
  })

  let overlayOpen = true
  let menuOpen = true
  const renderSheets = () => (
    <>
      {overlayOpen ? (
        <Overlay label="App sheet" className="app-test-sheet" onClose={() => { overlayOpen = false }}>
          <div>Sheet body</div>
        </Overlay>
      ) : null}
      {menuOpen ? (
        <div className="provider-menu" role="menu" aria-label="App menu">
          <PhoneSheet back={() => { menuOpen = false }} />
          <button type="button" role="menuitem">Action</button>
        </div>
      ) : null}
    </>
  )

  await act(async () => root.render(renderSheets()))
  assert.equal(host.dataset.phoneOverlay, "true", "App-opened Overlay/PhoneSheet sets data-phone-overlay")
  assert.equal(shell.dataset.phoneWindow, "true", "window is open underneath")

  // Home swipe dismisses both App-opened sheets and returns to Desk in one swipe.
  await act(async () => { swipe(edge, 908, 720) })
  assert.equal(overlayOpen, false, "home swipe closes App-opened Overlay")
  assert.equal(menuOpen, false, "home swipe closes standalone PhoneSheet menu")
  await act(async () => root.render(renderSheets()))
  assert.equal(host.dataset.phoneOverlay, undefined, "data-phone-overlay clears once sheets unmount")
  assert.equal(shell.dataset.phoneWindow, undefined, "home swipe returned to Desk")
})

test("row 2405: compact non-PhoneSheet useChoiceMenu dropdown (BrowserAudioPill / PhoneBar) marks data-phone-overlay and closes on home swipe", async t => {
  const { useRef } = await import("react")
  const { createRoot } = await import("react-dom/client")
  const { useChoiceMenu } = await import("./use-choice-menu.js")
  const { doc, openRoom, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1047 }))
  await openRoom()
  const host = doc.querySelector<HTMLElement>(".terminal-os")!
  const shell = doc.querySelector<HTMLElement>(".shell")!
  const edge = doc.querySelector<HTMLElement>(".phone-home-edge")!
  edge.getBoundingClientRect = () => ({ top: 896, bottom: 912, left: 0, right: 432, width: 432, height: 16, x: 0, y: 896, toJSON() {} })

  const container = doc.createElement("div")
  shell.appendChild(container)
  const root = createRoot(container)
  t.after(async () => {
    await act(async () => root.unmount())
    container.remove()
  })

  let open = true
  function Dropdown({ shown }: { shown: boolean }) {
    const anchor = useRef<HTMLButtonElement>(null)
    const menu = useRef<HTMLDivElement>(null)
    useChoiceMenu(shown ? anchor.current : null, menu, () => { open = false })
    return (
      <>
        <button ref={anchor} type="button">Audio</button>
        {shown ? (
          <div ref={menu} className="provider-menu browser-audio-menu" role="menu" aria-label="Playing browser audio">
            <button type="button" role="menuitem">Mute</button>
          </div>
        ) : null}
      </>
    )
  }

  // First render mounts anchor; second render opens menu with anchor.current populated.
  await act(async () => root.render(<Dropdown shown={false} />))
  await act(async () => root.render(<Dropdown shown={true} />))
  assert.equal(host.dataset.phoneOverlay, "true", "compact non-PhoneSheet choice menu sets data-phone-overlay")
  assert.equal(shell.dataset.phoneWindow, "true", "window is open underneath")

  await act(async () => { swipe(edge, 908, 720) })
  assert.equal(open, false, "home swipe closes non-PhoneSheet choice menu")
  await act(async () => root.render(<Dropdown shown={false} />))
  assert.equal(host.dataset.phoneOverlay, undefined, "data-phone-overlay clears once dropdown unmounts")
  assert.equal(shell.dataset.phoneWindow, undefined, "home swipe returned to Desk")
})

test("Room opens its own panel on the phone and returns focus after dismissal", async t => {
  const shell = await mount(t, { ...kiosk, beforeStart: codexConfigured })
  const { doc, kernel } = shell
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  const panel = doc.querySelector<HTMLElement>(".room-shell > .room-panel")!
  assert.ok(panel.hidden)
  const trigger = doc.querySelector<HTMLButtonElement>("[data-phone-window-menu]")!
  trigger.focus()
  await act(async () => trigger.click())
  assert.equal(panel.hidden, false)
  assert.ok(panel.contains(doc.activeElement))
  const agentRow = panel.querySelector<HTMLButtonElement>('[data-room-agent]')!
  assert.ok(agentRow)
  assert.equal(panel.querySelector('[data-pane-action="hide"]'), null, "narrow Room panel uses the normal agent row without a minus button")

  // Press-and-hold on an agent row opens the row's menu (with Hide) without closing the overlay panel.
  await act(async () => {
    const down = new doc.defaultView!.Event("pointerdown", { bubbles: true, cancelable: true })
    Object.assign(down, { pointerType: "touch", pointerId: 7, clientX: 80, clientY: 160 })
    agentRow.dispatchEvent(down)
  })
  await new Promise(resolve => setTimeout(resolve, 480))
  await act(async () => {
    const up = new doc.defaultView!.Event("pointerup", { bubbles: true, cancelable: true })
    Object.assign(up, { pointerType: "touch", pointerId: 7, clientX: 80, clientY: 160 })
    agentRow.dispatchEvent(up)
    agentRow.click()
  })
  assert.equal(panel.hidden, false, "releasing a press-and-hold must not close the overlay panel")
  assert.ok(doc.querySelector('.room-agent-menu [data-action="hide-agent"]'), "press-and-hold opens the agent menu with Hide")

  // Escape closes only RoomAgentMenu and leaves the overlay panel open.
  await act(async () => {
    doc.activeElement?.dispatchEvent(new doc.defaultView!.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  assert.equal(doc.querySelector(".room-agent-menu"), null, "Escape closes the agent menu")
  assert.equal(panel.hidden, false, "Escape while agent menu is open leaves the overlay panel open")

  // Opening the menu again then focusing the prompt bar closes both the overlay panel and the portaled menu.
  await act(async () => {
    agentRow.dispatchEvent(new doc.defaultView!.MouseEvent("contextmenu", { bubbles: true, cancelable: true }))
  })
  assert.ok(doc.querySelector(".room-agent-menu"), "contextmenu reopens the agent menu")
  const promptInputEarly = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => { promptInputEarly.focus() })
  assert.equal(panel.hidden, true, "focusing the prompt bar closes the overlay panel")
  assert.equal(doc.querySelector(".room-agent-menu"), null, "closing the overlay panel closes any open agent menu too")

  await act(async () => trigger.click())
  await shell.click(".room-panel-backdrop")
  assert.equal(panel.hidden, true)
  assert.equal(doc.activeElement, trigger)
  await act(async () => trigger.click())
  await shell.click(".room-panel [data-room-agent]")
  assert.equal(panel.hidden, true)
  assert.equal(doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.placeholder, "reviewer")

  await act(async () => trigger.click())
  assert.equal(panel.hidden, false)
  const promptInput = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => { promptInput.focus() })
  assert.equal(panel.hidden, true, "focusing the prompt bar closes the open overlay panel")
  assert.equal(doc.activeElement, promptInput, "closing on prompt-bar focus keeps focus on the message input")
})

test("opening and closing RoomAgentMenu on a wide desktop window does not mutate browser history", async t => {
  const shell = await mount(t, { compact: false, beforeStart: codexConfigured })
  const { doc, kernel } = shell
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  const historyBefore = doc.defaultView!.history.length
  const menuTrigger = doc.querySelector<HTMLButtonElement>(".room-panel [data-action='room-agent-menu']")!
  assert.ok(menuTrigger)
  await act(async () => menuTrigger.click())
  assert.ok(doc.querySelector(".room-agent-menu"), "desktop agent menu opens")
  assert.equal(doc.defaultView!.history.length, historyBefore, "opening RoomAgentMenu on desktop must not push browser history")
  await act(async () => {
    doc.activeElement?.dispatchEvent(new doc.defaultView!.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  assert.equal(doc.querySelector(".room-agent-menu"), null, "Escape closes desktop agent menu")
  assert.equal(doc.defaultView!.history.length, historyBefore, "closing RoomAgentMenu on desktop must not mutate browser history")
})

for (const standalone of [false, true]) {
  test(`3405 phone More switches Workflow views in a ${standalone ? "Workflow window" : "Room"} without adding the panel to Back history`, async t => {
    const { doc, kernel, click, openRoom } = await mount(t, { ...kiosk, beforeStart: codexConfigured })
    const previous = globalThis.ResizeObserver
    const observer = class { observe() {} unobserve() {} disconnect() {} }
    Object.assign(globalThis, { ResizeObserver: observer })
    Object.assign(doc.defaultView!, { ResizeObserver: observer })
    t.after(() => { Object.assign(globalThis, { ResizeObserver: previous }) })
    await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
    await openRoom()
    await click("[data-phone-window-menu]")
    await click('[data-action="create-room-workflow"]')
    await appears(() => doc.querySelector("[data-open-related-workflow]"), "Room opens the new workflow")
    if (standalone) await click("[data-open-related-workflow]")
    const active = () => [...doc.querySelectorAll(".room-shell")].at(-1)!
    await appears(() => active().querySelector(".workflow-view-tabs"), "workflow views mounted")
    const more = async (label: string) => {
      await click('[aria-label="More window actions"]')
      const item = [...doc.querySelectorAll<HTMLButtonElement>(".phone-bar-menu [role=menuitem]")].find(button => button.textContent === label)
      assert.ok(item && !item.disabled, `More offers ${label}`)
      await act(async () => item.click())
    }
    const heading = () => active().querySelector(".workflow-surface-page h3")?.textContent
    for (const name of ["Runs", "Live", "Code"]) {
      await more(name)
      assert.equal(heading(), name)
      if (name === "Code") assert.equal(active().querySelector(".workflow-code-page pre")?.textContent, "export default {}")
    }
    await click("[data-phone-window-menu]")
    await click(".room-panel-backdrop")
    await more("Back")
    assert.equal(active().querySelector(".room-panel-backdrop"), null)
    assert.equal(heading(), "Live")
    await more("Forward")
    assert.equal(heading(), "Code")
    await more("Canvas")
    assert.ok(active().querySelector(".workflow-canvas-shell:not([hidden])"))
  })
}
