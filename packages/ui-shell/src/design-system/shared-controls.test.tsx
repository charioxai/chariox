// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { ReactElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { ActionButton } from "./ActionButton.js"
import { Checkbox } from "./Checkbox.js"
import { MenuChoice } from "./MenuChoice.js"
import { NavRowButton } from "./NavRowButton.js"
import { OpenArea } from "./OpenArea.js"
import { SelectField } from "./SelectField.js"
import { Slider } from "./Slider.js"
import { SteadyLabel } from "./SteadyLabel.js"
import { Switch } from "./Switch.js"
import { TextAreaField } from "./TextAreaField.js"
import { TextField } from "./TextField.js"
import { ToolbarButton } from "./ToolbarButton.js"

const drawn = (control: ReactElement) => renderToStaticMarkup(control)

test("a button never sends a form unless it says so", () => {
  for (const control of [<ActionButton kind="secondary" />, <MenuChoice />, <NavRowButton />, <OpenArea />, <ToolbarButton label="Close" />]) assert.match(drawn(control), /^<button type="button"/)
  assert.equal(drawn(<ActionButton kind="inverted" type="submit">Save</ActionButton>), '<button type="submit" class="button-inverted">Save</button>')
})

test("a control keeps its own look and adds the class that places it", () => {
  assert.equal(drawn(<ActionButton kind="danger" compact className="row-end">Remove</ActionButton>), '<button type="button" class="button-danger button-compact row-end">Remove</button>')
  assert.equal(drawn(<MenuChoice className=" active">Dark</MenuChoice>), '<button type="button" class="agent-option-choice active">Dark</button>')
  assert.equal(drawn(<NavRowButton className="">Rooms</NavRowButton>), '<button type="button" class="nav-row">Rooms</button>')
  assert.equal(drawn(<TextField compact className="wide" />), '<input class="ui-input ui-input-compact wide"/>')
  assert.equal(drawn(<SelectField />), '<select class="ui-select"></select>')
  assert.equal(drawn(<TextAreaField />), '<textarea class="ui-textarea"></textarea>')
})

test("a button with only an icon has a name", () => {
  assert.equal(drawn(<ToolbarButton label="Close" className="close" />), '<button type="button" aria-label="Close" class="close"></button>')
})

test("a box, a switch and a level say what they are", () => {
  assert.equal(drawn(<Checkbox />), '<input type="checkbox"/>')
  assert.equal(drawn(<Switch />), '<input type="checkbox" role="switch"/>')
  assert.equal(drawn(<Slider min={0} max={100} />), '<input type="range" min="0" max="100"/>')
})

test("a control takes a ref, so the keyboard can be put on it", () => {
  for (const Control of [ActionButton, MenuChoice, NavRowButton, OpenArea, ToolbarButton, TextField]) assert.equal((Control as { $$typeof?: symbol }).$$typeof, Symbol.for("react.forward_ref"))
})

test("row 1600: SteadyLabel reserves widest state via CSS data-width-of without changing textContent", () => {
  assert.equal((SteadyLabel as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  const html = drawn(<ActionButton kind="inverted"><SteadyLabel label="Save" states={["Save", "Saving…"]} /></ActionButton>)
  assert.equal(html, '<button type="button" class="button-inverted"><span class="steady-label"><span class="steady-label-text">Save</span><span class="steady-label-sizer" data-width-of="Save" aria-hidden="true"></span><span class="steady-label-sizer" data-width-of="Saving…" aria-hidden="true"></span></span></button>')
})
