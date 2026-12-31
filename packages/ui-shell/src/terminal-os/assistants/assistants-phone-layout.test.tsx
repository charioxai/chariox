// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3259: at phone width (390px), Assistants shows one full-width pane at a time (thread or list), never a half-cut split pane.
import "../test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  assistantKey,
  createStore,
  type KernelId,
  type Navigator,
  type OutlineKernel,
  type PersonAssistantRow,
} from "@chariox/terminal-domain"
import type { WindowTab } from "@chariox/terminal-os-model"
import { stylesheet } from "../../styles.js"
import { materialStyles } from "../material-styles.js"
import { phoneShellStyles } from "../phone-shell-styles.js"
import { prototypeStyles } from "../prototype-styles.js"
import { terminalOsStyles } from "../styles.js"
import { assistantsStyles } from "./assistants-styles.js"
import { AssistantsWindow } from "./assistants-window.js"

const chromePath = [process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path))

const k1 = "k-1" as KernelId
const k2 = "k-2" as KernelId
const kernels: readonly OutlineKernel[] = [
  { id: k1, name: "studio-box", machineName: "studio-box", availability: { listed: true, reachable: true, status: "connected" }, rooms: [] } as unknown as OutlineKernel,
  { id: k2, name: "build-box", machineName: "build-box", availability: { listed: true, reachable: true, status: "connected" }, rooms: [] } as unknown as OutlineKernel,
]
const rows: readonly PersonAssistantRow[] = [
  {
    id: "a-1", kernel_id: k1, machine: "studio-box", unreachable: false, name: "Sage",
    is_default: true, default_since_ms: 1_000, status: "idle", provider: "codex", model: "gpt-5",
    account_profile: null, last_active_ms: 1_000, session_id: null, agent_id: null,
  },
  {
    id: "a-2", kernel_id: k2, machine: "build-box", unreachable: false, name: "Researcher",
    is_default: false, default_since_ms: null, status: "working", provider: "claude", model: "claude-opus-4-6",
    account_profile: null, last_active_ms: 2_000, session_id: null, agent_id: null,
  },
]
const stubNavigator = {
  kernels: createStore({ order: [k1, k2], byId: {} }),
  launch: createStore({ byKernel: {} }),
  stops: { turns: createStore([]) },
  prompts: {
    creationIssues: createStore({}),
    pending: createStore([]),
    failures: createStore([]),
    settingRefusals: createStore([]),
    shown: () => {},
    dismissFailure: () => {},
  },
  openRoom: () => { throw new Error("unexpected openRoom") },
} as unknown as Navigator
const tab: WindowTab = { id: "t-asst-phone", kind: "feature", feature: { id: "assistants" }, title: "Assistants" }

test("row 3259: at compact phone width Assistants shows thread alone first, toggles to full-width list, and selecting a row returns to thread", async t => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  const prevMatchMedia = window.matchMedia
  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  window.requestAnimationFrame = cb => Number(setTimeout(() => cb(Date.now()), 0))
  window.cancelAnimationFrame = handle => clearTimeout(handle)
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    value: (query: string) => ({
      matches: query.includes("700px"),
      media: query,
      addEventListener: () => {},
      removeEventListener: () => {},
    }),
  })
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
    Object.defineProperty(window, "matchMedia", { configurable: true, value: prevMatchMedia })
    delete (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  })

  const selected: string[] = []
  let current = assistantKey(rows[0]!)
  const render = () => act(async () => {
    root.render(
      <AssistantsWindow
        tab={tab}
        navigator={stubNavigator}
        kernels={kernels}
        assistants={rows}
        selectedKey={current}
        focused
        onSelect={key => { selected.push(key); current = key }}
        onCreate={() => {}}
        onSetDefault={() => {}}
        onClearDefault={() => {}}
        onRename={() => {}}
        onDelete={() => {}}
        sessionFor={() => null}
      />,
    )
  })
  await render()

  const shell = host.querySelector<HTMLElement>("[data-assistants-window]")!
  assert.equal(shell.dataset.assistantsPanelOpen, "false", "on phone, Assistants opens on the thread rather than side-by-side")
  assert.equal(shell.style.gridTemplateColumns, "", "on phone, no inline 2-column split gridTemplateColumns is set")
  assert.ok(shell.querySelector(".assistants-panel") === null, "list pane is hidden while viewing thread on phone")
  assert.ok(shell.querySelector(".assistants-workspace") !== null, "thread workspace is rendered")
  const showListBtn = shell.querySelector<HTMLButtonElement>("[data-action='toggle-assistants-panel']")
  assert.ok(showListBtn !== null, "Show assistants list toggle is rendered")
  assert.equal(showListBtn.hasAttribute("data-phone-service-menu"), true, "thread toggle hooks into phone bar top-left menu button")
  assert.equal(showListBtn.hasAttribute("data-phone-page-back"), false, "thread view does not mark Show list as Back")

  // Open full-width list on phone
  await act(async () => { showListBtn.click() })
  assert.equal(shell.dataset.assistantsPanelOpen, "true")
  assert.equal(shell.style.gridTemplateColumns, "", "still no 2-column split on phone when list is open")
  assert.ok(shell.querySelector(".assistants-panel") !== null, "list pane renders on phone")
  assert.ok(shell.querySelector(".assistants-workspace") === null, "thread workspace does not sit side-by-side with list on phone")
  assert.ok(shell.querySelector(".inner-panel-width-splitter") === null, "desktop splitter is omitted on phone")
  const hideListBtn = shell.querySelector<HTMLButtonElement>("[data-action='toggle-assistants-panel']")
  assert.ok(hideListBtn !== null, "Hide assistants list toggle is rendered in list state")
  assert.equal(hideListBtn.hasAttribute("data-phone-service-menu"), true, "list close toggle stays wired to the same phone bar top-left menu button")
  assert.equal(hideListBtn.hasAttribute("data-phone-page-back"), true, "Back closes the open list back to the thread")

  // Tapping the same phone-bar menu hook again closes the list back to thread
  await act(async () => { hideListBtn.click() })
  assert.equal(shell.dataset.assistantsPanelOpen, "false", "same toggle closes the list back to full-width thread")

  // Re-open and tap an assistant row to select it and return to thread
  await act(async () => { shell.querySelector<HTMLButtonElement>("[data-action='toggle-assistants-panel']")!.click() })
  assert.equal(shell.dataset.assistantsPanelOpen, "true")
  const secondRow = shell.querySelector<HTMLButtonElement>(`[data-assistant-item='${assistantKey(rows[1]!)}']`)!
  await act(async () => { secondRow.click() })
  assert.deepEqual(selected, [assistantKey(rows[1]!)])
  assert.equal(shell.dataset.assistantsPanelOpen, "false", "picking an assistant on phone returns to full-width thread")
  assert.ok(shell.querySelector(".assistants-panel") === null)
  assert.ok(shell.querySelector(".assistants-workspace") !== null)
})

test("row 3259: real Chromium boxes at 390x844 keep Assistants list, thread, and footer full-width with >=44px controls and 0px overflow, leaving 1440x900 split untouched", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const css = [stylesheet, prototypeStyles, terminalOsStyles, materialStyles, phoneShellStyles, assistantsStyles, "body { margin: 0; }"].join("\n")
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })

  // 1. Phone 390x844 — thread view + footer (with PhoneBar owning the top-left menu trigger)
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1"><style>${css}</style>
    <div class="terminal-os" data-compact="true"><div class="shell variant-a" data-phone-window="true" style="width:390px;height:844px;">
      <div class="phone-bar-host" style="display:contents;"><div class="phone-controls"><button type="button" class="bar-button phone-menu-trigger" data-phone-window-menu aria-label="Window menu">M</button></div></div>
      <div class="desktop"><div class="window-frame" style="width:390px;height:844px;display:flex;flex-direction:column;">
        <section class="room-shell assistants-window assistants-panel-hidden" data-assistants-window data-assistants-panel-open="false" style="flex:1;min-height:0;">
          <div class="room-workspace assistants-workspace"><div class="assistants-thread-host"><div class="agent-pane pane-active" style="padding:12px;">Assistant conversation body</div></div></div>
          <footer class="app-kernel-footer room-window-footer" data-assistants-footer>
            <div class="room-footer-context">
              <button type="button" class="assistants-footer-icon-button" data-action="toggle-assistants-panel" data-phone-service-menu aria-label="Show assistants list">L</button>
              <div class="assistants-footer-identity">
                <span class="room-footer-field" data-assistant-footer-name><span class="room-footer-value">Sage</span></span>
                <span class="room-footer-field" data-assistant-footer-machine="k-1"><span class="room-footer-value">studio-box</span></span>
              </div>
            </div>
            <div class="assistants-footer-meta">
              <small class="assistants-footer-default-badge">Default assistant</small>
              <button type="button" class="button-secondary button-compact" data-action="clear-default-assistant">Clear default</button>
              <button type="button" class="assistants-footer-icon-button" data-action="rename-assistant" aria-label="Rename assistant">R</button>
              <button type="button" class="assistants-footer-icon-button" data-action="delete-assistant" aria-label="Delete assistant">D</button>
            </div>
          </footer>
        </section>
      </div></div>
    </div></div>`)

  const threadMetrics = await page.evaluate(() => {
    const win = document.querySelector<HTMLElement>("[data-assistants-window]")!
    const ws = document.querySelector<HTMLElement>(".assistants-workspace")!.getBoundingClientRect()
    const footer = document.querySelector<HTMLElement>("[data-assistants-footer]")!
    const dupToggle = footer.querySelector<HTMLButtonElement>("[data-action='toggle-assistants-panel']")!
    const dupDisplay = getComputedStyle(dupToggle).display
    const menuRect = document.querySelector<HTMLButtonElement>("[data-phone-window-menu]")!.getBoundingClientRect()
    const buttons = [...footer.querySelectorAll<HTMLButtonElement>("button")].filter(b => getComputedStyle(b).display !== "none").map(b => {
      const r = b.getBoundingClientRect()
      return { action: b.dataset.action, w: r.width, h: r.height, left: r.left, right: r.right }
    })
    return { wsWidth: ws.width, overflow: win.scrollWidth > win.clientWidth, footerOverflow: footer.scrollWidth > footer.clientWidth, dupDisplay, menuRect: { x: menuRect.x, y: menuRect.y, w: menuRect.width, h: menuRect.height }, buttons }
  })
  assert.equal(threadMetrics.dupDisplay, "none", "duplicate footer toggle is hidden when PhoneBar owns top-left menu trigger")
  assert.ok(threadMetrics.wsWidth >= 380, `phone thread workspace fills viewport width (got ${threadMetrics.wsWidth})`)
  assert.equal(threadMetrics.overflow, false, "no horizontal overflow in Assistants thread at 390px")
  assert.equal(threadMetrics.footerOverflow, false, "no horizontal overflow in Assistants footer at 390px")
  for (const b of threadMetrics.buttons) {
    assert.ok(b.w >= 44 && b.h >= 44, `footer button ${b.action} >= 44x44 (got ${b.w}x${b.h})`)
    assert.ok(b.left >= 0 && b.right <= 390.5, `footer button ${b.action} stays inside 390px (${b.left}..${b.right})`)
  }

  // 2. Phone 390x844 — list view (same top-left PhoneBar menu trigger closes list; no duplicate panel-head toggle)
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1"><style>${css}</style>
    <div class="terminal-os" data-compact="true"><div class="shell variant-a" data-phone-window="true" style="width:390px;height:844px;">
      <div class="phone-bar-host" style="display:contents;"><div class="phone-controls"><button type="button" class="bar-button phone-menu-trigger" data-phone-window-menu aria-label="Window menu">M</button></div></div>
      <div class="desktop"><div class="window-frame" style="width:390px;height:844px;display:flex;flex-direction:column;">
        <section class="room-shell assistants-window" data-assistants-window data-assistants-panel-open="true" style="flex:1;min-height:0;">
          <aside class="inner-panel assistants-panel">
            <div class="inner-panel-head assistants-panel-head">
              <button type="button" class="assistants-machine-chip" data-assistants-window-machine-filter>All machines</button>
              <span class="inner-panel-head-actions">
                <button type="button" data-action="create-assistant">+</button>
                <button type="button" data-action="toggle-assistants-panel" data-phone-service-menu>P</button>
              </span>
            </div>
            <div class="assistants-panel-list">
              <button type="button" class="assistant-window-row selected" data-assistant-item="k-1/a-1"><span class="assistant-window-row-body"><span class="assistant-window-row-top"><span class="assistant-window-row-name">Sage</span><small class="assistant-window-row-default">Default</small></span><span class="assistant-window-row-bottom"><small class="assistant-window-row-machine"><span class="assistant-window-row-machine-name">studio-box</span></small></span></span></button>
            </div>
          </aside>
        </section>
      </div></div>
    </div></div>`)

  const listMetrics = await page.evaluate(() => {
    const win = document.querySelector<HTMLElement>("[data-assistants-window]")!
    const panel = document.querySelector<HTMLElement>(".assistants-panel")!.getBoundingClientRect()
    const row = document.querySelector<HTMLElement>(".assistant-window-row")!.getBoundingClientRect()
    const dupDisplay = getComputedStyle(document.querySelector<HTMLButtonElement>("[data-action='toggle-assistants-panel']")!).display
    const menuRect = document.querySelector<HTMLButtonElement>("[data-phone-window-menu]")!.getBoundingClientRect()
    const headBtns = [...document.querySelectorAll<HTMLButtonElement>(".assistants-panel-head button")].filter(b => getComputedStyle(b).display !== "none").map(b => {
      const r = b.getBoundingClientRect()
      return { w: r.width, h: r.height, right: r.right }
    })
    return { panelWidth: panel.width, rowWidth: row.width, rowHeight: row.height, overflow: win.scrollWidth > win.clientWidth, dupDisplay, menuRect: { x: menuRect.x, y: menuRect.y, w: menuRect.width, h: menuRect.height }, headBtns }
  })
  assert.equal(listMetrics.dupDisplay, "none", "duplicate list-head toggle is hidden when PhoneBar owns top-left menu trigger")
  assert.deepEqual(listMetrics.menuRect, threadMetrics.menuRect, "open and close use the exact same top-left button coordinates")
  assert.ok(listMetrics.panelWidth >= 380, `phone Assistants list fills viewport width (got ${listMetrics.panelWidth})`)
  assert.ok(listMetrics.rowWidth >= 340 && listMetrics.rowHeight >= 44, `assistant row full-width & >=44px tall (got ${listMetrics.rowWidth}x${listMetrics.rowHeight})`)
  assert.equal(listMetrics.overflow, false, "no horizontal overflow in Assistants list at 390px")
  for (const b of listMetrics.headBtns) {
    assert.ok(b.h >= 44 && b.right <= 390.5, `list header button >=44px tall and within 390px (got h=${b.h}, right=${b.right})`)
  }

  // 3. Desktop 1440x900 — split pane preserved side-by-side
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1"><style>${css}</style>
    <div class="terminal-os" data-compact="false"><div class="shell" style="width:1440px;height:900px;">
      <div class="window-frame" style="width:1200px;height:800px;display:flex;flex-direction:column;">
        <section class="room-shell assistants-window" data-assistants-window data-assistants-panel-open="true" style="flex:1;min-height:0;grid-template-columns:min(224px, calc(100% - 180px)) minmax(0, 1fr);">
          <aside class="inner-panel assistants-panel">List</aside>
          <div class="room-workspace assistants-workspace">Thread</div>
        </section>
      </div>
    </div></div>`)

  const wide = await page.evaluate(() => {
    const p = document.querySelector<HTMLElement>(".assistants-panel")!.getBoundingClientRect()
    const w = document.querySelector<HTMLElement>(".assistants-workspace")!.getBoundingClientRect()
    return { pRight: p.right, pWidth: p.width, wLeft: w.left, wWidth: w.width }
  })
  assert.ok(wide.pWidth >= 220 && wide.pWidth <= 228, `desktop left panel keeps 224px width (got ${wide.pWidth})`)
  assert.ok(wide.wLeft >= wide.pRight - 1 && wide.wWidth >= 900, `desktop workspace sits beside panel (wLeft=${wide.wLeft}, wWidth=${wide.wWidth})`)
  await page.close()
})
