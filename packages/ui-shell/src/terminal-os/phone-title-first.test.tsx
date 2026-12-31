// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Measured in a real browser: on the phone the window's title comes first and a long machine name gives way (Row 3006).
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"
import test from "node:test"
import { shellFontFaceSpecs } from "./fonts.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
  .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))
const styles = shellFontFaceSpecs.reduce((css, spec) => {
  const font = readFileSync(fileURLToPath(new URL(`../../src/assets/fonts/${spec.file}`, import.meta.url))).toString("base64")
  return css.replaceAll(`url("/assets/fonts/${spec.file}")`, `url("data:${spec.mime};base64,${font}")`)
}, terminalOsStyles)

/** What the title had left of the bar beside a long machine name before the name lost its fixed width. */
const titleRoom = { 430: 166, 390: 126, 360: 96, 320: 56 } as const
const longTitle = "Planning the spring release notes"
const longMachine = "studio-next20-longname-01"

test("the phone's window title is whole where it fits beside a long machine name, and a long title keeps its room", async t => {
  if (!chromePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chrome/Chromium binary is required")
    t.skip("no Chrome binary found")
    return
  }
  const { build } = await import("esbuild")
  const bundled = await build({
    stdin: { resolveDir: fileURLToPath(new URL(".", import.meta.url)), contents: `
      import { createElement as h } from "react"
      import { createRoot } from "react-dom/client"
      import { flushSync } from "react-dom"
      import { builtInLook } from "@chariox/terminal-os-model"
      import { paintLook } from "./theme-paint.js"
      import PhoneBar from "./phone-bar.js"
      import { FitName } from "./fit-name.js"
      import { MachineName } from "./machine-name.js"
      import { Icon } from "./icon.js"
      import { SelectedMachineContext } from "./selected-machine.js"
      const nothing = () => {}
      let root
      export function show(title, machine, kind = "workflow", withMenu = true) {
        paintLook(document.querySelector(".terminal-os"), builtInLook("original"))
        const tab = kind === "feature"
          ? { id: "t1", kind: "feature", title, feature: { id: "settings" } }
          : kind === "room"
            ? { id: "t1", kind: "room", title, kernel: "k1", roomId: "r1" }
            : { id: "t1", kind: "workflow", title, kernel: "k1", roomId: "r1", workflowId: "wf1" }
        const frame = title.startsWith("Desk ") ? null : { id: withMenu ? "w1" : "w2", activeTabId: "t1", tabs: [tab] }
        const chip = h("button", { type: "button", className: "sidebar-kernel-chooser prompt-setting machine-chip", "data-machine-chip": "k1" },
          h("span", { className: "kernel-status-dot online" }), h(FitName, null, h(MachineName, { name: machine })), h(Icon, { name: "chevron" }))
        root ??= createRoot(document.querySelector("#bar"))
        flushSync(() => root.render(h(SelectedMachineContext.Provider, { value: { kernel: null, select: nothing } },
          h(PhoneBar, { desk: null, name: title, frame, usage: frame ? null : h("button", { type: "button", className: "bar-button", "aria-label": "Usage" }), machine: chip, totals: { working: 0, waiting: 0, blocked: 0, done: 0, idle: 0 }, onDesk: nothing, onDesks: nothing, onChoose: nothing, onStart: nothing, onClose: nothing, onCloseTab: nothing, shortcuts: nothing, fullscreen: false, toggleFullscreen: nothing, rooms: {} }))))
      }` },
    bundle: true, write: false, format: "iife", globalName: "topBar", platform: "browser", define: { "process.env.NODE_ENV": '"production"' }, logLevel: "silent",
  })
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const tab = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true })
  await tab.setContent(`<!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1"><style>${styles}${phoneShellStyles}</style></head><body><div class="terminal-os"><div class="shell variant-a" data-phone-window="true"><div id="bar"></div><div class="desktop"><div data-window-id="w1"><button data-room-panel="agents">Agents</button></div><div data-window-id="w2"></div></div></div></div></body></html>`)
  await tab.addScriptTag({ content: bundled.outputFiles[0]!.text })
  await tab.evaluate(() => Promise.all([...document.fonts].map(font => font.load())))
  const seen = async (width: number, title: string, machine: string, kind: "feature" | "room" | "workflow" = "workflow", withMenu = true) => {
    await tab.setViewportSize({ width, height: 844 })
    await tab.evaluate(([a, b, c, d]) => (globalThis as unknown as { topBar: { show(title: string, machine: string, kind?: string, withMenu?: boolean): void } }).topBar.show(a as string, b as string, c as string, d as boolean), [title, machine, kind, withMenu])
    return tab.evaluate(() => {
      const bar = document.querySelector<HTMLElement>(".phone-controls")!, button = bar.querySelector<HTMLElement>(".phone-window-title")!, label = button.querySelector("strong")!
      const name = bar.querySelector<HTMLElement>("[data-machine-chip] .prompt-fit > span")!
      const parts = [...bar.querySelectorAll(".phone-menu-trigger, .phone-window-title, .phone-status-group, .phone-status-group > *")]
        .map(node => { const box = node.getBoundingClientRect(); return [Math.round(box.left), Math.round(box.width)] })
      const barBox = bar.getBoundingClientRect()
      const controls = [...bar.querySelectorAll<HTMLElement>(".phone-menu-trigger, .phone-window-title, .phone-status-group > *")].map(el => {
        const box = el.getBoundingClientRect()
        const role = el.classList.contains("phone-menu-trigger")
          ? "menu"
          : el.classList.contains("phone-window-title")
            ? "title"
            : el.hasAttribute("data-machine-chip")
              ? "machine"
              : el.hasAttribute("data-window-start")
                ? "start"
                : el.classList.contains("phone-more-trigger")
                  ? "more"
                  : el.className
        return { el, role, left: box.left, right: box.right, width: box.width, height: box.height }
      })
      const overlaps: string[] = []
      for (let i = 0; i + 1 < controls.length; i += 1) {
        const a = controls[i]!, b = controls[i + 1]!
        if (a.right > b.left + 0.5) overlaps.push(`${a.role}(r=${a.right.toFixed(1)})>${b.role}(l=${b.left.toFixed(1)})`)
      }
      const midY = Math.round(barBox.top + barBox.height / 2)
      const hits: Record<string, number> = {}
      const stolen: string[] = []
      for (let x = Math.floor(barBox.left); x < Math.ceil(barBox.right); x += 1) {
        const hit = document.elementFromPoint(x, midY)
        const winner = controls.find(item => hit !== null && (hit === item.el || item.el.contains(hit)))
        if (winner) hits[winner.role] = (hits[winner.role] ?? 0) + 1
        for (const owner of controls) {
          if (x >= Math.ceil(owner.left) && x < Math.floor(owner.right) && winner?.role !== owner.role) {
            stolen.push(`x=${x}:in=${owner.role},hit=${winner?.role ?? "none"}`)
          }
        }
      }
      return {
        titleShown: label.clientWidth, titleNeeds: label.scrollWidth, titleBox: button.getBoundingClientRect().width,
        nameShown: name.clientWidth, nameNeeds: name.scrollWidth, overflow: bar.scrollWidth - bar.clientWidth,
        buttons: [...bar.querySelectorAll(".bar-button")].map(each => {
          const box = each.getBoundingClientRect()
          return { inGroup: Boolean(each.closest(".phone-status-group")), width: Math.round(box.width), height: Math.round(box.height), right: Math.round(box.right) }
        }),
        parts,
        overlaps,
        hits,
        stolen,
      }
    })
  }
  // Without a window the Desk's own name stands there: from the tenth Desk on it is one digit longer.
  for (const width of [430, 390, 360, 320]) for (const machine of ["studio", longMachine]) {
    await tab.setViewportSize({ width, height: 844 })
    await tab.evaluate(([a, b]) => (globalThis as unknown as { topBar: { show(title: string, machine: string): void } }).topBar.show(a!, b!), ["Desk 12", machine])
    const desk = await tab.evaluate(() => {
      const label = document.querySelector<HTMLElement>('.phone-bar [data-action="desk-overview"] > span')!
      const fit = document.querySelector<HTMLElement>(".phone-bar [data-machine-chip] .prompt-fit")!, name = fit.firstElementChild!
      const machineShown = name.getBoundingClientRect().top < fit.getBoundingClientRect().bottom - 1 && name.clientWidth > 0
      return { text: label.textContent, shown: label.clientWidth, needs: label.scrollWidth, machineShown }
    })
    assert.equal(desk.text, "Desk 12")
    assert.ok(desk.machineShown, `the machine keeps its name beside "Desk 12" at ${width}px: ${JSON.stringify(desk)}`)
    assert.ok(desk.shown >= desk.needs, `"Desk 12" must not be cut beside ${machine} at ${width}px: ${JSON.stringify(desk)}`)
  }
  for (const width of [430, 390, 360, 320] as const) {
    const settings = await seen(width, "Settings", longMachine, "feature")
    const long = await seen(width, longTitle, longMachine, "workflow")
    const short = await seen(width, "Settings", "studio", "feature")
    const roomShort = await seen(width, "Room", longMachine, "room")
    const roomLong = await seen(width, longTitle, longMachine, "room")
    if (width > 320) assert.ok(settings.titleShown >= settings.titleNeeds, `"Settings" must not be cut at ${width}px: ${JSON.stringify(settings)}`)
    assert.ok(long.titleBox >= titleRoom[width] - 1, `a long title keeps its room at ${width}px: ${JSON.stringify(long)}`)
    assert.ok(short.titleShown >= short.titleNeeds, `"Settings" must not be cut beside a short machine name at ${width}px: ${JSON.stringify(short)}`)
    assert.ok(short.nameShown >= short.nameNeeds, `a short machine name is whole beside a short title at ${width}px: ${JSON.stringify(short)}`)
    assert.deepEqual(roomLong.parts, roomShort.parts, `changing a Room title from short to long must move no button at ${width}px`)
    assert.ok(roomLong.titleNeeds > roomLong.titleShown, `a long Room title is cut with dots at ${width}px: ${JSON.stringify(roomLong)}`)
    for (const each of [settings, long, short, roomShort, roomLong]) {
      assert.equal(each.overflow, 0, `nothing leaves the bar at ${width}px: ${JSON.stringify(each)}`)
      for (const btn of each.buttons) {
        const expectedWidth = btn.inGroup ? 36 : 44
        assert.ok(btn.width >= expectedWidth && btn.height >= 44 && btn.right <= width, `every button keeps its true press size (${expectedWidth}x44) and stays on screen at ${width}px: ${JSON.stringify(each)}`)
      }
    }
    // Walk the bar pixel by pixel at half height: no neighbour boxes overlap and no control steals a press inside its neighbour's box.
    for (const machine of ["studio", longMachine]) for (const withMenu of [true, false]) {
      const walked = await seen(width, longTitle, machine, "room", withMenu)
      assert.equal(walked.overflow, 0, `no overflow at ${width}px (${machine}, menu=${withMenu})`)
      assert.deepEqual(walked.overlaps, [], `neighbour boxes must not overlap at ${width}px (${machine}, menu=${withMenu})`)
      assert.deepEqual(walked.stolen, [], `no control may steal a press inside a neighbour box at ${width}px (${machine}, menu=${withMenu})`)
      assert.equal(walked.hits.start, 36, `Start true press width must be 36px at ${width}px (${machine}, menu=${withMenu}): ${JSON.stringify(walked.hits)}`)
      assert.equal(walked.hits.more, 36, `More true press width must be 36px at ${width}px (${machine}, menu=${withMenu}): ${JSON.stringify(walked.hits)}`)
      if (withMenu) assert.equal(walked.hits.menu, 44, `Menu true press width must be 44px at ${width}px (${machine}): ${JSON.stringify(walked.hits)}`)
      else assert.equal(walked.hits.menu, undefined, `No menu trigger without menu at ${width}px (${machine}): ${JSON.stringify(walked.hits)}`)
    }
  }
})
