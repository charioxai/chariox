// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, useEffect, useLayoutEffect } from "react"
import { createRoot } from "react-dom/client"
import PhoneSheetControls from "./phone-sheet-controls.js"

function setupPhoneShell(t: TestContext) {
  const win = window as unknown as Record<string, unknown>
  const names = ["Node", "HTMLElement", "Element", "MutationObserver", "IS_REACT_ACT_ENVIRONMENT"] as const
  const scope = globalThis as unknown as Record<string, unknown>
  const before = names.map(name => scope[name])
  for (const name of names) scope[name] = name === "IS_REACT_ACT_ENVIRONMENT" ? true : win[name]
  const page = document.createElement("div")
  page.className = "terminal-os"
  page.innerHTML = '<div class="shell" data-phone-window="true"></div>'
  document.body.append(page)
  const shell = page.firstElementChild as HTMLElement
  const host = document.createElement("div")
  shell.append(host)
  const root = createRoot(host)
  const origRaf = window.requestAnimationFrame
  const origCancel = window.cancelAnimationFrame
  t.after(async () => {
    await act(async () => root.unmount())
    window.requestAnimationFrame = origRaf
    window.cancelAnimationFrame = origCancel
    page.remove()
    names.forEach((name, index) => { scope[name] = before[index] })
  })
  return { shell, root }
}

test("row 2276: closing a deferred-focus nested phone sheet before its first animation frame restores focus to its opener", async t => {
  const { shell, root } = setupPhoneShell(t)
  const frames: Array<() => void> = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { frames.push(() => cb(16)); return frames.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = (() => {}) as typeof window.cancelAnimationFrame

  const outer = document.createElement("section")
  outer.tabIndex = -1
  shell.append(outer)
  outer.focus()
  assert.equal(document.activeElement === outer, true)

  let openerButton: HTMLButtonElement | null = null
  const renderSheets = (childOpen: boolean) => act(async () => {
    root.render(<>
      <div className="provider-menu" role="menu">
        <PhoneSheetControls back={() => {}} opener={outer} deferFocus />
        <button type="button" data-action="http-trigger" ref={el => { openerButton = el }}>HTTP</button>
      </div>
      {childOpen ? (
        <div className="provider-menu" role="dialog">
          <PhoneSheetControls back={() => {}} opener={openerButton} deferFocus />
        </div>
      ) : null}
    </>)
  })

  await renderSheets(false)
  await renderSheets(true)
  assert.equal(document.activeElement === outer, true)
  await renderSheets(false)
  assert.equal(document.activeElement === openerButton, true, `opener button keeps focus after nested sheet closes (got ${document.activeElement?.tagName} data-action=${document.activeElement?.getAttribute("data-action")})`)
  for (const run of frames) run()
  assert.equal(document.activeElement === openerButton, true, "queued parent sheet rAF does not steal focus from opener")
})

test("row 2276: closing a phone sheet in the same render that mounts an autoFocus field leaves focus on the new field", async t => {
  const { shell, root } = setupPhoneShell(t)
  const opener = document.createElement("button")
  opener.type = "button"
  opener.textContent = "Open"
  shell.append(opener)
  opener.focus()

  let field: HTMLInputElement | null = null
  const renderState = (sheetOpen: boolean, fieldOpen: boolean) => act(async () => {
    root.render(<>
      {sheetOpen ? (
        <div className="provider-menu" role="menu">
          <PhoneSheetControls back={() => {}} opener={opener} />
          <button type="button">Choice</button>
        </div>
      ) : null}
      {fieldOpen ? <input type="text" autoFocus ref={el => { field = el }} /> : null}
    </>)
  })

  await renderState(true, false)
  assert.equal(document.activeElement === opener, false, "open sheet took focus")
  await renderState(false, true)
  assert.ok(field, "new autoFocus field mounted")
  assert.equal(document.activeElement === field, true, "newly mounted autoFocus field keeps focus when sheet closes in the same commit")
})

test("row 2276: closing a nested deferred-focus sheet while the parent sheet mounts an autoFocus field leaves focus on the new field", async t => {
  const { shell, root } = setupPhoneShell(t)
  window.requestAnimationFrame = ((_cb: FrameRequestCallback) => 1) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = (() => {}) as typeof window.cancelAnimationFrame

  const outer = document.createElement("section")
  outer.tabIndex = -1
  shell.append(outer)
  outer.focus()

  let openerButton: HTMLButtonElement | null = null
  let field: HTMLInputElement | null = null
  const renderState = (childOpen: boolean, fieldOpen: boolean) => act(async () => {
    root.render(<>
      <div className="provider-menu" role="menu">
        <PhoneSheetControls back={() => {}} opener={outer} deferFocus />
        <button type="button" data-action="http-trigger" ref={el => { openerButton = el }}>HTTP</button>
        {fieldOpen ? <input type="text" autoFocus ref={el => { field = el }} /> : null}
      </div>
      {childOpen ? (
        <div className="provider-menu" role="dialog">
          <PhoneSheetControls back={() => {}} opener={openerButton} deferFocus />
        </div>
      ) : null}
    </>)
  })

  await renderState(false, false)
  await renderState(true, false)
  await renderState(false, true)
  assert.ok(field, "new autoFocus field mounted in parent sheet")
  assert.equal(document.activeElement === field, true, "newly mounted autoFocus field inside parent sheet keeps focus")
})

test("row 2276: changing a mounted parent sheet's opener prop in the same commit a nested deferred-focus sheet closes still restores child opener focus", async t => {
  const { shell, root } = setupPhoneShell(t)
  window.requestAnimationFrame = ((_cb: FrameRequestCallback) => 1) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = (() => {}) as typeof window.cancelAnimationFrame

  const outer1 = document.createElement("section")
  outer1.tabIndex = -1
  const outer2 = document.createElement("section")
  outer2.tabIndex = -1
  shell.append(outer1, outer2)
  outer1.focus()

  let openerButton: HTMLButtonElement | null = null
  const renderSheets = (parentOpener: HTMLElement, childOpen: boolean) => act(async () => {
    root.render(<>
      <div className="provider-menu" role="menu">
        <PhoneSheetControls back={() => {}} opener={parentOpener} deferFocus />
        <button type="button" data-action="http-trigger" ref={el => { openerButton = el }}>HTTP</button>
      </div>
      {childOpen ? (
        <div className="provider-menu" role="dialog">
          <PhoneSheetControls back={() => {}} opener={openerButton} deferFocus />
        </div>
      ) : null}
    </>)
  })

  await renderSheets(outer1, false)
  await renderSheets(outer1, true)
  await renderSheets(outer2, false)
  assert.equal(document.activeElement === openerButton, true, "child opener keeps focus even when parent sheet's opener prop changes in the same commit")
})

test("row 2276: closing a phone sheet while a replacement deferFocus sheet opens in the same commit does not trigger Frame-1 focus inside the new sheet", async t => {
  const { shell, root } = setupPhoneShell(t)
  window.requestAnimationFrame = ((_cb: FrameRequestCallback) => 1) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = (() => {}) as typeof window.cancelAnimationFrame

  const opener = document.createElement("button")
  opener.type = "button"
  opener.textContent = "More"
  shell.append(opener)
  opener.focus()

  let replacement: HTMLDivElement | null = null
  const renderPanel = (panel: "menu" | "confirm") => act(async () => {
    root.render(panel === "menu" ? (
      <div key="menu" className="provider-menu" role="menu">
        <PhoneSheetControls back={() => {}} opener={opener} />
        <button type="button">Delete</button>
      </div>
    ) : (
      <div key="confirm" className="app-popup" role="dialog" ref={el => { replacement = el }}>
        <PhoneSheetControls back={() => {}} opener={opener} deferFocus />
        <button type="button" data-autofocus>Cancel</button>
      </div>
    ))
  })

  await renderPanel("menu")
  await renderPanel("confirm")
  assert.ok(replacement, "replacement sheet mounted")
  assert.equal((replacement as HTMLDivElement).contains(document.activeElement), false, "closing old sheet does not steal Frame-1 focus into deferred replacement sheet")
})

test("row 2578: parent deferFocus rAF firing between child unmount commit and passive cleanup does not steal focus from opener", async t => {
  const { shell, root } = setupPhoneShell(t)
  const frames: Array<() => void> = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { frames.push(() => cb(16)); return frames.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = (() => {}) as typeof window.cancelAnimationFrame

  const outer = document.createElement("section")
  outer.tabIndex = -1
  shell.append(outer)
  outer.focus()
  assert.equal(document.activeElement === outer, true)

  let parentFrameFiredInWindow = false
  let resolvePassive!: () => void
  const passiveDone = new Promise<void>(resolve => { resolvePassive = resolve })
  function CommitWindowProbe({ onPostCommit, onPassive }: { onPostCommit: () => void; onPassive: () => void }) {
    useLayoutEffect(() => () => { queueMicrotask(onPostCommit) }, [onPostCommit])
    useEffect(() => () => { onPassive() }, [onPassive])
    return null
  }

  let openerButton: HTMLButtonElement | null = null
  const flushParentFrame = () => {
    // Runs in the microtask immediately after commitRoot/resetAfterCommit,
    // strictly before React's scheduled passive useEffect cleanup flushes.
    if (frames.length > 0 && !parentFrameFiredInWindow) {
      parentFrameFiredInWindow = true
      frames[0]!()
    }
  }
  const tree = (childOpen: boolean) => <>
    <div className="provider-menu" role="menu">
      <PhoneSheetControls back={() => {}} opener={outer} deferFocus />
      <button type="button" data-action="http-trigger" ref={el => { openerButton = el }}>HTTP</button>
    </div>
    {childOpen ? (
      <div className="provider-menu" role="dialog">
        <PhoneSheetControls back={() => {}} opener={openerButton} deferFocus />
        <CommitWindowProbe onPostCommit={flushParentFrame} onPassive={resolvePassive} />
      </div>
    ) : null}
  </>

  await act(async () => { root.render(tree(false)) })
  assert.equal(frames.length, 1, "parent sheet queued its deferFocus rAF")
  await act(async () => { root.render(tree(true)) })
  assert.equal(document.activeElement === outer, true)

  // Commit child unmount outside act() so React schedules passive effects asynchronously
  // like a real browser, exposing the commit-to-passive-effect window where parent rAF fires.
  const scope = globalThis as unknown as Record<string, unknown>
  scope.IS_REACT_ACT_ENVIRONMENT = false
  try {
    root.render(tree(false))
    await passiveDone
  } finally {
    scope.IS_REACT_ACT_ENVIRONMENT = true
  }
  assert.equal(parentFrameFiredInWindow, true, "test hit the commit-to-passive-effect rAF window")
  assert.equal(
    document.activeElement === openerButton,
    true,
    `opener button must receive focus instead of parent Back button (got ${document.activeElement?.tagName} data-action=${document.activeElement?.getAttribute("data-action")} data-sheet-back=${document.activeElement?.hasAttribute("data-sheet-back")})`,
  )
})

test("row 2578: when parent deferFocus rAF yields to a closing child whose opener is disabled before passive cleanup, parent still receives fallback focus", async t => {
  const { shell, root } = setupPhoneShell(t)
  const frames: Array<() => void> = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { frames.push(() => cb(16)); return frames.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = (() => {}) as typeof window.cancelAnimationFrame

  const outer = document.createElement("section")
  outer.tabIndex = -1
  shell.append(outer)
  outer.focus()

  let parentSheet: HTMLDivElement | null = null
  let openerButton: HTMLButtonElement | null = null
  let fired = false
  let resolvePassive!: () => void
  const passiveDone = new Promise<void>(resolve => { resolvePassive = resolve })
  function CommitWindowProbe({ onPostCommit, onPassive }: { onPostCommit: () => void; onPassive: () => void }) {
    useLayoutEffect(() => () => { queueMicrotask(onPostCommit) }, [onPostCommit])
    useEffect(() => () => { onPassive() }, [onPassive])
    return null
  }
  const flushParentFrame = () => {
    if (frames.length > 0 && !fired) {
      fired = true
      frames[0]!()
      // Simulate opener disappearing after parent rAF yielded and before passive cleanup runs.
      openerButton?.remove()
    }
  }
  const tree = (childOpen: boolean) => <>
    <div className="provider-menu" role="menu" ref={el => { parentSheet = el }}>
      <PhoneSheetControls back={() => {}} opener={outer} deferFocus />
      <button type="button" data-action="http-trigger" ref={el => { openerButton = el }}>HTTP</button>
    </div>
    {childOpen ? (
      <div className="provider-menu" role="dialog">
        <PhoneSheetControls back={() => {}} opener={openerButton} deferFocus />
        <CommitWindowProbe onPostCommit={flushParentFrame} onPassive={resolvePassive} />
      </div>
    ) : null}
  </>

  await act(async () => { root.render(tree(false)) })
  await act(async () => { root.render(tree(true)) })
  const scope = globalThis as unknown as Record<string, unknown>
  scope.IS_REACT_ACT_ENVIRONMENT = false
  try {
    root.render(tree(false))
    await passiveDone
  } finally {
    scope.IS_REACT_ACT_ENVIRONMENT = true
  }
  assert.equal(fired, true)
  assert.equal(parentSheet!.contains(document.activeElement), true, "parent sheet receives fallback focus when opener disappeared after yield")
})
