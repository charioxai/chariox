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

test("row 2696: phone AgentPane transcript controls meet 44px touch targets and stacked jump buttons do not overlap", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({
    stdin: {
      contents: `
        import { createElement } from "react"
        import { flushSync } from "react-dom"
        import { createRoot } from "react-dom/client"
        import { PanePlanContext, PlanCard } from "./pane-plan.js"
        import { PaneCode } from "./pane-content.js"
        import { CallRow, PinnedWaitRow } from "./pane-activity.js"
        import { ActionButton } from "../design-system/ActionButton.js"
        import { ToolbarButton } from "../design-system/ToolbarButton.js"
        const lines = Array.from({ length: 20 }, (_, i) => "const line" + i + " = " + i).join("\\n")
        const store = value => ({ get: () => value, subscribe: () => () => {} })
        const navigator = { kernels: store({ byId: {} }) }
        const agent = { kernelId: "k1", sessionId: "s1", agentId: "a1" }
        const waitSession = { stops: store({ waits: [], wakes: [] }), cancelWait: async () => ({ done: true }), cancelWake: async () => ({ done: true }) }
        const waitEvents = [{ id: "w1", kind: "timer", label: "build-check", sinceMs: 0, dueAtMs: 60_000, taskId: "t1", waitStartedAtMs: 1, cancelWakeId: "wk1" }]
        export function mount(host) {
          flushSync(() => {
            createRoot(host).render(createElement("div", { className: "shell" },
              createElement("div", { className: "agent-pane pane-active" },
                createElement("div", { className: "agent-terminal ap ap-column" },
                  createElement(CallRow, { id: "c1", title: "Ran test suite", status: "done" }, createElement("p", null, "ok")),
                  createElement(PaneCode, { text: lines, language: "ts", filename: "example.ts", limit: 6 }),
                  createElement(PanePlanContext.Provider, { value: { implement: async () => {}, planning: false } },
                    createElement(PlanCard, { plan: "1. Update styles\\n2. Run tests" }),
                  ),
                  createElement(PinnedWaitRow, { navigator, agent, session: waitSession, events: waitEvents, liveness: undefined }),
                  createElement("button", { type: "button", className: "ap-jump shown", "aria-label": "Jump to latest" }, "v"),
                  createElement("button", { type: "button", className: "ap-jump ap-jump-up shown", "aria-label": "Previous prompt" }, "^"),
                ),
              ),
              createElement("div", { className: "ap-preview-actions" },
                createElement(ToolbarButton, { className: "window-action", label: "Previous image" }, "<"),
                createElement(ActionButton, { kind: "secondary", compact: true }, "100%"),
              ),
            ))
          })
        }
      `,
      resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os"),
    },
    bundle: true,
    write: false,
    format: "iife",
    globalName: "paneFixture",
    platform: "browser",
    define: { "process.env.NODE_ENV": '"production"', "import.meta.url": '"https://chariox.local/app.js"' },
  })

  // Phone viewport (390x844): all transcript controls >= 44px, stacked jump buttons have >= 6px gap, 0 horizontal overflow
  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}</style><div class="terminal-os" id="host"></div>`)
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  await opened.page.evaluate(() => globalThis.paneFixture.mount(document.getElementById("host")))
  await opened.page.locator(".ap-wait-pinned button.ap-step-row").click()
  const phone = await opened.page.evaluate(() => {
    const rect = sel => {
      const el = document.querySelector(sel)
      if (!el) return null
      const r = el.getBoundingClientRect()
      return { w: Math.round(r.width * 10) / 10, h: Math.round(r.height * 10) / 10, top: Math.round(r.top * 10) / 10, bottom: Math.round(r.bottom * 10) / 10 }
    }
    return {
      overflowX: document.documentElement.scrollWidth > window.innerWidth,
      stepRow: rect("button.ap-step-row"),
      codeCopy: rect(".ap-code-head .work-icon-action"),
      codeMore: rect(".ap-code-more"),
      planSave: rect('[data-action="save-plan"]'),
      planImplement: rect('[data-action="implement-plan"]'),
      waitRow: rect(".ap-wait-pinned button.ap-step-row"),
      waitStop: rect('.ap-wait-pinned [data-action="cancel-waits"]'),
      waitEventStop: rect('.ap-wait-pinned [data-action="cancel-wait-event"]'),
      jumpDown: rect(".ap-jump:not(.ap-jump-up)"),
      jumpUp: rect(".ap-jump.ap-jump-up"),
      previewPrev: rect('.ap-preview-actions [aria-label="Previous image"]'),
      previewZoom: rect(".ap-preview-actions button.button-secondary"),
    }
  })
  assert.equal(phone.overflowX, false, `phone AgentPane must not overflow horizontally`)
  for (const [name, box] of Object.entries(phone)) {
    if (name === "overflowX") continue
    assert.ok(box, `expected rendered control ${name}`)
    assert.ok(box.h >= 44, `phone ${name} height ${box.h} < 44`)
    if (name === "codeCopy" || name === "waitStop" || name === "waitEventStop" || name === "jumpDown" || name === "jumpUp" || name === "previewPrev") {
      assert.ok(box.w >= 44, `phone ${name} width ${box.w} < 44`)
    }
  }
  assert.ok(phone.jumpDown.top - phone.jumpUp.bottom >= 6, `stacked phone jump buttons overlap: up.bottom=${phone.jumpUp.bottom}, down.top=${phone.jumpDown.top}`)

  // Desktop viewport (1440x900): compact desktop sizing preserved
  await opened.page.setViewportSize({ width: 1440, height: 900 })
  const desktop = await opened.page.evaluate(() => ({
    planImplementH: Math.round(document.querySelector('[data-action="implement-plan"]').getBoundingClientRect().height),
    jumpDownH: Math.round(document.querySelector(".ap-jump:not(.ap-jump-up)").getBoundingClientRect().height),
  }))
  assert.ok(desktop.planImplementH <= 32, `desktop .ap-btn should remain compact, got ${desktop.planImplementH}`)
  assert.ok(desktop.jumpDownH <= 32, `desktop .ap-jump should remain compact, got ${desktop.jumpDownH}`)
})
