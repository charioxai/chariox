// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1546: a ringing call is drawn on top of the desktop first and becomes modal right after. Real input in a real browser: only that
// knows what is modal, what is on top, and what a press or a key reaches.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const origin = "http://127.0.0.1:4173"
const statusBar = 32

const phoneShell = `
import { createElement as h, useState } from "react"
import { createRoot } from "react-dom/client"
import { DataProvider } from "@chariox/ui-shell/terminal-os/data/data-context"
import { Overlay } from "@chariox/ui-shell/terminal-os/overlay"
import { phoneShellStyles } from "@chariox/ui-shell/terminal-os/phone-shell-styles"
import { IncomingCallSurface } from "@chariox/ui-shell/terminal-os/programs/phone/incoming-call-surface"
import { terminalOsStyles } from "@chariox/ui-shell/terminal-os/styles"
import { usePhoneScreenBack } from "@chariox/ui-shell/terminal-os/use-phone-screen-back"
const store = { view: () => ({ state: "missing" }), holders: () => [], subscribe: () => () => {} }
const kernel = { id: "phone-1", name: "Phone", shared: false, connectivity: { state: "connected" }, availability: { listed: true } }
const entry = (n, answerable) => ({ key: "phone-1/call-ring-c" + n, kernel, answerable, card: { kind: "needs_you", origin: { kind: "chariox" }, interaction: {
  id: "call-ring-c" + n, cardType: "incoming_call", message: "Incoming call", title: "Call " + n, requestedAtMs: 1, call: { number: null, contactName: "Caller " + n, machineId: "phone", machineName: "Phone" },
  choices: [{ id: "answer", label: "Answer", style: "primary" }, { id: "decline", label: "Decline", style: "danger" }] } } })
export const log = { bar: 0, field: 0, back: 0, escape: 0, answered: [], drawn: [] }
let set
function Back() { usePhoneScreenBack(() => { log.back++ }); return null }
function Phone() {
  const [state, setState] = useState({ calls: [], locked: false, sheet: false, off: false })
  set = setState
  return h(DataProvider, { store },
    h("div", { className: "phone-status-bar", style: { height: ${statusBar} } }, h("button", { type: "button", id: "bar", onPointerDown: () => { log.bar++ }, onClick: () => { log.bar++ } }, "Quick settings")),
    h("div", { className: "shell variant-a", "data-phone-window": "true" },
      h(Back), h("textarea", { id: "field", "aria-label": "Prompt", onInput: () => { log.field++ } }),
      state.sheet ? h(Overlay, { label: "Sheet", className: "", open: true, onClose() {}, dismissible: true }, h("button", { type: "button", id: "in-sheet" }, "In the sheet")) : null,
      state.calls.length ? h(IncomingCallSurface, { entries: state.calls.map(n => entry(n, !state.off)), device: { kind: "phone" }, compact: true, locked: state.locked, localKernelId: "phone-1", pendingKeys: new Set(), onAnswer: (_, choice) => { log.answered.push(choice) }, onCallScreenDrawn: card => { log.drawn.push([card, document.querySelector("dialog.call-layer").matches(":modal")]) } }) : null))
}
export const calls = (...calls) => set(state => ({ ...state, calls }))
export const lock = locked => set(state => ({ ...state, locked }))
export const switchOff = off => set(state => ({ ...state, off }))
export const openSheet = () => set(state => ({ ...state, sheet: true }))
export function show() {
  document.head.append(Object.assign(document.createElement("style"), { textContent: terminalOsStyles + phoneShellStyles }))
  document.addEventListener("keydown", event => { if (event.key === "Escape") log.escape++ })
  createRoot(document.querySelector(".terminal-os")).render(h(Phone))
}
`
let bundle
const phoneBundle = () => bundle ??= build({ stdin: { contents: phoneShell, resolveDir: join(import.meta.dirname, "../../packages/ui-shell") }, bundle: true, write: false, format: "iife", globalName: "phone", platform: "browser", target: "es2022", define: { "import.meta.url": JSON.stringify(origin + "/client.js"), "process.env.NODE_ENV": '"production"' } }).then(result => result.outputFiles[0].text)

/** `held` keeps the browser's word that the call is drawn from the page until `release`, so the moment between the two stands still. */
async function openPhone(t) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await (await browser.newContext({ viewport: { width: 412, height: 800 }, isMobile: true, hasTouch: true })).newPage()
  const errors = []
  page.on("pageerror", error => errors.push(error.message))
  t.after(() => assert.deepEqual(errors, []))
  await page.route("**/*", route => route.fulfill({ contentType: "text/html", body: `<!doctype html><meta name="viewport" content="width=device-width"><div class="terminal-os" data-look="" data-phone-status-bar="true" style="--phone-status-height:${statusBar}px"></div>` }))
  await page.goto(origin)
  await page.evaluate(() => {
    const Real = PerformanceObserver, waiting = []
    let held = true
    globalThis.release = () => { held = false; for (const run of waiting.splice(0)) run() }
    globalThis.hold = () => { held = true }
    globalThis.PerformanceObserver = class extends Real {
      static supportedEntryTypes = Real.supportedEntryTypes
      constructor(heard) { super((list, self) => { if (held) waiting.push(() => heard(list, self)); else heard(list, self) }) }
    }
  })
  await page.addScriptTag({ content: await phoneBundle() })
  await page.evaluate(() => globalThis.phone.show())
  await page.locator("#field").waitFor()
  const call = page.locator("dialog.call-layer")
  return {
    page, call,
    log: () => page.evaluate(() => structuredClone(globalThis.phone.log)),
    async sheet() {
      await page.evaluate(() => globalThis.phone.openSheet())
      await page.locator("[data-phone-sheet] #in-sheet").waitFor()
      await page.locator("#field[inert]").waitFor()
    },
    calls: (...calls) => page.evaluate(calls => globalThis.phone.calls(...calls), calls),
    /** The screen is up and the browser has drawn it. */
    async rings(name) {
      await page.locator(`dialog.call-layer[aria-label="Incoming call from ${name}"]`).waitFor()
      await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(done, 50)))))
    },
    async modal() { await page.locator("dialog.call-layer:modal").waitFor() },
    release: () => page.evaluate(() => globalThis.release()),
    state: () => call.evaluate(dialog => ({
      modal: dialog.matches(":modal"),
      focus: document.activeElement === dialog ? "the call itself" : dialog.contains(document.activeElement) ? document.activeElement.textContent : `outside: ${document.activeElement?.id || document.activeElement?.tagName}`,
      onTop: [[206, 60], [206, 400], [10, 790]].every(([x, y]) => dialog.contains(document.elementFromPoint(x, y))),
    })),
  }
}

/** Presses, types and moves the focus behind the call. */
async function reachBehind({ page, call }) {
  await page.touchscreen.tap(60, 16)
  await page.mouse.click(60, 16)
  await page.keyboard.type("x")
  await page.evaluate(() => document.querySelector("#field").focus())
  await page.keyboard.type("y")
  await page.keyboard.press("Escape")
  await page.evaluate(() => history.back())
  await page.waitForTimeout(50)
  assert.equal(await call.count(), 1, "Escape and Back leave the call on the screen")
}

/** What a reader for blind people finds: the named dialog, and what in it has the focus. */
async function spoken(page) {
  const { nodes } = await (await page.context().newCDPSession(page)).send("Accessibility.getFullAXTree")
  const has = (node, name) => node.properties?.some(property => property.name === name && property.value.value === true)
  const dialog = nodes.find(node => node.role?.value === "dialog" && !node.ignored)
  const focused = nodes.findLast(node => has(node, "focused") && ["button", "dialog"].includes(node.role?.value))
  return { dialog: dialog?.name?.value, modal: Boolean(dialog && has(dialog, "modal")), focus: focused === dialog ? "the call itself" : focused?.name?.value }
}

for (const sheet of [null, "over an open sheet", "and a sheet that opens meanwhile stays below it"]) {
  test(`a ringing call is drawn before it is modal, and nothing behind it can be reached in between${sheet ? `, ${sheet}` : ""}`, async t => {
    const phone = await openPhone(t)
    if (!phone) return
    const { page, call } = phone
    const early = sheet === "over an open sheet"
    if (early) await phone.sheet()
    else await page.locator("#field").focus()
    await phone.calls(1)
    await phone.rings("Caller 1")
    if (sheet && !early) await phone.sheet()
    const first = await phone.state()
    assert.deepEqual({ ...first, focus: "" }, { modal: false, focus: "", onTop: true }, "drawn, not modal yet")
    const seen = await page.screenshot(), heard = await spoken(page)
    assert.deepEqual(heard, { dialog: "Incoming call from Caller 1", modal: true, focus: first.focus })
    await reachBehind(phone)
    assert.deepEqual([(await phone.log()).bar, (await phone.log()).field, await phone.state()], [0, 0, first])
    const before = await phone.log()

    await phone.release()
    await phone.modal()
    assert.deepEqual(await phone.state(), { ...first, modal: true }, "the focus stays where it was")
    assert.ok(seen.equals(await page.screenshot()), "nothing moves when it becomes modal")
    assert.deepEqual(await spoken(page), heard)
    assert.deepEqual((await phone.log()).drawn, [["call-ring-c1", false]], "the ring tone does not wait for the modal")
    await reachBehind(phone)
    const after = await phone.log()
    assert.deepEqual([after.bar, after.field], [0, 0])
    assert.deepEqual([after.escape, after.back], [before.escape * 2, before.back * 2], "Escape and Back do the same as behind a modal")

    await call.getByRole("button", { name: "Answer" }).tap()
    assert.deepEqual((await phone.log()).answered, ["answer"])
    await phone.calls()
    await call.waitFor({ state: "detached" })
    if (!sheet) assert.equal(await page.evaluate(() => document.activeElement.id), "field", "the focus goes back")
    await page.touchscreen.tap(60, 16)
    assert.ok((await phone.log()).bar > 0, "the desktop can be used again")
  })
}

test("Answer works before the call is modal", async t => {
  const phone = await openPhone(t)
  if (!phone) return
  await phone.calls(1)
  await phone.rings("Caller 1")
  await phone.call.getByRole("button", { name: "Answer" }).tap()
  assert.deepEqual([(await phone.log()).answered, (await phone.state()).modal], [["answer"], false])
  await phone.calls()
  await phone.call.waitFor({ state: "detached" })
  await phone.page.touchscreen.tap(60, 16)
  assert.ok((await phone.log()).bar > 0, "a call that ends before it is modal leaves the desktop usable")
})

test("the call keeps the focus when its buttons are off, from the start or while it rings", async t => {
  for (const early of [true, false]) {
    const phone = await openPhone(t)
    if (!phone) return
    const { page, call } = phone
    await page.locator("#field").focus()
    if (early) await page.evaluate(() => globalThis.phone.switchOff(true))
    await phone.calls(1)
    await phone.rings("Caller 1")
    if (!early) await page.evaluate(() => globalThis.phone.switchOff(true))
    await call.locator("button:not(:disabled)").first().waitFor({ state: "detached" })
    if (early) assert.equal((await phone.state()).focus, "the call itself")
    await reachBehind(phone)
    assert.deepEqual([await phone.state(), (await phone.log()).field], [{ modal: false, focus: "the call itself", onTop: true }, 0])
    await phone.release()
    await phone.modal()
    assert.deepEqual(await phone.state(), { modal: true, focus: "the call itself", onTop: true })
    await reachBehind(phone)
    assert.equal((await phone.log()).field, 0)
    await phone.calls()
    await call.waitFor({ state: "detached" })
    assert.equal(await page.evaluate(() => document.activeElement.id), "field", "the focus goes back")
  }
})

test("a second call and a lock while it rings keep the call on top", async t => {
  const phone = await openPhone(t)
  if (!phone) return
  const { page } = phone
  await page.locator("#field").focus()
  await phone.calls(1)
  await phone.rings("Caller 1")
  await page.evaluate(() => globalThis.phone.lock(true))
  await page.waitForTimeout(50)
  const first = await phone.state()
  assert.deepEqual([first.modal, first.onTop], [false, true])
  await phone.calls(2)
  await phone.rings("Caller 2")
  assert.deepEqual(await phone.state(), first, "the second call before the first one was modal")
  await reachBehind(phone)
  await phone.release()
  await phone.modal()
  await page.evaluate(() => { globalThis.hold(); globalThis.phone.lock(false) })
  await phone.calls(3)
  await phone.rings("Caller 3")
  assert.deepEqual(await phone.state(), first, "the third one after the second was modal")
  await reachBehind(phone)
  const { bar, field } = await phone.log()
  assert.deepEqual([bar, field], [0, 0])
  await phone.calls()
  await phone.call.waitFor({ state: "detached" })
  assert.equal(await page.evaluate(() => document.activeElement.id), "field")
})

test("a call over the quick settings, which are modal, can be used at once, and one the browser says nothing about becomes modal too", async t => {
  const phone = await openPhone(t)
  if (!phone) return
  const { page } = phone
  await page.evaluate(() => { const quick = Object.assign(document.createElement("dialog"), { id: "quick" }); document.querySelector(".shell").append(quick); quick.showModal() })
  await phone.calls(1)
  await phone.rings("Caller 1")
  const over = await phone.state()
  assert.ok(over.modal && over.onTop && !over.focus.startsWith("outside"), JSON.stringify(over))
  await phone.calls()
  await phone.call.waitFor({ state: "detached" })
  await page.evaluate(() => document.querySelector("#quick").remove())
  await phone.calls(2)
  await phone.rings("Caller 2")
  assert.equal((await phone.state()).modal, false)
  await phone.modal()
})
