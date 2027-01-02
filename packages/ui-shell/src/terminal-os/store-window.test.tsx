// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act, useLayoutEffect } from "react"
import { createRoot } from "react-dom/client"

import { FakeKernel, id, mount } from "./shell-test-support.js"
import { plainStoreErrorMessage } from "./data/use-app-store.js"
import { StoreWindow } from "./programs/store-window.js"
import { deviceLockResource, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"

const connected = { state: "ready", protocol: 1040 } as const
const svg = (fill: string) =>
  `data:image/svg+xml;base64,${Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="8" height="8" fill="${fill}"/></svg>`).toString("base64")}`

/** A `Store { action: "progress" }` answer with one install, or none. */
const progressAnswer = (install: Record<string, unknown> | null) => ({
  Store: { result: { kind: "progress", installs: install ? [{ version: "1.0.0", received_bytes: 0, ...install }] : [] } },
})

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 35)) })

test("Store window browses, searches, inspects Details (no Uninstall when not installed), and explains a rejected App runtime", async t => {
  const shell = await mount(t, {})
  const original = shell.kernel.send.bind(shell.kernel)
  const storeRequests: unknown[] = []
  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("Store" in request) {
      storeRequests.push(request.Store)
      const action = (request.Store as { action?: string }).action
      if (action === "list") {
        return {
          Store: {
            result: {
              kind: "listed",
              store_url: "https://registry.example.test",
              generated_at_ms: 1_800_000_000_000,
              expires_at_ms: 1_802_592_000_000,
              publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
              apps: [
                {
                  app_id: "com.chariox.todo",
                  display_name: "Todo",
                  summary: "Tasks and checklists",
                  category: "Productivity",
                  version: "2.0.0",
                  publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                  runtime_engine: "node",
                  icon_data_url: svg("#2563eb"),
                  status: "not_installed",
                },
                {
                  app_id: "com.chariox.github",
                  display_name: "GitHub",
                  summary: "Pull requests and reviews",
                  category: "Developer",
                  version: "1.0.2",
                  publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                  runtime_engine: "node",
                  icon_data_url: svg("#111"),
                  status: "installed",
                  installation_id: "inst-gh",
                  installed_version: "1.0.2",
                  generation: "1",
                },
              ],
            },
          },
        } as T
      }
      if (action === "get") {
        return {
          Store: {
            result: {
              kind: "app",
              store_url: "https://registry.example.test",
              app: {
                app_id: "com.chariox.todo",
                display_name: "Todo",
                summary: "Tasks and checklists",
                description: "Organize tasks and reminders.",
                category: "Productivity",
                version: "2.0.0",
                publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                min_kernel_protocol: 1040,
                required_features: ["node-v8"],
                runtime_engine: "node",
                package_bytes: 24576,
                icon_data_url: svg("#2563eb"),
                access_summary: ["Isolated App data stored on the chosen machine"],
                status: "not_installed",
              },
            },
          },
        } as T
      }
      if (action === "progress") {
        const asked = storeRequests.find(r => (r as { action?: string }).action === "install") as { request_id: string } | undefined
        return progressAnswer(asked ? {
          app_id: "com.chariox.todo", request_id: asked.request_id, step: "failed", received_bytes: 24576, total_bytes: 24576,
          failure: "app_install_node_runtime_unavailable",
        } : null) as T
      }
      if (action === "install") {
        const reqId = (request.Store as { request_id: string }).request_id
        return {
          Store: {
            result: {
              kind: "install_started",
              operation: {
                request_id: reqId,
                phase: "awaiting_approval",
                installation_id: null,
                generation: null,
                package_digest: "sha256:00",
                interaction_id: "int-1",
                failure: null,
              },
            },
          },
        } as T
      }
    }
    return original<T>(request)
  }

  await act(async () => { shell.kernel.setStatus(connected) })
  await settle()

  await shell.click("[data-desktop-builtin='store']")
  // The window's code loads on first use; how long that takes depends on the machine.
  for (let i = 0; i < 100 && !shell.doc.querySelector("[data-store-card='com.chariox.todo']"); i++) await settle()

  assert.ok(shell.doc.querySelector("[data-store-window]") !== null, "Store window opened")
  assert.ok(shell.doc.querySelector("[data-store-machine-picker]") !== null, "Chariox machine picker rendered")
  assert.ok(shell.doc.querySelector("[data-store-window] select") === null, "no native select in Store window")
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.todo']") !== null, "Todo card rendered")
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.todo'] [data-store-card-verified]") !== null, "verified check icon rendered on card")
  assert.ok(!shell.doc.querySelector("[data-store-card='com.chariox.todo']")!.textContent!.includes("Chariox"), "publisher name omitted on cards")
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.github']") !== null, "GitHub card rendered")

  const search = shell.doc.querySelector<HTMLInputElement>("[data-store-search]")!
  await act(async () => {
    search.value = "todo"
    search.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
  })
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.todo']") !== null)
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.github']") === null)

  await shell.click("[data-store-card='com.chariox.todo']")
  await settle()
  assert.ok(shell.doc.querySelector("[data-store-detail='com.chariox.todo']") !== null)
  assert.ok(shell.doc.querySelector("[data-store-verified]") !== null)
  assert.ok(shell.doc.querySelector("[data-store-access-section]")?.textContent?.includes("Isolated App data"))
  assert.ok(shell.doc.querySelector("[data-store-action='uninstall']") === null, "uninstalled App shows no Uninstall button")
  assert.ok(!shell.doc.querySelector("[data-store-detail]")!.textContent!.includes("Uninstall"))

  await shell.click("[data-store-action='install']")
  await settle()
  assert.ok(storeRequests.some(r => (r as { action?: string }).action === "install"), "Store install request sent")
  const error = "[data-store-detail='com.chariox.todo'] [data-store-action-error]"
  for (let i = 0; i < 50 && !shell.doc.querySelector(error); i++) await settle()
  assert.equal(shell.doc.querySelector(error)?.textContent, "This machine has no Node.js that Chariox can use. Install Node.js 22 or newer with this machine's package manager, then try again.")
  assert.equal(shell.doc.querySelectorAll("[data-store-action-error]").length, 1)
})

test("row 2428: Store App page puts Uninstall beside Open (and Update) for installed non-system Apps, uninstalls directly without confirmation barrier, and refreshes back to Install", async t => {
  const shell = await mount(t, {})
  const original = shell.kernel.send.bind(shell.kernel)
  let todoStatus: "installed" | "not_installed" = "installed"
  let notesStatus: "update_available" | "not_installed" = "update_available"
  const uninstallRequests: unknown[] = []
  const mkCatalog = () => [
    {
      app_id: "com.chariox.todo",
      display_name: "Todo",
      summary: "Tasks and checklists",
      category: "Productivity",
      version: "1.0.0",
      publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
      runtime_engine: "node",
      icon_data_url: svg("#2563eb"),
      status: todoStatus,
      ...(todoStatus === "installed" ? { installation_id: "inst-todo", installed_version: "1.0.0", generation: "7" } : {}),
    },
    {
      app_id: "com.chariox.notes",
      display_name: "Notes",
      summary: "Quick notes and lists",
      category: "Productivity",
      version: "2.0.0",
      publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
      runtime_engine: "node",
      icon_data_url: svg("#16a34a"),
      status: notesStatus,
      ...(notesStatus === "update_available" ? { installation_id: "inst-notes", installed_version: "1.0.0", generation: "3" } : {}),
    },
    {
      app_id: "com.chariox.calendar",
      display_name: "Calendar",
      summary: "Events and schedules",
      category: "Productivity",
      version: "1.0.0",
      publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
      runtime_engine: "node",
      icon_data_url: svg("#0ea5e9"),
      status: "installed",
      installation_id: "inst-cal",
      installed_version: "1.0.0",
      generation: "2",
    },
    {
      app_id: "com.chariox.mail",
      display_name: "Mail",
      summary: "Read and send email",
      category: "Communication",
      version: "1.2.0",
      publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
      runtime_engine: "node",
      icon_data_url: svg("#dc2626"),
      status: "installed",
      installation_id: "inst-mail",
      installed_version: "1.2.0",
      generation: "1",
    },
  ]

  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("UninstallApp" in request) {
      const payload = request.UninstallApp as { installation_id?: string; expected_generation?: string }
      uninstallRequests.push(payload)
      if (payload.installation_id === "inst-todo") todoStatus = "not_installed"
      if (payload.installation_id === "inst-notes") notesStatus = "not_installed"
      return { AppUninstalled: { installation_id: payload.installation_id, generation: payload.expected_generation ?? "7" } } as T
    }
    if ("Store" in request) {
      const s = request.Store as { action?: string; app_id?: string }
      if (s.action === "list") {
        return {
          Store: {
            result: {
              kind: "listed",
              store_url: "https://store.example",
              generated_at_ms: 1_800_000_000_000,
              expires_at_ms: 1_802_592_000_000,
              publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
              apps: mkCatalog(),
            },
          },
        } as T
      }
      if (s.action === "get") {
        const found = mkCatalog().find(a => a.app_id === s.app_id)
        if (found) {
          return {
            Store: {
              result: {
                kind: "app",
                store_url: "https://store.example",
                app: {
                  ...found,
                  description: `${found.display_name} detail.`,
                  min_kernel_protocol: 1000,
                  required_features: [],
                  package_bytes: 120_000,
                  access_summary: ["Isolated App data"],
                },
              },
            },
          } as T
        }
      }
      if (s.action === "progress") return progressAnswer(null) as T
    }
    return original<T>(request)
  }

  await act(async () => { shell.kernel.setStatus(connected) })
  await settle()

  await shell.click("[data-desktop-builtin='store']")
  for (let i = 0; i < 100 && !shell.doc.querySelector("[data-store-card='com.chariox.todo']"); i++) await settle()

  // 1) System Apps (Mail and Calendar) show Open, never Uninstall
  for (const sysAppId of ["com.chariox.mail", "com.chariox.calendar"]) {
    await shell.click(`[data-store-card='${sysAppId}']`)
    for (let i = 0; i < 50 && !shell.doc.querySelector(`[data-store-detail='${sysAppId}']`); i++) await settle()
    assert.ok(shell.doc.querySelector("[data-store-action='open']") !== null, `${sysAppId} shows Open`)
    assert.equal(shell.doc.querySelector("[data-store-action='uninstall']"), null, `${sysAppId} hides Uninstall`)
    await shell.click("[data-store-back]")
    await settle()
  }

  // 2) Installed non-system App with update_available (Notes) shows Uninstall beside Update
  await shell.click("[data-store-card='com.chariox.notes']")
  for (let i = 0; i < 50 && !shell.doc.querySelector("[data-store-detail='com.chariox.notes']"); i++) await settle()
  assert.ok(shell.doc.querySelector("[data-store-action='update']") !== null, "updateable App shows Update")
  assert.ok(shell.doc.querySelector("[data-store-action='uninstall']") !== null, "updateable App shows Uninstall beside Update")
  await shell.click("[data-store-back]")
  await settle()

  // 3) Installed non-system App (Todo) shows Uninstall beside Open -> clicking uninstalls directly (no barrier) & refreshes to Install
  await shell.click("[data-store-card='com.chariox.todo']")
  for (let i = 0; i < 50 && !shell.doc.querySelector("[data-store-detail='com.chariox.todo']"); i++) await settle()
  assert.ok(shell.doc.querySelector("[data-store-action='open']") !== null, "installed App shows Open")
  const uninstallBtn = shell.doc.querySelector<HTMLButtonElement>("[data-store-action='uninstall']")
  assert.ok(uninstallBtn !== null, "installed non-system App shows Uninstall beside Open")
  assert.equal(uninstallBtn.textContent, "Uninstall")

  await shell.click("[data-store-action='uninstall']")
  for (let i = 0; i < 60 && !shell.doc.querySelector("[data-store-action='install']"); i++) await settle()
  assert.equal(shell.doc.querySelector("[data-uninstall-app-confirm]"), null, "no confirmation barrier popup on Store Uninstall")
  assert.deepEqual(uninstallRequests, [{ installation_id: "inst-todo", expected_generation: "7" }])
  assert.ok(shell.doc.querySelector("[data-store-action='install']") !== null, "Store detail refreshed to Install after uninstall")
  assert.equal(shell.doc.querySelector("[data-store-action='uninstall']"), null, "Uninstall button gone once App is removed")
})

test("Store window reads remembered catalog from shared DataStore, refreshes when desktopAppsResource changes, and scopes machine/App selections against stale responses", async t => {
  const { desktopAppsResource, storeCatalogResource } = await import("@chariox/terminal-domain")
  const kernelId = "k1" as import("@chariox/terminal-domain").KernelId
  const shell = await mount(t)
  const original = shell.kernel.send.bind(shell.kernel)
  let todoStatus: "not_installed" | "installed" = "not_installed"
  let listCalls = 0
  let resolveSlowTodoDetail: ((value: unknown) => void) | null = null

  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("Store" in request) {
      const s = request.Store as { action?: string; app_id?: string }
      if (s.action === "list") {
        listCalls += 1
        return {
          Store: {
            result: {
              kind: "listed",
              store_url: "https://store.example",
              generated_at_ms: 1_800_000_000_000,
              expires_at_ms: 1_802_592_000_000,
              publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
              apps: [
                {
                  app_id: "com.chariox.todo",
                  display_name: "Todo",
                  summary: "Tasks and checklists",
                  category: "Productivity",
                  version: "2.0.0",
                  publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                  runtime_engine: "node",
                  icon_data_url: svg("#2563eb"),
                  status: todoStatus,
                  ...(todoStatus === "installed" ? { installation_id: "inst-todo", installed_version: "2.0.0", generation: "1" } : {}),
                },
                {
                  app_id: "com.chariox.github",
                  display_name: "GitHub",
                  summary: "Pull requests",
                  category: "Developer",
                  version: "1.0.2",
                  publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                  runtime_engine: "node",
                  icon_data_url: svg("#111"),
                  status: "not_installed",
                },
              ],
            },
          },
        } as T
      }
      if (s.action === "get" && s.app_id === "com.chariox.todo") {
        return await new Promise<T>(resolve => {
          resolveSlowTodoDetail = v => resolve(v as T)
        })
      }
      if (s.action === "get" && s.app_id === "com.chariox.github") {
        return {
          Store: {
            result: {
              kind: "app",
              store_url: "https://store.example",
              app: {
                app_id: "com.chariox.github",
                display_name: "GitHub",
                summary: "Pull requests",
                description: "Review pull requests.",
                category: "Developer",
                version: "1.0.2",
                publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                min_kernel_protocol: 1040,
                required_features: ["node-v8"],
                runtime_engine: "node",
                package_bytes: 12000,
                icon_data_url: svg("#111"),
                access_summary: ["Isolated App data"],
                status: "not_installed",
              },
            },
          },
        } as T
      }
    }
    return original<T>(request)
  }

  // Seed remembered catalog in shared DataStore BEFORE opening Store window
  await act(async () => {
    shell.kernel.setStatus(connected)
    shell.data.put(storeCatalogResource, kernelId, undefined, {
      storeUrl: "https://store.example",
      generatedAtMs: 1_800_000_000_000,
      expiresAtMs: 1_802_592_000_000,
      publisher: { id: "com.chariox", name: "Chariox", keyId: "prod-1", verified: true },
      apps: [{
        appId: "com.chariox.todo",
        displayName: "Todo",
        summary: "Remembered summary",
        category: "Productivity",
        version: "2.0.0",
        publisher: { id: "com.chariox", name: "Chariox", keyId: "prod-1", verified: true },
        runtimeEngine: "node",
        iconDataUrl: svg("#2563eb"),
        status: "not_installed",
        installationId: null,
        installedVersion: null,
        generation: null,
      }],
    })
    shell.data.put(desktopAppsResource, kernelId, undefined, [])
  })
  await settle()

  await shell.click("[data-desktop-builtin='store']")
  // Remembered catalog renders immediately without waiting for network
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.todo']") !== null, "Remembered Store catalog renders immediately from DataStore")
  await settle()
  assert.ok(listCalls >= 1, "Live catalog refresh also runs")

  // Simulate another client installing Todo by updating desktopAppsResource -> Store auto-refreshes to Installed
  const callsBeforeExternalInstall = listCalls
  todoStatus = "installed"
  await act(async () => {
    shell.data.put(desktopAppsResource, kernelId, undefined, [{
      installationId: "inst-todo",
      appId: "com.chariox.todo",
      name: "Todo",
      icon: null,
      generation: "1",
    }])
  })
  await settle()
  assert.ok(listCalls > callsBeforeExternalInstall, "External install via desktopAppsResource triggers live Store refresh")
  assert.ok(
    shell.doc.querySelector("[data-store-card='com.chariox.todo'] [data-store-card-action='open']") !== null,
    "Todo card updates to Open after external install",
  )

  // Open slow Todo detail, then immediately go Back and open GitHub detail; resolve stale Todo detail late -> must NOT replace GitHub detail!
  await shell.click("[data-store-card='com.chariox.todo']")
  await settle()
  await shell.click("[data-store-back]")
  await shell.click("[data-store-card='com.chariox.github']")
  await settle()
  assert.ok(shell.doc.querySelector("[data-store-detail='com.chariox.github']") !== null, "GitHub detail is shown")

  assert.ok(resolveSlowTodoDetail !== null, "Slow Todo detail request was captured")
  await act(async () => {
    resolveSlowTodoDetail!({
      Store: {
        result: {
          kind: "app",
          store_url: "https://store.example",
          app: {
            app_id: "com.chariox.todo",
            display_name: "Todo",
            summary: "Tasks",
            description: "Stale Todo response",
            category: "Productivity",
            version: "2.0.0",
            publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
            min_kernel_protocol: 1040,
            required_features: ["node-v8"],
            runtime_engine: "node",
            package_bytes: 24576,
            icon_data_url: svg("#2563eb"),
            access_summary: ["Isolated App data"],
            status: "installed",
            installation_id: "inst-todo",
            installed_version: "2.0.0",
            generation: "1",
          },
        },
      },
    })
  })
  await settle()
  assert.ok(shell.doc.querySelector("[data-store-detail='com.chariox.github']") !== null, "Stale Todo detail response must not overwrite GitHub detail")
  assert.ok(shell.doc.querySelector("[data-store-detail='com.chariox.todo']") === null, "Todo detail must not appear while GitHub is selected")
})

test("Store fences per-key cache writes so a reversed earlier response for the same machine/App cannot overwrite a newer refresh", async t => {
  const { desktopAppsResource } = await import("@chariox/terminal-domain")
  const kernelId = "k1" as import("@chariox/terminal-domain").KernelId
  const shell = await mount(t)
  const original = shell.kernel.send.bind(shell.kernel)
  const pendingLists: ((v: unknown) => void)[] = []
  let confirmed = false

  const makeListResponse = (status: "not_installed" | "installed") => ({
    Store: {
      result: {
        kind: "listed",
        store_url: "https://store.example",
        generated_at_ms: 1_800_000_000_000,
        expires_at_ms: 1_802_592_000_000,
        publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
        apps: [{
          app_id: "com.chariox.todo",
          display_name: "Todo",
          summary: "Tasks",
          category: "Productivity",
          version: "2.0.0",
          publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
          runtime_engine: "node",
          icon_data_url: svg("#2563eb"),
          status,
          ...(status === "installed" ? { installation_id: "inst-todo", installed_version: "2.0.0", generation: "1" } : {}),
        }],
      },
    },
  })

  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("Store" in request && (request.Store as { action?: string }).action === "list") {
      if (!confirmed) { confirmed = true; return makeListResponse("not_installed") as T }
      return await new Promise<T>(resolve => {
        pendingLists.push(v => resolve(v as T))
      })
    }
    return original<T>(request)
  }

  await act(async () => {
    shell.kernel.setStatus(connected)
    shell.data.put(desktopAppsResource, kernelId, undefined, [])
  })
  await settle()

  await shell.click("[data-desktop-builtin='store']")
  await settle()
  assert.equal(pendingLists.length, 1, "first catalog request is in flight")

  // Trigger a second catalog request for the SAME kernel via desktopAppsResource feed change
  await act(async () => {
    shell.data.put(desktopAppsResource, kernelId, undefined, [{
      installationId: "inst-todo",
      appId: "com.chariox.todo",
      name: "Todo",
      icon: null,
      generation: "1",
    }])
  })
  await settle()
  assert.equal(pendingLists.length, 2, "second catalog request started while first is still in flight")

  // Resolve the NEWER request (#2) FIRST with installed status
  await act(async () => { pendingLists[1]!(makeListResponse("installed")) })
  await settle()
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.todo'] [data-store-card-action='open']") !== null, "newer installed state rendered")

  // Now resolve the OLDER request (#1) LATE with stale not_installed status -> MUST be ignored!
  await act(async () => { pendingLists[0]!(makeListResponse("not_installed")) })
  await settle()
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.todo'] [data-store-card-action='open']") !== null, "stale earlier response for same kernel must NOT overwrite newer installed state")
})

test("A machine without a configured registry has no Store entry", async t => {
  const shell = await mount(t)
  const original = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("Store" in request) {
      return {
        Store: {
          result: {
            kind: "not_configured",
            message: "No Store is set up on this machine.",
          },
        },
      } as T
    }
    return original<T>(request)
  }

  await act(async () => { shell.kernel.setStatus(connected) })
  await settle()

  assert.ok(!shell.doc.querySelector("[data-desktop-builtin='store']"))
  await shell.click("[data-dock-item='apps']")
  assert.ok(!shell.doc.querySelector("[data-launcher-builtin='store']"))
  assert.ok(!shell.doc.querySelector("[data-store-error]"))
})

test("Row 1164: remembered Store catalog stays visible when background refresh or install action fails", async t => {
  const shell = await mount(t)
  const kernelId = shell.kernel.kernelId
  const { storeCatalogResource } = await import("@chariox/terminal-domain")
  shell.data.put(storeCatalogResource, kernelId, undefined, {
    storeUrl: "https://registry.example.test",
    generatedAtMs: 1_800_000_000_000,
    expiresAtMs: 1_802_592_000_000,
    publisher: { id: "com.chariox", name: "Chariox", keyId: "prod-1", verified: true },
    apps: [{
      appId: "com.chariox.todo",
      displayName: "Todo",
      summary: "Tasks and checklists",
      category: "Productivity",
      version: "2.0.0",
      publisher: { id: "com.chariox", name: "Chariox", keyId: "prod-1", verified: true },
      runtimeEngine: "node",
      iconDataUrl: svg("#2563eb"),
      status: "not_installed",
      installationId: null,
      installedVersion: null,
      generation: null,
    }],
  })

  let confirmed = false
  const original = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("Store" in request) {
      const action = (request.Store as { action?: string }).action
      if (action === "list" && !confirmed) {
        confirmed = true
        return { Store: { result: { kind: "listed", store_url: "https://store.example", apps: [] } } } as T
      }
      if (action === "list") throw new Error("machine temporarily unreachable")
      if (action === "install") {
        throw new Error(
          "local transport `store_unavailable` failed: failed to download package: http://127.0.0.1:45363/v1/packages/com.chariox.todo/2.0.0/abc.chariox-app: Connection Failed: Connect error: Connection refused (os error 111) (code=local_transport_error retryable=true)",
        )
      }
    }
    return original<T>(request)
  }

  await act(async () => { shell.kernel.setStatus(connected) })
  await settle()

  await shell.click("[data-desktop-builtin='store']")
  await settle()
  await settle()

  // Background refresh failed, yet the remembered catalog grid stays visible and no Retry error replaces it.
  assert.ok(shell.doc.querySelector("[data-store-grid]") !== null, "remembered Store grid remains visible after rejected refresh")
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.todo']") !== null, "remembered Todo card remains visible")
  assert.ok(shell.doc.querySelector("[data-store-error]") === null, "background refresh failure does not replace grid with raw error")

  // Explicit user install action failure displays a single plain line inside the acted-on card with no URLs or system codes.
  await shell.click("[data-store-card='com.chariox.todo'] [data-store-card-action='install']")
  await settle()
  assert.ok(shell.doc.querySelector("[data-store-grid]") !== null, "Store grid stays visible after failed install action")
  const cardErr = shell.doc.querySelector("[data-store-card='com.chariox.todo'] [data-store-action-error]")
  assert.ok(cardErr !== null, "plain error renders inside the acted-on Todo card")
  const cardErrText = cardErr!.textContent ?? ""
  assert.equal(cardErrText, "The Store isn't reachable right now. Try again in a moment.")
  assert.doesNotMatch(cardErrText, /http|os error|code=|local transport/i, "no raw transport URLs or codes shown to user")
})

test("Phone Store 360x760: >=44px touch targets, single-row compact header, and clean wrapping publisher metadata", async t => {
  const { existsSync } = await import("node:fs")
  const chromePath = [
    process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE,
    process.env.CHROME_PATH,
    "/usr/bin/google-chrome",
    "/usr/bin/google-chrome-stable",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
  ].find((p): p is string => Boolean(p && existsSync(p)))
  if (!chromePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chrome binary required")
    t.skip("no Chrome binary found")
    return
  }

  const { stylesheet } = await import("../styles.js")
  const { terminalOsStyles } = await import("./styles.js")
  const { phoneShellStyles } = await import("./phone-shell-styles.js")
  const { materialStyles } = await import("./material-styles.js")
  const { themeById, themeDeclarations, tokenDeclarations } = await import("@chariox/terminal-os-model")

  const shell = await mount(t, { compact: true })
  const original = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("Store" in request) {
      const action = (request.Store as { action?: string }).action
      if (action === "list") {
        return {
          Store: {
            result: {
              kind: "listed",
              store_url: "https://store.example",
              generated_at_ms: 1_800_000_000_000,
              expires_at_ms: 1_802_592_000_000,
              publisher: { id: "com.chariox", name: "Chariox Productivity Labs", key_id: "prod-1", verified: true },
              apps: [
                {
                  app_id: "com.chariox.todo",
                  display_name: "ToDo & Tasks",
                  summary: "Local-first tasks, checklists, and reminders.",
                  category: "Productivity",
                  version: "1.4.2",
                  publisher: { id: "com.chariox", name: "Chariox Productivity Labs", key_id: "prod-1", verified: true },
                  runtime_engine: "node",
                  icon_data_url: svg("#2563eb"),
                  status: "installed",
                  installation_id: "inst-todo",
                  installed_version: "1.4.2",
                  generation: "1",
                },
                {
                  app_id: "com.chariox.mail",
                  display_name: "Mail",
                  summary: "Read, compose, and triage email with your assistant.",
                  category: "Communication",
                  version: "2.1.0",
                  publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                  runtime_engine: "node",
                  icon_data_url: svg("#2563eb"),
                  status: "not_installed",
                },
              ],
            },
          },
        } as T
      }
      if (action === "get") {
        return {
          Store: {
            result: {
              kind: "app",
              store_url: "https://store.example",
              app: {
                app_id: "com.chariox.todo",
                display_name: "ToDo & Tasks",
                summary: "Local-first tasks, checklists, and reminders.",
                description: "Fast local-first tasks, reminders, and agent checklists.",
                category: "Productivity",
                version: "1.4.2",
                publisher: { id: "com.chariox", name: "Chariox Productivity Labs", key_id: "prod-1", verified: true },
                min_kernel_protocol: 1040,
                required_features: ["node-v8"],
                runtime_engine: "node",
                package_bytes: 2_516_582,
                icon_data_url: svg("#2563eb"),
                access_summary: ["Send notifications to your Inbox"],
                status: "not_installed",
              },
            },
          },
        } as T
      }
    }
    return original<T>(request)
  }

  await act(async () => { shell.kernel.setStatus(connected) })
  await settle()
  await shell.click("[data-desktop-builtin='store']")
  await settle()
  await settle()

  const storeCss = shell.doc.getElementById("chariox-store-styles")?.textContent ?? ""
  assert.ok(storeCss.length > 0, "Store styles are injected")
  const listMarkup = shell.doc.querySelector("[data-store-window]")!.outerHTML

  await shell.click("[data-store-card='com.chariox.todo']")
  await settle()
  await settle()
  const detailMarkup = shell.doc.querySelector("[data-store-detail]") ? shell.doc.querySelector("[data-store-window]")!.outerHTML : ""
  assert.ok(detailMarkup.length > 0, "Store detail view rendered")

  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(async () => { await browser.close() })

  const wrapHtml = (markup: string, look: "opal-light" | "opal-dark") => {
    const theme = themeById(look)!
    const vars = themeDeclarations(theme).map(([k, v]) => `--${k}:${v};`).join("")
    return `<!doctype html><html data-theme="${look === "opal-dark" ? "dark" : "light"}"><head><meta charset="utf-8">
      <style>${stylesheet}${terminalOsStyles}${materialStyles}${phoneShellStyles}${storeCss}
      :root, .terminal-os { ${tokenDeclarations()}${vars} }
      html, body, .terminal-os, .shell { margin: 0; width: 100%; height: 100%; overflow: hidden; }</style></head>
      <body><div class="terminal-os" data-look="${look}"><div class="shell variant-a" data-phone-window="true"><div class="window-body" style="grid-area:desktop;height:100%;padding-top:60px;box-sizing:border-box;">${markup}</div></div></div></body></html>`
  }

  for (const look of ["opal-light", "opal-dark"] as const) {
    const page = await browser.newPage({ viewport: { width: 360, height: 760 }, deviceScaleFactor: 2 })
    try {
      await page.setContent(wrapHtml(listMarkup, look))
      const listMetrics = await page.evaluate(() => {
        const search = document.querySelector<HTMLElement>(".store-search")!.getBoundingClientRect()
        const machine = document.querySelector<HTMLElement>("[data-store-machine-picker]")!.getBoundingClientRect()
        const buttons = [...document.querySelectorAll<HTMLElement>("button")].map(b => {
          const r = b.getBoundingClientRect()
          return { text: b.textContent?.trim(), w: Math.round(r.width), h: Math.round(r.height), ovR: r.right > 360.5 }
        })
        return { searchH: Math.round(search.height), sameHeaderRow: Math.abs(search.top - machine.top) <= 4, buttons }
      })
      assert.ok(listMetrics.searchH >= 44, `${look}: Store search box must be >= 44px tall (got ${listMetrics.searchH}px)`)
      assert.equal(listMetrics.sameHeaderRow, true, `${look}: Store search box and machine picker share one compact header row`)
      for (const btn of listMetrics.buttons) {
        assert.ok(btn.h >= 44 && btn.w >= 44, `${look}: Store list button "${btn.text}" must be >= 44x44px (got ${btn.w}x${btn.h})`)
        assert.equal(btn.ovR, false, `${look}: Store list button "${btn.text}" must not overflow 360px`)
      }

      await page.setContent(wrapHtml(detailMarkup, look))
      const detailMetrics = await page.evaluate(() => {
        const back = document.querySelector<HTMLElement>("[data-store-back]")!.getBoundingClientRect()
        const machine = document.querySelector<HTMLElement>("[data-store-machine-picker]")!.getBoundingClientRect()
        const pub = document.querySelector<HTMLElement>(".store-detail-publisher")!
        const pubSpans = [...pub.querySelectorAll<HTMLElement>(":scope > span")].map(s => ({
          text: s.textContent?.trim(),
          h: Math.round(s.getBoundingClientRect().height),
        }))
        const buttons = [...document.querySelectorAll<HTMLElement>("button")].map(b => {
          const r = b.getBoundingClientRect()
          return { text: b.textContent?.trim(), w: Math.round(r.width), h: Math.round(r.height), ovR: r.right > 360.5 }
        })
        return {
          sameDetailHeaderRow: Math.abs(back.top - machine.top) <= 4,
          pubWrap: getComputedStyle(pub).flexWrap,
          pubSpans,
          buttons,
        }
      })
      assert.equal(detailMetrics.sameDetailHeaderRow, true, `${look}: Store detail Back and machine picker share one compact header row`)
      assert.equal(detailMetrics.pubWrap, "wrap", `${look}: Store detail publisher metadata wraps cleanly instead of crushing into vertical columns`)
      for (const span of detailMetrics.pubSpans.slice(1)) {
        assert.ok(span.h <= 28, `${look}: atomic publisher token "${span.text}" must stay on one line (got height ${span.h}px)`)
      }
      for (const btn of detailMetrics.buttons) {
        assert.ok(btn.h >= 44 && btn.w >= 44, `${look}: Store detail button "${btn.text}" must be >= 44x44px (got ${btn.w}x${btn.h})`)
        assert.equal(btn.ovR, false, `${look}: Store detail button "${btn.text}" must not overflow 360px`)
      }
    } finally {
      await page.close()
    }
  }
})

test("Store install clears waiting banner and restores Get cleanly when approval is cancelled", async t => {
  const shell = await mount(t)
  const original = shell.kernel.send.bind(shell.kernel)
  let pollCount = 0
  let requestId: string | null = null
  shell.kernel.send = async <T,>(request: Record<string, unknown>) => {
    if ("Store" in request) {
      const action = (request.Store as { action?: string }).action
      if (action === "list") {
        return {
          Store: {
            result: {
              kind: "listed",
              store_url: "https://registry.example.test",
              generated_at_ms: 1_800_000_000_000,
              expires_at_ms: 1_802_592_000_000,
              publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
              apps: [{
                app_id: "com.chariox.github",
                display_name: "GitHub",
                summary: "Review PRs",
                category: "Developer",
                version: "1.0.2",
                publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                runtime_engine: "node",
                icon_data_url: svg("#111"),
                status: "not_installed",
              }],
            },
          },
        } as T
      }
      if (action === "progress") {
        if (requestId) pollCount++
        return progressAnswer(requestId ? {
          app_id: "com.chariox.github", request_id: requestId, step: pollCount >= 3 ? "cancelled" : "awaiting_approval",
          received_bytes: 5000, total_bytes: 5000,
        } : null) as T
      }
      if (action === "install") {
        requestId = (request.Store as { request_id: string }).request_id
        return {
          Store: {
            result: {
              kind: "install_started",
              operation: {
                request_id: (request.Store as { request_id: string }).request_id,
                phase: "awaiting_approval",
                installation_id: null,
                generation: null,
                package_digest: "sha256:00",
                interaction_id: "int-gh-1",
                failure: null,
              },
            },
          },
        } as T
      }
    }
    return original<T>(request)
  }

  await act(async () => { shell.kernel.setStatus(connected) })
  await settle()
  await shell.click("[data-desktop-builtin='store']")
  await settle()
  await settle()

  const getBtn = "[data-store-card='com.chariox.github'] [data-store-card-action='install']"
  const ringSel = "[data-store-card='com.chariox.github'] [data-store-install-progress]"
  assert.equal(shell.doc.querySelector(getBtn)?.textContent?.trim(), "Get")

  await shell.click(getBtn)
  await settle()
  assert.ok(!shell.doc.querySelector("[data-store-progress]"), "top progress banner must not render")
  assert.ok(!shell.doc.querySelector(".store-progress-banner"), "top progress banner class must not render")
  assert.ok(!shell.doc.querySelector(getBtn), "Get button is replaced by circular progress ring while installing")
  const ring = shell.doc.querySelector(ringSel)
  assert.ok(ring !== null, "circular progress ring replaces Get button")
  assert.equal(ring.textContent?.trim(), "", "progress ring shows no number text")
  assert.equal(ring.getAttribute("role"), "progressbar")
  assert.equal(ring.getAttribute("data-store-install-progress"), "measured", "the package is here and checked, so the ring stands at the steps that are done")
  assert.equal(ring.getAttribute("aria-valuenow"), "90")
  assert.equal(shell.doc.querySelector(`${ringSel} svg`)?.getAttribute("data-indeterminate"), null, "a ring that waits for the person does not turn")
  assert.ok(!/\d\s*%/.test(shell.doc.querySelector("[data-store-window]")?.textContent ?? ""), "no percentage anywhere in the Store while waiting for approval")
  assert.equal(ring.getAttribute("aria-label"), "Waiting for your approval…")

  // Wait for the read that says "cancelled" to clear the progress ring and restore "Get" cleanly.
  for (let i = 0; i < 80 && shell.doc.querySelector(ringSel); i++) await settle()
  assert.ok(!shell.doc.querySelector(ringSel), "progress ring clears once cancelled")
  assert.equal(shell.doc.querySelector(getBtn)?.textContent?.trim(), "Get", "button returns to Get after cancel")
  assert.ok(!shell.doc.querySelector("[data-store-action-error]"), "owner cancellation does not show a red error alert")
})

test("Row 1419: the Store install ring fills from the kernel's measured bytes and finished steps, with no number and no top banner, and renders cleanly at 360x780 and 1280x800", async t => {
  const shell = await mount(t)
  const original = shell.kernel.send.bind(shell.kernel)
  let appStatus: "not_installed" | "installed" = "not_installed"
  let requestId: string | null = null
  /** What the kernel measured last; null while it has not started. */
  let measured: Record<string, unknown> | null = null
  let answerInstall: (() => void) | null = null

  shell.kernel.send = async <T,>(request: Record<string, unknown>) => {
    if ("Store" in request) {
      const action = (request.Store as { action?: string }).action
      if (action === "list") {
        return {
          Store: {
            result: {
              kind: "listed",
              store_url: "https://store.chariox.com",
              generated_at_ms: 1_800_000_000_000,
              expires_at_ms: 1_802_592_000_000,
              publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
              apps: [
                {
                  app_id: "com.chariox.mail",
                  display_name: "Mail",
                  summary: "Read and triage email.",
                  category: "Communication",
                  version: "2.1.0",
                  publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                  runtime_engine: "node",
                  icon_data_url: svg("#2563eb"),
                  status: appStatus,
                  ...(appStatus === "installed" ? { installation_id: "inst-mail-1", installed_version: "2.1.0", generation: "1" } : {}),
                },
                {
                  app_id: "com.chariox.todo",
                  display_name: "Todo",
                  summary: "Tasks and checklists.",
                  category: "Productivity",
                  version: "1.0.0",
                  publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                  runtime_engine: "node",
                  icon_data_url: svg("#111"),
                  status: "not_installed",
                },
              ],
            },
          },
        } as T
      }
      if (action === "get") {
        return {
          Store: {
            result: {
              kind: "app",
              store_url: "https://store.chariox.com",
              app: {
                app_id: "com.chariox.mail",
                display_name: "Mail",
                summary: "Read and triage email.",
                description: "Read and compose email with your assistant.",
                category: "Communication",
                version: "2.1.0",
                publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                min_kernel_protocol: 1040,
                required_features: ["node-v8"],
                runtime_engine: "node",
                package_bytes: 1_000_000,
                icon_data_url: svg("#2563eb"),
                access_summary: ["Isolated App data"],
                status: appStatus,
                ...(appStatus === "installed" ? { installation_id: "inst-mail-1", installed_version: "2.1.0", generation: "1" } : {}),
              },
            },
          },
        } as T
      }
      if (action === "progress") {
        return progressAnswer(requestId && measured ? { app_id: "com.chariox.mail", request_id: requestId, ...measured } : null) as T
      }
      if (action === "install") {
        requestId = (request.Store as { request_id: string }).request_id
        // The kernel answers this only once the whole package is downloaded and handed over.
        return await new Promise<T>(resolve => {
          answerInstall = () => resolve({
            Store: { result: { kind: "install_started", operation: { request_id: requestId, phase: "preparing", installation_id: null, generation: null, package_digest: "sha256:00", interaction_id: null, failure: null } } },
          } as T)
        })
      }
    }
    return original<T>(request)
  }

  await act(async () => { shell.kernel.setStatus(connected) })
  await settle()
  await shell.click("[data-desktop-builtin='store']")
  await settle()
  await settle()

  const cardRingSel = "[data-store-card='com.chariox.mail'] [data-store-install-progress]"

  const ringState = () => {
    const ring = shell.doc.querySelector(cardRingSel)
    return ring && {
      kind: ring.getAttribute("data-store-install-progress"), label: ring.getAttribute("aria-label"),
      now: ring.getAttribute("aria-valuenow"), turns: ring.querySelector("svg")?.getAttribute("data-indeterminate") === "true",
      filled: 1 - Number(ring.querySelector(".store-progress-fill")!.getAttribute("stroke-dashoffset")) / Number(ring.querySelector(".store-progress-fill")!.getAttribute("stroke-dasharray")),
    }
  }
  const reaches = async (what: string, ready: (state: NonNullable<ReturnType<typeof ringState>>) => boolean) => {
    for (let i = 0; i < 80; i++) {
      const state = ringState()
      if (state && ready(state)) return state
      await settle()
    }
    assert.fail(`the ring never showed ${what}: ${JSON.stringify(ringState())}`)
  }

  const markup = () => shell.doc.querySelector("[data-store-window]")!.outerHTML
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-store-card='com.chariox.mail'] [data-store-card-action='install']"); i++) await settle()
  const listGet = markup()
  await shell.click("[data-store-card='com.chariox.mail']")
  await settle()
  const detailInstall = markup()
  await shell.click("[data-store-back]")
  await settle()

  // 1) Click Get: nothing is measured yet, so the ring turns and claims no fraction.
  await shell.click("[data-store-card='com.chariox.mail'] [data-store-card-action='install']")
  await settle()
  assert.ok(!shell.doc.querySelector("[data-store-card='com.chariox.mail'] [data-store-card-action='install']"), "Get button replaced while installing")
  assert.ok(!shell.doc.querySelector("[data-store-progress]"), "no top progress banner")
  assert.ok(!shell.doc.querySelector(".store-progress-banner"), "no top progress banner class")
  assert.ok(!shell.doc.querySelector("[data-store-window]")!.textContent!.includes("Downloading package"), "no 'Downloading package' copy")
  assert.equal(shell.doc.querySelector<HTMLButtonElement>("[data-store-card='com.chariox.todo'] [data-store-card-action='install']")?.disabled, true, "other app install button stays disabled while an install is running")
  assert.deepEqual([ringState()?.kind, ringState()?.now, ringState()?.turns], ["indeterminate", null, true])

  // 2) The Store has not answered the download: the size is unknown, so still no fraction.
  measured = { step: "downloading" }
  const unknown = await reaches("the download without a size", state => state.label === "Downloading…")
  assert.deepEqual([unknown.kind, unknown.now, unknown.turns], ["indeterminate", null, true], "an unknown size gives no invented progress")
  const markupUnknown = shell.doc.querySelector("[data-store-window]")!.outerHTML

  // 3) Bytes arrive: the ring fills with them and never goes back.
  let last = 0
  for (const received_bytes of [0, 250_000, 500_000, 1_000_000]) {
    measured = { step: "downloading", received_bytes, total_bytes: 1_000_000 }
    const now = String(received_bytes / 12_500)
    const state = await reaches(`${received_bytes} bytes`, state => state.now === now)
    assert.equal(state.turns, false, "a measured ring does not turn")
    assert.ok(Math.abs(state.filled - Number(now) / 100) < 0.001, `the arc is as long as the bytes say: ${state.filled} for ${now}`)
    assert.ok(state.filled >= last, "never goes back")
    last = state.filled
    assert.equal(shell.doc.querySelector(cardRingSel)?.textContent?.trim(), "", "no number inside the ring")
    assert.ok(!/\d\s*%/.test(shell.doc.querySelector("[data-store-window]")?.textContent ?? ""), "no percentage anywhere in the Store")
  }

  // 4) The kernel's own steps fill the rest, one finished step at a time.
  await act(async () => { answerInstall?.() })
  for (const [step, label, now] of [
    ["checking", "Checking package…", "80"], ["preparing", "Preparing package…", "85"], ["awaiting_approval", "Waiting for your approval…", "90"],
    ["queued", "Queued to start…", "95"], ["starting", "Starting App…", "95"],
  ] as const) {
    measured = { step, received_bytes: 1_000_000, total_bytes: 1_000_000 }
    const state = await reaches(step, state => state.label === label)
    assert.equal(state.now, now, step)
    assert.ok(state.filled >= last - 0.001, `${step}: never goes back`)
    last = state.filled
  }
  const markupBusy = shell.doc.querySelector("[data-store-window]")!.outerHTML

  // Open Detail view mid-install -> detail view also replaces Install button with ring and shows no top banner.
  await shell.click("[data-store-card='com.chariox.mail']")
  await settle()
  const detailRing = shell.doc.querySelector("[data-store-detail='com.chariox.mail'] [data-store-install-progress]")
  assert.ok(detailRing !== null, "detail view renders circular progress ring in place of Install button")
  assert.ok(!shell.doc.querySelector("[data-store-detail='com.chariox.mail'] [data-store-action='install']"), "detail Install button replaced while installing")
  assert.ok(!shell.doc.querySelector("[data-store-progress]"), "detail view has no top progress banner")
  assert.equal(detailRing.textContent?.trim(), "", "detail ring shows no number text")
  const detailBusyMarkup = shell.doc.querySelector("[data-store-window]")!.outerHTML

  // 5) Installed: Open takes the ring's place, with no Install button in between.
  measured = { step: "installed", received_bytes: 1_000_000, total_bytes: 1_000_000 }
  appStatus = "installed"
  for (let i = 0; i < 120 && !shell.doc.querySelector("[data-store-detail='com.chariox.mail'] [data-store-action='open']"); i++) {
    assert.ok(!shell.doc.querySelector("[data-store-detail='com.chariox.mail'] [data-store-action='install']"), "Install never comes back on the way to Open")
    await settle()
  }
  assert.ok(!shell.doc.querySelector("[data-store-install-progress]"), "progress ring clears on completion")
  assert.equal(shell.doc.querySelector("[data-store-detail='com.chariox.mail'] [data-store-action='open']")?.textContent?.trim(), "Open")
  const detailOpen = markup()
  await shell.click("[data-store-back]")
  await settle()
  const listOpen = markup()

  // 6) Real Chromium rendering verification at 360x780 (phone compact) and 1280x800 (desktop) across opal-light & opal-dark.
  const fs = await import("node:fs")
  const chromePath = ["/opt/google/chrome/chrome", "/usr/bin/chromium", "/usr/bin/google-chrome"].find(p => fs.existsSync(p))
  if (!chromePath) return
  const { stylesheet } = await import("../styles.js")
  const { terminalOsStyles } = await import("./styles.js")
  const { materialStyles } = await import("./material-styles.js")
  const { phoneShellStyles } = await import("./phone-shell-styles.js")
  const { themeById, themeDeclarations, tokenDeclarations } = await import("@chariox/terminal-os-model")
  const storeCss = shell.doc.getElementById("chariox-store-styles")?.textContent ?? ""
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(async () => { await browser.close() })

  const wrapHtml = (markup: string, look: "opal-light" | "opal-dark", compact: boolean) => {
    const theme = themeById(look)!
    const vars = themeDeclarations(theme).map(([k, v]) => `--${k}:${v};`).join("")
    const adjusted = markup.replace(/data-compact="(?:true|false)"/, `data-compact="${compact ? "true" : "false"}"`)
    return `<!doctype html><html data-theme="${look === "opal-dark" ? "dark" : "light"}"><head><meta charset="utf-8">
      <style>${stylesheet}${terminalOsStyles}${materialStyles}${phoneShellStyles}${storeCss}
      :root, .terminal-os { ${tokenDeclarations()}${vars} }
      html, body, .terminal-os, .shell { margin: 0; width: 100%; height: 100%; overflow: hidden; }</style></head>
      <body><div class="terminal-os" data-look="${look}"><div class="shell variant-a" ${compact ? 'data-phone-window="true"' : ""}><div class="window-body" style="grid-area:desktop;height:100%;box-sizing:border-box;">${adjusted}</div></div></div></body></html>`
  }

  for (const vp of [{ width: 360, height: 780, compact: true }, { width: 1280, height: 800, compact: false }] as const) {
    for (const look of ["opal-light", "opal-dark"] as const) {
      const page = await browser.newPage({ viewport: { width: vp.width, height: vp.height }, deviceScaleFactor: 2 })
      try {
        await page.setContent(wrapHtml(markupBusy, look, vp.compact))
        const m10 = await page.evaluate(() => {
          const wrap = document.querySelector<HTMLElement>("[data-store-install-progress]")!
          const svgEl = wrap.querySelector<SVGSVGElement>("svg")!
          const fill = wrap.querySelector<SVGCircleElement>(".store-progress-fill")!
          const wr = wrap.getBoundingClientRect()
          const sr = svgEl.getBoundingClientRect()
          return {
            wrapW: Math.round(wr.width),
            wrapH: Math.round(wr.height),
            svgW: Math.round(sr.width),
            svgH: Math.round(sr.height),
            text: wrap.textContent?.trim() ?? "",
            bannerCount: document.querySelectorAll(".store-progress-banner, [data-store-progress]").length,
            hasDownloadingText: (document.body.textContent ?? "").includes("Downloading package"),
            stroke: getComputedStyle(fill).stroke,
            spin: getComputedStyle(svgEl).animationName,
            drawn: 1 - parseFloat(getComputedStyle(fill).strokeDashoffset) / parseFloat(getComputedStyle(fill).strokeDasharray),
            overflowX: document.documentElement.scrollWidth > window.innerWidth + 1,
          }
        })
        await page.setContent(wrapHtml(markupUnknown, look, vp.compact))
        const spinUnknown = await page.evaluate(() => getComputedStyle(document.querySelector("[data-store-install-progress] svg")!).animationName)
        await page.setContent(wrapHtml(detailBusyMarkup, look, vp.compact))
        const mDetail = await page.evaluate(() => ({
          hasRing: document.querySelector("[data-store-detail] [data-store-install-progress]") !== null,
          bannerCount: document.querySelectorAll(".store-progress-banner, [data-store-progress]").length,
          text: document.querySelector("[data-store-detail] [data-store-install-progress]")?.textContent?.trim() ?? "missing",
          overflowX: document.documentElement.scrollWidth > window.innerWidth + 1,
        }))

        // The button, the ring and Open take turns in one place: nothing around them moves or changes size.
        const boxes = async (state: string, parts: string) => {
          await page.setContent(wrapHtml(state, look, vp.compact))
          // A phone card has a stand-in height until its first drawn frame (content-visibility).
          await page.evaluate(() => new Promise(drawn => requestAnimationFrame(() => requestAnimationFrame(drawn))))
          return await page.evaluate(parts => [...document.querySelectorAll(parts)].map(part => {
            const { x, y, width, height } = part.getBoundingClientRect()
            return `${part.className} ${[x, y, width, height].map(Math.round).join()}`
          }), parts)
        }
        for (const [view, parts, button, ...later] of [
          ["list", "[data-store-card='com.chariox.mail'], [data-store-card='com.chariox.mail'] > *", listGet, markupBusy, listOpen],
          ["App page", ".store-detail-top, .store-detail-top > *, .store-detail-section", detailInstall, detailBusyMarkup, detailOpen],
        ] as const) {
          const place = await boxes(button, parts)
          assert.ok(place.length > 2, `${view}: found its parts`)
          for (const state of later) assert.deepEqual(await boxes(state, parts), place, `${vp.width}x${vp.height} ${look}: the ${view} keeps its places`)
        }

        const expectedWrap = vp.compact ? 44 : 36
        assert.equal(m10.wrapW, expectedWrap, `${vp.width}x${vp.height} ${look}: ring slot width`)
        assert.equal(m10.wrapH, expectedWrap, `${vp.width}x${vp.height} ${look}: ring slot height`)
        assert.equal(m10.svgW, 28, `${vp.width}x${vp.height} ${look}: circular svg width`)
        assert.equal(m10.svgH, 28, `${vp.width}x${vp.height} ${look}: circular svg height`)
        assert.equal(m10.text, "", `${vp.width}x${vp.height} ${look}: no number inside ring`)
        assert.equal(m10.bannerCount, 0, `${vp.width}x${vp.height} ${look}: no top banner`)
        assert.equal(m10.hasDownloadingText, false, `${vp.width}x${vp.height} ${look}: no 'Downloading package' text`)
        assert.notEqual(m10.stroke, "none", `${vp.width}x${vp.height} ${look}: accent stroke applied`)
        assert.equal(m10.spin, "none", `${vp.width}x${vp.height} ${look}: a measured ring stands still`)
        assert.ok(Math.abs(m10.drawn - 0.95) < 0.01, `${vp.width}x${vp.height} ${look}: the arc is drawn at 95 %: ${m10.drawn}`)
        assert.equal(spinUnknown, "store-progress-spin", `${vp.width}x${vp.height} ${look}: a ring without a size turns`)
        assert.equal(m10.overflowX, false, `${vp.width}x${vp.height} ${look}: no horizontal overflow`)
        assert.equal(mDetail.hasRing, true, `${vp.width}x${vp.height} ${look}: detail view shows circular progress ring`)
        assert.equal(mDetail.bannerCount, 0, `${vp.width}x${vp.height} ${look}: detail view has no top banner`)
        assert.equal(mDetail.text, "", `${vp.width}x${vp.height} ${look}: detail ring has no number`)
        assert.equal(mDetail.overflowX, false, `${vp.width}x${vp.height} ${look}: detail view has no horizontal overflow`)
      } finally {
        await page.close()
      }
    }
  }
})

const mailStore = (kernel: FakeKernel, progress: () => Record<string, unknown> | null, install: (requestId: string) => Promise<unknown>, status: () => string = () => "not_installed") => {
  const original = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if (!("Store" in request)) return original<T>(request)
    const asked = request.Store as { action?: string; request_id?: string }
    const publisher = { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true }
    if (asked.action === "progress") return progressAnswer(progress()) as T
    if (asked.action === "install") return await install(asked.request_id!) as T
    if (asked.action === "get") {
      return { Store: { result: {
        kind: "app", store_url: "https://store.example",
        app: {
          app_id: "com.chariox.mail", display_name: "Mail", summary: "Email", description: "Read and triage email.", category: "Communication", version: "1.0.0", publisher,
          min_kernel_protocol: 1040, required_features: ["node-v8"], runtime_engine: "node", package_bytes: 1_000_000, icon_data_url: svg("#111"),
          access_summary: ["Isolated App data"], status: status(), ...(status() === "installed" ? { installation_id: "inst-1", installed_version: "1.0.0", generation: "1" } : {}),
        },
      } } } as T
    }
    if (asked.action !== "list") return original<T>(request)
    return { Store: { result: {
      kind: "listed", store_url: "https://store.example", generated_at_ms: 1_800_000_000_000, expires_at_ms: 1_802_592_000_000, publisher,
      apps: [{
        app_id: "com.chariox.mail", display_name: "Mail", summary: "Email", category: "Communication", version: "1.0.0", publisher, runtime_engine: "node",
        icon_data_url: svg("#111"), status: status(), ...(status() === "installed" ? { installation_id: "inst-1", installed_version: "1.0.0", generation: "1" } : {}),
      }],
    } } } as T
  }
}
const mailCard = "[data-store-card='com.chariox.mail']"
const openStore = async (shell: Awaited<ReturnType<typeof mount>>) => {
  await act(async () => { shell.kernel.setStatus(connected) })
  await settle()
  await shell.click("[data-desktop-builtin='store']")
  for (let i = 0; i < 40 && !shell.doc.querySelector(mailCard); i++) await settle()
}

test("Row 1419: a page that is loaded during an install shows its ring again and follows it to Open", async t => {
  const shell = await mount(t)
  let step = "downloading"
  // Another page (this one before its reload) started the install; this page never asked for it.
  mailStore(shell.kernel, () => ({ app_id: "com.chariox.mail", request_id: "store-before-reload", step, received_bytes: 600, total_bytes: 1000 }),
    async () => assert.fail("the reloaded page must not install again"), () => step === "installed" ? "installed" : "not_installed")
  await openStore(shell)
  const ring = () => shell.doc.querySelector(`${mailCard} [data-store-install-progress]`)
  for (let i = 0; i < 40 && !ring(); i++) await settle()
  assert.equal(ring()?.getAttribute("aria-valuenow"), "48", "60 % of the bytes")
  assert.ok(!shell.doc.querySelector(`${mailCard} [data-store-card-action='install']`), "no Get for an App that is being installed")
  step = "installed"
  for (let i = 0; i < 80 && ring(); i++) await settle()
  assert.equal(shell.doc.querySelector(`${mailCard} [data-store-card-action='open']`)?.textContent, "Open")
})

test("Row 1419: an install that failed before this page was loaded shows neither a ring nor an old error", async t => {
  const shell = await mount(t)
  mailStore(shell.kernel, () => ({ app_id: "com.chariox.mail", request_id: "old", step: "failed", failure: "store_download_timeout" }), async () => assert.fail("no install"))
  await openStore(shell)
  for (let i = 0; i < 5; i++) await settle()
  assert.equal(shell.doc.querySelector(`${mailCard} [data-store-card-action='install']`)?.textContent, "Get")
  assert.ok(!shell.doc.querySelector("[data-store-install-progress], [data-store-action-error]"))
})

test("Row 1419: a failed download says why once, and the next try starts from an empty ring", async t => {
  const shell = await mount(t)
  let measured: Record<string, unknown> | null = null
  let refuse: ((error: Error) => void) | null = null
  mailStore(shell.kernel, () => measured, requestId => {
    measured = { app_id: "com.chariox.mail", request_id: requestId, step: "downloading", received_bytes: 0, total_bytes: 1000 }
    return new Promise((_, reject) => { refuse = reject })
  })
  await openStore(shell)
  const now = () => shell.doc.querySelector(`${mailCard} [data-store-install-progress]`)?.getAttribute("aria-valuenow")
  const get = `${mailCard} [data-store-card-action='install']`
  await shell.click(get)
  measured = { ...measured!, received_bytes: 500 }
  for (let i = 0; i < 80 && now() !== "40"; i++) await settle()
  assert.equal(now(), "40")
  measured = { ...measured, step: "failed", failure: "store_download_timeout" }
  await act(async () => { refuse!(new Error("local transport `store_download_timeout` failed: the Store App package download stalled")) })
  for (let i = 0; i < 80 && !shell.doc.querySelector(get); i++) await settle()
  for (let i = 0; i < 15; i++) await settle()
  const errors = () => [...shell.doc.querySelectorAll("[data-store-window] [role='alert']")].map(node => node.textContent)
  assert.deepEqual(errors(), ["The App download stalled. Check your connection and try again."])

  await shell.click(get)
  for (let i = 0; i < 80 && now() !== "0"; i++) await settle()
  assert.equal(now(), "0", "the second try starts empty")
  assert.deepEqual(errors(), [], "the first error is gone")
})

test("Row 1419: an install goes on when only its answer was lost", async t => {
  const shell = await mount(t)
  let measured: Record<string, unknown> | null = null
  mailStore(shell.kernel, () => measured, async requestId => {
    measured = { app_id: "com.chariox.mail", request_id: requestId, step: "downloading", received_bytes: 250, total_bytes: 1000 }
    throw new Error("the connection to the machine was lost")
  })
  await openStore(shell)
  await shell.click(`${mailCard} [data-store-card-action='install']`)
  for (let i = 0; i < 30; i++) await settle()
  assert.equal(shell.doc.querySelector(`${mailCard} [data-store-install-progress]`)?.getAttribute("aria-valuenow"), "20")
  assert.ok(!shell.doc.querySelector("[data-store-window] [role='alert']"), "no error for an install that runs")
})

test("row 3229: an open question about new rights keeps the Store usable, and Update on the App's page answers it", async t => {
  const shell = await mount(t)
  let step = "awaiting_approval"
  const asked: string[] = []
  mailStore(shell.kernel,
    () => ({ app_id: "com.chariox.mail", request_id: "store-auto-update-1", step, received_bytes: 1000, total_bytes: 1000, new_rights: ["Write to your clipboard"] }),
    async requestId => {
      asked.push(requestId)
      // The kernel goes on with the update it asked about, under that update's own request.
      return { Store: { result: { kind: "install_started", operation: {
        request_id: "store-auto-update-1", phase: "awaiting_approval", installation_id: "inst-1", generation: "2", package_digest: "sha256:00", interaction_id: "int-1", failure: null,
      } } } }
    }, () => step === "installed" ? "installed" : "update_available")
  await openStore(shell)
  for (let i = 0; i < 5; i++) await settle()
  assert.equal(shell.doc.querySelector<HTMLButtonElement>(`${mailCard} [data-store-card-action='update']`)?.disabled, false, "no install runs, the Store stays usable")
  assert.ok(!shell.doc.querySelector("[data-store-install-progress]"))

  await shell.click(mailCard)
  const page = "[data-store-detail='com.chariox.mail']"
  for (let i = 0; i < 40 && !shell.doc.querySelector(`${page} [data-new-rights]`); i++) await settle()
  assert.equal(shell.doc.querySelector(`${page} [data-new-rights]`)?.textContent, "New rights: Write to your clipboard.")
  await shell.click(`${page} [data-store-action='update']`)
  for (let i = 0; i < 20; i++) await settle()
  assert.equal(asked.length, 1)
  assert.ok(!shell.doc.querySelector("[data-new-rights]"), "answered once, the question does not come back")
  assert.ok(shell.doc.querySelector("[data-store-install-progress]"), "the update the kernel asked about is followed from here")
  step = "installed"
  for (let i = 0; i < 80 && !shell.doc.querySelector(`${page} [data-store-action='open']`); i++) await settle()
  assert.equal(shell.doc.querySelector(`${page} [data-store-action='open']`)?.textContent?.trim(), "Open")
  assert.ok(!shell.doc.querySelector("[data-store-window] [role='alert']"))
})

test("Row 1464: Store listing surfaces untrusted publisher pin cleanly instead of claiming the Store is unreachable", async t => {
  const errMsg = plainStoreErrorMessage(
    new Error("local transport `store_publisher_untrusted` failed: Store catalog signer com.chariox (prod-1) is not a trusted publisher pin (code=local_transport_error retryable=false)"),
    "read",
  )
  assert.match(errMsg, /trusted publisher pin/i, "surfaces untrusted publisher pin cause")
  assert.doesNotMatch(errMsg, /isn't reachable/i, "must not claim Store isn't reachable")
  assert.doesNotMatch(errMsg, /code=|local transport|retryable=/i, "must not leak raw transport wrappers")

  const sigMsg = plainStoreErrorMessage(
    new Error("local transport `store_signature_invalid` failed: Store catalog Ed25519 signature verification failed (code=local_transport_error retryable=false)"),
    "read",
  )
  assert.match(sigMsg, /couldn't be verified/i)

  const k1 = new FakeKernel("pinok" as KernelId)
  const k2 = new FakeKernel("pinbad" as KernelId)
  const orig1 = k1.send.bind(k1)
  k1.send = async <T,>(request: Parameters<typeof orig1>[0]): Promise<T> => {
    if ("Store" in request && (request.Store as { action?: string }).action === "list") {
      return {
        Store: {
          result: {
            kind: "listed",
            store_url: "https://store.example",
            generated_at_ms: 1_800_000_000_000,
            expires_at_ms: 1_802_592_000_000,
            publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
            apps: [],
          },
        },
      } as T
    }
    return orig1<T>(request)
  }
  const orig2 = k2.send.bind(k2)
  k2.send = async <T,>(request: Parameters<typeof orig2>[0]): Promise<T> => {
    if ("Store" in request && (request.Store as { action?: string }).action === "list") {
      throw new Error("local transport `store_publisher_untrusted` failed: Store catalog signer com.chariox (prod-1) is not a trusted publisher pin (code=local_transport_error retryable=false)")
    }
    return orig2<T>(request)
  }
  const shell = await mount(t, {
    kernels: [k1, k2],
    entries: [
      { kernelId: "pinok" as KernelId, displayName: "pinok", issuer: "cloud", presence: "online" },
      { kernelId: "pinbad" as KernelId, displayName: "pinbad", issuer: "cloud", presence: "online" },
    ],
  })
  await act(async () => {
    k1.setStatus(connected)
    k2.setStatus(connected)
  })
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-desktop-builtin='store']"); i++) await settle()
  await shell.click("[data-desktop-builtin='store']")
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-store-machine-picker]"); i++) await settle()
  await shell.click("[data-store-machine-picker]")
  await settle()
  const pinBadOption = [...shell.doc.querySelectorAll<HTMLButtonElement>("[role='menuitemradio']")]
    .find(btn => btn.textContent?.trim() === "pinbad")
  assert.ok(pinBadOption, "pinbad machine appears in Store machine picker")
  await act(async () => { pinBadOption!.click() })
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-store-error]"); i++) await settle()
  const shownErr = shell.doc.querySelector("[data-store-error]")?.textContent ?? ""
  assert.match(shownErr, /trusted publisher pin/i, "StoreWindow shows publisher-pin cause to the user")
  assert.doesNotMatch(shownErr, /isn't reachable/i, "StoreWindow does not hide store_publisher_untrusted behind reachability copy")
})

async function runRow1463CrossMachineStoreOpen(t: test.TestContext, compact: boolean) {
  const k1 = new FakeKernel("apps1" as KernelId)
  const k2 = new FakeKernel("apps2" as KernelId)
  const excalidrawCatalog = (installed: boolean) => ({
    Store: {
      result: {
        kind: "listed",
        store_url: "https://store.example",
        generated_at_ms: 1_800_000_000_000,
        expires_at_ms: 1_802_592_000_000,
        publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
        apps: [
          {
            app_id: "com.chariox.excalidraw",
            display_name: "Excalidraw",
            summary: "Whiteboard",
            category: "Drawing",
            version: "1.0.0",
            icon_data_url: svg("#2563eb"),
            package_bytes: 12000,
            status: installed ? "installed" : "not_installed",
            installed_version: installed ? "1.0.0" : null,
            installation_id: installed ? "inst-excalidraw-apps2" : null,
            generation: installed ? 1 : null,
          },
        ],
      },
    },
  })
  const orig1 = k1.send.bind(k1)
  k1.send = async <T,>(request: Parameters<typeof orig1>[0]): Promise<T> => {
    if ("Store" in request && (request.Store as { action?: string }).action === "list") return excalidrawCatalog(false) as T
    return orig1<T>(request)
  }
  const orig2 = k2.send.bind(k2)
  k2.send = async <T,>(request: Parameters<typeof orig2>[0]): Promise<T> => {
    if ("Store" in request && (request.Store as { action?: string }).action === "list") return excalidrawCatalog(true) as T
    return orig2<T>(request)
  }

  const shell = await mount(t, {
    compact,
    kernels: [k1, k2],
    entries: [
      { kernelId: "apps1" as KernelId, displayName: "apps1", issuer: "cloud", presence: "online" },
      { kernelId: "apps2" as KernelId, displayName: "apps2", issuer: "cloud", presence: "online" },
    ],
  })
  await act(async () => {
    k1.setStatus(connected)
    k2.setStatus(connected)
  })
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-desktop-builtin='store']"); i++) await settle()

  // Open Store while apps1 is the active machine.
  await shell.click("[data-desktop-builtin='store']")
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-store-machine-picker]"); i++) await settle()

  // Switch Store's machine picker to apps2, then click Open on Excalidraw.
  await shell.click("[data-store-machine-picker]")
  await settle()
  const apps2Option = [...shell.doc.querySelectorAll<HTMLButtonElement>("[role='menuitemradio']")]
    .find(btn => btn.textContent?.trim() === "apps2")
  assert.ok(apps2Option, `${compact ? "phone" : "desktop"}: apps2 choice appears in Store machine picker`)
  await act(async () => { apps2Option!.click() })
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-store-card='com.chariox.excalidraw'] [data-store-card-action='open']"); i++) await settle()

  const openBtn = shell.doc.querySelector<HTMLButtonElement>("[data-store-card='com.chariox.excalidraw'] [data-store-card-action='open']")
  assert.ok(openBtn, `${compact ? "phone" : "desktop"}: Open button renders for installed Excalidraw on apps2`)
  await act(async () => { openBtn!.click() })
  await settle()
  await settle()

  const appFrame = [...shell.doc.querySelectorAll<HTMLElement>("[data-window-id]")].find(el => el.textContent?.includes("Excalidraw") && !el.querySelector("[data-store-window]"))
  assert.ok(appFrame, `${compact ? "phone" : "desktop"}: Excalidraw window is rendered visibly after clicking Open from Store on another machine`)
  const rectHidden = appFrame!.hasAttribute("hidden") || appFrame!.style.display === "none"
  assert.equal(rectHidden, false, `${compact ? "phone" : "desktop"}: Excalidraw window is not hidden/put-away`)
  assert.equal(appFrame!.getAttribute("data-put-away"), null, `${compact ? "phone" : "desktop"}: Excalidraw window is not marked put-away`)
}

test("Row 1463 (desktop): Store Open for an App installed on another machine switches active machine and shows the App window", async t => {
  await runRow1463CrossMachineStoreOpen(t, false)
})

test("Row 1463 (phone): Store Open for an App installed on another machine switches active machine and shows the App window", async t => {
  await runRow1463CrossMachineStoreOpen(t, true)
})

test("Row 1472: stalled Store package download (store_download_timeout) shows a plain stalled-download message with what to do", async t => {
  const stallMsg = plainStoreErrorMessage(
    new Error("local transport `store_download_timeout` failed: the Store App package download stalled for 30 s; check the connection and try again"),
    "install",
  )
  assert.match(stallMsg, /download stalled/i, "identifies the stalled download")
  assert.match(stallMsg, /check your connection and try again/i, "tells the person what to do next")
  assert.doesNotMatch(stallMsg, /isn't reachable/i, "must not claim Store isn't reachable on a mid-body stall")
  assert.doesNotMatch(stallMsg, /store_download_timeout|local transport|code=|retryable=/i, "must not leak raw kernel or transport wrappers")

  const capMsg = plainStoreErrorMessage(
    new Error("local transport `store_download_timeout` failed: Store App package download took longer than 180 s; check the connection and try again"),
    "install",
  )
  assert.match(capMsg, /download stalled/i, "maps size-cap store_download_timeout to stalled-download guidance")
  assert.doesNotMatch(capMsg, /isn't reachable/i)

  const unavailableMsg = plainStoreErrorMessage(
    new Error("local transport `store_unavailable` failed: HTTP 503 from Store"),
    "install",
  )
  assert.match(unavailableMsg, /isn't reachable/i, "store_unavailable keeps reachability copy")

  const signInMsg = plainStoreErrorMessage(
    new Error("local transport `store_auth_required` failed: Store address https://store.private.test asks for a sign-in; this machine cannot read it (code=local_transport_error retryable=false)"),
    "read",
  )
  assert.match(signInMsg, /https:\/\/store\.private\.test/, "names the Store address")
  assert.match(signInMsg, /asks for a sign-in/i, "states that the Store address asks for a sign-in")
  assert.match(signInMsg, /this machine can't read it/i, "states that this machine cannot read it")
  assert.doesNotMatch(signInMsg, /verified|try again later|store_auth_required|local transport|code=|retryable=/i)

  const shell = await mount(t)
  const original = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async <T,>(request: Record<string, unknown>) => {
    if ("Store" in request) {
      const action = (request.Store as { action?: string }).action
      if (action === "list") {
        return {
          Store: {
            result: {
              kind: "listed",
              store_url: "https://registry.example.test",
              generated_at_ms: 1_800_000_000_000,
              expires_at_ms: 1_802_592_000_000,
              publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
              apps: [{
                app_id: "com.chariox.excalidraw",
                display_name: "Excalidraw",
                summary: "Whiteboard",
                category: "Drawing",
                version: "1.0.0",
                publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                runtime_engine: "node",
                icon_data_url: svg("#2563eb"),
                status: "not_installed",
              }],
            },
          },
        } as T
      }
      if (action === "install") {
        throw new Error("local transport `store_download_timeout` failed: the Store App package download stalled for 30 s; check the connection and try again")
      }
    }
    return original<T>(request)
  }

  await act(async () => { shell.kernel.setStatus(connected) })
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-desktop-builtin='store']"); i++) await settle()
  await shell.click("[data-desktop-builtin='store']")
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-store-card='com.chariox.excalidraw'] [data-store-card-action='install']"); i++) await settle()

  await shell.click("[data-store-card='com.chariox.excalidraw'] [data-store-card-action='install']")
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-store-action-error]"); i++) await settle()
  const shownErr = shell.doc.querySelector("[data-store-action-error]")?.textContent ?? ""
  assert.match(shownErr, /download stalled/i, "StoreWindow shows stalled-download copy on store_download_timeout")
  assert.match(shownErr, /check your connection and try again/i)
  assert.doesNotMatch(shownErr, /isn't reachable/i)
})

test("row 1469: Store defaults to an online Store-enabled machine instead of an offline or unconfigured machine", async t => {
  const lima = new FakeKernel(id("lima-phoneusb"))
  const k9afb = new FakeKernel(id("9afb"))
  const studio = new FakeKernel(id("studio-online"))
  const asked: string[] = []

  for (const [label, kernel, reply] of [
    ["lima-phoneusb", lima, null],
    ["9afb", k9afb, { Store: { result: { kind: "not_configured" } } }],
    [
      "studio-online",
      studio,
      {
        Store: {
          result: {
            kind: "listed",
            store_url: "https://store.chariox.com",
            generated_at_ms: 1_800_000_000_000,
            expires_at_ms: 1_802_592_000_000,
            publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
            apps: [
              {
                app_id: "com.chariox.todo",
                display_name: "Todo",
                summary: "Tasks",
                category: "Productivity",
                version: "2.0.0",
                publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                runtime_engine: "node",
                icon_data_url: null,
                status: "not_installed",
              },
            ],
          },
        },
      },
    ],
  ] as const) {
    const orig = kernel.send.bind(kernel)
    kernel.send = async <T,>(request: Parameters<typeof orig>[0]): Promise<T> => {
      if ("Store" in request) {
        asked.push(label)
        if (reply) return reply as T
        throw new Error("unreachable")
      }
      return orig<T>(request)
    }
  }

  const shell = await mount(t, {
    entries: [
      { kernelId: id("lima-phoneusb"), displayName: "lima-phoneusb", machineId: "lima", issuer: "cloud", presence: "offline" },
      { kernelId: id("9afb"), displayName: "9AFB", machineId: "9afb", issuer: "cloud", presence: "online" },
      { kernelId: id("studio-online"), displayName: "Studio", machineId: "studio", issuer: "cloud", presence: "online" },
    ],
    kernels: [lima, k9afb, studio],
    localKernelId: id("lima-phoneusb"),
  })
  await act(async () => {
    lima.setStatus({ state: "unreachable", reason: "The machine is not answering." })
    k9afb.setStatus(connected)
    studio.setStatus(connected)
  })
  await settle()
  await shell.click("[data-desktop-builtin='store']")
  for (let i = 0; i < 12; i++) await settle()

  assert.ok(!asked.includes("lima-phoneusb"), `must not default to unreachable lima-phoneusb; asked=${JSON.stringify(asked)}`)
  assert.equal(shell.doc.querySelector("[data-store-machine-picker]")?.textContent?.trim(), "Studio")
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.todo']"), "catalog from Studio rendered cleanly")
})

test("row 2575: plainStoreErrorMessage explains device_locked clearly instead of claiming the Store is unreachable", () => {
  const pinErr = new Error("local transport `store` failed: This device is locked. Enter your PIN to unlock. (code=device_locked retryable=false)")
  assert.equal(plainStoreErrorMessage(pinErr, "read"), "This device is locked. Enter your PIN to unlock.")
  assert.equal(plainStoreErrorMessage(pinErr, "install"), "This device is locked. Enter your PIN to unlock.")

  const swipeErr = new Error("kernel transport `store` failed: This device is locked. Swipe up on its screen to unlock. (code=device_locked retryable=false)")
  assert.equal(plainStoreErrorMessage(swipeErr, "read"), "This device is locked. Swipe up on its screen to unlock.")

  assert.equal(plainStoreErrorMessage("device_locked", "read"), "This device is locked. Unlock it to use the Store.")
  assert.equal(plainStoreErrorMessage("device_locked", "install"), "This device is locked. Unlock it to install Apps from the Store.")
})

test("row 2575: Store explains a locked phone, keeps it selected, and reloads automatically after unlock", async t => {
  const shell = await mount(t, {})
  const original = shell.kernel.send.bind(shell.kernel)
  let deviceLocked = false
  const lockedError = () => new Error("local transport `store` failed: This device is locked. Enter your PIN to unlock. (code=device_locked retryable=false)")

  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("Store" in request) {
      if (deviceLocked) throw lockedError()
      const action = (request.Store as { action?: string }).action
      if (action === "list") {
        return {
          Store: {
            result: {
              kind: "listed",
              store_url: "https://store.chariox.com",
              generated_at_ms: 1_800_000_000_000,
              expires_at_ms: 1_802_592_000_000,
              publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
              apps: [
                {
                  app_id: "com.chariox.sheets",
                  display_name: "Sheets",
                  summary: "Spreadsheets",
                  category: "Productivity",
                  version: "1.0.0",
                  publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                  runtime_engine: "node",
                  icon_data_url: null,
                  status: "not_installed",
                },
              ],
            },
          },
        } as T
      }
      if (action === "progress") return progressAnswer(null) as T
      if (action === "install") {
        if (deviceLocked) throw lockedError()
      }
    }
    return original<T>(request)
  }

  const kernelId = id("k1")
  const lockState = (locked: boolean) => ({
    pin_configured: true,
    pin_length: 4,
    locked,
    chariox_locked: locked,
    shell_locked: false,
    screen_blanked: false,
    auto_lock_secs: 60,
    failed_attempts: 0,
    enforced_for_client: true,
    talk_while_locked: true,
    hey_phone_while_locked: false,
  })
  // Connect once so the Store tile is known on the Desk, then lock before opening Store.
  await act(async () => {
    shell.kernel.setStatus(connected)
    shell.data.put(deviceLockResource, kernelId, undefined, lockState(false))
  })
  for (let i = 0; i < 20 && !shell.doc.querySelector("[data-desktop-builtin='store']"); i++) await settle()
  assert.ok(shell.doc.querySelector("[data-desktop-builtin='store']"), "Store tile appeared while unlocked")

  deviceLocked = true
  await act(async () => {
    shell.data.put(deviceLockResource, kernelId, undefined, lockState(true))
  })
  await shell.click("[data-desktop-builtin='store']")
  for (let i = 0; i < 20 && !shell.doc.querySelector("[data-store-error]"); i++) await settle()

  const lockedNotice = shell.doc.querySelector("[data-store-error]")?.textContent ?? ""
  assert.equal(lockedNotice, "This device is locked. Enter your PIN to unlock.")
  assert.doesNotMatch(lockedNotice, /isn't reachable/i)
  assert.ok(shell.doc.querySelector("[data-store-locked='true']"), "marks Store empty state as device-locked")

  // Unlocking the phone clears the lock explanation and loads the catalog without pressing Retry.
  deviceLocked = false
  await act(async () => {
    shell.data.put(deviceLockResource, kernelId, undefined, lockState(false))
  })
  for (let i = 0; i < 25 && !shell.doc.querySelector("[data-store-card='com.chariox.sheets']"); i++) await settle()
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.sheets']"), "catalog loads automatically after unlock")
  assert.equal(shell.doc.querySelector("[data-store-error]"), null, "lock error clears after unlock")

  // Locking again after catalog is cached and attempting Install explains the lock clearly and clears on unlock.
  deviceLocked = true
  await act(async () => {
    shell.data.put(deviceLockResource, kernelId, undefined, lockState(true))
  })
  await shell.click("[data-store-card='com.chariox.sheets'] [data-store-card-action='install']")
  for (let i = 0; i < 25 && !shell.doc.querySelector("[data-store-action-error]"); i++) await settle()
  const actionErr = shell.doc.querySelector("[data-store-action-error]")?.textContent ?? ""
  assert.equal(actionErr, "This device is locked. Enter your PIN to unlock.")
  assert.doesNotMatch(actionErr, /couldn't start/i)

  deviceLocked = false
  await act(async () => {
    shell.data.put(deviceLockResource, kernelId, undefined, lockState(false))
  })
  for (let i = 0; i < 20 && shell.doc.querySelector("[data-store-action-error]"); i++) await settle()
  assert.equal(shell.doc.querySelector("[data-store-action-error]"), null, "lock install error clears automatically on unlock")
})

test("Store search shows an accessible Clear search button while non-empty and clears and refocuses on press", async t => {
  const shell = await mount(t)
  const orig = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async <T,>(request: Parameters<typeof orig>[0]): Promise<T> => {
    if ("Store" in request && (request.Store as { action?: string }).action === "list") {
      return {
        Store: {
          result: {
            kind: "listed",
            store_url: "https://store.example",
            generated_at_ms: 1_800_000_000_000,
            expires_at_ms: 1_802_592_000_000,
            publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
            apps: [
              {
                app_id: "com.chariox.mail",
                display_name: "Mail",
                summary: "Email",
                category: "Communication",
                version: "1.0.0",
                publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                runtime_engine: "node",
                icon_data_url: null,
                status: "not_installed",
              },
              {
                app_id: "com.chariox.calendar",
                display_name: "Calendar",
                summary: "Schedule",
                category: "Productivity",
                version: "1.0.0",
                publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                runtime_engine: "node",
                icon_data_url: null,
                status: "not_installed",
              },
            ],
          },
        },
      } as T
    }
    return orig<T>(request)
  }
  await openStore(shell)
  const input = shell.doc.querySelector<HTMLInputElement>("[data-store-search]")!
  assert.ok(input, "Store search input present")
  assert.equal(shell.doc.querySelector("[data-store-search-clear]"), null, "Clear search button hidden when empty")
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.mail']"))
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.calendar']"))

  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(input, "Mail")
    input.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  await settle()
  const clearBtn = shell.doc.querySelector<HTMLButtonElement>("button[data-store-search-clear]")
  assert.ok(clearBtn, "Clear search button appears when text is entered")
  assert.equal(clearBtn.getAttribute("aria-label"), "Clear search")
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.mail']"))
  assert.equal(shell.doc.querySelector("[data-store-card='com.chariox.calendar']"), null, "filtered while query is set")

  await act(async () => { clearBtn.click() })
  await settle()
  assert.equal(input.value, "", "query cleared")
  assert.equal(shell.doc.querySelector("[data-store-search-clear]"), null, "Clear search button hidden after clearing")
  assert.equal(shell.doc.activeElement, input, "focus returns to search input after clearing")
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.calendar']"), "all apps restored after clearing")
})

test("Row 1600: cold Store renders Loading Store on frame 1 instead of flashing No matching Apps found", async t => {
  await import("./test-dom.js")
  const kernelId = id("store-cold")
  const kernelSnapshot = { byId: { [kernelId]: { connectivity: { state: "connected" as const, protocol: 1040 } } } }
  const kernelStore = {
    get: () => kernelSnapshot,
    subscribe: () => () => {},
  }
  const navigator = {
    kernels: kernelStore,
    requestKernel: () => new Promise(() => {}),
    watchKernelResource: () => () => {},
  } as unknown as Navigator
  const kernels = [{
    id: kernelId,
    name: "Studio",
    machineName: "studio",
    shared: false,
    connectivity: { state: "connected", protocol: 1040 },
    projects: [],
  }] as unknown as readonly OutlineKernel[]

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => root.unmount()); host.remove() })

  let firstCommitText = ""
  function Probe() {
    useLayoutEffect(() => {
      firstCommitText = host.textContent ?? ""
    }, [])
    return (
      <StoreWindow
        navigator={navigator}
        kernels={kernels}
        initialKernelId={kernelId}
        compact={false}
        openApp={() => {}}
      />
    )
  }

  await act(async () => { root.render(<Probe />) })
  assert.match(firstCommitText, /Loading Store…/, `frame 1 before effect must show Loading Store…, got: ${firstCommitText}`)
  assert.doesNotMatch(firstCommitText, /No matching Apps found/, `frame 1 must never flash No matching Apps found, got: ${firstCommitText}`)
})

test("Row 1600: catalog and detail read errors stay scoped independently without hanging in Loading Store or Loading App details", async t => {
  await import("./test-dom.js")
  const k1 = id("store-err-a")
  const k2 = id("store-err-b")
  const kernelSnapshot = {
    byId: {
      [k1]: { connectivity: { state: "connected" as const, protocol: 1040 } },
      [k2]: { connectivity: { state: "connected" as const, protocol: 1040 } },
    },
  }
  let resolveK2Catalog: ((value: unknown) => void) | null = null
  let failK2Catalog = false
  const catalogReply = {
    Store: {
      result: {
        kind: "listed",
        store_url: "https://store.example",
        generated_at_ms: 1,
        expires_at_ms: 2,
        publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
        apps: [{
          app_id: "com.chariox.mail",
          display_name: "Mail",
          summary: "Mail",
          category: "Communication",
          version: "1.0.0",
          publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
          runtime_engine: "node",
          icon_data_url: null,
          status: "not_installed",
        }],
      },
    },
  }
  const detailReply = {
    Store: {
      result: {
        kind: "app",
        store_url: "https://store.example",
        app: {
          ...catalogReply.Store.result.apps[0]!,
          description: "Mail detail",
          package_bytes: 1024,
          access_summary: ["Mail"],
        },
      },
    },
  }
  const navigator = {
    kernels: { get: () => kernelSnapshot, subscribe: () => () => {} },
    requestKernel: async (target: KernelId, req: { Store?: { action?: string } }) => {
      const action = req.Store?.action
      if (target === k1) return action === "get" ? detailReply : catalogReply
      if (action === "get") throw new Error("detail_missing")
      if (failK2Catalog) throw new Error("catalog_offline")
      return new Promise(resolve => { resolveK2Catalog = resolve })
    },
    watchKernelResource: () => () => {},
  } as unknown as Navigator
  const kernels = [
    { id: k1, name: "Alpha", machineName: "alpha", shared: false, connectivity: { state: "connected", protocol: 1040 }, projects: [] },
    { id: k2, name: "Beta", machineName: "beta", shared: false, connectivity: { state: "connected", protocol: 1040 }, projects: [] },
  ] as unknown as readonly OutlineKernel[]

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => root.unmount()); host.remove() })

  await act(async () => {
    root.render(<StoreWindow navigator={navigator} kernels={kernels} initialKernelId={k1} compact={false} openApp={() => {}} />)
  })
  await settle()
  // Open detail on Alpha
  await act(async () => { host.querySelector<HTMLElement>("[data-store-card='com.chariox.mail']")?.click() })
  await settle()
  assert.ok(host.querySelector("[data-store-detail='com.chariox.mail']"))

  // Scenario 2: switch to Beta where detail fails BEFORE catalog resolves; catalog resolving must NOT wipe detail error
  await act(async () => { host.querySelector<HTMLButtonElement>("[data-store-machine-picker]")?.click() })
  await settle()
  const betaOption = [...document.querySelectorAll<HTMLButtonElement>("[role='menuitemradio'], [role='option'], button")]
    .find(el => el.textContent?.includes("Beta") && !el.hasAttribute("data-store-machine-picker"))
  assert.ok(betaOption, "machine picker lists Beta")
  await act(async () => { betaOption.click() })
  await settle()
  assert.ok(host.querySelector("[data-store-error]"), "detail error shown after loadDetail rejects")
  await act(async () => { resolveK2Catalog?.(catalogReply) })
  await settle()
  assert.ok(host.querySelector("[data-store-error]"), "catalog resolving must not clear detail error or hang Loading App details")

  // Scenario 1: catalog fails on Beta while on detail, then Back must show catalog error instead of hanging Loading Store
  failK2Catalog = true
  await act(async () => { host.querySelector<HTMLButtonElement>("[data-store-back]")?.click() })
  await settle()
  // Trigger a fresh switch back to Alpha -> detail -> fresh unreachable machine Gamma
  const k3 = id("store-err-c")
  ;(kernelSnapshot.byId as Record<string, unknown>)[k3] = { connectivity: { state: "connected" as const, protocol: 1040 } }
  const kernels3 = [
    ...kernels,
    { id: k3, name: "Gamma", machineName: "gamma", shared: false, connectivity: { state: "connected", protocol: 1040 }, projects: [] },
  ] as unknown as readonly OutlineKernel[]
  await act(async () => {
    root.render(<StoreWindow navigator={navigator} kernels={kernels3} initialKernelId={k1} compact={false} openApp={() => {}} />)
  })
  await settle()
  await act(async () => { host.querySelector<HTMLElement>("[data-store-card='com.chariox.mail']")?.click() })
  await settle()
  await act(async () => { host.querySelector<HTMLButtonElement>("[data-store-machine-picker]")?.click() })
  await settle()
  const gammaOption = [...document.querySelectorAll<HTMLButtonElement>("[role='menuitemradio'], [role='option'], button")]
    .find(el => el.textContent?.includes("Gamma") && !el.hasAttribute("data-store-machine-picker"))
  assert.ok(gammaOption, "machine picker lists Gamma")
  await act(async () => { gammaOption.click() })
  await settle()
  await act(async () => { host.querySelector<HTMLButtonElement>("[data-store-back]")?.click() })
  await settle()
  assert.ok(host.querySelector("[data-store-error]"), "returning Back after catalog failure on Gamma must show error instead of hanging Loading Store")
  assert.doesNotMatch(host.textContent ?? "", /Loading Store…/)
})

test("Row 1600: compact Store keeps above-the-fold cards out of content-visibility:auto so cards do not jump on frame 1", async () => {
  const { storeStyles } = await import("./programs/store-styles.js")
  assert.doesNotMatch(
    storeStyles,
    /\.store-window\[data-compact="true"\]\s+\.store-card\s*\{[^}]*content-visibility\s*:\s*auto/,
    "above-the-fold compact store cards must not use content-visibility:auto with a stand-in height that shifts cards after frame 1",
  )
  assert.match(
    storeStyles,
    /\.store-window\[data-compact="true"\]\s+\.store-card:nth-child\(n\s*\+\s*9\)\s*\{[^}]*content-visibility\s*:\s*auto[^}]*contain-intrinsic-size\s*:/,
    "off-screen compact store cards below the initial fold retain content-visibility:auto and contain-intrinsic-size",
  )
})

test("row 2584 (phone): Store install failure shows inline error once without opening a duplicate bottom sheet", async t => {
  const shell = await mount(t, { compact: true })
  const original = shell.kernel.send.bind(shell.kernel)
  let installReqId: string | null = null
  let approved = false

  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("Store" in request) {
      const action = (request.Store as { action?: string }).action
      if (action === "list") {
        return {
          Store: {
            result: {
              kind: "listed",
              store_url: "https://registry.example.test",
              generated_at_ms: 1_800_000_000_000,
              expires_at_ms: 1_802_592_000_000,
              publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
              apps: [{
                app_id: "com.chariox.todo",
                display_name: "Todo",
                summary: "Tasks and checklists",
                category: "Productivity",
                version: "2.3.1",
                publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                runtime_engine: "node",
                icon_data_url: svg("#2563eb"),
                status: "not_installed",
              }],
            },
          },
        } as T
      }
      if (action === "get") {
        return {
          Store: {
            result: {
              kind: "app",
              store_url: "https://registry.example.test",
              app: {
                app_id: "com.chariox.todo",
                display_name: "Todo",
                summary: "Tasks and checklists",
                description: "Organize tasks.",
                category: "Productivity",
                version: "2.3.1",
                publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                min_kernel_protocol: 1040,
                required_features: ["node-v8"],
                runtime_engine: "node",
                package_bytes: 24576,
                icon_data_url: svg("#2563eb"),
                access_summary: ["Isolated App data stored on the chosen machine"],
                status: "not_installed",
              },
            },
          },
        } as T
      }
      if (action === "install") {
        installReqId = (request.Store as { request_id: string }).request_id
        return {
          Store: {
            result: {
              kind: "install_started",
              operation: {
                request_id: installReqId,
                phase: "awaiting_approval",
                installation_id: null,
                generation: null,
                package_digest: "sha256:00",
                interaction_id: "int-todo-inline",
                failure: null,
              },
            },
          },
        } as T
      }
      if (action === "progress") {
        if (!installReqId) return progressAnswer(null) as T
        return progressAnswer(approved
          ? {
            app_id: "com.chariox.todo",
            request_id: installReqId,
            step: "failed",
            received_bytes: 24576,
            total_bytes: 24576,
            failure: "app_lifecycle_registration",
          }
          : {
            app_id: "com.chariox.todo",
            request_id: installReqId,
            step: "awaiting_approval",
            received_bytes: 24576,
            total_bytes: 24576,
            failure: null,
          }) as T
      }
    }
    if ("GetAppInstallOperation" in request) {
      return {
        AppInstallOperationStatus: {
          operation: {
            request_id: installReqId ?? "unknown",
            phase: approved ? "failed" : "awaiting_approval",
            installation_id: null,
            generation: null,
            package_digest: "sha256:00",
            interaction_id: "int-todo-inline",
            failure: approved ? "app_lifecycle_registration" : null,
          },
        },
      } as T
    }
    if ("AnswerUserDomainInteraction" in request) {
      const answer = request.AnswerUserDomainInteraction as { interaction_id: string }
      approved = true
      queueMicrotask(() => {
        shell.kernel.emit({ event: "passkey_prompts_changed", prompts: [] } as never)
      })
      return { UserDomainInteractionAnswered: { interaction_id: answer.interaction_id } } as T
    }
    return original<T>(request)
  }

  await act(async () => { shell.kernel.setStatus(connected) })
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-desktop-builtin='store']"); i++) await settle()
  await shell.click("[data-desktop-builtin='store']")
  for (let i = 0; i < 80 && !shell.doc.querySelector("[data-store-card='com.chariox.todo']"); i++) await settle()

  await shell.click("[data-store-card='com.chariox.todo']")
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-store-action='install']"); i++) await settle()
  await shell.click("[data-store-action='install']")
  for (let i = 0; i < 40 && !installReqId; i++) await settle()
  assert.ok(installReqId, "Store sent install request")

  await act(async () => {
    shell.kernel.emit({
      event: "passkey_prompts_changed",
      prompts: [{
        kind: "app_install",
        session_id: "",
        interaction_id: "int-todo-inline",
        title: "Install App",
        message: "Install this App with the declared capabilities?",
        approve_choice_id: "approve",
        refuse_choice_id: "decline",
        requested_at_ms: Date.now(),
        expires_at_ms: Number.MAX_SAFE_INTEGER,
        app_install: {
          request_id: installReqId,
          operation: "install",
          review: { appId: "com.chariox.todo", publisherName: "Chariox", version: "2.3.1" },
        },
      }],
    } as never)
  })
  for (let i = 0; i < 60 && !shell.doc.querySelector("[data-passkey-prompt='int-todo-inline'] [data-passkey-popup-approve]"); i++) await settle()
  assert.ok(shell.doc.querySelector("[data-passkey-prompt='int-todo-inline']"), "approval prompt rendered")

  const approveInline = shell.doc.querySelector<HTMLButtonElement>("[data-passkey-prompt='int-todo-inline'] [data-passkey-popup-approve]")
  assert.ok(approveInline && !approveInline.disabled, "approval button is enabled")
  const formInline = shell.doc.querySelector<HTMLFormElement>("[data-passkey-prompt='int-todo-inline'] form.passkey-popup-form")!
  await act(async () => { formInline.dispatchEvent(new shell.doc.defaultView!.Event("submit", { bubbles: true, cancelable: true })) })
  for (let i = 0; i < 80 && !shell.doc.querySelector("[data-store-action-error]"); i++) await settle()
  // Let PasskeyHub's own install-follow poll settle as well so a duplicate sheet would have appeared if unsuppressed.
  for (let i = 0; i < 6; i++) await settle()

  assert.equal(shell.doc.querySelectorAll("[data-store-action-error]").length, 1, "Store shows the install error inline once")
  assert.equal(
    shell.doc.querySelector("[data-store-action-error]")?.textContent,
    "The App couldn't start reliably. Check for an updated version or contact the publisher.",
  )
  assert.equal(
    shell.doc.querySelectorAll("[data-app-install-failure]").length,
    0,
    "PasskeyPopup must not open a duplicate failure bottom sheet while Store displays the failure inline",
  )
})

test("row 2584 (phone): standalone install failure sheet uses the App's human name and OK without a Back button", async t => {
  const shell = await mount(t, { compact: true })
  const original = shell.kernel.send.bind(shell.kernel)
  let approved = false
  const reqId = "req-standalone-todo-fail"

  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("Store" in request && (request.Store as { action?: string }).action === "progress") {
      return progressAnswer(approved
        ? {
          app_id: "com.chariox.todo",
          request_id: reqId,
          step: "failed",
          received_bytes: 24576,
          total_bytes: 24576,
          failure: "app_lifecycle_registration",
        }
        : null) as T
    }
    if ("GetAppInstallOperation" in request) {
      return {
        AppInstallOperationStatus: {
          operation: {
            request_id: reqId,
            phase: approved ? "failed" : "awaiting_approval",
            installation_id: null,
            generation: null,
            package_digest: "sha256:00",
            interaction_id: "int-todo-standalone",
            failure: approved ? "app_lifecycle_registration" : null,
          },
        },
      } as T
    }
    if ("AnswerUserDomainInteraction" in request) {
      const answer = request.AnswerUserDomainInteraction as { interaction_id: string }
      approved = true
      queueMicrotask(() => {
        shell.kernel.emit({ event: "passkey_prompts_changed", prompts: [] } as never)
      })
      return { UserDomainInteractionAnswered: { interaction_id: answer.interaction_id } } as T
    }
    return original<T>(request)
  }

  await act(async () => { shell.kernel.setStatus(connected) })
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-desktop-builtin='store']"); i++) await settle()

  await act(async () => {
    shell.kernel.emit({
      event: "passkey_prompts_changed",
      prompts: [{
        kind: "app_install",
        session_id: "",
        interaction_id: "int-todo-standalone",
        title: "Install App",
        message: "Install this App with the declared capabilities?",
        approve_choice_id: "approve",
        refuse_choice_id: "decline",
        requested_at_ms: Date.now(),
        expires_at_ms: Number.MAX_SAFE_INTEGER,
        app_install: {
          request_id: reqId,
          operation: "install",
          review: { appId: "com.chariox.todo", publisherName: "Chariox", version: "2.3.1" },
        },
      }],
    } as never)
  })
  for (let i = 0; i < 60 && !shell.doc.querySelector("[data-passkey-prompt='int-todo-standalone'] [data-passkey-popup-approve]"); i++) await settle()
  const approveStandalone = shell.doc.querySelector<HTMLButtonElement>("[data-passkey-prompt='int-todo-standalone'] [data-passkey-popup-approve]")
  assert.ok(approveStandalone && !approveStandalone.disabled, "standalone approval button is enabled")
  const formStandalone = shell.doc.querySelector<HTMLFormElement>("[data-passkey-prompt='int-todo-standalone'] form.passkey-popup-form")!
  await act(async () => { formStandalone.dispatchEvent(new shell.doc.defaultView!.Event("submit", { bubbles: true, cancelable: true })) })

  for (let i = 0; i < 80 && !shell.doc.querySelector("[data-app-install-failure]"); i++) await settle()
  const sheet = shell.doc.querySelector<HTMLElement>("[data-app-install-failure]")
  assert.ok(sheet, "standalone failure sheet opens when Store is not open")
  const dialog = sheet!.closest<HTMLElement>("[role='dialog']")
  assert.ok(dialog, "failure sheet sits in a dialog overlay")
  assert.equal(dialog!.getAttribute("aria-label"), "Install Todo")
  assert.equal(sheet!.querySelector(".passkey-popup-meta")?.textContent, "Install Todo")
  assert.equal(sheet!.querySelector(".interaction-message")?.textContent, "The App couldn't start reliably. Check for an updated version or contact the publisher.")
  assert.doesNotMatch(dialog!.textContent ?? "", /com\.chariox\.todo/, "raw package id must never appear in the failure sheet")
  assert.equal(dialog!.querySelector("[data-sheet-back]"), null, "failure alert sheet must not show a Back header button")
  assert.ok(sheet!.querySelector("[data-app-install-failure-ok]"), "failure alert sheet keeps its OK button")

  await shell.click("[data-app-install-failure-ok]")
  await settle()
  assert.equal(shell.doc.querySelector("[data-app-install-failure]"), null, "clicking OK dismisses the failure sheet")
})

test("row 2584 (phone): suppressed install failure surfaces standalone when Store switches machines before showing it inline", async t => {
  const k1 = new FakeKernel("studio-a" as KernelId)
  const k2 = new FakeKernel("studio-b" as KernelId)
  let installReqId: string | null = null
  let approved = false
  let hubObservedFailure = false
  const progressGate: { release: (() => void) | null } = { release: null }

  const todoCatalog = {
    Store: {
      result: {
        kind: "listed",
        store_url: "https://registry.example.test",
        generated_at_ms: 1_800_000_000_000,
        expires_at_ms: 1_802_592_000_000,
        publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
        apps: [{
          app_id: "com.chariox.todo",
          display_name: "Todo",
          summary: "Tasks and checklists",
          category: "Productivity",
          version: "2.3.1",
          publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
          runtime_engine: "node",
          icon_data_url: svg("#2563eb"),
          status: "not_installed",
        }],
      },
    },
  }

  const orig1 = k1.send.bind(k1)
  k1.send = async <T,>(request: Parameters<typeof orig1>[0]): Promise<T> => {
    if ("Store" in request) {
      const action = (request.Store as { action?: string }).action
      if (action === "list") return todoCatalog as T
      if (action === "get") {
        return {
          Store: {
            result: {
              kind: "app",
              store_url: "https://registry.example.test",
              app: {
                app_id: "com.chariox.todo",
                display_name: "Todo",
                summary: "Tasks and checklists",
                description: "Organize tasks.",
                category: "Productivity",
                version: "2.3.1",
                publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
                min_kernel_protocol: 1040,
                required_features: ["node-v8"],
                runtime_engine: "node",
                package_bytes: 24576,
                icon_data_url: svg("#2563eb"),
                access_summary: ["Isolated App data stored on the chosen machine"],
                status: "not_installed",
              },
            },
          },
        } as T
      }
      if (action === "install") {
        installReqId = (request.Store as { request_id: string }).request_id
        return {
          Store: {
            result: {
              kind: "install_started",
              operation: {
                request_id: installReqId,
                phase: "awaiting_approval",
                installation_id: null,
                generation: null,
                package_digest: "sha256:00",
                interaction_id: "int-todo-switch",
                failure: null,
              },
            },
          },
        } as T
      }
      if (action === "progress") {
        if (!installReqId) return progressAnswer(null) as T
        if (approved) {
          // Hold Store's independent progress read until after PasskeyHub observes failure and Store switches machines.
          await new Promise<void>(resolve => { progressGate.release = resolve })
        }
        return progressAnswer({
          app_id: "com.chariox.todo",
          request_id: installReqId,
          step: "awaiting_approval",
          received_bytes: 24576,
          total_bytes: 24576,
          failure: null,
        }) as T
      }
    }
    if ("GetAppInstallOperation" in request) {
      if (approved) hubObservedFailure = true
      return {
        AppInstallOperationStatus: {
          operation: {
            request_id: installReqId ?? "unknown",
            phase: approved ? "failed" : "awaiting_approval",
            installation_id: null,
            generation: null,
            package_digest: "sha256:00",
            interaction_id: "int-todo-switch",
            failure: approved ? "app_lifecycle_registration" : null,
          },
        },
      } as T
    }
    if ("AnswerUserDomainInteraction" in request) {
      const answer = request.AnswerUserDomainInteraction as { interaction_id: string }
      approved = true
      queueMicrotask(() => {
        k1.emit({ event: "passkey_prompts_changed", prompts: [] } as never)
      })
      return { UserDomainInteractionAnswered: { interaction_id: answer.interaction_id } } as T
    }
    return orig1<T>(request)
  }

  const orig2 = k2.send.bind(k2)
  k2.send = async <T,>(request: Parameters<typeof orig2>[0]): Promise<T> => {
    if ("Store" in request && (request.Store as { action?: string }).action === "list") return todoCatalog as T
    if ("Store" in request && (request.Store as { action?: string }).action === "progress") return progressAnswer(null) as T
    return orig2<T>(request)
  }

  const shell = await mount(t, {
    compact: true,
    kernels: [k1, k2],
    entries: [
      { kernelId: "studio-a" as KernelId, displayName: "Studio A", issuer: "cloud", presence: "online" },
      { kernelId: "studio-b" as KernelId, displayName: "Studio B", issuer: "cloud", presence: "online" },
    ],
  })
  await act(async () => {
    k1.setStatus(connected)
    k2.setStatus(connected)
  })
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-desktop-builtin='store']"); i++) await settle()
  await shell.click("[data-desktop-builtin='store']")
  for (let i = 0; i < 80 && !shell.doc.querySelector("[data-store-card='com.chariox.todo']"); i++) await settle()

  await shell.click("[data-store-card='com.chariox.todo']")
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-store-action='install']"); i++) await settle()
  await shell.click("[data-store-action='install']")
  for (let i = 0; i < 40 && !installReqId; i++) await settle()
  assert.ok(installReqId, "Store started install on Studio A")

  await act(async () => {
    k1.emit({
      event: "passkey_prompts_changed",
      prompts: [{
        kind: "app_install",
        session_id: "",
        interaction_id: "int-todo-switch",
        title: "Install App",
        message: "Install this App with the declared capabilities?",
        approve_choice_id: "approve",
        refuse_choice_id: "decline",
        requested_at_ms: Date.now(),
        expires_at_ms: Number.MAX_SAFE_INTEGER,
        app_install: {
          request_id: installReqId,
          operation: "install",
          review: { appId: "com.chariox.todo", publisherName: "Chariox", version: "2.3.1" },
        },
      }],
    } as never)
  })
  for (let i = 0; i < 60 && !shell.doc.querySelector("[data-passkey-prompt='int-todo-switch'] [data-passkey-popup-approve]"); i++) await settle()
  const form = shell.doc.querySelector<HTMLFormElement>("[data-passkey-prompt='int-todo-switch'] form.passkey-popup-form")!
  await act(async () => { form.dispatchEvent(new shell.doc.defaultView!.Event("submit", { bubbles: true, cancelable: true })) })

  for (let i = 0; i < 60 && !hubObservedFailure; i++) await settle()
  assert.equal(hubObservedFailure, true, "PasskeyHub observed install failure before Store's progress read settled")
  assert.equal(shell.doc.querySelector("[data-app-install-failure]"), null, "suppressed while Store still holds the claim for Studio A")

  // Switch Store to Studio B before Store's progress read displays the error inline.
  await shell.click("[data-store-machine-picker]")
  await settle()
  const studioB = [...shell.doc.querySelectorAll<HTMLButtonElement>("[role='menuitemradio']")]
    .find(btn => btn.textContent?.trim() === "Studio B")
  assert.ok(studioB, "Studio B appears in Store machine picker")
  await act(async () => { studioB!.click() })

  for (let i = 0; i < 60 && !shell.doc.querySelector("[data-app-install-failure]"); i++) await settle()
  const sheet = shell.doc.querySelector<HTMLElement>("[data-app-install-failure]")
  assert.ok(sheet, "unacknowledged suppressed failure surfaces standalone once Store releases its claim")
  const dialog = sheet!.closest<HTMLElement>("[role='dialog']")!
  assert.equal(dialog.getAttribute("aria-label"), "Install Todo")
  assert.equal(sheet!.querySelector(".passkey-popup-meta")?.textContent, "Install Todo")
  assert.equal(sheet!.querySelector(".interaction-message")?.textContent, "The App couldn't start reliably. Check for an updated version or contact the publisher.")
  assert.equal(dialog.querySelector("[data-sheet-back]"), null)
  assert.ok(sheet!.querySelector("[data-app-install-failure-ok]"))

  progressGate.release?.()
  await settle()
})
test("Row 2576: a failed install started outside Store while Store is open shows inline plain error on list and detail without extra cards", async t => {
  const shell = await mount(t)
  let measured: Record<string, unknown> | null = null
  mailStore(shell.kernel, () => measured, async () => assert.fail("Store did not start this install"))
  await openStore(shell)
  // Baseline read saw no active or ended installs; Store stays open and idle.
  for (let i = 0; i < 6; i++) await settle()
  assert.ok(!shell.doc.querySelector("[data-store-action-error]"), "no error before external install fails")

  // Simulate an agent-started install failing fast in Preparing (before approval) with incompatible contract.
  measured = {
    app_id: "com.chariox.mail",
    request_id: "store-agent-r2576-incompat",
    step: "failed",
    failure: "app_install_package_incompatible_contract",
  }
  const cardErrSel = `${mailCard} [data-store-action-error]`
  for (let i = 0; i < 80 && !shell.doc.querySelector(cardErrSel); i++) await settle()
  const cardErr = shell.doc.querySelector(cardErrSel)
  assert.ok(cardErr !== null, "open Store list shows inline plain error for failed external install")
  assert.equal(
    cardErr.textContent,
    "This App isn't compatible with this version of Chariox. Update Chariox or choose a compatible App version.",
  )
  assert.equal(shell.doc.querySelectorAll("[data-passkey-prompt], [data-app-install-failure]").length, 0, "no extra card or notice box")

  // Opening the App's detail view keeps the same inline error on that App.
  await shell.click(mailCard)
  for (let i = 0; i < 20 && !shell.doc.querySelector("[data-store-detail='com.chariox.mail']"); i++) await settle()
  const detailErr = shell.doc.querySelector("[data-store-detail='com.chariox.mail'] [data-store-action-error]")
  assert.ok(detailErr !== null, "Store detail view also displays the inline plain error for that App")
  assert.equal(
    detailErr.textContent,
    "This App isn't compatible with this version of Chariox. Update Chariox or choose a compatible App version.",
  )
})

test("row 2412: Store shows directional contract errors for older App, newer App, and old kernel string on card and detail", async t => {
  for (const scenario of [
    {
      name: "App older than Chariox",
      code: "app_install_package_incompatible_contract_app_older",
      expected: "This App needs an update before it works with this version of Chariox.",
      forbidUpdateChariox: true,
    },
    {
      name: "App newer than Chariox",
      code: "app_install_package_incompatible_contract_app_newer",
      expected: "This App needs a newer version of Chariox. Update Chariox before installing it.",
      forbidUpdateChariox: false,
    },
    {
      name: "old kernel string on newer page",
      code: "app_install_package_incompatible_contract",
      expected: "This App isn't compatible with this version of Chariox. Update Chariox or choose a compatible App version.",
      forbidUpdateChariox: false,
    },
  ]) {
    await t.test(scenario.name, async sub => {
      const shell = await mount(sub)
      let measured: Record<string, unknown> | null = null
      mailStore(shell.kernel, () => measured, async () => assert.fail("Store did not start this install"))
      await openStore(shell)
      for (let i = 0; i < 6; i++) await settle()

      measured = {
        app_id: "com.chariox.mail",
        request_id: `store-r2412-${scenario.code}`,
        step: "failed",
        failure: scenario.code,
      }
      const cardErrSel = `${mailCard} [data-store-action-error]`
      for (let i = 0; i < 80 && !shell.doc.querySelector(cardErrSel); i++) await settle()
      const cardErr = shell.doc.querySelector(cardErrSel)
      assert.ok(cardErr !== null, `card shows error for ${scenario.code}`)
      assert.equal(cardErr.textContent, scenario.expected)
      if (scenario.forbidUpdateChariox) {
        assert.doesNotMatch(cardErr.textContent ?? "", /update chariox/i)
      }
      assert.doesNotMatch(cardErr.textContent ?? "", /publisher|app_install/i)

      await shell.click(mailCard)
      for (let i = 0; i < 20 && !shell.doc.querySelector("[data-store-detail='com.chariox.mail']"); i++) await settle()
      const detailErr = shell.doc.querySelector("[data-store-detail='com.chariox.mail'] [data-store-action-error]")
      assert.ok(detailErr !== null, `detail shows error for ${scenario.code}`)
      assert.equal(detailErr.textContent, scenario.expected)
    })
  }
})
