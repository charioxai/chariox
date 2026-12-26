// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Where an App's question lies, in a real browser: above its page and over nothing of it; on the phone all that is pressed is large enough.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"
import { atLeastPx, roundTenthPx, waitForSettledAnimations } from "./measure-px.mjs"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const origin = "http://127.0.0.1:4173"

const question = `
import { createElement } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, personInboxResource } from "@chariox/terminal-domain"
import { DataProvider } from "@chariox/ui-shell/terminal-os/data/data-context"
import { AppRequestCards } from "@chariox/ui-shell/terminal-os/programs/app-request-cards"
import { appViewStyles } from "@chariox/ui-shell/terminal-os/programs/app-view-styles"
import { phoneShellStyles } from "@chariox/ui-shell/terminal-os/phone-shell-styles"
import { terminalOsStyles } from "@chariox/ui-shell/terminal-os/styles"
import { paintTheme } from "@chariox/ui-shell/terminal-os/theme-paint"
const { cards: [card] } = personInboxResource.sanitize({ mutes: [], cards: [{
  card_id: "card-folder", session_id: "", snoozed_until_ms: null, delivery: "banner_and_sound",
  origin: { kind: "app", label: "Music", app_id: "com.example.music", app_name: "Music", item_target: { kind: "open_app", kernel_id: "k1", app_id: "com.example.music" } },
  body: { needs_you: { interaction: {
    surface: "card", card_type: "card_action", id: "card-folder", kind: "choice", level: "info", title: "Music asks for a folder", message: "Music wants to read a folder on Desk.\\n\\nMusic says: Music plays the songs in it. Nothing in it is changed.", requested_at_ms: Date.now(),
    kernel_operation_id: "folder_grant:op", installation_id: "music", folder_request: { operation_id: "op", installation_id: "music", mode: "read_only" },
    choices: [{ id: "decline", label: "Decline", reply: "deny" }],
    custom_choice: { id: "approve_folder", label: "Approve", description: "The folder on Desk", placeholder: "~/Documents/Notes", min_length: 1, max_length: 4096 },
  } } },
}] })
const kernel = { id: "k1", name: "Desk", machineName: "Desk", shared: false, availability: { listed: true, state: "ready" }, connectivity: { state: "connected", protocol: 1053 }, projects: [] }
const navigator_ = { data: { subscribe: () => () => {}, view: () => undefined, invalidate() {} }, forKernel: () => undefined, requestKernel: async () => ({ AppRequestFailed: { code: "not_found" } }) }
export function show(theme) {
  document.head.append(Object.assign(document.createElement("style"), { textContent: terminalOsStyles + appViewStyles + (innerWidth <= 700 ? phoneShellStyles : "") }))
  paintTheme(document.querySelector(".terminal-os"), theme)
  const inbox = [{ key: "k1:card-folder", kernel, card, roomTitle: null, reconnecting: false, answerable: true, muted: false }]
  createRoot(document.querySelector("#ask")).render(createElement(DataProvider, { store: createDataStore({ principal: "person-1", persistence: null }) }, createElement(AppRequestCards, { navigator: navigator_, inbox, kernelId: "k1", installationId: "music", roomId: null, visible: true })))
}`
let bundle
async function ask(t, width, height, theme = "opal-light") {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  bundle ??= build({ stdin: { contents: question, resolveDir: join(import.meta.dirname, "../../packages/ui-shell") }, bundle: true, write: false, format: "iife", globalName: "asked", platform: "browser", target: "es2022", loader: { ".woff2": "empty", ".css": "text" }, define: { "import.meta.url": JSON.stringify(origin + "/client.js"), "process.env.NODE_ENV": '"production"' } })
  const { outputFiles: [client] } = await bundle
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await (await browser.newContext({ viewport: { width, height }, ...(width <= 700 ? { isMobile: true, hasTouch: true } : {}) })).newPage()
  const bar = (name, side, words) => `<div id="${name}" style="position:absolute;${side}:0;left:0;right:0;height:96px;display:flex;gap:8px;align-items:center;padding:0 12px;border-block:1px solid #ccc">${words.map(word => `<button>${word}</button>`).join("")}</div>`
  await page.route("**/*", route => route.fulfill({ contentType: "text/html", body: `<!doctype html><meta name="viewport" content="width=device-width"><body style="margin:0"><div class="terminal-os"><div class="shell"><section class="workspace-app-view" style="position:absolute;inset:0;overflow:hidden"><div id="ask" style="display:contents"></div><div class="app-view-workspace"><div class="app-view-stage"><div id="page" class="app-view-frame">${bar("top", "top", ["Songs", "Radio", "Folder"])}${bar("bottom", "bottom", ["Previous", "Play", "Next"])}</div></div></div></section></div></div>` }))
  await page.goto(origin)
  await page.addScriptTag({ content: client.text })
  await page.evaluate(theme => globalThis.asked.show(theme), theme)
  await page.getByText("Music wants to read a folder").first().waitFor()
  return page
}

for (const [width, height] of [[520, 560], [1000, 700]]) test(`an App's question covers nothing of its page in a ${width} px wide window`, async t => {
  // A window is narrower than the screen: the media rules see the screen, the question its window.
  const page = await ask(t, 1440, 900)
  if (!page) return
  await page.locator(".workspace-app-view").evaluate((view, [width, height]) => { Object.assign(view.style, { inset: "0 auto auto 0", width: width + "px", height: height + "px" }) }, [width, height])
  const popup = page.locator(".app-view-requests"), approve = popup.getByRole("button", { name: "Approve", exact: true })
  const places = async () => ({ box: await popup.boundingBox(), under: await page.locator("#page").boundingBox() })
  const free = ({ box, under }) => assert.ok(roundTenthPx(box.y) === 0 && roundTenthPx(box.width) === width && Math.abs(under.y - box.height) <= 1 && Math.abs(under.y + under.height - height) <= 1 && atLeastPx(under.height, height / 2 - 1), JSON.stringify({ box, under }))
  free(await places())
  await popup.getByRole("textbox").fill("/no/such/folder")
  await approve.click()
  await popup.getByRole("alert").waitFor()
  free(await places())
  assert.ok(await approve.isVisible(), "and it stays whole with the reason in it")
})

test("on the phone the path, Decline and Approve are large enough to press", async t => {
  const page = await ask(t, 390, 844)
  if (!page) return
  const sheet = page.locator("[role=dialog].short-sheet")
  await sheet.waitFor()
  await waitForSettledAnimations(sheet)
  for (const part of [sheet.getByRole("textbox"), sheet.getByRole("button", { name: "Decline", exact: true }), sheet.getByRole("button", { name: "Approve", exact: true })]) {
    const box = await part.boundingBox()
    assert.ok(atLeastPx(box.height, 44), `${await part.evaluate(node => node.outerHTML.slice(0, 80))} ${box.height}`)
  }
})
