// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act } from "react"
import type { KernelId } from "@chariox/terminal-domain"
import { appears } from "./appears-test-support.js"
import { mount } from "./shell-test-support.js"
import { agentPresenceStyles } from "./ui-actions/agent-presence-styles.js"
import { terminalOsStyles } from "./styles.js"

const requireBrowser = process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true"
const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
  .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))

const machine = "chariox-production-worker-eu-west-01 (7C41)"

/** The status pills of the System bar, each with a long text, as the shell draws them. */
const pills = `<span class="battery-saving-sign" role="img"><svg class="battery-saving-leaf" width="14" height="14"></svg></span>`
  + `<div class="system-window-reference ui-agent-pill" role="status" data-color="blue"><span class="ui-agent-dot"></span><span class="system-window-label">Reviewer, Assistant and Researcher are using your screen</span></div>`
  + `<span class="camera-in-use-pill" role="status"><span class="camera-in-use-dot"></span><span class="camera-in-use-text">Camera in use</span></span>`
  + `<div class="browser-audio-pill"><button type="button" class="browser-audio-pill-main"><span class="browser-audio-label">Playing in Release notes and two more windows</span></button><button type="button" class="browser-audio-pill-mute"></button></div>`

/** The desktop shell with a second machine and an open Room, as a page a browser can lay out. */
async function deskPage(t: test.TestContext) {
  const shell = await mount(t, { entries: [
    { kernelId: "k1" as KernelId, displayName: machine, issuer: "cloud", presence: "online" },
    { kernelId: "k2" as KernelId, displayName: "chariox-build-farm-eu-central-02 (B2D9)", issuer: "cloud", presence: "online" },
  ] })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1026 }) })
  await shell.openRoom()
  await appears(() => shell.doc.querySelector(".system-bar > .machine-chip .machine-name-suffix"), "the System bar names the machine")
  await appears(() => shell.doc.querySelector(".system-window-strip .system-window-reference"), "the Room's window is in the System bar")
  return `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${agentPresenceStyles}</style>${[...shell.doc.head.querySelectorAll("style")].map(style => style.outerHTML).join("")}</head>${shell.doc.body.outerHTML}</html>`
}

test("row 3084: the System bar writes the machine's name whole while it has room, and shortens it only when it is full", async t => {
  if (!chromePath) {
    if (requireBrowser) assert.fail("Chrome/Chromium binary is required when REQUIRE_BROWSER_TESTS=1 or CI=true")
    t.skip("no Chrome binary found")
    return
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const html = await deskPage(t)
  let cutSomewhere = false
  for (const busy of [false, true]) {
    for (const width of [1440, 1100, 900, 701]) {
      const tab = await browser.newPage({ viewport: { width, height: 700 } })
      await tab.setContent(html)
      const seen = await tab.evaluate(({ pills, busy }) => {
        const bar = document.querySelector<HTMLElement>(".system-bar")!
        const chip = bar.querySelector<HTMLElement>(":scope > .machine-chip")!
        const strip = bar.querySelector<HTMLElement>(".system-window-strip")!
        // Busy: every status pill, and six windows in the bar.
        if (busy) {
          chip.insertAdjacentHTML("beforebegin", pills)
          for (let copy = 0; copy < 5; copy++) strip.append(strip.firstElementChild!.cloneNode(true))
        }
        const base = chip.querySelector<HTMLElement>(".machine-name-base")!, suffix = chip.querySelector<HTMLElement>(".machine-name-suffix")!
        const windows = [...strip.children].map(child => child.getBoundingClientRect())
        const area = bar.querySelector<HTMLElement>(".system-window-area")!.getBoundingClientRect()
        const edges = [...bar.querySelectorAll<HTMLElement>(":scope > *, .system-accounts > *")].map(element => element.getBoundingClientRect().right)
        return {
          whole: base.scrollWidth <= base.clientWidth + 0.5, name: Math.round(base.getBoundingClientRect().width), needs: base.scrollWidth,
          code: suffix.getBoundingClientRect().width >= suffix.scrollWidth - 0.5,
          spare: Math.round(area.right - Math.max(area.left, ...windows.map(window => window.right))),
          past: Math.round(Math.max(...edges) - bar.getBoundingClientRect().right),
        }
      }, { pills, busy })
      await tab.close()
      const where = `${busy ? "with every status and six windows" : "with one window"} at ${width}: ${JSON.stringify(seen)}`
      // The room a bar has: a cut name means that nothing is left over beside the windows.
      assert.ok(seen.whole || seen.spare <= 1, `the name is cut only when the bar is full, ${where}`)
      // At 701 the bar is already full with one window; from 900 up there is room.
      if (!busy && width >= 900) assert.ok(seen.whole, `the name is whole, ${where}`)
      if (busy && width === 1440) assert.ok(seen.spare <= 1 || seen.whole, `every status leaves the name its room, ${where}`)
      assert.ok(seen.code, `the machine's code is never cut, ${where}`)
      if (width >= 900) assert.ok(seen.past <= 0, `nothing runs past the bar, ${where}`)
      cutSomewhere ||= !seen.whole
    }
  }
  assert.ok(cutSomewhere, "a full bar does shorten the name")
})
