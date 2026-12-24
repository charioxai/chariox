// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2335: a lock and an unlock change only the outer frame of the desktop. The real shell in a real browser: only that knows how many
// elements it works out anew, and what a press, a key or a reader for blind people reaches behind the lock screen.
import assert from "node:assert/strict"
import { existsSync, readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const origin = "http://127.0.0.1:4173"

const lockedPhone = `
import { createDataStore, startNavigator } from "@chariox/terminal-domain"
import { defaultLook } from "@chariox/terminal-os-model"
import { startTerminalOs } from "@chariox/ui-shell"
import { FakeKernel, id, memoryResourcePersistence, memoryStorage } from "@chariox/ui-shell/terminal-os/shell-test-support"
class Phone extends FakeKernel {
  snapshot() {
    const reply = super.snapshot(), list = reply.RoomListSnapshot.snapshot, first = list.sessions[0]
    list.sessions = [first, ...Array.from({ length: 20 }, (_, n) => ({ ...first, id: "room-x" + n, alias: "Room " + n, last_activity_at_ms: 10 + n, pinned: n < 6, workflows: [], agents: [0, 1, 2].map(a => ({ ...first.agents[0], id: "agent-x" + n + "-" + a, alias: "helper " + a })) }))]
    return reply
  }
}
const phone = new Phone(id("phone-1")), data = createDataStore({ principal: "person-1", persistence: memoryResourcePersistence() })
const entries = [{ kernelId: id("phone-1"), displayName: "Phone", machineId: "phone", machineName: "phone", issuer: "cloud", presence: "online" }]
const navigator = startNavigator({ directory: { list: async () => entries, onChanged: () => () => {} }, openKernelLink: () => phone, data, now: () => Date.now() })
const look = defaultLook()
startTerminalOs(document, { look: { current: () => look, subscribe: () => () => {}, writable: () => false, set: async () => {} }, identity: { principal: async () => "person-1", lastPrincipal: () => null, userId: () => null }, storage: memoryStorage(), navigator, data, localKernelId: id("phone-1") })
phone.setStatus({ state: "ready", protocol: 1050 })
const push = (area, result) => phone.emit({ event: "kernel_resource_changed", resource: area ? "device_area" : "device_areas", params: area ? { area } : {}, revision: JSON.stringify(result), body: { snapshot: { data: { result } } } })
push("", { op: "areas", areas: [{ area: "lock", availability: { state: "available", service: "chariox" } }] })
globalThis.phone = { lock: locked => push("lock", { op: "lock", lock: { pin_configured: true, locked, chariox_locked: locked, shell_locked: false, screen_blanked: false, auto_lock_secs: 300, failed_attempts: 0, enforced_for_client: true, do_not_disturb: false } }) }
`
// The fake kernel lives beside the page tests: its imports of Node's own modules have no use here, except the recorded answers it reads.
const wire = join(import.meta.dirname, "../kernel/tests/client-wire")
const nodeModules = { name: "node-modules", setup(bundler) {
  bundler.onResolve({ filter: /^(jsdom|node:.*)$/ }, ({ path }) => ({ path, namespace: "node-modules" }))
  bundler.onLoad({ filter: /.*/, namespace: "node-modules" }, ({ path }) => ({ contents: path === "node:fs"
    ? `const files = ${JSON.stringify(Object.fromEntries(readdirSync(wire).filter(name => name.endsWith(".json")).map(name => [name, readFileSync(join(wire, name), "utf8")])))}; export const readFileSync = url => files[String(url).split("/").pop()]`
    : path === "jsdom" ? "export class JSDOM {}" : "const none = () => {}; export default none; export { none as ok, none as equal, none as deepEqual, none as strictEqual }" }))
} }
let bundle
const phoneBundle = () => bundle ??= build({ stdin: { contents: lockedPhone, resolveDir: join(import.meta.dirname, "../../packages/ui-shell") }, bundle: true, write: false, format: "esm", platform: "browser", target: "es2022", plugins: [nodeModules], loader: { ".woff2": "dataurl" }, define: { "import.meta.url": JSON.stringify(origin + "/client.js"), "process.env.NODE_ENV": '"production"' } }).then(result => result.outputFiles[0].text)

async function openPhone(t) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await (await browser.newContext({ viewport: { width: 412, height: 869 }, isMobile: true, hasTouch: true })).newPage()
  const errors = []
  page.on("pageerror", error => errors.push(error.message))
  t.after(() => assert.deepEqual(errors, []))
  await page.route("**/*", route => route.request().resourceType() === "document" ? route.fulfill({ contentType: "text/html", body: '<!doctype html><meta name="viewport" content="width=device-width"><div id="app"></div>' }) : route.fulfill({ status: 404, body: "" }))
  await page.goto(origin)
  await page.addScriptTag({ type: "module", content: await phoneBundle() })
  await page.locator(".prompt-composer").first().waitFor()
  await page.waitForTimeout(1500)
  const lock = async locked => { await page.evaluate(value => globalThis.phone.lock(value), locked); await page.locator("[data-device-lock-screen]").waitFor({ state: locked ? "visible" : "detached" }); await page.waitForTimeout(400) }
  /** How many elements the browser works out anew while `act` runs. */
  const workedOut = async act => {
    await browser.startTracing(page, { categories: ["disabled-by-default-devtools.timeline", "devtools.timeline"] })
    await act()
    const { traceEvents } = JSON.parse((await browser.stopTracing()).toString())
    return traceEvents.reduce((sum, event) => sum + (event.name === "UpdateLayoutTree" ? event.args.elementCount ?? 0 : 0), 0)
  }
  return { page, lock, workedOut }
}

test("a lock and an unlock leave the look of the windows alone", async t => {
  const phone = await openPhone(t)
  if (!phone) return
  const { page, lock, workedOut } = phone
  // The first lock loads the lock screen and its style sheet, which concerns every element once.
  await lock(true); await lock(false)
  const before = await page.screenshot({ animations: "disabled", caret: "hide" })
  const behind = await page.locator(".shell *").count()
  const locking = await workedOut(() => lock(true)), unlocking = await workedOut(() => lock(false))
  t.diagnostic(`${behind} elements behind the lock screen; worked out anew: ${locking} at the lock, ${unlocking} at the unlock`)
  assert.ok(behind > 300, `${behind} elements`)
  assert.ok(locking < behind / 2, `${locking} of ${behind} at the lock`)
  assert.ok(unlocking < behind / 2, `${unlocking} of ${behind} at the unlock`)
  assert.ok(before.equals(await page.screenshot({ animations: "disabled", caret: "hide" })), "the desktop looks as before")
})

test("behind the lock screen nothing takes a key, a press or the focus, and a reader for blind people finds nothing", async t => {
  const phone = await openPhone(t)
  if (!phone) return
  const { page, lock } = phone
  const field = page.locator(".prompt-composer").first(), text = () => field.evaluate(element => element.value ?? element.textContent)
  await field.focus(); await page.keyboard.type("before")
  assert.equal(await text(), "before")
  const box = await field.boundingBox()
  await page.evaluate(() => { globalThis.heard = []; for (const type of ["pointerdown", "click", "keydown", "focusin"]) document.querySelector(".shell").addEventListener(type, event => heard.push(type), true) })
  await lock(true)
  await page.keyboard.type("x")
  await page.evaluate(() => { for (const element of document.querySelectorAll(".shell button, .shell textarea, .shell input, .shell [tabindex]")) element.focus() })
  for (let n = 0; n < 12; n++) { await page.keyboard.press("Tab"); assert.equal(await page.evaluate(() => Boolean(document.activeElement.closest(".shell"))), false, "Tab stays out") }
  await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height / 2)
  assert.deepEqual(await page.evaluate(() => heard), [])
  const tree = await (await page.context().newCDPSession(page)).send("Accessibility.getFullAXTree")
  const names = tree.nodes.filter(node => !node.ignored).map(node => node.name?.value ?? "").join("\n")
  assert.doesNotMatch(names, /Room \d|before/)
  await lock(false)
  assert.equal(await text(), "before")
  await field.focus(); await page.keyboard.type(" after")
  assert.equal(await text(), "before after")
})

test("behind the lock screen no movement runs, and it goes on after the unlock", async t => {
  const phone = await openPhone(t)
  if (!phone) return
  const { page, lock } = phone
  await page.evaluate(() => {
    document.head.append(Object.assign(document.createElement("style"), { textContent: "@keyframes turn { to { rotate: 1turn } } #turning { animation: turn .1s linear infinite }" }))
    globalThis.turns = 0
    document.querySelector(".shell").append(Object.assign(document.createElement("i"), { id: "turning", onanimationiteration: () => { turns++ } }))
  })
  const turnsIn = async ms => { const from = await page.evaluate(() => turns); await page.waitForTimeout(ms); return await page.evaluate(() => turns) - from }
  assert.ok(await turnsIn(600) > 1)
  await lock(true)
  assert.equal(await turnsIn(600), 0)
  await lock(false)
  assert.ok(await turnsIn(600) > 1)
})

test("a sheet that is open at the lock hears no key of the lock screen, and is open at the same place after the unlock", async t => {
  const phone = await openPhone(t)
  if (!phone) return
  const { page, lock } = phone
  await lock(true); await lock(false)
  await page.getByRole("button", { name: "Open Rooms" }).first().tap()
  const sheet = page.getByRole("dialog", { name: "Rooms" })
  await sheet.waitFor()
  await page.waitForTimeout(600)
  const scrolled = move => sheet.evaluate((element, move) => {
    const list = [element, ...element.querySelectorAll("*")].find(part => part.scrollHeight > part.clientHeight + 40 && /auto|scroll/.test(getComputedStyle(part).overflowY))
    if (move) list.scrollTop = 120
    return list.scrollTop
  }, move)
  assert.equal(await scrolled(true), 120)
  await lock(true)
  for (const key of ["Escape", "Tab", "Tab", "Shift+Tab", "Escape"]) {
    await page.keyboard.press(key)
    assert.equal(await page.evaluate(() => Boolean(document.activeElement.closest("[data-device-lock-screen]"))), true, `the lock screen keeps the focus at ${key}`)
  }
  await lock(false)
  assert.equal(await sheet.count(), 1, "still open")
  assert.equal(await scrolled(false), 120)
  await page.keyboard.press("Escape")
  await sheet.waitFor({ state: "detached" })
})
