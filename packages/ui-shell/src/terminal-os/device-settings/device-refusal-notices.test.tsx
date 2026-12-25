// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1836: a device setting the machine refuses goes back to what the machine has, and the person reads why.
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act, type ReactNode } from "react"
import { createRoot } from "react-dom/client"
import type { BluetoothState, DeviceCommand, DisplayState, MobileState, SoundState } from "@chariox/kernel-client/device"
import { createDataStore, decodeWindowResources, type KernelId, type KernelRequest, type Navigator, type Resource } from "@chariox/terminal-domain"

import { ActionNoticeProvider, DataProvider } from "../data/data-context.js"
import { SelectedMachineContext } from "../selected-machine.js"
import { captureUiErrors } from "../test-ui-errors.js"
import { BluetoothPanel } from "./bluetooth-panel.js"
import { DisplayPanel } from "./display-panel.js"
import { MobilePanel } from "./mobile-panel.js"
import { SoundPanel } from "./sound-panel.js"

await decodeWindowResources()

const kernelId = "k-phone" as KernelId
const flush = () => act(async () => { await new Promise(done => setTimeout(done, 10)) })

const bluetooth: BluetoothState = {
  enabled: true,
  discovering: false,
  devices: [
    { address: "AA:00:00:00:00:01", name: "Headphones", kind: "audio", paired: true, connected: true },
    { address: "AA:00:00:00:00:02", name: "Speaker", kind: "audio", paired: false, connected: false },
  ],
}
const sound: SoundState = {
  outputs: [
    { id: 10, name: "Phone Speaker", default: true, volume_percent: 42, muted: false },
    { id: 11, name: "Headphones", default: false, volume_percent: 55, muted: false },
  ],
  inputs: [{ id: 20, name: "Internal Mic", default: true, volume_percent: 75, muted: true }],
  ringer: { volume_percent: 30, muted: false },
}
const display: DisplayState = { brightness_percent: 62 }
const mobile: MobileState = {
  sim: { state: "ready" },
  operator: "Vodafone.de",
  registration: "home",
  access_technology: "4g",
  signal_percent: 78,
  data_enabled: true,
  data_connected: true,
  data_roaming_allowed: false,
}
const states: Readonly<Record<string, unknown>> = {
  bluetooth: { result: { op: "bluetooth", bluetooth } },
  sound: { result: { op: "sound", sound } },
  display: { result: { op: "display", display } },
  modem: { result: { op: "mobile", mobile } },
}

/** One settings page of a machine that shows its state and refuses every change of it. */
async function refusingPage(t: test.TestContext, refusal: string, page: (navigator: Navigator) => ReactNode) {
  captureUiErrors(t)
  const data = createDataStore({ principal: "user-1", persistence: null })
  const navigator = {
    watchKernelResource(_kernel: KernelId, resource: Resource<unknown, unknown>, _params: unknown, feedParams: { readonly area?: string }, show: (value: unknown) => void) {
      const value = resource.sanitize(states[feedParams.area ?? ""])
      if (value !== undefined) {
        data.put(resource as Resource<unknown, undefined>, kernelId, undefined, value)
        queueMicrotask(() => show(value))
      }
      return () => {}
    },
    async requestKernel(_kernel: KernelId, request: KernelRequest): Promise<Record<string, unknown>> {
      const command = (request as { Device?: { command?: DeviceCommand } }).Device?.command
      if (command?.op === "bluetooth" && command.action === "set_discovering") return { Device: states["bluetooth"] }
      throw new Error(refusal)
    },
  } as unknown as Navigator
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const notices: string[] = []
  await act(async () => root.render(
    <DataProvider store={data}>
      <ActionNoticeProvider notify={text => { notices.push(text) }}>
        <SelectedMachineContext.Provider value={{ kernel: null, select: () => {} }}>{page(navigator)}</SelectedMachineContext.Provider>
      </ActionNoticeProvider>
    </DataProvider>,
  ))
  await flush()
  const find = <E extends HTMLElement>(selector: string): E => {
    const element = host.querySelector<E>(selector)
    assert.ok(element, `${selector} should be on the page`)
    return element
  }
  return {
    find,
    async press(selector: string, notice: string) {
      const before = find<HTMLInputElement>(selector).checked
      await act(async () => find(selector).click())
      await flush()
      assert.deepEqual(notices.splice(0), [notice])
      assert.equal(find<HTMLInputElement>(selector).checked, before, `${selector} shows what the machine has`)
    },
    async slide(selector: string, percent: string, notice: string) {
      const slider = find<HTMLInputElement>(selector), before = slider.value
      assert.notEqual(before, percent)
      await act(async () => {
        Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(slider, percent)
        slider.dispatchEvent(new window.Event("input", { bubbles: true }))
        slider.dispatchEvent(new window.Event("change", { bubbles: true }))
      })
      await flush()
      assert.deepEqual(notices.splice(0), [notice])
      assert.equal(find<HTMLInputElement>(selector).value, before, `${selector} shows what the machine has`)
    },
  }
}

test("row 1836: a refused Bluetooth change says so", async t => {
  const why = "Bluetooth is blocked by the airplane mode."
  const page = await refusingPage(t, `${why} (code=device_refused)`, navigator => <BluetoothPanel navigator={navigator} kernelId={kernelId} />)
  await page.press("#device-bluetooth-enabled", `Couldn’t turn off Bluetooth: ${why}`)
  await page.press("[data-action='bluetooth-pair']", `Couldn’t pair the Bluetooth device: ${why}`)
  await page.press("[data-action='bluetooth-disconnect']", `Couldn’t disconnect the Bluetooth device: ${why}`)
})

test("row 1836: a refused sound change says so and the slider goes back", async t => {
  const why = "The sound service did not answer."
  const page = await refusingPage(t, `${why} (code=device_refused)`, navigator => <SoundPanel navigator={navigator} kernelId={kernelId} />)
  await page.slide("#device-sound-output-volume", "80", `Couldn’t change the volume of the speaker: ${why}`)
  await page.press("#device-sound-output-mute", `Couldn’t mute the speaker: ${why}`)
  await page.press("#device-sound-input-mute", `Couldn’t unmute the microphone: ${why}`)
  await page.slide("#device-sound-ringer-volume", "10", `Couldn’t change the volume of the ringer: ${why}`)
})

test("row 1836: a refused brightness says so and the slider goes back", async t => {
  const page = await refusingPage(t, "Could not write the brightness of the screen. (code=device_refused)", navigator => <DisplayPanel navigator={navigator} kernelId={kernelId} />)
  await page.slide("#device-display-brightness", "74", "Couldn’t change the screen brightness: Could not write the brightness of the screen.")
  assert.equal(page.find("[data-slider-value]").textContent, "62%")
})

test("row 1836: a refused mobile change says so", async t => {
  const page = await refusingPage(t, "Request timed out", navigator => <MobilePanel navigator={navigator} kernelId={kernelId} />)
  await page.press("#device-mobile-data", "Couldn’t turn off mobile data: the machine didn’t answer in time.")
  await page.press("#device-mobile-roaming", "Couldn’t turn on data roaming: the machine didn’t answer in time.")
})
