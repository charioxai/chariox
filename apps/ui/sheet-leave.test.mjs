// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1394: a scrolled menu leaves as it stood. Only a real browser lays it out, and only that can lose its place.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const fixture = `
import { createRoot } from "react-dom/client"
import { flushSync } from "react-dom"
import { PhoneSheet, loadPhoneSheetControls } from "./phone-sheet.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { terminalOsStyles } from "./styles.js"
document.head.append(Object.assign(document.createElement("style"), { textContent: terminalOsStyles + phoneShellStyles }))
document.body.innerHTML = '<div class="terminal-os"><div class="shell" data-phone-window="true"><button id="opener">Menu</button><div id="app"></div></div></div>'
const root = createRoot(document.querySelector("#app")), opener = document.querySelector("#opener")
export const load = loadPhoneSheetControls
export const show = name => flushSync(() => root.render(name && <div className={"provider-menu " + name} role="menu">
  {Array.from({ length: 40 }, (_, row) => <button key={row} type="button" className="nav-row">Row {row}</button>)}
  <PhoneSheet back={() => {}} opener={opener} />
</div>))
`

async function phone(t) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await (await browser.newContext({ viewport: { width: 412, height: 800 }, isMobile: true, hasTouch: true })).newPage()
  await page.setContent('<!doctype html><html><head><meta name="viewport" content="width=device-width"></head><body></body></html>')
  const bundle = await build({ stdin: { contents: fixture, loader: "tsx", sourcefile: "sheet-leave-fixture.tsx", resolveDir: join(import.meta.dirname, "../../packages/ui-shell/src/terminal-os") }, bundle: true, write: false, format: "iife", globalName: "sheet", platform: "browser", target: "es2022", jsx: "automatic", define: { "process.env.NODE_ENV": '"production"' } })
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  return page
}

for (const name of ["phone-bar-menu", "notification-source-menu"]) for (const first of [true, false]) {
  test(`row 1394: a scrolled ${name} leaves from where it was scrolled to, ${first ? "opened while its controls load" : "opened with its controls there"}`, { timeout: 60_000 }, async t => {
    const page = await phone(t)
    if (!page) return
    const seen = await page.evaluate(async ({ name, first }) => {
      const picture = () => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)))
      if (!first) await globalThis.sheet.load()
      globalThis.sheet.show(name)
      await globalThis.sheet.load(); await picture(); await picture()
      const menu = document.querySelector(".provider-menu"), room = menu.scrollHeight - menu.clientHeight
      menu.scrollTop = 400
      const before = { room, top: menu.scrollTop, height: menu.clientHeight }
      globalThis.sheet.show(null)
      await picture()
      const leaving = { room, top: menu.scrollTop, height: menu.clientHeight }, marked = menu.dataset.leaving
      await new Promise(done => setTimeout(done, 700))
      return { before, leaving, marked, left: document.querySelectorAll(".provider-menu, .phone-menu-scrim").length }
    }, { name, first })
    assert.ok(seen.before.room > 400 && seen.before.top === 400, `the menu is longer than the screen, ${JSON.stringify(seen)}`)
    assert.equal(seen.marked, "", "it is on its way out")
    assert.deepEqual(seen.leaving, seen.before)
    assert.equal(seen.left, 0)
  })
}
