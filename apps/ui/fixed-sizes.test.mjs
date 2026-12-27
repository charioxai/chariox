// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What arrives or is filtered inside a window never changes the size of the window's own parts: measured in the browser's layout.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"
import { terminalOsStyles } from "@chariox/ui-shell/terminal-os/styles"
import { filesStyles } from "@chariox/ui-shell/terminal-os/programs/files/files-styles"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))

async function openPage(t) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1000, height: 800 } })
  return {
    page,
    /** The height of each match of `selector` in the shell. */
    heights: async (html, selector) => {
      await page.setContent(`<!doctype html><style>${terminalOsStyles}${filesStyles}</style><div class="terminal-os">${html}</div>`)
      return page.locator(selector).evaluateAll(nodes => nodes.map(node => Math.round(node.getBoundingClientRect().height)))
    },
  }
}

test("the Apps sheet keeps its height whatever the search finds", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const tile = '<div class="desktop-tile desktop-app-tile"><span class="desktop-icon-bubble"></span><span class="desktop-tile-caption"><strong>App</strong></span></div>'
  const sheet = count => `<div class="shell-overlay apps-launcher"><div class="shortcut-sheet apps-launcher-sheet" role="dialog"><label class="command-search"><input type="search"></label><div class="desktop-icon-grid apps-launcher-grid">${tile.repeat(count)}</div></div></div>`
  const heights = []
  for (const count of [0, 1, 10, 80]) heights.push(...await opened.heights(sheet(count), ".apps-launcher-sheet"))
  assert.equal(new Set(heights).size, 1, `heights with 0, 1, 10 and 80 apps: ${heights}`)
  assert.ok(heights[0] > 300 && heights[0] < 800)
})

test("Files keeps the path's row while the folder is still being asked for", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({ stdin: { contents: `
    import { createElement } from "react"
    import { renderToStaticMarkup } from "react-dom/server.browser"
    import { FilesPathBar, FilesPathPlace } from "./files-path-bar.js"
    const nothing = () => {}
    export const waiting = renderToStaticMarkup(createElement(FilesPathPlace))
    export const known = renderToStaticMarkup(createElement(FilesPathBar, { folder: "/home/project", go: nothing, drag: { over: null, target: () => ({}) }, typing: false, setTyping: nothing, goTo: nothing, refocus: nothing }))
  `, resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os/programs/files") }, bundle: true, write: false, format: "iife", globalName: "bar", platform: "browser", define: { "process.env.NODE_ENV": '"production"' } })
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  const { waiting, known } = await opened.page.evaluate(() => ({ waiting: globalThis.bar.waiting, known: globalThis.bar.known }))
  const [before, after] = await opened.heights(waiting + known, ".files-path")
  assert.ok(before > 20)
  assert.equal(before, after)
})

test("row 2724: phone incoming/active call prompt composer and call banner controls meet 44px touch targets while desktop stays compact", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({
    stdin: {
      contents: `
        import { incomingCallStyles } from "./incoming-call-surface.js"
        export const styles = incomingCallStyles
      `,
      resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os/programs/phone"),
    },
    bundle: true,
    write: false,
    format: "iife",
    globalName: "callSurfaceFixture",
    platform: "browser",
    define: { "process.env.NODE_ENV": '"production"', "import.meta.url": '"https://chariox.local/app.js"' },
  })

  const html = `
    <div class="shell">
      <div class="incoming-call-screen">
        <div class="incoming-call-screen-bottom">
          <div class="prompt-bar call-phone-prompt" data-phone-call-prompt>
            <form class="prompt-box">
              <input type="text" class="call-prompt-input" placeholder="Guide the call agent" />
              <span class="prompt-toolbar">
                <button type="button" class="prompt-icon-button" data-action="call-mic" aria-label="Dictate">M</button>
                <button type="submit" class="send-button" data-action="send-call-guidance" aria-label="Send">S</button>
              </span>
            </form>
          </div>
        </div>
      </div>
      <div class="center-view incoming-call-banners">
        <article class="center-card">
          <div data-call-actions>
            <button type="button" class="button-inverted" data-choice-id="take_over">Take over</button>
            <button type="button" class="button-danger" data-solid="true" data-choice-id="hang_up">Hang up</button>
            <button type="button" class="button-secondary" data-choice-id="mute">Mute</button>
          </div>
          <div class="call-banner-guidance-wrap">
            <form class="call-banner-guidance">
              <input type="text" data-action="banner-guidance-input" placeholder="Guide the call agent" />
              <button type="button" class="prompt-icon-button" data-action="banner-mic" aria-label="Dictate">M</button>
              <button type="submit" class="send-button" data-action="banner-send" aria-label="Send">S</button>
            </form>
          </div>
        </article>
      </div>
    </div>
  `

  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}</style><div class="terminal-os">${html}</div>`)
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  await opened.page.evaluate(() => {
    const s = document.createElement("style")
    s.textContent = globalThis.callSurfaceFixture.styles
    document.head.append(s)
  })

  const phone = await opened.page.evaluate(() => {
    const rect = sel => {
      const el = document.querySelector(sel)
      if (!el) return null
      const r = el.getBoundingClientRect()
      return { w: Math.round(r.width * 10) / 10, h: Math.round(r.height * 10) / 10 }
    }
    return {
      overflowX: document.documentElement.scrollWidth > window.innerWidth,
      callInput: rect(".call-prompt-input"),
      callMic: rect('[data-action="call-mic"]'),
      callSend: rect('[data-action="send-call-guidance"]'),
      bannerTakeOver: rect('[data-choice-id="take_over"]'),
      bannerHangUp: rect('[data-choice-id="hang_up"]'),
      bannerMute: rect('[data-choice-id="mute"]'),
      bannerInput: rect('[data-action="banner-guidance-input"]'),
      bannerMic: rect('[data-action="banner-mic"]'),
      bannerSend: rect('[data-action="banner-send"]'),
    }
  })
  assert.equal(phone.overflowX, false, "phone call surface controls must not overflow horizontally")
  for (const [name, box] of Object.entries(phone)) {
    if (name === "overflowX") continue
    assert.ok(box, `expected rendered call control ${name}`)
    assert.ok(box.h >= 44, `phone call ${name} height ${box.h} < 44`)
    if (["callMic", "callSend", "bannerMic", "bannerSend"].includes(name)) {
      assert.ok(box.w >= 44, `phone call ${name} width ${box.w} < 44`)
    }
  }

  await opened.page.setViewportSize({ width: 1440, height: 900 })
  const desktop = await opened.page.evaluate(() => ({
    bannerTakeOverH: Math.round(document.querySelector('[data-choice-id="take_over"]').getBoundingClientRect().height),
    bannerMicH: Math.round(document.querySelector('[data-action="banner-mic"]').getBoundingClientRect().height),
    callMicH: Math.round(document.querySelector('[data-action="call-mic"]').getBoundingClientRect().height),
  }))
  assert.ok(desktop.bannerTakeOverH <= 32, `desktop banner Take over should stay compact, got ${desktop.bannerTakeOverH}`)
  assert.ok(desktop.bannerMicH <= 32, `desktop banner mic should stay compact, got ${desktop.bannerMicH}`)
  assert.ok(desktop.callMicH <= 34, `desktop call prompt mic should stay compact, got ${desktop.callMicH}`)
})
