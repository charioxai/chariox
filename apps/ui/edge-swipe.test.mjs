// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2387: real-browser touch tests for phone edge swipes (home edge + status bar) via Chrome CDP touch input.
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const origin = "http://127.0.0.1:4174"
const phoneTimingScript = readFileSync(join(import.meta.dirname, "../kernel/src/transport/relay_client/local_browser/phone_timing.js"), "utf8")

const harnessSource = `
import { createElement, memo, useRef, useState } from "react"
import { createRoot } from "react-dom/client"
import { useEdgeSwipe } from "@chariox/ui-shell/terminal-os/use-edge-swipe"
import { notePhoneKernelConnected, resetPhoneSwipeTelemetryStateForTest } from "@chariox/ui-shell/terminal-os/phone-swipe-telemetry"

const MemoEdgeBars = memo(function MemoEdgeBars({ locked, onDesk, onQuick, shellRef, inWindow }) {
  const barRef = useRef(null)
  const bottomRef = useRef(null)
  useEdgeSwipe(barRef, "top", () => { if (!locked) onQuick() })
  useEdgeSwipe(bottomRef, "bottom", () => { if (!locked) onDesk() }, () => {
    if (locked) return null
    const shell = shellRef.current
    if (!shell || shell.dataset.phoneWindow !== "true") return null
    return {
      home: shell.querySelector(".desktop-home"),
      frame: shell.querySelector(".window-frame"),
      controls: shell.querySelector(".phone-controls"),
      dock: shell.querySelector(".dock"),
      prompt: shell.querySelector(".prompt-bar"),
    }
  })
  return createElement("div", null,
    createElement("div", { ref: barRef, className: "phone-status-bar", style: { position: "fixed", top: 0, left: 0, right: 0, height: "32px", zIndex: 20, touchAction: "none", display: "flex", justifyContent: "space-between", alignItems: "center" } },
      createElement("span", { className: "bar-left", style: { width: "160px", height: "32px", display: "inline-block" } }, "12:00"),
      createElement("span", { className: "bar-right", style: { width: "160px", height: "32px", display: "inline-block" } }, "100%"),
    ),
    createElement("div", { ref: bottomRef, className: "phone-home-edge", style: { position: "fixed", bottom: 0, left: 0, right: 0, height: "16px", zIndex: 20, touchAction: "none", display: inWindow ? "grid" : "none" } }),
  )
})

function EdgeHarness({ onDesk, onQuick, initialLocked = false }) {
  const [inWindow, setInWindow] = useState(true)
  const [quickOpen, setQuickOpen] = useState(false)
  const [locked, setLocked] = useState(initialLocked)
  const [deskVersion, setDeskVersion] = useState(1)
  const shellRef = useRef(null)

  const handleDesk = () => {
    counts.lastDeskVersion = deskVersion
    setInWindow(false)
    onDesk()
  }
  const handleQuick = () => {
    setQuickOpen(true)
    onQuick()
  }

  globalThis.__resetHarness = () => {
    setInWindow(true)
    setQuickOpen(false)
  }
  globalThis.__setLocked = next => {
    setLocked(next)
    setDeskVersion(v => v + 1)
  }

  return createElement("div", { className: "terminal-os", "data-phone-window": inWindow ? "true" : undefined },
    createElement(MemoEdgeBars, { locked, onDesk: handleDesk, onQuick: handleQuick, shellRef, inWindow }),
    createElement("div", { ref: shellRef, className: "shell", "data-phone-window": inWindow ? "true" : undefined, style: { position: "fixed", inset: "32px 0 0 0" } },
      createElement("div", { className: "desktop-home", style: { position: "absolute", inset: 0 } }),
      createElement("aside", { className: "dock", style: { position: "absolute", bottom: 0, left: 0, right: 0, height: "48px" } }),
      createElement("div", { className: "prompt-bar", style: { position: "absolute", bottom: "18px", left: 0, right: 0, height: "44px" } }),
      createElement("div", { className: "phone-controls", style: { position: "absolute", top: 0, left: 0, right: 0, height: "40px" } }),
      createElement("section", {
        className: "window-frame",
        hidden: !inWindow,
        style: { position: "absolute", inset: "40px 0 16px 0", background: "#fff" },
      },
        createElement("div", {
          className: "page-scroller",
          style: { width: "100%", height: "100%", overflowY: "auto", WebkitOverflowScrolling: "touch" },
        },
          createElement("div", { style: { height: "3000px", padding: "16px" } }, "Scrollable page body"),
        ),
      ),
    ),
    quickOpen ? createElement("dialog", { className: "phone-quick", open: true }, "Quick settings") : null,
  )
}

export const counts = { desk: 0, quick: 0, lastDeskVersion: 0 }
let root = null
export function mountHarness(opts = {}) {
  counts.desk = 0
  counts.quick = 0
  counts.lastDeskVersion = 0
  if (opts.resetTelemetry) resetPhoneSwipeTelemetryStateForTest()
  if (opts.connected !== undefined) notePhoneKernelConnected(Boolean(opts.connected))
  root ??= createRoot(document.getElementById("root"))
  root.render(createElement(EdgeHarness, { onDesk: () => { counts.desk += 1 }, onQuick: () => { counts.quick += 1 }, initialLocked: Boolean(opts.initialLocked) }))
}
`

let cachedBundle = null
async function getBundle() {
  if (cachedBundle) return cachedBundle
  const res = await build({
    stdin: { contents: harnessSource, resolveDir: join(import.meta.dirname, "../../packages/ui-shell") },
    bundle: true,
    write: false,
    format: "iife",
    globalName: "edgeHarness",
    platform: "browser",
    target: "es2022",
    define: { "import.meta.url": JSON.stringify(origin + "/client.js"), "process.env.NODE_ENV": '"production"' },
  })
  cachedBundle = res.outputFiles[0].text
  return cachedBundle
}

async function openHarness(t, opts = {}) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const context = await browser.newContext({ viewport: { width: 412, height: 800 }, isMobile: true, hasTouch: true })
  const page = await context.newPage()
  const postedTimings = []
  await page.route("**/*", route => {
    const req = route.request()
    if (req.method() === "POST" && new URL(req.url()).pathname === "/local-ui/v1/phone-timing") {
      postedTimings.push(JSON.parse(req.postData() || "null"))
      return route.fulfill({ status: 200, contentType: "text/plain", body: "ok" })
    }
    const timingTag = opts.phoneTiming ? `<script type="module">${phoneTimingScript}</script>` : ""
    return route.fulfill({
      contentType: "text/html",
      body: `<!doctype html><meta name="viewport" content="width=device-width"><style>body{margin:0;overflow:hidden}</style><div id="root"></div>${timingTag}`,
    })
  })
  await page.goto(origin)
  await page.addScriptTag({ content: await getBundle() })
  await page.evaluate(o => globalThis.edgeHarness.mountHarness(o), opts)
  await page.locator(".phone-home-edge").waitFor()
  const cdp = await context.newCDPSession(page)

  async function swipePoints(points, durMs, { id = 1, ghosts = [], cancel = false } = {}) {
    const stepMs = Math.max(8, Math.round(durMs / Math.max(1, points.length - 1)))
    const pt = (x, y) => ({ x, y, radiusX: 10, radiusY: 10, force: 1, id })
    await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [pt(points[0][0], points[0][1])] })
    for (let i = 1; i < points.length; i++) {
      await page.waitForTimeout(stepMs)
      await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [...ghosts, pt(points[i][0], points[i][1])] })
    }
    await page.waitForTimeout(12)
    await cdp.send("Input.dispatchTouchEvent", { type: cancel ? "touchCancel" : "touchEnd", touchPoints: cancel ? [] : [pt(points.at(-1)[0], points.at(-1)[1])] })
    await page.waitForTimeout(220)
  }

  return {
    page,
    cdp,
    postedTimings,
    swipePoints,
    async reset() {
      await page.evaluate(() => globalThis.__resetHarness())
      await page.waitForTimeout(40)
    },
    async state() {
      return page.evaluate(() => {
        const shell = document.querySelector(".shell")
        const frame = document.querySelector(".window-frame")
        const home = document.querySelector(".desktop-home")
        const dock = document.querySelector(".dock")
        const scroller = document.querySelector(".page-scroller")
        return {
          inWindow: shell?.dataset?.phoneWindow === "true",
          quickOpen: Boolean(document.querySelector("dialog.phone-quick[open]")),
          deskCount: globalThis.edgeHarness.counts.desk,
          quickCount: globalThis.edgeHarness.counts.quick,
          frameDragging: frame?.dataset?.homeDragging ?? null,
          homeDragging: home?.dataset?.homeDragging ?? null,
          dockDragging: dock?.dataset?.homeDragging ?? null,
          frameTransform: frame?.style?.transform ?? "",
          frameOpacity: frame?.style?.opacity ?? "",
          scrollTop: scroller?.scrollTop ?? 0,
        }
      })
    },
  }
}

function straight(x, y0, y1, steps = 10) {
  return Array.from({ length: steps + 1 }, (_, i) => [x, Math.round(y0 + ((y1 - y0) * i) / steps)])
}
function sidewaysThenUp(x0, y0, dx, y1) {
  return [
    [x0, y0],
    [x0 + Math.round(dx * 0.5), y0 - 2],
    [x0 + dx, y0 - 4],
    [x0 + dx, y0 - 50],
    [x0 + dx, y0 - 130],
    [x0 + dx, y0 - 230],
    [x0 + dx, y1],
  ]
}
function slant50ThenUp(x0, y0, dir, y1) {
  return [
    [x0, y0],
    [x0 + dir * 18, y0 - 15],
    [x0 + dir * 36, y0 - 30],
    [x0 + dir * 36, y0 - 110],
    [x0 + dir * 36, y0 - 220],
    [x0 + dir * 36, y1],
  ]
}

test("home edge accepts straight, 30px sideways-then-up, and 50deg slanted swipes (both sides, slow and fast)", async t => {
  const h = await openHarness(t)
  if (!h) return
  const cases = [
    ["straight fast", straight(206, 792, 460), 140],
    ["straight slow", straight(206, 792, 460), 420],
    ["30px right then up fast", sidewaysThenUp(206, 792, 30, 460), 140],
    ["30px right then up slow", sidewaysThenUp(206, 792, 30, 460), 420],
    ["30px left then up fast", sidewaysThenUp(206, 792, -30, 460), 140],
    ["30px left then up slow", sidewaysThenUp(206, 792, -30, 460), 420],
    ["50deg right then up fast", slant50ThenUp(206, 792, 1, 460), 140],
    ["50deg right then up slow", slant50ThenUp(206, 792, 1, 460), 420],
    ["50deg left then up fast", slant50ThenUp(206, 792, -1, 460), 140],
    ["50deg left then up slow", slant50ThenUp(206, 792, -1, 460), 420],
  ]
  for (const [label, pts, dur] of cases) {
    await h.reset()
    await h.swipePoints(pts, dur)
    const st = await h.state()
    assert.equal(st.inWindow, false, `${label}: expected swipe home to close window`)
  }
})

test("purely sideways swipe, short wiggle, near-edge page scroll, and touchcancel do not go home or leave half-open state", async t => {
  const h = await openHarness(t)
  if (!h) return

  // Purely sideways across bottom edge
  await h.swipePoints([[120, 792], [180, 790], [260, 788], [320, 786]], 240)
  let st = await h.state()
  assert.equal(st.inWindow, true, "purely sideways swipe must stay in window")
  assert.equal(st.frameDragging, null)
  assert.equal(st.frameTransform, "")

  // Short upward wiggle (< 48px, slow)
  await h.swipePoints(straight(206, 792, 774, 6), 300)
  st = await h.state()
  assert.equal(st.inWindow, true, "short wiggle must stay in window")
  assert.equal(st.frameDragging, null)

  // Normal scroll of page starting just above the bottom edge (y=770, edge top is 784)
  await h.swipePoints(straight(206, 770, 500, 10), 260)
  st = await h.state()
  assert.equal(st.inWindow, true, "near-edge page scroll must not go home")
  assert.ok(st.scrollTop > 50, `expected page to scroll, got scrollTop=${st.scrollTop}`)

  // Cancelled touch mid-drag leaves no half-open state
  await h.swipePoints(straight(206, 792, 620, 8), 200, { cancel: true })
  st = await h.state()
  assert.equal(st.inWindow, true, "cancelled touch must not go home")
  assert.equal(st.frameDragging, null, "cancelled touch must clear frame dragging")
  assert.equal(st.homeDragging, null, "cancelled touch must clear home dragging")
  assert.equal(st.dockDragging, null, "cancelled touch must clear dock dragging")
  assert.equal(st.frameTransform, "", "cancelled touch must clear inline transform")
  assert.equal(st.frameOpacity, "", "cancelled touch must clear inline opacity")
})

test("resting finger elsewhere on glass never starts swipe home, while deliberate edge and status-bar swipes still work", async t => {
  const h = await openHarness(t)
  if (!h) return

  const palm = { x: 80, y: 320, radiusX: 14, radiusY: 14, force: 1, id: 99 }
  await h.cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [palm] })
  await h.page.waitForTimeout(80)
  // Slight palm shift on page body must not trigger swipe home
  const palmMoved = { ...palm, y: 200 }
  await h.cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [palmMoved] })
  await h.page.waitForTimeout(80)
  let st = await h.state()
  assert.equal(st.inWindow, true, "resting/shifting palm on glass must not start swipe home")

  // Deliberate bottom-edge swipe while palm rests elsewhere must still close to Desk
  await h.swipePoints(straight(206, 792, 460, 10), 220, { id: 100, ghosts: [palmMoved] })
  st = await h.state()
  assert.equal(st.inWindow, false, "deliberate bottom-edge swipe with resting palm elsewhere must go home")

  // Deliberate top status-bar pull-down while palm rests elsewhere must still open Quick settings
  await h.reset()
  await h.swipePoints(straight(206, 12, 180, 10), 220, { id: 101, ghosts: [palmMoved] })
  st = await h.state()
  assert.equal(st.quickOpen, true, "deliberate status-bar pull-down with resting palm elsewhere must open Quick settings")

  // Release palm cleanly
  await h.cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [palmMoved] })

  // Slanted status-bar pull-down (30px sideways then down) must also open Quick settings, while purely sideways does nothing
  await h.reset()
  await h.swipePoints([[120, 12], [200, 14], [280, 18]], 220, { id: 102 })
  st = await h.state()
  assert.equal(st.quickOpen, false, "purely sideways drag on status bar must not open Quick settings")
  await h.swipePoints([[206, 12], [221, 14], [236, 16], [236, 90], [236, 180]], 240, { id: 103 })
  st = await h.state()
  assert.equal(st.quickOpen, true, "30px sideways then down on status bar must open Quick settings")

  // Two fingers on two different children of .phone-status-bar (.bar-left and .bar-right) must count as multi-touch and cancel
  await h.reset()
  const barLeft = { x: 40, y: 12, radiusX: 12, radiusY: 12, force: 1, id: 104 }
  await h.cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [barLeft] })
  await h.page.waitForTimeout(40)
  await h.swipePoints(straight(360, 12, 180, 8), 220, { id: 105, ghosts: [barLeft] })
  await h.cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [barLeft] })
  await h.page.waitForTimeout(120)
  st = await h.state()
  assert.equal(st.quickOpen, false, "two fingers on different children of status bar must cancel as multi-touch")
})

test("memo edge bars started locked work after unlock and call latest onDesk", async t => {
  const h = await openHarness(t, { initialLocked: true })
  if (!h) return
  await h.swipePoints(straight(206, 792, 460), 200)
  let st = await h.state()
  assert.equal(st.inWindow, true, "while locked, home swipe must do nothing")

  await h.page.evaluate(() => globalThis.__setLocked(false))
  await h.page.waitForTimeout(50)

  await h.swipePoints(straight(206, 792, 460), 200)
  st = await h.state()
  assert.equal(st.inWindow, false, "after unlock, home swipe must close window")
  assert.equal(await h.page.evaluate(() => globalThis.edgeHarness.counts.lastDeskVersion), 2, "must call updated onDesk callback")

  await h.reset()
  await h.swipePoints(straight(206, 12, 180), 200)
  st = await h.state()
  assert.equal(st.quickOpen, true, "after unlock, status-bar pull-down must open Quick settings")
})

test("dev-only phone_timing telemetry for edge swipes is silent when off and logs typed outcomes when on", async t => {
  const off = await openHarness(t, { phoneTiming: false, resetTelemetry: true, connected: true })
  if (!off) return
  await off.swipePoints(straight(206, 792, 460, 10), 180)
  assert.equal(off.postedTimings.length, 0, "switch off must send nothing")

  const on = await openHarness(t, { phoneTiming: true, resetTelemetry: true, connected: true })
  if (!on) return
  await on.swipePoints([[120, 792], [240, 788]], 180) // sideways
  await on.swipePoints(straight(206, 792, 774, 6), 240) // short
  await on.swipePoints(straight(206, 792, 620, 8), 180, { cancel: true }) // cancelled
  await on.swipePoints(sidewaysThenUp(206, 792, 30, 460), 200) // home_sent
  await on.reset()
  await on.swipePoints(straight(206, 12, 180, 10), 200) // quick_opened
  const edgeReports = on.postedTimings.filter(r => r && (r.surface === "home_edge" || r.surface === "status_bar"))
  assert.deepEqual(
    edgeReports.map(r => [r.surface, r.outcome]),
    [
      ["home_edge", "sideways"],
      ["home_edge", "short"],
      ["home_edge", "cancelled"],
      ["home_edge", "home_sent"],
      ["status_bar", "quick_opened"],
    ],
  )
  for (const r of edgeReports) {
    assert.equal(Number.isInteger(r.upward_px), true)
    assert.equal(Number.isInteger(r.sideways_px), true)
    assert.equal(Number.isInteger(r.duration_ms), true)
  }
})
