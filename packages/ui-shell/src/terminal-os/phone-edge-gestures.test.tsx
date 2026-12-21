// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { codexConfigured, id, mount } from "./shell-test-support.js"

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
  const bar = doc.querySelector(".phone-status-bar")!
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
  assert.ok(panel(), "down from the status bar opens Quick settings")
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
  const panel = doc.querySelector("dialog[aria-label='Quick settings']")
  assert.ok(panel)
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
  test(`1090 the Desk after ${source} reaches the default assistant ${draft ? "and preserves the original draft" : "with no draft"}`, async t => {
    const shell = await mount(t, { ...kiosk, beforeStart: codexConfigured })
    const { doc, kernel } = shell
    await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
    const field = () => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    const type = (value: string) => act(async () => {
      field().value = value
      field().dispatchEvent(new doc.defaultView!.Event("input", { bubbles: true }))
    })
    const home = async (expectedPlaceholder = "Ask an assistant…") => {
      await act(async () => { swipe(doc.querySelector(".phone-home-edge")!, 907, 680) })
      assert.equal(field().placeholder, expectedPlaceholder)
      assert.equal(field().value, "")
    }
    await shell.openRoom()
    assert.equal(field().placeholder, "Message reviewer…")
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
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
    const requests = kernel.requests.slice(start)
    assert.equal(requests.filter(request => "Assistants" in request).length, 1)
    const sends = requests.flatMap(request => "SubmitPrompt" in request ? [request.SubmitPrompt as { session_id: string; target_agent_id: string; prompt: string }] : [])
    assert.deepEqual(sends.map(send => [send.session_id, send.target_agent_id, send.prompt]), [["hidden-assistant-1", "assistant-agent-1", text]])
    await home("Ask Assistant…")
    await shell.openRoom()
    assert.equal(field().placeholder, "Message reviewer…")
    assert.equal(field().value, draft)
  })
}

for (const [area, label] of [["airplane", "Airplane mode"], ["notifications", "Do not disturb"]] as const) {
  test("1090 " + label + " opens a live Settings switch without toggling and follows capability loss", async t => {
    const { doc, kernel } = await mount(t, kiosk)
    await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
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
  await act(async () => { swipe(doc.querySelector(".phone-status-bar")!, 8, 105) })
  assert.ok(doc.querySelector("#chariox-wifi-quick"), "Wi-Fi must remain reachable while disconnected")
  await click("#chariox-wifi-quick")
  assert.ok(doc.querySelector("#chariox-wifi-quick[aria-expanded=true]"))
})

test("Quick settings keeps stable tile grid slots during hydration and transient radio toggles", async t => {
  const { doc, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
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

test("1365 Wave 10: edge swipes trigger on touchmove threshold without waiting for touchend", async t => {
  const { doc, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  const bar = doc.querySelector(".phone-status-bar")!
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

  await act(async () => {
    fire("touchend", 216, 720, 280)
    const endEv = new doc.defaultView!.Event("transitionend", { bubbles: true })
    Object.assign(endEv, { propertyName: "transform" })
    activeFrame.dispatchEvent(endEv)
  })
  assert.equal(shell.getAttribute("data-phone-window"), null, "completing active Desk 2 swipe returns to Desk")
  assert.equal(activeHome.dataset.homeDragging, undefined)
  assert.equal(activeFrame.dataset.homeDragging, undefined)
})
