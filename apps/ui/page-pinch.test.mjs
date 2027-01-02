// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1565: two fingers on a Browser page with a frame in it, sent through the browser's own touch input: it decides which document hears which finger.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const origin = "http://127.0.0.1:4173"
const documents = {
  "/": '<header style="height:60px">Address</header><main style="position:absolute;inset:60px 0 0;overflow:hidden"><div class="kernel-browser-page-inputs" style="position:absolute;inset:0;transform-origin:0 0"><iframe src="/page" style="border:0;width:100%;height:100%"></iframe></div></main>',
  "/page": '<iframe src="/frame" style="position:absolute;left:20px;top:100px;width:370px;height:250px;border:0"></iframe>',
  "/frame": '<button style="position:absolute;top:120px;left:100px;width:150px;height:40px">Press</button><div style="height:1500px"></div>',
}
// Points of the screen: the embedded frame covers y 160 to 410.
const inFrame = { x: 120, y: 210 }, onPage = { x: 280, y: 600 }, onAddress = { x: 280, y: 20 }

async function openPage(t, viewport = { width: 412, height: 800 }, args = []) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage", ...args] })
  t.after(() => browser.close())
  const page = await (await browser.newContext({ viewport, isMobile: true, hasTouch: true })).newPage()
  await page.route("**/*", route => route.fulfill({ contentType: "text/html", body: `<!doctype html><meta name="viewport" content="width=device-width"><style>body { margin: 0 }</style>${documents[new URL(route.request().url()).pathname] ?? ""}` }))
  await page.goto(origin)
  const bundle = await build({ entryPoints: [join(import.meta.dirname, "../../packages/ui-shell/src/kernel-browser/page-zoom.ts")], bundle: true, write: false, format: "iife", globalName: "zoom", platform: "browser", target: "es2022" })
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(() => {
    globalThis.zoom.bindPageZoom(document.querySelector("main")).attach()
    globalThis.frame = document.querySelector("iframe").contentWindow.document.querySelector("iframe").contentWindow
    globalThis.presses = 0
    globalThis.frame.document.querySelector("button").addEventListener("pointerup", () => { globalThis.presses++ })
  })
  const input = await page.context().newCDPSession(page)
  const touch = (type, ...fingers) => input.send("Input.dispatchTouchEvent", { type, touchPoints: fingers.map((finger, id) => ({ ...finger, id })) })
  const settled = () => page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))))
  return {
    touch,
    /** The phone shell's own rule: these fingers are not the page's, so only it keeps the screen from zooming. */
    lockScreenZoom: () => page.addStyleTag({ content: "html, body { touch-action: pan-x pan-y }" }),
    /** Both fingers land, one after the other or together, and move 60 px apart along y. `last` names the finger that stays longest. */
    async spread(first, second, last = "first", together = false) {
      const apart = Math.sign(second.y - first.y)
      if (!together) await touch("touchStart", first)
      await touch("touchStart", first, second)
      let fingers = [first, second]
      for (let step = 1; step <= 4; step++) { fingers = [{ x: first.x, y: first.y - apart * step * 15 }, { x: second.x, y: second.y + apart * step * 15 }]; await touch("touchMove", ...fingers) }
      await input.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [{ ...fingers[last === "first" ? 1 : 0], id: last === "first" ? 1 : 0 }] })
      await touch("touchEnd"); await settled()
    },
    button: () => page.evaluate(() => { let at = { x: 0, y: 0 }; const add = (box, scale) => { at = { x: box.x + at.x * scale, y: box.y + at.y * scale } }; const button = globalThis.frame.document.querySelector("button").getBoundingClientRect(), inner = globalThis.frame.frameElement.getBoundingClientRect(), outer = document.querySelector("iframe").getBoundingClientRect(); at = { x: button.x + button.width / 2, y: button.y + button.height / 2 }; add(inner, 1); add(outer, outer.width / 412); return at }),
    state: async () => { await settled(); return page.evaluate(() => ({ scale: Number(/scale\((.+)\)/.exec(document.querySelector(".kernel-browser-page-inputs").style.transform)?.[1] ?? 1), screen: visualViewport.scale, scrolled: globalThis.frame.scrollY, presses: globalThis.presses })) },
  }
}

for (const [name, first, second] of [["in the frame, then beside it", inFrame, onPage], ["beside the frame, then in it", onPage, inFrame]]) {
  test(`row 1565: two fingers zoom the page when they land ${name}, and the next press still arrives`, { timeout: 60_000 }, async t => {
    for (const [last, together] of [["first", false], ["second", false], ["first", true]]) {
      const phone = await openPage(t)
      if (!phone) return
      await phone.spread(first, second, last, together)
      const { scale, screen } = await phone.state()
      assert.ok(scale > 1.15 && scale < 1.6, `the page is zoomed, ${scale}`)
      assert.equal(screen, 1, "the screen around the page is not")
      const button = await phone.button()
      await phone.touch("touchStart", button); await phone.touch("touchEnd")
      assert.equal((await phone.state()).presses, 1)
    }
  })
}

test("row 1565: a second finger on the address bar makes no zoom, and one finger scrolls the frame", { timeout: 60_000 }, async t => {
  const phone = await openPage(t)
  if (!phone) return
  await phone.lockScreenZoom()
  await phone.spread(inFrame, onAddress)
  await phone.spread(onPage, onAddress)
  assert.deepEqual(await phone.state(), { scale: 1, screen: 1, scrolled: 0, presses: 0 })
  await phone.touch("touchStart", { x: 60, y: 380 })
  for (let step = 1; step <= 8; step++) await phone.touch("touchMove", { x: 60, y: 380 - step * 20 })
  await phone.touch("touchEnd")
  const { scale, screen, scrolled } = await phone.state()
  assert.ok(scrolled > 80, `scrolled ${scrolled}`)
  assert.deepEqual([scale, screen], [1, 1])
})

// A browser that calls a finger moving after fewer px than the desktop's 15 reports moves the zoom still waits with.
test("row 1931: a slow finger moves a zoomed page sideways and diagonally, and a trembling one still presses", { timeout: 60_000 }, async t => {
  const page = await openPage(t, undefined, ["--touch-slop-distance=2"])
  if (!page) return
  await page.spread(inFrame, onPage)
  const before = await page.button()
  await page.touch("touchStart", onPage)
  for (let step = 1; step <= 20; step++) await page.touch("touchMove", { x: onPage.x - step * 4, y: onPage.y })
  await page.touch("touchEnd")
  const afterHorizontal = await page.button()
  const movedX = before.x - afterHorizontal.x
  assert.ok(movedX > 40, `horizontal pull moved ${movedX} px`)
  await page.touch("touchStart", { x: 180, y: 500 })
  for (let step = 1; step <= 16; step++) await page.touch("touchMove", { x: 180 + step * 4, y: 500 + step * 3 })
  await page.touch("touchEnd")
  const afterDiagonal = await page.button()
  assert.ok(afterDiagonal.x - afterHorizontal.x > 30, `diagonal pull moved x by ${afterDiagonal.x - afterHorizontal.x} px`)
  assert.ok(afterDiagonal.y - afterHorizontal.y > 20, `diagonal pull moved y by ${afterDiagonal.y - afterHorizontal.y} px`)
  const { presses } = await page.state(), at = await page.button()
  await page.touch("touchStart", at); await page.touch("touchMove", { x: at.x + 3, y: at.y }); await page.touch("touchEnd")
  assert.equal((await page.state()).presses, presses + 1)
})

test("row 1565: a desktop with a touch screen never zooms here", { timeout: 60_000 }, async t => {
  const desktop = await openPage(t, { width: 1280, height: 800 })
  if (!desktop) return
  await desktop.lockScreenZoom()
  await desktop.spread(inFrame, onPage)
  assert.equal((await desktop.state()).scale, 1)
})
