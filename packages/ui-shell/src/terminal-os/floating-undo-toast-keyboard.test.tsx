// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// FloatingUndoToast follows phone keyboard open/close (own in-app keyboard and native keyboard),
// in either order (toast first or keyboard first), with and without OwnerViewIndicator, with 1440 unchanged.
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { stylesheet } from "../styles.js"
import { FloatingUndoToast } from "./floating-undo-toast.js"
import { materialStyles } from "./material-styles.js"
import { phonePromptStyles } from "./phone-prompt-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromePath = [process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path))

function rect(top: number, height: number, width = 378): DOMRect {
  return {
    x: 6, y: top, top, left: 6, right: 6 + width, bottom: top + height, width, height,
    toJSON: () => ({}),
  } as DOMRect
}

function setupPhoneHost(t: test.TestContext, viewportHeight = 844, viewportWidth = 390) {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  const prevHeight = window.innerHeight
  const prevWidth = window.innerWidth
  Object.defineProperty(window, "innerHeight", { configurable: true, value: viewportHeight })
  Object.defineProperty(window, "innerWidth", { configurable: true, value: viewportWidth })

  const host = document.createElement("div")
  host.className = "terminal-os"
  const shell = document.createElement("div")
  shell.className = "shell"
  const bar = document.createElement("div")
  bar.className = "prompt-bar"
  let currentRect = rect(viewportHeight - 124, 54, viewportWidth - 12)
  bar.getBoundingClientRect = () => currentRect
  const mountNode = document.createElement("div")
  shell.append(bar, mountNode)
  host.append(shell)
  document.body.append(host)

  const root = createRoot(mountNode)
  let cleaned = false
  const cleanup = async () => {
    if (cleaned) return
    cleaned = true
    await act(async () => root.unmount())
    host.remove()
    Object.defineProperty(window, "innerHeight", { configurable: true, value: prevHeight })
    Object.defineProperty(window, "innerWidth", { configurable: true, value: prevWidth })
    delete (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  }
  t.after(cleanup)

  const renderToast = (onUndo: () => void = () => {}) => act(async () => {
    root.render(
      <FloatingUndoToast
        host={host}
        toastKey="k1/r1/a1"
        undoId="a1"
        message="toast2708 deleted"
        action="agent.undo_delete"
        buttonAction="undo-delete"
        onUndo={onUndo}
      />,
    )
  })
  const flushMutations = () => act(async () => { await Promise.resolve(); await Promise.resolve() })
  const regionBottom = () => shell.querySelector<HTMLElement>(".ds-toast-region")?.style.bottom ?? ""
  const setBarRect = (top: number, height = 54) => { currentRect = rect(top, height, viewportWidth - 12) }
  return { host, shell, bar, renderToast, flushMutations, regionBottom, setBarRect, cleanup }
}

test("FloatingUndoToast has no timer and no requestAnimationFrame loop", () => {
  const source = readFileSync(new URL("../../src/terminal-os/floating-undo-toast.tsx", import.meta.url), "utf8")
  assert.doesNotMatch(source, /\b(setTimeout|setInterval|requestAnimationFrame)\b/, "keyboard tracking is purely event-driven")
})

test("FloatingUndoToast follows own in-app keyboard and native keyboard in both orders (toast-first and keyboard-first) and on close", async t => {
  // 1. Toast FIRST, then own in-app keyboard opens, then closes
  {
    const env = setupPhoneHost(t)
    await env.renderToast()
    assert.equal(env.regionBottom(), "calc(124px + var(--density-gap))", "starts above resting Dock prompt bar")

    // Own in-app keyboard opens (prompt-bar rect hasn't finished sliding yet, matching real CSS transition t=0)
    await act(async () => {
      env.bar.dataset.phoneTyping = "true"
      env.bar.dataset.inappKeyboard = "true"
    })
    await env.flushMutations()
    assert.equal(
      env.regionBottom(),
      "calc(var(--px) * 284 + env(safe-area-inset-bottom) + var(--density-radius) + 54px + var(--density-gap))",
      "toast-first -> own keyboard open lifts toast immediately above 284px keyboard + prompt bar",
    )

    // Own in-app keyboard closes (mid-transition rect still high, then transitionend lands at resting rect)
    env.setBarRect(844 - 344, 54)
    await act(async () => {
      delete env.bar.dataset.phoneTyping
      delete env.bar.dataset.inappKeyboard
    })
    await env.flushMutations()
    env.setBarRect(844 - 124, 54)
    await act(async () => {
      const ev = new window.Event("transitionend")
      Object.defineProperty(ev, "propertyName", { value: "transform" })
      env.bar.dispatchEvent(ev)
    })
    assert.equal(env.regionBottom(), "calc(124px + var(--density-gap))", "own keyboard close returns toast to resting Dock position")
    await env.cleanup()
  }

  // 2. Own in-app keyboard FIRST, then toast mounts, then keyboard closes
  {
    const env = setupPhoneHost(t)
    env.setBarRect(844 - 344, 54)
    env.bar.dataset.phoneTyping = "true"
    env.bar.dataset.inappKeyboard = "true"
    await env.renderToast()
    assert.equal(
      env.regionBottom(),
      "calc(var(--px) * 284 + env(safe-area-inset-bottom) + var(--density-radius) + 54px + var(--density-gap))",
      "keyboard-first -> toast mounts already lifted above own keyboard + prompt bar",
    )

    env.setBarRect(844 - 124, 54)
    await act(async () => {
      delete env.bar.dataset.phoneTyping
      delete env.bar.dataset.inappKeyboard
    })
    await env.flushMutations()
    assert.equal(env.regionBottom(), "calc(124px + var(--density-gap))", "closing keyboard-first returns toast to resting position")
    await env.cleanup()
  }

  // 3. Toast FIRST, then native keyboard opens (--phone-keyboard-inset), then closes
  {
    const env = setupPhoneHost(t)
    await env.renderToast()
    assert.equal(env.regionBottom(), "calc(124px + var(--density-gap))")

    await act(async () => {
      env.bar.dataset.phoneTyping = "true"
      env.bar.style.setProperty("--phone-keyboard-inset", "260px")
    })
    await env.flushMutations()
    assert.equal(
      env.regionBottom(),
      "calc(max(env(safe-area-inset-bottom), 260px) + var(--density-radius) + 54px + var(--density-gap))",
      "toast-first -> native keyboard open lifts toast above inset + prompt bar",
    )

    await act(async () => {
      delete env.bar.dataset.phoneTyping
      env.bar.style.removeProperty("--phone-keyboard-inset")
    })
    await env.flushMutations()
    assert.equal(env.regionBottom(), "calc(124px + var(--density-gap))", "native keyboard close returns toast to resting position")
    await env.cleanup()
  }

  // 4. Native keyboard FIRST, then toast mounts, then closes
  {
    const env = setupPhoneHost(t)
    env.bar.dataset.phoneTyping = "true"
    env.bar.style.setProperty("--phone-keyboard-inset", "260px")
    await env.renderToast()
    assert.equal(
      env.regionBottom(),
      "calc(max(env(safe-area-inset-bottom), 260px) + var(--density-radius) + 54px + var(--density-gap))",
      "native-keyboard-first -> toast mounts already lifted above inset + prompt bar",
    )

    await act(async () => {
      delete env.bar.dataset.phoneTyping
      env.bar.style.removeProperty("--phone-keyboard-inset")
    })
    await env.flushMutations()
    assert.equal(env.regionBottom(), "calc(124px + var(--density-gap))")
    await env.cleanup()
  }

  // 5. Desktop 1440x900 remains unchanged (uses resting prompt bar bounding rect)
  {
    const env = setupPhoneHost(t, 900, 1440)
    env.setBarRect(900 - 82, 66)
    await env.renderToast()
    assert.equal(env.regionBottom(), "calc(82px + var(--density-gap))", "desktop 1440 unchanged")
    await env.cleanup()
  }
})

test("FloatingUndoToast keeps prompt focus on mousedown and holds its lifted position while pressed so Undo click lands", async t => {
  const env = setupPhoneHost(t)
  env.bar.dataset.phoneTyping = "true"
  env.bar.dataset.inappKeyboard = "true"
  let undoCalls = 0
  await env.renderToast(() => { undoCalls += 1 })
  const liftedBottom = "calc(var(--px) * 284 + env(safe-area-inset-bottom) + var(--density-radius) + 54px + var(--density-gap))"
  assert.equal(env.regionBottom(), liftedBottom)

  const undoBtn = env.shell.querySelector<HTMLButtonElement>("[data-action='undo-delete']")
  assert.ok(undoBtn, "expected Undo button")

  // 1. mousedown on Undo cancels focus transfer so the prompt bar does not blur and drop the toast before click.
  const downEv = new window.MouseEvent("mousedown", { bubbles: true, cancelable: true })
  await act(async () => { undoBtn.dispatchEvent(downEv) })
  assert.equal(downEv.defaultPrevented, true, "mousedown on Undo must preventDefault to avoid blurring .prompt-bar")

  // 2. Even if keyboard closes between pointerdown and mouseup (e.g. touch blur), toast holds its lifted position until release.
  const ptrDown = new window.MouseEvent("pointerdown", { bubbles: true, cancelable: true, clientX: 330, clientY: 420 })
  await act(async () => { undoBtn.dispatchEvent(ptrDown) })
  env.setBarRect(844 - 124, 54)
  await act(async () => {
    delete env.bar.dataset.phoneTyping
    delete env.bar.dataset.inappKeyboard
  })
  await env.flushMutations()
  assert.equal(env.regionBottom(), liftedBottom, "toast must stay lifted while pointer is held down on Undo")

  // Releasing via click invokes onUndo and releases press lock.
  await act(async () => { undoBtn.click() })
  assert.equal(undoCalls, 1, "Undo click must fire")

  // 3. Pressing the toast and lifting without clicking Undo lowers the toast once mouseup lands.
  env.bar.dataset.phoneTyping = "true"
  env.bar.dataset.inappKeyboard = "true"
  await env.flushMutations()
  assert.equal(env.regionBottom(), liftedBottom)

  const msg = env.shell.querySelector<HTMLElement>(".ds-toast-message")!
  await act(async () => {
    msg.dispatchEvent(new window.MouseEvent("pointerdown", { bubbles: true, cancelable: true, clientX: 200, clientY: 420 }))
  })
  await act(async () => {
    delete env.bar.dataset.phoneTyping
    delete env.bar.dataset.inappKeyboard
  })
  await env.flushMutations()
  assert.equal(env.regionBottom(), liftedBottom, "toast holds while pressed")

  await act(async () => {
    window.dispatchEvent(new window.MouseEvent("mouseup", { bubbles: true }))
  })
  assert.equal(env.regionBottom(), "calc(124px + var(--density-gap))", "toast settles to resting Dock height after mouseup")
  await env.cleanup()
})

test("real Chromium at 390x844 and 1440x900: lifted FloatingUndoToast clears .phone-inapp-kbd, .prompt-bar, and .owner-view-indicator with pressable Undo", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const css = [stylesheet, prototypeStyles, terminalOsStyles, materialStyles, phoneShellStyles, phonePromptStyles, "body { margin: 0; } .ds-toast { animation: none !important; } .terminal-os .shell > .prompt-bar { transition: none !important; }"].join("\n")
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })

  for (const withWatcher of [false, true]) {
    for (const kind of ["inapp", "native"] as const) {
      const toastBottom = kind === "inapp"
        ? "calc(var(--px) * 284 + env(safe-area-inset-bottom) + var(--density-radius) + 54px + var(--density-gap))"
        : "calc(max(env(safe-area-inset-bottom), 260px) + var(--density-radius) + 54px + var(--density-gap))"
      const watcherHtml = withWatcher
        ? `<aside class="owner-view-indicator" data-test-indicator data-prompt-typing="${kind}" style="--phone-prompt-height:54px;${kind === "native" ? "--phone-keyboard-inset:260px;" : ""}" aria-label="Owner view"><div><span role="status">watcher2708 is watching</span><button type="button" class="button-secondary button-compact">End view</button></div></aside>`
        : ""
      const kbdHtml = kind === "inapp"
        ? '<div class="phone-inapp-kbd" style="position:fixed;left:0;right:0;bottom:0;height:284px;z-index:var(--z-call);background:var(--panel);"><button type="button" class="phone-inapp-kbd-paste">Paste</button></div>'
        : ""
      await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1"><style>${css}</style>
        <div class="terminal-os" data-compact="true">
          <div class="shell" data-phone-window="true" data-inapp-keyboard="${kind === "inapp" ? "true" : "false"}" style="position:relative;width:390px;height:844px;--phone-dock-height:64px;">
            ${watcherHtml}
            <div class="prompt-bar" data-prompt-bar data-phone-typing="true"${kind === "inapp" ? ' data-inapp-keyboard="true"' : ""} style="${kind === "native" ? "--phone-keyboard-inset:260px;" : ""}"><div style="height:54px;"></div></div>
            ${kbdHtml}
            <div class="ds-toast-region" data-test-toast style="bottom: ${toastBottom};"><div class="ds-toast" role="status" data-undo-delete="agent-1"><span class="ds-toast-message">toast2708 deleted</span><button type="button" class="window-tab-action" data-action="undo-delete">Undo</button></div></div>
          </div>
        </div>`)
      const m = await page.evaluate(() => {
        const toast = document.querySelector<HTMLElement>("[data-test-toast]")!.getBoundingClientRect()
        const undoBtn = document.querySelector<HTMLButtonElement>("[data-action='undo-delete']")!
        const undoR = undoBtn.getBoundingClientRect()
        const hit = document.elementFromPoint(undoR.left + undoR.width / 2, undoR.top + undoR.height / 2)
        const ind = document.querySelector<HTMLElement>("[data-test-indicator]")?.getBoundingClientRect() ?? null
        const kbd = document.querySelector<HTMLElement>(".phone-inapp-kbd")?.getBoundingClientRect() ?? null
        const bar = document.querySelector<HTMLElement>(".prompt-bar")!.getBoundingClientRect()
        return {
          toastTop: toast.top,
          toastBottom: toast.bottom,
          indTop: ind?.top ?? null,
          kbdTop: kbd?.top ?? null,
          barTop: bar.top,
          undoPressable: Boolean(hit && (hit === undoBtn || undoBtn.contains(hit))),
        }
      })
      assert.ok(m.toastTop >= 0, `${kind}/watcher=${withWatcher}: stays on screen (top=${m.toastTop})`)
      assert.equal(m.undoPressable, true, `${kind}/watcher=${withWatcher}: Undo is pressable and not covered by keyboard or watcher`)
      if (m.kbdTop !== null) assert.ok(m.toastBottom <= m.kbdTop - 2, `${kind}/watcher=${withWatcher}: toast clears .phone-inapp-kbd (${m.toastBottom} vs ${m.kbdTop})`)
      if (m.indTop !== null) assert.ok(m.toastBottom <= m.indTop - 2, `${kind}/watcher=${withWatcher}: toast sits above OwnerViewIndicator (${m.toastBottom} vs ${m.indTop})`)
      else assert.ok(m.toastBottom <= m.barTop - 2, `${kind}/watcher=false: toast sits above .prompt-bar (${m.toastBottom} vs ${m.barTop}, bar=${JSON.stringify(m)})`)
    }
  }
  await page.close()
})
