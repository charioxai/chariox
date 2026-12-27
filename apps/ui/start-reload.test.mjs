// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Chrome aborts a loading page's requests when the network changes (ERR_NETWORK_CHANGED), also from this computer.
import assert from "node:assert/strict"
import { existsSync, readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { chromium } from "playwright-core"
import { atLeastPx, atMostPx } from "./measure-px.mjs"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const skip = !executablePath && !process.env.REQUIRE_BROWSER_TESTS ? "No local browser installed" : false
const dist = join(import.meta.dirname, "dist")
const main = readdirSync(join(dist, "assets")).find(name => /^main\..+\.js$/.test(name))
const code = readFileSync(join(dist, "assets", main), "utf8")
const fixedPart = /from"\.\/(part\.[^"]+)"/.exec(code)?.[1] ?? /import"\.\/(part\.[^"]+)"/.exec(code)?.[1]
const parts = Object.fromEntries(readdirSync(join(dist, "assets")).filter(name => name.startsWith("part.")).map(name => [name, readFileSync(join(dist, "assets", name), "utf8")]))
const importsOf = source => [...source.matchAll(/import\("\.\/(part\.[^"]+)"\)/g)].map(found => found[1])
const deviceScreens = Object.values(parts).find(source => /\bas loadScreensOnDemand\b/.test(source))
const decoders = Object.values(parts).flatMap(importsOf).find(name => /\bas contactsListDecoder\b/.test(parts[name]))
const screenParts = deviceScreens ? [...importsOf(deviceScreens), decoders] : []
const laterParts = importsOf(code)
/** `name` and every part it cannot run without. */
const needsOf = (name, seen = new Set()) => {
  if (seen.has(name)) return seen
  seen.add(name)
  for (const [, part] of parts[name].matchAll(/(?:from|import)"\.\/(part\.[^"]+)"/g)) needsOf(part, seen)
  return seen
}
const partWith = mark => screenParts.find(name => [...needsOf(name)].some(part => parts[part].includes(mark)))
const lockScreen = partWith("data-lock-stage"), simSheet = partWith("data-sim-unlock-mode"), keyboard = partWith("data-kbd-target")
const { callScreen } = JSON.parse(readFileSync(join(import.meta.dirname, "dist-test/device-screens.json"), "utf8"))
const startNeeds = new Set(laterParts.flatMap(name => [...needsOf(name)]))
const callScreenNeeds = screenParts.includes(callScreen) ? [...needsOf(callScreen)].filter(name => name !== callScreen && !startNeeds.has(name)) : []

const session = { kernel_id: "kernel-1", daemon_public_key: "key", endpoint_epoch: "1", ws_url: "ws://127.0.0.1:4173/v1/browser", ws_nonce: "nonce" }
const devicePage = "/terminal?local_ui=1", phonePage = "/terminal?local_ui=1&kiosk=1&top_inset=32"
/** Every wait of a second or more takes a tenth of it. */
const hurry = page => page.addInitScript(() => {
  const wait = globalThis.setTimeout
  globalThis.setTimeout = (run, ms, ...rest) => wait(run, ms >= 1_000 ? ms / 10 : ms, ...rest)
})

let browser
test.describe("row 1623", { concurrency: 1, skip }, () => {
test.before(async () => { browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] }) })
test.after(() => browser?.close())

/** Opens the built page. `answer(file, load)` may answer a request of the load-th load itself: "abort", a status, a wait in ms, or a promise of one of them. */
async function open(t, answer = () => undefined, path = "/terminal", prepare = async () => {}) {
  const page = await browser.newPage({ viewport: { width: 360, height: 760 } })
  t.after(() => page.close())
  // Chrome keeps 250 entries by itself, fewer than a started page has: a part that comes late would be missing.
  await page.addInitScript(() => performance.setResourceTimingBufferSize(2_000))
  await prepare(page)
  const loads = [], logs = []
  page.on("console", message => logs.push(message.text()))
  await page.route("**/*", async route => {
    const request = route.request(), url = new URL(request.url())
    if (request.isNavigationRequest()) loads.push(Date.now())
    const file = url.pathname === "/terminal" ? "index.html" : url.pathname.slice(1)
    const own = await answer(file.replace("assets/", ""), loads.length, request)
    if (own === "abort") return route.abort("connectionaborted")
    if (own >= 200 && own < 600) return route.fulfill({ status: own, body: "" })
    if (own) await new Promise(done => setTimeout(done, own).unref())
    if (url.pathname.startsWith("/v1/")) return route.fulfill({ json: session })
    return existsSync(join(dist, file)) ? route.fulfill({ path: join(dist, file) }) : route.abort()
  })
  await page.goto("http://127.0.0.1:4173" + path)
  return { page, loads, logs, started: () => page.locator('[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 45_000 }) }
}
const quiet = page => page.waitForTimeout(3_500)
/** Waits for something that takes as long as this computer is busy. */
const until = async done => { for (const end = Date.now() + 45_000; !done() && Date.now() < end;) await new Promise(next => setTimeout(next, 50)) }

test("a page whose first code did not load reloads itself, with a longer gap each time, until it starts", async t => {
  assert.ok(fixedPart, "main has a fixed part")
  const { loads, started, page } = await open(t, (file, load) => file === fixedPart && load < 3 ? "abort" : undefined)
  await started()
  assert.equal(loads.length, 3)
  assert.ok(loads[1] - loads[0] >= 1_000 && loads[2] - loads[1] >= 2_000, String(loads.map(at => at - loads[0])))
  assert.equal(await page.evaluate(() => sessionStorage.getItem("chariox.start-reloads")), null, "a later failure starts with the short gap again")
  await quiet(page)
  assert.equal(loads.length, 3, "a page that has started is left alone")
})

test("a page whose later start did not load reloads itself", async t => {
  const { loads, started } = await open(t, (file, load) => laterParts.includes(file) && load === 1 ? "abort" : undefined)
  await started()
  assert.equal(loads.length, 2)
})

test("the page waits for a kernel that is not there yet before it reloads", async t => {
  let asked = 0
  const { loads, started } = await open(t, (file, load, request) => {
    if (file === "index.html" && !request.isNavigationRequest()) return ++asked < 3 ? "abort" : undefined
    return file === fixedPart && load === 1 ? "abort" : undefined
  })
  await started()
  assert.deepEqual([loads.length, asked], [2, 3])
})

test("styles that did not load are asked for again without a reload", async t => {
  let asked = 0
  const { loads, started, page } = await open(t, file => file.endsWith(".css") && ++asked === 1 ? "abort" : undefined)
  await started()
  await page.waitForFunction(() => [...document.styleSheets].some(sheet => { try { return sheet.href && sheet.cssRules.length > 0 } catch { return false } }), null, { timeout: 20_000 })
  assert.equal(loads.length, 1)
})

test("a slow start is not reloaded", async t => {
  const { loads, started } = await open(t, file => file === fixedPart ? 4_000 : undefined)
  await started()
  assert.equal(loads.length, 1)
})

test("a refused sign-in is not repeated or reloaded, a sign-in the network cut off is, and the ticket is in no log", async t => {
  const address = "/terminal?local_ui=1#local_ui_ticket=secret-of-this-test"
  let refusals = 0
  const refused = await open(t, file => { if (!file.startsWith("v1/")) return undefined; refusals += 1; return 403 }, address)
  await refused.page.locator('[data-terminal-boot="error"]').waitFor({ state: "attached" })
  await quiet(refused.page)
  assert.equal(refused.loads.length, 1)
  const shown = await refused.page.evaluate(() => {
    const alert = document.querySelector('[role="alert"]'), link = alert.querySelector("a"), light = color => { const [r, g, b] = color.match(/[\d.]+/g).map(Number); return (r + g + b) / 3 }
    const box = element => element.getBoundingClientRect().toJSON()
    const look = getComputedStyle(alert), middle = link.getBoundingClientRect()
    return { alert: box(alert), link: box(link), viewport: { width: innerWidth, height: innerHeight }, onTop: document.elementFromPoint(middle.x + middle.width / 2, middle.y + middle.height / 2) === link, readable: Math.abs(light(look.color) - light(look.backgroundColor)) > 100 }
  })
  const inside = at => at.height > 0 && atLeastPx(at.top, 0) && atMostPx(at.bottom, shown.viewport.height) && atLeastPx(at.left, 0) && atMostPx(at.right, shown.viewport.width)
  assert.deepEqual({ text: inside(shown.alert), link: inside(shown.link), onTop: shown.onTop, readable: shown.readable }, { text: true, link: true, onTop: true, readable: true }, "row 1793: the person sees why it did not start, and Reload")
  assert.equal(refusals, 1, "a refusal is an answer: it is not asked for again")
  const methods = []
  const cut = await open(t, (file, load, request) => {
    if (!file.startsWith("v1/")) return undefined
    methods.push(request.method())
    return load === 1 ? "abort" : 401
  }, address)
  await until(() => cut.loads.length > 1 && methods.length > 4)
  await quiet(cut.page)
  assert.deepEqual(methods, ["POST", "POST", "POST", "POST", "POST"], "four tries for a lost answer, then one on the reloaded page, which still has the ticket; the refusal ends it")
  assert.equal(cut.loads.length, 2)
  const asked = methods.length
  const early = await open(t, (file, load, request) => {
    if (file.startsWith("v1/")) { methods.push(request.postData()); return 403 }
    return file === fixedPart && load === 1 ? "abort" : undefined
  }, address)
  await until(() => methods.length > asked)
  await quiet(early.page)
  assert.equal(methods.at(-1), JSON.stringify({ ticket: "secret-of-this-test" }), "a ticket not used yet is still in the address")
  for (const { logs } of [refused, cut, early]) assert.doesNotMatch(logs.join("\n"), /secret-of-this-test/)
})

test("a page that has started is not reloaded when a part fails later", async t => {
  let cut = false
  const { page, loads, started } = await open(t, () => cut ? "abort" : undefined)
  await started()
  cut = true
  await page.evaluate(() => {
    const script = document.createElement("script")
    script.type = "module"; script.src = "/assets/gone.js"
    document.head.append(script)
    document.dispatchEvent(new Event("chariox:start-load-failed"))
  })
  await quiet(page)
  assert.equal(loads.length, 1)
})

test("a device's own page starts with the parts it needs loaded, and reloads itself when a piece of it did not load", async t => {
  assert.equal(screenParts.filter(Boolean).length, 8, String(screenParts))
  await Promise.all(screenParts.map(async part => {
    let loaded = false
    const { page, loads, started } = await open(t, (file, load) => {
      if (file === part && load === 1) return "abort"
      if (file === part) { loaded = true; return 600 }
    }, devicePage)
    await started()
    assert.deepEqual([loads.length, loaded], [2, true], part)
    assert.equal(await page.evaluate(name => performance.getEntriesByType("resource").some(entry => entry.name.endsWith(name) && entry.responseEnd > 0), part), true, "the page started after the piece was in")
  }))
})

test("a device's own page reloads itself when a file its call screen needs did not load", async t => {
  assert.ok(screenParts.includes(callScreen) && !startNeeds.has(callScreen), "the call screen must stay in its own on-demand chunk")
  assert.ok(callScreenNeeds.length > 0, "the call screen needs files of its own")
  const needed = callScreenNeeds[0]
  const { page, loads, started } = await open(t, (file, load) => file === needed && load === 1 ? "abort" : undefined, devicePage)
  await started()
  assert.equal(loads.length, 2)
  assert.equal(await page.evaluate(name => performance.getEntriesByType("resource").some(entry => entry.name.endsWith(name) && entry.responseEnd > 0), needed), true)
})

test("a device's own page starts without a part it draws on demand after five reloads, and says so once", async t => {
  await Promise.all([[callScreen, phonePage], [keyboard, phonePage], [simSheet, phonePage], [lockScreen, devicePage]].map(async ([part, path]) => {
    assert.ok(part, path)
    const { page, loads, logs, started } = await open(t, file => file === part ? "abort" : undefined, path, hurry)
    await started()
    assert.equal(loads.length, 6)
    await quiet(page)
    assert.equal(loads.length, 6)
    assert.equal(logs.filter(line => line.includes("started without a part")).length, 1)
    assert.ok(await page.evaluate(() => document.querySelector("[data-terminal-os]")?.childElementCount) > 0, "the page is empty")
    assert.equal(await page.evaluate(() => Object.keys(sessionStorage).filter(key => key.startsWith("chariox.start-reloads")).length), 0)
  }))
})

for (const end of ["arrives", "fails"]) test(`a device's own page starts without a part it draws on demand that hangs, and stands when it ${end} later`, async t => {
  await Promise.all([[callScreen, phonePage], [keyboard, phonePage], [simSheet, phonePage], [lockScreen, devicePage]].map(async ([part, path]) => {
    assert.ok(part, path)
    let release
    const hanging = new Promise(resolve => { release = resolve })
    const { page, loads, logs, started } = await open(t, file => file === part ? hanging : undefined, path, hurry)
    const said = text => logs.filter(line => line.includes(text)).length
    const arrived = () => page.evaluate(name => performance.getEntriesByType("resource").some(entry => entry.name.endsWith(name) && entry.responseStatus === 200), part)
    await started()
    assert.ok(Date.now() - loads[0] >= 1_000, "it waits its time first")
    assert.deepEqual([said("still loading after 10 s"), await arrived()], [1, false], part)
    release(end === "fails" ? "abort" : undefined)
    if (end === "fails") await until(() => said("did not load after the start either") > 0)
    else await page.waitForFunction(name => performance.getEntriesByType("resource").some(entry => entry.name.endsWith(name) && entry.responseStatus === 200), part)
    await quiet(page)
    assert.deepEqual([loads.length, said("did not load after the start either")], [1, end === "fails" ? 1 : 0], part)
    assert.ok(await page.evaluate(() => document.querySelector("[data-terminal-os]")?.childElementCount) > 0, "the page is empty")
  }))
})

test("a phone's page does not start without its lock screen, however often that fails", async t => {
  assert.ok(lockScreen)
  const { loads, logs, started, page } = await open(t, (file, load) => file === lockScreen && load < 7 ? "abort" : undefined, phonePage, hurry)
  await started()
  assert.equal(loads.length, 7)
  assert.equal(logs.filter(line => line.includes("started without a part")).length, 0)
  assert.equal(await page.evaluate(name => performance.getEntriesByType("resource").some(entry => entry.name.endsWith(name) && entry.responseEnd > 0), lockScreen), true)
})

test("a page asks again when the kernel takes its question and stays silent", async t => {
  let asked = 0
  const { loads, started } = await open(t, (file, load, request) => {
    if (file === "index.html" && !request.isNavigationRequest()) return ++asked === 1 ? 120_000 : undefined
    return file === fixedPart && load === 1 ? "abort" : undefined
  })
  await started()
  assert.deepEqual([loads.length, asked], [2, 2])
})

test("a device's own page still stands when every later part fails at once", async t => {
  let cut = false
  const { page, loads, started } = await open(t, () => cut ? "abort" : undefined, devicePage)
  await page.exposeFunction("cutLater", () => { cut = true })
  await page.addInitScript(() => new MutationObserver((_, watch) => {
    if (document.documentElement?.dataset.terminalBoot === "ready") { watch.disconnect(); globalThis.cutLater() }
  }).observe(document, { attributes: true, subtree: true }))
  loads.length = 0
  await page.reload()
  await started()
  await quiet(page)
  assert.equal(cut, true)
  assert.equal(loads.length, 1)
  assert.ok(await page.evaluate(() => document.querySelector("[data-terminal-os]")?.childElementCount) > 0, "the page is empty")
})

test("any other page does not wait for these parts", async t => {
  const { page, loads, started } = await open(t, file => screenParts.includes(file) ? "abort" : undefined)
  await started()
  await quiet(page)
  assert.equal(loads.length, 1)
})
})
