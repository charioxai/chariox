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

test("row 2276: closing a choice menu does not focus an inert or out-of-reach opener behind a newly opened sheet", async t => {
  const cases = [
    {
      name: "ancestor marked inert via DOM property",
      hide: (container: HTMLElement) => { container.inert = true },
    },
    {
      name: "ancestor marked inert via HTML attribute",
      hide: (container: HTMLElement) => { container.setAttribute("inert", "") },
    },
    {
      name: "ancestor marked data-shell-locked",
      hide: (container: HTMLElement) => { container.setAttribute("data-shell-locked", "") },
    },
    {
      name: "ancestor marked data-out-of-view",
      hide: (container: HTMLElement) => { container.setAttribute("data-out-of-view", "") },
    },
  ]

  for (const item of cases) {
    const { host, root } = setup(t)
    const sheetBehind = document.createElement("div")
    const opener = document.createElement("button")
    opener.type = "button"
    opener.textContent = "Model"
    sheetBehind.append(opener)
    host.append(sheetBehind)

    const render = (open: boolean) => act(async () => {
      root.render(<MenuHarness open={open} opener={opener} onClose={() => {}} />)
    })

    await render(true)
    assert.notEqual(document.activeElement, opener, `${item.name}: open menu takes focus`)

    // A newly opened sheet marks the previous sheet inert/out-of-reach as the menu closes.
    item.hide(sheetBehind)
    await render(false)
    assert.notEqual(document.activeElement, opener, `${item.name}: closing menu must not focus opener behind newly opened sheet`)
  }
})

test("row 2276: closing a choice menu still restores focus when the opener remains interactive", async t => {
  const { host, root } = setup(t)
  const opener = document.createElement("button")
  opener.type = "button"
  opener.textContent = "Model"
  host.append(opener)

  const render = (open: boolean) => act(async () => {
    root.render(<MenuHarness open={open} opener={opener} onClose={() => {}} />)
  })

  await render(true)
  assert.notEqual(document.activeElement, opener)
  await render(false)
  assert.equal(document.activeElement, opener)
})
