// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, type ComponentProps } from "react"
import { createRoot } from "react-dom/client"
import { PhoneBrowserPages } from "../kernel-browser/phone-browser-pages.js"

test("row 1928: a put-away Browser gets no header of its own, so its web page keeps its size", async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  const nothing = () => {}
  const controller = { current: null, tabs: [], closing: new Set<string>(), busy: false, agentIn: () => null } as unknown as ComponentProps<typeof PhoneBrowserPages>["controller"]
  const host = document.createElement("div"), root = createRoot(host)
  document.body.append(host)
  const show = (open: boolean, controls = open) => act(async () => root.render(<div className="shell">
    <div className="phone-bar-host">{controls ? <div className="phone-controls" /> : null}</div>
    <section data-window-id="w" data-focused={open} hidden={!open} inert={!open}><section className="kernel-browser-window">
      <PhoneBrowserPages addressRef={{ current: null }} url="https://example.com" editing={false} loading={false} headerAvailable controller={controller} historyAvailable={false} session={null} label={() => "Example"} onUrlChange={nothing} onUrlFocus={nothing} onUrlBlur={nothing} onSubmit={nothing} onHistory={nothing} onReload={nothing} onNewTab={nothing} onSelectTab={nothing} onCloseTab={nothing} />
    </section></section>
  </div>))
  const header = () => [host.querySelector(".phone-browser-inline-header") !== null, host.querySelector<HTMLElement>(".kernel-browser-window")!.dataset.inlineHeader ?? null]
  await show(true)
  assert.deepEqual(header(), [false, null], "the address bar stands in the controls of the phone")
  await show(false)
  assert.deepEqual(header(), [false, null], "on the Desk")
  await show(true)
  assert.deepEqual(header(), [false, null], "back again")
  assert.ok(host.querySelector(".phone-controls .phone-browser-url-blob"))
  await show(true, false)
  assert.deepEqual(header(), [true, "true"], "a Browser that is shown without the phone's controls keeps its own header")
  await act(async () => root.unmount())
  host.remove()
})
