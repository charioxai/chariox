// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { stylesheet } from "../styles.js"
import { materialStyles } from "./material-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { promptBarStyles } from "./prompt-bar-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromePath = [process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path))

const noticeCss = [
  stylesheet,
  prototypeStyles,
  terminalOsStyles,
  materialStyles,
  promptBarStyles,
  phoneShellStyles,
].join("\n")

test("row 2916, row 2572 & row 3358: ReloadNotice sits in desktop top bar without shifting windows, and below phone top bar without covering machine name or picture", () => {
  // Desktop 1440px windows must NEVER shift: desktop .variant-a must NOT add a grid-area: notice row for reload-notice.
  assert.doesNotMatch(
    prototypeStyles,
    /\.variant-a\[data-reload-notice="true"\][^}]*"dock notice"/,
    "desktop 1440px shell must NOT add a notice grid row that pushes windows down",
  )
  assert.doesNotMatch(
    promptBarStyles,
    /\.variant-a:not\(\.browser-popout-shell\)\[data-reload-notice="true"\]/,
    "prompt-bar grid rows must NOT add a notice row for reload-notice",
  )
  assert.doesNotMatch(
    terminalOsStyles,
    /\.terminal-os\s+\.reload-notice\s*\{[^}]*grid-area:\s*notice;/,
    "desktop .reload-notice must stay inside .system-bar instead of claiming grid-area: notice",
  )
  // Desktop top-bar slot sits in the free middle between open window tabs and the machine chip.
  assert.match(
    terminalOsStyles,
    /\.system-bar-notice-slot\s*\{[^}]*flex:\s*1\s+1\s+0;/,
    "desktop .system-bar-notice-slot must take the free middle space without moving tabs",
  )
  assert.match(
    terminalOsStyles,
    /\.system-bar\[data-reload-notice="true"\]\s*>\s*\.system-window-area:not\(\.collapsed\)\s*\{[^}]*flex:\s*0\s+1\s+auto;/,
    "desktop .system-window-area must keep tabs at their natural width when notice is shown",
  )
  // Long machine names truncate first with ellipsis; notice never wraps.
  assert.match(
    terminalOsStyles,
    /\.reload-notice\s*\{[^}]*flex-wrap:\s*nowrap;/,
    ".reload-notice must stay on a single row",
  )
  assert.match(
    terminalOsStyles,
    /\.reload-notice-name\s*\{[^}]*flex:\s*0\s+100\s+auto;[^}]*text-overflow:\s*ellipsis;/,
    "long machine names in .reload-notice must shorten first with ellipsis",
  )
  // Row 3358: on phone, .reload-notice must NOT hide .phone-bar or .phone-controls items (machine name, account picture, title).
  assert.doesNotMatch(
    phoneShellStyles,
    /\.phone-bar\[data-reload-notice="true"\]\s*>\s*:not\(\.reload-notice\)/,
    "phone .phone-bar must never hide machine name or account picture for reload-notice",
  )
  assert.doesNotMatch(
    phoneShellStyles,
    /\.phone-controls\[data-reload-notice="true"\]\s*>\s*\.phone-window-title/,
    "phone .phone-controls must never hide window title or machine name for reload-notice",
  )
  // No :has() on .phone-controls (Row 1394).
  assert.doesNotMatch(phoneShellStyles, /\.phone-controls:has\(/)
  // Row 1671 invariant preserved: .toast still never claims grid-area: notice.
  assert.doesNotMatch(
    prototypeStyles + terminalOsStyles,
    /\.toast[^{]*\{[^}]*grid-area:\s*notice/,
    ".toast must still never claim grid-area: notice (Row 1671)",
  )
})

test("row 3358: phone update strip sits below phone-bar and phone-controls without covering machine name, picture, or content, with >=44px pressable buttons", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })

  // 1. Phone Desk (390x844): "4 machines need an update" sits below .phone-bar; Desk 1, machine name, avatar picture, and desk icons stay visible and pressable.
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
    <style>${noticeCss} body { margin: 0; } .terminal-os, .terminal-os .shell { width: 390px; height: 844px; display: grid; }</style>
    <div class="terminal-os" data-compact="true">
      <div class="shell variant-a" data-phone-reload-notice="true">
        <header class="phone-bar" data-test-bar style="position:absolute;top:0;left:0;right:0;height:44px;display:flex;align-items:center;justify-content:space-between;padding:0 8px;">
          <button type="button" class="bar-button" data-test-desk>Desk 1</button>
          <button type="button" class="machine-chip" data-machine-chip="k1" data-test-machine>Cloud 17</button>
          <button type="button" class="top-bar-account-button" data-test-avatar>L</button>
        </header>
        <div class="reload-notice" role="status" data-reload-notice="true" data-test-notice>
          <span class="reload-notice-message">4 machines need an update</span>
          <span class="reload-notice-actions">
            <button type="button" class="window-tab-action" data-action="settings.open" data-test-update>Update</button>
            <button type="button" class="window-tab-action" aria-label="Dismiss notification" data-test-dismiss>×</button>
          </span>
        </div>
        <div class="desktop">
          <div class="desktop-home" style="position:absolute;left:0;right:0;">
            <button type="button" data-test-tile style="width:80px;height:80px;">Rooms</button>
          </div>
        </div>
        <div class="prompt-bar" style="height:54px;">Prompt</div>
      </div>
    </div>`)
  const desk = await page.evaluate(() => {
    const get = (sel: string) => document.querySelector<HTMLElement>(sel)!
    const r = (el: HTMLElement) => {
      const b = el.getBoundingClientRect()
      return { top: b.top, bottom: b.bottom, left: b.left, right: b.right, width: b.width, height: b.height }
    }
    const hit = (el: HTMLElement) => {
      const b = el.getBoundingClientRect()
      const at = document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2)
      return at === el || el.contains(at)
    }
    const bar = get("[data-test-bar]")
    const machine = get("[data-test-machine]")
    const avatar = get("[data-test-avatar]")
    const notice = get("[data-test-notice]")
    const update = get("[data-test-update]")
    const dismiss = get("[data-test-dismiss]")
    const tile = get("[data-test-tile]")
    return {
      bar: r(bar), machine: r(machine), avatar: r(avatar), notice: r(notice), update: r(update), dismiss: r(dismiss), tile: r(tile),
      machineVis: getComputedStyle(machine).visibility,
      avatarVis: getComputedStyle(avatar).visibility,
      machineHit: hit(machine), avatarHit: hit(avatar), updateHit: hit(update), dismissHit: hit(dismiss), tileHit: hit(tile),
    }
  })
  assert.equal(desk.machineVis, "visible", "phone Desk machine chip must stay visible")
  assert.equal(desk.avatarVis, "visible", "phone Desk account avatar must stay visible")
  assert.ok(desk.bar.bottom <= desk.notice.top, `update strip (${desk.notice.top}) must sit below phone-bar (${desk.bar.bottom})`)
  assert.ok(desk.notice.bottom <= desk.tile.top, `desk icons (${desk.tile.top}) must sit below update strip (${desk.notice.bottom})`)
  assert.ok(desk.update.height >= 44 && desk.update.width >= 44, `Update button must be >= 44x44 (got ${desk.update.width}x${desk.update.height})`)
  assert.ok(desk.dismiss.height >= 44 && desk.dismiss.width >= 44, `Dismiss X button must be >= 44x44 (got ${desk.dismiss.width}x${desk.dismiss.height})`)
  assert.equal(desk.machineHit, true, "machine name must stay pressable")
  assert.equal(desk.avatarHit, true, "account picture must stay pressable")
  assert.equal(desk.updateHit, true, "Update button must be pressable")
  assert.equal(desk.dismissHit, true, "Dismiss X button must be pressable")
  assert.equal(desk.tileHit, true, "first desk tile must be pressable")

  // 2. Phone Open Window (390x844): "4 machines need an update" sits below .phone-controls; window title, machine name, and window body stay visible and pressable.
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
    <style>${noticeCss} body { margin: 0; } .terminal-os, .terminal-os .shell { width: 390px; height: 844px; display: grid; }</style>
    <div class="terminal-os" data-compact="true">
      <div class="shell variant-a" data-phone-window="true" data-phone-reload-notice="true">
        <div class="phone-controls" data-test-controls>
          <button type="button" class="bar-button phone-menu-trigger">☰</button>
          <button type="button" class="phone-window-title" data-test-title><strong>chariox-6</strong></button>
          <div class="phone-status-group">
            <button type="button" class="machine-chip" data-machine-chip="k1" data-test-machine>box-node</button>
            <button type="button" class="bar-button phone-more-trigger">⋮</button>
          </div>
        </div>
        <div class="reload-notice" role="status" data-reload-notice="true" data-test-notice>
          <span class="reload-notice-message">4 machines need an update</span>
          <span class="reload-notice-actions">
            <button type="button" class="window-tab-action" aria-label="Dismiss notification" data-test-dismiss>×</button>
          </span>
        </div>
        <div class="desktop">
          <div class="window-layer">
            <div class="window-frame" style="position:absolute;inset:0;display:flex;flex-direction:column;">
              <div class="window-body" style="flex:1 1 auto;">
                <div data-test-body-top style="height:40px;">agent-1 header</div>
              </div>
            </div>
          </div>
        </div>
        <div class="prompt-bar" style="height:54px;">Prompt</div>
      </div>
    </div>`)
  const win = await page.evaluate(() => {
    const get = (sel: string) => document.querySelector<HTMLElement>(sel)!
    const r = (el: HTMLElement) => {
      const b = el.getBoundingClientRect()
      return { top: b.top, bottom: b.bottom, width: b.width, height: b.height }
    }
    const hit = (el: HTMLElement) => {
      const b = el.getBoundingClientRect()
      const at = document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2)
      return at === el || el.contains(at)
    }
    const controls = get("[data-test-controls]")
    const title = get("[data-test-title]")
    const machine = get("[data-test-machine]")
    const notice = get("[data-test-notice]")
    const dismiss = get("[data-test-dismiss]")
    const bodyTop = get("[data-test-body-top]")
    return {
      controls: r(controls), title: r(title), machine: r(machine), notice: r(notice), dismiss: r(dismiss), bodyTop: r(bodyTop),
      titleHit: hit(title), machineHit: hit(machine), dismissHit: hit(dismiss), bodyHit: hit(bodyTop),
    }
  })
  assert.ok(win.controls.bottom <= win.notice.top, `open-window update strip (${win.notice.top}) must sit below phone-controls (${win.controls.bottom})`)
  assert.ok(win.notice.bottom <= win.bodyTop.top, `window body (${win.bodyTop.top}) must sit below update strip (${win.notice.bottom})`)
  assert.ok(win.dismiss.height >= 44 && win.dismiss.width >= 44, `open-window Dismiss X must be >= 44x44 (got ${win.dismiss.width}x${win.dismiss.height})`)
  assert.equal(win.titleHit, true, "window title must stay pressable")
  assert.equal(win.machineHit, true, "machine name in phone-controls must stay pressable")
  assert.equal(win.dismissHit, true, "Dismiss X must be pressable")
  assert.equal(win.bodyHit, true, "window body top must stay uncovered")
  await page.close()
})
