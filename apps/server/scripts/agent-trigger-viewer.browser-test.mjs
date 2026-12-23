// Served viewer regression: real gateway/client and bundle, protocol-shaped kernel replies.
// Run after `pnpm --filter @chariox/server build`, with PLAYWRIGHT_MODULE pointing to an installed playwright-core.
import assert from "node:assert/strict"
import { mkdir } from "node:fs/promises"
import path from "node:path"
import test from "node:test"
import { AgentTriggerClient } from "@chariox/agent-trigger-gateway"
import { buildAgentTriggerServer } from "@chariox/agent-trigger-gateway/server"

assert.ok(process.env.PLAYWRIGHT_MODULE, "set PLAYWRIGHT_MODULE to an installed module")
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE)
const firstPng = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAFklEQVR4nGP8z8DAwMDAxMDAwMDAAAANHQEDasKb6QAAAABJRU5ErkJggg==", "base64")
const revisedPng = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aX1cAAAAASUVORK5CYII=", "base64")
const turn = n => ({ position: n, prompt_id: `prompt-${n}`, input: { prompt: `Draw chart ${n}` }, sent_at_ms: n * 10, state: "done", finished_at_ms: n * 10 + 1, answered_elsewhere: false, not_confirmed: false, new_conversation: false,
  answers: [{ text: `Chart ${n}:\n\n![cost](charts/cost.png)`, at_ms: n * 10 + 1 }], images: ["charts/cost.png"] })

async function fixture() {
  let png = firstPng, turns = [turn(1)], notify = () => {}, reads = 0, takesVisitors = true
  const kernel = {
    async send(request) {
      if (request.ReadAgentTriggerHttpOptions) return { AgentTriggerHttpOptionsRead: { enabled: true, options: { route: "/", methods: ["GET", "POST"], parser: { kind: "json" }, mode: "async" } } }
      if (request.OpenAgentTriggerVisitor) return { AgentTriggerVisitorOpened: { visitor: "known.visitor" } }
      if (request.ReadAgentTriggerTranscript) return { AgentTriggerTranscript: { page: { ingress_id: "chart", agent_id: "agent", agent_alias: "Chart agent", enabled: true, online: true, takes_visitors: takesVisitors, turns: request.ReadAgentTriggerTranscript.visitor === "known.visitor" ? turns : [], next_before: null } } }
      if (request.ReadAgentTriggerPicture) {
        assert.equal(request.ReadAgentTriggerPicture.visitor, "known.visitor")
        assert.equal(request.ReadAgentTriggerPicture.image, 0)
        reads++
        return { WorkspaceFileContent: { content: { content_base64: png.toString("base64"), truncated: false, size_bytes: png.length } } }
      }
      throw Error("unexpected request")
    },
    onKernelEvent(callback) { notify = callback; return () => {} },
    async subscribeToKernelEvents() {}, async close() {},
  }
  const app = await buildAgentTriggerServer(new AgentTriggerClient("session", "trigger", kernel), "127.0.0.1")
  const origin = await app.listen({ host: "127.0.0.1", port: 0 })
  return { app, origin, get reads() { return reads }, startOver() { turns = [...turns, { ...turn(2), new_conversation: true }]; notify({ event: "session_snapshot" }) },
    refuseVisitors() { takesVisitors = false; notify({ event: "session_snapshot" }) }, refresh() { notify({ event: "session_snapshot" }) }, revise() { png = revisedPng; turns = [...turns, turn(2)]; notify({ event: "assistant_message_completed" }) },
    stream() { turns = [...turns, { ...turn(3), state: "working", finished_at_ms: null, answers: [{ text: "Drawing", at_ms: 31 }], images: [] }]; notify({ event: "session_snapshot" }) } }
}
async function withViewer(fn, name) {
  const f = await fixture()
  let browser
  try {
    browser = await chromium.launch({ executablePath: process.env.CHROME_PATH ?? "/opt/google/chrome/chrome", args: ["--no-sandbox", "--disable-dev-shm-usage"] })
    const page = await browser.newPage()
    page.setDefaultTimeout(5_000)
    await page.addInitScript(() => {
      window.revokedImages = []
      const revoke = URL.revokeObjectURL.bind(URL)
      URL.revokeObjectURL = src => { window.revokedImages.push(src); revoke(src) }
    })
    await page.goto(`${f.origin}/chart/`)
    try { await fn(f, page) } finally {
      if (process.env.CHARIOX_VIEWER_EVIDENCE) {
        await mkdir(process.env.CHARIOX_VIEWER_EVIDENCE, { recursive: true })
        await page.screenshot({ path: path.join(process.env.CHARIOX_VIEWER_EVIDENCE, `${name}.png`) })
      }
    }
  } finally { await browser?.close(); await f.app.close() }
}

test("a protocol-shaped session loads a workspace PNG through the served conversation viewer", () => withViewer(async (f, page) => {
  await page.waitForFunction(() => document.querySelector('[data-md-image="workspace"] img')?.naturalWidth === 2)
  assert.equal(f.reads, 1)
}, "workspace-image"))


test("redraws share a picture, and a second completed reply reloads its changed bytes and releases the old blob", () => withViewer(async (f, page) => {
  await page.waitForFunction(() => document.querySelector('[data-md-image="workspace"] img')?.naturalWidth === 2)
  const original = await page.locator('[data-md-image="workspace"] img').getAttribute("src")
  f.refresh()
  await page.waitForTimeout(500)
  assert.equal(f.reads, 1, "an unchanged snapshot reuses the picture")
  f.revise()
  await page.waitForFunction(() => {
    const images = [...document.querySelectorAll('[data-md-image="workspace"] img')]
    return images.length === 2 && images.every(image => image.complete && image.naturalWidth === 1)
  }, null, { timeout: 5_000 })
  assert.equal(f.reads, 2, "both replies share one fresh read")
  assert.deepEqual(await page.evaluate(() => window.revokedImages), [original])
}, "revised-image"))

test("row 1855: a running answer shows live, and the page's script cannot read the visitor's value", () => withViewer(async (f, page) => {
  f.stream()
  await page.waitForFunction(() => /Drawing/.test(document.querySelector("#conversation").innerText) && document.querySelector("#status").textContent === "working")
  assert.equal(await page.evaluate(() => (document.cookie + document.documentElement.outerHTML).includes("known.visitor")), false)
  assert.equal((await page.context().cookies(`${f.origin}/chart/`))[0].httpOnly, true)
}, "live-answer"))

test("row 1860: the page says where a new conversation starts, and closes its message box when the agent answers no visitor", () => withViewer(async (f, page) => {
  assert.equal(await page.locator("#prompt").isDisabled(), false)
  assert.equal(await page.locator("#offline-hint").isVisible(), false)
  f.startOver()
  await page.waitForFunction(() => /Chart 1:[^]*A new conversation starts here\. The agent does not know the messages above\.[^]*Draw chart 2/.test(document.querySelector("#conversation").innerText))
  f.refuseVisitors()
  await page.getByText("This page takes no messages. Its owner sees why in the agent's HTTP trigger menu.").waitFor()
  assert.equal(await page.locator("#prompt").isDisabled(), true)
  assert.equal(await page.locator("#send").isDisabled(), true)
}, "visitors-refused"))
