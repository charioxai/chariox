// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import type { Page } from "playwright-core"
import { act } from "react"
import type { KernelId } from "@chariox/terminal-domain"
import { appears } from "./appears-test-support.js"
import { observeMachineNameRoom } from "./machine-name-room.js"
import { mount } from "./shell-test-support.js"
import { agentPresenceStyles } from "./ui-actions/agent-presence-styles.js"
import { terminalOsStyles } from "./styles.js"

const requireBrowser = process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true"
const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
  .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))

const machine = "chariox-production-worker-eu-west-01 (7C41)"

/** The status pills of the System bar, each with a long text, as the shell draws them. */
const pills = `<span class="battery-saving-sign" role="img"><svg class="battery-saving-leaf" width="14" height="14"></svg></span>`
  + `<div class="system-window-reference ui-agent-pill" role="status" data-color="blue"><span class="ui-agent-dot"></span><span class="system-window-label">Reviewer, Assistant and Researcher are using your screen</span></div>`
  + `<span class="camera-in-use-pill" role="status"><span class="camera-in-use-dot"></span><span class="camera-in-use-text">Camera in use</span></span>`
  + `<div class="browser-audio-pill"><button type="button" class="browser-audio-pill-main"><span class="browser-audio-label">Playing in Release notes and two more windows</span></button><button type="button" class="browser-audio-pill-mute"></button></div>`

/** The desktop shell with a second machine and an open Room, as a page a browser can lay out. */
async function deskPage(t: test.TestContext) {
  const shell = await mount(t, { entries: [
    { kernelId: "k1" as KernelId, displayName: machine, issuer: "cloud", presence: "online" },
    { kernelId: "k2" as KernelId, displayName: "chariox-build-farm-eu-central-02 (B2D9)", issuer: "cloud", presence: "online" },
  ] })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1026 }) })
  await shell.openRoom()
  await appears(() => shell.doc.querySelector(".system-bar > .machine-chip .machine-name-suffix"), "the System bar names the machine")
  await appears(() => shell.doc.querySelector(".system-window-strip .system-window-reference"), "the Room's window is in the System bar")
  return `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${agentPresenceStyles}</style>${[...shell.doc.head.querySelectorAll("style")].map(style => style.outerHTML).join("")}</head>${shell.doc.body.outerHTML}</html>`
}

/** The width cap the machine chip has on main: the reference every bar is compared with. */
const mainCap = ".terminal-os .system-bar > .machine-chip { max-width: calc(192 * var(--px)) !important; }"

/** What a browser laid out: every window title, the machine's name and what is left over beside the windows. */
const measure = () => {
  const bar = document.querySelector<HTMLElement>(".system-bar")!
  const chip = bar.querySelector<HTMLElement>(":scope > .machine-chip")!
  const strip = bar.querySelector<HTMLElement>(".system-window-strip")!
  const base = chip.querySelector<HTMLElement>(".machine-name-base")!, suffix = chip.querySelector<HTMLElement>(".machine-name-suffix")!
  const area = bar.querySelector<HTMLElement>(".system-window-area")!.getBoundingClientRect()
  const right = Math.max(area.left, ...[...strip.children].map(child => child.getBoundingClientRect().right))
  const edges = [...bar.querySelectorAll<HTMLElement>(":scope > *, .system-accounts > *")].map(element => element.getBoundingClientRect().right)
  return {
    titles: [...strip.querySelectorAll<HTMLElement>(".system-window-label")].map(title => Math.round(title.getBoundingClientRect().width * 10) / 10),
    whole: base.scrollWidth <= base.clientWidth + 0.5, name: Math.round(base.getBoundingClientRect().width),
    code: suffix.getBoundingClientRect().width >= suffix.scrollWidth - 0.5,
    spare: Math.round(area.right - right), past: Math.round(Math.max(...edges) - bar.getBoundingClientRect().right),
  }
}

/** Fills the bar after it was drawn: more windows, and on a busy bar every status pill. */
const fill = ({ pills, titles }: { pills: string, titles: string[] }) => {
  const bar = document.querySelector<HTMLElement>(".system-bar")!
  const strip = bar.querySelector<HTMLElement>(".system-window-strip")!
  bar.querySelector<HTMLElement>(":scope > .machine-chip")!.insertAdjacentHTML("beforebegin", pills)
  for (const title of titles) {
    const tab = strip.firstElementChild!.cloneNode(true) as HTMLElement
    tab.querySelector<HTMLElement>(".system-window-label")!.textContent = title
    tab.querySelector("[data-width-of]")?.setAttribute("data-width-of", title)
    strip.append(tab)
  }
}

const settle = () => new Promise<void>(done => {
  let frames = 6
  const next = () => --frames ? requestAnimationFrame(next) : done()
  requestAnimationFrame(next)
})

test("row 3084: the machine's name takes only the room the window titles leave over", async t => {
  if (!chromePath) {
    if (requireBrowser) assert.fail("Chrome/Chromium binary is required when REQUIRE_BROWSER_TESTS=1 or CI=true")
    t.skip("no Chrome binary found")
    return
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage", "--mute-audio"] })
  t.after(() => browser.close())
  const html = await deskPage(t)
  const bars = [
    { windows: "one window", pills: "", titles: [] as string[] },
    { windows: "four windows", pills: "", titles: ["Files", "Settings", "New workflow"] },
    { windows: "every status and six windows", pills, titles: ["Files", "Settings", "New workflow", "Machines", "Notifications"] },
  ]
  let cutSomewhere = false
  for (const bar of bars) {
    for (const width of [1440, 1100, 900, 701]) {
      // The bar as main lays it out, and the bar under test: drawn first, then filled, as windows open in a running shell.
      const seen = []
      for (const onMain of [true, false]) {
        const tab = await browser.newPage({ viewport: { width, height: 700 } })
        await tab.setContent(html)
        if (onMain) await tab.addStyleTag({ content: mainCap })
        else await tab.evaluate(`(${observeMachineNameRoom})(document.querySelector(".system-bar"))`)
        await tab.evaluate(settle)
        await tab.evaluate(fill, { pills: bar.pills, titles: bar.titles })
        await tab.evaluate(settle)
        seen.push(await tab.evaluate(measure))
        await tab.close()
      }
      const [main, now] = seen as [ReturnType<typeof measure>, ReturnType<typeof measure>]
      const where = `with ${bar.windows} at ${width}: main ${JSON.stringify(main)}, now ${JSON.stringify(now)}`
      assert.deepEqual(now.titles, main.titles, `the window titles are as on main, ${where}`)
      assert.ok(now.name >= main.name, `the name is not shorter than on main, ${where}`)
      assert.ok(now.whole || now.spare <= 1, `the name is cut only when nothing is left over, ${where}`)
      if (width === 1440 && bar.windows !== "every status and six windows") assert.ok(now.whole, `the name is whole, ${where}`)
      if (width >= 900 && bar.windows === "one window") assert.ok(now.whole, `the name is whole, ${where}`)
      assert.ok(now.code, `the machine's code is never cut, ${where}`)
      assert.ok(now.past <= Math.max(0, main.past), `nothing runs further past the bar than on main, ${where}`)
      cutSomewhere ||= !now.whole
    }
  }
  assert.ok(cutSomewhere, "a full bar does shorten the name")
})

/** What one painted frame showed, and the state the bar was in when it was painted. */
type Frame = { state: string, chip: number, titles: number[] }

/** Records every frame as it is painted: a size observer made after the bar's own runs after it, between layout and paint. */
const film = () => {
  const view = window as unknown as { frames_: Frame[], errors_: string[] }
  view.frames_ = []
  view.errors_ = []
  window.addEventListener("error", event => view.errors_.push(event.message))
  const probe = document.body.appendChild(document.createElement("div"))
  probe.style.cssText = "position: fixed; left: 0; bottom: 0; height: 1px; width: 1px"
  new ResizeObserver(() => {
    const chip = document.querySelector<HTMLElement>(".system-bar > .machine-chip")!
    const titles = [...document.querySelectorAll<HTMLElement>(".system-bar .system-window-label")]
    const round = (value: number) => Math.round(value * 10) / 10
    view.frames_.push({
      state: [window.innerWidth, titles.length, chip.querySelector(".machine-name-base")!.textContent].join("|"),
      chip: round(chip.getBoundingClientRect().width), titles: titles.map(title => round(title.getBoundingClientRect().width)),
    })
  }).observe(probe)
  let wide = false
  const tick = () => { probe.style.width = (wide = !wide) ? "2px" : "1px"; requestAnimationFrame(tick) }
  requestAnimationFrame(tick)
}

/** Sets how many windows the bar holds, and the machine's name. Self-contained, as the page runs it from its source. */
const arrange = ({ windows, name }: { windows?: number, name?: string }) => {
  const strip = document.querySelector<HTMLElement>(".system-bar .system-window-strip")!
  const titles = ["Settings", "New workflow", "Notification center"]
  while (windows !== undefined && strip.children.length > windows) strip.lastElementChild!.remove()
  while (windows !== undefined && strip.children.length < windows) {
    const tab = strip.firstElementChild!.cloneNode(true) as HTMLElement, title = titles[strip.children.length - 1]!
    tab.querySelector<HTMLElement>(".system-window-label")!.textContent = title
    tab.querySelector("[data-width-of]")?.setAttribute("data-width-of", title)
    strip.append(tab)
  }
  if (name !== undefined) document.querySelector(".system-bar > .machine-chip .machine-name-base")!.textContent = name
}

/** `arrange` from inside an animation frame, as the shell's own updates can come. */
const change = (to: Parameters<typeof arrange>[0]) => `requestAnimationFrame(() => (${arrange})(${JSON.stringify(to)}))`

test("row 3084: no painted frame shows the bar out of step, on resize, on opening and closing windows, on a new name and on load", async t => {
  if (!chromePath) {
    if (requireBrowser) assert.fail("Chrome/Chromium binary is required when REQUIRE_BROWSER_TESTS=1 or CI=true")
    t.skip("no Chrome binary found")
    return
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage", "--mute-audio"] })
  t.after(() => browser.close())
  const html = await deskPage(t)
  const name = "chariox-production-worker-eu-west-01"
  // The bar is set up and filmed by a script of the page itself, before its first paint.
  const start = `<script>(${arrange})({ windows: 4 }); (${observeMachineNameRoom})(document.querySelector(".system-bar")); (${film})()</script>`
  const frames: Frame[] = [], errors: string[] = []
  const collect = async (tab: Page) => {
    const seen = await tab.evaluate(() => { const view = window as unknown as { frames_: Frame[], errors_: string[] }; return { frames: view.frames_.splice(0), errors: view.errors_.splice(0) } })
    frames.push(...seen.frames)
    errors.push(...seen.errors)
  }
  const open = async (width: number) => {
    const tab = await browser.newPage({ viewport: { width, height: 700 } })
    await tab.setContent(html.replace("</body>", () => `${start}</body>`))
    await tab.evaluate(settle)
    return tab
  }
  const tab = await open(1250)
  // A stepped resize 1250 -> 1000 -> 1250, and on into the very full bar.
  for (const width of [1200, 1180, 1150, 1100, 1050, 1000, 1050, 1100, 1150, 1200, 1250, 900, 750, 701, 900, 1100]) {
    await tab.setViewportSize({ width, height: 700 })
    await tab.evaluate(settle)
  }
  // Fast closing and opening, then a short and a long name.
  for (const windows of [3, 4, 3, 4, 1, 4]) { await tab.evaluate(change({ windows })); await tab.evaluate(settle) }
  for (const next of ["box-01", name, "box-01", name]) { await tab.evaluate(change({ name: next })); await tab.evaluate(settle) }
  await collect(tab)
  await tab.close()
  // Loading again, wide and narrow.
  for (const width of [1440, 1100, 750]) {
    const again = await open(width)
    await collect(again)
    await again.close()
  }
  const states = new Map<string, Frame[]>()
  for (const frame of frames) states.set(frame.state, [...states.get(frame.state) ?? [], frame])
  assert.ok(states.size >= 12 && frames.length > states.size * 2, `the bar was filmed: ${frames.length} frames of ${states.size} states`)
  const main = await browser.newPage({ viewport: { width: 1250, height: 700 } })
  await main.setContent(html)
  const wrong: string[] = []
  for (const [state, seen] of states) {
    const [width, windows, shown] = state.split("|") as [string, string, string]
    await main.setViewportSize({ width: Number(width), height: 700 })
    await main.evaluate(arrange, { windows: Number(windows), name: shown })
    await main.evaluate(settle)
    const onMain = await main.evaluate(measure)
    const settled = seen.at(-1)!
    for (const frame of seen) {
      if (JSON.stringify(frame) !== JSON.stringify(settled)) wrong.push(`jump in ${state}: ${JSON.stringify(frame)} before ${JSON.stringify(settled)}`)
      else if (frame.titles.some((title, index) => title < onMain.titles[index]! - 0.5)) wrong.push(`title shorter than on main in ${state}: ${frame.titles} < ${onMain.titles}`)
    }
  }
  assert.deepEqual([...new Set(wrong)].slice(0, 8), [], `${wrong.length} of ${frames.length} painted frames are out of step`)
  assert.deepEqual(errors, [], "no observer loop error")
})
