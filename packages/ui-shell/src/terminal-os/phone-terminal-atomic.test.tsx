// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import path from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, createStore, decodeWindowResources, kernelTerminalsResource, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import type { RoomBrowserClient, RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { phonePromptStyles } from "./phone-prompt-styles.js"
import { MachineTerminal, prepareMachineTerminal } from "./room-terminal.js"
import { RememberedTerminalShell } from "./programs/terminal-window.js"
import { compactScreen } from "./use-compact.js"
import { setRoomTerminalEmulatorForTests, type CreateRoomTerminalEmulator } from "./room-terminal-emulator.js"
import { RoomTerminalSession, type RoomTerminalKernelClient, type RoomTerminalSessionDeps } from "./data/room-terminal-session.js"
import { keepTerminalLinksOf } from "./kept-terminal-links.js"
import { keepTerminalScreensOf } from "./kept-terminal-screens.js"

await decodeWindowResources()

const here = path.dirname(fileURLToPath(import.meta.url))
const srcDir = here.replace(/\/dist(\/|$)/, "/src$1")

test("Phone Terminal 1-line prompt: RoomTerminalSession skips redundant Resize RPC when initial mount matches PTY initialSize", async () => {
  const sent: unknown[] = []
  const client: RoomTerminalKernelClient = {
    send: (async (req: unknown) => {
      sent.push(req)
      return { RoomTerminal: { result: { result: "resized" } } }
    }) as RoomTerminalKernelClient["send"],
    followRoomTerminal: () => ({ stop: () => {}, ended: new Promise<void>(() => {}) }),
  }
  const deps = {
    client: async () => client,
    target: { scope: "kernel" } as never,
    terminalId: "term-1",
    screen: { reset: () => {}, ready: () => {}, write: async () => {} },
    onSummary: () => {},
    tabs: { streamedBy: () => ({ take: () => {}, end: () => {} }) },
    initialSize: { cols: 35, rows: 31 },
  } as RoomTerminalSessionDeps
  const session = new RoomTerminalSession(deps)
  // Non-forced resize matching initialSize must NOT send a Resize RPC (prevents SIGWINCH prompt redraw).
  session.resize(35, 31, false)
  await new Promise(r => setTimeout(r, 20))
  assert.equal(sent.length, 0, "matching initialSize must send 0 Resize RPCs")

  // Different size MUST send Resize RPC.
  session.resize(40, 31, false)
  await new Promise(r => setTimeout(r, 20))
  assert.equal(sent.length, 1, "changed size must send Resize RPC")

  // Forced resize (e.g. tab switch) MUST send Resize RPC even when size matches.
  session.resize(40, 31, true)
  await new Promise(r => setTimeout(r, 20))
  assert.equal(sent.length, 2, "forced resize must still send Resize RPC")
  session.stop()
})

test("Phone Terminal atomic open: prepareMachineTerminal probes compact layout size before opening PTY", async t => {
  const kernelId = "k-phone-term" as KernelId
  const shell = document.createElement("div")
  shell.className = "terminal-os"
  shell.innerHTML = `<div class="shell"><main class="desktop"><div class="window-layer"></div></main></div>`
  document.body.append(shell)

  const openSizes: Array<{ cols: number; rows: number }> = []
  const fakeClient: RoomBrowserClient = {
    send: (async (req: unknown) => {
      const op = (req as { KernelTerminal?: { operation?: { operation?: string; cols?: number; rows?: number } } }).KernelTerminal?.operation
      if (op?.operation === "list") {
        return { RoomTerminal: { result: { result: "listed", terminals: [], unavailable: [] } } }
      }
      if (op?.operation === "open") {
        openSizes.push({ cols: op.cols ?? 0, rows: op.rows ?? 0 })
        return {
          RoomTerminal: {
            result: {
              result: "opened",
              terminal: {
                terminal_id: "t-phone-1",
                scope: "kernel",
                title: "Terminal 1",
                program: "/bin/bash",
                working_directory: "/home/user",
                cols: op.cols ?? 35,
                rows: op.rows ?? 31,
                status: { state: "running" },
                driver: { state: "free" },
                opened_by: { kind: "user" },
                user_interacted: false,
                created_at_ms: 1,
                output_offset: 0,
                dropped_input_bytes: 0,
                host_agent: null,
              },
            },
          },
        }
      }
      throw new Error(`unexpected request: ${JSON.stringify(req)}`)
    }) as RoomBrowserClient["send"],
    followRoomTerminal: (_target: unknown, _id: string, _offset: number, handlers: { output?: (push: unknown) => void }) => {
      queueMicrotask(() => {
        void handlers.output?.({
          gap: false,
          data: new TextEncoder().encode("user@phone:~$ "),
          nextOffset: 14,
        })
      })
      return { stop: () => {}, ended: new Promise<void>(() => {}) }
    },
  } as unknown as RoomBrowserClient

  const host = {
    open: () => ({
      client: Promise.resolve(fakeClient),
      close: async () => {},
    }),
  } as unknown as RoomBrowserHost

  const releaseLinks = keepTerminalLinksOf(host)
  const releaseScreens = keepTerminalScreensOf(host)
  const data = createDataStore({ principal: "person", persistence: null })
  const navigator = {
    kernels: { get: () => ({ byId: { [kernelId]: { link: { state: "ready", protocol: 1052 } } } }) },
    data,
  } as unknown as Navigator

  let probedInsideWindowBody = false
  let probedOpenWindowReserve = false
  const fakeCreate: CreateRoomTerminalEmulator = surface => {
    const frame = surface.closest<HTMLElement>(".window-frame")
    probedInsideWindowBody = Boolean(surface.closest(".window-frame > .window-body > [data-terminal-window]"))
    const reserve = frame?.style.getPropertyValue("--phone-prompt-reserve") ?? ""
    probedOpenWindowReserve = reserve.includes("--phone-prompt-height") && !reserve.includes("--phone-dock-height")
    return {
      screen: { reset: () => {}, ready: () => {}, write: async () => {} },
      fit: () => ({ cols: 35, rows: 31 }),
      focus: () => {},
      applyTheme: () => {},
      dispose: () => {},
    }
  }
  setRoomTerminalEmulatorForTests(fakeCreate)
  t.after(() => {
    setRoomTerminalEmulatorForTests(null)
    releaseLinks()
    releaseScreens()
    shell.remove()
  })

  await (prepareMachineTerminal as (h: RoomBrowserHost, n: Navigator, k: KernelId, maxMs?: number, compact?: boolean) => Promise<void> | null)(
    host,
    navigator,
    kernelId,
    240,
    true,
  )

  assert.equal(probedInsideWindowBody, true, "compact size probe must wrap inside .window-frame > .window-body so phone padding-top matches real Terminal height")
  assert.equal(probedOpenWindowReserve, true, "compact size probe must use open-window --phone-prompt-reserve (excluding hidden Dock) so initial PTY rows match opened phone Terminal without SIGWINCH")
  assert.deepEqual(openSizes, [{ cols: 35, rows: 31 }], "compact prepareMachineTerminal must open PTY with measured phone cols/rows")
  const stored = data.view(kernelTerminalsResource, kernelId, undefined)
  assert.equal(stored.state, "data")
  if (stored.state === "data") {
    assert.equal(stored.data.length, 1)
    assert.equal(stored.data[0]?.cols, 35)
    assert.equal(stored.data[0]?.rows, 31)
  }
})

test("Phone Terminal & prompt bar & project touch hover source invariants", () => {
  const indexSrc = readFileSync(path.join(srcDir, "index.tsx"), "utf8")
  assert.doesNotMatch(
    indexSrc,
    /if\s*\(\s*!compact\s*&&\s*feature\s*===\s*"terminal"/,
    "index.tsx must run Terminal preparation on phone as well as desktop",
  )
  assert.match(
    phonePromptStyles,
    /\.terminal-os\s+\.shell\[data-phone-window="true"\]\s*>\s*\.prompt-bar\s*\{[^}]*transition:\s*none/,
    "phone prompt bar must snap to its resting window height immediately when a phone window opens",
  )
  const projectSrc = readFileSync(path.join(srcDir, "project-window.tsx"), "utf8")
  assert.match(
    projectSrc,
    /onPointerEnter=\{event\s*=>\s*\{\s*if\s*\(compact\s*\|\|\s*event\.pointerType\s*===\s*"touch"\)\s*return/,
    "ProjectWindow must ignore hover flyouts on compact/touch devices",
  )
})

test("Phone Terminal Frame-1 keys: phone Terminal renders Ctrl/Esc/Tab/Arrows key row immediately before the machine answers", async t => {
  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query === compactScreen,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
  })
  const kernelId = "k-slow" as KernelId
  const kernel = {
    id: kernelId,
    name: "slow-box",
    availability: { listed: true, machineUp: true },
    connectivity: { state: "connected", protocol: 1052 },
  } as unknown as OutlineKernel
  const data = createDataStore({ principal: "person", persistence: null })
  const navigator = {
    kernels: createStore({ order: [kernelId], byId: { [kernelId]: { link: { state: "ready", protocol: 1052 } } } }),
    data,
  } as unknown as Navigator
  const browserHost = {
    open: () => ({ client: new Promise<RoomBrowserClient>(() => {}), close: async () => {} }),
  } as unknown as RoomBrowserHost

  // 1) RememberedTerminalShell on phone (while room-terminal chunk loads) already shows the Terminal keys bar.
  await act(async () => {
    root.render(<RememberedTerminalShell navigator={navigator} kernel={kernel} />)
  })
  assert.ok(host.querySelector('[role="toolbar"][aria-label="Terminal keys"]'), "RememberedTerminalShell on phone must render PhoneTerminalKeys on frame 1")
  assert.ok(host.querySelector('[data-terminal-key="Ctrl"]'), "RememberedTerminalShell renders Ctrl key")
  assert.ok(host.querySelector('[data-terminal-key="Esc"]'), "RememberedTerminalShell renders Esc key")
  assert.ok(host.querySelector('[data-terminal-key="Tab"]'), "RememberedTerminalShell renders Tab key")

  // 2) MachineTerminal on phone while waiting on a slow machine (entries.length === 0) already shows the Terminal keys bar.
  await act(async () => {
    root.render(<MachineTerminal navigator={navigator} host={browserHost} selected={kernel} kernels={[kernel]} visible />)
  })
  const keysToolbar = host.querySelector('[role="toolbar"][aria-label="Terminal keys"]')
  assert.ok(keysToolbar, "MachineTerminal on phone must render PhoneTerminalKeys on frame 1 while waiting on slow machine")
  assert.ok(host.querySelector('[data-terminal-key="Ctrl"]'), "MachineTerminal renders Ctrl key before machine answers")
  assert.ok(host.querySelector('[data-terminal-key="Dictate"]'), "MachineTerminal renders Dictate button on frame 1 so row never shifts when PTY arrives")
})

test("Phone Terminal fast prepare: compact size measurement overlaps link/list instead of running serially after list", async t => {
  const kernelId = "k-overlap" as KernelId
  const shell = document.createElement("div")
  shell.className = "terminal-os"
  shell.innerHTML = `<div class="shell"><main class="desktop"><div class="window-layer"></div></main></div>`
  document.body.append(shell)

  let listStartedBeforeProbe = false
  let probeDoneBeforeListResolved = false
  let resolveList!: () => void
  const listGate = new Promise<void>(r => { resolveList = r })
  const fakeClient: RoomBrowserClient = {
    send: (async (req: unknown) => {
      const op = (req as { KernelTerminal?: { operation?: { operation?: string } } }).KernelTerminal?.operation
      if (op?.operation === "list") {
        listStartedBeforeProbe = true
        await listGate
        return { RoomTerminal: { result: { result: "listed", terminals: [], unavailable: [] } } }
      }
      if (op?.operation === "open") {
        return {
          RoomTerminal: {
            result: {
              result: "opened",
              terminal: {
                terminal_id: "t-ov-1", scope: "kernel", title: "Terminal 1", program: "/bin/bash", working_directory: "/home/user",
                cols: 35, rows: 31, status: { state: "running" }, driver: { state: "free" }, opened_by: { kind: "user" },
                user_interacted: false, created_at_ms: 1, output_offset: 0, dropped_input_bytes: 0, host_agent: null,
              },
            },
          },
        }
      }
      throw new Error(`unexpected: ${JSON.stringify(req)}`)
    }) as RoomBrowserClient["send"],
    followRoomTerminal: (_t: unknown, _id: string, _off: number, h: { output?: (p: unknown) => void }) => {
      queueMicrotask(() => { void h.output?.({ gap: false, data: new TextEncoder().encode("$ "), nextOffset: 2 }) })
      return { stop: () => {}, ended: new Promise<void>(() => {}) }
    },
  } as unknown as RoomBrowserClient

  const browserHost = {
    open: () => ({ client: Promise.resolve(fakeClient), close: async () => {} }),
  } as unknown as RoomBrowserHost
  const releaseLinks = keepTerminalLinksOf(browserHost)
  const releaseScreens = keepTerminalScreensOf(browserHost)
  const data = createDataStore({ principal: "person", persistence: null })
  const navigator = { kernels: { get: () => ({ byId: { [kernelId]: { link: { state: "ready", protocol: 1052 } } } }) }, data } as unknown as Navigator

  setRoomTerminalEmulatorForTests(() => ({
    screen: { reset: () => {}, ready: () => {}, write: async () => {} },
    fit: () => {
      probeDoneBeforeListResolved = true
      return { cols: 35, rows: 31 }
    },
    focus: () => {}, applyTheme: () => {}, dispose: () => {},
  }))
  t.after(() => {
    setRoomTerminalEmulatorForTests(null)
    releaseLinks()
    releaseScreens()
    shell.remove()
  })

  const prep = prepareMachineTerminal(browserHost, navigator, kernelId, 240, true)
  await new Promise(r => setTimeout(r, 15))
  assert.equal(listStartedBeforeProbe, true)
  assert.equal(probeDoneBeforeListResolved, true, "compact size probe must finish in parallel while ListMachineTerminals is still in flight")
  resolveList()
  await prep
})
