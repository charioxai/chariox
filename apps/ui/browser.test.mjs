// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { chromium } from "playwright-core"
import { roundTenthPx } from "./measure-px.mjs"
import { phoneShellStyles } from "@chariox/ui-shell/terminal-os/phone-shell-styles"
import { terminalOsStyles } from "@chariox/ui-shell/terminal-os/styles"
import { filesStyles, phoneFilesStyles } from "@chariox/ui-shell/terminal-os/programs/files/files-styles"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))

test("the built terminal starts offline, with one account link and no hosted requests", async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  for (const [width, prefix] of [[1280, "/"], [360, "/"], [360, "/folder/ui/"]]) {
    const page = await browser.newPage({ viewport: { width, height: 760 } })
    const failures = []
    const origin = "http://127.0.0.1:4173"
    const entry = prefix === "/" ? "/terminal" : prefix
    await page.route("**/*", route => {
      const url = new URL(route.request().url())
      const file = url.pathname === entry ? "index.html" : url.pathname.slice(prefix.length)
      const path = join(import.meta.dirname, "dist", file)
      if (url.origin !== origin || !url.pathname.startsWith(prefix) || !existsSync(path)) {
        failures.push(url.origin === origin ? url.pathname : url.origin)
        return route.abort()
      }
      return route.fulfill({ path })
    })
    page.on("pageerror", error => failures.push(error.message))
    await page.goto(origin + entry)
    assert.equal(await page.locator('meta[name="viewport"]').getAttribute("content"),
      "width=device-width, initial-scale=1, maximum-scale=1, user-scalable=no, interactive-widget=resizes-visual")
    await page.locator('[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 8000 }).catch(() => {
      assert.fail("Terminal did not start: " + JSON.stringify(failures))
    })
    const account = page.getByRole("link", { name: "Connect an account", exact: true })
    await account.waitFor({ timeout: 5000 }).catch(async () => assert.fail(JSON.stringify({ width, failures, text: await page.locator("body").innerText() })))
    const text = await page.locator("body").innerText()
    assert.doesNotMatch(text, /Join Chariox Cloud|Cloud machines|Signed-in terminals|Rent a machine|Billing/)
    assert.equal(await account.count(), 1, text)
    assert.equal(await account.isVisible(), true)
    assert.equal(await page.locator("[data-dock-item=store]").count(), 0)
    const add = page.getByRole("button", { name: "Add this machine", exact: true })
    await add.click({ timeout: 3000 })
    const form = page.locator("form.settings-add-kernel")
    const submit = form.locator("button[type=submit]")
    await form.locator("#pairing-link").fill("invalid", { timeout: 3000 })
    assert.equal(await submit.isDisabled(), true)
    const pairing = { relay_url: "wss://relay.example", relay_token: "operator-client-token-required", target_daemon_id: "machine", terminal_id: "terminal" }
    await form.locator("#pairing-link").fill("chariox-terminal-pair-v1." + Buffer.from(JSON.stringify(pairing)).toString("base64url"))
    assert.equal(await submit.isDisabled(), true)
    await form.locator("#relay-client-token").fill("fixture")
    assert.equal(await submit.isEnabled(), true)
    await page.keyboard.press("Escape")
    // On a phone the closed sheet first moves out (row 1394).
    await form.waitFor({ state: "detached", timeout: 2000 })
    assert.deepEqual(failures, [])
    await page.close()
  }
})

test("the standalone directory contains the hosts, styles, fonts and lazy renderers its scripts request", async () => {
  const { readdir, readFile } = await import("node:fs/promises")
  const dir = join(import.meta.dirname, "dist/assets")
  const files = await readdir(dir)
  const scripts = await Promise.all(files.filter(name => /^(part|main)\..+\.js$/.test(name)).map(name => readFile(join(dir, name), "utf8")))
  const bundle = scripts.join("\n")
  for (const kind of ["mermaid", "highlighter", "math", "emulator"]) {
    const file = files.find(name => name.startsWith(kind + ".") && name.endsWith(".js"))
    assert.ok(file && bundle.includes("./" + file), kind)
  }
  assert.ok(bundle.includes("./visual-host/host.html"))
  assert.ok(bundle.includes("./assets/app-view-host/"))
  for (const file of ["visual-host/host.html", "app-view-host/host.html", "app-view-host/trusted-host.html"]) {
    assert.ok(existsSync(join(dir, file)), file)
  }
  const styles = files.find(name => name.startsWith("katex.") && name.endsWith(".css"))
  assert.ok(styles && bundle.includes("./assets/" + styles))
  const css = await readFile(join(dir, styles), "utf8")
  const fonts = [...css.matchAll(/url\(\.\/([^)]+\.woff2)\)/g)]
  assert.ok(fonts.length)
  for (const name of ["LICENSE", "THIRD_PARTY_LICENSES.md"])
    assert.deepEqual(await readFile(join(import.meta.dirname, "dist", name)), await readFile(join(import.meta.dirname, "../..", name)))
  for (const [, file] of fonts) assert.ok(existsSync(join(dir, file)), file)
  assert.ok(bundle.includes("url(./assets/fonts/instrument-sans-latin."))
  assert.ok(!bundle.includes("url(/assets/"))
})

// Asked for one after the other, the phone's parts came after the first picture, which then changed its shape.
test("the page names its first files, the phone's own only for a phone", { timeout: 60_000 }, async t => {
  const { readFile } = await import("node:fs/promises")
  const dist = join(import.meta.dirname, "dist"), page = await readFile(join(dist, "index.html"), "utf8")
  const script = page.match(/<script data-chariox-document-script="first-files">(.*?)<\/script>/)[1]
  const named = JSON.parse(script.match(/of (\[\[.*?\]\])\)/)[1]).map(([file, media]) => ({ file: file.replace("./", ""), media: media || undefined }))
  for (const { file } of named) assert.ok(existsSync(join(dist, file)), file)
  const holding = async text => { for (const { file, media } of named) if ((await readFile(join(dist, file), "utf8")).includes(text)) return media ?? "every page" }
  assert.equal(await holding("phone-shell"), "(max-width: 700px)")
  assert.ok(named.some(({ media }) => media === undefined))
  assert.equal(new Set(named.map(({ file }) => file)).size, named.length)
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  // Named earlier, the files would hold back the plain background: while the style sheet is on its way no picture is drawn, and no file is named.
  for (const width of [1280, 360]) {
    const view = await browser.newPage({ viewport: { width, height: 760 } }), names = () => view.locator('link[rel="modulepreload"]').count()
    let sendStyles, stylesAsked
    const held = new Promise(resolve => { sendStyles = resolve }), asked = new Promise(resolve => { stylesAsked = resolve })
    await view.route("**/*", async route => {
      const file = new URL(route.request().url()).pathname.slice(1)
      if (file === "terminal") return route.fulfill({ contentType: "text/html", body: page })
      if (file.endsWith(".css")) { stylesAsked(); await held; return route.fulfill({ path: join(dist, file) }) }
      return route.abort()
    })
    const opened = view.goto("http://127.0.0.1:4173/terminal", { waitUntil: "commit" })
    await asked; await opened; await new Promise(resolve => setTimeout(resolve, 300))
    assert.equal(await names(), 0, `${width} px, before the first picture`)
    sendStyles()
    await view.waitForFunction(() => document.querySelector('link[rel="modulepreload"]'))
    assert.equal(await names(), named.filter(({ media }) => width === 360 || media === undefined).length, `${width} px`)
    await view.close()
  }
  // Only what the start itself asks for: a page without the names loads each of these files before it is ready.
  for (const width of [1280, 360]) {
    const origin = "http://127.0.0.1:4173", asked = new Set(), view = await browser.newPage({ viewport: { width, height: 760 } })
    await view.route("**/*", route => {
      const file = new URL(route.request().url()).pathname.slice(1)
      if (file === "terminal") return route.fulfill({ contentType: "text/html", body: page.replace(script, "") })
      asked.add(file)
      return existsSync(join(dist, file)) ? route.fulfill({ path: join(dist, file) }) : route.abort()
    })
    await view.goto(origin + "/terminal")
    await view.locator('[data-terminal-boot="ready"]').waitFor({ state: "attached", timeout: 15_000 })
    assert.deepEqual(named.filter(({ file, media }) => (width === 360 || media === undefined) && !asked.has(file)).map(({ file }) => file), [], `${width} px`)
    await view.close()
  }
})

test("in a narrow Room list a press on an icon opens its view, not the button beside it", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
  const pressed = async (collapsed, x) => {
    await page.setContent(`<!doctype html><html data-theme="light"><style>${terminalOsStyles}</style><div class="terminal-os"><div class="room-shell${collapsed ? " inner-panel-collapsed" : ""}" style="display:grid;width:900px;height:600px;grid-template-columns:${collapsed ? 42 : 240}px 1fr">
      <aside class="inner-panel"><nav class="inner-panel-tabs"><div class="nav-row-action"><button class="nav-row nav-row-primary" data-pressed="view"><svg class="icon"></svg><span>Agents</span><small class="nav-row-count">1</small></button><button class="nav-row-trailing-action" data-pressed="create"><svg class="icon"></svg></button></div></nav></aside></div></div>`)
    const row = await page.locator(".nav-row-action").boundingBox()
    const at = [row.x + row.width * x, row.y + row.height / 2]
    await page.mouse.move(...at)
    await page.waitForTimeout(200)
    return page.evaluate(([left, top]) => document.elementFromPoint(left, top).closest("button").dataset.pressed, at)
  }
  for (const x of [0.3, 0.5, 0.7]) assert.equal(await pressed(true, x), "view", `narrow list, ${x} of its width`)
  assert.equal(await pressed(false, 0.3), "view")
  assert.equal(await pressed(false, 0.92), "create", "a wide list keeps the button at the row's end")
})

test("the words in an empty folder stand in the middle of every view", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const words = `<p class="files-empty">No files yet.</p>`
  for (const [width, name, view] of [
    [1440, "columns", `<div class="files-columns"><div class="files-column">${words}</div></div>`],
    [1440, "icons", `<div class="files-icons">${words}</div>`],
    [390, "phone list", `<div data-files-finder-mode="list"><div class="phone-files-list">${words}</div></div>`],
    [390, "phone icons", `<div data-files-finder-mode="icons"><div class="phone-files-list">${words}</div></div>`],
  ]) {
    const page = await browser.newPage({ viewport: { width, height: 800 } })
    await page.setContent(`<!doctype html><html data-theme="light"><style>${terminalOsStyles}${filesStyles}${phoneFilesStyles}</style><body style="margin:0"><div class="terminal-os" style="width:${width}px">${view}</div></body></html>`)
    const seen = await page.evaluate(() => {
      const words = document.querySelector(".files-empty"), folder = words.parentElement.getBoundingClientRect(), range = document.createRange()
      range.selectNodeContents(words)
      const text = range.getBoundingClientRect()
      return { aside: Math.round((text.left + text.right - folder.left - folder.right) / 2), above: parseFloat(getComputedStyle(words).marginTop) }
    })
    assert.ok(Math.abs(seen.aside) <= 1, `${name}: ${seen.aside} px beside the middle`)
    assert.equal(seen.above, 48, name)
    await page.close()
  }
})

// The list a menu row opens stands beside the menu, where it was placed on the screen, whole and on top.
test("a menu's second list is placed on the screen, not inside the menu", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
  for (const menu of ["provider-menu agent-options-menu agent-row-options-menu", "provider-menu agent-options-menu prompt-options-menu", "provider-menu prompt-plus-menu", "session-flyout-panel room-window-settings-menu"]) {
    await page.setContent(`<!doctype html><html data-theme="light"><style>${terminalOsStyles}</style><div class="terminal-os" data-look="" style="--glass-frost: blur(20px)"><div class="shell variant-a">
      <div class="${menu}" role="menu" data-has-list style="position: fixed; left: 1172px; top: 112px; right: auto; bottom: auto; width: 260px; height: 255px"><button class="agent-option-row">Provider</button>
        <div class="provider-menu agent-option-submenu" role="menu" style="left: 990px; top: 117px; width: 172px"><div class="agent-option-choices"><button id="choice" class="agent-option-choice">Local</button></div></div></div></div></div></html>`)
    await page.waitForTimeout(400)
    const seen = await page.locator(".agent-option-submenu").evaluate(list => {
      const box = list.getBoundingClientRect(), choice = document.getElementById("choice").getBoundingClientRect(), parent = list.parentElement
      return { left: Math.round(box.left), top: Math.round(box.top), onTop: document.elementFromPoint(choice.left + 10, choice.top + 5)?.closest("#choice") !== null,
        blurred: [getComputedStyle(parent), getComputedStyle(parent, "::before")].filter(style => style.backdropFilter.includes("blur")).length,
        topLine: getComputedStyle(parent, "::before").boxShadow.includes("inset") }
    })
    assert.deepEqual(seen, { left: 990, top: 117, onTop: true, blurred: 1, topLine: true }, menu)
  }
})

// Row 1669: on the phone an approval stands above notices, but a sheet that opens after it (the SIM card's PIN) has to stay reachable.
test("a phone sheet opened after an approval lies above it and takes the taps", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const { build } = await import("esbuild")
  const built = await build({
    stdin: {
      contents: `
        import React, { useState } from "react"
        import { createRoot } from "react-dom/client"
        import { Overlay } from "@chariox/ui-shell/terminal-os/overlay"
        const h = React.createElement
        function Harness() {
          const [later, setLater] = useState(false), [pressed, setPressed] = useState("")
          window.openLater = () => setLater(true)
          return h(React.Fragment, null,
            h("output", { id: "pressed" }, pressed),
            h(Overlay, { label: "Approval", className: "app-popup passkey-popup short-sheet", layer: "app-popup-layer passkey-popup-layer", onClose() {} },
              h("button", { id: "allow", type: "button", onClick: () => setPressed("allow") }, "Allow")),
            later ? h(Overlay, { label: "SIM unlock", className: "short-sheet", onClose: () => setLater(false) },
              h("button", { id: "unlock", type: "button", onClick: () => { setPressed("unlock"); setLater(false) } }, "Unlock")) : null)
        }
        createRoot(document.getElementById("app")).render(h(Harness))
      `,
      resolveDir: join(import.meta.dirname, "../../packages/ui-shell"),
      loader: "js",
    },
    bundle: true, write: false, format: "esm",
  })
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true })
  await page.route("**/*", route => {
    const { pathname } = new URL(route.request().url())
    if (pathname === "/sheet.js") return route.fulfill({ contentType: "application/javascript", body: built.outputFiles[0].text })
    return pathname === "/check" ? route.fulfill({ contentType: "text/html", body: `<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width"><style>${terminalOsStyles}</style></head>
      <body style="margin:0"><div class="terminal-os" data-look="opal-light"><div class="shell variant-a" tabindex="-1" style="width:100vw;height:100vh"><div id="app"></div></div></div><script type="module" src="/sheet.js"></script></body></html>` }) : route.abort()
  })
  await page.goto("http://127.0.0.1:4175/check")
  const layerOf = id => page.locator(id).evaluate(node => Number(getComputedStyle(node.closest(".shell-overlay")).zIndex))
  const onTop = id => page.waitForFunction(id => {
    const button = document.querySelector(id), at = button?.getBoundingClientRect()
    return at && button.contains(document.elementFromPoint(at.x + at.width / 2, at.y + at.height / 2))
  }, id, { timeout: 5000 })
  await onTop("#allow")
  const banner = await page.evaluate(() => { const node = document.createElement("i"); node.style.cssText = "position:fixed;z-index:calc(var(--z-toast) * 8)"; document.querySelector(".shell").append(node); const z = Number(getComputedStyle(node).zIndex); node.remove(); return z })
  assert.ok(await layerOf("#allow") > banner, "the approval alone stands above a notice")
  await page.evaluate(() => window.openLater())
  await onTop("#unlock")
  // The covered approval is inert, so taps would pass through it even if it were drawn over the sheet: the order itself has to be right.
  const sheet = await layerOf("#unlock"), approval = await layerOf("#allow")
  assert.ok(sheet > approval, `the later sheet (${sheet}) is drawn above the approval (${approval})`)
  await page.locator("#unlock").tap()
  assert.equal(await page.locator("#pressed").textContent(), "unlock")
  await onTop("#allow")
  assert.ok(await layerOf("#allow") > banner, "once the other sheet is gone the approval is above notices again")
})

// A Room's second view (its Workflows) has no header of its own on the phone: it must not keep an empty row for it.
test("a Room's Workflows take the whole height on the phone", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  for (const [width, header] of [[390, 0], [1440, 1]]) {
    const page = await browser.newPage({ viewport: { width, height: 700 } })
    await page.setContent(`<!doctype html><html data-theme="light"><style>${terminalOsStyles}${phoneShellStyles}</style><body style="margin:0"><div class="terminal-os"><div class="shell variant-a"><div class="room-views-layout has-secondary" data-phone-service-layout="workbench" style="height: 600px; width: ${width}px">
      <div class="room-secondary-views"><div class="room-secondary-tiles"><div class="room-secondary-column"><section class="workspace-surface room-view-surface secondary-view view-focused">
        <header class="workspace-related-header room-view-header">Workflows</header><section id="workflows" class="workspace-surface workspace-workflow"><p>Create Workflow</p></section>
      </section></div></div></div></div></div></div></body></html>`)
    const seen = await page.evaluate(() => ({ height: Math.round(document.getElementById("workflows").getBoundingClientRect().height), header: Math.round(document.querySelector(".room-view-header").getBoundingClientRect().height) }))
    assert.equal(seen.header > 0, header > 0, `${width}: the header of the view`)
    assert.ok(Math.abs(seen.height + seen.header - 600) <= 2, `${width}: ${seen.height} of 600 px`)
    await page.close()
  }
})

// The line under a Room has its pane overview only while agents are shown. It must not grow and push the Room up when they come.
test("the line under a Room is as high without its pane overview as with it", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const field = `<div class="room-footer-context"><span class="room-footer-field"><span class="room-footer-value">work</span></span></div>`
  const panes = `<div class="room-footer-panes"><button class="pane-action room-footer-step"></button><div class="room-minimap"></div><button class="pane-action room-footer-step"></button></div>`
  for (const width of [390, 1440]) {
    const page = await browser.newPage({ viewport: { width, height: 700 } })
    await page.setContent(`<!doctype html><html data-theme="light"><style>${terminalOsStyles}${phoneShellStyles}</style><body style="margin:0"><div class="terminal-os"><div class="shell variant-a">
      <main><section><footer class="app-kernel-footer room-window-footer">${field}${panes}</footer></section><section><footer class="app-kernel-footer room-window-footer">${field}</footer></section></main></div></div></body></html>`)
    // Each line stands in a box of its own, so none is stretched to the height of the other or of the shell's own rows.
    const [shown, hidden] = await page.locator("footer").evaluateAll(lines => lines.map(line => line.getBoundingClientRect().height))
    assert.equal(roundTenthPx(hidden), roundTenthPx(shown), `${width} px wide`)
    await page.close()
  }
})

test("in the narrow Room bar nothing lies over an icon: a press on it opens its view, also the second time", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  for (const [narrow, width] of [[true, 390], [true, 1440], [false, 1440]]) {
    const page = await browser.newPage({ viewport: { width, height: 844 } })
    const row = (view, action, closable = "") => `<div class="nav-row-action ${closable}"><button type="button" class="nav-row nav-row-primary" data-view="${view}"><svg class="icon" viewBox="0 0 16 16"></svg><span>${view}</span></button><button type="button" class="nav-row-trailing-action" data-extra="${view}" aria-label="${action} ${view}"><svg class="icon" viewBox="0 0 16 16"></svg></button></div>`
    await page.setContent(`<!doctype html><html data-theme="light"><style>${terminalOsStyles}</style><div class="terminal-os" data-look="opal-light"><div class="shell variant-a" style="display:block">
      <section class="room-shell${narrow ? " inner-panel-collapsed" : ""}" style="display:grid;height:600px;grid-template-columns:${narrow ? 42 : 200}px 1fr"><div class="inner-panel room-panel"><nav class="inner-panel-tabs">${row("agents", "Create")}${row("workflows", "Create")}${row("terminal", "Close", "room-view-closable")}</nav></div><div></div></section></div></div></html>`)
    for (const view of ["agents", "workflows", "terminal"]) {
      const icon = page.locator(`[data-view="${view}"] .icon`), extra = page.locator(`[data-extra="${view}"]`)
      const box = await icon.boundingBox()
      await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2)
      await page.mouse.down()
      await page.mouse.up()
      // A busy renderer may not start painting the hover until after a wall-clock delay.
      // Check the final opacity once the button's own transition finishes.
      await extra.evaluate(async node => {
        await Promise.all(node.getAnimations().filter(animation => animation instanceof CSSTransition && animation.transitionProperty === "opacity").map(animation => animation.finished))
      })
      const under = await page.evaluate(([x, y]) => document.elementFromPoint(x, y)?.closest("button")?.dataset.view ?? null, [box.x + box.width / 2, box.y + box.height / 2])
      assert.equal(under, view, `${view} at ${width} px, ${narrow ? "narrow" : "wide"}`)
      assert.equal(await extra.evaluate(node => getComputedStyle(node).visibility === "visible" && getComputedStyle(node).opacity === "1"), !narrow, `the button beside ${view}`)
    }
    await page.close()
  }
})

// Row 1645: Terminal reads the really computed pixel font size at phone and desktop widths, with larger user text sizes, and when text size changes live.
test("the terminal screen uses the really computed pixel text size without overlapping lines", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const { readdir } = await import("node:fs/promises")
  const assetsDir = join(import.meta.dirname, "dist/assets")
  const emulatorFile = (await readdir(assetsDir)).find(name => name.startsWith("emulator.") && name.endsWith(".js"))
  assert.ok(emulatorFile, "built emulator chunk must exist")
  const { phoneTypeStyles } = await import("@chariox/ui-shell/terminal-os/phone-type-styles")
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const origin = "http://127.0.0.1:4174"
  const cases = [
    { name: "phone-default", width: 390, height: 844, initialText: null, expectedInitial: 16, updatedText: "22px", expectedUpdated: 22 },
    { name: "desktop-default", width: 1440, height: 900, initialText: null, expectedInitial: 14, updatedText: "20px", expectedUpdated: 20 },
  ]
  for (const spec of cases) {
    const page = await browser.newPage({ viewport: { width: spec.width, height: spec.height } })
    await page.route("**/*", route => {
      const url = new URL(route.request().url())
      if (url.pathname === "/check") {
        const userStyle = spec.initialText ? `--ui-text:${spec.initialText};--ui-text-user:${spec.initialText};` : ""
        return route.fulfill({
          contentType: "text/html",
          body: `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}\n${phoneTypeStyles}</style></head>
            <body style="margin:0;overflow:hidden"><div class="terminal-os" data-look="opal-light" style="${userStyle}width:100vw;height:100vh">
              <div class="shell variant-a" style="display:block;width:100vw;height:100vh;padding:0;margin:0">
                <div class="room-terminal-screens" style="width:100vw;height:100vh">
                  <div class="agent-terminal terminal-screen" data-room-terminal-screen="t1">
                    <div id="host" class="room-terminal-surface"></div>
                  </div>
                </div>
              </div>
            </div></body></html>`,
        })
      }
      const path = join(assetsDir, url.pathname.replace(/^\/assets\//, ""))
      if (url.pathname.startsWith("/assets/") && existsSync(path)) return route.fulfill({ path })
      return route.abort()
    })
    await page.goto(`${origin}/check`)
    const measure = async () => page.evaluate(async () => {
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))
      const host = document.getElementById("host")
      const screen = document.querySelector(".xterm-screen")
      const rows = [...document.querySelectorAll(".xterm-rows > div")].slice(0, 6)
      const boxes = rows.map(el => {
        const r = el.getBoundingClientRect()
        const cs = getComputedStyle(el)
        return { top: r.top, bottom: r.bottom, height: r.height, fontSize: parseFloat(cs.fontSize) }
      })
      let minGap = Infinity
      for (let i = 0; i + 1 < boxes.length; i++) minGap = Math.min(minGap, boxes[i + 1].top - boxes[i].bottom)
      return {
        rowFontSize: boxes[0]?.fontSize ?? 0,
        rowHeight: boxes[0]?.height ?? 0,
        minGap,
        fitsWindow: screen ? screen.getBoundingClientRect().width <= host.getBoundingClientRect().width + 2 : false,
        cols: window.__emu.fit()?.cols ?? 0,
      }
    })

    await page.evaluate(async emuUrl => {
      const { createRoomTerminalEmulator } = await import(emuUrl)
      const host = document.getElementById("host")
      const emu = createRoomTerminalEmulator(host, { onInput() {}, onResize() {} })
      window.__emu = emu
      new ResizeObserver(() => { emu.fit() }).observe(host)
      emu.screen.ready()
      emu.fit()
      await emu.screen.write("user@host:/home/user$ echo CHARIOX_TERM_OK_1645\r\nCHARIOX_TERM_OK_1645\r\nline_three_with_underscores\r\nline_four_gjpqy_descenders\r\n")
    }, `${origin}/assets/${emulatorFile}`)

    const before = await measure()
    assert.equal(Math.round(before.rowFontSize), spec.expectedInitial, `${spec.name} initial fontSize`)
    assert.ok(before.rowHeight >= spec.expectedInitial, `${spec.name} rowHeight (${before.rowHeight}) must be >= fontSize (${spec.expectedInitial})`)
    assert.ok(before.minGap >= -0.5, `${spec.name} consecutive rows must not overlap (minGap=${before.minGap})`)
    assert.equal(before.fitsWindow, true, `${spec.name} columns must fit the window`)

    if (spec.name === "phone-default") {
      // Turn the phone from 390x844 to 844x390 landscape (crossing the 700 px breakpoint) and back to 390x844.
      await page.setViewportSize({ width: 844, height: 390 })
      const landscape = await measure()
      assert.equal(Math.round(landscape.rowFontSize), 14, "landscape 844x390 fontSize")
      assert.ok(landscape.rowHeight >= 14, `landscape rowHeight (${landscape.rowHeight}) must be >= 14`)
      assert.ok(landscape.minGap >= -0.5, `landscape rows must not overlap (${landscape.minGap})`)
      assert.equal(landscape.fitsWindow, true, "landscape columns must fit the window")
      assert.ok(landscape.cols > before.cols, `landscape must widen columns (${before.cols} -> ${landscape.cols})`)

      await page.setViewportSize({ width: 390, height: 844 })
      const portraitAgain = await measure()
      assert.equal(Math.round(portraitAgain.rowFontSize), 16, "portrait 390x844 fontSize after rotation back")
      assert.ok(portraitAgain.rowHeight >= 16, `portrait rowHeight (${portraitAgain.rowHeight}) must be >= 16 after rotation back`)
      assert.ok(portraitAgain.minGap >= -0.5, `portrait rows must not overlap after rotation back (${portraitAgain.minGap})`)
      assert.equal(portraitAgain.fitsWindow, true, "portrait columns must fit the window after rotation back")
      assert.equal(portraitAgain.cols, before.cols, "portrait columns restore cleanly after rotation back")
    }

    await page.evaluate(nextSize => {
      const root = document.querySelector(".terminal-os")
      root.style.setProperty("--ui-text", nextSize)
      root.style.setProperty("--ui-text-user", nextSize)
      window.__emu.applyTheme()
    }, spec.updatedText)

    const after = await measure()
    assert.equal(Math.round(after.rowFontSize), spec.expectedUpdated, `${spec.name} updated fontSize`)
    assert.ok(after.rowHeight >= spec.expectedUpdated, `${spec.name} updated rowHeight (${after.rowHeight}) must be >= fontSize (${spec.expectedUpdated})`)
    assert.ok(after.minGap >= -0.5, `${spec.name} updated rows must not overlap (minGap=${after.minGap})`)
    assert.equal(after.fitsWindow, true, `${spec.name} updated columns must fit the window`)
    assert.ok(after.cols < before.cols, `${spec.name} larger font must refit to fewer columns (${before.cols} -> ${after.cols})`)
    await page.close()
  }
})

// Row 1653: Settings > Appearance rows keep readable labels and unclipped colour/font values in a narrow desktop window at both 14 px and 20 px text sizes.
test("Settings Appearance rows stay unclipped in a narrow window at normal and large text sizes", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const { appearanceStyles } = await import("@chariox/ui-shell/terminal-os/appearance/appearance-styles")
  const { customizeStyles } = await import("@chariox/ui-shell/terminal-os/appearance/customize-styles")
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
  const rowsMarkup = `
    <div class="settings-kernel-inventory">
      <div class="settings-kernel settings-kernel-management-row appearance-row" data-token="ui-font">
        <span class="kernel-choice-name"><span>Font</span><small>ui-font</small></span>
        <span class="appearance-value"><button type="button" class="workflow-settings-button" data-token-value><span class="customize-font"><span>Instrument Sans</span></span></button></span>
        <span class="appearance-trail"></span>
      </div>
      <div class="settings-kernel settings-kernel-management-row appearance-row" data-token="mono-font">
        <span class="kernel-choice-name"><span>Code font</span><small>mono-font</small></span>
        <span class="appearance-value"><button type="button" class="workflow-settings-button" data-token-value><span class="customize-font"><span>SFMono-Regular</span></span></button></span>
        <span class="appearance-trail"></span>
      </div>
      <div class="settings-kernel settings-kernel-management-row appearance-row" data-token="ui-text">
        <span class="kernel-choice-name"><span>Text size</span><small>ui-text</small></span>
        <span class="appearance-value"><button type="button" class="workflow-settings-button" data-token-value><span>20px</span></button></span>
        <span class="appearance-trail"><button type="button" class="workflow-settings-button" data-action="reset-token">Reset</button></span>
      </div>
      <div class="settings-kernel settings-kernel-management-row appearance-row" data-token="accent">
        <span class="kernel-choice-name"><span>Accent</span><small>accent</small></span>
        <span class="appearance-value"><button type="button" class="workflow-settings-button" data-token-value><span class="customize-swatch" style="background:#75513c"></span><span>#75513c</span></button></span>
        <span class="appearance-trail"></span>
      </div>
      <div class="settings-kernel settings-kernel-management-row appearance-row" data-token="paper">
        <span class="kernel-choice-name"><span>Page background</span><small>paper</small></span>
        <span class="appearance-value"><button type="button" class="workflow-settings-button" data-token-value><span class="customize-swatch" style="background:#f8f7ef"></span><span>#f8f7ef</span></button></span>
        <span class="appearance-trail"></span>
      </div>
    </div>`
  for (const spec of [
    { name: "narrow-20px", width: 300, textSize: "20px", expectSingleRow: false },
    { name: "narrow-14px", width: 300, textSize: "14px", expectSingleRow: false },
    { name: "wide-14px", width: 680, textSize: "14px", expectSingleRow: true },
  ]) {
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}\n${appearanceStyles}\n${customizeStyles}</style></head>
      <body style="margin:0"><div class="terminal-os" data-look="opal-light" style="--ui-text:${spec.textSize};--ui-text-user:${spec.textSize};font-size:${spec.textSize}">
        <div class="shell variant-a" style="display:block;width:${spec.width}px;overflow:hidden">
          <div class="settings-window workflow-settings appearance-page customize-page" style="width:${spec.width}px;box-sizing:border-box">${rowsMarkup}</div>
        </div>
      </div></body></html>`)
    const report = await page.evaluate(() => {
      const box = document.querySelector(".appearance-page").getBoundingClientRect()
      return [...document.querySelectorAll(".appearance-row")].map(row => {
        const label = row.querySelector(".kernel-choice-name > span")
        const valueBtn = row.querySelector(".appearance-value > button")
        const labelRect = label.getBoundingClientRect()
        const valueRect = valueBtn.getBoundingClientRect()
        return {
          token: row.getAttribute("data-token"),
          labelClipped: label.scrollWidth > label.clientWidth + 1,
          labelWidth: Math.round(labelRect.width),
          valueRightOverflow: Math.round(valueRect.right - box.right),
          valueClipped: valueBtn.scrollWidth > valueBtn.clientWidth + 1,
          sameLine: Math.abs(labelRect.top - valueRect.top) < 12,
        }
      })
    })
    for (const row of report) {
      assert.equal(row.labelClipped, false, `${spec.name} ${row.token} label clipped (${JSON.stringify(row)})`)
      assert.ok(row.valueRightOverflow <= 1, `${spec.name} ${row.token} value overflows right edge (${JSON.stringify(row)})`)
      assert.equal(row.valueClipped, false, `${spec.name} ${row.token} value text clipped (${JSON.stringify(row)})`)
      assert.equal(row.sameLine, spec.expectSingleRow, `${spec.name} ${row.token} row alignment (${JSON.stringify(row)})`)
    }
  }
  await page.close()
})

// Row 1694: pressing outside an approval card over an open sheet (Rooms / New Room) on desktop closes only the card and keeps keyboard focus inside the sheet underneath.
test("pressing outside a stacked overlay on desktop keeps focus in the sheet underneath", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const esbuild = await import("esbuild")
  const built = await esbuild.build({
    stdin: {
      contents: `
        import React, { useState } from "react"
        import { createRoot } from "react-dom/client"
        import { Overlay } from "@chariox/ui-shell/terminal-os/overlay"
        function Harness() {
          const [rooms, setRooms] = useState(true)
          const [card, setCard] = useState(false)
          return React.createElement(React.Fragment, null,
            React.createElement("button", { id: "behind", type: "button" }, "Behind window"),
            rooms ? React.createElement(Overlay, { label: "Rooms", className: "rooms-sheet", onClose: () => setRooms(false) },
              React.createElement("button", { id: "room-item", type: "button", onClick: () => setCard(true) }, "Open moving_house")
            ) : null,
            card ? React.createElement(Overlay, { label: "Access request", className: "app-popup passkey-popup", layer: "passkey-popup-layer", onClose: () => setCard(false) },
              React.createElement("button", { id: "approve", type: "button" }, "Allow")
            ) : null,
          )
        }
        createRoot(document.getElementById("app")).render(React.createElement(Harness))
      `,
      resolveDir: join(import.meta.dirname, "../../packages/ui-shell"),
      loader: "js",
    },
    bundle: true,
    write: false,
    format: "esm",
  })
  const js = built.outputFiles[0].text
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
  const origin = "http://127.0.0.1:4175"
  await page.route("**/*", route => {
    const url = new URL(route.request().url())
    if (url.pathname === "/check") {
      return route.fulfill({
        contentType: "text/html",
        body: `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}</style></head>
          <body style="margin:0"><div class="terminal-os" data-look="opal-light">
            <div class="shell variant-a" tabindex="-1" style="width:100vw;height:100vh"><div id="app"></div></div>
          </div><script type="module" src="/harness.js"></script></body></html>`,
      })
    }
    if (url.pathname === "/harness.js") return route.fulfill({ contentType: "application/javascript", body: js })
    return route.abort()
  })
  await page.goto(`${origin}/check`)
  await page.locator("#room-item").waitFor({ timeout: 5000 })
  await page.locator("#room-item").click()
  await page.locator("#approve").waitFor({ timeout: 5000 })
  // Click outside the top approval card over the backdrop at top-left (same as cards2.mjs).
  await page.mouse.click(8, 8)
  await page.locator("#approve").waitFor({ state: "detached", timeout: 5000 })
  const afterCard = await page.evaluate(() => ({
    activeId: document.activeElement?.id ?? "",
    activeClass: document.activeElement?.className ?? "",
    focusIn: document.activeElement?.closest("[role=dialog]")?.getAttribute("aria-label") ?? null,
    openDialogs: [...document.querySelectorAll(".shell-overlay > [role=dialog]")].map(n => n.getAttribute("aria-label")),
  }))
  assert.deepEqual(afterCard.openDialogs, ["Rooms"], "only the top approval card closes")
  assert.equal(afterCard.focusIn, "Rooms", `focus must stay in Rooms instead of ${afterCard.activeClass || afterCard.activeId}`)
  assert.equal(afterCard.activeId, "room-item")
  // Pressing outside the single remaining sheet lets the focus leave it.
  const behindBox = await page.locator("#behind").boundingBox()
  assert.ok(behindBox)
  await page.mouse.click(behindBox.x + 8, behindBox.y + 8)
  await page.locator("#room-item").waitFor({ state: "detached", timeout: 5000 })
  const afterSingle = await page.evaluate(() => ({
    openDialogs: [...document.querySelectorAll(".shell-overlay > [role=dialog]")].map(n => n.getAttribute("aria-label")),
    onDesk: document.activeElement?.classList.contains("shell") ?? false,
  }))
  assert.deepEqual(afterSingle.openDialogs, [])
  // The sheet is gone before the browser places the focus, so the press puts it on the desk itself, as before.
  assert.ok(afterSingle.onDesk, "a press outside the only sheet still moves the keyboard to the desk")
  await page.close()
})

// Row 1711: Customize title line truncates with an ellipsis instead of hard-clipping, while keeping Pick from screen and Reset in place.
test("Settings Customize title truncates with ellipsis and keeps action buttons inside narrow and phone widths", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const { appearanceStyles } = await import("@chariox/ui-shell/terminal-os/appearance/appearance-styles")
  const { customizeStyles } = await import("@chariox/ui-shell/terminal-os/appearance/customize-styles")
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  for (const spec of [
    { name: "phone-390-20px", viewport: { width: 390, height: 844 }, width: 390, textSize: "20px" },
    { name: "narrow-desktop-320-20px", viewport: { width: 1440, height: 900 }, width: 320, textSize: "20px" },
  ]) {
    const page = await browser.newPage({ viewport: spec.viewport })
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}\n${appearanceStyles}\n${customizeStyles}</style></head>
      <body style="margin:0"><div class="terminal-os" data-look="opal-light" style="--ui-text:${spec.textSize};--ui-text-user:${spec.textSize};font-size:${spec.textSize}">
        <div class="shell variant-a" style="display:block;width:${spec.width}px;overflow:hidden">
          <div class="settings-window workflow-settings settings-shell appearance-page customize-page" data-customize-page style="width:${spec.width}px;box-sizing:border-box">
            <div class="settings-kernel settings-kernel-management-row appearance-row customize-title" data-customize-title>
              <h3 class="settings-window-section kernel-choice-name">Everything</h3>
              <span class="appearance-value"><button type="button" class="button-secondary customize-pick-button">Pick from screen</button></span>
              <span class="appearance-trail"><button type="button" class="button-secondary">Reset</button></span>
            </div>
          </div>
        </div>
      </div></body></html>`)
    const report = await page.evaluate(() => {
      const box = document.querySelector("[data-customize-page]").getBoundingClientRect()
      const title = document.querySelector("[data-customize-title] > .settings-window-section")
      const pick = document.querySelector(".customize-pick-button")
      const reset = document.querySelector("[data-customize-title] > .appearance-trail > button")
      const cs = getComputedStyle(title)
      const tr = title.getBoundingClientRect()
      const pr = pick.getBoundingClientRect()
      const rr = reset.getBoundingClientRect()
      return {
        display: cs.display,
        overflow: cs.overflow,
        textOverflow: cs.textOverflow,
        whiteSpace: cs.whiteSpace,
        // On a narrow window the title has a line of its own, with the buttons below it (row 1653).
        titleOverlapsPick: tr.right > pr.left + 1 && tr.bottom > pr.top + 1,
        pickRightOverflow: Math.round(pr.right - box.right),
        resetRightOverflow: Math.round(rr.right - box.right),
      }
    })
    assert.equal(report.display, "block", `${spec.name} title must be block so text-overflow: ellipsis applies (${JSON.stringify(report)})`)
    assert.equal(report.textOverflow, "ellipsis", `${spec.name} title must use ellipsis (${JSON.stringify(report)})`)
    assert.equal(report.whiteSpace, "nowrap", `${spec.name} title must stay single-line (${JSON.stringify(report)})`)
    assert.equal(report.titleOverlapsPick, false, `${spec.name} title must not overlap Pick from screen (${JSON.stringify(report)})`)
    assert.ok(report.pickRightOverflow <= 1, `${spec.name} Pick from screen overflows (${JSON.stringify(report)})`)
    assert.ok(report.resetRightOverflow <= 1, `${spec.name} Reset overflows (${JSON.stringify(report)})`)
    await page.close()
  }
})

// Row 1734: On narrow phone widths (and at 20 px text size), conversation status notices wrap instead of ellipsizing before the new permission value.
test("conversation status notice wraps so permission change value stays readable at 390px and 20px", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const { freeformStyles } = await import("@chariox/ui-shell/styles/freeform")
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  for (const spec of [
    { name: "phone-390-14px", width: 390, textSize: "14px" },
    { name: "phone-390-20px", width: 390, textSize: "20px" },
  ]) {
    const page = await browser.newPage({ viewport: { width: spec.width, height: 844 } })
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}\n${freeformStyles}</style></head>
      <body style="margin:0"><div class="terminal-os" data-look="opal-light" style="--ui-text:${spec.textSize};--ui-text-user:${spec.textSize};font-size:${spec.textSize}">
        <div class="shell variant-a" style="display:block;width:${spec.width}px;padding:0 16px;box-sizing:border-box">
          <div style="width:calc(${spec.width}px - 74px)">
            <section class="freeform-message freeform-agent-output freeform-status-output freeform-collapsible-output" data-expanded="false">
              <button class="freeform-blob-header" type="button" data-freeform-blob-toggle aria-expanded="false">
                <span class="freeform-blob-title">status</span>
                <span class="freeform-blob-action">Permission changed to Full access by you.</span>
                <span class="freeform-blob-chevron" aria-hidden="true">&gt;</span>
              </button>
            </section>
          </div>
        </div>
      </div></body></html>`)
    const report = await page.evaluate(() => {
      const header = document.querySelector(".freeform-blob-header").getBoundingClientRect()
      const action = document.querySelector(".freeform-blob-action")
      const chevron = document.querySelector(".freeform-blob-chevron").getBoundingClientRect()
      const cs = getComputedStyle(action)
      return {
        whiteSpace: cs.whiteSpace,
        scrollWidth: action.scrollWidth,
        clientWidth: action.clientWidth,
        clipped: action.scrollWidth > action.clientWidth + 1,
        chevronOverflow: Math.round(chevron.right - header.right),
      }
    })
    assert.equal(report.clipped, false, `${spec.name} status notice must not clip horizontally (${JSON.stringify(report)})`)
    assert.notEqual(report.whiteSpace, "nowrap", `${spec.name} status notice must allow wrapping (${JSON.stringify(report)})`)
    assert.ok(report.chevronOverflow <= 1, `${spec.name} chevron must stay inside header (${JSON.stringify(report)})`)
    await page.close()
  }
})

// Row 2511: In a narrow pane (such as a Room showing an agent and sub-agent side by side on a 390 px phone),
// the "status" label stacks above the notice text so the text uses the full pane width instead of a 3-letter column.
test("row 2511: status notice stacks label above full-width text in a narrow side-by-side phone pane and stays inline when wide", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const { freeformStyles } = await import("@chariox/ui-shell/styles/freeform")
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const noticeText = "A message from agent-1 is waiting for worker, which you stopped. It is delivered after your next prompt to worker, or once worker gets a new parent."
  for (const spec of [
    { name: "narrow-140-14px", paneWidth: 140, textSize: "14px", stacked: true },
    { name: "narrow-156-20px", paneWidth: 156, textSize: "20px", stacked: true },
    { name: "wide-420-14px", paneWidth: 420, textSize: "14px", stacked: false },
  ]) {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}\n${freeformStyles}</style></head>
      <body style="margin:0"><div class="terminal-os" data-look="opal-light" style="--ui-text:${spec.textSize};--ui-text-user:${spec.textSize};font-size:${spec.textSize}">
        <div class="shell variant-a" style="display:block;width:${spec.paneWidth}px;box-sizing:border-box">
          <section class="freeform-message freeform-agent-output freeform-status-output freeform-collapsible-output" data-expanded="false">
            <button class="freeform-blob-header" type="button" data-freeform-blob-toggle aria-expanded="false">
              <span class="freeform-blob-title">status</span>
              <span class="freeform-blob-action">${noticeText}</span>
              <span class="freeform-blob-chevron" aria-hidden="true">&gt;</span>
            </button>
          </section>
        </div>
      </div></body></html>`)
    const report = await page.evaluate(() => {
      const header = document.querySelector(".freeform-blob-header").getBoundingClientRect()
      const title = document.querySelector(".freeform-blob-title").getBoundingClientRect()
      const actionEl = document.querySelector(".freeform-blob-action")
      const action = actionEl.getBoundingClientRect()
      const chevron = document.querySelector(".freeform-blob-chevron").getBoundingClientRect()
      return {
        headerWidth: Math.round(header.width),
        titleLeft: Math.round(title.left),
        titleTop: Math.round(title.top),
        titleBottom: Math.round(title.bottom),
        titleRight: Math.round(title.right),
        actionLeft: Math.round(action.left),
        actionTop: Math.round(action.top),
        actionWidth: Math.round(action.width),
        actionScrollWidth: actionEl.scrollWidth,
        actionClientWidth: actionEl.clientWidth,
        chevronTop: Math.round(chevron.top),
        chevronRight: Math.round(chevron.right),
        headerRight: Math.round(header.right),
      }
    })
    assert.ok(report.actionScrollWidth <= report.actionClientWidth + 1, `${spec.name} must not clip horizontally (${JSON.stringify(report)})`)
    assert.ok(report.chevronRight <= report.headerRight + 1, `${spec.name} chevron must stay inside header (${JSON.stringify(report)})`)
    if (spec.stacked) {
      assert.ok(report.actionTop >= report.titleBottom - 1, `${spec.name} status label must sit above notice text (${JSON.stringify(report)})`)
      assert.ok(Math.abs(report.actionLeft - report.titleLeft) <= 1, `${spec.name} notice text must start at left edge (${JSON.stringify(report)})`)
      assert.ok(report.actionWidth >= report.headerWidth - 2, `${spec.name} notice text must use full pane width (${JSON.stringify(report)})`)
      assert.ok(report.chevronTop < report.actionTop, `${spec.name} chevron stays on the title row (${JSON.stringify(report)})`)
    } else {
      assert.ok(Math.abs(report.actionTop - report.titleTop) <= 4, `${spec.name} wide pane keeps label inline with notice (${JSON.stringify(report)})`)
      assert.ok(report.actionLeft > report.titleRight, `${spec.name} wide pane places notice to the right of label (${JSON.stringify(report)})`)
    }
    await page.close()
  }
})

// Row 1718: In the Room's collapsed narrow rail, the red E error badge gets its own place beside the agent's initial instead of overlapping it.
test("collapsed Room agent rail keeps error mark separate from the agent initial at 14px and 20px", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const { paneStripStyles } = await import("@chariox/ui-shell/terminal-os/pane-strip-styles")
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  for (const spec of [
    { name: "phone-390-14px", textSize: "14px" },
    { name: "phone-390-20px", textSize: "20px" },
  ]) {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}\n${paneStripStyles}</style></head>
      <body style="margin:0"><div class="terminal-os" data-look="opal-light" style="--ui-text:${spec.textSize};--ui-text-user:${spec.textSize};font-size:${spec.textSize}">
        <div class="shell variant-a">
          <section class="room-shell inner-panel-collapsed" style="display:grid;grid-template-columns:42px minmax(0,1fr);width:390px">
            <aside class="inner-panel">
              <div class="room-section-items">
                <div class="room-agent-item">
                  <button type="button" class="inner-list-row nav-row nav-row-compact room-agent-row" data-room-agent="a1" data-status="error">
                    <span class="compact-item-initial">W</span>
                    <span class="room-agent-content">
                      <span class="room-agent-primary" data-active-dot="true">
                        <strong>Worker4</strong>
                        <span class="room-agent-state"><span class="agent-dot error"></span></span>
                      </span>
                      <span class="room-agent-secondary"><span class="room-agent-provider">*</span></span>
                    </span>
                  </button>
                </div>
              </div>
            </aside>
          </section>
        </div>
      </div></body></html>`)
    const report = await page.evaluate(() => {
      const row = document.querySelector(".room-agent-row").getBoundingClientRect()
      const initial = document.querySelector(".compact-item-initial").getBoundingClientRect()
      const state = document.querySelector(".room-agent-state").getBoundingClientRect()
      return {
        rowRight: Math.round(row.right),
        initialLeft: Math.round(initial.left),
        initialRight: Math.round(initial.right),
        stateLeft: Math.round(state.left),
        stateRight: Math.round(state.right),
        overlaps: initial.right > state.left + 0.5 && initial.left < state.right - 0.5 && initial.bottom > state.top + 0.5 && initial.top < state.bottom - 0.5,
      }
    })
    assert.equal(report.overlaps, false, `${spec.name} red E must not overlap initial W (${JSON.stringify(report)})`)
    assert.ok(report.stateRight <= report.rowRight + 1, `${spec.name} error mark must stay inside the collapsed row (${JSON.stringify(report)})`)
    await page.close()
  }
})

test("Chrome compiles what every start and the first Room need while it loads, and nothing else ahead", async () => {
  const { readdir, readFile } = await import("node:fs/promises")
  const dir = join(import.meta.dirname, "dist/assets")
  const names = (await readdir(dir)).filter(name => /^(part|main)\..+\.js$/.test(name))
  const files = new Map(await Promise.all(names.map(async name => [name, await readFile(join(dir, name), "utf8")])))
  const needed = new Set()
  const need = name => {
    if (needed.has(name)) return
    needed.add(name)
    for (const [, next] of files.get(name).matchAll(/(?:\bfrom|\bimport)\s*"\.\/([^"]+\.js)"/g)) need(next)
  }
  need(names.find(name => name.startsWith("main.")))
  const start = needed.size
  const roomParts = names.filter(name => files.get(name).includes("Resize Room panel width"))
  assert.equal(roomParts.length, 1, `expected exactly one Room window part with "Resize Room panel width", got ${JSON.stringify(roomParts)}`)
  need(roomParts[0])
  assert.ok(needed.size > start && needed.size < names.length, `${start}, ${needed.size} of ${names.length}`)
  assert.deepEqual(names.filter(name => files.get(name).startsWith("//# allFunctionsCalledOnLoad\n")).sort(), [...needed].sort())
})

test("row 2572: version-mismatch notice sits in header without moving desk, windows, tabs or terminal cols/rows at 1440px and 390px", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const { promptBarStyles } = await import("@chariox/ui-shell/terminal-os/prompt-bar-styles")
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  // 1) Wide desktop 1440x900: 2 tabs AND 6 tabs (many open tabs), with open windows + terminal screen.
  for (const tabNames of [
    ["Settings", "release_check"],
    ["Settings", "release_check", "second_room", "Browser", "Files", "Terminal"],
  ]) {
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
    const tabsHtml = tabNames.map((label, i) =>
      `<div class="system-window-reference${i === 0 ? " active" : ""}"><button type="button" class="system-window-reveal"><span class="system-window-label">${label}</span></button><button type="button" class="system-window-close">×</button></div>`
    ).join("")
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}\n${promptBarStyles}\n${phoneShellStyles}\nhtml,body,.terminal-os{height:100%;margin:0;}</style></head>
      <body><div class="terminal-os" data-look="opal-light">
        <div class="shell variant-a">
          <header class="system-bar">
            <span class="system-dock-slot"><button type="button" class="bar-button">D</button></span>
            <div class="system-window-area"><nav class="system-window-strip">${tabsHtml}</nav></div>
            <div class="system-bar-notice-slot"></div>
            <button type="button" class="machine-chip" data-machine-chip>ws1234567</button>
            <div class="system-accounts"><span style="padding:0 12px">16:20</span></div>
          </header>
          <aside class="dock" style="grid-area:dock;width:56px"></aside>
          <main class="desktop" style="display:grid;grid-template-columns:1fr 1fr;gap:8px;padding:8px;box-sizing:border-box;">
            <section class="window-frame" data-window-id="win-browser" style="position:relative;height:100%;min-height:0;">Browser</section>
            <section class="window-frame" data-window-id="win-room" style="position:relative;height:100%;min-height:0;display:flex;flex-direction:column;">
              <div data-room-terminal-screen style="flex:1 1 auto;min-height:0;width:100%;"></div>
            </section>
          </main>
          <div class="prompt-bar" style="grid-area:prompt;height:68px;"></div>
        </div>
      </div></body></html>`)

    const measure = () => page.evaluate(() => {
      const bar = document.querySelector(".system-bar").getBoundingClientRect()
      const desktop = document.querySelector(".desktop").getBoundingClientRect()
      const windows = [...document.querySelectorAll(".window-frame")].map(el => el.getBoundingClientRect().toJSON())
      const tabs = [...document.querySelectorAll(".system-window-reference")].map(el => el.getBoundingClientRect().toJSON())
      const term = document.querySelector("[data-room-terminal-screen]")
      const termRect = term.getBoundingClientRect()
      const cols = Math.floor(termRect.width / 8)
      const rows = Math.floor(termRect.height / 18)
      const chip = document.querySelector("[data-machine-chip]").getBoundingClientRect()
      const notice = document.querySelector(".reload-notice")
      const noticeRect = notice ? notice.getBoundingClientRect().toJSON() : null
      const nameEl = notice?.querySelector(".reload-notice-name")
      return {
        barHeight: Math.round(bar.height),
        barTop: Math.round(bar.top),
        barBottom: Math.round(bar.bottom),
        desktop: desktop.toJSON(),
        windows,
        tabs,
        cols,
        rows,
        chipLeft: chip.left,
        noticeRect,
        nameShortened: Boolean(nameEl && nameEl.scrollWidth > nameEl.clientWidth),
        resizes: window.__termResizes ?? 0,
      }
    })
    await page.evaluate(() => {
      window.__termResizes = 0
      const ro = new ResizeObserver(() => { window.__termResizes += 1 })
      ro.observe(document.querySelector("[data-room-terminal-screen]"))
    })
    await page.waitForTimeout(50)
    await page.evaluate(() => { window.__termResizes = 0 })
    const before = await measure()

    // Show notice inside the top bar (and verify against current CSS rules: notice sits in .system-bar-notice-slot without changing .shell grid).
    await page.evaluate(() => {
      const slot = document.querySelector(".system-bar-notice-slot")
      const bar = document.querySelector(".system-bar")
      bar.dataset.reloadNotice = "true"
      slot.innerHTML = `<div class="reload-notice" role="status" data-reload-notice="true"><span class="reload-notice-message reload-notice-split"><span class="reload-notice-tail">Update </span><span class="reload-notice-name">very-long-workstation-hostname-ws1234567</span><span class="reload-notice-tail"> so agents can open Apps here.</span></span><span class="reload-notice-actions"><button type="button" class="window-tab-action" data-action="settings.open">Software Update</button><button type="button" class="window-tab-action" aria-label="Dismiss notification">×</button></span></div>`
    })
    await page.waitForTimeout(50)
    const during = await measure()

    // Dismiss notice.
    await page.evaluate(() => {
      const slot = document.querySelector(".system-bar-notice-slot")
      const bar = document.querySelector(".system-bar")
      delete bar.dataset.reloadNotice
      slot.innerHTML = ""
    })
    await page.waitForTimeout(50)
    const after = await measure()

    assert.deepEqual(during.desktop, before.desktop, `${tabNames.length} tabs: desktop must NOT move during notice`)
    assert.deepEqual(after.desktop, before.desktop, `${tabNames.length} tabs: desktop must NOT move after notice`)
    assert.deepEqual(during.windows, before.windows, `${tabNames.length} tabs: windows must NOT move during notice`)
    assert.deepEqual(after.windows, before.windows, `${tabNames.length} tabs: windows must NOT move after notice`)
    assert.equal(during.cols, before.cols, `${tabNames.length} tabs: terminal cols must stay identical`)
    assert.equal(during.rows, before.rows, `${tabNames.length} tabs: terminal rows must stay identical`)
    assert.equal(after.cols, before.cols)
    assert.equal(after.rows, before.rows)
    assert.equal(after.resizes, 0, `${tabNames.length} tabs: terminal ResizeObserver must fire 0 times`)
    assert.equal(during.barHeight, before.barHeight, `${tabNames.length} tabs: top bar must keep its height`)
    assert.ok(during.noticeRect && during.noticeRect.height <= before.barHeight + 1, `${tabNames.length} tabs: notice must fit inside top bar height`)
    assert.ok(during.noticeRect.top >= during.barTop - 1 && during.noticeRect.bottom <= during.barBottom + 1, `${tabNames.length} tabs: notice must lie inside top bar`)
    const lastTab = during.tabs.at(-1)
    assert.ok(during.noticeRect.left >= lastTab.right - 0.5, `${tabNames.length} tabs: notice must NOT cover tabs (notice.left=${during.noticeRect.left}, lastTab.right=${lastTab.right})`)
    assert.ok(during.noticeRect.right <= during.chipLeft + 0.5, `${tabNames.length} tabs: notice must stay left of machine name`)
    assert.deepEqual(during.tabs, before.tabs, `${tabNames.length} tabs: tabs must NOT move when notice appears`)
    if (tabNames.length >= 6) {
      assert.equal(during.nameShortened, true, "with many open tabs, long machine name must shorten first with ellipsis")
    }
    await page.close()
  }

  // 2) Phone 390x844: notice sits inside .phone-controls over title+machine, leaving menu (left) and ... (right) free & usable, zero window/terminal shift.
  {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}\n${promptBarStyles}\n${phoneShellStyles}\nhtml,body,.terminal-os{height:100%;margin:0;}</style></head>
      <body><div class="terminal-os" data-look="opal-light">
        <div class="shell variant-a" data-phone-window="true">
          <div class="phone-controls" data-has-menu-trigger="true">
            <button type="button" class="bar-button phone-menu-trigger" aria-label="Window menu">☰</button>
            <button type="button" class="phone-window-title"><strong>release_check</strong></button>
            <div class="phone-status-group">
              <button type="button" class="machine-chip" data-machine-chip>ws1234567</button>
              <button type="button" class="bar-button" data-window-start>0</button>
              <button type="button" class="bar-button phone-more-trigger" aria-label="More window actions">⋮</button>
            </div>
          </div>
          <main class="desktop" style="display:flex;flex-direction:column;">
            <section class="window-frame" data-window-id="win-room" style="position:relative;flex:1 1 auto;min-height:0;padding-top:60px;box-sizing:border-box;display:flex;flex-direction:column;">
              <div class="window-body" data-room-terminal-screen style="flex:1 1 auto;min-height:0;">Conversation</div>
            </section>
          </main>
          <div class="prompt-bar" style="grid-area:prompt;height:60px;"></div>
        </div>
      </div></body></html>`)

    const measure = () => page.evaluate(() => {
      const controls = document.querySelector(".phone-controls").getBoundingClientRect()
      const menu = document.querySelector(".phone-menu-trigger")
      const more = document.querySelector(".phone-more-trigger")
      const menuRect = menu.getBoundingClientRect()
      const moreRect = more.getBoundingClientRect()
      const desktop = document.querySelector(".desktop").getBoundingClientRect()
      const win = document.querySelector(".window-frame").getBoundingClientRect()
      const term = document.querySelector("[data-room-terminal-screen]").getBoundingClientRect()
      const notice = document.querySelector(".reload-notice")
      const noticeRect = notice ? notice.getBoundingClientRect().toJSON() : null
      const menuHit = document.elementFromPoint(menuRect.left + menuRect.width / 2, menuRect.top + menuRect.height / 2)
      const moreHit = document.elementFromPoint(moreRect.left + moreRect.width / 2, moreRect.top + moreRect.height / 2)
      return {
        controlsHeight: Math.round(controls.height),
        controlsTop: Math.round(controls.top),
        controlsBottom: Math.round(controls.bottom),
        menuRect: menuRect.toJSON(),
        moreRect: moreRect.toJSON(),
        menuUsable: menuHit === menu || menu.contains(menuHit),
        moreUsable: moreHit === more || more.contains(moreHit),
        desktop: desktop.toJSON(),
        win: win.toJSON(),
        cols: Math.floor(term.width / 8),
        rows: Math.floor(term.height / 18),
        noticeRect,
        resizes: window.__termResizes ?? 0,
      }
    })
    await page.evaluate(() => {
      window.__termResizes = 0
      const ro = new ResizeObserver(() => { window.__termResizes += 1 })
      ro.observe(document.querySelector("[data-room-terminal-screen]"))
    })
    await page.waitForTimeout(50)
    await page.evaluate(() => { window.__termResizes = 0 })
    const before = await measure()

    await page.evaluate(() => {
      const controls = document.querySelector(".phone-controls")
      const cRect = controls.getBoundingClientRect()
      const menuRect = controls.querySelector(".phone-menu-trigger").getBoundingClientRect()
      const moreRect = controls.querySelector(".phone-more-trigger").getBoundingClientRect()
      controls.dataset.reloadNotice = "true"
      const el = document.createElement("div")
      el.className = "reload-notice"
      el.setAttribute("role", "status")
      el.setAttribute("data-reload-notice", "true")
      el.style.setProperty("--reload-notice-left", `${Math.ceil(menuRect.right - cRect.left) + 4}px`)
      el.style.setProperty("--reload-notice-right", `${Math.ceil(cRect.right - moreRect.left) + 4}px`)
      el.innerHTML = `<span class="reload-notice-message reload-notice-split"><span class="reload-notice-name">ws1234567</span><span class="reload-notice-tail"> needs an update</span></span><span class="reload-notice-actions"><button type="button" class="window-tab-action" data-action="settings.open">Update</button><button type="button" class="window-tab-action" aria-label="Dismiss notification">×</button></span>`
      controls.appendChild(el)
    })
    await page.waitForTimeout(50)
    const during = await measure()

    await page.evaluate(() => {
      const controls = document.querySelector(".phone-controls")
      delete controls.dataset.reloadNotice
      controls.querySelector(".reload-notice")?.remove()
    })
    await page.waitForTimeout(50)
    const after = await measure()

    assert.deepEqual(during.desktop, before.desktop, "phone: desktop must NOT move during notice")
    assert.deepEqual(after.desktop, before.desktop, "phone: desktop must NOT move after notice")
    assert.deepEqual(during.win, before.win, "phone: window must NOT move during notice")
    assert.deepEqual(after.win, before.win, "phone: window must NOT move after notice")
    assert.equal(during.cols, before.cols, "phone: terminal cols must stay identical")
    assert.equal(during.rows, before.rows, "phone: terminal rows must stay identical")
    assert.equal(after.resizes, 0, "phone: terminal ResizeObserver must fire 0 times")
    assert.equal(during.controlsHeight, before.controlsHeight, "phone: header must keep its height")
    assert.ok(during.noticeRect && during.noticeRect.top >= during.controlsTop - 1 && during.noticeRect.bottom <= during.controlsBottom + 1, `phone: notice must lie inside header row (${JSON.stringify(during)})`)
    assert.ok(during.noticeRect.left >= during.menuRect.right - 1, `phone: notice must stay right of menu button (${JSON.stringify(during)})`)
    assert.ok(during.noticeRect.right <= during.moreRect.left + 1, `phone: notice must stay left of ... button (${JSON.stringify(during)})`)
    assert.equal(during.menuUsable, true, "phone: left menu button must stay free and usable")
    assert.equal(during.moreUsable, true, "phone: right ... button must stay free and usable")
    await page.close()
  }
})
