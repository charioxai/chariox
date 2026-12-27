// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2430: real-Chrome phone touch proof for Browser page-field dictation (plain search field at cursor,
// nested iframe field, page-script-controlled input, Video/Canvas sink, field-gone preservation) plus
// neighbours (Prompt bar dictation, Browser address box, @ in e-mail field, password field with no mic).
import assert from "node:assert/strict"
import { existsSync, mkdirSync, readFileSync, readdirSync } from "node:fs"
import http from "node:http"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium, type Locator, type Page } from "playwright-core"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const origin = "http://127.0.0.1:4176"
const shotDir = process.env.ROW2430_SHOT_DIR || ""

const phoneEntry = `
import { createDataStore, startNavigator } from "@chariox/terminal-domain"
import { builtInLook, defaultLook } from "@chariox/terminal-os-model"
import { startTerminalOs } from "@chariox/ui-shell"
import { bindBrowserCanvasInput } from "@chariox/ui-shell/kernel-browser/canvas-text-input"
import { FakeKernel, id, memoryResourcePersistence, memoryStorage } from "@chariox/ui-shell/terminal-os/shell-test-support"

const phone = new FakeKernel(id("phone-1"))
const data = createDataStore({ principal: "person-1", persistence: memoryResourcePersistence() })
const entries = [{ kernelId: id("phone-1"), displayName: "Phone", machineId: "phone", machineName: "phone", issuer: "cloud", presence: "online" }]
const navigator = startNavigator({ directory: { list: async () => entries, onChanged: () => () => {} }, openKernelLink: () => phone, data, now: () => Date.now() })

let currentLook = defaultLook()
const lookListeners = new Set()
globalThis.__setTheme = theme => {
  currentLook = builtInLook(theme === "dark" ? "catppuccin-mocha" : "original")
  for (const fn of lookListeners) fn(currentLook)
}

globalThis.__setNextDictationWords = words => { phone.dictation.text = String(words ?? "") }
phone.dictation.text = "cats"

globalThis.__recorderActive = false
const recorder = {
  async begin(onPcm, onLevel) {
    globalThis.__recorderActive = true
    const loud = new Uint8Array(640)
    const view = new DataView(loud.buffer)
    for (let i = 0; i < 320; i += 1) view.setInt16(i * 2, i % 2 === 0 ? 18000 : -18000, true)
    let tick = 0
    const emit = () => {
      tick += 1
      onPcm?.(loud)
      onLevel?.(0.25 + 0.55 * Math.abs(Math.sin(tick * 0.6)))
    }
    const timer = setInterval(emit, 30)
    emit()
    return {
      stop: async () => { clearInterval(timer); globalThis.__recorderActive = false; return new Uint8Array(16_000 * 2).fill(7) },
      abort() { clearInterval(timer); globalThis.__recorderActive = false },
    }
  },
}

const tabs = [
  { tab_id: "tab-1", document_id: "doc-1", title: "Search Demo", url: "https://demo.example/search", loading: false, can_go_back: false, can_go_forward: false },
]

let seq = 0
let subSeq = 0
let activeSubId = "sub-1"
const sentInitial = new Set()
const waiters = []
const packets = []
const enqueuePacket = pkt => {
  if (waiters.length) waiters.shift()(pkt)
  else packets.push(pkt)
}
const nextPacket = () => packets.length ? Promise.resolve(packets.shift()) : new Promise(resolve => waiters.push(resolve))

globalThis.__pushMirrorDelta = (ops, extra = {}) => {
  seq += 1
  enqueuePacket({
    wire: 2,
    subscription_id: activeSubId,
    tab_id: "tab-1",
    generation: 1,
    document_id: "doc-1",
    sequence: seq,
    base_sequence: seq - 1,
    reset: false,
    ops,
    scroll: [0, 0],
    focused: extra.focused ?? null,
    selection: null,
    resources: [],
    tiles: [],
    css_width: 390,
    css_height: 684,
    device_scale_factor: 1,
    ...extra,
  })
}

const NODE_IDS = {
  doc: "n1", html: "n2", head: "n3", style: "n4", body: "n5",
  search: "n6", empty: "n7", controlled: "n8", email: "n9", vanish: "n10",
  subframe: "n11", fdoc: "n12", fhtml: "n13", fhead: "n14", fstyle: "n15", fbody: "n16", frameInput: "n17",
  mirrorPassword: "n18",
}
const ID_TO_KEY = Object.fromEntries(Object.entries(NODE_IDS).map(([k, v]) => [v, k === "frameInput" ? "frame-input" : k === "mirrorPassword" ? "mirror-password" : k]))

const initialNodes = [
  [1, 0, 1],
  [1, 1, "html"],
  [1, 1, "head"],
  [1, 1, "style", 0, { css: "body{font-family:system-ui;padding:12px;margin:0;background:#fff;color:#111;display:flex;flex-direction:column;gap:10px}input{padding:8px 10px;font-size:16px;border:1px solid #999;border-radius:6px;width:100%;box-sizing:border-box}input:focus{outline:2px solid #2563eb;outline-offset:1px;border-color:#2563eb}iframe{border:1px solid #999;border-radius:6px;width:100%;height:64px}" }],
  [1, 3, "body"],
  [1, 1, "input", { id: "search", type: "search", placeholder: "Search videos" }, { form: { value: "hello world", checked: false, selected_index: -1, selection_start: 5, selection_end: 5 } }],
  [1, 2, "input", { id: "empty", type: "search", placeholder: "Search YouTube" }, { form: { value: "", checked: false, selected_index: -1, selection_start: 0, selection_end: 0 } }],
  [1, 3, "input", { id: "controlled", type: "text", placeholder: "Controlled" }, { form: { value: "TAG: ", checked: false, selected_index: -1, selection_start: 5, selection_end: 5 } }],
  [1, 4, "input", { id: "email", type: "email", placeholder: "Email" }, { form: { value: "alice", checked: false, selected_index: -1, selection_start: 5, selection_end: 5 } }],
  [1, 5, "input", { id: "vanish", type: "text", placeholder: "Temporary" }, { form: { value: "draft", checked: false, selected_index: -1, selection_start: 5, selection_end: 5 } }],
  [1, 6, 3, { id: "subframe", title: "Embedded frame" }, { tag: "iframe", size: [366, 64] }],
  [1, 1, 1],
  [1, 1, "html"],
  [1, 1, "head"],
  [1, 1, "style", 0, { css: "body{margin:6px;font-family:system-ui}input{padding:8px;font-size:16px;width:100%;box-sizing:border-box}" }],
  [1, 3, "body"],
  [1, 1, "input", { id: "frame-input", type: "text", placeholder: "Inside iframe" }, { form: { value: "frame", checked: false, selected_index: -1, selection_start: 5, selection_end: 5 } }],
  [1, 13, "input", { id: "mirror-password", type: "text", "chariox-password": "1", placeholder: "Password" }, { form: { value: "\u2022\u2022", checked: false, selected_index: -1, selection_start: 2, selection_end: 2 } }],
]

globalThis.__mirrorActions = []
const fakeBrowserClient = {
  localDaemonProtocolVersion: 1100,
  onNotification: () => () => {},
  onStatus: fn => { fn({ state: "ready" }); return () => {} },
  send: async req => {
    const cmd = req?.KernelBrowser?.command
    if (cmd?.op === "state" || cmd?.op === "state_wait") {
      if (cmd.op === "state_wait" && cmd.after === "rev-1") return new Promise(() => {})
      return {
        KernelBrowser: {
          result: {
            revision: "rev-1",
            state: "running",
            generation: 1,
            tabs,
            active_tab_id: "tab-1",
            groups: [],
            dialogs: [],
          },
        },
      }
    }
    if (cmd?.op === "resize") {
      return { KernelBrowser: { result: { width: cmd.width, height: cmd.height } } }
    }
    if (cmd?.op === "mirror_subscribe") {
      activeSubId = "sub-" + (++subSeq)
      seq = 0
      packets.length = 0
      return { KernelBrowser: { result: { subscription_id: activeSubId } } }
    }
    if (cmd?.op === "mirror_next") {
      const subId = String(cmd.subscription_id ?? activeSubId)
      if (!sentInitial.has(subId)) {
        sentInitial.add(subId)
        seq = 1
        return {
          KernelBrowser: {
            result: {
              wire: 2,
              subscription_id: subId,
              tab_id: "tab-1",
              generation: 1,
              document_id: "doc-1",
              sequence: 1,
              base_sequence: null,
              reset: true,
              snapshot_complete: true,
              url: "https://demo.example/search",
              root: "n1",
              nodes: initialNodes,
              ops: [],
              scroll: [0, 0],
              focused: null,
              selection: null,
              resources: [],
              tiles: [],
              css_width: 390,
              css_height: 684,
              device_scale_factor: 1,
            },
          },
        }
      }
      const pkt = await nextPacket()
      return { KernelBrowser: { result: pkt } }
    }
    if (cmd?.op === "mirror_input") {
      globalThis.__mirrorActions.push(cmd.action)
      const bridge = globalThis.__deliverToRealPage
      if (typeof bridge === "function") {
        const mapped = {
          ...cmd.action,
          ...(cmd.action.node_id ? { node_id: ID_TO_KEY[cmd.action.node_id] ?? cmd.action.node_id } : {}),
          ...(cmd.action.anchor_id ? { anchor_id: ID_TO_KEY[cmd.action.anchor_id] ?? cmd.action.anchor_id } : {}),
        }
        const synced = await bridge(mapped)
        if (synced && synced.nodeId) {
          const mirrorId = synced.nodeId === "frame-input"
            ? NODE_IDS.frameInput
            : synced.nodeId === "mirror-password"
              ? NODE_IDS.mirrorPassword
              : NODE_IDS[synced.nodeId]
          if (mirrorId) {
            const ops = synced.focusOnly
              ? []
              : [{ op: "form", id: mirrorId, form: { value: synced.value, selection_start: synced.caret, selection_end: synced.caret } }]
            const delayMs = synced.focusOnly && mirrorId === NODE_IDS.mirrorPassword ? Number(globalThis.__passwordFocusDelayMs ?? 0) : 0
            if (delayMs > 0) {
              globalThis.__passwordFocusDelivered = false
              setTimeout(() => {
                globalThis.__pushMirrorDelta(ops, { focused: mirrorId })
                globalThis.__passwordFocusDelivered = true
              }, delayMs)
            } else {
              globalThis.__pushMirrorDelta(ops, { focused: mirrorId })
            }
            // The kernel names the page's focused node in its answer to a step that can move the focus.
            if (["focus", "click", "selection"].includes(cmd.action.kind)) return { KernelBrowser: { result: { ok: true, mirror_focused: mirrorId } } }
          }
        }
      }
      return { KernelBrowser: { result: { ok: true } } }
    }
    if (cmd?.op === "mirror_close") return { KernelBrowser: { result: { closed: true } } }
    return { KernelBrowser: { result: { ok: true } } }
  },
  close: async () => {},
}

globalThis.__mountPasswordProbe = () => {
  const input = document.createElement("input")
  input.id = "chariox-password-probe"
  input.type = "password"
  input.value = "pw"
  input.style.cssText = "position:fixed;top:64px;left:16px;width:240px;z-index:99999"
  document.querySelector(".shell").append(input)
  globalThis.__unmountPasswordProbe = () => input.remove()
  input.focus()
}

globalThis.__mountCanvasTest = () => {
  const box = document.createElement("div")
  box.id = "canvas-probe-box"
  const canvas = document.createElement("canvas")
  canvas.width = 200
  canvas.height = 80
  box.append(canvas)
  document.querySelector(".shell").append(box)
  const sent = []
  globalThis.__canvasSent = sent
  const unbind = bindBrowserCanvasInput(canvas, input => sent.push(input))
  globalThis.__unmountCanvasTest = () => { unbind(); box.remove() }
  const sink = canvas.nextElementSibling
  sink.focus()
}

startTerminalOs(document, {
  look: {
    current: () => currentLook,
    subscribe: fn => { lookListeners.add(fn); return () => lookListeners.delete(fn) },
    writable: () => true,
    set: async next => { currentLook = next; for (const fn of lookListeners) fn(currentLook) },
  },
  identity: { principal: async () => "person-1", lastPrincipal: () => null, userId: () => null },
  storage: memoryStorage(),
  navigator,
  data,
  localKernelId: id("phone-1"),
  dictation: recorder,
  roomBrowser: { open: () => ({ client: Promise.resolve(fakeBrowserClient), close: async () => {} }) },
})
phone.setStatus({ state: "ready", protocol: 1100 })
`

const wire = join(import.meta.dirname, "../../kernel/tests/client-wire")
const nodeModules = {
  name: "node-modules",
  setup(bundler: { onResolve: Function; onLoad: Function }) {
    bundler.onResolve({ filter: /^(jsdom|node:.*)$/ }, ({ path }: { path: string }) => ({ path, namespace: "node-modules" }))
    bundler.onLoad({ filter: /.*/, namespace: "node-modules" }, ({ path }: { path: string }) => ({
      contents: path === "node:fs"
        ? `const files = ${JSON.stringify(Object.fromEntries(readdirSync(wire).filter(name => name.endsWith(".json")).map(name => [name, readFileSync(join(wire, name), "utf8")])))}; export const readFileSync = url => files[String(url).split("/").pop()]`
        : path === "jsdom" ? "export class JSDOM {}" : "const none = () => {}; export default none; export { none as ok, none as equal, none as deepEqual, none as strictEqual }",
    }))
  },
}

let cachedBundle: Promise<string> | null = null
const getBundle = () => cachedBundle ??= build({
  stdin: { contents: phoneEntry, resolveDir: join(import.meta.dirname, "../../../packages/ui-shell") },
  bundle: true,
  write: false,
  format: "esm",
  platform: "browser",
  target: "es2022",
  plugins: [nodeModules as never],
  loader: { ".woff2": "dataurl" },
  define: { "import.meta.url": JSON.stringify(origin + "/client.js"), "process.env.NODE_ENV": '"production"' },
}).then(result => result.outputFiles[0]!.text)

async function tapElement(page: Page, locator: Locator) {
  let prev: { x: number; y: number } | null = null
  let box: { x: number; y: number; width: number; height: number } | null = null
  for (let i = 0; i < 20; i += 1) {
    box = await locator.boundingBox()
    if (box && box.width > 0 && box.height > 0 && box.y >= 0 && box.y + box.height <= 846) {
      if (prev && Math.abs(prev.x - box.x) < 0.5 && Math.abs(prev.y - box.y) < 0.5) break
      prev = box
    }
    await page.waitForTimeout(40)
  }
  assert.ok(box && box.width > 0 && box.height > 0, "target element has visible stable box")
  await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height / 2)
}

test("Row 2430: phone dictation works on real Browser page fields (plain, iframe, controlled script, canvas), preserves lost words, and keeps neighbours clean", async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return }
  assert.ok(executablePath)
  if (shotDir) mkdirSync(shotDir, { recursive: true })

  const server = http.createServer((req, res) => {
    if (req.url === "/frame") {
      res.writeHead(200, { "content-type": "text/html; charset=utf-8" })
      res.end(`<!doctype html><body><input id="frame-input" type="text" value="frame" /><script>const f=document.getElementById("frame-input");f.setSelectionRange(5,5);</script></body>`)
      return
    }
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" })
    res.end(`<!doctype html><body>
      <input id="search" type="search" value="hello world" />
      <input id="empty" type="search" value="" />
      <input id="controlled" type="text" value="TAG: " />
      <input id="email" type="email" value="alice" />
      <input id="vanish" type="text" value="draft" />
      <input id="mirror-password" type="password" value="pw" />
      <iframe id="subframe" src="/frame"></iframe>
      <script>
        document.getElementById("search").setSelectionRange(5, 5);
        document.getElementById("controlled").setSelectionRange(5, 5);
        document.getElementById("vanish").setSelectionRange(5, 5);
        window.__controlledEvents = [];
        let controlledState = "TAG: ";
        const c = document.getElementById("controlled");
        c.addEventListener("input", e => {
          window.__controlledEvents.push({ trusted: e.isTrusted, value: c.value });
          if (!e.isTrusted) { c.value = controlledState; return; }
          controlledState = c.value.toUpperCase();
          c.value = controlledState;
        });
      </script>
    </body>`)
  })
  await new Promise<void>(resolve => server.listen(0, "127.0.0.1", () => resolve()))
  t.after(() => new Promise<void>(resolve => server.close(() => resolve())))
  const addr = server.address() as { port: number }
  const realPageUrl = `http://127.0.0.1:${addr.port}/`

  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const targetCtx = await browser.newContext({ viewport: { width: 390, height: 684 } })
  const targetPage = await targetCtx.newPage()
  await targetPage.goto(realPageUrl)
  const targetCdp = await targetCtx.newCDPSession(targetPage)
  let currentRealNodeId: string | null = null

  const focusRealNode = async (nodeId: string, selStart: number | null = null, selEnd: number | null = null) => {
    currentRealNodeId = nodeId
    const range: [number, number] | null = selStart !== null ? [selStart, selEnd ?? selStart] : null
    if (nodeId === "frame-input") {
      await targetPage.frameLocator("#subframe").locator("#frame-input").evaluate((el, r) => {
        const input = el as HTMLInputElement
        input.focus()
        if (r) try { input.setSelectionRange(r[0], r[1]) } catch { /* ignore */ }
      }, range)
      return
    }
    await targetPage.locator(`#${nodeId}`).evaluate((el, r) => {
      const input = el as HTMLInputElement
      input.focus()
      if (r) try { input.setSelectionRange(r[0], r[1]) } catch { /* ignore */ }
    }, range)
  }

  const readRealNode = async (nodeId: string) => {
    if (nodeId === "frame-input") {
      return targetPage.frameLocator("#subframe").locator("#frame-input").evaluate(el => {
        const input = el as HTMLInputElement
        return { nodeId: "frame-input", value: input.value, caret: input.selectionStart ?? input.value.length }
      })
    }
    return targetPage.locator(`#${nodeId}`).evaluate(el => {
      const input = el as HTMLInputElement
      return { nodeId: input.id, value: input.value, caret: input.selectionStart ?? input.value.length }
    })
  }

  const phoneCtx = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true })
  const page = await phoneCtx.newPage()
  const errors: string[] = []
  page.on("pageerror", error => errors.push(error.message))
  t.after(() => assert.deepEqual(errors, []))

  await page.exposeFunction("__deliverToRealPage", async (action: Record<string, unknown>) => {
    const kind = String(action.kind ?? "")
    if (kind === "focus" || kind === "click") {
      const nodeId = String(action.node_id ?? "")
      if (["search", "empty", "controlled", "email", "vanish", "frame-input", "mirror-password"].includes(nodeId)) {
        await focusRealNode(nodeId)
        return { nodeId, focusOnly: true }
      }
      return null
    }
    if (kind === "selection" && typeof action.anchor_id === "string") {
      if (["search", "empty", "controlled", "email", "vanish", "frame-input", "mirror-password"].includes(action.anchor_id)) {
        await focusRealNode(action.anchor_id, Number(action.anchor_offset), Number(action.focus_offset))
        return { nodeId: action.anchor_id, focusOnly: true }
      }
      return null
    }
    if (kind === "text" && currentRealNodeId && typeof action.text === "string") {
      await targetCdp.send("Input.insertText", { text: action.text })
      return readRealNode(currentRealNodeId)
    }
    if (kind === "key" && currentRealNodeId && typeof action.key === "string" && action.key.length === 1) {
      await targetCdp.send("Input.insertText", { text: action.key })
      return readRealNode(currentRealNodeId)
    }
    return null
  })

  await page.route(`${origin}/**`, route => route.request().resourceType() === "document"
    ? route.fulfill({ contentType: "text/html", body: '<!doctype html><meta name="viewport" content="width=device-width"><style>html,body{margin:0;height:100%}</style><div id="app"></div>' })
    : route.fulfill({ status: 404, body: "" }))
  await page.goto(`${origin}/terminal?kiosk=1&top_inset=32&machine=phone-1`)
  await page.addScriptTag({ type: "module", content: await getBundle() })
  await page.locator('[data-dock-item="browser"]').waitFor({ timeout: 15000 })
  await page.waitForFunction(() => document.title.includes("\u2060"), null, { timeout: 15000 })

  // Neighbour 1: Prompt bar dictation on phone keyboard works end-to-end.
  await page.evaluate(() => { (globalThis as unknown as { __setNextDictationWords: (w: string) => void }).__setNextDictationWords("open youtube") })
  const promptInput = page.locator("[data-prompt-input]")
  // The dock can move the input between measuring its box and sending a touch.
  await promptInput.tap({ timeout: 10000 })
  await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
  await tapElement(page, page.locator('[data-key-action="dictate"]'))
  await page.locator("[data-prompt-bar][data-dictating='true']").waitFor({ timeout: 10000 })
  await page.waitForFunction(() => (globalThis as Record<string, unknown>).__recorderActive === true, null, { timeout: 10000 })
  await tapElement(page, page.locator("[data-prompt-bar] [data-action='toggle-microphone']"))
  await page.waitForFunction(() => (document.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.value ?? "") === "open youtube", null, { timeout: 10000 })

  // Open Browser window from dock (blur prompt first so Desk dock is unobstructed).
  await promptInput.evaluate(el => (el as HTMLElement).blur())
  await page.waitForTimeout(150)
  await page.locator('[data-dock-item="browser"]').click()
  await page.locator(".phone-browser-url-blob").waitFor({ timeout: 15000 })
  const mirrorFrame = page.frameLocator(".kernel-browser-page iframe[data-mirror-visible]")
  await mirrorFrame.locator("#search").waitFor({ timeout: 15000 })

  // 1a. Empty Browser search field: keyboard shows mic clearly (light & dark).
  const searchMicKey = page.locator('[data-key-action="dictate"]')
  await mirrorFrame.locator("#empty").evaluate(el => { const i = el as HTMLInputElement; i.focus(); i.setSelectionRange(0, 0) })
  await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
  assert.equal(await searchMicKey.getAttribute("data-dictate-key"), "dictate", "Empty browser search field shows mic key on keyboard")
  assert.equal(await searchMicKey.locator("svg").count(), 1, "Empty browser search field renders mic icon")
  await page.waitForFunction(() => {
    const kb = document.querySelector("[data-phone-keyboard]")
    return Boolean(kb && !kb.hasAttribute("hidden") && kb.getAnimations().every(a => a.playState !== "running"))
  }, null, { timeout: 10000 })
  const emptyMicBox = await searchMicKey.boundingBox()
  assert.ok(emptyMicBox && emptyMicBox.y >= 0 && emptyMicBox.y + emptyMicBox.height <= 844, "Mic key is fully visible in empty field")
  if (shotDir) await page.screenshot({ path: join(shotDir, "1a-empty-field-light.png") })

  // 1b. Browser search field with a visible word suggestion: mic key stays fully visible in bottom row!
  await tapElement(page, page.locator('[data-key-value="w"]'))
  await tapElement(page, page.locator('[data-key-value="o"]'))
  await tapElement(page, page.locator('[data-key-value="u"]'))
  await page.locator("[data-kbd-suggestion]").first().waitFor({ timeout: 10000 })
  assert.equal(await searchMicKey.getAttribute("data-dictate-key"), "dictate", "Browser search field shows mic key while suggestions are shown")
  assert.equal(await searchMicKey.locator("svg").count(), 1, "Browser search field renders mic icon while suggestions are shown")
  const sugMicBox = await searchMicKey.boundingBox()
  assert.ok(sugMicBox && sugMicBox.y >= 0 && sugMicBox.y + sugMicBox.height <= 844, "Mic key stays fully visible while suggestions show")
  assert.ok((await page.locator("[data-kbd-suggestion]").count()) >= 1, "Suggestion chip is visible alongside mic key")
  if (shotDir) await page.screenshot({ path: join(shotDir, "1b-suggestion-mic-light.png") })

  // 1c. Dictate into Browser search field at cursor (mid-string) without a second tap.
  await page.evaluate(() => { (globalThis as unknown as { __setNextDictationWords: (w: string) => void }).__setNextDictationWords("there") })
  await mirrorFrame.locator("#search").evaluate(el => { const i = el as HTMLInputElement; i.focus(); i.setSelectionRange(5, 5) })
  await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
  await page.waitForTimeout(120)

  await tapElement(page, searchMicKey)
  await page.locator("[data-dictation-inline='listening']").waitFor({ timeout: 10000 })
  await page.waitForFunction(() => (globalThis as Record<string, unknown>).__recorderActive === true, null, { timeout: 10000 })
  await page.waitForTimeout(340)
  assert.equal(await page.locator("[data-action='field-dictation-cancel']").count(), 1, "Listening row shows X cancel")
  assert.equal(await page.locator("[data-phone-keyboard]").evaluate(el => (el as HTMLElement).hidden), true, "Keyboard hides while listening")
  if (shotDir) await page.screenshot({ path: join(shotDir, "2-listening-row-light.png") })

  await tapElement(page, page.locator("[data-action='field-dictation-stop']"))
  await page.waitForFunction(() => {
    const iframe = document.querySelector<HTMLIFrameElement>(".kernel-browser-page iframe[data-mirror-visible]")
    return iframe?.contentDocument?.querySelector<HTMLInputElement>("#search")?.value === "hello there world"
  }, null, { timeout: 10000 })
  const realSearch = await readRealNode("search")
  assert.equal(realSearch.value, "hello there world", "Real Chromium page search input received dictated words at cursor without second tap")
  await page.waitForTimeout(120)
  if (shotDir) await page.screenshot({ path: join(shotDir, "3-search-dictated-light.png") })

  // 2. Field inside a nested iframe: tap -> mic -> Stop -> words land in real iframe input!
  await page.evaluate(() => { (globalThis as unknown as { __setNextDictationWords: (w: string) => void }).__setNextDictationWords("works") })
  const nestedInput = mirrorFrame.frameLocator("#subframe").locator("#frame-input")
  await nestedInput.waitFor({ timeout: 10000 })
  await nestedInput.evaluate(el => { const i = el as HTMLInputElement; i.focus(); i.setSelectionRange(5, 5) })
  await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
  assert.equal(await searchMicKey.getAttribute("data-dictate-key"), "dictate", "Nested iframe input shows mic key")
  await tapElement(page, searchMicKey)
  await page.locator("[data-dictation-inline='listening']").waitFor({ timeout: 10000 })
  await page.waitForFunction(() => (globalThis as Record<string, unknown>).__recorderActive === true, null, { timeout: 10000 })
  await tapElement(page, page.locator("[data-action='field-dictation-stop']"))
  await page.waitForFunction(() => {
    const outer = document.querySelector<HTMLIFrameElement>(".kernel-browser-page iframe[data-mirror-visible]")?.contentDocument
    const inner = outer?.querySelector<HTMLIFrameElement>("#subframe")?.contentDocument
    return inner?.querySelector<HTMLInputElement>("#frame-input")?.value === "frame works"
  }, null, { timeout: 10000 })
  const realNested = await readRealNode("frame-input")
  assert.equal(realNested.value, "frame works", "Real nested iframe input received dictated words")

  // 3. Page-script-controlled input (rejects untrusted mutations, uppercases trusted input): words land cleanly!
  await page.evaluate(() => { (globalThis as unknown as { __setNextDictationWords: (w: string) => void }).__setNextDictationWords("chariox") })
  await mirrorFrame.locator("#controlled").evaluate(el => { const i = el as HTMLInputElement; i.focus(); i.setSelectionRange(5, 5) })
  await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
  await tapElement(page, searchMicKey)
  await page.locator("[data-dictation-inline='listening']").waitFor({ timeout: 10000 })
  await page.waitForFunction(() => (globalThis as Record<string, unknown>).__recorderActive === true, null, { timeout: 10000 })
  await tapElement(page, page.locator("[data-action='field-dictation-stop']"))
  await page.waitForFunction(() => {
    const iframe = document.querySelector<HTMLIFrameElement>(".kernel-browser-page iframe[data-mirror-visible]")
    return iframe?.contentDocument?.querySelector<HTMLInputElement>("#controlled")?.value === "TAG: CHARIOX"
  }, null, { timeout: 10000 })
  const realControlled = await readRealNode("controlled")
  assert.equal(realControlled.value, "TAG: CHARIOX", "Real page-script-controlled input received trusted input and applied its script state")
  const trustedEvents = await targetPage.evaluate(() => (window as unknown as { __controlledEvents: Array<{ trusted: boolean; value: string }> }).__controlledEvents)
  assert.ok(trustedEvents.length > 0 && trustedEvents.every(e => e.trusted === true), "Controlled input saw only trusted input events")

  // 4. Field disappears while listening: words do NOT enter another field and are preserved in DictationBanner!
  await page.evaluate(() => { (globalThis as unknown as { __setNextDictationWords: (w: string) => void }).__setNextDictationWords("never lost") })
  await mirrorFrame.locator("#vanish").evaluate(el => { const i = el as HTMLInputElement; i.focus(); i.setSelectionRange(5, 5) })
  await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
  await tapElement(page, searchMicKey)
  await page.locator("[data-dictation-inline='listening']").waitFor({ timeout: 10000 })
  await page.waitForFunction(() => (globalThis as Record<string, unknown>).__recorderActive === true, null, { timeout: 10000 })
  await page.evaluate(() => {
    (globalThis as unknown as { __pushMirrorDelta: (ops: unknown[]) => void }).__pushMirrorDelta([{ op: "children", id: "n5", children: ["n6", "n7", "n8", "n9", "n11", "n18"], nodes: [] }])
  })
  await page.waitForTimeout(60)
  await tapElement(page, page.locator("[data-action='field-dictation-stop']"))
  await page.locator("[data-phone-field-dictation] [data-dictation-problem]").waitFor({ timeout: 10000 })
  const lostText = await page.locator("[data-phone-field-dictation] [data-dictation-problem]").textContent()
  assert.match(lostText ?? "", /never lost/, "Gone field preserves dictated words in DictationBanner")
  assert.equal(await page.locator("[data-action='copy-dictated-words']").count(), 1, "Gone field banner offers Copy button")
  if (shotDir) await page.screenshot({ path: join(shotDir, "4-field-gone-banner-light.png") })
  await tapElement(page, page.locator("[data-action='dismiss-dictation-error']"))

  // 5. Email field keeps @ directly on alpha row; Password field has NO microphone.
  await mirrorFrame.locator("#email").evaluate(el => { (el as HTMLInputElement).focus() })
  await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
  assert.equal(await searchMicKey.getAttribute("data-dictate-key"), "at", "Email input shows @ directly on alpha row")
  assert.equal((await searchMicKey.textContent())?.trim(), "@")
  await page.waitForTimeout(320)
  if (shotDir) await page.screenshot({ path: join(shotDir, "5-email-at-key-light.png") })
  await tapElement(page, searchMicKey)
  await page.waitForFunction(() => {
    const iframe = document.querySelector<HTMLIFrameElement>(".kernel-browser-page iframe[data-mirror-visible]")
    const val = iframe?.contentDocument?.querySelector<HTMLInputElement>("#email")?.value ?? ""
    return val.includes("@") && val.includes("alice")
  }, null, { timeout: 10000 })

  // 5b. Mirror2 Browser page password input (travels as type="text" chariox-password="1") has NO microphone,
  // a delayed kernel focus answer (>200 ms over a relay) keeps focus and the 123 layer instead of jumping back to #email,
  // dynamic chariox-password attr toggle updates the focused keyboard key live WITHOUT resetting 123 layer or reopening a closed keyboard,
  // and unchanged type attr re-sets do not reset keyboard layer or reopen during dictation.
  await page.evaluate(() => {
    const g = globalThis as unknown as { __passwordFocusDelayMs?: number; __passwordFocusDelivered?: boolean; __passwordFocusEvents?: string[] }
    g.__passwordFocusDelayMs = 350
    g.__passwordFocusDelivered = false
    g.__passwordFocusEvents = []
    const idoc = document.querySelector<HTMLIFrameElement>(".kernel-browser-page iframe[data-mirror-visible]")?.contentDocument
    idoc?.addEventListener("focusin", e => {
      const id = (e.target as HTMLElement | null)?.id
      if (id) g.__passwordFocusEvents?.push(id)
    }, true)
  })
  await mirrorFrame.locator("#mirror-password").evaluate(el => { (el as HTMLInputElement).focus() })
  await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
  assert.equal(await searchMicKey.getAttribute("data-dictate-key"), "at", "Mirror2 password input shows @ instead of mic")
  assert.equal(await searchMicKey.locator("svg").count(), 0, "Mirror2 password input renders no mic icon")
  // Switch to 123 symbols layer while the kernel's focus packet is still in flight (350 ms), wait for it to arrive,
  // then re-set unchanged type="text" and toggle chariox-password: must stay on 123 layer throughout!
  await tapElement(page, page.locator('[data-key-action="mode-symbols"]'))
  await page.locator('[data-key-value="1"]').waitFor({ state: "visible", timeout: 10000 })
  await page.waitForFunction(() => (globalThis as unknown as { __passwordFocusDelivered?: boolean }).__passwordFocusDelivered === true, null, { timeout: 10000 })
  await page.evaluate(() => { (globalThis as unknown as { __passwordFocusDelayMs?: number }).__passwordFocusDelayMs = 0 })
  const passwordFocusEvents = await page.evaluate(() => (globalThis as unknown as { __passwordFocusEvents?: string[] }).__passwordFocusEvents ?? [])
  assert.equal(passwordFocusEvents.includes("email"), false, "Delayed kernel focus answer must not snap focus back to #email")
  assert.equal(await page.locator('[data-key-value="1"]').isVisible(), true, "Delayed kernel focus answer keeps 123 layer instead of resetting to letters")
  await page.evaluate(() => {
    (globalThis as unknown as { __pushMirrorDelta: (ops: unknown[], extra?: Record<string, unknown>) => void }).__pushMirrorDelta([{ op: "attr", id: "n18", name: "type", value: "text" }], { focused: "n18" })
  })
  await page.waitForTimeout(80)
  assert.equal(await page.locator('[data-key-value="1"]').isVisible(), true, "Re-setting unchanged type attr keeps 123 layer instead of resetting to letters")
  await page.evaluate(() => {
    (globalThis as unknown as { __pushMirrorDelta: (ops: unknown[], extra?: Record<string, unknown>) => void }).__pushMirrorDelta([{ op: "attr", id: "n18", name: "chariox-password", value: null }], { focused: "n18" })
  })
  await page.waitForTimeout(80)
  assert.equal(await page.locator('[data-key-value="1"]').isVisible(), true, "chariox-password toggle refreshes key in place without resetting 123 layer")
  await tapElement(page, page.locator('[data-key-action="mode-alpha"]'))
  await page.waitForFunction(() => document.querySelector('[data-key-action="dictate"]')?.getAttribute("data-dictate-key") === "dictate", null, { timeout: 10000 })
  await page.evaluate(() => {
    (globalThis as unknown as { __pushMirrorDelta: (ops: unknown[], extra?: Record<string, unknown>) => void }).__pushMirrorDelta([{ op: "attr", id: "n18", name: "chariox-password", value: "1" }], { focused: "n18" })
  })
  await page.waitForFunction(() => document.querySelector('[data-key-action="dictate"]')?.getAttribute("data-dictate-key") === "at", null, { timeout: 10000 })

  // 5c. P2 review checks on #empty:
  // (i) unchanged type="search" attr during dictation does NOT reopen the closed keyboard;
  // (ii) leaving #empty and focusing back into the SAME #empty element while listening still commits final words;
  // (iii) spellcheck="false" (smartTextDisabled=true) still inserts a leading space before dictated words!
  await targetPage.locator("#empty").evaluate(el => { const i = el as HTMLInputElement; i.value = "cats"; i.setSelectionRange(4, 4) })
  await page.evaluate(() => {
    (globalThis as unknown as { __pushMirrorDelta: (ops: unknown[], extra?: Record<string, unknown>) => void }).__pushMirrorDelta([
      { op: "attr", id: "n7", name: "spellcheck", value: "false" },
      { op: "form", id: "n7", form: { value: "cats", selection_start: 4, selection_end: 4 } },
    ], { focused: "n7" })
  })
  await mirrorFrame.locator("#empty").evaluate(el => { const i = el as HTMLInputElement; i.focus(); i.setSelectionRange(4, 4) })
  await focusRealNode("empty", 4, 4)
  await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
  await page.evaluate(() => { (globalThis as unknown as { __setNextDictationWords: (w: string) => void }).__setNextDictationWords("and dogs") })
  await tapElement(page, searchMicKey)
  await page.locator("[data-dictation-inline='listening']").waitFor({ timeout: 10000 })
  await page.locator("[data-phone-keyboard][hidden]").waitFor({ state: "attached", timeout: 10000 })
  // Re-set unchanged type="search" while dictating -> keyboard must stay hidden!
  await page.evaluate(() => {
    (globalThis as unknown as { __pushMirrorDelta: (ops: unknown[], extra?: Record<string, unknown>) => void }).__pushMirrorDelta([{ op: "attr", id: "n7", name: "type", value: "search" }], { focused: "n7" })
  })
  await page.waitForTimeout(80)
  assert.equal(await page.locator("[data-phone-keyboard][hidden]").count(), 1, "Unchanged type attr during dictation must NOT reopen the keyboard")
  // Leave #empty and focus back into the same #empty element while listening -> isFocused compares element, so words still commit!
  await mirrorFrame.locator("#search").evaluate(el => { (el as HTMLInputElement).focus() })
  await page.waitForTimeout(40)
  await mirrorFrame.locator("#empty").evaluate(el => { const i = el as HTMLInputElement; i.focus(); i.setSelectionRange(4, 4) })
  await focusRealNode("empty", 4, 4)
  await page.waitForTimeout(40)
  await tapElement(page, page.locator("[data-action='field-dictation-stop']"))
  await page.waitForFunction(() => {
    const iframe = document.querySelector<HTMLIFrameElement>(".kernel-browser-page iframe[data-mirror-visible]")
    return iframe?.contentDocument?.querySelector<HTMLInputElement>("#empty")?.value === "cats and dogs"
  }, null, { timeout: 10000 })
  assert.equal((await readRealNode("empty")).value, "cats and dogs", "spellcheck=false field spaces dictated words and refocusing the same element stays valid")
  await page.evaluate(() => {
    (globalThis as unknown as { __pushMirrorDelta: (ops: unknown[], extra?: Record<string, unknown>) => void }).__pushMirrorDelta([{ op: "attr", id: "n7", name: "spellcheck", value: null }], { focused: "n7" })
  })

  // 5d. P2 review check: dictate into #empty, let parent focus fall to body while listening, press Stop,
  // tap Prompt bar (keyboard opens for Prompt bar), then tap the SAME #empty field again -> keyboard MUST switch
  // back to #empty so the next typed key goes into #empty, NOT the Prompt bar!
  const promptBefore5d = await promptInput.inputValue()
  await mirrorFrame.locator("#empty").evaluate(el => { const i = el as HTMLInputElement; i.focus(); i.setSelectionRange(i.value.length, i.value.length) })
  await focusRealNode("empty", 13, 13)
  await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
  await page.evaluate(() => { (globalThis as unknown as { __setNextDictationWords: (w: string) => void }).__setNextDictationWords("again") })
  await tapElement(page, searchMicKey)
  await page.locator("[data-dictation-inline='listening']").waitFor({ timeout: 10000 })
  await page.locator("[data-phone-keyboard][hidden]").waitFor({ state: "attached", timeout: 10000 })
  // Tap empty part of the Chariox screen so parent focus falls to body while listening.
  await page.touchscreen.tap(195, 16)
  await page.waitForTimeout(40)
  await tapElement(page, page.locator("[data-action='field-dictation-stop']"))
  await page.waitForFunction(() => {
    const iframe = document.querySelector<HTMLIFrameElement>(".kernel-browser-page iframe[data-mirror-visible]")
    return iframe?.contentDocument?.querySelector<HTMLInputElement>("#empty")?.value === "cats and dogs again"
  }, null, { timeout: 10000 })
  // Now tap Prompt bar -> keyboard targets Prompt bar.
  await tapElement(page, promptInput)
  await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
  assert.equal(await page.locator("[data-phone-keyboard]").getAttribute("data-kbd-target"), "field", "Keyboard switches to Prompt bar")
  // Now tap the SAME #empty page field again -> keyboard must switch back from Prompt bar to #empty!
  await tapElement(page, mirrorFrame.locator("#empty"))
  await page.waitForFunction(() => document.querySelector("[data-phone-keyboard]")?.getAttribute("data-kbd-target") === "browser", null, { timeout: 10000 })
  await tapElement(page, page.locator('[data-key-value="x"]'))
  await page.waitForFunction(() => {
    const iframe = document.querySelector<HTMLIFrameElement>(".kernel-browser-page iframe[data-mirror-visible]")
    return (iframe?.contentDocument?.querySelector<HTMLInputElement>("#empty")?.value ?? "").includes("x")
  }, null, { timeout: 10000 })
  assert.equal(await promptInput.inputValue(), promptBefore5d, "Typing after returning from Prompt bar to same Browser field must NOT go into Prompt bar")

  await page.evaluate(() => { (globalThis as unknown as { __mountPasswordProbe: () => void }).__mountPasswordProbe() })
  await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
  assert.equal(await searchMicKey.getAttribute("data-dictate-key"), "at", "Password input has NO microphone on keyboard")
  assert.equal(await searchMicKey.locator("svg").count(), 0, "Password input renders no mic icon")
  assert.equal(await page.locator("[data-action='field-dictation-mic']").count(), 0, "Password input has no floating Dictate pill")
  await tapElement(page, searchMicKey)
  assert.equal(await page.locator("#chariox-password-probe").inputValue(), "pw@", "Tapping @ on password field types @ without opening dictation")
  await page.evaluate(() => { (globalThis as unknown as { __unmountPasswordProbe: () => void }).__unmountPasswordProbe() })

  // 6. Browser address box: dictates into address box (not prompt bar) AND @ stays reachable via 123 symbols.
  await page.evaluate(() => { (globalThis as unknown as { __setNextDictationWords: (w: string) => void }).__setNextDictationWords("youtube music") })
  await page.locator(".phone-browser-url-blob").click()
  const omnibox = page.locator(".kernel-browser-omnibox")
  await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
  assert.equal(await searchMicKey.getAttribute("data-dictate-key"), "dictate", "Address box shows mic key")
  await page.waitForTimeout(50)
  await omnibox.evaluate(el => {
    const input = el as HTMLInputElement
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set
    set?.call(input, "me")
    input.setSelectionRange(2, 2)
    input.dispatchEvent(new Event("input", { bubbles: true }))
  })
  await tapElement(page, page.locator('[data-key-action="mode-symbols"]'))
  await tapElement(page, page.locator('[data-key-value="@"]'))
  assert.equal(await omnibox.inputValue(), "me@", "@ stays reachable in Browser address box via 123 symbols")
  await tapElement(page, page.locator('[data-key-action="mode-alpha"]'))
  await tapElement(page, searchMicKey)
  await page.locator("[data-dictation-inline='listening']").waitFor({ timeout: 10000 })
  await page.waitForFunction(() => (globalThis as Record<string, unknown>).__recorderActive === true, null, { timeout: 10000 })
  await tapElement(page, page.locator("[data-action='field-dictation-stop']"))
  await page.waitForFunction(() => document.querySelector<HTMLInputElement>(".kernel-browser-omnibox")?.value === "me@ youtube music", null, { timeout: 10000 })
  assert.equal(await promptInput.inputValue(), "open youtube", "Prompt bar text was NOT modified by address box dictation")

  // 7. Dark theme full flow (empty, suggestion + mic, listening, dictated text) + Video/Canvas trusted sink.
  if (shotDir) {
    await page.evaluate(() => (globalThis as unknown as { __setTheme: (t: string) => void }).__setTheme("dark"))
    await targetPage.locator("#empty").evaluate(el => { const i = el as HTMLInputElement; i.value = ""; i.setSelectionRange(0, 0) })
    await mirrorFrame.locator("#empty").evaluate(el => { const i = el as HTMLInputElement; i.value = ""; i.focus(); i.setSelectionRange(0, 0) })
    await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
    await page.waitForTimeout(340)
    const darkEmptyMicBox = await searchMicKey.boundingBox()
    assert.ok(darkEmptyMicBox && darkEmptyMicBox.y >= 0 && darkEmptyMicBox.y + darkEmptyMicBox.height <= 844, "Dark theme empty field shows full mic key")
    await page.screenshot({ path: join(shotDir, "6a-empty-field-dark.png") })

    await tapElement(page, page.locator('[data-key-value="w"]'))
    await tapElement(page, page.locator('[data-key-value="o"]'))
    await tapElement(page, page.locator('[data-key-value="u"]'))
    await page.locator("[data-kbd-suggestion]").first().waitFor({ timeout: 10000 })
    const darkSugMicBox = await searchMicKey.boundingBox()
    assert.ok(darkSugMicBox && darkSugMicBox.y >= 0 && darkSugMicBox.y + darkSugMicBox.height <= 844, "Dark theme suggestion state keeps full mic key")
    await page.screenshot({ path: join(shotDir, "6b-suggestion-mic-dark.png") })

    await page.evaluate(() => { (globalThis as unknown as { __setNextDictationWords: (w: string) => void }).__setNextDictationWords("hyvää yötä") })
    await mirrorFrame.locator("#search").evaluate(el => { const i = el as HTMLInputElement; i.focus(); i.setSelectionRange(i.value.length, i.value.length) })
    await focusRealNode("search", 17, 17)
    await page.waitForTimeout(120)
    await tapElement(page, searchMicKey)
    await page.locator("[data-dictation-inline='listening']").waitFor({ timeout: 10000 })
    await page.waitForFunction(() => (globalThis as Record<string, unknown>).__recorderActive === true, null, { timeout: 10000 })
    await page.waitForTimeout(340)
    await page.screenshot({ path: join(shotDir, "6c-listening-row-dark.png") })

    await tapElement(page, page.locator("[data-action='field-dictation-stop']"))
    await page.waitForFunction(() => {
      const iframe = document.querySelector<HTMLIFrameElement>(".kernel-browser-page iframe[data-mirror-visible]")
      return iframe?.contentDocument?.querySelector<HTMLInputElement>("#search")?.value === "hello there world hyvää yötä"
    }, null, { timeout: 10000 })
    const realSearchUtf8 = await readRealNode("search")
    assert.equal(realSearchUtf8.value, "hello there world hyvää yötä", "Real Chromium page search input received dictated UTF-8 ä and ö")
    await page.waitForTimeout(120)
    await page.screenshot({ path: join(shotDir, "6d-dictated-dark.png") })
  }
  await page.evaluate(() => {
    const g = globalThis as unknown as { __setNextDictationWords: (w: string) => void; __mountCanvasTest: () => void }
    g.__setNextDictationWords("canvas hyvää öötä")
    g.__mountCanvasTest()
  })
  await page.locator("[data-phone-keyboard]:not([hidden])").waitFor({ timeout: 10000 })
  assert.equal(await searchMicKey.getAttribute("data-dictate-key"), "dictate", "Canvas sink shows mic key")
  await tapElement(page, searchMicKey)
  await page.locator("[data-dictation-inline='listening']").waitFor({ timeout: 10000 })
  await page.waitForFunction(() => (globalThis as Record<string, unknown>).__recorderActive === true, null, { timeout: 10000 })
  await tapElement(page, page.locator("[data-action='field-dictation-stop']"))
  await page.waitForFunction(() => {
    const sent = (globalThis as unknown as { __canvasSent?: unknown[] }).__canvasSent
    return Array.isArray(sent) && sent.length === 1
  }, null, { timeout: 10000 })
  const canvasSent = await page.evaluate(() => {
    const g = globalThis as unknown as { __canvasSent: unknown[]; __unmountCanvasTest: () => void }
    const out = g.__canvasSent
    g.__unmountCanvasTest()
    return out
  })
  assert.deepEqual(canvasSent, [{ kind: "text", text: "canvas hyvää öötä" }], "Canvas dictation delivers trusted BrowserKeyboardTarget UTF-8 text including ä and ö")
})
