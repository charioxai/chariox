// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"

import { FakeKernel, id, mount } from "./shell-test-support.js"
import { plainStoreErrorMessage } from "./data/use-app-store.js"
import type { KernelId } from "@chariox/terminal-domain"

const connected = { state: "ready", protocol: 1040 } as const
const svg = (fill: string) =>
  `data:image/svg+xml;base64,${Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="8" height="8" fill="${fill}"/></svg>`).toString("base64")}`

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 35)) })

test("Store window browses, searches, inspects Details with no Uninstall button, and explains a rejected App runtime", async t => {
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
    if ("GetAppInstallOperation" in request) {
      return {
        AppInstallOperationStatus: {
          operation: {
            request_id: (request.GetAppInstallOperation as { request_id: string }).request_id,
            phase: "failed",
            installation_id: null,
            generation: null,
            package_digest: "sha256:00",
            interaction_id: null,
            failure: "app_install_node_runtime_unavailable",
          },
        },
      } as T
    }
    return original<T>(request)
  }

  await act(async () => { shell.kernel.setStatus(connected) })
  await settle()

  await shell.click("[data-desktop-builtin='store']")
  await settle()
  await settle()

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
  assert.ok(shell.doc.querySelector("[data-store-action='uninstall']") === null, "Store must never show an Uninstall button")
  assert.ok(!shell.doc.querySelector("[data-store-detail]")!.textContent!.includes("Uninstall"))

  await shell.click("[data-store-action='install']")
  await settle()
  assert.ok(storeRequests.some(r => (r as { action?: string }).action === "install"), "Store install request sent")
  const error = "[data-store-detail='com.chariox.todo'] [data-store-action-error]"
  for (let i = 0; i < 50 && !shell.doc.querySelector(error); i++) await settle()
  assert.equal(shell.doc.querySelector(error)?.textContent, "The App runtime on this machine isn't installed correctly. Reinstall Chariox.")
  assert.equal(shell.doc.querySelectorAll("[data-store-action-error]").length, 1)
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
      if (action === "install") {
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
    if ("GetAppInstallOperation" in request) {
      pollCount++
      return {
        AppInstallOperationStatus: {
          operation: {
            request_id: (request.GetAppInstallOperation as { request_id: string }).request_id,
            phase: pollCount >= 2 ? "cancelled" : "awaiting_approval",
            installation_id: null,
            generation: null,
            package_digest: "sha256:00",
            interaction_id: pollCount >= 2 ? null : "int-gh-1",
            failure: null,
          },
        },
      } as T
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
  assert.equal(ring.getAttribute("data-store-install-progress"), "indeterminate", "waiting for approval reports no measured progress, so the ring must not show a fraction")
  assert.equal(shell.doc.querySelector(`${ringSel} svg`)?.getAttribute("data-indeterminate"), "true", "ring spins while waiting for approval")
  assert.equal(ring.getAttribute("aria-valuenow"), null, "no invented percentage while waiting for approval")
  assert.equal(ring.getAttribute("aria-valuetext"), null, "no percentage text while waiting for approval")
  assert.ok(!/\d\s*%/.test(shell.doc.querySelector("[data-store-window]")?.textContent ?? ""), "no percentage anywhere in the Store while waiting for approval")
  assert.equal(ring.getAttribute("aria-label"), "Waiting for your approval…")

  // Wait for poll #2 ("cancelled") to clear the progress ring and restore "Get" cleanly.
  for (let i = 0; i < 80 && shell.doc.querySelector(ringSel); i++) await settle()
  assert.ok(!shell.doc.querySelector(ringSel), "progress ring clears once cancelled")
  assert.equal(shell.doc.querySelector(getBtn)?.textContent?.trim(), "Get", "button returns to Get after cancel")
  assert.ok(!shell.doc.querySelector("[data-store-action-error]"), "owner cancellation does not show a red error alert")
})

test("Row 1419: Store install ring stays indeterminate through every kernel-reported phase, with no percentage, no number and no top banner, and renders cleanly at 360x780 and 1280x800", async t => {
  // The kernel's Store install contract (Store install_started / AppInstallOperationStatus -> AppInstallOperationSummary)
  // reports a lifecycle phase and no measured fraction or byte counts, so the ring stays indeterminate until it clears.
  const shell = await mount(t)
  const original = shell.kernel.send.bind(shell.kernel)
  let appStatus: "not_installed" | "installed" = "not_installed"
  let resolveInstallStart: ((value: unknown) => void) | null = null
  let pollStep = 0
  // Exact AppInstallOperationSummary shapes, in the order the kernel reports them after install_started.
  const pollSteps: Array<Record<string, unknown>> = [
    { phase: "awaiting_approval", interaction_id: "int-mail-1" },
    { phase: "queued" },
    { phase: "starting", installation_id: "inst-mail-1" },
    { phase: "committed", installation_id: "inst-mail-1", generation: "1" },
  ]
  let releasePolls = false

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
      if (action === "install") {
        const reqId = (request.Store as { request_id: string }).request_id
        return await new Promise<T>(resolve => {
          resolveInstallStart = () => resolve({
            Store: {
              result: {
                kind: "install_started",
                operation: {
                  request_id: reqId,
                  phase: "preparing",
                  installation_id: null,
                  generation: null,
                  package_digest: "sha256:00",
                  interaction_id: null,
                  failure: null,
                },
              },
            },
          } as T)
        })
      }
    }
    if ("GetAppInstallOperation" in request) {
      const reqId = (request.GetAppInstallOperation as { request_id: string }).request_id
      const step = pollSteps[Math.min(pollStep, pollSteps.length - 1)]!
      if (step.phase === "committed" && !releasePolls) {
        const held = pollSteps[pollSteps.length - 2]!
        return { AppInstallOperationStatus: { operation: { request_id: reqId, installation_id: null, generation: null, package_digest: "sha256:00", interaction_id: null, failure: null, ...held } } } as T
      }
      pollStep += 1
      if (step.phase === "committed") appStatus = "installed"
      return {
        AppInstallOperationStatus: {
          operation: {
            request_id: reqId,
            installation_id: null,
            generation: null,
            package_digest: "sha256:00",
            interaction_id: null,
            failure: null,
            ...step,
          },
        },
      } as T
    }
    return original<T>(request)
  }

  await act(async () => { shell.kernel.setStatus(connected) })
  await settle()
  await shell.click("[data-desktop-builtin='store']")
  await settle()
  await settle()

  const cardRingSel = "[data-store-card='com.chariox.mail'] [data-store-install-progress]"

  // 1) Click Get -> while install RPC is in flight (no real progress yet), button morphs to indeterminate spinning ring, zero top banner, zero "Downloading package".
  await shell.click("[data-store-card='com.chariox.mail'] [data-store-card-action='install']")
  await settle()
  assert.ok(!shell.doc.querySelector("[data-store-card='com.chariox.mail'] [data-store-card-action='install']"), "Get button replaced while installing")
  assert.ok(!shell.doc.querySelector("[data-store-progress]"), "no top progress banner")
  assert.ok(!shell.doc.querySelector(".store-progress-banner"), "no top progress banner class")
  assert.ok(!shell.doc.querySelector("[data-store-window]")!.textContent!.includes("Downloading package"), "no 'Downloading package' copy")
  const indetRing = shell.doc.querySelector(cardRingSel)!
  assert.ok(indetRing, "indeterminate progress ring rendered")
  assert.equal(indetRing.getAttribute("data-store-install-progress"), "indeterminate")
  assert.equal(indetRing.textContent?.trim(), "", "no percentage or number text inside ring")
  assert.equal(shell.doc.querySelector<HTMLButtonElement>("[data-store-card='com.chariox.todo'] [data-store-card-action='install']")?.disabled, true, "other app install button stays disabled while installing")

  // 2) Resolve install_started (real shape: phase "preparing", no measured progress) -> ring stays indeterminate.
  const expectIndeterminate = (label: string, where: string) => {
    const ring = shell.doc.querySelector(cardRingSel)
    assert.ok(ring !== null, `${where}: ring present`)
    assert.equal(ring.getAttribute("data-store-install-progress"), "indeterminate", `${where}: no measured progress, ring is indeterminate`)
    assert.equal(ring.getAttribute("role"), "progressbar", `${where}: ring is a progressbar`)
    assert.equal(ring.getAttribute("aria-valuenow"), null, `${where}: no invented percentage`)
    assert.equal(ring.getAttribute("aria-valuetext"), null, `${where}: no percentage text`)
    assert.equal(ring.getAttribute("data-store-progress-value"), null, `${where}: no invented fraction`)
    assert.ok(!/\d\s*%/.test(shell.doc.querySelector("[data-store-window]")?.textContent ?? ""), `${where}: no percentage anywhere in the Store`)
    assert.equal(ring.getAttribute("aria-label"), label, `${where}: ring follows the kernel-reported phase`)
    assert.equal(shell.doc.querySelector(`${cardRingSel} svg`)?.getAttribute("data-indeterminate"), "true", `${where}: ring spins`)
    assert.equal(ring.textContent?.trim(), "", `${where}: no number text`)
  }
  await act(async () => { resolveInstallStart?.(undefined) })
  await settle()
  const ringLabel = () => shell.doc.querySelector(cardRingSel)?.getAttribute("aria-label")
  for (const label of ["Preparing package…", "Waiting for your approval…", "Queued to start…", "Starting App…"]) {
    for (let i = 0; i < 80 && ringLabel() !== label; i++) await settle()
    expectIndeterminate(label, label)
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

  // 3) Kernel reports committed -> ring clears and Open button renders cleanly.
  releasePolls = true
  for (let i = 0; i < 120 && !shell.doc.querySelector("[data-store-detail='com.chariox.mail'] [data-store-action='open']"); i++) {
    const ring = shell.doc.querySelector("[data-store-install-progress]")
    if (ring) {
      assert.equal(ring.getAttribute("data-store-install-progress"), "indeterminate", "the ring never becomes a determinate fill, even on committed")
      assert.equal(ring.getAttribute("aria-valuenow"), null, "no percentage on the way to committed")
    }
    await settle()
  }
  assert.ok(!shell.doc.querySelector("[data-store-install-progress]"), "progress ring clears on completion")
  assert.equal(shell.doc.querySelector("[data-store-detail='com.chariox.mail'] [data-store-action='open']")?.textContent?.trim(), "Open")

  // 4) Real Chromium rendering verification at 360x780 (phone compact) and 1280x800 (desktop) across opal-light & opal-dark.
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
          // The ring spins; hold the spin on its first frame so the box of the rotated svg is measured unrotated.
          for (const animation of document.getAnimations()) { animation.pause(); animation.currentTime = 0 }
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
            overflowX: document.documentElement.scrollWidth > window.innerWidth + 1,
          }
        })
        await page.setContent(wrapHtml(detailBusyMarkup, look, vp.compact))
        const mDetail = await page.evaluate(() => ({
          hasRing: document.querySelector("[data-store-detail] [data-store-install-progress]") !== null,
          bannerCount: document.querySelectorAll(".store-progress-banner, [data-store-progress]").length,
          text: document.querySelector("[data-store-detail] [data-store-install-progress]")?.textContent?.trim() ?? "missing",
          overflowX: document.documentElement.scrollWidth > window.innerWidth + 1,
        }))

        const expectedWrap = vp.compact ? 44 : 36
        assert.equal(m10.wrapW, expectedWrap, `${vp.width}x${vp.height} ${look}: ring slot width`)
        assert.equal(m10.wrapH, expectedWrap, `${vp.width}x${vp.height} ${look}: ring slot height`)
        assert.equal(m10.svgW, 28, `${vp.width}x${vp.height} ${look}: circular svg width`)
        assert.equal(m10.svgH, 28, `${vp.width}x${vp.height} ${look}: circular svg height`)
        assert.equal(m10.text, "", `${vp.width}x${vp.height} ${look}: no number inside ring`)
        assert.equal(m10.bannerCount, 0, `${vp.width}x${vp.height} ${look}: no top banner`)
        assert.equal(m10.hasDownloadingText, false, `${vp.width}x${vp.height} ${look}: no 'Downloading package' text`)
        assert.notEqual(m10.stroke, "none", `${vp.width}x${vp.height} ${look}: accent stroke applied`)
        assert.equal(m10.spin, "store-progress-spin", `${vp.width}x${vp.height} ${look}: indeterminate ring spins`)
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
