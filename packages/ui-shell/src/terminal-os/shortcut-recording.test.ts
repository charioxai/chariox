// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { fileURLToPath } from "node:url"
import test from "node:test"
import { stylesheet } from "../styles.js"
import { promptBarStyles } from "./prompt-bar-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"

const chromePath = [process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path))
const css = [stylesheet, promptBarStyles, phoneShellStyles, phoneWorkSheetStyles].join("\n")

test("Phone shortcut buttons fit each default on one line and stay still while recording", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath: chromePath, args: ["--no-sandbox"] })
  t.after(() => browser.close())
  const { build } = await import("esbuild")
  const bundle = await build({
    bundle: true, write: false, format: "iife", define: { "process.env.NODE_ENV": '"production"' },
    stdin: { resolveDir: fileURLToPath(new URL(".", import.meta.url)), loader: "jsx", contents: `
      import React from "react"
      import { createRoot } from "react-dom/client"
      import { builtInLook, defaultShortcutBindings } from "@chariox/terminal-os-model"
      import { paintLook } from "./theme-paint.js"
      import { KeyPlatformContext } from "./key-platform.js"
      import { ShortcutHelp } from "./shortcut-help.js"
      import { mountShellSheets } from "./shell-sheets.js"
      mountShellSheets(document)
      paintLook(document.querySelector(".terminal-os"), builtInLook("original"))
      createRoot(document.querySelector("#app")).render(
        <KeyPlatformContext.Provider value="linux">
          <ShortcutHelp shortcuts={{bindings: defaultShortcutBindings("linux")}} onCapture={() => {}} onClose={() => {}} />
        </KeyPlatformContext.Provider>)
    ` },
  })
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, reducedMotion: "reduce" })
  page.setDefaultTimeout(5000)
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
    <style>${css} body { margin: 0; }</style>
    <div class="terminal-os" data-compact="true"><div class="shell variant-a"><div id="app"></div></div></div>`)
  await page.addScriptTag({ content: bundle.outputFiles[0]!.text })
  const buttons = page.locator(".shortcut-sheet .key-binding")
  await buttons.first().waitFor()
  const measure = (button: Element) => {
    const range = document.createRange()
    range.selectNodeContents(button.firstChild!)
    const box = button.getBoundingClientRect()
    return { lines: new Set([...range.getClientRects()].map(rect => rect.top)).size, overflow: button.scrollWidth - button.clientWidth,
      width: box.width, left: box.left, height: box.height, row: button.closest(".shortcut-row")!.clientHeight }
  }
  const labels = await buttons.allTextContents()
  assert.ok(labels.includes("Alt + Shift + Page Down") && labels.includes("Ctrl + K"))
  for (const button of await buttons.all()) {
    const before = await button.evaluate(measure)
    const keys = await button.innerText()
    assert.ok(before.height >= 44, keys)
    assert.equal(before.lines, 1, keys)
    assert.equal(before.overflow, 0, keys)
    if (keys === "Alt + Shift + Page Down" || keys === "Ctrl + K") {
      await button.tap()
      assert.equal(await button.innerText(), "Press keys…")
      assert.deepEqual(await button.evaluate(measure), before, keys)
      await page.keyboard.press("Escape")
    }
  }
})
