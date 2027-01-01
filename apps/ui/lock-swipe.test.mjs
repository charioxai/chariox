// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1544: touches on the lock screen's notification cards, sent through the browser's own touch input, so its scrolling takes part.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"
import { atLeastPx, atMostPx, roundTenthPx } from "./measure-px.mjs"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const origin = "http://127.0.0.1:4173"

const lockScreen = `
import { createElement } from "react"
import { createRoot } from "react-dom/client"
import { DataProvider } from "@chariox/ui-shell/terminal-os/data/data-context"
import DeviceLockScreen from "@chariox/ui-shell/terminal-os/lock-screen"
const none = { state: "missing" }, holders = []
const store = { view: () => none, holders: () => holders, subscribe: () => () => {} }
export const sent = []
let refuses = false, held = null, root = null
export const refuse = () => { refuses = true }
export const hold = () => { let free; held = new Promise(done => { free = done }); return () => { free(); held = null } }
const navigator = { watchKernelResource: () => () => {}, requestKernel: async (kernel, request) => { sent.push([kernel, request]); await held; if (refuses) throw new Error("away") } }
export function show(cardCount, sound, extra = {}) {
  const cards = Array.from({ length: cardCount }, (_, index) => ({ card_id: "card-" + index, kind: "message", title: "Messages", created_at_ms: 1_700_000_000_000 }))
  const initialState = { pin_configured: true, locked: true, chariox_locked: true, shell_locked: false, screen_blanked: Boolean(extra.screenBlanked), failed_attempts: 0, enforced_for_client: true, cards, ...(sound ? { sound } : {}), ...(extra.talk ? { talk: extra.talk } : {}) }
  root ??= createRoot(document.querySelector(".shell"))
  root.render(createElement(DataProvider, { store }, createElement(DeviceLockScreen, { navigator, kernelId: "phone", machineName: "Phone", initialState, callActive: Boolean(extra.callActive), idleBlankMs: extra.idleBlankMs ?? 600_000 })))
}
`

async function openLockScreen(t, cardCount, sound, extra = {}) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  let closed = false
  const close = async () => { if (!closed) { closed = true; await browser.close() } }
  t.after(close)
  const page = await (await browser.newContext({ viewport: { width: 412, height: 800 }, isMobile: true, hasTouch: true })).newPage()
  await page.route("**/*", route => route.fulfill({ contentType: "text/html", body: '<!doctype html><meta name="viewport" content="width=device-width"><style>:root { --px: 1px; --density-gap: 8px }</style><div class="terminal-os"><div class="shell"></div></div>' }))
  await page.goto(origin)
  const bundle = await build({ stdin: { contents: lockScreen, resolveDir: join(import.meta.dirname, "../../packages/ui-shell") }, bundle: true, write: false, format: "iife", globalName: "lock", platform: "browser", target: "es2022", define: { "import.meta.url": JSON.stringify(origin + "/client.js"), "process.env.NODE_ENV": '"production"' } })
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(([count, sound, extra]) => globalThis.lock.show(count, sound, extra), [cardCount, sound, extra])
  await page.locator(extra.screenBlanked ? "[data-device-lock-screen]" : "[data-lock-cover]").waitFor()
  const input = await page.context().newCDPSession(page)
  const touch = (type, x, y) => input.send("Input.dispatchTouchEvent", { type, touchPoints: type === "touchEnd" ? [] : [{ x, y }] })
  return {
    page,
    close,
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
    /** One finger that drifts sideways first and then swipes up. */
    async curvedSwipe(target, firstDx, firstDy, thenDy) {
      const box = await target.boundingBox()
      const x = box.x + box.width / 2, y = box.y + box.height / 2
      await touch("touchStart", x, y)
      for (let step = 1; step <= 4; step++) { await touch("touchMove", x + firstDx * step / 4, y + firstDy * step / 4); await page.waitForTimeout(16) }
      for (let step = 1; step <= 10; step++) { await touch("touchMove", x + firstDx, y + firstDy + thenDy * step / 10); await page.waitForTimeout(16) }
      await touch("touchEnd")
      await page.waitForTimeout(150)
    },
  }
}

test("row 3293: a swipe up starting on a notification card stays locked; bottom-edge swipe opens the lock screen", async t => {
  for (const cards of [1, 3]) {
    const lock = await openLockScreen(t, cards)
    if (!lock) return
    await lock.swipe(lock.page.locator(".device-lock-notif-card").first(), 0, -200)
    assert.equal(await lock.stage(), "cover", `${cards} cards: card-origin swipe must stay locked`)
    await lock.swipe(lock.page.locator('[data-action="lock-swipe-unlock"]'), 0, -200)
    assert.equal(await lock.stage(), "pin", `${cards} cards: bottom-edge swipe opens`)
    assert.equal(await lock.page.getByText("Enter your PIN to open").count(), 0, "a swipe opens the phone, not the card")
  }
})

test("row 3293: a list of cards longer than the screen scrolls, stays locked on card swipe, and opens from the bottom edge", async t => {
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
  assert.equal(await lock.stage(), "cover", "swipe on last card still stays locked")
  await lock.swipe(page.locator('[data-action="lock-swipe-unlock"]'), 0, -200)
  assert.equal(await lock.stage(), "pin", "bottom-edge swipe opens after scrolling")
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
  assert.ok(atLeastPx(box.x, 0) && atMostPx(box.x + box.width, 412) && atMostPx(button.x + button.width, box.x + box.width), JSON.stringify({ box, button }))
  assert.ok(atLeastPx(button.width, 44) && atLeastPx(button.height, 44), JSON.stringify(button))
  const [cards, talk] = [await page.locator("[data-lock-notif-stack]").boundingBox(), await page.locator('[data-action="lock-screen-talk"]').boundingBox()]
  assert.equal(Math.round(box.y - cards.y - cards.height), 9, "as far from the notifications as they are from each other")
  assert.ok(atMostPx(box.y + box.height, talk.y), "and above Talk")
  await press.tap()
  assert.deepEqual(await page.evaluate(() => globalThis.lock.sent), [["phone", { Device: { command: { op: "lock", action: "pause_sound" } } }]])
  assert.equal(await lock.stage(), "cover", "no PIN asked")
  await page.evaluate(() => globalThis.lock.refuse())
  await press.tap()
  await bar.getByText("Not paused: no answer").waitFor()
  await lock.swipe(bar, 0, -200)
  assert.equal(await lock.stage(), "cover", "a swipe that starts above the bottom edge on the sound bar stays locked")
  await lock.swipe(page.locator('[data-action="lock-swipe-unlock"]'), 0, -200)
  assert.equal(await lock.stage(), "pin", "bottom-edge swipe unlocks")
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
  let closed = false
  const close = async () => { if (!closed) { closed = true; await browser.close() } }
  t.after(close)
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
    assert.equal(roundTenthPx(await lock.evaluate(element => element.getBoundingClientRect().bottom)), 800, `the ${stage} page ends with the screen`)
  }
})

test("row 3293 & 2380: straight, curved, and 30-degree slanted bottom-edge upward swipes open; shallow diagonals and mid-screen swipes stay locked", async t => {
  const sound = { title: "One", line: "The Tones", playing: true }
  const openShapes = [
    ["straight up", async (lock, target) => lock.swipe(target, 0, -240)],
    ["6 px across, then up", async (lock, target) => lock.curvedSwipe(target, 6, 0, -240)],
    ["12 px across, then up", async (lock, target) => lock.curvedSwipe(target, 12, 0, -240)],
    ["30 px across, then up", async (lock, target) => lock.curvedSwipe(target, 30, 0, -240)],
    ["slanted 30 deg off straight up", async (lock, target) => lock.swipe(target, 138, -240)],
    ["slanted 50 deg off at first, then up", async (lock, target) => lock.curvedSwipe(target, 36, -30, -240)],
    ["bottom cue with initial dx=-35", async (lock, target) => lock.curvedSwipe(target, -35, -10, -240)],
  ]
  for (const [label, run] of openShapes) {
    const lock = await openLockScreen(t, 1, sound)
    if (!lock) return
    try {
      await run(lock, lock.page.locator('[data-action="lock-swipe-unlock"]'))
      assert.equal(await lock.stage(), "pin", `${label} from bottom edge must open the lock screen`)
    } finally {
      await lock.close()
    }
  }
  const stayLocked = [
    ["shallow 50 deg off vertical from bottom cue", async lock => lock.swipe(lock.page.locator('[data-action="lock-swipe-unlock"]'), 190, -160)],
    ["[data-lock-cover] mid-screen curved swipe", async lock => lock.curvedSwipe(lock.page.locator("[data-lock-cover]"), 30, -10, -240)],
    ["[data-lock-sound] curved swipe", async lock => lock.curvedSwipe(lock.page.locator("[data-lock-sound]"), 20, -10, -240)],
    ['[data-action="lock-open-notification"] curved swipe', async lock => lock.curvedSwipe(lock.page.locator('[data-action="lock-open-notification"]'), 30, -10, -240)],
  ]
  for (const [label, run] of stayLocked) {
    const lock = await openLockScreen(t, 1, sound)
    if (!lock) return
    try {
      await run(lock)
      assert.equal(await lock.stage(), "cover", `${label} must stay locked`)
    } finally {
      await lock.close()
    }
  }
})

test("row 2380 & 2371: sideways/short/call swipes stay locked, LockTalk text scrolls before unlocking, and a wake swipe never swallows the next unlock swipe", async t => {
  const sound = { title: "One", line: "The Tones", playing: true }
  const lock = await openLockScreen(t, 1, sound)
  if (!lock) return
  try {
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
  } finally {
    await lock.close()
  }

  const duringCall = await openLockScreen(t, 1, sound, { callActive: true })
  if (!duringCall) return
  try {
    await duringCall.swipe(duringCall.page.locator("[data-lock-cover]"), 0, -240)
    assert.equal(await duringCall.stage(), "cover", "straight upward swipe during call does not open")
    await duringCall.curvedSwipe(duringCall.page.locator('[data-action="lock-swipe-unlock"]'), 30, 0, -240)
    assert.equal(await duringCall.stage(), "cover", "curved upward swipe during call does not open")
  } finally {
    await duringCall.close()
  }

  // Long LockTalk answer must scroll back down before unlocking, and unlock once at the bottom.
  const longAnswer = Array.from({ length: 40 }, (_, i) => `Line ${i + 1}: detailed spoken answer text that fills the talk area.`).join("\n")
  const lockTalk = await openLockScreen(t, 0, undefined, { talk: { state: "answered", agent: "Assistant", words: "Tell me everything", answer: longAnswer } })
  if (!lockTalk) return
  try {
    const textBox = lockTalk.page.locator(".device-lock-talk-text")
    await textBox.evaluate(el => { el.scrollTop = 0 })
    const beforeScroll = await textBox.evaluate(el => ({ top: el.scrollTop, h: el.clientHeight, sh: el.scrollHeight }))
    assert.ok(beforeScroll.sh > beforeScroll.h + 40, `expected overflowing talk answer: ${JSON.stringify(beforeScroll)}`)
    await lockTalk.swipe(textBox, 0, -160)
    assert.equal(await lockTalk.stage(), "cover", "upward swipe on non-bottom LockTalk answer scrolls instead of unlocking")
    const afterScroll = await textBox.evaluate(el => el.scrollTop)
    assert.ok(afterScroll > 20, `expected LockTalk answer to scroll down, got scrollTop=${afterScroll}`)
    await textBox.evaluate(el => { el.scrollTop = el.scrollHeight })
    await lockTalk.swipe(textBox, 0, -180)
    assert.equal(await lockTalk.stage(), "cover", "upward swipe on LockTalk answer stays locked even at bottom of text")
    await lockTalk.swipe(lockTalk.page.locator('[data-action="lock-swipe-unlock"]'), 0, -200)
    assert.equal(await lockTalk.stage(), "pin", "bottom-edge swipe opens PIN from LockTalk cover")
  } finally {
    await lockTalk.close()
  }

  // Row 2371: waking a blanked lock screen with a swipe (no click event) must NOT leave wokeOnPointerRef stuck true.
  const blanked = await openLockScreen(t, 0, undefined, { screenBlanked: true })
  if (!blanked) return
  try {
    assert.equal(await blanked.blanked(), "true")
    await blanked.swipe(blanked.page.locator("[data-device-lock-screen]"), 0, -240)
    assert.equal(await blanked.blanked(), null, "first swipe wakes blanked lock screen")
    assert.equal(await blanked.stage(), "cover", "wake swipe does not unlock")
    await blanked.swipe(blanked.page.locator('[data-action="lock-swipe-unlock"]'), 0, -240)
    assert.equal(await blanked.stage(), "pin", "immediate straight unlock swipe after wake swipe opens")
  } finally {
    await blanked.close()
  }

  const blanked2 = await openLockScreen(t, 0, undefined, { screenBlanked: true })
  if (!blanked2) return
  try {
    await blanked2.swipe(blanked2.page.locator("[data-device-lock-screen]"), 0, -240)
    assert.equal(await blanked2.stage(), "cover")
    await blanked2.curvedSwipe(blanked2.page.locator('[data-action="lock-swipe-unlock"]'), 30, 0, -240)
    assert.equal(await blanked2.stage(), "pin", "immediate curved unlock swipe after wake swipe opens")
  } finally {
    await blanked2.close()
  }
})
