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

test("row 2178: phone workflow run card portaled into phone-service-section matches stacking rules outside workflow-surface-page", async () => {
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
  const shell = document.createElement("div")
  shell.className = "shell"
  const page = document.createElement("div")
  page.className = "workflow-surface-page"
  shell.appendChild(page)
  host.appendChild(shell)
  document.body.appendChild(host)
  const root = createRoot(page)
  try {
    await act(async () => {
      root.render(
        <ServiceSection label="Run 1">
          <article className="workflow-run-card">
            <dl>
              <div>
                <dt>INSTANCE</dt>
                <dd>run-1234567890abcdef</dd>
              </div>
              <div>
                <dt>QUEUE</dt>
                <dd>workflow-queue-default</dd>
              </div>
            </dl>
          </article>
        </ServiceSection>,
      )
    })
    const btn = page.querySelector<HTMLButtonElement>("button.phone-service-row")
    assert.ok(btn, "phone ServiceSection renders its disclosure row")
    await act(async () => { btn.click() })

    const card = shell.querySelector<HTMLElement>(".phone-service-section article.workflow-run-card")
    assert.ok(card, "opened ServiceSection portals workflow-run-card into .terminal-os .shell")
    assert.equal(card.closest(".workflow-surface-page"), null, "portaled run card sits outside .workflow-surface-page")
    const factRow = card.querySelector<HTMLElement>("dl > div")!
    const dt = card.querySelector<HTMLElement>("dt")!
    const dd = card.querySelector<HTMLElement>("dd")!

    const gridSelector = phoneServiceStyles.match(/^\s*([^{}\n]+\.workflow-run-card[^{}\n]*)\s*\{[^}]*display:\s*grid/m)?.[1]?.trim()
    const dtSelector = phoneServiceStyles.match(/^\s*([^{}\n]+\.workflow-run-card[^{}\n]*dt)\s*\{[^}]*overflow-wrap:\s*normal/m)?.[1]?.trim()
    const ddSelector = phoneServiceStyles.match(/^\s*([^{}\n]+\.workflow-run-card[^{}\n]*dd)\s*\{[^}]*overflow-wrap:\s*anywhere/m)?.[1]?.trim()
    assert.ok(gridSelector && dtSelector && ddSelector, "phoneServiceStyles defines stacking, dt, and dd rules for workflow-run-card")
    assert.equal(factRow.matches(gridSelector), true, `stacking rule "${gridSelector}" must match portaled dl > div`)
    assert.equal(dt.matches(dtSelector), true, `label rule "${dtSelector}" must match portaled dt`)
    assert.equal(dd.matches(ddSelector), true, `value rule "${ddSelector}" must match portaled dd`)
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.matchMedia = prevMatchMedia
  }
})
