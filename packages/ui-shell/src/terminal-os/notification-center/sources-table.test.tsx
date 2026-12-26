// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { notificationCenterStyles } from "./notification-center-styles.js"
import { SourcesTable } from "./sources-table.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

test("Row 1648: Notification Center > Sources gives Last fired enough shared DataTable column width so its header does not truncate", async t => {
  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })

  await act(async () => {
    root.render(
      <SourcesTable
        outline={[]}
        inventory={{ watchers: [], subscriptions: [] }}
        change={async () => true}
        open={() => {}}
        notify={() => {}}
      />,
    )
  })

  const table = container.querySelector<HTMLTableElement>("table[data-data-table]")
  assert.ok(table, "SourcesTable renders shared DataTable")
  const cols = [...table.querySelectorAll<HTMLTableColElement>("colgroup col")]
  const headers = [...table.querySelectorAll<HTMLTableCellElement>("thead th")]
  assert.equal(cols.length, headers.length, "colgroup matches header columns")

  const byLabel = new Map<string, string>()
  let percentTotal = 0
  for (let i = 0; i < headers.length; i += 1) {
    const label = (headers[i]!.textContent ?? "").trim()
    const width = cols[i]!.style.width
    if (label) byLabel.set(label, width)
    const match = /^(\d+(?:\.\d+)?)%$/.exec(width)
    if (match) percentTotal += Number(match[1])
  }

  assert.equal(percentTotal, 100, "percentage column widths must sum to 100%")
  const lastFiredPct = Number.parseFloat(byLabel.get("Last fired") ?? "0")
  const checkedPct = Number.parseFloat(byLabel.get("Checked") ?? "0")
  assert.ok(
    lastFiredPct >= 10 && lastFiredPct >= checkedPct,
    `Last fired column width (${byLabel.get("Last fired")}) must be >= 10% and >= Checked (${byLabel.get("Checked")}) so "Last fired" does not truncate`,
  )
})

test("Row 2115: phone Sources rows flush-align the ServiceSection title button and keep a gap between machine name and status dot", () => {
  assert.match(
    notificationCenterStyles,
    /\.center-view\s+\[data-inventory-table\]\s*>\s*tbody\s*>\s*tr\s*>\s*th\s*>\s*\.phone-service-row\s*\{\s*padding:\s*0;\s*\}/,
    "phone ServiceSection title button inside Sources table th must reset UA button padding so the title aligns flush with the lines below",
  )
  assert.match(
    notificationCenterStyles,
    /\.center-view\s+\[data-inventory-table\]\s*>\s*tbody\s*>\s*tr\s*>\s*td:nth-child\(n\+3\):not\(:last-child\)\s*\{[^}]*display:\s*inline-flex;[^}]*gap:\s*var\(--density-gap\);/,
    "phone Sources metadata cells must gap their inline-flex children so the machine name does not touch the green KernelStatusLine dot",
  )
})
