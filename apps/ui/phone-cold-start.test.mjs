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

test("cold phone page start with Talk while locked unset shows the home screen with nothing over it", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const assetsDir = join(import.meta.dirname, "dist", "assets")
  const stylesFile = readdirSync(assetsDir).find(name => name.startsWith("styles.") && name.endsWith(".css"))
  assert.ok(stylesFile, "built standalone stylesheet must exist in dist/assets")

  const bundle = await build({
    entryPoints: [join(import.meta.dirname, "src/phone-cold-start-harness.ts")],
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
