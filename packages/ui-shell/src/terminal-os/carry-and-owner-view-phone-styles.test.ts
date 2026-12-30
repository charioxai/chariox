// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { stylesheet } from "../styles.js"
import { carryStyles } from "./carry-styles.js"
import { materialStyles } from "./material-styles.js"
import { phonePromptStyles } from "./phone-prompt-styles.js"
import { phoneServiceStyles } from "./phone-service-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneProgramStyles } from "./programs/phone/phone-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromePath = [process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path))

const phoneCss = [
  stylesheet,
  prototypeStyles,
  terminalOsStyles,
  materialStyles,
  carryStyles,
  phoneProgramStyles,
  phoneShellStyles,
  phonePromptStyles,
  phoneServiceStyles,
].join("\n")

test("phone OwnerViewIndicator follows 120px Prompt bar, keyboard inset, and clears Room/Phone bottom controls in real Chromium at 390x844 (cal1 rv4986 #1)", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
    <style>${phoneCss} body { margin: 0; } .terminal-os .shell > .prompt-bar { transition: none !important; }</style>
    <div class="terminal-os" data-compact="true">
      <div class="shell" data-phone-window="true" style="position:relative;width:390px;height:844px;--phone-dock-height:64px;">
        <div class="desktop" style="--phone-prompt-height:120px;">
          <div class="window-layer">
            <div class="phone-window" style="position:fixed;inset:0;">
              <div class="phone-body"></div>
              <nav class="phone-bottom-dock" data-test-phone-dock>
                <div class="phone-bottom-pill"><button type="button" class="phone-pill-tab">Calls</button></div>
                <button type="button" class="phone-bottom-search" data-test-search>S</button>
              </nav>
            </div>
          </div>
        </div>
        <aside class="owner-view-indicator" data-test-indicator aria-label="Owner view">
          <div>
            <span role="status">Helper is watching</span>
            <button type="button" class="button-secondary button-compact" data-test-end-view>End view</button>
          </div>
        </aside>
        <div class="prompt-bar" data-test-prompt style="height:120px;box-sizing:border-box;background:var(--panel);"></div>
      </div>
    </div>`)

  // Run the real followPromptBar wiring logic inside the page (matching OwnerViewIndicator's effect).
  await page.evaluate(() => {
    const shell = document.querySelector<HTMLElement>(".shell")!
    const bar = shell.querySelector<HTMLElement>(":scope > .prompt-bar")!
    const panel = shell.querySelector<HTMLElement>("[data-test-indicator]")!
    const set = (name: string, value: string) => {
      if (value) panel.style.setProperty(name, value)
      else panel.style.removeProperty(name)
    }
    const sync = () => {
      const typing = bar.dataset.phoneTyping !== "true" ? undefined : bar.dataset.inappKeyboard === "true" ? "inapp" : "native"
      if (typing) panel.dataset.promptTyping = typing
      else delete panel.dataset.promptTyping
      set("--phone-keyboard-inset", bar.style.getPropertyValue("--phone-keyboard-inset"))
      const h = Math.round(bar.getBoundingClientRect().height)
      if (h) set("--phone-prompt-height", h + "px")
    }
    sync()
    new MutationObserver(sync).observe(bar, { attributes: true, attributeFilter: ["data-phone-typing", "data-inapp-keyboard", "style"] })
  })

  // Case 1: Window at rest with 120 px tall Prompt bar (attachments / multi-line) + Phone bottom dock / Search button.
  const restWindow = await page.evaluate(() => {
    const ind = document.querySelector("[data-test-indicator]")!.getBoundingClientRect()
    const btn = document.querySelector("[data-test-end-view]")!.getBoundingClientRect()
    const prompt = document.querySelector("[data-test-prompt]")!.getBoundingClientRect()
    const search = document.querySelector("[data-test-search]")!.getBoundingClientRect()
    return { ind, btn, prompt, search }
  })
  assert.ok(restWindow.btn.height >= 44, `End view button height >= 44px (got ${restWindow.btn.height})`)
  assert.ok(restWindow.ind.bottom <= restWindow.prompt.top, `At rest in window, indicator bottom (${restWindow.ind.bottom}) must stay above 120px prompt top (${restWindow.prompt.top})`)
  assert.ok(restWindow.ind.bottom <= restWindow.prompt.top - 48, `At rest in window, indicator bottom (${restWindow.ind.bottom}) must also clear the 44px Room pane-arrows strip above the prompt (${restWindow.prompt.top - 48})`)
  assert.ok(restWindow.ind.bottom <= restWindow.search.top, `At rest in window, indicator bottom (${restWindow.ind.bottom}) must stay above Phone search button (${restWindow.search.top})`)
  assert.ok(restWindow.ind.top >= 0, `Indicator stays inside viewport top (${restWindow.ind.top})`)

  // Case 2: Typing with 260 px native keyboard inset + 120 px Prompt bar.
  await page.evaluate(() => {
    const bar = document.querySelector<HTMLElement>("[data-test-prompt]")!
    bar.dataset.phoneTyping = "true"
    bar.style.setProperty("--phone-keyboard-inset", "260px")
  })
  await page.waitForTimeout(20)
  const typingNative = await page.evaluate(() => {
    const ind = document.querySelector("[data-test-indicator]")!.getBoundingClientRect()
    const prompt = document.querySelector("[data-test-prompt]")!.getBoundingClientRect()
    return { ind, prompt }
  })
  assert.ok(typingNative.ind.bottom <= typingNative.prompt.top, `With 260px keyboard + 120px prompt, indicator bottom (${typingNative.ind.bottom}) must stay above prompt top (${typingNative.prompt.top})`)
  assert.ok(typingNative.ind.top >= 0, `With 260px keyboard, indicator stays inside viewport (${typingNative.ind.top})`)

  // Case 2b: Typing with in-app keyboard (284 px) + 120 px Prompt bar.
  await page.evaluate(() => {
    const bar = document.querySelector<HTMLElement>("[data-test-prompt]")!
    bar.dataset.inappKeyboard = "true"
  })
  await page.waitForTimeout(20)
  const typingInapp = await page.evaluate(() => {
    const ind = document.querySelector("[data-test-indicator]")!.getBoundingClientRect()
    const prompt = document.querySelector("[data-test-prompt]")!.getBoundingClientRect()
    return { ind, prompt }
  })
  assert.ok(typingInapp.ind.bottom <= typingInapp.prompt.top, `With in-app keyboard + 120px prompt, indicator bottom (${typingInapp.ind.bottom}) must stay above prompt top (${typingInapp.prompt.top})`)
  assert.ok(typingInapp.ind.top >= 0, `With in-app keyboard, indicator stays inside viewport (${typingInapp.ind.top})`)

  // Case 3: Desk at rest with 120 px Prompt bar above 64 px Dock.
  await page.evaluate(() => {
    const shell = document.querySelector<HTMLElement>(".shell")!
    const bar = document.querySelector<HTMLElement>("[data-test-prompt]")!
    delete shell.dataset.phoneWindow
    delete bar.dataset.phoneTyping
    delete bar.dataset.inappKeyboard
    bar.style.removeProperty("--phone-keyboard-inset")
  })
  await page.waitForTimeout(20)
  const restDesk = await page.evaluate(() => {
    const ind = document.querySelector("[data-test-indicator]")!.getBoundingClientRect()
    const prompt = document.querySelector("[data-test-prompt]")!.getBoundingClientRect()
    return { ind, prompt }
  })
  assert.ok(restDesk.ind.bottom <= restDesk.prompt.top, `On Desk with 120px prompt, indicator bottom (${restDesk.ind.bottom}) must stay above prompt top (${restDesk.prompt.top})`)

  await page.close()
})

test("carried panel header buttons and Software Update phone actions measure >= 44px in real Chromium at 390px", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
    <style>${phoneCss} body { margin: 0; } .terminal-os .shell > .prompt-bar { transition: none !important; }</style>
    <div class="terminal-os" data-compact="true">
      <div class="shell" style="width:390px;">
        <div class="carry-panel">
          <div class="carry-panel-head"><button type="button" data-test-carry-btn>Close</button></div>
        </div>
        <div class="settings-shell">
          <div class="software-update-actions"><button type="button" class="window-action" data-test-update-menu>...</button></div>
          <a class="software-update-link" href="#whats-new" data-test-update-link>What's new</a>
        </div>
      </div>
    </div>`)

  const rects = await page.evaluate(() => ({
    carry: document.querySelector("[data-test-carry-btn]")!.getBoundingClientRect(),
    menu: document.querySelector("[data-test-update-menu]")!.getBoundingClientRect(),
    link: document.querySelector("[data-test-update-link]")!.getBoundingClientRect(),
  }))
  assert.ok(rects.carry.width >= 44 && rects.carry.height >= 44, `carry header button >= 44x44 (got ${rects.carry.width}x${rects.carry.height})`)
  assert.ok(rects.menu.width >= 44 && rects.menu.height >= 44, `Software Update menu button >= 44x44 (got ${rects.menu.width}x${rects.menu.height})`)
  assert.ok(rects.link.height >= 44, `Software Update What's new link height >= 44 (got ${rects.link.height})`)
  await page.close()
})
