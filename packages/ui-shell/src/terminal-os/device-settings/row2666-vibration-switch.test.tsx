// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2666 (tracker#1612): Phone Settings > Sound exposes one "Vibration" switch next to the ringer
// at 390x844, reflects the phone's true state (Off stays Off without writing), and sends set_vibration.
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { DeviceCommand, SoundState } from "@chariox/kernel-client/device"
import {
  createDataStore,
  decodeWindowResources,
  type KernelId,
  type KernelRequest,
  type Navigator,
  type Resource,
} from "@chariox/terminal-domain"

import { ActionNoticeProvider, DataProvider } from "../data/data-context.js"
import { SelectedMachineContext } from "../selected-machine.js"
import { captureUiErrors } from "../test-ui-errors.js"
import { SoundPanel } from "./sound-panel.js"

await decodeWindowResources()

const kernelId = "k-phone" as KernelId
const flush = () => act(async () => { await new Promise(done => setTimeout(done, 10)) })

function baseSound(vibration?: boolean): SoundState {
  return {
    outputs: [{ id: 10, name: "Phone Speaker", default: true, volume_percent: 40, muted: false }],
    inputs: [{ id: 20, name: "Internal Mic", default: true, volume_percent: 80, muted: false }],
    ringer: { volume_percent: 15, muted: false },
    ...(vibration === undefined ? {} : { vibration }),
  }
}

async function mountPhoneSound(
  t: test.TestContext,
  initial: SoundState,
  options?: { readonly refuseMessage?: string },
) {
  captureUiErrors(t)
  const prevWidth = window.innerWidth
  const prevHeight = window.innerHeight
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 390 })
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 844 })
  t.after(() => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: prevWidth })
    Object.defineProperty(window, "innerHeight", { configurable: true, value: prevHeight })
  })

  let current = initial
  const commands: DeviceCommand[] = []
  const notices: string[] = []
  const data = createDataStore({ principal: "user-1", persistence: null })
  const navigator = {
    watchKernelResource(
      _kernel: KernelId,
      resource: Resource<unknown, unknown>,
      _params: unknown,
      _feedParams: { readonly area?: string },
      show: (value: unknown) => void,
    ) {
      const value = resource.sanitize({ result: { op: "sound", sound: current } })
      if (value !== undefined) {
        data.put(resource as Resource<unknown, undefined>, kernelId, undefined, value)
        queueMicrotask(() => show(value))
      }
      return () => {}
    },
    async requestKernel(_kernel: KernelId, request: KernelRequest): Promise<Record<string, unknown>> {
      const command = (request as { Device?: { command?: DeviceCommand } }).Device?.command
      assert.ok(command, "expected a Device command")
      commands.push(command)
      if (options?.refuseMessage && command.op === "sound" && command.action === "set_vibration") {
        throw new Error(options.refuseMessage)
      }
      if (command.op === "sound" && command.action === "set_vibration") {
        current = { ...current, vibration: command.enabled }
      }
      return { Device: { result: { op: "sound", sound: current } } }
    },
  } as unknown as Navigator

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  await act(async () => root.render(
    <DataProvider store={data}>
      <ActionNoticeProvider notify={text => { notices.push(text) }}>
        <SelectedMachineContext.Provider value={{ kernel: null, select: () => {} }}>
          <SoundPanel navigator={navigator} kernelId={kernelId} />
        </SelectedMachineContext.Provider>
      </ActionNoticeProvider>
    </DataProvider>,
  ))
  await flush()

  return { host, commands, notices }
}

test("Row 2666: phone Sound at 390x844 shows Vibration Off next to ringer without writing, dialog, or hint text", async t => {
  const { host, commands } = await mountPhoneSound(t, baseSound(false))
  const ringerGroup = host.querySelector("[data-sound-group='ringer']")
  assert.ok(ringerGroup, "Ringer and alerts group must render")
  const row = ringerGroup.querySelector("[data-sound-vibration-row]")
  assert.ok(row, "Vibration row must sit next to the ringer controls")
  assert.equal(row.textContent?.trim(), "Vibration", "Vibration row must carry only the label and switch, with no hint text")
  assert.equal(host.querySelector("dialog, [role='dialog']"), null, "Vibration toggle must not open a dialog")

  const toggle = row.querySelector<HTMLInputElement>("#device-sound-vibration")
  assert.ok(toggle, "Vibration switch must be present")
  assert.equal(toggle.checked, false, "Phone with vibration off must show Off from the first moment")
  assert.deepEqual(commands, [], "Opening Sound settings must never write vibration state")

  await act(async () => toggle.click())
  await flush()
  assert.deepEqual(commands, [{ op: "sound", action: "set_vibration", enabled: true }])
  assert.equal(toggle.checked, true)

  await act(async () => toggle.click())
  await flush()
  assert.deepEqual(commands, [
    { op: "sound", action: "set_vibration", enabled: true },
    { op: "sound", action: "set_vibration", enabled: false },
  ])
  assert.equal(toggle.checked, false)
})

test("Row 2666: desktop without vibration omits the switch and refused toggle rolls back with notice", async t => {
  const desktop = await mountPhoneSound(t, baseSound(undefined))
  assert.equal(desktop.host.querySelector("[data-sound-vibration-row]"), null, "Desktop without feedbackd omits Vibration switch")
  assert.equal(desktop.host.querySelector("#device-sound-vibration"), null)

  const refused = await mountPhoneSound(t, baseSound(false), {
    refuseMessage: "The phone did not take the vibration change. Try again. (code=sound_refused)",
  })
  const toggle = refused.host.querySelector<HTMLInputElement>("#device-sound-vibration")
  assert.ok(toggle)
  await act(async () => toggle.click())
  await flush()
  assert.equal(toggle.checked, false, "Refused toggle must roll back to the real value read from the phone")
  assert.deepEqual(refused.commands, [
    { op: "sound", action: "set_vibration", enabled: true },
    { op: "sound", action: "status" },
  ])
  assert.deepEqual(refused.notices, ["Couldn’t turn on vibration: The phone did not take the vibration change. Try again."])
})

test("Row 2666: unreadable vibration shows reason on Vibration row while keeping Output, Ringer, and Input usable", async t => {
  const broken = {
    ...baseSound(undefined),
    vibration_error: "Couldn’t read the vibration setting.",
  } as SoundState
  const { host } = await mountPhoneSound(t, broken)
  assert.ok(host.querySelector("[data-sound-group='output']"), "Output group must still render")
  assert.ok(host.querySelector("[data-sound-group='input']"), "Input group must still render")
  assert.ok(host.querySelector("#device-sound-ringer-volume"), "Ringer volume must still render")
  assert.ok(host.querySelector("#device-sound-ringer-mute"), "Ringer mute must still render")
  assert.equal(host.querySelector("#device-sound-vibration"), null, "Broken vibration read must not show a false Off switch")
  const errorRow = host.querySelector("[data-sound-vibration-error]")
  assert.ok(errorRow, "Unreadable vibration must show a plain reason in the Ringer and alerts group")
  assert.match(errorRow.textContent ?? "", /Couldn’t read the vibration setting\./)
})
