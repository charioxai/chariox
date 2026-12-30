// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act } from "react"
import type { KernelId } from "@chariox/terminal-domain"
import { appears } from "./appears-test-support.js"
import { observeMachineNameRoom } from "./machine-name-room.js"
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

/** The width cap the machine chip has on main: the reference every bar is compared with. */
const mainCap = ".terminal-os .system-bar > .machine-chip { max-width: calc(192 * var(--px)) !important; }"

/** What a browser laid out: every window title, the machine's name and what is left over beside the windows. */
const measure = () => {
  const bar = document.querySelector<HTMLElement>(".system-bar")!
  const chip = bar.querySelector<HTMLElement>(":scope > .machine-chip")!
  const strip = bar.querySelector<HTMLElement>(".system-window-strip")!
  const base = chip.querySelector<HTMLElement>(".machine-name-base")!, suffix = chip.querySelector<HTMLElement>(".machine-name-suffix")!
  const area = bar.querySelector<HTMLElement>(".system-window-area")!.getBoundingClientRect()
  const right = Math.max(area.left, ...[...strip.children].map(child => child.getBoundingClientRect().right))
  const edges = [...bar.querySelectorAll<HTMLElement>(":scope > *, .system-accounts > *")].map(element => element.getBoundingClientRect().right)
  return {
    titles: [...strip.querySelectorAll<HTMLElement>(".system-window-label")].map(title => Math.round(title.getBoundingClientRect().width * 10) / 10),
    whole: base.scrollWidth <= base.clientWidth + 0.5, name: Math.round(base.getBoundingClientRect().width),
    code: suffix.getBoundingClientRect().width >= suffix.scrollWidth - 0.5,
    spare: Math.round(area.right - right), past: Math.round(Math.max(...edges) - bar.getBoundingClientRect().right),
  }
}

/** Fills the bar after it was drawn: more windows, and on a busy bar every status pill. */
const fill = ({ pills, titles }: { pills: string, titles: string[] }) => {
  const bar = document.querySelector<HTMLElement>(".system-bar")!
  const strip = bar.querySelector<HTMLElement>(".system-window-strip")!
  bar.querySelector<HTMLElement>(":scope > .machine-chip")!.insertAdjacentHTML("beforebegin", pills)
  for (const title of titles) {
    const tab = strip.firstElementChild!.cloneNode(true) as HTMLElement
    tab.querySelector<HTMLElement>(".system-window-label")!.textContent = title
    strip.append(tab)
  }
}

const settle = () => new Promise<void>(done => {
  let frames = 6
  const next = () => --frames ? requestAnimationFrame(next) : done()
  requestAnimationFrame(next)
})

test("row 3084: the machine's name takes only the room the window titles leave over", async t => {
  if (!chromePath) {
    if (requireBrowser) assert.fail("Chrome/Chromium binary is required when REQUIRE_BROWSER_TESTS=1 or CI=true")
    t.skip("no Chrome binary found")
    return
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage", "--mute-audio"] })
  t.after(() => browser.close())
  const html = await deskPage(t)
  const bars = [
    { windows: "one window", pills: "", titles: [] as string[] },
    { windows: "four windows", pills: "", titles: ["Files", "Settings", "New workflow"] },
    { windows: "every status and six windows", pills, titles: ["Files", "Settings", "New workflow", "Machines", "Notifications"] },
  ]
  let cutSomewhere = false
  for (const bar of bars) {
    for (const width of [1440, 1100, 900, 701]) {
      // The bar as main lays it out, and the bar under test: drawn first, then filled, as windows open in a running shell.
      const seen = []
      for (const onMain of [true, false]) {
        const tab = await browser.newPage({ viewport: { width, height: 700 } })
        await tab.setContent(html)
        if (onMain) await tab.addStyleTag({ content: mainCap })
        else await tab.evaluate(`(${observeMachineNameRoom})(document.querySelector(".system-bar"))`)
        await tab.evaluate(settle)
        await tab.evaluate(fill, { pills: bar.pills, titles: bar.titles })
        await tab.evaluate(settle)
        seen.push(await tab.evaluate(measure))
        await tab.close()
      }
      const [main, now] = seen as [ReturnType<typeof measure>, ReturnType<typeof measure>]
      const where = `with ${bar.windows} at ${width}: main ${JSON.stringify(main)}, now ${JSON.stringify(now)}`
      assert.deepEqual(now.titles, main.titles, `the window titles are as on main, ${where}`)
      assert.ok(now.name >= main.name, `the name is not shorter than on main, ${where}`)
      assert.ok(now.whole || now.spare <= 1, `the name is cut only when nothing is left over, ${where}`)
      if (width === 1440 && bar.windows !== "every status and six windows") assert.ok(now.whole, `the name is whole, ${where}`)
      if (width >= 900 && bar.windows === "one window") assert.ok(now.whole, `the name is whole, ${where}`)
      assert.ok(now.code, `the machine's code is never cut, ${where}`)
      assert.ok(now.past <= Math.max(0, main.past), `nothing runs further past the bar than on main, ${where}`)
      cutSomewhere ||= !now.whole
    }
  }
  assert.ok(cutSomewhere, "a full bar does shorten the name")
})
