// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type DictationRecorder, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { registerBrowserKeyboardTarget, notifyBrowserKeyboardTap, type BrowserKeyboardTarget } from "../kernel-browser/phone-keyboard-sink.js"
import { DataProvider } from "./data/data-context.js"
import { computeKeyRects } from "./phone-keyboard/hit-resolver.js"
import PhoneKeyboardHost from "./phone-keyboard/keyboard-view.js"
import { PhoneTerminalKeys, type PhoneTerminalDictation } from "./phone-terminal-keys.js"
import RoomTerminal, { MachineTerminal } from "./room-terminal.js"
import { setRoomTerminalEmulatorForTests } from "./room-terminal-emulator.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const speech = new Uint8Array(16_000 * 2).fill(5)
const settle = (ms = 40) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

function makeDictationRecorder(): DictationRecorder {
  return {
    async begin() {
      return {
        stop: async () => speech,
        abort() {},
      }
    },
  }
}

function makeDictationNavigator(transcribedText: string): Navigator {
  const kernels = { order: ["k1"], byId: { k1: { id: "k1", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" } } } }
  return {
    kernels: { get: () => kernels, subscribe: () => () => {} },
    openViewLink: () => () => {},
    dictation: {
      async status() {
        return {
          configured: true,
          keyState: "notRequired",
          service: "local",
          vaultKey: null,
          modelId: "base.en",
          languages: ["en"],
          autoDetect: false,
          languagesChosen: false,
          modelSizeBytes: 5,
          better: null,
          model: { state: "ready" },
        }
      },
      async transcribe() {
        return transcribedText
      },
      async downloadModel() {},
      async close() {},
    },
  } as unknown as Navigator
}

async function tapKeyboardAction(host: HTMLElement, action: string) {
  const grid = host.querySelector<HTMLElement>("[data-kbd-grid]")!
  const rect = new window.DOMRect(0, 0, 360, 238)
  grid.getBoundingClientRect = () => rect
  const hit = computeKeyRects("alpha", "en", rect).find(k => k.key.action === action)!
  await act(async () => {
    grid.dispatchEvent(new window.MouseEvent("pointerdown", { clientX: hit.cx, clientY: hit.cy, bubbles: true, cancelable: true }))
  })
  await act(async () => {
    grid.dispatchEvent(new window.MouseEvent("pointerup", { clientX: hit.cx, clientY: hit.cy, bubbles: true, cancelable: true }))
  })
}

function makeTerminalHost(sentInputs: string[], terminalId: string, title: string) {
  const terminal = { terminal_id: terminalId, title, status: { state: "running" }, driver: { state: "free" } }
  const client = {
    send: async (request: Record<string, { operation?: { operation?: string; data_base64?: string } }>) => {
      const op = Object.values(request)[0]?.operation
      if (op?.operation === "input" && typeof op.data_base64 === "string") {
        sentInputs.push(Buffer.from(op.data_base64, "base64").toString("utf8"))
        return { RoomTerminal: { result: { result: "accepted", terminal } } }
      }
      const result = op?.operation === "list"
        ? { result: "listed", terminals: [terminal], unavailable: [] }
        : op?.operation === "snapshot"
          ? { result: "snapshot", terminal, data_base64: "", start_offset: 0, next_offset: 0, truncated: false }
          : { result: "resized", terminal }
      return { RoomTerminal: { result } }
    },
    followRoomTerminal: () => ({ ended: new Promise(() => {}), stop() {} }),
  }
  return { open: () => ({ client: Promise.resolve(client), close: async () => {} }) } as unknown as Parameters<typeof RoomTerminal>[0]["host"]
}

test("Row 2431: PhoneTerminalKeys renders Dictate button in idle state and swaps to inline controls while dictating", async t => {
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let toggled = 0, cancelled = 0
  const baseDictation: PhoneTerminalDictation = {
    phase: "idle",
    levels: [],
    problem: null,
    canUnmuteMic: false,
    unmuting: false,
    onToggle: () => { toggled++ },
    onCancel: () => { cancelled++ },
    onUnmuteAndRetry: () => {},
    onDismissProblem: () => {},
  }

  await act(async () => { root.render(<PhoneTerminalKeys ctrl={false} toggle={() => {}} pressKey={() => {}} dictation={baseDictation} />) })
  const micBtn = host.querySelector<HTMLButtonElement>('[data-terminal-key="Dictate"][data-action="terminal-dictate"]')
  assert.equal(micBtn !== null, true, "PhoneTerminalKeys renders a Dictate button")
  assert.equal(micBtn?.getAttribute("aria-label"), "Dictate into terminal")
  assert.equal(host.querySelector('[data-terminal-key="Ctrl"]') !== null, true, "Ctrl key remains present while idle")

  await act(async () => { micBtn!.click() })
  assert.equal(toggled, 1, "tapping Dictate calls onToggle")

  await act(async () => {
    root.render(<PhoneTerminalKeys ctrl={false} toggle={() => {}} pressKey={() => {}} dictation={{ ...baseDictation, phase: "listening", levels: [0.4, 0.7] }} />)
  })
  assert.equal(host.querySelector('[data-action="terminal-dictation-stop"]') !== null, true, "listening phase swaps to inline stop control")
  assert.equal(host.querySelector('[data-action="terminal-dictation-cancel"]') !== null, true, "listening phase shows inline cancel control")
  assert.equal(host.querySelector('[data-terminal-key="Ctrl"]') === null, true, "inline dictation replaces key buttons in-place")
  await act(async () => { host.querySelector<HTMLButtonElement>('[data-action="terminal-dictation-cancel"]')!.click() })
  assert.equal(cancelled, 1, "cancel button invokes onCancel")

  await act(async () => {
    root.render(<PhoneTerminalKeys ctrl={false} toggle={() => {}} pressKey={() => {}} dictation={{ ...baseDictation, problem: "Microphone permission was denied." }} />)
  })
  assert.equal(host.querySelector("[data-dictation-problem]") !== null, true, "dictation error renders DictationBanner")

  const { phoneTerminalStyles } = await import("./phone-terminal-styles.js")
  const { phoneKeyboardStyles } = await import("./phone-keyboard/keyboard-styles.js")
  assert.match(phoneTerminalStyles, /\.phone-terminal-keys\[data-terminal-dictating="true"\]\s*\{\s*height:\s*auto;\s*min-height:\s*var\(--touch-target\)/, "dictating terminal key bar allows pill to grow past 44px so 44px Stop/Cancel buttons stay inside the pill border")
  assert.doesNotMatch(phoneTerminalStyles, /\.phone-terminal-keys\s*>\s*\.dictation-inline\s*\{[^}]*height:\s*100%/, "dictation-inline must not be clamped to 100% of a 44px bar")
  assert.match(phoneKeyboardStyles, /\[data-inapp-keyboard-scope="terminal"\]\s+\.phone-terminal-keys\s*\{\s*bottom:\s*calc\(var\(--px\)\s*\*\s*285\s*\+\s*env\(safe-area-inset-bottom\)\s*\+\s*var\(--density-gap\)\)/, "terminal key row clears the 285px in-app keyboard with a density-gap margin so lower borders stay unclipped")
  assert.match(phoneTerminalStyles, /max\(calc\(var\(--terminal-keyboard,0px\)\s*\+\s*var\(--density-gap\)\),var\(--phone-prompt-reserve,4rem\)\)/, "terminal key row also keeps a density-gap margin above the system keyboard")
})

test("Row 2431: phone keyboard dictate key shows mic icon for a focused Terminal and dictates into Terminal instead of typing @", async t => {
  const host = document.body.appendChild(document.createElement("div"))
  const terminalTextarea = document.body.appendChild(document.createElement("textarea"))
  const browserCanvas = document.body.appendChild(document.createElement("div"))
  browserCanvas.tabIndex = 0
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    terminalTextarea.remove()
    browserCanvas.remove()
  })

  await act(async () => { root.render(<PhoneKeyboardHost enabled={true} />) })
  await settle()

  const termTyped: string[] = []
  let termDictated = 0
  const termTarget: BrowserKeyboardTarget = {
    element: terminalTextarea,
    sendText: text => { termTyped.push(text) },
    sendKey: () => {},
    dictate: () => { termDictated++ },
    isConnected: () => terminalTextarea.isConnected,
  }
  const unregTerm = registerBrowserKeyboardTarget(terminalTextarea, termTarget)
  t.after(unregTerm)

  await act(async () => {
    terminalTextarea.focus()
    notifyBrowserKeyboardTap(termTarget)
  })
  await settle()

  const dictateKey = host.querySelector<HTMLElement>('[data-key-action="dictate"]')
  assert.equal(dictateKey !== null, true, "phone keyboard renders dictate key")
  assert.equal(dictateKey?.getAttribute("aria-label"), "Dictate", "terminal target labels dictate key as Dictate")
  assert.equal(dictateKey?.querySelector("svg") !== null, true, "terminal target renders microphone icon instead of @")
  assert.equal(dictateKey?.textContent?.trim(), "", "terminal target does not render @ text on dictate key")

  await tapKeyboardAction(host, "dictate")
  await settle()
  assert.equal(termDictated, 1, "tapping phone keyboard dictate key triggers terminal dictation")
  assert.deepEqual(termTyped, [], "tapping dictate key on a terminal must not commit @")

  // Kernel Browser target without dictate keeps @ behaviour unchanged.
  const browserTyped: string[] = []
  const browserTarget: BrowserKeyboardTarget = {
    element: browserCanvas,
    sendText: text => { browserTyped.push(text) },
    sendKey: () => {},
    isConnected: () => browserCanvas.isConnected,
  }
  const unregBrowser = registerBrowserKeyboardTarget(browserCanvas, browserTarget)
  t.after(unregBrowser)

  await act(async () => {
    browserCanvas.focus()
    notifyBrowserKeyboardTap(browserTarget)
  })
  await settle()

  const browserKey = host.querySelector<HTMLElement>('[data-key-action="dictate"]')
  assert.equal(browserKey !== null, true, "browser target still shows dictate/at slot")
  assert.equal(browserKey?.textContent?.trim(), "@", "non-terminal Kernel Browser target keeps @ on the dictate key")
  await tapKeyboardAction(host, "dictate")
  await settle()
  assert.deepEqual(browserTyped, ["@"], "non-terminal Kernel Browser target commits @")
})

test("Row 2431: RoomTerminal and MachineTerminal dictate directly into terminal PTY on the phone (both via mic button and phone keyboard)", async t => {
  const previous = {
    observer: window.ResizeObserver,
    matchMedia: window.matchMedia,
    scrollIntoView: window.HTMLElement.prototype.scrollIntoView,
  }
  window.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver
  window.matchMedia = (() => ({ matches: true, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia
  window.HTMLElement.prototype.scrollIntoView = () => {}

  setRoomTerminalEmulatorForTests((container) => {
    const ta = container.ownerDocument.createElement("textarea")
    ta.className = "xterm-helper-textarea"
    container.appendChild(ta)
    return {
      screen: { reset() {}, ready() {}, write: async () => {} },
      fit: () => ({ cols: 80, rows: 24 }),
      focus() { ta.focus() },
      applyTheme() {},
      dispose() { ta.remove() },
    }
  })

  const hostEl = document.body.appendChild(document.createElement("div"))
  const root = createRoot(hostEl)
  const store = createDataStore({ principal: "person-1", persistence: null })
  t.after(async () => {
    await act(async () => root.unmount())
    hostEl.remove()
    setRoomTerminalEmulatorForTests(null)
    window.ResizeObserver = previous.observer
    window.matchMedia = previous.matchMedia
    window.HTMLElement.prototype.scrollIntoView = previous.scrollIntoView
  })

  // 1) RoomTerminal on phone: mic button dictates directly into PTY
  const roomSent: string[] = []
  const roomHost = makeTerminalHost(roomSent, "term-room-1", "Shell")
  const roomNav = makeDictationNavigator("git status")
  const recorder = makeDictationRecorder()

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <PhoneKeyboardHost enabled={true} />
        <RoomTerminal
          host={roomHost}
          kernelId={"k1" as KernelId}
          roomId="room-1"
          name="Test Room"
          agents={[]}
          selectedAgent={null}
          machineOf={() => null}
          visible={true}
          navigator={roomNav}
          dictationRecorder={recorder}
        />
      </DataProvider>,
    )
  })
  await settle(150)

  // When PhoneKeyboardHost is open on the focused RoomTerminal, only the keyboard's mic is shown (never two mics).
  assert.equal(hostEl.querySelector('[data-room-terminal-screen="term-room-1"]')?.getAttribute("data-terminal-keys"), "true")
  const termTa = hostEl.querySelector<HTMLTextAreaElement>(".xterm-helper-textarea")!
  assert.equal(termTa !== null, true, "RoomTerminal mounts xterm helper textarea")
  await act(async () => {
    termTa.focus()
    termTa.dispatchEvent(new window.PointerEvent("pointerdown", { bubbles: true, pointerId: 3 }))
  })
  await settle(80)
  const kbdDictate = hostEl.querySelector<HTMLElement>('[data-key-action="dictate"]')
  assert.equal(kbdDictate?.getAttribute("aria-label"), "Dictate", "phone keyboard shows Dictate when RoomTerminal is active")
  assert.equal(hostEl.querySelector('[data-terminal-key="Dictate"]') === null, true, "key row hides its duplicate microphone while the Chariox keyboard is open")
  await tapKeyboardAction(hostEl, "dictate")
  await settle(100)
  const roomStop1 = hostEl.querySelector<HTMLButtonElement>('[data-action="terminal-dictation-stop"]')
  assert.equal(roomStop1 !== null, true, "phone keyboard dictate key starts RoomTerminal dictation")
  await act(async () => { roomStop1!.click() })
  await settle(120)
  assert.deepEqual(roomSent, ["git status"], "phone keyboard dictate key sends dictated words directly into RoomTerminal PTY without trailing Enter")

  // Folding the Chariox keyboard away restores the key-row microphone so exactly one mic stays reachable.
  const dismissBtn = hostEl.querySelector<HTMLButtonElement>(".phone-inapp-kbd-dismiss")
  assert.equal(dismissBtn !== null, true, "in-app keyboard renders dismiss button")
  await act(async () => { dismissBtn!.click() })
  await settle(80)
  const roomMic = hostEl.querySelector<HTMLButtonElement>('[data-terminal-key="Dictate"][data-action="terminal-dictate"]')
  assert.equal(roomMic !== null, true, "key-row microphone reappears once the Chariox keyboard is folded away")
  await act(async () => { roomMic!.click() })
  await settle(100)
  const roomStop2 = hostEl.querySelector<HTMLButtonElement>('[data-action="terminal-dictation-stop"]')
  assert.equal(roomStop2 !== null, true, "RoomTerminal enters listening state via key-row mic when keyboard is folded")
  await act(async () => { roomStop2!.click() })
  await settle(120)
  assert.deepEqual(roomSent, ["git status", "git status"], "key-row mic sends dictated words directly to PTY without trailing Enter")

  // 2) MachineTerminal on phone: mic button dictates directly into MachineTerminal PTY
  const machineSent: string[] = []
  const machineHost = makeTerminalHost(machineSent, "term-mach-1", "Machine shell")
  const machineNav = makeDictationNavigator("ls -la")
  const kernel = {
    id: "k1" as KernelId,
    name: "studio",
    availability: { listed: true, shown: true },
    connectivity: { state: "connected" },
    projects: [],
  } as unknown as OutlineKernel

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <MachineTerminal
          navigator={machineNav}
          host={machineHost}
          selected={kernel}
          kernels={[kernel]}
          visible={true}
          dictationRecorder={recorder}
        />
      </DataProvider>,
    )
  })
  await settle(150)

  const machineMic = hostEl.querySelector<HTMLButtonElement>('[data-terminal-key="Dictate"][data-action="terminal-dictate"]')
  assert.equal(machineMic !== null, true, "MachineTerminal renders phone Dictate button")
  await act(async () => { machineMic!.click() })
  await settle(100)
  const machineStop = hostEl.querySelector<HTMLButtonElement>('[data-action="terminal-dictation-stop"]')
  assert.equal(machineStop !== null, true, "MachineTerminal enters listening state with inline Stop button")
  await act(async () => { machineStop!.click() })
  await settle(120)
  assert.deepEqual(machineSent, ["ls -la"], "MachineTerminal sends dictated words directly to PTY without trailing Enter")
})
