// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { phoneServiceStyles } from "./phone-service-styles.js"
import { ServiceSection } from "./service-section.js"

test("row 1869: phone ServiceSection row renders a trailing disclosure chevron so it reads as an actionable row, not an empty heading", async () => {
  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.appendChild(host)
  const root = createRoot(host)
  try {
    await act(async () => {
      root.render(
        <ServiceSection label="External agent access">
          <p>No external agent holds access.</p>
        </ServiceSection>,
      )
    })
    const btn = host.querySelector<HTMLButtonElement>("button.phone-service-row")
    assert.ok(btn, "phone ServiceSection renders a disclosure button")
    assert.equal(btn.querySelector("span")?.textContent, "External agent access")
    assert.ok(btn.querySelector("svg.icon"), "phone ServiceSection button renders a trailing chevron icon")
    assert.match(phoneServiceStyles, /\.phone-service-row\s*\{[^}]*justify-content:\s*space-between/)
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.matchMedia = prevMatchMedia
  }
})

test("row 2124: phone Settings back button leaves room for its focus outline so neither the left nor bottom edge clips it", () => {
  const backRule = phoneServiceStyles.match(/\.terminal-os \.settings-shell \[data-phone-page-back\] \{([^}]*)\}/)?.[1] ?? ""
  assert.ok(backRule, "expected .settings-shell [data-phone-page-back] rule")
  assert.match(backRule, /\bmargin:\s*var\(--density-pad-block\)\s+var\(--density-gap\);/, "back button keeps inset margin away from the left and bottom clip edges")
  assert.match(phoneServiceStyles, /\.settings-shell \[data-phone-page-back\]:focus-visible \{[^}]*outline-offset:\s*calc\(var\(--px\)\s*\*\s*-2\)/, "inset focus outline never clips outside the back button")
})
