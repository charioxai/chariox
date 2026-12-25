// SPDX-License-Identifier: AGPL-3.0-only
import "../terminal-os/test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { BrowserSessionTools } from "./BrowserSessionTools.js"
import type { KernelBrowserController } from "./controller.js"
import { screenshotStyles } from "../styles/screenshot.js"
import { tooltipHasVisibleOverflow } from "../terminal-os/tooltip.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

test("BrowserSessionTools clears pending on dismiss, ignores stale vaultLogins replies, and dismisses on Shadow DOM iframe clicks", async (t) => {
  const browserWindow = document.createElement("div")
  browserWindow.className = "kernel-browser-window"
  const host = document.createElement("div")
  const mirrorHost = document.createElement("div")
  const shadow = mirrorHost.attachShadow({ mode: "open" })
  const iframe = document.createElement("iframe")
  const innerDoc = document.implementation.createHTMLDocument("inner")
  Object.defineProperty(iframe, "contentDocument", { value: innerDoc, configurable: true })
  shadow.appendChild(iframe)
  browserWindow.append(host, mirrorHost)
  document.body.append(browserWindow)

  const resolvers: Array<(value: readonly { id: string; label: string }[]) => void> = []
  const controller = {
    current: { tab: { tab_id: "tab-1" } },
    lockdownUnavailable: false,
    vaultLogins: () => new Promise<readonly { id: string; label: string }[]>((resolve) => { resolvers.push(resolve) }),
    pasteVaultLogin: async () => {},
  } as unknown as KernelBrowserController

  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    browserWindow.remove()
  })

  await act(async () => {
    root.render(<BrowserSessionTools controller={controller} vaultOnly />)
  })

  const trigger = host.querySelector<HTMLButtonElement>("button")!
  // Open menu -> request #1 pending
  await act(async () => { trigger.click() })
  assert.equal(trigger.disabled, true)
  assert.equal(resolvers.length, 1)

  // Dismiss via Escape while request #1 is in flight -> button must unlock immediately
  await act(async () => {
    document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  assert.equal(trigger.disabled, false)

  // Reopen -> request #2 resolves with Fresh Login; late request #1 must not overwrite it
  await act(async () => { trigger.click() })
  assert.equal(resolvers.length, 2)
  await act(async () => { resolvers[1]!([{ id: "fresh", label: "Fresh Login" }]) })
  await act(async () => { resolvers[0]!([{ id: "stale", label: "Stale Login" }]) })
  const labels = Array.from(host.querySelectorAll("[role=menuitem]")).map(el => el.textContent)
  assert.deepEqual(labels, ["Fresh Login"])

  // Pointerdown inside an iframe nested in Shadow DOM must dismiss the open menu
  assert.ok(host.querySelector(".kernel-browser-menu"))
  await act(async () => {
    innerDoc.dispatchEvent(new window.Event("pointerdown", { bubbles: true }))
  })
  assert.equal(host.querySelector(".kernel-browser-menu"), null)
})

test("row 1741 vaultOnly trigger keeps an accessible icon-only narrow form and toolbar styles adapt by container width without overflowing", async (t) => {
  const host = document.createElement("div")
  document.body.append(host)
  const controller = {
    current: { tab: { tab_id: "tab-1" } },
    lockdownUnavailable: false,
    vaultLogins: async () => [],
    pasteVaultLogin: async () => {},
  } as unknown as KernelBrowserController

  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(<BrowserSessionTools controller={controller} vaultOnly />)
  })

  const trigger = host.querySelector<HTMLButtonElement>("button.kernel-browser-vault-button")
  assert.ok(trigger, "vaultOnly button must carry kernel-browser-vault-button class for narrow container styling")
  assert.equal(trigger.getAttribute("aria-label"), "Fill from Vault")
  assert.equal(trigger.getAttribute("data-tooltip"), "Fill from Vault")
  assert.equal(trigger.getAttribute("data-tooltip-overflow"), ".kernel-browser-vault-label")
  assert.equal(trigger.hasAttribute("data-tooltip-icon-only"), true)
  assert.ok(trigger.querySelector("svg.icon-vault"), "vaultOnly button must render the vault icon for icon-only narrow layout")
  const label = trigger.querySelector<HTMLElement>(".kernel-browser-vault-label")
  assert.equal(label?.textContent, "Fill from Vault")

  // When collapsed to icon-only (label clientWidth 0, button clientWidth > 0), the shell tooltip shows on hover and keyboard focus.
  Object.defineProperty(trigger, "clientWidth", { value: 28, configurable: true })
  Object.defineProperty(label!, "clientWidth", { value: 0, configurable: true })
  assert.equal(tooltipHasVisibleOverflow(trigger), true)
  // When wide (label visible without truncation), no redundant tooltip is shown.
  Object.defineProperty(label!, "clientWidth", { value: 96, configurable: true })
  Object.defineProperty(label!, "scrollWidth", { value: 96, configurable: true })
  assert.equal(tooltipHasVisibleOverflow(trigger), false)

  assert.match(screenshotStyles, /container:\s*kernel-browser-bar\s*\/\s*inline-size/)
  assert.match(screenshotStyles, /\.kernel-browser-omnibox\s*\{[^}]*min-width:\s*0\b[^}]*overflow:\s*hidden;\s*text-overflow:\s*ellipsis;/)
  assert.match(screenshotStyles, /\.kernel-browser-omnibox:focus\s*\{[^}]*text-overflow:\s*clip;/)
  assert.match(screenshotStyles, /@container\s+kernel-browser-bar\s*\(max-width:\s*520px\)[\s\S]*\.kernel-browser-vault-label\s*\{\s*display:\s*none;\s*\}/)
})
