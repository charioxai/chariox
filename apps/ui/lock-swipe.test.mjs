// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1544: touches on the lock screen's notification cards, sent through the browser's own touch input, so its scrolling takes part.
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const origin = "http://127.0.0.1:4173"

const phoneTimingScript = readFileSync(join(import.meta.dirname, "../kernel/src/transport/relay_client/local_browser/phone_timing.js"), "utf8")

const lockScreen = `
import { createElement } from "react"
import { createRoot } from "react-dom/client"
import { DataProvider } from "@chariox/ui-shell/terminal-os/data/data-context"
import DeviceLockScreen from "@chariox/ui-shell/terminal-os/lock-screen"
import { notePhoneKernelConnected, resetPhoneSwipeTelemetryStateForTest } from "@chariox/ui-shell/terminal-os/phone-swipe-telemetry"
const none = { state: "missing" }, holders = []
const store = { view: () => none, holders: () => holders, subscribe: () => () => {}, put: () => {} }
export const sent = []
let refuses = false, held = null, root = null
export const refuse = () => { refuses = true }
export const hold = () => { let free; held = new Promise(done => { free = done }); return () => { free(); held = null } }
const navigator = { watchKernelResource: () => () => {}, requestKernel: async (kernel, request) => { sent.push([kernel, request]); await held; if (refuses) throw new Error("away"); return { Device: { result: { op: "lock", lock: { locked: false, chariox_locked: false, shell_locked: false, screen_blanked: false, pin_configured: false, failed_attempts: 0, enforced_for_client: true } } } } } }
export function show(cardCount, sound, extra = {}) {
  if (extra.resetTelemetry) resetPhoneSwipeTelemetryStateForTest()
  if (extra.connected !== undefined) notePhoneKernelConnected(Boolean(extra.connected))
  const cards = Array.from({ length: cardCount }, (_, index) => ({ card_id: "card-" + index, kind: "message", title: "Messages", created_at_ms: 1_700_000_000_000 }))
  const initialState = { pin_configured: extra.pinConfigured ?? true, locked: true, chariox_locked: true, shell_locked: false, screen_blanked: Boolean(extra.screenBlanked), failed_attempts: 0, enforced_for_client: true, cards, ...(sound ? { sound } : {}) }
  root ??= createRoot(document.querySelector(".shell"))
  root.render(createElement(DataProvider, { store }, createElement(DeviceLockScreen, { navigator, kernelId: "phone", machineName: "Phone", initialState, callActive: Boolean(extra.callActive), idleBlankMs: extra.idleBlankMs ?? 600_000 })))
}
`

async function openLockScreen(t, cardCount, sound, extra = {}) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await (await browser.newContext({ viewport: { width: 412, height: 800 }, isMobile: true, hasTouch: true })).newPage()
  const postedTimings = []
  await page.route("**/*", route => {
    const req = route.request()
    if (req.method() === "POST" && new URL(req.url()).pathname === "/local-ui/v1/phone-timing") {
      postedTimings.push(JSON.parse(req.postData() || "null"))
      return route.fulfill({ status: 200, contentType: "text/plain", body: "ok" })
    }
    const timingTag = extra.phoneTiming ? `<script type="module">${phoneTimingScript}</script>` : ""
    return route.fulfill({ contentType: "text/html", body: `<!doctype html><meta name="viewport" content="width=device-width"><style>:root { --px: 1px; --density-gap: 8px }</style><div class="terminal-os"><div class="shell"></div></div>${timingTag}` })
  })
  await page.goto(origin)
  const bundle = await build({ stdin: { contents: lockScreen, resolveDir: join(import.meta.dirname, "../../packages/ui-shell") }, bundle: true, write: false, format: "iife", globalName: "lock", platform: "browser", target: "es2022", define: { "import.meta.url": JSON.stringify(origin + "/client.js"), "process.env.NODE_ENV": '"production"' } })
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(([count, sound, extra]) => globalThis.lock.show(count, sound, extra), [cardCount, sound, extra])
  await page.locator(extra.screenBlanked ? "[data-device-lock-screen]" : "[data-lock-cover]").waitFor()
  const input = await page.context().newCDPSession(page)
  const touch = (type, x, y) => input.send("Input.dispatchTouchEvent", { type, touchPoints: type === "touchEnd" || type === "touchCancel" ? [] : [{ x, y }] })
  return {
    page,
    input,
    touch,
    postedTimings,
    swipeReports: () => postedTimings.filter(item => item && item.surface === "lock"),
    stage: () => page.locator("[data-device-lock-screen]").getAttribute("data-lock-stage"),
    blanked: () => page.locator("[data-device-lock-screen]").getAttribute("data-screen-blanked"),
    scrolled: () => page.locator("[data-lock-notifications]").evaluate(list => list.scrollTop),
    /** One finger from the middle of the element, moved by the given distance. */
    async swipe(target, dx, dy) {
      const box = await target.boundingBox()
      const x = box.x + box.width / 2, y = box.y + box.height / 2
      await touch("touchStart", x, y)
      for (let step = 1; step <= 10; step++) { await touch("touchMove", x + dx * step / 10, y + dy * step / 10); await page.waitForTimeout(16) }
      await touch("touchEnd")
      await page.waitForTimeout(150)
    },
    /** One finger that drifts sideways first (triggering browser pan-x) and then swipes straight up. */
    async curvedSwipe(target, firstDx, firstDy, thenDy) {
      const box = await target.boundingBox()
      const x = box.x + box.width / 2, y = box.y + box.height / 2
      await touch("touchStart", x, y)
      for (let step = 1; step <= 5; step++) { await touch("touchMove", x + firstDx * step / 5, y + firstDy * step / 5); await page.waitForTimeout(16) }
      for (let step = 1; step <= 10; step++) { await touch("touchMove", x + firstDx, y + firstDy + thenDy * step / 10); await page.waitForTimeout(16) }
      await touch("touchEnd")
      await page.waitForTimeout(150)
    },
  }
}

test("a swipe up that starts on a notification card opens the lock screen", async t => {
  for (const cards of [1, 3]) {
    const lock = await openLockScreen(t, cards)
    if (!lock) return
    await lock.swipe(lock.page.locator(".device-lock-notif-card").first(), 0, -200)
    assert.equal(await lock.stage(), "pin", `${cards} cards`)
    assert.equal(await lock.page.getByText("Enter your PIN to open").count(), 0, "a swipe opens the phone, not the card")
  }
})

test("a list of cards longer than the screen scrolls first, and opens the lock screen from its end", async t => {
  const lock = await openLockScreen(t, 14)
  if (!lock) return
  const { page } = lock, cards = page.locator('[data-action="lock-open-notification"]')
  await page.locator('[data-action="lock-expand-notifications"]').tap()
  assert.equal(await cards.count(), 14)
  await lock.swipe(cards.nth(4), 0, -150)
  assert.equal(await lock.stage(), "cover")
  assert.ok(await lock.scrolled() > 50, `scrolled by ${await lock.scrolled()}`)
  await lock.swipe(cards.nth(6), 0, 150)
  assert.equal(await lock.stage(), "cover", "a swipe down scrolls back")
  await cards.last().scrollIntoViewIfNeeded()
  await page.locator("[data-lock-notifications]").evaluate(list => { list.scrollTop = list.scrollHeight })
  await lock.swipe(cards.last(), 0, -150)
  assert.equal(await lock.stage(), "pin")
})

test("a tap on a card opens that card, and a sideways or short swipe does nothing", async t => {
  const lock = await openLockScreen(t, 1)
  if (!lock) return
  const card = lock.page.locator('[data-action="lock-open-notification"]')
  await lock.swipe(card, -150, 0)
  await lock.swipe(card, 0, -30)
  await lock.swipe(card, 0, 150)
  assert.equal(await lock.stage(), "cover")
  await card.tap()
  assert.equal(await lock.stage(), "pin")
  assert.equal(await lock.page.getByText("Enter your PIN to open").count(), 1)
})

test("row 1764: what plays is named and paused without a PIN, above the ways to unlock", async t => {
  const silent = await openLockScreen(t, 1)
  if (!silent) return
  assert.equal(await silent.page.locator("[data-lock-sound]").count(), 0)
  const title = "A title that is far too long for the narrow screen of any phone there is"
  const lock = await openLockScreen(t, 3, { title, line: "The Tones", playing: true })
  const { page } = lock, bar = page.locator("[data-lock-sound]"), press = bar.getByRole("button", { name: "Pause", exact: true })
  assert.match(await bar.innerText(), /The Tones/)
  const box = await bar.boundingBox(), button = await press.boundingBox()
  assert.ok(box.x >= 0 && box.x + box.width <= 412 && button.x + button.width <= box.x + box.width, JSON.stringify({ box, button }))
  assert.ok(button.width >= 44 && button.height >= 44, JSON.stringify(button))
  const [cards, talk] = [await page.locator("[data-lock-notif-stack]").boundingBox(), await page.locator('[data-action="lock-screen-talk"]').boundingBox()]
  assert.equal(Math.round(box.y - cards.y - cards.height), 9, "as far from the notifications as they are from each other")
  assert.ok(box.y + box.height <= talk.y, "and above Talk")
  await press.tap()
  assert.deepEqual(await page.evaluate(() => globalThis.lock.sent), [["phone", { Device: { command: { op: "lock", action: "pause_sound" } } }]])
  assert.equal(await lock.stage(), "cover", "no PIN asked")
  await page.evaluate(() => globalThis.lock.refuse())
  await press.tap()
  await bar.getByText("Not paused: no answer").waitFor()
  await lock.swipe(bar, 0, -200)
  assert.equal(await lock.stage(), "pin", "a swipe that starts on it unlocks")
})

test("row 1764: a paused sound goes on with Play", async t => {
  const lock = await openLockScreen(t, 0, { title: "One", playing: false })
  if (!lock) return
  await lock.page.getByRole("button", { name: "Play", exact: true }).tap()
  assert.deepEqual(await lock.page.evaluate(() => globalThis.lock.sent), [["phone", { Device: { command: { op: "lock", action: "resume_sound" } } }]])
})

test("row 1764: only a refused press says so, and only while the same is shown", async t => {
  const one = { title: "One", line: "The Tones", playing: true }
  const lock = await openLockScreen(t, 0, one)
  if (!lock) return
  const { page } = lock, bar = page.locator("[data-lock-sound]"), refused = bar.getByText(/^Not (paused|started): no answer$/)
  await page.evaluate(() => { globalThis.free = globalThis.lock.hold() })
  await bar.getByRole("button", { name: "Pause", exact: true }).tap()
  await page.evaluate(sound => globalThis.lock.show(0, sound), { ...one, playing: false })
  await bar.getByRole("button", { name: "Play", exact: true }).tap()
  await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))))
  assert.equal(await refused.count(), 0, "the first press is only on its way")
  await page.evaluate(() => { globalThis.free(); globalThis.lock.refuse() })
  await page.waitForTimeout(50)
  await bar.getByRole("button", { name: "Play", exact: true }).tap()
  await refused.waitFor()
  await page.evaluate(sound => globalThis.lock.show(0, sound), { ...one, title: "Two" })
  await bar.getByText("The Tones").waitFor()
  assert.equal(await refused.count(), 0, "the next song has its artist again")
  await page.evaluate(sound => globalThis.lock.show(0, sound), { ...one, playing: false })
  await bar.getByRole("button", { name: "Play", exact: true }).waitFor()
  assert.equal(await refused.count(), 0, "and what was refused once is not refused when it comes back")
})

test("the lock screen leaves the phone's status bar readable", async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return }
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await (await browser.newContext({ viewport: { width: 412, height: 800 }, isMobile: true, hasTouch: true })).newPage()
  const styles = await build({ stdin: { contents: `
export { lockScreenStyles } from "@chariox/ui-shell/terminal-os/lock-screen-styles"
export { phoneShellStyles } from "@chariox/ui-shell/terminal-os/phone-shell-styles"`, resolveDir: join(import.meta.dirname, "../../packages/ui-shell") }, bundle: true, write: false, format: "iife", globalName: "styles", platform: "browser", target: "es2022" })
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width">
    <style>:root { --px: 1px; --density-gap: 8px; --z-toast: 10; --phone-status-height: 32px; --ink: #111; --paper: #fff; --panel: #fff; --chrome: #fff } body { margin: 0 }</style>
    <div class="terminal-os" data-look="opal-light" data-phone-status-bar="true"><div class="phone-status-bar" data-locked="true" style="height: 32px"><span>Restart phone</span></div><div class="device-lock-screen" hidden></div></div>`)
  await page.addScriptTag({ content: styles.outputFiles[0].text })
  await page.evaluate(() => { for (const css of Object.values(globalThis.styles)) document.head.append(Object.assign(document.createElement("style"), { textContent: css })) })
  const bar = () => page.screenshot({ clip: { x: 0, y: 0, width: 412, height: 32 } })
  const lock = page.locator(".device-lock-screen")
  await lock.evaluate(element => { element.style.display = "none" })
  const alone = await bar()
  for (const stage of ["cover", "pin", "emergency"]) {
    await lock.evaluate((element, stage) => { element.hidden = false; element.style.display = ""; element.dataset.lockStage = stage }, stage)
    assert.ok(alone.equals(await bar()), `nothing of the ${stage} page lies over the status bar`)
    assert.equal(await lock.evaluate(element => element.getBoundingClientRect().bottom), 800, `the ${stage} page ends with the screen`)
  }
})

test("row 2380: all seven real-phone upward swipe shapes open, including those starting sideways", async t => {
  const sound = { title: "One", line: "The Tones", playing: true }
  const shapes = [
    ["straight up", async (lock, target) => lock.swipe(target, 0, -240)],
    ["slight arc (40 px out and back)", async (lock, target) => {
      const box = await target.boundingBox()
      const x0 = box.x + box.width / 2, y0 = box.y + box.height / 2
      const input = await lock.page.context().newCDPSession(lock.page)
      await input.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: x0, y: y0 }] })
      for (let step = 1; step <= 12; step++) {
        const frac = step / 12
        await input.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: x0 + 40 * Math.sin(Math.PI * frac), y: y0 - 240 * frac }] })
        await lock.page.waitForTimeout(16)
      }
      await input.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] })
      await lock.page.waitForTimeout(150)
    }],
    ["6 px across, then up", async (lock, target) => lock.curvedSwipe(target, 6, 0, -240)],
    ["12 px across, then up", async (lock, target) => lock.curvedSwipe(target, 12, 0, -240)],
    ["slanted 30 deg off straight up", async (lock, target) => lock.swipe(target, 138, -240)],
    ["slanted 50 deg off at first, then up", async (lock, target) => lock.curvedSwipe(target, 36, -30, -240)],
    ["30 px across, then up", async (lock, target) => lock.curvedSwipe(target, 30, 0, -240)],
  ]
  for (const [label, run] of shapes) {
    const lock = await openLockScreen(t, 1, sound)
    if (!lock) return
    await run(lock, lock.page.locator('[data-action="lock-swipe-unlock"]'))
    assert.equal(await lock.stage(), "pin", `${label} must open the lock screen`)
  }
  for (const [selector, firstDx] of [
    ['[data-action="lock-swipe-unlock"]', -35],
    ["[data-lock-cover]", 25],
    ["[data-lock-sound]", 20],
  ]) {
    const lock = await openLockScreen(t, 1, sound)
    if (!lock) return
    await lock.curvedSwipe(lock.page.locator(selector), firstDx, -10, -240)
    assert.equal(await lock.stage(), "pin", `${selector} with initial dx=${firstDx} must still open`)
  }
})

test("row 2380: sideways swipes, taps, short moves, active calls, and wake-from-blank do not open the lock screen", async t => {
  const sound = { title: "One", line: "The Tones", playing: true }
  const lock = await openLockScreen(t, 1, sound)
  if (!lock) return
  const { page } = lock
  for (const selector of ["[data-lock-cover]", '[data-action="lock-open-notification"]', "[data-lock-sound]"]) {
    const target = page.locator(selector)
    await lock.swipe(target, -160, 0)
    assert.equal(await lock.stage(), "cover", `horizontal swipe on ${selector}`)
    await lock.swipe(target, 160, -60)
    assert.equal(await lock.stage(), "cover", `mostly-sideways diagonal swipe on ${selector}`)
  }
  await page.locator("[data-lock-clock]").tap()
  assert.equal(await lock.stage(), "cover", "tap on clock does not open")
  await lock.swipe(page.locator("[data-lock-cover]"), 0, -30)
  assert.equal(await lock.stage(), "cover", "short upward move does not open")
  await lock.swipe(page.locator("[data-lock-cover]"), 0, 150)
  assert.equal(await lock.stage(), "cover", "downward swipe does not open")

  const duringCall = await openLockScreen(t, 1, sound, { callActive: true })
  if (!duringCall) return
  await duringCall.swipe(duringCall.page.locator("[data-lock-cover]"), 0, -240)
  assert.equal(await duringCall.stage(), "cover", "straight upward swipe during call does not open")
  await duringCall.curvedSwipe(duringCall.page.locator('[data-action="lock-swipe-unlock"]'), 20, -10, -240)
  assert.equal(await duringCall.stage(), "cover", "curved upward swipe during call does not open")

  const blanked = await openLockScreen(t, 0, undefined, { screenBlanked: true })
  if (!blanked) return
  assert.equal(await blanked.blanked(), "true")
  await blanked.swipe(blanked.page.locator("[data-device-lock-screen]"), 0, -240)
  assert.equal(await blanked.blanked(), null, "first swipe wakes blanked lock screen")
  assert.equal(await blanked.stage(), "cover", "wake swipe does not unlock")
  await blanked.curvedSwipe(blanked.page.locator('[data-action="lock-swipe-unlock"]'), 20, -10, -240)
  assert.equal(await blanked.stage(), "pin", "second swipe after wake opens even when starting sideways")
})

test("row 2371: dev phone-timing reports lock swipe outcomes (including sideways starts and no_end) only when enabled", async t => {
  const allowedKeys = new Set(["surface", "outcome", "upward_px", "sideways_px", "duration_ms", "since_wake_ms", "since_connect_ms", "blank_source"])
  const checkShape = report => {
    for (const key of Object.keys(report)) assert.ok(allowedKeys.has(key), `unexpected key ${key}`)
    assert.equal(report.surface, "lock")
    assert.ok(Number.isInteger(report.upward_px))
    assert.ok(Number.isInteger(report.sideways_px) && report.sideways_px >= 0)
    assert.ok(Number.isInteger(report.duration_ms) && report.duration_ms >= 0)
    if (report.since_wake_ms !== null) assert.ok(Number.isInteger(report.since_wake_ms) && report.since_wake_ms >= 0)
    if (report.since_connect_ms !== null) assert.ok(Number.isInteger(report.since_connect_ms) && report.since_connect_ms >= 0)
  }

  // 1. Switch OFF: nothing listens and nothing is posted.
  await t.test("switch off posts nothing", async st => {
    const off = await openLockScreen(st, 1, undefined, { phoneTiming: false, connected: true, resetTelemetry: true })
    if (!off) return
    assert.equal(await off.page.evaluate(() => typeof globalThis.__charioxReportPhoneSwipe), "undefined")
    await off.curvedSwipe(off.page.locator('[data-action="lock-swipe-unlock"]'), 30, 0, -240)
    assert.equal(await off.stage(), "pin")
    assert.equal(off.postedTimings.length, 0, "no phone-timing POST when switch is off")
  })

  // 2. Switch ON (real phone_timing.js injected): every exit + good outcome + no_end is reported.
  await t.test("switch on reports wake, misses, no_end, and pin_stage_opened", async st => {
    const on = await openLockScreen(st, 0, undefined, { phoneTiming: true, screenBlanked: true, connected: true, resetTelemetry: true })
    if (!on) return
    assert.equal(await on.page.evaluate(() => typeof globalThis.__charioxReportPhoneSwipe), "function")

    // Wake-from-blank starting sideways reports "woke" with blank_source "kernel".
    await on.curvedSwipe(on.page.locator("[data-device-lock-screen]"), 25, 0, -240)
    assert.equal(await on.blanked(), null)
    assert.equal(on.swipeReports().at(-1)?.outcome, "woke")
    assert.equal(on.swipeReports().at(-1)?.blank_source, "kernel")
    assert.ok(on.swipeReports().at(-1).upward_px >= 200)

    // Short upward move and sideways swipe.
    await on.swipe(on.page.locator("[data-lock-cover]"), 0, -20)
    assert.equal(on.swipeReports().at(-1)?.outcome, "short")
    await on.swipe(on.page.locator("[data-lock-cover]"), -160, 0)
    assert.equal(on.swipeReports().at(-1)?.outcome, "sideways")

    // Touch cancelled mid-swipe.
    const coverBox = await on.page.locator("[data-lock-cover]").boundingBox()
    const cx = coverBox.x + coverBox.width / 2, cy = coverBox.y + coverBox.height / 2
    await on.touch("touchStart", cx, cy)
    await on.touch("touchMove", cx + 20, cy - 40)
    await on.touch("touchCancel")
    await on.page.waitForTimeout(150)
    assert.equal(on.swipeReports().at(-1)?.outcome, "cancelled")

    // Review P3: multi-touch logs multi_touch once with no trailing no_start on finger lift.
    const beforeMulti = on.swipeReports().length
    await on.input.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: cx, y: cy, id: 1 }] })
    await on.input.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: cx, y: cy, id: 1 }, { x: cx + 40, y: cy, id: 2 }] })
    await on.input.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [{ x: cx + 40, y: cy, id: 2 }] })
    await on.input.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] })
    await on.page.waitForTimeout(150)
    assert.deepEqual(on.swipeReports().slice(beforeMulti).map(r => r.outcome), ["multi_touch"])

    // Touch started with no touchEnd reports "no_end".
    await on.touch("touchStart", cx, cy)
    await on.touch("touchMove", cx + 25, cy - 120)
    await on.page.waitForTimeout(2_200)
    assert.equal(on.swipeReports().at(-1)?.outcome, "no_end")
    assert.ok(on.swipeReports().at(-1).duration_ms >= 1_900)
    await on.touch("touchCancel")
    await on.page.waitForTimeout(100)

    // Good swipe starting sideways opens PIN stage and reports "pin_stage_opened".
    await on.curvedSwipe(on.page.locator('[data-action="lock-swipe-unlock"]'), 30, 0, -240)
    assert.equal(await on.stage(), "pin")
    const opened = on.swipeReports().at(-1)
    assert.equal(opened?.outcome, "pin_stage_opened")
    assert.ok(opened.upward_px >= 200 && opened.sideways_px >= 25)
    assert.ok(opened.since_wake_ms !== null && opened.since_connect_ms !== null)
    for (const report of on.swipeReports()) checkShape(report)
  })

  // Pinless unlock: submitting while in-flight, unlocked on success, refused on failure, all starting sideways.
  await t.test("pinless unlock reports submitting, unlocked, and refused", async st => {
    const pinless = await openLockScreen(st, 0, undefined, { phoneTiming: true, pinConfigured: false, connected: true, resetTelemetry: true })
    if (!pinless) return
    await pinless.page.evaluate(() => { globalThis.freeUnlock = globalThis.lock.hold() })
    await pinless.curvedSwipe(pinless.page.locator('[data-action="lock-swipe-unlock"]'), 25, 0, -240)
    await pinless.curvedSwipe(pinless.page.locator('[data-action="lock-swipe-unlock"]'), 25, 0, -240)
    assert.equal(pinless.swipeReports().at(-1)?.outcome, "submitting")
    await pinless.page.evaluate(() => { globalThis.freeUnlock() })
    await pinless.page.waitForTimeout(150)
    assert.equal(pinless.swipeReports().at(-1)?.outcome, "unlocked")

    await pinless.page.evaluate(() => { globalThis.lock.refuse() })
    await pinless.curvedSwipe(pinless.page.locator('[data-action="lock-swipe-unlock"]'), 25, 0, -240)
    await pinless.page.waitForTimeout(150)
    assert.equal(pinless.swipeReports().at(-1)?.outcome, "refused")
    for (const report of pinless.swipeReports()) checkShape(report)
  })

  // Active call reports "holding_screen".
  await t.test("active call reports holding_screen", async st => {
    const duringCall = await openLockScreen(st, 0, undefined, { phoneTiming: true, callActive: true, connected: true, resetTelemetry: true })
    if (!duringCall) return
    await duringCall.curvedSwipe(duringCall.page.locator('[data-action="lock-swipe-unlock"]'), 25, 0, -240)
    assert.equal(duringCall.swipeReports().at(-1)?.outcome, "holding_screen")
    for (const report of duringCall.swipeReports()) checkShape(report)
  })
})
