// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { ActionNoticeProvider, DataProvider } from "../data/data-context.js"
import { loaderDelayMs } from "../programs/files/delayed-loading-mark.js"
import { id } from "../shell-test-support.js"
import { captureUiErrors } from "../test-ui-errors.js"
import { PowerPanel } from "./power-panel.js"

const settle = () => act(async () => { for (let i = 0; i < 8; i += 1) await Promise.resolve() })

function mountPower(
  t: TestContext,
  requestKernel: (kernelId: KernelId, request: unknown) => Promise<unknown>,
) {
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel,
  } as unknown as Navigator
  const store = createDataStore({ principal: "user-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  return {
    host,
    render: () => act(async () => root.render(
      <DataProvider store={store}>
        <ActionNoticeProvider notify={() => {}}>
          <PowerPanel navigator={navigator} kernelId={id("k1")} />
        </ActionNoticeProvider>
      </DataProvider>,
    )),
  }
}

test("Row 2642: PowerPanel stays quiet briefly, then shows only 'Loading battery state…' (no Try again) while initial read is in flight", async t => {
  captureUiErrors(t)
  let resolveRead!: (v: unknown) => void
  const { host, render } = mountPower(t, () => new Promise(r => { resolveRead = r }))
  await render()

  assert.equal(
    host.querySelectorAll('[data-action="power-refresh"]').length,
    0,
    "Try again button must not render immediately while loading",
  )

  await act(async () => { await new Promise(r => setTimeout(r, loaderDelayMs + 50)) })

  assert.match(host.textContent ?? "", /Loading battery state…/)
  assert.equal(
    host.querySelectorAll('[data-action="power-refresh"]').length,
    0,
    "Try again button must not render alongside 'Loading battery state…'",
  )

  resolveRead({
    Device: {
      result: {
        op: "power",
        power: { battery_percent: 84, state: "discharging", warning: "none", on_external_power: false },
      },
    },
  })
  await settle()
  assert.match(host.textContent ?? "", /84%/)
})

test("Row 2642: PowerPanel resolves power_no_battery to plain empty state with no Try again button", async t => {
  captureUiErrors(t)
  const noBatteryMessage = "This machine has no battery, which is normal for a desktop or a server. It runs on external power."
  const { host, render } = mountPower(t, async () => {
    throw Object.assign(new Error(noBatteryMessage), { code: "power_no_battery" })
  })
  await render()
  await settle()

  assert.match(host.textContent ?? "", /This machine has no battery/)
  assert.equal(host.querySelectorAll('[data-power-absent="true"]').length, 1)
  assert.equal(host.querySelectorAll('[data-action="power-refresh"]').length, 0, "no-battery machines must not show Try again")
})

test("Row 2642: PowerPanel shows Try again only on transient error and recovers on retry", async t => {
  captureUiErrors(t)
  let calls = 0
  const { host, render } = mountPower(t, async () => {
    calls += 1
    if (calls === 1) throw Object.assign(new Error("UPower temporarily unavailable"), { code: "device_unavailable" })
    return {
      Device: {
        result: {
          op: "power",
          power: { battery_percent: 91, state: "charging", warning: "none", on_external_power: true },
        },
      },
    }
  })
  await render()
  await settle()

  assert.match(host.textContent ?? "", /Battery state isn’t available right now\./)
  const retry = host.querySelector<HTMLButtonElement>('[data-action="power-refresh"]')
  assert.ok(retry, "transient read error shows Try again button")

  await act(async () => { retry.click() })
  await settle()
  assert.match(host.textContent ?? "", /91%/)
})
