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

test("row 2716: phone Workflows canvas, Live/Code actions, schedule controls, and Responsible picker meet 44px touch targets while desktop stays compact", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({
    stdin: {
      contents: `
        import { createElement } from "react"
        import { flushSync } from "react-dom"
        import { createRoot } from "react-dom/client"
        import { applyDirectory, applyLinkStatus, noKernels } from "@chariox/terminal-domain"
        import { phoneServiceStyles } from "./phone-service-styles.js"
        import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
        import { workflowWorkbenchStyles } from "./workflows/workflow-workbench-styles.js"
        import { PublicationCard } from "./workflows/publication-controls.js"
        import { WorkflowSurface } from "./workflows/workflow-surfaces.js"
        import { WorkflowResponsiblePicker } from "./workflows/workflow-responsible-picker.js"
        const store = value => ({
          get: () => value,
          subscribe: () => () => {},
        })
        let kernels = applyDirectory(noKernels, [{ kernelId: "k1", displayName: "studio-box", presence: "online", issuer: "local", machineName: "studio-box" }], 1000)
        kernels = applyLinkStatus(kernels, "k1", { state: "ready", protocol: 1016 }, 1000)
        const navigator = {
          kernels: store(kernels),
          rooms: store({
            k1: {
              projects: [{ id: "p1", name: "Chariox" }],
              rooms: [{
                id: "r1",
                title: "Release",
                projectId: "p1",
                lastActiveMs: Date.now() - 60_000,
                archived: false,
                agents: [{ id: "a1", name: "Watcher" }],
              }],
            },
          }),
        }
        const workflow = {
          id: "wf-1",
          alias: "nightly",
          revision: 2,
          code_source: { artifact_name: "nightly.js", workflow_revision: 1 },
          endpoints: [],
        }
        const session = {
          workflow_runs: [],
          workflow_schedules: [],
          workflow_publications: [],
          workflow_prompt_queues: [],
        }
        const controller = {
          code: async () => "export default function nightly() { return true }",
          request: async () => ({}),
          publicationRuntime: async () => ({}),
        }
        const publication = {
          id: "pub-1",
          workflow_id: "wf-1",
          alias: "nightly-hook",
          kind: "webhook",
          route: "/hooks/nightly",
          enabled: true,
        }
        export const styles = phoneWorkSheetStyles + "\\n" + phoneServiceStyles + "\\n" + workflowWorkbenchStyles
        export function mount(host) {
          const shell = document.createElement("div")
          shell.className = "shell"
          const anchor = document.createElement("button")
          anchor.type = "button"
          anchor.textContent = "Responsible"
          const container = document.createElement("div")
          shell.append(anchor, container)
          host.append(shell)
          flushSync(() => {
            createRoot(container).render(createElement("div", { className: "workflow-workbench" },
              createElement("button", { type: "button", className: "workflow-canvas-add", "aria-label": "Add node" }, "+"),
              createElement("div", { className: "phone-service-section" },
                createElement(PublicationCard, { publication, roomId: "r1", controller, run: () => {} }),
                createElement("div", { className: "workflow-trigger-row", "data-schedule-row": "" },
                  createElement("span", null, createElement("strong", null, "Daily at 09:00")),
                  createElement("span", null,
                    createElement("button", { type: "button", className: "button-secondary button-compact", "data-action": "pause-schedule" }, "Pause"),
                    createElement("button", { type: "button", className: "button-danger button-compact", "data-action": "remove-schedule" }, "Remove"),
                  ),
                ),
              ),
              createElement(WorkflowSurface, { surface: "code", session, workflow, controller, roomId: "r1", run: () => {} }),
              createElement("aside", { className: "workflow-settings-inspector", "data-phone-sheet": "true" },
                createElement("div", { className: "workflow-endpoint-weekdays" },
                  createElement("button", { type: "button", className: "button-secondary button-compact", "data-action": "weekday-mon" }, "Mon"),
                ),
                createElement("details", { className: "workflow-endpoint-advanced" },
                  createElement("summary", { "data-action": "endpoint-advanced" }, "Advanced"),
                ),
                createElement("details", { className: "workflow-node-schema-picker", open: true },
                  createElement("summary", { className: "button-secondary", "data-action": "schema-summary" }, createElement("span", null, "Report")),
                  createElement("div", { className: "agent-option-choices" },
                    createElement("div", { className: "workflow-node-schema-option" },
                      createElement("button", { type: "button", className: "agent-option-choice", "data-action": "schema-choice" }, "Report"),
                      createElement("button", { type: "button", className: "pane-action", "aria-label": "Delete Report schema" }, "x"),
                    ),
                  ),
                ),
              ),
              createElement(WorkflowResponsiblePicker, {
                anchor,
                navigator,
                home: "k1",
                current: { kind: "person" },
                pick: () => {},
                close: () => {},
              }),
            ))
          })
        }
      `,
      resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os"),
    },
    bundle: true,
    write: false,
    format: "iife",
    globalName: "wfFixture",
    platform: "browser",
    define: { "process.env.NODE_ENV": '"production"', "import.meta.url": '"https://chariox.local/app.js"' },
  })

  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}</style><div class="terminal-os" id="host"></div>`)
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  await opened.page.evaluate(() => {
    const s = document.createElement("style")
    s.textContent = globalThis.wfFixture.styles
    document.head.append(s)
    globalThis.wfFixture.mount(document.getElementById("host"))
  })

  const phone = await opened.page.evaluate(() => {
    const rect = sel => {
      const el = document.querySelector(sel)
      if (!el) return null
      const r = el.getBoundingClientRect()
      return { w: Math.round(r.width * 10) / 10, h: Math.round(r.height * 10) / 10 }
    }
    return {
      overflowX: document.documentElement.scrollWidth > window.innerWidth,
      canvasAdd: rect(".workflow-canvas-add"),
      pubStart: rect('[data-publication-controls="pub-1"] button.button-inverted'),
      pubDisable: rect('[data-publication-controls="pub-1"] button.button-secondary'),
      schedulePause: rect('[data-action="pause-schedule"]'),
      scheduleRemove: rect('[data-action="remove-schedule"]'),
      codeRebuild: rect(".workflow-code-page footer button"),
      weekdayMon: rect('[data-action="weekday-mon"]'),
      advancedSummary: rect('[data-action="endpoint-advanced"]'),
      schemaSummary: rect('[data-action="schema-summary"]'),
      schemaChoice: rect('[data-action="schema-choice"]'),
      schemaDelete: rect('[aria-label="Delete Report schema"]'),
      responsibleYou: rect("[data-responsible-person]"),
      responsibleRoom: rect("[data-responsible-room]"),
    }
  })
  assert.equal(phone.overflowX, false, "phone Workflows controls must not overflow horizontally")
  for (const [name, box] of Object.entries(phone)) {
    if (name === "overflowX") continue
    assert.ok(box, `expected rendered Workflows control ${name}`)
    assert.ok(box.h >= 44, `phone Workflows ${name} height ${box.h} < 44`)
    if (["canvasAdd", "weekdayMon", "schemaDelete"].includes(name)) {
      assert.ok(box.w >= 44, `phone Workflows ${name} width ${box.w} < 44`)
    }
  }

  await opened.page.setViewportSize({ width: 1440, height: 900 })
  const desktop = await opened.page.evaluate(() => ({
    canvasAddH: Math.round(document.querySelector(".workflow-canvas-add").getBoundingClientRect().height),
    schedulePauseH: Math.round(document.querySelector('[data-action="pause-schedule"]').getBoundingClientRect().height),
    weekdayMonH: Math.round(document.querySelector('[data-action="weekday-mon"]').getBoundingClientRect().height),
    responsibleRoomH: Math.round(document.querySelector("[data-responsible-room]").getBoundingClientRect().height),
  }))
  assert.ok(desktop.canvasAddH <= 32, `desktop workflow-canvas-add should stay compact, got ${desktop.canvasAddH}`)
  assert.ok(desktop.schedulePauseH <= 32, `desktop schedule Pause should stay compact, got ${desktop.schedulePauseH}`)
  assert.ok(desktop.weekdayMonH <= 32, `desktop weekday chip should stay compact, got ${desktop.weekdayMonH}`)
  assert.ok(desktop.responsibleRoomH <= 32, `desktop responsible room row should stay compact, got ${desktop.responsibleRoomH}`)
})
