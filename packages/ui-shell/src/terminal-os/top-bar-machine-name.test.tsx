// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3006, measured in a real browser: the top bar machine name uses FitName + MachineName by space (no fixed max-width),
// never cuts when room exists (1440, 1066, 768, 390), and keeps the distinguishing end readable when truly squeezed.
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"
import test from "node:test"
import { act } from "react"
import type { KernelEntry } from "@chariox/terminal-domain"
import { appears } from "./appears-test-support.js"
import { shellFontFaceSpecs } from "./fonts.js"
import { splitMachineName } from "./machine-name.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"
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

async function chrome(t: test.TestContext) {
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

function makeEntries(names: readonly string[]): KernelEntry[] {
  return names.map((displayName, index) => ({
    kernelId: id(`k${index + 1}`),
    displayName,
    issuer: "cloud",
    presence: "online",
  }))
}

async function renderShellHtml(t: test.TestContext, options: { readonly names: readonly string[]; readonly compact: boolean; readonly openRoom?: boolean; readonly theme?: "light" | "dark" }) {
  const entries = makeEntries(options.names)
  const kernels = entries.map(entry => new FakeKernel(entry.kernelId))
  const shell = await mount(t, { compact: options.compact, entries, kernels })
  await act(async () => {
    for (const kernel of kernels) kernel.setStatus({ state: "ready", protocol: 1200 })
  })
  if (options.openRoom) await shell.openRoom()
  await appears(() => shell.doc.querySelector("[data-machine-chip]"), "top bar renders the machine chip")
  const extraStyles = [...shell.doc.head.querySelectorAll("style")].map(style => inlineShellFonts(style.outerHTML)).join("")
  const phoneCss = options.compact ? `<style>${phoneShellStyles}</style>` : ""
  return `<!doctype html><html data-theme="${options.theme ?? "light"}"><head><meta name="viewport" content="width=device-width, initial-scale=1"><style>${inlinedTerminalOsStyles}</style>${phoneCss}${extraStyles}</head>${shell.doc.body.outerHTML}</html>`
}

test("row 3006: splitMachineName keeps system codes and peer-distinguishing endings intact", () => {
  assert.deepEqual(splitMachineName("Studio Workstation (53AB)"), { base: "Studio Workstation", suffix: " (53AB)" })
  assert.deepEqual(splitMachineName("Studio Workstation Primary"), { base: "Studio Workstation Primary", suffix: null })
  assert.deepEqual(splitMachineName("Studio Workstation Primary", ["Studio Workstation Primary"]), { base: "Studio Workstation Primary", suffix: null })
  assert.deepEqual(splitMachineName("Studio Workstation Primary", ["Studio Workstation Primary", "Laptop"]), { base: "Studio Workstation Primary", suffix: null })
  assert.deepEqual(
    splitMachineName("Studio Workstation Primary", ["Studio Workstation Primary", "Studio Workstation Secondary"]),
    { base: "Studio Workstation", suffix: " Primary" },
  )
  assert.deepEqual(
    splitMachineName("Studio Workstation Secondary", ["Studio Workstation Primary", "Studio Workstation Secondary"]),
    { base: "Studio Workstation", suffix: " Secondary" },
  )
  assert.deepEqual(
    splitMachineName("Studio Workstation 1", ["Studio Workstation 1", "Studio Workstation 2"]),
    { base: "Studio Workstation", suffix: " 1" },
  )
  assert.deepEqual(
    splitMachineName("MacBook Pro (Work)", ["MacBook Pro (Work)", "MacBook Pro (Home)"]),
    { base: "MacBook Pro", suffix: " (Work)" },
  )
})

test("row 3006: desktop top bar keeps long machine names uncut when space allows (1440, 1066, 768) and keeps the distinguishing end readable when squeezed", async t => {
  const browser = await chrome(t)
  if (!browser) return

  // 1. Single long name on an otherwise empty top bar must never be cut at 1440, 1066, or 768.
  const singleHtml = await renderShellHtml(t, { names: ["Studio Workstation Primary"], compact: false })
  for (const width of [1440, 1066, 768]) {
    const tab = await browser.newPage({ viewport: { width, height: 800 } })
    await tab.setContent(singleHtml)
    await tab.evaluate(() => document.fonts.ready)
    const measured = await tab.evaluate(() => {
      const chip = document.querySelector<HTMLElement>(".system-bar [data-machine-chip]")!
      const label = chip.querySelector<HTMLElement>(".prompt-fit > span") ?? chip.querySelector<HTMLElement>(":scope > span:not(.kernel-status-dot)")!
      const chipRect = chip.getBoundingClientRect()
      const labelRect = label.getBoundingClientRect()
      return {
        text: label.textContent ?? "",
        chipWidth: chipRect.width,
        maxWidth: getComputedStyle(chip).maxWidth,
        labelWidth: labelRect.width,
        labelScrollWidth: label.scrollWidth,
        shown: labelRect.top < chipRect.bottom - 1,
      }
    })
    await tab.close()
    assert.equal(measured.maxWidth, "none", `no fixed max-width on desktop machine chip at ${width}`)
    assert.equal(measured.text, "Studio Workstation Primary")
    assert.ok(measured.shown && measured.labelWidth >= measured.labelScrollWidth - 1, `full machine name must be uncut at ${width}: ${JSON.stringify(measured)}`)
  }

  // 2. Multiple machines sharing a prefix: uncut when room exists, and distinguishing end readable when squeezed.
  for (const pair of [
    ["Studio Workstation Cluster Node Alpha Primary", "Studio Workstation Cluster Node Alpha Secondary"],
    ["Studio Workstation Cluster Node Alpha (53AB)", "Studio Workstation Cluster Node Alpha (9F2C)"],
  ] as const) {
    const html = await renderShellHtml(t, { names: pair, compact: false })
    const tab = await browser.newPage({ viewport: { width: 1440, height: 800 } })
    await tab.setContent(html)
    await tab.evaluate(() => document.fonts.ready)
    const wide = await tab.evaluate(() => {
      const chip = document.querySelector<HTMLElement>(".system-bar [data-machine-chip]")!
      const base = chip.querySelector<HTMLElement>(".machine-name-base")
      const suffix = chip.querySelector<HTMLElement>(".machine-name-suffix")
      return {
        hasSplit: Boolean(base && suffix),
        baseWidth: base?.getBoundingClientRect().width ?? 0,
        baseNeeds: base?.scrollWidth ?? 0,
        suffixText: suffix?.textContent ?? "",
        suffixWidth: suffix?.getBoundingClientRect().width ?? 0,
        suffixNeeds: suffix?.scrollWidth ?? 0,
      }
    })
    assert.ok(wide.hasSplit, `expected split machine name for ${pair[0]}: ${JSON.stringify(wide)}`)
    assert.ok(wide.baseWidth >= wide.baseNeeds - 1, `base uncut at 1440 for ${pair[0]}: ${JSON.stringify(wide)}`)
    assert.ok(wide.suffixWidth >= wide.suffixNeeds - 1, `suffix uncut at 1440 for ${pair[0]}: ${JSON.stringify(wide)}`)

    // Squeeze the top bar genuinely below the chip's natural width and verify the distinguishing end stays intact and no <3.2em stump appears.
    await tab.setViewportSize({ width: 520, height: 800 })
    const squeezed = await tab.evaluate(() => {
      const chip = document.querySelector<HTMLElement>(".system-bar [data-machine-chip]")!
      const split = chip.querySelector<HTMLElement>(".machine-name-split")!
      const base = split.querySelector<HTMLElement>(".machine-name-base")!
      const suffix = split.querySelector<HTMLElement>(".machine-name-suffix")!
      const box = split.getBoundingClientRect()
      const baseRect = base.getBoundingClientRect()
      const suffixRect = suffix.getBoundingClientRect()
      return {
        barOverflow: document.querySelector<HTMLElement>(".system-bar")!.scrollWidth - document.querySelector<HTMLElement>(".system-bar")!.clientWidth,
        baseShown: baseRect.top < box.bottom - 1,
        baseWidth: baseRect.width,
        baseNeeds: base.scrollWidth,
        em: parseFloat(getComputedStyle(base).fontSize),
        suffixText: suffix.textContent ?? "",
        suffixShown: suffixRect.top < box.bottom - 1,
        suffixWidth: suffixRect.width,
        suffixNeeds: suffix.scrollWidth,
      }
    })
    await tab.close()
    assert.ok(squeezed.suffixShown && squeezed.suffixWidth >= squeezed.suffixNeeds - 1, `distinguishing end must stay readable when squeezed (${pair[0]}): ${JSON.stringify(squeezed)}`)
    if (squeezed.baseShown) {
      assert.ok(squeezed.baseWidth >= Math.min(squeezed.baseNeeds, 3.2 * squeezed.em) - 1, `no stump on base when squeezed (${pair[0]}): ${JSON.stringify(squeezed)}`)
    }
  }
})

test("row 3006: phone top bar at 390 has no fixed max-width cap and keeps distinguishing end readable on Desk and open Window", async t => {
  const browser = await chrome(t)
  if (!browser) return

  // 1. Phone Desk with a medium-long name that fits in available bar room (previously cut at 168px).
  const deskHtml = await renderShellHtml(t, { names: ["Studio Workstation"], compact: true })
  const deskTab = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true })
  await deskTab.setContent(deskHtml)
  await deskTab.evaluate(() => document.fonts.ready)
  const deskMeasured = await deskTab.evaluate(() => {
    const bar = document.querySelector<HTMLElement>(".phone-bar")!
    const chip = bar.querySelector<HTMLElement>("[data-machine-chip]")!
    const label = chip.querySelector<HTMLElement>(".prompt-fit > span") ?? chip.querySelector<HTMLElement>(":scope > span:not(.kernel-status-dot)")!
    return {
      maxWidth: getComputedStyle(chip).maxWidth,
      barOverflow: bar.scrollWidth - bar.clientWidth,
      labelWidth: label.getBoundingClientRect().width,
      labelScrollWidth: label.scrollWidth,
    }
  })
  await deskTab.close()
  assert.equal(deskMeasured.maxWidth, "none", `no fixed max-width on phone Desk machine chip: ${JSON.stringify(deskMeasured)}`)
  assert.ok(deskMeasured.barOverflow <= 1, `phone Desk bar must not overflow: ${JSON.stringify(deskMeasured)}`)
  assert.ok(deskMeasured.labelWidth >= deskMeasured.labelScrollWidth - 1, `"Studio Workstation" must fit uncut on 390 phone Desk: ${JSON.stringify(deskMeasured)}`)

  // 2. Phone Desk and open Window with two prefix-sharing machines at 390: distinguishing end stays readable without overflow.
  for (const openRoom of [false, true]) {
    const html = await renderShellHtml(t, {
      names: ["Studio Workstation Primary", "Studio Workstation Secondary"],
      compact: true,
      openRoom,
    })
    const tab = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true })
    await tab.setContent(html)
    await tab.evaluate(() => document.fonts.ready)
    const seen = await tab.evaluate(() => {
      const chip = document.querySelector<HTMLElement>("[data-machine-chip]")!
      const split = chip.querySelector<HTMLElement>(".machine-name-split")
      const base = split?.querySelector<HTMLElement>(".machine-name-base")
      const suffix = split?.querySelector<HTMLElement>(".machine-name-suffix")
      const box = split?.getBoundingClientRect()
      const container = (chip.closest(".phone-controls") ?? chip.closest(".phone-bar")) as HTMLElement
      const lead = container.querySelector<HTMLElement>(".phone-window-title strong, [data-action='desk-overview'] > span")
      return {
        maxWidth: getComputedStyle(chip).maxWidth,
        hasSplit: Boolean(base && suffix),
        barRight: container.getBoundingClientRect().right,
        chipRight: chip.getBoundingClientRect().right,
        leadText: lead?.textContent ?? "",
        leadWidth: lead?.getBoundingClientRect().width ?? 0,
        leadNeeds: lead?.scrollWidth ?? 0,
        baseShown: base && box ? base.getBoundingClientRect().top < box.bottom - 1 : false,
        baseWidth: base?.getBoundingClientRect().width ?? 0,
        baseNeeds: base?.scrollWidth ?? 0,
        em: base ? parseFloat(getComputedStyle(base).fontSize) : 13,
        suffixText: suffix?.textContent ?? "",
        suffixShown: suffix && box ? suffix.getBoundingClientRect().top < box.bottom - 1 : false,
        suffixWidth: suffix?.getBoundingClientRect().width ?? 0,
        suffixNeeds: suffix?.scrollWidth ?? 0,
      }
    })
    await tab.close()
    assert.equal(seen.maxWidth, "none", `no fixed max-width on phone (${openRoom ? "window" : "desk"}): ${JSON.stringify(seen)}`)
    assert.ok(seen.hasSplit, `expected split machine name on phone (${openRoom ? "window" : "desk"})`)
    assert.ok(seen.chipRight <= seen.barRight + 1, `machine chip stays inside bar (${openRoom ? "window" : "desk"}): ${JSON.stringify(seen)}`)
    assert.ok(seen.leadWidth >= seen.leadNeeds - 1, `short desk/window title "${seen.leadText}" must not be crushed by long machine name (${openRoom ? "window" : "desk"}): ${JSON.stringify(seen)}`)
    assert.ok(seen.suffixShown && seen.suffixWidth >= seen.suffixNeeds - 1, `distinguishing end must stay readable on 390 phone (${openRoom ? "window" : "desk"}): ${JSON.stringify(seen)}`)
    if (seen.baseShown) {
      assert.ok(seen.baseWidth >= Math.min(seen.baseNeeds, 3.2 * seen.em) - 1, `no stump on phone (${openRoom ? "window" : "desk"}): ${JSON.stringify(seen)}`)
    }
  }
})

test("row 3006: system bar clock stays one line at 1440/1066/768 (with Instrument Sans), drops the date when genuinely tight, and never shows adjacent empty dividers", async t => {
  const browser = await chrome(t)
  if (!browser) return

  const html = await renderShellHtml(t, {
    names: ["Studio Workstation Cluster Node Alpha Primary", "Studio Workstation Cluster Node Alpha Secondary"],
    compact: false,
  })
  const tab = await browser.newPage({ viewport: { width: 1440, height: 900 } })
  await tab.setContent(html)
  await tab.evaluate(async () => {
    await document.fonts.load('14px "Instrument Sans"')
    await document.fonts.ready
  })

  const loadedFont = await tab.evaluate(() => document.fonts.check('14px "Instrument Sans"'))
  assert.equal(loadedFont, true, "real bundled Instrument Sans font must be loaded in browser test")

  // 1. At 1440, 1066, and 768 (where room exists): clock stays on ONE horizontal line with both time and date visible,
  //    comfortably inside the top bar, and empty .system-providers produces NO adjacent divider pair.
  for (const width of [1440, 1066, 768]) {
    await tab.setViewportSize({ width, height: 800 })
    const measured = await tab.evaluate(() => {
      const bar = document.querySelector<HTMLElement>(".system-bar")!
      const barRect = bar.getBoundingClientRect()
      const clock = bar.querySelector<HTMLElement>(".status-time")!
      const time = clock.querySelector<HTMLElement>("time")!
      const date = clock.querySelector<HTMLElement>("small")!
      const clockRect = clock.getBoundingClientRect()
      const timeRect = time.getBoundingClientRect()
      const dateRect = date.getBoundingClientRect()
      const visibleDividers = [...bar.querySelectorAll<HTMLElement>(".system-divider")].filter(el => {
        const style = getComputedStyle(el)
        const r = el.getBoundingClientRect()
        return style.display !== "none" && style.visibility !== "hidden" && r.width > 0 && r.height > 0
      })
      // Check whether any two visible dividers have no visible sibling content between them.
      const desks = bar.querySelector<HTMLElement>(".desks-button")!
      const pin = bar.querySelector<HTMLElement>(".topbar-pin")!
      const betweenDesksAndPin = visibleDividers.filter(el => {
        const r = el.getBoundingClientRect()
        return r.left >= desks.getBoundingClientRect().right - 1 && r.right <= pin.getBoundingClientRect().left + 1
      })
      return {
        barOverflow: bar.scrollWidth - bar.clientWidth,
        barTop: barRect.top,
        barBottom: barRect.bottom,
        barHeight: barRect.height,
        clockTop: clockRect.top,
        clockBottom: clockRect.bottom,
        clockHeight: clockRect.height,
        timeTop: timeRect.top,
        timeBottom: timeRect.bottom,
        timeRight: timeRect.right,
        dateTop: dateRect.top,
        dateBottom: dateRect.bottom,
        dateLeft: dateRect.left,
        visibleDividerCount: visibleDividers.length,
        betweenDesksAndPinCount: betweenDesksAndPin.length,
      }
    })
    assert.ok(measured.barOverflow <= 1, `system bar must not overflow at ${width}: ${JSON.stringify(measured)}`)
    assert.ok(
      measured.dateLeft >= measured.timeRight - 1 && Math.abs(measured.timeTop - measured.dateTop) <= 4,
      `clock time and date must sit on one line at ${width}: ${JSON.stringify(measured)}`,
    )
    assert.ok(
      measured.clockTop > measured.barTop + 2 && measured.clockBottom < measured.barBottom - 2,
      `clock must not touch top/bottom edges of bar at ${width}: ${JSON.stringify(measured)}`,
    )
    assert.equal(
      measured.betweenDesksAndPinCount,
      1,
      `empty provider group must show one divider (not two side by side) between Desks and Pin at ${width}: ${JSON.stringify(measured)}`,
    )
  }

  // 2. When genuinely squeezed (no room left for the date): the date drops out cleanly while the time stays on ONE line.
  await tab.setViewportSize({ width: 520, height: 800 })
  const tight = await tab.evaluate(() => {
    const bar = document.querySelector<HTMLElement>(".system-bar")!
    const barRect = bar.getBoundingClientRect()
    const clock = bar.querySelector<HTMLElement>(".status-time")!
    const time = clock.querySelector<HTMLElement>("time")!
    const date = clock.querySelector<HTMLElement>("small")!
    const clockRect = clock.getBoundingClientRect()
    const timeRect = time.getBoundingClientRect()
    const dateRect = date.getBoundingClientRect()
    return {
      barOverflow: bar.scrollWidth - bar.clientWidth,
      barTop: barRect.top,
      barBottom: barRect.bottom,
      clockTop: clockRect.top,
      clockBottom: clockRect.bottom,
      clockHeight: clockRect.height,
      em: parseFloat(getComputedStyle(clock).fontSize),
      timeShown: timeRect.top >= clockRect.top - 1 && timeRect.bottom <= clockRect.bottom + 1 && timeRect.width > 10,
      dateDropped: dateRect.top >= clockRect.bottom - 1 || getComputedStyle(date).display === "none",
    }
  })
  assert.ok(tight.barOverflow <= 1, `squeezed bar must not overflow at 520: ${JSON.stringify(tight)}`)
  assert.ok(tight.timeShown, `time must remain visible on one line when squeezed at 520: ${JSON.stringify(tight)}`)
  assert.ok(tight.dateDropped, `date must drop instead of breaking onto two lines when squeezed at 520: ${JSON.stringify(tight)}`)
  assert.ok(tight.clockHeight <= tight.em * 1.7, `clock stays one line tall when squeezed at 520: ${JSON.stringify(tight)}`)
  assert.ok(tight.clockTop > tight.barTop + 2 && tight.clockBottom < tight.barBottom - 2, `clock stays comfortably centered inside bar at 520: ${JSON.stringify(tight)}`)

  // 3. When .system-providers is non-empty, both dividers are shown (Providers | MachineChip Desks | Pin),
  //    and adding providers before MachineChip does not shift MachineChip, Desks, or Pin.
  await tab.setViewportSize({ width: 1440, height: 800 })
  const withProviders = await tab.evaluate(() => {
    const bar = document.querySelector<HTMLElement>(".system-bar")!
    const chip = bar.querySelector<HTMLElement>("[data-machine-chip]")!
    const desks = bar.querySelector<HTMLElement>(".desks-button")!
    const pin = bar.querySelector<HTMLElement>(".topbar-pin")!
    const beforeChip = chip.getBoundingClientRect().left
    const beforeDesks = desks.getBoundingClientRect().left
    const beforePin = pin.getBoundingClientRect().left
    const providers = bar.querySelector<HTMLElement>(".system-providers")!
    for (const label of ["Claude", "Codex", "OpenCode"]) {
      const slot = document.createElement("span")
      slot.className = "provider-slot"
      slot.innerHTML = `<button type="button" class="bar-button provider-button" aria-label="${label} usage">${label[0]}</button>`
      providers.appendChild(slot)
    }
    const visibleDividers = [...bar.querySelectorAll<HTMLElement>(".system-divider")].filter(el => {
      const style = getComputedStyle(el)
      const r = el.getBoundingClientRect()
      return style.display !== "none" && r.width > 0 && r.height > 0
    })
    const betweenProvidersAndChip = visibleDividers.filter(el => {
      const r = el.getBoundingClientRect()
      return r.left >= providers.getBoundingClientRect().right - 1 && r.right <= chip.getBoundingClientRect().left + 1
    })
    const betweenDesksAndPin = visibleDividers.filter(el => {
      const r = el.getBoundingClientRect()
      return r.left >= desks.getBoundingClientRect().right - 1 && r.right <= pin.getBoundingClientRect().left + 1
    })
    return {
      providersDisplay: getComputedStyle(providers).display,
      betweenProvidersAndChip: betweenProvidersAndChip.length,
      betweenDesksAndPin: betweenDesksAndPin.length,
      chipShift: Math.round((chip.getBoundingClientRect().left - beforeChip) * 10) / 10,
      desksShift: Math.round((desks.getBoundingClientRect().left - beforeDesks) * 10) / 10,
      pinShift: Math.round((pin.getBoundingClientRect().left - beforePin) * 10) / 10,
    }
  })
  await tab.close()
  assert.notEqual(withProviders.providersDisplay, "none")
  assert.equal(withProviders.betweenProvidersAndChip, 1, `non-empty provider group shows divider before Machine chip: ${JSON.stringify(withProviders)}`)
  assert.equal(withProviders.betweenDesksAndPin, 1, `keeps single divider between Desks and Pin: ${JSON.stringify(withProviders)}`)
  assert.equal(withProviders.chipShift, 0, `arriving provider icons must not shift Machine chip: ${JSON.stringify(withProviders)}`)
  assert.equal(withProviders.desksShift, 0, `arriving provider icons must not shift Desks button: ${JSON.stringify(withProviders)}`)
  assert.equal(withProviders.pinShift, 0, `arriving provider icons must not shift Pin button: ${JSON.stringify(withProviders)}`)
})

test("row 3006 follow-up: phone top bar keeps buttons steady on screen across 320/360/390/430 when title grows long, cutting title and keeping distinguishing machine end", async t => {
  const browser = await chrome(t)
  if (!browser) return

  const longTitle = "A workflow with a name that is much longer than its place on a phone"
  const pair = ["Studio Workstation Cluster Node Alpha Primary", "Studio Workstation Cluster Node Alpha Secondary"] as const
  const html = await renderShellHtml(t, { names: pair, compact: true, openRoom: true })
  const tab = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true })
  await tab.setContent(html)
  await tab.evaluate(() => document.fonts.ready)

  for (const width of [320, 360, 390, 430]) {
    await tab.setViewportSize({ width, height: 844 })
    const measure = async (titleText: string) => tab.evaluate(nextTitle => {
      const controls = document.querySelector<HTMLElement>(".phone-controls")!
      const title = controls.querySelector<HTMLElement>(".phone-window-title")!
      const strong = title.querySelector<HTMLElement>("strong")!
      strong.textContent = nextTitle
      const group = controls.querySelector<HTMLElement>(".phone-status-group")!
      const chip = group.querySelector<HTMLElement>("[data-machine-chip]")!
      const split = chip.querySelector<HTMLElement>(".machine-name-split")
      const suffix = split?.querySelector<HTMLElement>(".machine-name-suffix")
      const splitBox = split?.getBoundingClientRect()
      const suffixBox = suffix?.getBoundingClientRect()
      const buttons = [...controls.querySelectorAll<HTMLElement>(".bar-button:not([data-machine-chip])")].map(button => {
        const r = button.getBoundingClientRect()
        return { inGroup: Boolean(button.closest(".phone-status-group")), left: Math.round(r.left), right: Math.round(r.right), width: Math.round(r.width), height: Math.round(r.height) }
      })
      const titleRect = title.getBoundingClientRect()
      const groupRect = group.getBoundingClientRect()
      return {
        controlsOverflow: Math.round(controls.scrollWidth - controls.clientWidth),
        titleBox: [Math.round(titleRect.left), Math.round(titleRect.width)],
        groupBox: [Math.round(groupRect.left), Math.round(groupRect.width)],
        titleCut: strong.scrollWidth > strong.clientWidth,
        suffixIntact: Boolean(
          suffixBox && splitBox
          && suffixBox.top < splitBox.bottom - 1
          && suffixBox.width >= suffix!.scrollWidth - 1
          && suffixBox.left >= splitBox.left - 1
          && suffixBox.right <= splitBox.right + 1,
        ),
        buttons,
      }
    }, titleText)

    const shortState = await measure("Workflow")
    const longState = await measure(longTitle)
    assert.deepEqual(longState.buttons, shortState.buttons, `buttons must not move at ${width}px when title grows`)
    assert.deepEqual(longState.titleBox, shortState.titleBox, `title container must not expand at ${width}px when title grows`)
    assert.deepEqual(longState.groupBox, shortState.groupBox, `status group must not shrink at ${width}px when title grows`)
    assert.equal(longState.controlsOverflow, 0, `phone controls must not overflow at ${width}px`)
    assert.equal(longState.titleCut, true, `long title must truncate with ellipsis at ${width}px`)
    assert.equal(longState.suffixIntact, true, `distinguishing machine suffix must stay uncut at ${width}px`)
    for (const btn of longState.buttons) {
      const minWidth = btn.inGroup ? 36 : 44
      assert.ok(btn.width >= minWidth && btn.height >= 44, `phone top-bar button must keep its true press size (${minWidth}x44) at ${width}px: ${JSON.stringify(btn)}`)
      assert.ok(btn.left >= 0 && btn.right <= width + 1, `phone top-bar button must stay on-screen at ${width}px: ${JSON.stringify(btn)}`)
    }
  }
  await tab.close()

  // Live React + ResizeObserver check: when the split base wraps out, the chip collapses to suffix-only so
  // no empty room is reserved before the chevron and the distance from visible name end to chevron stays constant across 320/360/390/430.
  const { build } = await import("esbuild")
  const distDir = fileURLToPath(new URL(".", import.meta.url))
  const liveSrc = `
    import { createElement } from "react"
    import { createRoot } from "react-dom/client"
    import { flushSync } from "react-dom"
    import { builtInLook } from "@chariox/terminal-os-model"
    import { paintLook } from "./theme-paint.js"
    import PhoneBar from "./phone-bar.js"
    import { MachineName } from "./machine-name.js"
    import { Icon } from "./icon.js"
    import { SelectedMachineContext } from "./selected-machine.js"
    const nothing = () => {}
    let root
    export function show(title, kind = "workflow") {
      paintLook(document.querySelector(".terminal-os"), builtInLook("original"))
      const tab = kind === "feature"
        ? { id: "t1", kind: "feature", title, feature: { id: "files" } }
        : kind === "room"
          ? { id: "t1", kind: "room", title, kernel: "k1", roomId: "r1" }
          : { id: "t1", kind: "workflow", title, kernel: "k1", roomId: "r1", workflowId: "wf1" }
      const frame = { id: "w1", activeTabId: "t1", tabs: [tab] }
      const machine = createElement("button", { type: "button", className: "sidebar-kernel-chooser prompt-setting machine-chip", "data-machine-chip": "k1" },
        createElement("span", { className: "kernel-status-dot online" }),
        createElement(MachineName, { name: ${JSON.stringify(pair[0])}, peers: ${JSON.stringify(pair)} }),
        createElement(Icon, { name: "chevron" }),
      )
      root ??= createRoot(document.querySelector("#bar"))
      flushSync(() => root.render(createElement(SelectedMachineContext.Provider, { value: { kernel: null, select: nothing } },
        createElement(PhoneBar, { desk: null, name: "Desk 1", frame, usage: null, machine, totals: { working: 2, waiting: 0, blocked: 0, done: 0, idle: 0 }, onDesk: nothing, onDesks: nothing, onChoose: nothing, onStart: nothing, onClose: nothing, onCloseTab: nothing, shortcuts: nothing, fullscreen: false, toggleFullscreen: nothing, rooms: {} }),
      )))
    }
  `
  const bundled = await build({ stdin: { contents: liveSrc, resolveDir: distDir }, bundle: true, write: false, format: "iife", globalName: "liveTopBar", platform: "browser", define: { "process.env.NODE_ENV": '"production"' }, logLevel: "silent" })
  const liveTab = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true })
  await liveTab.setContent(`<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width,initial-scale=1"><style>${inlinedTerminalOsStyles}${phoneShellStyles}</style></head><body><div class="terminal-os"><div class="shell variant-a" data-phone-window="true"><div id="bar"></div><div class="desktop"><div data-window-id="w1"><button data-room-panel="agents">Agents</button></div></div></div></div></body></html>`)
  await liveTab.addScriptTag({ content: bundled.outputFiles[0]!.text })
  await liveTab.evaluate(() => document.fonts.ready)
  await liveTab.evaluate(t => (globalThis as unknown as { liveTopBar: { show(s: string): void } }).liveTopBar.show(t), longTitle)
  const arrowGaps: { width: number; gap: number; baseShown: boolean }[] = []
  for (const width of [320, 360, 390, 430]) {
    await liveTab.setViewportSize({ width, height: 844 })
    await liveTab.evaluate(() => new Promise<void>(r => requestAnimationFrame(() => requestAnimationFrame(() => r()))))
    const measured = await liveTab.evaluate(() => {
      const chip = document.querySelector<HTMLElement>(".phone-status-group [data-machine-chip]")!
      const split = chip.querySelector<HTMLElement>(".machine-name-split")!
      const base = split.querySelector<HTMLElement>(".machine-name-base")!
      const suffix = split.querySelector<HTMLElement>(".machine-name-suffix")!
      const chev = chip.querySelector<HTMLElement>(".icon")!
      const splitBox = split.getBoundingClientRect()
      return {
        gap: Math.round(chev.getBoundingClientRect().left - suffix.getBoundingClientRect().right),
        baseShown: getComputedStyle(base).display !== "none" && base.getBoundingClientRect().top < splitBox.bottom - 1,
      }
    })
    arrowGaps.push({ width, ...measured })
  }
  await liveTab.close()
  for (const entry of arrowGaps) {
    assert.ok(Math.abs(entry.gap - arrowGaps[0]!.gap) <= 1, `distance from visible machine name end to chevron must match across 320/360/390/430: ${JSON.stringify(arrowGaps)}`)
  }

  // Row 3006 follow-up (fresh decision on neighbour/viewport changes without observer loop):
  // 1) At fixed 390px: changing a Room title short -> long moves the machine chip by 0px;
  //    switching to a fixed program ("Files") restores the machine base, and returning to the workflow hides it again.
  // 2) Width 430 -> 320 -> 430: first part hides, then comes back.
  // 3) At most 2 measurements after each change (comes to rest, zero observer loop).
  const dynTab = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true })
  await dynTab.setContent(`<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width,initial-scale=1"><style>${inlinedTerminalOsStyles}${phoneShellStyles}</style></head><body><div class="terminal-os"><div class="shell variant-a" data-phone-window="true"><div id="bar"></div><div class="desktop"><div data-window-id="w1"><button data-room-panel="agents">Agents</button></div></div></div></div></body></html>`)
  await dynTab.addScriptTag({ content: bundled.outputFiles[0]!.text })
  await dynTab.evaluate(() => document.fonts.ready)
  await dynTab.evaluate(t => {
    const orig = Element.prototype.getBoundingClientRect
    const w = globalThis as unknown as { __splitMeasures: number; liveTopBar: { show(s: string): void } }
    w.__splitMeasures = 0
    Element.prototype.getBoundingClientRect = function (this: Element) {
      if (this.classList?.contains("machine-name-split")) w.__splitMeasures += 1
      return orig.call(this)
    }
    w.liveTopBar.show(t)
  }, longTitle)
  const settleAndRead = async () => {
    await dynTab.evaluate(() => new Promise<void>(r => setTimeout(() => requestAnimationFrame(() => requestAnimationFrame(() => r())), 60)))
    return dynTab.evaluate(() => {
      const chip = document.querySelector<HTMLElement>(".phone-status-group [data-machine-chip]")!
      const split = chip.querySelector<HTMLElement>(".machine-name-split")!
      const base = split.querySelector<HTMLElement>(".machine-name-base")!
      const suffix = split.querySelector<HTMLElement>(".machine-name-suffix")!
      const chev = chip.querySelector<HTMLElement>(".icon")!
      const splitBox = split.getBoundingClientRect()
      const baseBox = base.getBoundingClientRect()
      const w = globalThis as unknown as { __splitMeasures: number }
      const measures = w.__splitMeasures - 1 // exclude the read right above
      return {
        baseShown: getComputedStyle(base).display !== "none" && baseBox.width > 0 && baseBox.top < splitBox.bottom - 1,
        gap: Math.round(chev.getBoundingClientRect().left - suffix.getBoundingClientRect().right),
        measures,
      }
    })
  }
  const resetMeasures = () => dynTab.evaluate(() => { (globalThis as unknown as { __splitMeasures: number }).__splitMeasures = 0 })

  const at390Long1 = await settleAndRead()
  assert.equal(at390Long1.baseShown, false, `390 long title starts suffix-only: ${JSON.stringify(at390Long1)}`)

  // Retitling a Room at 390px must move the machine chip by 0px (consistent with apps/ui/steady-titles.test.mjs).
  await dynTab.evaluate(() => (globalThis as unknown as { liveTopBar: { show(s: string, k?: string): void } }).liveTopBar.show("Room", "room"))
  const chipBeforeRoomRename = await dynTab.evaluate(() => { const r = document.querySelector<HTMLElement>(".phone-status-group [data-machine-chip]")!.getBoundingClientRect(); return [Math.round(r.left), Math.round(r.width)] })
  await dynTab.evaluate(t => (globalThis as unknown as { liveTopBar: { show(s: string, k?: string): void } }).liveTopBar.show(t, "room"), longTitle)
  const chipAfterRoomRename = await dynTab.evaluate(() => { const r = document.querySelector<HTMLElement>(".phone-status-group [data-machine-chip]")!.getBoundingClientRect(); return [Math.round(r.left), Math.round(r.width)] })
  assert.deepEqual(chipAfterRoomRename, chipBeforeRoomRename, `390 Room title change must move the machine chip by 0px`)

  await resetMeasures()
  await dynTab.evaluate(() => (globalThis as unknown as { liveTopBar: { show(s: string, k?: string): void } }).liveTopBar.show("Files", "feature"))
  const at390Short = await settleAndRead()
  assert.equal(at390Short.baseShown, true, `390 workflow -> fixed program ("Files") must restore machine base: ${JSON.stringify(at390Short)}`)
  assert.ok(at390Short.measures >= 1 && at390Short.measures <= 2, `390 workflow -> fixed program must settle in <=2 measurements: ${JSON.stringify(at390Short)}`)

  await resetMeasures()
  await dynTab.evaluate(t => (globalThis as unknown as { liveTopBar: { show(s: string, k?: string): void } }).liveTopBar.show(t, "workflow"), longTitle)
  const at390Long2 = await settleAndRead()
  assert.equal(at390Long2.baseShown, false, `390 fixed program -> workflow must hide machine base again: ${JSON.stringify(at390Long2)}`)
  assert.ok(at390Long2.measures >= 1 && at390Long2.measures <= 2, `390 fixed program -> workflow must settle in <=2 measurements: ${JSON.stringify(at390Long2)}`)

  // A long title keeps its room at every width, so the width alone decides beside a fixed program title that fits.
  await dynTab.evaluate(() => (globalThis as unknown as { liveTopBar: { show(s: string, k?: string): void } }).liveTopBar.show("Files", "feature"))
  await dynTab.setViewportSize({ width: 430, height: 844 })
  const at430a = await settleAndRead()
  assert.equal(at430a.baseShown, true, `430 shows machine base: ${JSON.stringify(at430a)}`)

  await resetMeasures()
  await dynTab.setViewportSize({ width: 320, height: 844 })
  const at320 = await settleAndRead()
  assert.equal(at320.baseShown, false, `430 -> 320 hides machine base: ${JSON.stringify(at320)}`)
  assert.ok(at320.measures >= 1 && at320.measures <= 2, `430 -> 320 must settle in <=2 measurements: ${JSON.stringify(at320)}`)

  await resetMeasures()
  await dynTab.setViewportSize({ width: 430, height: 844 })
  const at430b = await settleAndRead()
  assert.equal(at430b.baseShown, true, `320 -> 430 restores machine base: ${JSON.stringify(at430b)}`)
  assert.ok(at430b.measures >= 1 && at430b.measures <= 2, `320 -> 430 must settle in <=2 measurements: ${JSON.stringify(at430b)}`)
  await dynTab.close()
})
