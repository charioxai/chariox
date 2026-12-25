// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2369: cold phone page start with Talk while locked unset shows the home screen with no question or warning over it.
import assert from "node:assert/strict"
import { existsSync, mkdirSync, readdirSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"

const executablePath = [
  process.env.CHROME_PATH,
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
  chromium.executablePath(),
].find(path => path && existsSync(path))

const origin = "http://127.0.0.1:4173"

const entrySource = `
import { createDataStore, startNavigator } from "@chariox/terminal-domain"
import { builtInLook } from "@chariox/terminal-os-model"
import { startTerminalOs } from "@chariox/ui-shell"
import { browserClientStorage } from "@chariox/ui-web-platform/browser-client-storage"

const phoneId = "phone-1"
const lockState = {
  pin_configured: true,
  pin_length: 4,
  locked: false,
  chariox_locked: false,
  shell_locked: false,
  screen_blanked: false,
  failed_attempts: 0,
  enforced_for_client: true,
}

const eventListeners = new Set()
const statusListeners = new Set()
let linkStatus = { state: "ready", protocol: 1100 }
const emit = event => { for (const listener of [...eventListeners]) listener(event) }

const link = {
  status: () => linkStatus,
  onStatus: listener => { statusListeners.add(listener); return () => statusListeners.delete(listener) },
  onEvent: listener => { eventListeners.add(listener); return () => eventListeners.delete(listener) },
  watchRoomList: async () => {},
  watchSession: async () => {},
  unwatchSession: async () => {},
  openUiSurface: async () => "ui-surface-subscription",
  watchResources: async watches => {
    queueMicrotask(() => {
      for (const watch of watches) {
        if (watch.resource === "device_area" && watch.params?.area === "lock") {
          emit({
            event: "kernel_resource_changed",
            resource: "device_area",
            params: { area: "lock" },
            revision: "r1",
            body: { snapshot: { data: { result: { op: "lock", lock: lockState } } } },
          })
        }
      }
    })
    return []
  },
  send: async request => {
    const dev = request?.Device?.command
    if (dev?.op === "lock") return { Device: { result: { op: "lock", lock: lockState } } }
    if (dev?.op === "battery") return { Device: { result: { op: "battery", battery: { percent: 84, charging: false, present: true } } } }
    if (dev?.op === "wifi") return { Device: { result: { op: "wifi", wifi: { enabled: true, connected: true, ssid: "Home" } } } }
    if (dev?.op === "mobile") return { Device: { result: { op: "mobile", mobile: { available: false } } } }
    if (dev?.op === "notifications") return { Device: { result: { op: "notifications", notifications: { do_not_disturb: false } } } }
    if ("ListSessions" in request) return { SessionsListed: { sessions: [] } }
    if ("GetPersonInbox" in request) return { PersonInbox: { cards: [], mutes: [], app_rules: [] } }
    if ("ListAppInstallations" in request) return { AppInstallations: { installations: [], next_cursor: null } }
    if ("ListAssistants" in request) return { Assistants: { assistants: [] } }
    if ("GetMachineInfo" in request) return { MachineInfo: { machine_id: "phone", display_name: "Phone", hostname: "phone", os: "linux", arch: "aarch64" } }
    if ("ListProviders" in request) return { ProvidersListed: { providers: [] } }
    if ("ListComponentUpdates" in request) return { ComponentUpdatesListed: { entries: [] } }
    return {}
  },
  close: async () => {},
}

const entry = {
  kernelId: phoneId,
  displayName: "Phone",
  issuer: "cloud",
  presence: "online",
  localProtocol: 1100,
}

const directory = {
  list: async () => [entry],
  onChanged: () => () => {},
}

const identity = {
  principal: async () => "person-1",
  lastPrincipal: () => "person-1",
  userId: () => null,
}

const themeId = document.documentElement.dataset.theme === "dark" ? "catppuccin-mocha" : "original"
const lookValue = builtInLook(themeId)
const look = {
  current: () => lookValue,
  subscribe: () => () => {},
  changeLayout: () => {},
  reset: () => {},
  document: () => new Promise(() => {}),
}

const storage = browserClientStorage()
const data = createDataStore({ principal: "person-1" })
const navigator = startNavigator({ directory, openKernelLink: () => link, data })

startTerminalOs(document, {
  identity,
  storage,
  navigator,
  data,
  look,
  localKernelId: phoneId,
  linkCarriers: { get: () => ({}), subscribe: () => () => {} },
})

setTimeout(() => {
  emit({
    event: "kernel_resource_changed",
    resource: "device_area",
    params: { area: "lock" },
    revision: "r2",
    body: { snapshot: { data: { result: { op: "lock", lock: lockState } } } },
  })
}, 100)
`

test("cold phone page start with Talk while locked unset shows the home screen with nothing over it", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const assetsDir = join(import.meta.dirname, "dist", "assets")
  const stylesFile = readdirSync(assetsDir).find(name => name.startsWith("styles.") && name.endsWith(".css"))
  assert.ok(stylesFile, "built standalone stylesheet must exist in dist/assets")

  const bundle = await build({
    stdin: { contents: entrySource, resolveDir: join(import.meta.dirname, "../../packages/ui-shell") },
    bundle: true,
    write: false,
    format: "esm",
    platform: "browser",
    target: "es2022",
    define: { "process.env.NODE_ENV": '"production"' },
  })
  const jsText = bundle.outputFiles[0].text
  const shotsDir = process.env.SAVE_SHOTS_DIR
  const shotPrefix = process.env.SHOT_PREFIX ?? "after"
  if (shotsDir) mkdirSync(shotsDir, { recursive: true })

  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  for (const scheme of ["light", "dark"]) {
    await t.test(scheme, async () => {
      const context = await browser.newContext({
        viewport: { width: 390, height: 844 },
        isMobile: true,
        hasTouch: true,
        colorScheme: scheme,
      })
      const page = await context.newPage()
      const errors = []
      page.on("pageerror", error => errors.push(error.message))
      await page.route("**/*", route => {
        const url = new URL(route.request().url())
        if (url.origin !== origin) return route.abort()
        if (url.pathname === "/terminal") {
          return route.fulfill({
            contentType: "text/html",
            body: `<!doctype html><html lang="en" data-route-shell="terminal" data-theme="${scheme}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1, maximum-scale=1, user-scalable=no"><link rel="stylesheet" href="/assets/${stylesFile}"></head><body style="margin:0"><div id="app"></div><script type="module" src="/app.js"></script></body></html>`,
          })
        }
        if (url.pathname === "/app.js") {
          return route.fulfill({ contentType: "application/javascript", body: jsText })
        }
        const assetPath = join(import.meta.dirname, "dist", url.pathname.slice(1))
        if (existsSync(assetPath)) return route.fulfill({ path: assetPath })
        return route.fulfill({ status: 404, body: "" })
      })

      await page.goto(`${origin}/terminal?local_ui=1&kiosk=1&top_inset=32`)
      await page.locator(".shell").waitFor({ state: "visible", timeout: 15_000 }).catch(error => {
        assert.fail(`shell did not appear (${scheme}): ${error.message}; pageerrors=${JSON.stringify(errors)}`)
      })
      await page.waitForTimeout(1_000)

      if (shotsDir) {
        await page.screenshot({ path: join(shotsDir, `${shotPrefix}-390-${scheme}.png`) })
      }

      assert.equal(
        await page.locator("[data-talk-question]").count(),
        0,
        `${scheme}: talk-while-locked question must not appear over the home screen`,
      )
      assert.equal(
        await page.getByText("Talk to your agent while the phone is locked?").count(),
        0,
        `${scheme}: talk-while-locked prompt text must not appear on cold start`,
      )
      assert.equal(
        await page.getByText("Someone who imitates your voice").count(),
        0,
        `${scheme}: talk-while-locked warning text must not appear on cold start`,
      )
      assert.equal(
        await page.locator("[role='dialog']").count(),
        0,
        `${scheme}: no dialog may lie over the home screen on cold start`,
      )
      assert.equal(
        await page.locator(".shell").evaluate(el => el.hasAttribute("inert") || el.getAttribute("aria-hidden") === "true"),
        false,
        `${scheme}: home screen shell must remain uncovered and interactive`,
      )
      assert.deepEqual(errors, [], `${scheme}: unexpected page errors`)
      await context.close()
    })
  }
})
