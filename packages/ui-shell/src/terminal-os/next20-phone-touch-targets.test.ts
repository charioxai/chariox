// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { stylesheet } from "../styles.js"
import { materialStyles } from "./material-styles.js"
import { notificationCenterStyles } from "./notification-center/notification-center-styles.js"
import { overviewStyles } from "./overview-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { phoneProgramStyles } from "./programs/phone/phone-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { settingsAccountsStyles } from "./settings-accounts-styles.js"
import { settingsWindowStyles } from "./settings-window-styles.js"
import { deviceSettingsChunk } from "./settings-window.js"
import { terminalOsStyles } from "./styles.js"

const chromePath = [process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path))

const phoneCss = [
  stylesheet,
  prototypeStyles,
  terminalOsStyles,
  materialStyles,
  overviewStyles,
  settingsWindowStyles,
  settingsAccountsStyles,
  notificationCenterStyles,
  phoneProgramStyles,
  phoneShellStyles,
  phoneWorkSheetStyles,
].join("\n")

test("phone touch targets, trailing-action row padding, and multi-line Phone dock clearance hold in real Chromium at 390px and 360px", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  for (const width of [390, 360]) {
    const height = 844
    const page = await browser.newPage({ viewport: { width, height } })
    await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
      <style>${phoneCss} body { margin: 0; }</style>
      <div class="terminal-os" data-compact="true">
        <div class="shell" style="position:relative;width:${width}px;height:${height}px;--phone-prompt-reserve:120px;--prompt-h:54px;">
          <section id="voice-active-case" style="width:${width}px;padding:8px;box-sizing:border-box;">
            <div class="nav-row-action" data-test-voice-row>
              <div class="inner-list-row nav-row nav-row-compact voice-calls-active-row">
                <span class="settings-kernel-name">+1 555 010 9988</span>
                <small data-test-voice-status style="color:var(--muted);white-space:nowrap;">inbound · active</small>
              </div>
              <button type="button" class="nav-row-trailing-action" data-test-voice-hangup style="opacity:1;pointer-events:auto;" aria-label="Hang up">X</button>
            </div>
          </section>

          <section id="room-hidden-case" style="width:${width}px;padding:8px;box-sizing:border-box;">
            <div class="nav-row-action room-hidden-row" data-test-hidden-row>
              <div class="nav-row nav-row-primary">
                <span data-test-hidden-name>Very long hidden assistant name that would otherwise run under the eye icon</span>
              </div>
              <button type="button" class="nav-row-trailing-action" data-test-hidden-unhide aria-label="Unhide">O</button>
            </div>
          </section>

          <section id="accounts-case" style="width:${width}px;padding:8px;box-sizing:border-box;">
            <div class="nav-row-action settings-account">
              <div class="inner-list-row status-row settings-account-body">
                <div class="settings-account-text" data-test-account-text><strong>Long account label for staging workspace profile</strong><small>Connected</small></div>
              </div>
              <button type="button" class="nav-row-trailing-action" data-test-account-menu aria-label="Account options">...</button>
            </div>
          </section>

          <section class="agents-panel" data-phone-start-panel style="width:${width}px;">
            <button type="button" data-start-back>Back</button>
            <div class="agents-search"><input type="search" value="" aria-label="Search" /></div>
            <button type="button" class="agents-filter">All</button>
            <button type="button" class="agents-new-room">New Room</button>
            <button type="button" class="assistants-machine-chip">Machine</button>
          </section>

          <section class="apps-launcher-sheet" data-phone-sheet style="position:static !important;height:auto !important;width:${width}px !important;">
            <div class="command-search"><input type="search" aria-label="Search apps" /></div>
          </section>

          <section class="new-room-popup" data-phone-sheet style="position:static !important;height:auto !important;width:${width}px !important;">
            <div class="room-setup-row"><span>Machine</span></div>
            <button type="button" class="new-room-retry">Retry</button>
            <button type="button" class="create-room-button">Create Room</button>
          </section>

          <section class="overview-grid">
            <button type="button" class="desk-delete-button" aria-label="Delete desk">X</button>
          </section>

          <section class="center-view">
            <div class="center-card-grid">
              <div class="center-card">
                <button type="button" class="center-card-title">Approval request</button>
                <button type="button" class="work-icon-action work-choice">Approve</button>
                <button type="button" class="button-danger">Refuse</button>
                <div class="center-card-reply"><input type="text" aria-label="Reply" /></div>
              </div>
            </div>
          </section>

          <section class="phone-window" style="position:fixed;inset:0;width:${width}px;height:${height}px;pointer-events:none;background:transparent;">
            <div class="phone-body" data-test-phone-body></div>
            <nav class="phone-bottom-dock" data-test-phone-dock>
              <div class="phone-bottom-pill"><button type="button" class="phone-pill-tab">Calls</button></div>
            </nav>
          </section>
        </div>
      </div>`)

    const m = await page.evaluate(() => {
      const box = (sel: string) => {
        const el = document.querySelector<HTMLElement>(sel)!
        const r = el.getBoundingClientRect()
        return { left: r.left, right: r.right, top: r.top, bottom: r.bottom, width: r.width, height: r.height }
      }
      return {
        voiceStatus: box("[data-test-voice-status]"),
        voiceHangup: box("[data-test-voice-hangup]"),
        hiddenName: box("[data-test-hidden-name]"),
        hiddenUnhide: box("[data-test-hidden-unhide]"),
        accountText: box("[data-test-account-text]"),
        accountMenu: box("[data-test-account-menu]"),
        startBack: box("[data-start-back]"),
        startSearch: box(".agents-panel[data-phone-start-panel] .agents-search input"),
        startFilter: box(".agents-filter"),
        startNewRoom: box(".agents-new-room"),
        startMachine: box(".assistants-machine-chip"),
        appsSearch: box(".apps-launcher-sheet .command-search input"),
        newRoomRow: box(".new-room-popup .room-setup-row"),
        newRoomRetry: box(".new-room-popup .new-room-retry"),
        newRoomCreate: box(".new-room-popup .create-room-button"),
        deskDelete: box(".desk-delete-button"),
        notifTitle: box(".center-card-title"),
        notifApprove: box(".work-icon-action.work-choice"),
        notifRefuse: box(".center-card .button-danger"),
        notifReply: box(".center-card-reply input"),
        phoneDock: box("[data-test-phone-dock]"),
        phoneBodyPadBottom: parseFloat(getComputedStyle(document.querySelector("[data-test-phone-body]")!).paddingBottom),
      }
    })

    // 1. Trailing-action rows: 44 px touch target AND zero overlap with row content.
    assert.ok(m.voiceHangup.width >= 44 && m.voiceHangup.height >= 44, `Voice Hang up is >=44px at ${width}px (got ${m.voiceHangup.width}x${m.voiceHangup.height})`)
    assert.ok(m.voiceStatus.right <= m.voiceHangup.left, `Voice 'inbound · active' (${m.voiceStatus.right}) must not overlap Hang up (${m.voiceHangup.left}) at ${width}px`)

    assert.ok(m.hiddenUnhide.width >= 44 && m.hiddenUnhide.height >= 44, `Room Hidden unhide is >=44px at ${width}px`)
    assert.ok(m.hiddenName.right <= m.hiddenUnhide.left, `Room Hidden long agent name (${m.hiddenName.right}) must not overlap Unhide (${m.hiddenUnhide.left}) at ${width}px`)

    assert.ok(m.accountMenu.width >= 44 && m.accountMenu.height >= 44, `Settings Account menu is >=44px at ${width}px`)
    assert.ok(m.accountText.right <= m.accountMenu.left, `Settings Account text (${m.accountText.right}) must not overlap options button (${m.accountMenu.left}) at ${width}px`)

    // 2. All phone touch targets >= 44 px.
    for (const [label, rect] of [
      ["Start Back", m.startBack],
      ["Start Search", m.startSearch],
      ["Start Filter", m.startFilter],
      ["Start New Room", m.startNewRoom],
      ["Start Machine chip", m.startMachine],
      ["Apps Search", m.appsSearch],
      ["New Room row", m.newRoomRow],
      ["New Room Retry", m.newRoomRetry],
      ["New Room Create", m.newRoomCreate],
      ["Desk delete", m.deskDelete],
      ["Notification card title", m.notifTitle],
      ["Notification Approve", m.notifApprove],
      ["Notification Refuse", m.notifRefuse],
      ["Notification reply input", m.notifReply],
    ] as const) {
      assert.ok(rect.height >= 44, `${label} height >= 44px at ${width}px (got ${rect.height})`)
    }

    // 3. Phone bottom dock lifts clearly above a 120 px multi-line Prompt bar.
    assert.ok(m.phoneDock.bottom <= height - 120 - 8, `Phone dock bottom (${m.phoneDock.bottom}) must stay above 120px prompt bar (<= ${height - 128}) at ${width}px`)
    assert.ok(m.phoneBodyPadBottom >= 120 + 100, `Phone body bottom padding (${m.phoneBodyPadBottom}) reserves room for 120px prompt + dock at ${width}px`)

    await page.close()
  }
})

test("Settings device-settings chunk caches at module level so About/Wi-Fi/Mobile/Location render without a blank frame on entry or reopen", async () => {
  await deviceSettingsChunk.load()
  const loaded = deviceSettingsChunk.state()
  assert.equal(typeof loaded, "object", "deviceSettingsChunk must stay synchronously available as a module once preloaded")
  assert.ok(loaded && typeof loaded === "object" && "DeviceSettingsPage" in loaded, "cached deviceSettingsChunk must expose DeviceSettingsPage")
})
