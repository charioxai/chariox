// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1600: cold-opening Contacts and Store in real Chrome must neither flash false empty states
// nor produce layout shifts (including phone content-visibility: auto row-height jumps).
import assert from "node:assert/strict"
import { existsSync, readdirSync } from "node:fs"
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

const harnessSource = `
import { createDataStore, startNavigator } from "@chariox/terminal-domain"
import { builtInLook } from "@chariox/terminal-os-model"
import { startTerminalOs } from "@chariox/ui-shell"
import { browserClientStorage } from "@chariox/ui-web-platform/browser-client-storage"

const params = new URLSearchParams(location.search)
const rttMs = Number(params.get("rtt") ?? "80")
const lookParam = params.get("look") === "opal-dark" ? "opal-dark" : "opal-light"
const kernelId = "k1"
const sleep = ms => (ms > 0 ? new Promise(r => setTimeout(r, ms)) : Promise.resolve())
const publisher = { id: "com.chariox", name: "Chariox", keyId: "prod-1", verified: true }
const storeApps = [
  { app_id: "com.chariox.mail", display_name: "Mail", summary: "Read and send email", category: "Communication", version: "1.2.0", publisher, runtime_engine: "node", icon_data_url: null, status: "not_installed", installation_id: null, installed_version: null, generation: null },
  { app_id: "com.chariox.notes", display_name: "Notes", summary: "Markdown notes", category: "Productivity", version: "1.0.4", publisher, runtime_engine: "node", icon_data_url: null, status: "not_installed", installation_id: null, installed_version: null, generation: null },
]
const contactsList = [
  { id: "c1", details: { name: "Ana Silva", emails: [{ address: "ana@example.org", label: "work" }], phones: [{ number: "+1 555 0101", label: "mobile" }], aliases: [], handles: [], favorite: true, is_me: true } },
  { id: "c2", details: { name: "Ben Ortiz", emails: [], phones: [{ number: "+1 555 0102", label: "mobile" }], aliases: [], handles: [], favorite: false, is_me: false } },
  { id: "c3", details: { name: "Clara Chen", emails: [{ address: "clara@example.org", label: "work" }], phones: [], aliases: [], handles: [], favorite: false, is_me: false } },
]
const roomListSnapshot = () => ({
  RoomListSnapshot: {
    snapshot: {
      schema_version: 14, inventory_version: "v1", structural_version: "s1", activity_revision: "a1",
      launch_target: { workspace_id: "w1", worktree_id: "wt1", directory: "/work", worktree_label: "main", repository_state: "ready", git_available: true },
      projects: [{ id: "p1", name: "Main", kind: "default", workspace_id: "w1", status: "active", pinned: true }],
      sessions: [], assistants: [],
    },
  },
})
const link = {
  kernelId,
  status: () => ({ state: "ready", protocol: 1100 }),
  onStatus: () => () => {},
  onEvent: () => () => {},
  watchRoomList: async () => {},
  watchSession: async () => {},
  unwatchSession: async () => {},
  openUiSurface: async () => "uis-1",
  watchResources: async () => [],
  send: async request => {
    await sleep(rttMs)
    if ("Store" in request) return { Store: { result: { kind: "listed", store_url: "https://store.example", generated_at_ms: 1, expires_at_ms: 2, publisher, apps: storeApps } } }
    if ("PersonContacts" in request) {
      if (request.PersonContacts?.command?.action === "pairs") return { PersonContacts: { contacts: { kind: "pairs", pairs: [] } } }
      return { PersonContacts: { contacts: { kind: "list", contacts: contactsList, total: contactsList.length } } }
    }
    if ("GetPersonInbox" in request) return { PersonInbox: { cards: [], mutes: [], app_rules: [], flags: [] } }
    if ("ListAppInstallations" in request) return { AppInstallations: { installations: [], next_cursor: null } }
    if ("ListAssistants" in request) return { Assistants: { assistants: [] } }
    if ("ListComponentUpdates" in request) return { ComponentUpdates: { entries: [] } }
    return roomListSnapshot()
  },
  close: async () => {},
}
const directory = {
  list: async () => [{ kernelId, displayName: "Workstation", issuer: "cloud", presence: "online", localProtocol: 1100 }],
  onChanged: () => () => {},
}
const lookValue = builtInLook(lookParam)
const look = { current: () => lookValue, subscribe: () => () => {}, changeLayout: () => {}, reset: () => {}, document: () => new Promise(() => {}) }
const data = createDataStore({ principal: "person-1", persistence: null })
const navigator = startNavigator({ directory, openKernelLink: () => link, data })
const emptyCarriers = []
startTerminalOs(document, {
  identity: { principal: async () => "person-1", lastPrincipal: () => "person-1", userId: () => null },
  storage: browserClientStorage(),
  navigator,
  data,
  look,
  localKernelId: kernelId,
  linkCarriers: { snapshot: () => emptyCarriers, subscribe: () => () => {}, setMode: async () => {} },
})
`

test("row 1600: cold-opening Contacts and Store at 1440 and 390 has zero layout shift and never flashes false empty states", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const assetsDir = join(import.meta.dirname, "dist", "assets")
  const stylesFile = readdirSync(assetsDir).find(name => name.startsWith("styles.") && name.endsWith(".css"))
  assert.ok(stylesFile, "built standalone stylesheet must exist in dist/assets")

  const bundle = await build({
    stdin: { contents: harnessSource, resolveDir: join(import.meta.dirname, "src"), loader: "js" },
    bundle: true,
    write: false,
    format: "esm",
    platform: "browser",
    target: "es2022",
    define: { "process.env.NODE_ENV": '"production"' },
  })
  const jsText = bundle.outputFiles[0].text
  const origin = "http://127.0.0.1:4178"
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const cells = [
    { name: "1440-light", width: 1440, height: 900, look: "opal-light", scheme: "light", isMobile: false },
    { name: "390-dark", width: 390, height: 844, look: "opal-dark", scheme: "dark", isMobile: true },
  ]

  for (const vp of cells) {
    for (const target of ["contacts", "store"]) {
      const ctx = await browser.newContext({
        viewport: { width: vp.width, height: vp.height },
        isMobile: vp.isMobile,
        hasTouch: vp.isMobile,
        colorScheme: vp.scheme,
        reducedMotion: "no-preference",
      })
      const page = await ctx.newPage()
      const errors = []
      page.on("pageerror", error => errors.push(error.message))
      await page.route("**/*", route => {
        const url = new URL(route.request().url())
        if (url.origin !== origin) return route.abort()
        if (url.pathname === "/terminal") {
          return route.fulfill({
            contentType: "text/html",
            body: `<!doctype html><html lang="en" data-route-shell="terminal" data-theme="${vp.scheme}" data-look="${vp.look}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1, maximum-scale=1, user-scalable=no"><link rel="stylesheet" href="/assets/${stylesFile}"></head><body style="margin:0"><div id="app"></div><script type="module" src="/app.js"></script></body></html>`,
          })
        }
        if (url.pathname === "/app.js") return route.fulfill({ contentType: "application/javascript", body: jsText })
        const assetPath = join(import.meta.dirname, "dist", url.pathname.slice(1))
        return existsSync(assetPath) ? route.fulfill({ path: assetPath }) : route.fulfill({ status: 404, body: "" })
      })

      await page.goto(`${origin}/terminal?rtt=80&look=${vp.look}`)
      await page.locator(".shell").waitFor({ state: "visible", timeout: 15_000 }).catch(error => {
        assert.fail(`shell did not appear (${vp.name} ${target}): ${error.message}; pageerrors=${JSON.stringify(errors)}`)
      })
      await page.evaluate(() => document.fonts.ready)
      await page.waitForTimeout(200)

      const tracePromise = page.evaluate(() => new Promise(resolve => {
        const ls = []
        const states = []
        const t0 = performance.now()
        let prev = null
        const obs = new PerformanceObserver(list => {
          for (const entry of list.getEntries()) {
            const sources = (entry.sources || []).map(s => ({
              node: s.node?.className || s.node?.tagName,
              dx: Math.round((s.currentRect.x - s.previousRect.x) * 10) / 10,
              dy: Math.round((s.currentRect.y - s.previousRect.y) * 10) / 10,
              dw: Math.round((s.currentRect.width - s.previousRect.width) * 10) / 10,
              dh: Math.round((s.currentRect.height - s.previousRect.height) * 10) / 10,
            }))
            if (entry.value > 0) ls.push({ value: entry.value, sources })
          }
        })
        obs.observe({ type: "layout-shift" })
        const snap = () => {
          const t = performance.now() - t0
          const active = document.querySelector(".window-frame:not([hidden])")
          if (active) {
            const empty = active.querySelector(".store-empty, .contacts-empty-box")
            const hasData = Boolean(active.querySelector(".store-card, .contacts-row"))
            const state = hasData ? "data" : (empty ? empty.textContent.trim() : "shell")
            if (state !== prev) { states.push(state); prev = state }
          }
          if (t < 300) requestAnimationFrame(snap)
          else { obs.disconnect(); resolve({ ls, states }) }
        }
        requestAnimationFrame(snap)
      }))

      await page.locator(`[data-desktop-builtin="${target}"]`).first().click()
      const { ls, states } = await tracePromise
      const totalLS = ls.reduce((sum, entry) => sum + entry.value, 0)
      const sawFalseEmpty = states.some(state => /No matching Apps|No contacts yet/i.test(state))
      const bigRowShifts = ls.flatMap(entry => entry.sources).filter(s => Math.abs(s.dy) >= 1 || Math.abs(s.dh) >= 1)

      assert.equal(sawFalseEmpty, false, `${vp.name} ${target} flashed false empty state: ${JSON.stringify(states)}`)
      assert.ok(totalLS < 0.0001, `${vp.name} ${target} produced layout shift ${totalLS}: ${JSON.stringify(ls)}`)
      assert.deepEqual(bigRowShifts, [], `${vp.name} ${target} shifted vertical layout on open: ${JSON.stringify(bigRowShifts)}`)
      assert.ok(states.includes("data"), `${vp.name} ${target} did not settle into data: ${JSON.stringify(states)}`)
      assert.deepEqual(errors, [], `${vp.name} ${target} page errors`)
      await ctx.close()
    }
  }
})
