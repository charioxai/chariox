// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Whatever a press starts, the pressed control itself looks pressed within 100 ms, in both themes, with no answer from anywhere.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"
import { terminalOsStyles } from "@chariox/ui-shell/terminal-os/styles"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const controls = {
  "a plain button": "<button>Open</button>",
  "a main button": '<button class="button-inverted">Open</button>',
  "a quiet button": '<button class="button-ghost">Open</button>',
  "an icon button": '<button class="pane-action" aria-label="Open"><svg width="14" height="14"><path d="M2 2h10v10z"/></svg></button>',
  "a link": '<a href="#there">Open</a>',
  "a menu row": '<div role="menu"><div role="menuitem" tabindex="0">Open</div></div>',
  "a choice": '<div role="menu"><button role="menuitemradio" aria-checked="false">Open</button></div>',
  "a list row": '<div role="listbox"><div role="option" class="files-row" tabindex="0">Open</div></div>',
  "a table row": '<div role="table"><div role="row" tabindex="0">Open</div></div>',
  "a tab": '<div role="tablist"><button role="tab" class="window-tab-main" aria-selected="false">Open</button></div>',
  "the selected tab": '<div role="tablist"><button role="tab" class="view-tab active" aria-selected="true">Open</button></div>',
  "a switch": '<button role="switch" aria-checked="false">Open</button>',
  "a disclosure": "<details><summary>Open</summary></details>",
}

for (const theme of ["light", "dark"]) test(`every kind of control looks pressed within 100 ms, ${theme}`, { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 600, height: 200 } })
  const press = async (html, target) => {
    await page.setContent(`<!doctype html><html data-theme="${theme}"><style>${terminalOsStyles}</style><div class="terminal-os"><div style="position:fixed;left:40px;top:40px;width:240px">${html}</div></div></html>`)
    const box = await page.locator(target).boundingBox()
    const clip = { x: 20, y: 20, width: 300, height: 120 }
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2)
    await page.waitForTimeout(250)
    const before = await page.screenshot({ clip })
    await page.mouse.down()
    await page.waitForTimeout(80)
    const during = await page.screenshot({ clip })
    const size = await page.locator(target).boundingBox()
    await page.mouse.up()
    return { answered: !before.equals(during), moved: JSON.stringify(size) !== JSON.stringify(box) }
  }
  const failed = []
  for (const [name, html] of Object.entries(controls)) {
    const { answered, moved } = await press(html, 'text=Open >> nth=0'.replace("text=Open", name === "an icon button" ? "button" : "text=Open"))
    if (!answered) failed.push(`${name} shows nothing`)
    if (moved) failed.push(`${name} changes its size or place`)
  }
  assert.deepEqual(failed, [])
  assert.equal((await press("<button disabled>Open</button>", "button")).answered, false, "a control that is off shows no press")
})

const touched = {
  "a button": "<button>Open</button>",
  "a text field": '<input class="ui-input" aria-label="Name" value="Open">',
  "a long text field": '<textarea class="ui-textarea" aria-label="Note">Open</textarea>',
  "a select": '<select class="ui-select" aria-label="Provider"><option>Open</option></select>',
  "a select that draws its own arrow": '<div class="vault-design"><select class="ui-select" aria-label="Kind"><option>Open</option></select></div>',
  "a text field in a settings table": '<div class="workflow-settings"><input class="ui-input ui-input-compact" aria-label="Name" value="Open"></div>',
}

for (const theme of ["light", "dark"]) for (const [name, html] of Object.entries(touched)) test(`a finger's press on ${name} shows within 100 ms, a quick tap too, and a finger that scrolls shows none, ${theme}`, { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await (await browser.newContext({ viewport: { width: 390, height: 300 }, isMobile: true, hasTouch: true })).newPage()
  await page.setContent(`<!doctype html><html data-theme="${theme}"><meta name="viewport" content="width=device-width"><style>${terminalOsStyles}</style><div class="terminal-os"><div style="position:fixed;left:40px;top:40px;width:200px">${html}</div></div></html>`)
  const bundle = await build({ entryPoints: [join(import.meta.dirname, "../../packages/ui-shell/src/terminal-os/press-feedback.ts")], bundle: true, write: false, format: "iife", globalName: "presses" })
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  const control = page.locator("button, input, textarea, select")
  const box = await control.boundingBox()
  const at = { x: box.x + 30, y: box.y + box.height / 2 }
  // Drive frames and timers on a virtual 60 Hz clock anchored to each touch's own PointerEvent.timeStamp,
  // so host CPU load never shifts the measured ms while real product delays (> 100 ms) still fail.
  await page.evaluate(() => {
    const control = document.querySelector("button, input, textarea, select")
    const shade = () => { const { backgroundImage, boxShadow } = getComputedStyle(control); return `${backgroundImage} ${boxShadow}` }
    const rest = shade()
    const frameStep = 16
    let now = 0, landed = 0, nextFrameAt = frameStep, last = rest, nextId = 1, touching = false
    const frames = new Map()
    const timers = new Map()
    globalThis.seen = []
    const observe = () => {
      const current = shade()
      if (current !== last) {
        globalThis.seen.push({ shaded: current !== rest, ms: now - landed })
        last = current
      }
    }
    const realSetTimeout = window.setTimeout.bind(window)
    window.requestAnimationFrame = cb => { const id = nextId++; frames.set(id, cb); return id }
    window.cancelAnimationFrame = id => { frames.delete(id) }
    window.setTimeout = (cb, ms = 0) => {
      const delay = Math.max(0, Number(ms) || 0)
      // Mobile browsers defer timers for ~100 ms after a touch, which is why press-feedback.ts counts in frames.
      const effective = touching ? Math.max(delay, 100) : delay
      const id = nextId++
      timers.set(id, { at: now + effective, cb })
      return id
    }
    window.clearTimeout = id => { timers.delete(id) }
    globalThis.waitUntilInactive = () => new Promise(done => {
      const deadline = performance.now() + 2000
      const poll = () => {
        if (shade() !== rest && performance.now() < deadline) realSetTimeout(poll, 10)
        else done()
      }
      poll()
    })
    addEventListener("pointerdown", event => {
      landed = event.timeStamp
      now = landed
      nextFrameAt = landed + frameStep
      touching = true
      globalThis.seen = []
    }, true)
    addEventListener("pointerup", () => { touching = false }, true)
    addEventListener("pointercancel", () => { touching = false }, true)
    globalThis.advance = ms => {
      const end = now + ms
      for (;;) {
        let nextTimer = null
        for (const [id, entry] of timers) {
          if (entry.at <= end && (!nextTimer || entry.at < nextTimer.entry.at)) nextTimer = { id, entry }
        }
        const timerAt = nextTimer ? nextTimer.entry.at : Infinity
        const frameAt = nextFrameAt <= end ? nextFrameAt : Infinity
        const stepAt = Math.min(timerAt, frameAt)
        if (!Number.isFinite(stepAt)) { now = end; break }
        now = stepAt
        if (timerAt <= frameAt) {
          timers.delete(nextTimer.id)
          nextTimer.entry.cb()
        } else {
          nextFrameAt += frameStep
          const batch = [...frames.values()]
          frames.clear()
          for (const cb of batch) cb(now)
          observe()
        }
      }
    }
    globalThis.presses.bindPressFeedback(document)
  })
  const advance = ms => page.evaluate(step => globalThis.advance(step), ms)
  const waitUntilInactive = () => page.evaluate(() => globalThis.waitUntilInactive())
  // Its surface away from the text, the caret, the arrow and the edge, where only the shade changes the picture.
  const surface = () => page.screenshot({ clip: { x: box.x + box.width * .55, y: box.y + box.height * .3, width: box.width * .2, height: box.height * .4 } })
  const input = await page.context().newCDPSession(page)
  const touch = (type, ...touchPoints) => input.send("Input.dispatchTouchEvent", { type, touchPoints })
  await touch("touchStart", at)
  await touch("touchMove", { x: at.x, y: at.y + 30 })
  await advance(60)
  assert.equal(await page.evaluate(() => document.querySelectorAll("[data-pressed]").length), 0)
  await touch("touchEnd")
  await advance(200)
  await waitUntilInactive()
  const resting = await surface()
  await touch("touchStart", at)
  await advance(80)
  assert.equal(resting.equals(await surface()), false, "the shade is painted")
  await touch("touchCancel")
  await advance(200)
  await waitUntilInactive()
  await advance(16)
  for (const held of [10, 60, 300]) {
    await touch("touchStart", at)
    await advance(held)
    await touch("touchEnd")
    await advance(400)
    assert.equal(await page.evaluate(() => document.querySelectorAll("[data-pressed]").length), 0, "the press mark clears after lift")
    await waitUntilInactive()
    await advance(16)
    const changes = await page.evaluate(() => globalThis.seen)
    assert.ok(changes[0]?.shaded && changes[0].ms < 100, `held for ${held} ms: ${JSON.stringify(changes)}`)
    assert.equal(changes.at(-1).shaded, false, "the shade goes with the finger")
  }
})
