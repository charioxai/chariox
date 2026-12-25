// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2405: real-browser touch tests verifying home swipe, top pull, back movement, cancelled drags,
// and desktop isolation across Browser page list and other App-opened phone overlays/sheets/panels.
import assert from "node:assert/strict"
import { existsSync, readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const origin = "http://127.0.0.1:4175"

const phoneEntry = `
import { createDataStore, startNavigator } from "@chariox/terminal-domain"
import { defaultLook } from "@chariox/terminal-os-model"
import { startTerminalOs } from "@chariox/ui-shell"
import { FakeKernel, id, memoryResourcePersistence, memoryStorage } from "@chariox/ui-shell/terminal-os/shell-test-support"

const phone = new FakeKernel(id("phone-1"))
const data = createDataStore({ principal: "person-1", persistence: memoryResourcePersistence() })
const entries = [{ kernelId: id("phone-1"), displayName: "Phone", machineId: "phone", machineName: "phone", issuer: "cloud", presence: "online" }]
const navigator = startNavigator({ directory: { list: async () => entries, onChanged: () => () => {} }, openKernelLink: () => phone, data, now: () => Date.now() })
const look = defaultLook()

const tabs = [
  { tab_id: "tab-1", document_id: "doc-1", title: "Example One", url: "https://example.com/", loading: false, can_go_back: false, can_go_forward: false },
  { tab_id: "tab-2", document_id: "doc-2", title: "News Two", url: "https://news.example/", loading: false, can_go_back: true, can_go_forward: false },
]

globalThis.__browserCommands = []
const fakeBrowserClient = {
  localDaemonProtocolVersion: 1100,
  onNotification: () => () => {},
  onStatus: fn => { fn({ state: "ready" }); return () => {} },
  send: async req => {
    const cmd = req?.KernelBrowser?.command
    if (cmd) globalThis.__browserCommands.push(cmd.op)
    if (cmd?.op === "vault_logins" || cmd?.op === "list_vault_logins") {
      return { KernelBrowser: { result: { logins: [{ id: "login-1", label: "Example Account" }] } } }
    }
    return { KernelBrowser: { result: { generation: 1, tab_id: "tab-1", tabs } } }
  },
  close: async () => {},
}

const roomBrowser = {
  open: () => ({ client: Promise.resolve(fakeBrowserClient), close: async () => {} }),
}

startTerminalOs(document, {
  look: { current: () => look, subscribe: () => () => {}, writable: () => false, set: async () => {} },
  identity: { principal: async () => "person-1", lastPrincipal: () => null, userId: () => null },
  storage: memoryStorage(),
  navigator,
  data,
  localKernelId: id("phone-1"),
  roomBrowser,
})
phone.setStatus({ state: "ready", protocol: 1100 })
const push = (area, result) => phone.emit({ event: "kernel_resource_changed", resource: area ? "device_area" : "device_areas", params: area ? { area } : {}, revision: JSON.stringify(result), body: { snapshot: { data: { result } } } })
push("", { op: "areas", areas: [{ area: "network", availability: { state: "available", service: "chariox" } }, { area: "power", availability: { state: "available", service: "chariox" } }] })
`

const wire = join(import.meta.dirname, "../kernel/tests/client-wire")
const nodeModules = {
  name: "node-modules",
  setup(bundler) {
    bundler.onResolve({ filter: /^(jsdom|node:.*)$/ }, ({ path }) => ({ path, namespace: "node-modules" }))
    bundler.onLoad({ filter: /.*/, namespace: "node-modules" }, ({ path }) => ({
      contents: path === "node:fs"
        ? `const files = ${JSON.stringify(Object.fromEntries(readdirSync(wire).filter(name => name.endsWith(".json")).map(name => [name, readFileSync(join(wire, name), "utf8")])))}; export const readFileSync = url => files[String(url).split("/").pop()]`
        : path === "jsdom" ? "export class JSDOM {}" : "const none = () => {}; export default none; export { none as ok, none as equal, none as deepEqual, none as strictEqual }",
    }))
  },
}

let cachedBundle = null
const getBundle = () => cachedBundle ??= build({
  stdin: { contents: phoneEntry, resolveDir: join(import.meta.dirname, "../../packages/ui-shell") },
  bundle: true,
  write: false,
  format: "esm",
  platform: "browser",
  target: "es2022",
  plugins: [nodeModules],
  loader: { ".woff2": "dataurl" },
  define: { "import.meta.url": JSON.stringify(origin + "/client.js"), "process.env.NODE_ENV": '"production"' },
}).then(result => result.outputFiles[0].text)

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

async function openShell(t, { desktop = false } = {}) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const context = await browser.newContext(desktop
    ? { viewport: { width: 1280, height: 800 }, isMobile: false, hasTouch: false }
    : { viewport: { width: 412, height: 869 }, isMobile: true, hasTouch: true })
  const page = await context.newPage()
  const errors = []
  page.on("pageerror", error => errors.push(error.message))
  t.after(() => assert.deepEqual(errors, []))
  await page.route("**/*", route => route.request().resourceType() === "document"
    ? route.fulfill({ contentType: "text/html", body: '<!doctype html><meta name="viewport" content="width=device-width"><style>html,body{margin:0;height:100%}</style><div id="app"></div>' })
    : route.fulfill({ status: 404, body: "" }))
  const url = desktop ? `${origin}/terminal` : `${origin}/terminal?kiosk=1&top_inset=32&machine=phone-1`
  await page.goto(url)
  await page.addScriptTag({ type: "module", content: await getBundle() })
  if (!desktop) await page.locator(".phone-status-bar").waitFor({ timeout: 10000 })
  await page.locator('[data-dock-item="browser"]').waitFor({ timeout: 10000 })
  await page.waitForTimeout(300)
  const cdp = await context.newCDPSession(page)

  async function swipePoints(points, durMs = 180, { cancel = false, holdEndMs = 12 } = {}) {
    const stepMs = Math.max(4, Math.round(durMs / Math.max(1, points.length - 1)))
    const pt = (x, y) => ({ x, y, radiusX: 10, radiusY: 10, force: 1, id: 1 })
    await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [pt(points[0][0], points[0][1])] })
    for (let i = 1; i < points.length; i++) {
      await page.waitForTimeout(stepMs)
      await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [pt(points[i][0], points[i][1])] })
    }
    if (holdEndMs > 0) await page.waitForTimeout(holdEndMs)
    await cdp.send("Input.dispatchTouchEvent", { type: cancel ? "touchCancel" : "touchEnd", touchPoints: cancel ? [] : [pt(points.at(-1)[0], points.at(-1)[1])] })
    await page.waitForTimeout(280)
  }

  async function state() {
    return page.evaluate(() => {
      const host = document.querySelector(".terminal-os")
      const shell = document.querySelector(".shell")
      const edge = document.querySelector(".phone-home-edge")
      const topAtBottom = document.elementsFromPoint(206, 862)[0]
      return {
        inWindow: host?.dataset?.phoneWindow === "true",
        shellWindow: shell?.dataset?.phoneWindow === "true",
        phoneOverlay: host?.dataset?.phoneOverlay === "true",
        edgeVisible: edge ? getComputedStyle(edge).display !== "none" : false,
        edgeOnTop: Boolean(topAtBottom?.classList?.contains("phone-home-edge")),
        tabsOpen: Boolean(document.querySelector(".shell-overlay:not([hidden]):not([data-leaving]) > .phone-browser-pages")),
        vaultOpen: Boolean(document.querySelector(".shell-overlay:not([hidden]):not([data-leaving]) > .phone-browser-logins")),
        switcherOpen: Boolean(document.querySelector(".shell-overlay:not([hidden]):not([data-leaving]):not([data-phone-prewarm='true']) > .phone-switcher")),
        roomMenuOpen: Boolean(document.querySelector(".shell-overlay:not([hidden]):not([data-leaving]) > .phone-room-menu")),
        roomMenuAgentsOpen: Boolean(document.querySelector(".shell-overlay:not([hidden]):not([data-leaving]) > .phone-room-menu [aria-label='Room agents']")),
        barMenuOpen: Boolean(document.querySelector(".phone-bar-menu")),
        startOpen: Boolean(document.querySelector(".agents-panel[data-phone-start-panel]:not([data-leaving])")),
        quickOpen: Boolean(document.querySelector("dialog.phone-quick[open]:not([data-leaving])")),
        openOverlays: document.querySelectorAll(".shell-overlay:not([hidden]):not([data-leaving]):not([data-phone-prewarm='true'])").length,
        browserUrl: document.querySelector(".phone-browser-url-text")?.textContent ?? "",
      }
    })
  }

  return { page, swipePoints, state }
}

test("row 2405: home swipe works in one swipe from Browser page list (straight, 30px sideways, 50deg slanted, quick), cancelled swipe leaves list standing, and Browser reopens without reload", async t => {
  const h = await openShell(t)
  if (!h) return
  const { page, swipePoints, state } = h

  await page.locator('[data-dock-item="browser"]').click()
  await page.locator("[data-phone-browser-tabs]").waitFor({ timeout: 5000 })
  await page.waitForTimeout(250)

  // Open page list and verify aborted / reversed swipes leave the sheet standing.
  await page.locator("[data-phone-browser-tabs]").click()
  await page.locator(".phone-browser-pages").waitFor({ timeout: 5000 })
  await page.waitForTimeout(250)

  // Swipe up partway and pull back down to the bottom edge: sheet stays open.
  await swipePoints([[206, 862], [206, 780], [206, 740], [206, 810], [206, 858]], 260)
  let st = await state()
  assert.equal(st.tabsOpen, true, "swipe that goes back down must leave Browser page list standing")
  assert.equal(st.inWindow, true, "swipe that goes back down must stay in Browser")
  assert.equal(st.phoneOverlay, true, "data-phone-overlay stays set while sheet remains open")

  // Cancelled touch mid-swipe: sheet stays open.
  await swipePoints(straight(206, 862, 680, 6), 180, { cancel: true })
  st = await state()
  assert.equal(st.tabsOpen, true, "cancelled swipe must leave Browser page list standing")
  assert.equal(st.inWindow, true, "cancelled swipe must stay in Browser")

  // Quick flick upward over the page list also goes home cleanly
  const cases = [
    ["quick flick", [[206, 862], [206, 818], [206, 780]], 40, { holdEndMs: 0 }],
    ["straight fast", straight(206, 862, 520), 140],
    ["straight slow", straight(206, 862, 520), 380],
    ["30px right then up fast", sidewaysThenUp(206, 862, 30, 520), 140],
    ["30px left then up slow", sidewaysThenUp(206, 862, -30, 520), 380],
    ["50deg right then up fast", slant50ThenUp(206, 862, 1, 520), 140],
    ["50deg left then up slow", slant50ThenUp(206, 862, -1, 520), 380],
  ]

  let firstCase = true
  for (const [label, pts, dur, opts] of cases) {
    if (!firstCase) {
      await page.locator('[data-dock-item="browser"]').click()
      await page.locator("[data-phone-browser-tabs]").waitFor({ timeout: 5000 })
      await page.locator("[data-phone-browser-tabs]").click()
      await page.locator(".phone-browser-pages").waitFor({ timeout: 5000 })
      await page.waitForTimeout(250)
    }
    firstCase = false

    const openSt = await state()
    assert.equal(openSt.tabsOpen, true, `${label}: Browser page list should be open`)
    assert.equal(openSt.phoneOverlay, true, `${label}: host must mark data-phone-overlay="true" while page list is open`)
    assert.equal(openSt.edgeVisible, true, `${label}: home edge must be visible`)
    assert.equal(openSt.edgeOnTop, true, `${label}: home edge must be topmost at bottom edge`)

    const commandsBefore = await page.evaluate(() => globalThis.__browserCommands.length)
    await swipePoints(pts, dur, opts)
    const homeSt = await state()
    assert.equal(homeSt.inWindow, false, `${label}: home swipe must return to Desk in one swipe`)
    assert.equal(homeSt.shellWindow, false, `${label}: shell must clear data-phone-window`)
    assert.equal(homeSt.tabsOpen, false, `${label}: home swipe must close Browser page list`)
    assert.equal(homeSt.phoneOverlay, false, `${label}: data-phone-overlay must clear on Desk`)
    assert.equal(homeSt.openOverlays, 0, `${label}: no overlay should remain open over Desk`)

    // Reopen Browser from Desk on the last case and verify no reload / navigation ran.
    if (label === cases.at(-1)[0]) {
      await page.locator('[data-dock-item="browser"]').click()
      await page.locator("[data-phone-browser-tabs]").waitFor({ timeout: 5000 })
      await page.waitForTimeout(200)
      const backSt = await state()
      const newCommands = await page.evaluate(n => globalThis.__browserCommands.slice(n), commandsBefore)
      assert.equal(backSt.inWindow, true, "reopening Browser focuses the Browser window")
      assert.equal(backSt.tabsOpen, false, "reopening Browser does not show the dismissed page list")
      assert.equal(backSt.browserUrl, "example.com", "Browser keeps the same page URL")
      assert.equal(newCommands.some(op => op === "open" || op === "navigate" || op === "reload"), false, `Browser must not reload on return (saw ${JSON.stringify(newCommands)})`)
    }
  }
})

test("row 2405: top pull opens Quick Settings and back movement closes Browser page list without leaving Browser", async t => {
  const h = await openShell(t)
  if (!h) return
  const { page, swipePoints, state } = h

  await page.locator('[data-dock-item="browser"]').click()
  await page.locator("[data-phone-browser-tabs]").waitFor({ timeout: 5000 })
  await page.locator("[data-phone-browser-tabs]").click()
  await page.locator(".phone-browser-pages").waitFor({ timeout: 5000 })
  await page.waitForTimeout(250)

  // Pull from top status bar -> Quick Settings opens cleanly over the list
  await swipePoints(straight(206, 12, 220), 200)
  let st = await state()
  assert.equal(st.quickOpen, true, "pull from top status bar must open Quick Settings over page list")

  // Swipe up on Quick Settings dialog to close it (stays on page list)
  await swipePoints(straight(206, 300, 100), 180)
  st = await state()
  assert.equal(st.quickOpen, false, "Quick Settings closes on upward swipe")
  assert.equal(st.tabsOpen, true, "page list stays underneath after Quick Settings closes")

  // Back movement closes the page list while staying in Browser
  await page.evaluate(() => window.history.back())
  await page.waitForTimeout(300)
  st = await state()
  assert.equal(st.tabsOpen, false, "back movement closes Browser page list")
  assert.equal(st.inWindow, true, "back movement stays in Browser window")
  assert.equal(st.phoneOverlay, false, "data-phone-overlay clears once page list closes")
})

test("row 2405: Fill from Vault, Start panel on Desk, Window Switcher, PhoneBar dropdowns, and PhoneRoomMenu (including Agents subview) all mark overlay and dismiss on home swipe", async t => {
  const h = await openShell(t)
  if (!h) return
  const { page, swipePoints, state } = h

  // 1. Nested Browser Fill from Vault sheet inside Browser page list
  await page.locator('[data-dock-item="browser"]').click()
  await page.locator("[data-phone-browser-tabs]").waitFor({ timeout: 5000 })
  await page.waitForTimeout(200)
  await page.locator("[data-phone-browser-tabs]").click()
  await page.locator(".phone-browser-pages").waitFor({ timeout: 5000 })
  await page.locator(".phone-browser-pages [aria-label='Fill from Vault']").click()
  await page.locator(".phone-browser-logins").waitFor({ timeout: 5000 })
  await page.waitForTimeout(250)
  let st = await state()
  assert.equal(st.vaultOpen, true, "Fill from Vault opens")
  assert.equal(st.phoneOverlay, true, "data-phone-overlay is true while Fill from Vault is open")
  assert.equal(st.edgeOnTop, true, "home edge is topmost over Fill from Vault")
  await swipePoints(straight(206, 862, 520), 160)
  st = await state()
  assert.equal(st.inWindow, false, "home swipe from Fill from Vault returns to Desk")
  assert.equal(st.vaultOpen, false, "Fill from Vault closes on home swipe")
  assert.equal(st.tabsOpen, false, "parent Browser page list also closes on home swipe")
  assert.equal(st.phoneOverlay, false, "data-phone-overlay clears")

  // 2. PhoneBar non-PhoneSheet "window" dropdown in Browser (both straight and 30px sideways-then-up home swipes)
  for (const [label, pts] of [
    ["straight", straight(206, 862, 520)],
    ["30px sideways then up", sidewaysThenUp(206, 862, 30, 520)],
  ]) {
    await page.locator('[data-dock-item="browser"]').click()
    await page.locator(".phone-fold-trigger").waitFor({ timeout: 5000 })
    await page.locator(".phone-fold-trigger").click()
    await page.locator(".phone-bar-menu").waitFor({ timeout: 5000 })
    await page.waitForTimeout(200)
    st = await state()
    assert.equal(st.barMenuOpen, true, `${label}: PhoneBar window dropdown opens`)
    assert.equal(st.phoneOverlay, true, `${label}: PhoneBar window dropdown sets data-phone-overlay`)
    assert.equal(st.edgeVisible, true, `${label}: home edge is visible over PhoneBar window dropdown`)
    assert.equal(st.edgeOnTop, true, `${label}: home edge is topmost over PhoneBar window dropdown`)
    await swipePoints(pts, 160)
    st = await state()
    assert.equal(st.inWindow, false, `${label}: home swipe from PhoneBar window dropdown returns to Desk`)
    assert.equal(st.barMenuOpen, false, `${label}: PhoneBar window dropdown closes on home swipe`)
    assert.equal(st.phoneOverlay, false, `${label}: data-phone-overlay clears after PhoneBar window dropdown closes`)
  }

  // 3. PhoneBar non-PhoneSheet "more" dropdown opened on Desk (no window open)
  await page.locator('[data-phone-local="desk-more"]').click()
  await page.locator(".phone-bar-menu").waitFor({ timeout: 5000 })
  await page.waitForTimeout(200)
  st = await state()
  assert.equal(st.barMenuOpen, true, "PhoneBar Desk More dropdown opens")
  assert.equal(st.phoneOverlay, true, "PhoneBar Desk More dropdown sets data-phone-overlay")
  assert.equal(st.edgeVisible, true, "home edge is visible over PhoneBar Desk More dropdown")
  await swipePoints(sidewaysThenUp(206, 862, -30, 520), 160)
  st = await state()
  assert.equal(st.barMenuOpen, false, "home swipe closes PhoneBar Desk More dropdown")
  assert.equal(st.phoneOverlay, false, "data-phone-overlay clears after PhoneBar Desk More dropdown closes")

  // 4. PhoneRoomMenu opened in a Room and navigated into its nested Agents subview (exercises onHome)
  await page.locator('[data-desktop-tile-key="room:phone-1:room-1"] .desktop-tile-open').click()
  await page.locator('[data-phone-local="window-menu"]').waitFor({ timeout: 5000 })
  await page.waitForTimeout(250)
  await page.locator('[data-phone-local="window-menu"]').click()
  await page.locator(".phone-room-menu").waitFor({ timeout: 5000 })
  await page.locator("[data-phone-room-agents]").click()
  await page.locator(".phone-room-menu [aria-label='Room agents']").waitFor({ timeout: 5000 })
  await page.waitForTimeout(250)
  st = await state()
  assert.equal(st.roomMenuOpen, true, "PhoneRoomMenu opens")
  assert.equal(st.roomMenuAgentsOpen, true, "PhoneRoomMenu enters nested Agents subview")
  assert.equal(st.phoneOverlay, true, "PhoneRoomMenu sets data-phone-overlay")
  assert.equal(st.edgeOnTop, true, "home edge is topmost over PhoneRoomMenu")
  await swipePoints(sidewaysThenUp(206, 862, 30, 520), 160)
  st = await state()
  assert.equal(st.inWindow, false, "home swipe from PhoneRoomMenu Agents subview returns to Desk")
  assert.equal(st.roomMenuOpen, false, "PhoneRoomMenu closes completely on home swipe (not stuck at root level)")
  assert.equal(st.phoneOverlay, false, "data-phone-overlay clears after PhoneRoomMenu closes")

  // 5. Start / Agents panel opened on Desk (no window open -> relies on data-phone-overlay to show home bar!)
  await page.locator("[data-dock-start]").click()
  await page.locator(".agents-panel[data-phone-start-panel]").waitFor({ timeout: 5000 })
  await page.waitForTimeout(250)
  st = await state()
  assert.equal(st.startOpen, true, "Start panel opens on Desk")
  assert.equal(st.phoneOverlay, true, "Start panel sets data-phone-overlay on Desk")
  assert.equal(st.edgeVisible, true, "home edge is visible over Start panel even on Desk")
  assert.equal(st.edgeOnTop, true, "home edge is topmost over Start panel")
  await swipePoints(straight(206, 862, 520), 160)
  st = await state()
  assert.equal(st.startOpen, false, "home swipe closes Start panel")
  assert.equal(st.phoneOverlay, false, "data-phone-overlay clears after closing Start panel")

  // 6. PhoneWindowSwitcher opened from Desk top bar
  await page.locator('.phone-bar [data-action="window-switcher"]').click()
  await page.locator(".phone-switcher").waitFor({ timeout: 5000 })
  await page.waitForTimeout(250)
  st = await state()
  assert.equal(st.switcherOpen, true, "Window Switcher opens")
  assert.equal(st.phoneOverlay, true, "Window Switcher sets data-phone-overlay")
  assert.equal(st.edgeVisible, true, "home edge is visible over Window Switcher")
  assert.equal(st.edgeOnTop, true, "home edge is topmost over Window Switcher")
  await swipePoints(straight(206, 862, 520), 160)
  st = await state()
  assert.equal(st.switcherOpen, false, "home swipe closes Window Switcher")
  assert.equal(st.phoneOverlay, false, "data-phone-overlay clears after closing Window Switcher")
})

test("row 2405: desktop overlays remain unchanged and never set data-phone-overlay", async t => {
  const h = await openShell(t, { desktop: true })
  if (!h) return
  const { page } = h
  await page.locator('[data-dock-item="apps"]').click()
  await page.locator(".apps-launcher-sheet").waitFor({ timeout: 5000 })
  const marked = await page.evaluate(() => document.querySelector(".terminal-os")?.getAttribute("data-phone-overlay"))
  assert.equal(marked, null, "desktop overlay must not set data-phone-overlay")
  await page.keyboard.press("Escape")
  await page.locator(".apps-launcher-sheet").waitFor({ state: "detached", timeout: 5000 })
})
