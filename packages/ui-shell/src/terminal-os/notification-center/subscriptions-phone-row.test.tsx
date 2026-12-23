// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import type { ComponentProps } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { stylesheet } from "../../styles.js"
import { materialStyles } from "../material-styles.js"
import { phoneShellStyles } from "../phone-shell-styles.js"
import { terminalOsStyles } from "../styles.js"
import { inventoryTableStyles } from "../table-styles.js"
import { notificationCenterStyles } from "./notification-center-styles.js"
import { SubscriptionsView } from "./subscriptions-view.js"

const chromePath = [process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path))

test("on a phone the menu button of a subscription stands beside its name, also a long one", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const kernel = { id: "k", name: "Office workstation", projects: [] }
  const entry = (id: string, subscriberName: string) => ({ key: id, kernel, connected: true, roomId: "r", roomTitle: "Release preparation", line: { kind: "subscription", row: {
    subscriptionId: id, roomId: "r", target: { kind: "agent", agentId: "a" }, subscriberName, source: { kind: "app_event", name: "New message", kernelId: "k" }, filter: [], prompt: null, once: false, paused: false, mode: "queue", fired: 1, lastFiredAtMs: null, responsibleFor: null, health: "ok" } } })
  const props = { navigator: {}, entries: [entry("short", "Deploy"), entry("long", "Assistant for the mail of the whole office and its branches")], kernels: [kernel], actions: {}, selected: null, select: () => {}, openTurn: () => {} } as unknown as ComponentProps<typeof SubscriptionsView>
  const markup = renderToStaticMarkup(<SubscriptionsView {...props} />)

  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  for (const width of [320, 390]) {
    const page = await browser.newPage({ viewport: { width, height: 800 } })
    await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width"><style>${stylesheet}${terminalOsStyles}${materialStyles}${phoneShellStyles}${inventoryTableStyles}${notificationCenterStyles} body { margin: 0 }</style>
      <div class="terminal-os" data-compact="true"><div class="shell" style="display:block;height:auto"><div class="machines-view workflow-settings center-view" style="container-type:inline-size;width:${width}px">${markup}</div></div></div>`)
    const rows = await page.evaluate(() => [...document.querySelectorAll("tbody tr")].map(row => {
      const box = (element: Element) => { const { left, right, top, bottom } = element.getBoundingClientRect(); return { left, right, top, bottom } }
      return { row: box(row), name: box(row.querySelector("th")!), menu: box(row.querySelector("td:last-child button")!), source: box(row.querySelector("td")!) }
    }))
    assert.equal(rows.length, 2)
    for (const { row, name, menu, source } of rows) {
      assert.ok(menu.right - menu.left >= 40, `the button has a finger's size at ${width} px`)
      assert.ok(menu.left >= name.right && menu.right <= row.right, `the button stands right of the name at ${width} px`)
      assert.ok(menu.top < name.bottom && menu.bottom > name.top, `the button stands on the name's line at ${width} px`)
      assert.ok(source.top >= Math.max(name.bottom, menu.bottom) - 1, `the source starts a line of its own at ${width} px`)
    }
    await page.close()
  }
})
