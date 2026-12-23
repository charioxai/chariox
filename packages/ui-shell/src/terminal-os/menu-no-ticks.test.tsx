// SPDX-License-Identifier: AGPL-3.0-only
// Row 1129 (charioxai/tracker#186): standard menus indicate the current choice via row highlight only, never a tick/checkmark.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"

import { ChoiceRow } from "./choice-row.js"
import { buttonStyles } from "./button-styles.js"
import { notificationCenterStyles } from "./notification-center/notification-center-styles.js"
import { mount } from "./shell-test-support.js"

test("Row 1129: ChoiceRow menu highlights active choice without any tick or checkmark icon", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(
      <div className="terminal-os">
        <ChoiceRow
          label="Auto-lock"
          value="5m"
          options={[
            { value: "off", label: "Off" },
            { value: "5m", label: "5 minutes" },
            { value: "15m", label: "15 minutes" },
          ]}
          disabled={false}
          change={() => {}}
        />
      </div>,
    )
  })

  const trigger = host.querySelector<HTMLButtonElement>('[aria-label="Auto-lock"]')!
  await act(async () => trigger.click())
  const active = document.querySelector<HTMLButtonElement>('[role="menuitemradio"][aria-checked="true"]')
  assert.ok(active !== null, "selected option has aria-checked=true")
  assert.ok(active.classList.contains("active"), "selected option uses active row highlight")
  assert.ok(active.querySelector("svg, .choice-row-check") === null, "ChoiceRow menu renders no checkmark icon")
  assert.equal(/[✓✔]/.test(active.textContent ?? ""), false, "ChoiceRow menu renders no tick glyph")
  assert.doesNotMatch(buttonStyles, /choice-row-check/, "dead .choice-row-check style removed")
})

test("Row 1129: Notification Center filter menus highlight active choice without checkmarks", async t => {
  const shell = await mount(t)
  await shell.click("[data-dock-item='notifications']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })

  for (const label of ["Filter by machine", "Filter by source"]) {
    const trigger = shell.doc.querySelector<HTMLButtonElement>(`.center-filter-menu-button[aria-label="${label}"]`)
    if (!trigger) continue
    await act(async () => trigger.click())
    const menu = shell.doc.querySelector(`.center-filter-menu[aria-label="${label}"]`)
    assert.ok(menu !== null, `${label} menu opens`)
    const active = menu.querySelector<HTMLButtonElement>('[role="menuitemradio"][aria-checked="true"]')
    assert.ok(active !== null && active.classList.contains("active"), `${label} active option is highlighted`)
    assert.ok(menu.querySelector(".center-filter-check") === null, `${label} menu renders no .center-filter-check icon`)
    assert.equal(/[✓✔]/.test(menu.textContent ?? ""), false, `${label} menu renders no tick glyph`)
    await act(async () => trigger.click())
  }
  assert.doesNotMatch(notificationCenterStyles, /center-filter-check/, "dead .center-filter-check style removed")
})
