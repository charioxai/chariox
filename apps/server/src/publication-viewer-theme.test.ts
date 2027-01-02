// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"
import test from "node:test"
import Fastify from "fastify"
import { buildServer } from "./index.js"
import { baseConfig } from "./index.test-support.js"
import type { WorkflowPublicationConfig, WorkflowRun } from "./publication-types.js"
import { collectPublicationTraceEvents, createPublicationTraceStreamState } from "./publication-trace-events.js"
import {
  installPublicationViewerRoutes,
  PUBLICATION_VIEWER_FORM_INVOKE_PATH,
  publicationViewerPage,
} from "./publication-viewer.js"
import { isTerminalWorkflowRunStatus } from "./workflow-run-status.js"

const samplePublication: WorkflowPublicationConfig = {
  ...baseConfig,
  publication_id: "pub-theme-check",
  workflow_name: "Release Brief",
  route: "/run/*",
  methods: ["GET", "POST"],
  transport: "human_http",
  trace_exposure: {
    nodes: {
      researcher: ["user_prompt", "tool_use", "output_summary"],
      editor: ["output_summary"],
    },
  },
  trace_context: {
    nodes: {
      researcher: { node_id: "researcher", node_label: "Researcher", agent_alias: "researcher" },
      editor: { node_id: "editor", node_label: "Editor", agent_alias: "editor" },
    },
  },
}

const completedRun: WorkflowRun = {
  id: "run-complete-1",
  status: "Completed",
  created_at_ms: 1798560000000,
  invocation_prompt: "Prepare a concise v0.1.4 release brief.",
  final_output: { message: "Release Brief — v0.1.4\n\nAll checks passed." },
  node_runs: [
    {
      id: "nr-1",
      node_id: "researcher",
      agent_id: "agent-researcher",
      status: "Completed",
      completed_at_ms: 1798560004000,
      summary: "Collected merged UI updates and verified desktop and phone screenshots.",
      turn_envelope: {
        runtime_tool_calls: [
          { tool_name: "read_file", arguments_json: "{}", ok: true, timestamp_ms: 1798560002000 },
        ],
      },
    },
    {
      id: "nr-2",
      node_id: "editor",
      agent_id: "agent-editor",
      status: "Completed",
      completed_at_ms: 1798560007000,
      summary: "Edited the brief for clarity and brevity.",
    },
  ],
}

const runningRun: WorkflowRun = {
  id: "run-active-1",
  status: "Running",
  created_at_ms: 1798560000000,
  invocation_prompt: "Prepare a concise v0.1.4 release brief.",
  node_runs: [
    {
      id: "nr-1",
      node_id: "researcher",
      agent_id: "agent-researcher",
      status: "Running",
      turn_envelope: {
        runtime_tool_calls: [
          { tool_name: "read_file", arguments_json: "{}", ok: true, timestamp_ms: 1798560002000 },
        ],
      },
    },
  ],
}

const failedRun: WorkflowRun = {
  id: "run-failed-1",
  status: "Failed",
  created_at_ms: 1798560000000,
  invocation_prompt: "Prepare a concise v0.1.4 release brief.",
  node_runs: [],
}

function extractStyle(html: string): string {
  const match = html.match(/<style>([\s\S]*?)<\/style>/)
  assert.ok(match, "publication viewer page must include a <style> block")
  return match[1]!
}

function stripRootBlocks(css: string): string {
  return css
    .replace(/@media\s*\(prefers-color-scheme:\s*dark\)\s*\{\s*:root[^{]*\{[^}]*\}\s*\}/g, "")
    .replace(/:root[^{]*\{[^}]*\}/g, "")
    .replace(/@font-face\s*\{[^}]*\}/g, "")
}

test("row 3043: publication viewer uses Chariox light/dark tokens, Instrument Sans, two type sizes, workflow name, and no redundant status/jargon", () => {
  const html = publicationViewerPage(samplePublication, { result: { accepted: true, workflow_run: completedRun } })
  const css = extractStyle(html)

  // Title uses workflow's own name; no meaningless eyebrows or internal jargon.
  assert.match(html, /<title>Release Brief<\/title>/)
  assert.match(html, /<h1>Release Brief<\/h1>/)
  for (const unwanted of ["Workflow public view", "Live detail", "Workflow Run", ">Traces<", "3 traces", "1 trace", "id=\"trace-status\"", "<footer>"]) {
    assert.ok(!html.includes(unwanted), `unwanted copy or chrome "${unwanted}" must not appear`)
  }

  // Tokens and schemes.
  assert.match(css, /color-scheme:\s*light dark\b/)
  assert.match(css, /--paper:\s*#f8f7ef\b/i)
  assert.match(css, /--panel:\s*#fffef5\b/i)
  assert.match(css, /--desktop:\s*#ffffeb\b/i)
  assert.match(css, /--ink:\s*#25211f\b/i)
  assert.match(css, /--action-fill:\s*#25211f\b/i)
  assert.match(css, /@media\s*\(prefers-color-scheme:\s*dark\)/)
  assert.match(css, /--paper:\s*#181825\b/i)
  assert.match(css, /--panel:\s*#242438\b/i)
  assert.match(css, /--desktop:\s*#11111b\b/i)
  assert.match(css, /--ink:\s*#cdd6f4\b/i)
  assert.match(css, /--action-fill:\s*#cba6f7\b/i)

  // Self-hosted Instrument Sans (never external hosts) and UI font on body.
  assert.match(css, /--ui-font:\s*"Instrument Sans"/)
  assert.match(css, /@font-face\s*\{[^}]*font-family:\s*"Instrument Sans"[^}]*\/\.well-known\/chariox\/publication\/viewer\/fonts\//)
  assert.doesNotMatch(css, /https?:\/\//i)
  assert.match(css, /body\s*\{[^}]*font-family:\s*var\(--ui-font\)/)

  // Announced Instrument Sans @font-face weight and files must match packages/ui-shell/src/terminal-os/fonts.ts (shellFontFaceSpecs)
  // so static weight-400 woff2 files are not misdeclared as a 400-700 variable range (which suppresses bold headings).
  const shellFontsSource = readFileSync(
    fileURLToPath(new URL("../../../packages/ui-shell/src/terminal-os/fonts.ts", import.meta.url)),
    "utf8",
  )
  const fileConsts = new Map<string, string>()
  for (const m of shellFontsSource.matchAll(/(\w+):\s*"([^"]+\.(?:woff2|ttf))"/g)) {
    fileConsts.set(m[1]!, m[2]!)
  }
  const expectedShellWeights = new Map<string, string>()
  for (const m of shellFontsSource.matchAll(
    /\{\s*family:\s*"Instrument Sans",\s*file:\s*shellFontFiles\.(\w+)[^}]*weight:\s*(\d+)/g,
  )) {
    const file = fileConsts.get(m[1]!)
    assert.ok(file, `unknown shellFontFiles key ${m[1]}`)
    expectedShellWeights.set(file, m[2]!)
  }
  assert.equal(expectedShellWeights.size, 2, "shellFontFaceSpecs must declare both Instrument Sans faces")
  const viewerFaces = [...css.matchAll(/@font-face\s*\{([^}]+)\}/g)].map(m => m[1]!)
  assert.equal(viewerFaces.length, expectedShellWeights.size)
  for (const face of viewerFaces) {
    const fileMatch = face.match(/\/\.well-known\/chariox\/publication\/viewer\/fonts\/([^")]+)/)
    const weightMatch = face.match(/font-weight:\s*([^;]+);/)
    assert.ok(fileMatch && weightMatch, `@font-face must declare url and font-weight: ${face}`)
    const expectedWeight = expectedShellWeights.get(fileMatch[1]!)
    assert.ok(expectedWeight, `unexpected viewer font file ${fileMatch[1]}`)
    assert.equal(
      weightMatch[1]!.trim(),
      expectedWeight,
      `viewer @font-face weight for ${fileMatch[1]} must match shellFontFaceSpecs (${expectedWeight}), got ${weightMatch[1]!.trim()}`,
    )
  }

  // No legacy dark/orange literals, no raw hex colours outside :root, only --ui-text and --ui-text-small.
  for (const legacy of ["#0c0e0d", "#111411", "#a95f39", "#f39a62", "#a55d37"]) {
    assert.ok(!css.toLowerCase().includes(legacy), `legacy colour ${legacy} must be removed`)
  }
  const components = stripRootBlocks(css)
  const rawHex = components.match(/#[0-9a-f]{3,8}\b/gi) ?? []
  assert.deepEqual(rawHex, [], `component rules must read tokens instead of raw hex colours: ${rawHex.join(", ")}`)

  const fontSizes = [...components.matchAll(/font-size\s*:\s*([^;}\n]+)/gi)].map(m => m[1]!.trim())
  for (const size of fontSizes) {
    assert.ok(
      size === "var(--ui-text)" || size === "var(--ui-text-small)" || size === "inherit",
      `every component font-size must use --ui-text or --ui-text-small (got "${size}")`,
    )
  }
  assert.equal([...components.matchAll(/\bfont\s*:\s*[^;}\n]*\b\d+px\b/gi)].length, 0)
  assert.doesNotMatch(html, /includes\(['"](?:fail|error|usage)['"]\)/, "viewer must classify exact kernel statuses, not match substrings")
})

test("row 3043: every kernel WorkflowRunStatus variant is explicitly sorted into active, done, or error (Stopped is no error)", async () => {
  const rustPath = fileURLToPath(new URL("../../../apps/kernel/base/src/session/workflow_turns.rs", import.meta.url))
  const rust = readFileSync(rustPath, "utf8")
  const enumBlock = rust.match(/pub enum WorkflowRunStatus\s*\{([^}]*)\}/)
  assert.ok(enumBlock, "WorkflowRunStatus enum must exist in workflow_turns.rs")
  const kernelStatuses = enumBlock[1]!
    .split("\n")
    .map(line => line.replace(/\/\/.*/, "").trim().replace(/,$/, ""))
    .filter(Boolean)
    .map(name => name.toLowerCase())

  const statusModule = await import("./workflow-run-status.js") as Record<string, unknown>
  const statusClasses = statusModule.WORKFLOW_RUN_STATUS_CLASSES as Record<string, string> | undefined
  assert.ok(statusClasses && typeof statusClasses === "object", "workflow-run-status.ts must export WORKFLOW_RUN_STATUS_CLASSES")
  const classes = statusClasses as Record<string, string>

  // Fails RED if a new WorkflowRunStatus variant is added in Rust without sorting it here.
  assert.deepEqual(
    Object.keys(classes).sort(),
    [...kernelStatuses].sort(),
    "WORKFLOW_RUN_STATUS_CLASSES must match every kernel WorkflowRunStatus variant",
  )
  for (const status of kernelStatuses) {
    const kind = classes[status]
    assert.ok(kind === "active" || kind === "done" || kind === "error", `unexpected class "${kind}" for "${status}"`)
    assert.equal(isTerminalWorkflowRunStatus(status), kind !== "active")
  }
  assert.equal(classes.stopped, "done", "a stopped run is no error")
  assert.equal(classes.completed, "done")
  assert.equal(classes.failed, "error")
})

test("row 3043: send failures (413, 429, no connection, 500) show plain actionable sentences and keep text and files in the form, and Stopped is no error", async t => {
  const chromePath = [
    process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE,
    process.env.CHROME_PATH,
    "/opt/google/chrome/chrome",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
  ].find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))
  const playwrightPath = new URL("../../../packages/ui-shell/node_modules/playwright-core/index.mjs", import.meta.url)
  if (!chromePath || !existsSync(playwrightPath)) return

  let currentRun: WorkflowRun = completedRun
  let postStatus = 413
  const app = Fastify()
  installPublicationViewerRoutes(app, samplePublication)
  app.get("/.well-known/chariox/publication/status", async () => ({
    latest_run: currentRun,
    latest_traces: collectPublicationTraceEvents(samplePublication, currentRun, createPublicationTraceStreamState()),
  }))
  app.post(PUBLICATION_VIEWER_FORM_INVOKE_PATH, async (_req, reply) => {
    reply.code(postStatus)
    return { error: "internal detail should not leak" }
  })
  t.after(() => app.close())

  const address = await app.listen({ host: "127.0.0.1", port: 0 })
  const { chromium } = await import(playwrightPath.href)
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const context = await browser.newContext({ colorScheme: "light", viewport: { width: 1440, height: 900 } })
  const page = await context.newPage()
  t.after(() => context.close())

  // 1. Stopped run is no error.
  currentRun = { id: "run-stopped-1", status: "Stopped", created_at_ms: 1798560000000, node_runs: [] }
  await page.goto(`${address}/`, { waitUntil: "networkidle" })
  const stoppedState = await page.evaluate(() => ({
    errorHidden: document.querySelector<HTMLElement>("#error-output")!.hidden,
    headerHidden: document.querySelector<HTMLElement>("#run-state")!.hidden,
  }))
  assert.equal(stoppedState.errorHidden, true, "Stopped run must not show error state")
  assert.equal(stoppedState.headerHidden, true, "Stopped run must not show working/error header state")

  // 2. Actionable send failures (413, 429, offline) and workflow failure (500) keep text and files intact.
  currentRun = completedRun
  const cases: Array<{ name: string; status: number | "offline"; expectedMessage: string; selector: string }> = [
    { name: "413 file too large", status: 413, expectedMessage: "That file is too large to send.", selector: "#composer-error" },
    { name: "429 rate limited", status: 429, expectedMessage: "Please try again in a moment.", selector: "#composer-error" },
    { name: "no connection", status: "offline", expectedMessage: "Could not send because there is no connection.", selector: "#composer-error" },
    { name: "500 workflow failure", status: 500, expectedMessage: "This Workflow cannot run right now.", selector: "#error-output" },
  ]

  for (const scenario of cases) {
    await page.unrouteAll()
    await page.goto(`${address}/`, { waitUntil: "networkidle" })
    if (scenario.status === "offline") {
      await page.route(`**${PUBLICATION_VIEWER_FORM_INVOKE_PATH}`, (route: { abort: (reason?: string) => Promise<void> }) => route.abort("internetdisconnected"))
    } else {
      postStatus = scenario.status
    }
    await page.setInputFiles('#invoke-form input[type="file"]', {
      name: "draft.txt",
      mimeType: "text/plain",
      buffer: Buffer.from("keep this file"),
    })
    await page.fill("#prompt", `Keep my draft (${scenario.name})`)
    await page.click('#invoke-form button[type="submit"]')
    await page.waitForFunction(
      (sel: string) => {
        const el = document.querySelector<HTMLElement>(sel)
        return Boolean(el && !el.hidden && el.textContent && el.textContent.trim().length > 0)
      },
      scenario.selector,
      { timeout: 5000 },
    )
    const after = await page.evaluate((sel: string) => {
      const msgEl = document.querySelector<HTMLElement>(sel)!
      const prompt = document.querySelector<HTMLTextAreaElement>("#prompt")!
      const fileInput = document.querySelector<HTMLInputElement>('#invoke-form input[type="file"]')!
      const chips = document.querySelector<HTMLElement>("#attached-files")!
      const runState = document.querySelector<HTMLElement>("#run-state")!
      const output = document.querySelector<HTMLElement>("#output")!
      const errorOut = document.querySelector<HTMLElement>("#error-output")!
      const composerErr = document.querySelector<HTMLElement>("#composer-error")
      return {
        message: msgEl.textContent?.trim() ?? "",
        role: msgEl.getAttribute("role"),
        promptValue: prompt.value,
        fileCount: fileInput.files?.length ?? 0,
        fileName: fileInput.files?.[0]?.name ?? "",
        chipsVisible: !chips.hidden,
        chipsText: chips.textContent ?? "",
        runStateHidden: runState.hidden,
        outputText: output.hidden ? "" : (output.textContent ?? ""),
        errorOutHidden: errorOut.hidden,
        composerErrHidden: composerErr ? composerErr.hidden : true,
      }
    }, scenario.selector)
    assert.equal(after.message, scenario.expectedMessage, `wrong message for ${scenario.name}: ${JSON.stringify(after)}`)
    assert.equal(after.role, "alert", `error must have role=alert for ${scenario.name}`)
    assert.equal(after.runStateHidden, true, `header spinner must stop on ${scenario.name}`)
    assert.equal(after.promptValue, `Keep my draft (${scenario.name})`, `typed text must stay in field on ${scenario.name}`)
    assert.equal(after.fileCount, 1, `attached file must stay in input on ${scenario.name}`)
    assert.equal(after.fileName, "draft.txt")
    assert.equal(after.chipsVisible, true)
    assert.match(after.chipsText, /draft\.txt/)
    if (scenario.selector === "#composer-error") {
      assert.equal(after.errorOutHidden, true, `actionable send failure (${scenario.name}) must not overwrite output with workflow error`)
      assert.match(after.outputText, /Release Brief/, `previous output must stay visible on ${scenario.name}`)
    } else {
      assert.equal(after.composerErrHidden, true)
    }
  }
})

test("row 3043: publication viewer serves Instrument Sans, renders running/finished/error states, aligns composer on single & multi-line, and preserves all interactions in Chromium", async t => {
  const received: Array<{ prompt: string; artifacts: Array<{ name: string }> }> = []
  let currentRun: WorkflowRun = completedRun
  const app = Fastify()
  installPublicationViewerRoutes(app, samplePublication)
  app.get("/.well-known/chariox/publication/status", async () => ({
    latest_run: currentRun,
    latest_traces: collectPublicationTraceEvents(samplePublication, currentRun, createPublicationTraceStreamState()),
  }))
  app.post(PUBLICATION_VIEWER_FORM_INVOKE_PATH, async (req, reply) => {
    const body = req.body as { prompt?: string; artifacts?: Array<{ name: string }> }
    received.push({ prompt: String(body?.prompt ?? ""), artifacts: body?.artifacts ?? [] })
    reply.type("text/html; charset=utf-8")
    return publicationViewerPage(samplePublication, { result: { accepted: true, workflow_run: completedRun } })
  })
  t.after(() => app.close())

  // Self-hosted font route works and rejects traversal.
  const okFont = await app.inject({
    method: "GET",
    url: "/.well-known/chariox/publication/viewer/fonts/instrument-sans-latin.9a91efaa3599a6ef.woff2",
  })
  assert.equal(okFont.statusCode, 200)
  assert.match(String(okFont.headers["content-type"]), /^font\/woff2\b/)
  assert.ok(okFont.rawPayload.length > 5000)

  const badFont = await app.inject({
    method: "GET",
    url: "/.well-known/chariox/publication/viewer/fonts/..%2Fpackage.json",
  })
  assert.equal(badFont.statusCode, 404)

  // Default human_http root publication (route "/") must also expose the font route through buildServer().
  const { app: rootApp } = buildServer({
    ...samplePublication,
    route: "/",
    methods: ["GET", "POST"],
    transport: "human_http",
  })
  t.after(() => rootApp.close())
  const rootPage = await rootApp.inject({
    method: "GET",
    url: "/",
    headers: { accept: "text/html" },
  })
  assert.equal(rootPage.statusCode, 200)
  for (const fontFile of [
    "instrument-sans-latin-ext.a7bedd76b981e6cc.woff2",
    "instrument-sans-latin.9a91efaa3599a6ef.woff2",
  ]) {
    const rootFont = await rootApp.inject({
      method: "GET",
      url: `/.well-known/chariox/publication/viewer/fonts/${fontFile}`,
    })
    assert.equal(rootFont.statusCode, 200, `root human_http buildServer must serve ${fontFile}`)
    assert.match(String(rootFont.headers["content-type"]), /^font\/woff2\b/)
    assert.ok(rootFont.rawPayload.length > 5000)
  }

  const chromePath = [
    process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE,
    process.env.CHROME_PATH,
    "/opt/google/chrome/chrome",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
  ].find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))
  const playwrightPath = new URL("../../../packages/ui-shell/node_modules/playwright-core/index.mjs", import.meta.url)
  if (!chromePath || !existsSync(playwrightPath)) return

  const address = await app.listen({ host: "127.0.0.1", port: 0 })
  const { chromium } = await import(playwrightPath.href)
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  for (const scheme of ["light", "dark"] as const) {
    const context = await browser.newContext({ colorScheme: scheme, viewport: { width: 1440, height: 900 } })
    const page = await context.newPage()

    // 1. Completed state: no status text/dot, all 3 real Researcher entries rendered, Instrument Sans loaded, composer aligned.
    currentRun = completedRun
    await page.goto(`${address}/`, { waitUntil: "networkidle" })
    await page.evaluate(async () => {
      await document.fonts.load('14px "Instrument Sans"')
      await document.fonts.ready
    })
    const completed = await page.evaluate(() => {
      const body = getComputedStyle(document.body)
      const send = document.querySelector<HTMLElement>("#invoke-form button[type=submit]")!
      const sendIcon = send.querySelector<HTMLElement>(".invoke-icon")!
      const attach = document.querySelector<HTMLElement>("#invoke-form .attach-button")!
      const prompt = document.querySelector<HTMLElement>("#prompt")!
      const runState = document.querySelector<HTMLElement>("#run-state")!
      const researcherItems = document.querySelectorAll('[data-trace-node="researcher"] .trace-item').length
      const labelColors = [...document.querySelectorAll<HTMLElement>('[data-trace-node="researcher"] .trace-meta strong')].map(el => getComputedStyle(el).color)
      const measureInk = (weight: number) => {
        const canvas = document.createElement("canvas")
        canvas.width = 260
        canvas.height = 40
        const ctx = canvas.getContext("2d")!
        ctx.fillStyle = "#000000"
        ctx.font = `${weight} 14px "Instrument Sans", sans-serif`
        const width = ctx.measureText("release-brief-pub Output").width
        ctx.fillText("release-brief-pub Output", 4, 24)
        const data = ctx.getImageData(0, 0, canvas.width, canvas.height).data
        let alphaSum = 0
        for (let i = 3; i < data.length; i += 4) alphaSum += data[i]!
        return { width, alphaSum }
      }
      const ink400 = measureInk(400)
      const ink600 = measureInk(600)
      return {
        fontLoaded: document.fonts.check('14px "Instrument Sans"'),
        fontFamily: body.fontFamily,
        bg: body.backgroundColor,
        sendBg: getComputedStyle(sendIcon).backgroundColor,
        runStateHidden: runState.hidden,
        researcherItems,
        labelColors,
        attachRect: attach.getBoundingClientRect().toJSON(),
        promptRect: prompt.getBoundingClientRect().toJSON(),
        sendRect: send.getBoundingClientRect().toJSON(),
        overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
        ink400,
        ink600,
      }
    })
    assert.equal(completed.fontLoaded, true)
    assert.match(completed.fontFamily, /Instrument Sans/)
    assert.ok(
      completed.ink600.alphaSum > completed.ink400.alphaSum * 1.15 || completed.ink600.width > completed.ink400.width + 1,
      `Instrument Sans weight 600 heading must render noticeably bolder than weight 400 (ink600=${JSON.stringify(completed.ink600)}, ink400=${JSON.stringify(completed.ink400)})`,
    )
    assert.equal(completed.bg, scheme === "light" ? "rgb(248, 247, 239)" : "rgb(24, 24, 37)")
    assert.equal(completed.sendBg, scheme === "light" ? "rgb(37, 33, 31)" : "rgb(203, 166, 247)")
    assert.equal(completed.runStateHidden, true, "finished run must not display Completed/Live status")
    assert.equal(completed.researcherItems, 3, "all 3 real Researcher entries (Prompt, Tool call, Summary) must be visible")
    assert.equal(new Set(completed.labelColors).size, 1, `Prompt, Tool call, and Summary must share the same colour: ${JSON.stringify(completed.labelColors)}`)
    assert.ok(Math.abs(completed.attachRect.height - completed.sendRect.height) <= 1, "attach and send buttons share height")
    assert.ok(Math.abs(completed.attachRect.bottom - completed.sendRect.bottom) <= 1, "attach and send buttons align")
    assert.ok(Math.abs(completed.promptRect.height - completed.sendRect.height) <= 2, "single-line prompt matches button height")
    assert.ok(completed.overflowX <= 1)

    // 2. Multi-line prompt growth at 1440 and 390: buttons stay equal height and bottom-aligned.
    await page.fill("#prompt", "Line one of a longer prompt\nLine two with detail\nLine three to grow the box\nLine four aligned at the bottom")
    const multilineWide = await page.evaluate(() => {
      const attach = document.querySelector<HTMLElement>("#invoke-form .attach-button")!.getBoundingClientRect()
      const prompt = document.querySelector<HTMLElement>("#prompt")!.getBoundingClientRect()
      const send = document.querySelector<HTMLElement>("#invoke-form button[type=submit]")!.getBoundingClientRect()
      return { attachH: attach.height, sendH: send.height, promptH: prompt.height, attachBot: attach.bottom, sendBot: send.bottom, promptBot: prompt.bottom }
    })
    assert.ok(multilineWide.promptH > multilineWide.sendH * 2, `prompt should grow with multi-line input: ${JSON.stringify(multilineWide)}`)
    assert.ok(Math.abs(multilineWide.attachH - multilineWide.sendH) <= 1)
    assert.ok(Math.abs(multilineWide.attachBot - multilineWide.sendBot) <= 1)
    assert.ok(Math.abs(multilineWide.promptBot - multilineWide.sendBot) <= 2)

    // 3. Running state: subtle spinner only, no noisy status words.
    currentRun = runningRun
    await page.goto(`${address}/`, { waitUntil: "networkidle" })
    const running = await page.evaluate(() => ({
      hidden: document.querySelector<HTMLElement>("#run-state")!.hidden,
      state: document.querySelector<HTMLElement>("#run-state")!.dataset.state,
      text: document.querySelector<HTMLElement>("#status")!.textContent,
      dotHidden: document.querySelector<HTMLElement>("#run-dot")!.hidden,
      dotLabel: document.querySelector<HTMLElement>("#run-dot")!.getAttribute("aria-label"),
    }))
    assert.equal(running.hidden, false)
    assert.equal(running.state, "active")
    assert.equal(running.text, "")
    assert.equal(running.dotHidden, false)
    assert.equal(running.dotLabel, "Working")

    // 4. Error state: generic public message ONCE in the middle (never in header), no Output placeholder or "No activity yet.".
    currentRun = failedRun
    await page.goto(`${address}/`, { waitUntil: "networkidle" })
    const errored = await page.evaluate(() => ({
      headerHidden: document.querySelector<HTMLElement>("#run-state")!.hidden,
      headerText: document.querySelector<HTMLElement>("#status")!.textContent,
      emptyHidden: document.querySelector<HTMLElement>("#empty-output")!.hidden,
      errorHidden: document.querySelector<HTMLElement>("#error-output")!.hidden,
      errorRole: document.querySelector<HTMLElement>("#error-output")!.getAttribute("role"),
      errorText: document.querySelector<HTMLElement>("#error-output")!.textContent,
      traceEmptyCount: document.querySelectorAll(".trace-feed .trace-empty").length,
    }))
    assert.equal(errored.headerHidden, true, "error must not repeat in the header")
    assert.equal(errored.headerText, "")
    assert.equal(errored.emptyHidden, true, "Output placeholder must hide on error")
    assert.equal(errored.errorHidden, false)
    assert.equal(errored.errorRole, "alert")
    assert.equal(errored.errorText, "This Workflow cannot run right now.")
    assert.equal(errored.traceEmptyCount, 0, "columns stay cleanly empty on error without promising activity")

    // 5. Phone 390: agent switch, keyboard resize on desktop, file attach, screen-reader names, and send.
    if (scheme === "light") {
      currentRun = completedRun
      await page.goto(`${address}/`, { waitUntil: "networkidle" })
      // Keyboard separator resize at 1440.
      const beforeWidth = await page.evaluate(() => document.querySelector<HTMLElement>("#trace-rail")!.getBoundingClientRect().width)
      await page.focus("#rail-resizer")
      await page.keyboard.press("ArrowLeft")
      const afterWidth = await page.evaluate(() => document.querySelector<HTMLElement>("#trace-rail")!.getBoundingClientRect().width)
      assert.ok(afterWidth > beforeWidth, `keyboard ArrowLeft should widen activity rail (${beforeWidth} -> ${afterWidth})`)

      // Phone 390 agent switch + 44px touch targets + multi-line alignment + attach file + send.
      await page.setViewportSize({ width: 390, height: 844 })
      const phoneTargets = await page.evaluate(() => {
        const rect = (sel: string) => {
          const r = document.querySelector<HTMLElement>(sel)!.getBoundingClientRect()
          return { w: Math.round(r.width), h: Math.round(r.height) }
        }
        return {
          attach: rect("#invoke-form .attach-button"),
          send: rect("#invoke-form button[type=submit]"),
          researcher: rect('[data-trace-select="researcher"]'),
          editor: rect('[data-trace-select="editor"]'),
        }
      })
      assert.ok(phoneTargets.attach.w >= 44 && phoneTargets.attach.h >= 44, `phone attach target >= 44px: ${JSON.stringify(phoneTargets.attach)}`)
      assert.ok(phoneTargets.send.w >= 44 && phoneTargets.send.h >= 44, `phone send target >= 44px: ${JSON.stringify(phoneTargets.send)}`)
      assert.ok(phoneTargets.researcher.h >= 44 && phoneTargets.researcher.w >= 44, `phone Researcher button >= 44px: ${JSON.stringify(phoneTargets.researcher)}`)
      assert.ok(phoneTargets.editor.h >= 44 && phoneTargets.editor.w >= 44, `phone Editor button >= 44px: ${JSON.stringify(phoneTargets.editor)}`)
      await page.fill("#prompt", "Line one\nLine two\nLine three\nLine four")
      const phoneGrow = await page.evaluate(() => {
        const items = [...document.querySelectorAll<HTMLElement>('[data-trace-node="researcher"] .trace-item')]
        return items.map(el => ({ h: el.clientHeight, sh: el.scrollHeight }))
      })
      for (const item of phoneGrow) {
        assert.ok(item.sh <= item.h + 1, `trace card must scroll in feed rather than shrink-clipping text: ${JSON.stringify(phoneGrow)}`)
      }
      await page.fill("#prompt", "")
      await page.click('[data-trace-select="editor"]')
      const switched = await page.evaluate(() => ({
        editorPressed: document.querySelector('[data-trace-select="editor"]')!.getAttribute("aria-pressed"),
        editorSelected: document.querySelector('[data-trace-node="editor"]')!.classList.contains("is-selected"),
        researcherSelected: document.querySelector('[data-trace-node="researcher"]')!.classList.contains("is-selected"),
        overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
        promptLabel: document.querySelector('label[for="prompt"]')?.textContent,
        sendLabel: document.querySelector('#invoke-form button[type="submit"]')?.getAttribute("aria-label"),
        attachSr: document.querySelector('.attach-button .sr-only')?.textContent,
      }))
      assert.equal(switched.editorPressed, "true")
      assert.equal(switched.editorSelected, true)
      assert.equal(switched.researcherSelected, false)
      assert.ok(switched.overflowX <= 1)
      assert.equal(switched.promptLabel, "Prompt")
      assert.equal(switched.sendLabel, "Send prompt")
      assert.equal(switched.attachSr, "Attach files")

      await page.setInputFiles('#invoke-form input[type="file"]', {
        name: "notes.txt",
        mimeType: "text/plain",
        buffer: Buffer.from("hello workflow"),
      })
      const chipText = await page.textContent("#attached-files")
      assert.match(chipText ?? "", /notes\.txt/)

      await page.fill("#prompt", "Run with attachment")
      await Promise.all([
        page.waitForResponse((response: { url(): string }) => response.url().includes(PUBLICATION_VIEWER_FORM_INVOKE_PATH)),
        page.keyboard.press("Enter"),
      ])
      assert.equal(received.length, 1)
      assert.equal(received[0]!.prompt, "Run with attachment")
      assert.equal(received[0]!.artifacts[0]?.name, "notes.txt")
    }

    await context.close()
  }
})
