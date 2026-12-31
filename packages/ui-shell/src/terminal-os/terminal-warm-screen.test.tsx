// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { StrictMode, act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, createStore, kernelTerminalsResource, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { MachineTerminal } from "./room-terminal.js"
import { cachedRoomTerminalEmulator, setRoomTerminalEmulatorForTests } from "./room-terminal-emulator.js"
import {
  clearAllKeptTerminalScreens,
  clearKeptTerminalScreen,
  clearKeptTerminalScreensForRoom,
  keepTerminalScreensOf,
  keptTerminalScreen,
  keptTerminalScreenBytes,
  MAX_TOTAL_TERMINAL_SCREEN_BYTES,
  pruneKeptTerminalScreens,
  recordKeptTerminalOutput,
  recordKeptTerminalViewState,
  setKeptTerminalScreensSuspended,
  terminalScreenKey,
} from "./kept-terminal-screens.js"
import { RoomTerminalSession } from "./data/room-terminal-session.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

test("warm MachineTerminal reopen paints cached terminal output synchronously, restores scroll/size, and follows from cached offset after replay finishes", async t => {
  const previous = { observer: window.ResizeObserver, matchMedia: window.matchMedia, scrollIntoView: window.HTMLElement.prototype.scrollIntoView }
  window.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver
  window.matchMedia = (() => ({ matches: false, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia
  window.HTMLElement.prototype.scrollIntoView = () => {}

  const writes: { text: string; replayed: boolean | undefined }[] = []
  let resets = 0
  let readies = 0
  let restoredScroll: { viewportY: number; atBottom: boolean } | null = null
  let receivedInitialSize: { cols: number; rows: number } | undefined
  let resolveInitialWrite: (() => void) | null = null
  setRoomTerminalEmulatorForTests((_host, handlers) => {
    receivedInitialSize = handlers.initialSize
    return {
      screen: {
        reset() { resets += 1 },
        ready() { readies += 1 },
        write: (data, replayed) => {
          writes.push({ text: new TextDecoder().decode(data), replayed })
          if (replayed) {
            return new Promise<void>(resolve => { resolveInitialWrite = resolve })
          }
          return Promise.resolve()
        },
      },
      fit: () => ({ cols: 90, rows: 30 }),
      focus() {},
      applyTheme() {},
      scrollState: () => ({ cols: 90, rows: 30, viewportY: 14, atBottom: false }),
      restoreScroll(state) { restoredScroll = state },
      dispose() {},
    }
  })

  assert.equal(typeof cachedRoomTerminalEmulator(), "function", "loaded emulator must be synchronously accessible on warm reopen")

  const kernelId = "k1" as KernelId
  const terminal = {
    terminal_id: "t1",
    scope: "kernel" as const,
    session_id: undefined,
    title: "Terminal 1",
    program: "/bin/bash",
    working_directory: "/home/user",
    cols: 90,
    rows: 30,
    user_interacted: false,
    created_at_ms: 1,
    output_offset: 18,
    dropped_input_bytes: 0,
    host_agent: undefined,
    status: { state: "running" as const },
    driver: { state: "free" as const },
    opened_by: { kind: "user" as const },
  }

  const followedOffsets: number[] = []
  const operations: string[] = []
  const client = {
    send: async (request: { RoomTerminal: { operation: { operation: string } } }) => {
      const op = request.RoomTerminal.operation.operation
      operations.push(op)
      if (op === "list") return { RoomTerminal: { result: { result: "listed", terminals: [terminal], unavailable: [] } } }
      return { RoomTerminal: { result: { result: "resized", terminal } } }
    },
    followRoomTerminal: (_target: unknown, _terminalId: string, fromOffset: number) => {
      followedOffsets.push(fromOffset)
      return { ended: new Promise<void>(() => {}), stop() {} }
    },
  }
  const host = { open: () => ({ client: Promise.resolve(client), close: async () => {} }) } as unknown as Parameters<typeof MachineTerminal>[0]["host"]
  const stopScreens = keepTerminalScreensOf(host)
  const key = terminalScreenKey(kernelId, null, terminal.terminal_id)
  recordKeptTerminalOutput(host, key, new TextEncoder().encode("user@box:~$ "), 12, true)
  recordKeptTerminalViewState(host, key, { cols: 90, rows: 30, viewportY: 14, atBottom: false })
  assert.equal(new TextDecoder().decode(keptTerminalScreen(host, key)!.bytes), "user@box:~$ ")

  const data = createDataStore({ principal: "user-1", persistence: null })
  data.put(kernelTerminalsResource, kernelId, undefined, [terminal])
  const kernelOutline = {
    id: kernelId,
    name: "Box",
    connectivity: { state: "connected" },
    availability: { shown: true, listed: true },
    link: { state: "ready", protocol: 1050 },
  }
  const kernelsStore = createStore({ byId: { [kernelId]: kernelOutline } })
  const navigator = { data, kernels: kernelsStore } as unknown as Navigator

  const frame = document.body.appendChild(document.createElement("div"))
  const root = createRoot(frame)
  t.after(async () => {
    await act(async () => root.unmount())
    frame.remove()
    stopScreens()
    clearAllKeptTerminalScreens()
    setKeptTerminalScreensSuspended(false)
    setRoomTerminalEmulatorForTests(null)
    window.ResizeObserver = previous.observer
    window.matchMedia = previous.matchMedia
    window.HTMLElement.prototype.scrollIntoView = previous.scrollIntoView
  })

  await act(async () => {
    root.render(<MachineTerminal navigator={navigator} host={host} selected={kernelOutline as never} kernels={[kernelOutline as never]} visible />)
  })

  assert.deepEqual(receivedInitialSize, { cols: 90, rows: 30 }, "warm reopen must initialize terminal at cached cols/rows")
  assert.equal(writes.length, 1, "warm reopen must queue cached terminal output on mount")
  assert.equal(writes[0]?.text, "user@box:~$ ")
  assert.equal(writes[0]?.replayed, true)
  assert.equal(resets, 0, "warm reopen with cached screen must not wipe screen with reset() before follow")
  assert.ok(readies >= 1, "warm reopen must call ready() after queueing cached bytes")

  // Live follow must NOT start until initial cached replay finishes so new output always comes strictly after replay.
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 15)) })
  assert.deepEqual(followedOffsets, [], "live follow must wait for cached replay write to settle before streaming new output")

  await act(async () => {
    resolveInitialWrite?.()
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  assert.deepEqual(restoredScroll, { viewportY: 14, atBottom: false }, "warm reopen must restore saved scroll position")
  assert.deepEqual(followedOffsets, [12], "session must follow directly from cached offset once replay finishes")
  assert.ok(!operations.includes("read_output"), "warm reopen must skip redundant offset-0 output replay")
})

test("terminal screen cache enforces per-terminal 64 KiB cap, total byte cap, host isolation, close/remote-close/room-close, lock, and sign-out", async () => {
  const hostA = {}
  const hostB = {}
  const stopA = keepTerminalScreensOf(hostA)
  const stopB = keepTerminalScreensOf(hostB)
  setKeptTerminalScreensSuspended(false)

  const kBig = terminalScreenKey("k1", null, "big")
  recordKeptTerminalOutput(hostA, kBig, new Uint8Array(40 * 1024).fill(65), 40 * 1024, true)
  assert.ok(keptTerminalScreen(hostA, kBig), "under 64 KiB stays cached")
  assert.equal(keptTerminalScreen(hostB, kBig), null, "hosts must not share kept terminal screens")
  recordKeptTerminalOutput(hostA, kBig, new Uint8Array(30 * 1024).fill(66), 70 * 1024, false)
  assert.equal(keptTerminalScreen(hostA, kBig), null, "exceeding 64 KiB drops the entry instead of slicing mid-escape-sequence")

  // Total byte cap across all terminals on one host
  const chunk = new Uint8Array(60 * 1024).fill(67)
  for (let i = 0; i < 12; i += 1) {
    recordKeptTerminalOutput(hostA, terminalScreenKey("k1", "room-a", `t-${i}`), chunk, chunk.length, true)
    assert.ok(keptTerminalScreenBytes(hostA) <= MAX_TOTAL_TERMINAL_SCREEN_BYTES, "host total bytes must stay <= MAX_TOTAL_TERMINAL_SCREEN_BYTES")
  }
  assert.equal(keptTerminalScreen(hostA, terminalScreenKey("k1", "room-a", "t-0")), null, "oldest terminal evicted under total byte budget")
  // Mid-stream reset=false after eviction must not seed a partial tail cache
  recordKeptTerminalOutput(hostA, terminalScreenKey("k1", "room-a", "t-0"), new TextEncoder().encode("tail-only"), 99_999, false)
  assert.equal(keptTerminalScreen(hostA, terminalScreenKey("k1", "room-a", "t-0")), null, "mid-stream chunk without reset baseline must not seed cache")

  // Remote close via pruneKeptTerminalScreens evicts vanished terminals
  const kStay = terminalScreenKey("k1", "room-a", "t-11")
  const kRemoteGone = terminalScreenKey("k1", "room-a", "t-10")
  assert.ok(keptTerminalScreen(hostA, kStay))
  assert.ok(keptTerminalScreen(hostA, kRemoteGone))
  pruneKeptTerminalScreens(hostA, "k1", "room-a", new Set(["t-11"]))
  assert.equal(keptTerminalScreen(hostA, kRemoteGone), null, "remotely closed terminal must be evicted")
  assert.ok(keptTerminalScreen(hostA, kStay), "still-open terminal remains cached")

  // Local close prevents post-close output/viewState writes
  clearKeptTerminalScreen(hostA, kStay)
  recordKeptTerminalOutput(hostA, kStay, new TextEncoder().encode("late"), 4, true)
  assert.equal(keptTerminalScreen(hostA, kStay), null, "closed terminal must not be re-cached")

  // Room close evicts only that Room's terminals
  const kRoomB = terminalScreenKey("k1", "room-b", "tb-1")
  const kMachine = terminalScreenKey("k1", null, "tm-1")
  recordKeptTerminalOutput(hostA, kRoomB, new TextEncoder().encode("room-b"), 6, true)
  recordKeptTerminalOutput(hostA, kMachine, new TextEncoder().encode("mach"), 4, true)
  clearKeptTerminalScreensForRoom(hostA, "k1", "room-b")
  assert.equal(keptTerminalScreen(hostA, kRoomB), null, "closing Room must evict its kept terminals")
  assert.ok(keptTerminalScreen(hostA, kMachine), "machine terminal outside closed Room stays cached")

  // Screen lock wipes all hosts immediately and blocks writes while locked
  recordKeptTerminalOutput(hostB, kMachine, new TextEncoder().encode("host-b"), 6, true)
  setKeptTerminalScreensSuspended(true)
  assert.equal(keptTerminalScreen(hostA, kMachine), null, "screen lock must clear host A")
  assert.equal(keptTerminalScreen(hostB, kMachine), null, "screen lock must clear host B")
  recordKeptTerminalOutput(hostA, terminalScreenKey("k1", null, "locked-write"), new TextEncoder().encode("secret"), 6, true)
  assert.equal(keptTerminalScreenBytes(hostA), 0, "no terminal output may be cached while locked")
  setKeptTerminalScreensSuspended(false)

  // Explicit full clear (used by sign-out cache clear) wipes all hosts
  recordKeptTerminalOutput(hostA, terminalScreenKey("k1", null, "signout-t"), new TextEncoder().encode("priv"), 4, true)
  assert.ok(keptTerminalScreenBytes(hostA) > 0)
  clearAllKeptTerminalScreens()
  assert.equal(keptTerminalScreenBytes(hostA), 0, "clearing all kept screens must wipe all hosts")

  stopA()
  stopB()
})

test("RoomTerminalSession awaits initialReady before following and serializes live output strictly after replay while accepting user input immediately", async () => {
  const order: string[] = []
  let finishReplay: (() => void) | null = null
  const initialReady = new Promise<void>(resolve => { finishReplay = () => { order.push("replay-done"); resolve() } })
  const sentInputs: string[] = []
  const outputHolder: { push: ((push: { data: Uint8Array; nextOffset: number; gap?: boolean }) => Promise<void>) | null } = { push: null }
  const client = {
    send: async (request: { RoomTerminal?: { operation?: { operation?: string; data_base64?: string } }; KernelTerminal?: { operation?: { operation?: string; data_base64?: string } } }) => {
      const op = (request.RoomTerminal ?? request.KernelTerminal)?.operation
      if (op?.operation === "input" && op.data_base64) {
        sentInputs.push(Buffer.from(op.data_base64, "base64").toString("utf8"))
        return { RoomTerminal: { result: { result: "input" } } }
      }
      return { RoomTerminal: { result: { result: "resized" } } }
    },
    followRoomTerminal: (_target: unknown, _terminalId: string, fromOffset: number, handlers: { output: (push: { data: Uint8Array; nextOffset: number; gap?: boolean }) => Promise<void> }) => {
      order.push(`follow:${fromOffset}`)
      outputHolder.push = handlers.output
      return { ended: new Promise<void>(() => {}), stop() {} }
    },
  }
  const session = new RoomTerminalSession({
    client: () => Promise.resolve(client as never),
    target: { sessionId: "room-order" },
    terminalId: "t-order",
    initialOffset: 10,
    initialReady,
    screen: {
      reset() { order.push("reset") },
      ready() { order.push("ready") },
      write: async (data, replayed) => { order.push(`write:${replayed ? "replayed" : "live"}:${new TextDecoder().decode(data)}`) },
    },
    onSummary() {},
    tabs: { streamedBy: () => ({ take() {}, end() {} }) },
  })
  session.start()
  // User types while cached replay is still running: keystroke must be sent immediately, never lost!
  session.input(new TextEncoder().encode("ls\r"))
  await new Promise(resolve => setTimeout(resolve, 15))
  assert.deepEqual(sentInputs, ["ls\r"], "user typing during replay must reach the live shell without loss")
  assert.deepEqual(order, [], "follow must not start before cached replay completes")

  finishReplay!()
  await new Promise(resolve => setTimeout(resolve, 15))
  assert.ok(outputHolder.push, "follow must start once replay finishes")
  await outputHolder.push({ data: new TextEncoder().encode("after-replay"), nextOffset: 22 })
  assert.deepEqual(order, ["replay-done", "follow:10", "write:live:after-replay"], "live output must arrive strictly after replay")
  session.stop()
})

test("real xterm Terminal + createSerializedTerminalScreen suppresses ANSI query replies during replay while preserving live typing and strict FIFO live write order", async t => {
  const xtermMod = await import("@xterm/xterm")
  const Terminal = xtermMod.Terminal ?? (xtermMod as unknown as { default: { Terminal: typeof xtermMod.Terminal } }).default.Terminal
  const { createSerializedTerminalScreen } = await import("./room-terminal-replay-guard.js")
  const prevMatchMedia = window.matchMedia
  const prevRaf = window.requestAnimationFrame
  const prevCaf = window.cancelAnimationFrame
  window.matchMedia = (() => ({ matches: false, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} })) as unknown as typeof window.matchMedia
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => setTimeout(() => cb(0), 0)) as unknown as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = ((id: number) => clearTimeout(id)) as unknown as typeof window.cancelAnimationFrame
  const host = document.body.appendChild(document.createElement("div"))
  const terminal = new Terminal({ cols: 80, rows: 24, allowProposedApi: true })
  terminal.open(host)
  let disposed = false
  const inputs: string[] = []
  const screen = createSerializedTerminalScreen(terminal, host, () => disposed)
  terminal.onData(data => { if (!disposed) inputs.push(data) })
  t.after(() => {
    disposed = true
    terminal.dispose()
    host.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCaf
  })

  // Queue a replayed chunk containing DSR (\x1b[6n), DA1 (\x1b[c), DA2 (\x1b[>c), and OSC 10 color query,
  // AND concurrently queue a live chunk right behind it.
  const replayWithQueries = new TextEncoder().encode("old-prompt\x1b[6n\x1b[c\x1b[>c\x1b]10;?\x07")
  const liveChunk = new TextEncoder().encode(" live-after")
  const replayDone = screen.write(replayWithQueries, true)
  const liveDone = screen.write(liveChunk, false)

  // Simulate user typing while replay is still queued/parsing: must NEVER be dropped!
  terminal.input("x", true)
  await Promise.all([replayDone, liveDone])

  // None of the replayed ANSI query responses (\x1b[...R, \x1b[?1;2c, \x1b[>0;276;0c, \x1b]10;rgb:...) may appear in inputs!
  const joined = inputs.join("")
  assert.ok(!joined.includes("\x1b["), `replay ANSI query replies must never reach live shell, got ${JSON.stringify(inputs)}`)
  assert.ok(!joined.includes("\x1b]"), `replay OSC query replies must never reach live shell, got ${JSON.stringify(inputs)}`)
  assert.ok(joined.includes("x"), `user typing during replay must not be lost, got ${JSON.stringify(inputs)}`)
  const line0 = terminal.buffer.active.getLine(0)?.translateToString(true) ?? ""
  assert.equal(line0, "old-prompt live-after", "live output queued during replay must render strictly after replay")

  // Verify live ANSI query AFTER replay still works normally (suppressor only active during replayed writes)
  const beforeLiveQuery = inputs.length
  await screen.write(new TextEncoder().encode("\x1b[6n"), false)
  assert.ok(inputs.slice(beforeLiveQuery).some(s => s.includes("R")), "live DSR query after replay must still answer normally")
})

test("MachineTerminal performs zero link/subscription side effects during render under StrictMode and paints cached output on first mount", async t => {
  const previous = { observer: window.ResizeObserver, matchMedia: window.matchMedia, scrollIntoView: window.HTMLElement.prototype.scrollIntoView }
  window.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver
  window.matchMedia = (() => ({ matches: false, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia
  window.HTMLElement.prototype.scrollIntoView = () => {}

  const writes: string[] = []
  setRoomTerminalEmulatorForTests((_host, _handlers) => ({
    screen: {
      reset() {},
      ready() {},
      write: data => { writes.push(new TextDecoder().decode(data)); return Promise.resolve() },
    },
    fit: () => ({ cols: 80, rows: 24 }),
    focus() {},
    applyTheme() {},
    scrollState: () => ({ cols: 80, rows: 24, viewportY: 0, atBottom: true }),
    restoreScroll() {},
    dispose() {},
  }))

  const kernelId = "k-strict" as KernelId
  const terminal = {
    terminal_id: "t-strict",
    scope: "kernel" as const,
    session_id: undefined,
    title: "Terminal 1",
    program: "/bin/bash",
    working_directory: "/home/user",
    cols: 80,
    rows: 24,
    user_interacted: false,
    created_at_ms: 1,
    output_offset: 12,
    dropped_input_bytes: 0,
    host_agent: undefined,
    status: { state: "running" as const },
    driver: { state: "free" as const },
    opened_by: { kind: "user" as const },
  }

  let openCalls = 0
  let closeCalls = 0
  let rendering = false
  let openedDuringRender = 0
  const client = {
    send: async (request: { RoomTerminal: { operation: { operation: string } } }) => {
      if (request.RoomTerminal.operation.operation === "list") return { RoomTerminal: { result: { result: "listed", terminals: [terminal], unavailable: [] } } }
      return { RoomTerminal: { result: { result: "resized", terminal } } }
    },
    followRoomTerminal: () => ({ ended: new Promise<void>(() => {}), stop() {} }),
  }
  const host = {
    open: () => {
      openCalls += 1
      if (rendering) openedDuringRender += 1
      return { client: Promise.resolve(client), close: async () => { closeCalls += 1 } }
    },
  } as unknown as Parameters<typeof MachineTerminal>[0]["host"]

  const stopScreens = keepTerminalScreensOf(host)
  recordKeptTerminalOutput(host, terminalScreenKey(kernelId, null, terminal.terminal_id), new TextEncoder().encode("strict-cached$ "), 15, true)
  const data = createDataStore({ principal: "user-1", persistence: null })
  data.put(kernelTerminalsResource, kernelId, undefined, [terminal])
  const kernelOutline = {
    id: kernelId,
    name: "StrictBox",
    connectivity: { state: "connected" },
    availability: { shown: true, listed: true },
    link: { state: "ready", protocol: 1050 },
  }
  const navigator = { data, kernels: createStore({ byId: { [kernelId]: kernelOutline } }) } as unknown as Navigator

  const BeforeRender = () => {
    rendering = true
    return null
  }
  const AfterRender = () => {
    rendering = false
    return null
  }

  const frame = document.body.appendChild(document.createElement("div"))
  const root = createRoot(frame)
  t.after(async () => {
    await act(async () => root.unmount())
    frame.remove()
    stopScreens()
    clearAllKeptTerminalScreens()
    setKeptTerminalScreensSuspended(false)
    setRoomTerminalEmulatorForTests(null)
    window.ResizeObserver = previous.observer
    window.matchMedia = previous.matchMedia
    window.HTMLElement.prototype.scrollIntoView = previous.scrollIntoView
  })

  await act(async () => {
    root.render(
      <StrictMode>
        <BeforeRender />
        <MachineTerminal navigator={navigator} host={host} selected={kernelOutline as never} kernels={[kernelOutline as never]} visible />
        <AfterRender />
      </StrictMode>,
    )
  })
  rendering = false

  assert.equal(openedDuringRender, 0, "MachineTerminal must never call holdTerminalLink/host.open during render")
  assert.ok(writes.some(w => w.includes("strict-cached$ ")), "cached terminal bytes must still paint on first mount without waiting for a second step")
  // Unmount cleanly and verify no leaked host.open handles (note keepTerminalLink retains a shared link briefly until host closes or releases,
  // so verify StrictMode double-render didn't open more links than committed mounts!)
  assert.ok(openCalls <= 2, `StrictMode mount should not leak extra render-time opens (got ${openCalls}, closed ${closeCalls})`)
})
