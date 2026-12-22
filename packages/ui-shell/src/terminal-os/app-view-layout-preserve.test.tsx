// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { cleanup, render } from "@testing-library/react"
import type { WindowFrame, WindowTab } from "@chariox/terminal-os-model"

import { appViewStyles } from "./programs/app-view-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { WindowView, type WindowActions } from "./window-view.js"

test.afterEach(cleanup)

function makeActions(): WindowActions {
  return {
    popOutWindow: () => {},
    setFloatRect: () => {},
    focusWindow: () => {},
    selectTab: () => {},
    closeTab: () => {},
    closeWindow: () => {},
    maximizeWindow: () => {},
    minimizeWindow: () => {},
    arrangeTabs: () => {},
  }
}

test("Row 1444: phone and app-view CSS hide inactive App views with visibility:hidden instead of display:none", () => {
  assert.match(phoneShellStyles, /\.window-frame\[hidden\]:not\(\[data-has-app-view\]\)/)
  assert.match(phoneShellStyles, /\.window-frame\[data-has-app-view\]\[hidden\]\s*\{[^}]*visibility:\s*hidden/)
  assert.match(appViewStyles, /\.window-frame\[data-has-app-view\]\[hidden\]\s*\{[^}]*visibility:\s*hidden/)
  assert.match(appViewStyles, /\.window-body\[data-app-view-panel\]\[hidden\][\s\S]*visibility:\s*hidden/)
  assert.match(appViewStyles, /\.tab-subwindow\[data-app-view-panel\]\[hidden\][\s\S]*visibility:\s*hidden/)
  assert.match(appViewStyles, /\.tab-subwindow-column\[data-app-view-panel\]\[hidden\][\s\S]*visibility:\s*hidden/)
  assert.match(appViewStyles, /\[data-put-away-tab\]\[data-app-view-panel\]\[hidden\][\s\S]*visibility:\s*hidden/)
  assert.match(appViewStyles, /\.app-view-loading-overlay\s*\{[^}]*color-mix\(in srgb,\s*var\(--panel\)\s*99%,\s*transparent\)/, "a fully opaque overlay would let Chromium throttle the App before its first paint")
})

test("Row 1444: hidden phone App-view frame and inactive App-view tab omit display:none", () => {
  const sheetsTab: WindowTab = { id: "tab-sheets", kind: "app-view", title: "Sheets", kernel: "phone-a", installationId: "inst-sheets", appId: "chariox.sheets" }
  const mailTab: WindowTab = { id: "tab-mail", kind: "app-view", title: "Mail", kernel: "phone-a", installationId: "inst-mail", appId: "chariox.mail" }
  const baseProps = {
    phone: true,
    activeMachineId: "phone-a",
    placed: { id: "win-1", rect: { x: 0, y: 0, w: 1, h: 1 }, z: 1 },
    deskActive: true,
    actions: makeActions(),
    renderTab: (tab: WindowTab) => <div data-rendered-app={tab.id}>{String(tab.title)}</div>,
    tabStatus: () => null,
    tabLabel: (tab: WindowTab) => String(tab.title),
    beginSwap: () => {},
    tabDrag: { view: null, begin: () => {}, consumeClick: () => false },
  }
  const sheetsActive: WindowFrame = {
    id: "win-1",
    kind: "app-view",
    title: "Sheets",
    tabs: [sheetsTab, mailTab],
    activeTabId: "tab-sheets",
  }
  const mailActive: WindowFrame = {
    ...sheetsActive,
    title: "Mail",
    activeTabId: "tab-mail",
  }

  // Open Sheets first, then switch to Mail and hide the frame (simulating Home / app switch).
  const { container, rerender } = render(<WindowView {...baseProps} hidden={false} focused frame={sheetsActive} />)
  rerender(<WindowView {...baseProps} hidden focused={false} frame={mailActive} />)

  const section = container.querySelector<HTMLElement>("[data-window-id='win-1']")
  assert.ok(section, "window frame mounted")
  assert.equal(section.hasAttribute("data-has-app-view"), true)
  assert.notEqual(section.style.display, "none", "hidden App-view frame must not set display:none")

  const sheetsPanel = container.querySelector<HTMLElement>("[aria-label='Sheets']")
  assert.ok(sheetsPanel, "visited Sheets tab panel stays mounted when switching to Mail")
  assert.equal(sheetsPanel.hasAttribute("data-app-view-panel"), true)
  assert.notEqual(sheetsPanel.style.display, "none", "inactive Sheets tab panel must not set display:none")
})

test("Row 1444: desktop split-tab put-away App view preserves layout instead of collapsing to display:none", () => {
  const sheetsTab: WindowTab = { id: "tab-sheets", kind: "app-view", title: "Sheets", kernel: "machine-a", installationId: "inst-sheets", appId: "chariox.sheets" }
  const mailTab: WindowTab = { id: "tab-mail", kind: "app-view", title: "Mail", kernel: "machine-a", installationId: "inst-mail", appId: "chariox.mail" }
  const notesTab: WindowTab = { id: "tab-notes", kind: "blank", title: "Notes", kernel: "machine-b" }
  const frame: WindowFrame = {
    id: "win-split",
    kind: "blank",
    title: "Notes",
    tabs: [sheetsTab, notesTab, mailTab],
    activeTabId: "tab-notes",
    tabArrangement: { preset: "2-vertical", left: 1, right: 1, slots: ["tab-sheets", "tab-notes"] },
  }

  const { container } = render(
    <WindowView
      phone={false}
      hidden={false}
      activeMachineId="machine-b"
      frame={frame}
      placed={{ id: "win-split", rect: { x: 0, y: 0, w: 1, h: 1 }, z: 1 }}
      deskActive
      focused
      actions={makeActions()}
      renderTab={tab => <div data-rendered-app={tab.id}>{String(tab.title)}</div>}
      tabStatus={() => null}
      tabLabel={tab => String(tab.title)}
      beginSwap={() => {}}
      tabDrag={{ view: null, begin: () => {}, consumeClick: () => false }}
    />,
  )

  const sheetsSubwindow = container.querySelector<HTMLElement>("section.tab-subwindow[aria-label='Sheets']")
  assert.ok(sheetsSubwindow, "put-away split Sheets subwindow stays mounted")
  assert.equal(sheetsSubwindow.hidden, true, "Sheets belongs to the other machine, so it is put away")
  assert.equal(sheetsSubwindow.hasAttribute("data-app-view-panel"), true, "split Sheets subwindow marks data-app-view-panel")
  assert.notEqual(sheetsSubwindow.style.display, "none", "put-away split Sheets subwindow must not set display:none")
  const col = sheetsSubwindow.closest<HTMLElement>(".tab-subwindow-column")
  assert.ok(col, "split column present")
  assert.equal(col.hidden, true, "the column that holds only put-away Sheets is hidden")
  assert.notEqual(col.style.display, "none", "split column holding put-away Sheets must not set display:none")

  const mail = container.querySelector<HTMLElement>("[data-put-away-tab='tab-mail']")
  assert.ok(mail, "a put-away App outside the split stays mounted")
  assert.equal(mail.hidden, true)
  assert.equal(mail.hasAttribute("data-app-view-panel"), true)
  assert.notEqual(mail.style.display, "none", "a put-away App outside the split must not set display:none")
})

test("Row 1444: a hidden window without an App still uses display:none", () => {
  const frame: WindowFrame = { id: "win-blank", kind: "blank", title: "Notes", tabs: [{ id: "tab-blank", kind: "blank", title: "Notes" }], activeTabId: "tab-blank" }
  // The phone hides such a window in its stylesheet, the desktop on the element.
  const { container } = render(
    <WindowView
      phone={false}
      hidden
      activeMachineId="machine-a"
      frame={frame}
      placed={{ id: "win-blank", rect: { x: 0, y: 0, w: 1, h: 1 }, z: 2 }}
      deskActive
      focused={false}
      actions={makeActions()}
      renderTab={tab => <div data-rendered={tab.id}>{String(tab.title)}</div>}
      tabStatus={() => null}
      tabLabel={tab => String(tab.title)}
      beginSwap={() => {}}
      tabDrag={{ view: null, begin: () => {}, consumeClick: () => false }}
    />,
  )
  const section = container.querySelector<HTMLElement>("[data-window-id='win-blank']")
  assert.ok(section)
  assert.equal(section.hasAttribute("data-has-app-view"), false)
  assert.equal(section.style.display, "none")
})

test("Row 1444: hiding a split window keeps the layout of an App tab that was never the selected one", () => {
  const sheetsTab: WindowTab = { id: "tab-sheets", kind: "app-view", title: "Sheets", kernelId: "machine-a", installationId: "inst-sheets", appId: "chariox.sheets" }
  const notesTab: WindowTab = { id: "tab-notes", kind: "blank", title: "Notes", kernelId: "machine-a" }
  const stacked: WindowFrame = { id: "win-split", kind: "blank", title: "Notes", tabs: [sheetsTab, notesTab], activeTabId: "tab-notes" }
  const split: WindowFrame = { ...stacked, tabArrangement: { preset: "2-vertical", left: 1, right: 1, slots: ["tab-sheets", "tab-notes"] } }
  const props = {
    phone: false,
    activeMachineId: "machine-a",
    placed: { id: "win-split", rect: { x: 0, y: 0, w: 1, h: 1 }, z: 1 },
    deskActive: true,
    actions: makeActions(),
    renderTab: (tab: WindowTab) => <div data-rendered-app={tab.id}>{String(tab.title)}</div>,
    tabStatus: () => null,
    tabLabel: (tab: WindowTab) => String(tab.title),
    beginSwap: () => {},
    tabDrag: { view: null, begin: () => {}, consumeClick: () => false },
  }
  const { container, rerender, unmount } = render(<WindowView {...props} hidden={false} focused frame={split} />)
  assert.ok(container.querySelector("[data-rendered-app='tab-sheets']"), "the split shows Sheets")
  rerender(<WindowView {...props} hidden focused={false} frame={split} />)
  const section = container.querySelector<HTMLElement>("[data-window-id='win-split']")!
  assert.notEqual(section.style.display, "none", "the hidden split window must not collapse its App")
  assert.equal(section.hasAttribute("data-has-app-view"), true)
  assert.equal(section.style.zIndex, "-1", "it moves behind the visible windows")
  unmount()

  // Without the split, the App tab was never drawn: there is no layout to keep.
  const plain = render(<WindowView {...props} hidden focused={false} frame={stacked} />)
  assert.equal(plain.container.querySelector<HTMLElement>("[data-window-id='win-split']")!.style.display, "none")
})
