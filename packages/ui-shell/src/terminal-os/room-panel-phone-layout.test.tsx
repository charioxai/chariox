// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act } from "react"
import { appears } from "./appears-test-support.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { mount } from "./shell-test-support.js"
import { terminalOsStyles } from "./styles.js"

test("3407 the phone sub-agent summary ends at the pane edge and both actions keep a full touch target", async t => {
  const executablePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const shell = await mount(t, { compact: true, beforeStart: ({ kernel }) => {
    kernel.unread = false
    kernel.queuedPrompts = []
    kernel.descendants.set("agent-1", Array.from({ length: 6 }, (_, i) => ({ id: `worker-${i}`, state: i < 2 ? "running" : "ended" })))
  } })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  await appears(() => shell.doc.querySelector("[data-sub-agents-stripe]"), "Room shows the child agents")
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true, reducedMotion: "reduce" })
  const styles = [...shell.doc.head.querySelectorAll("style")].map(node => node.outerHTML).join("")
  await page.setContent(`<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${phoneShellStyles}</style>${styles}</head>${shell.doc.body.outerHTML}</html>`)
  const stripe = page.locator("[data-sub-agents-stripe]").first()
  await stripe.waitFor({ state: "visible", timeout: 5000 })
  const layout = await stripe.evaluate(async row => {
    await Promise.all(row.getAnimations().map(animation => animation.finished))
    const rect = row.getBoundingClientRect()
    const pane = row.closest(".agent-pane")!.getBoundingClientRect()
    const label = row.querySelector(".work-copy span")!
    const targets = [...row.querySelectorAll("button")].map(button => {
      const box = button.getBoundingClientRect()
      return [box.bottom - 43, box.bottom - 1].every(y => button.contains(document.elementFromPoint(box.x + box.width / 2, y)))
    })
    return { height: rect.height, gap: pane.bottom - rect.bottom, overflow: label.scrollWidth - label.clientWidth, text: label.textContent, targets }
  })
  assert.equal(layout.height, 24, JSON.stringify(layout))
  assert.ok(layout.gap >= 0 && layout.gap <= 1, JSON.stringify(layout))
  assert.match(layout.text ?? "", /2 sub-agents running.*4 done/)
  assert.equal(layout.overflow, 0)
  assert.deepEqual(layout.targets, [true, true])

  await shell.click("[data-phone-window-menu]")
  await page.setContent(`<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${phoneShellStyles}</style>${styles}</head>${shell.doc.body.outerHTML}</html>`)
  const hidden = page.locator('[data-action="view-hidden"]')
  await hidden.tap({ trial: true, timeout: 5000 })
  const bounds = await hidden.evaluate(button => {
    const box = button.getBoundingClientRect()
    const panel = document.querySelector(".room-panel")!.getBoundingClientRect()
    const footer = document.querySelector(".room-window-footer")!.getBoundingClientRect()
    const prompt = document.querySelector(".prompt-bar")!.getBoundingClientRect()
    const row = document.querySelector(".room-panel .room-agent-row")!.getBoundingClientRect()
    const dots = document.querySelector<HTMLElement>(".room-panel .room-agent-menu-trigger")
    const dotsStyle = dots ? getComputedStyle(dots) : null
    const minus = document.querySelector(".room-panel [data-pane-action='hide']")
    return {
      height: box.height,
      gap: prompt.top - box.bottom,
      panelBottom: panel.bottom,
      footerTop: footer.top,
      rowHeight: row.height,
      rowWidth: row.width,
      panelWidth: panel.width,
      dotsDisplay: dotsStyle?.display ?? "none",
      hasMinus: Boolean(minus),
    }
  })
  assert.ok(bounds.height >= 44 && bounds.gap >= 0, JSON.stringify(bounds))
  assert.ok(bounds.panelBottom <= bounds.footerTop + 0.5, `overlay panel must end above footer: ${JSON.stringify(bounds)}`)
  assert.ok(bounds.rowHeight >= 44, `phone agent row keeps touch height: ${JSON.stringify(bounds)}`)
  assert.ok(bounds.rowWidth >= bounds.panelWidth - 24, `phone agent row uses full panel width: ${JSON.stringify(bounds)}`)
  assert.equal(bounds.dotsDisplay, "none", `no permanent 3 dots on touch phone: ${JSON.stringify(bounds)}`)
  assert.equal(bounds.hasMinus, false, `no minus button on phone agent row: ${JSON.stringify(bounds)}`)

  await page.setViewportSize({ width: 1440, height: 900 })
  const wideHeight = await page.locator("[data-sub-agents-stripe]").first().evaluate(row => {
    const rect = row.getBoundingClientRect()
    const label = row.querySelector(".work-copy span")!
    return { height: rect.height, overflow: label.scrollWidth - label.clientWidth }
  })
  assert.equal(wideHeight.height, 24, JSON.stringify(wideHeight))
  assert.equal(wideHeight.overflow, 0, JSON.stringify(wideHeight))

  // At rest and empty: one row, footer visible. Focused (keyboard up): two rows, footer hidden so no icon is cut in half. Expanded at rest (typing=false): footer stays visible.
  await page.setViewportSize({ width: 390, height: 844 })
  const promptBar = shell.doc.querySelector<HTMLElement>(".prompt-bar")!
  const promptInput = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(promptBar.dataset.phoneExpanded, "false", "at rest and empty, phone prompt is one row")
  await act(async () => { promptInput.focus() })
  assert.equal(promptBar.dataset.phoneExpanded, "true", "focusing the phone prompt expands it to two rows so model can be chosen before typing")
  promptBar.dataset.phoneTyping = "true"
  await page.setContent(`<!doctype html><html data-theme="light"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><style>${terminalOsStyles}${phoneShellStyles}</style>${styles}</head>${shell.doc.body.outerHTML}</html>`)
  assert.equal(await page.locator(".room-window-footer").evaluate(el => getComputedStyle(el).visibility), "hidden", "expanded phone prompt while keyboard is up hides narrow Room footer")
  promptBar.dataset.phoneTyping = "false"
  await page.setContent(`<!doctype html><html data-theme="light"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><style>${terminalOsStyles}${phoneShellStyles}</style>${styles}</head>${shell.doc.body.outerHTML}</html>`)
  assert.equal(await page.locator(".room-window-footer").evaluate(el => getComputedStyle(el).visibility), "visible", "expanded phone prompt at rest (e.g. attached file) keeps narrow Room footer visible")
})

test("3407 sub-agent strip stays 24px above the scrolling work stack with full 44px touch targets beside a queued prompt and a running process", async t => {
  const executablePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const shell = await mount(t, { compact: true, beforeStart: ({ kernel }) => {
    kernel.unread = false
    kernel.queuedPrompts = [{ id: "queued-1", prompt: "Queued prompt" }]
    kernel.descendants.set("agent-1", [
      { id: "worker-1", state: "running" },
      { id: "worker-2", state: "running" },
    ])
    const origSend = kernel.send.bind(kernel)
    kernel.send = (async <T,>(req: Parameters<typeof origSend>[0]): Promise<T> => {
      const reply = await origSend<T>(req)
      if (reply && typeof reply === "object" && "SessionViewAttached" in reply) {
        const state = (reply as { SessionViewAttached?: { state?: { SessionState?: Record<string, unknown> } } }).SessionViewAttached?.state?.SessionState
        if (state) {
          state.processes = [{
            process_id: "p-12",
            owner: { kind: "agent", id: "agent-1" },
            pid: 12,
            command: "sh",
            resident_set_bytes: 1,
            cpu_millis: 0,
            age_ms: 0,
            sampled_at_ms: 0,
            state: { kind: "paused", reason: "memory", position: 1, command_line: "cargo test --workspace" },
          }]
        }
      }
      return reply
    }) as typeof kernel.send
  } })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  await appears(() => shell.doc.querySelector("[data-sub-agents-stripe]"), "Room shows the child agents")
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true, reducedMotion: "reduce" })
  const styles = [...shell.doc.head.querySelectorAll("style")].map(node => node.outerHTML).join("")
  await page.setContent(`<!doctype html><html data-theme="light"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><style>${terminalOsStyles}${phoneShellStyles}</style>${styles}</head>${shell.doc.body.outerHTML}</html>`)
  await page.locator("[data-sub-agents-stripe]").first().waitFor({ state: "visible", timeout: 5000 })
  const metrics = await page.evaluate(async () => {
    const stack = document.querySelector(".agent-work-stack")!
    const scroll = document.querySelector(".agent-work-scroll")!
    const stripe = document.querySelector("[data-sub-agents-stripe]")!
    await Promise.all(stripe.getAnimations().map(animation => animation.finished))
    const label = stripe.querySelector(".work-copy span")!
    const rows = [...scroll.querySelectorAll(".pane-work-status")]
    const stripeBox = stripe.getBoundingClientRect()
    const scrollBox = scroll.getBoundingClientRect()
    const stripHits = [...stripe.querySelectorAll("button")].map(button => {
      const box = button.getBoundingClientRect()
      const cx = box.left + box.width / 2
      const topHit = document.elementFromPoint(cx, box.bottom - 43)
      const botHit = document.elementFromPoint(cx, box.bottom - 1)
      return button.contains(topHit) && button.contains(botHit) && !scroll.contains(topHit) && !scroll.contains(botHit)
    })
    const rowHits = rows.map(row => {
      const btn = row.querySelector("button")!
      const b = btn.getBoundingClientRect()
      return btn.contains(document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2))
    })
    return {
      stripeAboveScroll: stripe.nextElementSibling === scroll && stripeBox.bottom <= scrollBox.top + 0.5,
      stackOverflow: getComputedStyle(stack).overflowY,
      scrollOverflow: getComputedStyle(scroll).overflowY,
      stripeH: stripeBox.height,
      overflow: label.scrollWidth - label.clientWidth,
      stripHits,
      rowCount: rows.length,
      rowHits,
    }
  })
  assert.equal(metrics.stripeAboveScroll, true, `sub-agents strip must stand directly above .agent-work-scroll: ${JSON.stringify(metrics)}`)
  assert.equal(metrics.stackOverflow, "visible", JSON.stringify(metrics))
  assert.equal(metrics.scrollOverflow, "auto", `multi-row work items must scroll inside .agent-work-scroll: ${JSON.stringify(metrics)}`)
  assert.equal(metrics.stripeH, 24, JSON.stringify(metrics))
  assert.equal(metrics.overflow, 0, JSON.stringify(metrics))
  assert.deepEqual(metrics.stripHits, [true, true], `full 44px band (top-19 to bottom-1) must hit strip buttons and never scroll rows: ${JSON.stringify(metrics)}`)
  assert.equal(metrics.rowCount, 2, `both process row and queued prompt row render below strip: ${JSON.stringify(metrics)}`)
  assert.equal(metrics.rowHits.every(Boolean), true, `work rows below strip stay clickable: ${JSON.stringify(metrics)}`)
})

test("3405 / 3286 narrow and wide Room panels render the exact same agent row parts with no Waiting for line", async t => {
  const seed = ({ kernel }: { readonly kernel: Parameters<NonNullable<NonNullable<Parameters<typeof mount>[1]>["beforeStart"]>>[0]["kernel"] }) => {
    kernel.unread = false
    kernel.waiting = true
    kernel.waitingOn = { kind: "timer", detail: "timer check CI build", since_ms: Date.now() - 20_000 }
    kernel.place = { branch: "main" }
    kernel.moreAgents = ["builder"]
  }
  const structureOf = (panel: Element) => [...panel.querySelectorAll(".room-agent-item")].map(item => {
    const walk = (el: Element): unknown => ({
      tag: el.tagName,
      cls: [...el.classList].sort(),
      attrs: ["data-room-agent", "data-status", "data-action"].map(k => [k, el.getAttribute(k)]).filter(([, v]) => v !== null),
      text: el.children.length === 0 ? el.textContent?.trim() ?? "" : undefined,
      kids: [...el.children].map(walk),
    })
    return walk(item)
  })
  const wide = await mount(t, { compact: false, beforeStart: seed })
  await act(async () => wide.kernel.setStatus({ state: "ready", protocol: 1041 }))
  await wide.openRoom()
  const narrow = await mount(t, { compact: true, beforeStart: seed })
  await act(async () => narrow.kernel.setStatus({ state: "ready", protocol: 1041 }))
  await narrow.openRoom()
  await narrow.click("[data-phone-window-menu]")
  const widePanel = wide.doc.querySelector(".room-panel")!
  const narrowPanel = narrow.doc.querySelector(".room-panel")!
  assert.deepEqual(structureOf(narrowPanel), structureOf(widePanel), "narrow and wide Room panels must render the exact same agent row structure")
  for (const [label, panel] of [["wide", widePanel], ["narrow", narrowPanel]] as const) {
    assert.equal(panel.querySelector("[data-agent-wait], .agents-wait-line"), null, `${label} panel must not render Waiting for line (3286)`)
    assert.doesNotMatch(panel.textContent ?? "", /Waiting for|check CI build/, `${label} panel must not show wait text`)
  }
})

test("3405 press-and-hold menu on a narrow screen opens as a phone bottom sheet and never stands at the top corner", async t => {
  const executablePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const { phoneWorkSheetStyles } = await import("./phone-work-sheet-styles.js")
  const shell = await mount(t, { compact: true, beforeStart: ({ kernel }) => {
    kernel.unread = false
    kernel.place = { branch: "main", repository: "ready" }
    kernel.moreAgents = ["builder", "deployer"]
  } })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  await shell.click("[data-phone-window-menu]")
  const targetRow = await appears(() => shell.doc.querySelector<HTMLElement>('[data-room-agent="deployer"]'), "Room panel shows lower agent row")
  await act(async () => {
    const down = new shell.doc.defaultView!.Event("pointerdown", { bubbles: true, cancelable: true })
    Object.assign(down, { pointerType: "touch", pointerId: 12, clientX: 120, clientY: 520 })
    targetRow.dispatchEvent(down)
  })
  await new Promise(resolve => setTimeout(resolve, 480))
  await act(async () => {
    const up = new shell.doc.defaultView!.Event("pointerup", { bubbles: true, cancelable: true })
    Object.assign(up, { pointerType: "touch", pointerId: 12, clientX: 120, clientY: 520 })
    targetRow.dispatchEvent(up)
    targetRow.click()
  })
  const menuEl = await appears(() => shell.doc.querySelector<HTMLElement>(".room-agent-menu"), "Press-and-hold opens RoomAgentMenu")
  assert.equal(menuEl.hasAttribute("data-phone-sheet"), true, "RoomAgentMenu on narrow screens must be marked as a phone sheet")

  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true, reducedMotion: "reduce" })
  const styles = [...shell.doc.head.querySelectorAll("style")].map(node => node.outerHTML).join("")
  await page.setContent(`<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width,initial-scale=1"><style>${terminalOsStyles}${phoneShellStyles}${phoneWorkSheetStyles}</style>${styles}</head>${shell.doc.body.outerHTML}</html>`)
  const box = await page.locator(".room-agent-menu").boundingBox()
  assert.ok(box, "RoomAgentMenu renders visibly on 390x844")
  assert.ok(box.y > 400, `phone agent row menu must open as a bottom sheet, never in the top corner: got y=${box.y}`)
  assert.ok(box.y + box.height >= 830, `phone agent row menu must sit at the bottom edge of the 844px screen: got bottom=${box.y + box.height}`)
})

test("RoomWork puts tabIndex=0 on .agent-work-scroll rather than non-scrolling .agent-work-stack", async t => {
  const shell = await mount(t, { compact: true, beforeStart: ({ kernel }) => {
    kernel.unread = false
    kernel.queuedPrompts = [{ id: "q1", prompt: "Queued prompt 1" }]
    kernel.descendants.set("agent-1", [{ id: "w1", state: "running" }])
  } })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  const scroll = await appears(() => shell.doc.querySelector<HTMLElement>("[data-agent-work-scroll]"), "work scroll container rendered")
  const stack = shell.doc.querySelector<HTMLElement>("[data-agent-work-stack]")!
  assert.equal(stack.getAttribute("tabindex"), null, "non-scrolling .agent-work-stack must not own tabIndex")
  assert.equal(scroll.getAttribute("tabindex"), "0", ".agent-work-scroll must own keyboard scroll focus")
})

test("PanelBackdrop does not push browser history when a narrow desktop Room window opens its overlay panel", async t => {
  const shell = await mount(t, { compact: false })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  const roomShell = shell.doc.querySelector<HTMLElement>(".room-shell")!
  // Simulate a narrow desktop Room window (<= 640px) while compact === false
  Object.defineProperty(roomShell, "getBoundingClientRect", { configurable: true, value: () => ({ width: 520, height: 600, top: 0, left: 0, right: 520, bottom: 600, x: 0, y: 0, toJSON() {} }) })
  await act(async () => { shell.doc.defaultView!.dispatchEvent(new shell.doc.defaultView!.Event("resize")) })
  const beforeLen = shell.doc.defaultView!.history.length
  const reopen = shell.doc.querySelector<HTMLButtonElement>('[data-action="expand-room-panel"], [data-action="toggle-room-panel"]')
  if (reopen) await act(async () => { reopen.click() })
  assert.equal(shell.doc.defaultView!.history.length, beforeLen, "narrow desktop Room panel overlay must not mutate browser history")
})

test("phone RoomAgentMenu portals nested choosers to .shell and ignores phone-sheet scrim taps in outside-press dismissal", async t => {
  const { loadPhoneSheetControls } = await import("./phone-sheet.js")
  await loadPhoneSheetControls()
  const shell = await mount(t, { compact: true })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  await shell.click("[data-phone-window-menu]")
  const row = await appears(() => shell.doc.querySelector<HTMLElement>('[data-room-agent="agent-1"]'), "Room agent row rendered")
  await act(async () => {
    const down = new shell.doc.defaultView!.Event("pointerdown", { bubbles: true, cancelable: true })
    Object.assign(down, { pointerType: "touch", pointerId: 19, clientX: 120, clientY: 320 })
    row.dispatchEvent(down)
  })
  await new Promise(resolve => setTimeout(resolve, 480))
  await act(async () => {
    const up = new shell.doc.defaultView!.Event("pointerup", { bubbles: true, cancelable: true })
    Object.assign(up, { pointerType: "touch", pointerId: 19, clientX: 120, clientY: 320 })
    row.dispatchEvent(up)
    row.click()
  })
  const configBtn = await appears(() => shell.doc.querySelector<HTMLButtonElement>('.room-agent-menu [data-action="agent-configuration"]'), "Configuration menuitem rendered")
  // Touch pointerenter on Configuration must NOT pre-open ConfigurationMenu (which would let the tap's click fall through onto Provider)
  await act(async () => {
    const enter = new shell.doc.defaultView!.Event("pointerover", { bubbles: true })
    Object.assign(enter, { pointerType: "touch" })
    configBtn.dispatchEvent(enter)
  })
  assert.equal(shell.doc.querySelector(".room-agent-configuration"), null, "touch pointerenter must not pre-open ConfigurationMenu")
  await act(async () => { configBtn.click() })
  const configMenu = await appears(() => shell.doc.querySelector<HTMLElement>(".room-agent-configuration"), "ConfigurationMenu phone sheet opened")
  assert.equal(configMenu.hasAttribute("data-phone-sheet"), true, "ConfigurationMenu is a phone sheet")
  assert.equal(shell.doc.querySelector(".agent-option-submenu"), null, "opening Configuration must not auto-open Provider chooser")

  // Open a nested setting chooser inside ConfigurationMenu and verify it portals to .shell, not inside the PhoneSheet parent
  const settingRow = configMenu.querySelector<HTMLButtonElement>(".agent-option-row")
  assert.ok(settingRow, "ConfigurationMenu renders setting rows")
  // Chrome compatibility-mouse pointerenter (pointerType === "mouse") on a newly mounted phone-sheet row must NOT auto-open Provider chooser
  await act(async () => {
    const synthHover = new shell.doc.defaultView!.Event("pointerover", { bubbles: true })
    Object.assign(synthHover, { pointerType: "mouse" })
    settingRow.dispatchEvent(synthHover)
  })
  assert.equal(settingRow.getAttribute("aria-expanded"), "false", "synthetic mouse pointerenter on phone-sheet Configuration row must keep aria-expanded false synchronously")
  assert.equal(shell.doc.querySelector(".agent-option-submenu"), null, "synthetic mouse pointerenter on phone-sheet Configuration row must not auto-open Provider chooser")
  await act(async () => { settingRow.click() })
  const submenu = await appears(() => shell.doc.querySelector<HTMLElement>(".agent-option-submenu"), "nested OptionChooser opens")
  assert.equal(submenu.parentElement, shell.doc.querySelector(".shell"), "nested phone chooser must portal to .shell so PhoneSheet contain/transform never clips it")
  assert.equal(configMenu.contains(submenu), false, "nested phone chooser must not be trapped inside .room-agent-configuration")
  const choice = submenu.querySelector<HTMLButtonElement>(".agent-option-choice:not(:disabled)")
  assert.ok(choice, "nested OptionChooser renders selectable choices")
  await act(async () => { choice.click() })
  assert.ok(shell.doc.querySelector(".room-agent-configuration"), "selecting a choice keeps parent ConfigurationMenu open")

  // Tapping ConfigurationMenu's scrim must step back to RoomAgentMenu, not tear down the whole menu stack
  const scrims = [...shell.doc.querySelectorAll<HTMLElement>("[data-phone-menu-scrim]")]
  assert.ok(scrims.length >= 1, "phone sheet scrim mounted")
  const topScrim = scrims.at(-1)!
  await act(async () => { topScrim.click() })
  assert.equal(shell.doc.querySelector(".room-agent-configuration"), null, "top scrim closes ConfigurationMenu")
  assert.ok(shell.doc.querySelector(".room-agent-menu"), "scrim tap keeps parent RoomAgentMenu open instead of tearing down whole stack")
})

test("Unhiding the last hidden agent closes RoomHidden menu so tapping beside the narrow Room panel closes it in one tap", async t => {
  const { loadPhoneSheetControls } = await import("./phone-sheet.js")
  await loadPhoneSheetControls()
  const shell = await mount(t, { compact: true })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  await shell.click("[data-phone-window-menu]")
  const row = await appears(() => shell.doc.querySelector<HTMLElement>('[data-room-agent="agent-1"]'), "Room agent row rendered")
  await act(async () => {
    const down = new shell.doc.defaultView!.Event("pointerdown", { bubbles: true, cancelable: true })
    Object.assign(down, { pointerType: "touch", pointerId: 23, clientX: 120, clientY: 320 })
    row.dispatchEvent(down)
  })
  await new Promise(resolve => setTimeout(resolve, 480))
  await act(async () => {
    const up = new shell.doc.defaultView!.Event("pointerup", { bubbles: true, cancelable: true })
    Object.assign(up, { pointerType: "touch", pointerId: 23, clientX: 120, clientY: 320 })
    row.dispatchEvent(up)
    row.click()
  })
  const hideBtn = await appears(() => shell.doc.querySelector<HTMLButtonElement>('.room-agent-menu [data-action="hide-agent"]'), "Hide menuitem rendered")
  await act(async () => { hideBtn.click() })
  const hiddenBtn = await appears(() => shell.doc.querySelector<HTMLButtonElement>('[data-action="view-hidden"]'), "Hidden button rendered")
  await act(async () => { hiddenBtn.click() })
  const hiddenMenu = await appears(() => shell.doc.querySelector<HTMLElement>(".room-hidden-menu"), "RoomHidden menu opened")
  const unhideBtn = await appears(() => hiddenMenu.querySelector<HTMLButtonElement>('[data-action="unhide-agent"]'), "Unhide button rendered")
  await act(async () => { unhideBtn.click() })
  assert.equal(shell.doc.querySelector(".room-hidden-menu"), null, "unhiding the last hidden agent must close RoomHidden menu instead of leaving an empty popover that swallows the next tap")
  const backdrop = shell.doc.querySelector<HTMLElement>(".room-panel-backdrop")
  assert.ok(backdrop, "Room panel backdrop present")
  await act(async () => { backdrop.click() })
  assert.equal(shell.doc.querySelector<HTMLElement>(".room-shell > .room-panel")?.hidden, true, "tapping beside the Room panel after unhiding must close the panel in one tap")
})
