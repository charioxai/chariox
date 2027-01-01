// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useEffect, useState } from "react"
import { createRoot } from "react-dom/client"

import { addWindowTab, arrangeWindowTabs, closeWindow, initialShellState, openWindow, type Desk, type ShellState, type WindowFrame, type WindowTab } from "@chariox/terminal-os-model"

import { Desktop, type DesktopActions, type DesktopBuiltins } from "./desktop.js"
import { deferredChunk, useDeferredChunk } from "./deferred-chunk.js"
import { emptyFavoriteEntries } from "./favorite-entries.js"
import PhoneFloatingWindow from "./phone-floating-window.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { memoryStorage, mount } from "./shell-test-support.js"
import { terminalOsStyles } from "./styles.js"
import { WindowErrorBoundary, WindowTeardownGuard, handleCaughtRootError } from "./window-error-boundary.js"
import { acquireWindowEventGuard } from "./window-event-guard.js"

const noop = () => {}

function makeActions(): DesktopActions {
  return {
    popOutWindow: noop,
    setFloatRect: noop,
    focusWindow: noop,
    selectTab: noop,
    closeTab: noop,
    closeWindow: noop,
    maximizeWindow: noop,
    minimizeWindow: noop,
    arrangeTabs: noop,
    moveTab: noop,
    detachTab: noop,
    swapWindows: noop,
    resizeSplit: noop,
  }
}

function makeBuiltins(): DesktopBuiltins {
  return { kept: [], badges: {}, open: noop, menu: noop, beginDrag: noop }
}

function makeTab(kind: "phone" | "messages" | "browser" | "settings" | "room" | "app-view", id: string): WindowTab {
  if (kind === "room") return { id, kind: "room", title: "Secret Room Title", kernel: "k1", roomId: "r-secret" }
  if (kind === "app-view") return { id, kind: "app-view", title: "Secret App", kernel: "k1", installationId: "inst-1" }
  return { id, kind: "feature", title: kind, kernel: "k1", feature: { id: kind } }
}

function makeTwoWindowDesk(brokenTab: WindowTab, healthyTab: WindowTab): { readonly desk: Desk; readonly healthyId: string; readonly brokenId: string } {
  const state = openWindow(openWindow(initialShellState(), healthyTab), brokenTab)
  const desk = state.desks[0]!
  return { desk, healthyId: desk.windows[0]!.id, brokenId: desk.windows[1]!.id }
}

function assertQuietFallbackCopy(text: string): void {
  assert.ok(text.length > 0 && text.endsWith("."), `expected plain sentence ending with '.', got: ${text}`)
  assert.equal(text.includes("?"), false, `fallback must not ask a question: ${text}`)
  for (const technical of ["error", "exception", "crash", "stack", "render", "undefined", "typeerror", "component"]) {
    assert.equal(text.toLowerCase().includes(technical), false, `fallback must contain no technical word "${technical}": ${text}`)
  }
}

function captureConsoleErrors(
  t: { after(fn: () => void): void },
  onLine?: (line: string) => void,
): string[] {
  const logged: string[] = []
  const original = console.error
  console.error = (...args: unknown[]) => {
    const line = args.map(arg => (arg instanceof Error ? `${arg.name}: ${arg.message}` : String(arg))).join(" ")
    logged.push(line)
    onLine?.(line)
  }
  t.after(() => { console.error = original })
  return logged
}

test("window isolation: render error in each window kind (wide and phone) auto-retries once, falls back alone, keeps prompt and other windows, logs window name without content, and reopens", async t => {
  const logged = captureConsoleErrors(t)
  const kinds = [
    { kind: "phone" as const, expectedName: "Phone" },
    { kind: "messages" as const, expectedName: "Messages" },
    { kind: "browser" as const, expectedName: "Browser" },
    { kind: "settings" as const, expectedName: "Settings" },
    { kind: "room" as const, expectedName: "Room" },
    { kind: "app-view" as const, expectedName: "App" },
  ]

  for (const compact of [false, true]) {
    for (const { kind, expectedName } of kinds) {
      logged.length = 0
      const host = document.createElement("div")
      document.body.append(host)
      let shouldFail = true
      let caughtCount = 0
      // Heal the transient fault right after the boundary catches the 1st draw failure so the automatic retry succeeds.
      const onCaught = (error: unknown, info: { readonly errorBoundary?: unknown }) => {
        handleCaughtRootError(error, info)
        caughtCount += 1
        if (caughtCount === 1) shouldFail = false
      }
      const root = createRoot(host, { onCaughtError: onCaught })
      const BrokenChild = () => {
        if (shouldFail) throw new TypeError("SECRET_WINDOW_CONTENT_99")
        return <div data-recovered={`${kind}-${compact ? "phone" : "wide"}`}>Window ready</div>
      }
      const { desk, healthyId } = makeTwoWindowDesk(makeTab(kind, `tab-${kind}`), makeTab("room", "tab-healthy"))
      const App = () => (
        <div className="terminal-os">
          <div data-top-bar>Top Bar</div>
          <Desktop
            favorites={emptyFavoriteEntries}
            favoriteActions={{} as never}
            apps={[]}
            openApp={noop}
            builtins={makeBuiltins()}
            desk={desk}
            active
            compact={compact}
            actions={makeActions()}
            tabLabel={tab => String(tab.title ?? tab.id)}
            tabStatus={() => null}
            renderTab={tab => tab.id === healthyId ? <div data-healthy-window><input data-sibling-draft defaultValue="Sibling unsent note" /></div> : <BrokenChild />}
          />
          <textarea data-prompt-draft defaultValue="Unsent prompt SECRET_DRAFT_42" />
        </div>
      )

      try {
        // 1. Transient error: boundary catches 1st draw error, auto-retries once by itself, and recovers.
        await act(async () => { root.render(<App />) })
        assert.equal(caughtCount, 1, `${kind} (${compact ? "phone" : "wide"}): must catch once and auto-retry to recover`)
        assert.ok(host.querySelector(`[data-recovered="${kind}-${compact ? "phone" : "wide"}"]`), `${kind}: must recover on automatic retry`)
        assert.equal(host.querySelector("[data-window-error-view='true']"), null, `${kind}: recovered retry must not show fallback`)
        assert.equal(host.querySelector<HTMLTextAreaElement>("[data-prompt-draft]")?.value, "Unsent prompt SECRET_DRAFT_42")
        assert.ok(host.querySelector("[data-top-bar]"), "top bar must survive")
        if (!compact) assert.ok(logged.some(line => line.includes(`window.${expectedName}`)), `${kind}: log must include window name`)
        assert.equal(logged.some(line => line.includes("SECRET_WINDOW_CONTENT_99") || line.includes("SECRET_DRAFT_42") || line.includes("Secret Room Title")), false, "log must not include window or prompt content")

        // 2. Persistent error: fails initial draw + automatic retry -> quiet fallback alone, then Open again recovers.
        await act(async () => { root.unmount() })
        logged.length = 0
        caughtCount = 0
        shouldFail = true
        const root2 = createRoot(host, {
          onCaughtError: (error, info) => {
            handleCaughtRootError(error, info)
            caughtCount += 1
          },
        })
        try {
          await act(async () => { root2.render(<App />) })
          assert.equal(caughtCount, 2, `${kind}: persistent error must fail initial draw + 1 automatic retry and then stop`)
          const fallback = host.querySelector<HTMLElement>("[data-window-error-view='true']")
          assert.ok(fallback, `${kind} (${compact ? "phone" : "wide"}): broken window must show quiet fallback`)
          assert.ok(fallback.classList.contains("placeholder-view") && fallback.classList.contains("chunk-load-failed"), "fallback must reuse quiet .placeholder-view.chunk-load-failed form")
          const msg = fallback.querySelector("[data-window-error]")?.textContent ?? ""
          assertQuietFallbackCopy(msg)
          assert.ok(host.querySelector("[data-top-bar]"), "top bar must stay mounted")
          if (!compact) {
            const siblingDraft = host.querySelector<HTMLInputElement>("[data-sibling-draft]")
            assert.ok(siblingDraft, "other window must stay mounted on wide desktop")
            assert.equal(siblingDraft.value, "Sibling unsent note", "unsent text in sibling window must survive")
            siblingDraft.value = "Edited sibling unsent note"
          }
          assert.equal(host.querySelector<HTMLTextAreaElement>("[data-prompt-draft]")?.value, "Unsent prompt SECRET_DRAFT_42", "unsent prompt text must survive")

          // Reopening while the fault is still permanent retries once and stops cleanly (never loops in a circle).
          const reopenWhileBroken = fallback.querySelector<HTMLButtonElement>("[data-action='reopen-failed-window']")
          assert.ok(reopenWhileBroken, "fallback must offer a way to open the window again")
          await act(async () => { reopenWhileBroken.click() })
          await new Promise(resolve => setTimeout(resolve, 15))
          assert.equal(caughtCount, 4, `${kind}: reopening a permanent fault must try once + 1 auto-retry and stop without looping`)
          const fallbackAfterLoopCheck = host.querySelector<HTMLElement>("[data-window-error-view='true']")
          assert.ok(fallbackAfterLoopCheck, `${kind}: permanent fault must settle back on quiet fallback`)
          if (!compact) assert.equal(host.querySelector<HTMLInputElement>("[data-sibling-draft]")?.value, "Edited sibling unsent note", "unsent text in sibling window must survive permanent retry")

          // Clicking Open again after healing reopens the broken window cleanly without reloading the page.
          shouldFail = false
          const reopen = fallbackAfterLoopCheck.querySelector<HTMLButtonElement>("[data-action='reopen-failed-window']")
          assert.ok(reopen, "fallback must offer a way to open the window again")
          await act(async () => { reopen.click() })
          assert.equal(host.querySelector("[data-window-error-view='true']"), null, `${kind}: fallback must clear after Open again`)
          assert.ok(host.querySelector(`[data-recovered="${kind}-${compact ? "phone" : "wide"}"]`), `${kind}: window must render healthy content after Open again`)
          assert.equal(host.querySelector<HTMLTextAreaElement>("[data-prompt-draft]")?.value, "Unsent prompt SECRET_DRAFT_42")
          if (!compact) assert.equal(host.querySelector<HTMLInputElement>("[data-sibling-draft]")?.value, "Edited sibling unsent note", "unsent text in sibling window must survive Open again")
        } finally {
          await act(async () => { root2.unmount() })
        }
      } finally {
        try { await act(async () => { root.unmount() }) } catch { /* already unmounted */ }
        host.remove()
      }
    }
  }
})

test("window isolation: error thrown inside a window event handler is logged without content and never remounts or blanks the window or loses its unsent text (wide and phone)", async t => {
  const logged = captureConsoleErrors(t)
  for (const compact of [false, true]) {
    logged.length = 0
    const host = document.createElement("div")
    document.body.append(host)
    const root = createRoot(host, { onCaughtError: handleCaughtRootError })
    const uncaught: unknown[] = []
    const onUncaught = (event: ErrorEvent) => { queueMicrotask(() => { if (!event.defaultPrevented) uncaught.push(event.error ?? event.message) }) }
    window.addEventListener("error", onUncaught)

    let mounts = 0
    const EventBrokenWindow = () => {
      useEffect(() => { mounts += 1 }, [])
      return (
        <div data-event-window>
          <input data-local-window-draft defaultValue="Initial local draft" />
          <button type="button" data-trigger-event-error onClick={() => { throw new Error("SECRET_EVENT_CONTENT_77") }}>
            Trigger
          </button>
        </div>
      )
    }

    const { desk, healthyId } = makeTwoWindowDesk(makeTab("phone", "tab-phone"), makeTab("messages", "tab-msg"))
    const App = () => (
      <div className="terminal-os">
        <div data-top-bar>Top Bar</div>
        <Desktop
          favorites={emptyFavoriteEntries}
          favoriteActions={{} as never}
          apps={[]}
          openApp={noop}
          builtins={makeBuiltins()}
          desk={desk}
          active
          compact={compact}
          actions={makeActions()}
          tabLabel={tab => String(tab.title ?? tab.id)}
          tabStatus={() => null}
          renderTab={tab => tab.id === healthyId ? <div data-healthy-window>Messages alive</div> : <EventBrokenWindow />}
        />
        <textarea data-prompt-draft defaultValue="Prompt stays during event error" />
      </div>
    )

    try {
      await act(async () => { root.render(<App />) })
      assert.equal(mounts, 1)
      const localDraft = host.querySelector<HTMLInputElement>("[data-local-window-draft]")!
      localDraft.value = "Unsent local draft inside broken window"

      // 1st and 2nd failing clicks must be contained and logged without remounting or blanking the window.
      for (const clickNum of [1, 2]) {
        await act(async () => {
          host.querySelector<HTMLButtonElement>("[data-trigger-event-error]")!.click()
        })
        assert.equal(uncaught.length, 0, `click ${clickNum}: event error inside window must not escape uncaught`)
        assert.equal(mounts, 1, `click ${clickNum}: event error must never remount the healthy window`)
        assert.equal(host.querySelector("[data-window-error-view='true']"), null, `click ${clickNum}: event error must never blank the window`)
        assert.equal(host.querySelector<HTMLInputElement>("[data-local-window-draft]")?.value, "Unsent local draft inside broken window", `click ${clickNum}: local unsent text inside window must survive`)
        assert.equal(host.querySelector<HTMLTextAreaElement>("[data-prompt-draft]")?.value, "Prompt stays during event error")
      }
      assert.ok(logged.some(line => line.includes("window.Phone")), "event error must log window name")
      assert.equal(logged.some(line => line.includes("SECRET_EVENT_CONTENT_77")), false, "event error log must not contain content")
    } finally {
      window.removeEventListener("error", onUncaught)
      await act(async () => { root.unmount() })
      host.remove()
    }
  }
})

test("window isolation: error thrown in a late-loaded part of a window is contained to that window, retries once, falls back alone, and reopens", async t => {
  let settingsLogCount = 0
  const logged = captureConsoleErrors(t, line => { if (line.includes("window.Settings")) settingsLogCount += 1 })
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host, { onCaughtError: handleCaughtRootError })

  let resolveChunk!: (mod: { readonly View: () => ReturnType<typeof Object> }) => void
  let shouldFail = true
  const chunk = deferredChunk("test.late-window", () => new Promise<{ readonly View: () => ReturnType<typeof Object> }>(resolve => { resolveChunk = resolve }))

  const LateWindowHost = () => {
    const state = useDeferredChunk(chunk)
    if (state === "loading") return <div data-late-loading>Loading</div>
    if (state === "failed") return <div>Failed</div>
    const View = state.View as () => React.ReactNode
    return <View />
  }

  const { desk, healthyId } = makeTwoWindowDesk(makeTab("settings", "tab-settings"), makeTab("browser", "tab-browser"))
  const App = () => (
    <div className="terminal-os">
      <div data-top-bar>Top Bar</div>
      <Desktop
        favorites={emptyFavoriteEntries}
        favoriteActions={{} as never}
        apps={[]}
        openApp={noop}
        builtins={makeBuiltins()}
        desk={desk}
        active
        compact={false}
        actions={makeActions()}
        tabLabel={tab => String(tab.title ?? tab.id)}
        tabStatus={() => null}
        renderTab={tab => tab.id === healthyId ? <div data-healthy-window>Browser alive</div> : <LateWindowHost />}
      />
      <textarea data-prompt-draft defaultValue="Prompt stays across late chunk crash" />
    </div>
  )

  try {
    await act(async () => { root.render(<App />) })
    assert.ok(host.querySelector("[data-late-loading]"), "initial render shows loading state")

    // Late-loaded module arrives and throws on draw (+ automatic retry).
    await act(async () => {
      resolveChunk({
        View: () => {
          if (shouldFail) throw new RangeError("SECRET_LATE_CHUNK_88")
          return <div data-late-recovered>Late chunk healthy</div>
        },
      })
      await Promise.resolve()
    })

    assert.equal(settingsLogCount, 2, "late-loaded part must draw again once by itself before falling back")
    const fallback = host.querySelector<HTMLElement>("[data-window-error-view='true']")
    assert.ok(fallback, "late-loaded error must show quiet fallback only in Settings window")
    assertQuietFallbackCopy(fallback.querySelector("[data-window-error]")?.textContent ?? "")
    assert.ok(host.querySelector("[data-healthy-window]"), "Browser window must stay alive")
    assert.equal(host.querySelector<HTMLTextAreaElement>("[data-prompt-draft]")?.value, "Prompt stays across late chunk crash")
    assert.ok(logged.some(line => line.includes("window.Settings")))
    assert.equal(logged.some(line => line.includes("SECRET_LATE_CHUNK_88")), false)

    // Reopen works cleanly.
    shouldFail = false
    await act(async () => { fallback.querySelector<HTMLButtonElement>("[data-action='reopen-failed-window']")!.click() })
    assert.ok(host.querySelector("[data-late-recovered]"), "late-loaded window must recover on Open again")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("window isolation: floating phone window uses generic Assistant name (never leaks private assistant label) and isolates aside errors", async t => {
  const logged = captureConsoleErrors(t)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host, { onCaughtError: handleCaughtRootError })
  let shouldFail = true
  let shouldFailAside = true
  const storage = memoryStorage()

  const FloatingTest = () => {
    const [open] = useState(true)
    return (
      <div className="terminal-os">
        <div data-shell-alive>Shell alive</div>
        {open ? (
          <PhoneFloatingWindow
            name="assistant"
            storage={storage}
            className="phone-assistant"
            label="MyPrivateBotName, Working"
            openSequence={1}
            onClose={noop}
            labels={{ close: "Close", maximize: "Max", shrink: "Shrink", show: "Show" }}
            title={() => <span>MyPrivateBotName</span>}
            aside={() => {
              if (shouldFailAside) throw new Error("SECRET_ASIDE_MENU_TEXT")
              return <div data-floating-aside>Menu</div>
            }}
            contentClassName="assistant-thread"
            contentKey="asst-1"
          >
            {() => {
              if (shouldFail) throw new Error("SECRET_ASSISTANT_TEXT")
              return <div data-floating-ok>Assistant ready</div>
            }}
          </PhoneFloatingWindow>
        ) : null}
      </div>
    )
  }

  try {
    await act(async () => { root.render(<FloatingTest />) })
    assert.ok(host.querySelector("[data-shell-alive]"), "shell must stay alive when floating window body and aside fail")
    const fallback = host.querySelector<HTMLElement>("[data-window-error-view='true']")
    assert.ok(fallback, "floating window must show quiet fallback")
    const msg = fallback.querySelector("[data-window-error]")?.textContent ?? ""
    assert.equal(msg, "Assistant could not be shown.", "fallback must use fixed generic kind name, never private assistant label")
    assert.equal(logged.some(line => line.includes("MyPrivateBotName") || line.includes("Working") || line.includes("SECRET_ASSISTANT_TEXT") || line.includes("SECRET_ASIDE_MENU_TEXT")), false, "logs must never leak private assistant name or error content")
    assert.ok(logged.some(line => line.includes("window.Assistant")), "logs must use fixed generic window.Assistant name")
    shouldFail = false
    shouldFailAside = false
    await act(async () => { fallback.querySelector<HTMLButtonElement>("[data-action='reopen-failed-window']")!.click() })
    assert.ok(host.querySelector("[data-floating-ok]"), "floating window must recover on Open again")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("window isolation: phone floating window and aside reopen cleanly after unmount cleanup or aside error", async t => {
  captureConsoleErrors(t)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host, { onCaughtError: handleCaughtRootError })
  const storage = memoryStorage()
  let shouldThrowCleanup = true
  let shouldFailAside = true
  let setOpen!: (open: boolean) => void
  let setInnerOpen!: (open: boolean) => void

  const ThrowingCleanupBody = () => {
    useEffect(() => () => { if (shouldThrowCleanup) throw new Error("SECRET_FLOATING_CLOSE_BOOM") }, [])
    return <div data-floating-body>Assistant thread</div>
  }

  const ReopenTest = () => {
    const [open, _setOpen] = useState(true)
    const [innerOpen, _setInnerOpen] = useState(true)
    setOpen = _setOpen
    setInnerOpen = _setInnerOpen
    return (
      <div className="terminal-os">
        <div data-shell-alive>Shell alive</div>
        <WindowTeardownGuard name="Assistant">
          {open ? (
            <PhoneFloatingWindow
              name="assistant"
              storage={storage}
              className="phone-assistant"
              label="PrivateBot, Idle"
              openSequence={open ? 1 : 0}
              onClose={noop}
              labels={{ close: "Close", maximize: "Max", shrink: "Shrink", show: "Show" }}
              title={() => <span>Assistant</span>}
              innerOpen={innerOpen}
              aside={() => {
                if (!innerOpen) return null
                if (shouldFailAside) throw new Error("SECRET_ASIDE_BOOM")
                return <div data-aside-recovered>Switch menu</div>
              }}
              contentClassName="assistant-thread"
              contentKey="asst-1"
            >
              {() => <ThrowingCleanupBody />}
            </PhoneFloatingWindow>
          ) : null}
        </WindowTeardownGuard>
      </div>
    )
  }

  try {
    await act(async () => { root.render(<ReopenTest />) })
    assert.ok(host.querySelector("[data-floating-body]"), "initial floating window must render")
    assert.equal(host.querySelector("[data-aside-recovered]"), null, "broken aside must be hidden")

    // Toggle aside closed then reopened after healing -> must recover (not stay latched broken).
    shouldFailAside = false
    await act(async () => { setInnerOpen(false) })
    await act(async () => { setInnerOpen(true) })
    assert.ok(host.querySelector("[data-aside-recovered]"), "aside menu must reopen cleanly after prior error")

    // Close the floating window while its unmount cleanup throws -> shell survives; reopen renders cleanly.
    await act(async () => { setOpen(false) })
    assert.ok(host.querySelector("[data-shell-alive]"), "shell must survive throwing floating-window close")
    shouldThrowCleanup = false
    await act(async () => { setOpen(true) })
    assert.ok(host.querySelector("[data-floating-body]"), "reopening floating window after throwing close must render cleanly")
  } finally {
    shouldThrowCleanup = false
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("window isolation: unmount cleanup error on window close or split move never crashes the shell or remounts sibling windows", async t => {
  const logged = captureConsoleErrors(t)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host, { onCaughtError: handleCaughtRootError })

  let siblingMounts = 0
  const SiblingWindow = () => {
    useEffect(() => { siblingMounts += 1 }, [])
    return <div data-healthy-window><input data-sibling-draft defaultValue="Sibling initial" /></div>
  }
  const ThrowingCleanupWindow = ({ secret }: { readonly secret: string }) => {
    useEffect(() => () => { throw new Error(secret) }, [secret])
    return <div data-closing-window>Closing soon</div>
  }

  let state1 = openWindow(openWindow(initialShellState(), makeTab("messages", "tab-healthy")), makeTab("settings", "tab-closing"))
  const healthyWinId = state1.desks[0]!.windows[0]!.id
  const closingWinId = state1.desks[0]!.windows[1]!.id
  // Add a second tab to the closing window so we can test single-tab <-> split move before closing it.
  state1 = addWindowTab(state1, closingWinId, makeTab("browser", "tab-second"))
  const closingTabs = state1.desks[0]!.windows[1]!.tabs ?? []
  const splitState = arrangeWindowTabs(state1, closingWinId, { preset: "1-1", left: 1, right: 1, slots: [closingTabs[0]!.id, closingTabs[1]!.id] })
  const closedState = closeWindow(splitState, closingWinId)

  let setDesk!: (desk: Desk) => void
  const App = () => {
    const [desk, _setDesk] = useState<Desk>(state1.desks[0]!)
    setDesk = _setDesk
    return (
      <div className="terminal-os">
        <div data-top-bar>Top Bar</div>
        <Desktop
          favorites={emptyFavoriteEntries}
          favoriteActions={{} as never}
          apps={[]}
          openApp={noop}
          builtins={makeBuiltins()}
          desk={desk}
          active
          compact={false}
          actions={makeActions()}
          tabLabel={tab => String(tab.title ?? tab.id)}
          tabStatus={() => null}
          renderTab={tab => tab.id === healthyWinId ? <SiblingWindow /> : <ThrowingCleanupWindow secret="SECRET_UNMOUNT_CLEANUP_91" />}
        />
        <textarea data-prompt-draft defaultValue="Prompt stays across close and move" />
      </div>
    )
  }

  try {
    await act(async () => { root.render(<App />) })
    assert.equal(siblingMounts, 1)
    host.querySelector<HTMLInputElement>("[data-sibling-draft]")!.value = "Sibling edited unsent"

    // 1. Move window from single-tab to split-tab (unmounts single-tab instance whose cleanup throws).
    await act(async () => { setDesk(splitState.desks[0]!) })
    assert.ok(host.querySelector("[data-top-bar]"), "top bar must survive split move cleanup throw")
    assert.equal(siblingMounts, 1, "sibling window must not remount on split move cleanup throw")
    assert.equal(host.querySelector<HTMLInputElement>("[data-sibling-draft]")?.value, "Sibling edited unsent")
    assert.equal(host.querySelector<HTMLTextAreaElement>("[data-prompt-draft]")?.value, "Prompt stays across close and move")

    // 2. Close the entire window whose cleanup throws.
    await act(async () => { setDesk(closedState.desks[0]!) })
    assert.ok(host.querySelector("[data-top-bar]"), "top bar must survive close cleanup throw")
    assert.equal(siblingMounts, 1, "sibling window must not remount when another window closes with throwing cleanup")
    assert.equal(host.querySelector<HTMLInputElement>("[data-sibling-draft]")?.value, "Sibling edited unsent")
    assert.equal(host.querySelector<HTMLTextAreaElement>("[data-prompt-draft]")?.value, "Prompt stays across close and move")
    assert.equal(logged.some(line => line.includes("SECRET_UNMOUNT_CLEANUP_91")), false, "unmount cleanup error log must not leak content")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("window isolation: broken window releases its timers and listeners on render crash", async t => {
  captureConsoleErrors(t)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host, { onCaughtError: handleCaughtRootError })

  let timerCleared = false
  let listenerRemoved = false
  let triggerCrash!: () => void
  const LeakyUntilCleanWindow = () => {
    const [crash, setCrash] = useState(false)
    triggerCrash = () => setCrash(true)
    useEffect(() => {
      const id = setInterval(() => {}, 60_000)
      const onResize = () => {}
      window.addEventListener("resize", onResize)
      return () => {
        clearInterval(id)
        timerCleared = true
        window.removeEventListener("resize", onResize)
        listenerRemoved = true
      }
    }, [])
    if (crash) throw new TypeError("CRASH_AFTER_MOUNT")
    return <div data-live-window>Live</div>
  }

  const { desk, healthyId } = makeTwoWindowDesk(makeTab("browser", "tab-browser"), makeTab("room", "tab-room"))
  const App = () => (
    <div className="terminal-os">
      <Desktop
        favorites={emptyFavoriteEntries}
        favoriteActions={{} as never}
        apps={[]}
        openApp={noop}
        builtins={makeBuiltins()}
        desk={desk}
        active
        compact={false}
        actions={makeActions()}
        tabLabel={tab => String(tab.title ?? tab.id)}
        tabStatus={() => null}
        renderTab={tab => tab.id === healthyId ? <div data-healthy-window>Room alive</div> : <LeakyUntilCleanWindow />}
      />
    </div>
  )

  try {
    await act(async () => { root.render(<App />) })
    assert.equal(timerCleared, false)
    assert.equal(listenerRemoved, false)
    await act(async () => { triggerCrash() })
    assert.equal(timerCleared, true, "broken window timer must be cleared when it crashes into retry/fallback")
    assert.equal(listenerRemoved, true, "broken window event listener must be removed when it crashes")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("window isolation: full TerminalOs shell (wide and phone) keeps top bar, other window, and unsent prompt when one window breaks and reopens it", async t => {
  const logged = captureConsoleErrors(t)
  for (const compact of [false, true]) {
    logged.length = 0
    let shouldFail = true
    const shellWithTwoWindows: ShellState = openWindow(
      openWindow(initialShellState(), { id: "tab-settings", kind: "feature", title: "Settings", feature: { id: "settings" } }),
      { id: "tab-machines", kind: "feature", title: "Machines", feature: { id: "machines" } },
    )
    const shell = await mount(t, {
      compact,
      shell: shellWithTwoWindows,
      extensions: {
        machines: {
          renderWindow: () => {
            if (shouldFail) throw new TypeError("SECRET_MACHINES_CONTENT")
            return <div data-machines-recovered>Machines ready</div>
          },
        },
      },
    })

    // Type unsent draft into the real PromptBar before reopening.
    const promptInput = shell.doc.querySelector<HTMLTextAreaElement>("textarea.prompt-input, .prompt-bar textarea")
    assert.ok(promptInput, `PromptBar textarea must survive (${compact ? "phone" : "wide"})`)
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(shell.doc.defaultView!.HTMLTextAreaElement.prototype, "value")!.set!
      setter.call(promptInput, "My unsent real prompt text")
      promptInput.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
    })
    assert.equal(promptInput.value, "My unsent real prompt text")

    // The broken Machines window shows the quiet fallback; top bar & prompt bar survive, and logs never leak content.
    const fallback = shell.doc.querySelector<HTMLElement>("[data-window-error-view='true']")
    assert.ok(fallback, `broken Machines window must show quiet fallback (${compact ? "phone" : "wide"})`)
    assertQuietFallbackCopy(fallback.querySelector("[data-window-error]")?.textContent ?? "")
    assert.ok(shell.doc.querySelector(compact ? ".phone-controls, .phone-bar" : ".system-bar"), "top bar must survive")
    assert.equal(shell.doc.querySelector<HTMLTextAreaElement>("textarea.prompt-input, .prompt-bar textarea")?.value, "My unsent real prompt text")
    assert.ok(logged.some(line => line.includes("window.Machines")), "full shell must log broken window name")
    assert.equal(logged.some(line => line.includes("SECRET_MACHINES_CONTENT")), false, "full shell log must never include error content")

    // Reopening recovers Machines cleanly while keeping the unsent prompt text.
    shouldFail = false
    await act(async () => {
      fallback.querySelector<HTMLButtonElement>("[data-action='reopen-failed-window']")!.click()
    })
    assert.equal(shell.doc.querySelector("[data-window-error-view='true']"), null)
    assert.ok(shell.doc.querySelector("[data-machines-recovered]"))
    assert.equal(shell.doc.querySelector<HTMLTextAreaElement>("textarea.prompt-input, .prompt-bar textarea")?.value, "My unsent real prompt text")
  }
})

test("window isolation: phone stylesheet sizes fallback Open again button to --touch-target without enlarging desktop", () => {
  assert.match(phoneShellStyles, /\.chunk-load-failed button\.button-inverted\s*\{[^}]*min-height:\s*var\(--touch-target\)/)
  assert.equal(/\.chunk-load-failed[^{]*button\.button-inverted[^{]*\{[^}]*min-height:\s*var\(--touch-target\)/.test(terminalOsStyles), false)
})

test("window isolation: catcher still isolates render errors and logs via fallback when lazy event-guard chunk cannot load", async t => {
  const logged = captureConsoleErrors(t)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host, { onCaughtError: handleCaughtRootError })
  let shouldFail = true
  const failingLoader = () => Promise.reject(new Error("offline chunk failure"))

  try {
    await act(async () => {
      root.render(
        <div className="terminal-os">
          <div data-shell-alive>Shell alive</div>
          <WindowErrorBoundary
            name="Messages"
            resetKey="tab-msg"
            guardLoader={failingLoader}
            render={() => {
              if (shouldFail) throw new TypeError("SECRET_OFFLINE_MSG_CONTENT")
              return <div data-offline-recovered>Messages recovered</div>
            }}
          />
        </div>,
      )
      await Promise.resolve()
    })
    assert.ok(host.querySelector("[data-shell-alive]"), "shell must stay alive when lazy guard chunk rejects")
    const fallback = host.querySelector<HTMLElement>("[data-window-error-view='true']")
    assert.ok(fallback, "catcher must show quiet fallback even when lazy guard chunk cannot load")
    assert.equal(fallback.querySelector("[data-window-error]")?.textContent, "Messages could not be shown.")
    assert.ok(logged.some(line => line.includes("window.Messages") && line.includes("TypeError")), "offline fallback logger must log window name and error type")
    assert.equal(logged.some(line => line.includes("SECRET_OFFLINE_MSG_CONTENT")), false, "offline fallback logger must never leak error message content")

    shouldFail = false
    await act(async () => { fallback.querySelector<HTMLButtonElement>("[data-action='reopen-failed-window']")!.click() })
    assert.ok(host.querySelector("[data-offline-recovered]"), "Open again must recover even when lazy guard chunk cannot load")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("window isolation: event guard contains errors only while a window event is actively dispatching and never claims already-queued timers after stopPropagation", async t => {
  const logged = captureConsoleErrors(t)
  const host = document.createElement("div")
  host.setAttribute("data-window-name", "Messages")
  const btn = document.createElement("button")
  host.append(btn)
  document.body.append(host)
  const stopGuard = acquireWindowEventGuard(window)

  let inDispatchPrevented = false
  const onTargetClick = (event: Event) => {
    event.stopPropagation()
    const errEvt = new window.ErrorEvent("error", { error: new Error("SECRET_NATIVE_CLICK_ERR"), cancelable: true })
    window.dispatchEvent(errEvt)
    inDispatchPrevented = errEvt.defaultPrevented
  }
  btn.addEventListener("click", onTargetClick)

  try {
    // 1. Error thrown while the stopped-propagation click is actively dispatching (eventPhase !== 0) is contained and logged without content.
    btn.dispatchEvent(new window.MouseEvent("click", { bubbles: true }))
    assert.equal(inDispatchPrevented, true, "error during active window event dispatch must be contained")
    assert.ok(logged.some(line => line.includes("window.Messages")), "must log window name for in-dispatch error")
    assert.equal(logged.some(line => line.includes("SECRET_NATIVE_CLICK_ERR")), false, "must never log error message content")

    // 2. An already-queued timer of another window/shell (FIFO ahead of clear's setTimeout) must NOT be claimed after a stopPropagation() click finishes.
    logged.length = 0
    btn.removeEventListener("click", onTargetClick)
    const stopOnly = (event: Event) => { event.stopPropagation() }
    btn.addEventListener("click", stopOnly)
    let timerEvtPrevented: boolean | null = null
    const timerDone = new Promise<void>(resolve => {
      setTimeout(() => {
        const timerErr = new window.ErrorEvent("error", { error: new Error("WINDOW_B_TIMER_ERR"), cancelable: true })
        window.dispatchEvent(timerErr)
        timerEvtPrevented = timerErr.defaultPrevented
        resolve()
      }, 0)
    })
    // Dispatch stopPropagation click synchronously AFTER queueing Window B's timer (so Window B's timer runs BEFORE clear's setTimeout).
    btn.dispatchEvent(new window.MouseEvent("click", { bubbles: true }))
    await timerDone
    btn.removeEventListener("click", stopOnly)
    assert.equal(timerEvtPrevented, false, "already-queued timer error after stopPropagation click must not be swallowed")
    assert.equal(logged.some(line => line.includes("window.Messages")), false, "already-queued timer error must not be attributed to Messages")
  } finally {
    btn.removeEventListener("click", onTargetClick)
    stopGuard()
    host.remove()
  }
})

test("window isolation: throwing cleanup on tab close or split toggle never unmounts healthy sibling tabs or loses their unsent text", async t => {
  const logged = captureConsoleErrors(t)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host, { onCaughtError: handleCaughtRootError })

  let healthyMounts = 0
  const HealthyTab = () => {
    useEffect(() => { healthyMounts += 1 }, [])
    return <div data-healthy-sibling-tab><input data-sibling-draft defaultValue="Initial" /></div>
  }
  const ThrowingUnmountTab = () => {
    useEffect(() => () => { throw new Error("SECRET_TAB_TEARDOWN_99") }, [])
    return <div data-throwing-tab>Throwing tab</div>
  }

  const roomKeep: WindowTab = { id: "tab-keep", kind: "room", title: "Keep Room", room: "room-keep" }
  const roomClose: WindowTab = { id: "tab-close", kind: "room", title: "Close Room", room: "room-close" }
  const extraRooms: WindowTab[] = [2, 3, 4].map(n => ({ id: `tab-extra-${n}`, kind: "room", title: `Room ${n}`, room: `room-${n}` }))
  const makeDesk = (tabs: readonly WindowTab[], activeTabId: string, arrangement?: WindowFrame["arrangement"]): Desk => {
    const seeded = openWindow(initialShellState(), tabs[0]!).desks[0]!
    const frame: WindowFrame = {
      ...seeded.windows[0]!,
      activeTabId,
      tabs: [...tabs],
      ...(arrangement ? { arrangement } : {}),
    }
    return {
      ...seeded,
      windows: [frame],
    }
  }

  const renderDesk = (desk: Desk) => (
    <div className="terminal-os">
      <Desktop
        favorites={emptyFavoriteEntries}
        favoriteActions={{} as never}
        apps={[]}
        openApp={noop}
        builtins={makeBuiltins()}
        desk={desk}
        active
        compact={false}
        actions={makeActions()}
        tabLabel={tab => String(tab.title ?? tab.id)}
        tabStatus={() => null}
        renderTab={tab => tab.id === roomClose.id ? <ThrowingUnmountTab /> : tab.id === roomKeep.id ? <HealthyTab /> : <div data-extra-tab={tab.id}>{String(tab.title ?? tab.id)}</div>}
      />
    </div>
  )

  try {
    // 1. Mount both Room tabs in one frame (visit roomClose then roomKeep so both stay mounted).
    await act(async () => { root.render(renderDesk(makeDesk([roomKeep, roomClose], roomClose.id))) })
    await act(async () => { root.render(renderDesk(makeDesk([roomKeep, roomClose], roomKeep.id))) })
    assert.equal(healthyMounts, 1)
    const draft = host.querySelector<HTMLInputElement>("[data-sibling-draft]")!
    draft.value = "Unsent sibling tab text"

    // 2. Close roomClose (its cleanup throws): roomKeep must stay mounted with unsent text intact and no fallback.
    await act(async () => { root.render(renderDesk(makeDesk([roomKeep], roomKeep.id))) })
    assert.equal(healthyMounts, 1, "closing a throwing sibling tab must never remount the healthy tab")
    assert.equal(Boolean(host.querySelector("[data-window-error-view='true']")), false, "frame must not show fallback when a closed tab's cleanup throws")
    assert.equal(host.querySelector<HTMLInputElement>("[data-sibling-draft]")?.value, "Unsent sibling tab text", "healthy sibling tab's unsent text must survive")
    assert.ok(logged.some(line => line.includes("window.Room")), "tab teardown throw must be logged")
    assert.equal(logged.some(line => line.includes("SECRET_TAB_TEARDOWN_99")), false, "tab teardown log must not leak content")

    // 3. LRU-evict roomClose (5th visited Room tab) while its cleanup throws: roomKeep stays mounted with unsent text intact.
    logged.length = 0
    const fiveTabs = [roomClose, roomKeep, ...extraRooms]
    await act(async () => { root.render(renderDesk(makeDesk(fiveTabs, roomClose.id))) })
    await act(async () => { root.render(renderDesk(makeDesk(fiveTabs, roomKeep.id))) })
    for (const extra of extraRooms) {
      await act(async () => { root.render(renderDesk(makeDesk(fiveTabs, extra.id))) })
    }
    assert.equal(healthyMounts, 1, "LRU-evicting a throwing Room tab must never remount healthy sibling Room tabs")
    assert.equal(Boolean(host.querySelector("[data-window-error-view='true']")), false, "LRU eviction teardown throw must not show frame fallback")
    assert.equal(host.querySelector<HTMLInputElement>("[data-sibling-draft]")?.value, "Unsent sibling tab text", "healthy sibling tab's unsent text must survive LRU eviction")

    // 4. Re-add roomClose in split view, then toggle split -> single-tab while roomClose unmounts and throws.
    logged.length = 0
    const splitDesk = makeDesk([roomKeep, roomClose], roomKeep.id, { kind: "columns", slots: [roomKeep.id, roomClose.id] })
    await act(async () => { root.render(renderDesk(splitDesk)) })
    await act(async () => { root.render(renderDesk(makeDesk([roomKeep], roomKeep.id))) })
    assert.equal(Boolean(host.querySelector("[data-window-error-view='true']")), false, "toggling split -> single while a tab's cleanup throws must not trap the frame on fallback")
    assert.ok(host.querySelector("[data-healthy-sibling-tab]"), "healthy tab must remain shown after split -> single teardown throw")
    assert.equal(logged.some(line => line.includes("SECRET_TAB_TEARDOWN_99")), false)
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("window isolation: WindowView header throw shows recovery fallback instead of vanishing silently", async t => {
  const logged = captureConsoleErrors(t)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host, { onCaughtError: handleCaughtRootError })

  let headerShouldThrow = true
  const brokenTab: WindowTab = { id: "tab-hdr-broken", kind: "room", title: "Broken Room", room: "room-hdr-broken" }
  const { desk, healthyId } = makeTwoWindowDesk(brokenTab, makeTab("settings", "tab-hdr-healthy"))
  const renderDesk = () => (
    <div className="terminal-os">
      <Desktop
        favorites={emptyFavoriteEntries}
        favoriteActions={{} as never}
        apps={[]}
        openApp={noop}
        builtins={makeBuiltins()}
        desk={desk}
        active
        compact={false}
        actions={makeActions()}
        tabLabel={tab => {
          if (tab.room === "room-hdr-broken" && headerShouldThrow) throw new Error("SECRET_HEADER_ERR_42")
          return String(tab.title ?? tab.id)
        }}
        tabStatus={() => null}
        renderTab={tab => tab.id === healthyId ? <div data-healthy-win>Settings alive</div> : <div data-recovered-win>Room alive</div>}
      />
    </div>
  )

  try {
    await act(async () => { root.render(renderDesk()) })
    const fallback = host.querySelector<HTMLElement>("[data-window-error-view='true']")
    assert.ok(fallback, "WindowView throw outside tab boundary must show fallback instead of rendering null")
    assert.equal(fallback.querySelector("[data-window-error]")?.textContent, "Room could not be shown.")
    assert.ok(host.querySelector("[data-healthy-win]"), "sibling window must stay alive")
    assert.ok(logged.some(line => line.includes("window.Room")))
    assert.equal(logged.some(line => line.includes("SECRET_HEADER_ERR_42")), false)

    headerShouldThrow = false
    await act(async () => { fallback.querySelector<HTMLButtonElement>("[data-action='reopen-failed-window']")!.click() })
    assert.equal(Boolean(host.querySelector("[data-window-error-view='true']")), false)
    assert.ok(host.querySelector("[data-recovered-win]"), "Open again must recover the window frame")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})
