// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2992, measured in a real browser: a narrow phone row names the model, and a setting line's names are read or not shown.
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act } from "react"
import type { KernelId } from "@chariox/terminal-domain"
import { appears } from "./appears-test-support.js"
import { type FakeKernel, mount } from "./shell-test-support.js"
import { phonePromptStyles } from "./phone-prompt-styles.js"
import { promptBarStyles } from "./prompt-bar-styles.js"
import { terminalOsStyles } from "./styles.js"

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

/** Makes `model` the fixture kernel's model, with a medium variant and a fast speed, both on. */
function fastModel(kernel: FakeKernel, model: string) {
  kernel.agentSettings = { model, effort: "medium", service_tier: "priority" }
  kernel.catalogFor = () => {
    const reply = kernel.catalogReply()
    const codex = reply.ClientCatalogSnapshot.snapshot.provider_catalog.all.find((entry: { id: string }) => entry.id === "codex")!
    codex.models[model] = { ...codex.models["demo-model"], id: model, name: model, variants: { medium: {} } }
    // Every model of the fixture has the fast speed, also the one a new Room starts with.
    for (const provider of reply.ClientCatalogSnapshot.snapshot.provider_catalog.all) for (const entry of Object.values(provider.models) as Record<string, unknown>[]) entry.service_tiers = [{ id: "priority", name: "Fast" }]
    return reply
  }
}

/** The phone shell's typing prompt, as a page a browser can lay out. */
async function phonePage(t: test.TestContext, model: string, assistant = false) {
  const shell = await mount(t, { compact: true, beforeStart: ({ kernel }) => {
    fastModel(kernel, model)
    if (assistant) kernel.assistants = [{
      assistant_id: "asst-1", name: "Release coordinator", provider: "codex", model, is_default: true,
      default_since_ms: 1, created_at_ms: 1, activity: "idle", thread: { session_id: "assistant-room", agent_id: "assistant-agent" },
    }]
  } })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1200 }) })
  if (assistant) {
    await appears(() => shell.doc.querySelector('[data-composer-recipient^="assistant:"]'), "the default assistant is selected")
  } else {
    await shell.openRoom()
    await appears(() => shell.doc.querySelector(".nav-row-count"), "the Room lists its counts")
  }
  const sheets = () => [...shell.doc.querySelectorAll("head style")].map(style => style.textContent ?? "")
  for (let tries = 0; tries < 50 && !sheets().some(text => text.includes("--phone-prompt-reserve")); tries++) await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
  await act(async () => { shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.focus() })
  await appears(() => shell.doc.querySelector(".phone-model-trigger .prompt-speed-bolt"), "the chip says the variant and fast mode")
  const html = `<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width, initial-scale=1"><style>${terminalOsStyles}</style>${[...shell.doc.head.querySelectorAll("style")].map(style => style.outerHTML).join("")}</head>${shell.doc.body.outerHTML}</html>`
  if (assistant) {
    await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-phone-model-trigger]")!.click() })
    await appears(() => shell.doc.querySelector('.phone-model-sheet'), "the Assistant model sheet opens")
    assert.ok(shell.doc.querySelector('[data-sheet-setting="effort"]'), "assistant effort available")
    assert.ok(shell.doc.querySelector('[data-sheet-setting="serviceTier"]'), "assistant speed available")
  }
  return html
}

test("row 3086: the phone Assistant keeps its whole model, effort and fast indicator", async t => {
  const browser = await chrome(t)
  if (!browser) return
  const model = "Sonnet 5.5 Extended"
  const html = await phonePage(t, model, true)
  for (const width of [320, 360, 390, 680]) {
    const page = await browser.newPage({ viewport: { width, height: 800 }, isMobile: true, hasTouch: true })
    await page.setContent(html)
    const seen = await page.locator(".prompt-controls").evaluate(controls => {
      const shown = (selector: string) => {
        const node = controls.querySelector<HTMLElement>(selector)!
        const box = node.getBoundingClientRect()
        const parent = node.closest("button")!.getBoundingClientRect()
        return box.width > 0 && box.height > 0 && box.left >= parent.left && box.right <= parent.right + 0.5
          && box.top >= parent.top && box.bottom <= parent.bottom + 0.5 && node.scrollWidth <= node.clientWidth + 1
      }
      const buttons = [...controls.querySelectorAll("button")].map(b => b.getBoundingClientRect()).filter(r => r.width)
      return {
        recipient: controls.querySelector<HTMLElement>(".prompt-recipient")!.clientWidth,
        model: controls.querySelector(".phone-model-trigger-name")!.textContent,
        whole: [".phone-model-trigger-name", ".phone-model-variant", ".prompt-speed-bolt", ".phone-model-trigger > .provider-icon"].every(shown),
        targets: buttons.length >= 6 && buttons.every(r => r.width >= 44 && r.height >= 44 && r.left >= 0 && r.right <= innerWidth),
      }
    })
    if (width === 680) assert.ok(seen.recipient > 100, "assistant name has space on a wide phone")
    assert.equal(seen.model, model)
    assert.ok(seen.whole, `whole assistant model and details at ${width}`)
    assert.ok(seen.targets, `all phone actions fit at ${width}`)
    await page.close()
  }
})

test("row 2992: from 320 to 375 px the phone button names the model above its variant, the icon only where both fit", async t => {
  const browser = await chrome(t)
  if (!browser) return
  for (const model of ["o3", "Opus 5.5", "Opus 5.5 with 1M context (extended preview)"]) {
    const html = await phonePage(t, model)
    for (const width of [320, 350, 360, 375]) {
      const tab = await browser.newPage({ viewport: { width, height: 700 }, isMobile: true, hasTouch: true })
      await tab.setContent(html)
      const seen = await tab.evaluate(() => {
        const at = (selector: string) => document.querySelector<HTMLElement>(`.prompt-bar ${selector}`)!
        const rect = (selector: string) => at(selector).getBoundingClientRect()
        const button = rect(".phone-model-trigger"), name = rect(".phone-model-trigger-name"), variant = rect(".phone-model-variant"), icon = rect(".phone-model-trigger .provider-icon")
        // What of an element is on the screen: nothing that clips it, above the button's lower edge.
        const onScreen = (selector: string) => {
          let { left, right } = rect(selector)
          for (let box = at(selector).parentElement; box; box = box.parentElement) {
            const style = getComputedStyle(box)
            if (style.display !== "contents" && style.overflowX !== "visible") { left = Math.max(left, box.getBoundingClientRect().left); right = Math.min(right, box.getBoundingClientRect().right) }
          }
          return rect(selector).top < button.bottom - 1 ? right - left : 0
        }
        const others = [...document.querySelectorAll<HTMLElement>(".prompt-bar .prompt-plus, .prompt-toolbar button")].map(other => other.getBoundingClientRect())
        return {
          name: onScreen(".phone-model-trigger-name"), natural: at(".phone-model-trigger-name").scrollWidth, em: parseFloat(getComputedStyle(at(".phone-model-trigger-name")).fontSize),
          variant: onScreen(".phone-model-variant"), variantNeeds: at(".phone-model-variant").scrollWidth, below: variant.top >= name.bottom - 2,
          bolt: onScreen(".phone-model-trigger .prompt-speed-bolt"), boltAfter: rect(".phone-model-trigger .prompt-speed-bolt").left - variant.right,
          icon: icon.top < button.bottom - 1 && icon.width > 0, iconBeside: Math.abs((icon.top + icon.bottom) / 2 - (name.top + name.bottom) / 2) < 4,
          height: button.height, targets: others.map(other => other.width),
          // The row's buttons from left to right.
          row: [...document.querySelectorAll<HTMLElement>(".prompt-bar .prompt-controls button")].map(element => ({ label: element.getAttribute("aria-label"), left: element.getBoundingClientRect().left, right: element.getBoundingClientRect().right, width: element.getBoundingClientRect().width })).filter(item => item.width > 0).sort((a, b) => a.left - b.left),
        }
      })
      await tab.close()
      const where = `${model} at ${width}: ${JSON.stringify(seen)}`
      assert.ok(seen.name >= Math.min(seen.natural, 3.2 * seen.em) - 1, `the model's name is on the screen, ${where}`)
      assert.ok(seen.variant >= seen.variantNeeds - 1 && seen.below, `the variant is whole, under the name, ${where}`)
      assert.ok(seen.bolt > 0 && seen.boltAfter >= -0.5, `the lightning stands after the variant, not on it, ${where}`)
      if (model === "Opus 5.5") assert.ok(seen.name >= seen.natural - 1, `"Opus 5.5" is whole, ${where}`)
      if (seen.icon) assert.ok(seen.iconBeside && seen.name >= seen.natural - 1, `the icon stands only beside a whole name, ${where}`)
      if (model === "o3") assert.ok(seen.icon, `the icon stands where both fit, ${where}`)
      assert.ok(seen.height >= 44 && seen.targets.every(size => size >= 44), `every button keeps its touch size, ${where}`)
      assert.ok(seen.row.length >= 6 && seen.row.every(item => item.width >= 44), `the six buttons of the row are each 44 px wide, ${where}`)
      // A tap on a button's edge starts that button, never its neighbour.
      seen.row.slice(1).forEach((next, index) => assert.ok(seen.row[index]!.right <= next.left + 0.5, `${seen.row[index]!.label} and ${next.label} do not overlap, ${where}`))
    }
  }
})

/** A desktop shell's prompt: the New Room line, or (in an open Room) the line folded. */
async function deskPage(t: test.TestContext, room: boolean) {
  const shell = await mount(t, {
    entries: [{ kernelId: "k1" as KernelId, displayName: "ws1234567 (AB12)", issuer: "cloud", presence: "online" }],
    // jsdom lays nothing out: a full line wider than its row is what folds it.
    beforeStart: ({ doc, kernel }) => {
      fastModel(kernel, "Opus 5.5")
      if (!room) return
      const element = doc.defaultView!.HTMLElement.prototype
      Object.defineProperty(element, "clientWidth", { configurable: true, get: () => 300 })
      Object.defineProperty(element, "offsetWidth", { configurable: true, get: () => 900 })
    },
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1026 }) })
  if (room) await shell.openRoom()
  await appears(() => shell.doc.querySelector(room ? ".prompt-settings-collapsed .prompt-compact-variant" : '[data-new-room-config-field="variant"]'), "the line says the variant")
  if (!room) {
    // Fast mode of a new Room is the person's pick.
    await act(async () => { shell.doc.querySelector<HTMLElement>('[data-new-room-config-field="variant"]')!.click() })
    const fast = () => [...shell.doc.querySelectorAll<HTMLElement>('[role="menuitemradio"], [role="menuitem"], [role="option"], button')].filter(item => /^Fast/.test(item.textContent ?? "")).at(-1)
    await appears(fast, "the menu offers fast mode")
    await act(async () => { fast()!.click() })
    await appears(() => shell.doc.querySelector(".prompt-settings-new-room .prompt-speed-word"), "the line says Fast")
  }
  return `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${promptBarStyles}${phonePromptStyles}</style>${[...shell.doc.head.querySelectorAll("style")].map(style => style.outerHTML).join("")}</head>${shell.doc.body.outerHTML}</html>`
}

test("row 2992: at every width a name has room for about four letters or is not shown, by the style sheet alone", async t => {
  const browser = await chrome(t)
  if (!browser) return
  for (const room of [false, true]) {
    const tab = await browser.newPage({ viewport: { width: 1200, height: 800 } })
    await tab.setContent(await deskPage(t, room))
    let dropped = 0
    for (let width = 700; width >= 220; width -= 7) {
      const seen = await tab.evaluate(width => {
        const row = document.querySelector<HTMLElement>(".prompt-bar .prompt-controls-settings")!
        row.style.flex = "0 0 auto"; row.style.width = `${width}px`
        const line = row.querySelector<HTMLElement>(".prompt-settings-collapsed") ?? row.querySelector<HTMLElement>(".prompt-settings-full")!
        const names = [...line.querySelectorAll<HTMLElement>(".prompt-fit > span, .machine-name-base")].map(name => {
          const box = name.parentElement!.getBoundingClientRect(), own = name.getBoundingClientRect()
          const kept = name.parentElement!.querySelector(".machine-name-suffix")?.getBoundingClientRect().width ?? 0
          return { text: name.textContent, shown: own.top < box.bottom - 1, room: box.width - kept, width: own.width, needs: name.scrollWidth, em: parseFloat(getComputedStyle(name).fontSize) }
        })
        const code = line.querySelector<HTMLElement>(".machine-name-suffix")
        return { names, code: code ? { width: code.getBoundingClientRect().width, needs: code.scrollWidth, top: code.getBoundingClientRect().top - code.parentElement!.getBoundingClientRect().top } : null }
      }, width)
      assert.ok(seen.names.length > 0, "the line has names")
      for (const name of seen.names) {
        if (!name.shown) dropped += 1
        else assert.ok(name.width >= Math.min(name.needs, 3.2 * name.em) - 1, `no stump of "${name.text}" at ${width}: ${name.width} of ${name.needs}`)
      }
      // A name that is not shown may still hold space beside its icon; only one button at a time may.
      const gaps = seen.names.filter(name => !name.shown && name.room > 2).map(name => name.text)
      assert.ok(gaps.length <= 1, `one gap at most at ${width}: ${gaps.join(", ")}`)
      // The machine's code is never cut and never leaves its line.
      if (seen.code) assert.ok(seen.code.width >= seen.code.needs - 1 && seen.code.top < 4, `the code is whole at ${width}: ${JSON.stringify(seen.code)}`)
    }
    assert.ok(dropped > 0, "the narrow widths drop names")
    await tab.close()
  }
})
