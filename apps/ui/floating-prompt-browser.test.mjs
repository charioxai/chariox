// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2924: real-Chromium verification for desktop hidden-prompt late-chunk loading,
// focus after inert/display:none lifts, slow-line typing ("hi there" with a button focused),
// paste, dead-key composition, modal/question-card dismissal, page-field isolation, and phone zero-fetch.
import assert from "node:assert/strict"
import { existsSync, readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import test, { after, before } from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"

const executablePath = [
  process.env.CHROME_PATH,
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
  chromium.executablePath(),
].find(path => path && existsSync(path))

const origin = "http://127.0.0.1:4176"

const entrySource = `
import { createDataStore, DictationRecorderError, personInboxResource, startNavigator } from "@chariox/terminal-domain"
import { defaultLook } from "@chariox/terminal-os-model"
import { startTerminalOs } from "@chariox/ui-shell"
import { FakeKernel, id, memoryResourcePersistence, memoryStorage } from "@chariox/ui-shell/terminal-os/shell-test-support"

const params = new URLSearchParams(location.search)
const hiddenInit = params.get("hidden") === "1"
const delayIdentityMs = Number(params.get("delayIdentity") || "0")
const throwDraftStorage = params.get("storageThrow") === "1"

const kernel = new FakeKernel(id("desk-1"))
globalThis.__kernelRequests = kernel.requests
let uiCallSeq = 0
globalThis.__agentHidePrompt = hidden => {
  uiCallSeq += 1
  const reg = [...kernel.requests].reverse().find(r => "RegisterUiSurface" in r)
  const surfaceId = reg ? "uis-1" : "uis-1"
  kernel.emit({
    event: "ui_action_requested",
    surface_id: surfaceId,
    call_id: "uic-hide-" + uiCallSeq,
    agent: { id: "agent-1", name: "Ada", colour: "violet" },
    action: "prompt.hide",
    input: { hidden },
    deadline_ms: 20_000,
  })
}
kernel.userConfig = { provider: "codex", model: "demo-model", effort: "high" }
const origSend = kernel.send.bind(kernel)
kernel.send = async command => {
  const refusal = globalThis.__refuseNextSend
  if (refusal && (command.type === "SendPrompt" || command.type === "CreateSession")) {
    globalThis.__refuseNextSend = null
    throw new Error(refusal)
  }
  return origSend(command)
}
const data = createDataStore({ principal: "person-1", persistence: memoryResourcePersistence() })
const entries = [{ kernelId: id("desk-1"), displayName: "Desk", machineId: "desk", machineName: "desk", issuer: "cloud", presence: "online" }]
const navigator = startNavigator({ directory: { list: async () => entries, onChanged: () => () => {} }, openKernelLink: () => kernel, data, now: () => Date.now() })
const baseStorage = memoryStorage()
if (hiddenInit) baseStorage.write({ name: "chariox.os.v1.desktop-prompt.person-1", parse: v => v, serialize: v => v }, "hidden")
const storage = throwDraftStorage
  ? {
      read: key => baseStorage.read(key),
      write: (key, value) => {
        if (!String(key?.name ?? "").includes("desktop-prompt")) return { saved: false, unavailable: true, reason: "Storage unavailable" }
        return baseStorage.write(key, value)
      },
      remove: key => baseStorage.remove(key),
      subscribe: (key, fn) => baseStorage.subscribe(key, fn),
    }
  : baseStorage
const look = defaultLook()

globalThis.__initCloseSignals = 0
document.addEventListener("chariox:floating-prompt-closed", () => { globalThis.__initCloseSignals += 1 }, true)

startTerminalOs(document, {
  look: { current: () => look, subscribe: () => () => {}, writable: () => false, set: async () => {} },
  identity: {
    principal: () => delayIdentityMs > 0
      ? new Promise(resolve => setTimeout(() => resolve("person-1"), delayIdentityMs))
      : Promise.resolve("person-1"),
    lastPrincipal: () => null,
    userId: () => null,
  },
  storage,
  navigator,
  data,
  localKernelId: id("desk-1"),
  dictation: {
    async begin(_onPcm, _onLevel, events) {
      if (globalThis.__liveDictation) {
        events?.onAudioPiece?.()
        return {
          async stop() { return new Uint8Array(16_000 * 2).fill(3) },
          abort() { globalThis.__dictationAborted = true },
        }
      }
      throw new DictationRecorderError(globalThis.__dictationFailure || "denied")
    },
  },
})
kernel.setStatus({ state: "ready", protocol: 1144 })
let qRev = 0
globalThis.__emitQuestionCard = () => {
  qRev += 1
  const sanitized = personInboxResource.sanitize({
    mutes: [],
    cards: [{
      card_id: "card-q-1",
      session_id: "room-1",
      snoozed_until_ms: null,
      delivery: "banner_and_sound",
      origin: { kind: "room_agent", label: "Ada" },
      body: {
        needs_you: {
          interaction: {
            surface: "card",
            card_type: "Question",
            id: "int-live-1",
            kind: "choice",
            level: "info",
            title: "Invented question",
            message: "Which colour for the fence?",
            requested_at_ms: Date.now(),
            choices: [{ id: "blue", label: "Blue", style: "primary" }],
          },
        },
      },
    }],
  })
  if (sanitized) data.put(personInboxResource, id("desk-1"), undefined, sanitized, { revision: "rev-q-" + qRev })
}
globalThis.__clearQuestionCard = () => {
  qRev += 1
  const sanitized = personInboxResource.sanitize({ mutes: [], cards: [] })
  if (sanitized) data.put(personInboxResource, id("desk-1"), undefined, sanitized, { revision: "rev-q-" + qRev })
}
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

let cachedFiles = null
async function getBuiltFiles() {
  if (cachedFiles) return cachedFiles
  const outdir = "/tmp/r2924-browser-test-out"
  const res = await build({
    stdin: { contents: entrySource, resolveDir: join(import.meta.dirname, "../../packages/ui-shell") },
    bundle: true,
    splitting: true,
    write: false,
    outdir,
    format: "esm",
    platform: "browser",
    target: "es2022",
    loader: { ".woff2": "dataurl" },
    define: { "import.meta.url": JSON.stringify(origin + "/stdin.js"), "process.env.NODE_ENV": '"production"' },
    plugins: [nodeModules],
  })
  const map = new Map()
  let lateChunkName = null
  for (const file of res.outputFiles) {
    const rel = file.path.slice(outdir.length + 1)
    map.set(rel, file.text)
    if (rel !== "stdin.js" && (file.text.includes("data-desktop-floating-valign") || file.text.includes("prompt-restore-toggle:hover"))) {
      lateChunkName = rel
    }
  }
  assert.ok(lateChunkName, "floating-prompt-runtime must split into its own lazy chunk")
  cachedFiles = { map, lateChunkName }
  return cachedFiles
}

async function openHarness(browser, { viewport = { width: 1440, height: 900 }, hidden = true, delayLateMs = 0, failLate = false, delayIdentityMs = 0, storageThrow = false, initScript = null } = {}) {
  const { map, lateChunkName } = await getBuiltFiles()
  const context = await browser.newContext({ viewport })
  const page = await context.newPage()
  if (initScript) await page.addInitScript(initScript)
  const requestedChunks = []
  const errors = []
  let releaseLate = null
  const lateGate = delayLateMs === "manual"
    ? new Promise(resolve => { releaseLate = resolve })
    : null
  page.on("pageerror", error => errors.push(error.message))
  await page.route("**/*", async route => {
    const url = new URL(route.request().url())
    if (url.origin !== origin) return route.abort()
    if (url.pathname === "/app") {
      return route.fulfill({
        contentType: "text/html",
        body: `<!doctype html><html data-theme="light"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width"><style>html,body{margin:0;height:100%}</style></head><body><div id="app"></div><script type="module" src="/stdin.js"></script></body></html>`,
      })
    }
    const rel = url.pathname.replace(/^\//, "")
    const body = map.get(rel)
    if (body === undefined) return route.abort()
    requestedChunks.push(rel)
    if (rel === lateChunkName) {
      if (lateGate) await lateGate
      else if (delayLateMs > 0) await new Promise(resolve => setTimeout(resolve, delayLateMs))
      if (failLate) return route.abort("failed")
    }
    return route.fulfill({ contentType: "text/javascript; charset=utf-8", body })
  })
  const query = `?hidden=${hidden ? "1" : "0"}&delayIdentity=${delayIdentityMs}${storageThrow ? "&storageThrow=1" : ""}`
  await page.goto(`${origin}/app${query}`)
  return { context, page, requestedChunks, errors, lateChunkName, releaseLate: () => releaseLate?.() }
}

let sharedBrowser = null

before(async () => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return
  assert.ok(executablePath)
  sharedBrowser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
})

after(async () => {
  await sharedBrowser?.close()
  sharedBrowser = null
})

function browserTest(name, fn) {
  test(name, { timeout: 60_000 }, async t => {
    if (!sharedBrowser) return t.skip("No local browser installed")
    await fn(sharedBrowser, t)
  })
}

browserTest("row 2924: 1. slow floating package: ordinary bar stays shown while loading/typing with focused button, then hides once empty and left", async (browser, t) => {
  const h = await openHarness(browser, { hidden: true, delayLateMs: "manual" })
  t.after(() => h.context.close())
  await h.page.locator('html[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 8000 })
  await h.page.evaluate(() => {
    const btn = document.createElement("button")
    btn.id = "under-btn"
    btn.textContent = "Under button"
    window.__btnClicks = 0
    btn.addEventListener("click", () => { window.__btnClicks += 1 })
    document.body.append(btn)
    btn.focus()
  })
  await h.page.keyboard.type("hi there")
  // While the floating package has not arrived yet, the ordinary shown bar handles typing directly (no stand-in sink).
  assert.equal(await h.page.locator("[data-prompt-bar]").getAttribute("data-desktop-hidden"), null)
  assert.equal(await h.page.locator(".prompt-pending-sink").count(), 0)
  assert.equal(await h.page.evaluate(() => window.__btnClicks), 0, "Space while typing must not click the focused button")

  h.releaseLate()
  await h.page.waitForTimeout(120)

  const afterLoad = await h.page.evaluate(() => {
    const ta = document.querySelector("[data-prompt-input]")
    const box = document.querySelector(".prompt-box")
    return {
      value: ta?.value,
      activeIsPrompt: document.activeElement === ta,
      activeTag: document.activeElement?.tagName,
      boxInert: box?.hasAttribute("inert"),
      hiddenAttr: document.querySelector("[data-prompt-bar]")?.getAttribute("data-desktop-hidden"),
      btnClicks: window.__btnClicks,
    }
  })
  assert.equal(afterLoad.hiddenAttr, null, "bar must stay shown while person is actively typing when chunk arrives")
  assert.equal(afterLoad.value, "hi there", "every typed letter including Space must stay intact")
  assert.equal(afterLoad.btnClicks, 0, "underlying button must stay unclicked")
  assert.equal(afterLoad.boxInert, false)
  assert.equal(afterLoad.activeIsPrompt, true, `real prompt textarea must keep focus (activeElement was ${afterLoad.activeTag})`)

  // Used bar stays shown as an ordinary bar until Hide is explicitly pressed.
  await h.page.keyboard.type("!")
  assert.equal(await h.page.locator("[data-prompt-input]").inputValue(), "hi there!")
  await h.page.keyboard.press("Control+a")
  await h.page.keyboard.press("Backspace")
  await h.page.evaluate(() => { document.querySelector("[data-prompt-input]")?.blur() })
  await h.page.waitForTimeout(80)
  assert.equal(await h.page.locator("[data-prompt-bar]").getAttribute("data-desktop-hidden"), null, "used bar stays shown until explicit Hide")
  await h.page.locator("[data-action='hide-prompt-bar']").click()
  await h.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 5000 })
  assert.equal(await h.page.locator("[data-prompt-bar]").getAttribute("data-desktop-floating"), "false")
  assert.deepEqual(h.errors, [])
})

browserTest("row 2924: 2. slow floating package: Ctrl+V paste keeps pasted text directly in ordinary textarea", async (browser, t) => {
  const h = await openHarness(browser, { hidden: true, delayLateMs: "manual" })
  t.after(() => h.context.close())
  await h.context.grantPermissions(["clipboard-read", "clipboard-write"], { origin })
  await h.page.locator('html[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 8000 })
  await h.page.evaluate(async () => {
    await navigator.clipboard.writeText("pasted text")
    const btn = document.createElement("button")
    btn.id = "paste-btn"
    btn.textContent = "Focus"
    document.body.append(btn)
    btn.focus()
  })
  await h.page.keyboard.press("Control+v")
  await h.page.waitForTimeout(40)
  h.releaseLate()
  await h.page.waitForTimeout(120)
  assert.equal(await h.page.locator("[data-prompt-input]").inputValue(), "pasted text", "Ctrl+V paste during slow floating-package load must keep pasted text")
  assert.equal(await h.page.locator("[data-prompt-bar]").getAttribute("data-desktop-hidden"), null, "bar stays shown while pasted text stands in it")
  assert.deepEqual(h.errors, [])
})

browserTest("row 2924: 2b. slow floating package: paste between words keeps 'one mid two'", async (browser, t) => {
  const h = await openHarness(browser, { hidden: true, delayLateMs: "manual" })
  t.after(() => h.context.close())
  await h.context.grantPermissions(["clipboard-read", "clipboard-write"], { origin })
  await h.page.locator('html[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 8000 })
  await h.page.evaluate(async () => { await navigator.clipboard.writeText("mid") })
  await h.page.keyboard.type("one ")
  await h.page.keyboard.press("Control+v")
  await h.page.keyboard.type(" two")
  h.releaseLate()
  await h.page.waitForTimeout(120)
  assert.equal(await h.page.locator("[data-prompt-input]").inputValue(), "one mid two", "paste between words during slow load must keep full text")
  assert.deepEqual(h.errors, [])
})

browserTest("row 2924: 3b. slow floating package: exact caret, unfinished IME composition, and Undo survive chunk arrival without blur", async (browser, t) => {
  const h = await openHarness(browser, { hidden: true, delayLateMs: "manual" })
  t.after(() => h.context.close())
  await h.page.locator('html[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 8000 })
  await h.page.keyboard.type("ab")
  await h.page.keyboard.press("ArrowLeft")
  const cdp = await h.context.newCDPSession(h.page)
  await cdp.send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "Dead", code: "Quote" })
  await cdp.send("Input.imeSetComposition", { text: "´", selectionStart: 1, selectionEnd: 1 })
  h.releaseLate()
  await h.page.waitForTimeout(120)
  await cdp.send("Input.insertText", { text: "á" })
  await cdp.send("Input.dispatchKeyEvent", { type: "keyUp", key: "a", code: "KeyA" })
  await h.page.waitForTimeout(80)
  const state = await h.page.evaluate(() => {
    const ta = document.querySelector("[data-prompt-input]")
    return {
      value: ta?.value,
      start: ta?.selectionStart,
      end: ta?.selectionEnd,
      focused: document.activeElement === ta,
      hidden: document.querySelector("[data-prompt-bar]")?.getAttribute("data-desktop-hidden"),
    }
  })
  assert.equal(state.hidden, null, "bar stays shown across chunk arrival during IME composition")
  assert.equal(state.value, "aáb", "unfinished IME composition across chunk arrival must not be lost")
  assert.equal(state.start, 2, "caret must stay right after composed character, not jump to end")
  assert.equal(state.end, 2)
  assert.equal(state.focused, true, "real prompt textarea must keep focus across chunk arrival")
  await h.page.keyboard.press("Control+z")
  await h.page.waitForTimeout(40)
  assert.notEqual(await h.page.locator("[data-prompt-input]").inputValue(), "aáb", "Ctrl+Z must undo natively in the real textarea")
  assert.deepEqual(h.errors, [])
})

browserTest("row 2924: 7a. slow floating package: choosing a page/search field keeps keys in that field and never steals focus on chunk arrival", async (browser, t) => {
  const h = await openHarness(browser, { hidden: true, delayLateMs: "manual" })
  t.after(() => h.context.close())
  await h.page.locator('html[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 8000 })
  await h.page.keyboard.type("ab")
  await h.page.evaluate(() => {
    const field = document.createElement("input")
    field.id = "chosen-field"
    document.body.append(field)
    field.focus()
  })
  await h.page.keyboard.type("cd")
  h.releaseLate()
  await h.page.waitForTimeout(120)
  const res = await h.page.evaluate(() => ({
    floating: document.querySelector("[data-prompt-bar]")?.getAttribute("data-desktop-floating"),
    fieldVal: document.querySelector("#chosen-field")?.value,
    fieldFocused: document.activeElement?.id === "chosen-field",
    promptVal: document.querySelector("[data-prompt-input]")?.value,
  }))
  assert.notEqual(res.floating, "true", "floating prompt must not open after person chose a page/search field")
  assert.equal(res.fieldVal, "cd", "chosen field must receive all typed keys")
  assert.equal(res.fieldFocused, true, "chosen field must keep focus after floating package arrives")
  assert.equal(res.promptVal, "ab", "earlier prompt draft stays kept without stealing later keys")
  assert.deepEqual(h.errors, [])
})

browserTest("row 2924: 7b. slow floating package: non-editable background window stealing focus reclaims focus and loses zero letters", async (browser, t) => {
  const h = await openHarness(browser, { hidden: true, delayLateMs: "manual" })
  t.after(() => h.context.close())
  await h.page.locator('html[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 8000 })
  await h.page.keyboard.type("ab")
  await h.page.evaluate(() => {
    const bg = document.createElement("div")
    bg.tabIndex = -1
    bg.id = "bg-window"
    document.body.append(bg)
    bg.focus()
  })
  await h.page.keyboard.type("cd")
  h.releaseLate()
  await h.page.waitForTimeout(120)
  const res = await h.page.evaluate(() => {
    const ta = document.querySelector("[data-prompt-input]")
    return { value: ta?.value, focused: document.activeElement === ta }
  })
  assert.equal(res.value, "abcd", "non-editable background window focus steal must not drop letters")
  assert.equal(res.focused, true, "real prompt textarea must hold focus after load")
  assert.deepEqual(h.errors, [])
})

browserTest("row 2924: 3. slow floating package: Dead key / IME composition ('á') keeps composed character", async (browser, t) => {
  const h = await openHarness(browser, { hidden: true, delayLateMs: "manual" })
  t.after(() => h.context.close())
  await h.page.locator('html[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 8000 })
  await h.page.evaluate(() => {
    const btn = document.createElement("button")
    btn.textContent = "Focus"
    document.body.append(btn)
    btn.focus()
  })
  // Simulate OS dead key / IME composition sequence via CDP Input.imeSetComposition / insertText after Dead keydown.
  const cdp = await h.context.newCDPSession(h.page)
  await cdp.send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "Dead", code: "Quote" })
  await cdp.send("Input.imeSetComposition", { text: "´", selectionStart: 1, selectionEnd: 1 })
  await cdp.send("Input.insertText", { text: "á" })
  await cdp.send("Input.dispatchKeyEvent", { type: "keyUp", key: "a", code: "KeyA" })
  h.releaseLate()
  await h.page.waitForTimeout(120)
  assert.equal(await h.page.locator("[data-prompt-input]").inputValue(), "á", "Dead key / IME composition during slow floating-package load must keep 'á'")
  assert.deepEqual(h.errors, [])
})

const watchDockedBarFlash = () => {
  window.__sawVisibleDockedBar = false
  const check = () => {
    const root = document.querySelector("[data-terminal-os]")
    const bar = document.querySelector("[data-prompt-bar]")
    const box = document.querySelector("[data-prompt-bar] > .prompt-box")
    if (!root || !bar || !box) return
    if (getComputedStyle(root).visibility === "hidden") return
    const barStyle = getComputedStyle(bar)
    const boxStyle = getComputedStyle(box)
    if (!(Number.parseFloat(barStyle.opacity) > 0) || !(Number.parseFloat(boxStyle.opacity) > 0)) return
    const r = box.getBoundingClientRect()
    if (r.width > 0 && r.height > 0 && boxStyle.display !== "none" && barStyle.display !== "none") {
      window.__sawVisibleDockedBar = true
    }
  }
  const obs = new MutationObserver(check)
  obs.observe(document, { childList: true, subtree: true, attributes: true, attributeFilter: ["style", "class", "data-desktop-hidden", "data-desktop-hidden-pending", "data-desktop-floating"] })
  const tick = () => { check(); requestAnimationFrame(tick) }
  requestAnimationFrame(tick)
}

async function runNormalSpeedFlashBatch(browser, count, label) {
  let flashes = 0
  for (let i = 0; i < count; i += 1) {
    const h = await openHarness(browser, { hidden: true, delayLateMs: 0, initScript: watchDockedBarFlash })
    try {
      await h.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 5000 })
      await h.page.waitForTimeout(30)
      const saw = await h.page.evaluate(() => Boolean(window.__sawVisibleDockedBar))
      if (saw) flashes += 1
      assert.deepEqual(h.errors, [])
    } finally {
      await h.context.close()
    }
  }
  console.log(`# HIDDEN_BAR_FLASH_COUNT_${label}=${flashes}/${count}`)
  assert.equal(flashes, 0, `hidden bar flashed visibly in ${flashes} of ${count} fresh openings (${label}) at normal speed`)
}

browserTest("row 2924: 11a. hidden bar at normal speed flashes docked bar in 0 of 20 fresh openings (1-20 of 40)", async (browser) => {
  await runNormalSpeedFlashBatch(browser, 20, "11A")
})

browserTest("row 2924: 11b. hidden bar at normal speed flashes docked bar in 0 of 20 fresh openings (21-40 of 40)", async (browser) => {
  await runNormalSpeedFlashBatch(browser, 20, "11B")
})

browserTest("row 2924: 11c. floating part 400 ms late flashes docked bar in 0 of 10 fresh openings", async (browser) => {
  let flashes = 0
  for (let i = 0; i < 10; i += 1) {
    const h = await openHarness(browser, { hidden: true, delayLateMs: 400, initScript: watchDockedBarFlash })
    try {
      if (i === 0) {
        await h.page.locator('html[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 5000 })
        const pending = await h.page.evaluate(() => {
          const bar = document.querySelector("[data-prompt-bar]")
          if (!bar) return null
          const cs = getComputedStyle(bar)
          return {
            hiddenAttr: bar.getAttribute("data-desktop-hidden"),
            pendingAttr: bar.getAttribute("data-desktop-hidden-pending"),
            ariaHidden: bar.getAttribute("aria-hidden"),
            inert: bar.hasAttribute("inert") || Boolean(bar.inert),
            opacity: Number.parseFloat(cs.opacity),
            pointerEvents: cs.pointerEvents,
          }
        })
        assert.ok(pending)
        if (pending.hiddenAttr === null) {
          assert.equal(pending.pendingAttr, "true", "undrawn bar must carry data-desktop-hidden-pending while floating part is 400 ms late")
          assert.equal(pending.ariaHidden, "true", "undrawn bar must stay hidden from screen readers")
          assert.equal(pending.inert, true, "undrawn bar must stay inert to Tab")
          assert.equal(pending.opacity, 0, "undrawn bar must have opacity 0 while floating part is loading")
          assert.equal(pending.pointerEvents, "none", "undrawn bar must not intercept mouse events")
        }
      }
      await h.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 5000 })
      await h.page.waitForTimeout(30)
      const saw = await h.page.evaluate(() => Boolean(window.__sawVisibleDockedBar))
      if (saw) flashes += 1
      const settledPending = await h.page.locator("[data-prompt-bar]").getAttribute("data-desktop-hidden-pending")
      assert.equal(settledPending, null, "pending mark must clear once floating part settles")
      assert.deepEqual(h.errors, [])
    } finally {
      await h.context.close()
    }
  }
  console.log(`# HIDDEN_BAR_FLASH_COUNT_400MS=${flashes}/10`)
  assert.equal(flashes, 0, `hidden bar flashed visibly in ${flashes} of 10 openings with 400 ms delayed floating part`)
})

browserTest("row 2924: 11d. typing at 100 ms while floating part is still loading shows bar immediately with all letters intact", async (browser, t) => {
  const h = await openHarness(browser, { hidden: true, delayLateMs: "manual" })
  t.after(() => h.context.close())
  await h.page.locator('html[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 8000 })
  await h.page.waitForTimeout(100)
  const beforeType = await h.page.evaluate(() => {
    const bar = document.querySelector("[data-prompt-bar]")
    return {
      hiddenAttr: bar?.getAttribute("data-desktop-hidden") ?? null,
      pendingAttr: bar?.getAttribute("data-desktop-hidden-pending") ?? null,
      opacity: bar ? Number.parseFloat(getComputedStyle(bar).opacity) : -1,
    }
  })
  assert.equal(beforeType.hiddenAttr, null)
  assert.equal(beforeType.pendingAttr, "true", "bar stays undrawn at 100 ms while floating part is still loading")
  assert.equal(beforeType.opacity, 0)

  await h.page.keyboard.type("typed early")
  const afterType = await h.page.evaluate(() => {
    const bar = document.querySelector("[data-prompt-bar]")
    const ta = document.querySelector("[data-prompt-input]")
    return {
      hiddenAttr: bar?.getAttribute("data-desktop-hidden") ?? null,
      pendingAttr: bar?.getAttribute("data-desktop-hidden-pending") ?? null,
      inert: Boolean(bar?.hasAttribute("inert") || bar?.inert),
      opacity: bar ? Number.parseFloat(getComputedStyle(bar).opacity) : -1,
      value: ta?.value ?? "",
      focused: document.activeElement === ta,
    }
  })
  assert.equal(afterType.hiddenAttr, null)
  assert.equal(afterType.pendingAttr, null, "typing at 100 ms must reveal the bar immediately")
  assert.equal(afterType.inert, false)
  assert.equal(afterType.opacity, 1)
  assert.equal(afterType.value, "typed early", "no typed letter may be lost")
  assert.equal(afterType.focused, true)

  h.releaseLate()
  await h.page.waitForTimeout(100)
  assert.equal(await h.page.locator("[data-prompt-input]").inputValue(), "typed early")
  assert.equal(await h.page.locator("[data-prompt-bar]").getAttribute("data-desktop-hidden"), null)
  assert.deepEqual(h.errors, [])
})

browserTest("row 2924: 11e. floating part load failure reveals docked bar immediately", async (browser, t) => {
  const h = await openHarness(browser, { hidden: true, failLate: true })
  t.after(() => h.context.close())
  await h.page.locator('html[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 8000 })
  await h.page.waitForFunction(() => {
    const bar = document.querySelector("[data-prompt-bar]")
    return Boolean(bar && bar.getAttribute("data-desktop-hidden-pending") === null && Number.parseFloat(getComputedStyle(bar).opacity) > 0)
  }, { timeout: 5000 })
  const state = await h.page.evaluate(() => {
    const bar = document.querySelector("[data-prompt-bar]")
    const box = document.querySelector("[data-prompt-bar] > .prompt-box")
    const cs = bar ? getComputedStyle(bar) : null
    const r = box?.getBoundingClientRect()
    return {
      hiddenAttr: bar?.getAttribute("data-desktop-hidden") ?? null,
      pendingAttr: bar?.getAttribute("data-desktop-hidden-pending") ?? null,
      ariaHidden: bar?.getAttribute("aria-hidden") ?? null,
      inert: Boolean(bar?.hasAttribute("inert") || bar?.inert),
      opacity: cs ? Number.parseFloat(cs.opacity) : -1,
      pointerEvents: cs?.pointerEvents ?? null,
      boxHeight: r?.height ?? 0,
    }
  })
  assert.equal(state.hiddenAttr, null)
  assert.equal(state.pendingAttr, null)
  assert.equal(state.ariaHidden, null)
  assert.equal(state.inert, false)
  assert.equal(state.opacity, 1)
  assert.notEqual(state.pointerEvents, "none")
  assert.ok(state.boxHeight > 0)
  await h.page.keyboard.type("fallback works")
  assert.equal(await h.page.locator("[data-prompt-input]").inputValue(), "fallback works")
  assert.deepEqual(h.errors, [])
})

browserTest("row 2924: 4. question card / modal closes floating prompt and keeps draft; page field never opens float", async (browser, t) => {
  const h = await openHarness(browser, { hidden: true, delayLateMs: 0 })
  t.after(() => h.context.close())
  await h.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 8000 })
  await h.page.waitForTimeout(100)
  await h.page.keyboard.type("keep me")
  await h.page.locator('[data-prompt-bar][data-desktop-floating="true"]').waitFor({ state: "attached", timeout: 5000 })
  assert.equal(await h.page.locator("[data-prompt-input]").inputValue(), "keep me")

  // Real whole-page aria-modal dialog closes the floating prompt and preserves draft.
  await h.page.evaluate(() => {
    const card = document.createElement("div")
    card.setAttribute("role", "dialog")
    card.setAttribute("aria-modal", "true")
    const ok = document.createElement("button")
    ok.id = "card-ok"
    ok.textContent = "Approve"
    card.append(ok)
    document.body.append(card)
    ok.focus()
  })
  await h.page.waitForTimeout(50)
  assert.equal(await h.page.locator("[data-prompt-bar]").getAttribute("data-desktop-floating"), "false", "floating prompt must close when focus enters a real aria-modal dialog")
  assert.equal(await h.page.locator("[data-prompt-input]").inputValue(), "keep me", "draft must stay intact after aria-modal dialog closes float")

  // Reopen floating prompt at the lower edge and emit a real shell needs_you question card underneath it:
  // the bar must STAY open, keep text & focus, and lift itself cleanly above the card without covering it.
  await h.page.evaluate(() => { document.querySelector('[role="dialog"]')?.remove() })
  // With a kept non-empty draft ("keep me"), Backspace and Delete while closed must never reopen or delete characters.
  await h.page.keyboard.press("Backspace")
  await h.page.keyboard.press("Delete")
  assert.equal(await h.page.locator("[data-prompt-bar]").getAttribute("data-desktop-floating"), "false", "Backspace/Delete must not reopen hidden prompt with kept draft")
  assert.equal(await h.page.locator("[data-prompt-input]").inputValue(), "keep me", "kept draft must remain intact after Backspace/Delete while hidden")
  await h.page.mouse.move(700, 820)
  await h.page.keyboard.type("!")
  await h.page.locator('[data-prompt-bar][data-desktop-floating="true"]').waitFor({ state: "attached", timeout: 5000 })
  assert.equal(await h.page.locator("[data-prompt-input]").inputValue(), "keep me!")
  const beforeCard = await h.page.evaluate(() => {
    const br = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    return { top: Math.round(br.top), bottom: Math.round(br.bottom) }
  })
  // (a) Non-overlapping question card in the middle of the pane: bar must NOT move.
  await h.page.evaluate(() => {
    const card = document.createElement("article")
    card.setAttribute("data-interaction-id", "int-mid-1")
    card.style.cssText = "position:fixed;left:420px;top:300px;width:420px;height:120px;z-index:1;"
    card.textContent = "Middle card"
    document.body.append(card)
    globalThis.__emitQuestionCard()
    document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
  })
  await h.page.waitForTimeout(60)
  const withMidCard = await h.page.evaluate(() => {
    const br = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    return { top: Math.round(br.top), bottom: Math.round(br.bottom) }
  })
  assert.deepEqual(withMidCard, beforeCard, "non-overlapping question card in the middle must not move the floating bar")
  await h.page.evaluate(() => {
    document.querySelector('[data-interaction-id="int-mid-1"]')?.remove()
    globalThis.__clearQuestionCard()
    document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
  })
  await h.page.waitForTimeout(40)

  // (b) Question card at the lower edge under the floating bar: bar stays open with text & focus and lifts above the card.
  await h.page.evaluate(() => {
    const box = document.querySelector("[data-prompt-bar] > .prompt-box")
    const br = box.getBoundingClientRect()
    const card = document.createElement("article")
    card.setAttribute("data-interaction-id", "int-live-1")
    card.style.cssText = `position:fixed;left:${Math.round(br.left)}px;top:${Math.round(br.top)}px;width:420px;height:140px;z-index:1;`
    card.textContent = "Allow tool call?"
    document.body.append(card)
    globalThis.__emitQuestionCard()
    document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
  })
  await h.page.waitForTimeout(80)
  const afterCard = await h.page.evaluate(() => {
    const bar = document.querySelector("[data-prompt-bar]")
    const input = document.querySelector("[data-prompt-input]")
    const box = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    const card = document.querySelector('[data-interaction-id="int-live-1"]').getBoundingClientRect()
    return {
      floating: bar.getAttribute("data-desktop-floating"),
      value: input.value,
      focused: document.activeElement === input,
      boxBottom: Math.round(box.bottom),
      cardTop: Math.round(card.top),
    }
  })
  assert.equal(afterCard.floating, "true", "ordinary Room question card must NOT close floating prompt")
  assert.equal(afterCard.value, "keep me!", "draft must stay intact when Room question card appears")
  assert.equal(afterCard.focused, true, "prompt must keep focus when Room question card appears")
  assert.ok(afterCard.boxBottom <= afterCard.cardTop, `floating prompt (bottom ${afterCard.boxBottom}) must lift above overlapping card (top ${afterCard.cardTop})`)
  await h.page.keyboard.type("?")
  assert.equal(await h.page.locator("[data-prompt-input]").inputValue(), "keep me!?")

  // (c) When the card is answered/removed, the floating bar returns to its original position.
  await h.page.evaluate(() => {
    document.querySelector('[data-interaction-id="int-live-1"]')?.remove()
    globalThis.__clearQuestionCard()
    document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
  })
  await h.page.waitForTimeout(60)
  const afterAnswered = await h.page.evaluate(() => {
    const br = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    return { top: Math.round(br.top), bottom: Math.round(br.bottom) }
  })
  assert.deepEqual(afterAnswered, beforeCard, "floating bar must return to its original position once the card is answered")

  // (d) Long draft above a high card (window 900, tall box, card at top=250):
  // bar must shrink & scroll inside so the entire card is uncovered (boxBottom <= 250) with zero oscillation, then recover when answered.
  await h.page.evaluate(() => {
    const ta = document.querySelector("[data-prompt-input]")
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value").set
    setter.call(ta, Array.from({ length: 14 }, (_, i) => `long draft line ${i + 1} with enough words`).join("\n"))
    ta.dispatchEvent(new Event("input", { bubbles: true }))
  })
  await h.page.waitForTimeout(80)
  const tallBefore = await h.page.evaluate(() => Math.round(document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect().height))
  assert.ok(tallBefore >= 180, `long draft floating box should grow tall before high card (got ${tallBefore}px)`)
  await h.page.evaluate(() => {
    const br = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    const card = document.createElement("article")
    card.setAttribute("data-interaction-id", "int-high-1")
    card.style.cssText = `position:fixed;left:${Math.round(br.left)}px;top:250px;width:420px;height:600px;z-index:1;`
    card.textContent = "High question card"
    document.body.append(card)
    globalThis.__emitQuestionCard()
    document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
  })
  await h.page.waitForTimeout(100)
  const highCardState = await h.page.evaluate(async () => {
    const samples = []
    for (let i = 0; i < 6; i += 1) {
      await new Promise(r => requestAnimationFrame(r))
      const br = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
      samples.push({ top: Math.round(br.top), bottom: Math.round(br.bottom), height: Math.round(br.height) })
    }
    const ta = document.querySelector("[data-prompt-input]")
    return {
      samples,
      scrollHeight: ta.scrollHeight,
      clientHeight: ta.clientHeight,
      scrollable: ta.classList.contains("scrollable"),
    }
  })
  const lastHigh = highCardState.samples[highCardState.samples.length - 1]
  assert.ok(lastHigh.bottom <= 250, `long draft above high card (bottom ${lastHigh.bottom}) must clear card top 250 completely`)
  assert.ok(lastHigh.top >= 40, `lifted box (top ${lastHigh.top}) must stay below system bar`)
  assert.ok(highCardState.scrollHeight > highCardState.clientHeight, "shrunk long draft textarea must scroll inside")
  assert.deepEqual(highCardState.samples[0], lastHigh, "lifted box must not oscillate across frames")
  await h.page.evaluate(() => {
    document.querySelector('[data-interaction-id="int-high-1"]')?.remove()
    globalThis.__clearQuestionCard()
    document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
  })
  await h.page.waitForTimeout(80)
  const recoveredHeight = await h.page.evaluate(() => Math.round(document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect().height))
  assert.ok(recoveredHeight >= tallBefore - 4, `box height (${recoveredHeight}) must recover toward ${tallBefore} after high card leaves`)

  // (e) Card near the top (top=60, height=120): no room above -> box must move BELOW the card (0 px overlap) and stay below while typing 1 -> 30 lines.
  await h.page.evaluate(() => {
    const ta = document.querySelector("[data-prompt-input]")
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value").set
    setter.call(ta, "short draft")
    ta.dispatchEvent(new Event("input", { bubbles: true }))
  })
  await h.page.mouse.move(700, 100)
  await h.page.keyboard.press("Escape")
  await h.page.waitForTimeout(40)
  await h.page.keyboard.type("!")
  await h.page.locator('[data-prompt-bar][data-desktop-floating="true"]').waitFor({ state: "attached", timeout: 5000 })
  await h.page.evaluate(() => {
    const br = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    const card = document.createElement("article")
    card.setAttribute("data-interaction-id", "int-top-1")
    card.style.cssText = `position:fixed;left:${Math.round(br.left)}px;top:60px;width:420px;height:120px;z-index:1;`
    card.textContent = "Top card"
    document.body.append(card)
    globalThis.__emitQuestionCard()
    document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
  })
  await h.page.waitForTimeout(80)
  const belowCard = await h.page.evaluate(() => {
    const br = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    return { top: Math.round(br.top), bottom: Math.round(br.bottom) }
  })
  assert.ok(belowCard.top >= 180, `card at top=60..180 leaves no room above; box (top ${belowCard.top}) must move below card`)
  // Grow from 1 line to 30 lines: side must stay below (never jump while typing).
  await h.page.evaluate(() => {
    const ta = document.querySelector("[data-prompt-input]")
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value").set
    setter.call(ta, Array.from({ length: 30 }, (_, i) => `line ${i + 1}`).join("\n"))
    ta.dispatchEvent(new Event("input", { bubbles: true }))
  })
  await h.page.waitForTimeout(60)
  const belowCard30 = await h.page.evaluate(() => {
    const br = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    return { top: Math.round(br.top), bottom: Math.round(br.bottom) }
  })
  assert.ok(belowCard30.top >= 180, `30-line draft must stay below card (top ${belowCard30.top}) without jumping`)
  await h.page.evaluate(() => {
    document.querySelector('[data-interaction-id="int-top-1"]')?.remove()
    globalThis.__clearQuestionCard()
    document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
  })
  await h.page.waitForTimeout(60)

  // (f) Full-height card leaving room beside on the right (top=60, height=780, left=100, width=600 -> right side >= 708 has room for normal width):
  // box must move BESIDE the card (boxLeft >= 700, 0 px overlap).
  await h.page.evaluate(() => {
    const card = document.createElement("article")
    card.setAttribute("data-interaction-id", "int-tall-1")
    card.style.cssText = "position:fixed;left:100px;top:60px;width:680px;height:780px;z-index:1;"
    card.textContent = "Full-height card"
    document.body.append(card)
    globalThis.__emitQuestionCard()
    document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
  })
  await h.page.waitForTimeout(80)
  const besideCard = await h.page.evaluate(() => {
    const br = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    return { left: Math.round(br.left), right: Math.round(br.right), top: Math.round(br.top), bottom: Math.round(br.bottom) }
  })
  assert.ok(besideCard.left >= 780, `full-height card (left 100..780) must push box beside on the right (got left ${besideCard.left})`)
  await h.page.evaluate(() => {
    document.querySelector('[data-interaction-id="int-tall-1"]')?.remove()
    globalThis.__clearQuestionCard()
    document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
  })
  await h.page.waitForTimeout(60)

  // Typing inside a page's own field must never bring up the floating prompt.
  await h.page.evaluate(() => {
    const field = document.createElement("input")
    field.id = "page-field"
    document.body.append(field)
    field.focus()
  })
  await h.page.keyboard.type("search")
  assert.equal(await h.page.locator("[data-prompt-bar]").getAttribute("data-desktop-floating"), "false", "typing in a page field must never open floating prompt")
  assert.equal(await h.page.locator("#page-field").inputValue(), "search")
  assert.deepEqual(h.errors, [])
})

browserTest("row 2924: 5. phone 390 fetches nothing of desktop floating late package", async (browser, t) => {
  const h = await openHarness(browser, { viewport: { width: 390, height: 844 }, hidden: true, delayLateMs: 0 })
  t.after(() => h.context.close())
  await h.page.locator("[data-prompt-bar]").waitFor({ state: "attached", timeout: 8000 })
  await h.page.waitForTimeout(350)
  assert.equal(h.requestedChunks.includes(h.lateChunkName), false, `phone 390 must never fetch ${h.lateChunkName}`)
  assert.deepEqual(h.errors, [])
})

browserTest("row 2924: 6. fresh-load pre-PromptBar typing: docked vs hidden", async (browser, t) => {
  const results = {}
  for (const hidden of [false, true]) {
    const h = await openHarness(browser, { hidden, delayLateMs: 400, delayIdentityMs: 300 })
    t.after(() => h.context.close())
    await h.page.waitForTimeout(80) // PromptBar is NOT mounted yet while identity resolves (300ms)
    await h.page.keyboard.type("abcdef", { delay: 30 })
    await h.page.locator("[data-prompt-bar]").waitFor({ state: "attached", timeout: 8000 })
    await h.page.waitForTimeout(500)
    results[hidden ? "hidden" : "docked"] = await h.page.locator("[data-prompt-input]").inputValue()
  }
  console.log("FRESH_LOAD_PRE_READY_TYPING=" + JSON.stringify(results))
})

browserTest("row 2924: 7. hidden-bar prompt notices anchor to floating box, clear cards as part of the box, and leave shown/phone untouched", async (browser, t) => {
  const h = await openHarness(browser, { hidden: true, delayLateMs: 0 })
  t.after(() => h.context.close())
  await h.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 8000 })
  await h.page.mouse.move(700, 480)
  await h.page.keyboard.type("check mic")
  await h.page.locator('[data-prompt-bar][data-desktop-floating="true"]').waitFor({ state: "attached", timeout: 5000 })
  await h.page.waitForTimeout(80)

  // (a) Trigger real microphone / dictation fault via the floating mic button.
  await h.page.locator('[data-prompt-bar] [data-action="toggle-microphone"]').click()
  await h.page.locator('[data-prompt-bar] [data-dictation-problem]').waitFor({ state: "visible", timeout: 5000 })
  await h.page.waitForTimeout(100)

  const midMic = await h.page.evaluate(() => {
    const box = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    const notice = document.querySelector("[data-prompt-bar] > [data-dictation-problem]").getBoundingClientRect()
    const dismiss = document.querySelector('[data-prompt-bar] [data-action="dismiss-dictation-error"]').getBoundingClientRect()
    const ta = document.querySelector("[data-prompt-input]").getBoundingClientRect()
    return {
      box: { left: Math.round(box.left), right: Math.round(box.right), top: Math.round(box.top), bottom: Math.round(box.bottom), width: Math.round(box.width) },
      notice: { left: Math.round(notice.left), right: Math.round(notice.right), top: Math.round(notice.top), bottom: Math.round(notice.bottom), width: Math.round(notice.width), height: Math.round(notice.height) },
      dismiss: { left: Math.round(dismiss.left), right: Math.round(dismiss.right), top: Math.round(dismiss.top), bottom: Math.round(dismiss.bottom), width: Math.round(dismiss.width) },
      ta: { top: Math.round(ta.top), bottom: Math.round(ta.bottom) },
    }
  })
  assert.ok(Math.abs(midMic.notice.left - midMic.box.left) <= 2, `notice left (${midMic.notice.left}) must align with floating box left (${midMic.box.left})`)
  assert.ok(Math.abs(midMic.notice.width - midMic.box.width) <= 2, `notice width (${midMic.notice.width}) must match floating box width (${midMic.box.width}), not full viewport`)
  assert.ok(midMic.notice.bottom <= midMic.box.top && midMic.box.top - midMic.notice.bottom <= 16, `notice (${midMic.notice.top}..${midMic.notice.bottom}) must sit directly above box (top ${midMic.box.top})`)
  assert.ok(midMic.notice.top >= 40 && midMic.notice.left >= 64 && midMic.notice.right <= 1426, `notice must stay inside viewport & clear of dock/system bar: ${JSON.stringify(midMic.notice)}`)
  assert.ok(midMic.dismiss.width >= 24 && midMic.dismiss.right <= midMic.notice.right + 1 && midMic.dismiss.left >= midMic.notice.left - 1, `dismiss × button must stay reachable inside notice`)

  // Long unbroken text in the notice must wrap inside box width without widening the banner or pushing × off-edge.
  const wrappedMic = await h.page.evaluate(() => {
    const el = document.querySelector("[data-prompt-bar] > [data-dictation-problem]")
    const span = el.querySelector(".dictation-error-text")
    span.textContent = "Microphone unavailable: " + "veryLongUnbrokenDiagnosticIdentifierSegment".repeat(4)
    const box = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    const notice = el.getBoundingClientRect()
    const dismiss = el.querySelector('[data-action="dismiss-dictation-error"]').getBoundingClientRect()
    return {
      boxW: Math.round(box.width),
      noticeW: Math.round(notice.width),
      noticeH: Math.round(notice.height),
      scrollW: el.scrollWidth,
      clientW: el.clientWidth,
      dismissInside: dismiss.right <= notice.right + 1 && dismiss.left >= notice.left - 1,
    }
  })
  assert.ok(Math.abs(wrappedMic.noticeW - wrappedMic.boxW) <= 2, `wrapped notice width (${wrappedMic.noticeW}) must match box width (${wrappedMic.boxW})`)
  assert.ok(wrappedMic.noticeH > midMic.notice.height, `long notice must wrap vertically (height ${wrappedMic.noticeH} > ${midMic.notice.height})`)
  assert.ok(wrappedMic.scrollW <= wrappedMic.clientW + 1, `wrapped notice must not overflow horizontally (${wrappedMic.scrollW} <= ${wrappedMic.clientW})`)
  assert.equal(wrappedMic.dismissInside, true, "× button must stay inside wrapped notice")

  // Clicking × dismisses the notice cleanly without error.
  await h.page.locator('[data-prompt-bar] [data-action="dismiss-dictation-error"]').click()
  await h.page.locator('[data-prompt-bar] [data-dictation-problem]').waitFor({ state: "detached", timeout: 5000 })

  // (b) Near top edge (pointer at y=20): no room above box -> notice must flip directly BELOW the floating box.
  await h.page.keyboard.press("Escape")
  await h.page.waitForTimeout(40)
  await h.page.mouse.move(500, 20)
  await h.page.keyboard.type("!")
  await h.page.locator('[data-prompt-bar][data-desktop-floating="true"]').waitFor({ state: "attached", timeout: 5000 })
  await h.page.locator('[data-prompt-bar] [data-action="toggle-microphone"]').click()
  await h.page.locator('[data-prompt-bar] [data-dictation-problem]').waitFor({ state: "visible", timeout: 5000 })
  await h.page.waitForTimeout(100)
  const topEdgeMic = await h.page.evaluate(() => {
    const box = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    const notice = document.querySelector("[data-prompt-bar] > [data-dictation-problem]").getBoundingClientRect()
    return {
      box: { left: Math.round(box.left), top: Math.round(box.top), bottom: Math.round(box.bottom), width: Math.round(box.width) },
      notice: { left: Math.round(notice.left), top: Math.round(notice.top), bottom: Math.round(notice.bottom), width: Math.round(notice.width) },
    }
  })
  assert.ok(Math.abs(topEdgeMic.notice.left - topEdgeMic.box.left) <= 2 && Math.abs(topEdgeMic.notice.width - topEdgeMic.box.width) <= 2, `top-edge notice must match box width/left: ${JSON.stringify(topEdgeMic)}`)
  assert.ok(topEdgeMic.notice.top >= topEdgeMic.box.bottom && topEdgeMic.notice.top - topEdgeMic.box.bottom <= 16, `top-edge notice (${topEdgeMic.notice.top}) must flip directly below box (${topEdgeMic.box.bottom})`)
  assert.ok(topEdgeMic.notice.bottom <= 868, `top-edge notice must stay above bottom inset`)

  // (c) Card avoidance counts the notice as part of the box:
  // (c1) Card at top=150 (only ~98px above -> fits 96px box alone, NOT box + notice): both box AND notice must move BELOW the card (0 px overlap, inside viewport).
  await h.page.evaluate(() => {
    const br = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    const card = document.createElement("article")
    card.setAttribute("data-interaction-id", "int-notice-150")
    card.style.cssText = `position:fixed;left:${Math.round(br.left)}px;top:150px;width:420px;height:110px;z-index:1;`
    card.textContent = "Question at 150"
    document.body.append(card)
    globalThis.__emitQuestionCard()
    document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
  })
  await h.page.waitForTimeout(100)
  const card150 = await h.page.evaluate(() => {
    const box = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    const notice = document.querySelector("[data-prompt-bar] > [data-dictation-problem]").getBoundingClientRect()
    return {
      box: { top: Math.round(box.top), bottom: Math.round(box.bottom) },
      notice: { top: Math.round(notice.top), bottom: Math.round(notice.bottom) },
    }
  })
  assert.ok(card150.box.top >= 260, `box (top ${card150.box.top}) must move below card at 150..260 when box+notice does not fit above`)
  assert.ok(card150.notice.top >= card150.box.bottom, `notice (top ${card150.notice.top}) must sit below box (${card150.box.bottom}), NOT back over the card`)
  assert.ok(card150.notice.bottom <= 868, `notice bottom (${card150.notice.bottom}) must stay inside viewport`)

  // (c2) Card at top=500 (plenty of room above for BOTH box and notice): box sits above card, notice sits above box, both below top inset.
  await h.page.evaluate(() => {
    document.querySelector('[data-interaction-id="int-notice-150"]')?.remove()
    const br = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    const card = document.createElement("article")
    card.setAttribute("data-interaction-id", "int-notice-500")
    card.style.cssText = `position:fixed;left:${Math.round(br.left)}px;top:500px;width:420px;height:110px;z-index:1;`
    card.textContent = "Question at 500"
    document.body.append(card)
    globalThis.__emitQuestionCard()
    document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
  })
  await h.page.mouse.move(500, 520)
  await h.page.keyboard.press("Escape")
  await h.page.waitForTimeout(40)
  await h.page.keyboard.type("x")
  await h.page.locator('[data-prompt-bar][data-desktop-floating="true"]').waitFor({ state: "attached", timeout: 5000 })
  await h.page.locator('[data-prompt-bar] [data-action="toggle-microphone"]').click()
  await h.page.locator('[data-prompt-bar] [data-dictation-problem]').waitFor({ state: "visible", timeout: 5000 })
  await h.page.waitForTimeout(100)
  const card500 = await h.page.evaluate(() => {
    const box = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    const notice = document.querySelector("[data-prompt-bar] > [data-dictation-problem]").getBoundingClientRect()
    return {
      box: { top: Math.round(box.top), bottom: Math.round(box.bottom) },
      notice: { top: Math.round(notice.top), bottom: Math.round(notice.bottom) },
    }
  })
  assert.ok(card500.box.bottom <= 500, `box (bottom ${card500.box.bottom}) must stay above card at 500`)
  assert.ok(card500.notice.bottom <= card500.box.top && card500.notice.top >= 40, `notice (${card500.notice.top}..${card500.notice.bottom}) must sit above box (top ${card500.box.top}) and clear of system bar`)
  await h.page.evaluate(() => {
    document.querySelector('[data-interaction-id="int-notice-500"]')?.remove()
    globalThis.__clearQuestionCard()
    document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
  })

  // (d) Refused send notice ([data-prompt-send-error]) sits inside .prompt-box, wrapped to box width, without covering textarea.
  await h.page.locator('[data-prompt-bar] [data-action="dismiss-dictation-error"]').click()
  await h.page.evaluate(() => {
    globalThis.__refuseNextSend = "Unable to deliver this prompt because the remote workspace is temporarily unavailable."
  })
  await h.page.locator("[data-prompt-input]").focus()
  await h.page.keyboard.press("Enter")
  await h.page.locator('[data-prompt-bar] [data-prompt-send-error]').waitFor({ state: "visible", timeout: 5000 })
  const refusal = await h.page.evaluate(() => {
    const box = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    const err = document.querySelector("[data-prompt-bar] [data-prompt-send-error]").getBoundingClientRect()
    const ta = document.querySelector("[data-prompt-input]").getBoundingClientRect()
    return {
      box: { left: Math.round(box.left), right: Math.round(box.right), top: Math.round(box.top), bottom: Math.round(box.bottom) },
      err: { left: Math.round(err.left), right: Math.round(err.right), top: Math.round(err.top), bottom: Math.round(err.bottom) },
      ta: { top: Math.round(ta.top), bottom: Math.round(ta.bottom) },
    }
  })
  assert.ok(refusal.err.left >= refusal.box.left && refusal.err.right <= refusal.box.right, `send refusal must stay within box width: ${JSON.stringify(refusal)}`)
  assert.ok(refusal.err.top >= refusal.box.top && refusal.err.bottom <= refusal.ta.top + 1, `send refusal must sit above textarea without covering it`)

  // (d2) Direct-child returned-draft note (.prompt-bar > p.prompt-bar-note) aligns to floating box width/left while floating.
  const directNote = await h.page.evaluate(() => {
    const bar = document.querySelector("[data-prompt-bar]")
    const note = document.createElement("p")
    note.className = "prompt-bar-note"
    note.setAttribute("role", "status")
    note.textContent = "Resume returned draft"
    bar.append(note)
    document.dispatchEvent(new Event("chariox:prompt-attachment-layout"))
    const box = bar.querySelector(":scope > .prompt-box").getBoundingClientRect()
    const nr = note.getBoundingClientRect()
    note.remove()
    document.dispatchEvent(new Event("chariox:prompt-attachment-layout"))
    return {
      boxLeft: Math.round(box.left),
      boxWidth: Math.round(box.width),
      boxTop: Math.round(box.top),
      noteLeft: Math.round(nr.left),
      noteWidth: Math.round(nr.width),
      noteBottom: Math.round(nr.bottom),
    }
  })
  assert.ok(Math.abs(directNote.noteLeft - directNote.boxLeft) <= 2 && Math.abs(directNote.noteWidth - directNote.boxWidth) <= 2, `direct-child returned-draft note must match box width/left: ${JSON.stringify(directNote)}`)
  assert.ok(directNote.noteBottom <= directNote.boxTop, `direct-child returned-draft note must anchor directly above box: ${JSON.stringify(directNote)}`)
  assert.deepEqual(h.errors, [])

  // (d3) Storage-unavailable note ([data-prompt-unsaved-note]) sits inside .prompt-box above textarea without covering it.
  const unsaved = await openHarness(browser, { hidden: true, delayLateMs: 0, storageThrow: true })
  t.after(() => unsaved.context.close())
  await unsaved.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 8000 })
  await unsaved.page.mouse.move(700, 480)
  await unsaved.page.keyboard.type("draft cannot save")
  await unsaved.page.locator('[data-prompt-bar][data-desktop-floating="true"]').waitFor({ state: "attached", timeout: 5000 })
  await unsaved.page.keyboard.press("Enter")
  await unsaved.page.waitForTimeout(80)
  await unsaved.page.keyboard.type("next")
  await unsaved.page.locator('[data-prompt-bar][data-desktop-floating="true"]').waitFor({ state: "attached", timeout: 5000 })
  await unsaved.page.locator('[data-prompt-bar] [data-prompt-unsaved-note]').waitFor({ state: "visible", timeout: 5000 })
  const unsavedRects = await unsaved.page.evaluate(() => {
    const box = document.querySelector("[data-prompt-bar] > .prompt-box").getBoundingClientRect()
    const note = document.querySelector("[data-prompt-bar] [data-prompt-unsaved-note]").getBoundingClientRect()
    const ta = document.querySelector("[data-prompt-input]").getBoundingClientRect()
    return {
      insideX: note.left >= box.left && note.right <= box.right,
      aboveTa: note.top >= box.top && note.bottom <= ta.top + 1,
    }
  })
  assert.equal(unsavedRects.insideX, true, "storage-unavailable note must stay within floating box width")
  assert.equal(unsavedRects.aboveTa, true, "storage-unavailable note must sit inside box above textarea")
  assert.deepEqual(unsaved.errors, [])

  // (d3-pending) Typing while data-desktop-hidden-pending="true" keeps the docked bar open with every letter intact even when storage throws.
  const unsavedPending = await openHarness(browser, { hidden: true, delayLateMs: "manual", storageThrow: true })
  t.after(() => unsavedPending.context.close())
  await unsavedPending.page.locator('[data-prompt-bar][data-desktop-hidden-pending="true"]').waitFor({ state: "attached", timeout: 8000 })
  await unsavedPending.page.mouse.move(700, 480)
  await unsavedPending.page.keyboard.type("draft while pending")
  const pendingDocked = await unsavedPending.page.evaluate(() => {
    const bar = document.querySelector("[data-prompt-bar]")
    const ta = document.querySelector("[data-prompt-input]")
    return {
      hiddenAttr: bar?.getAttribute("data-desktop-hidden") ?? null,
      pendingAttr: bar?.getAttribute("data-desktop-hidden-pending") ?? null,
      floatingAttr: bar?.getAttribute("data-desktop-floating") ?? null,
      value: ta?.value ?? "",
      focused: document.activeElement === ta,
    }
  })
  assert.equal(pendingDocked.hiddenAttr, null, "typing while pending must keep the docked bar open")
  assert.equal(pendingDocked.pendingAttr, null, "typing while pending must clear pending state")
  assert.notEqual(pendingDocked.floatingAttr, "true", "typing while pending must stay docked instead of floating")
  assert.equal(pendingDocked.value, "draft while pending", "every letter typed while pending must land in the docked bar")
  assert.equal(pendingDocked.focused, true)
  unsavedPending.releaseLate()
  await unsavedPending.page.waitForTimeout(80)
  assert.equal(await unsavedPending.page.locator("[data-prompt-input]").inputValue(), "draft while pending")
  assert.deepEqual(unsavedPending.errors, [])

  // (e) Shown desktop bar (hidden: false) and phone (390x844): dictation notice keeps normal docked flow (never fixed).
  const shown = await openHarness(browser, { hidden: false, delayLateMs: 0 })
  t.after(() => shown.context.close())
  await shown.page.locator("[data-prompt-bar]").waitFor({ state: "attached", timeout: 8000 })
  await shown.page.locator('[data-prompt-bar] [data-action="toggle-microphone"]').click()
  await shown.page.locator('[data-prompt-bar] [data-dictation-problem]').waitFor({ state: "visible", timeout: 5000 })
  const shownPos = await shown.page.evaluate(() => getComputedStyle(document.querySelector("[data-prompt-bar] > [data-dictation-problem]")).position)
  assert.notEqual(shownPos, "fixed", "shown desktop bar notice must keep docked flow, not fixed floating")
  assert.deepEqual(shown.errors, [])

  const phone = await openHarness(browser, { viewport: { width: 390, height: 844 }, hidden: true, delayLateMs: 0 })
  t.after(() => phone.context.close())
  await phone.page.locator("[data-prompt-bar]").waitFor({ state: "attached", timeout: 8000 })
  await phone.page.locator('[data-prompt-bar] [data-action="toggle-microphone"]').click()
  await phone.page.locator('[data-prompt-bar] [data-dictation-problem]').waitFor({ state: "visible", timeout: 5000 })
  const phonePos = await phone.page.evaluate(() => getComputedStyle(document.querySelector("[data-prompt-bar] > [data-dictation-problem]")).position)
  assert.notEqual(phonePos, "fixed", "phone notice must keep docked flow, not fixed floating")
  assert.equal(phone.requestedChunks.includes(phone.lateChunkName), false, "phone must still fetch nothing of desktop floating chunk")
  assert.deepEqual(phone.errors, [])
})

browserTest("row 2924: 8. closing floating box closes every open prompt menu (add, model, variant, submenu) across a-f + width while keeping draft/focus and leaving shown/phone/external menus untouched", async (browser, t) => {
  const openRoomIfNeeded = async page => {
    if (await page.locator(".window-frame").count() === 0) {
      const agentRow = page.locator(".agents-panel [data-agent]").first()
      await agentRow.waitFor({ state: "visible", timeout: 5000 })
      await agentRow.click({ timeout: 5000 })
      await page.locator(".window-frame").first().waitFor({ state: "visible", timeout: 5000 })
      await page.waitForTimeout(100)
    }
  }
  const menuSpecs = [
    { kind: "add", selector: ".prompt-plus-menu", trigger: '[data-prompt-bar] [data-action="prompt-plus"]' },
    { kind: "model", selector: ".model-chooser-menu", trigger: '[data-prompt-bar] .prompt-setting-model' },
    { kind: "variant", selector: ".provider-menu.agent-option-submenu", trigger: '[data-prompt-bar] [data-prompt-config-field="effort"]' },
  ]
  const openMenu = async (page, spec) => {
    await openRoomIfNeeded(page)
    await page.evaluate(() => { if (document.activeElement instanceof HTMLElement) document.activeElement.blur() })
    await page.mouse.move(700, 460)
    await page.keyboard.type("draft")
    await page.locator('[data-prompt-bar][data-desktop-floating="true"]').waitFor({ state: "attached", timeout: 5000 })
    await page.waitForTimeout(60)
    await page.locator(spec.trigger).first().click({ timeout: 5000 })
    await page.locator(spec.selector).waitFor({ state: "visible", timeout: 5000 })
    await page.waitForTimeout(40)
  }

  for (const spec of menuSpecs) {
    // (b) Ctrl+K opens search and takes focus -> floating box AND menu close; focus stays in search, draft kept.
    {
      const h = await openHarness(browser, { hidden: true, delayLateMs: 0 })
      t.after(() => h.context.close())
      await h.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 8000 })
      await openMenu(h.page, spec)
      await h.page.keyboard.press("Control+k")
      await h.page.waitForTimeout(80)
      const state = await h.page.evaluate(sel => ({
        floating: document.querySelector("[data-prompt-bar]")?.getAttribute("data-desktop-floating"),
        menuOpen: Boolean(document.querySelector(sel)),
        activeTag: document.activeElement?.tagName,
        draft: document.querySelector("[data-prompt-input]")?.value,
      }), spec.selector)
      assert.equal(state.floating, "false", `${spec.kind}: Ctrl+K must close floating box`)
      assert.equal(state.menuOpen, false, `${spec.kind}: Ctrl+K closing floating box must close open menu`)
      assert.equal(state.activeTag, "INPUT", `${spec.kind}: focus must stay in search input (not pulled back to box)`)
      assert.equal(state.draft, "draft", `${spec.kind}: draft must be preserved`)
      assert.deepEqual(h.errors, [])
    }

    // (a) Question card/approval takes focus -> floating box AND menu close; focus stays on card input.
    {
      const h = await openHarness(browser, { hidden: true, delayLateMs: 0 })
      t.after(() => h.context.close())
      await h.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 8000 })
      await openMenu(h.page, spec)
      await h.page.evaluate(() => {
        globalThis.__emitQuestionCard()
        const inp = document.createElement("input")
        inp.id = "card-reply-input"
        document.body.append(inp)
        inp.focus()
      })
      await h.page.waitForTimeout(80)
      const state = await h.page.evaluate(sel => ({
        floating: document.querySelector("[data-prompt-bar]")?.getAttribute("data-desktop-floating"),
        menuOpen: Boolean(document.querySelector(sel)),
        activeId: document.activeElement?.id,
        draft: document.querySelector("[data-prompt-input]")?.value,
      }), spec.selector)
      assert.equal(state.floating, "false")
      assert.equal(state.menuOpen, false, `${spec.kind}: card taking focus must close open menu with box`)
      assert.equal(state.activeId, "card-reply-input", `${spec.kind}: focus must stay on card input (not pulled back)`)
      assert.equal(state.draft, "draft")
      assert.deepEqual(h.errors, [])
    }

    // (d) Another agent's modal/window opens and takes focus -> floating box AND menu close.
    {
      const h = await openHarness(browser, { hidden: true, delayLateMs: 0 })
      t.after(() => h.context.close())
      await h.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 8000 })
      await openMenu(h.page, spec)
      await h.page.evaluate(() => {
        const dlg = document.createElement("div")
        dlg.setAttribute("role", "dialog")
        dlg.setAttribute("aria-modal", "true")
        const btn = document.createElement("button")
        btn.id = "modal-ok"
        btn.textContent = "OK"
        dlg.append(btn)
        document.body.append(dlg)
        btn.focus()
      })
      await h.page.waitForTimeout(80)
      const state = await h.page.evaluate(sel => ({
        floating: document.querySelector("[data-prompt-bar]")?.getAttribute("data-desktop-floating"),
        menuOpen: Boolean(document.querySelector(sel)),
        activeId: document.activeElement?.id,
      }), spec.selector)
      assert.equal(state.floating, "false")
      assert.equal(state.menuOpen, false, `${spec.kind}: modal taking focus must close open menu with box`)
      assert.equal(state.activeId, "modal-ok", `${spec.kind}: focus must stay on modal button`)
      assert.deepEqual(h.errors, [])
    }

    // (w) width case: 1440 -> 1100 -> 860 -> 1440 -> floating box AND menu close.
    {
      const h = await openHarness(browser, { hidden: true, delayLateMs: 0 })
      t.after(() => h.context.close())
      await h.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 8000 })
      await openMenu(h.page, spec)
      await h.page.setViewportSize({ width: 1100, height: 900 })
      await h.page.waitForTimeout(50)
      await h.page.setViewportSize({ width: 860, height: 900 })
      await h.page.waitForTimeout(50)
      await h.page.setViewportSize({ width: 1440, height: 900 })
      await h.page.waitForTimeout(80)
      const state = await h.page.evaluate(sel => ({
        floating: document.querySelector("[data-prompt-bar]")?.getAttribute("data-desktop-floating"),
        menuOpen: Boolean(document.querySelector(sel)),
      }), spec.selector)
      assert.equal(state.floating, "false")
      assert.equal(state.menuOpen, false, `${spec.kind}: resize 1440->1100->860->1440 closing box must not leave menu orphaned`)
      assert.deepEqual(h.errors, [])
    }
  }

  // (e), (c), (f) + trigger submenu opened from + menu:
  {
    const h = await openHarness(browser, { hidden: true, delayLateMs: 0 })
    t.after(() => h.context.close())
    await h.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 8000 })
    // Trigger submenu opened from + menu closes cleanly on Ctrl+K without pulling focus back.
    await openMenu(h.page, menuSpecs[0])
    const triggerBtn = h.page.locator('.prompt-plus-menu [data-action="http-trigger"]')
    await triggerBtn.waitFor({ state: "visible", timeout: 5000 })
    await triggerBtn.click()
    await h.page.locator(".agent-trigger-menu, .agent-option-submenu").first().waitFor({ state: "visible", timeout: 5000 })
    await h.page.keyboard.press("Control+k")
    await h.page.waitForTimeout(80)
    const subClosed = await h.page.evaluate(() => ({
      floating: document.querySelector("[data-prompt-bar]")?.getAttribute("data-desktop-floating"),
      plusOpen: Boolean(document.querySelector(".prompt-plus-menu")),
      submenus: document.querySelectorAll(".agent-trigger-menu, .agent-option-submenu").length,
      activeTag: document.activeElement?.tagName,
    }))
    assert.equal(subClosed.floating, "false")
    assert.equal(subClosed.plusOpen, false, "trigger submenu + add menu must close with floating box")
    assert.equal(subClosed.submenus, 0, "no trigger submenu may remain after floating box closes")
    assert.equal(subClosed.activeTag, "INPUT", "focus must stay in search after trigger submenu closes")

    // Close Ctrl+K search modal before (e).
    await h.page.keyboard.press("Escape")
    await h.page.waitForTimeout(60)

    // (e) Escape once closes menu and keeps box; Escape twice closes box.
    await openMenu(h.page, menuSpecs[1])
    await h.page.keyboard.press("Escape")
    await h.page.waitForTimeout(60)
    assert.equal(await h.page.locator("[data-prompt-bar]").getAttribute("data-desktop-floating"), "true")
    assert.equal(await h.page.locator(".model-chooser-menu").count(), 0)
    await h.page.keyboard.press("Escape")
    await h.page.waitForTimeout(60)
    assert.equal(await h.page.locator("[data-prompt-bar]").getAttribute("data-desktop-floating"), "false")

    // (c) Tab leaves add menu cleanly; (f) browser tab switch and back keeps box + menu intact.
    await openMenu(h.page, menuSpecs[0])
    const p2 = await h.context.newPage()
    await p2.goto("about:blank")
    await p2.bringToFront()
    await p2.waitForTimeout(80)
    await h.page.bringToFront()
    await h.page.waitForTimeout(80)
    assert.equal(await h.page.locator("[data-prompt-bar]").getAttribute("data-desktop-floating"), "true")
    assert.equal(await h.page.locator(".prompt-plus-menu").count(), 1)
    for (let i = 0; i < 12; i += 1) await h.page.keyboard.press("Tab")
    await h.page.waitForTimeout(60)
    assert.equal(await h.page.locator(".prompt-plus-menu").count(), 0)
    assert.deepEqual(h.errors, [])
  }

  // Running dictation continues uninterrupted when Ctrl+K jumps focus.
  {
    const d = await openHarness(browser, { hidden: true, delayLateMs: 0 })
    t.after(() => d.context.close())
    await d.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 8000 })
    await d.page.evaluate(() => { globalThis.__liveDictation = true; globalThis.__dictationAborted = false })
    await d.page.mouse.move(700, 460)
    await d.page.keyboard.type("dict")
    await d.page.locator('[data-prompt-bar][data-desktop-floating="true"]').waitFor({ state: "attached", timeout: 5000 })
    await d.page.locator('[data-prompt-bar] [data-action="toggle-microphone"]').click()
    await d.page.locator('[data-prompt-bar][data-dictating="true"]').waitFor({ state: "attached", timeout: 5000 })
    await d.page.keyboard.press("Control+k")
    await d.page.waitForTimeout(80)
    const dictState = await d.page.evaluate(() => ({
      dictating: document.querySelector("[data-prompt-bar]")?.getAttribute("data-dictating"),
      aborted: Boolean(globalThis.__dictationAborted),
    }))
    assert.equal(dictState.dictating, "true", "running dictation must continue uninterrupted")
    assert.equal(dictState.aborted, false, "running dictation must not be aborted")
    assert.deepEqual(d.errors, [])
  }

  // Control 1: normal shown desktop bar (hidden: false) keeps + menu open normally.
  {
    const shown = await openHarness(browser, { hidden: false, delayLateMs: 0 })
    t.after(() => shown.context.close())
    await shown.page.locator("[data-prompt-bar]").waitFor({ state: "attached", timeout: 8000 })
    await shown.page.locator('[data-prompt-bar] [data-action="prompt-plus"]').click()
    await shown.page.locator(".prompt-plus-menu").waitFor({ state: "visible", timeout: 5000 })
    assert.equal(await shown.page.locator(".prompt-plus-menu").count(), 1)
    assert.deepEqual(shown.errors, [])
  }

  // Control 2: phone bottom sheet (390x844) opens as bottom sheet and fetches 0 bytes of desktop floating chunk.
  {
    const phone = await openHarness(browser, { viewport: { width: 390, height: 844 }, hidden: true, delayLateMs: 0 })
    t.after(() => phone.context.close())
    await phone.page.locator("[data-prompt-bar]").waitFor({ state: "attached", timeout: 8000 })
    await phone.page.locator('[data-prompt-bar] [data-action="prompt-plus"]').click()
    await phone.page.locator(".prompt-plus-menu").waitFor({ state: "visible", timeout: 5000 })
    assert.equal(await phone.page.locator(".prompt-plus-menu [data-phone-sheet]").count() > 0 || await phone.page.locator(".prompt-plus-menu[data-phone-sheet]").count() > 0, true)
    assert.equal(phone.requestedChunks.includes(phone.lateChunkName), false)
    assert.deepEqual(phone.errors, [])
  }

  // Control 3: a menu anchored outside .prompt-bar (agent options menu in Agents panel) is NOT closed when the floating prompt closes.
  {
    const ext = await openHarness(browser, { hidden: true, delayLateMs: 0 })
    t.after(() => ext.context.close())
    await ext.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 8000 })
    await ext.page.mouse.move(700, 460)
    await ext.page.keyboard.type("keep")
    await ext.page.locator('[data-prompt-bar][data-desktop-floating="true"]').waitFor({ state: "attached", timeout: 5000 })
    await ext.page.locator(".agents-panel [data-agent]").first().hover()
    const extTrigger = ext.page.locator('.agents-panel [data-action="room-agent-menu"]').first()
    await extTrigger.click({ timeout: 5000 })
    await ext.page.waitForTimeout(80)
    const extState = await ext.page.evaluate(() => ({
      floating: document.querySelector("[data-prompt-bar]")?.getAttribute("data-desktop-floating"),
      outsideMenuOpen: Boolean(document.querySelector('[role="menu"]:not(.prompt-plus-menu):not(.model-chooser-menu), .provider-menu:not(.prompt-plus-menu):not(.model-chooser-menu)')),
    }))
    assert.equal(extState.floating, "false", "clicking outside menu closes floating prompt")
    assert.equal(extState.outsideMenuOpen, true, "closing floating prompt must NOT close a menu anchored outside .prompt-bar")
    assert.deepEqual(ext.errors, [])
  }
})

browserTest("row 2924: 9. narrow floating box (390 px and beside question card): PromptOptionsMenu -> second list closes on Ctrl+K, card focus, and window focus, while normal choice still works", async (browser, t) => {
  const h = await openHarness(browser, { hidden: true, delayLateMs: 0 })
  t.after(() => h.context.close())
  await h.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 8000 })
  // Open Room 1 so DesktopPromptSettings renders.
  const agentRow = h.page.locator(".agents-panel [data-agent]").first()
  await agentRow.waitFor({ state: "visible", timeout: 5000 })
  await agentRow.click({ timeout: 5000 })
  await h.page.locator(".window-frame").first().waitFor({ state: "visible", timeout: 5000 })
  await h.page.waitForTimeout(100)

  const openCollapsedSecondList = async (field, withCardBeside) => {
    if (withCardBeside) {
      await h.page.evaluate(() => {
        const card = document.createElement("article")
        card.setAttribute("data-interaction-id", "int-narrow-beside")
        card.style.cssText = "position:fixed;left:100px;top:40px;width:680px;height:820px;z-index:1;"
        card.textContent = "Tall question card"
        document.body.append(card)
        globalThis.__emitQuestionCard()
        document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
      })
    }
    await h.page.evaluate(() => { if (document.activeElement instanceof HTMLElement) document.activeElement.blur() })
    await h.page.mouse.move(700, 460)
    await h.page.keyboard.type("draft")
    await h.page.locator('[data-prompt-bar][data-desktop-floating="true"]').waitFor({ state: "attached", timeout: 5000 })
    await h.page.waitForTimeout(60)
    // Simulate narrow 390 px box settings overflow so PromptOptionsMenu button is mounted and click it.
    await h.page.evaluate(() => {
      const box = document.querySelector("[data-prompt-bar] > .prompt-box")
      if (box) box.style.width = "390px"
      const row = document.querySelector("[data-prompt-bar] .prompt-settings")
      const full = document.querySelector("[data-prompt-bar] .prompt-settings-full")
      if (row && full) {
        row.style.width = "100px"
        full.style.width = "360px"
      }
    })
    await h.page.waitForTimeout(80)
    await h.page.evaluate(() => {
      const collapsed = document.querySelector("[data-prompt-bar] .prompt-settings-collapsed")
      if (collapsed) collapsed.style.setProperty("display", "inline-flex", "important")
      document.querySelector("[data-prompt-configuration-menu]")?.click()
    })
    await h.page.locator(".prompt-options-menu").waitFor({ state: "visible", timeout: 5000 })
    await h.page.locator(`.prompt-options-menu [data-prompt-config-field="${field}"]`).click({ timeout: 5000 })
    const secondSel = field === "model" ? ".model-chooser-menu" : ".provider-menu.agent-option-submenu"
    await h.page.locator(secondSel).waitFor({ state: "visible", timeout: 5000 })
    await h.page.waitForTimeout(40)
    return secondSel
  }

  // (1) 390 px box: PromptOptionsMenu -> effort second list -> Ctrl+K closes both without stealing focus; draft kept.
  {
    const secondSel = await openCollapsedSecondList("effort", false)
    await h.page.keyboard.press("Control+k")
    await h.page.waitForTimeout(80)
    const st = await h.page.evaluate(sel => ({
      floating: document.querySelector("[data-prompt-bar]")?.getAttribute("data-desktop-floating"),
      firstOpen: Boolean(document.querySelector(".prompt-options-menu")),
      secondOpen: Boolean(document.querySelector(sel)),
      effortExpanded: document.querySelector('[data-prompt-bar] [data-prompt-config-field="effort"]')?.getAttribute("aria-expanded"),
      activeTag: document.activeElement?.tagName,
      draft: document.querySelector("[data-prompt-input]")?.value,
    }), secondSel)
    assert.equal(st.floating, "false")
    assert.equal(st.firstOpen, false, "PromptOptionsMenu must close on Ctrl+K")
    assert.equal(st.secondOpen, false, "second list opened from PromptOptionsMenu must close on Ctrl+K")
    assert.equal(st.effortExpanded, "false", "settings.open second list must be cleared on Ctrl+K (no zombie detached menu)")
    assert.equal(st.activeTag, "INPUT", "focus must stay in Ctrl+K search input")
    assert.equal(st.draft, "draft")
    await h.page.keyboard.press("Escape")
    await h.page.waitForTimeout(60)
  }

  // (2) Narrow box beside a question card: PromptOptionsMenu -> model second list -> card taking focus closes both; focus stays on card.
  {
    const secondSel = await openCollapsedSecondList("model", true)
    await h.page.evaluate(() => {
      const inp = document.createElement("input")
      inp.id = "narrow-card-input"
      document.body.append(inp)
      inp.focus()
    })
    await h.page.waitForTimeout(80)
    const st = await h.page.evaluate(sel => ({
      floating: document.querySelector("[data-prompt-bar]")?.getAttribute("data-desktop-floating"),
      firstOpen: Boolean(document.querySelector(".prompt-options-menu")),
      secondOpen: Boolean(document.querySelector(sel)),
      modelExpanded: document.querySelector('[data-prompt-bar] [data-prompt-config-field="model"]')?.getAttribute("aria-expanded"),
      activeId: document.activeElement?.id,
    }), secondSel)
    assert.equal(st.floating, "false")
    assert.equal(st.firstOpen, false, "PromptOptionsMenu must close on card focus")
    assert.equal(st.secondOpen, false, "model second list opened from PromptOptionsMenu must close on card focus")
    assert.equal(st.modelExpanded, "false", "model settings.open second list must be cleared on card focus")
    assert.equal(st.activeId, "narrow-card-input", "focus must stay on card input")
    await h.page.evaluate(() => {
      document.getElementById("narrow-card-input")?.remove()
      document.querySelector('[data-interaction-id="int-narrow-beside"]')?.remove()
      globalThis.__clearQuestionCard()
      document.dispatchEvent(new Event("chariox:interaction-cards-layout"))
    })
    await h.page.waitForTimeout(60)
  }

  // (3) Another window/modal taking focus closes both PromptOptionsMenu and access second list; focus stays on modal.
  {
    const secondSel = await openCollapsedSecondList("access", false)
    await h.page.evaluate(() => {
      const dlg = document.createElement("div")
      dlg.id = "narrow-other-win"
      dlg.setAttribute("role", "dialog")
      dlg.setAttribute("aria-modal", "true")
      const btn = document.createElement("button")
      btn.id = "narrow-other-btn"
      btn.textContent = "OK"
      dlg.append(btn)
      document.body.append(dlg)
      btn.focus()
    })
    await h.page.waitForTimeout(80)
    const st = await h.page.evaluate(sel => ({
      floating: document.querySelector("[data-prompt-bar]")?.getAttribute("data-desktop-floating"),
      firstOpen: Boolean(document.querySelector(".prompt-options-menu")),
      secondOpen: Boolean(document.querySelector(sel)),
      accessExpanded: document.querySelector('[data-prompt-bar] [data-prompt-config-field="access"]')?.getAttribute("aria-expanded"),
      activeId: document.activeElement?.id,
    }), secondSel)
    assert.equal(st.floating, "false")
    assert.equal(st.firstOpen, false)
    assert.equal(st.secondOpen, false, "access second list opened from PromptOptionsMenu must close on window focus")
    assert.equal(st.accessExpanded, "false", "access settings.open second list must be cleared on window focus")
    assert.equal(st.activeId, "narrow-other-btn", "focus must stay on other window button")
    await h.page.evaluate(() => { document.getElementById("narrow-other-win")?.remove() })
    await h.page.waitForTimeout(60)
  }

  // (4) Normal choice click in second list STILL works (closes menus and sends UpdateAgentConfig).
  {
    const secondSel = await openCollapsedSecondList("effort", false)
    const beforeCount = await h.page.evaluate(() => globalThis.__kernelRequests.length)
    const choice = h.page.locator(`${secondSel} [role="menuitemradio"]:not([aria-checked="true"])`).first()
    await choice.waitFor({ state: "visible", timeout: 5000 })
    await choice.click({ timeout: 5000 })
    await h.page.waitForTimeout(80)
    const after = await h.page.evaluate(({ sel, before }) => ({
      secondOpen: Boolean(document.querySelector(sel)),
      sentConfig: globalThis.__kernelRequests.slice(before).some(r => "UpdateAgentProfile" in r || "UpdateAgentConfig" in r),
    }), { sel: secondSel, before: beforeCount })
    assert.equal(after.secondOpen, false, "normal choice click closes second list")
    assert.equal(after.sentConfig, true, "normal choice click in second list must still send UpdateAgentProfile")
  }
  assert.deepEqual(h.errors, [])
})

browserTest("row 2924: 10. shown bar + open menu (model, account, variant, mode, machine, add+submenu, folded 1100px+2nd list) -> hide via agent prompt.hide or person click/key closes all menus with single signal and keeps draft", async (browser, t) => {
  const h = await openHarness(browser, { hidden: false, delayLateMs: 0 })
  t.after(() => h.context.close())
  await h.page.locator("[data-prompt-bar]").waitFor({ state: "attached", timeout: 8000 })
  // Open Room 1 so DesktopPromptSettings renders all settings controls (kernel, model, account, effort, access).
  const agentRow = h.page.locator(".agents-panel [data-agent]").first()
  await agentRow.waitFor({ state: "visible", timeout: 5000 })
  await agentRow.click({ timeout: 5000 })
  await h.page.locator(".window-frame").first().waitFor({ state: "visible", timeout: 5000 })
  await h.page.waitForTimeout(150)

  // Count chariox:floating-prompt-closed signals on [data-prompt-bar].
  await h.page.evaluate(() => {
    globalThis.__closeSignalCount = 0
    document.querySelector("[data-prompt-bar]")?.addEventListener("chariox:floating-prompt-closed", () => {
      globalThis.__closeSignalCount += 1
    })
  })
  assert.equal(await h.page.evaluate(() => globalThis.__closeSignalCount), 0, "no signal while bar is shown")

  const ensureShownWithDraft = async () => {
    const hidden = await h.page.locator("[data-prompt-bar]").getAttribute("data-desktop-hidden")
    if (hidden === "true") {
      await h.page.evaluate(() => globalThis.__agentHidePrompt(false))
      await h.page.locator('[data-prompt-bar]:not([data-desktop-hidden="true"])').waitFor({ state: "attached", timeout: 5000 })
      await h.page.waitForTimeout(60)
    }
    const ta = h.page.locator("[data-prompt-input]")
    if (await ta.inputValue() !== "keep shown draft") {
      await ta.click()
      await ta.fill("keep shown draft")
    }
  }

  const hideAndVerify = async (mode, label) => {
    const beforeSignals = await h.page.evaluate(() => globalThis.__closeSignalCount)
    if (mode === "agent") {
      await h.page.evaluate(() => globalThis.__agentHidePrompt(true))
    } else if (mode === "click") {
      await h.page.locator('[data-prompt-bar] [data-action="hide-prompt-bar"]').click({ force: true })
    } else {
      await h.page.evaluate(() => {
        const btn = document.querySelector('[data-prompt-bar] [data-action="hide-prompt-bar"]')
        btn?.focus()
      })
      await h.page.keyboard.press("Enter")
    }
    await h.page.locator('[data-prompt-bar][data-desktop-hidden="true"][data-desktop-floating="false"]').waitFor({ state: "attached", timeout: 5000 })
    await h.page.waitForTimeout(80)
    const st = await h.page.evaluate(() => {
      const active = document.activeElement
      const activeRect = active && active !== document.body ? active.getBoundingClientRect() : null
      return {
        menus: document.querySelectorAll(".provider-menu, .model-chooser-menu, .prompt-plus-menu, .prompt-options-menu, .agent-trigger-menu").length,
        expandedPromptFields: document.querySelectorAll('[data-prompt-bar] [data-prompt-config-field][aria-expanded="true"]').length,
        activeInMenu: Boolean(active?.closest?.(".provider-menu, .model-chooser-menu, .prompt-plus-menu, .prompt-options-menu")),
        activeTopLeft: Boolean(activeRect && activeRect.width > 0 && activeRect.left < 40 && activeRect.top < 40 && active?.closest?.('[role="menu"]')),
        draft: document.querySelector("[data-prompt-input]")?.value,
        signals: globalThis.__closeSignalCount,
      }
    })
    assert.equal(st.menus, 0, `${label} (${mode}): every open menu must close when shown bar hides`)
    assert.equal(st.expandedPromptFields, 0, `${label} (${mode}): every prompt setting menu state must clear`)
    assert.equal(st.activeInMenu, false, `${label} (${mode}): focus must not stay inside a closed menu`)
    assert.equal(st.activeTopLeft, false, `${label} (${mode}): focus must not stay in top-left corner`)
    assert.equal(st.draft, "keep shown draft", `${label} (${mode}): draft must be preserved`)
    assert.equal(st.signals - beforeSignals, 1, `${label} (${mode}): signal must fire exactly once on shown -> hidden`)
  }

  // 1) Direct settings menus on shown bar: model, account, variant (effort), mode (access), machine (kernel) -> hide via agent prompt.hide, person click, and person key.
  const directControls = [
    { label: "model", trigger: '[data-prompt-bar] [data-prompt-config-field="model"]', menu: ".model-chooser-menu", mode: "agent" },
    { label: "account", trigger: '[data-prompt-bar] [data-prompt-config-field="account"]', menu: ".provider-menu.agent-option-submenu", mode: "agent" },
    { label: "variant", trigger: '[data-prompt-bar] [data-prompt-config-field="effort"]', menu: ".provider-menu.agent-option-submenu", mode: "agent" },
    { label: "mode", trigger: '[data-prompt-bar] [data-prompt-config-field="access"]', menu: ".provider-menu.agent-option-submenu", mode: "click" },
    { label: "machine", trigger: '[data-prompt-bar] [data-prompt-config-field="kernel"]', menu: ".provider-menu.agent-option-submenu", mode: "key" },
  ]
  for (const c of directControls) {
    await ensureShownWithDraft()
    const btn = h.page.locator(c.trigger).first()
    if (await btn.count() === 0 || !(await btn.isVisible())) continue
    await btn.click({ timeout: 5000 })
    await h.page.locator(c.menu).first().waitFor({ state: "visible", timeout: 5000 })
    await hideAndVerify(c.mode, c.label)
  }

  // 2) Add menu + trigger submenu opened from it -> hide via agent prompt.hide.
  await ensureShownWithDraft()
  await h.page.locator('[data-prompt-bar] [data-action="prompt-plus"]').click()
  await h.page.locator(".prompt-plus-menu").waitFor({ state: "visible", timeout: 5000 })
  await h.page.locator('.prompt-plus-menu [data-action="http-trigger"]').click()
  await h.page.locator(".agent-trigger-menu, .agent-option-submenu").first().waitFor({ state: "visible", timeout: 5000 })
  await hideAndVerify("agent", "add+http-trigger")

  // 3) At 1100 px (narrow shown bar): folded PromptOptionsMenu -> second list (effort, model, access) -> hide via agent prompt.hide AND person click.
  await h.page.setViewportSize({ width: 1100, height: 900 })
  await h.page.waitForTimeout(80)
  for (const [field, mode] of [["effort", "agent"], ["model", "agent"], ["access", "click"]]) {
    await ensureShownWithDraft()
    // Ensure settings row is narrower than full content at 1100 px so real PromptOptionsMenu compact button is shown.
    await h.page.evaluate(() => {
      const row = document.querySelector("[data-prompt-bar] .prompt-settings")
      const full = document.querySelector("[data-prompt-bar] .prompt-settings-full")
      if (row && full) {
        row.style.maxWidth = "140px"
        full.style.minWidth = "420px"
      }
    })
    await h.page.waitForTimeout(80)
    await h.page.locator("[data-prompt-configuration-menu]").click({ timeout: 5000 })
    await h.page.locator(".prompt-options-menu").waitFor({ state: "visible", timeout: 5000 })
    await h.page.locator(`.prompt-options-menu [data-prompt-config-field="${field}"]`).click({ timeout: 5000 })
    const secondSel = field === "model" ? ".model-chooser-menu" : ".provider-menu.agent-option-submenu"
    await h.page.locator(secondSel).waitFor({ state: "visible", timeout: 5000 })
    await hideAndVerify(mode, `folded-1100-${field}`)
  }
  await h.page.setViewportSize({ width: 1440, height: 900 })

  // 4) No double signal when floating box opens and closes.
  const beforeFloat = await h.page.evaluate(() => globalThis.__closeSignalCount)
  await h.page.mouse.move(700, 460)
  await h.page.keyboard.type("x")
  await h.page.locator('[data-prompt-bar][data-desktop-floating="true"]').waitFor({ state: "attached", timeout: 5000 })
  await h.page.keyboard.press("Escape")
  await h.page.locator('[data-prompt-bar][data-desktop-floating="false"]').waitFor({ state: "attached", timeout: 5000 })
  await h.page.waitForTimeout(60)
  assert.equal(await h.page.evaluate(() => globalThis.__closeSignalCount) - beforeFloat, 1, "floating open -> close must fire signal exactly once (no double signal)")

  // 5) First load with hidden bar fires 0 signals (both fast and with the floating part held back).
  const hInit = await openHarness(browser, { hidden: true, delayLateMs: 0 })
  t.after(() => hInit.context.close())
  await hInit.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 8000 })
  await hInit.page.waitForTimeout(150)
  assert.equal(await hInit.page.evaluate(() => globalThis.__initCloseSignals), 0, "first load with hidden bar must fire 0 signals")

  const hHeld = await openHarness(browser, { hidden: true, delayLateMs: "manual" })
  t.after(() => hHeld.context.close())
  await hHeld.page.locator('[data-prompt-bar][data-desktop-hidden-pending="true"]').waitFor({ state: "attached", timeout: 8000 })
  await hHeld.page.waitForTimeout(150)
  assert.equal(await hHeld.page.evaluate(() => globalThis.__initCloseSignals), 0, "first load with hidden bar must fire 0 signals while floating part is held back")
  hHeld.releaseLate()
  await hHeld.page.locator('[data-prompt-bar][data-desktop-hidden="true"]').waitFor({ state: "attached", timeout: 8000 })
  await hHeld.page.waitForTimeout(150)
  assert.equal(await hHeld.page.evaluate(() => globalThis.__initCloseSignals), 0, "first load with hidden bar must fire 0 signals after held-back floating part arrives")

  // 6) Shown bar + open menu, agent hides the bar while the floating part is held back: menu closes once and draft stays.
  const hLateHide = await openHarness(browser, { hidden: false, delayLateMs: "manual" })
  t.after(() => hLateHide.context.close())
  const lateAgentRow = hLateHide.page.locator(".agents-panel [data-agent]").first()
  await lateAgentRow.waitFor({ state: "visible", timeout: 5000 })
  await lateAgentRow.click({ timeout: 5000 })
  await hLateHide.page.locator(".window-frame").first().waitFor({ state: "visible", timeout: 5000 })
  await hLateHide.page.waitForTimeout(150)
  const lateTa = hLateHide.page.locator("[data-prompt-input]")
  await lateTa.click()
  await lateTa.fill("keep held-hide draft")
  await hLateHide.page.evaluate(() => {
    globalThis.__lateHideSignals = 0
    document.querySelector("[data-prompt-bar]")?.addEventListener("chariox:floating-prompt-closed", () => {
      globalThis.__lateHideSignals += 1
    })
  })
  await hLateHide.page.locator('[data-prompt-bar] [data-prompt-config-field="model"]').first().click({ timeout: 5000 })
  await hLateHide.page.locator(".model-chooser-menu").first().waitFor({ state: "visible", timeout: 5000 })
  await hLateHide.page.evaluate(() => globalThis.__agentHidePrompt(true))
  await hLateHide.page.waitForTimeout(150)
  hLateHide.releaseLate()
  await hLateHide.page.locator('[data-prompt-bar][data-desktop-hidden="true"][data-desktop-floating="false"]').waitFor({ state: "attached", timeout: 8000 })
  await hLateHide.page.waitForTimeout(80)
  const lateState = await hLateHide.page.evaluate(() => ({
    menus: document.querySelectorAll(".provider-menu, .model-chooser-menu, .prompt-plus-menu, .prompt-options-menu, .agent-trigger-menu").length,
    expandedPromptFields: document.querySelectorAll('[data-prompt-bar] [data-prompt-config-field][aria-expanded="true"]').length,
    draft: document.querySelector("[data-prompt-input]")?.value,
    signals: globalThis.__lateHideSignals,
  }))
  assert.equal(lateState.menus, 0, "held-back agent hide: open menu must close")
  assert.equal(lateState.expandedPromptFields, 0, "held-back agent hide: prompt setting menu state must clear")
  assert.equal(lateState.draft, "keep held-hide draft", "held-back agent hide: draft must be preserved")
  assert.equal(lateState.signals, 1, "held-back agent hide: signal must fire exactly once")
  assert.deepEqual(h.errors, [])
  assert.deepEqual(hInit.errors, [])
  assert.deepEqual(hHeld.errors, [])
  assert.deepEqual(hLateHide.errors, [])
})
