// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { themes } from "@chariox/terminal-os-model"
import { landscapeAssets } from "@chariox/ui-shell/landscape-assets"
import { build } from "esbuild"
import { chromium } from "playwright-core"
import { atMostPx } from "./measure-px.mjs"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const origin = "http://127.0.0.1:4173"

async function openPage(t, serve) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1280, height: 760 } })
  await page.route("**/*", route => serve(route, new URL(route.request().url())))
  return page
}

async function openTerminal(t) {
  const page = await openPage(t, (route, url) => {
    const path = join(import.meta.dirname, "dist", url.pathname === "/terminal" ? "index.html" : url.pathname)
    return url.origin === origin && existsSync(path) ? route.fulfill({ path }) : route.abort()
  })
  if (!page) return null
  // The saved picture is the last canvas the capture encodes.
  await page.addInitScript(() => {
    const encode = HTMLCanvasElement.prototype.toBlob
    HTMLCanvasElement.prototype.toBlob = function (done, ...rest) { encode.call(this, blob => { globalThis.savedPicture = new Blob([blob]); done(blob) }, ...rest) }
  })
  await page.goto(origin + "/terminal")
  await page.locator('[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 15_000 })
  await page.waitForFunction(() => getComputedStyle(document.querySelector(".shell")).backgroundImage.includes("url("))
  // Settings loads after the desktop; a picture taken before that shows its loading mark.
  await page.getByText("Connect an account").waitFor()
  return page
}

async function loadModules(page, contents) {
  const bundle = await build({
    stdin: { contents, resolveDir: import.meta.dirname },
    bundle: true, write: false, format: "iife", globalName: "shell", platform: "browser", target: "es2022", define: { "import.meta.url": JSON.stringify(origin + "/client.js") },
  })
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
}

/** Loads the capture code alone into a page of the test's own. */
async function loadCapture(page) {
  await page.goto(origin)
  await loadModules(page, 'export * from "@chariox/ui-shell/screenshot/capture"; export * from "@chariox/ui-shell/screenshot/registry"')
}

async function capture(page, { x, y, width, height }) {
  await page.keyboard.press("Control+Shift+S")
  await page.locator(".screenshot-capture-overlay").waitFor()
  await page.mouse.move(x, y)
  await page.mouse.down()
  await page.mouse.move(x + width, y + height, { steps: 3 })
  await page.mouse.up()
  await page.waitForFunction(() => document.querySelector(".ds-toast-message") || globalThis.savedPicture && document.querySelector("[data-prompt-attachments] img"), null, { timeout: 40_000 })
  return await page.locator(".ds-toast-message").allInnerTexts()
}

/** The share of pixels, in percent, that differ visibly between a page's picture and the same area of the screen. */
async function difference(page, screen, area) {
  return await page.evaluate(async ({ screen, area }) => {
    const read = async (blob, x, y) => {
      const image = await createImageBitmap(blob), canvas = new OffscreenCanvas(area.width, area.height), context = canvas.getContext("2d")
      context.drawImage(image, -x, -y)
      return context.getImageData(0, 0, area.width, area.height).data
    }
    const bytes = Uint8Array.from(atob(screen), char => char.charCodeAt(0))
    const saved = await read(globalThis.savedPicture, 0, 0), shown = await read(new Blob([bytes]), area.x, area.y)
    let differing = 0
    for (let i = 0; i < saved.length; i += 4) if (Math.max(Math.abs(saved[i] - shown[i]), Math.abs(saved[i + 1] - shown[i + 1]), Math.abs(saved[i + 2] - shown[i + 2])) > 24) differing++
    return 100 * differing / (area.width * area.height)
  }, { screen: screen.toString("base64"), area })
}

/** The screen once it has stopped changing: a slow machine draws a new wallpaper late, and a picture taken before that differs from the saved one. */
async function stillScreen(page) {
  let shown = await page.screenshot({ caret: "initial" })
  for (let wait = 0; wait < 40; wait++) {
    await page.waitForTimeout(250)
    const next = await page.screenshot({ caret: "initial" })
    if (next.equals(shown)) return next
    shown = next
  }
  assert.fail("the page did not come to rest within 10 s")
}

async function wear(page, id) {
  if (id !== await page.evaluate(() => document.querySelector("[data-look]").dataset.look)) {
    const expectedAsset = landscapeAssets(id, false).full
    const wallpaper = page.waitForResponse(response => response.url().endsWith("/" + expectedAsset))
    await loadModules(page, 'export { builtInLook, lookStorageKey, lookStorageName } from "@chariox/terminal-os-model"')
    await page.evaluate(id => {
      localStorage.setItem(shell.lookStorageName, shell.lookStorageKey.serialize(shell.builtInLook(id)))
      window.dispatchEvent(new StorageEvent("storage", { key: shell.lookStorageName }))
    }, id)
    await wallpaper
    await page.waitForFunction(target => document.querySelector("[data-look]")?.dataset.look === target, id)
    // Verify the committed wallpaper is the full crop (not a low-res preview), whether served directly or from a blob URL.
    const shownWidth = () => page.evaluate(async () => {
      const raw = document.querySelector("[data-look]").style.getPropertyValue("--landscape").trim()
      const match = /url\(["']?([^"')]+)["']?\)/.exec(raw)
      const url = match?.[1] ?? ""
      if (!url) return 0
      const image = new Image()
      await new Promise(done => { image.onload = image.onerror = done; image.src = url })
      return image.naturalWidth
    })
    for (let wait = 0; await shownWidth() < 1280; wait++) {
      assert.ok(wait < 200, "the full wallpaper is not on screen after 10 s")
      await page.waitForTimeout(50)
    }
  }
  await page.waitForSelector("[data-frosted]", { state: "attached" })
}

/** What blurs live among the glass that lies on nothing but the wallpaper. */
const liveGlass = page => page.evaluate(() => [".dock", ".agents-panel.pinned", ".prompt-bar .prompt-box"].filter(glass => { const element = document.querySelector(glass); return element && getComputedStyle(element).backdropFilter !== "none" }))

// Themes differ in wallpaper, colours and corner shape.
for (const { id } of themes) test(`a region over the desktop saves the picture on screen (${id})`, async t => {
  const page = await openTerminal(t)
  if (!page) return
  // Chrome 151 draws a blurred panel larger than its box once the page is an image, over what lies beside it; 152 draws it right.
  // In every theme it shows, but only these two exceed the limit.
  if (["original", "opal-light"].includes(id) && parseInt(page.context().browser().version()) === 151) return t.skip("Chrome 151 paints backdrop blur outside its box in an SVG image")
  await wear(page, id)
  const area = { x: 4, y: 4, width: 1270, height: 600 }
  const screen = await stillScreen(page)
  assert.deepEqual(await capture(page, area), [])
  // Text keeps its shape but may shift by part of a pixel, so its edges differ.
  const differing = await difference(page, screen, area)
  assert.ok(differing < 2, `${differing.toFixed(2)}% of the saved picture differs from the screen`)
})

// Row 1812: a live blur runs again for every picture of a video beside it.
for (const { id } of themes) test(`the still glass looks like the live one (${id})`, async t => {
  const page = await openTerminal(t)
  if (!page) return
  await wear(page, id)
  assert.deepEqual(await liveGlass(page), [])
  await page.waitForTimeout(500)
  const still = await page.screenshot()
  await page.evaluate(() => document.querySelector("[data-frosted]").removeAttribute("data-frosted"))
  assert.ok((await liveGlass(page)).includes(".dock"))
  assert.deepEqual(await page.evaluate(() => document.getAnimations().filter(animation => animation instanceof CSSTransition && animation.effect.target.matches(".dock, .agents-panel, .prompt-box")).map(animation => animation.transitionProperty)), [], "nothing fades when the glass changes")
  const live = await page.screenshot()
  const { most, visible } = await page.evaluate(async pictures => {
    const [a, b] = await Promise.all(pictures.map(async picture => {
      const image = await createImageBitmap(new Blob([Uint8Array.from(atob(picture), char => char.charCodeAt(0))])), context = new OffscreenCanvas(image.width, image.height).getContext("2d")
      context.drawImage(image, 0, 0)
      return context.getImageData(0, 0, image.width, image.height).data
    }))
    let most = 0, visible = 0
    for (let i = 0; i < a.length; i++) { const apart = Math.abs(a[i] - b[i]); most = Math.max(most, apart); if (apart > 6) visible++ }
    return { most, visible: 100 * visible / a.length }
  }, [still.toString("base64"), live.toString("base64")])
  t.diagnostic(`${id}: at most ${most} of 255 apart, ${visible.toFixed(3)}% more than 6 apart`)
  assert.ok(visible < 0.1, `${visible.toFixed(3)}% of the screen differs, by up to ${most} of 255`)
})

test("the glass is live while the window changes its size, and still again after", async t => {
  const page = await openTerminal(t)
  if (!page) return
  await page.waitForSelector("[data-frosted]", { state: "attached" })
  const copy = () => page.evaluate(() => document.querySelector("[data-look]").style.getPropertyValue("--landscape-frosted")), first = await copy()
  await page.evaluate(() => { globalThis.states = []; new MutationObserver(() => states.push(document.querySelector("[data-look]").hasAttribute("data-frosted"))).observe(document.querySelector("[data-look]"), { attributeFilter: ["data-frosted"] }) })
  await page.setViewportSize({ width: 1100, height: 700 })
  await page.waitForFunction(() => states.at(-1) === true)
  assert.equal(await page.evaluate(() => states[0]), false)
  assert.notEqual(await copy(), first)
  // Glass that is no plain blur has no copy.
  await page.evaluate(() => document.querySelector("[data-look]").style.setProperty("--frost", "blur(4px) saturate(1.2)"))
  await page.waitForFunction(() => !document.querySelector("[data-look]").hasAttribute("data-frosted"))
  assert.ok((await liveGlass(page)).includes(".dock"))
})

test("a failed capture says so above the prompt bar", async t => {
  const page = await openTerminal(t)
  if (!page) return
  await page.evaluate(() => document.querySelector(".shell").append(document.createElement("meter")))
  assert.deepEqual(await capture(page, { x: 100, y: 100, width: 400, height: 300 }), ["Couldn't capture this area exactly — try scrolling it into view"])
  const { notice, bar, background } = await page.evaluate(() => {
    const toast = document.querySelector(".ds-toast")
    return { notice: toast.getBoundingClientRect().toJSON(), bar: document.querySelector(".prompt-bar").getBoundingClientRect().toJSON(), background: getComputedStyle(toast).backgroundColor }
  })
  assert.ok(notice.top > 0 && atMostPx(notice.bottom, bar.top), JSON.stringify({ notice, bar }))
  assert.doesNotMatch(background, /\/ 0?\.|rgba\(/, "the notice text needs a solid background")
})

test("a page's own pixels keep what is painted over them", async t => {
  const page = await openPage(t, route => route.fulfill({ contentType: "text/html", body: `<!doctype html><body style="margin:0;background:#fff">
    <div id="bar" style="position:relative;z-index:2;height:40px;background:#fed;box-shadow:0 12px 26px rgba(0,0,0,.5)"></div>
    <div id="surface" style="position:relative;z-index:1;isolation:isolate;width:600px;height:400px;background:rgb(255, 255, 255)"></div>
    <div id="menu" style="position:absolute;z-index:3;left:200px;top:150px;width:200px;height:100px;background:rgba(255,255,255,.3);backdrop-filter:blur(12px)"></div>` }))
  if (!page) return
  await loadCapture(page)
  const area = { x: 10, y: 10, width: 580, height: 420 }
  const notes = await page.evaluate(async area => {
    const element = document.getElementById("surface"), source = { kind: "kernel_browser", tab_id: "tab", generation: 1 }
    // The machine answers with the page's pixels: a sharp two-colour pattern.
    const pattern = (x, y, width, height) => {
      const canvas = new OffscreenCanvas(width, height), context = canvas.getContext("2d")
      for (let column = 0; column < 30; column++) { context.fillStyle = column % 2 ? "#e33" : "#33e"; context.fillRect(column * 20 - x, -y, 20, 400) }
      return canvas
    }
    const client = { localDaemonProtocolVersion: 9999, send: async ({ CaptureVisibleRegion: { capture_id, surface, region } }) => {
      const bytes = new Uint8Array(await (await pattern(region.x, region.y, region.width, region.height).convertToBlob()).arrayBuffer())
      const sha256 = [...new Uint8Array(await crypto.subtle.digest("SHA-256", bytes))].map(byte => byte.toString(16).padStart(2, "0")).join("")
      return { VisibleRegionCaptured: { capture: { capture_id, surface, sha256, data_base64: btoa(String.fromCharCode(...bytes)), media_type: "image/png", captured_at_ms: 1, width: region.width, height: region.height } } }
    } }
    shell.registerScreenshotSurface(element, () => ({ client, source, bounds: element.getBoundingClientRect(), frameWidth: 600, frameHeight: 400 }))
    const { file, provenance } = await shell.captureTerminalRegion(area, { client, attachmentId: null, check() {} })
    globalThis.savedPicture = file
    element.replaceChildren(Object.assign(document.createElement("canvas"), { width: 600, height: 400 }))
    element.firstChild.style.display = "block"
    element.firstChild.getContext("2d").drawImage(pattern(0, 0, 600, 400), 0, 0)
    return provenance.sources.map(source => source.kind ?? source.surface.kind)
  }, area)
  assert.deepEqual(notes, ["web_native", "kernel_browser"])
  // The screen and a picture blur the outermost pixels of a backdrop differently.
  const differing = await difference(page, await page.screenshot(), area)
  assert.ok(differing < 1.5, `${differing.toFixed(2)}% of the saved picture differs from the screen`)
})

const cornerPage = shape => `<!doctype html><body style="margin:0;background:#fff">
  <div style="position:absolute;left:20px;top:20px;width:160px;height:120px;box-sizing:border-box;background:#36c;border:6px solid #fa0;border-radius:40px;corner-shape:${shape};box-shadow:0 0 0 4px #333"></div>`
const cornerArea = { x: 10, y: 10, width: 180, height: 140 }
const captureAlone = area => shell.captureTerminalRegion(area, { client: {}, attachmentId: null, check() {} }).then(({ file }) => { globalThis.savedPicture = file; return "saved" }, error => error.message)

for (const shape of ["round", "squircle", "bevel", "scoop", "notch", "square", "superellipse(0.55)", "superellipse(-3)"]) test(`corners keep their shape (${shape})`, async t => {
  const page = await openPage(t, route => route.fulfill({ contentType: "text/html", body: cornerPage(shape) }))
  if (!page) return
  await loadCapture(page)
  assert.equal(await page.evaluate(captureAlone, cornerArea), "saved")
  const differing = await difference(page, await page.screenshot(), cornerArea)
  assert.ok(differing < 1, `${differing.toFixed(2)}% of the saved picture differs from the screen`)
})

// Chrome 158 added text-decoration-inset to every element's computed style; earlier versions ignore it here.
test("an underline keeps its inset", async t => {
  const page = await openPage(t, route => route.fulfill({ contentType: "text/html", body: `<!doctype html><body style="margin:0;background:#fff">
    <div style="position:absolute;left:20px;top:20px;width:160px;height:120px;color:transparent;font:40px/120px sans-serif;text-decoration:underline 12px #36c;text-decoration-inset:30px">nnnnnn</div>` }))
  if (!page) return
  await loadCapture(page)
  assert.equal(await page.evaluate(captureAlone, cornerArea), "saved")
  const differing = await difference(page, await page.screenshot(), cornerArea)
  assert.ok(differing < 1, `${differing.toFixed(2)}% of the saved picture differs from the screen`)
})

test("a corner shape the capture does not know is refused", async t => {
  const page = await openPage(t, route => route.fulfill({ contentType: "text/html", body: cornerPage("bevel") }))
  if (!page) return
  // A later browser may answer with a shape function that does not exist today. Chrome names a bevel by its word or, since a later version, as superellipse(0).
  await page.addInitScript(() => {
    const read = CSSStyleDeclaration.prototype.getPropertyValue
    CSSStyleDeclaration.prototype.getPropertyValue = function (name) { const value = read.call(this, name); return name === "corner-top-left-shape" && (value === "superellipse(0)" || value === "bevel") ? "wave(3)" : value }
  })
  await loadCapture(page)
  assert.equal(await page.evaluate(captureAlone, cornerArea), "Couldn't capture this area exactly — try scrolling it into view")
})

test("tiled windows with asymmetric corners and nested cards stay opaque under ANGLE compositing", async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return }
  assert.ok(executablePath)
  const browser = await chromium.launch({
    executablePath,
    headless: true,
    args: ["--disable-dev-shm-usage", "--use-gl=angle", "--use-angle=swiftshader", "--enable-unsafe-swiftshader"],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1280, height: 760 } })
  await page.route("**/*", route => {
    const url = new URL(route.request().url())
    const path = join(import.meta.dirname, "dist", url.pathname === "/terminal" ? "index.html" : url.pathname)
    return url.origin === origin && existsSync(path) ? route.fulfill({ path }) : route.abort()
  })
  await page.goto(origin + "/terminal")
  await page.locator('[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 15_000 })
  await page.waitForFunction(() => getComputedStyle(document.querySelector(".shell")).backgroundImage.includes("url("))
  await page.getByText("Connect an account").waitFor()
  await loadModules(page, 'export * from "@chariox/ui-shell/terminal-os/theme-paint"')

  const frameLayers = await page.evaluate(() => {
    const desktop = document.querySelector(".desktop")
    const frame = document.querySelector(".desktop-home[inert] + .window-layer > .window-frame:not([data-floating])")
    if (!desktop || !frame) return null
    const read = el => { const cs = getComputedStyle(el); return { filter: cs.filter, willChange: cs.willChange, backdropFilter: cs.backdropFilter } }
    const activeVisible = read(frame)

    frame.setAttribute("hidden", "")
    const hiddenFrame = read(frame)
    frame.removeAttribute("hidden")

    const prevDeskActive = desktop.getAttribute("data-desk-active")
    desktop.setAttribute("data-desk-active", "false")
    const inactiveDesk = read(frame)
    if (prevDeskActive === null) desktop.removeAttribute("data-desk-active")
    else desktop.setAttribute("data-desk-active", prevDeskActive)

    return { activeVisible, hiddenFrame, inactiveDesk }
  })
  assert.deepEqual(
    frameLayers,
    {
      activeVisible: { filter: "none", willChange: "transform", backdropFilter: "none" },
      hiddenFrame: { filter: "none", willChange: "auto", backdropFilter: "none" },
      inactiveDesk: { filter: "none", willChange: "auto", backdropFilter: "none" },
    },
    "only active visible tiled frames must promote via will-change: transform without a filter pass",
  )

  // Paint a nested asymmetric card (like Notification center's .center-card) inside the tiled frame
  // so ANGLE/SwiftShader exercises both outer-frame alpha (a) and nested-card backing-store integrity (b).
  const probeArea = await page.evaluate(() => {
    const frame = document.querySelector(".desktop-home[inert] + .window-layer > .window-frame:not([data-floating])")
    const host = frame?.querySelector(".window-body") ?? frame
    const card = document.createElement("div")
    card.className = "center-card"
    card.setAttribute("data-angle-nested-card-probe", "true")
    card.style.cssText = "position:relative;margin:24px 20px;padding:14px 16px;border-radius:var(--pane-curve, 13px 13px 4px 4px);background:var(--panel);border:1px solid var(--edge);color:var(--ink);"
    card.innerHTML = '<span class="center-filter-chevron" style="display:inline-block;transform:rotate(90deg);margin-right:8px;">›</span><strong>Nested asymmetric card</strong>'
    host.prepend(card)
    const fr = frame.getBoundingClientRect()
    const cr = card.getBoundingClientRect()
    return {
      frameLeft: Math.round(fr.left + 12),
      frameTop: Math.round(fr.top + 8),
      frameWidth: Math.min(220, Math.round(fr.width - 24)),
      frameHeight: Math.max(12, Math.min(20, Math.round(cr.top - fr.top - 10))),
    }
  })

  for (const id of ["original", "catppuccin-mocha", "dracula"]) {
    await wear(page, id)
    const screen = await page.screenshot({ caret: "initial" })
    const result = await page.evaluate(async ({ base64, probe }) => {
      const bytes = Uint8Array.from(atob(base64), char => char.charCodeAt(0))
      const image = await createImageBitmap(new Blob([bytes]))
      const canvas = new OffscreenCanvas(image.width, image.height), context = canvas.getContext("2d")
      context.drawImage(image, 0, 0)
      const data = context.getImageData(0, 0, image.width, image.height).data
      let cleared = 0
      for (let i = 3; i < data.length; i += 4) if (data[i] < 250) cleared++
      const strip = context.getImageData(probe.frameLeft, probe.frameTop, probe.frameWidth, probe.frameHeight).data
      let stripCleared = 0, sumR = 0, sumG = 0, sumB = 0
      const stripPixels = strip.length / 4
      for (let i = 0; i < strip.length; i += 4) {
        if (strip[i + 3] < 250) stripCleared++
        sumR += strip[i]; sumG += strip[i + 1]; sumB += strip[i + 2]
      }
      return {
        transparentPct: 100 * cleared / (image.width * image.height),
        stripClearedPct: 100 * stripCleared / stripPixels,
        stripMeanB: sumB / stripPixels,
        stripMeanR: sumR / stripPixels,
        stripMeanG: sumG / stripPixels,
      }
    }, { base64: screen.toString("base64"), probe: probeArea })
    assert.equal(result.transparentPct, 0, `${id} left ${result.transparentPct.toFixed(2)}% of the desktop transparent`)
    assert.equal(result.stripClearedPct, 0, `${id} left ${result.stripClearedPct.toFixed(2)}% of the tiled frame transparent around the nested card`)
    if (id === "original") {
      assert.ok(
        result.stripMeanB >= 170,
        `original tiled frame dropped its frosted backing store around the nested asymmetric card (mean RGB ${result.stripMeanR.toFixed(0)},${result.stripMeanG.toFixed(0)},${result.stripMeanB.toFixed(0)})`,
      )
    }
  }
})
