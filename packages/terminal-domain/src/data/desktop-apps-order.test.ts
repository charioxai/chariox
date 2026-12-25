// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { desktopAppsResource } from "./resources.js"

const wireInstallation = (installation_id: string, app_id: string, display_name: string) => ({
  installation_id,
  app_id,
  display_name,
  active_release: { display_name, has_view: true },
})

test("row 1838: built-in Apps always appear first in fixed order regardless of random installation UUIDs or incremental merge", () => {
  const machineA = desktopAppsResource.sanitize({
    installations: [
      wireInstallation("0001-uuid", "com.chariox.camera", "Camera"),
      wireInstallation("0002-uuid", "com.example.zeta", "Zeta"),
      wireInstallation("0003-uuid", "com.chariox.mail", "Mail"),
      wireInstallation("0004-uuid", "com.example.alpha", "Alpha"),
      wireInstallation("0005-uuid", "com.chariox.calendar", "Calendar"),
    ],
  })
  const machineB = desktopAppsResource.sanitize({
    installations: [
      wireInstallation("aaaa-uuid", "com.chariox.calendar", "Calendar"),
      wireInstallation("bbbb-uuid", "com.chariox.camera", "Camera"),
      wireInstallation("cccc-uuid", "com.example.zeta", "Zeta"),
      wireInstallation("dddd-uuid", "com.chariox.mail", "Mail"),
      wireInstallation("eeee-uuid", "com.example.alpha", "Alpha"),
    ],
  })
  const expected = [
    "com.chariox.mail",
    "com.chariox.calendar",
    "com.chariox.camera",
    "com.example.zeta",
    "com.example.alpha",
  ]
  assert.deepEqual(machineA?.map(app => app.appId), expected)
  assert.deepEqual(machineB?.map(app => app.appId), expected)

  // Cached array form must also preserve the exact same fixed order.
  const fromCache = desktopAppsResource.sanitize([
    { installationId: "9999", appId: "com.chariox.camera", name: "Camera", icon: null },
    { installationId: "1111", appId: "com.chariox.calendar", name: "Calendar", icon: null },
    { installationId: "5555", appId: "com.chariox.mail", name: "Mail", icon: null },
  ])
  assert.deepEqual(fromCache?.map(app => app.appId), [
    "com.chariox.mail",
    "com.chariox.calendar",
    "com.chariox.camera",
  ])

  // Incremental live updates via merge must insert newly arriving built-in Apps into canonical order
  // instead of appending them after existing third-party Apps.
  const initial = desktopAppsResource.sanitize({
    installations: [
      wireInstallation("inst-cal", "com.chariox.calendar", "Calendar"),
      wireInstallation("inst-todo", "com.example.todo", "Todo"),
    ],
  })!
  const afterBootstrap = desktopAppsResource.sanitize({
    installations: [
      wireInstallation("inst-cal", "com.chariox.calendar", "Calendar"),
      wireInstallation("inst-todo", "com.example.todo", "Todo"),
      wireInstallation("inst-mail", "com.chariox.mail", "Mail"),
      wireInstallation("inst-notes", "com.example.notes", "Quick Notes"),
    ],
  })!
  const merged = desktopAppsResource.merge(initial, afterBootstrap)
  assert.deepEqual(merged.map(app => app.appId), [
    "com.chariox.mail",
    "com.chariox.calendar",
    "com.example.todo",
    "com.example.notes",
  ])
  assert.equal(merged[1], initial[0], "unchanged Calendar entry retains its object identity")
  assert.equal(merged[2], initial[1], "unchanged Todo entry retains its object identity")
  assert.equal(desktopAppsResource.merge(merged, afterBootstrap), merged, "identical re-merge preserves array reference")
})
