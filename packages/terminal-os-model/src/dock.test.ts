// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { agentsPanelOf, defaultAgentsPanel, dockOf, type DockPreferences, type LayoutSection } from "./dock.js"

const known = ["desktop", "apps", "room", "files", "vault", "terminal", "machines"]
const defaults: DockPreferences = { kept: ["desktop", "apps", "room", "files"], hidden: false }
const section = (apps: Record<string, { position?: string }>, fields: Record<string, unknown> = {}) => ({ ...fields, dock: { apps } }) as LayoutSection

test("B2 the dock of a layout section: apps in position order, an app without one last, ties by id", () => {
  const kept = dockOf(section({ files: { position: "V" }, room: { position: "V1" }, desktop: { position: "1" }, apps: { position: "1" }, vault: {}, terminal: { position: "z" } }), known, defaults, ["desktop", "apps"]).kept
  assert.deepEqual(kept, ["apps", "desktop", "files", "room", "terminal", "vault"])
})

test("B2 a section with no dock app is the default dock at its default keys; ids no app has are left out; fixed apps are always kept", () => {
  assert.deepEqual(dockOf(null, known, defaults), { ...defaults, positions: { desktop: "f", apps: "k", room: "p", files: "u" } }, "no document yet")
  assert.deepEqual(dockOf(section({}, { dockHidden: true }), known, defaults).hidden, true, "hidden without a dock of its own")
  const kept = dockOf(section({ room: { position: "1" }, gone: { position: "2" }, files: { position: "h" }, machines: { position: "z" } }), known, defaults, ["desktop", "apps"])
  assert.deepEqual(kept.kept, ["room", "desktop", "files", "apps", "machines"], "Desktop and Apps, which the section lacks, at their default keys")
  assert.deepEqual(kept.positions, { room: "1", gone: "2", files: "h", machines: "z", desktop: "f", apps: "k" })
  assert.equal(dockOf(section({}, { dockHidden: "yes" }), known, defaults).hidden, false, "a value of the wrong kind is the default")
})

test("B2 the agents panel of a layout section: pin and width when they are of their kind, else pinned and compact", () => {
  assert.deepEqual(agentsPanelOf(null), defaultAgentsPanel)
  assert.deepEqual(agentsPanelOf(section({}, { panelPinned: false, panelWidth: "expanded" })), { pinned: false, width: "expanded" })
  assert.deepEqual(agentsPanelOf(section({}, { panelPinned: "no", panelWidth: "huge" })), defaultAgentsPanel)
})
