// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, decodeWindowResources, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { DataProvider } from "../data/data-context.js"
import { SelectedMachineContext } from "../selected-machine.js"
import { BluetoothPanel } from "./bluetooth-panel.js"
import { DisplayPanel } from "./display-panel.js"
import { SoundPanel } from "./sound-panel.js"
import { WifiSettingsPage } from "../wifi-settings.js"

await decodeWindowResources()

const neverNavigator = {
  watchKernelResource: () => () => {},
  requestKernel: () => new Promise(() => {}),
} as unknown as Navigator

const k1 = "k-phone" as KernelId

test("Device settings panels (Wi-Fi, Bluetooth, Sound, Display) stay quiet during first load instead of flashing loading text or Try again", async t => {
  const data = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <SelectedMachineContext.Provider value={{ kernel: null, select: () => {} }}>
          <WifiSettingsPage navigator={neverNavigator} kernelId={k1} kernelName="OnePlus 6" availability={{ state: "available", service: "NetworkManager" }} refreshAreas={async () => {}} active openVault={() => {}} />
          <BluetoothPanel navigator={neverNavigator} kernelId={k1} />
          <SoundPanel navigator={neverNavigator} kernelId={k1} />
          <DisplayPanel navigator={neverNavigator} kernelId={k1} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })

  const text = host.textContent ?? ""
  assert.doesNotMatch(text, /Checking Wi-Fi/, "Wi-Fi must not flash 'Checking Wi-Fi…' immediately")
  assert.doesNotMatch(text, /Loading Bluetooth state/, "Bluetooth must not flash loading text immediately")
  assert.doesNotMatch(text, /Loading sound state/, "Sound must not flash loading text immediately")
  assert.doesNotMatch(text, /Loading display state/, "Display must not flash loading text immediately")
  assert.doesNotMatch(text, /Try again/, "Device panels must not flash 'Try again' before any read has failed or waited")
})
