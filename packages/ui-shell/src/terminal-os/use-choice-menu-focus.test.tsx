// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import { useChoiceMenu } from "./use-choice-menu.js"

function setup(t: TestContext) {
  const scope = globalThis as unknown as Record<string, unknown>
  const prevAct = scope.IS_REACT_ACT_ENVIRONMENT
  scope.IS_REACT_ACT_ENVIRONMENT = true
  const host = document.createElement("div")
  host.className = "shell"
  const mount = document.createElement("div")
  host.append(mount)
  document.body.append(host)
  const root = createRoot(mount)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    scope.IS_REACT_ACT_ENVIRONMENT = prevAct
  })
  return { host, root }
}

function MenuHarness({ open, opener, onClose }: { readonly open: boolean; readonly opener: HTMLElement | null; readonly onClose: () => void }) {
  const panel = useRef<HTMLDivElement>(null)
  useChoiceMenu(open ? opener : null, panel, onClose)
  if (!open) return null
  return (
    <div ref={panel} className="provider-menu" role="menu" tabIndex={-1}>
      <button type="button" role="menuitem">Alpha</button>
    </div>
  )
}

test("row 2384: closing a menu while another phone sheet is leaving or inert restores focus to its opener", async t => {
  const cases = [
    {
      name: "leaving [data-phone-sheet] directly",
      mount: (host: HTMLElement) => {
        const sheet = document.createElement("div")
        sheet.setAttribute("data-phone-sheet", "")
        sheet.setAttribute("data-leaving", "")
        host.append(sheet)
        return sheet
      },
    },
    {
      name: "leaving .shell-overlay ancestor wrapping [aria-modal='true'][data-phone-sheet]",
      mount: (host: HTMLElement) => {
        const layer = document.createElement("div")
        layer.className = "shell-overlay"
        layer.setAttribute("data-leaving", "")
        layer.innerHTML = '<div role="dialog" aria-modal="true" data-phone-sheet></div>'
        host.append(layer)
        return layer
      },
    },
    {
      name: "inert [data-phone-sheet] via DOM property",
      mount: (host: HTMLElement) => {
        const sheet = document.createElement("div")
        sheet.setAttribute("data-phone-sheet", "")
        sheet.inert = true
        host.append(sheet)
        return sheet
      },
    },
    {
      name: "inert ancestor wrapping [data-phone-sheet]",
      mount: (host: HTMLElement) => {
        const layer = document.createElement("div")
        layer.className = "shell-overlay"
        layer.inert = true
        layer.innerHTML = '<div role="dialog" aria-modal="true" data-phone-sheet></div>'
        host.append(layer)
        return layer
      },
    },
    {
      name: "hidden leaving overlay wrapping [data-phone-sheet]",
      mount: (host: HTMLElement) => {
        const layer = document.createElement("div")
        layer.className = "shell-overlay"
        layer.hidden = true
        layer.innerHTML = '<div role="dialog" aria-modal="true" data-phone-sheet></div>'
        host.append(layer)
        return layer
      },
    },
  ]

  for (const item of cases) {
    const { host, root } = setup(t)
    const opener = document.createElement("button")
    opener.type = "button"
    opener.textContent = "Group by"
    host.append(opener)
    const leaving = item.mount(host)
    const render = (open: boolean) => act(async () => {
      root.render(<MenuHarness open={open} opener={opener} onClose={() => {}} />)
    })
    await render(true)
    assert.notEqual(document.activeElement, opener, `${item.name}: open menu takes focus`)
    await render(false)
    assert.equal(document.activeElement, opener, `${item.name}: closing menu restores focus to opener`)
    leaving.remove()
  }
})

test("row 2384: closing a menu does not steal focus back when an active modal is open outside its opener", async t => {
  const { host, root } = setup(t)
  const opener = document.createElement("button")
  opener.type = "button"
  opener.textContent = "Filter"
  host.append(opener)
  const activeLayer = document.createElement("div")
  activeLayer.className = "shell-overlay"
  activeLayer.innerHTML = '<div role="dialog" aria-modal="true" data-phone-sheet></div>'
  host.append(activeLayer)

  const render = (open: boolean) => act(async () => {
    root.render(<MenuHarness open={open} opener={opener} onClose={() => {}} />)
  })
  await render(true)
  await render(false)
  assert.notEqual(document.activeElement, opener, "an active modal outside the opener keeps focus from returning behind it")
})

test("row 2384: closing a submenu inside an active sheet while a later sibling sheet is leaving restores focus to the submenu opener", async t => {
  const { host, root } = setup(t)
  const activeSheet = document.createElement("div")
  activeSheet.setAttribute("data-phone-sheet", "")
  const opener = document.createElement("button")
  opener.type = "button"
  opener.textContent = "Model"
  activeSheet.append(opener)
  host.append(activeSheet)

  const leavingSheet = document.createElement("div")
  leavingSheet.setAttribute("data-phone-sheet", "")
  leavingSheet.setAttribute("data-leaving", "")
  leavingSheet.inert = true
  host.append(leavingSheet)

  const render = (open: boolean) => act(async () => {
    root.render(<MenuHarness open={open} opener={opener} onClose={() => {}} />)
  })
  await render(true)
  await render(false)
  assert.equal(document.activeElement, opener, "focus returns to the opener inside the active parent sheet")
})

test("row 2384: pressing Escape closes a menu while another overlay modal is still leaving", async t => {
  const { host, root } = setup(t)
  const opener = document.createElement("button")
  opener.type = "button"
  opener.textContent = "Filter"
  host.append(opener)

  const leavingLayer = document.createElement("div")
  leavingLayer.className = "shell-overlay"
  leavingLayer.setAttribute("data-leaving", "")
  leavingLayer.inert = true
  leavingLayer.innerHTML = '<div role="dialog" aria-modal="true" data-phone-sheet></div>'
  host.append(leavingLayer)

  let closed = 0
  await act(async () => {
    root.render(<MenuHarness open={true} opener={opener} onClose={() => { closed += 1 }} />)
  })
  await act(async () => {
    document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  assert.equal(closed, 1, "Escape dismisses the open menu even while another overlay modal is leaving")
  assert.equal(document.activeElement, opener, "Escape returns focus to the opener")
})
