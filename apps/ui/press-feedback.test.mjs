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
  // Measure our own part (from pointerdown/pointerup to data-pressed, and rest + one 60 Hz frame < 100 ms)
  // alongside a plain 90 ms yardstick timer started at pointerup in the same page, plus real painted shade.
  await page.evaluate(() => {
    const control = document.querySelector("button, input, textarea, select")
    const shade = () => { const { backgroundImage, boxShadow } = getComputedStyle(control); return `${backgroundImage} ${boxShadow}` }
    const rest = shade()
    let last = rest
    let currentFrame = 0
    const fresh = () => ({
      landed: 0,
      downAt: 0,
      upAt: null,
      markedAt: null,
      markFrame: null,
      clearedAt: null,
      yardstickAt: null,
      earlierFrames: [],
      seen: [],
    })
    globalThis.pressProbe = fresh()

    addEventListener("pointerdown", event => {
      const p = fresh()
      p.landed = event.timeStamp
      p.downAt = performance.now() - event.timeStamp
      globalThis.pressProbe = p
    }, true)
    addEventListener("pointerup", () => {
      const p = globalThis.pressProbe
      if (!p.landed) return
      p.upAt = performance.now() - p.landed
      setTimeout(() => {
        if (globalThis.pressProbe === p && p.yardstickAt === null) {
          p.yardstickAt = performance.now() - p.landed
        }
      }, 90)
    }, true)

    new MutationObserver(() => {
      const p = globalThis.pressProbe
      if (!p.landed) return
      const now = performance.now() - p.landed
      const has = control.hasAttribute("data-pressed")
      if (has && p.markedAt === null) {
        p.markedAt = now
        p.markFrame = currentFrame ? currentFrame - p.landed : now
      } else if (!has && p.markedAt !== null && p.clearedAt === null) {
        p.clearedAt = now
      }
    }).observe(control, { attributes: true, attributeFilter: ["data-pressed"] })

    globalThis.presses.bindPressFeedback(document)

    const look = frameNow => {
      currentFrame = frameNow
      const p = globalThis.pressProbe
      const now = shade()
      if (p.landed && p.markedAt === null && !control.hasAttribute("data-pressed")) {
        p.earlierFrames.push(frameNow - p.landed)
      }
      if (now !== last) p.seen.push({ shaded: now !== rest, ms: performance.now() - p.landed })
      last = now
      requestAnimationFrame(look)
    }
    requestAnimationFrame(look)
  })
  // Its surface away from the text, the caret, the arrow and the edge, where only the shade changes the picture.
  const surface = () => page.screenshot({ clip: { x: box.x + box.width * .55, y: box.y + box.height * .3, width: box.width * .2, height: box.height * .4 } })
  const input = await page.context().newCDPSession(page)
  const touch = (type, ...touchPoints) => input.send("Input.dispatchTouchEvent", { type, touchPoints })
  await touch("touchStart", at)
  await touch("touchMove", { x: at.x, y: at.y + 30 })
  await page.waitForTimeout(60)
  assert.equal(await page.evaluate(() => document.querySelectorAll("[data-pressed]").length), 0)
  await touch("touchEnd")
  await page.waitForTimeout(200)
  const resting = await surface()
  await touch("touchStart", at)
  await page.waitForFunction(() => document.querySelector("[data-pressed]") !== null, null, { timeout: 2000 })
  await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))))
  assert.equal(resting.equals(await surface()), false, "the shade is painted")
  await touch("touchCancel")
  const frameMs = 17
  for (const held of [10, 60, 300]) {
    await page.waitForTimeout(200)
    await touch("touchStart", at)
    await page.waitForTimeout(held)
    await touch("touchEnd")
    await page.waitForFunction(() => {
      const p = globalThis.pressProbe
      return p.clearedAt !== null && p.yardstickAt !== null && p.seen.length >= 2 && p.seen.at(-1).shaded === false
    }, null, { timeout: 2000 }).catch(() => null)
    const p = await page.evaluate(() => globalThis.pressProbe)
    assert.ok(p.markedAt !== null && p.seen[0]?.shaded, `held for ${held} ms showed no shade: ${JSON.stringify(p)}`)
    assert.equal(p.seen.at(-1)?.shaded, false, `held for ${held} ms: the shade goes with the finger: ${JSON.stringify(p)}`)
    const markedOnUp = p.upAt !== null && p.markedAt >= p.upAt - 0.5
    if (held >= 100) {
      assert.equal(markedOnUp, false, `held ${held} ms did not mark before release: ${JSON.stringify(p)}`)
    }
    if (markedOnUp) {
      const upToMark = Math.max(0, p.markedAt - p.upAt)
      assert.ok(upToMark < 20 && held + upToMark + frameMs < 100, `quick tap held ${held} ms marked too late after release (${upToMark.toFixed(1)} ms): ${JSON.stringify(p)}`)
    } else {
      // Last rAF strictly before the frame that set data-pressed shows how long our code chose to wait
      // without counting a single stalled host frame against our 100 ms budget.
      const prevFrame = p.earlierFrames.filter(t => t < p.markFrame - 0.5).at(-1)
      const ourWait = prevFrame !== undefined
        ? Math.min(p.markFrame, prevFrame + frameMs)
        : Math.max(0, p.markedAt - p.downAt)
      assert.ok(ourWait + frameMs < 100, `held ${held} ms: rest (${ourWait.toFixed(1)} ms) + 1 frame >= 100 ms: ${JSON.stringify(p)}`)
    }
    const stay = p.clearedAt - p.upAt
    assert.ok(stay >= 75 && p.clearedAt - p.yardstickAt <= 60, `held ${held} ms: mark stayed ${stay.toFixed(1)} ms (yardstick ${(p.yardstickAt - p.upAt).toFixed(1)} ms): ${JSON.stringify(p)}`)
  }
})
