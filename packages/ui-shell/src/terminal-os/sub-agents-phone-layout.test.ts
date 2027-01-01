// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { fileURLToPath } from "node:url"
import test from "node:test"
import { stylesheet } from "../styles.js"
import { terminalOsStyles } from "./styles.js"
import { promptBarStyles } from "./prompt-bar-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"

const chromePath = [process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path))
const css = [stylesheet, terminalOsStyles, promptBarStyles, phoneShellStyles, phoneWorkSheetStyles].join("\n")

test("Move stays under the finger when a sub-agent gains its first child", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const { build } = await import("esbuild")
  const bundle = await build({
    bundle: true, write: false, format: "iife", globalName: "card", define: { "process.env.NODE_ENV": '"production"' },
    stdin: { resolveDir: fileURLToPath(new URL(".", import.meta.url)), loader: "jsx", contents: `
      import React from "react"
      import { createRoot } from "react-dom/client"
      import { flushSync } from "react-dom"
      import { builtInLook } from "@chariox/terminal-os-model"
      import { paintLook } from "./theme-paint.js"
      import { Overlay } from "./overlay.js"
      import { useChoiceMenu } from "./use-choice-menu.js"
      import { SubAgentsCardBody } from "./sub-agent-ui.js"
      import { SettingButton } from "../design-system/SettingButton.js"
      const root = createRoot(document.querySelector("#app"))
      paintLook(document.querySelector(".terminal-os"), builtInLook("original"))
      const room = { kernelId: "k1", sessionId: "room-1", agentId: "root" }
      export const moves = []
      const navigator = { prompts: { setAgentParent: async (target, parent) => moves.push([target.agentId, parent.agentId]) } }
      const deps = {
        useChoiceMenu, useAgents: () => ({}), reportError: (_, error) => { throw error },
        renderConfig: () => <span className="prompt-settings prompt-settings-full">
          {["studio-workstation-01", "project-workspace", "default-account", "Full access"].map(label =>
            <SettingButton key={label} disabled><span>{label}</span></SettingButton>)}
        </span>,
      }
      const row = (id, children = []) => ({ id, name: id, startedBy: "Coordinator", word: "running", status: "running", children })
      export function show(hasChild) {
        const rows = [row("release-helper", hasChild ? [row("child")] : []), row("audit-reviewer")]
        flushSync(() => root.render(
          <Overlay label="Sub-agents" className="app-popup work-editor-popup sub-agents-popup" layer="app-popup-layer" onClose={() => {}}>
            <SubAgentsCardBody navigator={navigator} room={room} rows={rows} unreachable={false} open={() => {}} deps={deps} />
          </Overlay>))
      }
    ` },
  })

  for (const width of [320, 390, 1440]) {
    const phone = width < 700
    const page = await browser.newPage({ viewport: { width, height: 844 }, isMobile: phone, hasTouch: phone, reducedMotion: "reduce" })
    page.setDefaultTimeout(5000)
    await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
      <style>${css} body { margin: 0; }</style>
      <div class="terminal-os" data-compact="${phone}"><div class="shell variant-a"><div id="app"></div></div></div>`)
    await page.addScriptTag({ content: bundle.outputFiles[0]!.text })
    await page.evaluate("card.show(false)")
    if (phone) await page.locator(".sub-agents-popup[data-phone-sheet] .phone-sheet-controls").waitFor()
    const entry = page.locator('[data-sub-agent-id="release-helper"] > .sub-agent-entry')
    const move = entry.locator('[data-action="move-sub-agent"]')
    const icon = move.locator(".icon")
    const settings = await entry.locator(".prompt-setting").evaluateAll(items => items.map(item => item.getBoundingClientRect()))
    const rows = new Set(settings.map(rect => Math.round(rect.top))).size
    if (!phone) {
      assert.equal(rows, 1)
      // Overlay initially focuses the first row. Move follows keyboard focus as well as hover.
      await page.locator('[data-sub-agent-id="audit-reviewer"] [data-action="open-sub-agent"]').focus()
      assert.equal(await icon.evaluate(el => getComputedStyle(el).visibility), "hidden")
      await entry.locator('[data-action="open-sub-agent"]').focus()
      assert.equal(await icon.evaluate(el => getComputedStyle(el).visibility), "visible")
      await page.close()
      continue
    }

    const before = (await move.boundingBox())!
    await page.evaluate("card.show(true)")
    const after = (await move.boundingBox())!
    assert.equal(after.x, before.x, `${width}px: Move shifted when the first child appeared`)
    assert.equal(after.y, before.y)
    assert.ok(after.width >= 44 && after.height >= 44)
    assert.ok(await icon.isVisible())
    assert.ok(await icon.evaluate(el => Number(getComputedStyle(el).opacity) > 0.5))
    const toggle = entry.locator('[data-action="toggle-sub-agents"]')
    assert.equal(await toggle.textContent(), "1")
    const disclosure = (await toggle.boundingBox())!
    const status = (await entry.locator('[role="img"].agent-dot').boundingBox())!
    assert.ok(disclosure.width >= 44 && disclosure.height >= 44)
    assert.ok(after.x + after.width <= disclosure.x && disclosure.x + disclosure.width <= status.x)
    assert.ok(status.x + status.width <= width)
    // The phone sheet paints its side borders outside the viewport. Its content must still fit.
    const sheet = page.locator(".sub-agents-popup")
    assert.equal(await sheet.evaluate(el => el.scrollWidth - el.clientWidth), 0)
    assert.ok(rows > 1 && settings.every(rect => rect.left >= 0 && rect.right <= width))
    const next = (await page.locator('[data-sub-agent-id="audit-reviewer"] > .sub-agent-entry').boundingBox())!
    const child = (await page.locator('[data-sub-agent-id="child"] > .sub-agent-entry').boundingBox())!
    assert.ok(next.y - child.y - child.height >= 20)

    await page.touchscreen.tap(before.x + before.width / 2, before.y + before.height / 2)
    await page.locator('[data-sub-agent-move="release-helper"] [data-move-to="audit-reviewer"]').tap()
    assert.deepEqual(await page.evaluate("card.moves"), [["release-helper", "audit-reviewer"]])
    assert.equal(await toggle.getAttribute("aria-expanded"), "true")
    await page.close()
  }
})
