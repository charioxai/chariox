// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1070 (Miguel 12-13, on the OnePlus): typing on a phone, the prompt sits on top of the on-screen keyboard as two rows: the field
// alone, then + and the provider icon with the model name on the left and the prompt bar's three action buttons on the right. The
// phone reads at its own type scale; the desktop is unchanged.
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act } from "react"
import { appears } from "./appears-test-support.js"
import { mount } from "./shell-test-support.js"
import { terminalOsStyles } from "./styles.js"

type Shell = Awaited<ReturnType<typeof mount>>

async function phoneRoom(t: import("node:test").TestContext, compact = true) {
  const shell = await mount(t, { compact })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1026 }) })
  await shell.openRoom()
  if (compact) await appears(() => shell.doc.querySelector(".nav-row-count"), "the Room lists its counts")
  const sheets = () => [...shell.doc.querySelectorAll("head style")].map(style => style.textContent ?? "")
  for (let tries = 0; compact && tries < 50 && !sheets().some(text => text.includes("--phone-prompt-reserve")); tries++) await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
  return shell
}

const field = (shell: Shell) => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
const rows = (shell: Shell) => {
  const box = shell.doc.querySelector<HTMLElement>(".prompt-bar .prompt-box")!
  const controls = box.querySelector<HTMLElement>(":scope > .prompt-controls")!
  return {
    box: [...box.children].filter(child => child.tagName !== "STYLE" && !child.classList.contains("prompt-resize-handle")).map(child => child.classList[0]),
    controls: [...controls.children].map(child => child.classList.contains("prompt-plus") ? "plus" : child.classList[0]),
    chip: [...controls.querySelectorAll(".prompt-controls-settings .phone-model-trigger > *")].map(child => child.getAttribute("class")?.split(" ")[0]),
    actions: [...controls.querySelectorAll(".prompt-toolbar button")].map(button => button.getAttribute("data-action")),
  }
}

test("row 1070: the focused phone prompt is the field alone, then + and the model chip, then mute, microphone and Send", async t => {
  const shell = await phoneRoom(t)
  await act(async () => { field(shell).focus() })
  const bar = shell.doc.querySelector<HTMLElement>(".prompt-bar")!
  assert.equal(bar.dataset.phoneTyping, "true")
  for (const action of ["toggle-mute", "toggle-voice-conversation"]) await appears(() => bar.querySelector(`.prompt-toolbar [data-action='${action}']`), `the toolbar shows ${action}`)
  const { box, controls, chip, actions } = rows(shell)
  assert.deepEqual(box, ["prompt-composer", "prompt-controls"], "row 1 is the text field only, row 2 its controls")
  assert.deepEqual(controls, ["plus", "prompt-controls-settings", "prompt-toolbar"], "+ first, the model chip next, the actions last")
  assert.deepEqual(chip.slice(0, 2), ["provider-icon", "phone-model-trigger-name"], "the chip is the provider icon and the model name")
  assert.deepEqual(actions.filter(action => action !== null), ["toggle-mute", "toggle-voice-conversation", "toggle-microphone", "send-prompt"], "the bar's four actions, in order")
  await act(async () => { field(shell).blur() })
  assert.equal(bar.dataset.phoneTyping, "false")
  assert.equal(bar.dataset.phoneExpanded, "false", "unfocused and empty, it is the one-line bar again")
})

test("row 2219: tapping typed text in collapsed phone prompt expands without triggering Select model, while an intentional model tap opens it", async t => {
  const shell = await phoneRoom(t)
  const win = shell.doc.defaultView!
  const bar = shell.doc.querySelector<HTMLElement>(".prompt-bar")!
  const composer = field(shell)

  // Type a message, then blur so the phone prompt collapses with text still in the field.
  await act(async () => { composer.focus() })
  const setValue = Object.getOwnPropertyDescriptor(win.HTMLTextAreaElement.prototype, "value")!.set!
  await act(async () => {
    setValue.call(composer, "Fix the header alignment")
    composer.dispatchEvent(new win.Event("input", { bubbles: true }))
  })
  await act(async () => { composer.blur() })
  assert.equal(bar.dataset.phoneExpanded, "false")
  assert.equal(composer.value, "Fix the header alignment")

  // Wait for the model trigger to have loaded its config so a real tap would open Select model.
  const trigger = await appears(
    () => bar.querySelector<HTMLButtonElement>("[data-phone-model-trigger]:not(:disabled)"),
    "model trigger ready",
  )

  // Simulate touching the typed text while collapsed: pointerdown + focus expands the bar upward
  // so [data-phone-model-trigger] slides under the finger right before the synthesized click fires.
  await act(async () => {
    composer.dispatchEvent(new win.MouseEvent("pointerdown", { bubbles: true, cancelable: true, clientX: 93, clientY: 810 }))
    composer.focus()
  })
  assert.equal(bar.dataset.phoneExpanded, "true")
  await act(async () => {
    trigger.dispatchEvent(new win.MouseEvent("click", { bubbles: true, cancelable: true, detail: 1, clientX: 93, clientY: 810 }))
  })
  assert.equal(trigger.getAttribute("aria-expanded"), "false", "tap-through from touching typed text must not open Select model")
  assert.equal(shell.doc.activeElement, composer, "composer keeps focus so the person can edit the message")

  // A rapid follow-up tap at the exact same coordinates (e.g. double-tapping typed text to edit/select a word)
  // right after the bar expands upward must also not open Select model.
  await act(async () => {
    trigger.dispatchEvent(new win.MouseEvent("pointerdown", { bubbles: true, cancelable: true, clientX: 96, clientY: 812 }))
    trigger.dispatchEvent(new win.MouseEvent("click", { bubbles: true, cancelable: true, detail: 2, clientX: 96, clientY: 812 }))
  })
  assert.equal(trigger.getAttribute("aria-expanded"), "false", "same-spot rapid follow-up tap after expand must not open Select model")
  assert.equal(shell.doc.activeElement, composer, "composer keeps focus after guarded rapid follow-up tap")

  // A subsequent intentional tap on [data-phone-model-trigger] away from the collapsed-tap spot opens Select model.
  await act(async () => {
    trigger.dispatchEvent(new win.MouseEvent("pointerdown", { bubbles: true, cancelable: true, clientX: 145, clientY: 810 }))
    trigger.dispatchEvent(new win.MouseEvent("click", { bubbles: true, cancelable: true, detail: 1, clientX: 145, clientY: 810 }))
  })
  assert.equal(trigger.getAttribute("aria-expanded"), "true", "intentional tap on Select model still opens the sheet")
})

const requireBrowser = process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true"
const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
  .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))

const page = (shell: Shell) => `<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width, initial-scale=1"><style>${terminalOsStyles}</style>${[...shell.doc.head.querySelectorAll("style")].map(style => style.outerHTML).join("")}</head>${shell.doc.body.outerHTML}</html>`

test("row 1070: on the phone's 432 px window, the typing prompt sits on the keyboard as two rows and reads at the phone scale; the desktop is unchanged", async t => {
  if (!chromePath) {
    if (requireBrowser) assert.fail("Chrome/Chromium binary is required when REQUIRE_BROWSER_TESTS=1 or CI=true (set PLAYWRIGHT_CHROMIUM_EXECUTABLE or CHROME_PATH)")
    t.skip("no Chrome binary found")
    return
  }
  const phone = await phoneRoom(t)
  const unfocused = page(phone)
  await act(async () => { field(phone).focus() })
  const focused = page(phone)
  const desk = await phoneRoom(t, false)
  const desktop = page(desk)
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  try {
    const measure = async (html: string, width: number, height: number) => {
      const tab = await browser.newPage({ viewport: { width, height }, isMobile: width < 700, hasTouch: width < 700 })
      await tab.setContent(html)
      const result = await tab.evaluate(() => {
        const box = (selector: string) => {
          const element = document.querySelector<HTMLElement>(selector)
          if (!element || !element.checkVisibility({ visibilityProperty: true })) return null
          const rect = element.getBoundingClientRect()
          return { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom, width: rect.width }
        }
        const font = (selector: string) => { const element = document.querySelector(selector); return element ? getComputedStyle(element).fontSize : null }
        const name = document.querySelector<HTMLElement>(".phone-model-trigger-name")
        return {
          height: innerHeight, bar: box(".prompt-bar"), promptBox: box(".prompt-box"), field: box(".prompt-composer"), plus: box(".prompt-plus"),
          chip: box(".phone-model-trigger"), summary: box(".phone-model-summary"), toolbar: box(".prompt-toolbar"),
          actions: [...document.querySelectorAll<HTMLElement>(".prompt-toolbar button")].filter(button => button.checkVisibility())
            .map(button => ({ action: button.dataset.action, left: button.getBoundingClientRect().left, size: button.getBoundingClientRect().height })),
          nameFits: name ? name.scrollWidth <= name.clientWidth + 1 : false,
          shell: font(".shell"), lineHeight: getComputedStyle(document.querySelector(".shell")!).lineHeight, prompt: font(".prompt-composer"),
          small: font(".shell small, .shell time"), count: font(".nav-row-count"), title: font(".phone-window-title strong"),
        }
      })
      await tab.close()
      return result
    }
    // The kiosk's maximized window shrinks above the keyboard: 912 CSS px tall without it, about 620 with it.
    const down = await measure(unfocused, 432, 912)
    const up = await measure(focused, 432, 620)
    assert.ok(down.bar && Math.abs(down.bar.bottom - down.height) < 12, `the one-line bar sits at the window's bottom (${down.bar?.bottom} of ${down.height})`)
    assert.ok(down.field && down.plus && down.toolbar && Math.abs(down.field.top - down.plus.top) < 20 && down.chip === null, "unfocused it stays one line, without the chip")
    assert.ok(up.bar && Math.abs((up.height - up.bar.bottom) - 8) <= 2, `typing, the prompt sits on top of the keyboard with --density-radius (8px) breathing room (${up.bar?.bottom} of ${up.height})`)
    const { promptBox, field: input, plus, chip, toolbar } = up
    assert.ok(promptBox && input && plus && chip && toolbar)
    assert.ok(input.width > promptBox.width - 40, `row 1 is the field across the prompt (${input.width} of ${promptBox.width})`)
    assert.ok(plus.top >= input.bottom - 1 && chip.top >= input.bottom - 1 && toolbar.top >= input.bottom - 1, "row 2 is under the field")
    assert.ok(plus.right <= chip.left + 1 && chip.right <= toolbar.left + 1, "+, then the model chip, then the actions")
    assert.ok(promptBox.right - toolbar.right < 16, `the actions are right-aligned (${promptBox.right - toolbar.right} px from the edge)`)
    assert.deepEqual(up.actions.map(action => action.action), ["toggle-mute", "toggle-voice-conversation", "toggle-microphone", "send-prompt"])
    assert.ok(up.actions.every((action, index, all) => index === 0 || action.left > all[index - 1]!.left), "in today's order, left to right")
    assert.ok([plus, ...up.actions.map(action => ({ height: action.size }))].every(target => ("height" in target ? target.height : target.bottom - target.top) >= 44), "touch targets are at least 44 px")
    assert.equal(up.summary, null, "typing, the chip shows the model name, not its access and effort")
    assert.ok(up.nameFits, "the model name fits its chip")
    assert.equal(up.shell, "16px", "phone body text reads at 16 px")
    assert.equal(up.lineHeight, "24px", "with 1.5 line height")
    assert.equal(up.prompt, "17px", "the prompt field reads at 17 px")
    assert.equal(up.count, "12px", "counts are captions")
    assert.equal(up.title, "20px", "the window title")
    const wide = await measure(desktop, 1440, 900)
    assert.equal(wide.shell, "14px", "the desktop keeps MAIN at 14 px")
    assert.equal(wide.small, "12px", "and SMALL at 12 px")
    assert.notEqual(wide.prompt, "17px", "the desktop prompt keeps its size")
  } finally { await browser.close() }
})
