// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What arrives or is filtered inside a window never changes the size of the window's own parts: measured in the browser's layout.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"
import { terminalOsStyles } from "@chariox/ui-shell/terminal-os/styles"
import { filesStyles } from "@chariox/ui-shell/terminal-os/programs/files/files-styles"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))

async function openPage(t) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1000, height: 800 } })
  return {
    page,
    /** The height of each match of `selector` in the shell. */
    heights: async (html, selector) => {
      await page.setContent(`<!doctype html><style>${terminalOsStyles}${filesStyles}</style><div class="terminal-os">${html}</div>`)
      return page.locator(selector).evaluateAll(nodes => nodes.map(node => Math.round(node.getBoundingClientRect().height)))
    },
  }
}

test("the Apps sheet keeps its height whatever the search finds", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const tile = '<div class="desktop-tile desktop-app-tile"><span class="desktop-icon-bubble"></span><span class="desktop-tile-caption"><strong>App</strong></span></div>'
  const sheet = count => `<div class="shell-overlay apps-launcher"><div class="shortcut-sheet apps-launcher-sheet" role="dialog"><label class="command-search"><input type="search"></label><div class="desktop-icon-grid apps-launcher-grid">${tile.repeat(count)}</div></div></div>`
  const heights = []
  for (const count of [0, 1, 10, 80]) heights.push(...await opened.heights(sheet(count), ".apps-launcher-sheet"))
  assert.equal(new Set(heights).size, 1, `heights with 0, 1, 10 and 80 apps: ${heights}`)
  assert.ok(heights[0] > 300 && heights[0] < 800)
})

test("Files keeps the path's row while the folder is still being asked for", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({ stdin: { contents: `
    import { createElement } from "react"
    import { renderToStaticMarkup } from "react-dom/server.browser"
    import { FilesPathBar, FilesPathPlace } from "./files-path-bar.js"
    const nothing = () => {}
    export const waiting = renderToStaticMarkup(createElement(FilesPathPlace))
    export const known = renderToStaticMarkup(createElement(FilesPathBar, { folder: "/home/project", go: nothing, drag: { over: null, target: () => ({}) }, typing: false, setTyping: nothing, goTo: nothing, refocus: nothing }))
  `, resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os/programs/files") }, bundle: true, write: false, format: "iife", globalName: "bar", platform: "browser", define: { "process.env.NODE_ENV": '"production"' } })
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  const { waiting, known } = await opened.page.evaluate(() => ({ waiting: globalThis.bar.waiting, known: globalThis.bar.known }))
  const [before, after] = await opened.heights(waiting + known, ".files-path")
  assert.ok(before > 20)
  assert.equal(before, after)
})

test("row 2705: phone Notification Center and notification picker controls meet 44px touch targets while desktop stays compact", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({
    stdin: {
      contents: `
        import { createElement } from "react"
        import { flushSync } from "react-dom"
        import { createRoot } from "react-dom/client"
        import { notificationStyles } from "./notification-styles.js"
        import { notificationCenterStyles } from "./notification-center/notification-center-styles.js"
        import { inventoryTableStyles } from "./table-styles.js"
        import { machinesDialogStyles } from "./machines/machines-dialog-styles.js"
        import { MachineRowMenu } from "./machines/row-menu.js"
        import { NoticeRow } from "./notification-center/notice-row.js"
        import { NotificationSourceMenu } from "./notification-source-menu.js"
        const noop = () => {}
        const sources = [{ id: "src-1", group: "Apps", name: "Build Watcher", kernelId: "k1", roomId: "", available: true }]
        const centerNotice = {
          cardType: "notify_person_notice_origin_agent",
          title: "Watcher notified you: Nightly build finished",
          body: "All checks passed on studio-box.",
          origin: "agent",
          agentId: "a1",
          agentName: "Watcher",
          read: false,
          folded: 0,
          createdAtMs: Date.now() - 60_000,
          seenAtMs: null,
          link: "https://example.test/build/42",
          action: { kind: "open_app", label: "Open" },
        }
        export const styles = inventoryTableStyles + "\\n" + machinesDialogStyles + "\\n" + notificationStyles + "\\n" + notificationCenterStyles
        export function mount(host) {
          const shell = document.createElement("div")
          shell.className = "shell"
          const anchor = document.createElement("button")
          anchor.type = "button"
          anchor.textContent = "Anchor"
          const container = document.createElement("div")
          shell.append(anchor, container)
          host.append(shell)
          flushSync(() => {
            createRoot(container).render(createElement("div", null,
              createElement("div", { className: "machines-view center-view" },
                createElement("div", { className: "center-list" },
                  createElement("div", { className: "center-group-header" },
                    createElement("h3", { className: "center-group" }, "studio-box"),
                    createElement("button", { type: "button", className: "button-secondary", "data-action": "clear-group" }, "Clear"),
                  ),
                  createElement("section", { className: "workflow-settings-section" },
                    createElement("header", null,
                      createElement("span", null, "For your information"),
                      createElement("div", { className: "center-section-actions" },
                        createElement("button", { type: "button", className: "button-secondary", "data-action": "read-all" }, "Mark all read"),
                        createElement("button", { type: "button", className: "button-secondary", "data-action": "clear-notices" }, "Clear"),
                      ),
                    ),
                    createElement("div", { className: "center-card-grid" },
                      createElement(NoticeRow, {
                        cardId: "notice-1",
                        notice: centerNotice,
                        origin: "Release · studio-box",
                        held: false,
                        menu: createElement(MachineRowMenu, { label: "More for this card" }, () => null),
                        onOpenLink: noop,
                        onAction: noop,
                        onDismiss: noop,
                      }),
                      createElement("article", { className: "center-card" },
                        createElement("div", { className: "center-card-foot" },
                          createElement("form", { className: "center-card-reply" },
                            createElement("input", { type: "text", placeholder: "Reply", "data-action": "reply-input" }),
                            createElement("button", { type: "submit", className: "work-icon-action work-choice primary", "data-action": "reply-send" }, "Send"),
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
                createElement("table", { className: "inventory-table", "data-inventory-table": "" },
                  createElement("tbody", null,
                    createElement("tr", null,
                      createElement("th", { scope: "row" }, createElement("button", { type: "button", className: "center-row-open", "data-action": "inspect" }, "Release bot")),
                      createElement("td", null, createElement("button", { type: "button", className: "window-action", "aria-label": "Row actions" }, "...")),
                    ),
                  ),
                ),
                createElement("aside", { className: "workflow-inspector workflow-settings-inspector center-inspector" },
                  createElement("header", { className: "workflow-inspector-head" },
                    createElement("span", null, "Subscription"),
                    createElement("button", { type: "button", className: "window-action", "aria-label": "Close inspector" }, "x"),
                  ),
                  createElement("div", { className: "workflow-inspector-body" },
                    createElement("div", { className: "workflow-settings" },
                      createElement("div", { className: "workflow-settings-actions" },
                        createElement("button", { type: "button", className: "button-secondary", "data-action": "mode:steer" }, "Steer"),
                        createElement("button", { type: "button", className: "button-inverted", "data-action": "apply-sub" }, "Apply"),
                      ),
                      createElement("ol", { className: "center-trace" },
                        createElement("li", null,
                          createElement("time", null, "Now"),
                          createElement("span", null, createElement("strong", null, "Event")),
                          createElement("button", { type: "button", className: "button-secondary", "data-action": "open-turn" }, "Open turn"),
                        ),
                      ),
                    ),
                  ),
                ),
              ),
              createElement("div", { className: "notification-list" },
                createElement("div", { className: "notification-list-row" },
                  createElement("span", { className: "notification-list-name" }, "Build Watcher"),
                  createElement("button", { type: "button", className: "nav-row-trailing-action", "aria-label": "Remove Build Watcher" }, "x"),
                ),
              ),
              createElement("div", { className: "notification-exit-switch" },
                createElement("label", null, createElement("input", { type: "checkbox", role: "switch" }), createElement("span", null, "Generate a notification")),
                createElement("button", { type: "button", className: "button-ghost button-compact", "aria-label": "About workflow notifications" }, "i"),
              ),
              createElement(NotificationSourceMenu, { anchor, load: async () => sources, choose: async () => {}, close: noop, label: () => "studio-box" }),
            ))
          })
        }
      `,
      resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os"),
    },
    bundle: true,
    write: false,
    format: "iife",
    globalName: "notifFixture",
    platform: "browser",
    define: { "process.env.NODE_ENV": '"production"', "import.meta.url": '"https://chariox.local/app.js"' },
  })

  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}</style><div class="terminal-os" id="host"></div>`)
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  await opened.page.evaluate(() => {
    const s = document.createElement("style")
    s.textContent = globalThis.notifFixture.styles
    document.head.append(s)
    globalThis.notifFixture.mount(document.getElementById("host"))
  })
  await opened.page.locator(".notification-source-row").waitFor({ state: "visible", timeout: 5000 })

  const phone = await opened.page.evaluate(() => {
    const rect = sel => {
      const el = document.querySelector(sel)
      if (!el) return null
      const r = el.getBoundingClientRect()
      return { w: Math.round(r.width * 10) / 10, h: Math.round(r.height * 10) / 10 }
    }
    return {
      overflowX: document.documentElement.scrollWidth > window.innerWidth,
      clearGroup: rect('[data-action="clear-group"]'),
      readAll: rect('[data-action="read-all"]'),
      openLink: rect('[data-action="open-link"]'),
      noticeAction: rect('[data-action="notice-action"]'),
      dismissNotice: rect('[data-action="dismiss-notice"]'),
      cardMenu: rect('[aria-label="More for this card"]'),
      replyInput: rect('[data-action="reply-input"]'),
      replySend: rect('[data-action="reply-send"]'),
      rowOpen: rect(".center-row-open"),
      rowMenu: rect('[data-inventory-table] .window-action'),
      inspectorClose: rect('[aria-label="Close inspector"]'),
      modeSteer: rect('[data-action="mode:steer"]'),
      applySub: rect('[data-action="apply-sub"]'),
      openTurn: rect('[data-action="open-turn"]'),
      listRemove: rect('[aria-label="Remove Build Watcher"]'),
      exitLabel: rect(".notification-exit-switch label"),
      exitInfo: rect('[aria-label="About workflow notifications"]'),
      sourceSearch: rect(".notification-source-search"),
      sourceRow: rect(".notification-source-row"),
    }
  })
  assert.equal(phone.overflowX, false, "phone Notification controls must not overflow horizontally")
  for (const [name, box] of Object.entries(phone)) {
    if (name === "overflowX") continue
    assert.ok(box, `expected rendered Notification control ${name}`)
    assert.ok(box.h >= 44, `phone Notification ${name} height ${box.h} < 44`)
    if (["cardMenu", "rowMenu", "inspectorClose", "listRemove", "exitInfo"].includes(name)) {
      assert.ok(box.w >= 44, `phone Notification ${name} width ${box.w} < 44`)
    }
  }

  await opened.page.setViewportSize({ width: 1440, height: 900 })
  const desktop = await opened.page.evaluate(() => ({
    readAllH: Math.round(document.querySelector('[data-action="read-all"]').getBoundingClientRect().height),
    openLinkH: Math.round(document.querySelector('[data-action="open-link"]').getBoundingClientRect().height),
    listRemoveH: Math.round(document.querySelector('[aria-label="Remove Build Watcher"]').getBoundingClientRect().height),
    sourceSearchH: Math.round(document.querySelector(".notification-source-search").getBoundingClientRect().height),
  }))
  assert.ok(desktop.readAllH <= 32, `desktop Mark all read should stay compact, got ${desktop.readAllH}`)
  assert.ok(desktop.openLinkH <= 32, `desktop Notice Open link should stay compact, got ${desktop.openLinkH}`)
  assert.ok(desktop.listRemoveH <= 32, `desktop notification list remove should stay compact, got ${desktop.listRemoveH}`)
  assert.ok(desktop.sourceSearchH <= 32, `desktop source search should stay compact, got ${desktop.sourceSearchH}`)
})
