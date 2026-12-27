// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A window's title may change at any time; the buttons beside it keep their place. The real bars, measured in the browser's layout.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"
import { terminalOsStyles } from "@chariox/ui-shell/terminal-os/styles"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const dist = join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os")

const bars = `
  import { createElement } from "react"
  import { createRoot } from "react-dom/client"
  import { flushSync } from "react-dom"
  import PhoneBar from "./phone-bar.js"
  import { SystemBar } from "./system-bar.js"
  import { SelectedMachineContext } from "./selected-machine.js"
  const nothing = () => {}
  const store = value => ({ get: () => value, subscribe: () => nothing })
  const navigator = { rooms: store({ byKey: {}, byId: {}, order: [] }), kernels: store({ byId: {}, order: [] }), agents: store({}) }
  const frame = (id, tab) => ({ id, activeTabId: "tab-" + id, tabs: [{ id: "tab-" + id, kind: "workflow", ...tab }] })
  let root
  const show = (element, host) => { root ??= createRoot(host); flushSync(() => root.render(createElement(SelectedMachineContext.Provider, { value: { kernel: null, select: nothing } }, element))) }
  export const phone = tab => show(createElement(PhoneBar, { desk: null, name: "Desk 1", frame: frame("one", tab), usage: null,
    machine: createElement("button", { className: "machine-chip" }, createElement("span", null, "a-machine-with-a-long-name")), totals: { working: 0, waiting: 0, blocked: 0, done: 0, idle: 0 },
    onDesk: nothing, onDesks: nothing, onChoose: nothing, onStart: nothing, onClose: nothing, onCloseTab: nothing, shortcuts: nothing, fullscreen: false, toggleFullscreen: nothing, rooms: {} }), document.querySelector("#bar"))
  export const desktop = titles => { const windows = titles.map((title, index) => frame("w" + index, { title }))
    show(createElement(SystemBar, { clock: null, navigator, storage: {}, principal: null, kernels: [], desk: { id: "desk", focusedWindowId: "w0", windows, tiling: null },
      onReveal: nothing, onClose: nothing, onDesks: nothing, onShortcuts: nothing, onToggleTopBar: nothing, onToggleHeaders: nothing, onToggleFullscreen: nothing, onToggleDock: nothing }), document.querySelector("#bar")) }
`

async function openBars(t, viewport, html) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport })
  const errors = []
  page.on("pageerror", error => errors.push(error.message))
  await page.setContent(`<!doctype html><style>${terminalOsStyles}</style><div class="terminal-os"><div class="shell">${html}</div></div>`)
  const bundle = await build({ stdin: { contents: bars, resolveDir: dist }, bundle: true, write: false, format: "iife", globalName: "bars", platform: "browser", define: { "process.env.NODE_ENV": '"production"' }, logLevel: "silent" })
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  return {
    page,
    boxes: async selector => {
      const boxes = await page.locator(selector).evaluateAll(nodes => nodes.map(node => { const box = node.getBoundingClientRect(); return [Math.round(box.left), Math.round(box.width)] }))
      assert.deepEqual(errors, [])
      assert.ok(boxes.length > 0, `nothing matches ${selector}`)
      return boxes
    },
  }
}

const long = "A workflow with a name that is much longer than its place"

test("on a phone a new title moves no button, and a new workflow has its menu button before its Room", { timeout: 60_000 }, async t => {
  const bar = await openBars(t, { width: 390, height: 844 }, '<div id="bar"></div><div class="desktop"><div data-window-id="one"></div></div>')
  if (!bar) return
  const parts = ".phone-menu-trigger, .phone-window-title, .phone-status-group, .phone-status-group > *"
  await bar.page.evaluate(() => globalThis.bars.phone({ title: "New workflow" }))
  const before = await bar.boxes(parts)
  const title = bar.page.locator(".phone-window-title strong")
  assert.equal(await title.textContent(), "Workflow")
  const menu = bar.page.locator(".phone-menu-trigger")
  assert.equal(await menu.count(), 1)
  await menu.click()
  await bar.page.locator('.phone-bar-menu [data-action="phone-close-window"]').waitFor()
  assert.equal(await menu.getAttribute("aria-expanded"), "true")
  await menu.click()
  await bar.page.locator(".phone-bar-menu").waitFor({ state: "detached" })
  // The workflow has its Room, but the Room is not drawn yet.
  await bar.page.evaluate(title => globalThis.bars.phone({ title, kernel: "k", roomId: "r", workflowId: "w" }), long)
  assert.deepEqual(await bar.boxes(parts), before)
  await bar.page.evaluate(title => {
    document.querySelector("[data-window-id]").innerHTML = '<button data-room-panel="agents">Agents</button>'
    globalThis.bars.phone({ title, kernel: "k", roomId: "r", workflowId: "w" })
  }, long)
  await bar.page.locator('[data-phone-window-menu][aria-label="Window menu"][aria-expanded="false"]').waitFor()
  assert.deepEqual(await bar.boxes(parts), before)
  assert.equal(await title.textContent(), long)
  assert.equal(await title.evaluate(node => node.scrollWidth > node.clientWidth), true, "the long title is cut")
})

test("on a computer a window's new title moves neither its Close button nor the windows after it, until a window opens or closes", { timeout: 60_000 }, async t => {
  const bar = await openBars(t, { width: 1440, height: 900 }, '<div id="bar"></div>')
  if (!bar) return
  const parts = ".system-window-reference, .system-window-close"
  const show = titles => bar.page.evaluate(titles => globalThis.bars.desktop(titles), titles)
  await show(["New workflow", "Vault"])
  const before = await bar.boxes(parts)
  await show([long, "Vault"])
  assert.deepEqual(await bar.boxes(parts), before)
  await show(["One", "Vault"])
  assert.deepEqual(await bar.boxes(parts), before)
  // A shorter title stands where the longer one began, beside its icon.
  const starts = await bar.page.locator(".system-window-label").first().evaluate(node => { const text = document.createRange(); text.selectNodeContents(node); return Math.round(text.getBoundingClientRect().left - node.getBoundingClientRect().left) })
  assert.equal(starts, 0)
  await show([long, "Vault", "Files"])
  assert.ok((await bar.boxes(parts))[0][1] > before[0][1], "with the next window the title gets its full width")
})
