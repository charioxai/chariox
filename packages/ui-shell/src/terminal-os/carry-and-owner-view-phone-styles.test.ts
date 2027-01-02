// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { stylesheet } from "../styles.js"
import { carryStyles } from "./carry-styles.js"
import { materialStyles } from "./material-styles.js"
import { phonePromptStyles } from "./phone-prompt-styles.js"
import { phoneServiceStyles } from "./phone-service-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneProgramStyles } from "./programs/phone/phone-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromePath = [process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path))

const phoneCss = [
  stylesheet,
  prototypeStyles,
  terminalOsStyles,
  materialStyles,
  carryStyles,
  phoneProgramStyles,
  phoneShellStyles,
  phonePromptStyles,
  phoneServiceStyles,
].join("\n")

test("phone OwnerViewIndicator follows 120px Prompt bar, keyboard inset, and clears Room/Phone bottom controls in real Chromium at 390x844", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
    <style>${phoneCss} body { margin: 0; } .terminal-os .shell > .prompt-bar { transition: none !important; }</style>
    <div class="terminal-os" data-compact="true">
      <div class="shell" data-phone-window="true" style="position:relative;width:390px;height:844px;--phone-dock-height:64px;">
        <div class="desktop" style="--phone-prompt-height:120px;">
          <div class="window-layer">
            <div class="phone-window" style="position:fixed;inset:0;">
              <div class="phone-body"></div>
              <nav class="phone-bottom-dock" data-test-phone-dock>
                <div class="phone-bottom-pill"><button type="button" class="phone-pill-tab">Calls</button></div>
                <button type="button" class="phone-bottom-search" data-test-search>S</button>
              </nav>
            </div>
          </div>
        </div>
        <aside class="owner-view-indicator" data-test-indicator aria-label="Owner view">
          <div>
            <span role="status">Helper is watching</span>
            <button type="button" class="button-secondary button-compact" data-test-end-view>End view</button>
          </div>
        </aside>
        <div class="prompt-bar" data-test-prompt style="height:120px;box-sizing:border-box;background:var(--panel);"></div>
      </div>
    </div>`)

  // Run the real followPromptBar wiring logic inside the page (matching OwnerViewIndicator's effect).
  await page.evaluate(() => {
    const shell = document.querySelector<HTMLElement>(".shell")!
    const bar = shell.querySelector<HTMLElement>(":scope > .prompt-bar")!
    const panel = shell.querySelector<HTMLElement>("[data-test-indicator]")!
    const set = (name: string, value: string) => {
      if (value) panel.style.setProperty(name, value)
      else panel.style.removeProperty(name)
    }
    const sync = () => {
      const typing = bar.dataset.phoneTyping !== "true" ? undefined : bar.dataset.inappKeyboard === "true" ? "inapp" : "native"
      if (typing) panel.dataset.promptTyping = typing
      else delete panel.dataset.promptTyping
      set("--phone-keyboard-inset", bar.style.getPropertyValue("--phone-keyboard-inset"))
      const h = Math.round(bar.getBoundingClientRect().height)
      if (h) set("--phone-prompt-height", h + "px")
    }
    sync()
    new MutationObserver(sync).observe(bar, { attributes: true, attributeFilter: ["data-phone-typing", "data-inapp-keyboard", "style"] })
  })

  // Case 1: Window at rest with 120 px tall Prompt bar (attachments / multi-line) + Phone bottom dock / Search button.
  const restWindow = await page.evaluate(() => {
    const ind = document.querySelector("[data-test-indicator]")!.getBoundingClientRect()
    const btn = document.querySelector("[data-test-end-view]")!.getBoundingClientRect()
    const prompt = document.querySelector("[data-test-prompt]")!.getBoundingClientRect()
    const search = document.querySelector("[data-test-search]")!.getBoundingClientRect()
    return { ind, btn, prompt, search }
  })
  assert.ok(restWindow.btn.height >= 44, `End view button height >= 44px (got ${restWindow.btn.height})`)
  assert.ok(restWindow.ind.bottom <= restWindow.prompt.top, `At rest in window, indicator bottom (${restWindow.ind.bottom}) must stay above 120px prompt top (${restWindow.prompt.top})`)
  assert.ok(restWindow.ind.bottom <= restWindow.prompt.top - 48, `At rest in window, indicator bottom (${restWindow.ind.bottom}) must also clear the 44px Room pane-arrows strip above the prompt (${restWindow.prompt.top - 48})`)
  assert.ok(restWindow.ind.bottom <= restWindow.search.top, `At rest in window, indicator bottom (${restWindow.ind.bottom}) must stay above Phone search button (${restWindow.search.top})`)
  assert.ok(restWindow.ind.top >= 0, `Indicator stays inside viewport top (${restWindow.ind.top})`)

  // Case 2: Typing with 260 px native keyboard inset + 120 px Prompt bar.
  await page.evaluate(() => {
    const bar = document.querySelector<HTMLElement>("[data-test-prompt]")!
    bar.dataset.phoneTyping = "true"
    bar.style.setProperty("--phone-keyboard-inset", "260px")
  })
  await page.waitForTimeout(20)
  const typingNative = await page.evaluate(() => {
    const ind = document.querySelector("[data-test-indicator]")!.getBoundingClientRect()
    const prompt = document.querySelector("[data-test-prompt]")!.getBoundingClientRect()
    return { ind, prompt }
  })
  assert.ok(typingNative.ind.bottom <= typingNative.prompt.top, `With 260px keyboard + 120px prompt, indicator bottom (${typingNative.ind.bottom}) must stay above prompt top (${typingNative.prompt.top})`)
  assert.ok(typingNative.ind.top >= 0, `With 260px keyboard, indicator stays inside viewport (${typingNative.ind.top})`)

  // Case 2b: Typing with in-app keyboard (284 px) + 120 px Prompt bar.
  await page.evaluate(() => {
    const bar = document.querySelector<HTMLElement>("[data-test-prompt]")!
    bar.dataset.inappKeyboard = "true"
  })
  await page.waitForTimeout(20)
  const typingInapp = await page.evaluate(() => {
    const ind = document.querySelector("[data-test-indicator]")!.getBoundingClientRect()
    const prompt = document.querySelector("[data-test-prompt]")!.getBoundingClientRect()
    return { ind, prompt }
  })
  assert.ok(typingInapp.ind.bottom <= typingInapp.prompt.top, `With in-app keyboard + 120px prompt, indicator bottom (${typingInapp.ind.bottom}) must stay above prompt top (${typingInapp.prompt.top})`)
  assert.ok(typingInapp.ind.top >= 0, `With in-app keyboard, indicator stays inside viewport (${typingInapp.ind.top})`)

  // Case 3: Desk at rest with 120 px Prompt bar above 64 px Dock.
  await page.evaluate(() => {
    const shell = document.querySelector<HTMLElement>(".shell")!
    const bar = document.querySelector<HTMLElement>("[data-test-prompt]")!
    delete shell.dataset.phoneWindow
    delete bar.dataset.phoneTyping
    delete bar.dataset.inappKeyboard
    bar.style.removeProperty("--phone-keyboard-inset")
  })
  await page.waitForTimeout(20)
  const restDesk = await page.evaluate(() => {
    const ind = document.querySelector("[data-test-indicator]")!.getBoundingClientRect()
    const prompt = document.querySelector("[data-test-prompt]")!.getBoundingClientRect()
    return { ind, prompt }
  })
  assert.ok(restDesk.ind.bottom <= restDesk.prompt.top, `On Desk with 120px prompt, indicator bottom (${restDesk.ind.bottom}) must stay above prompt top (${restDesk.prompt.top})`)

  await page.close()
})

test("carried panel header buttons and Software Update phone actions measure >= 44px in real Chromium at 390px", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
    <style>${phoneCss} body { margin: 0; } .terminal-os .shell > .prompt-bar { transition: none !important; }</style>
    <div class="terminal-os" data-compact="true">
      <div class="shell" style="width:390px;">
        <div class="carry-panel">
          <div class="carry-panel-head"><button type="button" data-test-carry-btn>Close</button></div>
        </div>
        <div class="settings-shell">
          <div class="software-update-actions"><button type="button" class="window-action" data-test-update-menu>...</button></div>
          <a class="software-update-link" href="#whats-new" data-test-update-link>What's new</a>
        </div>
      </div>
    </div>`)

  const rects = await page.evaluate(() => ({
    carry: document.querySelector("[data-test-carry-btn]")!.getBoundingClientRect(),
    menu: document.querySelector("[data-test-update-menu]")!.getBoundingClientRect(),
    link: document.querySelector("[data-test-update-link]")!.getBoundingClientRect(),
  }))
  assert.ok(rects.carry.width >= 44 && rects.carry.height >= 44, `carry header button >= 44x44 (got ${rects.carry.width}x${rects.carry.height})`)
  assert.ok(rects.menu.width >= 44 && rects.menu.height >= 44, `Software Update menu button >= 44x44 (got ${rects.menu.width}x${rects.menu.height})`)
  assert.ok(rects.link.height >= 44, `Software Update What's new link height >= 44 (got ${rects.link.height})`)
  await page.close()
})

test("phone bottom messages (.ds-toast-region, .toast, .undo-toast) sit above OwnerViewIndicator in all four phone places with >=44px pressable buttons, 0px shift without notice, and 1440 untouched", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const renderHtml = (opts: {
    readonly width: number
    readonly height: number
    readonly withNotice: boolean
    readonly phoneWindow: boolean
    readonly typing?: "native" | "inapp"
    readonly keyboardInsetPx?: number
    readonly toastKind: "ds-toast-region" | "toast" | "undo-toast"
  }) => {
    const promptH = 54
    const dockH = 64
    const bottomOffset = opts.typing === "inapp"
      ? 284 + 6 + promptH
      : opts.typing === "native"
        ? (opts.keyboardInsetPx ?? 260) + 6 + promptH
        : opts.phoneWindow
          ? 6 + promptH
          : dockH + 6 + promptH
    const indicatorHtml = opts.withNotice
      ? `<aside class="owner-view-indicator" data-test-indicator${opts.typing ? ` data-prompt-typing="${opts.typing}"` : ""} style="--phone-prompt-height:${promptH}px;${opts.keyboardInsetPx ? `--phone-keyboard-inset:${opts.keyboardInsetPx}px;` : ""}" aria-label="Owner view"><div><span role="status">watcher2708 is watching</span><button type="button" class="button-secondary button-compact" data-ui-action="owner_view.end">End view</button></div></aside>`
      : ""
    const toastHtml = opts.toastKind === "ds-toast-region"
      ? `<div class="ds-toast-region" data-test-toast style="bottom: calc(${bottomOffset}px + var(--density-gap));"><div class="ds-toast" role="status" data-undo-delete="agent-1"><span class="ds-toast-message">toast2708 deleted</span><button type="button" class="window-tab-action" data-action="undo-delete">Undo</button></div></div>`
      : opts.toastKind === "toast"
        ? `<div class="toast" data-test-toast style="top: 660px; left: 20px; right: auto;" role="status" data-undo-room-delete="room-1"><span>Room deleted</span><button type="button" class="window-tab-action" data-action="undo-room-delete">Undo</button></div>`
        : `<div class="undo-toast" data-test-toast role="status"><span>Item deleted</span><button type="button" class="window-tab-action" data-action="undo-delete">Undo</button></div>`
    return `<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
      <style>${phoneCss} body { margin: 0; } .ds-toast { animation: none !important; }</style>
      <div class="terminal-os" data-compact="${opts.width <= 700 ? "true" : "false"}">
        <div class="shell"${opts.phoneWindow ? ' data-phone-window="true"' : ""} style="position:relative;width:${opts.width}px;height:${opts.height}px;--phone-dock-height:${dockH}px;">
          ${indicatorHtml}
          ${toastHtml}
        </div>
      </div>`
  }

  // 1. All 4 phone places x all 3 bottom message kinds at 390x844
  const places: readonly { readonly name: string; readonly phoneWindow: boolean; readonly typing?: "native" | "inapp"; readonly keyboardInsetPx?: number }[] = [
    { name: "dock", phoneWindow: false },
    { name: "open-window", phoneWindow: true },
    { name: "native-keyboard", phoneWindow: true, typing: "native", keyboardInsetPx: 260 },
    { name: "inapp-keyboard", phoneWindow: true, typing: "inapp" },
  ]
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
  for (const place of places) {
    for (const toastKind of ["ds-toast-region", "toast", "undo-toast"] as const) {
      await page.setContent(renderHtml({ width: 390, height: 844, withNotice: true, toastKind, ...place }))
      const m = await page.evaluate(() => {
        const ind = document.querySelector<HTMLElement>("[data-test-indicator]")!
        const toast = document.querySelector<HTMLElement>("[data-test-toast]")!
        const endBtn = ind.querySelector<HTMLButtonElement>("button")!
        const undoBtn = toast.querySelector<HTMLButtonElement>("button")!
        const indR = ind.getBoundingClientRect()
        const toastR = toast.getBoundingClientRect()
        const endR = endBtn.getBoundingClientRect()
        const undoR = undoBtn.getBoundingClientRect()
        const undoHit = document.elementFromPoint(undoR.left + undoR.width / 2, undoR.top + undoR.height / 2)
        const endHit = document.elementFromPoint(endR.left + endR.width / 2, endR.top + endR.height / 2)
        return {
          indR: { top: indR.top, bottom: indR.bottom, left: indR.left, right: indR.right },
          toastR: { top: toastR.top, bottom: toastR.bottom, left: toastR.left, right: toastR.right },
          endH: endR.height,
          undoH: undoR.height,
          undoPressable: Boolean(undoHit && (undoHit === undoBtn || undoBtn.contains(undoHit))),
          endPressable: Boolean(endHit && (endHit === endBtn || endBtn.contains(endHit))),
        }
      })
      const tag = `${place.name}/${toastKind}`
      assert.ok(m.toastR.bottom <= m.indR.top - 1, `${tag}: toast bottom (${m.toastR.bottom}) must stand above notice top (${m.indR.top})`)
      assert.ok(m.toastR.top >= 0, `${tag}: toast stays on screen at top (${m.toastR.top})`)
      assert.ok(m.indR.top >= 0 && m.indR.bottom <= 844, `${tag}: notice stays on screen (${m.indR.top}..${m.indR.bottom})`)
      assert.ok(m.endH >= 44, `${tag}: End view button >= 44px (got ${m.endH})`)
      assert.ok(m.undoH >= 44, `${tag}: Undo button >= 44px (got ${m.undoH})`)
      assert.equal(m.undoPressable, true, `${tag}: Undo button is directly hit-testable (not covered by notice)`)
      assert.equal(m.endPressable, true, `${tag}: End view button is directly hit-testable`)
    }
  }

  // 1b. Nested window-mounted .ds-toast-region (e.g. RemovedKernels inside .desktop) also sits cleanly above OwnerViewIndicator
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
    <style>${phoneCss} body { margin: 0; } .ds-toast { animation: none !important; }</style>
    <div class="terminal-os" data-compact="true">
      <div class="shell" data-phone-window="true" style="position:relative;width:390px;height:844px;--phone-dock-height:64px;">
        <aside class="owner-view-indicator" data-test-indicator style="--phone-prompt-height:54px;" aria-label="Owner view"><div><span role="status">watcher2708 is watching</span><button type="button" class="button-secondary button-compact" data-ui-action="owner_view.end">End view</button></div></aside>
        <div class="desktop"><div class="window-layer"><div class="ds-toast-region" data-test-toast style="bottom: calc(60px + var(--density-gap));"><div class="ds-toast" role="status"><span class="ds-toast-message">Machine removed</span><button type="button" class="window-tab-action" data-action="undo-remove-kernel">Undo</button></div></div></div></div>
      </div>
    </div>`)
  const nested = await page.evaluate(() => {
    const indR = document.querySelector<HTMLElement>("[data-test-indicator]")!.getBoundingClientRect()
    const toastR = document.querySelector<HTMLElement>("[data-test-toast]")!.getBoundingClientRect()
    const undoR = document.querySelector<HTMLButtonElement>("[data-action='undo-remove-kernel']")!.getBoundingClientRect()
    return { indTop: indR.top, toastBottom: toastR.bottom, toastTop: toastR.top, undoH: undoR.height }
  })
  assert.ok(nested.toastBottom <= nested.indTop - 2, `nested window toast sits above OwnerViewIndicator (${nested.toastBottom} vs ${nested.indTop})`)
  assert.ok(nested.toastTop >= 0 && nested.undoH >= 44, `nested window toast stays on screen with >=44px Undo (top=${nested.toastTop}, h=${nested.undoH})`)

  // 2. Without the notice at 390px: ds-toast-region stays at exact inline bottom (0px shift)
  await page.setContent(renderHtml({ width: 390, height: 844, withNotice: false, phoneWindow: false, toastKind: "ds-toast-region" }))
  const noNotice = await page.evaluate(() => {
    const toast = document.querySelector<HTMLElement>("[data-test-toast]")!
    return { marginBottom: getComputedStyle(toast).marginBottom, bottom: toast.getBoundingClientRect().bottom }
  })
  assert.equal(noNotice.marginBottom, "0px", "without OwnerViewIndicator, ds-toast-region gets 0px margin-bottom shift")

  // 3. At 1440x900 desktop: notice stays at top-right, ds-toast-region stays at bottom-right, zero overlap
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.setContent(renderHtml({ width: 1440, height: 900, withNotice: true, phoneWindow: false, toastKind: "ds-toast-region" }))
  const wide = await page.evaluate(() => {
    const indR = document.querySelector<HTMLElement>("[data-test-indicator]")!.getBoundingClientRect()
    const toast = document.querySelector<HTMLElement>("[data-test-toast]")!
    const toastR = toast.getBoundingClientRect()
    return { indTop: indR.top, indBottom: indR.bottom, toastTop: toastR.top, toastMarginBottom: getComputedStyle(toast).marginBottom }
  })
  assert.ok(wide.indTop < 100, `at 1440, OwnerViewIndicator stays at top (got top=${wide.indTop})`)
  assert.ok(wide.indBottom < wide.toastTop, `at 1440, notice (${wide.indBottom}) and toast (${wide.toastTop}) do not overlap`)
  assert.equal(wide.toastMarginBottom, "0px", "at 1440, phone rule does not add margin-bottom to toast")
  await page.close()
})

test("row 3336: OwnerViewIndicator covers no window text, Calendar bottom bar, or open menu sheet at 390x844 and no desktop window at 1440x900", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })

  // 1. Phone 390x844 open window (Calendar / Room): OwnerViewIndicator sits in its own non-overlapping row above Prompt bar;
  //    bottom window controls (Today/Calendars/Inbox + Agent) and transcript text stay completely uncovered; End view >= 44px and pressable.
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
    <style>${phoneCss} body { margin: 0; } .terminal-os, .terminal-os .shell { width: 390px; height: 844px; display: grid; }</style>
    <div class="terminal-os" data-compact="true">
      <div class="shell variant-a" data-phone-window="true" data-owner-view="true" style="--owner-view-height:54px;">
        <aside class="owner-view-indicator" data-test-indicator style="--phone-prompt-height:54px;" aria-label="Owner view">
          <div>
            <span role="status">Scout is watching</span>
            <button type="button" class="button-secondary button-compact" data-test-end-view data-ui-action="owner_view.end">End view</button>
          </div>
        </aside>
        <div class="desktop">
          <div class="window-layer">
            <div class="window-frame" style="position:absolute;inset:0;display:flex;flex-direction:column;">
              <div style="flex:1 1 auto;display:flex;align-items:flex-end;padding:8px;"><span data-test-bottom-text>passwords: no values were present</span></div>
              <div data-test-calendar-bar style="display:flex;justify-content:space-between;height:44px;align-items:center;padding:0 12px;">
                <button type="button" data-test-today>Today</button>
                <button type="button" data-test-calendars>Calendars</button>
                <button type="button" data-test-inbox>Inbox</button>
              </div>
              <div data-test-agent-bar style="display:flex;justify-content:flex-end;gap:8px;height:48px;align-items:center;padding:0 12px;">
                <button type="button" data-test-agent-btn>Agent</button>
              </div>
            </div>
          </div>
        </div>
        <div class="prompt-bar" data-test-prompt style="height:54px;">Prompt</div>
      </div>
    </div>`)
  const win390 = await page.evaluate(() => {
    const ind = document.querySelector<HTMLElement>("[data-test-indicator]")!
    const end = document.querySelector<HTMLElement>("[data-test-end-view]")!
    const cal = document.querySelector<HTMLElement>("[data-test-calendar-bar]")!
    const agent = document.querySelector<HTMLElement>("[data-test-agent-bar]")!
    const inbox = document.querySelector<HTMLElement>("[data-test-inbox]")!
    const text = document.querySelector<HTMLElement>("[data-test-bottom-text]")!
    const prompt = document.querySelector<HTMLElement>("[data-test-prompt]")!
    const r = (el: HTMLElement) => {
      const b = el.getBoundingClientRect()
      return { top: b.top, bottom: b.bottom, left: b.left, right: b.right, height: b.height, width: b.width }
    }
    const hit = (el: HTMLElement) => {
      const b = el.getBoundingClientRect()
      const at = document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2)
      return at === el || el.contains(at)
    }
    return {
      ind: r(ind), end: r(end), cal: r(cal), agent: r(agent), text: r(text), prompt: r(prompt),
      endHit: hit(end), inboxHit: hit(inbox),
    }
  })
  assert.ok(win390.agent.bottom <= win390.ind.top, `open window bottom (${win390.agent.bottom}) must sit cleanly above OwnerViewIndicator (${win390.ind.top})`)
  assert.ok(win390.cal.bottom <= win390.ind.top, `Calendar bar (${win390.cal.bottom}) must sit above OwnerViewIndicator (${win390.ind.top})`)
  assert.ok(win390.text.bottom <= win390.ind.top, `conversation text (${win390.text.bottom}) must sit above OwnerViewIndicator (${win390.ind.top})`)
  assert.ok(win390.ind.bottom <= win390.prompt.top + 1, `OwnerViewIndicator (${win390.ind.bottom}) must sit above Prompt bar (${win390.prompt.top})`)
  assert.ok(win390.end.height >= 44, `End view button must be >= 44px (got ${win390.end.height})`)
  assert.equal(win390.endHit, true, "End view button must be directly hit-testable")
  assert.equal(win390.inboxHit, true, "Inbox button must be directly hit-testable")

  // 2. Phone 390x844 open bottom sheet menu (e.g. Room menu with Workflows): sheet sits ABOVE OwnerViewIndicator, never covered.
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
    <style>${phoneCss} body { margin: 0; } .terminal-os, .terminal-os .shell { width: 390px; height: 844px; display: grid; }</style>
    <div class="terminal-os" data-compact="true">
      <div class="shell variant-a" data-phone-window="true" data-owner-view="true" style="--owner-view-height:54px;">
        <aside class="owner-view-indicator" data-test-indicator style="--phone-prompt-height:54px;" aria-label="Owner view">
          <div>
            <span role="status">Scout is watching</span>
            <button type="button" class="button-secondary button-compact">End view</button>
          </div>
        </aside>
        <div class="desktop"></div>
        <div class="prompt-bar" style="height:54px;">Prompt</div>
        <div class="phone-room-menu" style="position:fixed;left:0;right:0;bottom:0;height:280px;z-index:var(--z-sheet);background:var(--panel);display:flex;flex-direction:column;justify-content:flex-end;padding:12px;">
          <button type="button" data-test-workflows style="height:44px;width:100%;">Workflows</button>
        </div>
      </div>
    </div>`)
  const menuHit = await page.evaluate(() => {
    const wf = document.querySelector<HTMLElement>("[data-test-workflows]")!
    const ind = document.querySelector<HTMLElement>("[data-test-indicator]")!
    const b = ind.getBoundingClientRect()
    const at = document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2)
    return {
      wfHit: (() => {
        const wb = wf.getBoundingClientRect()
        const wa = document.elementFromPoint(wb.left + wb.width / 2, wb.top + wb.height / 2)
        return wa === wf || wf.contains(wa)
      })(),
      indCoveredBySheet: !(at === ind || ind.contains(at)),
    }
  })
  assert.equal(menuHit.wfHit, true, "Workflows menu item in open sheet must stay pressable")
  assert.equal(menuHit.indCoveredBySheet, true, "open sheet (--z-sheet) must sit above OwnerViewIndicator")

  // 3. Desktop 1440x900: OwnerViewIndicator sits inside .system-bar-notice-slot so windows never jump or get covered.
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
    <style>${phoneCss} body { margin: 0; } .terminal-os, .terminal-os .shell { width: 1440px; height: 900px; display: grid; }</style>
    <div class="terminal-os" data-compact="false">
      <div class="shell variant-a">
        <header class="system-bar" style="height:var(--top-h);display:flex;align-items:center;">
          <div class="system-window-area"><div class="system-window-strip"><span>Calendar</span></div></div>
          <div class="system-bar-notice-slot" data-test-slot></div>
          <div class="system-accounts"><span>07:25</span></div>
        </header>
        <div class="desktop">
          <div class="window-layer">
            <div class="window-frame" data-test-window style="position:absolute;inset:0;">
              <button type="button" data-test-win-close style="position:absolute;top:4px;right:8px;width:28px;height:28px;">×</button>
            </div>
          </div>
        </div>
        <div class="prompt-bar" style="height:64px;"></div>
      </div>
    </div>`)
  const beforeTop = await page.evaluate(() => document.querySelector<HTMLElement>("[data-test-window]")!.getBoundingClientRect().top)
  const desk1440 = await page.evaluate(() => {
    const bar = document.querySelector<HTMLElement>(".system-bar")!
    const slot = document.querySelector<HTMLElement>("[data-test-slot]")!
    bar.dataset.ownerView = "true"
    slot.innerHTML = `<aside class="owner-view-indicator" data-test-indicator aria-label="Owner view"><div><span role="status">Scout is watching</span><button type="button" class="button-secondary button-compact" data-test-end-view>End view</button></div></aside>`
    const barR = bar.getBoundingClientRect()
    const ind = document.querySelector<HTMLElement>("[data-test-indicator]")!
    const endBtn = document.querySelector<HTMLElement>("[data-test-end-view]")!
    const winR = document.querySelector<HTMLElement>("[data-test-window]")!.getBoundingClientRect()
    const closeBtn = document.querySelector<HTMLElement>("[data-test-win-close]")!
    const indR = ind.getBoundingClientRect()
    const closeR = closeBtn.getBoundingClientRect()
    const endR = endBtn.getBoundingClientRect()
    const atClose = document.elementFromPoint(closeR.left + closeR.width / 2, closeR.top + closeR.height / 2)
    const atEnd = document.elementFromPoint(endR.left + endR.width / 2, endR.top + endR.height / 2)
    return {
      barTop: barR.top,
      barBottom: barR.bottom,
      indTop: indR.top,
      indBottom: indR.bottom,
      winTop: winR.top,
      closeTop: closeR.top,
      closeHit: atClose === closeBtn || closeBtn.contains(atClose),
      endHit: atEnd === endBtn || endBtn.contains(atEnd),
    }
  })
  assert.equal(desk1440.winTop, beforeTop, `at 1440, window top must NOT jump when watching starts (before=${beforeTop}, after=${desk1440.winTop})`)
  assert.ok(desk1440.indTop >= desk1440.barTop - 1 && desk1440.indBottom <= desk1440.barBottom + 1, `at 1440, OwnerViewIndicator (${desk1440.indTop}-${desk1440.indBottom}) must stay inside .system-bar (${desk1440.barTop}-${desk1440.barBottom})`)
  assert.ok(desk1440.closeTop >= desk1440.indBottom, `at 1440, top-right window button (${desk1440.closeTop}) must sit below OwnerViewIndicator (${desk1440.indBottom})`)
  assert.equal(desk1440.closeHit, true, "at 1440, top-right window close button must be directly hit-testable")
  assert.equal(desk1440.endHit, true, "at 1440, End view button in top bar must be directly hit-testable")

  // 4. Desktop 1440x900 (narrow slot) and Phone 390x844 with 2 and 3 watchers (including long names):
  //    one line only; long names truncate with ellipsis; End view button never shortens or clips.
  const deskMulti = await page.evaluate(() => {
    const bar = document.querySelector<HTMLElement>(".system-bar")!
    const slot = document.querySelector<HTMLElement>("[data-test-slot]")!
    slot.style.maxWidth = "260px"
    slot.innerHTML = `<aside class="owner-view-indicator" data-test-indicator aria-label="Owner view"><div><span role="status" aria-label="VeryLongScoutName, VeryLongWorkerName, and Helper are watching">VeryLongScoutName and 2 more are watching</span><button type="button" class="button-secondary button-compact" data-test-end-view aria-label="End view for VeryLongScoutName, VeryLongWorkerName, and Helper">End view</button></div></aside>`
    const barR = bar.getBoundingClientRect()
    const indR = document.querySelector<HTMLElement>("[data-test-indicator]")!.getBoundingClientRect()
    const span = document.querySelector<HTMLElement>("[data-test-indicator] [role='status']")!
    const btn = document.querySelector<HTMLElement>("[data-test-end-view]")!
    const btnR = btn.getBoundingClientRect()
    const atBtn = document.elementFromPoint(btnR.left + btnR.width / 2, btnR.top + btnR.height / 2)
    return {
      barTop: barR.top,
      barBottom: barR.bottom,
      indTop: indR.top,
      indBottom: indR.bottom,
      indRight: indR.right,
      spanOverflow: span.scrollWidth > span.clientWidth,
      btnClipped: btn.scrollWidth > btn.clientWidth + 1,
      btnRight: btnR.right,
      btnHit: atBtn === btn || btn.contains(atBtn),
    }
  })
  assert.ok(deskMulti.indTop >= deskMulti.barTop - 1 && deskMulti.indBottom <= deskMulti.barBottom + 1, `narrow desktop slot fits inside 34px bar (${deskMulti.indTop}-${deskMulti.indBottom} vs ${deskMulti.barTop}-${deskMulti.barBottom})`)
  assert.equal(deskMulti.spanOverflow, true, "long desktop watcher summary truncates the text instead of overflowing")
  assert.equal(deskMulti.btnClipped, false, "desktop End view button is never shortened")
  assert.ok(deskMulti.btnRight <= deskMulti.indRight + 1, "desktop End view button stays inside indicator")
  assert.equal(deskMulti.btnHit, true, "desktop End view button stays directly hit-testable")

  await page.setViewportSize({ width: 390, height: 844 })
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
    <style>${phoneCss} body { margin: 0; } .terminal-os, .terminal-os .shell { width: 390px; height: 844px; display: grid; }</style>
    <div class="terminal-os" data-compact="true">
      <div class="shell variant-a" data-phone-window="true" data-owner-view="true" style="--owner-view-height:54px;">
        <aside class="owner-view-indicator" data-test-indicator style="--phone-prompt-height:54px;" aria-label="Owner view">
          <div>
            <span role="status" aria-label="VeryLongResearchWatcherName and VeryLongReviewerWatcherName are watching">VeryLongResearchWatcherName and VeryLongReviewerWatcherName are watching</span>
            <button type="button" class="button-secondary button-compact" data-test-end-view aria-label="End view for VeryLongResearchWatcherName and VeryLongReviewerWatcherName">End view</button>
          </div>
        </aside>
        <div class="desktop"></div>
        <div class="prompt-bar" style="height:54px;">Prompt</div>
      </div>
    </div>`)
  const phoneMulti = await page.evaluate(() => {
    const ind = document.querySelector<HTMLElement>("[data-test-indicator]")!
    const span = ind.querySelector<HTMLElement>("[role='status']")!
    const btn = ind.querySelector<HTMLElement>("[data-test-end-view]")!
    const indR = ind.getBoundingClientRect()
    const btnR = btn.getBoundingClientRect()
    const atBtn = document.elementFromPoint(btnR.left + btnR.width / 2, btnR.top + btnR.height / 2)
    return {
      indLeft: indR.left,
      indRight: indR.right,
      indHeight: indR.height,
      spanOverflow: span.scrollWidth > span.clientWidth,
      btnClipped: btn.scrollWidth > btn.clientWidth + 1,
      btnHeight: btnR.height,
      btnRight: btnR.right,
      btnHit: atBtn === btn || btn.contains(atBtn),
    }
  })
  assert.ok(phoneMulti.indLeft >= 0 && phoneMulti.indRight <= 390, `at 390px, multi-watcher indicator stays inside viewport (${phoneMulti.indLeft}..${phoneMulti.indRight})`)
  assert.ok(phoneMulti.indHeight <= 64, `at 390px, multi-watcher indicator stays one line (got height ${phoneMulti.indHeight})`)
  assert.equal(phoneMulti.spanOverflow, true, "at 390px, long watcher names shorten with ellipsis")
  assert.equal(phoneMulti.btnClipped, false, "at 390px, End view button is never shortened")
  assert.ok(phoneMulti.btnHeight >= 44, `at 390px, End view button stays >= 44px (got ${phoneMulti.btnHeight})`)
  assert.ok(phoneMulti.btnRight <= phoneMulti.indRight + 1, "at 390px, End view button stays inside indicator")
  assert.equal(phoneMulti.btnHit, true, "at 390px, End view button is directly hit-testable")

  // 5. Phone 390x844 open window while watching: .window-body::after fade must NOT paint over the footer strip.
  await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
    <style>${phoneCss} body { margin: 0; } .terminal-os, .terminal-os .shell { width: 390px; height: 844px; display: grid; }</style>
    <div class="terminal-os" data-compact="true">
      <div class="shell variant-a" data-phone-window="true" data-owner-view="true">
        <aside class="owner-view-indicator" aria-label="Owner view"><div><span role="status">w1 is watching</span><button type="button" class="button-secondary button-compact">End view</button></div></aside>
        <div class="desktop">
          <div class="window-layer">
            <div class="window-frame" style="position:absolute;inset:0;display:flex;flex-direction:column;">
              <div class="window-body" data-test-body style="position:relative;flex:1;display:flex;flex-direction:column;justify-content:flex-end;">
                <div class="room-footer" data-test-footer style="height:40px;">cedar</div>
              </div>
            </div>
          </div>
        </div>
        <div class="prompt-bar" style="height:54px;">Prompt</div>
      </div>
    </div>`)
  const fadeWhileWatching = await page.evaluate(() => {
    const body = document.querySelector<HTMLElement>("[data-test-body]")!
    const cs = getComputedStyle(body, "::after")
    return { content: cs.content, display: cs.display, height: cs.height }
  })
  assert.ok(
    fadeWhileWatching.display === "none" || fadeWhileWatching.content === "none" || fadeWhileWatching.height === "0px",
    `while watching at 390px, .window-body::after fade must not cover the footer (got display=${fadeWhileWatching.display} content=${fadeWhileWatching.content} height=${fadeWhileWatching.height})`,
  )
  const fadeWithoutWatching = await page.evaluate(() => {
    const shell = document.querySelector<HTMLElement>(".shell")!
    delete shell.dataset.ownerView
    const body = document.querySelector<HTMLElement>("[data-test-body]")!
    const cs = getComputedStyle(body, "::after")
    return { display: cs.display, height: cs.height }
  })
  assert.notEqual(fadeWithoutWatching.display, "none", "when nobody is watching at 390px, .window-body::after fade stays active")
  await page.close()
})
