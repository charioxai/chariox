// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3064: phone offline/reconnecting state lives inside the phone top bar (in the machine chip's slot)
// on both Desktop and open windows/Rooms, with no fixed-position floating overlay covering content.
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"
import test, { type TestContext } from "node:test"
import { act } from "react"
import type { KernelEntry, KernelId } from "@chariox/terminal-domain"
import { appears } from "./appears-test-support.js"
import { shellFontFaceSpecs } from "./fonts.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { arrangement, FakeKernel, id, mount } from "./shell-test-support.js"
import { terminalOsStyles } from "./styles.js"

const fontDataUrlByFile = new Map(
  shellFontFaceSpecs.map(spec => {
    const filePath = fileURLToPath(new URL(`../../src/assets/fonts/${spec.file}`, import.meta.url))
    return [spec.file, `data:${spec.mime};base64,${readFileSync(filePath).toString("base64")}`]
  }),
)

function inlineShellFonts(css: string): string {
  return css.replace(/url\("\/assets\/fonts\/([^"]+)"\)/g, (match, file: string) => {
    const dataUrl = fontDataUrlByFile.get(file)
    return dataUrl ? `url("${dataUrl}")` : match
  })
}

const inlinedTerminalOsStyles = inlineShellFonts(terminalOsStyles)
const requireBrowser = process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true"
const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
  .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))

async function chrome(t: TestContext) {
  if (!chromePath) {
    if (requireBrowser) assert.fail("Chrome/Chromium binary is required when REQUIRE_BROWSER_TESTS=1 or CI=true")
    t.skip("no Chrome binary found")
    return null
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  return browser
}

function captureHtml(doc: Document): string {
  const extraStyles = [...doc.head.querySelectorAll("style")].map(style => inlineShellFonts(style.outerHTML)).join("")
  return `<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width, initial-scale=1"><style>${inlinedTerminalOsStyles}</style><style>${phoneShellStyles}</style>${extraStyles}</head>${doc.body.outerHTML}</html>`
}

async function mountOfflinePhone(
  t: TestContext,
  options: {
    readonly entries: KernelEntry[]
    readonly url?: string
    readonly openRoom?: boolean
    readonly roomTitle?: string
    readonly deviceOnline?: boolean
  },
) {
  let now = Date.now()
  const timers = new Map<() => void, number>()
  const kernels = options.entries.map(entry => {
    const k = new FakeKernel(entry.kernelId)
    if (options.roomTitle) k.renamedTo = options.roomTitle
    return k
  })
  const onLine = Object.getOwnPropertyDescriptor(globalThis.navigator, "onLine")
  if (options.deviceOnline !== undefined) {
    Object.defineProperty(globalThis.navigator, "onLine", { configurable: true, get: () => options.deviceOnline })
    t.after(() => { if (onLine) Object.defineProperty(globalThis.navigator, "onLine", onLine); else delete (globalThis.navigator as { onLine?: boolean }).onLine })
  }
  const shell = await mount(t, {
    compact: true,
    entries: options.entries,
    kernels,
    ...(options.url ? { url: options.url } : {}),
    ...(options.openRoom ? { shell: arrangement([1]) } : {}),
    now: () => now,
    schedule: (callback, delay) => { timers.set(callback, delay); return () => { timers.delete(callback) } },
  })
  const tick = (ms: number) => act(async () => {
    now += ms
    const statusTimer = [...timers].find(([, delay]) => delay === 1_000)?.[0]
    statusTimer?.()
  })
  await act(async () => {
    for (const k of kernels) k.setStatus({ state: "ready", protocol: 1200 })
  })
  if (options.openRoom && !options.url) {
    // arrangement([1]) already mounts a focused Room window in phone mode.
  }
  await appears(() => shell.doc.querySelector("[data-machine-chip]"), "phone top bar renders machine chip")

  const settleFirstOffline = async () => {
    const first = kernels[0]!
    await act(async () => { first.setStatus({ state: "reconnecting", reason: "connection lost" }) })
    await act(async () => { first.setStatus({ state: "reconnecting", reason: "disconnected", attemptFailed: true }) })
    await tick(5_001)
    await tick(70_000)
    await act(async () => { first.setStatus({ state: "reconnecting", reason: "retry failed", attemptFailed: true }) })
  }

  return { shell, kernels, tick, settleFirstOffline }
}

test("row 3064: fixed-position phone connectivity overlay rules are removed completely", () => {
  assert.doesNotMatch(phoneShellStyles, /\.phone-connectivity-notice\b/, "no fixed .phone-connectivity-notice rule")
  assert.doesNotMatch(phoneShellStyles, /\.phone-connectivity-pill\b/, "no .phone-connectivity-pill rule")
})

test("row 3064: non-kiosk phone keeps Offline inline in the top bar on Desktop and in an open Room, with no floating pill, and tap retries reconnect", async t => {
  const longName = "Studio Workstation Production Primary"
  const entries: KernelEntry[] = [{ kernelId: id("k1"), machineId: "machine-1", displayName: longName, issuer: "cloud", presence: "online" }]

  for (const openRoom of [false, true]) {
    const { shell, kernels, settleFirstOffline } = await mountOfflinePhone(t, {
      entries,
      openRoom,
      roomTitle: "Quarterly Architecture Planning",
      deviceOnline: false,
    })
    const selector = openRoom ? ".phone-controls .phone-status-group [data-machine-chip]" : ".phone-bar [data-machine-chip]"
    const chipOnline = shell.doc.querySelector<HTMLButtonElement>(selector)
    assert.ok(chipOnline, `openRoom=${openRoom}: chip is mounted in the phone top bar while online`)

    await settleFirstOffline()

    assert.ok(!shell.doc.querySelector(".phone-connectivity-notice"), `openRoom=${openRoom}: no floating .phone-connectivity-notice`)
    assert.ok(!shell.doc.querySelector("[data-phone-connectivity]"), `openRoom=${openRoom}: no floating [data-phone-connectivity] pill`)

    const chipOffline = shell.doc.querySelector<HTMLButtonElement>(selector)
    assert.ok(chipOffline, `openRoom=${openRoom}: offline status stays in the machine slot inside the top bar`)
    assert.equal(chipOffline.getAttribute("data-connectivity-state"), "offline")
    assert.equal(chipOffline.querySelector("[data-connectivity-label='offline']")?.textContent, "Offline")
    assert.equal(chipOffline.querySelector("[role='status']")?.textContent, "Offline")
    assert.match(chipOffline.getAttribute("aria-label") ?? "", /Studio Workstation Production Primary.*Offline\. Check connection\./)
    assert.equal(chipOffline.getAttribute("aria-haspopup"), null, `openRoom=${openRoom}: does not advertise a menu when no machines are listed`)

    // Tapping the offline top-bar button immediately retries reconnecting instead of opening an empty menu.
    const reconnected: KernelId[] = []
    const origReconnect = shell.navigator.reconnectKernel.bind(shell.navigator)
    shell.navigator.reconnectKernel = (kernelId: KernelId) => {
      reconnected.push(kernelId)
      origReconnect(kernelId)
    }
    await act(async () => { chipOffline.click() })
    assert.deepEqual(reconnected, [id("k1")], `openRoom=${openRoom}: tapping Offline triggers reconnectKernel`)
    assert.ok(!shell.doc.querySelector("[aria-label='Choose machine']"), `openRoom=${openRoom}: tapping Offline never opens an empty machine chooser`)

    // Recovering restores the machine chip cleanly without losing its slot.
    await act(async () => { kernels[0]!.setStatus({ state: "ready", protocol: 1200 }) })
    const chipRecovered = shell.doc.querySelector<HTMLButtonElement>(selector)
    assert.ok(chipRecovered, `openRoom=${openRoom}: chip stays in place after recovery`)
    assert.equal(chipRecovered.getAttribute("data-connectivity-state"), null)
    assert.match(chipRecovered.textContent ?? "", /Studio Workstation/)
    await shell.dispose()
  }
})

test("row 3064 + row 1478: kiosk own-kernel loss shows Reconnecting to this phone… in the top bar (never Check connection, no floating pill) and tap retries", async t => {
  const entries: KernelEntry[] = [{ kernelId: id("k1"), machineId: "machine-1", displayName: "mobian", issuer: "cloud", presence: "online" }]
  const { shell, kernels, settleFirstOffline } = await mountOfflinePhone(t, {
    entries,
    url: "https://app.test/terminal?kiosk=1&top_inset=32&machine=k1",
    openRoom: true,
    deviceOnline: true,
  })
  await settleFirstOffline()

  assert.ok(!shell.doc.querySelector(".phone-connectivity-notice"), "no floating notice in kiosk mode")
  assert.ok(!shell.doc.querySelector("[data-phone-connectivity]"), "no floating pill in kiosk mode")
  const chip = shell.doc.querySelector<HTMLButtonElement>(".phone-controls .phone-status-group [data-machine-chip]")
  assert.ok(chip, "kiosk phone keeps reconnecting status inside the top bar")
  assert.equal(chip.getAttribute("data-connectivity-state"), "reconnecting")
  assert.equal(chip.querySelector("[data-connectivity-label='reconnecting']")?.textContent, "Reconnecting…")
  assert.equal(chip.querySelectorAll(".kernel-status-dot line").length, 8, "uses reconnecting spinner rather than static offline dot")
  assert.match(chip.getAttribute("aria-label") ?? "", /mobian.*Reconnecting to this phone…/)
  assert.match(chip.getAttribute("title") ?? "", /mobian — Reconnecting to this phone…/)
  assert.ok(!shell.doc.body.textContent?.includes("Check connection"), "never tells the person to check a working network")

  const reconnected: KernelId[] = []
  const origReconnect = shell.navigator.reconnectKernel.bind(shell.navigator)
  shell.navigator.reconnectKernel = (kernelId: KernelId) => {
    reconnected.push(kernelId)
    origReconnect(kernelId)
  }
  await act(async () => { chip.click() })
  assert.deepEqual(reconnected, [id("k1")], "tapping kiosk Reconnecting to this phone… retries the phone's kernel")

  await act(async () => { kernels[0]!.setStatus({ state: "ready", protocol: 1200 }) })
  assert.equal(chip.getAttribute("data-connectivity-state"), null)
  assert.equal(chip.textContent, "mobian")
  await shell.dispose()
})

test("row 3064 (real Chrome 390px): Offline stays in the 44px top bar with zero bar jump, uncut Offline text, and zero overlap with Desktop icons or Room content", async t => {
  const browser = await chrome(t)
  if (!browser) return

  const longName = "Studio Workstation Production Primary"
  const entries: KernelEntry[] = [{ kernelId: id("k1"), machineId: "machine-1", displayName: longName, issuer: "cloud", presence: "online" }]

  // 1. Desktop: online vs offline.
  const desk = await mountOfflinePhone(t, { entries, openRoom: false, deviceOnline: false })
  const deskOnlineHtml = captureHtml(desk.shell.doc)
  await desk.settleFirstOffline()
  const deskOfflineHtml = captureHtml(desk.shell.doc)
  await desk.shell.dispose()

  const measureDesktop = async (html: string) => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
    try {
      await page.setContent(html)
      await page.evaluate(() => document.fonts.ready)
      return await page.evaluate(() => {
        const bar = document.querySelector<HTMLElement>(".phone-bar")!
        const chip = bar.querySelector<HTMLElement>("[data-machine-chip]")!
        const label = chip.querySelector<HTMLElement>("[data-connectivity-label]") ?? chip.querySelector<HTMLElement>(".prompt-fit > span") ?? chip.querySelector<HTMLElement>(":scope > span:not(.kernel-status-dot)")!
        const deskBtn = bar.querySelector<HTMLElement>("[data-action='desk-overview']")!
        const moreBtn = bar.querySelector<HTMLElement>("[aria-label='More']")!
        const firstTile = document.querySelector<HTMLElement>(".desktop-home .desktop-tile")
        const barRect = bar.getBoundingClientRect()
        const chipRect = chip.getBoundingClientRect()
        const deskRect = deskBtn.getBoundingClientRect()
        const moreRect = moreBtn.getBoundingClientRect()
        const tileRect = firstTile?.getBoundingClientRect() ?? null
        return {
          barHeight: barRect.height,
          barTop: barRect.top,
          barBottom: barRect.bottom,
          chipHeight: chipRect.height,
          chipTop: chipRect.top,
          chipBottom: chipRect.bottom,
          chipRight: chipRect.right,
          deskLeft: deskRect.left,
          moreRight: moreRect.right,
          labelText: label.textContent ?? "",
          labelScrollWidth: label.scrollWidth,
          labelClientWidth: label.clientWidth,
          firstTileTop: tileRect?.top ?? null,
          hasFloatingNotice: document.querySelector(".phone-connectivity-notice") !== null,
        }
      })
    } finally {
      await page.close()
    }
  }

  const dOn = await measureDesktop(deskOnlineHtml)
  const dOff = await measureDesktop(deskOfflineHtml)
  assert.equal(dOff.hasFloatingNotice, false)
  assert.equal(dOff.labelText, "Offline")
  assert.ok(dOff.chipHeight >= 44, `Desktop offline chip height must be >= 44px, got ${dOff.chipHeight}`)
  assert.ok(dOff.labelScrollWidth <= dOff.labelClientWidth + 1, `Desktop Offline label must not clip (${dOff.labelScrollWidth} > ${dOff.labelClientWidth})`)
  assert.ok(dOff.chipRight <= 390, `Desktop offline chip fits within 390px (${dOff.chipRight})`)
  assert.equal(dOff.barHeight, dOn.barHeight, "Desktop top bar height does not jump between online and offline")
  assert.equal(dOff.deskLeft, dOn.deskLeft, "Desktop left Desk button does not jump")
  assert.equal(dOff.moreRight, dOn.moreRight, "Desktop right More button does not jump")
  assert.ok(dOff.firstTileTop !== null && dOff.firstTileTop >= dOff.barBottom, `First Desktop icon (${dOff.firstTileTop}) starts cleanly below the top bar (${dOff.barBottom})`)

  // 2. Open Room: online vs offline with long machine name and long Room title.
  const room = await mountOfflinePhone(t, { entries, openRoom: true, roomTitle: "Quarterly Architecture Planning", deviceOnline: false })
  const roomOnlineHtml = captureHtml(room.shell.doc)
  await room.settleFirstOffline()
  const roomOfflineHtml = captureHtml(room.shell.doc)
  await room.shell.dispose()

  const measureRoom = async (html: string) => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
    try {
      await page.setContent(html)
      await page.evaluate(() => document.fonts.ready)
      return await page.evaluate(() => {
        const controls = document.querySelector<HTMLElement>(".phone-controls")!
        const group = controls.querySelector<HTMLElement>(".phone-status-group")!
        const chip = group.querySelector<HTMLElement>("[data-machine-chip]")!
        const label = chip.querySelector<HTMLElement>("[data-connectivity-label]") ?? chip.querySelector<HTMLElement>(".prompt-fit > span") ?? chip.querySelector<HTMLElement>(":scope > span:not(.kernel-status-dot)")!
        const moreBtn = group.querySelector<HTMLElement>(".phone-more-trigger")!
        const controlsRect = controls.getBoundingClientRect()
        const groupRect = group.getBoundingClientRect()
        const chipRect = chip.getBoundingClientRect()
        const moreRect = moreBtn.getBoundingClientRect()
        return {
          controlsHeight: controlsRect.height,
          groupHeight: groupRect.height,
          groupRight: groupRect.right,
          chipHeight: chipRect.height,
          moreRight: moreRect.right,
          labelText: label.textContent ?? "",
          labelScrollWidth: label.scrollWidth,
          labelClientWidth: label.clientWidth,
          hasFloatingNotice: document.querySelector(".phone-connectivity-notice") !== null,
        }
      })
    } finally {
      await page.close()
    }
  }

  const rOn = await measureRoom(roomOnlineHtml)
  const rOff = await measureRoom(roomOfflineHtml)
  assert.equal(rOff.hasFloatingNotice, false)
  assert.equal(rOff.labelText, "Offline")
  assert.ok(rOff.chipHeight >= 44, `Room offline chip height must be >= 44px, got ${rOff.chipHeight}`)
  assert.ok(rOff.labelScrollWidth <= rOff.labelClientWidth + 1, `Room Offline label must not clip (${rOff.labelScrollWidth} > ${rOff.labelClientWidth})`)
  assert.ok(rOff.groupRight <= 390, `Room status group fits within 390px (${rOff.groupRight})`)
  assert.equal(rOff.controlsHeight, rOn.controlsHeight, "Room top bar height does not jump between online and offline")
  assert.equal(rOff.moreRight, rOn.moreRight, "Room right More button does not jump")
})
