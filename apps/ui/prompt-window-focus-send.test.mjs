// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2275: on a phone, returning OS window focus by touching Send, Stop, Hang up, or + must not
// re-open or move the prompt bar mid-press; tapping into the text opens the bar with the keyboard,
// and desktop keyboard users keep textarea focus across window switches.
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { randomUUID } from "node:crypto"
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import http from "node:http"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"
import {
  ownedProcessGroupHandles,
  ownedProcessHandles,
  signalOwnedProcess,
  signalOwnedProcessGroup,
  spawnOwned,
} from "../kernel/slice-linux-docker/owned-process-signals.mjs"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))
const hasTool = name => {
  try { execFileSync("which", [name], { stdio: "ignore" }); return true } catch { return false }
}
const canRunTwoWindow = Boolean(executablePath && hasTool("xdotool") && (process.env.DISPLAY || (hasTool("Xvfb") && hasTool("openbox"))))

const harnessSource = `
import { createElement } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, startNavigator } from "@chariox/terminal-domain"
import { builtInLook, lookStorageName } from "@chariox/terminal-os-model"
import { browserLook } from "@chariox/ui-web-platform/browser-look"
import { startTerminalOs } from "@chariox/ui-shell/terminal-os/index"
import PhoneKeyboardHost from "@chariox/ui-shell/terminal-os/phone-keyboard/keyboard-view"

const sent = []
const stops = []
const voiceOps = []
window.__sent = sent
window.__stops = stops
window.__voiceOps = voiceOps

const values = new Map()
const storage = {
  read: key => (values.has(key.name) ? key.parse(values.get(key.name)) : undefined),
  write: (key, value) => { values.set(key.name, key.serialize(value)); return { saved: true } },
}
const local = {
  getItem: name => values.get(name) ?? null,
  setItem: (name, value) => { values.set(name, value) },
  removeItem: name => { values.delete(name) },
}

let agentWorking = false
const eventListeners = new Set()
const statusListeners = new Set()
const assistant = {
  assistant_id: "asst-1",
  name: "Assistant",
  is_default: true,
  default_since_ms: 1_797_240_000_000,
  thread: { session_id: "asst-room-1", agent_id: "asst-agent-1" },
  provider: "codex",
  model: "demo-model",
  activity: "idle",
  created_at_ms: 1_797_239_000_000,
}

const roomListSnapshot = () => ({
  RoomListSnapshot: {
    snapshot: {
      schema_version: 14,
      inventory_version: "v1",
      structural_version: "s1",
      activity_revision: agentWorking ? "a2" : "a1",
      launch_target: {
        workspace_id: "workspace-1",
        worktree_id: "worktree-1",
        directory: "/work/studio",
        worktree_label: "studio / main",
        repository_state: "ready",
        git_available: true,
      },
      projects: [{ id: "p1", name: "Main", kind: "default", workspace_id: "workspace-1", status: "active", pinned: false }],
      sessions: [{
        id: "room-1",
        pinned: true,
        alias: "Release",
        project_id: "p1",
        status: "Active",
        last_activity_at_ms: 5,
        repository_state: "ready",
        activity: { pending_interaction_count: 0 },
        workflows: [],
        agents: [{
          id: "agent-1",
          alias: "reviewer",
          provider: "codex",
          model: "demo-model",
          created_at_ms: 1,
          worktree_label: "main",
          directory: "/work/studio",
          runtime_placement: null,
          activity: { unread_idle_output: false, waiting: false, working: agentWorking },
        }],
      }],
      assistants: [{ ...assistant, activity: agentWorking ? "working" : "idle" }],
    },
  },
})

const pushRoomList = () => {
  const data = roomListSnapshot().RoomListSnapshot.snapshot
  for (const listener of eventListeners) {
    listener({ event: "kernel_resource_changed", resource: "room_list", params: {}, revision: data.activity_revision, body: { snapshot: { data } } })
  }
}

const fakeVoiceDriver = {
  startUplink: async () => ({ stop() {} }),
  startDownlink: () => ({ enqueue() {}, flush() {}, setSpeaker() {}, close() {} }),
}

const link = {
  kernelId: "k1",
  status: () => ({ state: "ready", protocol: 1053 }),
  onStatus: fn => { statusListeners.add(fn); return () => statusListeners.delete(fn) },
  subscribe: async () => "sub-1",
  unsubscribe: async () => {},
  watchSession: async () => () => {},
  onEvent: fn => { eventListeners.add(fn); return () => eventListeners.delete(fn) },
  watchResource: watch => {
    queueMicrotask(() => { if (watch.resource === "room_list") pushRoomList() })
    return () => {}
  },
  async send(request) {
    if ("GetRoomListSnapshot" in request) return roomListSnapshot()
    if ("GetUserConfig" in request) return { UserConfig: { config: { provider: "codex", model: "demo-model" } } }
    if ("GetClientCatalogSnapshot" in request) {
      return {
        ClientCatalogSnapshot: {
          snapshot: {
            revisions: {},
            provider_catalog: {
              all: [{ id: "codex", name: "Codex", models: { "demo-model": { id: "demo-model", name: "demo-model", variants: {} } } }],
              default: { codex: "demo-model" },
              connected: ["codex"],
            },
            provider_accounts: [{ provider: "codex", profile_id: "default", label: "codex-1", is_default: true, auth_state: "authenticated" }],
          },
        },
      }
    }
    if ("Assistants" in request) {
      const cmd = request.Assistants.command
      if (cmd.action === "list") return { Assistants: { result: { kind: "listed", assistants: [{ ...assistant, activity: agentWorking ? "working" : "idle" }] } } }
      if (cmd.action === "ensure_default") return { Assistants: { result: { kind: "ensured", assistant, created: false } } }
    }
    if ("SubmitPrompt" in request) {
      sent.push(request.SubmitPrompt)
      return { PromptSubmitted: { session_id: request.SubmitPrompt.session_id, outcome: { Started: { prompt: { id: "p-" + sent.length } } } } }
    }
    if ("CancelActivePrompt" in request) {
      stops.push(request.CancelActivePrompt)
      agentWorking = false
      pushRoomList()
      return { PromptCancelled: { cancellation: { prompt: { id: "p-active", target_agent_id: request.CancelActivePrompt.target_agent_id, status: "Cancelling" }, started_next: null } } }
    }
    if ("VoiceConversation" in request) {
      const cmd = request.VoiceConversation.command
      voiceOps.push(cmd.op)
      if (cmd.op === "start") {
        const conversation = {
          conversation_id: "voice-1",
          target: cmd.target,
          agent_name: "Assistant",
          engine: { kind: "live", provider_id: "openai", stand_in: true },
          state: "listening",
          speaker: true,
          started_at_unix_ms: 1,
        }
        return { VoiceConversation: { result: { event: "conversation", conversation } } }
      }
      if (cmd.op === "end") {
        return { VoiceConversation: { result: { event: "ended", conversation_id: cmd.conversation_id } } }
      }
      return { VoiceConversation: { result: { event: "ok" } } }
    }
    if ("GetPersonInbox" in request) return { PersonInbox: { inbox: { cards: [], mutes: [] } } }
    if ("GetAgentUsageSnapshot" in request) return { AgentUsageSnapshot: { snapshot: { session_id: "asst-room-1", agent_id: "asst-agent-1", route: { target: "Local kernel", target_kernel_id: "k1" } } } }
    if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { agents: [] } }
    const makeSessionState = (sid, aid) => ({
      SessionState: {
        session: {
          id: sid,
          alias: sid === "room-1" ? "Release" : "Assistant",
          status: "Active",
          agents: [{ id: aid, alias: "Assistant", provider: "codex", model: "demo-model" }],
          prompt_states: { [aid]: { active_prompt: agentWorking ? { id: "p-active", status: "Running" } : null, queued_prompts: [] } },
          active_interactions: [],
          workflow_runs: [],
        },
        agent_activity: { [aid]: { unread_idle_output: false, waiting: false, working: agentWorking } },
        viewer_owns_room: true,
        room_workflows: { revision: "[]" },
      },
    })
    if ("GetSessionState" in request) {
      const sid = request.GetSessionState.session_id || "asst-room-1"
      const aid = sid === "room-1" ? "agent-1" : "asst-agent-1"
      return makeSessionState(sid, aid)
    }
    if ("AttachSessionView" in request) {
      const sid = request.AttachSessionView.session_id || "asst-room-1"
      const aid = sid === "room-1" ? "agent-1" : "asst-agent-1"
      return {
        SessionViewAttached: {
          attachment: { id: "attachment-1", session_id: sid },
          state: makeSessionState(sid, aid),
          history: { SessionHistoryOutline: { agents: [] } },
        },
      }
    }
    return {}
  },
  async close() {},
}

window.__setAgentWorking = working => {
  agentWorking = Boolean(working)
  pushRoomList()
}

export function boot({ ownKeyboard = false, theme = "dark" } = {}) {
  const chosen = builtInLook(theme === "dark" ? "opal-dark" : "opal-light")
  local.setItem(lookStorageName, JSON.stringify(chosen))
  const data = createDataStore({ principal: "person-1", persistence: null })
  const directory = { list: async () => [{ kernelId: "k1", displayName: "Phone", issuer: "local", presence: "online" }], onChanged: () => () => {} }
  const navigator = startNavigator({ directory, openKernelLink: () => link, data })
  const look = browserLook(window, async show => { show(chosen); return null }, () => local)
  startTerminalOs(document, {
    look,
    identity: { principal: async () => "person-1", lastPrincipal: () => "person-1", userId: () => "u1" },
    storage,
    navigator,
    data,
    localKernelId: "k1",
    voiceAudioDriver: fakeVoiceDriver,
  })
  if (ownKeyboard) {
    const mountKbd = () => {
      const shell = document.querySelector(".terminal-os .shell")
      if (!shell) { requestAnimationFrame(mountKbd); return }
      const kbdHost = document.createElement("div")
      kbdHost.id = "kbd-host"
      shell.appendChild(kbdHost)
      createRoot(kbdHost).render(createElement(PhoneKeyboardHost, { enabled: true, initialLang: "en" }))
    }
    requestAnimationFrame(mountKbd)
  }
}
`

let bundlePromise
const getBundle = () => bundlePromise ??= build({
  stdin: { contents: harnessSource, resolveDir: join(import.meta.dirname, "../../packages/ui-shell") },
  bundle: true,
  write: false,
  format: "iife",
  globalName: "r2275",
  platform: "browser",
  target: "es2022",
  loader: { ".woff2": "empty", ".css": "text", ".webp": "dataurl", ".png": "dataurl", ".svg": "dataurl" },
  define: { "import.meta.url": JSON.stringify("http://127.0.0.1:4173/client.js"), "process.env.NODE_ENV": '"production"' },
}).then(result => result.outputFiles[0].text)

const pause = ms => new Promise(resolve => setTimeout(resolve, ms))

const ownedSpawnOptions = extra => (
  process.platform === "win32"
    ? { stdio: "ignore", ...extra }
    : { stdio: "ignore", detached: true, retainLeader: true, ...extra }
)

const stopChild = async child => {
  if (!child) return
  const exited = child.exitCode !== null || child.signalCode !== null
    ? Promise.resolve()
    : new Promise(resolve => {
        child.once("exit", resolve)
        child.once("close", resolve)
      })

  const signalTree = signal => {
    try {
      for (const handle of ownedProcessHandles(child)) {
        if (handle.pid !== child.pid) signalOwnedProcess(handle, signal)
      }
      for (const subgroupHandle of ownedProcessGroupHandles(child)) {
        if (subgroupHandle.pid !== child.pid) signalOwnedProcessGroup(subgroupHandle, signal)
      }
    } catch {}
    if (signal === "SIGKILL") {
      try { signalOwnedProcessGroup(child, "SIGKILL") } catch {}
      try { child.kill("SIGKILL") } catch {}
    } else if (process.platform === "win32") {
      try { child.kill(signal) } catch {}
    }
  }

  const descendantsAlive = () => {
    try {
      return ownedProcessHandles(child).some(handle => handle.pid !== child.pid)
    } catch {
      return false
    }
  }

  const waitTreeExit = async timeoutMs => {
    const deadline = Date.now() + timeoutMs
    while (Date.now() < deadline) {
      if (!descendantsAlive() && (child.exitCode !== null || child.signalCode !== null)) return true
      await pause(50)
    }
    return !descendantsAlive() && (child.exitCode !== null || child.signalCode !== null)
  }

  signalTree("SIGTERM")
  if (!(await waitTreeExit(3000))) {
    signalTree("SIGKILL")
    await waitTreeExit(3000)
  }
  await Promise.race([exited, pause(1000)])
}

let nextDisplayNum = 50 + (process.pid % 50)
let nextDebugPort = 19200 + (process.pid % 500)

function allocateDisplayNum() {
  for (let i = 0; i < 150; i++) {
    const candidate = nextDisplayNum++
    if (!existsSync(`/tmp/.X${candidate}-lock`) && !existsSync(`/tmp/.X11-unix/X${candidate}`)) {
      return candidate
    }
  }
  throw new Error("Could not allocate a free Xvfb display number")
}

async function startX11Session() {
  if (process.env.DISPLAY) return { display: process.env.DISPLAY, stop: async () => {} }
  const displayNum = allocateDisplayNum()
  const display = `:${displayNum}`
  const xvfb = spawnOwned("Xvfb", [display, "-screen", "0", "1920x1080x24"], ownedSpawnOptions())
  let openbox
  try {
    for (let i = 0; i < 40; i++) {
      if (existsSync(`/tmp/.X11-unix/X${displayNum}`)) break
      await pause(50)
    }
    openbox = spawnOwned("openbox", [], ownedSpawnOptions({ env: { ...process.env, DISPLAY: display } }))
    await pause(400)
  } catch (error) {
    try { await stopChild(openbox) } finally { await stopChild(xvfb) }
    throw error
  }
  return {
    display,
    stop: async () => {
      try {
        await stopChild(openbox)
      } finally {
        await stopChild(xvfb)
      }
    },
  }
}

async function openTwoWindows(t, { width, height, theme = "dark", ownKeyboard = false, touch = true }) {
  const { display, stop: stopX11 } = await startX11Session()
  let ws, pA, pB, srv, dirA, dirB
  t.after(async () => {
    let cleanupError
    try {
      try { ws?.close() } catch {}
      await Promise.all([stopChild(pA), stopChild(pB)])
      if (srv) await new Promise(resolve => srv.close(() => resolve()))
      for (const dir of [dirA, dirB]) {
        if (!dir) continue
        try { rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }) }
        catch (error) { cleanupError ??= error }
      }
    } finally {
      await stopX11()
    }
    if (cleanupError) throw cleanupError
  })
  const env = { ...process.env, DISPLAY: display }
  const xdo = (...args) => execFileSync("xdotool", args, { env }).toString().trim()
  const bundle = await getBundle()
  const runTag = randomUUID().slice(0, 8)
  const titleA = `WIN_A_CHARIOX_${runTag}`
  const titleB = `WIN_B_OTHER_${runTag}`
  const htmlA = `<!doctype html>
<html data-theme="${theme}">
<head>
  <title>${titleA}</title>
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <style>html, body, #app { margin: 0; padding: 0; width: 100%; height: 100%; overflow: hidden; }</style>
</head>
<body>
  <div id="app"></div>
  <script src="/harness.js"></script>
  <script>
    window.r2275.boot(${JSON.stringify({ ownKeyboard, theme })});
    window.__trace = [];
    window.__t0 = performance.now();
    window.__resetTrace = () => { window.__trace = []; window.__t0 = performance.now(); };
    const desc = el => {
      if (!el) return null;
      if (el === window) return "window";
      const tag = el.tagName ? el.tagName.toLowerCase() : String(el);
      const act = el.getAttribute?.("data-action") ? "[" + el.getAttribute("data-action") + "]" : "";
      const cls = typeof el.className === "string" && el.className.trim() ? "." + el.className.trim().split(/\\s+/).slice(0, 2).join(".") : "";
      return tag + act + cls;
    };
    const rec = (ev, tgt) => {
      const bar = document.querySelector("[data-prompt-bar]");
      const btn = document.querySelector(".send-button");
      const r = btn ? btn.getBoundingClientRect() : null;
      window.__trace.push({
        t: +(performance.now() - window.__t0).toFixed(1),
        ev,
        tgt: desc(tgt),
        act: desc(document.activeElement),
        foc: document.hasFocus(),
        exp: bar?.getAttribute("data-phone-expanded") ?? null,
        typ: bar?.getAttribute("data-phone-typing") ?? null,
        btnTop: r ? Math.round(r.top) : null,
      });
    };
    window.addEventListener("blur", e => { if (e.target === window) rec("winblur", window); });
    window.addEventListener("focus", e => { if (e.target === window) rec("winfocus", window); });
    for (const name of ["focusout", "focusin", "pointerdown", "touchstart", "pointerup", "touchend", "mousedown", "mouseup", "click"]) {
      document.addEventListener(name, e => rec(name, e.target), true);
    }
  </script>
</body>
</html>`

  srv = http.createServer((req, res) => {
    if (req.url === "/harness.js") {
      res.writeHead(200, { "content-type": "application/javascript; charset=utf-8" })
      res.end(bundle)
      return
    }
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" })
    res.end(req.url === "/b" ? `<!doctype html><title>${titleB}</title><input id=x autofocus>` : htmlA)
  })
  await new Promise(resolve => srv.listen(0, "127.0.0.1", resolve))
  const port = srv.address().port
  const debugPort = nextDebugPort++
  dirA = mkdtempSync(join(tmpdir(), "chariox-r2275-a-"))
  dirB = mkdtempSync(join(tmpdir(), "chariox-r2275-b-"))
  const winBX = Math.min(width + 60, 1500)

  pA = spawnOwned(executablePath, [
    "--no-sandbox", "--no-first-run", "--disable-dev-shm-usage",
    `--remote-debugging-port=${debugPort}`,
    `--user-data-dir=${dirA}`,
    `--app=http://127.0.0.1:${port}/a`,
    `--window-size=${width},${height}`, "--window-position=0,0",
    ...(touch ? ["--touch-events=enabled"] : []),
  ], ownedSpawnOptions({ env: { ...env, TMPDIR: dirA } }))
  pB = spawnOwned(executablePath, [
    "--no-sandbox", "--no-first-run", "--disable-dev-shm-usage",
    "--remote-debugging-port=0",
    `--user-data-dir=${dirB}`,
    `--app=http://127.0.0.1:${port}/b`,
    "--window-size=360,360", `--window-position=${winBX},0`,
  ], ownedSpawnOptions({ env: { ...env, TMPDIR: dirB } }))

  let target
  for (let i = 0; i < 60; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${debugPort}/json`)).json()
      target = list.find(entry => entry.url.includes("/a"))
      if (target) break
    } catch {}
    await new Promise(resolve => setTimeout(resolve, 150))
  }
  assert.ok(target, "Chrome target for Window A started")

  ws = new WebSocket(target.webSocketDebuggerUrl)
  await new Promise(resolve => ws.addEventListener("open", resolve))
  let nextId = 1
  const cdp = (method, params = {}) => new Promise((resolve, reject) => {
    const id = nextId++
    const onMessage = event => {
      const data = JSON.parse(event.data)
      if (data.id === id) {
        ws.removeEventListener("message", onMessage)
        if (data.error) reject(new Error(data.error.message))
        else resolve(data.result)
      }
    }
    ws.addEventListener("message", onMessage)
    ws.send(JSON.stringify({ id, method, params }))
  })
  const evalJson = async body => {
    const res = await cdp("Runtime.evaluate", { expression: `JSON.stringify((() => { ${body} })())`, returnByValue: true })
    if (res.exceptionDetails) throw new Error(`Page eval error: ${JSON.stringify(res.exceptionDetails)}`)
    return res.result?.value ? JSON.parse(res.result.value) : null
  }

  for (let i = 0; i < 60; i++) {
    const ready = await evalJson(`return Boolean(document.querySelector("[data-prompt-input]") && document.querySelector(".send-button"))`)
    if (ready) break
    await new Promise(resolve => setTimeout(resolve, 150))
  }
  await new Promise(resolve => setTimeout(resolve, 350))

  const waitForWindow = async title => {
    for (let i = 0; i < 60; i++) {
      try {
        const found = xdo("search", "--onlyvisible", "--name", title).split("\n").filter(Boolean).at(-1)
        if (found) return found
      } catch {}
      await new Promise(resolve => setTimeout(resolve, 100))
    }
    return null
  }
  const winA = await waitForWindow(titleA)
  const winB = await waitForWindow(titleB)
  assert.ok(winA && winB, "both X11 windows visible")

  const focusA = async () => {
    xdo("windowactivate", "--sync", winA)
    for (let i = 0; i < 20; i++) {
      if (await evalJson(`return document.hasFocus()`)) break
      await new Promise(resolve => setTimeout(resolve, 40))
    }
  }
  const focusB = async () => {
    xdo("windowactivate", "--sync", winB)
    for (let i = 0; i < 30; i++) {
      await new Promise(resolve => setTimeout(resolve, 60))
      const st = await evalJson(`return { foc: document.hasFocus(), anims: document.getAnimations().length }`)
      if (st.foc === false && st.anims === 0) break
    }
  }
  const touchPress = async (x, y, holdMs = 70) => {
    await cdp("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: Math.round(x), y: Math.round(y), id: 1 }] })
    await new Promise(resolve => setTimeout(resolve, holdMs))
    await cdp("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] })
    await new Promise(resolve => setTimeout(resolve, 250))
  }
  const screenshot = async name => {
    const dir = process.env.ROW2275_SHOTS_DIR
    if (!dir) return
    mkdirSync(dir, { recursive: true })
    const { data } = await cdp("Page.captureScreenshot", { format: "png" })
    writeFileSync(join(dir, `${name}.png`), Buffer.from(data, "base64"))
  }

  return { cdp, evalJson, focusA, focusB, touchPress, screenshot }
}

test("row 2275: phone unfocused window tap on Send (short and 2-line), text, +, open Send, Stop, and Hang up", { timeout: 120_000 }, async t => {
  if (!canRunTwoWindow && !process.env.REQUIRE_TWO_WINDOW_TESTS) {
    t.skip("Two-window X11 Chromium test requires Chrome, xdotool, and DISPLAY or Xvfb+openbox")
    return
  }
  assert.ok(canRunTwoWindow)
  const w = await openTwoWindows(t, { width: 432, height: 912, theme: "dark", ownKeyboard: true, touch: true })

  // 1 & 2: Unfocused window + closed bar with text -> 70 ms touch on Send sends once (short 1-line & long 2-line)
  for (const [label, text] of [
    ["short", "Ignore this test"],
    ["two-line", "Ignore this test: please check how the message bar behaves when sent with the arrow"],
  ]) {
    await w.focusA()
    await w.evalJson(`
      window.__sent.length = 0;
      const ta = document.querySelector("[data-prompt-input]");
      ta.focus();
      ta.select();
      return true;
    `)
    await w.cdp("Input.insertText", { text })
    await new Promise(resolve => setTimeout(resolve, 200))
    await w.focusB()

    const pre = await w.evalJson(`
      const bar = document.querySelector("[data-prompt-bar]");
      const btn = document.querySelector(".send-button");
      const r = btn.getBoundingClientRect();
      window.__resetTrace();
      return {
        foc: document.hasFocus(),
        act: document.activeElement?.tagName,
        exp: bar.getAttribute("data-phone-expanded"),
        typ: bar.getAttribute("data-phone-typing"),
        cx: r.left + r.width / 2,
        cy: r.top + r.height / 2,
        btnTop: Math.round(r.top),
      };
    `)
    assert.equal(pre.foc, false, `${label}: Window A must really lack focus before touch`)
    assert.equal(pre.exp, "false", `${label}: prompt bar must be collapsed`)
    assert.notEqual(pre.act, "TEXTAREA", `${label}: stale textarea activeElement cleared on phone window blur`)
    if (label === "short") await w.screenshot("phone-dark-unfocused-before-send")

    await w.touchPress(pre.cx, pre.cy, 70)

    const post = await w.evalJson(`
      const bar = document.querySelector("[data-prompt-bar]");
      const btn = document.querySelector(".send-button");
      return {
        sent: window.__sent.length,
        draft: document.querySelector("[data-prompt-input]").value,
        exp: bar.getAttribute("data-phone-expanded"),
        btnTop: Math.round(btn.getBoundingClientRect().top),
        trace: window.__trace,
      };
    `)
    assert.equal(post.sent, 1, `${label}: 70 ms touch on Send from unfocused window must send exactly once; trace=${JSON.stringify(post.trace)}`)
    assert.equal(post.draft, "", `${label}: draft cleared after send`)
    assert.equal(post.exp, "false", `${label}: prompt bar must not open during Send press`)
    assert.equal(post.btnTop, pre.btnTop, `${label}: Send arrow must stay at resting y`)
    assert.equal(post.trace.some(e => e.ev === "focusin" && e.tgt?.startsWith("textarea")), false, `${label}: winfocus must not re-fire focusin on textarea`)
    if (label === "short") await w.screenshot("phone-dark-after-send")
  }

  // 3: Tapping into the text from an unfocused window opens the bar with the keyboard
  await w.focusA()
  await w.evalJson(`const ta = document.querySelector("[data-prompt-input]"); ta.focus(); return true;`)
  await w.cdp("Input.insertText", { text: "Edit me" })
  await new Promise(resolve => setTimeout(resolve, 150))
  await w.focusB()
  const taBox = await w.evalJson(`const r = document.querySelector("[data-prompt-input]").getBoundingClientRect(); return { cx: r.left + r.width / 2, cy: r.top + r.height / 2 }`)
  await w.touchPress(taBox.cx, taBox.cy, 60)
  const afterTapText = await w.evalJson(`
    const bar = document.querySelector("[data-prompt-bar]");
    const kbd = document.querySelector("[data-phone-keyboard]");
    return {
      act: document.activeElement?.tagName,
      exp: bar.getAttribute("data-phone-expanded"),
      typ: bar.getAttribute("data-phone-typing"),
      kbdVisible: Boolean(kbd && kbd.getBoundingClientRect().height > 100),
    };
  `)
  assert.equal(afterTapText.act, "TEXTAREA", "tap into text focuses textarea")
  assert.equal(afterTapText.exp, "true", "tap into text opens prompt bar")
  assert.equal(afterTapText.typ, "true", "tap into text enters typing state")
  assert.equal(afterTapText.kbdVisible, true, "tap into text shows phone keyboard")
  await w.screenshot("phone-dark-open-with-keyboard")

  // 4: Send arrow with the bar OPEN sends exactly once
  await w.evalJson(`window.__sent.length = 0; return true;`)
  const openSend = await w.evalJson(`const r = document.querySelector(".send-button").getBoundingClientRect(); return { cx: r.left + r.width / 2, cy: r.top + r.height / 2 }`)
  await w.touchPress(openSend.cx, openSend.cy, 70)
  const afterOpenSend = await w.evalJson(`return { sent: window.__sent.length, draft: document.querySelector("[data-prompt-input]").value }`)
  assert.equal(afterOpenSend.sent, 1, "Send arrow with bar open sends exactly once")
  assert.equal(afterOpenSend.draft, "", "draft clears after open-bar send")

  // 5: Plus button from unfocused window opens the + menu without moving the bar
  await w.focusA()
  await w.evalJson(`document.querySelector("[data-prompt-input]").focus(); return true;`)
  await new Promise(resolve => setTimeout(resolve, 150))
  await w.focusB()
  const plusBox = await w.evalJson(`const r = document.querySelector(".prompt-plus").getBoundingClientRect(); return { cx: r.left + r.width / 2, cy: r.top + r.height / 2, top: Math.round(r.top) }`)
  await w.touchPress(plusBox.cx, plusBox.cy, 70)
  const afterPlus = await w.evalJson(`return { menuOpen: Boolean(document.querySelector(".prompt-plus-menu")), top: Math.round(document.querySelector(".prompt-plus").getBoundingClientRect().top) }`)
  assert.equal(afterPlus.menuOpen, true, "plus button opens + menu on first press from unfocused window")
  assert.equal(afterPlus.top, plusBox.top, "plus button stays in place")
  // Close + menu cleanly before Stop check
  await w.evalJson(`document.querySelector(".phone-sheet-scrim, [data-sheet-back]")?.click(); return true;`)
  await new Promise(resolve => setTimeout(resolve, 200))

  // 6: Stop button in the same slot from unfocused window stays put and cancels turn once
  await w.focusA()
  await w.evalJson(`window.__stops.length = 0; window.__setAgentWorking(true); document.querySelector("[data-prompt-input]").focus(); return true;`)
  await new Promise(resolve => setTimeout(resolve, 200))
  await w.focusB()
  const stopBox = await w.evalJson(`
    window.__resetTrace();
    const btn = document.querySelector(".send-button");
    const r = btn.getBoundingClientRect();
    return { action: btn.getAttribute("data-action"), disabled: btn.disabled, cx: r.left + r.width / 2, cy: r.top + r.height / 2, top: Math.round(r.top), menuOpen: Boolean(document.querySelector(".prompt-plus-menu")) };
  `)
  assert.equal(stopBox.action, "stop-turn", "Stop occupies the Send button slot while agent is working")
  await w.touchPress(stopBox.cx, stopBox.cy, 70)
  const afterStop = await w.evalJson(`return { stops: window.__stops.length, top: Math.round(document.querySelector(".send-button").getBoundingClientRect().top), exp: document.querySelector("[data-prompt-bar]").getAttribute("data-phone-expanded"), trace: window.__trace }`)
  assert.equal(afterStop.stops, 1, `Stop fires once on first press from unfocused window; stopBox=${JSON.stringify(stopBox)} trace=${JSON.stringify(afterStop.trace)}`)
  assert.equal(afterStop.top, stopBox.top, "Stop button stays in place")
  assert.equal(afterStop.exp, "false", "Stop press does not open prompt bar")

  // 7: Voice conversation Hang up / End from unfocused window stays put and ends without opening bar
  await w.focusA()
  await w.evalJson(`document.querySelector(".phone-floating button[aria-label^='Close']")?.click(); window.__voiceOps.length = 0; return true;`)
  await new Promise(resolve => setTimeout(resolve, 200))
  const talkBox = await w.evalJson(`const b = document.querySelector("[data-tooltip='Talk'], [aria-label='Talk']"); const r = b?.getBoundingClientRect(); return r ? { cx: r.left + r.width / 2, cy: r.top + r.height / 2 } : null`)
  assert.ok(talkBox, "Talk button visible")
  await w.touchPress(talkBox.cx, talkBox.cy, 60)
  await new Promise(resolve => setTimeout(resolve, 200))
  await w.evalJson(`document.querySelector("[data-prompt-input]").focus(); return true;`)
  await new Promise(resolve => setTimeout(resolve, 150))
  await w.focusB()
  const endBox = await w.evalJson(`
    window.__resetTrace();
    const b = document.querySelector("[data-action='voice-conversation-end']");
    const r = b?.getBoundingClientRect();
    return r ? { cx: r.left + r.width / 2, cy: r.top + r.height / 2, top: Math.round(r.top), hit: document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2)?.getAttribute?.("data-action") ?? document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2)?.tagName } : null
  `)
  assert.ok(endBox, "voice pill End / Hang up button visible")
  await w.touchPress(endBox.cx, endBox.cy, 70)
  const afterEnd = await w.evalJson(`return { ops: window.__voiceOps, exp: document.querySelector("[data-prompt-bar]").getAttribute("data-phone-expanded"), pillGone: !document.querySelector("[data-voice-conversation-pill]"), trace: window.__trace }`)
  assert.ok(afterEnd.ops.includes("end") && afterEnd.pillGone, `Hang up / End must fire on first press: endBox=${JSON.stringify(endBox)} after=${JSON.stringify(afterEnd)}`)
  assert.equal(afterEnd.exp, "false", "Hang up press must not expand prompt bar")
})

test("row 2275: phone light theme renders cleanly and sends on first touch from unfocused window", { timeout: 60_000 }, async t => {
  if (!canRunTwoWindow && !process.env.REQUIRE_TWO_WINDOW_TESTS) {
    t.skip("Two-window X11 Chromium test requires Chrome, xdotool, and DISPLAY or Xvfb+openbox")
    return
  }
  const w = await openTwoWindows(t, { width: 432, height: 912, theme: "light", ownKeyboard: true, touch: true })
  await w.focusA()
  await w.evalJson(`document.querySelector("[data-prompt-input]").focus(); return true;`)
  await w.cdp("Input.insertText", { text: "Light theme send" })
  await new Promise(resolve => setTimeout(resolve, 150))
  await w.focusB()
  await w.screenshot("phone-light-unfocused-before-send")
  const box = await w.evalJson(`const r = document.querySelector(".send-button").getBoundingClientRect(); return { cx: r.left + r.width / 2, cy: r.top + r.height / 2 }`)
  await w.touchPress(box.cx, box.cy, 70)
  const sent = await w.evalJson(`return window.__sent.length`)
  assert.equal(sent, 1, "light theme phone sends once from unfocused window")
  await w.screenshot("phone-light-after-send")
})

test("row 2275: desktop keyboard users keep textarea focus across window switches", { timeout: 60_000 }, async t => {
  if (!canRunTwoWindow && !process.env.REQUIRE_TWO_WINDOW_TESTS) {
    t.skip("Two-window X11 Chromium test requires Chrome, xdotool, and DISPLAY or Xvfb+openbox")
    return
  }
  const w = await openTwoWindows(t, { width: 1440, height: 900, theme: "dark", ownKeyboard: false, touch: false })
  await w.focusA()
  await w.evalJson(`document.querySelector("[data-prompt-input]").focus(); return true;`)
  await w.cdp("Input.insertText", { text: "Before switch " })
  await w.focusB()
  const blurred = await w.evalJson(`return { foc: document.hasFocus(), act: document.activeElement?.tagName }`)
  assert.equal(blurred.foc, false, "desktop Window A really lost focus")
  assert.equal(blurred.act, "TEXTAREA", "desktop preserves textarea activeElement across Alt-Tab")
  await w.focusA()
  await w.cdp("Input.insertText", { text: "and after" })
  const after = await w.evalJson(`return { foc: document.hasFocus(), act: document.activeElement?.tagName, val: document.querySelector("[data-prompt-input]").value }`)
  assert.equal(after.foc, true)
  assert.equal(after.act, "TEXTAREA", "desktop restores textarea focus on return")
  assert.equal(after.val, "Before switch and after", "desktop keyboard user keeps typing right after switching back")
  await w.screenshot("desktop-dark-after-switch")
})
