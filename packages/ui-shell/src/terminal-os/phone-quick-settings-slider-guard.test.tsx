// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { id, mount } from "./shell-test-support.js"

const kiosk = {
  compact: true,
  url: "https://app.test/terminal?kiosk=1&top_inset=32&machine=k1",
  entries: [{ kernelId: id("k1"), machineId: "machine-1", displayName: "Phone", issuer: "cloud", presence: "online" } as const],
}

function dispatchTouch(element: Element, type: "touchstart" | "touchmove" | "touchend" | "touchcancel", clientX: number, clientY: number) {
  const event = new element.ownerDocument.defaultView!.Event(type, { bubbles: true, cancelable: true })
  const changedTouches = [{ clientX, clientY, identifier: 1 }]
  Object.assign(event, { touches: type === "touchstart" || type === "touchmove" ? changedTouches : [], changedTouches })
  element.dispatchEvent(event)
}

function dispatchPointer(
  element: Element,
  type: "pointerdown" | "pointermove" | "pointerup" | "pointercancel",
  options: { readonly clientX: number; readonly clientY: number; readonly pointerType?: string; readonly pointerId?: number; readonly button?: number },
) {
  const win = element.ownerDocument.defaultView!
  const event = new win.Event(type, { bubbles: true, cancelable: true })
  Object.assign(event, {
    clientX: options.clientX,
    clientY: options.clientY,
    pointerType: options.pointerType ?? "touch",
    pointerId: options.pointerId ?? 1,
    isPrimary: true,
    button: options.button ?? 0,
  })
  element.dispatchEvent(event)
}

function setRangeValue(input: HTMLInputElement, next: number) {
  const win = input.ownerDocument.defaultView!
  const descriptor = Object.getOwnPropertyDescriptor(win.HTMLInputElement.prototype, "value")
  descriptor?.set?.call(input, String(next))
  input.dispatchEvent(new win.Event("input", { bubbles: true }))
  input.dispatchEvent(new win.Event("change", { bubbles: true }))
}

async function openQuickSettingsWithSliders(t: test.TestContext) {
  const { doc, kernel } = await mount(t, kiosk)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  const push = async (area: string, result: unknown) => act(async () => {
    kernel.emit({
      event: "kernel_resource_changed",
      resource: area ? "device_area" : "device_areas",
      params: area ? { area } : {},
      revision: JSON.stringify(result),
      body: { snapshot: { data: { result } } },
    } as never)
  })
  await push("", { op: "areas", areas: ["sound", "display"].map(area => ({ area, availability: { state: "available", service: "test" } })) })
  await push("sound", { op: "sound", sound: { outputs: [{ id: 1, name: "Speaker", default: true, volume_percent: 15, muted: false }], inputs: [] } })
  await push("display", { op: "display", display: { brightness_percent: 5 } })

  const sent: Record<string, unknown>[] = []
  const send = kernel.send.bind(kernel)
  kernel.send = async function<T>(request: Parameters<typeof send>[0]): Promise<T> {
    if (!("Device" in request)) return send<T>(request)
    const { command } = request.Device as { command: Record<string, unknown> }
    sent.push(command)
    if (command.op === "display") {
      return { Device: { result: { op: "display", display: { brightness_percent: Number(command.percent ?? 5) } } } } as T
    }
    return {
      Device: {
        result: {
          op: "sound",
          sound: { outputs: [{ id: 1, name: "Speaker", default: true, volume_percent: Number(command.percent ?? 15), muted: false }], inputs: [] },
        },
      },
    } as T
  }

  const openShade = async () => {
    await act(async () => {
      const bar = doc.querySelector(".phone-status-bar")!
      dispatchTouch(bar, "touchstart", 120, 8)
      dispatchTouch(bar, "touchend", 120, 112)
    })
  }
  await openShade()
  return { doc, sent, openShade }
}

test("vertical swipe-up starting on Quick Settings brightness or volume slider dismisses without mutating the level", async t => {
  const { doc, sent, openShade } = await openQuickSettingsWithSliders(t)
  const panel = () => doc.querySelector("dialog[aria-label='Quick settings']")
  const slider = (name: "Brightness" | "Volume") => doc.querySelector<HTMLInputElement>(`dialog[aria-label='Quick settings'] input[aria-label='${name}']`)!

  // 1. Reproduce OnePlus 6 live bug: touch starts on Brightness (5%) at the 51% track position and swipes up to close.
  const brightness = slider("Brightness")
  brightness.setPointerCapture = () => {}
  brightness.getBoundingClientRect = () => ({ left: 20, top: 300, right: 320, bottom: 344, width: 300, height: 44, x: 20, y: 300, toJSON: () => ({}) }) as DOMRect
  assert.equal(brightness.value, "5")

  await act(async () => {
    dispatchTouch(brightness, "touchstart", 170, 322)
    dispatchPointer(brightness, "pointerdown", { clientX: 170, clientY: 322, pointerType: "touch" })
    setRangeValue(brightness, 51)
    dispatchTouch(brightness, "touchmove", 171, 300)
    dispatchPointer(brightness, "pointermove", { clientX: 171, clientY: 300, pointerType: "touch" })
    dispatchTouch(brightness, "touchmove", 172, 230)
    dispatchPointer(brightness, "pointermove", { clientX: 172, clientY: 230, pointerType: "touch" })
    dispatchPointer(brightness, "pointerup", { clientX: 172, clientY: 230, pointerType: "touch" })
    setRangeValue(brightness, 51)
    dispatchTouch(brightness, "touchend", 172, 230)
  })
  assert.deepEqual(sent, [], "vertical swipe-up on Brightness must never commit a level change")
  assert.equal(Boolean(panel()), false, "vertical swipe-up starting on Brightness must close Quick settings")

  // 2. Same vertical swipe-up starting on Volume (15%) jumping to 82%.
  await openShade()
  const volume = slider("Volume")
  volume.setPointerCapture = () => {}
  volume.getBoundingClientRect = () => ({ left: 20, top: 240, right: 320, bottom: 284, width: 300, height: 44, x: 20, y: 240, toJSON: () => ({}) }) as DOMRect
  assert.equal(volume.value, "15")

  await act(async () => {
    dispatchTouch(volume, "touchstart", 266, 262)
    dispatchPointer(volume, "pointerdown", { clientX: 266, clientY: 262, pointerType: "touch" })
    setRangeValue(volume, 82)
    dispatchTouch(volume, "touchmove", 264, 240)
    dispatchPointer(volume, "pointermove", { clientX: 264, clientY: 240, pointerType: "touch" })
    dispatchPointer(volume, "pointerup", { clientX: 264, clientY: 170, pointerType: "touch" })
    dispatchTouch(volume, "touchend", 264, 170)
  })
  assert.deepEqual(sent, [], "vertical swipe-up on Volume must never commit a level change")
  assert.equal(Boolean(panel()), false, "vertical swipe-up starting on Volume must close Quick settings")

  // 3. Short aborted vertical drag (20px, below dismiss threshold) still keeps Brightness untouched at 5%.
  await openShade()
  const brightnessRetry = slider("Brightness")
  brightnessRetry.setPointerCapture = () => {}
  brightnessRetry.getBoundingClientRect = () => ({ left: 20, top: 300, right: 320, bottom: 344, width: 300, height: 44, x: 20, y: 300, toJSON: () => ({}) }) as DOMRect
  await act(async () => {
    dispatchTouch(brightnessRetry, "touchstart", 170, 322)
    dispatchPointer(brightnessRetry, "pointerdown", { clientX: 170, clientY: 322, pointerType: "touch" })
    setRangeValue(brightnessRetry, 51)
    dispatchPointer(brightnessRetry, "pointermove", { clientX: 171, clientY: 302, pointerType: "touch" })
    dispatchPointer(brightnessRetry, "pointerup", { clientX: 171, clientY: 302, pointerType: "touch" })
    dispatchTouch(brightnessRetry, "touchend", 171, 302)
  })
  assert.deepEqual(sent, [], "aborted vertical touch drag must never mutate Brightness")
  assert.equal(Boolean(panel()), true, "short 20px vertical drag stays below dismiss threshold")
  assert.equal(brightnessRetry.value, "5", "Brightness display remains at 5% after aborted vertical drag")
})

test("horizontal touch drag, mouse drag, and keyboard changes on Quick Settings sliders still commit cleanly", async t => {
  const { doc, sent } = await openQuickSettingsWithSliders(t)
  const panel = () => doc.querySelector("dialog[aria-label='Quick settings']")
  const brightness = doc.querySelector<HTMLInputElement>("dialog[aria-label='Quick settings'] input[aria-label='Brightness']")!
  const volume = doc.querySelector<HTMLInputElement>("dialog[aria-label='Quick settings'] input[aria-label='Volume']")!
  brightness.setPointerCapture = () => {}
  volume.setPointerCapture = () => {}
  brightness.getBoundingClientRect = () => ({ left: 20, top: 300, right: 320, bottom: 344, width: 300, height: 44, x: 20, y: 300, toJSON: () => ({}) }) as DOMRect
  volume.getBoundingClientRect = () => ({ left: 20, top: 240, right: 320, bottom: 284, width: 300, height: 44, x: 20, y: 240, toJSON: () => ({}) }) as DOMRect

  // Horizontal touch drag on Brightness from x=100 to x=230 (70% across 300px track: 1 + 0.7 * 99 = 70).
  await act(async () => {
    dispatchTouch(brightness, "touchstart", 100, 322)
    dispatchPointer(brightness, "pointerdown", { clientX: 100, clientY: 322, pointerType: "touch" })
    dispatchTouch(brightness, "touchmove", 140, 324)
    dispatchPointer(brightness, "pointermove", { clientX: 140, clientY: 324, pointerType: "touch" })
    dispatchTouch(brightness, "touchmove", 230, 323)
    dispatchPointer(brightness, "pointermove", { clientX: 230, clientY: 323, pointerType: "touch" })
    dispatchPointer(brightness, "pointerup", { clientX: 230, clientY: 323, pointerType: "touch" })
    dispatchTouch(brightness, "touchend", 230, 323)
  })
  assert.equal(Boolean(panel()), true, "horizontal drag on slider must keep Quick settings open")
  assert.equal(sent.length, 1)
  assert.deepEqual(sent[0], { op: "display", action: "set_brightness", percent: 70 })

  // Mouse drag on Volume commits final dragged value.
  await act(async () => {
    dispatchPointer(volume, "pointerdown", { clientX: 150, clientY: 262, pointerType: "mouse" })
    setRangeValue(volume, 60)
    dispatchPointer(volume, "pointerup", { clientX: 200, clientY: 262, pointerType: "mouse" })
  })
  assert.equal(sent.length, 2)
  assert.deepEqual(sent[1], { op: "sound", action: "set_volume", target: "output", percent: 60 })

  // Keyboard adjustment commits immediately.
  await act(async () => {
    const win = volume.ownerDocument.defaultView!
    volume.dispatchEvent(new win.KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }))
    setRangeValue(volume, 65)
  })
  assert.equal(sent.length, 3)
  assert.deepEqual(sent[2], { op: "sound", action: "set_volume", target: "output", percent: 65 })
})
