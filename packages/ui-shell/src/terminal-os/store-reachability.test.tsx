// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

const ready = { state: "ready", protocol: 1041 } as const
const tile = "[data-desktop-builtin='store']"
const launched = "[data-launcher-builtin='store']"
const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })

test("signed-out Store follows registry reachability, including an empty custom registry", async t => {
  const shell = await mount(t, {})
  const send = shell.kernel.send.bind(shell.kernel)
  let available = false
  shell.kernel.send = async <T,>(request: Parameters<typeof send>[0]): Promise<T> => {
    if (!("Store" in request)) return send<T>(request)
    if (!available) throw new Error("store_unavailable")
    return { Store: { result: { kind: "listed", store_url: "https://registry.example", apps: [] } } } as T
  }
  await act(async () => shell.kernel.setStatus(ready))
  await settle()
  assert.ok(!shell.doc.querySelector(tile), "unreachable Store hidden on desktop")
  await shell.click("[data-dock-item='apps']")
  assert.ok(!shell.doc.querySelector(launched), "unreachable Store hidden in Apps")
  await act(async () => shell.kernel.setStatus({ state: "reconnecting", reason: "Connection lost", networkOffline: true }))
  await settle()
  available = true
  await act(async () => shell.kernel.setStatus(ready))
  await settle()
  assert.ok(shell.doc.querySelector(tile))
  assert.ok(shell.doc.querySelector(launched))
  await shell.click(launched)
  await settle()
  assert.ok(shell.doc.querySelector("[data-store-window]"))
})

test("row 1881: restarting while locked refuses installed apps and Store, then unlocking shows all apps and Store immediately", async t => {
  let locked = true
  const phoneApps = [
    { installation_id: "inst-github", app_id: "com.chariox.github", display_name: "GitHub", active_release: { display_name: "GitHub" } },
    { installation_id: "inst-mail", app_id: "com.chariox.mail", display_name: "Mail", active_release: { display_name: "Mail" } },
    { installation_id: "inst-calendar", app_id: "com.chariox.calendar", display_name: "Calendar", active_release: { display_name: "Calendar" } },
    { installation_id: "inst-documents", app_id: "com.chariox.documents", display_name: "Documents", active_release: { display_name: "Documents" } },
    { installation_id: "inst-todo", app_id: "com.chariox.todo", display_name: "Todo", active_release: { display_name: "Todo" } },
    { installation_id: "inst-camera", app_id: "com.chariox.camera", display_name: "Camera", active_release: { display_name: "Camera" } },
    { installation_id: "inst-sheets", app_id: "com.chariox.sheets", display_name: "Sheets", active_release: { display_name: "Sheets" } },
  ]
  const lockPayload = (isLocked: boolean) => ({
    result: {
      op: "lock",
      lock: {
        pin_configured: true,
        locked: isLocked,
        chariox_locked: isLocked,
        shell_locked: false,
        screen_blanked: false,
        failed_attempts: 0,
        enforced_for_client: true,
      },
    },
  })
  const shell = await mount(t, {
    compact: true,
    beforeStart: ({ kernel }) => {
      const send = kernel.send.bind(kernel)
      kernel.send = async <T,>(request: Parameters<typeof send>[0]): Promise<T> => {
        if ("Store" in request) {
          if (locked) throw Object.assign(new Error("This device is locked. Enter your PIN to unlock."), { code: "device_locked" })
          return { Store: { result: { kind: "listed", store_url: "https://registry.example", apps: [] } } } as T
        }
        return send<T>(request)
      }
      kernel.watchResources = async watches => {
        kernel.resourceWatches = watches
        const refused: Array<{ resource: string; params: Record<string, unknown>; code: string; message: string }> = []
        for (const watch of watches) {
          const isLock = watch.resource === "device_area" && (watch.params as { area?: string }).area === "lock"
          if (locked && !isLock) {
            refused.push({ resource: watch.resource, params: watch.params as Record<string, unknown>, code: "device_locked", message: "This device is locked. Enter your PIN to unlock." })
            continue
          }
          if (isLock) {
            queueMicrotask(() => kernel.emit({ event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: locked ? "lock-1" : "lock-2", body: { snapshot: { data: lockPayload(locked) } } } as never))
          } else if (watch.resource === "app_installations") {
            queueMicrotask(() => kernel.emit({ event: "kernel_resource_changed", resource: "app_installations", params: {}, revision: "apps-1", body: { snapshot: { data: { installations: phoneApps } } } } as never))
          }
        }
        return refused
      }
    },
  })

  // Kernel starts / restarts while locked.
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1051 }))
  await settle()
  assert.equal(shell.doc.querySelectorAll(".desktop-app-tile[data-desktop-app]").length, 0, "no installed app tiles while locked")
  assert.ok(!shell.doc.querySelector(tile), "Store hidden while locked")

  // Unlock the phone via the single lock feed push: no reconnect, no 60s poll wait.
  locked = false
  await act(async () => {
    shell.kernel.emit({
      event: "kernel_resource_changed",
      resource: "device_area",
      params: { area: "lock" },
      revision: "lock-2",
      body: { snapshot: { data: lockPayload(false) } },
    } as never)
  })
  await settle()
  await settle()

  const visibleIds = [...shell.doc.querySelectorAll<HTMLElement>(".desktop-app-tile[data-desktop-app]")].map(el => el.getAttribute("data-desktop-app"))
  // The built-in ones come first in their fixed order, then the others as the machine lists them.
  assert.deepEqual(visibleIds, ["inst-mail", "inst-calendar", "inst-camera", "inst-github", "inst-documents", "inst-todo", "inst-sheets"], "all 7 installed apps appear immediately after unlock")
  assert.ok(shell.doc.querySelector(tile), "Store appears immediately after unlock without waiting 60s")
})

test("row 2621: switching a machine's Store setting on or off via relay_status_changed updates the Store tile immediately and opening Store sends refresh: true", async t => {
  let storeConfigured = true
  const storeRequests: Array<{ readonly refresh?: boolean }> = []
  const shell = await mount(t, {
    beforeStart: ({ kernel }) => {
      const send = kernel.send.bind(kernel)
      kernel.send = async <T,>(request: Parameters<typeof send>[0]): Promise<T> => {
        if ("Store" in request) {
          const storeReq = (request as { readonly Store?: { readonly action?: string; readonly refresh?: boolean } }).Store
          if (storeReq?.action === "list") storeRequests.push({ refresh: storeReq.refresh })
          if (!storeConfigured) {
            return { Store: { result: { kind: "not_configured", message: "No Store is set up on this machine." } } } as T
          }
          return { Store: { result: { kind: "listed", store_url: "https://store.example", apps: [] } } } as T
        }
        return send<T>(request)
      }
    },
  })

  await act(async () => shell.kernel.setStatus(ready))
  await settle()
  assert.ok(shell.doc.querySelector(tile), "Store tile shows when configured")
  assert.equal(storeRequests.length, 1, "initial connect asks once")
  assert.equal(Boolean(storeRequests[0]?.refresh), false, "availability check reuses kernel cache")

  // Initial relay_status_changed establishes baseline store_setting without a duplicate check.
  await act(async () => {
    shell.kernel.emit({ event: "relay_status_changed", status: { store_setting: "https://store.example" } } as never)
  })
  await settle()
  assert.equal(storeRequests.length, 1, "baseline relay_status_changed does not trigger a duplicate list read")

  // Turning Store off pushes store_setting: null -> hides Store tile immediately.
  storeConfigured = false
  await act(async () => {
    shell.kernel.emit({ event: "relay_status_changed", status: { store_setting: null } } as never)
  })
  await settle()
  assert.equal(storeRequests.length, 2, "turning Store off triggers immediate re-check")
  assert.ok(!shell.doc.querySelector(tile), "Store tile disappears immediately when Store is turned off")

  // Turning Store back on pushes store_setting: url -> shows Store tile immediately.
  storeConfigured = true
  await act(async () => {
    shell.kernel.emit({ event: "relay_status_changed", status: { store_setting: "https://store.example" } } as never)
  })
  await settle()
  assert.equal(storeRequests.length, 3, "turning Store back on triggers immediate re-check")
  assert.ok(shell.doc.querySelector(tile), "Store tile reappears immediately when Store is turned back on")

  // Opening the Store window sends refresh: true to revalidate with Cloud.
  await shell.click(tile)
  await settle()
  assert.ok(shell.doc.querySelector("[data-store-window]"), "Store window opens")
  assert.equal(storeRequests.at(-1)?.refresh, true, "opening Store requests a fresh catalog revalidation")
})
