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

test("row 2700: phone Skills window controls meet 44px touch targets while desktop stays compact", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({
    stdin: {
      contents: `
        import { createElement } from "react"
        import { flushSync } from "react-dom"
        import { createRoot } from "react-dom/client"
        import { vaultStyles } from "./programs/vault-styles.js"
        import { skillsStyles } from "./programs/skills-styles.js"
        import { SkillList } from "./programs/skills-list.js"
        import { InstallForm, PackageForm } from "./programs/skills-forms.js"
        import { ReviewPanel } from "./programs/skills-review.js"
        import { ActionMenu } from "./programs/skills-menu.js"
        const noop = () => {}
        const scope = { kind: "chariox" }
        const pkg = { id: "pkg-1", name: "Core tools", scope, source_locator: null }
        const skill = {
          id: "sk-1", name: "review-helper", description: "Checks diffs for regressions", short_description: "Checks diffs",
          scope, default_state: "auto", state_override: null, package_id: "pkg-1", digest: "abcdef1234567890",
          provenance: { kind: "local", locator: null }, declared_version: null, compatibility_notes: [], files: [],
        }
        const catalog = {
          revision: 1,
          packages: [pkg],
          skills: [{ skill, effective_state: "auto", project_override: null }],
          native: [],
        }
        const review = {
          mutation: { scope, actions: [{ action: "create_package", package_id: "pkg-2", name: "Ops" }] },
          preview: {
            affected: [],
            review_receipt: { expires_at_ms: Date.now() + 60_000, sources: [] },
          },
        }
        export const styles = vaultStyles + "\\n" + skillsStyles
        export function mount(host) {
          flushSync(() => {
            createRoot(host).render(createElement("div", { className: "shell" },
              createElement("div", { className: "vault-design skills-design", "data-skills-window": "" },
                createElement("div", { className: "view-tabs" },
                  createElement("div", { className: "skills-tablist", role: "tablist" },
                    createElement("button", { type: "button", role: "tab", className: "view-tab", "aria-selected": "true" }, "Chariox"),
                    createElement("button", { type: "button", role: "tab", className: "view-tab", "aria-selected": "false" }, "Project"),
                  ),
                  createElement("span", { className: "skills-tools" },
                    createElement(ActionMenu, { label: "Add", className: "button-inverted button-compact skills-add", groups: [[{ label: "Install a skill", choose: noop }]] }, "+ Add"),
                  ),
                ),
                createElement("div", { className: "skills-page" },
                  createElement(SkillList, { catalog, scope, other: null, actions: { stage: noop, inspect: noop, update: noop, updatePackage: noop, disabled: false } }),
                  createElement(InstallForm, { catalog, scope, disabled: false, preset: { kind: "install", packageId: null }, stage: noop }),
                  createElement(PackageForm, { scope, disabled: false, stage: noop }),
                  createElement(ReviewPanel, { review, busy: false, confirm: noop, cancel: noop }),
                ),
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
    globalName: "skillsFixture",
    platform: "browser",
    define: { "process.env.NODE_ENV": '"production"', "import.meta.url": '"https://chariox.local/app.js"' },
  })

  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}</style><div class="terminal-os" id="host"></div>`)
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  await opened.page.evaluate(() => {
    const s = document.createElement("style")
    s.textContent = globalThis.skillsFixture.styles
    document.head.append(s)
    globalThis.skillsFixture.mount(document.getElementById("host"))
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
      tabBtn: rect(".skills-tablist .view-tab"),
      addBtn: rect(".skills-add"),
      pkgMenuBtn: rect('.skills-group-head [aria-label="Actions for Core tools"]'),
      rowMain: rect(".skills-row-main"),
      stateSelect: rect('select[aria-label="State of review-helper"]'),
      rowMenuBtn: rect('.skills-row [aria-label="Actions for review-helper"]'),
      sourceSelect: rect('select[aria-label="Source"]'),
      folderInput: rect('input[aria-label="Absolute folder on the machine"]'),
      installSubmit: rect('form[aria-label="Install a skill"] button[type="submit"]'),
      pkgNameInput: rect('input[aria-label="Package name"]'),
      pkgSubmit: rect('form[aria-label="Create a package"] button[type="submit"]'),
      reviewConfirm: rect('[data-skills-review] button.button-inverted'),
      reviewCancel: rect('[data-skills-review] button.button-secondary'),
    }
  })
  assert.equal(phone.overflowX, false, "phone Skills window must not overflow horizontally")
  for (const [name, box] of Object.entries(phone)) {
    if (name === "overflowX") continue
    assert.ok(box, `expected rendered Skills control ${name}`)
    assert.ok(box.h >= 44, `phone Skills ${name} height ${box.h} < 44`)
    if (["pkgMenuBtn", "rowMenuBtn", "addBtn"].includes(name)) {
      assert.ok(box.w >= 44, `phone Skills ${name} width ${box.w} < 44`)
    }
  }
  assert.ok(phone.pkgNameInput.w >= 140, `phone Package name input must not be crushed, got ${phone.pkgNameInput.w}`)

  // Desktop viewport (1440x900): compact desktop sizing preserved
  await opened.page.setViewportSize({ width: 1440, height: 900 })
  const desktop = await opened.page.evaluate(() => ({
    stateSelectH: Math.round(document.querySelector('select[aria-label="State of review-helper"]').getBoundingClientRect().height),
    rowMenuH: Math.round(document.querySelector('.skills-row [aria-label="Actions for review-helper"]').getBoundingClientRect().height),
    addBtnH: Math.round(document.querySelector(".skills-add").getBoundingClientRect().height),
  }))
  assert.ok(desktop.stateSelectH <= 36, `desktop Skills state select should stay compact, got ${desktop.stateSelectH}`)
  assert.ok(desktop.rowMenuH <= 32, `desktop Skills row menu button should stay compact, got ${desktop.rowMenuH}`)
  assert.ok(desktop.addBtnH <= 32, `desktop Skills Add button should stay compact, got ${desktop.addBtnH}`)
})
