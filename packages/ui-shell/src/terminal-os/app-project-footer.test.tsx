// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { cleanup, fireEvent, render } from "@testing-library/react"
import { initialAgentPaneState } from "./programs/app-view-agent-pane.js"
import { parseFooterCommand } from "./programs/app-view-footer.js"
import { AppViewFooter } from "./programs/app-view-footer-view.js"

test.afterEach(cleanup)

test("a private App keeps its controls and clears progress in the same footer", () => {
  const calls: string[] = []
  const props = {
    agentPane: initialAgentPaneState(),
    footer: parseFooterCommand({ items: [] }),
    onAction: () => assert.fail("project controls must never dispatch into the App"),
    onToggleAgentPane: () => calls.push("agent"),
  }
  const editing = {
    pointing: false,
    onPoint: () => calls.push("point"),
    onChanges: () => calls.push("changes"),
  }
  const starting = { project: { phase: "starting" as const } }
  const preview = (message: string) => ({ project: { phase: "preview" as const, message } })
  const ready = { project: { ...editing, phase: "ready" as const } }
  const changed = { project: { ...editing, phase: "changed" as const, onUndo: () => calls.push("undo") } }
  const failed = { project: { ...editing, phase: "update-failed" as const, onRetry: () => calls.push("retry") } }
  const screen = render(<AppViewFooter {...props} {...starting} />)
  const footer = screen.container.querySelector("footer")
  assert.ok(footer)
  const status = screen.getByRole("status")
  assert.equal(status.textContent, "Getting started…")
  const point = screen.getByRole("button", { name: "Point" })
  const changes = screen.getByRole("button", { name: "Changes" })
  assert.ok(point.hasAttribute("disabled"))
  for (const message of ["Adding the dial", "Adding breaks", "Adding start and pause"]) {
    screen.rerender(<AppViewFooter {...props} {...preview(message)} />)
    assert.equal(screen.getByRole("status"), status)
    assert.equal(status.textContent, message)
    assert.equal(footer.querySelectorAll("button").length, 3)
  }
  screen.rerender(<AppViewFooter {...props} {...ready} />)
  assert.equal(status.textContent, "")
  assert.equal(screen.getByRole("button", { name: "Point" }), point)
  assert.equal(screen.getByRole("button", { name: "Changes" }), changes)
  assert.equal(changes.getAttribute("aria-pressed"), null)
  fireEvent.click(point)
  fireEvent.click(changes)
  screen.rerender(<AppViewFooter {...props} {...changed} />)
  const undo = screen.getByRole("button", { name: "Undo" })
  fireEvent.click(undo)
  const slot = undo.parentElement
  screen.rerender(<AppViewFooter {...props} {...failed} />)
  const retry = screen.getByRole("button", { name: "Try again" })
  assert.equal(retry.parentElement, slot)
  assert.equal(status.textContent, "Change failed")
  fireEvent.click(retry)
  assert.equal(screen.container.querySelectorAll("footer").length, 1)
  assert.ok(footer.contains(status) && footer.contains(retry))
  assert.deepEqual(calls, ["point", "changes", "undo", "retry"])
})

test("an ordinary App keeps its own footer and cannot request project actions", () => {
  const calls: string[] = []
  const footer = parseFooterCommand({ items: [{ kind: "button", id: "undo", label: "Undo" }] })
  const screen = render(<AppViewFooter footer={footer} agentPane={initialAgentPaneState()}
    onAction={event => calls.push(event.id)} onToggleAgentPane={() => {}} />)
  assert.equal(screen.queryByRole("button", { name: "Point" }), null)
  fireEvent.click(screen.getByRole("button", { name: "Undo" }))
  assert.deepEqual(calls, ["undo"])
})
