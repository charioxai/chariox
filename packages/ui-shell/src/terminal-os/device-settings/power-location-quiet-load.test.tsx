// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Batch 7 (#41 Power & #42 Location): keep panels quiet on fast first load, use pill switches on Location, and full-row label on Power Battery saving.
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  decodeWindowResources,
  deviceLocationResource,
  devicePowerResource,
  type KernelId,
  type Navigator,
} from "@chariox/terminal-domain"
import { DataProvider } from "../data/data-context.js"
import { loaderDelayMs } from "../programs/files/delayed-loading-mark.js"
import { PowerPanel } from "./power-panel.js"
import { LocationPanel } from "./location-panel.js"

const flush = () => act(async () => { await new Promise(r => setTimeout(r, 0)) })

test("Power and Location stay quiet during fast initial load, show waiting text only after loaderDelayMs, and render pill switches with label hit targets", async () => {
  await decodeWindowResources()
  const kernelId = "k-phone" as KernelId
  const data = createDataStore({ principal: "p1", persistence: null })
  const navigator = {
    data,
    watchKernelResource: () => () => {},
    requestKernel: async () => new Promise(() => {}),
    openViewLink: () => ({ status: () => ({ state: "ready", protocol: 1124 }), onStatus: () => () => {}, onEvent: () => () => {}, send: async () => new Promise(() => {}), close: async () => {} }),
  } as unknown as Navigator

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <PowerPanel navigator={navigator} kernelId={kernelId} />
        <LocationPanel navigator={navigator} kernelId={kernelId} unavailableReason={null} />
      </DataProvider>,
    )
  })
  await flush()

  // Quiet on initial open (no immediate loading text or Try again flash)
  assert.doesNotMatch(host.textContent ?? "", /Loading battery state|Try again|Loading location settings/)

  // After loaderDelayMs, waiting text appears
  await act(async () => { await new Promise(r => setTimeout(r, loaderDelayMs + 40)) })
  await flush()
  assert.match(host.textContent ?? "", /Loading battery state/)
  assert.match(host.textContent ?? "", /Loading location settings/)

  // Once data arrives, waiting clears, Battery saving is inside a <label>, and Location uses .device-switch
  await act(async () => {
    data.put(devicePowerResource, kernelId, undefined, {
      battery_percent: 64, state: "discharging", on_external_power: false, warning: "none", battery_saving: false,
    })
    data.put(deviceLocationResource, kernelId, undefined, {
      enabled: true, allow_agents: false, in_use: false, tracking: false, actor: null, interval_s: null, issue: null,
    })
  })
  await flush()

  assert.doesNotMatch(host.textContent ?? "", /Loading battery state|Loading location settings/)
  const powerSwitch = host.querySelector<HTMLInputElement>("[data-device-panel='power'] input[role='switch']")
  assert.ok(powerSwitch, "Power Battery saving switch rendered")
  assert.ok(powerSwitch.closest("label"), "Power Battery saving switch is wrapped in a <label> for full-row touch tapping")
  const locationSwitches = [...host.querySelectorAll<HTMLInputElement>("[data-device-panel='location'] input[role='switch']")]
  assert.equal(locationSwitches.length, 2)
  for (const sw of locationSwitches) {
    assert.ok(sw.classList.contains("device-switch"), "Location switches use shared .device-switch pill styling")
  }

  await act(async () => root.unmount())
  host.remove()
})
