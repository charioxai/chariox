// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { captureUiErrors } from "./test-ui-errors.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"

import { phoneStatusResource } from "@chariox/terminal-domain"
import { FakeKernel, id, mount } from "./shell-test-support.js"

// Every installed App with an active release and a view is a tile of the Desktop/Phone home grid and Apps launcher,
// after the favorites: its signed logo (or the Chariox fallback icon) and its displayName (never the raw bundle id),
// opening the App's own window natively, as the Room's "Open a view" menu does. Apps without a view stay in Settings > Apps.
const connected = { state: "ready", protocol: 572 } as const
type Shell = Awaited<ReturnType<typeof mount>>
const svg = (fill: string) => `data:image/svg+xml;base64,${Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="8" height="8" fill="${fill}"/></svg>`).toString("base64")}`
const png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwABBAEAwS2OUAAAAABJRU5ErkJggg=="
const release = (display_name?: string, icon?: string, extra: Record<string, unknown> = {}) => ({ version: "1.0.0", publisher_id: "pub", package_digest: "sha256:00", schema_version: 2, ...(display_name ? { display_name } : {}), ...(icon ? { icon } : {}), ...extra })
const installation = (installation_id: string, app_id: string, active_release: unknown, extra: Record<string, unknown> = {}) => ({ channel: "release", dev_room_id: null, installation_id, app_id, generation: "1", active_release, pending_generation: null, admission_paused: false, data_kept: !active_release, events: [], ...extra })
const todo = installation("inst-todo", "com.chariox.todo", release("Todo", svg("#2a7")), { display_name: "Todo", icon: svg("#2a7") })

const noStore = { Store: { result: { kind: "not_configured", message: "No Store is set up on this machine." } } }

/** What ListAppInstallations answers on a kernel, and the view OpenUserAppView opens. */
function scriptApps(kernel: FakeKernel, answer: () => unknown[]) {
  const original = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("ListAppInstallations" in request) return { AppInstallationsListed: { installations: answer(), next_cursor: null } } as T
    // A machine without a Store says so; the page asks it for the Store icon.
    if ("Store" in request) return noStore as T
    if ("OpenUserAppView" in request) {
      kernel.requests.push(request)
      const { installation_id } = request.OpenUserAppView as { installation_id: string }
      return { UserAppViewOpened: { view: { view_id: "user-app-0123456789abcdef0123456789abcdef", installation_id, generation: "1", origin: "https://app.a0123456789abcdef01234567.invalid", browser: null }, frontend: null } } as T
    }
    return original<T>(request)
  }
}
const ready = async (shell: Shell) => { await act(async () => { shell.kernel.setStatus(connected) }); await settle() }
const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
const tiles = (shell: Shell) => [...shell.doc.querySelectorAll<HTMLElement>(".desktop-app-tile[data-desktop-app]")]
const opened = (shell: Shell) => shell.kernel.requests.filter(request => "OpenUserAppView" in request).map(request => request.OpenUserAppView)

test("an installed App with an SVG logo is a tile with its logo and its name, and the tile opens the App's window without a browser tab", async t => {
  const errors = captureUiErrors(t)
  const shell = await mount(t)
  scriptApps(shell.kernel, () => [todo, installation("inst-old", "com.chariox.retired", null)])
  await ready(shell)
  const [tile, ...rest] = tiles(shell)
  assert.equal(rest.length, 0, "an App without an active release has no tile")
  assert.equal(tile?.getAttribute("data-desktop-app"), "inst-todo")
  assert.equal(tile?.querySelector("img")?.getAttribute("src"), svg("#2a7"), "the bubble shows the App's own logo")
  assert.deepEqual([...tile!.querySelectorAll(".desktop-tile-caption")].map(caption => caption.textContent), ["Todo"], "the name below is the display name, with no star")
  assert.ok(tile!.querySelector(".desktop-icon-bubble"), "the logo sits in the prototype's bubble")
  await shell.click(".desktop-app-tile[data-desktop-app='inst-todo']")
  await settle()
  assert.deepEqual(opened(shell), [{ installation_id: "inst-todo", host: "client_native" }])
  assert.ok(shell.doc.querySelector("[data-focused='true'] [data-app-view-window][data-installation-id='inst-todo']"), "the App's own window is in front")
  assert.ok(shell.doc.querySelector("[data-room-panel='browser']") === null, "no Browser view is opened for it")
  assert.ok(errors.scopes().every(scope => scope === "app-view.open"), "only the unscripted delivery is logged")
})

test("a PNG logo is the same bubble's image", async t => {
  const shell = await mount(t)
  scriptApps(shell.kernel, () => [installation("inst-png", "com.chariox.pngapp", release("Png app", png), { display_name: "Png app", icon: png })])
  await ready(shell)
  assert.equal(tiles(shell)[0]?.querySelector("img")?.getAttribute("src"), png)
})

test("an App with no logo uses the Chariox fallback icon and humanizes its bundle id when displayName is absent", async t => {
  const shell = await mount(t)
  scriptApps(shell.kernel, () => [
    installation("inst-a", "com.example.alpha", release()),
    installation("inst-b", "com.example.beta", release()),
    installation("inst-c", "com.example.alpha-two", release("alpha again"), { display_name: "alpha again" }),
    installation("inst-d", "com.chariox.github-events", release()),
  ])
  await ready(shell)
  const [alpha, beta, again, gh] = tiles(shell)
  assert.ok(alpha?.querySelector("img") === null)
  assert.equal(shell.doc.querySelectorAll(".desktop-app-monogram").length, 0, "no letter monogram is ever rendered")
  assert.equal(shell.doc.querySelectorAll(".desktop-app-tile[data-desktop-app] [data-fallback-icon='true'] svg.icon-chariox-app").length, 4, "each iconless App shows the Chariox fallback icon")
  assert.deepEqual(
    tiles(shell).map(tile => tile.querySelector(".desktop-tile-caption")?.textContent),
    ["Alpha", "Beta", "alpha again", "GitHub Events"],
    "each tile shows displayName or a humanized fallback title, never the raw bundle id",
  )
  assert.equal(beta?.getAttribute("aria-label"), "Open Beta")
  assert.equal(again?.getAttribute("aria-label"), "Open alpha again")
  assert.equal(gh?.getAttribute("aria-label"), "Open GitHub Events")
})

test("a logo that is not a PNG or SVG data URL never reaches the page: the tile shows the Chariox fallback icon", async t => {
  const shell = await mount(t)
  scriptApps(shell.kernel, () => [installation("inst-x", "com.example.x", release("Hostile"), { display_name: "Hostile", icon: "https://evil.example/logo.svg" }), installation("inst-y", "com.example.y", release("Script"), { display_name: "Script", icon: "javascript:alert(1)" }), installation("inst-z", "com.example.z", release("Html"), { display_name: "Html", icon: "data:text/html;base64,PHNjcmlwdD4=" })])
  await ready(shell)
  assert.equal(tiles(shell).length, 3)
  assert.equal(shell.doc.querySelectorAll(".desktop-app-tile img").length, 0)
  assert.equal(shell.doc.querySelectorAll(".desktop-app-monogram").length, 0)
  assert.equal(shell.doc.querySelectorAll(".desktop-app-tile[data-desktop-app] [data-fallback-icon='true'] svg.icon-chariox-app").length, 3)
})

for (const [name, key] of [["Enter", "Enter"], ["Space", " "]] as const) {
  test(`${name} opens the tile, which has the name the person reads`, async t => {
    const shell = await mount(t)
    scriptApps(shell.kernel, () => [todo])
    await ready(shell)
    const tile = tiles(shell)[0]!
    assert.equal(tile.getAttribute("role"), "button")
    assert.equal(tile.getAttribute("tabindex"), "0")
    assert.equal(tile.getAttribute("aria-label"), "Open Todo")
    await shell.press({ key }, ".desktop-app-tile[data-desktop-app]")
    await settle()
    assert.deepEqual(opened(shell), [{ installation_id: "inst-todo", host: "client_native" }])
  })
}

test("install adds the tile, an update changes its logo, uninstall removes it, live from the kernel's feed", async t => {
  const shell = await mount(t)
  let installed: unknown[] = []
  scriptApps(shell.kernel, () => installed)
  await ready(shell)
  assert.equal(tiles(shell).length, 0, "no App, no tile")
  installed = [todo]
  await act(async () => { await shell.kernel.pushResources() })
  assert.equal(tiles(shell).length, 1)
  assert.equal(tiles(shell)[0]!.querySelector("img")?.getAttribute("src"), svg("#2a7"))
  installed = [installation("inst-todo", "com.chariox.todo", release("Todo", svg("#a27")), { display_name: "Todo", icon: svg("#a27") })]
  await act(async () => { await shell.kernel.pushResources() })
  assert.equal(tiles(shell).length, 1)
  assert.equal(tiles(shell)[0]!.querySelector("img")?.getAttribute("src"), svg("#a27"), "the update's logo replaces the old one")
  installed = []
  await act(async () => { await shell.kernel.pushResources() })
  assert.equal(tiles(shell).length, 0, "uninstalled: the tile is gone")
})

test("row 1026: the Desktop shows only the selected machine's Apps, with no machine in the caption, and choosing the other machine in the top bar shows its Apps", async t => {
  const first = new FakeKernel(id("k1"))
  const second = new FakeKernel(id("k2"))
  const shell = await mount(t, { kernels: [first, second], entries: [{ kernelId: id("k1"), displayName: "studio", issuer: "cloud", presence: "online" }, { kernelId: id("k2"), displayName: "laptop", issuer: "cloud", presence: "online" }] })
  scriptApps(first, () => [installation("inst-todo", "com.chariox.todo", release("Todo"), { display_name: "Todo" })])
  scriptApps(second, () => [installation("inst-todo-2", "com.chariox.todo", release("Todo"), { display_name: "Todo" }), installation("inst-notes", "com.chariox.notes", release("Notes"), { display_name: "Notes" })])
  await act(async () => { first.setStatus(connected); second.setStatus(connected) })
  await settle()
  const captions = () => tiles(shell).map(tile => tile.querySelector(".desktop-tile-caption")?.textContent).sort()
  await shell.click("[data-machine-chip]")
  await shell.click("[data-new-room-choices] [data-value='k1']")
  await settle()
  assert.deepEqual(captions(), ["Todo"], "the first machine's Apps only; the same App on two machines is not captioned with a machine")
  await shell.click("[data-machine-chip]")
  await shell.click("[data-new-room-choices] [data-value='k2']")
  await settle()
  assert.deepEqual(captions(), ["Notes", "Todo"], "the other machine's Apps replace them")
  await shell.click("[data-machine-chip]")
  await shell.click("[data-new-room-choices] [data-value='k1']")
  await settle()
  assert.deepEqual(captions(), ["Todo"], "switching back shows the first again")
})

const launcher = (shell: Shell) => [...shell.doc.querySelectorAll<HTMLElement>("[role='dialog'][aria-label='Apps'] .apps-launcher-grid .desktop-tile")].map(tile => tile.dataset.launcherBuiltin ?? `app:${tile.dataset.launcherApp}`)

test("N5 the Apps tile lists the built-in apps and the machine's installed Apps; an App installed later appears in place", async t => {
  const shell = await mount(t)
  let installed: unknown[] = [todo]
  scriptApps(shell.kernel, () => installed)
  await ready(shell)
  assert.equal(shell.doc.querySelectorAll("[data-dock-kept] [data-dock-item]")[1]?.getAttribute("data-dock-item"), "apps", "Apps is kept, after the Desktop")
  await shell.click("[data-dock-item='apps']")
  assert.deepEqual(launcher(shell), ["room", "contacts", "workflows", "files", "vault", "terminal", "notifications", "machines", "browser", "settings", "app:inst-todo"])
  assert.ok(shell.doc.activeElement === shell.doc.querySelector("[aria-label='Search apps']"), "the search field has focus")
  installed = [todo, installation("inst-board", "com.chariox.board", release("Planning board"), { display_name: "Planning board" })]
  await act(async () => { await shell.kernel.pushResources() })
  assert.deepEqual(launcher(shell).slice(-2), ["app:inst-todo", "app:inst-board"], "installed while the sheet is open: it appears without a reload")
})

test("N5 the Apps search narrows by name as the person types, and a tile opens its app and closes the sheet", async t => {
  const shell = await mount(t)
  scriptApps(shell.kernel, () => [todo])
  await ready(shell)
  await shell.click("[data-dock-item='apps']")
  const search = shell.doc.querySelector<HTMLInputElement>("[aria-label='Search apps']")!
  await act(async () => { search.value = "va"; search.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true })) })
  assert.deepEqual(launcher(shell), ["vault"])
  await act(async () => { search.value = "TOD"; search.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true })) })
  assert.deepEqual(launcher(shell), ["app:inst-todo"])
  await shell.click("[data-launcher-app='inst-todo']")
  await settle()
  assert.ok(shell.doc.querySelector("[aria-label='Apps'][role='dialog']") === null, "the sheet closes")
  assert.deepEqual(opened(shell), [{ installation_id: "inst-todo", host: "client_native" }])
  await shell.click("[data-dock-item='apps']")
  await shell.click("[data-launcher-builtin='machines']")
  await settle()
  assert.ok(shell.text("[data-window-id] .window-title").includes("Machines"), "a built-in tile opens its window")
  await act(async () => {
    shell.data.put(phoneStatusResource, shell.kernel.kernelId, undefined, { voice_capable: true, open_calls: [], missed_count: 0 })
  })
  await shell.click("[data-dock-item='apps']")
  await shell.click("[data-launcher-builtin='phone']")
  await settle()
  assert.ok(shell.text("[data-window-id] .window-title").includes("Phone"), "the Phone built-in tile opens the Phone window from Apps")
})

test("N5 a built-in tile's menu in the Apps sheet keeps it in the dock and removes it; Esc closes the menu, not the sheet", async t => {
  const shell = await mount(t)
  scriptApps(shell.kernel, () => [])
  await ready(shell)
  await shell.click("[data-dock-item='apps']")
  const menu = async (id: string) => { await act(async () => { shell.doc.querySelector(`[data-launcher-builtin='${id}']`)!.dispatchEvent(new shell.doc.defaultView!.MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 300, clientY: 300 })) }) }
  await menu("machines")
  assert.deepEqual(shell.text(".dock-tile-menu [role='menuitem']"), ["Open", "Keep in dock"])
  await shell.click(".dock-tile-menu [data-action='tile-keep']")
  assert.ok(shell.doc.querySelector("[data-dock-kept] [data-dock-item='machines'][data-kept='true']"), "kept in the dock")
  await menu("machines")
  await shell.press({ key: "Escape" }, ".dock-tile-menu button")
  assert.ok(shell.doc.querySelector(".dock-tile-menu") === null, "Esc closes the menu")
  assert.ok(shell.doc.querySelector("[aria-label='Apps'][role='dialog']"), "the sheet stays")
  await menu("machines")
  await shell.click(".dock-tile-menu [data-action='tile-remove']")
  assert.ok(shell.doc.querySelector("[data-dock-item='machines']") === null, "removed from the dock")
})

test("row 2427: right-click menu in the Apps launcher mounts on the viewport overlay and adjusts for any containing-block offset", async t => {
  const shell = await mount(t)
  scriptApps(shell.kernel, () => [todo])
  await ready(shell)
  await shell.click("[data-dock-item='apps']")
  await act(async () => {
    shell.doc.querySelector("[data-launcher-app='inst-todo']")!.dispatchEvent(
      new shell.doc.defaultView!.MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 320, clientY: 317 }),
    )
  })
  const menuEl = shell.doc.querySelector<HTMLElement>(".dock-tile-menu")
  assert.ok(menuEl, "context menu opens on right-click")
  const sheet = shell.doc.querySelector<HTMLElement>("[aria-label='Apps'][role='dialog']")!
  const overlay = sheet.closest<HTMLElement>(".shell-overlay")!
  assert.equal(menuEl.parentElement === overlay, true, "menu mounts on .shell-overlay rather than inside the offset/overflow-hidden .apps-launcher-sheet")
  assert.equal(menuEl.style.left, "322px")
  assert.equal(menuEl.style.top, "319px")
  // Esc still closes only the menu, leaving the Apps sheet open.
  await shell.press({ key: "Escape" }, ".dock-tile-menu button")
  assert.equal(shell.doc.querySelector(".dock-tile-menu"), null)
  assert.ok(shell.doc.querySelector("[aria-label='Apps'][role='dialog']"))

  // Even when a host establishes a fixed containing block at (217, 180), TileMenu compensates so the menu lands at the pointer.
  const rectBefore = shell.doc.defaultView!.HTMLElement.prototype.getBoundingClientRect
  shell.doc.defaultView!.HTMLElement.prototype.getBoundingClientRect = function () {
    if (this.classList.contains("dock-tile-menu")) {
      const left = Number.parseFloat(this.style.left) || 0
      const top = Number.parseFloat(this.style.top) || 0
      return new shell.doc.defaultView!.DOMRect(217 + left, 180 + top, 200, 120)
    }
    return rectBefore.call(this)
  }
  t.after(() => { shell.doc.defaultView!.HTMLElement.prototype.getBoundingClientRect = rectBefore })
  await act(async () => {
    shell.doc.querySelector("[data-launcher-app='inst-todo']")!.dispatchEvent(
      new shell.doc.defaultView!.MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 320, clientY: 317 }),
    )
  })
  const shifted = shell.doc.querySelector<HTMLElement>(".dock-tile-menu")!
  const placedRect = shifted.getBoundingClientRect()
  assert.equal(placedRect.left, 322, "viewport left matches pointer + 2")
  assert.equal(placedRect.top, 319, "viewport top matches pointer + 2")
})

test("row 2427: compact Apps sheet keeps tile context menu inside sheet focus ownership for Arrow/Enter keyboard activation", async t => {
  const { loadPhoneSheetControls } = await import("./phone-sheet.js")
  await loadPhoneSheetControls()
  const shell = await mount(t, { compact: true })
  scriptApps(shell.kernel, () => [todo])
  await ready(shell)
  await shell.click("[data-dock-item='apps']")
  await settle()
  const sheet = shell.doc.querySelector<HTMLElement>("[aria-label='Apps'][role='dialog']")!
  assert.ok(sheet.querySelector(".phone-sheet-controls"), "compact Apps sheet mounts PhoneSheetControls")
  await act(async () => {
    shell.doc.querySelector("[data-launcher-app='inst-todo']")!.dispatchEvent(
      new shell.doc.defaultView!.MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 140, clientY: 220 }),
    )
  })
  const menuEl = shell.doc.querySelector<HTMLElement>(".dock-tile-menu")
  assert.ok(menuEl, "context menu opens in compact Apps sheet")
  const firstItem = menuEl.querySelector<HTMLButtonElement>("[data-action='tile-open']")!
  assert.equal(shell.doc.activeElement === firstItem, true, "initial focus stays on Open instead of bouncing back to Search apps")
  assert.equal(sheet.contains(menuEl), true, "compact context menu stays inside the PhoneSheet dialog for stacking and focus ownership")
  // ArrowDown moves to Keep in dock and Enter activates it.
  await shell.press({ key: "ArrowDown" }, ".dock-tile-menu [data-action='tile-open']")
  const keepItem = menuEl.querySelector<HTMLButtonElement>("[data-action='tile-keep']")!
  assert.equal(shell.doc.activeElement === keepItem, true, "ArrowDown moves focus to Keep in dock")
  await shell.press({ key: "Enter" }, ".dock-tile-menu [data-action='tile-keep']")
  assert.equal(shell.doc.querySelector(".dock-tile-menu"), null, "Enter activates Keep in dock and closes the menu")
  const { installedAppDockId } = await import("./machine-apps.js")
  const todoDockId = installedAppDockId(shell.kernel.kernelId, "inst-todo")
  assert.ok(shell.doc.querySelector(`[data-dock-kept] [data-dock-item='${todoDockId}'][data-kept='true']`), "Todo is kept in the dock via keyboard activation")
})

test("Row 1152: clicking Update in an outdated machine's App window opens Settings to that machine's actionable update guide", async t => {
  const errors = captureUiErrors(t)
  const shell = await mount(t, { entries: [{ kernelId: id("k1"), displayName: "studio-box", issuer: "cloud", presence: "online" }] })
  const lease = `client-app-${"b".repeat(32)}`
  const original = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("ListAppInstallations" in request) return { AppInstallationsListed: { installations: [todo], next_cursor: null } } as T
    if ("Store" in request) return noStore as T
    if ("OpenUserAppView" in request) {
      return {
        UserAppViewOpened: {
          view: {
            view_id: "user-app-0123456789abcdef0123456789abcdef",
            installation_id: "inst-todo",
            generation: "1",
            origin: "https://app.a0123456789abcdef01234567.invalid",
            browser: null,
          },
          frontend: null,
        },
      } as T
    }
    if ("ClientAppView" in request) {
      const delivery = request.ClientAppView as Record<string, unknown>
      if (delivery.Open) {
        return {
          ClientAppView: {
            Opened: {
              view_id: lease,
              installation_id: "inst-todo",
              generation: "1",
              package_digest: `sha256:${"1".repeat(64)}`,
              bundle: { entry: "index.html", files: [] },
              trust: { publisher_id: "pub", key_id: "k1" },
            },
          },
        } as T
      }
      if (delivery.Close) return { ClientAppView: { Closed: { view_id: lease } } } as T
    }
    if ("CloseUserAppView" in request) return { UserAppViewClosed: { view_id: "user-app-0123456789abcdef0123456789abcdef" } } as T
    return original<T>(request)
  }
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1024 }) })
  await settle()
  await shell.click(".desktop-app-tile[data-desktop-app='inst-todo']")
  await settle()
  await settle()
  const failed = shell.doc.querySelector("[data-app-view-failed][data-app-view-failure-kind='needs-update']")
  assert.ok(failed, "outdated machine shows needs-update placeholder")
  assert.match(failed.textContent ?? "", /studio-box needs a Chariox update to open Todo\./)
  assert.ok(failed.querySelector("[data-app-view-icon='image']"), "placeholder shows the App's own icon")
  await shell.click("button[data-action='update-app-machine']")
  await settle()
  const settings = shell.doc.querySelector("[data-settings-window]")
  assert.ok(settings, "Update opens the Settings window")
  const guide = settings.querySelector("[data-machine-update-guide='k1']")
  assert.ok(guide, "Settings highlights the actionable update guide for that exact machine")
  assert.match(guide.textContent ?? "", /Update Chariox on studio-box/)
  assert.ok(guide.querySelector("a[data-action='download-machine-update']")?.getAttribute("href")?.includes("github.com/charioxai/chariox/releases"), "update guide provides a direct download link")
  assert.ok(errors.scopes().every(scope => scope === "app-view.open"), "only the expected open failure is logged")
})

test("row 1163: headless Apps never appear on Desktop or in the Apps launcher, and stay in Settings > Apps with their live state", async t => {
  const shell = await mount(t)
  let installed: unknown[] = [
    installation("inst-bg", "com.chariox.github-events", release("GitHub Events", undefined, { has_view: false }), { display_name: "GitHub Events", has_view: false }),
    todo,
    installation("inst-notes", "com.example.quick-notes", release()),
  ]
  scriptApps(shell.kernel, () => installed)
  await ready(shell)

  // Desktop home shows system Apps first, then view Apps (same order as Apps launcher), with displayName / humanized fallback and custom or Chariox fallback icon.
  const desktopOrder = [...shell.doc.querySelectorAll<HTMLElement>(".desktop-icon-grid .desktop-app-tile")].map(tile => tile.dataset.desktopBuiltin ?? `app:${tile.dataset.desktopApp}`)
  assert.deepEqual(desktopOrder, ["room", "contacts", "workflows", "files", "vault", "terminal", "notifications", "machines", "browser", "settings", "app:inst-todo", "app:inst-notes"])
  assert.deepEqual(tiles(shell).map(tile => tile.getAttribute("data-desktop-app")), ["inst-todo", "inst-notes"])
  assert.deepEqual(tiles(shell).map(tile => tile.querySelector(".desktop-tile-caption")?.textContent), ["Todo", "Quick Notes"])
  assert.ok(shell.doc.querySelector("[data-desktop-app='inst-bg']") === null, "headless App has no Desktop tile")
  assert.ok(shell.doc.querySelector("[data-desktop-app='inst-notes'] [data-fallback-icon='true'] svg.icon-chariox-app"), "iconless App uses Chariox fallback icon")

  // Apps launcher also excludes the headless App and never matches it in search.
  await shell.click("[data-dock-item='apps']")
  assert.equal(launcher(shell).includes("app:inst-bg"), false, "headless App is excluded from Apps launcher")
  assert.equal(launcher(shell).includes("app:inst-todo"), true)
  assert.equal(launcher(shell).includes("app:inst-notes"), true)
  const search = shell.doc.querySelector<HTMLInputElement>("[aria-label='Search apps']")!
  await act(async () => { search.value = "github"; search.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true })) })
  assert.deepEqual(launcher(shell), [], "searching for a headless App in launcher yields no tile")
  await shell.press({ key: "Escape" }, "[aria-label='Search apps']")

  // Settings > Apps lists every installed App including the headless background App with its live state.
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='apps']")
  await settle()

  const bgRow = shell.doc.querySelector("[data-settings-installed-app='inst-bg']")!
  assert.ok(bgRow, "headless App appears in Settings > Apps")
  assert.equal(bgRow.getAttribute("data-has-view"), "false")
  assert.equal(bgRow.querySelector(".settings-kernel-name")?.textContent, "GitHub Events")
  assert.equal(bgRow.querySelector("[data-settings-app-state]")?.textContent, "Background · Running")
  assert.ok(bgRow.querySelector("[data-fallback-icon='true'] svg.icon-chariox-app"))
  assert.ok(bgRow.querySelector("[data-action='open-installed-app']") === null, "headless App has no Open button")

  const todoRow = shell.doc.querySelector("[data-settings-installed-app='inst-todo']")!
  assert.equal(todoRow.querySelector("img")?.getAttribute("src"), svg("#2a7"))
  assert.equal(todoRow.querySelector("[data-settings-app-state]")?.textContent, "Running")
  assert.ok(todoRow.querySelector("[data-action='open-installed-app']"), "view App has an Open button")

  const notesRow = shell.doc.querySelector("[data-settings-installed-app='inst-notes']")!
  assert.equal(notesRow.querySelector(".settings-kernel-name")?.textContent, "Quick Notes")
  assert.ok(notesRow.querySelector("[data-fallback-icon='true'] svg.icon-chariox-app"))

  // Live update: pausing the background App updates its Settings > Apps state without reload.
  installed = [
    installation("inst-bg", "com.chariox.github-events", release("GitHub Events", undefined, { has_view: false }), { display_name: "GitHub Events", has_view: false, admission_paused: true }),
    todo,
    installation("inst-notes", "com.example.quick-notes", release()),
  ]
  await act(async () => { await shell.kernel.pushResources() })
  assert.equal(shell.doc.querySelector("[data-settings-installed-app='inst-bg'] [data-settings-app-state]")?.textContent, "Background · Paused")
})

test("row 1163: phone home grid puts system Apps before installed Apps, excludes headless Apps, and phone Settings > Apps shows Apps title and uniform rows", async t => {
  const shell = await mount(t, { compact: true })
  scriptApps(shell.kernel, () => [
    installation("inst-bg", "com.chariox.github-events", release(undefined, undefined, { has_view: false }), { has_view: false }),
    todo,
    installation("inst-notes", "com.example.quick-notes", release()),
  ])
  await ready(shell)
  const phoneOrder = [...shell.doc.querySelectorAll<HTMLElement>(".desktop-icon-grid .desktop-app-tile")].map(tile => tile.dataset.desktopBuiltin ?? `app:${tile.dataset.desktopApp}`)
  assert.deepEqual(phoneOrder, ["room", "contacts", "workflows", "files", "vault", "terminal", "notifications", "machines", "browser", "settings", "app:inst-todo", "app:inst-notes"])
  assert.deepEqual(tiles(shell).map(tile => tile.getAttribute("data-desktop-app")), ["inst-todo", "inst-notes"])
  assert.deepEqual(tiles(shell).map(tile => tile.querySelector(".desktop-tile-caption")?.textContent), ["Todo", "Quick Notes"])
  assert.ok(shell.doc.querySelector("[data-desktop-app='inst-bg']") === null, "headless App does not appear on phone home")
  assert.equal(shell.doc.querySelectorAll(".desktop-app-monogram").length, 0)
  assert.ok(shell.doc.querySelector("[data-desktop-app='inst-notes'] [data-fallback-icon='true'] svg.icon-chariox-app"))

  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='apps']")
  await settle()
  assert.equal(shell.doc.querySelector(".settings-window > h3.settings-window-section")?.textContent, "Apps")
  assert.ok(shell.doc.querySelector("[data-settings-installed-app='inst-bg']"), "phone Settings > Apps shows installed Apps inline without an extra sheet")
  assert.ok(shell.doc.querySelector("[data-settings-installed-app='inst-todo'] .settings-app-action"), "phone Open button uses compact .settings-app-action")
})

test("the phone clock reads only this machine's Calendar, closes the read view and opens the full App", async t => {
  const shell = await mount(t, { compact: true, url: "https://app.test/terminal?kiosk=1&top_inset=32&machine=k1",
    entries: [{ kernelId: id("k1"), machineId: "machine-1", displayName: "Phone", issuer: "cloud", presence: "online" }] })
  const { kernel, doc } = shell
  scriptApps(kernel, () => [installation("dates", "com.chariox.calendar", release("Calendar"))])
  const send = kernel.send.bind(kernel)
  const reads: Array<{ view_id: string; method: string; input: { startMs: number; endMs: number } }> = []
  const closes: unknown[] = []
  let hidden = true
  let failure: string | null = null
  let allHidden = false
  kernel.send = async <T,>(request: Parameters<typeof send>[0]): Promise<T> => {
    if ("CallUserAppView" in request) {
      const read = request.CallUserAppView as typeof reads[number]
      reads.push(read)
      if (read.method === failure) return { UserAppViewCallResult: { error: "unavailable" } } as T
      if (read.method === "calendar_list") return { UserAppViewCallResult: { result: { calendars: [
        { id: "home", hidden: allHidden }, { id: "work", hidden },
      ] } } } as T
      const event = { startMs: Date.now(), endMs: Date.now() + 60_000, calendarId: "home" }
      return { UserAppViewCallResult: { result: { events: [
        { ...event, id: "a", title: "Lunch" },
        { ...event, id: "b", title: "Declined meeting", response: "declined" },
        { ...event, id: "c", title: "Hidden meeting", calendarId: "work" },
        { ...event, id: "d", title: "Removed calendar", calendarId: "gone" },
        { ...event, id: "e", title: "Unknown calendar", calendarId: undefined },
      ] } } } as T
    }
    if ("CloseUserAppView" in request) { closes.push(request.CloseUserAppView); return {} as T }
    return send<T>(request)
  }
  await ready(shell)
  assert.equal(opened(shell).length, 0)
  const clock = doc.querySelector(".phone-status-bar .calendar-clock")!
  assert.match(clock.textContent!, /\d{1,2}:\d{2}(?:\s*[AP]M)? \d{2}[/.]\d{2}\.?/i)
  assert.match(clock.getAttribute("aria-label")!, /\d{1,2}:\d{2}(?:\s*[AP]M)?, \d{2}[/.]\d{2}\.?, Calendar$/i)
  const show = async () => {
    if (doc.querySelector("[aria-label='Close calendar']")) await shell.click("[aria-label='Close calendar']")
    await shell.click(".phone-status-bar button[aria-haspopup=dialog]")
    await settle()
    const dialog = doc.querySelector("[role=dialog][aria-label=Calendar]")
    assert.ok(dialog)
    return dialog
  }
  const first = await show()
  assert.match(first.textContent!, /Lunch/)
  assert.doesNotMatch(first.textContent!, /Declined meeting|Hidden meeting|Removed calendar|Unknown calendar/)
  assert.deepEqual(reads.map(read => read.method), ["calendar_list", "calendar_events"])
  const read = reads[1]!
  assert.equal(read.view_id, reads[0]!.view_id)
  assert.ok(read.input.startMs <= Date.now() && read.input.endMs > Date.now())
  assert.deepEqual(closes, [{ view_id: read.view_id }])
  allHidden = true
  assert.match((await show()).textContent!, /No events/)
  assert.equal(reads.length, 3, "skip the event read when all calendars are hidden")
  allHidden = false
  for (failure of ["calendar_list", "calendar_events"]) {
    const failed = await show()
    assert.match(failed.textContent!, /Try again/)
    assert.doesNotMatch(failed.textContent!, /Lunch|Hidden meeting/)
  }
  failure = null
  hidden = false
  const dialog = await show()
  assert.match(dialog.textContent!, /Hidden meeting/)
  assert.doesNotMatch(dialog.textContent!, /Declined meeting|Removed calendar|Unknown calendar/)
  assert.deepEqual(closes, reads.filter(item => item.method === "calendar_list").map(({ view_id }) => ({ view_id })))
  await act(async () => [...dialog.querySelectorAll("button")].find(button => button.textContent?.includes("Open Calendar"))!.click())
  await settle()
  assert.ok(doc.querySelector("[role=dialog][aria-label=Calendar]") === null)
  assert.ok(doc.querySelector("[data-app-view-window][data-installation-id=dates]"))
})

test("locking the phone removes an open calendar and its clock button", async t => {
  const shell = await mount(t, { compact: true, url: "https://app.test/terminal?kiosk=1&top_inset=32&machine=k1",
    entries: [{ kernelId: id("k1"), machineId: "machine-1", displayName: "Phone", issuer: "cloud", presence: "online" }] })
  const { kernel, doc } = shell
  scriptApps(kernel, () => [installation("dates", "com.chariox.calendar", release("Calendar"))])
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await settle()
  await shell.click(".phone-status-bar button[aria-haspopup=dialog]")
  assert.ok(doc.querySelector("[role=dialog][aria-label=Calendar]"))
  const lock = { pin_configured: true, pin_length: 4, locked: true, chariox_locked: true, shell_locked: false,
    screen_blanked: false, failed_attempts: 0, enforced_for_client: true }
  await act(async () => kernel.emit({ event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" },
    revision: JSON.stringify(lock), body: { snapshot: { data: { result: { op: "lock", lock } } } } } as never))
  await settle()
  assert.ok(doc.querySelector(".phone-status-bar[data-locked=true] time"))
  assert.ok(doc.querySelector(".phone-status-bar button[aria-haspopup=dialog]") === null)
  assert.ok(doc.querySelector("[role=dialog][aria-label=Calendar]") === null)
})

test("the desktop clock follows the selected machine and clears the previous agenda", async t => {
  const first = new FakeKernel(id("k1"))
  const second = new FakeKernel(id("k2"))
  const shell = await mount(t, { kernels: [first, second], entries: [
    { kernelId: id("k1"), displayName: "studio", issuer: "cloud", presence: "online" },
    { kernelId: id("k2"), displayName: "laptop", issuer: "cloud", presence: "online" },
  ] })
  scriptApps(first, () => [installation("dates", "com.chariox.calendar", release("Calendar"))])
  scriptApps(second, () => [])
  const send = first.send.bind(first)
  first.send = async <T,>(request: Parameters<typeof send>[0]): Promise<T> => {
    if ("CallUserAppView" in request) return { UserAppViewCallResult: { result: { calendars: [] } } } as T
    return send<T>(request)
  }
  await act(async () => { first.setStatus(connected); second.setStatus(connected) })
  await settle()
  const select = async (value: string) => {
    await shell.click("[data-machine-chip]")
    await shell.click(`[data-new-room-choices] [data-value='${value}']`)
    await settle()
  }
  await select("k1")
  const button = ".system-bar .calendar-clock"
  const clockEl = shell.doc.querySelector(button)!
  const chipEl = shell.doc.querySelector(".system-bar [data-machine-chip]")!
  assert.ok(clockEl.compareDocumentPosition(chipEl) & Node.DOCUMENT_POSITION_FOLLOWING, "desktop clock sits left of the machine chip")
  assert.match(clockEl.textContent ?? "", /\d{1,2}:\d{2}/)
  assert.ok((clockEl.querySelector("small")?.textContent ?? "").length >= 4, "desktop clock shows locale weekday/day/month")
  await shell.click(button)
  await settle()
  const dialog = "[role=dialog][aria-label=Calendar]"
  assert.match(shell.doc.querySelector(dialog)?.textContent ?? "", /No events/)
  await select("k2")
  assert.ok(shell.doc.querySelector(dialog) === null)
  assert.ok(shell.doc.querySelector(button) === null)
  assert.ok(shell.doc.querySelector(".system-bar time"))
  await select("k1")
  assert.ok(shell.doc.querySelector(dialog) === null)
  await shell.click(button)
  await settle()
  await act(async () => [...shell.doc.querySelectorAll<HTMLButtonElement>(dialog + " button")].find(item => item.textContent?.includes("Open Calendar"))!.click())
  await settle()
  assert.ok(shell.doc.querySelector("[data-app-view-window][data-installation-id=dates]"))
  assert.ok(second.requests.every(request => !("OpenUserAppView" in request)))
})

test("row 2350: opening an App with an old contract says it needs an update, offers Update, and retries after updating", async t => {
  const errors = captureUiErrors(t)
  const shell = await mount(t)
  scriptApps(shell.kernel, () => [todo])
  const original = shell.kernel.send.bind(shell.kernel)
  let updated = false
  const storeInstalls: string[] = []
  shell.kernel.send = async <T,>(request: Record<string, unknown>): Promise<T> => {
    if ("OpenUserAppView" in request) {
      if (!updated) {
        return { AppRequestFailed: { code: "app_update_required" } } as T
      }
      return {
        UserAppViewOpened: {
          view: {
            view_id: "user-app-0123456789abcdef0123456789abcdef",
            installation_id: "inst-todo",
            generation: "2",
            origin: "https://app.a0123456789abcdef01234567.invalid",
            browser: null,
          },
          frontend: null,
        },
      } as T
    }
    if ("Store" in request) {
      const storeReq = request.Store as { readonly action?: string; readonly app_id?: string; readonly request_id?: string }
      if (storeReq.action === "get") {
        return { Store: { result: { kind: "app", app: { status: "update_available", version: "1.1.0" } } } } as T
      }
      if (storeReq.action === "progress") {
        return { Store: { result: { kind: "progress", installs: [] } } } as T
      }
      if (storeReq.action === "install" && storeReq.app_id) {
        storeInstalls.push(storeReq.app_id)
        updated = true
        return {
          Store: {
            result: {
              kind: "install_started",
              operation: {
                request_id: storeReq.request_id ?? "req-1",
                phase: "committed",
                installation_id: "inst-todo",
                generation: "2",
                interaction_id: null,
                failure: null,
              },
            },
          },
        } as T
      }
    }
    return original<T>(request)
  }
  await ready(shell)
  await shell.click(".desktop-app-tile[data-desktop-app='inst-todo']")
  await settle()
  await settle()
  const failed = shell.doc.querySelector("[data-app-view-failed][data-app-view-failure-kind='app-needs-update']")
  assert.ok(failed, "old-contract App shows app-needs-update placeholder")
  assert.match(failed.textContent ?? "", /Todo needs an update to open on this version of Chariox\./)
  const updateBtn = failed.querySelector<HTMLButtonElement>("button[data-action='update-app-contract']")
  assert.ok(updateBtn && !updateBtn.disabled, "App window offers Update when a compatible version is available")
  await act(async () => { updateBtn.click() })
  await settle()
  await settle()
  assert.deepEqual(storeInstalls, ["com.chariox.todo"], "Update button triggers Store install/update for the App")
  assert.equal(shell.doc.querySelector("[data-app-view-failed][data-app-view-failure-kind='app-needs-update']"), null, "window retries opening after update commits")
  assert.ok(errors.scopes().every(scope => scope === "app-view.open"), "only the expected open failure is logged")
})

test("row 2350: App window follows an in-flight auto-update without duplicate download and hides Store Update for dev Apps", async t => {
  const errors = captureUiErrors(t)
  const shell = await mount(t)
  const devApp = { ...installation("inst-dev", "com.chariox.devboard", release("Dev Board")), channel: "dev" as const }
  scriptApps(shell.kernel, () => [todo, devApp])
  const original = shell.kernel.send.bind(shell.kernel)
  let updated = false
  let progressPolls = 0
  let duplicateInstalls = 0
  shell.kernel.send = async <T,>(request: Record<string, unknown>): Promise<T> => {
    if ("OpenUserAppView" in request) {
      const openReq = request.OpenUserAppView as { readonly installation_id?: string }
      if (openReq.installation_id === "inst-dev" || !updated) {
        return { AppRequestFailed: { code: "app_update_required" } } as T
      }
      return {
        UserAppViewOpened: {
          view: {
            view_id: "user-app-fedcba9876543210fedcba9876543210",
            installation_id: "inst-todo",
            generation: "2",
            origin: "https://app.a0123456789abcdef01234567.invalid",
            browser: null,
          },
          frontend: null,
        },
      } as T
    }
    if ("Store" in request) {
      const storeReq = request.Store as { readonly action?: string }
      if (storeReq.action === "progress") {
        progressPolls++
        if (progressPolls === 1) {
          return {
            Store: {
              result: {
                kind: "progress",
                installs: [{
                  app_id: "com.chariox.todo",
                  version: "1.1.0",
                  request_id: "store-contract-update-auto",
                  step: "downloading",
                  received_bytes: 256,
                  total_bytes: 512,
                  failure: null,
                }],
              },
            },
          } as T
        }
        updated = true
        return {
          Store: {
            result: {
              kind: "progress",
              installs: [{
                app_id: "com.chariox.todo",
                version: "1.1.0",
                request_id: "store-contract-update-auto",
                step: "installed",
                received_bytes: 512,
                total_bytes: 512,
                failure: null,
              }],
            },
          },
        } as T
      }
      if (storeReq.action === "install") {
        duplicateInstalls++
      }
    }
    return original<T>(request)
  }
  await ready(shell)

  // Dev-channel App: says rebuild, does NOT offer Store Update button.
  await shell.click(".desktop-app-tile[data-desktop-app='inst-dev']")
  await settle()
  await settle()
  const devFailed = shell.doc.querySelector("[data-app-view-window][data-installation-id='inst-dev'] [data-app-view-failed][data-app-view-failure-kind='app-needs-update']")
  assert.ok(devFailed, "dev App shows app-needs-update placeholder")
  assert.match(devFailed.textContent ?? "", /Dev Board needs a rebuild to open on this version of Chariox\./)
  assert.equal(devFailed.querySelector("button[data-action='update-app-contract']"), null, "dev App must not offer Store Update button")

  // A background update starts being followed as soon as the App opens.
  await shell.click(".desktop-app-tile[data-desktop-app='inst-todo']")
  await settle()
  await settle()
  const todoFailed = shell.doc.querySelector("[data-app-view-window][data-installation-id='inst-todo'] [data-app-view-failed][data-app-view-failure-kind='app-needs-update']")
  assert.ok(todoFailed)
  const updateBtn = todoFailed.querySelector<HTMLButtonElement>("button[data-action='update-app-contract']")
  assert.ok(updateBtn?.disabled, "the running update is followed automatically, without a second install")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 500)) })
  await settle()
  await settle()
  assert.equal(duplicateInstalls, 0, "must not start a duplicate Store install while auto-update is in flight")
  assert.equal(shell.doc.querySelector("[data-app-view-window][data-installation-id='inst-todo'] [data-app-view-failed][data-app-view-failure-kind='app-needs-update']"), null, "window retries opening after followed update finishes")
  assert.ok(errors.scopes().every(scope => scope === "app-view.open"), "only expected open failures are logged")
})
