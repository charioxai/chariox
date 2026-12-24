// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { cleanup, fireEvent, render } from "@testing-library/react"

import { FilesLayouts } from "./files-toolbar.js"

test.afterEach(cleanup)

const offered = (container: HTMLElement) => [...container.querySelectorAll("[data-files-mode]")].map(button => [button.getAttribute("data-files-mode"), button.getAttribute("aria-selected")])
const nothing = () => {}

test("the phone's Files menu offers list and icons, not the columns it cannot draw", () => {
  const chosen: string[] = []
  const phone = render(<FilesLayouts phone view="finder" mode="columns" setView={nothing} setMode={mode => chosen.push(mode)} />)
  assert.deepEqual(offered(phone.container), [["list", "true"], ["icons", "false"]], "a folder set to columns is drawn as a list on the phone")
  fireEvent.click(phone.container.querySelector("[data-files-mode='icons']")!)
  assert.deepEqual(chosen, ["icons"])
  phone.rerender(<FilesLayouts phone view="finder" mode="icons" setView={nothing} setMode={nothing} />)
  assert.deepEqual(offered(phone.container), [["list", "false"], ["icons", "true"]])
  phone.unmount()

  const desk = render(<FilesLayouts view="finder" mode="columns" setView={nothing} setMode={nothing} />)
  assert.deepEqual(offered(desk.container), [["columns", "true"], ["list", "false"], ["icons", "false"]])
})
