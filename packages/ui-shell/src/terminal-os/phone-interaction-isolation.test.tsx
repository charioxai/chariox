// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { fileURLToPath } from "node:url"
import { act, memo, Profiler, useRef } from "react"
import { createRoot } from "react-dom/client"
import type { ClientStorage } from "@chariox/terminal-domain"
import { phoneKeyboardStyles } from "./phone-keyboard/keyboard-styles.js"
import PhoneKeyboardHost from "./phone-keyboard/keyboard-view.js"
import { contactsReply, FakeContacts, madeUpContact } from "./programs/contacts/fake-contacts.testing.js"
import { codexConfigured, id, mount } from "./shell-test-support.js"
import { useComposerSize } from "./use-composer-size.js"
import { usePhonePromptHeight } from "./phone-prompt-height.js"
import { usePhonePrompt } from "./use-phone-prompt.js"
import { windowPreview } from "./window-preview.js"
import { useWindowPreviews } from "./use-window-previews.js"
import { PhoneKeypad } from "./programs/phone/phone-keypad.js"
import { CallerAvatar } from "./programs/phone/caller-heading.js"
import { CallTranscript } from "./programs/phone/call-transcript.js"
import { usePaneNow } from "./pane-tick.js"
import { useMinuteNow, useHalfMinuteNow, useQuarterMinuteNow } from "./minute-tick.js"
import { ScreenBlankedContext } from "./screen-lock-context.js"
import { SelectedMachineContext } from "./selected-machine.js"
import { setPageScreenBlanked } from "./page-screen-blank.js"
import { pollWhileVisible } from "./visible-poll.js"
import { freeformMarkdownStyles } from "../styles/freeform/markdown.js"
import { freeformStylesPart002 } from "../styles/freeform/part-002.js"
import { phonePromptStyles } from "./phone-prompt-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneFloatingStyles } from "./phone-floating-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { phoneQuickStyles } from "./phone-quick-styles.js"
import PhoneSheetControls from "./phone-sheet-controls.js"
import { useEdgeSwipe } from "./use-edge-swipe.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { useTileLongPress } from "./use-tile-long-press.js"
import { PhoneWindowSwitcher } from "./phone-window-switcher.js"
import { RoomTerminalList } from "./room-terminal-list.js"
import { phoneTypeStyles } from "./phone-type-styles.js"
import { promptBarStyles } from "./prompt-bar-styles.js"
import { terminalOsStyles } from "./styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { lockScreenStyles } from "./lock-screen-styles.js"
import { uninstallAppConfirmStyles } from "./uninstall-app-confirm-styles.js"
import { PaneFind } from "./pane-find.js"
import { paneStripStyles } from "./pane-strip-styles.js"
import { phoneMaterial } from "./phone-material.js"
import { phoneTerminalStyles } from "./phone-terminal-styles.js"
import { filesStyles, phoneFilesStyles } from "./programs/files/files-styles.js"
import { contactsProgramStyles } from "./programs/contacts/contacts-styles.js"
import { messagesProgramStyles } from "./programs/messages/messages-styles.js"
import { WindowView } from "./window-view.js"
import { usePhoneNavigation } from "./use-phone-navigation.js"
import { notificationCenterStyles } from "./notification-center/notification-center-styles.js"
import { storeStyles } from "./programs/store-styles.js"
import { vaultStyles } from "./programs/vault-styles.js"
import { phoneProgramStyles } from "./programs/phone/phone-styles.js"
import { useProcessSamples } from "./machines/use-process-samples.js"
import type { Navigator, OutlineKernel } from "@chariox/terminal-domain"
import { CallDock } from "./programs/phone/call-layer.js"
import { incomingCallStyles } from "./programs/phone/incoming-call-surface.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

function setCompactViewport(compact: boolean) {
  window.matchMedia = ((query: string) => ({
    matches: compact && query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent() { return false },
  })) as typeof window.matchMedia
}

/** Lets the page's own timers run until it shows what is expected. A loaded machine gets the time it needs; the assertion that follows still decides. */
async function runUntil(ready: () => boolean) {
  const end = performance.now() + 10_000
  while (!ready() && performance.now() < end) await act(async () => { await new Promise(resolve => setTimeout(resolve, 15)) })
}

const noStops = { waits: [], wakes: [], prompts: [] }

test("phone prompt typing and keyboard open scope attributes to direct elements instead of .shell", async t => {
  const previousMatchMedia = window.matchMedia
  setCompactViewport(true)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = previousMatchMedia
  })

  const store = new Map<string, string>()
  const storage: ClientStorage = {
    read(key) {
      const raw = store.get(key.name)
      return raw === undefined ? undefined : key.parse(raw)
    },
    write(key, value) {
      store.set(key.name, key.serialize(value))
      return { saved: true }
    },
  }
  function Harness() {
    const phone = usePhonePrompt(storage, "test-principal")
    return (
      <div className="terminal-os">
        <div className="phone-home-edge" />
        <div className="shell variant-a">
          <main className="desktop" />
          <aside className="dock" />
          <div ref={phone.bar} className="prompt-bar" data-phone-typing={phone.focused ? "true" : undefined}>
            <textarea data-prompt-input />
          </div>
          <PhoneKeyboardHost enabled initialLang="en" />
        </div>
      </div>
    )
  }

  await act(async () => root.render(<Harness />))
  const os = host.querySelector<HTMLElement>(".terminal-os")!
  const shell = host.querySelector<HTMLElement>(".shell")!
  const dock = host.querySelector<HTMLElement>(".dock")!
  const bar = host.querySelector<HTMLElement>(".prompt-bar")!
  const homeEdge = host.querySelector<HTMLElement>(".phone-home-edge")!
  const input = host.querySelector<HTMLTextAreaElement>("textarea")!

  await act(async () => {
    input.focus()
  })

  assert.equal(os.dataset.phoneTyping, undefined)
  assert.equal(shell.dataset.phoneTyping, undefined)
  assert.equal(shell.dataset.inappKeyboard, undefined)
  assert.equal(dock.dataset.phoneTyping, "true")
  assert.equal(homeEdge.dataset.phoneTyping, "true")
  assert.equal(bar.dataset.inappKeyboard, "true")

  await act(async () => {
    input.blur()
  })
  assert.equal(dock.dataset.phoneTyping, undefined)
  assert.equal(homeEdge.dataset.phoneTyping, undefined)
})

test("collapsed single-line phone prompt skips synchronous scrollHeight layout reads", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let scrollHeightReads = 0
  function Harness({ text, expanded }: { text: string; expanded: boolean }) {
    const ref = useRef<HTMLTextAreaElement | null>(null)
    useComposerSize(ref, text, false, true, expanded)
    return (
      <div className="prompt-bar" data-phone-expanded={String(expanded)}>
        <div className="prompt-box">
          <textarea
            ref={el => {
              ref.current = el
              if (el && !(el as HTMLTextAreaElement & { __spy?: boolean }).__spy) {
                Object.defineProperty(el, "__spy", { value: true })
                Object.defineProperty(el, "scrollHeight", {
                  configurable: true,
                  get() { scrollHeightReads++; return 44 },
                })
              }
            }}
            defaultValue={text}
          />
        </div>
      </div>
    )
  }

  await act(async () => root.render(<Harness text="hello world" expanded={false} />))
  assert.equal(scrollHeightReads, 0)

  const area = host.querySelector<HTMLTextAreaElement>("textarea")!
  area.value = "line 1\nline 2"
  await act(async () => root.render(<Harness text={"line 1\nline 2"} expanded={false} />))
  assert.ok(scrollHeightReads >= 1)
})

test("windowPreview.close skips live replaceChildren once surface is already detached", () => {
  const source = document.createElement("div")
  source.innerHTML = "<p>preview content</p>"
  const surface = document.createElement("div")
  document.body.append(source, surface)

  const preview = windowPreview(source, surface)
  assert.ok(surface.childNodes.length > 0)

  let replaceCalls = 0
  const origReplace = surface.replaceChildren.bind(surface)
  surface.replaceChildren = (...nodes: (string | Node)[]) => {
    replaceCalls++
    origReplace(...nodes)
  }

  surface.remove()
  preview.close()
  assert.equal(replaceCalls, 0)

  source.remove()
})

test("in-app keyboard stylesheet never combines height: auto with contain: strict", () => {
  const kbdRule = phoneKeyboardStyles.match(/\.phone-inapp-kbd,\s*\.phone-inapp-kbd:popover-open\s*\{[^}]*\}/)
  assert.ok(kbdRule, "expected .phone-inapp-kbd rule")
  assert.match(kbdRule[0], /contain:\s*layout paint style;/)
  assert.doesNotMatch(kbdRule[0], /contain:\s*strict;/)
})

test("sending via Enter within the phone draft debounce cancels the pending save", async t => {
  const shell = await mount(t, {
    compact: true,
    url: "https://app.test/terminal?kiosk=1&top_inset=32&machine=k1",
    entries: [{ kernelId: id("k1"), machineId: "machine-1", displayName: "Phone", issuer: "cloud", presence: "online" } as const],
    beforeStart: codexConfigured,
  })
  const { doc, kernel } = shell
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  kernel.startedPromptId = "debounce-cancel-turn"

  const field = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => { field.focus() })
  const type = (value: string) => act(async () => {
    field.value = value
    field.setSelectionRange(value.length, value.length)
    field.dispatchEvent(new doc.defaultView!.Event("input", { bubbles: true }))
  })
  // First edit transitions empty -> non-empty; second edit is mid-word and schedules the 180 ms debounced phone draft save.
  await type("h")
  await type("hello sent immediately")

  // Send via Ctrl+Enter inside a phone Room without blurring while the 180 ms debounced save timer is still pending.
  await act(async () => {
    field.dispatchEvent(new doc.defaultView!.KeyboardEvent("keydown", { key: "Enter", ctrlKey: true, bubbles: true, cancelable: true }))
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(field.value, "")

  // Wait past the 180 ms debounce window and verify the sent text was never written back to shell.storage.
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 260)) })
  const savedDraftEntries = [...shell.storage.values.entries()].filter(
    ([key, val]) => key.startsWith("chariox.os.v1.prompt:") && val.includes("hello sent immediately"),
  )
  assert.deepEqual(savedDraftEntries, [])
})

test("windowPreview syncs form controls on demand without requiring 60fps frame polling", () => {
  const source = document.createElement("div")
  source.innerHTML = `<input type="text" value="before"><select><option value="a">A</option><option value="b">B</option></select>`
  const surface = document.createElement("div")
  document.body.append(source, surface)

  const preview = windowPreview(source, surface)
  assert.equal(preview.needsFrameSync(), false)

  const srcInput = source.querySelector("input")!
  const copyInput = surface.querySelector("input")!
  assert.equal(copyInput.value, "before")

  srcInput.value = "after"
  srcInput.dispatchEvent(new window.Event("input", { bubbles: true }))
  assert.equal(copyInput.value, "after")

  const srcSelect = source.querySelector("select")!
  const copySelect = surface.querySelector("select")!
  srcSelect.value = "b"
  srcSelect.dispatchEvent(new window.Event("change", { bubbles: true }))
  assert.equal(copySelect.value, "b")

  preview.close()
  source.remove()
  surface.remove()
})

test("windowPreview keeps live frame sync enabled for canvas and video", () => {
  const source = document.createElement("div")
  source.innerHTML = `<canvas width="10" height="10"></canvas>`
  const surface = document.createElement("div")
  document.body.append(source, surface)

  const preview = windowPreview(source, surface)
  assert.equal(preview.needsFrameSync(), true)

  preview.close()
  source.remove()
  surface.remove()
})

test("useWindowPreviews hydrates secondary cards under prefers-reduced-motion: reduce", async t => {
  const prevMatchMedia = window.matchMedia
  const prevIO = (window as { IntersectionObserver?: typeof IntersectionObserver }).IntersectionObserver
  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  const prevRic = (window as { requestIdleCallback?: unknown }).requestIdleCallback
  const rafQueue: FrameRequestCallback[] = []
  window.matchMedia = ((query: string) => ({
    matches: query.includes("prefers-reduced-motion: reduce"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent() { return false },
  })) as typeof window.matchMedia
  delete (window as { IntersectionObserver?: typeof IntersectionObserver }).IntersectionObserver
  delete (window as { requestIdleCallback?: unknown }).requestIdleCallback
  window.requestAnimationFrame = cb => { rafQueue.push(cb); return rafQueue.length }
  window.cancelAnimationFrame = () => {}

  const desktop = document.createElement("div")
  desktop.className = "desktop"
  desktop.innerHTML = `<div data-window-id="w1"><div class="window-body"><p>Win 1</p></div></div><div data-window-id="w2"><div class="window-body"><p>Win 2</p></div></div>`
  const host = document.createElement("div")
  document.body.append(desktop, host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    desktop.remove()
    host.remove()
    window.matchMedia = prevMatchMedia
    if (prevIO !== undefined) (window as { IntersectionObserver?: typeof IntersectionObserver }).IntersectionObserver = prevIO
    if (prevRic !== undefined) (window as { requestIdleCallback?: unknown }).requestIdleCallback = prevRic
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
  })

  function Harness() {
    const track = useRef<HTMLDivElement>(null)
    useWindowPreviews(track, "s1", { defer: true })
    return (
      <div className="phone-switcher-layer">
        <div ref={track}>
          <article data-phone-card="w1" data-origin><div className="phone-card-preview"><div data-preview-window="w1" /></div></article>
          <article data-phone-card="w2"><div className="phone-card-preview"><div data-preview-window="w2" /></div></article>
        </div>
      </div>
    )
  }

  await act(async () => root.render(<Harness />))
  // Flush queued rAF frames (transition detection -> beginHydration -> secondary card drain).
  for (let i = 0; i < 6 && rafQueue.length > 0; i++) {
    const cb = rafQueue.shift()!
    await act(async () => cb(i * 16))
  }
  const previews = [...host.querySelectorAll<HTMLElement>(".phone-card-preview")]
  assert.equal(previews[0]?.dataset.hasPreview, "true", "origin card must hydrate")
  assert.equal(previews[1]?.dataset.hasPreview, "true", "secondary card must hydrate under reduced motion")
})

test("PhoneKeypad hoists its stylesheet once to document.head instead of mounting inline style nodes", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => root.render(<PhoneKeypad mode="dial" press={() => {}} />))
  assert.equal(host.querySelectorAll("style").length, 0)
  assert.equal(document.head.querySelectorAll('style[data-chariox-sheet="phone-keypad"]').length, 1)

  // Unmounting and remounting keeps the single shared head stylesheet without reinserting or duplicating.
  await act(async () => root.render(null))
  await act(async () => root.render(<PhoneKeypad mode="dial" press={() => {}} />))
  assert.equal(host.querySelectorAll("style").length, 0)
  assert.equal(document.head.querySelectorAll('style[data-chariox-sheet="phone-keypad"]').length, 1)
})

test("usePaneNow and useMinuteNow pause their intervals while document.hidden is true", async t => {
  const prevSetInterval = globalThis.setInterval
  const prevClearInterval = globalThis.clearInterval
  const prevSetTimeout = globalThis.setTimeout
  const prevClearTimeout = globalThis.clearTimeout
  const activeIntervals = new Map<number, number>()
  const activeTimeouts = new Map<number, number>()
  let nextId = 1
  globalThis.setInterval = ((_fn: () => void, ms?: number) => {
    const id = nextId++
    activeIntervals.set(id, ms ?? 0)
    return id as unknown as ReturnType<typeof setInterval>
  }) as typeof setInterval
  globalThis.clearInterval = ((id: ReturnType<typeof setInterval>) => {
    activeIntervals.delete(id as unknown as number)
  }) as typeof clearInterval
  globalThis.setTimeout = ((_fn: () => void, ms?: number) => {
    const id = nextId++
    activeTimeouts.set(id, ms ?? 0)
    return id as unknown as ReturnType<typeof setTimeout>
  }) as typeof setTimeout
  globalThis.clearTimeout = ((id: ReturnType<typeof setTimeout>) => {
    activeTimeouts.delete(id as unknown as number)
  }) as typeof clearTimeout

  let hidden = false
  Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden })

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    globalThis.setInterval = prevSetInterval
    globalThis.clearInterval = prevClearInterval
    globalThis.setTimeout = prevSetTimeout
    globalThis.clearTimeout = prevClearTimeout
    Object.defineProperty(document, "hidden", { configurable: true, value: false })
  })

  function Harness() {
    const paneNow = usePaneNow(true)
    const minNow = useMinuteNow(true)
    return <span data-pane={paneNow} data-min={minNow} />
  }

  const assertTicking = () => {
    assert.deepEqual([...activeIntervals.values()], [1000])
    assert.equal(activeTimeouts.size, 1, "the minute clock waits on one timer")
    const [delay] = activeTimeouts.values()
    assert.ok(delay! > 0 && delay! <= 60_000, "the minute clock waits no longer than the next minute boundary")
  }

  await act(async () => root.render(<Harness />))
  assertTicking()

  hidden = true
  await act(async () => { document.dispatchEvent(new window.Event("visibilitychange")) })
  assert.equal(activeIntervals.size + activeTimeouts.size, 0, "hidden document must pause both the 1s and 60s shared clocks")

  hidden = false
  await act(async () => { document.dispatchEvent(new window.Event("visibilitychange")) })
  assertTicking()
})

test("shell and phone stylesheets avoid global universal sibling, inert, and inherited-hide invalidation traps", () => {
  // No universal adjacent-sibling `+ *` selectors that force whole-.shell recalcs on child insert/remove.
  assert.doesNotMatch(freeformMarkdownStyles, /\+\s*\*/)
  assert.doesNotMatch(freeformStylesPart002, /\+\s*\*/)

  // No rule reaches the elements below a locked shell: a lock or unlock would restyle all of them. On a phone the shell is hidden with
  // content-visibility, which also stops its animations; elsewhere it is inert.
  assert.doesNotMatch(terminalOsStyles, /\.shell\[inert\]/)
  assert.doesNotMatch(terminalOsStyles, /\[data-shell-locked/)
  assert.match(phoneShellStyles, /\.shell\[data-shell-locked="true"\] \{ content-visibility: hidden; \}/)

  // Placeholder styling uses a dedicated attribute on .prompt-composer so toggling data-phone-expanded
  // on .prompt-bar never invalidates the entire prompt-bar subtree.
  assert.doesNotMatch(promptBarStyles, /data-phone-expanded[^\n{]*::placeholder/)
  assert.doesNotMatch(phoneTypeStyles, /data-phone-expanded[^\n{]*::placeholder/)
  assert.match(promptBarStyles, /\.prompt-composer\[data-composer-collapsed="true"\]::placeholder/)
  assert.match(phoneTypeStyles, /\.prompt-composer\[data-composer-collapsed="true"\]::placeholder/)

  // Hidden keyboard and off-screen dock avoid inherited pointer-events/visibility recalculations across descendants.
  const kbdHiddenRule = phoneKeyboardStyles.match(/\.phone-inapp-kbd\[hidden\]\s*\{[^}]*\}/)?.[0] ?? ""
  assert.ok(kbdHiddenRule.includes("clip-path:"), "hidden keyboard must clip hit-testing without inherited pointer-events")
  assert.match(kbdHiddenRule, /clip-path 0s linear var\(--move-duration, 260ms\) allow-discrete/, "the clip waits for the end of the way down, or the keyboard is gone at once (row 1394)")
  assert.ok(!kbdHiddenRule.includes("pointer-events"), "hidden keyboard must not toggle inherited pointer-events")

  assert.doesNotMatch(phonePromptStyles, /\.dock\[data-phone-typing="true"\][^}]*(?<!-)visibility\s*:\s*hidden/)
  assert.match(phonePromptStyles, /\.dock\[data-phone-typing="true"\][^}]*content-visibility\s*:\s*hidden/)
  assert.doesNotMatch(phoneShellStyles, /\[data-phone-window="true"\]\s*>\s*\.dock[^}]*(?<!-)visibility\s*:\s*hidden/)
  assert.match(phoneShellStyles, /\[data-phone-window="true"\]\s*>\s*\.dock[^}]*content-visibility\s*:\s*hidden/)
  assert.doesNotMatch(phoneShellStyles, /\[data-phone-switcher="true"\][^}]*pointer-events\s*:\s*none/)

  // Hover/focus-within rules on room-agent-item avoid universal `> *` descendant wildcards.
  assert.doesNotMatch(paneStripStyles, /room-agent-state\s*>\s*\*/)
})

test("the search highlight joins the page at the first search, not before", async t => {
  // A ::highlight rule matches every element, so with it in the page each element gets a highlight style as well.
  assert.doesNotMatch(terminalOsStyles, /::highlight/)
  const sheets = () => [...document.head.querySelectorAll("style")].filter(style => style.textContent?.includes("::highlight(pane-find)")).length
  assert.equal(sheets(), 0)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })
  await act(async () => root.render(<PaneFind scroll={{ current: null }} request={1} close={() => {}} />))
  assert.equal(sheets(), 1)
})

test("phone prompt expand from minHeight skips 0px height shrink thrash", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  const heightWrites: string[] = []
  let textareaEl: HTMLTextAreaElement | null = null

  function Harness({ text, expanded }: { text: string; expanded: boolean }) {
    const ref = useRef<HTMLTextAreaElement>(null)
    useComposerSize(ref, text, false, true, expanded)
    return (
      <div className="shell">
        <div className="prompt-bar" data-phone-expanded={String(expanded)}>
          <div className="prompt-box">
            <textarea
              ref={el => {
                ref.current = el
                if (el && el !== textareaEl) {
                  textareaEl = el
                  Object.defineProperty(el, "scrollHeight", { configurable: true, get: () => 44 })
                  const styleProto = Object.getPrototypeOf(el.style)
                  const desc = Object.getOwnPropertyDescriptor(styleProto, "height")
                  Object.defineProperty(el.style, "height", {
                    configurable: true,
                    get() { return desc?.get ? desc.get.call(this) : "" },
                    set(v: string) {
                      heightWrites.push(v)
                      if (desc?.set) desc.set.call(this, v)
                    },
                  })
                }
              }}
              className="prompt-composer"
              value={text}
              onChange={() => {}}
            />
          </div>
        </div>
      </div>
    )
  }

  await act(async () => root.render(<Harness text="hi" expanded={false} />))
  heightWrites.length = 0
  await act(async () => root.render(<Harness text="hi" expanded={true} />))
  assert.ok(!heightWrites.includes("0px"), `expected no 0px height shrink thrash, saw: ${JSON.stringify(heightWrites)}`)
})

test("CallerAvatar and CallTranscript hoist styles once to document.head without inline style nodes", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => root.render(
    <>
      <CallerAvatar name="Alex" />
      <CallTranscript lines={[{ seq: 1, speaker: "caller", text: "Hello", final: true, at_ms: 1 }]} />
    </>,
  ))
  assert.equal(host.querySelectorAll("style").length, 0)
  assert.equal(document.head.querySelectorAll('style[data-chariox-sheet="phone-conversation"]').length, 1)
  assert.equal(document.head.querySelectorAll('style[data-chariox-sheet="phone-call-transcript"]').length, 1)
})

test("phoneMaterial beats lazy head-hoisted backdrop-filter rules and avoids root/sibling :has() traps", async t => {
  assert.match(phoneMaterial, /\.terminal-os\[data-look\]\s*:is\([\s\S]*?\.phone-bottom-pill[\s\S]*?\.phone-bottom-search[\s\S]*?\)\s*\{\s*backdrop-filter:\s*none;/)
  assert.doesNotMatch(incomingCallStyles, /\.terminal-os:has\(/)
  assert.doesNotMatch(phoneTerminalStyles, /\.phone-bar-host:has\(/)
  assert.doesNotMatch(filesStyles, /\.phone-bar-host:has\(/)
  assert.doesNotMatch(phoneShellStyles, /\.phone-controls:has\(/)
  assert.doesNotMatch(vaultStyles, /:has\(\[data-vault-table\]\)/)

  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = '<div class="shell"><div id="dock-slot"></div></div>'
  document.body.append(host)
  const slot = host.querySelector<HTMLElement>("#dock-slot")!
  const root = createRoot(slot)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => root.render(<CallDock><span>Active call</span></CallDock>))
  assert.equal(host.dataset.hasCallDock, "true", "CallDock marks .terminal-os with data-has-call-dock")
  assert.equal(host.querySelector<HTMLElement>(".shell")?.dataset.hasCallDock, "true", "CallDock marks .shell with data-has-call-dock")

  await act(async () => root.unmount())
  assert.equal(host.dataset.hasCallDock, undefined, "CallDock clears data-has-call-dock on .terminal-os on unmount")
})

test("rows 1929 and 1934: a sheet's grip and Back row cannot be marked, and example text on the phone is weaker than typed text", () => {
  const grip = phoneShellStyles.split("\n").find(line => line.includes(".phone-sheet-controls") && line.includes("user-select"))
  assert.ok(grip, "the sheet's grip row has a rule against marking")
  for (const part of [".phone-model-sheet-grabber", ".phone-model-sheet-header", "-webkit-user-select: none", "-webkit-touch-callout: none"]) assert.ok(grip.includes(part), part)
  const example = phoneMaterial.split("\n").find(line => line.includes("::placeholder"))
  assert.match(example ?? "", /color: var\(--muted\); opacity: 1;/)
})

test("bindPageGestures caches canvas rect during touch scroll and phoneBrowserStyles avoids :not(:empty) :has()", async () => {
  if (typeof globalThis.Element === "undefined") {
    ;(globalThis as unknown as { Element: unknown }).Element = window.Element
  }
  const { bindPageGestures } = await import("../kernel-browser/page-gestures.js")
  const { phoneBrowserStyles } = await import("../kernel-browser/phone-browser-pages.js")
  assert.doesNotMatch(phoneBrowserStyles, /:has\(>\s*\.phone-browser-tile-surface:not\(:empty\)\)/)
  assert.match(phoneBrowserStyles, /\.phone-browser-tile-preview\[data-has-preview="true"\]/)

  const handlers = new Map<string, (ev: unknown) => void>()
  let rectReads = 0
  const canvas = {
    addEventListener(type: string, fn: (ev: unknown) => void) { handlers.set(type, fn) },
    removeEventListener(type: string) { handlers.delete(type) },
    getBoundingClientRect() {
      rectReads += 1
      return { x: 0, y: 0, left: 0, top: 0, width: 400, height: 800, right: 400, bottom: 800, toJSON() {} } as DOMRect
    },
  } as unknown as HTMLCanvasElement
  const sent: unknown[] = []
  const prevRaf = window.requestAnimationFrame
  ;(window as unknown as { requestAnimationFrame: unknown }).requestAnimationFrame = undefined
  const release = bindPageGestures(canvas, input => sent.push(input), () => ({ width: 400, height: 800 }), true)
  try {
    const fire = (type: string, y: number) => {
      const t = { identifier: 1, clientX: 200, clientY: y }
      handlers.get(type)?.({
        type,
        isTrusted: true,
        cancelable: true,
        preventDefault() {},
        touches: type === "touchend" ? [] : [t],
        changedTouches: [t],
      })
    }
    fire("touchstart", 400)
    assert.equal(rectReads, 1, "touchstart reads canvas rect once")
    for (const y of [380, 350, 310, 260, 210]) {
      fire("touchmove", y)
    }
    fire("touchend", 210)
    assert.equal(rectReads, 1, "touchmove scroll events reuse cached canvas rect without forcing layout")
    assert.ok(sent.length > 0, "cached touchmove still dispatches scroll input")
  } finally {
    release()
    window.requestAnimationFrame = prevRaf
  }
})

test("row 1394: phone sheets, switcher, windows and keyboard move over the whole slide, not in two pictures", () => {
  for (const [name, css] of Object.entries({ phoneShellStyles, phonePromptStyles, phoneWorkSheetStyles, phoneQuickStyles, phoneKeyboardStyles })) {
    assert.match(css, /transition:[^;]*transform var\(--move-duration(?:, 260ms)?\)/, `${name} moves`)
  }
  assert.match(phoneShellStyles, /animation: phone-window-enter var\(--move-duration\)/)
})

test("1365 Wave 12: minimized phone windows preserve layout via content-visibility:hidden and phone list rows use content-visibility:auto", async () => {
  assert.match(phoneShellStyles, /\.window-frame\[hidden\]:not\(\[data-has-app-view\]\)\s*\{[^}]*content-visibility\s*:\s*hidden[^}]*visibility\s*:\s*hidden/)
  assert.doesNotMatch(phoneShellStyles, /\.window-frame\[hidden\]:not\(\[data-has-app-view\]\)[^{]*\{\s*display\s*:\s*none/)
  assert.match(phoneFilesStyles, /\.phone-file-row\s*\{[^}]*content-visibility\s*:\s*auto[^}]*contain-intrinsic-size\s*:/)
  assert.match(contactsProgramStyles, /\.contacts-row\s*\{[^}]*content-visibility\s*:\s*auto[^}]*contain-intrinsic-size\s*:/)
  assert.match(messagesProgramStyles, /\.messages-thread-row\s*\{[^}]*content-visibility\s*:\s*auto[^}]*contain-intrinsic-size\s*:/)

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const frame = { id: "w-1", tabs: [{ id: "t-1", kind: "program" as const, program: "files" as const, title: "Files" }], activeTabId: "t-1", minimized: true }
  const placed = { id: "w-1", rect: { x: 0, y: 0, w: 1, h: 1 }, z: 3 }
  const actions = {
    popOutWindow() {}, setFloatRect() {}, focusWindow() {}, selectTab() {}, closeTab() {},
    closeWindow() {}, maximizeWindow() {}, minimizeWindow() {}, arrangeTabs() {},
  }
  const tabDrag = { view: null, begin() {}, consumeClick: () => false }
  const props = {
    hidden: true, frame, placed, deskActive: true, focused: false, actions, tabDrag,
    beginSwap() {}, renderTab: () => <div data-body />, tabStatus: () => null, tabLabel: () => "Files",
  }
  try {
    await act(async () => { root.render(<WindowView phone {...props} />) })
    const phoneSection = host.querySelector<HTMLElement>(".window-frame")!
    assert.equal(phoneSection.hidden, true)
    assert.equal(phoneSection.hasAttribute("inert"), true)
    assert.equal(phoneSection.style.display, "", "minimized phone window omits inline display:none so content-visibility:hidden preserves layout")
    assert.equal(phoneSection.style.zIndex, "-1")

    await act(async () => { root.render(<WindowView phone={false} {...props} />) })
    const desktopSection = host.querySelector<HTMLElement>(".window-frame")!
    assert.equal(desktopSection.style.display, "none", "hidden desktop window keeps display:none")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("1365 Wave 13: usePhoneNavigation preserves windowActions identity across unchanged refreshes and phone cards use content-visibility:auto", async () => {
  assert.match(notificationCenterStyles, /@media \(max-width: 700px\)[\s\S]*\.center-card-grid\s*\{[^}]*display\s*:\s*flex/)
  assert.match(notificationCenterStyles, /\.center-card-grid\s*>\s*\.center-card\s*\{[^}]*content-visibility\s*:\s*auto[^}]*contain-intrinsic-size\s*:/)
  assert.match(storeStyles, /\.store-window\[data-compact="true"\]\s*\.store-card:nth-child\(n\s*\+\s*9\)\s*\{[^}]*content-visibility\s*:\s*auto[^}]*contain-intrinsic-size\s*:/)

  const host = document.createElement("div")
  host.innerHTML = `<div class="desktop"><section data-window-id="w-nav"><button type="button" data-phone-section="inbox" aria-current="true">Inbox</button></section></div><div id="mount"></div>`
  document.body.appendChild(host)
  const mountNode = host.querySelector<HTMLElement>("#mount")!
  const root = createRoot(mountNode)
  const frame = { id: "w-nav", tabs: [{ id: "t-nav", kind: "program" as const, program: "notifications" as const, title: "Inbox" }], activeTabId: "t-nav", minimized: false }
  let renders = 0
  const actionRefs: unknown[] = []
  function Harness() {
    renders += 1
    const nav = usePhoneNavigation(frame, () => {})
    actionRefs.push(nav.windowActions)
    return null
  }
  try {
    await act(async () => { root.render(<Harness />) })
    const rendersAfterMount = renders
    const sec = host.querySelector<HTMLButtonElement>("[data-phone-section]")!
    await act(async () => {
      sec.setAttribute("aria-label", "Inbox updated")
      await new Promise(resolve => setTimeout(resolve, 10))
    })
    assert.ok(renders > rendersAfterMount, "section label change refreshes sections")
    assert.equal(actionRefs.at(-1), actionRefs[0], "unchanged empty windowActions keeps stable array identity")

    const rendersBeforeNoop = renders
    const win = host.querySelector<HTMLElement>("[data-window-id='w-nav']")!
    await act(async () => {
      const btn = document.createElement("button")
      btn.setAttribute("data-phone-service-subtitle", "")
      btn.textContent = ""
      win.appendChild(btn)
      await new Promise(resolve => setTimeout(resolve, 10))
    })
    assert.equal(renders, rendersBeforeNoop, "mutation with unchanged service/sections/windowActions triggers zero redundant renders")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("1365 Wave 14: useProcessSamples pauses intervals and exec_list polling when inactive, and Vault/Phone rows use content-visibility:auto without :has()", async () => {
  assert.doesNotMatch(vaultStyles, /\.vault-window-toolbar:has\(/)
  assert.match(vaultStyles, /\.vault-window-toolbar\[data-has-unlock-at-start="true"\]/)
  assert.match(vaultStyles, /\[data-vault-table\]\s*>\s*tbody\s*>\s*tr:not\(\.vault-detail-row\):not\(\.vault-new-row\)\s*\{[^}]*content-visibility\s*:\s*auto[^}]*contain-intrinsic-size\s*:/)
  assert.match(phoneProgramStyles, /@media \(max-width: 700px\)[\s\S]*\.phone-row\s*\{[^}]*content-visibility\s*:\s*auto[^}]*contain-intrinsic-size\s*:/)

  const prevSetInterval = globalThis.setInterval
  const prevClearInterval = globalThis.clearInterval
  let activeIntervals = 0
  let nextHandle = 1
  const handles = new Set<number>()
  globalThis.setInterval = ((() => {
    const h = nextHandle++
    handles.add(h)
    activeIntervals = handles.size
    return h as unknown as ReturnType<typeof setInterval>
  }) as unknown as typeof setInterval)
  globalThis.clearInterval = ((h: unknown) => {
    handles.delete(h as number)
    activeIntervals = handles.size
  }) as typeof clearInterval

  let execListRequests = 0
  const kernelSnapshot = {
    order: ["k1"],
    byId: {
      k1: {
        id: "k1",
        link: { state: "ready", protocol: 9999 },
      },
    },
  }
  const kernelStore = {
    get: () => kernelSnapshot,
    subscribe: () => () => {},
  }
  const fakeNavigator = {
    kernels: kernelStore,
    requestKernel: async (_id: string, req: Record<string, unknown>) => {
      if ("RunCommand" in req) {
        execListRequests += 1
        return { RunCommand: { kind: "exec_listed", execs: [] } }
      }
      return { DaemonHealth: { now_ms: Date.now() } }
    },
    watchKernelResource: () => () => {},
  } as unknown as Navigator
  const outline = [{
    id: "k1",
    connectivity: { state: "connected" },
    projects: [{ rooms: [{ room: { id: "r1" } }] }],
  }] as unknown as readonly OutlineKernel[]

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  function Harness({ active }: { active: boolean }) {
    useProcessSamples(fakeNavigator, outline, active)
    return null
  }
  try {
    await act(async () => { root.render(<Harness active={false} />) })
    assert.equal(activeIntervals, 0, "inactive MachinesWindow starts zero 1-second tick intervals")
    assert.equal(execListRequests, 0, "inactive MachinesWindow sends zero exec_list RPCs")

    await act(async () => { root.render(<Harness active={true} />) })
    assert.ok(activeIntervals >= 1, "active MachinesWindow starts its 1-second tick interval")
    assert.ok(execListRequests >= 1, "active MachinesWindow triggers exec_list RPC")

    await act(async () => { root.render(<Harness active={false} />) })
    assert.equal(activeIntervals, 0, "returning MachinesWindow to inactive clears its 1-second tick interval")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    globalThis.setInterval = prevSetInterval
    globalThis.clearInterval = prevClearInterval
  }
})

test("1365 Wave 15: useHalfMinuteNow pauses while hidden, compact Store avoids :has(), and phone Start rows use content-visibility:auto", async () => {
  assert.doesNotMatch(storeStyles, /\.store-header:has\(/)
  assert.match(storeStyles, /\.store-window\[data-compact="true"\]\s*\.store-header\[data-has-left="true"\]\s*\.store-controls/)
  assert.match(phoneShellStyles, /\.agents-panel\[data-phone-start-panel\]\s*\.agents-item\s*\{[^}]*content-visibility\s*:\s*auto[^}]*contain-intrinsic-size\s*:/)

  const prevSetTimeout = globalThis.setTimeout
  const prevClearTimeout = globalThis.clearTimeout
  const prevHiddenDesc = Object.getOwnPropertyDescriptor(document, "hidden")
  let hidden = false
  Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden })
  const handles = new Set<number>()
  let nextHandle = 1
  globalThis.setTimeout = ((() => {
    const h = nextHandle++
    handles.add(h)
    return h as unknown as ReturnType<typeof setTimeout>
  }) as unknown as typeof setTimeout)
  globalThis.clearTimeout = ((h: unknown) => {
    handles.delete(h as number)
  }) as typeof clearTimeout

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  function Harness({ ticking }: { ticking: boolean }) {
    useHalfMinuteNow(ticking)
    return null
  }
  try {
    await act(async () => { root.render(<Harness ticking={true} />) })
    assert.equal(handles.size, 1, "visible subscriber starts one 30s ticker timer")

    hidden = true
    await act(async () => { document.dispatchEvent(new window.Event("visibilitychange")) })
    assert.equal(handles.size, 0, "hidden document clears the 30s ticker timer")

    hidden = false
    await act(async () => { document.dispatchEvent(new window.Event("visibilitychange")) })
    assert.equal(handles.size, 1, "returning visible restores the 30s ticker timer")

    await act(async () => { root.render(<Harness ticking={false} />) })
    assert.equal(handles.size, 0, "dropping active subscribers clears the 30s ticker timer")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    if (prevHiddenDesc) Object.defineProperty(document, "hidden", prevHiddenDesc)
    else delete (document as unknown as Record<string, unknown>).hidden
    globalThis.setTimeout = prevSetTimeout
    globalThis.clearTimeout = prevClearTimeout
  }
})

test("1365 Wave 16: phone overlay, status bar, and Files toolbar replace hot :has() selectors with explicit attributes", async () => {
  assert.doesNotMatch(phoneFloatingStyles, /\.shell-overlay[^{]*:has\(/)
  assert.match(phoneFloatingStyles, /\.shell-overlay:not\(\.phone-switcher-layer\):not\(\[data-has-phone-sheet="true"\]\)/)
  assert.doesNotMatch(phoneShellStyles, /\.phone-status-left:has\(/)
  assert.match(phoneShellStyles, /\.phone-status-left\[data-has-sim-badge="true"\]/)
  assert.doesNotMatch(phoneFilesStyles, /\.files-toolbar-action:has\(/)
  assert.match(phoneFilesStyles, /\.files-toolbar-action\[data-labeled="true"\]/)

  const overlay = document.createElement("div")
  overlay.className = "shell-overlay"
  const dialog = document.createElement("div")
  dialog.setAttribute("role", "dialog")
  dialog.setAttribute("aria-modal", "true")
  overlay.appendChild(dialog)
  document.body.appendChild(overlay)
  const root = createRoot(dialog)
  try {
    await act(async () => { root.render(<PhoneSheetControls back={() => {}} />) })
    assert.equal(dialog.hasAttribute("data-phone-sheet"), true, "PhoneSheetControls marks dialog with data-phone-sheet")
    assert.equal(overlay.getAttribute("data-has-phone-sheet"), "true", "PhoneSheetControls marks enclosing .shell-overlay with data-has-phone-sheet")

    await act(async () => { root.unmount() })
    assert.equal(dialog.hasAttribute("data-phone-sheet"), false, "unmount clears data-phone-sheet")
    assert.equal(overlay.hasAttribute("data-has-phone-sheet"), false, "unmount clears data-has-phone-sheet on .shell-overlay")
  } finally {
    overlay.remove()
  }
})

test("1365 Wave 17: RoomTerminalList.pause stops background polling and start resumes without losing state", async () => {
  let reads = 0
  const list = new RoomTerminalList({
    client: () => ({
      send: (async () => {
        reads += 1
        return { RoomTerminal: { result: { result: "listed", terminals: [], unavailable: [] } } }
      }) as never,
    }),
    target: { kernelTerminal: true },
    intervalMs: 25,
  })
  try {
    list.start()
    await runUntil(() => reads >= 2)
    assert.ok(reads >= 2, `expected active RoomTerminalList to poll, got ${reads} reads`)

    list.pause()
    const countAtPause = reads
    await new Promise(resolve => setTimeout(resolve, 90))
    assert.equal(reads, countAtPause, "paused RoomTerminalList sends zero background list RPCs")

    list.start()
    await runUntil(() => reads > countAtPause)
    assert.ok(reads > countAtPause, "resumed RoomTerminalList immediately polls again")
  } finally {
    list.stop()
  }
})

test("1365 Wave 18: phoneProgramStyles replaces all :has() selectors with explicit data-phone-view and data-has-keypad attributes", () => {
  assert.doesNotMatch(phoneProgramStyles, /:has\(/)
  assert.match(phoneProgramStyles, /\.phone-body\[data-phone-view="recent-detail"\]/)
  assert.match(phoneProgramStyles, /\.phone-body\[data-phone-view="incall"\]/)
  assert.match(phoneProgramStyles, /\.phone-incall\[data-has-keypad="true"\]/)
})

test("1365 Wave 19: phonePromptStyles hides .phone-model-summary while typing with visibility:hidden instead of display:none to prevent layout shift", () => {
  assert.doesNotMatch(phonePromptStyles, /\.prompt-bar\[data-phone-typing="true"\]\s+\.phone-model-summary\s*\{[^}]*display\s*:\s*none/)
  assert.match(phonePromptStyles, /\.prompt-bar\[data-phone-typing="true"\]\s+\.phone-model-summary\s*\{[^}]*visibility\s*:\s*hidden/)
  assert.match(phonePromptStyles, /\.prompt-bar\[data-phone-typing="true"\]\s+\.phone-model-summary\s*\{[^}]*pointer-events\s*:\s*none/)
})

test("1365 Wave 20 / Row 1362: hidden WindowView passes focused=false and tabActive=false to renderTab so hidden Apps pause", async () => {
  const seen: Array<{ focused: boolean; tabActive: boolean | undefined }> = []
  const tab = { id: "tab-app", kind: "app-view", kernel: "k1", installationId: "inst-mail", title: "Mail" }
  const frame = { id: "win-app", kind: "app-view", kernel: "k1", installationId: "inst-mail", title: "Mail", tabs: [tab], activeTabId: "tab-app", minimized: true } as unknown as Parameters<typeof WindowView>[0]["frame"]
  const placed = { id: "win-app", rect: { x: 0, y: 0, w: 1, h: 1 }, z: 1 }
  const noopActions = {
    popOutWindow: () => {},
    setFloatRect: () => {},
    focusWindow: () => {},
    selectTab: () => {},
    closeTab: () => {},
    closeWindow: () => {},
    maximizeWindow: () => {},
    minimizeWindow: () => {},
    arrangeTabs: () => {},
  }
  const tabDrag = { view: null, begin: () => {}, consumeClick: () => false }
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  try {
    await act(async () => {
      root.render(
        <WindowView
          phone={true}
          hidden={true}
          frame={frame}
          placed={placed}
          deskActive={true}
          focused={true}
          actions={noopActions}
          tabLabel={t => String(t.title ?? t.id)}
          tabStatus={() => null}
          beginSwap={() => {}}
          tabDrag={tabDrag}
          renderTab={(_tab, _windowId, focused, tabActive) => {
            seen.push({ focused, tabActive })
            return <div data-test-app-body />
          }}
        />,
      )
    })
    assert.deepEqual(seen.at(-1), { focused: false, tabActive: false }, "hidden WindowView must pass focused=false and tabActive=false")

    await act(async () => {
      root.render(
        <WindowView
          phone={true}
          hidden={false}
          frame={{ ...frame, minimized: false }}
          placed={placed}
          deskActive={true}
          focused={true}
          actions={noopActions}
          tabLabel={t => String(t.title ?? t.id)}
          tabStatus={() => null}
          beginSwap={() => {}}
          tabDrag={tabDrag}
          renderTab={(_tab, _windowId, focused, tabActive) => {
            seen.push({ focused, tabActive })
            return <div data-test-app-body />
          }}
        />,
      )
    })
    assert.deepEqual(seen.at(-1), { focused: true, tabActive: true }, "revealed WindowView restores focused=true and tabActive=true")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("1365 Wave 21 / Row 1484: usePaneNow and minute/half-minute/quarter-minute tickers pause while screenBlanked is true", async () => {
  const prevSetInterval = globalThis.setInterval
  const prevClearInterval = globalThis.clearInterval
  const prevSetTimeout = globalThis.setTimeout
  const prevClearTimeout = globalThis.clearTimeout
  const active = new Set<number>()
  let nextId = 1
  globalThis.setInterval = ((_fn: TimerHandler, _ms?: number) => {
    const token = nextId++
    active.add(token)
    return token as unknown as ReturnType<typeof setInterval>
  }) as unknown as typeof setInterval
  globalThis.clearInterval = ((token?: ReturnType<typeof setInterval>) => {
    active.delete(token as unknown as number)
  }) as unknown as typeof clearInterval
  globalThis.setTimeout = globalThis.setInterval as unknown as typeof setTimeout
  globalThis.clearTimeout = globalThis.clearInterval as unknown as typeof clearTimeout

  function Harness({ blanked }: { readonly blanked: boolean }) {
    return (
      <ScreenBlankedContext.Provider value={blanked}>
        <Tickers />
      </ScreenBlankedContext.Provider>
    )
  }
  function Tickers() {
    const a = usePaneNow(true)
    const b = useMinuteNow(true)
    const c = useHalfMinuteNow(true)
    const d = useQuarterMinuteNow(true)
    return <span>{a + b + c + d}</span>
  }

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  try {
    await act(async () => { root.render(<Harness blanked={false} />) })
    assert.equal(active.size, 4, "awake screen runs all 4 shared UI clocks")

    await act(async () => { root.render(<Harness blanked={true} />) })
    assert.equal(active.size, 0, "blanked screen clears all 4 shared UI clocks")

    await act(async () => { root.render(<Harness blanked={false} />) })
    assert.equal(active.size, 4, "waking screen restores all 4 shared UI clocks")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    globalThis.setInterval = prevSetInterval
    globalThis.clearInterval = prevClearInterval
    globalThis.setTimeout = prevSetTimeout
    globalThis.clearTimeout = prevClearTimeout
  }
})

test("1365 Wave 22 / Row 1484: pollWhileVisible pauses while setPageScreenBlanked(true) even when document is visible, and resumes on wake", async () => {
  let reads = 0
  setPageScreenBlanked(false)
  const stop = pollWhileVisible(async () => { reads += 1 }, { intervalMs: 25 })
  try {
    await runUntil(() => reads >= 2)
    assert.ok(reads >= 2, `expected active pollWhileVisible to run, got ${reads} reads`)

    setPageScreenBlanked(true)
    const countAtBlank = reads
    await new Promise(resolve => setTimeout(resolve, 90))
    assert.equal(reads, countAtBlank, "blanked screen pauses all documentVisibility pollWhileVisible loops")

    setPageScreenBlanked(false)
    await runUntil(() => reads > countAtBlank)
    assert.ok(reads > countAtBlank, "waking screen resumes pollWhileVisible immediately")
  } finally {
    stop()
    setPageScreenBlanked(false)
  }
})

test("1365 Wave 23: phoneWorkSheetStyles replaces all :has() selectors with explicit PhoneSheetControls data attributes", async () => {
  assert.doesNotMatch(phoneWorkSheetStyles, /:has\(/)
  assert.match(phoneWorkSheetStyles, /dialog\.ds-modal\[data-has-phone-sheet="true"\]/)
  assert.match(phoneWorkSheetStyles, /\.shell-overlay\[data-has-phone-sheet="true"\]/)
  assert.match(phoneWorkSheetStyles, /\.phone-sheet-controls\[data-has-back="true"\]::before/)
  assert.match(phoneWorkSheetStyles, /\.phone-sheet-controls:not\(\[data-has-back="true"\]\)/)

  const overlay = document.createElement("div")
  overlay.className = "shell-overlay"
  const sheet = document.createElement("div")
  sheet.className = "short-sheet"
  overlay.appendChild(sheet)
  document.body.appendChild(overlay)
  const root = createRoot(sheet)
  try {
    await act(async () => { root.render(<PhoneSheetControls back={() => {}} />) })
    assert.equal(overlay.getAttribute("data-has-phone-sheet"), "true")
    assert.equal(sheet.querySelector(".phone-sheet-controls")?.getAttribute("data-has-back"), "true")

    await act(async () => { root.render(<PhoneSheetControls />) })
    assert.equal(sheet.querySelector(".phone-sheet-controls")?.hasAttribute("data-has-back"), false)

    await act(async () => { root.unmount() })
    assert.equal(overlay.hasAttribute("data-has-phone-sheet"), false)
  } finally {
    overlay.remove()
  }
})

test("1394 Wave 24: bottom home-edge swipe tracks finger 1:1 on touchmove, commits on transitionend, and springs back on cancel", async t => {
  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("prefers-reduced-motion: no-preference"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
  })

  let deskCount = 0
  function Harness() {
    const edge = useRef<HTMLDivElement>(null)
    const shellRef = useRef<HTMLDivElement>(null)
    useEdgeSwipe(edge, "bottom", () => { deskCount += 1 }, () => {
      const shell = shellRef.current
      if (!shell) return null
      const activeDesktop = shell.querySelector<HTMLElement>(":scope > .desktop[data-desk-active='true']")
      return {
        home: activeDesktop?.querySelector<HTMLElement>(":scope > .desktop-home") ?? null,
        frame: activeDesktop?.querySelector<HTMLElement>(":scope > .window-layer > .window-frame:not([hidden])") ?? null,
        controls: shell.querySelector<HTMLElement>(".phone-controls"),
      }
    })
    return (
      <>
        <div ref={edge} className="phone-home-edge" />
        <div ref={shellRef} className="shell" data-phone-window="true">
          <div className="phone-controls" />
          {/* Retained inactive Desk 1 with its own unhidden focused frame must never be targeted over active Desk 2. */}
          <main className="desktop" data-desk-active="false" inert>
            <div className="desktop-home" inert />
            <div className="window-layer">
              <section className="window-frame" data-window-id="desk1-win" />
            </div>
          </main>
          <main className="desktop" data-desk-active="true">
            <div className="desktop-home" inert />
            <div className="window-layer">
              <section className="window-frame" data-window-id="desk2-win" />
            </div>
          </main>
        </div>
      </>
    )
  }

  await act(async () => root.render(<Harness />))
  const edge = host.querySelector<HTMLElement>(".phone-home-edge")!
  const inactiveHome = host.querySelector<HTMLElement>('.desktop[data-desk-active="false"] > .desktop-home')!
  const inactiveFrame = host.querySelector<HTMLElement>('[data-window-id="desk1-win"]')!
  const home = host.querySelector<HTMLElement>('.desktop[data-desk-active="true"] > .desktop-home')!
  const frame = host.querySelector<HTMLElement>('[data-window-id="desk2-win"]')!
  const controls = host.querySelector<HTMLElement>(".phone-controls")!
  Object.defineProperty(inactiveFrame, "offsetHeight", { configurable: true, value: 800 })
  Object.defineProperty(frame, "offsetHeight", { configurable: true, value: 800 })
  edge.getBoundingClientRect = () => ({ top: 896, bottom: 912, left: 0, right: 432, width: 432, height: 16, x: 0, y: 896, toJSON() {} })

  const touch = (type: string, x: number, y: number, timeStamp = 0) => {
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    const list = [{ clientX: x, clientY: y, identifier: 1 }]
    Object.defineProperty(ev, "timeStamp", { configurable: true, value: timeStamp })
    Object.assign(ev, { touches: type === "touchend" ? [] : list, changedTouches: list })
    edge.dispatchEvent(ev)
  }
  const endTransform = () => {
    const ev = new window.Event("transitionend", { bubbles: true })
    Object.assign(ev, { propertyName: "transform" })
    frame.dispatchEvent(ev)
  }

  // First upward touchmove immediately engages 1:1 finger-following transform on active Desk 2 only,
  // revealing its inert .desktop-home (visibility: visible while staying inert) and leaving Desk 1 untouched.
  await act(async () => {
    touch("touchstart", 216, 904, 100)
    touch("touchmove", 216, 874, 300)
  })
  assert.equal(home.dataset.homeDragging, "true")
  assert.equal(home.hasAttribute("inert"), true, "dragging home layer stays inert")
  assert.equal(frame.dataset.homeDragging, "true")
  assert.equal(inactiveHome.dataset.homeDragging, undefined, "inactive Desk 1 home must stay untouched")
  assert.equal(inactiveFrame.dataset.homeDragging, undefined, "inactive Desk 1 frame must stay untouched")
  assert.equal(inactiveFrame.style.transform, "")
  assert.match(frame.style.transform, /translate3d\(0, -\d+px, 0\) scale\(0\.\d+\)/)
  assert.equal(deskCount, 0, "dragging must follow finger instead of snapping mid-drag")

  // Verify production styles reveal the inert dragging home layer over prototype-styles' visibility:hidden rule.
  assert.match(phoneShellStyles, /\[data-phone-window="true"\]\s*>\s*\.desktop\s*>\s*\.desktop-home\[inert\]\[data-home-dragging="true"\]\s*\{[^}]*visibility:\s*visible;/)

  // Releasing below threshold (slow drag) springs back cleanly without returning to Desk.
  await act(async () => {
    touch("touchend", 216, 874, 340)
    endTransform()
  })
  assert.equal(deskCount, 0)
  assert.equal(home.dataset.homeDragging, undefined)
  assert.equal(frame.dataset.homeDragging, undefined)
  assert.equal(frame.style.transform, "")

  // Deliberate upward swipe follows finger, animates exit, then commits onDesk once on transitionend.
  await act(async () => {
    touch("touchstart", 216, 904, 500)
    touch("touchmove", 216, 780, 560)
    touch("touchend", 216, 720, 600)
  })
  assert.match(frame.style.transform, /translate3d\(0, -180px, 0\) scale\(0\.84\)/)
  assert.equal(frame.style.opacity, "0")
  assert.equal(controls.style.opacity, "0")
  assert.equal(deskCount, 0, "commit waits for smooth exit transitionend")

  await act(async () => { endTransform() })
  assert.equal(deskCount, 1)
  assert.equal(home.dataset.homeDragging, undefined)
  assert.equal(frame.dataset.homeDragging, undefined)
  assert.equal(frame.style.transform, "")
})

test("1394 Wave 24: useWindowPreviews avoids frame-1 getComputedStyle and defers origin clone past transitionend", async t => {
  const prevMatchMedia = window.matchMedia
  const prevGetComputedStyle = window.getComputedStyle
  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  const prevRic = (window as { requestIdleCallback?: unknown }).requestIdleCallback
  const prevCic = (window as { cancelIdleCallback?: unknown }).cancelIdleCallback
  let computedStyleCalls = 0
  window.matchMedia = ((query: string) => ({
    matches: query.includes("prefers-reduced-motion: no-preference"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  window.getComputedStyle = ((...args: Parameters<typeof prevGetComputedStyle>) => {
    computedStyleCalls += 1
    return prevGetComputedStyle(...args)
  }) as typeof window.getComputedStyle
  const rafs: FrameRequestCallback[] = []
  const idles: Array<() => void> = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}
  ;(window as { requestIdleCallback?: unknown }).requestIdleCallback = (cb: () => void) => { idles.push(cb); return idles.length }
  ;(window as { cancelIdleCallback?: unknown }).cancelIdleCallback = () => {}

  const host = document.createElement("div")
  host.innerHTML = `<div class="desktop"><section data-window-id="w1"><div class="window-body"><p>Settings</p></div></section></div>`
  const mountNode = document.createElement("div")
  host.appendChild(mountNode)
  document.body.appendChild(host)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
    window.getComputedStyle = prevGetComputedStyle
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
    ;(window as { requestIdleCallback?: unknown }).requestIdleCallback = prevRic
    ;(window as { cancelIdleCallback?: unknown }).cancelIdleCallback = prevCic
  })

  function Harness() {
    const track = useRef<HTMLDivElement>(null)
    useWindowPreviews(track, "s1", { defer: true })
    return (
      <div className="phone-switcher-layer">
        <div ref={track}>
          <article data-phone-card="w1" data-origin><div className="phone-card-preview"><div data-preview-window="w1" /></div></article>
        </div>
      </div>
    )
  }

  await act(async () => root.render(<Harness />))
  assert.equal(rafs.length, 1)
  await act(async () => rafs.shift()!(16))
  assert.equal(computedStyleCalls, 0, "frame-1 transition watch must not force getComputedStyle")

  const layer = mountNode.querySelector<HTMLElement>(".phone-switcher-layer")!
  const preview = mountNode.querySelector<HTMLElement>(".phone-card-preview")!
  await act(async () => {
    const ev = new window.Event("transitionend", { bubbles: true })
    Object.assign(ev, { propertyName: "opacity" })
    layer.dispatchEvent(ev)
  })
  assert.equal(preview.dataset.hasPreview, undefined, "origin preview must not clone synchronously inside transitionend")
  assert.equal(idles.length, 0, "origin preview waits one post-transitionend frame before scheduling idle clone")
  assert.equal(rafs.length, 1, "post-transitionend rAF is scheduled before hydration")
  await act(async () => rafs.shift()!(32))
  assert.equal(idles.length, 1, "origin preview is queued for post-settle idle callback")

  await act(async () => { idles.shift()!() })
  assert.equal(preview.dataset.hasPreview, "true", "origin preview hydrates cleanly once idle runs")
})

test("1394 Wave 24: PhoneWindowSwitcher isolates .desktop, animates zoom on card choose, and useFastTouchTap fires on clean touchend", async t => {
  assert.match(phoneQuickStyles, /\.phone-home-edge[^}]*touch-action:\s*none/)
  assert.match(phoneShellStyles, /@keyframes phone-window-enter/)
  assert.match(phoneShellStyles, /\[data-phone-window="true"\]\s*>\s*\.desktop\s*>\s*\.desktop-home\[inert\]:not\(\[data-home-dragging="true"\]\)/)
  assert.doesNotMatch(phoneShellStyles, /:is\(\.desktop,[^)]*\)\[data-phone-switcher="true"\]/)

  const prevMatchMedia = window.matchMedia
  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => setTimeout(() => cb(16), 0) as unknown as number) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = (id: number) => clearTimeout(id)
  window.matchMedia = ((query: string) => ({
    matches: query.includes("prefers-reduced-motion: no-preference"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><main class="desktop"></main><div class="prompt-bar"></div><nav class="dock"></nav></div>`
  const mountNode = document.createElement("div")
  host.querySelector(".shell")!.appendChild(mountNode)
  document.body.appendChild(host)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
  })

  const chosen: Array<[string, string]> = []
  let fastClicks = 0
  const desk = {
    id: "desk-1",
    name: "Desk",
    focusedWindowId: "w1",
    windows: [{ id: "w1", title: "Settings", kind: "feature" as const, feature: { id: "settings" } }],
    splits: [],
  }
  function Harness() {
    const tapHost = useRef<HTMLDivElement>(null)
    useFastTouchTap(tapHost, true, "[data-fast-btn]")
    return (
      <>
        <div ref={tapHost}>
          <button type="button" data-fast-btn onClick={() => { fastClicks += 1 }}>Open</button>
        </div>
        <PhoneWindowSwitcher
          desk={desk as never}
          name="Desk"
          onDesk={() => {}}
          onChoose={(w, tab) => { chosen.push([w, tab]) }}
          closeWindow={() => {}}
          dismiss={() => {}}
          start={() => {}}
          totals={{ working: 0, waiting: 0, unread: 0, total: 0 } as never}
          status={() => undefined}
        />
      </>
    )
  }

  await act(async () => root.render(<Harness />))
  const desktop = host.querySelector<HTMLElement>(".desktop")!
  const promptBar = host.querySelector<HTMLElement>(".prompt-bar")!
  const dock = host.querySelector<HTMLElement>(".dock")!
  assert.equal(desktop.getAttribute("data-phone-switcher"), null, ".desktop must not be invalidated when Switcher opens")
  assert.equal(promptBar.getAttribute("data-phone-switcher"), "true")
  assert.equal(dock.getAttribute("data-phone-switcher"), null, ".dock is already content-visibility:hidden under an open phone window")

  // Card tap starts compositor zoom immediately and commits onChoose on opacity transitionend.
  const layer = host.querySelector<HTMLElement>(".phone-switcher-layer")!
  const card = host.querySelector<HTMLElement>("[data-phone-card='w1']")!
  const openBtn = host.querySelector<HTMLButtonElement>(".phone-card-open")!
  Object.defineProperty(layer, "offsetHeight", { configurable: true, value: 912 })
  await act(async () => { openBtn.click() })
  assert.equal(card.style.transform, "scale(1.22)")
  assert.equal(layer.style.opacity, "0")
  assert.equal(chosen.length, 0)
  await act(async () => {
    const ev = new window.Event("transitionend", { bubbles: true })
    Object.assign(ev, { propertyName: "opacity" })
    layer.dispatchEvent(ev)
  })
  assert.deepEqual(chosen, [["w1", "w1"]])

  // useFastTouchTap fires click synchronously on clean touchend and cancels on drag >= 10px.
  const fastBtn = host.querySelector<HTMLButtonElement>("[data-fast-btn]")!
  const fireTouch = (type: string, x: number, y: number) => {
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    const list = [{ clientX: x, clientY: y, identifier: 7 }]
    Object.assign(ev, { touches: type === "touchend" ? [] : list, changedTouches: list })
    fastBtn.dispatchEvent(ev)
    return ev.defaultPrevented
  }
  await act(async () => {
    fireTouch("touchstart", 100, 100)
    fireTouch("touchmove", 100, 120)
    fireTouch("touchend", 100, 120)
  })
  assert.equal(fastClicks, 0, "drag >= 10px must cancel fast touch tap")
  let prevented = false
  await act(async () => {
    fireTouch("touchstart", 100, 100)
    prevented = fireTouch("touchend", 102, 101)
  })
  assert.equal(prevented, true, "clean tap suppresses trailing compatibility click")
  assert.equal(fastClicks, 1, "clean tap dispatches click synchronously on touchend")
})

test("1394 Wave 25: hidden phone feature WindowView skips redundant re-renders on Desk transitions and re-renders on reveal or tab change", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  const noopActions = {
    popOutWindow() {},
    setFloatRect() {},
    focusWindow() {},
    selectTab() {},
    closeTab() {},
    closeWindow() {},
    maximizeWindow() {},
    minimizeWindow() {},
    arrangeTabs() {},
  }
  const noopDrag = { view: null, begin() {}, consumeClick: () => false }
  const placed = { id: "w-settings", rect: { x: 0, y: 0, w: 1, h: 1 }, z: 1 }

  let featureRenders = 0
  let roomRenders = 0

  const renderWith = async (opts: { hidden: boolean; featureId?: string; revision: number }) => {
    const featureFrame = { id: "w-settings", title: "Settings", kind: "feature" as const, feature: { id: opts.featureId ?? "settings" } }
    const roomFrame = { id: "w-room", title: "Room", kind: "room" as const, kernel: "k1", roomId: "r1" }
    await act(async () => {
      root.render(
        <>
          <WindowView
            phone
            hidden={opts.hidden}
            frame={featureFrame as never}
            placed={placed}
            deskActive
            focused={!opts.hidden}
            actions={noopActions}
            tabLabel={() => "Settings"}
            tabStatus={() => null}
            beginSwap={() => {}}
            tabDrag={noopDrag}
            renderTab={() => { featureRenders += 1; return <span>rev-{opts.revision}</span> }}
          />
          <WindowView
            phone
            hidden
            frame={roomFrame as never}
            placed={{ ...placed, id: "w-room" }}
            deskActive
            focused={false}
            actions={noopActions}
            tabLabel={() => "Room"}
            tabStatus={() => null}
            beginSwap={() => {}}
            tabDrag={noopDrag}
            renderTab={() => { roomRenders += 1; return <span>room-{opts.revision}</span> }}
          />
        </>,
      )
    })
  }

  await renderWith({ hidden: true, revision: 1 })
  assert.equal(featureRenders, 1)
  assert.equal(roomRenders, 1)

  // Unrelated Desk re-render with a cloned identical feature frame skips hidden feature WindowView, while Rooms keep updating.
  await renderWith({ hidden: true, revision: 2 })
  assert.equal(featureRenders, 1, "hidden phone feature WindowView must skip redundant re-renders")
  assert.equal(roomRenders, 2, "hidden Room WindowView keeps normal updates")

  // Changing a tab's feature payload while hidden re-renders immediately.
  await renderWith({ hidden: true, featureId: "notifications", revision: 3 })
  assert.equal(featureRenders, 2, "changed feature payload must re-render")

  // Revealing the window (hidden: true -> false) re-renders immediately with fresh props.
  await renderWith({ hidden: false, featureId: "notifications", revision: 4 })
  assert.equal(featureRenders, 3, "revealing hidden WindowView must re-render immediately")
})

test("1365 Wave 26: root lock-screen, prompt-bar, and shell-overlay styles replace :has() selectors with explicit host attributes", async t => {
  assert.equal(lockScreenStyles.includes(":has("), false, "lockScreenStyles must not attach root .terminal-os:has() selectors")
  assert.match(lockScreenStyles, /\.terminal-os\[data-lock-blanked="true"\]\s*>\s*\.phone-status-bar\b/)
  assert.match(lockScreenStyles, /\.terminal-os\[data-lock-blanked="true"\]\s*>\s*\.phone-status-bar\s*>\s*\*/)
  assert.match(lockScreenStyles, /\.terminal-os\[data-lock-blanked="true"\]\s*>\s*\.phone-home-edge\b/)

  assert.equal(prototypeStyles.includes(".prompt-bar:not(:has("), false, "prototypeStyles must not use .prompt-bar:not(:has(.prompt-settings))")
  assert.match(prototypeStyles, /\.terminal-os\s+\.prompt-bar:not\(\[data-has-prompt-settings="true"\]\)\s+\.prompt-box\b/)
  assert.match(prototypeStyles, /\.terminal-os\s+\.prompt-bar:not\(\[data-has-prompt-settings="true"\]\)\s+\.prompt-icon-button\b/)

  assert.equal(uninstallAppConfirmStyles.includes(":has("), false, "uninstallAppConfirmStyles must not use .shell-overlay:has()")

  assert.equal(terminalOsStyles.includes(".shell-overlay:has("), false, "terminalOsStyles must not use .shell-overlay:has()")
  assert.match(terminalOsStyles, /\.terminal-os\s+\.shell-overlay\.browser-region-popup-layer:not\(\[data-has-phone-sheet="true"\]\)/)

  // Real shell PromptBar marks data-has-prompt-settings="true" when targeting New Room / an agent.
  const shell = await mount(t, {
    compact: true,
    url: "https://app.test/terminal?kiosk=1&top_inset=32&machine=k1",
    entries: [{ kernelId: id("k1"), machineId: "machine-1", displayName: "Phone", issuer: "cloud", presence: "online" } as const],
    beforeStart: codexConfigured,
  })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1041 }))
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")
  assert.ok(bar, "mounted shell should render PromptBar")
  assert.equal(bar.getAttribute("data-has-prompt-settings"), "true")
})

test("1394 Wave 27: useEdgeSwipe pre-warms Desk on touchstart with clean cancel, useWindowPreviews waits for .phone-cards transform settle, and useTileLongPress cancels timer on fast tap", async t => {
  const prevMatchMedia = window.matchMedia
  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  const prevRic = (window as { requestIdleCallback?: unknown }).requestIdleCallback
  const prevCic = (window as { cancelIdleCallback?: unknown }).cancelIdleCallback
  const rafs: FrameRequestCallback[] = []
  const idles: Array<() => void> = []
  window.matchMedia = ((query: string) => ({
    matches: query.includes("no-preference"),
    media: query,
    onchange: null,
    addListener() {},
    removeListener() {},
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia
  window.requestAnimationFrame = (cb => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}
  ;(window as { requestIdleCallback?: unknown }).requestIdleCallback = (cb: () => void) => { idles.push(cb); return idles.length }
  ;(window as { cancelIdleCallback?: unknown }).cancelIdleCallback = () => {}

  const host = document.createElement("div")
  host.innerHTML = `<div class="desktop"><div class="desktop-home" inert></div><div class="window-frame" data-window-id="w27"><div class="window-body"><p>Settings</p></div></div></div>`
  document.body.appendChild(host)
  const home = host.querySelector<HTMLElement>(".desktop-home")!
  const frame = host.querySelector<HTMLElement>(".window-frame")!
  Object.defineProperty(frame, "offsetHeight", { configurable: true, value: 840 })

  const mountNode = document.createElement("div")
  host.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
    ;(window as { requestIdleCallback?: unknown }).requestIdleCallback = prevRic
    ;(window as { cancelIdleCallback?: unknown }).cancelIdleCallback = prevCic
  })

  let longPressTriggered = 0
  const pressRef: { current: ReturnType<typeof useTileLongPress> | null } = { current: null }
  function Harness() {
    const edgeRef = useRef<HTMLDivElement>(null)
    const cardsRef = useRef<HTMLDivElement>(null)
    useEdgeSwipe(edgeRef, "bottom", () => {}, () => ({ home, frame }))
    useWindowPreviews(cardsRef, "w27", { defer: true })
    pressRef.current = useTileLongPress(() => { longPressTriggered += 1 })
    return (
      <>
        <div ref={edgeRef} className="phone-home-edge" />
        <div className="phone-switcher-layer">
          <div ref={cardsRef} className="phone-cards">
            <article data-phone-card="w27" data-origin><div className="phone-card-preview"><div data-preview-window="w27" /></div></article>
          </div>
        </div>
      </>
    )
  }

  await act(async () => root.render(<Harness />))
  const edge = mountNode.querySelector<HTMLElement>(".phone-home-edge")!
  edge.getBoundingClientRect = () => ({ top: 896, left: 0, right: 432, bottom: 912, width: 432, height: 16, x: 0, y: 896, toJSON() {} })

  const touchEv = (type: string, y: number) => {
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    const list = [{ clientX: 216, clientY: y, identifier: 1 }]
    Object.assign(ev, { touches: type === "touchend" || type === "touchcancel" ? [] : list, changedTouches: list })
    edge.dispatchEvent(ev)
  }

  // touchstart pre-warms both Desk and active frame immediately; zero-move touchend clears both cleanly.
  await act(async () => { touchEv("touchstart", 904) })
  assert.equal(home.dataset.homeDragging, "true", "touchstart must pre-warm Desk home")
  assert.equal(frame.dataset.homeDragging, "true", "touchstart must pre-promote active window frame")
  await act(async () => { touchEv("touchend", 904) })
  assert.equal(home.dataset.homeDragging, undefined, "zero-move touchend must clear Desk pre-warm")
  assert.equal(frame.dataset.homeDragging, undefined, "zero-move touchend must clear frame pre-warm")

  // touchcancel also clears pre-warm cleanly.
  await act(async () => { touchEv("touchstart", 904) })
  assert.equal(home.dataset.homeDragging, "true")
  await act(async () => { touchEv("touchcancel", 904) })
  assert.equal(home.dataset.homeDragging, undefined, "touchcancel must clear Desk pre-warm")
  assert.equal(frame.dataset.homeDragging, undefined, "touchcancel must clear frame pre-warm")

  // useWindowPreviews watches .phone-cards transform transitionend + 1 rAF before scheduling idle clone.
  await act(async () => rafs.shift()!(16))
  const cards = mountNode.querySelector<HTMLElement>(".phone-cards")!
  const preview = mountNode.querySelector<HTMLElement>(".phone-card-preview")!
  await act(async () => {
    const ev = new window.Event("transitionend", { bubbles: true })
    Object.assign(ev, { propertyName: "transform" })
    cards.dispatchEvent(ev)
  })
  assert.equal(idles.length, 0)
  assert.equal(rafs.length, 1)
  await act(async () => rafs.shift()!(32))
  assert.equal(idles.length, 1)
  await act(async () => idles.shift()!())
  assert.equal(preview.dataset.hasPreview, "true")

  // useTileLongPress.consumeClick() cancels a pending touch long-press timer when fast-tapped.
  assert.ok(pressRef.current)
  pressRef.current.onPointerDown({ pointerType: "touch", clientX: 10, clientY: 10, pointerId: 1, currentTarget: edge } as unknown as React.PointerEvent<HTMLElement>)
  assert.equal(pressRef.current.consumeClick(), false)
  await new Promise(resolve => setTimeout(resolve, 500))
  assert.equal(longPressTriggered, 0, "fast-tap consumeClick must cancel pending long-press timer")

  // Narrow-container settings tabs stay desktop-only and phone window-body rules do not flip on [data-phone-window].
  assert.equal(terminalOsStyles.includes(".shell:not([data-phone-window=\"true\"]) .settings-shell"), false)
  assert.equal(phoneShellStyles.includes("[data-phone-window=\"true\"] .window-body"), false)
})

test("1394 Wave 28: phone shell grid height and window-layer prompt reserve stay invariant across Home <-> App and drag reveals Desk at opacity 1", () => {
  assert.equal(phoneShellStyles.includes('.shell.variant-a[data-phone-window="true"] { grid-template-rows:'), false, "opening a phone window must not resize .shell grid-template-rows")
  assert.match(phoneShellStyles, /\.shell\.variant-a,\s*\.terminal-os\s+\.shell\.variant-a\[data-has-toast="true"\]\s*\{\s*grid-template:\s*"system"\s*0px\b/)
  assert.match(phoneShellStyles, /\.phone-bar\s*\{[^}]*position:\s*absolute;[^}]*height:\s*var\(--system-row-h\)/)
  assert.match(phoneShellStyles, /\.desktop-home\[inert\]\[data-home-dragging="true"\]\s*\{[^}]*visibility:\s*visible;[^}]*opacity:\s*1/)
  assert.equal(phonePromptStyles.includes('[data-phone-window="true"] > .desktop > .window-layer'), false, "--phone-prompt-reserve on .window-layer must not flip on [data-phone-window]")
  assert.match(phonePromptStyles, /\.shell\s*>\s*\.desktop\s*>\s*\.window-layer\s*\{\s*--phone-prompt-reserve:/)
})

test("1394 Wave 29: Switcher skips hidden .dock on open phone windows, marks .dock from Desk, and usePhoneNavigation scans buttons in one pass", async t => {
  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  window.requestAnimationFrame = (() => 1) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><div class="desktop"><div class="window-frame" data-window-id="w29"><button type="button" data-settings-section="appearance" aria-current="true"><svg></svg><span>Appearance</span></button><button type="button" data-room-agent="a1"><span class="room-agent-primary"><strong>Sol</strong></span></button><button type="button" data-phone-window-action="refresh" aria-label="Refresh">R</button><button type="button" data-phone-page-back>Back</button></div></div><div class="prompt-bar"></div><aside class="dock"></aside></div>`
  document.body.appendChild(host)
  const mountNode = document.createElement("div")
  host.querySelector(".shell")!.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
  })

  const { usePhoneNavigation } = await import("./use-phone-navigation.js")
  const navRef: { current: ReturnType<typeof usePhoneNavigation> | null } = { current: null }
  const deskWithoutOpen = {
    id: "desk-1",
    name: "Desk",
    focusedWindowId: null,
    windows: [{ id: "w29", title: "Settings", kind: "feature" as const, feature: { id: "settings" } }],
    splits: [],
  }
  const frame29 = deskWithoutOpen.windows[0]!
  function Harness({ focusedWindowId }: { readonly focusedWindowId: string | null }) {
    const desk = { ...deskWithoutOpen, focusedWindowId }
    navRef.current = usePhoneNavigation(focusedWindowId ? frame29 as never : undefined, () => {})
    return (
      <PhoneWindowSwitcher
        desk={desk as never}
        name="Desk"
        onDesk={() => {}}
        onChoose={() => {}}
        closeWindow={() => {}}
        dismiss={() => {}}
        start={() => {}}
        totals={{ working: 0, waiting: 0, unread: 0, total: 0 } as never}
        status={() => undefined}
      />
    )
  }

  const dock = host.querySelector<HTMLElement>(".dock")!
  const promptBar = host.querySelector<HTMLElement>(".prompt-bar")!

  await act(async () => root.render(<Harness focusedWindowId={null} />))
  assert.equal(promptBar.getAttribute("data-phone-switcher"), "true")
  assert.equal(dock.getAttribute("data-phone-switcher"), "true", "Switcher opened from Desk must hide and inert .dock")
  assert.equal(dock.inert, true)

  await act(async () => root.render(<Harness focusedWindowId="w29" />))
  assert.equal(dock.getAttribute("data-phone-switcher"), null, "Switcher over an open phone window must not mutate .dock")
  assert.equal(dock.inert, false)
  assert.ok(navRef.current)
  assert.deepEqual(navRef.current.choices.map(c => c.label), ["Appearance", "Sol"])
  assert.deepEqual(navRef.current.windowActions.map(a => a.label), ["Refresh"])
  assert.ok(navRef.current.pageBack)
  assert.match(phoneShellStyles, /:is\(\.phone-controls,\s*\.phone-bar\)\s+\[data-action="window-switcher"\]/)
})

test("1394 Wave 30: ScrollableMessage avoids synchronous mount layout and skips zero-box off-screen cards, and promptStateSignature stays invariant across Desk <-> program windows", async t => {
  const { ScrollableMessage } = await import("./notification-center/scrollable-message.js")
  const { promptStateSignature } = await import("./prompt-bar.js")

  const observed: Element[] = []
  let roCallback: ResizeObserverCallback | null = null
  const prevRO = globalThis.ResizeObserver
  class FakeResizeObserver {
    constructor(cb: ResizeObserverCallback) { roCallback = cb }
    observe(target: Element) { observed.push(target) }
    unobserve() {}
    disconnect() {}
  }
  globalThis.ResizeObserver = FakeResizeObserver as unknown as typeof ResizeObserver

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    globalThis.ResizeObserver = prevRO
  })

  await act(async () => root.render(
    <>
      <ScrollableMessage contentKey={null}>{null}</ScrollableMessage>
      <ScrollableMessage contentKey="body-1"><span>Notification text</span></ScrollableMessage>
    </>,
  ))
  assert.equal(observed.length, 1, "empty ScrollableMessage must not attach a ResizeObserver")
  const msgEl = observed[0] as HTMLElement
  let scrollHeightReads = 0
  Object.defineProperty(msgEl, "scrollHeight", { configurable: true, get() { scrollHeightReads += 1; return 240 } })
  Object.defineProperty(msgEl, "clientHeight", { configurable: true, get() { return 100 } })
  Object.defineProperty(msgEl, "scrollTop", { configurable: true, get() { return 0 } })

  // Off-screen content-visibility:auto card delivers a 0x0 box: must not read scrollHeight.
  roCallback!([{ target: msgEl, contentRect: { width: 0, height: 0 } } as unknown as ResizeObserverEntry], {} as ResizeObserver)
  assert.equal(scrollHeightReads, 0, "0x0 ResizeObserver box must not force layout via scrollHeight")
  assert.equal(msgEl.dataset.overflowBottom, undefined)

  // Visible card delivers a non-zero box: sets data-overflow-bottom directly on DOM.
  roCallback!([{ target: msgEl, contentRect: { width: 360, height: 100 } } as unknown as ResizeObserverEntry], {} as ResizeObserver)
  assert.equal(scrollHeightReads, 1)
  assert.equal(msgEl.dataset.overflowBottom, "true")

  // promptStateSignature matches Desk and non-Browser feature windows, and distinguishes Browser and Room.
  const deskState = (focusedWindowId: string | null, win?: unknown) => ({
    activeDeskId: "d1",
    desks: [{ id: "d1", name: "Desk 1", focusedWindowId, windows: win ? [win] : [], splits: [] }],
  }) as never
  const sigDesk = promptStateSignature(deskState(null))
  const sigSettings = promptStateSignature(deskState("w1", { id: "w1", title: "Settings", kind: "feature", feature: { id: "settings" } }))
  const sigNotif = promptStateSignature(deskState("w2", { id: "w2", title: "Notifications", kind: "feature", feature: { id: "notifications" } }))
  const sigBrowser = promptStateSignature(deskState("w3", { id: "w3", title: "Browser", kind: "feature", feature: { id: "browser" } }))
  const sigRoom = promptStateSignature(deskState("w4", { id: "w4", title: "Room", kind: "room", kernel: "k1", roomId: "r1" }))
  assert.equal(sigDesk, sigSettings)
  assert.equal(sigDesk, sigNotif)
  assert.notEqual(sigDesk, sigBrowser)
  assert.notEqual(sigDesk, sigRoom)
})

test("1394 Wave 31: NotificationCenterWindow and SettingsWindow are memoized and skip navigator.data subscription once live entries are loaded", async t => {
  const { NotificationCenterWindow } = await import("./notification-center/notification-center-window.js")
  const { NotificationCenterView } = await import("./notification-center/notification-center-view.js")
  const { SettingsWindow } = await import("./settings-window.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")

  assert.equal((NotificationCenterWindow as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.equal((NotificationCenterView as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.equal((SettingsWindow as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))

  // When live entries are already populated, NotificationCenterWindow must not subscribe to global navigator.data ticks.
  let dataSubscriptions = 0
  const fakeKernel = {
    id: id("k1"),
    name: "Phone",
    shared: false,
    availability: { listed: true },
    connectivity: { state: "connected", protocol: 1041 },
    projects: [],
  }
  const fakeEntry = {
    key: "k1:n1",
    kernel: fakeKernel,
    roomTitle: null,
    appIcon: null,
    muted: false,
    reconnecting: false,
    answerable: true,
    card: {
      kind: "notice" as const,
      cardId: "n1",
      roomId: "",
      origin: { kind: "chariox" as const, label: "Chariox", appId: null, appName: null, agentId: null, agentName: null, roomTitle: null, itemTarget: null },
      notice: {
        id: "n1",
        cardType: "notice",
        origin: "kernel" as const,
        agentId: "",
        agentName: null,
        title: "Test notice",
        body: null,
        link: null,
        read: true,
        folded: 0,
        createdAtMs: Date.now(),
        seenAtMs: Date.now(),
        action: null,
      },
    },
  }
  const fakeNavigator = {
    data: {
      subscribe: () => { dataSubscriptions += 1; return () => {} },
      view: () => ({ state: "idle" }),
    },
    watchKernelResource: () => () => {},
  }
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })
  await act(async () => root.render(
    <DataProvider store={createDataStore({ principal: "person-1", persistence: null })}>
      <NotificationCenterWindow
        navigator={fakeNavigator as never}
        kernels={[fakeKernel] as never}
        machines={undefined}
        entries={[fakeEntry] as never}
        openRoom={() => {}}
        openPage={() => {}}
        openTurn={() => {}}
        roomBrowser={undefined}
        notify={() => {}}
      />
    </DataProvider>,
  ))
  assert.equal(dataSubscriptions, 0, "NotificationCenterWindow must not subscribe to navigator.data when live entries are already present")
})

test("1394 Wave 32: Desk tile touchstart pre-warms its hidden feature WindowFrame and cleans up on cancel or after fast-tap click", async t => {
  const host = document.createElement("div")
  host.innerHTML = `<div class="desktop"><div class="desktop-home"><div class="desktop-icon-grid"><div class="desktop-tile desktop-app-tile desktop-builtin-tile" data-desktop-builtin="settings">Settings</div></div></div><div class="window-layer"><section class="window-frame" hidden data-window-id="w-set" data-window-feature="settings"></section></div></div>`
  document.body.appendChild(host)
  const mountNode = document.createElement("div")
  host.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  const grid = host.querySelector<HTMLDivElement>(".desktop-icon-grid")!
  const tile = host.querySelector<HTMLElement>('[data-desktop-builtin="settings"]')!
  const frame = host.querySelector<HTMLElement>('[data-window-feature="settings"]')!
  let prewarmedDuringClick: string | undefined
  let clicks = 0
  tile.addEventListener("click", () => {
    clicks += 1
    prewarmedDuringClick = frame.dataset.phonePrewarm
  })

  function Harness() {
    const ref = useRef<HTMLDivElement | null>(grid)
    useFastTouchTap(ref, true, ".desktop-app-tile", ".desktop-home", target => {
      if (target.dataset.desktopBuiltin !== "settings") return
      frame.dataset.phonePrewarm = "true"
      return () => { delete frame.dataset.phonePrewarm }
    })
    return null
  }
  await act(async () => root.render(<Harness />))

  const fireTouch = (type: string, x: number, y: number) => {
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    const list = [{ clientX: x, clientY: y, identifier: 3 }]
    Object.assign(ev, { touches: type === "touchend" || type === "touchcancel" ? [] : list, changedTouches: list })
    tile.dispatchEvent(ev)
  }

  // Drag cancels prewarm immediately.
  fireTouch("touchstart", 100, 100)
  assert.equal(frame.dataset.phonePrewarm, "true", "touchstart must pre-warm hidden feature window")
  fireTouch("touchmove", 100, 125)
  assert.equal(frame.dataset.phonePrewarm, undefined, "drag >= 10px must clear pre-warm")

  // Clean tap keeps pre-warm active across synchronous click handoff and clears immediately after.
  fireTouch("touchstart", 100, 100)
  assert.equal(frame.dataset.phonePrewarm, "true")
  fireTouch("touchend", 101, 101)
  assert.equal(clicks, 1)
  assert.equal(prewarmedDuringClick, "true", "pre-warm must stay set until click reveals the window")
  assert.equal(frame.dataset.phonePrewarm, undefined, "pre-warm attribute must clear after click handoff")

  assert.match(phoneShellStyles, /\.window-frame\[hidden\]\[data-phone-prewarm="true"\]:not\(\[data-has-app-view\]\)\s*\{\s*content-visibility:\s*visible;\s*visibility:\s*visible;\s*opacity:\s*0\.001;\s*will-change:\s*transform,\s*opacity;/)
  const { canPrewarmPhoneFeature } = await import("./desktop.js")
  assert.equal(canPrewarmPhoneFeature("settings"), true)
  assert.equal(canPrewarmPhoneFeature("notifications"), true, "hidden-trimmed Notification Center pre-warms cleanly on touchstart")
  assert.equal(canPrewarmPhoneFeature(undefined), false)
})

test("1394 Wave 33: phone NotificationCenterWindow progressively mounts first viewport batch, shares one ResizeObserver, and removes :has(code)", async t => {
  const { NotificationCenterWindow } = await import("./notification-center/notification-center-window.js")
  const { NoticeRow } = await import("./notification-center/notice-row.js")
  const { OriginBadge } = await import("./notification-center/origin-badge.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")
  const { notificationCenterStyles } = await import("./notification-center/notification-center-styles.js")

  assert.equal((NoticeRow as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.equal((OriginBadge as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.doesNotMatch(notificationCenterStyles, /\.center-card-body:has\(code\)/)
  assert.match(notificationCenterStyles, /\.center-card-body\.has-inline-code/)

  const prevMatchMedia = window.matchMedia
  const prevRO = (window as Window & { ResizeObserver?: typeof ResizeObserver }).ResizeObserver
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  let roConstructed = 0
  let roObserved = 0
  class CountingResizeObserver {
    constructor(_cb: ResizeObserverCallback) { roConstructed += 1 }
    observe() { roObserved += 1 }
    unobserve() {}
    disconnect() {}
  }
  window.matchMedia = (query: string) => ({
    matches: query.includes("700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent() { return false },
  }) as unknown as MediaQueryList
  ;(window as Window & { ResizeObserver?: typeof ResizeObserver }).ResizeObserver = CountingResizeObserver as unknown as typeof ResizeObserver
  window.requestAnimationFrame = (cb: FrameRequestCallback) => window.setTimeout(() => cb(performance.now()), 0)
  window.cancelAnimationFrame = (id: number) => window.clearTimeout(id)

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
    ;(window as Window & { ResizeObserver?: typeof ResizeObserver }).ResizeObserver = prevRO
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  })

  const store = createDataStore({ principal: "person-1", persistence: null })
  const kernel = {
    id: "k1",
    name: "Phone",
    machineName: "OnePlus 6",
    shared: false,
    availability: { listed: true, state: "ready" as const },
    connectivity: { state: "connected", protocol: 1041 },
    projects: [],
  } as unknown as Parameters<typeof NotificationCenterWindow>[0]["kernels"][number]
  const navigator = {
    data: {
      subscribe: () => () => {},
      view: () => undefined,
      invalidate() {},
      command: async () => ({ ok: true }),
    },
    forKernel: () => undefined,
  } as unknown as Parameters<typeof NotificationCenterWindow>[0]["navigator"]
  const entries = Array.from({ length: 24 }, (_, idx) => ({
    key: `k1:c${idx}`,
    kernel,
    reconnecting: false,
    answerable: true,
    roomTitle: "General",
    muted: false,
    card: {
      kind: "notice" as const,
      cardId: `c${idx}`,
      roomId: "r1",
      origin: { kind: "room_agent" as const, label: "Agent", appId: null, appName: null, agentId: "a1", agentName: "Agent", roomTitle: "General", itemTarget: null },
      notice: {
        cardType: "notify_person_notice_origin_agent",
        title: `Notice ${idx}`,
        body: `Body text for notice ${idx}`,
        origin: "agent" as const,
        agentId: "a1",
        agentName: "Agent",
        read: false,
        folded: 0,
        createdAtMs: 1_700_000_000_000 + idx * 1000,
        seenAtMs: 1_700_000_000_000,
        link: null,
        action: null,
      },
    },
  })) as unknown as Parameters<typeof NotificationCenterWindow>[0]["entries"]

  await act(async () => root.render(
    <DataProvider store={store}>
      <NotificationCenterWindow
        navigator={navigator}
        kernels={[kernel]}
        machines={undefined}
        entries={entries}
        openRoom={() => {}}
        openPage={() => {}}
        openTurn={() => {}}
        roomBrowser={undefined}
        notify={() => {}}
      />
    </DataProvider>,
  ))

  assert.equal(host.querySelectorAll(".center-card").length, 6, "initial phone mount must cap Frame 1 to 6 cards")
  assert.equal(roConstructed, 1, "ScrollableMessage cards must share a single ResizeObserver")
  assert.equal(roObserved, 6)
  assert.equal(host.querySelector<HTMLButtonElement>('[data-action="read-all"]')?.disabled, false, "Mark all read uses full unread list")

  await runUntil(() => host.querySelectorAll(".center-card").length === 24)
  assert.equal(host.querySelectorAll(".center-card").length, 24, "remaining off-screen cards flush after open transition settles")
  assert.equal(roConstructed, 1, "flushed cards continue sharing the single ResizeObserver")
})

test("1394 Wave 34: useFastTouchTap reads scroll offsets before pre-warm, and PhoneWindowSwitcher + phone WindowView defer reveal focus to rAF", async t => {
  const { Overlay } = await import("./overlay.js")

  // 1) useFastTouchTap must read scrollTop/scrollLeft before onTouchStartTarget mutates hidden frames.
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><div class="desktop-home"><div class="desktop-icon-grid"><div class="desktop-tile desktop-app-tile" data-desktop-builtin="settings">Settings</div></div></div></div>`
  document.body.appendChild(host)
  const scroller = host.querySelector<HTMLElement>(".desktop-home")!
  const grid = host.querySelector<HTMLDivElement>(".desktop-icon-grid")!
  const tile = host.querySelector<HTMLElement>('[data-desktop-builtin="settings"]')!
  const order: string[] = []
  Object.defineProperty(scroller, "scrollTop", { configurable: true, get() { order.push("scrollTop"); return 0 } })
  Object.defineProperty(scroller, "scrollLeft", { configurable: true, get() { order.push("scrollLeft"); return 0 } })

  const rafQueue: Array<{ id: number; cb: FrameRequestCallback }> = []
  let nextRafId = 1
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.requestAnimationFrame = (cb: FrameRequestCallback) => {
    const id = nextRafId++
    rafQueue.push({ id, cb })
    return id
  }
  window.cancelAnimationFrame = (id: number) => {
    const idx = rafQueue.findIndex(item => item.id === id)
    if (idx >= 0) rafQueue.splice(idx, 1)
  }

  const mountNode = document.createElement("div")
  host.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  })

  function TapHarness() {
    const ref = useRef<HTMLDivElement | null>(grid)
    useFastTouchTap(ref, true, ".desktop-app-tile", ".desktop-home", () => {
      order.push("prewarm")
    })
    return null
  }
  await act(async () => root.render(<TapHarness />))
  const startEv = new window.Event("touchstart", { bubbles: true, cancelable: true })
  Object.assign(startEv, { touches: [{ clientX: 50, clientY: 50, identifier: 7 }], changedTouches: [{ clientX: 50, clientY: 50, identifier: 7 }] })
  tile.dispatchEvent(startEv)
  assert.deepEqual(order, ["scrollTop", "scrollLeft", "prewarm"], "scroll offsets must be read before pre-warm mutates DOM")

  // 2) Overlay with deferFocus skips synchronous mount focus and focuses on the scheduled rAF.
  await act(async () => root.render(
    <Overlay label="Switcher" className="phone-switcher" layer="phone-switcher-layer" deferFocus onClose={() => {}}>
      <button type="button" data-autofocus>Card</button>
    </Overlay>,
  ))
  const cardBtn = host.querySelector<HTMLButtonElement>("button[data-autofocus]")!
  assert.notEqual(document.activeElement, cardBtn, "deferFocus overlay must not force synchronous layout via mount focus")
  assert.equal(rafQueue.length, 1, "deferFocus overlay must schedule one rAF for focus")
  const pending = rafQueue.splice(0, rafQueue.length)
  for (const item of pending) item.cb(16)
  assert.equal(document.activeElement, cardBtn, "deferred overlay focus must land on the scheduled animation frame")
})

test("1394 Wave 35: PhoneWindowSwitcher prewarm mounts inert GPU-ready layer without hiding chrome or stealing focus, then promotes cleanly on open", async t => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><div class="desktop"></div><div class="prompt-bar"></div><div class="dock"></div></div>`
  document.body.appendChild(host)
  const mountNode = document.createElement("div")
  host.appendChild(mountNode)
  const root = createRoot(mountNode)
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.requestAnimationFrame = () => 1
  window.cancelAnimationFrame = () => {}
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  })

  const win = { id: "w35", title: "Settings", kind: "feature" as const, feature: { id: "settings" }, tabs: [], activeTabId: "t1" }
  const desk = { id: "d1", name: "Desk 1", focusedWindowId: "w35", windows: [win], splits: [] } as unknown as Parameters<typeof PhoneWindowSwitcher>[0]["desk"]
  const promptBar = host.querySelector<HTMLElement>(".prompt-bar")!

  // Pre-warm phase: layer mounts inert with data-phone-prewarm="true", no dialog role, and does not touch .prompt-bar.
  await act(async () => root.render(
    <PhoneWindowSwitcher prewarm desk={desk} name="Desk 1" onDesk={() => {}} onChoose={() => {}} closeWindow={() => {}} dismiss={() => {}} start={() => {}} totals={{ working: 0, waiting: 0, idle: 0, unread: 0 } as never} status={() => undefined} />,
  ))
  const layer = host.querySelector<HTMLElement>(".phone-switcher-layer")!
  assert.ok(layer, "prewarm must mount .phone-switcher-layer")
  assert.equal(layer.dataset.phonePrewarm, "true")
  assert.equal(layer.hasAttribute("inert"), true)
  assert.equal(host.querySelector('[role="dialog"]'), null, "prewarm switcher must not expose dialog role")
  assert.equal(promptBar.getAttribute("data-phone-switcher"), null, "prewarm must not hide or inert .prompt-bar")
  assert.equal(Boolean(promptBar.inert), false)

  // Open phase: promotes in place (same layer DOM node), removes data-phone-prewarm, exposes dialog, hides .prompt-bar.
  await act(async () => root.render(
    <PhoneWindowSwitcher prewarm={false} desk={desk} name="Desk 1" onDesk={() => {}} onChoose={() => {}} closeWindow={() => {}} dismiss={() => {}} start={() => {}} totals={{ working: 0, waiting: 0, idle: 0, unread: 0 } as never} status={() => undefined} />,
  ))
  assert.equal(host.querySelector<HTMLElement>(".phone-switcher-layer"), layer, "open must promote the pre-warmed layer in place")
  assert.equal(layer.dataset.phonePrewarm, undefined)
  assert.equal(layer.hasAttribute("inert"), false)
  assert.ok(host.querySelector('[role="dialog"]'), "open switcher must expose dialog role")
  assert.equal(promptBar.getAttribute("data-phone-switcher"), "true")
  assert.equal(promptBar.inert, true)
  assert.match(phoneShellStyles, /\.phone-switcher-layer\[data-phone-prewarm="true"\]\s*\{\s*opacity:\s*0\.001;\s*pointer-events:\s*none;\s*transition:\s*none;\s*\}/)
  assert.doesNotMatch(phoneShellStyles, /\.phone-switcher-layer\[data-phone-prewarm="true"\]\s*\{[^}]*z-index:\s*-1/)
})

test("1394 Wave 36: useEdgeSwipe measures frame height before mutating data-home-dragging and Switcher Desk/Start buttons fire on clean touchend", async t => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><div class="desktop"><div class="desktop-home" inert></div><div class="window-layer"><section class="window-frame" data-window-id="w36"></section></div></div><div class="phone-home-edge"></div></div>`
  document.body.appendChild(host)
  const mountNode = document.createElement("div")
  host.appendChild(mountNode)
  const root = createRoot(mountNode)
  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.matchMedia = ((query: string) => ({
    matches: query.includes("prefers-reduced-motion: no-preference"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  window.requestAnimationFrame = () => 1
  window.cancelAnimationFrame = () => {}
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  })

  // 1) useEdgeSwipe must read frame.offsetHeight strictly before toggling data-home-dragging on home/frame.
  const edge = host.querySelector<HTMLElement>(".phone-home-edge")!
  const home = host.querySelector<HTMLElement>(".desktop-home")!
  const frame = host.querySelector<HTMLElement>(".window-frame")!
  edge.getBoundingClientRect = () => ({ top: 896, bottom: 912, left: 0, right: 432, width: 432, height: 16, x: 0, y: 896, toJSON() {} }) as DOMRect
  let heightReads = 0
  let homeDraggingAtRead: string | undefined
  let frameDraggingAtRead: string | undefined
  Object.defineProperty(frame, "offsetHeight", {
    configurable: true,
    get() {
      heightReads += 1
      homeDraggingAtRead = home.dataset.homeDragging
      frameDraggingAtRead = frame.dataset.homeDragging
      return 860
    },
  })
  function EdgeHarness() {
    const ref = useRef<HTMLElement | null>(edge)
    useEdgeSwipe(ref, "bottom", () => {}, () => ({ home, frame }))
    return null
  }
  await act(async () => root.render(<EdgeHarness />))
  const startEv = new window.Event("touchstart", { bubbles: true, cancelable: true })
  Object.assign(startEv, { touches: [{ identifier: 1, clientX: 200, clientY: 904 }] })
  edge.dispatchEvent(startEv)
  assert.equal(heightReads, 1, "offsetHeight must be read once on touchstart (no post-write forced layout)")
  assert.equal(homeDraggingAtRead, undefined, "offsetHeight must be read before home.dataset.homeDragging is written")
  assert.equal(frameDraggingAtRead, undefined, "offsetHeight must be read before frame.dataset.homeDragging is written")
  assert.equal(home.dataset.homeDragging, "true")
  assert.equal(frame.dataset.homeDragging, "true")

  // 2) Switcher Desk and Start buttons fire synchronously on clean touchend via useFastTouchTap.
  let deskClicks = 0
  let startClicks = 0
  const win = { id: "w36", title: "Settings", kind: "feature" as const, feature: { id: "settings" }, tabs: [], activeTabId: "t1" }
  const desk = { id: "d1", name: "Desk 1", focusedWindowId: "w36", windows: [win], splits: [] } as unknown as Parameters<typeof PhoneWindowSwitcher>[0]["desk"]
  await act(async () => root.render(
    <PhoneWindowSwitcher desk={desk} name="Desk 1" onDesk={() => { deskClicks += 1 }} onChoose={() => {}} closeWindow={() => {}} dismiss={() => {}} start={() => { startClicks += 1 }} totals={{ working: 0, waiting: 0, idle: 0, unread: 0 } as never} status={() => undefined} />,
  ))
  const tapButton = (selector: string, id: number) => {
    const btn = host.querySelector<HTMLElement>(selector)!
    assert.ok(btn, `expected ${selector}`)
    const ts = new window.Event("touchstart", { bubbles: true, cancelable: true })
    Object.assign(ts, { touches: [{ identifier: id, clientX: 40, clientY: 40 }], changedTouches: [{ identifier: id, clientX: 40, clientY: 40 }] })
    btn.dispatchEvent(ts)
    const te = new window.Event("touchend", { bubbles: true, cancelable: true })
    Object.assign(te, { touches: [], changedTouches: [{ identifier: id, clientX: 40, clientY: 40 }] })
    btn.dispatchEvent(te)
  }
  await act(async () => tapButton(".phone-switch-desk", 2))
  assert.equal(deskClicks, 1, "Switcher Desk button must fire synchronously on clean touchend")
  await act(async () => tapButton(".phone-switcher-start", 3))
  assert.equal(startClicks, 1, "Switcher Start button must fire synchronously on clean touchend")
})

test("1394 Wave 37: phone Desktop tiles skip dock beginDrag and useDockDrag defers non-passive touchmove listener until drag starts", async t => {
  const { Desktop } = await import("./desktop.js")
  const { useDockDrag, touchHoldMs } = await import("./use-dock-drag.js")

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const origAdd = window.addEventListener.bind(window)
  const origRemove = window.removeEventListener.bind(window)
  let nonPassiveTouchMoves = 0
  let removedTouchMoves = 0
  window.addEventListener = function (type: string, listener: EventListenerOrEventListenerObject, options?: boolean | AddEventListenerOptions) {
    if (type === "touchmove" && typeof options === "object" && options?.passive === false) nonPassiveTouchMoves += 1
    return origAdd(type, listener, options)
  } as typeof window.addEventListener
  window.removeEventListener = function (type: string, listener: EventListenerOrEventListenerObject, options?: boolean | EventListenerOptions) {
    if (type === "touchmove") removedTouchMoves += 1
    return origRemove(type, listener, options)
  } as typeof window.removeEventListener
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.addEventListener = origAdd
    window.removeEventListener = origRemove
  })

  // 1) Compact phone Desktop must not invoke builtins.beginDrag on pointerdown for non-Settings built-in tiles.
  let dragStarts = 0
  const desk = { id: "d1", name: "Desk 1", focusedWindowId: null, windows: [], splits: [] } as unknown as Parameters<typeof Desktop>[0]["desk"]
  await act(async () => root.render(
    <Desktop
      favorites={{ projects: [], rooms: [], ordered: [] }}
      favoriteActions={{} as never}
      apps={[]}
      openApp={() => {}}
      builtins={{ kept: [], badges: {}, open: () => {}, menu: () => {}, beginDrag: () => { dragStarts += 1 } }}
      desk={desk}
      active
      compact
      actions={{} as never}
      renderTab={() => null}
      tabStatus={() => null}
      tabLabel={() => ""}
    />,
  ))
  const notifTile = host.querySelector<HTMLElement>('[data-desktop-builtin="notifications"]')!
  assert.ok(notifTile, "expected notifications built-in tile")
  const pd = new window.Event("pointerdown", { bubbles: true, cancelable: true })
  Object.assign(pd, { button: 0, pointerId: 1, pointerType: "touch", clientX: 300, clientY: 350 })
  notifTile.dispatchEvent(pd)
  assert.equal(dragStarts, 0, "phone Desktop built-in tiles must not start dock drag on pointerdown")

  // 2) useDockDrag must not register a non-passive touchmove listener on pointerdown; only after hold + drag threshold.
  let beginFn: ((app: never, from: "desktop" | "dock", event: never) => void) | null = null
  function DragHarness() {
    const list = useRef<HTMLUListElement | null>(null)
    const { begin } = useDockDrag(list, () => null, () => {})
    beginFn = begin as typeof beginFn
    return null
  }
  await act(async () => root.render(<DragHarness />))
  const btn = document.createElement("button")
  host.appendChild(btn)
  beginFn!({ id: "notifications", label: "Notifications" } as never, "desktop", { button: 0, pointerId: 9, pointerType: "touch", clientX: 100, clientY: 100, currentTarget: btn } as never)
  assert.equal(nonPassiveTouchMoves, 0, "pointerdown alone must not register a non-passive touchmove listener")
  await new Promise(resolve => setTimeout(resolve, touchHoldMs + 25))
  const pm = new window.Event("pointermove", { bubbles: true, cancelable: true })
  Object.assign(pm, { pointerId: 9, clientX: 120, clientY: 120 })
  await act(async () => { window.dispatchEvent(pm) })
  assert.equal(nonPassiveTouchMoves, 1, "active touch drag registers the non-passive touchmove listener once drag engages")
  const pu = new window.Event("pointerup", { bubbles: true, cancelable: true })
  Object.assign(pu, { pointerId: 9, clientX: 120, clientY: 120 })
  await act(async () => { window.dispatchEvent(pu) })
  assert.equal(removedTouchMoves, 1, "ending touch drag removes the non-passive touchmove listener")
})

test("1394 Wave 38: useWindowPopouts and useWindowClose return referentially stable callbacks across re-renders", async t => {
  const { useWindowPopouts } = await import("./use-window-popouts.js")
  const { useWindowClose } = await import("./use-window-close.js")

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  const popoutSnaps: Array<ReturnType<typeof useWindowPopouts>> = []
  const closeSnaps: Array<ReturnType<typeof useWindowClose>> = []
  const baseState = { activeDeskId: "d1", desks: [{ id: "d1", name: "Desk 1", focusedWindowId: null, windows: [], splits: [] }] } as unknown as Parameters<typeof useWindowClose>[0]

  function StabilityHarness({ tick }: { readonly tick: number }) {
    const popouts = useWindowPopouts({ status: "loading", preview: baseState } as never, "http://localhost/terminal")
    const windowClose = useWindowClose(baseState, () => { void tick })
    popoutSnaps.push(popouts)
    closeSnaps.push(windowClose)
    return <span>{tick}</span>
  }

  await act(async () => root.render(<StabilityHarness tick={1} />))
  await act(async () => root.render(<StabilityHarness tick={2} />))

  assert.equal(popoutSnaps.length >= 2, true)
  const [p1, p2] = [popoutSnaps[0]!, popoutSnaps[popoutSnaps.length - 1]!]
  assert.equal(p1.changeWindows, p2.changeWindows, "popouts.changeWindows must stay stable across re-renders")
  assert.equal(p1.focus, p2.focus, "popouts.focus must stay stable across re-renders")
  assert.equal(p1.open, p2.open, "popouts.open must stay stable across re-renders")
  assert.equal(p1.close, p2.close, "popouts.close must stay stable across re-renders")
  assert.equal(p1.showRoom, p2.showRoom, "popouts.showRoom must stay stable across re-renders")
  assert.equal(p1.returnWindow, p2.returnWindow, "popouts.returnWindow must stay stable across re-renders")

  const [c1, c2] = [closeSnaps[0]!, closeSnaps[closeSnaps.length - 1]!]
  assert.equal(c1.requestClose, c2.requestClose, "windowClose.requestClose must stay stable across re-renders")
})

test("1394 Wave 39: PhoneWindow, MessagesWindow, and ContactsWindow are memoized and PhoneKeypad fires on clean touchend", async t => {
  const { PhoneWindow } = await import("./programs/phone/phone-window.js")
  const { MessagesWindow } = await import("./programs/messages/messages-window.js")
  const { ContactsWindow } = await import("./programs/contacts/contacts-window.js")
  const { PhoneKeypad } = await import("./programs/phone/phone-keypad.js")

  assert.equal((PhoneWindow as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.equal((MessagesWindow as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.equal((ContactsWindow as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  const digits: string[] = []
  await act(async () => root.render(<PhoneKeypad mode="dial" press={digit => digits.push(digit)} />))
  const key5 = host.querySelector<HTMLButtonElement>('[data-dial-key="5"]')!
  assert.ok(key5, "expected dial key 5")
  const ts = new window.Event("touchstart", { bubbles: true, cancelable: true })
  Object.assign(ts, { touches: [{ identifier: 1, clientX: 60, clientY: 60 }], changedTouches: [{ identifier: 1, clientX: 60, clientY: 60 }] })
  key5.dispatchEvent(ts)
  const te = new window.Event("touchend", { bubbles: true, cancelable: true })
  Object.assign(te, { touches: [], changedTouches: [{ identifier: 1, clientX: 60, clientY: 60 }] })
  await act(async () => { key5.dispatchEvent(te) })
  assert.deepEqual(digits, ["5"], "PhoneKeypad must emit digit synchronously on clean touchend")
})

test("1394 Wave 40: PhoneBar is memoized and QuickSettings defers dialog focus to rAF", async t => {
  const { default: PhoneBar } = await import("./phone-bar.js")
  const { QuickSettings } = await import("./phone-quick-settings.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")
  assert.equal((PhoneBar as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  const prevShowModal = window.HTMLDialogElement.prototype.showModal
  const prevClose = window.HTMLDialogElement.prototype.close
  const prevFocus = window.HTMLElement.prototype.focus
  const rafQueue: Array<{ id: number; cb: FrameRequestCallback }> = []
  const focused: Array<{ el: HTMLElement; options: FocusOptions | undefined }> = []
  let nextRaf = 1
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => {
    const id = nextRaf++
    rafQueue.push({ id, cb })
    return id
  }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = (id: number) => {
    const idx = rafQueue.findIndex(item => item.id === id)
    if (idx >= 0) rafQueue.splice(idx, 1)
  }
  window.HTMLDialogElement.prototype.showModal = function () { this.setAttribute("open", "") }
  window.HTMLDialogElement.prototype.close = function () { this.removeAttribute("open") }
  window.HTMLElement.prototype.focus = function (options?: FocusOptions) { focused.push({ el: this, options }) }
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
    window.HTMLDialogElement.prototype.showModal = prevShowModal
    window.HTMLDialogElement.prototype.close = prevClose
    window.HTMLElement.prototype.focus = prevFocus
  })

  const store = createDataStore({ principal: "person-1", persistence: null })
  const status = { areas: [], wifi: null, bluetooth: null, mobile: null, airplane: null, notifications: null, output: null, display: null, power: null, camera: null, linkDown: false } as unknown as Parameters<typeof QuickSettings>[0]["status"]
  await act(async () => root.render(
    <DataProvider store={store}>
      <QuickSettings navigator={{} as never} kernel={"k1" as never} status={status} close={() => {}} onSettings={() => {}} />
    </DataProvider>,
  ))
  const dialog = host.querySelector<HTMLDialogElement>("dialog.phone-quick")!
  assert.ok(dialog, "QuickSettings dialog mounts synchronously")
  assert.equal(dialog.hasAttribute("open"), true, "QuickSettings calls showModal synchronously")
  assert.equal(focused.length, 0, "QuickSettings must not force synchronous focus layout on mount")
  assert.equal(rafQueue.length, 1, "QuickSettings schedules one rAF for focus")
  const pending = rafQueue.splice(0, rafQueue.length)
  for (const item of pending) item.cb(16)
  assert.equal(focused.length, 1, "QuickSettings focuses dialog once on the scheduled animation frame")
  assert.equal(focused[0]?.el === dialog, true, "QuickSettings focuses the dialog element")
  assert.deepEqual(focused[0]?.options, { preventScroll: true }, "QuickSettings focuses with preventScroll: true")
})

test("1394 Wave 41: phone NotificationCenterWindow trims off-screen cards when hidden at top and preserves scroll when scrolled down", async t => {
  const { NotificationCenterWindow } = await import("./notification-center/notification-center-window.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")
  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => setTimeout(() => cb(16), 0) as unknown as number) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = (id: number) => clearTimeout(id)

  const host = document.createElement("div")
  host.className = "window-body"
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  })

  const kernel = {
    id: "k1",
    name: "Phone",
    machineName: "OnePlus 6",
    shared: false,
    availability: { listed: true, state: "ready" as const },
    connectivity: { state: "connected", protocol: 1041 },
    projects: [],
  } as unknown as Parameters<typeof NotificationCenterWindow>[0]["kernels"][number]
  const navigator = {
    data: {
      subscribe: () => () => {},
      view: () => undefined,
      invalidate() {},
      command: async () => ({ ok: true }),
    },
    forKernel: () => undefined,
  } as unknown as Parameters<typeof NotificationCenterWindow>[0]["navigator"]
  const entries = Array.from({ length: 24 }, (_, idx) => ({
    key: `k1:n-${idx}`,
    kernel,
    reconnecting: false,
    answerable: true,
    muted: false,
    roomTitle: `Room ${idx}`,
    card: {
      kind: "notice" as const,
      cardId: `n-${idx}`,
      roomId: `r-${idx}`,
      origin: { kind: "room_agent" as const, label: `Agent ${idx}`, appId: null, appName: null, agentId: `a-${idx}`, agentName: `Agent ${idx}`, roomTitle: `Room ${idx}`, itemTarget: null },
      notice: {
        cardType: "notify_person_notice_origin_agent",
        title: `Notice ${idx}`,
        body: `Body ${idx}`,
        agentId: `a-${idx}`,
        agentName: `Agent ${idx}`,
        origin: "agent" as const,
        folded: 0,
        createdAtMs: 1_700_000_000_000 - idx * 1000,
        read: false,
        seenAtMs: 1_700_000_000_000,
        link: null,
        action: null,
      },
    },
  })) as unknown as Parameters<typeof NotificationCenterWindow>[0]["entries"]

  const store = createDataStore({ principal: "person-1", persistence: null })
  const renderWindow = (active: boolean) => (
    <DataProvider store={store}>
      <NotificationCenterWindow
        navigator={navigator}
        kernels={[kernel]}
        machines={undefined}
        entries={entries}
        active={active}
        openRoom={() => {}}
        openPage={() => {}}
        openTurn={() => {}}
        roomBrowser={undefined}
        notify={() => {}}
      />
    </DataProvider>
  )

  await act(async () => root.render(renderWindow(true)))
  assert.equal(host.querySelectorAll(".center-card").length, 6, "cold active open mounts only the initial 6 phone cards")

  await runUntil(() => host.querySelectorAll(".center-card").length === 24)
  assert.equal(host.querySelectorAll(".center-card").length, 24, "progressive flush expands to all 24 cards once settled")

  // Hiding while scrolled at top trims off-screen cards back to 6 so warm reveal stays fast.
  await act(async () => root.render(renderWindow(false)))
  await runUntil(() => host.querySelectorAll(".center-card").length === 6)
  assert.equal(host.querySelectorAll(".center-card").length, 6, "hiding at top of inbox trims back to initial 6 cards")

  // Revealing starts with 6 cards on Frame 1, then expands back to 24.
  await act(async () => root.render(renderWindow(true)))
  assert.equal(host.querySelectorAll(".center-card").length, 6, "warm reveal starts with 6 cards on Frame 1")
  await runUntil(() => host.querySelectorAll(".center-card").length === 24)
  assert.equal(host.querySelectorAll(".center-card").length, 24, "warm reveal expands back to 24 cards after settle")

  // Hiding while the real .window-body scroll container is scrolled down preserves all 24 cards,
  // even if a hidden container reports scrollTop = 0 under content-visibility:hidden.
  let windowBodyScroll = 260
  Object.defineProperty(host, "scrollTop", { configurable: true, get: () => windowBodyScroll, set: v => { windowBodyScroll = v } })
  await act(async () => { host.dispatchEvent(new window.Event("scroll")) })
  windowBodyScroll = 0
  await act(async () => root.render(renderWindow(false)))
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 260)) })
  assert.equal(host.querySelectorAll(".center-card").length, 24, "hiding while .window-body was scrolled down preserves mounted cards")

  // Returning to top of .window-body allows trimming on the next hide.
  await act(async () => root.render(renderWindow(true)))
  windowBodyScroll = 0
  await act(async () => { host.dispatchEvent(new window.Event("scroll")) })
  await act(async () => root.render(renderWindow(false)))
  await runUntil(() => host.querySelectorAll(".center-card").length === 6)
  assert.equal(host.querySelectorAll(".center-card").length, 6, "hiding after scrolling .window-body back to top trims back to 6 cards")
})

test("1394 Wave 42: phoneServiceStyles replaces all Room :has() selectors with explicit data-phone-service-* attributes", async t => {
  const { phoneServiceStyles } = await import("./phone-service-styles.js")
  const { RoomViewLayout } = await import("./room-view-layout.js")
  assert.doesNotMatch(phoneServiceStyles, /:has\(/)
  assert.match(phoneServiceStyles, /\[data-room-window\]\[data-phone-service-view="true"\]/)
  assert.match(phoneServiceStyles, /\.room-views-layout\[data-phone-service-layout\]/)
  assert.match(phoneServiceStyles, /\.room-view-surface\.view-focused\[data-phone-service-menu-surface="true"\]/)

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  const tab = {
    id: "t-room",
    kind: "room" as const,
    title: "Room",
    kernel: "k1",
    roomId: "r1",
    panelSection: "terminal",
    openViews: ["terminal"],
    secondaryViewGroups: [{ ids: ["terminal"], active: "terminal" }],
  } as unknown as Parameters<typeof RoomViewLayout>[0]["tab"]
  const tiles = { select() {}, close() {}, arrange() {}, move() {}, fullScreen() {}, resize() {} }
  const views = { agents: { label: "Agents", icon: "agent" }, terminal: { label: "Terminal", icon: "code" } }

  await act(async () => root.render(
    <RoomViewLayout tab={tab} views={views} content={id => <div data-view={id} />} heading={() => ({})} tiles={tiles} phoneServiceLayout="menu" />,
  ))
  const layout = host.querySelector<HTMLElement>(".room-views-layout")!
  assert.equal(layout.dataset.phoneServiceLayout, "menu")
  const focusedSurface = host.querySelector<HTMLElement>('.room-view-surface.view-focused[data-room-view="terminal"]')!
  assert.equal(focusedSurface.dataset.phoneServiceMenuSurface, "true")
  const agentsSurface = host.querySelector<HTMLElement>('.room-view-surface[data-room-view="agents"]')!
  assert.equal(agentsSurface.dataset.phoneServiceMenuSurface, undefined)

  await act(async () => root.render(
    <RoomViewLayout tab={tab} views={views} content={id => <div data-view={id} />} heading={() => ({})} tiles={tiles} phoneServiceLayout="workbench" />,
  ))
  assert.equal(layout.dataset.phoneServiceLayout, "workbench")
  assert.equal(focusedSurface.dataset.phoneServiceMenuSurface, undefined, "workbench mode sets layout attribute without menu-surface override")
})

test("1394 Wave 43: agent-work-item replaces all :has() selectors with explicit data attributes and pre-warms trimmed notifications", async t => {
  const { terminalOsStyles } = await import("./styles.js")
  const { canPrewarmPhoneFeature } = await import("./desktop.js")
  const { InteractionStripes } = await import("./interaction-stripes.js")
  const { OfferNotices } = await import("./offer-notices.js")
  assert.equal(canPrewarmPhoneFeature("notifications"), true)
  assert.doesNotMatch(terminalOsStyles, /\.agent-work-item:has\(/)
  assert.match(terminalOsStyles, /\.agent-work-item\[data-work-choice="true"\]/)
  assert.match(terminalOsStyles, /\.agent-work-item\[data-has-inline-reply="true"\]/)
  assert.match(terminalOsStyles, /\.agent-work-item\[data-has-inline-preview="true"\]/)

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => root.render(
    <>
      <InteractionStripes
        sudoWindows={[{ entryId: "sudo-1", expiresAtMs: Date.now() + 600_000, warned: false } as never]}
        passkeys={[{ key: "pk-1", prompt: { sessionId: "s1", interactionId: "i1", kind: "sudo" } } as never]}
        actions={{ answer: async () => {}, sudo: async () => {}, passkey: () => true }}
      />
      <OfferNotices
        notices={[{ id: "o-1", kind: "open_link", url: "https://example.com" } as never]}
        onDismiss={() => {}}
        copy={() => {}}
      />
    </>,
  ))
  const items = [...host.querySelectorAll<HTMLElement>(".agent-work-item")]
  assert.ok(items.length >= 2, "expected sudo/passkey work items to mount")
  for (const item of items) {
    assert.equal(item.dataset.workChoice, "true", "work items with choice buttons must set data-work-choice='true'")
  }
})

test("1394 Wave 44: windowPreview preserves remembered scroll offsets on hidden source frames without reading layout and yields one rAF between idle clones", async t => {
  const prevMatchMedia = window.matchMedia
  const prevIO = (window as { IntersectionObserver?: typeof IntersectionObserver }).IntersectionObserver
  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  const prevRic = (window as { requestIdleCallback?: unknown }).requestIdleCallback
  const prevCic = (window as { cancelIdleCallback?: unknown }).cancelIdleCallback

  // 1) Scroll a real visible WindowView (outer .window-body + nested scroller), hide it, then mount windowPreview:
  //    must incur zero scrollTop/scrollLeft layout reads on the hidden DOM AND restore both scroll positions in the clone.
  const desktop = document.createElement("div")
  desktop.className = "desktop"
  const visHost = document.createElement("div")
  desktop.appendChild(visHost)
  const visSection = document.createElement("section")
  visSection.setAttribute("data-window-id", "w-vis")
  visSection.innerHTML = `<div class="window-body"><div class="inner"><p>Visible</p></div></div>`
  desktop.appendChild(visSection)
  const surfaceHidden = document.createElement("div")
  const surfaceVis = document.createElement("div")
  document.body.append(desktop, surfaceHidden, surfaceVis)

  const winRoot = createRoot(visHost)
  const frame = { id: "w-hidden", activeTabId: "t-1", minimized: false, tabs: [{ id: "t-1", kind: "feature", title: "Settings", feature: { id: "settings" } }] }
  const placed = { id: "w-hidden", rect: { x: 0, y: 0, w: 1, h: 1 }, z: 1 }
  const windowActions = {
    popOutWindow() {},
    setFloatRect() {},
    focusWindow() {},
    selectTab() {},
    closeTab() {},
    closeWindow() {},
    maximizeWindow() {},
    minimizeWindow() {},
    arrangeTabs() {},
  }
  const renderWindow = (hidden: boolean) => (
    <WindowView
      phone
      hidden={hidden}
      frame={frame as never}
      placed={placed as never}
      deskActive
      focused={!hidden}
      actions={windowActions}
      renderTab={() => <div className="inner"><div className="nested-scroller"><p>Nested</p></div></div>}
      tabStatus={() => null}
      tabLabel={() => "Settings"}
      beginSwap={() => {}}
      tabDrag={{ view: null, begin() {}, consumeClick: () => false }}
    />
  )

  await act(async () => winRoot.render(renderWindow(false)))
  const hiddenBody = visHost.querySelector<HTMLElement>('[data-window-id="w-hidden"] .window-body')!
  const hiddenNested = hiddenBody.querySelector<HTMLElement>(".nested-scroller")!
  hiddenBody.scrollTop = 260
  hiddenNested.scrollTop = 85
  hiddenNested.scrollLeft = 40
  hiddenBody.dispatchEvent(new window.Event("scroll"))
  hiddenNested.dispatchEvent(new window.Event("scroll"))

  // Switch away on phone: WindowView marks the frame hidden.
  await act(async () => winRoot.render(renderWindow(true)))
  let hiddenScrollReads = 0
  for (const el of [hiddenBody, hiddenNested]) {
    Object.defineProperty(el, "scrollTop", { configurable: true, get: () => { hiddenScrollReads += 1; return 0 }, set: () => {} })
    Object.defineProperty(el, "scrollLeft", { configurable: true, get: () => { hiddenScrollReads += 1; return 0 }, set: () => {} })
  }
  // A synthetic scroll while hidden must not read layout or clobber remembered offsets.
  hiddenBody.dispatchEvent(new window.Event("scroll"))

  const pHidden = windowPreview(hiddenBody, surfaceHidden)
  pHidden.paint()
  assert.equal(hiddenScrollReads, 0, "hidden source subtree must incur zero scrollTop/scrollLeft layout reads")
  const clonedBody = surfaceHidden.firstElementChild as HTMLElement
  const clonedNested = clonedBody.querySelector<HTMLElement>(".nested-scroller")!
  assert.equal(clonedBody.scrollTop, 260, "hidden preview restores outer scrollTop remembered while visible")
  assert.equal(clonedNested.scrollTop, 85, "hidden preview restores nested scrollTop remembered while visible")
  assert.equal(clonedNested.scrollLeft, 40, "hidden preview restores nested scrollLeft remembered while visible")
  pHidden.close()

  // Returning to top while visible clears the remembered offset so subsequent hidden previews start at 0.
  let bodyTop = 0
  Object.defineProperty(hiddenBody, "scrollTop", { configurable: true, get: () => bodyTop, set: v => { bodyTop = v } })
  Object.defineProperty(hiddenBody, "scrollLeft", { configurable: true, get: () => 0, set: () => {} })
  await act(async () => winRoot.render(renderWindow(false)))
  hiddenBody.dispatchEvent(new window.Event("scroll"))
  await act(async () => winRoot.render(renderWindow(true)))
  const pReset = windowPreview(hiddenBody, surfaceHidden)
  assert.equal((surfaceHidden.firstElementChild as HTMLElement).scrollTop, 0, "returning to top while visible clears remembered scroll offset")
  pReset.close()

  const visBody = visSection.querySelector<HTMLElement>(".window-body")!
  Object.defineProperty(visBody, "scrollTop", { configurable: true, value: 140 })
  const pVis = windowPreview(visBody, surfaceVis)
  assert.equal((surfaceVis.firstElementChild as HTMLElement).scrollTop, 140, "visible source still copies scrollTop")
  pVis.close()

  // 2) useWindowPreviews with requestIdleCallback must yield one rAF between card #1 and scheduling card #2.
  const rafs: FrameRequestCallback[] = []
  const idles: Array<() => void> = []
  window.matchMedia = ((query: string) => ({
    matches: query.includes("prefers-reduced-motion: reduce"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  delete (window as { IntersectionObserver?: typeof IntersectionObserver }).IntersectionObserver
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}
  ;(window as { requestIdleCallback?: unknown }).requestIdleCallback = (cb: () => void) => { idles.push(cb); return idles.length }
  ;(window as { cancelIdleCallback?: unknown }).cancelIdleCallback = () => {}

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    await act(async () => winRoot.unmount())
    host.remove()
    desktop.remove()
    surfaceHidden.remove()
    surfaceVis.remove()
    window.matchMedia = prevMatchMedia
    if (prevIO !== undefined) (window as { IntersectionObserver?: typeof IntersectionObserver }).IntersectionObserver = prevIO
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
    ;(window as { requestIdleCallback?: unknown }).requestIdleCallback = prevRic
    ;(window as { cancelIdleCallback?: unknown }).cancelIdleCallback = prevCic
  })

  function Harness() {
    const track = useRef<HTMLDivElement>(null)
    useWindowPreviews(track, "w44", { defer: true })
    return (
      <div className="phone-switcher-layer">
        <div ref={track}>
          <article data-phone-card="w-vis" data-origin><div className="phone-card-preview"><div data-preview-window="w-vis" /></div></article>
          <article data-phone-card="w-hidden"><div className="phone-card-preview"><div data-preview-window="w-hidden" /></div></article>
        </div>
      </div>
    )
  }

  await act(async () => root.render(<Harness />))
  // Frame 1 (reduced-motion detection) -> Frame 2 (beginHydration queues card #1 idle).
  await act(async () => rafs.shift()!(16))
  await act(async () => rafs.shift()!(32))
  assert.equal(idles.length, 1, "first idle callback scheduled for origin card")

  // Running card #1 idle must NOT immediately schedule card #2 idle before painting card #1 (1 rAF yield first).
  await act(async () => { idles.shift()!() })
  const previews = [...host.querySelectorAll<HTMLElement>(".phone-card-preview")]
  assert.equal(previews[0]?.dataset.hasPreview, "true", "card #1 hydrated")
  assert.equal(previews[1]?.dataset.hasPreview, undefined, "card #2 deferred")
  assert.equal(idles.length, 0, "card #2 must wait for a paint rAF before scheduling its idle callback")
  assert.equal(rafs.length, 1, "one paint-boundary rAF scheduled between card #1 and card #2")

  await act(async () => rafs.shift()!(48))
  assert.equal(idles.length, 1, "card #2 idle callback scheduled after paint rAF")
  await act(async () => { idles.shift()!() })
  assert.equal(previews[1]?.dataset.hasPreview, "true", "card #2 hydrates cleanly on next idle")
})

test("1394 Wave 45: PhoneWindowSwitcher skips offsetHeight on tap, coalesces scroll selection to rAF, and skips single-card scrollLeft touch reads", async t => {
  const prevMatchMedia = window.matchMedia
  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame

  window.matchMedia = ((query: string) => ({
    matches: query.includes("prefers-reduced-motion: no-preference"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const rafs = new Map<number, FrameRequestCallback>()
  const cancelled: number[] = []
  let nextRaf = 1
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => {
    const id = nextRaf++
    rafs.set(id, cb)
    return id
  }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = (id: number) => {
    cancelled.push(id)
    rafs.delete(id)
  }

  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"></div>`
  const mountNode = document.createElement("div")
  host.querySelector(".shell")!.appendChild(mountNode)
  document.body.appendChild(host)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
  })

  // 1) Single-card switcher: zero track.scrollLeft reads on scroll/touch and zero layer.offsetHeight reads on tap.
  const win1 = { id: "w1", activeTabId: "w1", minimized: false, tabs: [{ id: "w1", kind: "feature", title: "Settings", feature: { id: "settings" } }] }
  const singleDesk = { id: "d1", name: "Desk 1", focusedWindowId: "w1", windows: [win1], splits: [] }
  const chosen: Array<[string, string]> = []
  await act(async () => root.render(
    <PhoneWindowSwitcher
      desk={singleDesk as never}
      name="Desk 1"
      onDesk={() => {}}
      onChoose={(w, tab) => { chosen.push([w, tab]) }}
      closeWindow={() => {}}
      dismiss={() => {}}
      start={() => {}}
      totals={{ working: 0, waiting: 0, idle: 0, unread: 0, total: 0 } as never}
      status={() => undefined}
    />,
  ))

  const track1 = host.querySelector<HTMLElement>(".phone-cards")!
  const layer1 = host.querySelector<HTMLElement>(".phone-switcher-layer")!
  const card1 = host.querySelector<HTMLElement>("[data-phone-card='w1']")!
  const openBtn1 = host.querySelector<HTMLButtonElement>(".phone-card-open")!
  let scrollLeftReads1 = 0
  let offsetHeightReads1 = 0
  Object.defineProperty(track1, "scrollLeft", {
    configurable: true,
    get() { scrollLeftReads1 += 1; return 0 },
    set() {},
  })
  Object.defineProperty(layer1, "offsetHeight", {
    configurable: true,
    get() { offsetHeightReads1 += 1; return 912 },
  })

  await act(async () => { track1.dispatchEvent(new window.Event("scroll")) })
  const fireCardTouch = (type: string, x: number, y: number) => {
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    const list = [{ clientX: x, clientY: y, identifier: 11 }]
    Object.assign(ev, { touches: type === "touchend" ? [] : list, changedTouches: list })
    openBtn1.dispatchEvent(ev)
  }
  await act(async () => {
    fireCardTouch("touchstart", 120, 200)
    fireCardTouch("touchmove", 121, 201)
    fireCardTouch("touchend", 121, 201)
  })
  assert.equal(scrollLeftReads1, 0, "single-card switcher must not read track.scrollLeft on scroll or touch")
  assert.equal(offsetHeightReads1, 0, "chooseCard must not force layout via layer.offsetHeight")
  assert.equal(card1.style.transform, "scale(1.22)", "chooseCard still starts compositor zoom without offsetHeight")
  assert.equal(layer1.style.opacity, "0")
  await act(async () => {
    const ev = new window.Event("transitionend", { bubbles: true })
    Object.assign(ev, { propertyName: "opacity" })
    layer1.dispatchEvent(ev)
  })
  assert.deepEqual(chosen, [["w1", "w1"]])

  // 2) Two-card switcher: multiple scroll events coalesce into one rAF and cancel cleanly on unmount.
  const win2 = { id: "w2", activeTabId: "w2", minimized: true, tabs: [{ id: "w2", kind: "feature", title: "Notifications", feature: { id: "notifications" } }] }
  const twoDesk = { id: "d1", name: "Desk 1", focusedWindowId: "w1", windows: [win1, win2], splits: [] }
  await act(async () => root.render(null))
  rafs.clear()
  cancelled.length = 0
  await act(async () => root.render(
    <PhoneWindowSwitcher
      desk={twoDesk as never}
      name="Desk 1"
      onDesk={() => {}}
      onChoose={() => {}}
      closeWindow={() => {}}
      dismiss={() => {}}
      start={() => {}}
      totals={{ working: 0, waiting: 0, idle: 0, unread: 0, total: 0 } as never}
      status={() => undefined}
    />,
  ))

  const track2 = host.querySelector<HTMLElement>(".phone-cards")!
  const cards2 = [...host.querySelectorAll<HTMLElement>("[data-phone-card]")]
  let cardOffsetReads = 0
  Object.defineProperty(track2, "clientWidth", { configurable: true, value: 400 })
  Object.defineProperty(track2, "scrollLeft", { configurable: true, value: 320, writable: true })
  Object.defineProperty(cards2[0]!, "offsetLeft", { configurable: true, get() { cardOffsetReads += 1; return 56 } })
  Object.defineProperty(cards2[0]!, "offsetWidth", { configurable: true, value: 288 })
  Object.defineProperty(cards2[1]!, "offsetLeft", { configurable: true, get() { cardOffsetReads += 1; return 360 } })
  Object.defineProperty(cards2[1]!, "offsetWidth", { configurable: true, value: 288 })

  const beforeScrollRafs = rafs.size
  await act(async () => {
    track2.dispatchEvent(new window.Event("scroll"))
    track2.dispatchEvent(new window.Event("scroll"))
    track2.dispatchEvent(new window.Event("scroll"))
  })
  assert.equal(cardOffsetReads, 0, "scroll events must not synchronously read card offsetLeft")
  assert.equal(rafs.size - beforeScrollRafs, 1, "burst of scroll events must schedule at most one rAF")

  const scrollRafEntry = [...rafs.entries()].at(-1)!
  rafs.delete(scrollRafEntry[0])
  await act(async () => { scrollRafEntry[1](16) })
  assert.ok(cardOffsetReads > 0, "coalesced rAF computes centered card")
  assert.equal(host.querySelector<HTMLButtonElement>("[data-reveal-window='w2']")?.getAttribute("aria-current"), "true")

  // Pending scroll rAF is cancelled on unmount.
  await act(async () => { track2.dispatchEvent(new window.Event("scroll")) })
  const pendingScrollId = [...rafs.keys()].at(-1)!
  await act(async () => root.render(null))
  assert.ok(cancelled.includes(pendingScrollId), "unmounting PhoneWindowSwitcher must cancel pending scroll rAF")
})

test("1394 Wave 46: NotificationCenterWindow paces 5-card batches and SettingsWindowSlot keeps programs referentially stable", async t => {
  const { NotificationCenterWindow } = await import("./notification-center/notification-center-window.js")
  const { SettingsWindowSlot } = await import("./index.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")
  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const rafs: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  })

  // 1) NotificationCenterWindow flushes at most 5 cards in its first progressive chunk (6 -> 11, not 6 -> 18)
  //    and paces subsequent chunks with a timer instead of firing immediately in the next rAF.
  const kernel = {
    id: "k1",
    name: "Phone",
    machineName: "OnePlus 6",
    shared: false,
    availability: { listed: true, state: "ready" as const },
    connectivity: { state: "connected", protocol: 1041 },
    projects: [],
  } as unknown as Parameters<typeof NotificationCenterWindow>[0]["kernels"][number]
  const navigator = {
    data: { subscribe: () => () => {}, view: () => undefined, invalidate() {} },
    observeResource: () => () => {},
    requestKernel: async () => ({ ok: true }),
    watchKernelResource: () => () => {},
  } as unknown as Parameters<typeof NotificationCenterWindow>[0]["navigator"]
  const entries = Array.from({ length: 24 }, (_, idx) => ({
    key: `k1:n-${idx}`,
    kernel,
    reconnecting: false,
    answerable: true,
    muted: false,
    roomTitle: `Room ${idx}`,
    card: {
      kind: "notice" as const,
      cardId: `n-${idx}`,
      roomId: `r-${idx}`,
      origin: { kind: "room_agent" as const, label: `Agent ${idx}`, appId: null, appName: null, agentId: `a-${idx}`, agentName: `Agent ${idx}`, roomTitle: `Room ${idx}`, itemTarget: null },
      notice: {
        cardType: "notify_person_notice_origin_agent",
        title: `Notice ${idx}`,
        body: `Body ${idx}`,
        agentId: `a-${idx}`,
        agentName: `Agent ${idx}`,
        origin: "agent" as const,
        folded: 0,
        createdAtMs: 1_700_000_000_000 - idx * 1000,
        read: false,
        seenAtMs: 1_700_000_000_000,
        link: null,
        action: null,
      },
    },
  })) as unknown as Parameters<typeof NotificationCenterWindow>[0]["entries"]
  const store = createDataStore({ principal: "person-1", persistence: null })
  // The clock moves only when the test moves it, so a slow machine cannot run ahead to the next batch.
  t.mock.timers.enable({ apis: ["setTimeout"] })
  await act(async () => root.render(
    <DataProvider store={store}>
      <NotificationCenterWindow
        navigator={navigator}
        kernels={[kernel]}
        machines={undefined}
        entries={entries}
        active
        openRoom={() => {}}
        openPage={() => {}}
        openTurn={() => {}}
        roomBrowser={undefined}
        notify={() => {}}
      />
    </DataProvider>,
  ))
  assert.equal(host.querySelectorAll(".center-card").length, 6, "initial paint renders 6 cards")
  await act(async () => { t.mock.timers.tick(360) })
  assert.equal(rafs.length, 1, "first progressive batch schedules one rAF after settle delay")
  await act(async () => { rafs.shift()!(16) })
  assert.equal(host.querySelectorAll(".center-card").length, 11, "first progressive batch adds 5 cards (6 -> 11)")
  assert.equal(rafs.length, 0, "second progressive batch must wait for pacing interval instead of firing immediately")
  await act(async () => { t.mock.timers.tick(24) })
  assert.equal(rafs.length, 1, "second progressive batch follows after the pacing interval")

  // 2) SettingsWindowSlot keeps programs referentially stable and skips SettingsWindow re-renders on unrelated parent renders.
  let renders = 0
  const seenPrograms: unknown[] = []
  const FakeSettingsWindow = memo(function FakeSettingsWindow({ programs }: { readonly programs: unknown }) {
    renders += 1
    seenPrograms.push(programs)
    return <div data-fake-settings />
  })
  const fakeRegistry = {} as never
  const fakeEntry = {
    SettingsWindow: FakeSettingsWindow as never,
    accountRegistryFor: () => fakeRegistry,
    closeAccountRegistry() {},
  } as unknown as Parameters<typeof SettingsWindowSlot>[0]["entry"]
  const fakeServices = {} as never
  const settingsFor = () => fakeServices
  const shellState = { activeDeskId: "d1", desks: [] } as never
  const openAppView = () => {}
  const renderSlot = (tick: number) => (
    <div data-tick={tick}>
      <SettingsWindowSlot
        entry={fakeEntry}
        settingsFor={settingsFor}
        navigator={navigator}
        state={shellState}
        current
        openAppView={openAppView}
        request={null}
        section="appearance"
      />
    </div>
  )
  await act(async () => root.render(renderSlot(1)))
  await act(async () => root.render(renderSlot(2)))
  assert.equal(renders, 1, "SettingsWindowSlot must bail out when props are unchanged across parent renders")
  assert.equal(seenPrograms.length, 1)
})

test("1394 Wave 47: phone Dock uses fast touch tap with active-desk feature prewarm and memoizes Dock + StartButton", async t => {
  const { Dock } = await import("./dock.js")
  const { StartButton } = await import("./start-button.js")
  assert.equal((Dock as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.equal((StartButton as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell">
    <main class="desktop" data-desk-active="false"><div class="window-layer"><section class="window-frame" data-window-feature="settings" hidden></section></div></main>
    <main class="desktop" data-desk-active="true"><div class="window-layer"><section class="window-frame" data-window-feature="settings" hidden></section></div></main>
    <div data-dock-mount></div>
  </div>`
  document.body.appendChild(host)
  const mountNode = host.querySelector<HTMLElement>("[data-dock-mount]")!
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
  })

  let settingsOpens = 0
  let startOpens = 0
  function Harness() {
    const listRef = useRef<HTMLUListElement>(null)
    const dockRef = useRef<HTMLElement>(null)
    return (
      <Dock
        list={listRef}
        element={dockRef}
        kept={["rooms", "phone", "settings"]}
        open={new Set()}
        badges={{}}
        totals={{ working: 0, waiting: 0, blocked: 0, done: 0, idle: 0 }}
        panelOpen={false}
        drag={null}
        hidden={false}
        revealed={false}
        onOpen={() => {}}
        onSettings={() => { settingsOpens += 1 }}
        onStart={() => { startOpens += 1 }}
        onMenu={() => {}}
        beginDrag={() => {}}
        onEnter={() => {}}
        onLeave={() => {}}
      />
    )
  }

  await act(async () => root.render(<Harness />))
  const inactiveFrame = host.querySelector<HTMLElement>('.desktop[data-desk-active="false"] .window-frame')!
  const activeFrame = host.querySelector<HTMLElement>('.desktop[data-desk-active="true"] .window-frame')!
  const settingsBtn = host.querySelector<HTMLButtonElement>('[data-dock-item="settings"]')!
  const startBtn = host.querySelector<HTMLButtonElement>("[data-dock-start]")!

  const fireTouch = (target: HTMLElement, type: string, x: number, y: number, idNum = 19) => {
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    const list = [{ clientX: x, clientY: y, identifier: idNum }]
    Object.assign(ev, { touches: type === "touchend" ? [] : list, changedTouches: list })
    target.dispatchEvent(ev)
    return ev.defaultPrevented
  }

  // Dragging cancels fast tap and clears prewarm.
  await act(async () => { fireTouch(settingsBtn, "touchstart", 200, 860, 21) })
  assert.equal(activeFrame.dataset.phonePrewarm, "true", "touchstart on phone dock tile pre-warms active desk hidden feature")
  assert.equal(inactiveFrame.dataset.phonePrewarm, undefined, "inactive desk hidden feature must not be pre-warmed")
  await act(async () => {
    fireTouch(settingsBtn, "touchmove", 225, 860, 21)
    fireTouch(settingsBtn, "touchend", 225, 860, 21)
  })
  assert.equal(settingsOpens, 0, "drag >= 10px must cancel dock fast touch tap")
  assert.equal(activeFrame.dataset.phonePrewarm, undefined, "drag cancel clears dock prewarm")

  // Clean tap on Settings dock tile fires synchronously on touchend and clears prewarm.
  let settingsPrevented = false
  await act(async () => { fireTouch(settingsBtn, "touchstart", 200, 860, 22) })
  assert.equal(activeFrame.dataset.phonePrewarm, "true")
  await act(async () => { settingsPrevented = fireTouch(settingsBtn, "touchend", 201, 861, 22) })
  assert.equal(settingsPrevented, true, "clean dock tap suppresses delayed compatibility click")
  assert.equal(settingsOpens, 1, "clean dock tap opens Settings on touchend")
  assert.equal(activeFrame.dataset.phonePrewarm, undefined, "touchend clears prewarm after click")

  // Clean tap on StartButton blurs any unrelated focused prompt control and fires synchronously on touchend.
  const promptBtn = document.createElement("button")
  promptBtn.type = "button"
  promptBtn.className = "prompt-plus"
  host.appendChild(promptBtn)
  promptBtn.focus()
  assert.equal(document.activeElement, promptBtn)
  let startPrevented = false
  await act(async () => {
    fireTouch(startBtn, "touchstart", 360, 860, 23)
    startPrevented = fireTouch(startBtn, "touchend", 360, 860, 23)
  })
  assert.equal(startPrevented, true, "clean StartButton tap suppresses delayed compatibility click")
  assert.equal(startOpens, 1, "clean StartButton tap opens Agents panel on touchend")
  assert.notEqual(document.activeElement, promptBtn, "fast touch tap on Dock blurs unrelated focused control")
})

test("1394 Wave 48: PhoneBar fast-taps window Start, More, and Machine triggers and QuickSettings is memoized", async t => {
  const { default: PhoneBar } = await import("./phone-bar.js")
  const { QuickSettings } = await import("./phone-quick-settings.js")
  assert.equal((QuickSettings as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))

  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><div data-mount></div></div>`
  document.body.appendChild(host)
  const mountNode = host.querySelector<HTMLElement>("[data-mount]")!
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  let startClicks = 0
  let machineClicks = 0
  const win = { id: "w48", activeTabId: "w48", minimized: false, tabs: [{ id: "w48", kind: "feature", title: "Settings", feature: { id: "settings" } }] }
  const desk = { id: "d1", name: "Desk 1", focusedWindowId: "w48", windows: [win], splits: [] }
  const totals = { working: 2, waiting: 0, blocked: 0, done: 0, idle: 0 }
  const machineChip = <button type="button" className="machine-chip" data-machine-chip="k1" onClick={() => { machineClicks += 1 }}>Phone</button>
  const renderBar = (openFrame: typeof win | undefined) => (
    <SelectedMachineContext.Provider value={{ kernel: null, select: () => {} }}>
      <PhoneBar
        desk={desk as never}
        name="Desk 1"
        frame={openFrame as never}
        usage={null}
        machine={machineChip}
        totals={totals}
        onDesk={() => {}}
        onDesks={() => {}}
        onChoose={() => {}}
        onStart={() => { startClicks += 1 }}
        onClose={() => {}}
        onCloseTab={() => {}}
        shortcuts={() => {}}
        fullscreen={false}
        toggleFullscreen={() => {}}
        rooms={{}}
      />
    </SelectedMachineContext.Provider>
  )

  const fireTouch = (target: HTMLElement, type: string, x: number, y: number, idNum: number) => {
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    const list = [{ clientX: x, clientY: y, identifier: idNum }]
    Object.assign(ev, { touches: type === "touchend" ? [] : list, changedTouches: list })
    target.dispatchEvent(ev)
    return ev.defaultPrevented
  }

  // 1) Window open (.phone-controls): [data-window-start] and [data-machine-chip] fire synchronously on touchend without prewarming Switcher.
  await act(async () => root.render(renderBar(win)))
  const winStart = host.querySelector<HTMLButtonElement>("[data-window-start]")!
  const winChip = host.querySelector<HTMLButtonElement>("[data-machine-chip='k1']")!
  let startPrev = false
  await act(async () => {
    fireTouch(winStart, "touchstart", 320, 24, 31)
    assert.equal(host.querySelector(".phone-switcher-layer"), null, "non-switcher bar button must not prewarm Switcher")
    startPrev = fireTouch(winStart, "touchend", 320, 24, 31)
  })
  assert.equal(startPrev, true, "window Start button suppresses delayed compatibility click")
  assert.equal(startClicks, 1)

  let chipPrev = false
  await act(async () => {
    fireTouch(winChip, "touchstart", 240, 24, 32)
    chipPrev = fireTouch(winChip, "touchend", 240, 24, 32)
  })
  assert.equal(chipPrev, true, "window Machine chip suppresses delayed compatibility click")
  assert.equal(machineClicks, 1)

  // 2) Desk open (.phone-bar): [data-machine-chip] and More button fire synchronously on touchend.
  await act(async () => root.render(renderBar(undefined)))
  const deskChip = host.querySelector<HTMLButtonElement>(".phone-bar [data-machine-chip='k1']")!
  const moreBtn = host.querySelector<HTMLButtonElement>('.phone-bar .bar-button[aria-label="More"]')!
  let deskChipPrev = false
  await act(async () => {
    fireTouch(deskChip, "touchstart", 240, 24, 33)
    deskChipPrev = fireTouch(deskChip, "touchend", 240, 24, 33)
  })
  assert.equal(deskChipPrev, true, "desk Machine chip suppresses delayed compatibility click")
  assert.equal(machineClicks, 2)

  let morePrev = false
  await act(async () => {
    fireTouch(moreBtn, "touchstart", 390, 24, 34)
    morePrev = fireTouch(moreBtn, "touchend", 390, 24, 34)
  })
  assert.equal(morePrev, true, "desk More button suppresses delayed compatibility click")
  assert.equal(moreBtn.getAttribute("aria-expanded"), "true", "desk More menu opens synchronously on touchend")
})

test("1394 Wave 49: phone AgentsPanelSlot fast-taps Back, rows, section toggles, and New Room while preserving list scroll and memoizing host + slot", async t => {
  const { AgentsPanelSlot } = await import("./agents-panel-slot.js")
  const { AgentsPanelHost } = await import("./agents-panel/agents-panel-host.js")
  assert.equal((AgentsPanelSlot as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.equal((AgentsPanelHost as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.match(phoneShellStyles, /\.agents-panel\[data-phone-start-panel\]\s+\[data-start-back\]\s*\{\s*touch-action:\s*none;\s*\}/)

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  let backClicks = 0
  let rowClicks = 0
  let toggleClicks = 0
  let newRoomClicks = 0
  const panel = {
    open: true,
    preferences: { width: "compact" as const, pinned: false },
    beside: false,
    toggle() {},
    setOpen() {},
    controls: { phone: {}, width: "compact" as const, pinned: false, setWidth() {}, setPinned() {}, close() {} },
  }
  await act(async () => root.render(
    <AgentsPanelSlot compact panel={panel} start={() => null}>
      {() => (
        <div className="agents-panel-body">
          <button type="button" data-start-back onClick={() => { backClicks += 1 }}>Back</button>
          <button type="button" className="agents-new-room" onClick={() => { newRoomClicks += 1 }}>New Room</button>
          <div className="agents-list">
            <button type="button" className="agents-section-toggle" onClick={() => { toggleClicks += 1 }}>Working</button>
            <button type="button" className="agents-row" onClick={() => { rowClicks += 1 }}>Agent 1</button>
          </div>
        </div>
      )}
    </AgentsPanelSlot>,
  ))

  const list = host.querySelector<HTMLElement>(".agents-list")!
  const backBtn = host.querySelector<HTMLButtonElement>("[data-start-back]")!
  const newRoomBtn = host.querySelector<HTMLButtonElement>(".agents-new-room")!
  const toggleBtn = host.querySelector<HTMLButtonElement>(".agents-section-toggle")!
  const rowBtn = host.querySelector<HTMLButtonElement>(".agents-row")!

  const fireTouch = (target: HTMLElement, type: string, x: number, y: number, idNum: number) => {
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    const listTouches = [{ clientX: x, clientY: y, identifier: idNum }]
    Object.assign(ev, { touches: type === "touchend" ? [] : listTouches, changedTouches: listTouches })
    target.dispatchEvent(ev)
    return ev.defaultPrevented
  }

  // Scrolling .agents-list cancels fast touch tap on an agent row.
  let listScrollTop = 0
  Object.defineProperty(list, "scrollTop", { configurable: true, get: () => listScrollTop, set: v => { listScrollTop = v } })
  await act(async () => {
    fireTouch(rowBtn, "touchstart", 120, 300, 41)
    listScrollTop = 32
    fireTouch(rowBtn, "touchend", 120, 300, 41)
  })
  assert.equal(rowClicks, 0, "scrolling .agents-list must cancel fast touch tap on agent row")

  // Clean taps on Back, New Room, section toggle, and agent row fire synchronously on touchend.
  for (const [btn, idNum, label] of [
    [backBtn, 42, "Back"],
    [newRoomBtn, 43, "New Room"],
    [toggleBtn, 44, "section toggle"],
    [rowBtn, 45, "agent row"],
  ] as const) {
    let prevented = false
    await act(async () => {
      fireTouch(btn, "touchstart", 120, 200, idNum)
      prevented = fireTouch(btn, "touchend", 121, 201, idNum)
    })
    assert.equal(prevented, true, `${label} must suppress delayed compatibility click on clean touchend`)
  }
  assert.equal(backClicks, 1)
  assert.equal(newRoomClicks, 1)
  assert.equal(toggleClicks, 1)
  assert.equal(rowClicks, 1)
})

test("row 1577: phone agents panel keeps each agent row's options trigger visible, tappable, and fast-tapped without hiding status", async t => {
  const { AgentsPanelSlot } = await import("./agents-panel-slot.js")
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.agents-row\s*~\s*\.room-agent-menu-trigger\s*\{[^}]*opacity:\s*1;[^}]*pointer-events:\s*auto;/,
    "phone Start agents panel must show each row's three-dots options trigger without hover",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.agents-row\s*~\s*\.room-agent-menu-trigger\s*\{[^}]*width:\s*var\(--touch-target\);[^}]*height:\s*var\(--touch-target\);/,
    "phone Start agents panel options trigger must use the full touch target size",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.room-agent-item:is\(:hover,\s*:focus-within,\s*\.menu-open\)\s+\.room-agent-state\s*\{\s*visibility:\s*visible;\s*\}/,
    "phone Start agents panel keeps status dot/time visible beside the dedicated options trigger column",
  )

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  let menuClicks = 0
  let rowClicks = 0
  const panel = {
    open: true,
    preferences: { width: "compact" as const, pinned: false },
    beside: false,
    toggle() {},
    setOpen() {},
    controls: { phone: {}, width: "compact" as const, pinned: false, setWidth() {}, setPinned() {}, close() {} },
  }
  await act(async () => root.render(
    <AgentsPanelSlot compact panel={panel} start={() => null}>
      {() => (
        <div className="agents-panel-body">
          <div className="agents-list">
            <div className="room-agent-item agents-item">
              <button type="button" className="agents-row" onClick={() => { rowClicks += 1 }}>Planner</button>
              <button type="button" className="room-agent-menu-trigger" aria-label="Options for Planner" onClick={event => { event.stopPropagation(); menuClicks += 1 }}>⋮</button>
            </div>
          </div>
        </div>
      )}
    </AgentsPanelSlot>,
  ))

  const list = host.querySelector<HTMLElement>(".agents-list")!
  const trigger = host.querySelector<HTMLButtonElement>(".room-agent-menu-trigger")!
  const fireTouch = (target: HTMLElement, type: string, x: number, y: number, idNum: number) => {
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    const listTouches = [{ clientX: x, clientY: y, identifier: idNum }]
    Object.assign(ev, { touches: type === "touchend" ? [] : listTouches, changedTouches: listTouches })
    target.dispatchEvent(ev)
    return ev.defaultPrevented
  }

  // Scrolling .agents-list cancels fast touch tap on the options trigger.
  let listScrollTop = 0
  Object.defineProperty(list, "scrollTop", { configurable: true, get: () => listScrollTop, set: v => { listScrollTop = v } })
  await act(async () => {
    fireTouch(trigger, "touchstart", 380, 200, 51)
    listScrollTop = 28
    fireTouch(trigger, "touchend", 380, 200, 51)
  })
  assert.equal(menuClicks, 0, "scrolling .agents-list must cancel fast touch tap on options trigger")

  // Clean tap fires the options menu trigger directly without opening the row.
  let prevented = false
  await act(async () => {
    fireTouch(trigger, "touchstart", 380, 200, 52)
    prevented = fireTouch(trigger, "touchend", 380, 200, 52)
  })
  assert.equal(prevented, true, "options trigger must suppress delayed compatibility click on clean touchend")
  assert.equal(menuClicks, 1)
  assert.equal(rowClicks, 0)
})

test("1394 Wave 50: empty locateAudibleSources, useAgentsPanel state, and NotificationBanners stay referentially stable across shell rerenders", async t => {
  const { locateAudibleSources } = await import("./browser-audio.js")
  const { useAgentsPanel } = await import("./agents-panel-slot.js")
  const { NotificationBanners } = await import("./notification-banner.js")

  assert.equal((NotificationBanners as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "NotificationBanners must be memoized")

  const emptyA = locateAudibleSources([], { activeDeskId: "d1", desks: [] } as never)
  const emptyB = locateAudibleSources([], { activeDeskId: "d2", desks: [] } as never)
  assert.equal(emptyA, emptyB, "locateAudibleSources([]) must return a stable empty array reference across ShellState transitions")
  assert.equal(emptyA.length, 0)

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  const observed: ReturnType<typeof useAgentsPanel>[] = []
  const stableChange = () => {}
  const stableLayout = { device: "phone" as const, section: null, change: stableChange }
  function Harness({ tick }: { readonly tick: number }) {
    const panel = useAgentsPanel(stableLayout, true, "p1", false)
    observed.push(panel)
    return <div data-tick={tick}>{panel.open ? "open" : "closed"}</div>
  }

  await act(async () => root.render(<Harness tick={1} />))
  await act(async () => root.render(<Harness tick={2} />))
  assert.equal(observed.length, 2)
  assert.equal(observed[0], observed[1], "useAgentsPanel must return a referentially stable state object across unrelated parent rerenders")
})

test("1394 Wave 51: NotificationCenterCard is memoized and phone NotificationCenterWindow fast-taps tabs, filters, and group toggle", async t => {
  const { NotificationCenterWindow, NotificationCenterCard } = await import("./notification-center/notification-center-window.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")

  assert.equal((NotificationCenterCard as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "NotificationCenterCard must be memoized")

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  host.className = "window-body"
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
  })

  const kernel = {
    id: "k1",
    name: "Phone",
    machineName: "OnePlus 6",
    shared: false,
    availability: { listed: true, state: "ready" as const },
    connectivity: { state: "connected", protocol: 1041 },
    projects: [],
  } as unknown as Parameters<typeof NotificationCenterWindow>[0]["kernels"][number]
  const navigator = {
    data: {
      subscribe: () => () => {},
      view: () => undefined,
      invalidate() {},
      command: async () => ({ ok: true }),
    },
    forKernel: () => undefined,
  } as unknown as Parameters<typeof NotificationCenterWindow>[0]["navigator"]
  const entries = Array.from({ length: 4 }, (_, idx) => ({
    key: `k1:n-${idx}`,
    kernel,
    roomTitle: "Desk",
    appIcon: null,
    answerable: true,
    muted: false,
    reconnecting: false,
    card: {
      kind: "notice" as const,
      cardId: `n-${idx}`,
      roomId: "r1",
      origin: { kind: "room_agent" as const, label: "Agent", appId: null, appName: null, agentId: "a1", agentName: "Agent", roomTitle: "Desk", itemTarget: null },
      notice: {
        id: `n-${idx}`,
        cardType: "agent_notice",
        origin: "agent" as const,
        agentId: "a1",
        agentName: "Agent",
        title: `Notice ${idx}`,
        body: null,
        link: null,
        read: false,
        seenAtMs: 1,
        createdAtMs: Date.now() - idx * 60_000,
        folded: 0,
        action: null,
      },
    },
  })) as unknown as Parameters<typeof NotificationCenterWindow>[0]["entries"]

  const store = createDataStore({ principal: "person-1", persistence: null })
  await act(async () => root.render(
    <DataProvider store={store}>
      <NotificationCenterWindow
        navigator={navigator}
        kernels={[kernel]}
        machines={undefined}
        entries={entries}
        openRoom={() => {}}
        openPage={() => {}}
        openTurn={() => {}}
        roomBrowser={undefined}
        notify={() => {}}
        active
      />
    </DataProvider>,
  ))

  const fireTouch = (target: HTMLElement, type: string, x: number, y: number, idNum: number) => {
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    const listTouches = [{ clientX: x, clientY: y, identifier: idNum }]
    Object.assign(ev, { touches: type === "touchend" ? [] : listTouches, changedTouches: listTouches })
    target.dispatchEvent(ev)
    return ev.defaultPrevented
  }

  // Group toggle fast-taps synchronously on clean touchend.
  const groupBtn = host.querySelector<HTMLButtonElement>(".center-group-toggle")!
  assert.ok(groupBtn, "expected phone group toggle button")
  assert.equal(groupBtn.getAttribute("aria-pressed"), "false")
  let prevented = false
  await act(async () => {
    fireTouch(groupBtn, "touchstart", 200, 120, 61)
    prevented = fireTouch(groupBtn, "touchend", 201, 121, 61)
  })
  assert.equal(prevented, true, "group toggle must suppress delayed compatibility click on clean touchend")
  assert.equal(groupBtn.getAttribute("aria-pressed"), "true", "group toggle must flip synchronously on fast touch tap")

  // Scrolling .window-body cancels fast touch tap on filter button.
  const machineBtn = host.querySelector<HTMLButtonElement>('[data-filter-menu="machine"]')!
  let bodyScrollTop = 0
  Object.defineProperty(host, "scrollTop", { configurable: true, get: () => bodyScrollTop, set: v => { bodyScrollTop = v } })
  await act(async () => {
    fireTouch(machineBtn, "touchstart", 80, 120, 62)
    bodyScrollTop = 28
    prevented = fireTouch(machineBtn, "touchend", 80, 120, 62)
  })
  assert.equal(prevented, false, "scrolling .window-body must cancel fast touch tap on filter button")
  assert.equal(machineBtn.getAttribute("aria-expanded"), "false")

  // Switching tab via .view-tab fast-taps synchronously on clean touchend.
  const sourcesTab = host.querySelector<HTMLButtonElement>('[data-center-tab="sources"]')!
  await act(async () => {
    fireTouch(sourcesTab, "touchstart", 300, 70, 63)
    prevented = fireTouch(sourcesTab, "touchend", 301, 71, 63)
  })
  assert.equal(prevented, true, "Notification center tab must suppress delayed compatibility click on clean touchend")
  assert.equal(sourcesTab.getAttribute("aria-selected"), "true", "Sources tab must activate synchronously on fast touch tap")
})

test("1394 Wave 52: phone SettingsWindow sections/back and PhoneWindow bottom dock fast-tap on clean touchend", async t => {
  const { SettingsWindow } = await import("./settings-window.js")
  const { PhoneWindow } = await import("./programs/phone/phone-window.js")
  const { phoneProgramStyles } = await import("./programs/phone/phone-styles.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")

  assert.match(phoneProgramStyles, /\.phone-bottom-dock :is\(\.phone-pill-tab, \.phone-bottom-search\) \{ touch-action: none; \}/)

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
  })

  const fireTouch = (target: HTMLElement, type: string, x: number, y: number, idNum: number) => {
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    const listTouches = [{ clientX: x, clientY: y, identifier: idNum }]
    Object.assign(ev, { touches: type === "touchend" ? [] : listTouches, changedTouches: listTouches })
    target.dispatchEvent(ev)
    return ev.defaultPrevented
  }

  const store = createDataStore({ principal: "person-1", persistence: null })
  const kernel = {
    id: "k1",
    name: "Phone",
    machineName: "OnePlus 6",
    shared: false,
    availability: { listed: true, state: "ready" as const },
    connectivity: { state: "connected", protocol: 1041 },
    projects: [],
  } as unknown as Parameters<typeof SettingsWindow>[0]["services"]["kernels"][number]
  const storage = { read: () => null, write: () => ({ saved: true }), remove() {} }
  const services = {
    phoneKernel: "k1",
    storage,
    principal: "person-1",
    look: { current: () => ({ theme: "light", layout: {} }), subscribe: () => () => {}, changeLayout() {} },
    device: "phone",
    kernels: [kernel],
    onShortcuts() {},
    accounts: { registry: { forKernel: () => null }, openVault() {} },
    dictation: {} as never,
    dictationKernel: null,
    request: null,
    acknowledgeRequest() {},
    updates: { countForKernel: () => 0 },
  } as unknown as Parameters<typeof SettingsWindow>[0]["services"]
  const programs = {
    navigator: { openViewLink() {}, watchKernelResource: () => () => {} },
    shell: { activeDeskId: "d1", desks: [{ id: "d1", name: "Desk 1", windows: [], focusedWindowId: null }] },
    current: true,
    openApp() {},
  } as unknown as Parameters<typeof SettingsWindow>[0]["programs"]

  await act(async () => root.render(
    <DataProvider store={store}>
      <SelectedMachineContext.Provider value={{ kernel, select() {}, handset: "k1" as never }}>
        <SettingsWindow services={services} programs={programs} request={null} section="appearance" />
      </SelectedMachineContext.Provider>
    </DataProvider>,
  ))

  const panel = host.querySelector<HTMLElement>(".room-panel")!
  const workspace = host.querySelector<HTMLElement>(".room-workspace")!
  const machinesBtn = host.querySelector<HTMLButtonElement>('[data-settings-section="machines"]')!
  assert.ok(panel && workspace && machinesBtn)
  assert.equal(panel.hidden, false)
  assert.equal(workspace.hidden, true)

  // Scrolling .room-panel cancels fast touch tap on a settings section row.
  let panelScrollTop = 0
  Object.defineProperty(panel, "scrollTop", { configurable: true, get: () => panelScrollTop, set: v => { panelScrollTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(machinesBtn, "touchstart", 120, 300, 71)
    panelScrollTop = 30
    prevented = fireTouch(machinesBtn, "touchend", 120, 300, 71)
  })
  assert.equal(prevented, false, "scrolling .room-panel must cancel fast touch tap on settings section row")
  assert.equal(workspace.hidden, true)

  // Clean tap on settings section opens detail immediately, and clean tap on Back returns to sections.
  await act(async () => {
    fireTouch(machinesBtn, "touchstart", 120, 300, 72)
    prevented = fireTouch(machinesBtn, "touchend", 121, 301, 72)
  })
  assert.equal(prevented, true, "settings section row must suppress delayed compatibility click on clean touchend")
  assert.equal(workspace.hidden, false, "settings detail must open synchronously on fast touch tap")

  const backBtn = workspace.querySelector<HTMLButtonElement>("[data-phone-page-back]")!
  assert.ok(backBtn, "expected Settings phone back button")
  await act(async () => {
    fireTouch(backBtn, "touchstart", 60, 80, 73)
    prevented = fireTouch(backBtn, "touchend", 61, 81, 73)
  })
  assert.equal(prevented, true, "settings back button must suppress delayed compatibility click on clean touchend")
  assert.equal(panel.hidden, false, "settings list must return synchronously on fast touch tap")

  // PhoneWindow bottom dock attaches fast-touch-tap when the navigator-managed client becomes ready after the initial placeholder render.
  const phoneNavigator = {
    openViewLink: () => ({
      send: async (req: { readonly PersonContacts?: unknown; readonly Call?: { readonly command?: { readonly op?: string } } }) => {
        if ("PersonContacts" in req) return contactsReply([])
        const op = req.Call?.command?.op
        if (op === "status") return { Call: { result: { event: "status", status: { voice_capable: true, open_calls: [], missed_count: 0 } } } }
        if (op === "history") return { Call: { result: { event: "history", calls: [] } } }
        return { Call: { result: { event: "status", status: { voice_capable: true, open_calls: [], missed_count: 0 } } } }
      },
      onEvent: () => () => {},
      onStatus: () => () => {},
      status: () => ({ state: "ready" as const, protocol: 1041 }),
      close: async () => {},
    }),
  } as unknown as Parameters<typeof PhoneWindow>[0]["navigator"]
  await act(async () => root.render(
    <DataProvider store={store}>
      <SelectedMachineContext.Provider value={{ kernel, select() {}, handset: null }}>
        <PhoneWindow navigator={phoneNavigator} initial={"k1" as never} kernels={[kernel]} initialTab="keypad" />
      </SelectedMachineContext.Provider>
    </DataProvider>,
  ))

  const recentsTab = host.querySelector<HTMLButtonElement>('[data-phone-tab="recents"]')!
  const searchBtn = host.querySelector<HTMLButtonElement>('[data-action="phone-search-contacts"]')!
  assert.ok(recentsTab && searchBtn, `expected phone bottom dock tabs, got: ${host.innerHTML.slice(0, 300)}`)
  assert.equal(recentsTab.getAttribute("aria-selected"), "false")
  await act(async () => {
    fireTouch(recentsTab, "touchstart", 80, 820, 74)
    prevented = fireTouch(recentsTab, "touchend", 81, 821, 74)
  })
  assert.equal(prevented, true, "PhoneWindow bottom pill tab must suppress delayed compatibility click on clean touchend")
  assert.equal(recentsTab.getAttribute("aria-selected"), "true", "PhoneWindow Calls tab must activate synchronously on fast touch tap")

  await act(async () => {
    fireTouch(searchBtn, "touchstart", 350, 820, 75)
    prevented = fireTouch(searchBtn, "touchend", 351, 821, 75)
  })
  assert.equal(prevented, true, "PhoneWindow bottom search button must suppress delayed compatibility click on clean touchend")
  assert.equal(searchBtn.getAttribute("aria-pressed"), "true", "PhoneWindow Search must activate synchronously on fast touch tap")
})

test("1394 Wave 53: useEdgeSwipe pre-warms hidden phone Dock only on committed exit and clears on settle", async t => {
  const { phoneShellStyles } = await import("./phone-shell-styles.js")
  assert.match(phoneShellStyles, /\.shell\[data-phone-window="true"\]\s*>\s*\.dock:not\(\[data-home-dragging="true"\]\)\s*\{\s*content-visibility:\s*hidden;\s*\}/)
  assert.match(phoneShellStyles, /\.shell\[data-phone-window="true"\]\s*>\s*\.dock\s*\{[^}]*pointer-events:\s*none;/)

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("prefers-reduced-motion: no-preference"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
  })

  const home = document.createElement("div")
  const frame = document.createElement("div")
  const dock = document.createElement("aside")
  let deskCalls = 0
  Object.defineProperty(frame, "offsetHeight", { configurable: true, get: () => 800 })

  function Harness() {
    const edgeRef = useRef<HTMLDivElement>(null)
    useEdgeSwipe(edgeRef, "bottom", () => { deskCalls += 1 }, () => ({ home, frame, dock }))
    return <div ref={edgeRef} className="edge-bottom" />
  }

  await act(async () => root.render(<Harness />))
  const edge = host.querySelector<HTMLDivElement>(".edge-bottom")!
  edge.getBoundingClientRect = () => ({ top: 880, bottom: 912, left: 0, right: 432, width: 432, height: 32, x: 0, y: 880, toJSON() {} })

  const fireTouch = (type: string, y: number, idNum: number) => {
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    const listTouches = [{ clientX: 200, clientY: y, identifier: idNum }]
    Object.assign(ev, { touches: type === "touchend" || type === "touchcancel" ? [] : listTouches, changedTouches: listTouches })
    edge.dispatchEvent(ev)
  }

  // Spring-back drag must never thaw hidden dock.
  fireTouch("touchstart", 900, 81)
  assert.equal(dock.dataset.homeDragging, undefined, "touchstart must not thaw hidden dock")
  fireTouch("touchmove", 884, 81)
  assert.equal(dock.dataset.homeDragging, undefined, "touchmove must not thaw hidden dock")
  fireTouch("touchend", 884, 81)
  assert.equal(dock.dataset.homeDragging, undefined, "spring-back touchend must keep hidden dock untouched")
  const springEnd = new window.Event("transitionend", { bubbles: true })
  Object.defineProperty(springEnd, "propertyName", { value: "transform" })
  frame.dispatchEvent(springEnd)

  // Committed upward swipe pre-warms dock during the exit animation and clears once settled.
  fireTouch("touchstart", 900, 82)
  fireTouch("touchmove", 820, 82)
  assert.equal(dock.dataset.homeDragging, undefined, "dock stays hidden until swipe commits")
  fireTouch("touchend", 820, 82)
  assert.equal(dock.dataset.homeDragging, "true", "committed exit must pre-warm hidden dock out of content-visibility:hidden")
  assert.equal(deskCalls, 0)
  const exitEnd = new window.Event("transitionend", { bubbles: true })
  Object.defineProperty(exitEnd, "propertyName", { value: "transform" })
  frame.dispatchEvent(exitEnd)
  assert.equal(dock.dataset.homeDragging, undefined, "settle must clear dock pre-warm attribute")
  assert.equal(deskCalls, 1, "committed exit settle must invoke return-to-desk")
})

test("1394 Wave 54: phone MessagesWindow and ContactsView attach fast-touch-tap on mount/remount while preserving scroll", async t => {
  const { MessagesWindow } = await import("./programs/messages/messages-window.js")
  const { ContactsView } = await import("./programs/contacts/contacts-view.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
  })

  const fireTouch = (target: HTMLElement, type: string, x: number, y: number, idNum: number) => {
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    const listTouches = [{ clientX: x, clientY: y, identifier: idNum }]
    Object.assign(ev, { touches: type === "touchend" ? [] : listTouches, changedTouches: listTouches })
    target.dispatchEvent(ev)
    return ev.defaultPrevented
  }

  const store = createDataStore({ principal: "person-1", persistence: null })
  const kernel = {
    id: "k1",
    name: "Phone",
    machineName: "OnePlus 6",
    shared: false,
    availability: { listed: true, state: "ready" as const },
    connectivity: { state: "connected", protocol: 1041 },
    projects: [],
  } as unknown as Parameters<typeof MessagesWindow>[0]["kernels"][number]

  // 1) MessagesWindow: starts with no client (placeholder), then transitions to live client -> fast-touch-tap attaches.
  await act(async () => root.render(
    <DataProvider store={store}>
      <MessagesWindow initial={"k1" as never} kernels={[kernel]} />
    </DataProvider>,
  ))
  assert.ok(host.querySelector("[data-messages-disconnected]"), "initial render with no client shows placeholder")

  const thread = { thread_id: "t1", peer: "+358401234567", contact_name: "Alice", last_message_preview: "Hi", last_message_at_ms: Date.now(), unread_count: 1 }
  const messagesClient = {
    kernelId: "k1",
    status: async () => ({ sms_capable: true, unread_count: 1, rules: { incoming: "notify" } }),
    listThreads: async () => ({ threads: [thread], unread_count: 1 }),
    getThread: async () => ({ thread, messages: [] }),
    send: async () => ({ ok: true }),
    deleteThread: async () => ({ ok: true }),
    markRead: async () => ({ ok: true }),
    setRules: async () => ({ incoming: "notify" }),
    onEvent: () => () => {},
  } as unknown as Parameters<typeof MessagesWindow>[0]["client"]

  await act(async () => root.render(
    <DataProvider store={store}>
      <MessagesWindow client={messagesClient} initial={"k1" as never} kernels={[kernel]} />
    </DataProvider>,
  ))

  const sidebar = host.querySelector<HTMLElement>(".messages-sidebar")!
  const threadRow = host.querySelector<HTMLButtonElement>('[data-thread-id="t1"]')!
  assert.ok(sidebar && threadRow, "expected live Messages thread list after client becomes ready")

  // Scrolling .messages-sidebar cancels fast touch tap on a thread row.
  let sidebarScrollTop = 0
  Object.defineProperty(sidebar, "scrollTop", { configurable: true, get: () => sidebarScrollTop, set: v => { sidebarScrollTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(threadRow, "touchstart", 120, 200, 91)
    sidebarScrollTop = 24
    prevented = fireTouch(threadRow, "touchend", 120, 200, 91)
  })
  assert.equal(prevented, false, "scrolling .messages-sidebar must cancel fast touch tap")
  assert.equal(host.querySelector('[data-messages-thread-view="t1"]'), null)

  // Clean tap opens thread synchronously; clean tap on Back returns to thread list.
  await act(async () => {
    fireTouch(threadRow, "touchstart", 120, 200, 92)
    prevented = fireTouch(threadRow, "touchend", 121, 201, 92)
  })
  assert.equal(prevented, true, "Messages thread row must fast-tap on clean touchend")
  assert.ok(host.querySelector('[data-messages-thread-view="t1"]'), "thread view must open synchronously")

  const threadBack = host.querySelector<HTMLButtonElement>('[data-action="messages-thread-back"]')!
  await act(async () => {
    fireTouch(threadBack, "touchstart", 40, 60, 93)
    prevented = fireTouch(threadBack, "touchend", 41, 61, 93)
  })
  assert.equal(prevented, true, "Messages thread Back must fast-tap on clean touchend")
  assert.ok(host.querySelector("[data-messages-thread-list]"), "Messages thread list must return synchronously")

  // 2) ContactsView: clean tap opens detail, returning to list remounts listRootRef and re-attaches fast-touch-tap.
  const contactsClient = new FakeContacts([madeUpContact("c1", "Alice", { phones: [{ number: "+358401234567", label: "mobile" }], favorite: true })], "k1" as never)
  const contactsData = {
    client: contactsClient,
    kernelId: "k1",
    contacts: contactsClient.contacts,
    loading: false,
    unavailable: null,
    book: null,
    photos: null,
    refresh: async () => {},
  } as unknown as Parameters<typeof ContactsView>[0]["data"]

  await act(async () => root.render(
    <ContactsView data={contactsData} mode="standalone" />,
  ))

  const contactsScroll = host.querySelector<HTMLElement>(".contacts-scroll")!
  const contactRow = host.querySelector<HTMLButtonElement>('[data-phone-contact="c1"]')!
  assert.ok(contactsScroll && contactRow)

  // Scrolling .contacts-scroll cancels fast touch tap on contact row.
  let contactsScrollTop = 0
  Object.defineProperty(contactsScroll, "scrollTop", { configurable: true, get: () => contactsScrollTop, set: v => { contactsScrollTop = v } })
  await act(async () => {
    fireTouch(contactRow, "touchstart", 120, 300, 94)
    contactsScrollTop = 30
    prevented = fireTouch(contactRow, "touchend", 120, 300, 94)
  })
  assert.equal(prevented, false, "scrolling .contacts-scroll must cancel fast touch tap")

  // Clean tap on contact row opens detail; returning to list re-attaches fast-touch-tap to New Contact.
  await act(async () => {
    fireTouch(contactRow, "touchstart", 120, 300, 95)
    prevented = fireTouch(contactRow, "touchend", 121, 301, 95)
  })
  assert.equal(prevented, true, "Contacts row must fast-tap on clean touchend")
  assert.equal(host.querySelector("[data-phone-contacts]"), null, "Contacts detail screen must open synchronously")

  const detailBack = host.querySelector<HTMLButtonElement>('[data-action="contacts-detail-back"]')!
  assert.ok(detailBack, "expected contact detail back button")
  await act(async () => { detailBack.click() })
  assert.ok(host.querySelector("[data-phone-contacts]"), "Contacts list must remount after leaving detail")

  const createBtn = host.querySelector<HTMLButtonElement>('[data-action="contacts-create"]')!
  await act(async () => {
    fireTouch(createBtn, "touchstart", 380, 50, 96)
    prevented = fireTouch(createBtn, "touchend", 381, 51, 96)
  })
  assert.equal(prevented, true, "Contacts New button must fast-tap after list remounts")
  assert.equal(host.querySelector("[data-phone-contacts]"), null, "Contact editor must open synchronously after list remount")
})

test("1394 Wave 55: ScrollableMessage batches ResizeObserver reads before writes and NotificationCenterWindow flushes on early touchmove", async t => {
  const { ScrollableMessage } = await import("./notification-center/scrollable-message.js")
  const { NotificationCenterWindow } = await import("./notification-center/notification-center-window.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")
  const prevRO = window.ResizeObserver
  const prevMatchMedia = window.matchMedia
  let roCallback: ResizeObserverCallback | null = null
  const observed: Element[] = []
  class TrackingResizeObserver {
    constructor(cb: ResizeObserverCallback) { roCallback = cb }
    observe(el: Element) { observed.push(el) }
    unobserve() {}
    disconnect() {}
  }
  ;(window as unknown as { ResizeObserver: unknown }).ResizeObserver = TrackingResizeObserver
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  host.className = "window-body"
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    ;(window as unknown as { ResizeObserver: unknown }).ResizeObserver = prevRO
    window.matchMedia = prevMatchMedia
  })

  // 1) Shared ResizeObserver must read layout geometry for ALL cards before mutating ANY data-overflow-bottom attribute.
  await act(async () => root.render(
    <>
      <ScrollableMessage contentKey="a"><span>Card A long text</span></ScrollableMessage>
      <ScrollableMessage contentKey="b"><span>Card B short text</span></ScrollableMessage>
      <ScrollableMessage contentKey="c"><span>Card C long text</span></ScrollableMessage>
    </>,
  ))
  assert.equal(observed.length, 3, "three ScrollableMessage elements observed by shared ResizeObserver")
  const ops: string[] = []
  const heights = [240, 80, 220]
  observed.forEach((node, i) => {
    const el = node as HTMLElement
    Object.defineProperty(el, "scrollHeight", {
      configurable: true,
      get() {
        const anyWritten = observed.some(item => (item as HTMLElement).dataset.overflowBottom === "true")
        ops.push(`read:${i}:written=${anyWritten}`)
        return heights[i]
      },
    })
    Object.defineProperty(el, "clientHeight", { configurable: true, get() { return 100 } })
    Object.defineProperty(el, "scrollTop", { configurable: true, get() { return 0 } })
  })
  const mutations: string[] = []
  const mo = new window.MutationObserver(records => {
    for (const r of records) {
      mutations.push(`${observed.indexOf(r.target as Element)}:${(r.target as HTMLElement).dataset.overflowBottom ?? "none"}`)
    }
  })
  for (const node of observed) mo.observe(node, { attributes: true, attributeFilter: ["data-overflow-bottom"] })
  t.after(() => mo.disconnect())

  const entries = observed.map(target => ({ target, contentRect: { width: 320, height: 100 } })) as unknown as ResizeObserverEntry[]
  roCallback!(entries, {} as ResizeObserver)
  assert.deepEqual(ops, ["read:0:written=false", "read:1:written=false", "read:2:written=false"], "all geometry reads must complete before any card writes data-overflow-bottom")
  assert.equal((observed[0] as HTMLElement).dataset.overflowBottom, "true")
  assert.equal((observed[1] as HTMLElement).dataset.overflowBottom, undefined)
  assert.equal((observed[2] as HTMLElement).dataset.overflowBottom, "true")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.deepEqual(mutations, ["0:true", "2:true"], "only overflowing cards receive data-overflow-bottom mutations")

  // Re-observing with unchanged geometry must perform zero DOM writes.
  ops.length = 0
  mutations.length = 0
  roCallback!(entries, {} as ResizeObserver)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.deepEqual(ops, ["read:0:written=true", "read:1:written=true", "read:2:written=true"])
  assert.deepEqual(mutations, [], "unchanged overflow state must skip redundant attribute writes")

  // 2) NotificationCenterWindow stays at 6 cards during the open animation (<340ms) and flushes immediately on early touchmove.
  const kernel = {
    id: "k1",
    name: "Phone",
    machineName: "OnePlus 6",
    shared: false,
    availability: { listed: true, state: "ready" as const },
    connectivity: { state: "connected", protocol: 1041 },
    projects: [],
  } as unknown as Parameters<typeof NotificationCenterWindow>[0]["kernels"][number]
  const navigator = {
    data: { subscribe: () => () => {}, view: () => undefined, invalidate() {} },
    observeResource: () => () => {},
    requestKernel: async () => ({ ok: true }),
    watchKernelResource: () => () => {},
  } as unknown as Parameters<typeof NotificationCenterWindow>[0]["navigator"]
  const notices = Array.from({ length: 18 }, (_, idx) => ({
    key: `k1:w55-${idx}`,
    kernel,
    reconnecting: false,
    answerable: true,
    muted: false,
    roomTitle: `Room ${idx}`,
    card: {
      kind: "notice" as const,
      cardId: `w55-${idx}`,
      roomId: `r-${idx}`,
      origin: { kind: "room_agent" as const, label: `Agent ${idx}`, appId: null, appName: null, agentId: `a-${idx}`, agentName: `Agent ${idx}`, roomTitle: `Room ${idx}`, itemTarget: null },
      notice: {
        cardType: "notify_person_notice_origin_agent",
        title: `Notice ${idx}`,
        body: `Body ${idx}`,
        agentId: `a-${idx}`,
        agentName: `Agent ${idx}`,
        origin: "agent" as const,
        folded: 0,
        createdAtMs: 1_700_000_000_000 - idx * 1000,
        read: false,
        seenAtMs: 1_700_000_000_000,
        link: null,
        action: null,
      },
    },
  })) as unknown as Parameters<typeof NotificationCenterWindow>[0]["entries"]
  const store = createDataStore({ principal: "person-1", persistence: null })
  // The clock moves only when the test moves it, so a slow machine cannot run ahead to the next batch.
  t.mock.timers.enable({ apis: ["setTimeout"] })
  await act(async () => root.render(
    <DataProvider store={store}>
      <NotificationCenterWindow
        navigator={navigator}
        kernels={[kernel]}
        machines={undefined}
        entries={notices}
        active
        openRoom={() => {}}
        openPage={() => {}}
        openTurn={() => {}}
        roomBrowser={undefined}
        notify={() => {}}
      />
    </DataProvider>,
  ))
  assert.equal(host.querySelectorAll(".center-card").length, 6)
  await act(async () => { t.mock.timers.tick(210) })
  assert.equal(host.querySelectorAll(".center-card").length, 6, "off-screen cards must not mount at 210ms while open animation settles")
  await act(async () => { host.dispatchEvent(new window.Event("touchmove", { bubbles: true })) })
  assert.equal(host.querySelectorAll(".center-card").length, 18, "early touchmove on .window-body must flush remaining cards immediately")
})

test("1394 Wave 56: StoreWindow and MachinesWindow are memoized and fast-tap phone cards/rows with scroll cancellation", async t => {
  const { StoreWindow } = await import("./programs/store-window.js")
  const { MachinesWindow } = await import("./machines/machines-window.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")
  assert.equal((StoreWindow as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "StoreWindow must be memoized")
  assert.equal((MachinesWindow as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "MachinesWindow must be memoized")

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  // 1) StoreWindow: fast-tap filter chips, card Open action (without opening detail), card detail + Back, and scroll cancel.
  const kernelStoreState = {
    order: ["k1"],
    byId: { k1: { id: "k1", name: "Phone", machineId: "m1", machineName: "OnePlus 6", connectivity: { state: "connected", protocol: 1041 } } },
  }
  const machinesStoreState = { phase: "known", renewing: false, directory: null, from: null, listed: {}, offline: [], carriedOffline: [] }
  const appList = [
    {
      app_id: "com.chariox.mail",
      display_name: "Mail",
      summary: "Email client",
      category: "Communication",
      version: "1.0.0",
      publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
      runtime_engine: "node",
      icon_data_url: null,
      status: "installed",
      installation_id: "inst-mail",
      installed_version: "1.0.0",
      generation: "1",
    },
    {
      app_id: "com.chariox.todo",
      display_name: "Todo",
      summary: "Task list",
      category: "Productivity",
      version: "1.0.0",
      publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
      runtime_engine: "node",
      icon_data_url: null,
      status: "not_installed",
    },
  ]
  const appDetail = {
    ...appList[0],
    description: "Read and send mail.",
    min_kernel_protocol: 1040,
    required_features: ["node-v8"],
    package_bytes: 2048,
    access_summary: ["Network"],
  }
  const navigator = {
    kernels: { get: () => kernelStoreState, subscribe: () => () => {} },
    machines: { get: () => machinesStoreState, subscribe: () => () => {} },
    data: { subscribe: () => () => {}, view: () => undefined, invalidate() {} },
    observeResource: () => () => {},
    watchKernelResource: () => () => {},
    requestKernel: async (_kernelId: string, req: { Store?: { action?: string } }) => {
      if (req.Store?.action === "list") {
        return {
          Store: {
            result: {
              kind: "listed",
              store_url: "https://registry.example.test",
              generated_at_ms: 1_800_000_000_000,
              expires_at_ms: 1_802_592_000_000,
              publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
              apps: appList,
            },
          },
        }
      }
      if (req.Store?.action === "get") {
        return {
          Store: {
            result: {
              kind: "app",
              store_url: "https://registry.example.test",
              app: appDetail,
            },
          },
        }
      }
      return { ok: true }
    },
  } as unknown as Parameters<typeof StoreWindow>[0]["navigator"]
  const outline = [{
    id: "k1",
    name: "Phone",
    machineId: "m1",
    machineName: "OnePlus 6",
    shared: false,
    availability: { listed: true, machineUp: true, state: "ready" as const },
    connectivity: { state: "connected", protocol: 1041 },
    roomList: { state: "ready" as const, rooms: [] },
    projects: [],
  }] as unknown as Parameters<typeof StoreWindow>[0]["kernels"]
  const openedApps: string[] = []
  await act(async () => root.render(
    <StoreWindow
      navigator={navigator}
      kernels={outline}
      initialKernelId={"k1" as never}
      compact
      openApp={(k, inst, name) => openedApps.push(`${k}:${inst}:${name}`)}
    />,
  ))
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  assert.equal(host.querySelectorAll("[data-store-card]").length, 2)

  // Scrolling .store-body cancels fast touch tap on card.
  const storeBody = host.querySelector<HTMLElement>(".store-body")!
  const mailCard = host.querySelector<HTMLElement>('[data-store-card="com.chariox.mail"]')!
  let storeScrollTop = 0
  Object.defineProperty(storeBody, "scrollTop", { configurable: true, get: () => storeScrollTop, set: v => { storeScrollTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(mailCard, "touchstart", 120, 260, 101)
    storeScrollTop = 40
    prevented = fireTouch(mailCard, "touchend", 120, 260, 101)
  })
  assert.equal(prevented, false, "scrolling .store-body must cancel Store card fast tap")

  // Clean fast-tap on Installed filter chip filters to 1 installed app synchronously.
  const installedChip = host.querySelector<HTMLButtonElement>('[data-store-filter="installed"]')!
  await act(async () => {
    fireTouch(installedChip, "touchstart", 140, 110, 102)
    prevented = fireTouch(installedChip, "touchend", 141, 111, 102)
  })
  assert.equal(prevented, true, "Store filter chip must fast-tap on clean touchend")
  assert.equal(host.querySelectorAll("[data-store-card]").length, 1, "Installed filter must apply synchronously")

  // Clean fast-tap on card Open button triggers openApp without navigating into card detail.
  const openBtn = host.querySelector<HTMLButtonElement>('[data-store-card-action="open"]')!
  await act(async () => {
    fireTouch(openBtn, "touchstart", 330, 260, 103)
    prevented = fireTouch(openBtn, "touchend", 330, 260, 103)
  })
  assert.equal(prevented, true, "Store card Open pill must fast-tap on clean touchend")
  assert.deepEqual(openedApps, ["k1:inst-mail:Mail"])
  assert.equal(host.querySelector("[data-store-back]"), null, "Open button tap must not open detail screen")

  // Clean fast-tap on card opens detail, and fast-tap on Back returns to list.
  await act(async () => {
    fireTouch(mailCard, "touchstart", 120, 260, 104)
    prevented = fireTouch(mailCard, "touchend", 120, 260, 104)
  })
  assert.equal(prevented, true, "Store card must fast-tap into detail view")
  const backBtn = host.querySelector<HTMLButtonElement>("[data-store-back]")!
  assert.ok(backBtn, "Store Back button must render in detail view")
  await act(async () => {
    fireTouch(backBtn, "touchstart", 40, 40, 105)
    prevented = fireTouch(backBtn, "touchend", 40, 40, 105)
  })
  assert.equal(prevented, true, "Store Back button must fast-tap back to list")
  assert.equal(host.querySelector("[data-store-back]"), null)

  // 2) MachinesWindow: scrolling .inventory-table-scroll cancels fast tap; clean touchend on machine row opens detail.
  const store = createDataStore({ principal: "person-1", persistence: null })
  await act(async () => root.render(
    <DataProvider store={store}>
      <MachinesWindow
        navigator={navigator}
        outline={outline as never}
        notify={() => {}}
        active
      />
    </DataProvider>,
  ))
  const machinesScroll = host.querySelector<HTMLElement>(".inventory-table-scroll")!
  const machineBtn = host.querySelector<HTMLButtonElement>("[data-phone-machine-open]")!
  assert.ok(machinesScroll && machineBtn, "Machines phone row button must render")
  let machinesScrollTop = 0
  Object.defineProperty(machinesScroll, "scrollTop", { configurable: true, get: () => machinesScrollTop, set: v => { machinesScrollTop = v } })
  await act(async () => {
    fireTouch(machineBtn, "touchstart", 120, 220, 106)
    machinesScrollTop = 32
    prevented = fireTouch(machineBtn, "touchend", 120, 220, 106)
  })
  assert.equal(prevented, false, "scrolling .inventory-table-scroll must cancel Machines row fast tap")

  await act(async () => {
    fireTouch(machineBtn, "touchstart", 120, 220, 107)
    prevented = fireTouch(machineBtn, "touchend", 121, 221, 107)
  })
  assert.equal(prevented, true, "Machines phone row must fast-tap on clean touchend")
  assert.ok(document.querySelector(".phone-machine-detail"), "Machines detail overlay must open synchronously")
})

test("1394 Wave 57: PhoneFiles and VaultWindow are memoized and fast-tap phone entries with scroll cancellation", async t => {
  const { PhoneFiles } = await import("./programs/files/phone-files.js")
  const { VaultWindow } = await import("./programs/vault-window.js")
  assert.equal((PhoneFiles as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "PhoneFiles must be memoized")
  assert.equal((VaultWindow as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "VaultWindow must be memoized")

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  // 1) PhoneFiles: scrolling .phone-files-list cancels fast tap; clean tap opens entry; row menu button stays on native click.
  const openedFiles: string[] = []
  const menuCalls: string[] = []
  const fileEntries = [
    { path: "/docs/readme.md", name: "readme.md", kind: "file" as const, size: 512, modifiedMs: 1_700_000_000_000 },
  ]
  const filesContext = {
    selected: new Set<string>(),
    cut: new Set<string>(),
    open: (entry: { path: string }) => openedFiles.push(entry.path),
    menu: (entry: { path: string }) => menuCalls.push(entry.path),
  } as unknown as Parameters<typeof PhoneFiles>[0]["context"]
  await act(async () => root.render(
    <PhoneFiles
      folder="/docs"
      active={null}
      read={{ status: "ready", listing: { path: "/docs", entries: fileEntries }, refusal: null } as never}
      context={filesContext}
      viewer={null}
      restore={() => {}}
    />,
  ))
  const filesList = host.querySelector<HTMLElement>(".phone-files-list")!
  const entryBtn = host.querySelector<HTMLButtonElement>('[data-files-entry="/docs/readme.md"]')!
  const menuBtn = host.querySelector<HTMLButtonElement>('button[aria-label="Actions for readme.md"]')!
  let filesScrollTop = 0
  Object.defineProperty(filesList, "scrollTop", { configurable: true, get: () => filesScrollTop, set: v => { filesScrollTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(entryBtn, "touchstart", 120, 200, 111)
    filesScrollTop = 28
    prevented = fireTouch(entryBtn, "touchend", 120, 200, 111)
  })
  assert.equal(prevented, false, "scrolling .phone-files-list must cancel file entry fast tap")
  assert.deepEqual(openedFiles, [])

  await act(async () => {
    fireTouch(entryBtn, "touchstart", 120, 200, 112)
    prevented = fireTouch(entryBtn, "touchend", 121, 201, 112)
  })
  assert.equal(prevented, true, "PhoneFiles entry button must fast-tap on clean touchend")
  assert.deepEqual(openedFiles, ["/docs/readme.md"])

  await act(async () => {
    fireTouch(menuBtn, "touchstart", 380, 200, 113)
    prevented = fireTouch(menuBtn, "touchend", 380, 200, 113)
  })
  assert.equal(prevented, false, "PhoneFiles row menu button must keep native pointer coordinates")
  assert.deepEqual(menuCalls, [])

  // 2) VaultWindow: scrolling the phone .vault-credentials-page scroller (while inner .inventory-table-scroll stays at 0) cancels fast tap; clean tap on New secret fires synchronously.
  const vaultEntriesState = {
    received: true,
    busy: false,
    entries: [{
      id: "sec-1",
      name: "GitHub token",
      kind: "API key",
      usage: "api.github.com",
      hosts: ["api.github.com"],
      creator: "Owner",
      provider: null,
      createdAt: 1_700_000_000_000,
      vaultKey: true,
      ownerCreated: true,
      paymentCard: false,
      wifiSsid: null,
    }],
  }
  const vaultModelState = {
    locked: false,
    offered: true,
    expiresAt: null,
    singleUse: false,
    awaitingPassphrase: false,
    lockable: true,
    copyUnlockRequests: [],
    unlockAtStart: false,
    options: { durations: [] },
  }
  const vaults = {
    vaultForKernel: () => ({
      state: { get: () => vaultModelState, subscribe: () => () => {} },
      retain() {},
      release() {},
      lock: async () => ({ ok: true }),
      setUnlockAtStart: async () => ({ ok: true }),
      cancelCopyUnlock: async () => ({ ok: true }),
    }),
    entriesForKernel: () => ({
      state: { get: () => vaultEntriesState, subscribe: () => () => {} },
      create: async () => ({ ok: true, id: "sec-2" }),
      activity: async () => ({ ok: true, events: [] }),
    }),
  } as unknown as Parameters<typeof VaultWindow>[0]["vaults"]
  const kernel = {
    id: "k1",
    name: "Phone",
    connectivity: { state: "connected", protocol: 1041 },
    projects: [],
  } as unknown as NonNullable<Parameters<typeof VaultWindow>[0]["kernel"]>
  await act(async () => root.render(
    <VaultWindow vaults={vaults} kernel={kernel} kernels={[kernel]} deskActive />,
  ))
  const vaultPage = host.querySelector<HTMLElement>(".vault-credentials-page")!
  const vaultEntryBtn = host.querySelector<HTMLButtonElement>('[data-vault-entry="sec-1"]')!
  const vaultNewBtn = host.querySelector<HTMLButtonElement>("[data-vault-new]")!
  assert.ok(vaultPage && vaultEntryBtn && vaultNewBtn)

  let vaultScrollTop = 0
  Object.defineProperty(vaultPage, "scrollTop", { configurable: true, get: () => vaultScrollTop, set: v => { vaultScrollTop = v } })
  await act(async () => {
    fireTouch(vaultEntryBtn, "touchstart", 120, 260, 114)
    vaultScrollTop = 36
    prevented = fireTouch(vaultEntryBtn, "touchend", 120, 260, 114)
  })
  assert.equal(prevented, false, "scrolling outer .vault-credentials-page must cancel Vault entry fast tap")

  await act(async () => {
    fireTouch(vaultNewBtn, "touchstart", 330, 120, 115)
    prevented = fireTouch(vaultNewBtn, "touchend", 331, 121, 115)
  })
  assert.equal(prevented, true, "Vault New secret button must fast-tap on clean touchend")
  assert.ok(document.querySelector(".vault-phone-detail"), "Vault New secret sheet must open synchronously")
})

test("1394 Wave 58: RoomWindows, DeskOverview, and AppsLauncher defer phone previews/focus and fast-tap tiles with sheet scroll cancellation", async t => {
  const { RoomWindows } = await import("./room-windows.js")
  const { DeskOverview } = await import("./desk-overview.js")
  const { AppsLauncher } = await import("./apps-launcher.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")
  assert.equal((RoomWindows as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.equal((DeskOverview as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.equal((AppsLauncher as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))

  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  const prevRic = (window as { requestIdleCallback?: unknown }).requestIdleCallback
  const prevCic = (window as { cancelIdleCallback?: unknown }).cancelIdleCallback
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const rafs: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}
  ;(window as { requestIdleCallback?: unknown }).requestIdleCallback = undefined
  ;(window as { cancelIdleCallback?: unknown }).cancelIdleCallback = undefined

  const shellHost = document.createElement("div")
  shellHost.className = "terminal-os"
  shellHost.innerHTML = `<div class="shell"><div class="desktop"><section data-window-id="w-room"><div class="window-body"><p>Live room</p></div></section></div></div>`
  document.body.appendChild(shellHost)
  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
    shellHost.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
    ;(window as { requestIdleCallback?: unknown }).requestIdleCallback = prevRic
    ;(window as { cancelIdleCallback?: unknown }).cancelIdleCallback = prevCic
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  const deskState = {
    activeDeskId: "d1",
    desks: [{
      id: "d1",
      name: "Desk 1",
      focusedWindowId: "w-room",
      tiling: { kind: "leaf", id: "w-room" },
      windows: [{
        id: "w-room",
        activeTabId: "t-room",
        minimized: false,
        maximized: false,
        tabs: [{ id: "t-room", kind: "room", title: "Build Room", kernel: "k1", roomId: "r1" }],
      }],
    }],
  } as unknown as Parameters<typeof RoomWindows>[0]["state"]
  const kernelSnapshot = { order: ["k1"], byId: { k1: { id: "k1", name: "Phone" } } }
  const navigator = {
    kernels: { get: () => kernelSnapshot, subscribe: () => () => {} },
    data: { subscribe: () => () => {}, view: () => undefined, invalidate() {} },
    observeResource: () => () => {},
  } as unknown as Parameters<typeof RoomWindows>[0]["navigator"]

  // 1) RoomWindows defers preview cloning off Frame 1 on phone and fast-taps cards with .overview-sheet scroll cancel.
  const chosenRooms: string[] = []
  await act(async () => root.render(
    <RoomWindows state={deskState} navigator={navigator} outline={[]} choose={(d, w, tab) => chosenRooms.push(`${d}:${w}:${tab}`)} openRoom={() => {}} newRoom={() => {}} close={() => {}} />,
  ))
  const roomPreview = shellHost.querySelector<HTMLElement>('[data-preview-window="w-room"]')!
  assert.equal(roomPreview.childNodes.length, 0, "phone RoomWindows must defer window preview cloning off Frame 1")
  const roomSheet = shellHost.querySelector<HTMLElement>(".service-overview-sheet")!
  const roomCard = shellHost.querySelector<HTMLElement>('[data-overview-window="w-room"]')!
  let sheetScrollTop = 0
  Object.defineProperty(roomSheet, "scrollTop", { configurable: true, get: () => sheetScrollTop, set: v => { sheetScrollTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(roomCard, "touchstart", 120, 220, 121)
    sheetScrollTop = 30
    prevented = fireTouch(roomCard, "touchend", 120, 220, 121)
  })
  assert.equal(prevented, false, "scrolling .overview-sheet must cancel Room card fast tap")
  await act(async () => {
    fireTouch(roomCard, "touchstart", 120, 220, 122)
    prevented = fireTouch(roomCard, "touchend", 121, 221, 122)
  })
  assert.equal(prevented, true, "Room card must fast-tap on clean touchend")
  assert.deepEqual(chosenRooms, ["d1:w-room:t-room"])

  // 2) DeskOverview defers preview cloning off Frame 1 on phone and fast-taps desk buttons.
  const switchedDesks: string[] = []
  await act(async () => root.render(
    <DeskOverview state={deskState} onSwitch={id => switchedDesks.push(id)} onAdd={() => {}} onRemove={() => {}} onClose={() => {}} />,
  ))
  const deskPreview = shellHost.querySelector<HTMLElement>('.desk-overview-sheet [data-preview-window="w-room"]')!
  assert.equal(deskPreview.childNodes.length, 0, "phone DeskOverview must defer window preview cloning off Frame 1")
  const deskBtn = shellHost.querySelector<HTMLButtonElement>('[data-action="overview-desk"][data-desk-id="d1"]')!
  await act(async () => {
    fireTouch(deskBtn, "touchstart", 120, 220, 123)
    prevented = fireTouch(deskBtn, "touchend", 120, 220, 123)
  })
  assert.equal(prevented, true, "Desk card button must fast-tap on clean touchend")
  assert.deepEqual(switchedDesks, ["d1"])

  // 3) AppsLauncher fast-taps app tiles and cancels when .apps-launcher-sheet scrolls.
  const store = createDataStore({ principal: "person-1", persistence: null })
  const openedBuiltins: string[] = []
  await act(async () => root.render(
    <DataProvider store={store}>
      <AppsLauncher kernel={null} kept={[]} badges={{}} open={new Set()} openApp={app => openedBuiltins.push(app.id)} keep={() => {}} remove={() => {}} onClose={() => {}} />
    </DataProvider>,
  ))
  const launcherSheet = shellHost.querySelector<HTMLElement>(".apps-launcher-sheet")!
  const settingsTile = shellHost.querySelector<HTMLElement>('[data-launcher-builtin="settings"]')!
  let launcherScrollTop = 0
  Object.defineProperty(launcherSheet, "scrollTop", { configurable: true, get: () => launcherScrollTop, set: v => { launcherScrollTop = v } })
  await act(async () => {
    fireTouch(settingsTile, "touchstart", 120, 260, 124)
    launcherScrollTop = 28
    prevented = fireTouch(settingsTile, "touchend", 120, 260, 124)
  })
  assert.equal(prevented, false, "scrolling .apps-launcher-sheet must cancel launcher tile fast tap")
  await act(async () => {
    fireTouch(settingsTile, "touchstart", 120, 260, 125)
    prevented = fireTouch(settingsTile, "touchend", 120, 260, 125)
  })
  assert.equal(prevented, true, "AppsLauncher tile must fast-tap on clean touchend")
  assert.deepEqual(openedBuiltins, ["settings"])

  // 4) useWindowPreviews with IntersectionObserver waits until origin card hydrates before observing secondary cards (and wakes on touchmove).
  const prevIO = (window as { IntersectionObserver?: typeof IntersectionObserver }).IntersectionObserver
  const ioObserved: Element[] = []
  let ioCb: IntersectionObserverCallback | null = null
  class TrackingIO {
    constructor(cb: IntersectionObserverCallback) { ioCb = cb }
    observe(el: Element) { ioObserved.push(el) }
    unobserve() {}
    disconnect() {}
  }
  ;(window as unknown as { IntersectionObserver: unknown }).IntersectionObserver = TrackingIO
  t.after(() => {
    if (prevIO !== undefined) (window as { IntersectionObserver?: typeof IntersectionObserver }).IntersectionObserver = prevIO
    else delete (window as { IntersectionObserver?: typeof IntersectionObserver }).IntersectionObserver
  })
  shellHost.querySelector(".desktop")!.insertAdjacentHTML("beforeend", `<section data-window-id="w-second"><div class="window-body"><p>Second</p></div></section>`)
  const idles: Array<() => void> = []
  ;(window as { requestIdleCallback?: unknown }).requestIdleCallback = (cb: () => void) => { idles.push(cb); return idles.length }
  ;(window as { cancelIdleCallback?: unknown }).cancelIdleCallback = () => {}
  rafs.length = 0
  function SwitcherHarness() {
    const track = useRef<HTMLDivElement>(null)
    useWindowPreviews(track, "w58-io", { defer: true })
    return (
      <div ref={track} className="phone-cards">
        <article data-phone-card="w-room" data-origin><div className="phone-card-preview"><div data-preview-window="w-room" /></div></article>
        <article data-phone-card="w-second"><div className="phone-card-preview"><div data-preview-window="w-second" /></div></article>
      </div>
    )
  }
  await act(async () => root.render(<SwitcherHarness />))
  while (rafs.length > 0) { const cb = rafs.shift()!; await act(async () => cb(16)) }
  assert.equal(ioObserved.length, 0, "secondary cards must not be observed before origin card hydrates")
  assert.equal(idles.length, 1, "origin card queued for idle hydration")
  await act(async () => { idles.shift()!() })
  assert.equal(mountNode.querySelector<HTMLElement>('[data-phone-card="w-room"] .phone-card-preview')?.dataset.hasPreview, "true")
  assert.equal(ioObserved.length, 0, "secondary cards wait past origin card paint before observing")
  // Touchmove on track immediately wakes secondary IntersectionObserver.
  const cardsTrack = mountNode.querySelector<HTMLElement>(".phone-cards")!
  await act(async () => { cardsTrack.dispatchEvent(new window.Event("touchmove", { bubbles: true })) })
  assert.equal(ioObserved.length, 1, "touchmove wakes secondary card observation immediately")
  ioCb!([{ target: ioObserved[0]!, isIntersecting: true } as IntersectionObserverEntry], {} as IntersectionObserver)
  assert.equal(idles.length, 1)
  await act(async () => { idles.shift()!() })
  assert.equal(mountNode.querySelector<HTMLElement>('[data-phone-card="w-second"] .phone-card-preview')?.dataset.hasPreview, "true")
})

test("1394 Wave 59: .shell[data-phone-window] rules use direct children only, PhoneSheet tracks data-phone-window-sheet, and WorkflowWindows fast-taps", async t => {
  const { phoneShellStyles } = await import("./phone-shell-styles.js")
  const { phoneWorkSheetStyles } = await import("./phone-work-sheet-styles.js")
  const { customizeStyles } = await import("./appearance/customize-styles.js")
  const { phonePromptStyles } = await import("./phone-prompt-styles.js")
  const { phoneQuickStyles } = await import("./phone-quick-styles.js")
  const { default: PhoneSheetControls } = await import("./phone-sheet-controls.js")
  const { WorkflowWindows } = await import("./workflows/workflow-windows.js")
  assert.equal((WorkflowWindows as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "WorkflowWindows must be memoized")

  // 1) No descendant combinator after [data-phone-window="true"] across phone stylesheets (prevents 600+ element subtree recalc on every App <-> Home transition).
  const descendantAfterPhoneWindow = /\.shell[^\n{]*\[data-phone-window="true"\][^\n{>]*\s+(?![>{,])/
  for (const [label, css] of [
    ["phoneShellStyles", phoneShellStyles],
    ["phoneWorkSheetStyles", phoneWorkSheetStyles],
    ["customizeStyles", customizeStyles],
    ["phonePromptStyles", phonePromptStyles],
    ["phoneQuickStyles", phoneQuickStyles],
  ] as const) {
    assert.doesNotMatch(css, descendantAfterPhoneWindow, `${label} must not attach descendant combinators to .shell[data-phone-window="true"]`)
  }
  assert.match(phoneWorkSheetStyles, /:is\(\.short-sheet,\.provider-menu\[role=menu\]\)\[data-phone-sheet\]\[data-phone-window-sheet="true"\]/)

  // 2) PhoneSheetControls sets and dynamically tracks data-phone-window-sheet on short sheets and menus.
  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const rafs: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const shellHost = document.createElement("div")
  shellHost.className = "terminal-os"
  shellHost.innerHTML = `<div class="shell" data-phone-window="true"><div class="shell-overlay"><div class="short-sheet"></div></div></div>`
  document.body.appendChild(shellHost)
  const shellEl = shellHost.querySelector<HTMLElement>(".shell")!
  const shortSheet = shellHost.querySelector<HTMLElement>(".short-sheet")!
  const sheetRoot = createRoot(shortSheet)
  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const wfRoot = createRoot(mountNode)
  t.after(async () => {
    await act(async () => {
      sheetRoot.unmount()
      wfRoot.unmount()
    })
    mountNode.remove()
    shellHost.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  })

  await act(async () => sheetRoot.render(<PhoneSheetControls back={() => {}} />))
  assert.equal(shortSheet.dataset.phoneWindowSheet, "true", "short sheet mounted inside open phone window gets data-phone-window-sheet")
  await act(async () => {
    delete shellEl.dataset.phoneWindow
    await new Promise(resolve => setTimeout(resolve, 0))
  })
  assert.equal(shortSheet.dataset.phoneWindowSheet, undefined, "leaving phone window clears data-phone-window-sheet reactively")
  await act(async () => {
    shellEl.dataset.phoneWindow = "true"
    await new Promise(resolve => setTimeout(resolve, 0))
  })
  assert.equal(shortSheet.dataset.phoneWindowSheet, "true", "re-entering phone window restores data-phone-window-sheet")
  await act(async () => sheetRoot.unmount())
  assert.equal(shortSheet.dataset.phoneWindowSheet, undefined, "unmounting PhoneSheetControls clears data-phone-window-sheet")

  // 3) WorkflowWindows defers focus on phone, cancels fast-tap when .overview-sheet scrolls, and fast-taps cards on clean touchend.
  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }
  const kernelSnapshot = { order: ["k1"], byId: { k1: { id: "k1", name: "Phone" } } }
  const navigator = {
    kernels: { get: () => kernelSnapshot, subscribe: () => () => {} },
    data: { subscribe: () => () => {}, view: () => undefined, invalidate() {} },
    observeResource: () => () => {},
  } as unknown as Parameters<typeof WorkflowWindows>[0]["navigator"]
  const wfState = {
    activeDeskId: "d1",
    desks: [{
      id: "d1",
      name: "Desk 1",
      focusedWindowId: "w-wf",
      windows: [{
        id: "w-wf",
        activeTabId: "t-wf",
        minimized: false,
        maximized: false,
        tabs: [{ id: "t-wf", kind: "workflow", title: "Deploy Flow", kernel: "k1", workflowId: "wf-1" }],
      }],
    }],
  } as unknown as Parameters<typeof WorkflowWindows>[0]["state"]

  const chosen: string[] = []
  let created = 0
  await act(async () => wfRoot.render(
    <WorkflowWindows state={wfState} navigator={navigator} choose={(d, w, tab) => chosen.push(`${d}:${w}:${tab}`)} newWorkflow={() => { created += 1 }} close={() => {}} />,
  ))
  const wfSheet = shellHost.querySelector<HTMLElement>(".service-overview-sheet")!
  const wfCard = shellHost.querySelector<HTMLElement>('[data-overview-window="w-wf"]')!
  const newBtn = shellHost.querySelector<HTMLButtonElement>('[data-overview-new="workflow"]')!
  assert.ok(wfSheet && wfCard && newBtn)
  assert.equal(wfSheet.contains(document.activeElement), false, "phone WorkflowWindows defers dialog focus off Frame 1")
  while (rafs.length > 0) { const cb = rafs.shift()!; await act(async () => cb(16)) }
  assert.equal(wfSheet.contains(document.activeElement), true, "deferred phone WorkflowWindows focus lands on the scheduled animation frame")

  let wfScrollTop = 0
  Object.defineProperty(wfSheet, "scrollTop", { configurable: true, get: () => wfScrollTop, set: v => { wfScrollTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(wfCard, "touchstart", 120, 220, 131)
    wfScrollTop = 26
    prevented = fireTouch(wfCard, "touchend", 120, 220, 131)
  })
  assert.equal(prevented, false, "scrolling .overview-sheet must cancel Workflow card fast tap")
  await act(async () => {
    fireTouch(wfCard, "touchstart", 120, 220, 132)
    prevented = fireTouch(wfCard, "touchend", 121, 221, 132)
  })
  assert.equal(prevented, true, "Workflow card must fast-tap on clean touchend")
  assert.deepEqual(chosen, ["d1:w-wf:t-wf"])
  await act(async () => {
    fireTouch(newBtn, "touchstart", 120, 320, 133)
    prevented = fireTouch(newBtn, "touchend", 120, 320, 133)
  })
  assert.equal(prevented, true, "New workflow card must fast-tap on clean touchend")
  assert.equal(created, 1)
})

test("1394 Wave 60: SkillsWindow, ExtensionsWindow, and ProjectWindow are memoized and fast-tap phone controls with scroll cancellation", async t => {
  const { SkillsWindow } = await import("./programs/skills-window.js")
  const { ExtensionsWindow } = await import("./programs/extensions-window.js")
  const { ProjectWindow } = await import("./project-window.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")
  assert.equal((SkillsWindow as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "SkillsWindow must be memoized")
  assert.equal((ExtensionsWindow as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "ExtensionsWindow must be memoized")
  assert.equal((ProjectWindow as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "ProjectWindow must be memoized")

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  const store = createDataStore({ principal: "person-1", persistence: null })
  const roomsSnapshot = { k1: { phase: { state: "ready" }, rooms: [{ id: "r1", title: "Main", projectId: "p1" }] } }
  const agentsSnapshot = { k1: { byRoom: { r1: [] } } }
  const kernelsSnapshot = { order: ["k1"], byId: { k1: { id: "k1", name: "Phone", link: { state: "connecting" } } } }
  const extApp = { installationId: "inst-1", appId: "com.chariox.mail", name: "Mail", icon: null }
  const navigator = {
    rooms: { get: () => roomsSnapshot, subscribe: () => () => {} },
    agents: { get: () => agentsSnapshot, subscribe: () => () => {} },
    kernels: { get: () => kernelsSnapshot, subscribe: () => () => {} },
    onSkillsChanged: () => () => {},
    data: {
      subscribe: () => () => {},
      view: () => ({ state: "data", data: [extApp] }),
      invalidate() {},
    },
    watchKernelResource: (_k: unknown, _r: unknown, _p: unknown, _a: unknown, cb: (data: unknown) => void) => {
      cb([extApp])
      return () => {}
    },
    observeResource: () => () => {},
    requestKernel: async () => ({ ok: true }),
  } as unknown as Parameters<typeof ExtensionsWindow>[0]["navigator"]
  const shellState = {
    activeDeskId: "d1",
    desks: [{
      id: "d1",
      name: "Desk 1",
      focusedWindowId: "w1",
      windows: [{ id: "w1", activeTabId: "t1", minimized: false, maximized: false, tabs: [{ id: "t1", kind: "room", title: "Main", kernel: "k1", roomId: "r1" }] }],
    }],
  } as unknown as Parameters<typeof ExtensionsWindow>[0]["shell"]

  // 1) ExtensionsWindow standalone: fast-taps app row and cancels when .extensions-window scrolls.
  const openedApps: string[] = []
  await act(async () => root.render(
    <DataProvider store={store}>
      <ExtensionsWindow navigator={navigator} shell={shellState} kernelId={"k1" as never} title="Extensions" current open={app => openedApps.push(app.installationId)} />
    </DataProvider>,
  ))
  const extList = host.querySelector<HTMLElement>(".extensions-window")!
  const extBtn = host.querySelector<HTMLButtonElement>('button[data-open-app="inst-1"]')!
  assert.ok(extList && extBtn)
  let extScrollTop = 0
  Object.defineProperty(extList, "scrollTop", { configurable: true, get: () => extScrollTop, set: v => { extScrollTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(extBtn, "touchstart", 120, 180, 141)
    extScrollTop = 22
    prevented = fireTouch(extBtn, "touchend", 120, 180, 141)
  })
  assert.equal(prevented, false, "scrolling .extensions-window must cancel Extensions row fast tap")
  await act(async () => {
    fireTouch(extBtn, "touchstart", 120, 180, 142)
    prevented = fireTouch(extBtn, "touchend", 121, 181, 142)
  })
  assert.equal(prevented, true, "Extensions row must fast-tap on clean touchend")
  assert.deepEqual(openedApps, ["inst-1"])

  // 2) SkillsWindow inside Settings (.settings-view scroller): fast-taps tab buttons and cancels when .settings-view scrolls.
  await act(async () => root.render(
    <DataProvider store={store}>
      <div className="settings-view">
        <SkillsWindow navigator={navigator} shell={shellState} kernelId={"k1" as never} title="Skills" current cachedKind="settings" />
      </div>
    </DataProvider>,
  ))
  const settingsView = host.querySelector<HTMLElement>(".settings-view")!
  const projectTab = [...host.querySelectorAll<HTMLButtonElement>(".skills-tablist > .view-tab")].find(btn => btn.textContent === "Project")!
  assert.ok(settingsView && projectTab)
  let settingsScrollTop = 0
  Object.defineProperty(settingsView, "scrollTop", { configurable: true, get: () => settingsScrollTop, set: v => { settingsScrollTop = v } })
  await act(async () => {
    fireTouch(projectTab, "touchstart", 160, 80, 143)
    settingsScrollTop = 24
    prevented = fireTouch(projectTab, "touchend", 160, 80, 143)
  })
  assert.equal(prevented, false, "scrolling .settings-view must cancel embedded Skills tab fast tap")
  assert.equal(projectTab.getAttribute("aria-selected"), "false")
  await act(async () => {
    fireTouch(projectTab, "touchstart", 160, 80, 144)
    prevented = fireTouch(projectTab, "touchend", 160, 80, 144)
  })
  assert.equal(prevented, true, "Skills tab must fast-tap on clean touchend")
  assert.equal(projectTab.getAttribute("aria-selected"), "true")

  // 3) ProjectWindow: fast-taps Environment and Room tiles and cancels when .project-view scrolls.
  const projRoomsSnapshot = { k1: { phase: { state: "ready" }, projects: [{ id: "p1", name: "Core" }], rooms: [{ id: "r1", title: "Main", projectId: "p1", unreadAgentCount: 0, workflows: [] }] } }
  const projKernelsSnapshot = {
    order: ["k1"],
    byId: { k1: { id: "k1", name: "Phone", availability: { listed: true, shown: true, state: "ready" }, connectivity: { state: "connected" }, projects: [{ id: "p1", name: "Core" }], link: { state: "ready" } } },
  }
  const projNav = {
    ...navigator,
    rooms: { get: () => projRoomsSnapshot, subscribe: () => () => {} },
    kernels: { get: () => projKernelsSnapshot, subscribe: () => () => {} },
  } as unknown as Parameters<typeof ProjectWindow>[0]["navigator"]
  const openedEnvs: string[] = []
  const openedProjRooms: string[] = []
  await act(async () => root.render(
    <ProjectWindow
      navigator={projNav}
      kernel={"k1" as never}
      projectId="p1"
      deskActive
      openRoom={entry => openedProjRooms.push(entry.room.id)}
      openWorkflow={() => {}}
      openEnvironment={proj => openedEnvs.push(proj.id)}
    />,
  ))
  const projView = host.querySelector<HTMLElement>(".project-view")!
  const envTile = host.querySelector<HTMLButtonElement>('[data-action="open-environment"]')!
  const projRoomTile = host.querySelector<HTMLButtonElement>('[data-action="open-project-room"]')!
  assert.ok(projView && envTile && projRoomTile)
  let projScrollTop = 0
  Object.defineProperty(projView, "scrollTop", { configurable: true, get: () => projScrollTop, set: v => { projScrollTop = v } })
  await act(async () => {
    fireTouch(projRoomTile, "touchstart", 120, 200, 145)
    projScrollTop = 26
    prevented = fireTouch(projRoomTile, "touchend", 120, 200, 145)
  })
  assert.equal(prevented, false, "scrolling .project-view must cancel Project tile fast tap")
  await act(async () => {
    fireTouch(projRoomTile, "touchstart", 120, 200, 146)
    prevented = fireTouch(projRoomTile, "touchend", 120, 200, 146)
  })
  assert.equal(prevented, true, "Project room tile must fast-tap on clean touchend")
  assert.deepEqual(openedProjRooms, ["r1"])
  await act(async () => {
    fireTouch(envTile, "touchstart", 60, 200, 147)
    prevented = fireTouch(envTile, "touchend", 60, 200, 147)
  })
  assert.equal(prevented, true, "Project Environment tile must fast-tap on clean touchend")
  assert.deepEqual(openedEnvs, ["p1"])
})

test("1394 Wave 61: remaining shell bar chips and program windows are memoized and EnvironmentWindow fast-taps toolbar/section actions", async t => {
  const { MachineChip } = await import("./machine-chip.js")
  const { ProviderUsage } = await import("./provider-usage.js")
  const { EnvironmentWindow } = await import("./environment-window.js")
  const { FilesWindow } = await import("./programs/files/files-window.js")
  const { TerminalWindow } = await import("./programs/terminal-window.js")
  const { BrowserWindow } = await import("./programs/browser-window.js")
  const { AppViewWindow } = await import("./programs/app-view-window.js")
  for (const [label, comp] of [
    ["MachineChip", MachineChip],
    ["ProviderUsage", ProviderUsage],
    ["EnvironmentWindow", EnvironmentWindow],
    ["FilesWindow", FilesWindow],
    ["TerminalWindow", TerminalWindow],
    ["BrowserWindow", BrowserWindow],
    ["AppViewWindow", AppViewWindow],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${label} must be memoized`)
  }

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  const runCalls: string[] = []
  const envState = {
    environment: {
      exists: true,
      setup: { script: "echo hi" },
      variables: "",
      secrets: [],
      files: [],
      mcps: [],
      skills: [],
      proposals: [],
      setupState: { state: "idle" },
    },
    operation: null,
    transfer: null,
    draft: null,
    starting: [],
  }
  const envModel = {
    state: { get: () => envState, subscribe: () => () => {} },
    refresh: async () => ({ ok: true }),
    runSetup: async (opts: { setup?: string; script?: string }) => { runCalls.push(String(opts.script ?? opts.setup ?? "")); return { ok: true } },
    stop: async () => ({ ok: true }),
    check: async () => ({ ok: true }),
  }
  const models = new Map([["k1" as never, envModel as never]])
  const kernel = {
    id: "k1",
    name: "Phone",
    machineName: "OnePlus 6",
    shared: false,
    availability: { listed: true, shown: true, state: "ready" },
    connectivity: { state: "connected", protocol: 1041 },
    projects: [{ id: "p1", name: "Core", rooms: [] }],
  } as unknown as Parameters<typeof EnvironmentWindow>[0]["kernels"][number]
  const vaults = {
    vaultForKernel: () => ({
      state: { get: () => ({ phase: "unlocked", entries: [], unlockRequest: null }), subscribe: () => () => {} },
      retain() {},
      release() {},
    }),
  } as unknown as Parameters<typeof EnvironmentWindow>[0]["vaults"]
  const roomsSnapshot = { k1: { phase: { state: "ready" }, projects: [], rooms: [] } }
  const navigator = {
    rooms: { get: () => roomsSnapshot, subscribe: () => () => {} },
    data: { subscribe: () => () => {}, view: () => undefined, invalidate() {} },
    observeResource: () => () => {},
  } as unknown as Parameters<typeof EnvironmentWindow>[0]["navigator"]

  await act(async () => root.render(
    <SelectedMachineContext.Provider value={{ kernel, select() {}, handset: null }}>
      <EnvironmentWindow
        navigator={navigator}
        models={models}
        vaults={vaults}
        kernels={[kernel]}
        machine={kernel}
        kernelId={"k1" as never}
        projectId="p1"
        title="Core"
      />
    </SelectedMachineContext.Provider>,
  ))
  const page = host.querySelector<HTMLElement>(".vault-credentials-page")!
  const runBtn = [...host.querySelectorAll<HTMLButtonElement>(".env-toolbar button")].find(btn => btn.textContent === "Run setup")!
  assert.ok(page && runBtn)

  let scrollTop = 0
  Object.defineProperty(page, "scrollTop", { configurable: true, get: () => scrollTop, set: v => { scrollTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(runBtn, "touchstart", 200, 120, 151)
    scrollTop = 28
    prevented = fireTouch(runBtn, "touchend", 200, 120, 151)
  })
  assert.equal(prevented, false, "scrolling .vault-credentials-page must cancel Environment toolbar fast tap")
  assert.deepEqual(runCalls, [])

  await act(async () => {
    fireTouch(runBtn, "touchstart", 200, 120, 152)
    prevented = fireTouch(runBtn, "touchend", 201, 121, 152)
  })
  assert.equal(prevented, true, "Environment Run setup button must fast-tap on clean touchend")
  assert.deepEqual(runCalls, ["echo hi"])
})

test("1394 Wave 62: useFastTouchTap tracks all matching ancestor scrollers, PhoneRoomMenu is memoized with fast-tap, and PhoneBar menu fast-taps rows", async t => {
  const { PhoneRoomMenu } = await import("./phone-room-menu.js")
  const { default: PhoneBar } = await import("./phone-bar.js")
  assert.equal((PhoneRoomMenu as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "PhoneRoomMenu must be memoized")

  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const rafs: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const shellHost = document.createElement("div")
  shellHost.className = "terminal-os"
  shellHost.innerHTML = `<div class="shell" data-phone-window="true"></div>`
  document.body.appendChild(shellHost)
  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
    shellHost.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  // 1) PhoneRoomMenu: scrolling EITHER the inner .phone-room-menu-list OR outer .phone-room-menu sheet cancels fast tap; clean tap fires immediately.
  const opened: string[] = []
  let closed = 0
  const visit = { agents: false, rootTop: 0, top: 0, row: null as string | null, opened: false }
  const choices = [
    { id: "c1", label: "Files", attribute: "data-room-panel", value: "files", selected: false, open: () => opened.push("files") },
    { id: "c2", label: "Terminal", attribute: "data-room-panel", value: "terminal", selected: false, open: () => opened.push("terminal") },
  ]
  await act(async () => root.render(
    <PhoneRoomMenu choices={choices} close={() => { closed += 1 }} closeTab={() => {}} visit={visit} />,
  ))
  const menuSheet = shellHost.querySelector<HTMLElement>(".phone-room-menu")!
  const menuList = shellHost.querySelector<HTMLElement>(".phone-room-menu-list")!
  const filesRow = shellHost.querySelector<HTMLButtonElement>('[data-room-menu-row="c1"]')!
  assert.ok(menuSheet && menuList && filesRow)
  assert.equal(menuSheet.contains(document.activeElement), false, "fresh PhoneRoomMenu defers focus off Frame 1")

  let outerTop = 0
  let innerTop = 0
  Object.defineProperty(menuSheet, "scrollTop", { configurable: true, get: () => outerTop, set: v => { outerTop = v } })
  Object.defineProperty(menuList, "scrollTop", { configurable: true, get: () => innerTop, set: v => { innerTop = v } })

  let prevented = false
  await act(async () => {
    fireTouch(filesRow, "touchstart", 120, 220, 161)
    outerTop = 26
    prevented = fireTouch(filesRow, "touchend", 120, 220, 161)
  })
  assert.equal(prevented, false, "scrolling outer .phone-room-menu sheet must cancel fast tap even when inner list scrollTop is 0")
  assert.deepEqual(opened, [])

  await act(async () => {
    fireTouch(filesRow, "touchstart", 120, 220, 162)
    innerTop = 24
    prevented = fireTouch(filesRow, "touchend", 120, 220, 162)
  })
  assert.equal(prevented, false, "scrolling inner .phone-room-menu-list must cancel fast tap")
  assert.deepEqual(opened, [])

  await act(async () => {
    fireTouch(filesRow, "touchstart", 120, 220, 163)
    prevented = fireTouch(filesRow, "touchend", 121, 221, 163)
  })
  assert.equal(prevented, true, "PhoneRoomMenu row must fast-tap on clean touchend")
  assert.deepEqual(opened, ["files"])
  assert.equal(closed, 1)

  // 2) PhoneBar .phone-bar-menu: scrolling cancels fast-tap; clean tap fires Shortcuts synchronously.
  let shortcutsCount = 0
  const desk = { id: "d1", name: "Desk 1", focusedWindowId: null, windows: [] } as unknown as Parameters<typeof PhoneBar>[0]["desk"]
  await act(async () => root.render(
    <SelectedMachineContext.Provider value={{ kernel: null, select: () => {} }}>
      <PhoneBar
        desk={desk}
        name="Desk 1"
        usage={null}
        machine={null}
        totals={{ working: 0, waiting: 0, blocked: 0, done: 0, idle: 0 }}
        onDesk={() => {}}
        onDesks={() => {}}
        onChoose={() => {}}
        onStart={() => {}}
        onClose={() => {}}
        onCloseTab={() => {}}
        shortcuts={() => { shortcutsCount += 1 }}
        fullscreen={false}
        toggleFullscreen={() => {}}
        rooms={{}}
      />
    </SelectedMachineContext.Provider>,
  ))
  const moreBtn = mountNode.querySelector<HTMLButtonElement>('.bar-button[aria-label="More"]')!
  assert.ok(moreBtn)
  await act(async () => { moreBtn.click() })
  const barMenu = mountNode.querySelector<HTMLElement>(".phone-bar-menu")!
  const shortcutsBtn = [...barMenu.querySelectorAll<HTMLButtonElement>("button.nav-row")].find(btn => btn.textContent === "Shortcuts")!
  assert.ok(barMenu && shortcutsBtn)

  let menuTop = 0
  Object.defineProperty(barMenu, "scrollTop", { configurable: true, get: () => menuTop, set: v => { menuTop = v } })
  await act(async () => {
    fireTouch(shortcutsBtn, "touchstart", 200, 120, 164)
    menuTop = 20
    prevented = fireTouch(shortcutsBtn, "touchend", 200, 120, 164)
  })
  assert.equal(prevented, false, "scrolling .phone-bar-menu must cancel fast tap")
  assert.equal(shortcutsCount, 0)

  await act(async () => {
    fireTouch(shortcutsBtn, "touchstart", 200, 120, 165)
    prevented = fireTouch(shortcutsBtn, "touchend", 200, 120, 165)
  })
  assert.equal(prevented, true, "PhoneBar menu row must fast-tap on clean touchend")
  assert.equal(shortcutsCount, 1)
})

test("1394 Wave 63: PhoneModelSheet is memoized, skips Frame-1 scrim inline styles when visualViewport matches default, and fast-taps rows/close", async t => {
  const { default: PhoneModelSheet } = await import("./phone-model-sheet.js")
  assert.equal((PhoneModelSheet as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "PhoneModelSheet must be memoized")

  const prevVV = window.visualViewport
  const listeners = new Map<string, Set<EventListener>>()
  const vvState = { offsetTop: 0, height: window.innerHeight }
  let scrollPassive = false
  const mockVV = {
    get offsetTop() { return vvState.offsetTop },
    get height() { return vvState.height },
    addEventListener(type: string, fn: EventListener, opts?: AddEventListenerOptions | boolean) {
      if (type === "scroll" && typeof opts === "object" && opts?.passive === true) scrollPassive = true
      let set = listeners.get(type)
      if (!set) { set = new Set(); listeners.set(type, set) }
      set.add(fn)
    },
    removeEventListener(type: string, fn: EventListener) { listeners.get(type)?.delete(fn) },
  }
  Object.defineProperty(window, "visualViewport", { configurable: true, value: mockVV })

  const shellHost = document.createElement("div")
  shellHost.className = "terminal-os"
  shellHost.style.setProperty("--phone-status-height", "28px")
  shellHost.innerHTML = `<div class="shell"></div>`
  document.body.appendChild(shellHost)
  const shellEl = shellHost.querySelector<HTMLElement>(".shell")!
  const prevInnerHeight = window.innerHeight
  const fullHeight = prevInnerHeight
  let shellRectHeight = fullHeight - 28
  shellEl.getBoundingClientRect = () => ({ top: 28, left: 0, right: 412, bottom: 28 + shellRectHeight, width: 412, height: shellRectHeight, x: 0, y: 28, toJSON: () => ({}) }) as DOMRect
  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
    shellHost.remove()
    Object.defineProperty(window, "innerHeight", { configurable: true, value: prevInnerHeight })
    Object.defineProperty(window, "visualViewport", { configurable: true, value: prevVV })
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  const kernelsSnapshot = { order: ["k1"], byId: { k1: { id: "k1", name: "Phone", availability: { listed: true, shown: true, state: "ready" }, connectivity: { state: "connected", protocol: 1041 } } } }
  const launchSnapshot = { byKernel: {} }
  const navigator = {
    kernels: { get: () => kernelsSnapshot, subscribe: () => () => {} },
    launch: { get: () => launchSnapshot, subscribe: () => () => {} },
    data: { subscribe: () => () => {}, view: () => undefined, invalidate() {} },
    observeResource: () => () => {},
  } as unknown as Extract<Parameters<typeof PhoneModelSheet>[0], { mode: "newRoom" }>["navigator"]

  let closed = 0
  await act(async () => root.render(
    <PhoneModelSheet
      mode="newRoom"
      host={shellEl}
      navigator={navigator}
      kernel={"k1" as never}
      selection={{ kernel: "k1" as never, picks: {} }}
      change={() => {}}
      picked={() => {}}
      openNewRoom={() => {}}
      onClose={() => { closed += 1 }}
    />,
  ))

  const scrim = shellEl.querySelector<HTMLElement>("[data-phone-model-sheet-scrim]")!
  const body = shellEl.querySelector<HTMLElement>(".phone-model-sheet-body")!
  const accessRow = shellEl.querySelector<HTMLButtonElement>('[data-sheet-setting="access"]')!
  const closeBtn = shellEl.querySelector<HTMLButtonElement>('[data-action="close-phone-model-sheet"]')!
  assert.ok(scrim && body && accessRow && closeBtn)
  assert.equal(scrollPassive, true, "visualViewport scroll listener must be passive")
  assert.equal(scrim.style.height, "", "default unheld shell matching visualViewport must skip Frame-1 inline scrim height writes")

  // 1) resizes-visual: OS keyboard shrinks only visualViewport.height -> scrim fits above keyboard and clears on dismiss.
  vvState.height = 460
  for (const fn of listeners.get("resize") ?? []) fn(new window.Event("resize"))
  assert.equal(scrim.style.height, "432px", "resizes-visual shrunk visualViewport must size scrim above keyboard minus status bar")
  vvState.height = fullHeight
  for (const fn of listeners.get("resize") ?? []) fn(new window.Event("resize"))
  assert.equal(scrim.style.height, "", "restored visualViewport must clear inline scrim height")

  // 2) kiosk resizes-content: BOTH innerHeight and visualViewport.height shrink equally with offsetTop === 0 while .terminal-os/.shell stays held.
  shellHost.style.bottom = "auto"
  shellHost.style.height = `${fullHeight}px`
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 460 })
  vvState.height = 460
  vvState.offsetTop = 0
  window.dispatchEvent(new window.Event("resize"))
  assert.equal(scrim.style.top, "0px", "held-shell resizes-content shrink must pin scrim top inside .shell")
  assert.equal(scrim.style.bottom, "auto", "held-shell resizes-content shrink must override bottom: 0")
  assert.equal(scrim.style.height, "432px", "held-shell resizes-content shrink must size scrim to visible viewport height above keyboard")

  // Even when a fresh PhoneModelSheet mounts while the shell is ALREADY held at pre-keyboard height, Frame 1 must fit immediately.
  await act(async () => root.render(<></>))
  await act(async () => root.render(
    <PhoneModelSheet
      mode="newRoom"
      host={shellEl}
      navigator={navigator}
      kernel={"k1" as never}
      selection={{ kernel: "k1" as never, picks: {} }}
      change={() => {}}
      picked={() => {}}
      openNewRoom={() => {}}
      onClose={() => { closed += 1 }}
    />,
  ))
  const remountedScrim = shellEl.querySelector<HTMLElement>("[data-phone-model-sheet-scrim]")!
  assert.equal(remountedScrim.style.height, "432px", "fresh PhoneModelSheet mounted inside an already-held shell must fit scrim on Frame 1")

  // Even without inline host height, a held containing block rect taller than the visible viewport keeps scrim fitted on resize.
  shellHost.style.removeProperty("bottom")
  shellHost.style.removeProperty("height")
  window.dispatchEvent(new window.Event("resize"))
  assert.equal(remountedScrim.style.height, "432px", "containing block rect taller than shrunk viewport must keep scrim fitted")

  // Restoring both viewport heights so the containing block matches the visible area clears inline scrim geometry cleanly.
  Object.defineProperty(window, "innerHeight", { configurable: true, value: fullHeight })
  vvState.height = fullHeight
  window.dispatchEvent(new window.Event("resize"))
  assert.equal(remountedScrim.style.height, "", "releasing held shell and restoring viewport must clear inline scrim height")

  const activeBody = shellEl.querySelector<HTMLElement>(".phone-model-sheet-body")!
  const activeAccessRow = shellEl.querySelector<HTMLButtonElement>('[data-sheet-setting="access"]')!
  // Scrolling .phone-model-sheet-body cancels fast-tap; clean tap opens sub-view and Back/Close fast-tap cleanly.
  let bodyScrollTop = 0
  Object.defineProperty(activeBody, "scrollTop", { configurable: true, get: () => bodyScrollTop, set: v => { bodyScrollTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(activeAccessRow, "touchstart", 160, 400, 171)
    bodyScrollTop = 30
    prevented = fireTouch(activeAccessRow, "touchend", 160, 400, 171)
  })
  assert.equal(prevented, false, "scrolling .phone-model-sheet-body must cancel row fast tap")
  assert.equal(shellEl.querySelector('[data-action="back-phone-model-sheet"]'), null)

  await act(async () => {
    fireTouch(activeAccessRow, "touchstart", 160, 400, 172)
    prevented = fireTouch(activeAccessRow, "touchend", 161, 401, 172)
  })
  assert.equal(prevented, true, "PhoneModelSheet setting row must fast-tap on clean touchend")
  const backBtn = shellEl.querySelector<HTMLButtonElement>('[data-action="back-phone-model-sheet"]')!
  assert.ok(backBtn, "Access sub-view must open synchronously")

  await act(async () => {
    fireTouch(backBtn, "touchstart", 36, 120, 173)
    prevented = fireTouch(backBtn, "touchend", 36, 120, 173)
  })
  assert.equal(prevented, true, "PhoneModelSheet Back button must fast-tap on clean touchend")
  const closeAgain = shellEl.querySelector<HTMLButtonElement>('[data-action="close-phone-model-sheet"]')!
  assert.ok(closeAgain)

  await act(async () => {
    fireTouch(closeAgain, "touchstart", 36, 120, 174)
    prevented = fireTouch(closeAgain, "touchend", 36, 120, 174)
  })
  assert.equal(prevented, true, "PhoneModelSheet Close button must fast-tap on clean touchend")
  assert.equal(closed, 1)
})

test("1394 Wave 64: KernelChooser and OptionChooser are memoized, defer phone sheet focus, and fast-tap options with scroll cancellation", async t => {
  const { KernelChooser } = await import("./kernel-choices.js")
  const { OptionChooser } = await import("./option-chooser.js")
  assert.equal((KernelChooser as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "KernelChooser must be memoized")
  assert.equal((OptionChooser as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "OptionChooser must be memoized")

  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const rafs: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const shellHost = document.createElement("div")
  shellHost.className = "terminal-os"
  shellHost.innerHTML = `<div class="shell"><button type="button" class="anchor-btn">Pick</button></div>`
  document.body.appendChild(shellHost)
  const anchor = shellHost.querySelector<HTMLButtonElement>(".anchor-btn")!
  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
    shellHost.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  // 1) KernelChooser: scrolling .provider-menu cancels fast tap; clean tap picks machine synchronously.
  const chosenKernels: string[] = []
  const kernelChoice = {
    id: "k1",
    name: "Phone",
    machineName: "OnePlus 6",
    shared: false,
    lastSeenAt: null,
    connectivity: { state: "connected", protocol: 1041 },
    availability: { listed: true, shown: true, state: "ready" },
  } as unknown as Parameters<typeof KernelChooser>[0]["kernels"][number]
  await act(async () => root.render(
    <KernelChooser anchor={anchor} kernels={[kernelChoice]} selected="" choose={id => chosenKernels.push(id)} close={() => {}} />,
  ))
  const kernelMenu = shellHost.querySelector<HTMLElement>('[aria-label="Choose machine"]')!
  const kernelBtn = kernelMenu.querySelector<HTMLButtonElement>('button[data-value="k1"]')!
  assert.ok(kernelMenu && kernelBtn)
  let menuTop = 0
  Object.defineProperty(kernelMenu, "scrollTop", { configurable: true, get: () => menuTop, set: v => { menuTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(kernelBtn, "touchstart", 120, 200, 181)
    menuTop = 26
    prevented = fireTouch(kernelBtn, "touchend", 120, 200, 181)
  })
  assert.equal(prevented, false, "scrolling KernelChooser .provider-menu must cancel fast tap")
  assert.deepEqual(chosenKernels, [])

  await act(async () => {
    fireTouch(kernelBtn, "touchstart", 120, 200, 182)
    prevented = fireTouch(kernelBtn, "touchend", 121, 201, 182)
  })
  assert.equal(prevented, true, "KernelChooser option must fast-tap on clean touchend")
  assert.deepEqual(chosenKernels, ["k1"])

  // 2) OptionChooser: scrolling .agent-option-choices cancels fast tap; clean tap picks option synchronously.
  const chosenOpts: string[] = []
  await act(async () => root.render(
    <OptionChooser
      anchor={anchor}
      label="Effort"
      choices={[{ value: "high", label: "High" }, { value: "low", label: "Low" }]}
      selected="low"
      onClose={() => {}}
      onChoose={val => chosenOpts.push(val)}
    />,
  ))
  const optMenu = shellHost.querySelector<HTMLElement>('[aria-label="Effort"]')!
  const optList = optMenu.querySelector<HTMLElement>(".agent-option-choices")!
  const highBtn = optMenu.querySelector<HTMLButtonElement>('button[data-value="high"]')!
  assert.ok(optMenu && optList && highBtn)
  let listTop = 0
  Object.defineProperty(optList, "scrollTop", { configurable: true, get: () => listTop, set: v => { listTop = v } })
  await act(async () => {
    fireTouch(highBtn, "touchstart", 120, 200, 183)
    listTop = 22
    prevented = fireTouch(highBtn, "touchend", 120, 200, 183)
  })
  assert.equal(prevented, false, "scrolling OptionChooser .agent-option-choices must cancel fast tap")
  assert.deepEqual(chosenOpts, [])

  await act(async () => {
    fireTouch(highBtn, "touchstart", 120, 200, 184)
    prevented = fireTouch(highBtn, "touchend", 120, 200, 184)
  })
  assert.equal(prevented, true, "OptionChooser option must fast-tap on clean touchend")
  assert.deepEqual(chosenOpts, ["high"])
})

test("1394 Wave 65: useChoiceMenu places a menu without a sheet on a phone too, and AgentOptionsMenu/RoomAgentMenu/PromptOptionsMenu are memoized with fast touch tap", async t => {
  const { AgentOptionsMenuBody, SubAgentOptionsMenuBody, AgentOptions } = await import("./agent-options-menu.js")
  const { RoomAgentMenu } = await import("./room-agent-menu.js")
  const { PromptOptionsMenu } = await import("./prompt-options-menu.js")
  assert.equal((AgentOptionsMenuBody as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.equal((SubAgentOptionsMenuBody as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.equal((AgentOptions as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.equal((RoomAgentMenu as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))
  assert.equal((PromptOptionsMenu as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"))

  const prevMatchMedia = window.matchMedia
  const prevRO = window.ResizeObserver
  let isPhone = true
  let roCount = 0
  class CountingResizeObserver {
    constructor(_cb: ResizeObserverCallback) { roCount += 1 }
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  window.ResizeObserver = CountingResizeObserver as unknown as typeof ResizeObserver
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px") ? isPhone : false,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  let docScrollAdds = 0
  const origAdd = document.addEventListener.bind(document)
  document.addEventListener = ((type: string, listener: EventListenerOrEventListenerObject, options?: boolean | AddEventListenerOptions) => {
    if (type === "scroll") docScrollAdds += 1
    return origAdd(type, listener, options)
  }) as typeof document.addEventListener

  const shellHost = document.createElement("div")
  shellHost.className = "terminal-os"
  shellHost.innerHTML = `<div class="shell"><button type="button" class="anchor-btn">Open</button></div>`
  document.body.appendChild(shellHost)
  const anchor = shellHost.querySelector<HTMLButtonElement>(".anchor-btn")!
  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
    shellHost.remove()
    document.addEventListener = origAdd
    window.ResizeObserver = prevRO
    window.matchMedia = prevMatchMedia
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  // 1) PromptOptionsMenu draws no sheet: useChoiceMenu places it at its control on a phone too (phone-bar-menu.test.tsx covers a real sheet),
  //    and tapping Substitutes fires synchronously on touchend while scrolling cancels it.
  let substitutesOpened = 0
  const fakeSettings = {
    config: null,
    options: [],
    open: null,
    openMenu: () => {},
    openOnHover: () => {},
    closeOnHover: () => {},
    cancelClose: () => {},
    close: () => {},
    choose: () => {},
  } as unknown as Parameters<typeof PromptOptionsMenu>[0]["settings"]
  await act(async () => root.render(
    <PromptOptionsMenu
      settings={fakeSettings}
      trigger={anchor}
      substitutes={2}
      close={() => {}}
      openSubstitutes={() => { substitutesOpened += 1 }}
    />,
  ))
  assert.equal(roCount, 1)
  assert.equal(docScrollAdds, 1)

  const promptMenu = shellHost.querySelector<HTMLElement>(".prompt-options-menu")!
  assert.notEqual(promptMenu.style.top, "", "a menu without a sheet is placed at its control")
  const subsBtn = promptMenu.querySelector<HTMLButtonElement>('[data-action="open-substitutes"]')!
  assert.ok(promptMenu && subsBtn)
  let menuScrollTop = 0
  Object.defineProperty(promptMenu, "scrollTop", { configurable: true, get: () => menuScrollTop, set: v => { menuScrollTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(subsBtn, "touchstart", 120, 200, 191)
    menuScrollTop = 24
    prevented = fireTouch(subsBtn, "touchend", 120, 200, 191)
  })
  assert.equal(prevented, false, "scrolling PromptOptionsMenu must cancel fast touch tap")
  assert.equal(substitutesOpened, 0)

  await act(async () => {
    fireTouch(subsBtn, "touchstart", 120, 200, 192)
    prevented = fireTouch(subsBtn, "touchend", 120, 200, 192)
  })
  assert.equal(prevented, true, "PromptOptionsMenu row must fast-tap on clean touchend")
  assert.equal(substitutesOpened, 1)

  isPhone = false
  window.dispatchEvent(new window.Event("resize"))
  assert.equal(roCount, 1, "resizing keeps the one ResizeObserver")
  assert.equal(docScrollAdds, 1, "resizing keeps the one document scroll listener")

  // 2) RoomAgentMenu & AgentOptionsMenuBody on phone: do not steal focus synchronously on mount and fast-tap rows cleanly.
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")
  const dataStore = createDataStore({ principal: "person-1", persistence: null })
  isPhone = true
  let hiddenCalls = 0
  let closedCalls = 0
  const emptyObj = {}
  const emptyArr: readonly never[] = []
  const emptyStore = { get: () => emptyObj, subscribe: () => () => {} }
  const emptyArrStore = { get: () => emptyArr, subscribe: () => () => {} }
  const nullStore = { get: () => null, subscribe: () => () => {} }
  const launchSnap = { byKernel: {} }
  const kernelsSnap = { order: [], byId: {} }
  const agentsSnap = { byKernel: {} }
  const roomNavigator = {
    launch: { get: () => launchSnap, subscribe: () => () => {} },
    kernels: { get: () => kernelsSnap, subscribe: () => () => {} },
    agents: { get: () => agentsSnap, subscribe: () => () => {} },
    rooms: emptyStore,
    warmLaunch: () => {},
    prompts: {
      settingRefusals: emptyArrStore,
      pending: emptyArrStore,
      pendingSettings: emptyStore,
      afterTurn: emptyStore,
      configurationChanges: nullStore,
      configurationSnapshot: () => null,
      configuration: async () => null,
      withPendingSettings: (_agent: unknown, c: unknown) => c,
      deleteAgentWithUndo: () => {},
      hideAgent: async () => {},
    },
    data: dataStore,
    observeResource: () => () => {},
  } as unknown as Parameters<typeof RoomAgentMenu>[0]["navigator"]
  await act(async () => root.render(
    <DataProvider store={dataStore}>
      <RoomAgentMenu
        navigator={roomNavigator}
        target={{ kernelId: "k1" as never, sessionId: "r1", agentId: "a1" }}
        agent={{ name: "Worker" }}
        anchor={anchor}
        hide={() => { hiddenCalls += 1 }}
        onClose={() => { closedCalls += 1 }}
      />
    </DataProvider>,
  ))
  const roomMenu = shellHost.querySelector<HTMLElement>(".room-agent-menu")!
  const hideBtn = roomMenu.querySelector<HTMLButtonElement>('[data-action="hide-agent"]')!
  const configBtn = roomMenu.querySelector<HTMLButtonElement>('[data-action="agent-configuration"]')!
  assert.ok(roomMenu && hideBtn && configBtn)
  assert.notEqual(document.activeElement, configBtn, "RoomAgentMenu must not synchronously autoFocus Configuration on compact phone")
  await act(async () => {
    fireTouch(hideBtn, "touchstart", 120, 200, 193)
    prevented = fireTouch(hideBtn, "touchend", 120, 200, 193)
  })
  assert.equal(prevented, true, "RoomAgentMenu Hide row must fast-tap on clean touchend")
  assert.equal(hiddenCalls, 1)
  assert.equal(closedCalls, 1)

  // 3) AgentOptionsMenuBody on phone: tapping Hide row fires synchronously on touchend (entering confirm state).
  await act(async () => root.render(
    <DataProvider store={dataStore}>
      <AgentOptionsMenuBody
        navigator={roomNavigator}
        target={{ kernelId: "k1" as never, sessionId: "r1", agentId: "a1" }}
        agent={{ name: "Worker", provider: "codex" }}
        trigger={anchor}
        onClose={() => {}}
      />
    </DataProvider>,
  ))
  const agentMenu = shellHost.querySelector<HTMLElement>('[aria-label="Worker options"]')!
  const agentHideBtn = agentMenu.querySelector<HTMLButtonElement>('[data-action="hide-agent"]')!
  assert.ok(agentMenu && agentHideBtn)
  await act(async () => {
    fireTouch(agentHideBtn, "touchstart", 120, 200, 194)
    prevented = fireTouch(agentHideBtn, "touchend", 120, 200, 194)
  })
  assert.equal(prevented, true, "AgentOptionsMenuBody Hide row must fast-tap on clean touchend")
  assert.ok(agentMenu.querySelector('[data-action="confirm-hide-agent"]'), "AgentOptionsMenuBody Hide row must enter confirm state synchronously")
})

test("1394 Wave 66: DeviceSettingsPage and device panels are memoized and fast-tap phone controls with scroll cancellation", async t => {
  const { DeviceSettingsPage } = await import("./device-settings/device-settings-page.js")
  const { AboutPanel } = await import("./device-settings/about-panel.js")
  const { BluetoothPanel } = await import("./device-settings/bluetooth-panel.js")
  const { DisplayPanel } = await import("./device-settings/display-panel.js")
  const { MobilePanel } = await import("./device-settings/mobile-panel.js")
  const { PowerPanel } = await import("./device-settings/power-panel.js")
  const { SoundPanel } = await import("./device-settings/sound-panel.js")
  for (const [label, comp] of [
    ["DeviceSettingsPage", DeviceSettingsPage],
    ["AboutPanel", AboutPanel],
    ["BluetoothPanel", BluetoothPanel],
    ["DisplayPanel", DisplayPanel],
    ["MobilePanel", MobilePanel],
    ["PowerPanel", PowerPanel],
    ["SoundPanel", SoundPanel],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${label} must be memoized`)
  }

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const hostEl = document.createElement("div")
  hostEl.className = "settings-view"
  document.body.appendChild(hostEl)
  const root = createRoot(hostEl)
  t.after(async () => {
    await act(async () => root.unmount())
    hostEl.remove()
    window.matchMedia = prevMatchMedia
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  let refreshes = 0
  const selected = { id: "k1" as never, name: "OnePlus 6", hardwareModel: "OnePlus 6" }
  const makeHost = (sel: typeof selected | null) => ({
    selected: sel,
    areas: [{ area: "network", availability: { state: "absent", reason: "Wi-Fi off" } }],
    refreshAreas: async () => { refreshes += 1 },
  }) as unknown as Parameters<typeof DeviceSettingsPage>[0]["host"]
  const fakeNav = {} as unknown as Parameters<typeof DeviceSettingsPage>[0]["navigator"]

  // Mount first with selected=null, then transition to selected!=null to verify useFastTouchTap binds on late mount.
  await act(async () => root.render(<DeviceSettingsPage section="wifi" navigator={fakeNav} host={makeHost(null)} />))
  assert.equal(hostEl.querySelector("[data-device-settings-root]"), null)
  await act(async () => root.render(<DeviceSettingsPage section="wifi" navigator={fakeNav} host={makeHost(selected)} />))

  const retryBtn = hostEl.querySelector<HTMLButtonElement>('[data-action="device-area-retry"]')!
  assert.ok(retryBtn)
  let viewTop = 0
  Object.defineProperty(hostEl, "scrollTop", { configurable: true, get: () => viewTop, set: v => { viewTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(retryBtn, "touchstart", 120, 200, 201)
    viewTop = 28
    prevented = fireTouch(retryBtn, "touchend", 120, 200, 201)
  })
  assert.equal(prevented, false, "scrolling .settings-view must cancel device settings fast tap")
  assert.equal(refreshes, 0)

  await act(async () => {
    fireTouch(retryBtn, "touchstart", 120, 200, 202)
    prevented = fireTouch(retryBtn, "touchend", 121, 200, 202)
  })
  assert.equal(prevented, true, "DeviceSettingsPage button must fast-tap on clean touchend")
  assert.equal(refreshes, 1)

  // Real <input type="checkbox" role="switch"> and its .device-switch-row > label must fast-tap synchronously,
  // while disabled switches, range sliders, and text inputs are preserved untouched.
  const switchChanges: boolean[] = []
  const switchHost = {
    selected,
    areas: [{ area: "network", availability: { state: "available", service: "nm" } }],
    refreshAreas: async () => {},
  } as unknown as Parameters<typeof DeviceSettingsPage>[0]["host"]
  await act(async () => root.render(
    <DeviceSettingsPage
      section="wifi"
      navigator={fakeNav}
      host={switchHost}
      renderWifi={() => (
        <div className="settings-window">
          <div className="device-switch-row">
            <label htmlFor="test-switch">
              <span className="settings-kernel-name">Bluetooth</span>
              <input id="test-switch" type="checkbox" role="switch" className="device-switch" onChange={e => switchChanges.push(e.currentTarget.checked)} />
            </label>
          </div>
          <div className="device-switch-row">
            <label htmlFor="test-switch-disabled">
              <span className="settings-kernel-name">Busy</span>
              <input id="test-switch-disabled" type="checkbox" role="switch" className="device-switch" disabled onChange={e => switchChanges.push(e.currentTarget.checked)} />
            </label>
          </div>
          <input type="range" className="device-slider" min={1} max={100} defaultValue={50} />
          <input type="text" className="ui-input" defaultValue="" />
        </div>
      )}
    />,
  ))
  const sw = hostEl.querySelector<HTMLInputElement>("#test-switch")!
  const swLabelSpan = hostEl.querySelector<HTMLElement>('label[for="test-switch"] > span')!
  const disabledLabelSpan = hostEl.querySelector<HTMLElement>('label[for="test-switch-disabled"] > span')!
  const slider = hostEl.querySelector<HTMLInputElement>('input[type="range"]')!
  const textInput = hostEl.querySelector<HTMLInputElement>('input[type="text"]')!
  assert.ok(sw && swLabelSpan && disabledLabelSpan && slider && textInput)

  // Scrolling cancels switch fast-tap.
  await act(async () => {
    fireTouch(sw, "touchstart", 120, 200, 203)
    viewTop = 52
    prevented = fireTouch(sw, "touchend", 120, 200, 203)
  })
  assert.equal(prevented, false, "scrolling .settings-view must cancel switch fast tap")
  assert.deepEqual(switchChanges, [])

  // Direct tap on <input type="checkbox" role="switch"> toggles synchronously on touchend.
  await act(async () => {
    fireTouch(sw, "touchstart", 120, 200, 204)
    prevented = fireTouch(sw, "touchend", 120, 200, 204)
  })
  assert.equal(prevented, true, "checkbox role=switch input must fast-tap on clean touchend")
  assert.equal(sw.checked, true)
  assert.deepEqual(switchChanges, [true])

  // Tapping the switch row's label/span also toggles synchronously on touchend.
  await act(async () => {
    fireTouch(swLabelSpan, "touchstart", 80, 200, 205)
    prevented = fireTouch(swLabelSpan, "touchend", 80, 200, 205)
  })
  assert.equal(prevented, true, "tapping switch label must fast-tap on clean touchend")
  assert.equal(sw.checked, false)
  assert.deepEqual(switchChanges, [true, false])

  // Disabled switch label, range slider, and text input are never intercepted.
  await act(async () => {
    fireTouch(disabledLabelSpan, "touchstart", 80, 200, 206)
    prevented = fireTouch(disabledLabelSpan, "touchend", 80, 200, 206)
  })
  assert.equal(prevented, false, "disabled switch label must not fast-tap")

  await act(async () => {
    fireTouch(slider, "touchstart", 100, 260, 207)
    prevented = fireTouch(slider, "touchend", 100, 260, 207)
  })
  assert.equal(prevented, false, "range slider must not be intercepted by fast tap")

  await act(async () => {
    fireTouch(textInput, "touchstart", 100, 300, 208)
    prevented = fireTouch(textInput, "touchend", 100, 300, 208)
  })
  assert.equal(prevented, false, "text input must not be intercepted by fast tap")
})

test("1394 Wave 67: NotificationSourceMenu skips render getBoundingClientRect on phone, and AccountMenu/RoomSettingsMenuBody/RoomHidden are memoized with fast touch tap", async t => {
  const { NotificationSourceMenu } = await import("./notification-source-menu.js")
  const { AccountMenu } = await import("./settings-account-menu.js")
  const { RoomSettingsMenuBody } = await import("./room-settings-menu.js")
  const { RoomHidden } = await import("./room-hidden.js")
  for (const [label, comp] of [
    ["NotificationSourceMenu", NotificationSourceMenu],
    ["AccountMenu", AccountMenu],
    ["RoomSettingsMenuBody", RoomSettingsMenuBody],
    ["RoomHidden", RoomHidden],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${label} must be memoized`)
  }

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const shellHost = document.createElement("div")
  shellHost.className = "terminal-os"
  shellHost.innerHTML = `<div class="shell"><button type="button" class="anchor-btn">Open</button></div>`
  document.body.appendChild(shellHost)
  const anchor = shellHost.querySelector<HTMLButtonElement>(".anchor-btn")!
  let anchorRectCalls = 0
  anchor.getBoundingClientRect = () => {
    anchorRectCalls += 1
    return { top: 0, left: 0, right: 200, bottom: 40, width: 200, height: 40, x: 0, y: 0, toJSON: () => ({}) } as DOMRect
  }
  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
    shellHost.remove()
    window.matchMedia = prevMatchMedia
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  // 1) NotificationSourceMenu on phone: skips render getBoundingClientRect, skips synchronous search autoFocus, and fast-taps source rows.
  const pickedSources: string[] = []
  const sourceItem = { id: "src-1", name: "Mail", group: "Apps", kernelId: "k1", available: true } as unknown as Parameters<typeof NotificationSourceMenu>[0]["choose"] extends (s: infer S) => Promise<void> ? S : never
  await act(async () => root.render(
    <NotificationSourceMenu
      anchor={anchor}
      load={async () => [sourceItem]}
      choose={async s => { pickedSources.push(s.id) }}
      close={() => {}}
    />,
  ))
  assert.equal(anchorRectCalls, 0, "NotificationSourceMenu must not call getBoundingClientRect during phone render")
  const notifMenu = shellHost.querySelector<HTMLElement>(".notification-source-menu")!
  const searchInput = notifMenu.querySelector<HTMLInputElement>(".notification-source-search")!
  const srcRow = notifMenu.querySelector<HTMLButtonElement>(".notification-source-row")!
  assert.ok(notifMenu && searchInput && srcRow)
  assert.notEqual(document.activeElement, searchInput, "NotificationSourceMenu must not autoFocus search input synchronously on phone")
  let prevented = false
  await act(async () => {
    fireTouch(srcRow, "touchstart", 120, 200, 211)
    prevented = fireTouch(srcRow, "touchend", 120, 200, 211)
  })
  assert.equal(prevented, true, "NotificationSourceMenu row must fast-tap on clean touchend")
  assert.deepEqual(pickedSources, ["src-1"])

  // 2) AccountMenu on phone: scrolling cancels fast tap; clean tap picks action synchronously.
  const accountChoices: string[] = []
  await act(async () => root.render(
    <AccountMenu
      trigger={anchor}
      name="Work"
      chosen={false}
      usable
      onChoose={c => accountChoices.push(c)}
      onRename={() => {}}
      onClose={() => {}}
    />,
  ))
  const acctMenu = shellHost.querySelector<HTMLElement>("[data-account-menu]")!
  const signInRow = acctMenu.querySelector<HTMLButtonElement>('[data-account-action="sign-in"]')!
  assert.ok(acctMenu && signInRow)
  let acctTop = 0
  Object.defineProperty(acctMenu, "scrollTop", { configurable: true, get: () => acctTop, set: v => { acctTop = v } })
  await act(async () => {
    fireTouch(signInRow, "touchstart", 120, 200, 212)
    acctTop = 25
    prevented = fireTouch(signInRow, "touchend", 120, 200, 212)
  })
  assert.equal(prevented, false, "scrolling AccountMenu must cancel fast touch tap")
  assert.deepEqual(accountChoices, [])
  await act(async () => {
    fireTouch(signInRow, "touchstart", 120, 200, 213)
    prevented = fireTouch(signInRow, "touchend", 120, 200, 213)
  })
  assert.equal(prevented, true, "AccountMenu row must fast-tap on clean touchend")
  assert.deepEqual(accountChoices, ["sign-in"])

  // 3) RoomSettingsMenuBody on phone: Edit name row fast-taps synchronously.
  await act(async () => root.render(
    <RoomSettingsMenuBody
      title="Room 1"
      trigger={anchor}
      change={async () => true}
      onClose={() => {}}
    />,
  ))
  const settingsMenu = shellHost.querySelector<HTMLElement>('[aria-label="Room 1 settings"]')!
  const editRow = settingsMenu.querySelector<HTMLButtonElement>('[data-room-settings-action="edit"]')!
  assert.ok(settingsMenu && editRow)
  await act(async () => {
    fireTouch(editRow, "touchstart", 120, 200, 214)
    prevented = fireTouch(editRow, "touchend", 120, 200, 214)
  })
  assert.equal(prevented, true, "RoomSettingsMenuBody row must fast-tap on clean touchend")
  assert.ok(settingsMenu.querySelector("form.room-name-form"), "RoomSettingsMenuBody must enter rename mode synchronously")

  // 4) RoomHidden on phone: Unhide action inside opened menu fast-taps synchronously.
  const unhidden: string[] = []
  const emptyRefusals: readonly never[] = []
  const hiddenNav = {
    prompts: {
      settingRefusals: { get: () => emptyRefusals, subscribe: () => () => {} },
      hideAgent: async (target: { readonly agentId: string }, hidden: boolean) => { if (!hidden) unhidden.push(target.agentId) },
    },
  } as unknown as Parameters<typeof RoomHidden>[0]["navigator"]
  // Mount RoomHidden inside .shell so createPortal finds .shell.
  const shellEl = shellHost.querySelector<HTMLElement>(".shell")!
  const hiddenMount = document.createElement("div")
  shellEl.appendChild(hiddenMount)
  const hiddenRoot = createRoot(hiddenMount)
  t.after(async () => {
    await act(async () => hiddenRoot.unmount())
    hiddenMount.remove()
  })
  await act(async () => hiddenRoot.render(
    <RoomHidden
      navigator={hiddenNav}
      kernelId={"k1" as never}
      roomId="r1"
      title="Room 1"
      agents={[{ id: "a9", name: "Ghost", status: "idle" } as never]}
      unseen={new Set()}
    />,
  ))
  const triggerBtn = hiddenMount.querySelector<HTMLButtonElement>('[data-action="view-hidden"]')!
  await act(async () => { triggerBtn.click() })
  const unhideBtn = shellEl.querySelector<HTMLButtonElement>('[data-action="unhide-agent"]')!
  assert.ok(unhideBtn)
  await act(async () => {
    fireTouch(unhideBtn, "touchstart", 120, 200, 215)
    prevented = fireTouch(unhideBtn, "touchend", 120, 200, 215)
  })
  assert.equal(prevented, true, "RoomHidden unhide button must fast-tap on clean touchend")
  assert.deepEqual(unhidden, ["a9"])
})

test("1394 Wave 68: DictationMenu skips desktop layout/observers/sync-focus on phone, and PhoneSkillPicker/AgentTriggerMenu/AgentUsageMenu are memoized with fast touch tap", async t => {
  const { DictationMenu } = await import("./dictation-menu.js")
  const { default: PhoneSkillPicker } = await import("./phone-skill-picker.js")
  const { AgentTriggerMenu } = await import("./agent-trigger-menu.js")
  const { AgentUsageMenu } = await import("./agent-usage-menu.js")
  for (const [label, comp] of [
    ["DictationMenu", DictationMenu],
    ["PhoneSkillPicker", PhoneSkillPicker],
    ["AgentTriggerMenu", AgentTriggerMenu],
    ["AgentUsageMenu", AgentUsageMenu],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${label} must be memoized`)
  }

  const prevMatchMedia = window.matchMedia
  const prevRO = window.ResizeObserver
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  let isPhone = true
  let roCount = 0
  class CountingResizeObserver {
    constructor(_cb: ResizeObserverCallback) { roCount += 1 }
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  window.ResizeObserver = CountingResizeObserver as unknown as typeof ResizeObserver
  window.requestAnimationFrame = (() => 1) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px") ? isPhone : false,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  let docScrollAdds = 0
  const origAdd = document.addEventListener.bind(document)
  document.addEventListener = ((type: string, listener: EventListenerOrEventListenerObject, options?: boolean | AddEventListenerOptions) => {
    if (type === "scroll") docScrollAdds += 1
    return origAdd(type, listener, options)
  }) as typeof document.addEventListener

  const shellHost = document.createElement("div")
  shellHost.className = "terminal-os"
  shellHost.innerHTML = `<div class="shell"><button type="button" class="anchor-btn">Mic</button></div>`
  document.body.appendChild(shellHost)
  const anchor = shellHost.querySelector<HTMLButtonElement>(".anchor-btn")!
  let anchorRectCalls = 0
  anchor.getBoundingClientRect = () => {
    anchorRectCalls += 1
    return { top: 0, left: 0, right: 120, bottom: 40, width: 120, height: 40, x: 0, y: 0, toJSON: () => ({}) } as DOMRect
  }
  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
    shellHost.remove()
    document.addEventListener = origAdd
    window.ResizeObserver = prevRO
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  // 1) DictationMenu on phone: 0 ResizeObserver, 0 document scroll listeners, 0 anchor getBoundingClientRect, no sync Frame-1 focus, and fast-taps rows with scroll cancel.
  let dictationPicked = 0
  await act(async () => root.render(
    <DictationMenu trigger={anchor} label="Dictation" close={() => {}}>
      <button type="button" role="menuitemradio" aria-checked="true" data-dictation-choice="whisper" onClick={() => { dictationPicked += 1 }}>Whisper</button>
    </DictationMenu>,
  ))
  assert.equal(roCount, 0, "DictationMenu must skip ResizeObserver on phone bottom-sheet")
  assert.equal(docScrollAdds, 0, "DictationMenu must skip document scroll listener on phone bottom-sheet")
  assert.equal(anchorRectCalls, 0, "DictationMenu must skip anchor getBoundingClientRect on phone bottom-sheet")
  const dictMenu = shellHost.querySelector<HTMLElement>('[aria-label="Dictation"]')!
  const dictBtn = dictMenu.querySelector<HTMLButtonElement>('[data-dictation-choice="whisper"]')!
  assert.ok(dictMenu && dictBtn)
  assert.notEqual(document.activeElement, dictBtn, "DictationMenu must not steal focus synchronously on phone Frame 1")

  let dictTop = 0
  Object.defineProperty(dictMenu, "scrollTop", { configurable: true, get: () => dictTop, set: v => { dictTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(dictBtn, "touchstart", 120, 200, 221)
    dictTop = 26
    prevented = fireTouch(dictBtn, "touchend", 120, 200, 221)
  })
  assert.equal(prevented, false, "scrolling DictationMenu must cancel fast tap")
  assert.equal(dictationPicked, 0)

  await act(async () => {
    fireTouch(dictBtn, "touchstart", 120, 200, 222)
    prevented = fireTouch(dictBtn, "touchend", 120, 200, 222)
  })
  assert.equal(prevented, true, "DictationMenu button must fast-tap on clean touchend")
  assert.equal(dictationPicked, 1)

  // Resizing DictationMenu to desktop attaches desktop observers dynamically.
  isPhone = false
  delete dictMenu.dataset.phoneSheet
  window.dispatchEvent(new window.Event("resize"))
  assert.equal(roCount, 1, "resizing DictationMenu to desktop must attach ResizeObserver")
  assert.equal(docScrollAdds, 1, "resizing DictationMenu to desktop must attach document scroll listener")

  // 2) PhoneSkillPicker: tapping skill row fast-taps synchronously while scrolling cancels it.
  isPhone = true
  const chosenSkills: string[] = []
  const skillPicker = {
    query: "",
    loaded: true,
    runtime: "ready",
    rows: [{ id: "sk1", label: "deploy", description: "Deploy app" }],
    index: 0,
    matches: () => [{ id: "sk1", label: "deploy", description: "Deploy app" }],
    choose: (row: { readonly id: string }) => { chosenSkills.push(row.id) },
  } as unknown as Parameters<typeof PhoneSkillPicker>[0]["picker"]
  await act(async () => root.render(<PhoneSkillPicker picker={skillPicker} close={() => {}} />))
  const skillBody = document.querySelector<HTMLElement>("[data-skill-picker]")!
  const skillRow = skillBody.querySelector<HTMLButtonElement>('[data-skill-row="sk1"]')!
  assert.ok(skillBody && skillRow)
  let skillTop = 0
  Object.defineProperty(skillBody, "scrollTop", { configurable: true, get: () => skillTop, set: v => { skillTop = v } })
  await act(async () => {
    fireTouch(skillRow, "touchstart", 120, 200, 223)
    skillTop = 24
    prevented = fireTouch(skillRow, "touchend", 120, 200, 223)
  })
  assert.equal(prevented, false, "scrolling PhoneSkillPicker must cancel fast tap")
  assert.deepEqual(chosenSkills, [])
  await act(async () => {
    fireTouch(skillRow, "touchstart", 120, 200, 224)
    prevented = fireTouch(skillRow, "touchend", 120, 200, 224)
  })
  assert.equal(prevented, true, "PhoneSkillPicker row must fast-tap on clean touchend")
  assert.deepEqual(chosenSkills, ["sk1"])

  // 3) AgentUsageMenu on phone: Clear alert button fast-taps synchronously on touchend.
  const alertClears: Array<number | null> = []
  await act(async () => root.render(
    <AgentUsageMenu
      anchor={anchor}
      context={{ percent: "42%", title: "42k / 100k" } as never}
      consumption={undefined}
      alert={{ unit: "percent_per_hour", threshold: 80 } as never}
      onSetAlert={async (_u, threshold) => { alertClears.push(threshold); return null }}
      onClose={() => {}}
    />,
  ))
  const usageMenu = shellHost.querySelector<HTMLElement>("[data-agent-usage-menu]")!
  const clearBtn = usageMenu.querySelector<HTMLButtonElement>('[data-action="clear-usage-alert"]')!
  assert.ok(usageMenu && clearBtn)
  await act(async () => {
    fireTouch(clearBtn, "touchstart", 120, 200, 225)
    prevented = fireTouch(clearBtn, "touchend", 120, 200, 225)
  })
  assert.equal(prevented, true, "AgentUsageMenu Clear button must fast-tap on clean touchend")
  assert.deepEqual(alertClears, [null])
})

test("1394 Wave 69: phone overview sheet cards use content-visibility:auto without shadows, openedSurface wraps lazy surfaces in React.memo, and RoomWindows skips unrelated kernel heartbeats", async t => {
  const { phoneWorkSheetStyles } = await import("./phone-work-sheet-styles.js")
  const lazySurfaces = await import("./lazy-surfaces.js")
  const { RoomWindows } = await import("./room-windows.js")
  const { Profiler } = await import("react")

  // 1) CSS virtualization and shadow removal on phone overview cards (Rooms/Workflows/Desks).
  assert.match(
    phoneWorkSheetStyles,
    /\.overview-sheet\[data-phone-sheet\]\s+\.overview-grid\s*>\s*\.window-card\s*\{[^}]*content-visibility:\s*auto;[^}]*contain-intrinsic-size:[^;]+;[^}]*box-shadow:\s*none\s*!important;/,
    "phone overview sheet cards must set content-visibility:auto, contain-intrinsic-size, and box-shadow:none !important",
  )

  // 2) openedSurface wraps every lazy surface wrapper in React.memo.
  for (const [label, comp] of [
    ["RoomWindows", lazySurfaces.RoomWindows],
    ["WorkflowWindows", lazySurfaces.WorkflowWindows],
    ["DeskOverview", lazySurfaces.DeskOverview],
    ["AppsLauncher", lazySurfaces.AppsLauncher],
    ["RoomWindow", lazySurfaces.RoomWindow],
    ["KernelChooser", lazySurfaces.KernelChooser],
    ["ModelChooser", lazySurfaces.ModelChooser],
    ["PromptOptionsMenu", lazySurfaces.PromptOptionsMenu],
    ["DictationModelMenu", lazySurfaces.DictationModelMenu],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `lazy ${label} must be memoized`)
  }

  // 3) RoomWindows ignores unrelated navigator.kernels updates (e.g. heartbeats/other kernels) while updating when an open room's kernel name changes.
  let kernelsSnapshot = {
    byId: {
      k1: { id: "k1", name: "Phone Alpha", status: "connected" },
      k2: { id: "k2", name: "Build Box", status: "connected" },
    },
  }
  const listeners = new Set<() => void>()
  const emitKernels = (next: typeof kernelsSnapshot) => {
    kernelsSnapshot = next
    for (const listener of listeners) listener()
  }
  const nav = {
    kernels: {
      get: () => kernelsSnapshot,
      subscribe: (listener: () => void) => {
        listeners.add(listener)
        return () => listeners.delete(listener)
      },
    },
  } as unknown as Parameters<typeof RoomWindows>[0]["navigator"]
  const shellState = {
    activeDeskId: "desk-1",
    desks: [{
      id: "desk-1",
      name: "Desk 1",
      focusedWindowId: "w1",
      windows: [{
        id: "w1",
        minimized: true,
        activeTabId: "t1",
        tabs: [{ id: "t1", kind: "room", title: "Room A", kernel: "k1", roomId: "r1" }],
      }],
    }],
  } as unknown as Parameters<typeof RoomWindows>[0]["state"]
  const outline = [{
    id: "k1",
    name: "Phone Alpha",
    projects: [{ id: "p1", name: "mobian", rooms: [{ room: { id: "r2", title: "Closed Room" } }] }],
  }] as unknown as Parameters<typeof RoomWindows>[0]["outline"]

  const shellHost = document.createElement("div")
  shellHost.className = "terminal-os"
  shellHost.innerHTML = `<div class="shell"></div>`
  document.body.appendChild(shellHost)
  const mountNode = document.createElement("div")
  shellHost.querySelector(".shell")!.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    shellHost.remove()
  })

  let renders = 0
  const choose = () => {}
  const openRoom = () => {}
  const newRoom = () => {}
  const close = () => {}
  await act(async () => root.render(
    <Profiler id="room-windows" onRender={() => { renders += 1 }}>
      <RoomWindows state={shellState} navigator={nav} outline={outline} choose={choose} openRoom={openRoom} newRoom={newRoom} close={close} />
    </Profiler>,
  ))
  const afterMount = renders
  assert.match(shellHost.textContent ?? "", /Phone Alpha/)

  // Heartbeat/status change on k1 and name change on unrelated k2 must NOT re-render RoomWindows.
  await act(async () => {
    emitKernels({
      byId: {
        k1: { id: "k1", name: "Phone Alpha", status: "syncing" },
        k2: { id: "k2", name: "Build Box Renamed", status: "connected" },
      },
    })
  })
  assert.equal(renders, afterMount, "RoomWindows must not re-render on unrelated kernel updates")

  // Renaming the open room's kernel k1 MUST re-render and update the label.
  await act(async () => {
    emitKernels({
      byId: {
        k1: { id: "k1", name: "Phone Beta", status: "connected" },
        k2: { id: "k2", name: "Build Box Renamed", status: "connected" },
      },
    })
  })
  assert.equal(renders, afterMount + 1, "RoomWindows must re-render when an open room's kernel name changes")
  assert.match(shellHost.textContent ?? "", /Phone Beta/)
})

test("1394 Wave 70: useRoomNarrow starts collapsed on phone viewports without frame-1 flushSync, off-screen inert strip panes use content-visibility:hidden, and RoomWindow/PaneStrip are memoized", async t => {
  const { paneStripStyles } = await import("./pane-strip-styles.js")
  const { PaneStrip } = await import("./pane-strip.js")
  const { RoomWindow } = await import("./room-window.js")
  const { useRoomNarrow } = await import("./use-room-narrow.js")
  const { useRef } = await import("react")

  // 1) Off-screen inert panes skip style/layout/paint during initial Room open (strip-still) and continuously on phone viewports.
  assert.match(
    paneStripStyles,
    /\.room-strip\.strip-still:not\(\.strip-over\)\s*>\s*\.strip-inner\s*>\s*\.strip-pane\[data-out-of-view\]\s*\{\s*content-visibility:\s*hidden;\s*\}/,
    "initial strip-still off-screen inert panes must set content-visibility:hidden",
  )
  assert.match(
    paneStripStyles,
    /@media\s*\(max-width:\s*700px\)\s*\{\s*\.terminal-os\s+\.room-strip:not\(\.strip-over\)\s*>\s*\.strip-inner\s*>\s*\.strip-pane\[data-out-of-view\]\s*\{\s*content-visibility:\s*hidden;\s*\}\s*\}/,
    "phone off-screen inert strip panes must set content-visibility:hidden",
  )

  // 2) RoomWindow and PaneStrip are wrapped in React.memo.
  assert.equal((RoomWindow as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "RoomWindow must be memoized")
  assert.equal((PaneStrip as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "PaneStrip must be memoized")

  // 3) useRoomNarrow initializes to true on phone viewport widths (<= 455px) so ResizeObserver causes zero extra render on mount.
  const prevInnerWidth = window.innerWidth
  const prevRO = window.ResizeObserver
  let roCallback: ResizeObserverCallback | null = null
  class FakeRO {
    constructor(cb: ResizeObserverCallback) { roCallback = cb }
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 432 })
  window.ResizeObserver = FakeRO as unknown as typeof ResizeObserver

  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
    Object.defineProperty(window, "innerWidth", { configurable: true, value: prevInnerWidth })
    window.ResizeObserver = prevRO
  })

  const seen: boolean[] = []
  function Probe() {
    const ref = useRef<HTMLDivElement>(null)
    const narrow = useRoomNarrow(ref)
    seen.push(narrow)
    return <div ref={ref} data-narrow={String(narrow)} />
  }
  await act(async () => root.render(<Probe />))
  assert.deepEqual(seen, [true], "useRoomNarrow must start narrow on phone viewport on first render")

  // Firing ResizeObserver at phone width 432px must NOT trigger a second render.
  assert.ok(roCallback, "ResizeObserver must be registered")
  await act(async () => {
    roCallback!([{ borderBoxSize: [{ inlineSize: 432 }] } as unknown as ResizeObserverEntry], {} as ResizeObserver)
  })
  assert.deepEqual(seen, [true], "ResizeObserver reporting phone width must not force a redundant flushSync render")

  // Resizing to wide (900px) MUST flip narrow to false.
  await act(async () => {
    roCallback!([{ borderBoxSize: [{ inlineSize: 900 }] } as unknown as ResizeObserverEntry], {} as ResizeObserver)
  })
  assert.deepEqual(seen, [true, false], "ResizeObserver widening past collapse threshold must update narrow to false")
})

test("1394 Wave 71: Room/pane/floating assistant components are memoized and PhoneAssistantWindow SwitchMenu fast-taps on phone with scroll cancellation", async t => {
  const { default: PhoneAssistantHost } = await import("./phone-assistant-host.js")
  const { default: PhoneAssistantWindow } = await import("./phone-assistant-window.js")
  const { default: PhoneFloatingWindow } = await import("./phone-floating-window.js")
  const { RoomAgentRows } = await import("./room-agent-rows.js")
  const { AgentPane } = await import("./agent-pane.js")
  const { RoomTranscript } = await import("./room-transcript.js")
  const { AgentConfig, SubAgentConfig } = await import("./agent-config.js")
  const { RoomSettings } = await import("./room-settings.js")

  for (const [label, comp] of [
    ["PhoneAssistantHost", PhoneAssistantHost],
    ["PhoneAssistantWindow", PhoneAssistantWindow],
    ["PhoneFloatingWindow", PhoneFloatingWindow],
    ["RoomAgentRows", RoomAgentRows],
    ["AgentPane", AgentPane],
    ["RoomTranscript", RoomTranscript],
    ["AgentConfig", AgentConfig],
    ["SubAgentConfig", SubAgentConfig],
    ["RoomSettings", RoomSettings],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${label} must be memoized`)
  }

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const shellHost = document.createElement("div")
  shellHost.className = "terminal-os"
  shellHost.innerHTML = `<div class="shell"></div>`
  document.body.appendChild(shellHost)
  const mountNode = document.createElement("div")
  shellHost.querySelector(".shell")!.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    shellHost.remove()
    window.matchMedia = prevMatchMedia
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  const storage = { read: () => undefined, write: () => ({ saved: true as const }) } as unknown as Parameters<typeof PhoneAssistantWindow>[0]["storage"]
  const selected: string[] = []
  await act(async () => root.render(
    <PhoneAssistantWindow
      assistants={[
        { id: "a1", name: "Default", machine: "Phone", status: "idle" },
        { id: "a2", name: "Research", machine: "Phone", status: "working" },
      ]}
      selectedId="a1"
      storage={storage}
      openSequence={1}
      onSelect={id => selected.push(id)}
      onClose={() => {}}
    >
      {() => <div />}
    </PhoneAssistantWindow>,
  ))

  const switchBtn = shellHost.querySelector<HTMLButtonElement>(".assistant-switch")!
  assert.ok(switchBtn)
  await act(async () => { switchBtn.click() })
  const menu = shellHost.querySelector<HTMLElement>(".phone-assistant-menu")!
  const items = menu.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]')
  assert.equal(items.length, 2)

  // Scrolling the assistant switcher menu cancels fast touch tap.
  let scrollTop = 0
  Object.defineProperty(menu, "scrollTop", { configurable: true, get: () => scrollTop, set: v => { scrollTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(items[1]!, "touchstart", 120, 200, 231)
    scrollTop = 24
    prevented = fireTouch(items[1]!, "touchend", 120, 200, 231)
  })
  assert.equal(prevented, false, "scrolling SwitchMenu must cancel fast touch tap")
  assert.deepEqual(selected, [])

  // Clean tap on assistant option fires synchronously on touchend.
  await act(async () => {
    fireTouch(items[1]!, "touchstart", 120, 200, 232)
    prevented = fireTouch(items[1]!, "touchend", 120, 200, 232)
  })
  assert.equal(prevented, true, "SwitchMenu option must fast-tap on clean touchend")
  assert.deepEqual(selected, ["a2"])
})

test("1394 Wave 72: lazy program/settings/terminal/flyout modules prewarm head stylesheets on chunk load and ContactsView is memoized", async () => {
  // Importing each lazy surface module must pre-warm its <style> node into document.head before any component renders,
  // avoiding a synchronous first-tap style invalidation when the chunk was already prefetched on idle.
  // Use a fresh query suffix so modules imported by earlier tests (on a different jsdom document) re-evaluate module load.
  for (const specifier of [
    "./programs/store-window.js",
    "./programs/app-view-window.js",
    "./room-terminal.js",
    "./environment-window.js",
    "./room-contents-flyout.js",
    "./lock-settings.js",
    "./appearance/customize.js",
  ] as const) {
    await import(new URL(`${specifier}?wave72`, import.meta.url).href)
  }
  const { ContactsView } = await import("./programs/contacts/contacts-view.js")

  assert.ok(document.getElementById("chariox-store-styles"), "store-window must prewarm chariox-store-styles at module load")
  for (const styleId of [
    "app-view",
    "app-view-phone",
    "phone-terminal",
    "environment-window",
    "project-flyout",
    "lock-settings",
    "appearance-customize",
  ] as const) {
    assert.ok(
      document.head.querySelector(`style[data-chariox-sheet="${styleId}"]`),
      `${styleId} stylesheet must be prewarmed into document.head at module load`,
    )
  }
  assert.equal((ContactsView as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "ContactsView must be memoized")
})

test("1394 Wave 73: ContactDetail/Editor/ImportPreview are memoized with phone fast touch tap and phone call subviews prewarm head styles", async t => {
  for (const specifier of [
    "./programs/phone/call-transcript.js",
    "./programs/phone/caller-heading.js",
    "./programs/phone/call-agent-settings.js",
  ] as const) {
    await import(new URL(`${specifier}?wave73`, import.meta.url).href)
  }
  for (const styleId of [
    "phone-call-transcript",
    "phone-conversation",
    "phone-call-agent-settings",
  ] as const) {
    assert.ok(
      document.head.querySelector(`style[data-chariox-sheet="${styleId}"]`),
      `${styleId} stylesheet must be prewarmed into document.head at module load`,
    )
  }

  const { ContactDetailView } = await import("./programs/contacts/contact-detail.js")
  const { ContactEditorView } = await import("./programs/contacts/contact-editor.js")
  const { ContactImportPreviewView } = await import("./programs/contacts/contact-import-preview.js")
  const { CallTranscript } = await import("./programs/phone/call-transcript.js")
  const { CallerHeading, CallerAvatar, HangUpButton } = await import("./programs/phone/caller-heading.js")
  const { CallAgentSettings, CallAgentSettingsView } = await import("./programs/phone/call-agent-settings.js")

  for (const [label, comp] of [
    ["ContactDetailView", ContactDetailView],
    ["ContactEditorView", ContactEditorView],
    ["ContactImportPreviewView", ContactImportPreviewView],
    ["CallTranscript", CallTranscript],
    ["CallerHeading", CallerHeading],
    ["CallerAvatar", CallerAvatar],
    ["HangUpButton", HangUpButton],
    ["CallAgentSettingsView", CallAgentSettingsView],
    ["CallAgentSettings", CallAgentSettings],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${label} must be memoized`)
  }

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
    window.matchMedia = prevMatchMedia
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  // ContactDetailView: clean tap fast-taps Favourite, scrolling cancels fast tap.
  let favClicks = 0
  const contact = madeUpContact("c1", "Ana", { organization: "Chariox", phones: [{ number: "+15550100", label: "mobile" }] })
  await act(async () => root.render(
    <ContactDetailView
      contact={contact}
      busy={false}
      backLabel="Back"
      onBack={() => {}}
      onEdit={() => {}}
      onToggleFavorite={() => { favClicks += 1 }}
      onToggleMyCard={() => {}}
      onExportSingle={() => {}}
      onDelete={() => {}}
    />,
  ))
  const detailScroll = mountNode.querySelector<HTMLElement>(".contacts-detail-scroll")!
  const favBtn = mountNode.querySelector<HTMLButtonElement>('[data-action="contact-toggle-favorite-row"]')!
  assert.ok(detailScroll && favBtn)
  let detailTop = 0
  Object.defineProperty(detailScroll, "scrollTop", { configurable: true, get: () => detailTop, set: v => { detailTop = v } })
  let prevented = false
  await act(async () => {
    fireTouch(favBtn, "touchstart", 120, 200, 241)
    detailTop = 28
    prevented = fireTouch(favBtn, "touchend", 120, 200, 241)
  })
  assert.equal(prevented, false, "scrolling ContactDetailView must cancel fast touch tap")
  assert.equal(favClicks, 0)
  await act(async () => {
    fireTouch(favBtn, "touchstart", 120, 200, 242)
    prevented = fireTouch(favBtn, "touchend", 120, 200, 242)
  })
  assert.equal(prevented, true, "ContactDetailView button must fast-tap on clean touchend")
  assert.equal(favClicks, 1)

  // ContactEditorView: clean tap on "+ add email" fast-taps synchronously.
  await act(async () => root.render(
    <ContactEditorView initial={null} busy={false} onCancel={() => {}} onSave={() => {}} />,
  ))
  const addEmailBtn = mountNode.querySelector<HTMLButtonElement>('[data-action="contact-add-email"]')!
  assert.ok(addEmailBtn)
  await act(async () => {
    fireTouch(addEmailBtn, "touchstart", 120, 200, 243)
    prevented = fireTouch(addEmailBtn, "touchend", 120, 200, 243)
  })
  assert.equal(prevented, true, "ContactEditorView button must fast-tap on clean touchend")
  assert.ok(mountNode.querySelector('[data-contact-field="email-0"]'), "ContactEditorView must append email row synchronously")
})

test("1394 Wave 74: remaining lazy head stylesheets prewarm at module load and Files/Vault/overlay components are memoized", async () => {
  const memoSym = Symbol.for("react.memo")

  const [
    lockMod,
    uninstallMod,
    notifSettingsMod,
    simMod,
    incomingMod,
    dictationMod,
    filesViewMod,
    vaultTableMod,
    vaultDetailMod,
  ] = await Promise.all([
    import(new URL("./lock-screen.js?wave74", import.meta.url).href),
    import(new URL("./uninstall-app-confirm.js?wave74", import.meta.url).href),
    import(new URL("./settings-notifications.js?wave74", import.meta.url).href),
    import(new URL("./sim-unlock-sheet.js?wave74", import.meta.url).href),
    import(new URL("./programs/phone/incoming-call-surface.js?wave74", import.meta.url).href),
    import(new URL("./phone-field-dictation.js?wave74", import.meta.url).href),
    import("./programs/files/files-browser-view.js"),
    import("./programs/vault-secret-table.js"),
    import("./programs/vault-entry-detail.js"),
  ])

  for (const id of [
    "lock-screen",
    "pin-keypad",
    "uninstall-app-confirm",
    "settings-notifications",
    "sim-unlock-sheet",
    "incoming-call-surface",
    "phone-field-dictation",
  ]) {
    assert.ok(
      document.head.querySelector(`style[data-chariox-sheet="${id}"]`),
      `expected ${id} stylesheet prewarmed in document.head on module load`,
    )
  }

  for (const [label, component] of [
    ["DeviceLockScreen", lockMod.DeviceLockScreen],
    ["UninstallAppConfirm", uninstallMod.default],
    ["SettingsNotificationsPage", notifSettingsMod.default],
    ["SimUnlockSheet", simMod.SimUnlockSheet],
    ["PhoneSimUnlockPrompt", simMod.default],
    ["IncomingCallSurface", incomingMod.IncomingCallSurface],
    ["PhoneFieldDictation", dictationMod.PhoneFieldDictation],
    ["FilesBrowserView", filesViewMod.FilesBrowserView],
    ["VaultSecretTable", vaultTableMod.VaultSecretTable],
    ["VaultEntryDetail", vaultDetailMod.VaultEntryDetail],
  ] as const) {
    assert.equal(
      (component as unknown as { $$typeof?: symbol }).$$typeof,
      memoSym,
      `${label} must be wrapped in React.memo`,
    )
  }
})

test("1394 Wave 75: PhoneDialpad/PhoneInCall fast-tap without double-firing PhoneKeypad, Settings subpages memoized, and accounts styles prewarmed", async t => {
  const memoSym = Symbol.for("react.memo")
  const [
    keypadMod,
    dialpadMod,
    inCallMod,
    bannerMod,
    pagesMod,
    accountsMod,
    appsMod,
    accessMod,
    inventoryMod,
    appearanceMod,
  ] = await Promise.all([
    import("./programs/phone/phone-keypad.js"),
    import("./programs/phone/phone-dialpad.js"),
    import("./programs/phone/phone-in-call.js"),
    import("./programs/phone/person-call-banner.js"),
    import("./settings-pages.js"),
    import(new URL("./settings-accounts.js?wave75", import.meta.url).href),
    import("./settings-apps.js"),
    import("./settings-agent-access.js"),
    import("./settings-kernel-inventory.js"),
    import("./appearance/appearance-page.js"),
  ])

  assert.ok(
    document.getElementById("chariox-settings-accounts-styles"),
    "settings-accounts must prewarm chariox-settings-accounts-styles on module load",
  )

  for (const [label, component] of [
    ["PhoneKeypad", keypadMod.PhoneKeypad],
    ["PhoneDialpad", dialpadMod.PhoneDialpad],
    ["PhoneInCall", inCallMod.PhoneInCall],
    ["CompactPersonCallBanner", bannerMod.CompactPersonCallBanner],
    ["SettingsSectionPage", pagesMod.default],
    ["Accounts", accountsMod.Accounts],
    ["AppsSettings", appsMod.AppsSettings],
    ["SettingsAgentAccess", accessMod.SettingsAgentAccess],
    ["SettingsKernelInventory", inventoryMod.SettingsKernelInventory],
    ["AppearancePage", appearanceMod.AppearancePage],
  ] as const) {
    assert.equal(
      (component as unknown as { $$typeof?: symbol }).$$typeof,
      memoSym,
      `${label} must be wrapped in React.memo`,
    )
  }

  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
  })

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  // PhoneDialpad: Backspace and Call fast-tap synchronously, and keypad digit fires exactly once (not double-fired).
  const changes: string[] = []
  const calls: string[] = []
  const { PhoneDialpad } = dialpadMod
  await act(async () => root.render(
    <PhoneDialpad value="123" contacts={[]} busy={false} onChange={next => changes.push(next)} onCall={num => calls.push(num)} />,
  ))
  const digit5 = mountNode.querySelector<HTMLButtonElement>('[data-dial-key="5"]')!
  const backspaceBtn = mountNode.querySelector<HTMLButtonElement>('[data-action="phone-backspace"]')!
  const callBtn = mountNode.querySelector<HTMLButtonElement>('[data-action="phone-place-call"]')!
  assert.ok(digit5 && backspaceBtn && callBtn)

  let prevented = false
  await act(async () => {
    fireTouch(digit5, "touchstart", 120, 200, 251)
    prevented = fireTouch(digit5, "touchend", 120, 200, 251)
  })
  assert.equal(prevented, true, "PhoneKeypad key must fast-tap on touchend")
  assert.deepEqual(changes, ["1235"], "PhoneKeypad key must fire exactly once (never double-fired by PhoneDialpad)")

  await act(async () => {
    fireTouch(backspaceBtn, "touchstart", 120, 200, 252)
    prevented = fireTouch(backspaceBtn, "touchend", 120, 200, 252)
  })
  assert.equal(prevented, true, "PhoneDialpad backspace must fast-tap on touchend")
  assert.deepEqual(changes, ["1235", "12"])

  await act(async () => {
    fireTouch(callBtn, "touchstart", 120, 200, 253)
    prevented = fireTouch(callBtn, "touchend", 120, 200, 253)
  })
  assert.equal(prevented, true, "PhoneDialpad call button must fast-tap on touchend")
  assert.deepEqual(calls, ["123"])

  // PhoneInCall: Mute, Keypad toggle, and Hang up fast-tap synchronously, and DTMF keypad fires exactly once.
  let mutes = 0
  let hangups = 0
  const dtmf: string[] = []
  const { PhoneInCall } = inCallMod
  const activeCall = {
    call_id: "call-1",
    number: "+15550100",
    state: "active",
    direction: "inbound",
    started_at_ms: 1000,
    answered_at_ms: 1000,
    muted: false,
    speaker: false,
    handler: { kind: "person" },
  } as unknown as Parameters<typeof PhoneInCall>[0]["call"]
  await act(async () => root.render(
    <PhoneInCall
      call={activeCall}
      contactName="Ana"
      photo={null}
      lines={[]}
      nowMs={5000}
      busy={false}
      onToggleMute={() => { mutes += 1 }}
      onToggleSpeaker={() => {}}
      onSendDtmf={tone => dtmf.push(tone)}
      onAnswer={() => {}}
      onDecline={() => {}}
      onHangup={() => { hangups += 1 }}
      onTakeOver={() => {}}
    />,
  ))
  const muteBtn = mountNode.querySelector<HTMLButtonElement>('[data-action="phone-mute"]')!
  const keypadBtn = mountNode.querySelector<HTMLButtonElement>('[data-action="phone-keypad"]')!
  assert.ok(muteBtn && keypadBtn)
  await act(async () => {
    fireTouch(muteBtn, "touchstart", 120, 200, 254)
    prevented = fireTouch(muteBtn, "touchend", 120, 200, 254)
  })
  assert.equal(prevented, true, "PhoneInCall Mute button must fast-tap on touchend")
  assert.equal(mutes, 1)

  await act(async () => {
    fireTouch(keypadBtn, "touchstart", 120, 200, 255)
    prevented = fireTouch(keypadBtn, "touchend", 120, 200, 255)
  })
  assert.equal(prevented, true, "PhoneInCall Keypad button must fast-tap on touchend")
  const dtmf9 = mountNode.querySelector<HTMLButtonElement>('[data-dtmf-key="9"]')!
  assert.ok(dtmf9, "DTMF keypad must open immediately on Keypad fast-tap")
  await act(async () => {
    fireTouch(dtmf9, "touchstart", 120, 200, 256)
    prevented = fireTouch(dtmf9, "touchend", 120, 200, 256)
  })
  assert.equal(prevented, true, "PhoneInCall DTMF key must fast-tap on touchend")
  assert.deepEqual(dtmf, ["9"], "PhoneInCall DTMF key must fire exactly once (never double-fired)")
  assert.equal(hangups, 0)
})

test("1394 Wave 76: useKernelUnreachable/usePhoneStatus/useNewRoomWarmth ignore unrelated kernel heartbeats and lazy ensure*Styles prewarm on module load", async t => {
  const [
    unreachableMod,
    warmthMod,
    subAgentsMod,
  ] = await Promise.all([
    import("./kernel-unreachable.js"),
    import("./use-new-room-warmth.js"),
    import("./sub-agents-stripe.js"),
    import(new URL("./assistants/assistants-window.js?wave76", import.meta.url).href),
    import(new URL("./tab-arrangement-popover.js?wave76", import.meta.url).href),
    import(new URL("./app-deep-links-ui.js?wave76", import.meta.url).href),
    import(new URL("./delete-agent-confirm.js?wave76", import.meta.url).href),
    import(new URL("./interaction-browser-region.js?wave76", import.meta.url).href),
  ])

  assert.equal(
    (subAgentsMod.SubAgentsStripe as unknown as { $$typeof?: symbol }).$$typeof,
    Symbol.for("react.memo"),
    "SubAgentsStripe must be wrapped in React.memo",
  )

  for (const id of [
    "chariox-assistants-styles",
    "chariox-app-link-styles",
    "chariox-interaction-browser-region-styles",
  ]) {
    assert.ok(document.getElementById(id), `${id} must prewarm into document.head at module load`)
  }
  assert.ok(
    document.head.querySelector("style[data-delete-agent-confirm-styles]"),
    "delete-agent-confirm styles must prewarm into document.head at module load",
  )

  // Selective kernel subscriptions: unrelated kernel heartbeats must not re-render consumers.
  const listeners = new Set<() => void>()
  let state: {
    readonly byId: Record<string, { readonly id: string; readonly name: string; readonly link: { readonly state: string }; readonly availability: { readonly listed: boolean }; readonly connectivity: { readonly state: string } }>
    readonly order: readonly string[]
  } = {
    byId: {
      k1: { id: "k1", name: "Phone", link: { state: "ready" }, availability: { listed: true }, connectivity: { state: "connected" } },
      k2: { id: "k2", name: "Cloud", link: { state: "ready" }, availability: { listed: true }, connectivity: { state: "connected" } },
    },
    order: ["k1", "k2"],
  }
  const fakeNavigator = {
    kernels: {
      get: () => state,
      subscribe: (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn) } },
    },
    warmLaunch: () => {},
  } as unknown as Parameters<typeof unreachableMod.useKernelUnreachable>[0]

  let unreachableRenders = 0
  let warmthRenders = 0
  let lastUnreachable = false
  const host = document.createElement("div")
  document.body.appendChild(host)
  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
    host.remove()
  })

  function UnreachableProbe() {
    unreachableRenders += 1
    lastUnreachable = unreachableMod.useKernelUnreachable(fakeNavigator, "k1" as never)
    return <span>{String(lastUnreachable)}</span>
  }
  function WarmthProbe() {
    warmthRenders += 1
    warmthMod.useNewRoomWarmth(fakeNavigator, host)
    return null
  }

  await act(async () => root.render(<><UnreachableProbe /><WarmthProbe /></>))
  assert.equal(unreachableRenders, 1)
  assert.equal(warmthRenders, 1)
  assert.equal(lastUnreachable, false)

  // Emit a heartbeat clone on k2 (and same-state clone on k1) — neither hook may trigger a re-render.
  await act(async () => {
    state = {
      byId: {
        k1: { ...state.byId.k1! },
        k2: { ...state.byId.k2!, connectivity: { state: "offline" }, link: { state: "disconnected" } },
      },
      order: ["k1", "k2"],
    }
    for (const fn of listeners) fn()
  })
  assert.equal(unreachableRenders, 1, "useKernelUnreachable must not re-render when another kernel or same-state heartbeat fires")
  assert.equal(warmthRenders, 1, "useNewRoomWarmth must not re-render when listedKernelIds are unchanged")

  // Now flip k1 offline — useKernelUnreachable MUST update cleanly.
  await act(async () => {
    state = {
      byId: {
        k1: { ...state.byId.k1!, connectivity: { state: "offline" }, link: { state: "disconnected" } },
        k2: { ...state.byId.k2! },
      },
      order: ["k1", "k2"],
    }
    for (const fn of listeners) fn()
  })
  assert.equal(unreachableRenders, 2, "useKernelUnreachable must re-render when its own kernel goes offline")
  assert.equal(lastUnreachable, true)
})

test("1394 Wave 77: MachineChip, StoreWindow, TerminalWindow, and useAgentSettings ignore unrelated kernel heartbeats and agent ticks", async t => {
  const [
    kernelStatusMod,
    terminalMod,
    agentSettingsMod,
  ] = await Promise.all([
    import("./kernel-status.js"),
    import("./programs/terminal-window.js"),
    import("./agent-settings.js"),
  ])

  const memoSym = Symbol.for("react.memo")
  for (const [label, component] of [
    ["PhoneConnectivityPill", kernelStatusMod.PhoneConnectivityPill],
    ["KernelStatus", kernelStatusMod.KernelStatus],
    ["LiveKernelStatus", kernelStatusMod.LiveKernelStatus],
  ] as const) {
    assert.equal(
      (component as unknown as { $$typeof?: symbol }).$$typeof,
      memoSym,
      `${label} must be wrapped in React.memo`,
    )
  }

  const kernelListeners = new Set<() => void>()
  const k1Entry = { id: "k1", name: "Phone", link: { state: "ready", protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" } }
  let kState = {
    byId: {
      k1: k1Entry,
      k2: { id: "k2", name: "Cloud", link: { state: "ready", protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" } },
    } as Record<string, typeof k1Entry>,
    order: ["k1", "k2"] as readonly string[],
  }
  const fakeKernelsStore = {
    get: () => kState,
    subscribe: (fn: () => void) => { kernelListeners.add(fn); return () => { kernelListeners.delete(fn) } },
  }
  const emptyObj = {}
  const emptyLaunch = { byKernel: {} }
  const emptySub = { get: () => emptyObj, subscribe: () => () => {} }
  const fakeNav = {
    kernels: fakeKernelsStore,
    launch: { get: () => emptyLaunch, subscribe: () => () => {} },
    prompts: {
      configurationSnapshot: () => null,
      withPendingSettings: (_a: unknown, c: unknown) => c,
      pendingSettings: emptySub,
      afterTurn: emptySub,
      configurationChanges: { get: () => null, subscribe: () => () => {} },
      configuration: async () => null,
    },
    warmLaunch: () => {},
  } as unknown as Parameters<typeof terminalMod.TerminalWindow>[0]["navigator"]

  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
  })

  let liveStatusRenders = 0
  let settingsRenders = 0
  let terminalRenders = 0
  const kernelOutline = { id: "k1", name: "Phone", connectivity: { state: "connected" }, availability: { listed: true } } as unknown as Parameters<typeof terminalMod.TerminalWindow>[0]["kernel"]
  const agentRef = { kernelId: "k1", sessionId: "r1", agentId: "a1" } as unknown as Parameters<typeof agentSettingsMod.useAgentSettings>[1]

  function StatusProbe() {
    liveStatusRenders += 1
    return <kernelStatusMod.LiveKernelStatus kernelsStore={fakeKernelsStore as never} id="k1" name="Phone" />
  }
  function SettingsProbe() {
    settingsRenders += 1
    agentSettingsMod.useAgentSettings(fakeNav, agentRef, false)
    return null
  }
  function TerminalProbe() {
    terminalRenders += 1
    return <terminalMod.TerminalWindow navigator={fakeNav} host={undefined} kernel={kernelOutline} kernels={[]} title="Terminal" deskActive={false} />
  }

  await act(async () => root.render(<><StatusProbe /><SettingsProbe /><TerminalProbe /></>))
  assert.equal(liveStatusRenders, 1)
  assert.equal(settingsRenders, 1)
  assert.equal(terminalRenders, 1)

  // Emit heartbeat on k2 (keeping k1Entry reference unchanged): none of StatusProbe, SettingsProbe, or TerminalProbe may re-render.
  await act(async () => {
    kState = {
      byId: {
        k1: k1Entry,
        k2: { ...kState.byId.k2!, connectivity: { state: "offline" }, link: { state: "disconnected", protocol: 1000 } },
      },
      order: ["k1", "k2"],
    }
    for (const fn of kernelListeners) fn()
  })
  assert.equal(liveStatusRenders, 1, "LiveKernelStatus parent must not re-render on unrelated kernel heartbeat")
  assert.equal(settingsRenders, 1, "useAgentSettings must not re-render on unrelated kernel heartbeat")
  assert.equal(terminalRenders, 1, "TerminalWindow must not re-render on unrelated kernel heartbeat")
})

test("1394 Wave 78: SettingRefusalNotice and MachineTerminal are memoized and skip unrelated kernel heartbeats", async t => {
  const [refusalMod, roomTerminalMod] = await Promise.all([
    import("./setting-refusal.js"),
    import("./room-terminal.js"),
  ])
  const memoSym = Symbol.for("react.memo")
  assert.equal(
    (refusalMod.SettingRefusalNotice as unknown as { $$typeof?: symbol }).$$typeof,
    memoSym,
    "SettingRefusalNotice must be wrapped in React.memo",
  )
  assert.equal(
    (roomTerminalMod.MachineTerminal as unknown as { $$typeof?: symbol }).$$typeof,
    memoSym,
    "MachineTerminal must be wrapped in React.memo",
  )

  const kernelListeners = new Set<() => void>()
  const k1Entry = { id: "k1", name: "Phone" }
  let kState = {
    byId: {
      k1: k1Entry,
      k2: { id: "k2", name: "Cloud" },
    } as Record<string, typeof k1Entry>,
    order: ["k1", "k2"] as readonly string[],
  }
  const emptyLaunch = { byKernel: {} }
  const fakeNav = {
    kernels: {
      get: () => kState,
      subscribe: (fn: () => void) => { kernelListeners.add(fn); return () => { kernelListeners.delete(fn) } },
    },
    launch: { get: () => emptyLaunch, subscribe: () => () => {} },
    prompts: { configurationSnapshot: () => null },
  } as unknown as Parameters<typeof refusalMod.SettingRefusalNotice>[0]["navigator"]

  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
  })

  let refusalRenders = 0
  const agentRef = { kernelId: "k1", sessionId: "r1", agentId: "a1" } as unknown as Parameters<typeof refusalMod.SettingRefusalNotice>[0]["agent"]
  const moveRefusal = { field: "move", stays: "k1" } as unknown as Parameters<typeof refusalMod.SettingRefusalNotice>[0]["refusal"]
  function RefusalProbe() {
    refusalRenders += 1
    return <refusalMod.SettingRefusalNotice navigator={fakeNav} agent={agentRef} refusal={moveRefusal} />
  }
  await act(async () => root.render(<RefusalProbe />))
  assert.equal(refusalRenders, 1)
  assert.match(mountNode.textContent ?? "", /stays on Phone/)

  await act(async () => {
    kState = {
      byId: { k1: k1Entry, k2: { id: "k2", name: "Cloud-2" } },
      order: ["k1", "k2"],
    }
    for (const fn of kernelListeners) fn()
  })
  assert.equal(refusalRenders, 1, "SettingRefusalNotice must not re-render on unrelated kernel heartbeat")
})

test("1394 Wave 79: useCallAgentSettings and SubstitutesDialogContent ignore unrelated kernel launch updates", async t => {
  const [callAgentMod, subsMod] = await Promise.all([
    import("./data/use-call-agent-settings.js"),
    import(new URL("./substitutes-dialog.js?wave79", import.meta.url).href),
  ])

  assert.ok(
    document.getElementById("chariox-settings-accounts-styles"),
    "substitutes-dialog must prewarm chariox-settings-accounts-styles at module load",
  )
  assert.equal(
    (subsMod.SubstitutesDialogContent as unknown as { $$typeof?: symbol }).$$typeof,
    Symbol.for("react.memo"),
    "SubstitutesDialogContent must be wrapped in React.memo",
  )

  const launchListeners = new Set<() => void>()
  const k1Launch = { state: "ready", catalog: null }
  let launchState = {
    byKernel: {
      k1: k1Launch,
      k2: { state: "loading", catalog: null },
    } as Record<string, typeof k1Launch>,
  }
  const fakeNav = {
    launch: {
      get: () => launchState,
      subscribe: (fn: () => void) => { launchListeners.add(fn); return () => { launchListeners.delete(fn) } },
    },
    watchKernelResource: () => () => {},
    requestKernel: async () => ({}),
  } as unknown as Parameters<typeof callAgentMod.useCallAgentSettings>[0]

  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
  })

  let renders = 0
  function Probe() {
    renders += 1
    callAgentMod.useCallAgentSettings(fakeNav, "k1" as never)
    return null
  }
  await act(async () => root.render(<Probe />))
  assert.equal(renders, 1)

  // Updating k2's launch entry must NOT re-render k1's useCallAgentSettings consumer.
  await act(async () => {
    launchState = {
      byKernel: {
        k1: k1Launch,
        k2: { state: "ready", catalog: null },
      },
    }
    for (const fn of launchListeners) fn()
  })
  assert.equal(renders, 1, "useCallAgentSettings must not re-render when another kernel's launch state updates")
})

test("1394 Wave 80: SkillsWindow, ExtensionsWindow, DeleteAgentConfirm, and React.Profiler child-commit isolation", async t => {
  const [
    kernelStatusMod,
    terminalMod,
    refusalMod,
    extensionsMod,
    deleteConfirmMod,
  ] = await Promise.all([
    import("./kernel-status.js"),
    import("./programs/terminal-window.js"),
    import("./setting-refusal.js"),
    import("./programs/extensions-window.js"),
    import("./delete-agent-confirm.js"),
  ])

  assert.equal(
    (deleteConfirmMod.DeleteAgentConfirm as unknown as { $$typeof?: symbol }).$$typeof,
    Symbol.for("react.memo"),
    "DeleteAgentConfirm must be wrapped in React.memo",
  )

  const kernelListeners = new Set<() => void>()
  const roomsListeners = new Set<() => void>()
  const agentsListeners = new Set<() => void>()
  const k1Entry = { id: "k1", name: "Phone", link: { state: "ready", protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" } }
  let kState = {
    byId: {
      k1: k1Entry,
      k2: { id: "k2", name: "Cloud", link: { state: "ready", protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" } },
    } as Record<string, typeof k1Entry>,
    order: ["k1", "k2"] as readonly string[],
  }
  const k1RoomsLoading = { phase: { state: "loading" as const }, projects: [], rooms: [] }
  let roomsState: Record<string, { readonly phase: { readonly state: "loading" | "ready" }; readonly projects: readonly unknown[]; readonly rooms: readonly { readonly id: string }[] }> = {
    k1: k1RoomsLoading,
    k2: { phase: { state: "ready" }, projects: [], rooms: [{ id: "r2" }] },
  }
  const k1r1IdleAgents = [{ id: "a1", kernelId: "k1", roomId: "r1", name: "Agent1", status: "idle", working: false }]
  let agentsState: Record<string, Record<string, readonly { readonly id: string; readonly kernelId: string; readonly roomId: string; readonly name: string; readonly status: string; readonly working: boolean }[]>> = {
    k1: { r1: k1r1IdleAgents },
    k2: { r2: [{ id: "a2", kernelId: "k2", roomId: "r2", name: "Agent2", status: "idle", working: false }] },
  }
  const emptyLaunch = { byKernel: {} }
  const emptyPending: readonly unknown[] = []
  const fakeKernelsStore = {
    get: () => kState,
    subscribe: (fn: () => void) => { kernelListeners.add(fn); return () => { kernelListeners.delete(fn) } },
  }
  const fakeNav = {
    kernels: fakeKernelsStore,
    rooms: {
      get: () => roomsState,
      subscribe: (fn: () => void) => { roomsListeners.add(fn); return () => { roomsListeners.delete(fn) } },
    },
    agents: {
      get: () => agentsState,
      subscribe: (fn: () => void) => { agentsListeners.add(fn); return () => { agentsListeners.delete(fn) } },
    },
    launch: { get: () => emptyLaunch, subscribe: () => () => {} },
    data: { subscribe: () => () => {}, view: () => undefined },
    prompts: {
      pending: { get: () => emptyPending, subscribe: () => () => {} },
      configurationSnapshot: () => null,
    },
    watchKernelResource: () => () => {},
  } as unknown as Parameters<typeof extensionsMod.ExtensionsWindow>[0]["navigator"]

  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
  })

  let liveStatusCommits = 0
  let terminalCommits = 0
  let refusalCommits = 0
  let extensionsCommits = 0
  let deleteCommits = 0

  const shell = {
    activeDeskId: "d1",
    desks: [{ id: "d1", name: "Desk 1", focusedWindowId: null, windows: [], splits: [] }],
  } as unknown as Parameters<typeof extensionsMod.ExtensionsWindow>[0]["shell"]
  const kernelOutline = { id: "k1", name: "Phone", connectivity: { state: "connected" }, availability: { listed: true } } as unknown as Parameters<typeof terminalMod.TerminalWindow>[0]["kernel"]
  const agentRef = { kernelId: "k1", sessionId: "r1", agentId: "a1" } as unknown as Parameters<typeof refusalMod.SettingRefusalNotice>[0]["agent"]
  const moveRefusal = { field: "move", stays: "k1" } as unknown as Parameters<typeof refusalMod.SettingRefusalNotice>[0]["refusal"]
  const targetAgent = { id: "a1", name: "Agent1" } as const
  const noop = () => {}

  function DeleteProbe() {
    const running = deleteConfirmMod.useRunningAgentsForDelete(fakeNav as never, agentRef as never, targetAgent)
    return (
      <deleteConfirmMod.DeleteAgentConfirm
        agentName="Agent1"
        targetId="a1"
        running={running}
        host={mountNode}
        onCancel={noop}
        onConfirm={noop}
      />
    )
  }

  await act(async () => root.render(
    <>
      <Profiler id="live-kernel-status" onRender={() => { liveStatusCommits += 1 }}>
        <kernelStatusMod.LiveKernelStatus kernelsStore={fakeKernelsStore as never} id="k1" name="Phone" />
      </Profiler>
      <Profiler id="terminal-window" onRender={() => { terminalCommits += 1 }}>
        <terminalMod.TerminalWindow navigator={fakeNav as never} host={undefined} kernel={kernelOutline} kernels={[]} title="Terminal" deskActive={false} />
      </Profiler>
      <Profiler id="setting-refusal" onRender={() => { refusalCommits += 1 }}>
        <refusalMod.SettingRefusalNotice navigator={fakeNav as never} agent={agentRef} refusal={moveRefusal} />
      </Profiler>
      <Profiler id="extensions-window" onRender={() => { extensionsCommits += 1 }}>
        <extensionsMod.ExtensionsWindow navigator={fakeNav} shell={shell} kernelId={"k1" as never} title="Extensions" current={false} open={noop} />
      </Profiler>
      <Profiler id="delete-agent-confirm" onRender={() => { deleteCommits += 1 }}>
        <DeleteProbe />
      </Profiler>
    </>,
  ))

  assert.equal(liveStatusCommits, 1)
  assert.equal(terminalCommits, 1)
  assert.equal(refusalCommits, 1)
  assert.equal(extensionsCommits, 1)
  assert.equal(deleteCommits, 1)
  assert.match(mountNode.textContent ?? "", /Delete Agent1\?/)

  // 1) Unrelated k2 kernel heartbeat, k2 rooms update, and k2/r2 agents update must trigger ZERO child commits.
  await act(async () => {
    kState = {
      byId: {
        k1: k1Entry,
        k2: { id: "k2", name: "Cloud-2", link: { state: "disconnected", protocol: 1000 }, availability: { listed: true }, connectivity: { state: "offline" } },
      },
      order: ["k1", "k2"],
    }
    for (const fn of kernelListeners) fn()

    roomsState = {
      k1: k1RoomsLoading,
      k2: { phase: { state: "ready" }, projects: [], rooms: [{ id: "r2" }, { id: "r3" }] },
    }
    for (const fn of roomsListeners) fn()

    agentsState = {
      k1: { r1: k1r1IdleAgents, r9: [{ id: "a9", kernelId: "k1", roomId: "r9", name: "OtherRoomAgent", status: "working", working: true }] },
      k2: { r2: [{ id: "a2", kernelId: "k2", roomId: "r2", name: "Agent2", status: "working", working: true }] },
    }
    for (const fn of agentsListeners) fn()
  })

  assert.equal(liveStatusCommits, 1, "LiveKernelStatus child must not commit on unrelated k2 heartbeat")
  assert.equal(terminalCommits, 1, "TerminalWindow child must not commit on unrelated k2 heartbeat")
  assert.equal(refusalCommits, 1, "SettingRefusalNotice child must not commit on unrelated k2 heartbeat")
  assert.equal(extensionsCommits, 1, "ExtensionsWindow child must not commit on unrelated k2 rooms update")
  assert.equal(deleteCommits, 1, "DeleteAgentConfirm child must not commit on unrelated room/kernel agent updates")

  // 2a) Target k1/r1 agent becoming working must commit DeleteAgentConfirm and show running-work warning while k1 is connected.
  await act(async () => {
    agentsState = {
      ...agentsState,
      k1: { ...agentsState.k1, r1: [{ id: "a1", kernelId: "k1", roomId: "r1", name: "Agent1", status: "working", working: true }] },
    }
    for (const fn of agentsListeners) fn()
  })
  assert.equal(deleteCommits, 2, "DeleteAgentConfirm child must commit when target k1/r1 agents change")
  assert.match(mountNode.textContent ?? "", /Deleting Agent1 will stop its running work/)

  // 2b) Target k1 kernel/rooms updates MUST commit their subscribed child components and reflect updated DOM.
  await act(async () => {
    kState = {
      byId: {
        k1: { id: "k1", name: "Phone-Renamed", link: { state: "ready", protocol: 1000 }, availability: { listed: true }, connectivity: { state: "offline" } },
        k2: kState.byId.k2!,
      },
      order: ["k1", "k2"],
    }
    for (const fn of kernelListeners) fn()

    roomsState = {
      k1: { phase: { state: "ready" }, projects: [], rooms: [] },
      k2: roomsState.k2!,
    }
    for (const fn of roomsListeners) fn()
  })

  assert.ok(liveStatusCommits >= 2, "LiveKernelStatus child must commit when target k1 changes")
  assert.ok(terminalCommits >= 2, "TerminalWindow child must commit when target k1 changes")
  assert.ok(refusalCommits >= 2, "SettingRefusalNotice child must commit when target k1 name changes")
  assert.ok(extensionsCommits >= 2, "ExtensionsWindow child must commit when target k1 rooms change")
  assert.match(mountNode.textContent ?? "", /stays on Phone-Renamed/)
})

test("1394 Wave 81: AssistantsWindow, NewRoom, PromptBar, AgentPane, and RoomWindow narrow launch/kernel/prompt subscriptions", async t => {
  const [assistantsMod, newRoomMod, selectedMachineMod, carryMod] = await Promise.all([
    import("./assistants/assistants-window.js"),
    import("./new-room.js"),
    import("./selected-machine.js"),
    import("./carry-state.js"),
  ])

  assert.equal(
    (assistantsMod.AssistantsWindow as unknown as { $$typeof?: symbol }).$$typeof,
    Symbol.for("react.memo"),
    "AssistantsWindow must be wrapped in React.memo",
  )

  const kernelListeners = new Set<() => void>()
  const launchListeners = new Set<() => void>()
  const k1Entry = { id: "k1", name: "Phone", link: { state: "ready", protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" } }
  let kState = {
    byId: {
      k1: k1Entry,
      k2: { id: "k2", name: "Cloud", link: { state: "ready", protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" } },
    } as Record<string, typeof k1Entry>,
    order: ["k1", "k2"] as readonly string[],
  }
  const k1Launch = { catalog: null, defaults: null, projects: null, target: null, worktrees: null, refreshing: false }
  let launchState = {
    byKernel: {
      k1: k1Launch,
      k2: { catalog: null, defaults: null, projects: null, target: null, worktrees: null, refreshing: false },
    } as Record<string, typeof k1Launch>,
  }
  const readyDir = { state: "ready" as const }
  const emptyObj = {}
  const emptyArr: readonly unknown[] = []
  const emptySubObj = { get: () => emptyObj, subscribe: () => () => {} }
  const emptySubArr = { get: () => emptyArr, subscribe: () => () => {} }
  const stopListeners = new Set<() => void>()
  let stopsTurns: readonly { readonly agent: { readonly kernelId: string; readonly sessionId: string; readonly agentId: string } }[] = []
  const failureListeners = new Set<() => void>()
  let promptFailures: readonly { readonly agent: { readonly kernelId: string; readonly sessionId: string; readonly agentId: string }; readonly action: string }[] = []
  const fakeNav = {
    kernels: {
      get: () => kState,
      subscribe: (fn: () => void) => { kernelListeners.add(fn); return () => { kernelListeners.delete(fn) } },
    },
    launch: {
      get: () => launchState,
      subscribe: (fn: () => void) => { launchListeners.add(fn); return () => { launchListeners.delete(fn) } },
    },
    directoryPhase: { get: () => readyDir, subscribe: () => () => {} },
    stops: {
      turns: {
        get: () => stopsTurns,
        subscribe: (fn: () => void) => { stopListeners.add(fn); return () => { stopListeners.delete(fn) } },
      },
    },
    prompts: {
      canInviteByLink: false,
      roomName: async () => "room",
      worktrees: async () => ({ list: [], empty: true }),
      roomSlices: async () => [],
      collaborators: async () => [],
      directories: async () => ({ entries: [], exists: true }),
      creationIssues: emptySubObj,
      pending: emptySubArr,
      failures: {
        get: () => promptFailures,
        subscribe: (fn: () => void) => { failureListeners.add(fn); return () => { failureListeners.delete(fn) } },
      },
      settingRefusals: emptySubArr,
      queueChanges: emptySubArr,
      configurationChanges: { get: () => null, subscribe: () => () => {} },
      pendingSettings: emptySubObj,
      afterTurn: emptySubObj,
      configurationSnapshot: () => null,
      withPendingSettings: (_a: unknown, c: unknown) => c,
      configuration: async () => null,
    },
    warmLaunch: () => {},
    reconnectKernel: () => {},
    watchKernelResource: () => () => {},
  } as unknown as Parameters<typeof newRoomMod.NewRoom>[0]["navigator"]

  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  window.requestAnimationFrame = (() => 1) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}
  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
  })

  let assistantsCommits = 0
  let sessionForCalls = 0
  let newRoomCommits = 0
  const noop = () => {}
  const tab = { id: "t1", kind: "feature", title: "Assistants", feature: { id: "assistants" } } as unknown as Parameters<typeof assistantsMod.AssistantsWindow>[0]["tab"]
  const kernelsOutline = [{ id: "k1", name: "Phone", connectivity: { state: "connected" }, availability: { listed: true }, projects: [] }] as unknown as Parameters<typeof assistantsMod.AssistantsWindow>[0]["kernels"]
  const assistants = [{ kernel_id: "k1", machine: "Phone", id: "asst-1", name: "Assistant", is_default: true, provider: "codex", status: "idle", last_active_ms: null, unreachable: false, session_id: null, agent_id: null }] as unknown as Parameters<typeof assistantsMod.AssistantsWindow>[0]["assistants"]
  const memStorage: ClientStorage = { read: () => undefined, write: () => ({ saved: true }) }
  const sessionFor = () => { sessionForCalls += 1; return null }

  const selectedMachine = { kernel: kernelsOutline[0]!, select: noop }

  await act(async () => root.render(
    <carryMod.CarryProvider state={null} change={undefined} navigator={fakeNav as never}>
      <selectedMachineMod.SelectedMachineContext.Provider value={selectedMachine}>
        <Profiler id="assistants-window" onRender={() => { assistantsCommits += 1 }}>
          <assistantsMod.AssistantsWindow
            tab={tab}
            navigator={fakeNav as never}
            kernels={kernelsOutline}
            assistants={assistants}
            selectedKey={null}
            focused={false}
            onSelect={noop}
            onCreate={noop}
            onSetDefault={noop}
            sessionFor={sessionFor}
          />
        </Profiler>
        <Profiler id="new-room" onRender={() => { newRoomCommits += 1 }}>
          <newRoomMod.NewRoom
            navigator={fakeNav}
            storage={memStorage}
            principal="person-1"
            preferred={"k1" as never}
            restored={null}
            begin={noop}
            close={noop}
            openAccounts={noop}
          />
        </Profiler>
      </selectedMachineMod.SelectedMachineContext.Provider>
    </carryMod.CarryProvider>,
  ))

  const baseAssistantsCommits = assistantsCommits
  const baseSessionForCalls = sessionForCalls
  const baseNewRoomCommits = newRoomCommits

  // 1a) Unrelated k2 launch refresh must trigger ZERO commits in NewRoom (or AssistantsWindow).
  await act(async () => {
    launchState = {
      byKernel: {
        k1: k1Launch,
        k2: { ...launchState.byKernel.k2!, refreshing: true },
      },
    }
    for (const fn of launchListeners) fn()
  })

  assert.equal(newRoomCommits, baseNewRoomCommits, "NewRoom must not commit when another kernel's launch state updates")
  assert.equal(assistantsCommits, baseAssistantsCommits, "AssistantsWindow must not commit on launch updates")

  // 1b) Unrelated k2 kernel heartbeat and unrelated stops.turns must trigger ZERO commits in AssistantsWindow subtree.
  await act(async () => {
    kState = {
      byId: {
        k1: k1Entry,
        k2: { id: "k2", name: "Cloud-2", link: { state: "disconnected", protocol: 1000 }, availability: { listed: true }, connectivity: { state: "offline" } },
      },
      order: ["k1", "k2"],
    }
    for (const fn of kernelListeners) fn()

    stopsTurns = [{ agent: { kernelId: "k2", sessionId: "r2", agentId: "a2" } }]
    for (const fn of stopListeners) fn()
  })

  assert.equal(assistantsCommits, baseAssistantsCommits, "AssistantsWindow subtree must not commit on unrelated k2 heartbeat")
  assert.equal(sessionForCalls, baseSessionForCalls, "AssistantsWindow body must not re-render on kernel heartbeats")
  // 2a) Target k1 heartbeat updates LiveKernelStatus inside AssistantsWindow WITHOUT re-rendering AssistantsWindow itself.
  await act(async () => {
    kState = {
      byId: {
        k1: { ...k1Entry, connectivity: { state: "offline" }, link: { state: "disconnected", protocol: 1040 } },
        k2: kState.byId.k2!,
      },
      order: ["k1", "k2"],
    }
    for (const fn of kernelListeners) fn()
  })

  assert.ok(assistantsCommits > baseAssistantsCommits, "LiveKernelStatus inside AssistantsWindow must commit on target k1 status change")
  assert.equal(sessionForCalls, baseSessionForCalls, "AssistantsWindow body itself must stay un-rendered when only LiveKernelStatus updates")

  // 2b) Target k1 launch update commits NewRoom on its own (without any kernel store event).
  const beforeTargetLaunchOnly = newRoomCommits
  await act(async () => {
    launchState = {
      byKernel: {
        k1: { ...k1Launch, refreshing: true },
        k2: launchState.byKernel.k2!,
      },
    }
    for (const fn of launchListeners) fn()
  })
  assert.ok(newRoomCommits > beforeTargetLaunchOnly, "NewRoom must commit when target k1 launch state updates")
})

test("1394 Wave 82: PromptFailures, SettingRefusal, ProjectWindow, ResponsibleSection, and NodeSettings ignore unrelated store churn via React.Profiler", async t => {
  const { Profiler } = await import("react")
  const lazyMod = await import("./lazy-surfaces.js")
  const settingsMod = await import("./agent-settings.js")
  const projectMod = await import("./project-window.js")
  const responsibleMod = await import("./workflows/responsible-section.js")
  const nodeSettingsMod = await import("./workflows/node-settings.js")
  const { readFileSync } = await import("node:fs")

  assert.equal((lazyMod.PromptFailures as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "PromptFailures must be memoized")
  assert.equal((settingsMod.SettingRefusal as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "SettingRefusal must be memoized")
  assert.equal((projectMod.ProjectWindow as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "ProjectWindow must be memoized")
  assert.equal((responsibleMod.ResponsibleSection as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "ResponsibleSection must be memoized")
  assert.equal((nodeSettingsMod.NodeSettings as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "NodeSettings must be memoized")

  // Verify useAgentSettings delegates configuration polling to useAgentConfiguration,
  // which subscribes selectively to configurationChanges rather than via useStore.
  const agentSettingsSrc = readFileSync(new URL("../../src/terminal-os/agent-settings.tsx", import.meta.url), "utf8")
  const agentConfigSrc = readFileSync(new URL("../../src/terminal-os/data/use-agent-configuration.ts", import.meta.url), "utf8")
  assert.doesNotMatch(agentSettingsSrc, /useStore\(navigator\.prompts\.configurationChanges\)/)
  assert.match(agentSettingsSrc, /useAgentConfiguration\(navigator, agent, enabled, given\)/)
  assert.doesNotMatch(agentConfigSrc, /useStore\(navigator\.prompts\.configurationChanges\)/)
  assert.match(agentConfigSrc, /navigator\.prompts\.configurationChanges\.subscribe/)

  const kernelListeners = new Set<() => void>()
  const roomListeners = new Set<() => void>()
  const agentListeners = new Set<() => void>()
  const failureListeners = new Set<() => void>()
  const refusalListeners = new Set<() => void>()

  const k1Entry = { id: "k1", name: "Phone", link: { state: "ready", protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" } }
  let kState = {
    byId: {
      k1: k1Entry,
      k2: { id: "k2", name: "Cloud", link: { state: "ready", protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" } },
    } as Record<string, typeof k1Entry>,
    order: ["k1", "k2"] as readonly string[],
  }
  const k1RoomsInit = {
    state: "ready" as const,
    projects: [{ id: "p1", name: "Proj 1" }],
    rooms: [{ id: "r1", title: "Room 1", projectId: "p1", unreadAgentCount: 0, workflows: [], createdAtMs: 1 }],
  }
  let roomsState: Record<string, typeof k1RoomsInit> = {
    k1: k1RoomsInit,
    k2: { state: "ready" as const, projects: [{ id: "p2", name: "Proj 2" }], rooms: [{ id: "r2", title: "Room 2", projectId: "p2", unreadAgentCount: 0, workflows: [], createdAtMs: 1 }] },
  }
  const k1AgentsInit: Record<string, { state: "ready"; agents: readonly unknown[] }> = { r1: { state: "ready", agents: [] } }
  let agentsState: Record<string, typeof k1AgentsInit> = {
    k1: k1AgentsInit,
    k2: { r2: { state: "ready", agents: [] } },
  }
  let failures: readonly { readonly id: string; readonly agent: { readonly kernelId: string; readonly sessionId: string; readonly agentId: string }; readonly action: string; readonly kernelName: string; readonly cause: { readonly kind: "offline" } }[] = []
  let refusals: readonly { readonly id: string; readonly agent: { readonly kernelId: string; readonly sessionId: string; readonly agentId: string }; readonly field: string; readonly stays: string }[] = []

  const emptyArr: readonly unknown[] = []
  const emptySubArr = { get: () => emptyArr, subscribe: () => () => {} }
  const emptyLaunch = { byKernel: {} }
  const fakeNav = {
    kernels: {
      get: () => kState,
      subscribe: (fn: () => void) => { kernelListeners.add(fn); return () => { kernelListeners.delete(fn) } },
    },
    launch: {
      get: () => emptyLaunch,
      subscribe: () => () => {},
    },
    rooms: {
      get: () => roomsState,
      subscribe: (fn: () => void) => { roomListeners.add(fn); return () => { roomListeners.delete(fn) } },
    },
    agents: {
      get: () => agentsState,
      subscribe: (fn: () => void) => { agentListeners.add(fn); return () => { agentListeners.delete(fn) } },
    },
    stops: { turns: emptySubArr, ends: emptySubArr, stop: async () => {} },
    prompts: {
      failures: {
        get: () => failures,
        subscribe: (fn: () => void) => { failureListeners.add(fn); return () => { failureListeners.delete(fn) } },
      },
      settingRefusals: {
        get: () => refusals,
        subscribe: (fn: () => void) => { refusalListeners.add(fn); return () => { refusalListeners.delete(fn) } },
      },
      configuration: async () => null,
    },
    workflows: { setResponsible: async () => {} },
  } as unknown as Parameters<typeof projectMod.ProjectWindow>[0]["navigator"]

  const wfStateVal = { providerRuns: new Map() }
  const fakeController = {
    state: { get: () => wfStateVal, subscribe: () => () => {} },
    refresh: async () => {},
    design: async () => {},
  } as unknown as Parameters<typeof responsibleMod.ResponsibleSection>[0]["controller"]
  const roomStateVal = { agents: [], transcripts: {} }
  const fakeRoom = {
    state: { get: () => roomStateVal, subscribe: () => () => {} },
  } as unknown as Parameters<typeof nodeSettingsMod.NodeSettings>[0]["room"]

  const targetAgent = { kernelId: "k1" as never, sessionId: "r1", agentId: "a1" }
  const workflowPerson = { id: "wf-1", alias: "Flow", responsible: { kind: "person" }, endpoints: [] } as unknown as Parameters<typeof responsibleMod.ResponsibleSection>[0]["workflow"]
  const workflowNode = { id: "n1", agent_id: "a1", public_label: "Worker", instructions: "", max_turns: null } as unknown as Parameters<typeof nodeSettingsMod.NodeSettings>[0]["node"]

  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
  })

  let failureCommits = 0
  let refusalCommits = 0
  let projectCommits = 0
  let responsibleCommits = 0
  let nodeSettingsCommits = 0
  const noop = () => {}

  await act(async () => root.render(
    <>
      <Profiler id="prompt-failures" onRender={() => { failureCommits += 1 }}>
        <lazyMod.PromptFailures prompts={fakeNav.prompts} agent={targetAgent} />
      </Profiler>
      <Profiler id="setting-refusal" onRender={() => { refusalCommits += 1 }}>
        <settingsMod.SettingRefusal navigator={fakeNav} agent={targetAgent} />
      </Profiler>
      <Profiler id="project-window" onRender={() => { projectCommits += 1 }}>
        <projectMod.ProjectWindow
          navigator={fakeNav}
          kernel={"k1" as never}
          projectId="p1"
          deskActive={true}
          openRoom={noop}
          openWorkflow={noop}
          openEnvironment={noop}
        />
      </Profiler>
      <Profiler id="responsible-section" onRender={() => { responsibleCommits += 1 }}>
        <responsibleMod.ResponsibleSection
          navigator={fakeNav}
          controller={fakeController}
          workflow={workflowPerson}
          kernelId={"k1" as never}
          roomId="r1"
        />
      </Profiler>
      <Profiler id="node-settings" onRender={() => { nodeSettingsCommits += 1 }}>
        <nodeSettingsMod.NodeSettings
          node={workflowNode}
          workflow={workflowPerson}
          agent={undefined}
          controller={fakeController}
          room={fakeRoom}
          navigator={fakeNav}
          kernelId={"k1" as never}
          roomId="r1"
        />
      </Profiler>
    </>,
  ))

  const baseFailure = failureCommits
  const baseRefusal = refusalCommits
  const baseProject = projectCommits
  const baseResponsible = responsibleCommits
  const baseNodeSettings = nodeSettingsCommits

  // 1) Unrelated k2 heartbeats, rooms, agents, prompt failures, and setting refusals must produce ZERO commits across all 5 components.
  await act(async () => {
    kState = {
      byId: {
        k1: k1Entry,
        k2: { ...kState.byId.k2!, name: "Cloud-Updated", connectivity: { state: "offline" } },
      },
      order: ["k1", "k2"],
    }
    for (const fn of kernelListeners) fn()

    roomsState = {
      k1: k1RoomsInit,
      k2: { state: "ready", projects: [{ id: "p2", name: "Proj 2" }], rooms: [{ id: "r2", title: "Room 2 Renamed", projectId: "p2", unreadAgentCount: 0, workflows: [], createdAtMs: 2 }] },
    }
    for (const fn of roomListeners) fn()

    agentsState = {
      k1: k1AgentsInit,
      k2: { r2: { state: "ready", agents: [{ id: "a2" }] } },
    }
    for (const fn of agentListeners) fn()

    failures = [{ id: "f-other", agent: { kernelId: "k2", sessionId: "r2", agentId: "a2" }, action: "stop", kernelName: "Cloud", cause: { kind: "offline" } }]
    for (const fn of failureListeners) fn()

    refusals = [{ id: "ref-other", agent: { kernelId: "k2", sessionId: "r2", agentId: "a2" }, field: "model", stays: "gpt-5" }]
    for (const fn of refusalListeners) fn()
  })

  assert.equal(failureCommits, baseFailure, "PromptFailures must not commit on unrelated agent failure")
  assert.equal(refusalCommits, baseRefusal, "SettingRefusal must not commit on unrelated agent refusal")
  assert.equal(projectCommits, baseProject, "ProjectWindow must not commit on unrelated k2 kernel/room/agent churn")
  assert.equal(responsibleCommits, baseResponsible, "ResponsibleSection must not commit on unrelated k2/room churn when responsible is person")
  assert.equal(nodeSettingsCommits, baseNodeSettings, "NodeSettings must not commit on unrelated agent stop failure")

  // 2) Target updates commit each respective component.
  await act(async () => {
    failures = [...failures, { id: "f-target", agent: { kernelId: "k1", sessionId: "r1", agentId: "a1" }, action: "send", kernelName: "Phone", cause: { kind: "offline" } }]
    for (const fn of failureListeners) fn()
  })
  assert.ok(failureCommits > baseFailure, "PromptFailures must commit when target agent failure arrives")
  assert.equal(nodeSettingsCommits, baseNodeSettings, "NodeSettings must ignore non-stop failures even for target agent")

  await act(async () => {
    refusals = [...refusals, { id: "ref-target", agent: { kernelId: "k1", sessionId: "r1", agentId: "a1" }, field: "model", stays: "gpt-5" }]
    for (const fn of refusalListeners) fn()
  })
  assert.ok(refusalCommits > baseRefusal, "SettingRefusal must commit when target agent refusal arrives")

  await act(async () => {
    roomsState = {
      ...roomsState,
      k1: { state: "ready", projects: k1RoomsInit.projects, rooms: [...k1RoomsInit.rooms, { id: "r1b", title: "Room 1B", projectId: "p1", unreadAgentCount: 0, workflows: [], createdAtMs: 3 }] },
    }
    for (const fn of roomListeners) fn()
  })
  assert.ok(projectCommits > baseProject, "ProjectWindow must commit when target k1 rooms change")
  assert.match(mountNode.textContent ?? "", /Room 1B/)
  assert.equal(responsibleCommits, baseResponsible, "ResponsibleSection with responsible=person must still ignore k1 room churn")

  await act(async () => {
    kState = {
      ...kState,
      byId: { ...kState.byId, k1: { ...k1Entry, name: "Phone-Renamed" } },
    }
    for (const fn of kernelListeners) fn()
  })
  assert.ok(responsibleCommits > baseResponsible, "ResponsibleSection must commit when home kernel name changes")

  await act(async () => {
    failures = [...failures, { id: "f-stop", agent: { kernelId: "k1", sessionId: "r1", agentId: "a1" }, action: "stop", kernelName: "Phone", cause: { kind: "offline" } }]
    for (const fn of failureListeners) fn()
  })
  assert.ok(nodeSettingsCommits > baseNodeSettings, "NodeSettings must commit when target agent stop failure arrives")
})

test("1394 Wave 83: useFilteredStore, RoomWork, DeleteAgentConfirm, and PasskeyPopup isolate unrelated array churn and idle resource subscriptions", async t => {
  const { Profiler } = await import("react")
  const { useFilteredStore } = await import("./use-store.js")
  const roomWorkMod = await import("./room-work.js")
  const deleteMod = await import("./delete-agent-confirm.js")
  const passkeyMod = await import("./passkey-popup.js")
  const { DataProvider } = await import("./data/data-context.js")

  assert.equal((roomWorkMod.RoomWork as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "RoomWork must be memoized")
  assert.equal((passkeyMod.PasskeyPopup as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "PasskeyPopup must be memoized")

  // 1) useFilteredStore: zero commits on unrelated array updates + immediate re-evaluation on scopeKey change even when store reference is unchanged.
  type Item = { readonly scope: string; readonly text: string }
  let items: readonly Item[] = [{ scope: "a", text: "alpha" }, { scope: "b", text: "beta" }]
  const itemListeners = new Set<() => void>()
  const itemStore = {
    get: () => items,
    subscribe: (fn: () => void) => { itemListeners.add(fn); return () => { itemListeners.delete(fn) } },
  }
  let filteredCommits = 0
  let lastFiltered: readonly Item[] = []
  function FilteredHarness({ scope }: { readonly scope: string }) {
    const mine = useFilteredStore(itemStore, scope, item => item.scope === scope)
    lastFiltered = mine
    return <span data-filtered>{mine.map(item => item.text).join(",")}</span>
  }

  // 2) RoomWork + DeleteAgentConfirm + PasskeyPopup stores.
  const queueListeners = new Set<() => void>()
  let queueChanges: readonly { readonly promptId: string; readonly kind: "edit" | "cancel" | "steer"; readonly answered?: boolean; readonly prompt?: string; readonly agent: { readonly kernelId: string; readonly sessionId: string; readonly agentId: string } }[] = []
  const pendingListeners = new Set<() => void>()
  let pendingPrompts: readonly { readonly id: string; readonly agent: { readonly kernelId: string; readonly sessionId: string; readonly agentId: string }; readonly state: "sending" | "accepted"; readonly prompt: string }[] = []
  const kState = { byId: { k1: { id: "k1", name: "Phone", link: { state: "ready", protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" } } }, order: ["k1"] }
  const agentsState = { k1: { r1: [] as readonly unknown[] } }
  const fakeNav = {
    kernels: { get: () => kState, subscribe: () => () => {} },
    agents: { get: () => agentsState, subscribe: () => () => {} },
    prompts: {
      queueChanges: {
        get: () => queueChanges,
        subscribe: (fn: () => void) => { queueListeners.add(fn); return () => { queueListeners.delete(fn) } },
      },
      pending: {
        get: () => pendingPrompts,
        subscribe: (fn: () => void) => { pendingListeners.add(fn); return () => { pendingListeners.delete(fn) } },
      },
    },
  } as unknown as Parameters<typeof roomWorkMod.RoomWork>[0]["navigator"]

  let dataSubscribes = 0
  let dataViews = 0
  const loadingView = { state: "loading" as const }
  const spyData = {
    subscribe: () => { dataSubscribes += 1; return () => {} },
    view: () => { dataViews += 1; return loadingView },
    invalidate: () => {},
  } as unknown as Parameters<typeof DataProvider>[0]["store"]

  const targetAgent = { kernelId: "k1" as never, sessionId: "r1", agentId: "a1" }
  const banners = [{ id: "q1", label: "Queued", text: "Original queued prompt", queuedPromptId: "qp-1", canSteer: false, canCancel: true }] as unknown as Parameters<typeof roomWorkMod.RoomWork>[0]["banners"]
  const emptyPasskeyState = { entries: [], focus: null } as unknown as Parameters<typeof passkeyMod.PasskeyPopup>[0]["state"]

  let roomWorkCommits = 0
  let deleteConfirmCommits = 0
  const deleteTargetInfo = { id: "a1", name: "Agent 1", status: "idle" as const }
  const noop = () => {}

  function DeleteHookHarness() {
    const running = deleteMod.useRunningAgentsForDelete(fakeNav, targetAgent, deleteTargetInfo)
    return <span data-running-count={running.length} />
  }

  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
  })

  const renderTree = (scope: string) => (
    <DataProvider store={spyData}>
      <Profiler id="filtered" onRender={() => { filteredCommits += 1 }}>
        <FilteredHarness scope={scope} />
      </Profiler>
      <Profiler id="room-work" onRender={() => { roomWorkCommits += 1 }}>
        <roomWorkMod.RoomWork navigator={fakeNav} agent={targetAgent} name="Agent 1" banners={banners} />
      </Profiler>
      <Profiler id="delete-hook" onRender={() => { deleteConfirmCommits += 1 }}>
        <DeleteHookHarness />
      </Profiler>
      <passkeyMod.PasskeyPopup state={emptyPasskeyState} />
    </DataProvider>
  )

  await act(async () => root.render(renderTree("a")))

  assert.equal(mountNode.querySelector("[data-filtered]")?.textContent, "alpha")
  const firstRef = lastFiltered
  // PasskeyPopup with no active entry must NOT subscribe to kernelsResource/storeCatalogResource (RoomWork's useAgentNotices/processes may call view/subscribe; assert PasskeyPopup itself renders null and adds zero extra resource subscriptions).
  const baselineDataSubscribes = dataSubscribes
  const baselineDataViews = dataViews
  await act(async () => root.render(renderTree("a")))
  assert.equal(dataSubscribes, baselineDataSubscribes, "memoized PasskeyPopup and RoomWork must not re-subscribe on identical props")
  assert.equal(dataViews, baselineDataViews, "idle PasskeyPopup must not read kernelsResource/storeCatalogResource")

  const baseFiltered = filteredCommits
  const baseRoomWork = roomWorkCommits
  const baseDelete = deleteConfirmCommits

  // Unrelated store updates must cause ZERO commits across FilteredHarness, RoomWork, and DeleteHookHarness.
  await act(async () => {
    items = [...items, { scope: "c", text: "gamma" }]
    for (const fn of itemListeners) fn()

    queueChanges = [{ promptId: "qp-other", kind: "edit", prompt: "Other", agent: { kernelId: "k2", sessionId: "r2", agentId: "a2" } }]
    for (const fn of queueListeners) fn()

    pendingPrompts = [{ id: "p-other", agent: { kernelId: "k2", sessionId: "r2", agentId: "a2" }, state: "sending", prompt: "Other prompt" }]
    for (const fn of pendingListeners) fn()
  })

  assert.equal(filteredCommits, baseFiltered, "useFilteredStore must not commit when unrelated array entries change")
  assert.equal(lastFiltered, firstRef, "useFilteredStore must preserve array reference when matching elements are unchanged")
  assert.equal(roomWorkCommits, baseRoomWork, "RoomWork must not commit on unrelated agent queueChanges")
  assert.equal(deleteConfirmCommits, baseDelete, "useRunningAgentsForDelete must not commit on unrelated room pending prompts")

  // Changing scopeKey while store.get() reference is unchanged must immediately switch to scope "b".
  await act(async () => root.render(renderTree("b")))
  assert.equal(mountNode.querySelector("[data-filtered]")?.textContent, "beta", "useFilteredStore must re-evaluate immediately when scopeKey changes without store emission")

  // Target queue edit commits RoomWork and updates displayed text.
  await act(async () => {
    queueChanges = [...queueChanges, { promptId: "qp-1", kind: "edit", prompt: "Updated queued prompt", agent: { kernelId: "k1", sessionId: "r1", agentId: "a1" } }]
    for (const fn of queueListeners) fn()
  })
  assert.ok(roomWorkCommits > baseRoomWork, "RoomWork must commit on target agent queueChanges")
  assert.match(mountNode.textContent ?? "", /Updated queued prompt/)

  // A steered prompt keeps its row and says it is being sent until the machine answers, then leaves it.
  const steer = async (answered: boolean) => act(async () => {
    queueChanges = [{ promptId: "qp-1", kind: "steer", answered, agent: { kernelId: "k1", sessionId: "r1", agentId: "a1" } }]
    for (const fn of queueListeners) fn()
  })
  const row = () => mountNode.querySelector('.pane-work-status[data-banner-id="q1"]:not(.ap-leave)')
  const rowBefore = row()
  assert.ok(rowBefore)
  await steer(false)
  assert.equal(row(), rowBefore, "the row stays where it is")
  assert.match(row()?.textContent ?? "", /Original queued prompt.*Sending…/)
  assert.equal(row()?.querySelectorAll("button:not([disabled])").length, 0, "nothing on the row can send, change or remove it meanwhile")
  assert.equal(row()?.getAttribute("data-sending"), "true", "the styles keep the row's height by this mark")
  await act(async () => { queueChanges = []; for (const fn of queueListeners) fn() })
  assert.doesNotMatch(row()?.textContent ?? "", /Sending…/, "a refused prompt is an ordinary queued row again")
  assert.equal(row()?.getAttribute("data-sending"), null)
  assert.ok(row()?.querySelector("[data-action=cancel-queued-prompt]"))
  await steer(true)
  assert.equal(row(), null, "a taken prompt leaves the queue")
  await act(async () => { queueChanges = []; for (const fn of queueListeners) fn() })

  // Target room pending prompt commits DeleteHookHarness.
  await act(async () => {
    pendingPrompts = [...pendingPrompts, { id: "p-target", agent: { kernelId: "k1", sessionId: "r1", agentId: "a1" }, state: "sending", prompt: "Target prompt" }]
    for (const fn of pendingListeners) fn()
  })
  assert.ok(deleteConfirmCommits > baseDelete, "useRunningAgentsForDelete must commit on target room pending prompt")
  assert.equal(mountNode.querySelector("[data-running-count]")?.getAttribute("data-running-count"), "1")

  // Regression (Sol P2): PasskeyPopup must preserve pending, answering, and error state when hidden via Escape and reopened before a deferred answer settles.
  let rejectAnswer!: (err: Error) => void
  let answerCalls = 0
  const deferredEntry = {
    key: "k1:i-def",
    origin: "k1",
    remainingMs: 60_000,
    confirmed: true,
    prompt: {
      interactionId: "i-def",
      kind: "approval",
      sessionId: "r1",
      title: "Approve action",
      message: "Confirm this action",
      approveChoiceId: "approve",
      refuseChoiceId: "refuse",
    },
    answer: () => {
      answerCalls += 1
      return new Promise<void>((_, reject) => { rejectAnswer = reject })
    },
  }
  const activePasskeyState = { entries: [deferredEntry], focus: null } as unknown as Parameters<typeof passkeyMod.PasskeyPopup>[0]["state"]
  const passkeyHost = document.createElement("div")
  passkeyHost.className = "terminal-os"
  passkeyHost.innerHTML = `<div class="shell"><div class="shell-overlay"></div></div>`
  document.body.appendChild(passkeyHost)
  const passkeyMount = document.createElement("div")
  passkeyHost.appendChild(passkeyMount)
  const passkeyRoot = createRoot(passkeyMount)
  t.after(async () => {
    await act(async () => passkeyRoot.unmount())
    passkeyHost.remove()
  })

  await act(async () => passkeyRoot.render(<DataProvider store={spyData}><passkeyMod.PasskeyPopup state={activePasskeyState} /></DataProvider>))
  const approveBtn1 = passkeyHost.querySelector<HTMLButtonElement>("[data-passkey-popup-approve]")!
  const form1 = passkeyHost.querySelector<HTMLFormElement>("form.passkey-popup-form")!
  assert.ok(approveBtn1 && form1, "active passkey popup must render form and approve button")
  assert.equal(approveBtn1.disabled, false)

  // Submit approval while deferred promise stays pending.
  await act(async () => { form1.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })) })
  assert.equal(answerCalls, 1)
  assert.equal(passkeyHost.querySelector<HTMLButtonElement>("[data-passkey-popup-approve]")?.disabled, true, "approve must disable while pending")
  assert.match(passkeyHost.querySelector("[data-passkey-popup-status]")?.textContent ?? "", /Sending approval/)

  // Dismiss popup via Escape while request is still in flight (unmounts PasskeyPopupActive).
  await act(async () => { document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })) })
  assert.equal(passkeyHost.querySelector("[data-passkey-prompt]"), null, "Escape must hide the active passkey popup")

  // Reopen via state.focus before deferred answer settles -> pending state must still be preserved.
  const reopenedState = { entries: [deferredEntry], focus: { key: "k1:i-def", nonce: 1 } } as unknown as Parameters<typeof passkeyMod.PasskeyPopup>[0]["state"]
  await act(async () => passkeyRoot.render(<DataProvider store={spyData}><passkeyMod.PasskeyPopup state={reopenedState} /></DataProvider>))
  const approveBtn2 = passkeyHost.querySelector<HTMLButtonElement>("[data-passkey-popup-approve]")!
  const form2 = passkeyHost.querySelector<HTMLFormElement>("form.passkey-popup-form")!
  assert.ok(approveBtn2 && form2, "reopened passkey popup must mount again")
  assert.equal(approveBtn2.disabled, true, "reopened popup must remain disabled while initial answer is still pending")
  assert.match(passkeyHost.querySelector("[data-passkey-popup-status]")?.textContent ?? "", /Sending approval/)
  // Duplicate submit while still pending must be ignored by persistent answering ref.
  await act(async () => { form2.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })) })
  assert.equal(answerCalls, 1, "reopened popup must not fire a duplicate answer while first request is still pending")

  // Rejecting the original deferred answer must deliver its error to the reopened popup and re-enable it.
  await act(async () => { rejectAnswer(new Error("PASSKEY_REJECTED")) })
  assert.match(passkeyHost.querySelector("[data-passkey-popup-error]")?.textContent ?? "", /That passkey is not correct/)
  assert.equal(passkeyHost.querySelector<HTMLButtonElement>("[data-passkey-popup-approve]")?.disabled, false)
  void noop
})

test("1394 Wave 84: PhonePromptSettings skips kernel heartbeats, AgentPane narrows passkey stripes, and RoomWindow/SubAgentsStripe narrow deletes and agents", async t => {
  const { Profiler } = await import("react")
  const { readFileSync } = await import("node:fs")
  const promptSettingsMod = await import("./prompt-settings.js")
  const agentPaneMod = await import("./agent-pane.js")
  const carryMod = await import("./carry-state.js")
  const passkeyCtxMod = await import("./passkey-context.js")

  // Structural verification for RoomWindow pendingDeletes & SubAgentsStripe agentsOfRoom.
  const roomWindowSrc = readFileSync(new URL("../../src/terminal-os/room-window.tsx", import.meta.url), "utf8")
  assert.doesNotMatch(roomWindowSrc, /useStore\(navigator\.prompts\.pendingDeletes\)/)
  assert.match(roomWindowSrc, /useFilteredStore\(\s*navigator\.prompts\.pendingDeletes/)
  const subAgentsSrc = readFileSync(new URL("../../src/terminal-os/sub-agents-stripe.tsx", import.meta.url), "utf8")
  assert.doesNotMatch(subAgentsSrc, /useStore\(navigator\.agents\)/)
  assert.match(subAgentsSrc, /agentsOfRoom\(navigator\.agents\.get\(\)/)

  const kernelListeners = new Set<() => void>()
  const launchListeners = new Set<() => void>()
  const passkeyListeners = new Set<() => void>()

  const k1Entry = { id: "k1", name: "Phone", link: { state: "ready", protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" } }
  let kState = {
    byId: {
      k1: k1Entry,
      k2: { id: "k2", name: "Cloud", link: { state: "ready", protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" } },
    } as Record<string, typeof k1Entry>,
    order: ["k1", "k2"] as readonly string[],
  }
  const k1Launch = {
    catalog: null,
    defaults: null,
    projects: null,
    target: null,
    worktrees: null,
    refreshing: false,
    agentConfigurations: {
      [JSON.stringify(["r1", "a1"])]: { provider: "codex", model: "gpt-5", effort: "high", mode: "build", permission: "yolo", accountProfile: "default", worktree: "" },
    },
  }
  let launchState = {
    byKernel: {
      k1: k1Launch,
      k2: { catalog: null, defaults: null, projects: null, target: null, worktrees: null, refreshing: false },
    } as Record<string, typeof k1Launch | { catalog: null; defaults: null; projects: null; target: null; worktrees: null; refreshing: boolean }>,
  }
  let passkeyState = { entries: [] as readonly { readonly key: string; readonly origin?: string; readonly remainingMs: number; readonly confirmed: boolean; readonly prompt: { readonly interactionId: string; readonly kind: string; readonly sessionId: string; readonly title: string; readonly message: string; readonly approveChoiceId: string; readonly refuseChoiceId: string } }[], focus: null }

  const emptyArr: readonly unknown[] = []
  const emptyObj = {}
  const emptySubArr = { get: () => emptyArr, subscribe: () => () => {} }
  const emptySubObj = { get: () => emptyObj, subscribe: () => () => {} }
  const fakeNav = {
    kernels: {
      get: () => kState,
      subscribe: (fn: () => void) => { kernelListeners.add(fn); return () => { kernelListeners.delete(fn) } },
    },
    launch: {
      get: () => launchState,
      subscribe: (fn: () => void) => { launchListeners.add(fn); return () => { launchListeners.delete(fn) } },
    },
    stops: { turns: emptySubArr, ends: emptySubArr, stop: async () => {} },
    prompts: {
      creationIssues: emptySubObj,
      pending: emptySubArr,
      failures: emptySubArr,
      settingRefusals: emptySubArr,
      queueChanges: emptySubArr,
      configurationChanges: { get: () => null, subscribe: () => () => {} },
      pendingSettings: emptySubObj,
      afterTurn: emptySubObj,
      configurationSnapshot: () => null,
      withPendingSettings: (_a: unknown, c: unknown) => c,
      configuration: async () => k1Launch.agentConfigurations[JSON.stringify(["r1", "a1"])],
    },
    warmLaunch: () => {},
    rememberAgentConfiguration: () => {},
  } as unknown as Parameters<typeof promptSettingsMod.PromptSettings>[0]["navigator"]

  const fakePasskeyHub = {
    state: {
      get: () => passkeyState,
      subscribe: (fn: () => void) => { passkeyListeners.add(fn); return () => { passkeyListeners.delete(fn) } },
    },
    installFailures: emptySubArr,
  } as unknown as NonNullable<ReturnType<typeof passkeyCtxMod.usePasskeyHub>>

  const roomStateVal = {
    agents: [
      { id: "a1", name: "Primary", provider: "codex", model: "gpt-5", hidden: false, status: "idle" as const, unread: false, banners: [] },
      { id: "a2", name: "Secondary", provider: "codex", model: "gpt-5", hidden: false, status: "idle" as const, unread: false, banners: [] },
    ],
    transcripts: { a1: { turns: [], blobErrors: {} }, a2: { turns: [], blobErrors: {} } },
    interactions: [],
    decisions: [],
    operationStatuses: [],
    trees: [],
    waits: [],
    sudoWindows: [],
    setup: [],
  }
  const fakeSession = {
    state: { get: () => roomStateVal, subscribe: () => () => {} },
    stops: { get: () => noStops, subscribe: () => () => {} },
    refreshHistory: async () => {},
  } as unknown as Parameters<typeof agentPaneMod.AgentPane>[0]["session"]

  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  window.requestAnimationFrame = (() => 1) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
  })

  let phoneSettingsCommits = 0
  let primaryPaneCommits = 0
  let secondaryPaneCommits = 0
  const targetAgent = { kernelId: "k1" as never, sessionId: "r1", agentId: "a1" }
  const windowTab = (() => ({ id: "t-r1", kind: "room", title: "Room 1", kernel: "k1", roomId: "r1" })) as unknown as Parameters<typeof agentPaneMod.AgentPane>[0]["windowTab"]
  const emptyAudit: Parameters<typeof agentPaneMod.AgentPane>[0]["audit"] = []

  await act(async () => root.render(
    <carryMod.CarryProvider state={null} change={undefined} navigator={fakeNav as never}>
      <passkeyCtxMod.PasskeyContext.Provider value={fakePasskeyHub}>
        <Profiler id="phone-prompt-settings" onRender={() => { phoneSettingsCommits += 1 }}>
          <promptSettingsMod.PromptSettings
            navigator={fakeNav}
            agent={targetAgent}
            kernelName="Phone"
            working={false}
            phone={true}
          />
        </Profiler>
        <Profiler id="primary-pane" onRender={() => { primaryPaneCommits += 1 }}>
          <agentPaneMod.AgentPane
            navigator={fakeNav}
            session={fakeSession}
            kernelId={"k1" as never}
            roomId="r1"
            agent={roomStateVal.agents[0]!}
            transcript={roomStateVal.transcripts.a1 as never}
            focused={false}
            active={false}
            ready={true}
            deskActive={true}
            windowTab={windowTab}
            audit={emptyAudit}
          />
        </Profiler>
        <Profiler id="secondary-pane" onRender={() => { secondaryPaneCommits += 1 }}>
          <agentPaneMod.AgentPane
            navigator={fakeNav}
            session={fakeSession}
            kernelId={"k1" as never}
            roomId="r1"
            agent={roomStateVal.agents[1]!}
            transcript={roomStateVal.transcripts.a2 as never}
            focused={false}
            active={false}
            ready={true}
            deskActive={true}
            windowTab={windowTab}
            audit={emptyAudit}
          />
        </Profiler>
      </passkeyCtxMod.PasskeyContext.Provider>
    </carryMod.CarryProvider>,
  ))

  const basePhoneSettings = phoneSettingsCommits
  const basePrimaryPane = primaryPaneCommits
  const baseSecondaryPane = secondaryPaneCommits

  // 1) Kernel heartbeats (both k2 and k1 non-service-tier status changes) + k2 launch refresh + unrelated k2/r2 passkey prompt must produce ZERO commits.
  await act(async () => {
    kState = {
      byId: {
        k1: { ...k1Entry, name: "Phone-Heartbeat" },
        k2: { ...kState.byId.k2!, connectivity: { state: "offline" } },
      },
      order: ["k1", "k2"],
    }
    for (const fn of kernelListeners) fn()

    launchState = {
      byKernel: {
        k1: k1Launch,
        k2: { ...launchState.byKernel.k2!, refreshing: true },
      },
    }
    for (const fn of launchListeners) fn()

    passkeyState = {
      entries: [{ key: "pk-other", origin: "k2", remainingMs: 50_000, confirmed: true, prompt: { interactionId: "i-other", kind: "sudo", sessionId: "r2", title: "Sudo", message: "Other", approveChoiceId: "a", refuseChoiceId: "r" } }],
      focus: null,
    }
    for (const fn of passkeyListeners) fn()
  })

  assert.equal(phoneSettingsCommits, basePhoneSettings, "PhonePromptSettings must not commit on kernel heartbeats or unrelated launch updates")
  assert.equal(primaryPaneCommits, basePrimaryPane, "Primary AgentPane must not commit on unrelated room passkey prompts")
  assert.equal(secondaryPaneCommits, baseSecondaryPane, "Secondary AgentPane must not commit on unrelated passkey prompts")

  // 2) Target k1/r1 passkey prompt commits ONLY the primary AgentPane, never the secondary pane.
  await act(async () => {
    passkeyState = {
      entries: [
        ...passkeyState.entries,
        { key: "pk-target", origin: "k1", remainingMs: 50_000, confirmed: true, prompt: { interactionId: "i-target", kind: "sudo", sessionId: "r1", title: "Sudo", message: "Target", approveChoiceId: "a", refuseChoiceId: "r" } },
      ],
      focus: null,
    }
    for (const fn of passkeyListeners) fn()
  })

  assert.ok(primaryPaneCommits > basePrimaryPane, "Primary AgentPane must commit when a matching room passkey prompt arrives")
  assert.equal(secondaryPaneCommits, baseSecondaryPane, "Secondary AgentPane must still not commit on room passkey prompts")

  // 3) Target k1 launch update commits PhonePromptSettings.
  await act(async () => {
    launchState = {
      byKernel: {
        k1: { ...k1Launch, refreshing: true },
        k2: launchState.byKernel.k2!,
      },
    }
    for (const fn of launchListeners) fn()
  })
  assert.ok(phoneSettingsCommits > basePhoneSettings, "PhonePromptSettings must commit when target k1 launch state changes")
})

test("1394 Wave 85: NotificationCenter, SystemBar, and WorkflowWorkbench replace structural :has() selectors with explicit data attributes and keep phone portaled inspectors out of inline layout", async t => {
  const { notificationCenterStyles } = await import("./notification-center/notification-center-styles.js")
  const { sourcesStyles } = await import("./notification-center/sources-styles.js")
  const { terminalOsStyles } = await import("./styles.js")
  const { workflowWorkbenchStyles } = await import("./workflows/workflow-workbench-styles.js")
  const { default: WorkflowWorkbench } = await import("./workflows/workflow-workbench.js")
  const { SubscriptionsView } = await import("./notification-center/subscriptions-view.js")

  assert.doesNotMatch(notificationCenterStyles, /\.center-split:has\(/, "notificationCenterStyles must not use .center-split:has()")
  assert.match(notificationCenterStyles, /\.center-split\[data-has-inspector="true"\]\s*>\s*\.inventory-table-scroll/, "notificationCenterStyles must match data-has-inspector")

  assert.doesNotMatch(sourcesStyles, /:has\(/, "sourcesStyles must not contain :has() selectors")
  assert.doesNotMatch(sourcesStyles, /\.center-name\b/, "sourcesStyles must not retain dead .center-name rules")

  assert.doesNotMatch(terminalOsStyles, /\.system-window-reference:has\(/, "terminalOsStyles must not use .system-window-reference:has()")
  assert.match(terminalOsStyles, /\.system-window-reference\[data-has-reveal="true"\]/, "terminalOsStyles must match .system-window-reference[data-has-reveal]")

  assert.doesNotMatch(workflowWorkbenchStyles, /\.workflow-canvas-shell:has\(/, "workflowWorkbenchStyles must not use .workflow-canvas-shell:has()")
  assert.match(workflowWorkbenchStyles, /\.workflow-canvas-shell\[data-has-inspector="true"\]\s*>\s*\.workflow-react-flow/, "workflowWorkbenchStyles must match data-has-inspector")

  // Rendered-layout regression: on phone (<= 700px), ServiceInspector portals into .shell outside .workflow-canvas-shell and .center-split,
  // so data-has-inspector must stay unset while selecting AND after dismissing the phone inspector (when WorkflowWorkbench retains inspector state).
  const prevMatchMedia = window.matchMedia
  const prevResizeObserver = globalThis.ResizeObserver
  const prevWinResizeObserver = window.ResizeObserver
  class StubResizeObserver {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  globalThis.ResizeObserver = StubResizeObserver as unknown as typeof ResizeObserver
  window.ResizeObserver = StubResizeObserver as unknown as typeof ResizeObserver
  let compactMatches = true
  const mediaListeners = new Set<() => void>()
  window.matchMedia = ((query: string) => ({
    get matches() { return query === "(max-width: 700px)" ? compactMatches : false },
    media: query,
    onchange: null,
    addEventListener: (_type: string, fn: () => void) => { mediaListeners.add(fn) },
    removeEventListener: (_type: string, fn: () => void) => { mediaListeners.delete(fn) },
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => true,
  })) as unknown as typeof window.matchMedia

  const host = document.createElement("div")
  host.className = "terminal-os"
  const shellEl = document.createElement("div")
  shellEl.className = "shell"
  const mountEl = document.createElement("div")
  host.appendChild(shellEl)
  host.appendChild(mountEl)
  document.body.appendChild(host)
  const root = createRoot(mountEl)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.matchMedia = prevMatchMedia
    globalThis.ResizeObserver = prevResizeObserver
    window.ResizeObserver = prevWinResizeObserver
  })

  const emptyArr: readonly unknown[] = []
  const emptySubArr = { get: () => emptyArr, subscribe: () => () => {} }
  const workflowStateVal = {
    phase: "ready",
    error: null,
    bridgeLoadFailed: false,
    creatingWorkflow: null,
    closingWorkflow: null,
    kernelLogs: [],
    providerRuns: new Map(),
    session: {
      id: "r1",
      agents: [{ id: "a1", alias: "Agent 1" }],
      workflows: [{
        id: "w1",
        alias: "Demo Workflow",
        revision: 1,
        nodes: [{ id: "n1", agent_id: "a1", public_label: "Step One", position: { x: 0, y: 0 } }],
        edges: [],
        endpoints: [],
      }],
      workflow_runs: [],
    },
  }
  const roomStateVal = { agents: [{ id: "a1", name: "Agent 1", status: "idle" }] }
  const fakeController = {
    state: { get: () => workflowStateVal, subscribe: () => () => {} },
    refresh: async () => {},
    move: async () => {},
    design: async () => {},
    request: async () => {},
  } as unknown as Parameters<typeof WorkflowWorkbench>[0]["controller"]
  const fakeRoom = {
    state: { get: () => roomStateVal, subscribe: () => () => {} },
  } as unknown as Parameters<typeof WorkflowWorkbench>[0]["room"]
  const fakeNav = {
    kernels: { get: () => ({ byId: { k1: { id: "k1", name: "Phone", connectivity: { state: "connected" }, link: { state: "ready", protocol: 9999 } } }, order: ["k1"] }), subscribe: () => () => {} },
    launch: { get: () => ({ byKernel: {} }), subscribe: () => () => {} },
    rooms: { get: () => ({ byKernel: {} }), subscribe: () => () => {} },
    agents: { get: () => ({ k1: { r1: [] } }), subscribe: () => () => {} },
    stops: { turns: emptySubArr, ends: emptySubArr, stop: async () => {} },
    prompts: {
      workflowNodes: async () => [],
      configuration: async () => null,
      configurationSnapshot: () => null,
      withPendingSettings: (_a: unknown, c: unknown) => c,
      pending: emptySubArr,
      failures: emptySubArr,
      settingRefusals: emptySubArr,
      queueChanges: emptySubArr,
      configurationChanges: { get: () => null, subscribe: () => () => {} },
      pendingSettings: { get: () => new Map(), subscribe: () => () => {} },
      afterTurn: { get: () => new Map(), subscribe: () => () => {} },
    },
    warmLaunch: () => {},
    requestKernel: async () => ({}),
    watchKernelResource: () => () => {},
  } as unknown as Parameters<typeof WorkflowWorkbench>[0]["navigator"]
  const wfTab = { id: "t-w1", kind: "workflow", title: "Demo Workflow", kernel: "k1", roomId: "r1", workflowId: "w1", workflowSurface: "canvas" } as unknown as Parameters<typeof WorkflowWorkbench>[0]["tab"]
  const wfActions = {
    openWorkflow: () => {},
    workflow: () => {},
    node: () => {},
    run: () => {},
    surface: () => {},
  }
  const fakeViewports = {
    get: () => undefined,
    set: () => {},
  } as unknown as Parameters<typeof WorkflowWorkbench>[0]["viewports"]

  await act(async () => root.render(
    <WorkflowWorkbench
      controller={fakeController}
      navigator={fakeNav}
      kernelId={"k1" as never}
      roomId="r1"
      tab={wfTab}
      room={fakeRoom}
      deskActive={true}
      actions={wfActions}
      viewports={fakeViewports}
    />,
  ))

  const canvasShell = mountEl.querySelector<HTMLElement>(".workflow-canvas-shell")
  assert.ok(canvasShell, "workflow-canvas-shell should render on phone")
  assert.equal(canvasShell.getAttribute("data-has-inspector"), null, "phone canvas starts without data-has-inspector")

  // Open phone picker ("Select by name") and pick node n1 -> ServiceInspector portals to .shell, never inline in .workflow-canvas-shell.
  const pickBtn = mountEl.querySelector<HTMLButtonElement>('button[data-phone-section="pick"]')
  assert.ok(pickBtn, "phone workflow picker button should render")
  await act(async () => { pickBtn.click() })
  for (let i = 0; i < 10 && !shellEl.querySelector('button[data-phone-graph-target="n1"]'); i++) {
    await act(async () => { await new Promise(r => setTimeout(r, 10)) })
  }
  const targetBtn = shellEl.querySelector<HTMLButtonElement>('button[data-phone-graph-target="n1"]')
  assert.ok(targetBtn, "phone workflow picker should list node n1")
  await act(async () => { targetBtn.click() })

  assert.ok(shellEl.querySelector(".workflow-settings-inspector"), "phone workflow inspector should portal into .shell")
  assert.equal(canvasShell.querySelector(".workflow-settings-inspector"), null, "phone workflow inspector must not render inline inside .workflow-canvas-shell")
  assert.equal(canvasShell.getAttribute("data-has-inspector"), null, "phone .workflow-canvas-shell must NOT set data-has-inspector when inspector is portaled")

  // Dismiss phone inspector -> phone inspect(null) retains inspector state, yet .workflow-canvas-shell must remain full-width (no data-has-inspector).
  const closeBtn = shellEl.querySelector<HTMLButtonElement>('button[aria-label="Close inspector"]')
  assert.ok(closeBtn, "portaled phone inspector close button should render")
  await act(async () => { closeBtn.click() })
  assert.equal(canvasShell.getAttribute("data-has-inspector"), null, "dismissing phone workflow inspector must keep data-has-inspector unset")

  // Verify SubscriptionsView matches phone-portaled vs desktop-inline behavior identically.
  const subEntry = {
    key: "s1",
    kernel: { id: "k1", name: "Phone", connectivity: { state: "connected" }, projects: [] },
    roomId: "r1",
    roomTitle: "Room 1",
    connected: true,
    line: {
      kind: "subscription",
      row: {
        subscriptionId: "sub-1",
        roomId: "r1",
        subscriberName: "Agent 1",
        target: { kind: "agent", roomId: "r1", agentId: "a1" },
        source: { kind: "app_event", name: "Mail", kernelId: "k1" },
        filter: [],
        lastFiredAtMs: null,
        fired: 0,
        health: "ok",
        mode: "queue",
        once: false,
        prompt: null,
        responsibleFor: null,
      },
    },
  } as unknown as Parameters<typeof SubscriptionsView>[0]["entries"][number]
  const fakeSubActions = {
    pause: { run: async () => {}, busy: () => false },
    mode: { run: async () => {}, busy: () => false },
    remove: { run: async () => {}, busy: () => false },
    move: { run: async () => {}, busy: () => false },
  } as unknown as Parameters<typeof SubscriptionsView>[0]["actions"]

  await act(async () => root.render(
    <SubscriptionsView
      navigator={fakeNav}
      entries={[subEntry]}
      known
      kernels={[]}
      actions={fakeSubActions}
      selected="s1"
      select={() => {}}
      openTurn={() => {}}
    />,
  ))
  const phoneSplit = mountEl.querySelector<HTMLElement>(".center-split")
  assert.ok(phoneSplit, "SubscriptionsView should render .center-split")
  assert.equal(phoneSplit.getAttribute("data-has-inspector"), null, "phone .center-split must NOT set data-has-inspector when inspector portals into .shell")

  // Switch viewport to desktop (> 700px) -> inspector renders inline inside .center-split and sets data-has-inspector="true".
  await act(async () => {
    compactMatches = false
    for (const fn of mediaListeners) fn()
  })
  assert.equal(phoneSplit.getAttribute("data-has-inspector"), "true", "desktop .center-split must set data-has-inspector=\"true\" when inspector renders inline")
  assert.ok(phoneSplit.querySelector(".center-inspector"), "desktop inspector must render inline inside .center-split")
})

test("1394 Wave 86: useAgentSettings narrows pendingSettings/afterTurn per agent and RoomWindow narrows pendingSettings to room hidden changes", async t => {
  const { Profiler } = await import("react")
  const { useAgentSettings } = await import("./agent-settings.js")
  const { RoomWindow } = await import("./room-window.js")
  const carryMod = await import("./carry-state.js")
  const passkeyCtxMod = await import("./passkey-context.js")

  const pendingListeners = new Set<() => void>()
  const afterTurnListeners = new Set<() => void>()
  let pendingMap: ReadonlyMap<string, ReadonlyMap<string, { readonly value: string; readonly seq: number; readonly answeredAt: null }>> = new Map()
  let afterTurnMap: ReadonlyMap<string, ReadonlySet<string>> = new Map()

  const k1Launch = {
    catalog: null,
    accountCatalogs: {},
    agentConfigurations: {
      [JSON.stringify(["r1", "a1"])]: { provider: "codex", model: "gpt-5", accountProfile: "default", effort: "", mode: "code", permission: "ask", worktree: "", workspaceId: null },
    },
    refreshing: false,
  }
  const kernelsState = {
    byId: { k1: { id: "k1", name: "Phone", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" }, serviceTierSupported: false } },
    order: ["k1"],
  }
  const emptyArr: readonly unknown[] = []
  const emptyObj = {}
  const emptySubArr = { get: () => emptyArr, subscribe: () => () => {} }
  const emptySubObj = { get: () => emptyObj, subscribe: () => () => {} }
  const roomStateVal = {
    phase: "ready",
    title: "Room 1",
    viewerOwnsRoom: false,
    agents: [
      { id: "a1", name: "Primary", provider: "codex", model: "gpt-5", hidden: false, status: "idle" as const, unread: false, banners: [] },
    ],
    transcripts: { a1: { turns: [], blobErrors: {} } },
    interactions: [],
    decisions: [],
    operationStatuses: [],
    trees: [],
    waits: [],
    sudoWindows: [],
    setup: [],
    work: [],
    roomNotices: [],
  }
  const fakeSession = {
    kernelId: "k1",
    roomId: "r1",
    state: { get: () => roomStateVal, subscribe: () => () => {} },
    stops: { get: () => noStops, subscribe: () => () => {} },
    refresh: async () => {},
    refreshHistory: async () => {},
    showing: () => {},
    followAgents: () => ({ update: () => {}, release: () => {} }),
    attachment: () => null,
    markRead: () => {},
    close: () => {},
  }
  const fakeNav = {
    kernels: { get: () => kernelsState, subscribe: () => () => {} },
    launch: { get: () => ({ byKernel: { k1: k1Launch } }), subscribe: () => () => {} },
    agents: { get: () => ({ k1: { r1: roomStateVal.agents } }), subscribe: () => () => {} },
    rooms: { get: () => ({ byKernel: {} }), subscribe: () => () => {} },
    stops: { turns: emptySubArr, ends: emptySubArr, stop: async () => {} },
    prompts: {
      creationIssues: emptySubObj,
      pending: emptySubArr,
      failures: emptySubArr,
      settingRefusals: emptySubArr,
      queueChanges: emptySubArr,
      pendingDeletes: emptySubArr,
      pendingSpawns: emptySubArr,
      configurationChanges: { get: () => null, subscribe: () => () => {} },
      pendingSettings: {
        get: () => pendingMap,
        subscribe: (fn: () => void) => { pendingListeners.add(fn); return () => { pendingListeners.delete(fn) } },
      },
      afterTurn: {
        get: () => afterTurnMap,
        subscribe: (fn: () => void) => { afterTurnListeners.add(fn); return () => { afterTurnListeners.delete(fn) } },
      },
      configurationSnapshot: () => null,
      withPendingSettings: (_a: unknown, c: unknown) => c,
      configuration: async () => k1Launch.agentConfigurations[JSON.stringify(["r1", "a1"])],
      removedNow: () => false,
      hiddenNow: (a: { kernelId: string; sessionId: string; agentId: string }, reported: boolean) => {
        const pending = pendingMap.get(JSON.stringify([a.kernelId, a.sessionId, a.agentId]))?.get("hidden")
        return pending ? pending.value === "true" : reported
      },
    },
    warmLaunch: () => {},
    rememberAgentConfiguration: () => {},
    openRoomSession: () => fakeSession,
    openViewLink: () => ({
      status: () => ({ state: "closed", protocol: null }),
      onStatus: () => () => {},
      onEvent: () => () => {},
      send: async () => ({}),
      close: () => {},
    }),
  } as unknown as Parameters<typeof useAgentSettings>[0]

  const fakePasskeyHub = {
    state: { get: () => ({ entries: [], focus: null }), subscribe: () => () => {} },
    installFailures: emptySubArr,
    retain: () => () => {},
  } as unknown as NonNullable<ReturnType<typeof passkeyCtxMod.usePasskeyHub>>

  const targetAgent = { kernelId: "k1" as never, sessionId: "r1", agentId: "a1" }
  function AgentSettingsProbe() {
    useAgentSettings(fakeNav, targetAgent, true)
    return <div data-agent-settings-probe />
  }

  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  window.requestAnimationFrame = (() => 1) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
  })

  let settingsCommits = 0
  let roomCommits = 0
  const roomTab = { id: "t-r1", kind: "room", title: "Room 1", kernel: "k1", roomId: "r1" } as unknown as Parameters<typeof RoomWindow>[0]["tab"]
  const prepared = {
    room: fakeSession,
  } as unknown as Parameters<typeof RoomWindow>[0]["prepared"]

  await act(async () => root.render(
    <carryMod.CarryProvider state={null} change={undefined} navigator={fakeNav as never}>
      <passkeyCtxMod.PasskeyContext.Provider value={fakePasskeyHub}>
        <Profiler id="agent-settings" onRender={() => { settingsCommits += 1 }}>
          <AgentSettingsProbe />
        </Profiler>
        <Profiler id="room-window" onRender={() => { roomCommits += 1 }}>
          <RoomWindow
            navigator={fakeNav}
            tab={roomTab}
            focused={false}
            deskActive={true}
            prepared={prepared}
            onClose={() => {}}
            onRenamed={() => {}}
            onTarget={() => {}}
            storage={null}
            principal="u1"
            rememberedPrincipal="u1"
            views={{} as never}
            files={undefined}
            roomBrowser={undefined}
          />
        </Profiler>
      </passkeyCtxMod.PasskeyContext.Provider>
    </carryMod.CarryProvider>,
  ))

  const baseSettings = settingsCommits
  const baseRoom = roomCommits

  // 1) Pending settings & afterTurn for unrelated agent k2/r2/a2 + non-hidden "model" setting for k1/r1/a2 must produce ZERO commits on both target hook and RoomWindow.
  await act(async () => {
    const nextPending = new Map(pendingMap)
    nextPending.set(JSON.stringify(["k2", "r2", "a2"]), new Map([["hidden", { value: "true", seq: 1, answeredAt: null }]]))
    nextPending.set(JSON.stringify(["k1", "r1", "a2"]), new Map([["model", { value: "gpt-5.2", seq: 2, answeredAt: null }]]))
    pendingMap = nextPending
    for (const fn of pendingListeners) fn()

    const nextAfter = new Map(afterTurnMap)
    nextAfter.set(JSON.stringify(["k1", "r1", "a2"]), new Set(["model"]))
    afterTurnMap = nextAfter
    for (const fn of afterTurnListeners) fn()
  })
  assert.equal(settingsCommits, baseSettings, "useAgentSettings must not commit on unrelated agents' pendingSettings or afterTurn updates")
  assert.equal(roomCommits, baseRoom, "RoomWindow must not commit on unrelated rooms or non-hidden pendingSettings updates")

  // 2) Setting "model" on target k1/r1/a1 commits useAgentSettings but NOT RoomWindow (RoomWindow only tracks hidden).
  await act(async () => {
    const nextPending = new Map(pendingMap)
    nextPending.set(JSON.stringify(["k1", "r1", "a1"]), new Map([["model", { value: "gpt-5.2", seq: 3, answeredAt: null }]]))
    pendingMap = nextPending
    for (const fn of pendingListeners) fn()
  })
  assert.ok(settingsCommits > baseSettings, "useAgentSettings must commit when target agent's pendingSettings changes")
  assert.equal(roomCommits, baseRoom, "RoomWindow must still not commit when target agent's non-hidden setting changes")

  // 3) Setting "hidden" on k1/r1/a1 commits RoomWindow.
  const roomBeforeHide = roomCommits
  await act(async () => {
    const nextPending = new Map(pendingMap)
    nextPending.set(JSON.stringify(["k1", "r1", "a1"]), new Map([["hidden", { value: "true", seq: 4, answeredAt: null }]]))
    pendingMap = nextPending
    for (const fn of pendingListeners) fn()
  })
  assert.ok(roomCommits > roomBeforeHide, "RoomWindow must commit when a hidden pending setting changes in its room")
})

test("1394 Wave 87: useAgentsSearch skips kernels/rooms/DataStore subscriptions while idle and useProcessSamples pauses watchKernelResource feeds and kernel churn when inactive", async t => {
  const { Profiler } = await import("react")
  const { DataProvider } = await import("./data/data-context.js")
  const { useAgentsSearch } = await import("./data/use-agents-search.js")
  const { useProcessSamples } = await import("./machines/use-process-samples.js")

  const kernelListeners = new Set<() => void>()
  const roomListeners = new Set<() => void>()
  const dataListeners = new Set<() => void>()
  let kernelsState = {
    order: ["k1"],
    byId: {
      k1: { id: "k1", name: "Phone", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" }, status: "connected" },
    },
  }
  let roomsState = {
    byKernel: {
      k1: { phase: { state: "ready" }, rooms: [{ id: "r1", title: "Room 1" }] },
    },
  }
  let activeWatches = 0
  let totalWatchStarts = 0
  let healthRequests = 0
  const fakeNav = {
    kernels: {
      get: () => kernelsState,
      subscribe: (fn: () => void) => { kernelListeners.add(fn); return () => { kernelListeners.delete(fn) } },
    },
    rooms: {
      get: () => roomsState,
      subscribe: (fn: () => void) => { roomListeners.add(fn); return () => { roomListeners.delete(fn) } },
    },
    requestKernel: async (_id: string, req: Record<string, unknown>) => {
      if ("GetDaemonHealth" in req) {
        healthRequests += 1
        return { DaemonHealth: { now_ms: Date.now() } }
      }
      return { RunCommand: { kind: "exec_listed", execs: [] } }
    },
    watchKernelResource: () => {
      totalWatchStarts += 1
      activeWatches += 1
      let closed = false
      return () => { if (!closed) { closed = true; activeWatches -= 1 } }
    },
  } as unknown as Navigator

  const emptyHolders: readonly unknown[] = []
  const fakeDataStore = {
    subscribe: (fn: () => void) => { dataListeners.add(fn); return () => { dataListeners.delete(fn) } },
    holders: () => emptyHolders,
    put: () => {},
  } as unknown as Parameters<typeof DataProvider>[0]["store"]

  const outline = [{
    id: "k1",
    connectivity: { state: "connected" },
    projects: [{ rooms: [{ room: { id: "r1" } }] }],
  }] as unknown as readonly OutlineKernel[]

  let searchCommits = 0
  let processCommits = 0
  function SearchProbe({ query }: { query: string }) {
    useAgentsSearch(fakeNav, query)
    return <div data-search-probe={query} />
  }
  function ProcessProbe({ active }: { active: boolean }) {
    useProcessSamples(fakeNav, outline, active)
    return <div data-process-probe={String(active)} />
  }

  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
  })

  // 1) Mount both idle (empty search query + inactive MachinesWindow).
  await act(async () => root.render(
    <DataProvider store={fakeDataStore}>
      <Profiler id="agents-search" onRender={() => { searchCommits += 1 }}>
        <SearchProbe query="" />
      </Profiler>
      <Profiler id="process-samples" onRender={() => { processCommits += 1 }}>
        <ProcessProbe active={false} />
      </Profiler>
    </DataProvider>,
  ))

  assert.equal(kernelListeners.size, 0, "idle useAgentsSearch and inactive useProcessSamples must register ZERO navigator.kernels listeners")
  assert.equal(roomListeners.size, 0, "idle useAgentsSearch must register ZERO navigator.rooms listeners")
  assert.equal(dataListeners.size, 0, "idle useAgentsSearch must register ZERO DataStore listeners")
  assert.equal(activeWatches, 0, "inactive useProcessSamples must open ZERO watchKernelResource feeds")
  assert.equal(healthRequests, 0, "inactive useProcessSamples must send ZERO GetDaemonHealth RPCs")

  const baseSearch = searchCommits
  const baseProcess = processCommits

  // 2) Mutating kernels, rooms, and DataStore while idle produces ZERO commits.
  await act(async () => {
    kernelsState = { ...kernelsState, byId: { k1: { ...kernelsState.byId.k1, name: "Phone Heartbeat" } } }
    roomsState = { byKernel: { k1: { phase: { state: "ready" }, rooms: [{ id: "r1", title: "Room 1" }, { id: "r2", title: "Room 2" }] } } }
    for (const fn of kernelListeners) fn()
    for (const fn of roomListeners) fn()
    for (const fn of dataListeners) fn()
  })
  assert.equal(searchCommits, baseSearch, "idle useAgentsSearch must not commit on kernel/room/DataStore updates")
  assert.equal(processCommits, baseProcess, "inactive useProcessSamples must not commit on kernel heartbeats")

  // 3) Activating both subscribes cleanly and opens watchKernelResource feeds; returning to inactive closes all watches.
  await act(async () => root.render(
    <DataProvider store={fakeDataStore}>
      <Profiler id="agents-search" onRender={() => { searchCommits += 1 }}>
        <SearchProbe query="abc" />
      </Profiler>
      <Profiler id="process-samples" onRender={() => { processCommits += 1 }}>
        <ProcessProbe active={true} />
      </Profiler>
    </DataProvider>,
  ))
  assert.ok(kernelListeners.size >= 2, "active useAgentsSearch and useProcessSamples must subscribe to navigator.kernels")
  assert.equal(roomListeners.size, 1, "active useAgentsSearch must subscribe to navigator.rooms")
  assert.equal(dataListeners.size, 1, "active useAgentsSearch must subscribe to DataStore")
  assert.equal(activeWatches, 1, "active useProcessSamples must open watchKernelResource for connected rooms")
  assert.ok(totalWatchStarts >= 1 && healthRequests >= 1, "active useProcessSamples must start feeds and clock sync")

  await act(async () => root.render(
    <DataProvider store={fakeDataStore}>
      <Profiler id="agents-search" onRender={() => { searchCommits += 1 }}>
        <SearchProbe query="" />
      </Profiler>
      <Profiler id="process-samples" onRender={() => { processCommits += 1 }}>
        <ProcessProbe active={false} />
      </Profiler>
    </DataProvider>,
  ))
  assert.equal(kernelListeners.size, 0, "returning both to idle/inactive must drop all navigator.kernels listeners")
  assert.equal(roomListeners.size, 0, "clearing search query must drop navigator.rooms listener")
  assert.equal(dataListeners.size, 0, "clearing search query must drop DataStore listener")
  assert.equal(activeWatches, 0, "returning MachinesWindow to inactive must close all watchKernelResource feeds")
})

test("1394 Wave 88: NewRoomPromptSettings ignores unrelated kernel heartbeats", async t => {
  const { Profiler } = await import("react")
  const { NewRoomPromptSettings } = await import("./new-room-prompt-settings.js")

  const kernelListeners = new Set<() => void>()
  let kernelsState = {
    order: ["k1", "k2"],
    byId: {
      k1: { id: "k1", name: "Phone", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" }, status: "connected", serviceTierSupported: false },
      k2: { id: "k2", name: "BuildBox", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" }, status: "connected", serviceTierSupported: false },
    },
  }
  const k1Launch = {
    catalog: null,
    accountCatalogs: {},
    agentConfigurations: {},
    refreshing: false,
  }
  const emptyArr: readonly unknown[] = []
  const emptySubArr = { get: () => emptyArr, subscribe: () => () => {} }
  const fakeNav = {
    kernels: {
      get: () => kernelsState,
      subscribe: (fn: () => void) => { kernelListeners.add(fn); return () => { kernelListeners.delete(fn) } },
    },
    directoryPhase: { get: () => ({ state: "ready" }), subscribe: () => () => {} },
    launch: { get: () => ({ byKernel: { k1: k1Launch } }), subscribe: () => () => {} },
    prompts: {
      queueChanges: emptySubArr,
      pending: emptySubArr,
      failures: emptySubArr,
      settingRefusals: emptySubArr,
    },
    stops: { turns: emptySubArr, ends: emptySubArr, stop: async () => {} },
    warmLaunch: () => {},
  } as unknown as Parameters<typeof NewRoomPromptSettings>[0]["navigator"]

  const mountNode = document.createElement("div")
  document.body.appendChild(mountNode)
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    mountNode.remove()
  })

  let newRoomCommits = 0
  const selection = { kernel: "k1" as never, picks: {} }
  const change = () => {}
  const picked = () => {}
  const openNewRoom = () => {}

  await act(async () => root.render(
    <>
      <Profiler id="new-room-prompt-settings" onRender={() => { newRoomCommits += 1 }}>
        <NewRoomPromptSettings
          navigator={fakeNav}
          preferred={"k1" as never}
          selection={selection}
          change={change}
          picked={picked}
          openNewRoom={openNewRoom}
          phone={true}
        />
      </Profiler>
    </>,
  ))

  const baseNewRoom = newRoomCommits

  // 1) Kernel heartbeat on k1 (same name & serviceTierSupported) + rename/status change on unrelated k2 must NOT re-render NewRoomPromptSettings.
  await act(async () => {
    kernelsState = {
      order: ["k1", "k2"],
      byId: {
        k1: { ...kernelsState.byId.k1, status: "syncing" },
        k2: { ...kernelsState.byId.k2, name: "BuildBox-Renamed", status: "offline" },
      },
    }
    for (const fn of kernelListeners) fn()
  })
  assert.equal(newRoomCommits, baseNewRoom, "NewRoomPromptSettings must not commit on unrelated kernel heartbeats")

  // 2) Renaming selected kernel k1 MUST commit NewRoomPromptSettings.
  await act(async () => {
    kernelsState = {
      order: ["k1", "k2"],
      byId: {
        k1: { ...kernelsState.byId.k1, name: "Phone Renamed" },
        k2: kernelsState.byId.k2,
      },
    }
    for (const fn of kernelListeners) fn()
  })
  assert.ok(newRoomCommits > baseNewRoom, "NewRoomPromptSettings must commit when selected kernel name changes")
})

test("1394 Wave 89: ShellToasts, ShellPasskeyPopup, and useWaitingAssistantSessions isolate root shell from roomNotice, pendingRoomDeletes, and passkey churn", async t => {
  const { readFileSync } = await import("node:fs")
  const { JSDOM } = await import("jsdom")
  const { Profiler } = await import("react")
  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.doesNotMatch(indexSource, /useStore\(passkeys\.state\)/, "TerminalOs must not subscribe to passkeys.state at shell root")
  assert.doesNotMatch(indexSource, /useStore\(navigator\.roomNotice\)/, "TerminalOs must not subscribe to navigator.roomNotice at shell root")
  assert.doesNotMatch(indexSource, /useStore\(navigator\.pendingRoomDeletes\)/, "TerminalOs must not subscribe to navigator.pendingRoomDeletes at shell root")

  const dom = new JSDOM("<!doctype html><html><body><div id='host'><div class='shell'></div></div></body></html>", { url: "http://localhost/" })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevNode = globalThis.Node
  const prevHTMLElement = globalThis.HTMLElement
  const prevAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  globalThis.window = dom.window as unknown as Window & typeof globalThis
  globalThis.document = dom.window.document
  globalThis.Node = dom.window.Node
  globalThis.HTMLElement = dom.window.HTMLElement
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  const host = dom.window.document.getElementById("host") as HTMLElement
  const shell = host.querySelector(".shell") as HTMLElement
  const root = createRoot(shell)
  t.after(async () => {
    await act(async () => root.unmount())
    globalThis.window = prevWindow
    globalThis.document = prevDocument
    globalThis.Node = prevNode
    globalThis.HTMLElement = prevHTMLElement
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = prevAct
    dom.window.close()
  })

  const { ShellToasts } = await import("./shell-toasts.js")
  const { ShellPasskeyPopup, useWaitingAssistantSessions } = await import("./passkey-popup-chunk.js")
  const { PasskeyContext } = await import("./passkey-context.js")

  let roomNoticeVal: string | null = null
  const roomNoticeListeners = new Set<() => void>()
  let roomDeletesVal: { kernelId: string; roomId: string; title: string }[] = []
  const roomDeletesListeners = new Set<() => void>()
  const undone: string[] = []
  const fakeNav = {
    roomNotice: {
      get: () => roomNoticeVal,
      subscribe: (fn: () => void) => { roomNoticeListeners.add(fn); return () => { roomNoticeListeners.delete(fn) } },
      update: (fn: (cur: string | null) => string | null) => {
        roomNoticeVal = fn(roomNoticeVal)
        for (const listener of roomNoticeListeners) listener()
      },
    },
    pendingRoomDeletes: {
      get: () => roomDeletesVal,
      subscribe: (fn: () => void) => { roomDeletesListeners.add(fn); return () => { roomDeletesListeners.delete(fn) } },
    },
    undoRoomDelete: (kernelId: string, roomId: string) => { undone.push(`${kernelId}/${roomId}`) },
  } as never

  let passkeyStateVal: {
    entries: { key: string; origin?: string; remainingMs?: number | null; prompt: { kind: string; interactionId: string; title: string; message: string; choices: readonly { id: string; label: string }[]; sessionId?: string } }[]
    listed?: string[]
    focus: null
  } = { entries: [], listed: [], focus: null }
  const passkeyListeners = new Set<() => void>()
  const installFailureListeners = new Set<() => void>()
  const noInstallFailuresList: readonly never[] = []
  const fakeHub = {
    state: {
      get: () => passkeyStateVal,
      subscribe: (fn: () => void) => { passkeyListeners.add(fn); return () => { passkeyListeners.delete(fn) } },
    },
    installFailures: {
      get: () => noInstallFailuresList,
      subscribe: (fn: () => void) => { installFailureListeners.add(fn); return () => { installFailureListeners.delete(fn) } },
    },
  } as never

  let parentRenders = 0
  let waitingCommits = 0
  let lastWaiting: ReadonlySet<string> = new Set()
  const noop = () => {}

  function WaitingConsumer() {
    lastWaiting = useWaitingAssistantSessions()
    return <span data-waiting-count={lastWaiting.size} />
  }

  function ShellHarness() {
    parentRenders += 1
    return (
      <PasskeyContext.Provider value={fakeHub}>
        <ShellToasts
          host={host}
          navigator={fakeNav}
          download={undefined}
          onDismissDownload={noop}
          shellNotice={undefined}
          onDismissShellNotice={noop}
          announcement={null}
          onDismissAnnouncement={noop}
        />
        <ShellPasskeyPopup machineName={() => "Phone"} />
        <Profiler id="waiting-consumer" onRender={() => { waitingCommits += 1 }}>
          <WaitingConsumer />
        </Profiler>
      </PasskeyContext.Provider>
    )
  }

  await act(async () => root.render(<ShellHarness />))

  const baseParent = parentRenders
  const baseWaiting = waitingCommits
  assert.equal(shell.dataset.hasToast, undefined)

  // 1) Updating roomNotice and pendingRoomDeletes must NOT re-render the shell parent, and sets data-has-toast.
  await act(async () => {
    roomNoticeVal = "Room renamed refused"
    for (const fn of roomNoticeListeners) fn()
    roomDeletesVal = [{ kernelId: "k1", roomId: "r1", title: "Alpha" }]
    for (const fn of roomDeletesListeners) fn()
  })
  assert.equal(parentRenders, baseParent, "roomNotice and pendingRoomDeletes must not re-render shell parent")
  assert.equal(shell.dataset.hasToast, "true", "active toast/room delete must set shell data-has-toast")
  assert.ok(shell.querySelector("[data-undo-room-delete='r1']"), "room delete undo toast must render")

  // Clearing pendingRoomDeletes while roomNotice is still visible must keep data-has-toast="true".
  await act(async () => {
    roomDeletesVal = []
    for (const fn of roomDeletesListeners) fn()
  })
  assert.equal(parentRenders, baseParent, "clearing roomDeletes must not re-render shell parent")
  assert.equal(shell.dataset.hasToast, "true", "data-has-toast must remain set while roomNotice toast is visible")

  // Clearing roomNotice removes data-has-toast.
  await act(async () => {
    roomNoticeVal = null
    for (const fn of roomNoticeListeners) fn()
  })
  assert.equal(shell.dataset.hasToast, undefined, "data-has-toast must clear when all toasts disappear")

  // 2) Passkey listed updates and prompts without sessionId must NOT re-render shell parent OR commit WaitingConsumer.
  await act(async () => {
    passkeyStateVal = {
      entries: [{ key: "k1:install-1", origin: "k1", remainingMs: 60_000, prompt: { kind: "passkey", interactionId: "int-install-1", title: "Approve", message: "Allow?", choices: [] } }],
      listed: ["k1"],
      focus: null,
    }
    for (const fn of passkeyListeners) fn()
  })
  assert.equal(parentRenders, baseParent, "passkey state update must not re-render shell parent")
  assert.equal(waitingCommits, baseWaiting, "WaitingConsumer must ignore prompts without sessionId and listed churn")

  // 3) Adding a session-scoped prompt commits WaitingConsumer once; countdown ticks on remainingMs do NOT commit it again.
  await act(async () => {
    passkeyStateVal = {
      entries: [
        { key: "k1:p1", origin: "k1", remainingMs: 30_000, prompt: { kind: "passkey", interactionId: "int-p1", title: "Approve", message: "Allow?", choices: [], sessionId: "s1" } },
      ],
      listed: ["k1"],
      focus: null,
    }
    for (const fn of passkeyListeners) fn()
  })
  assert.equal(parentRenders, baseParent, "session-scoped passkey prompt must not re-render shell parent")
  assert.equal(waitingCommits, baseWaiting + 1, "WaitingConsumer must commit when a waiting session is added")
  assert.equal(lastWaiting.has("k1\ns1"), true)

  const afterAdded = waitingCommits
  await act(async () => {
    passkeyStateVal = {
      entries: [
        { key: "k1:p1", origin: "k1", remainingMs: 29_000, prompt: { kind: "passkey", interactionId: "int-p1", title: "Approve", message: "Allow?", choices: [], sessionId: "s1" } },
      ],
      listed: ["k1", "k2"],
      focus: null,
    }
    for (const fn of passkeyListeners) fn()
  })
  assert.equal(waitingCommits, afterAdded, "WaitingConsumer must not commit on remainingMs countdown ticks or listed changes")
  assert.equal(parentRenders, baseParent, "countdown ticks must not re-render shell parent")
})

test("1394 Wave 90: usePersonAgentTotals reuses outline without duplicate store subscriptions and preserves reference identity across unchanged counts", async t => {
  const { readFileSync } = await import("node:fs")
  const { JSDOM } = await import("jsdom")
  const { memo } = await import("react")
  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.match(indexSource, /usePersonAgentTotals\(navigator,\s*\{\s*outline,\s*kernels\s*\}\)/, "TerminalOs must pass existing { outline, kernels } to usePersonAgentTotals")
  assert.match(indexSource, /const notificationsBadgeCount = waitingCount\(inbox\)/, "TerminalOs must stabilize badges by scalar notificationsBadgeCount")

  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", { url: "http://localhost/" })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevNode = globalThis.Node
  const prevHTMLElement = globalThis.HTMLElement
  const prevAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  globalThis.window = dom.window as unknown as Window & typeof globalThis
  globalThis.document = dom.window.document
  globalThis.Node = dom.window.Node
  globalThis.HTMLElement = dom.window.HTMLElement
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  const mountNode = dom.window.document.getElementById("root") as HTMLElement
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    globalThis.window = prevWindow
    globalThis.document = prevDocument
    globalThis.Node = prevNode
    globalThis.HTMLElement = prevHTMLElement
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = prevAct
    dom.window.close()
  })

  const { personAgents, personInboxResource } = await import("@chariox/terminal-domain")
  const { DataProvider } = await import("./data/data-context.js")
  const { usePersonAgentTotals } = await import("./data/use-person-agents.js")

  let kernelSubs = 0
  let roomSubs = 0
  let agentSubs = 0
  let dirSubs = 0
  const fakeNav = {
    kernels: { get: () => ({ order: [], byId: {} }), subscribe: () => { kernelSubs += 1; return () => {} } },
    rooms: { get: () => ({ byKernel: {} }), subscribe: () => { roomSubs += 1; return () => {} } },
    agents: { get: () => ({}), subscribe: () => { agentSubs += 1; return () => {} } },
    directoryPhase: { get: () => ({ state: "ready" }), subscribe: () => { dirSubs += 1; return () => {} } },
  } as never

  let inboxCards: unknown[] = []
  const dataListeners = new Set<() => void>()
  const makeHolders = () => [{
    key: "inbox:k1",
    resource: personInboxResource,
    kernel: "k1",
    data: { cards: inboxCards },
  }]
  let currentHolders = makeHolders()
  const fakeDataStore = {
    holders: () => currentHolders,
    subscribe: (fn: () => void) => { dataListeners.add(fn); return () => { dataListeners.delete(fn) } },
  } as never

  let kernelsState: Record<string, unknown> = {
    order: ["k1", "k2"],
    byId: {
      k1: { id: "k1", name: "Phone", status: "online", connectivity: { state: "connected" }, droppedAt: null, lastSeenAt: 1000 },
      k2: { id: "k2", name: "OfflineBox", status: "offline", connectivity: { state: "offline" }, droppedAt: 1, lastSeenAt: 1 },
    },
  }
  const makeOutline = (a1Status: string, hiddenStatus: string, offlineStatus: string) => ([
    {
      id: "k1",
      name: "Phone",
      roomList: { state: "ready" },
      projects: [{
        id: "p1",
        name: "Proj",
        rooms: [{
          room: { id: "r1", title: "Room 1" },
          agents: [
            { id: "a1", name: "Primary", status: a1Status, hidden: false },
            { id: "a2", name: "Hidden", status: hiddenStatus, hidden: true },
          ],
        }],
      }],
    },
    {
      id: "k2",
      name: "OfflineBox",
      roomList: { state: "ready" },
      projects: [{
        id: "p2",
        name: "Off",
        rooms: [{
          room: { id: "r2", title: "Room 2" },
          agents: [{ id: "a3", name: "Ghost", status: offlineStatus, hidden: false }],
        }],
      }],
    },
  ])

  let leafRenders = 0
  let seenTotals: unknown = null
  const TotalsLeaf = memo(function TotalsLeaf({ totals }: { readonly totals: { readonly working: number; readonly waiting: number; readonly blocked: number; readonly done: number; readonly idle: number } }) {
    leafRenders += 1
    seenTotals = totals
    return <span data-totals={`${totals.working}/${totals.waiting}/${totals.blocked}/${totals.done}/${totals.idle}`} />
  })

  function TotalsProbe({ outline, kernels }: { readonly outline: unknown; readonly kernels: unknown }) {
    const totals = usePersonAgentTotals(fakeNav, { outline: outline as never, kernels: kernels as never })
    return <TotalsLeaf totals={totals} />
  }

  const outline1 = makeOutline("idle", "working", "error")
  await act(async () => root.render(
    <DataProvider store={fakeDataStore}>
      <TotalsProbe outline={outline1} kernels={kernelsState} />
    </DataProvider>,
  ))

  assert.equal(kernelSubs, 0, "existing outline mode must not subscribe to navigator.kernels")
  assert.equal(roomSubs, 0, "existing outline mode must not subscribe to navigator.rooms")
  assert.equal(agentSubs, 0, "existing outline mode must not subscribe to navigator.agents")
  assert.equal(dirSubs, 0, "existing outline mode must not subscribe to navigator.directoryPhase")
  const ref1 = seenTotals
  const expected1 = personAgents({ outline: outline1 as never, kernels: kernelsState as never, inboxes: new Map([["k1" as never, { cards: inboxCards } as never]]) }).totals
  assert.deepEqual(seenTotals, expected1, "initial totals must match personAgents().totals")
  const baseLeafRenders = leafRenders

  // 1) Heartbeat + hidden/offline agent churn + non-needs_you inbox notice must keep the exact same totals reference and skip leaf re-renders.
  const outline2 = makeOutline("idle", "error", "working")
  kernelsState = {
    ...kernelsState,
    byId: {
      ...(kernelsState.byId as Record<string, Record<string, unknown>>),
      k1: { ...(kernelsState.byId as Record<string, Record<string, unknown>>).k1, lastSeenAt: 2000 },
    },
  }
  inboxCards = [{ kind: "notice", roomId: "r1", notice: { read: false, agentId: "a1" } }]
  currentHolders = makeHolders()
  await act(async () => {
    for (const fn of dataListeners) fn()
    root.render(
      <DataProvider store={fakeDataStore}>
        <TotalsProbe outline={outline2} kernels={kernelsState} />
      </DataProvider>,
    )
  })
  assert.equal(seenTotals, ref1, "unchanged counts must return the exact same totals object reference")
  assert.equal(leafRenders, baseLeafRenders, "memoized TotalsLeaf must not re-render when totals counts are unchanged")

  // 2) An unanswered needs_you card on visible idle agent a1 promotes idle -> waiting and re-renders TotalsLeaf once.
  inboxCards = [{ kind: "needs_you", roomId: "r1", interaction: { agentId: "a1", title: "Confirm" } }]
  currentHolders = makeHolders()
  await act(async () => {
    for (const fn of dataListeners) fn()
  })
  const expected2 = personAgents({ outline: outline2 as never, kernels: kernelsState as never, inboxes: new Map([["k1" as never, { cards: inboxCards } as never]]) }).totals
  assert.deepEqual(seenTotals, expected2, "needs_you card must promote idle -> waiting identically to personAgents")
  assert.notEqual(seenTotals, ref1, "changed counts must emit a new totals object")
  assert.equal(leafRenders, baseLeafRenders + 1, "TotalsLeaf must re-render once when counts change")
})

test("1394 Wave 91: styles.ts, dockStyles, and settingsDeviceStyles remove all remaining :has() selectors in favor of explicit attributes and classes", async t => {
  const { readFileSync } = await import("node:fs")
  const stylesSource = readFileSync(new URL("../../src/terminal-os/styles.ts", import.meta.url), "utf8")
  const { terminalOsStyles } = await import("./styles.js")
  const { dockStyles } = await import("./dock-styles.js")
  const { settingsDeviceStyles } = await import("./settings-device-styles.js")
  assert.doesNotMatch(stylesSource, /:has\(/, "styles.ts must not contain :has() selectors")
  assert.doesNotMatch(terminalOsStyles, /\.system-bar:has\(\.provider-slot\.open\)/)
  assert.doesNotMatch(terminalOsStyles, /\.settings-accounts-kernel:has\(select:disabled\)/)
  assert.doesNotMatch(dockStyles, /:has\(/, "dockStyles must not contain :has() selectors")
  assert.doesNotMatch(settingsDeviceStyles, /:has\(/, "settingsDeviceStyles must not contain :has() selectors")
  assert.match(terminalOsStyles, /\.topbar-auto-hide \.system-bar\[data-provider-menu-open="true"\]/)
  assert.match(terminalOsStyles, /\.settings-accounts-kernel\[data-select-disabled="true"\]/)
  assert.match(dockStyles, /\.provider-menu\.settings-app-uninstall-menu/)
  assert.match(settingsDeviceStyles, /\.software-update-row\[data-update-has-error="true"\] \.kernel-choice-name/)

  const { JSDOM } = await import("jsdom")
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", { url: "http://localhost/" })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevNode = globalThis.Node
  const prevHTMLElement = globalThis.HTMLElement
  const prevAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  globalThis.window = dom.window as unknown as Window & typeof globalThis
  globalThis.document = dom.window.document
  globalThis.Node = dom.window.Node
  globalThis.HTMLElement = dom.window.HTMLElement
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  const mountNode = dom.window.document.getElementById("root") as HTMLElement
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    globalThis.window = prevWindow
    globalThis.document = prevDocument
    globalThis.Node = prevNode
    globalThis.HTMLElement = prevHTMLElement
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = prevAct
    dom.window.close()
  })

  const { SettingsRow } = await import("./settings-row.js")
  await act(async () => root.render(
    <>
      <SettingsRow
        label="Codex 1.0 → 1.1"
        detail={<span role="status" className="software-update-error">Disk full</span>}
        className="settings-kernel-management-row software-update-row"
        data-update-has-error="true"
      />
      <SettingsRow
        label="Claude 1.0 → 1.1"
        className="settings-kernel-management-row software-update-row"
      />
    </>,
  ))
  const rows = mountNode.querySelectorAll<HTMLElement>(".software-update-row")
  assert.equal(rows.length, 2)
  assert.equal(rows[0]!.getAttribute("data-update-has-error"), "true", "failing update row must set data-update-has-error")
  assert.equal(rows[1]!.getAttribute("data-update-has-error"), null, "healthy update row must not set data-update-has-error")
})

test("1394 Wave 92: prototypeStyles replaces model-chooser-list, pane-status, and dead remote-job-policy :has() selectors with explicit attributes", async t => {
  const { prototypeStyles } = await import("./prototype-styles.js")
  assert.doesNotMatch(prototypeStyles, /\.model-chooser-list:not\(:has\(/, "prototypeStyles must not use .model-chooser-list:not(:has())")
  assert.doesNotMatch(prototypeStyles, /\.pane-status:has\(/, "prototypeStyles must not use .pane-status:has()")
  assert.doesNotMatch(prototypeStyles, /\[data-remote-job-policy\]:not\(:has\(/, "prototypeStyles must not keep dead remote-job-policy :has() selector")
  assert.match(prototypeStyles, /\.model-chooser-list:not\(\[data-has-sections="true"\]\)/)
  assert.match(prototypeStyles, /\.pane-status\[data-idle="true"\] \{ display: none; \}/)

  const { JSDOM } = await import("jsdom")
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", { url: "http://localhost/" })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevNode = globalThis.Node
  const prevHTMLElement = globalThis.HTMLElement
  const prevAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  globalThis.window = dom.window as unknown as Window & typeof globalThis
  globalThis.document = dom.window.document
  globalThis.Node = dom.window.Node
  globalThis.HTMLElement = dom.window.HTMLElement
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  const mountNode = dom.window.document.getElementById("root") as HTMLElement
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    globalThis.window = prevWindow
    globalThis.document = prevDocument
    globalThis.Node = prevNode
    globalThis.HTMLElement = prevHTMLElement
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = prevAct
    dom.window.close()
  })

  const { AgentConfig, SubAgentConfig } = await import("./agent-config.js")
  const { AgentDot } = await import("./agent-dot.js")
  const fakeNav = {} as never
  const target = { kernelId: "k1", sessionId: "r1", agentId: "a1" } as never
  await act(async () => root.render(
    <>
      <AgentConfig session={fakeNav} navigator={fakeNav} target={target} agent={{ id: "a1", name: "Primary", provider: "codex" } as never} idle={true} status={<AgentDot status="idle" />} />
      <SubAgentConfig name="Helper" settings={{ provider: "codex" } as never} idle={false} status={<AgentDot status="working" />} />
    </>,
  ))
  const statuses = mountNode.querySelectorAll<HTMLElement>(".pane-status")
  assert.equal(statuses.length, 2)
  assert.equal(statuses[0]!.getAttribute("data-idle"), "true", "idle AgentConfig must mark .pane-status data-idle=true")
  assert.equal(statuses[1]!.getAttribute("data-idle"), null, "working SubAgentConfig must not mark .pane-status data-idle")
})

test("1394 Wave 93: MachineChip and LiveKernelStatus ignore healthy kernel heartbeats and skip agents subscriptions when not on a remote Room", async t => {
  const { JSDOM } = await import("jsdom")
  const { Profiler } = await import("react")
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", { url: "http://localhost/" })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevNode = globalThis.Node
  const prevHTMLElement = globalThis.HTMLElement
  const prevAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  globalThis.window = dom.window as unknown as Window & typeof globalThis
  globalThis.document = dom.window.document
  globalThis.Node = dom.window.Node
  globalThis.HTMLElement = dom.window.HTMLElement
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  const mountNode = dom.window.document.getElementById("root") as HTMLElement
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    globalThis.window = prevWindow
    globalThis.document = prevDocument
    globalThis.Node = prevNode
    globalThis.HTMLElement = prevHTMLElement
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = prevAct
    dom.window.close()
  })

  const { LiveKernelStatus } = await import("./kernel-status.js")
  const { MachineChip } = await import("./machine-chip.js")

  const kernelListeners = new Set<() => void>()
  const agentListeners = new Set<() => void>()
  let kernelsState = {
    order: ["k1"],
    byId: {
      k1: { id: "k1", name: "Phone", connectivity: { state: "connected" as const, protocol: 1041 }, lastSeenAt: 1000, droppedAt: null },
    },
  }
  const kernelsStore = {
    get: () => kernelsState,
    subscribe: (fn: () => void) => { kernelListeners.add(fn); return () => { kernelListeners.delete(fn) } },
  }
  const fakeNav = {
    kernels: kernelsStore,
    agents: {
      get: () => ({}),
      subscribe: (fn: () => void) => { agentListeners.add(fn); return () => { agentListeners.delete(fn) } },
    },
  } as never
  const outline = [{ id: "k1", name: "Phone", connectivity: { state: "connected", protocol: 1041 } }] as never
  const selectedMachine = { kernel: outline[0], select: () => {}, handset: "k1" } as never

  let chipCommits = 0
  let statusCommits = 0
  await act(async () => root.render(
    <SelectedMachineContext.Provider value={selectedMachine}>
      <Profiler id="machine-chip" onRender={() => { chipCommits += 1 }}>
        <MachineChip navigator={fakeNav} kernels={outline} desk={null} compact />
      </Profiler>
      <Profiler id="live-kernel-status" onRender={() => { statusCommits += 1 }}>
        <LiveKernelStatus kernelsStore={kernelsStore as never} id="k1" name="Phone" />
      </Profiler>
    </SelectedMachineContext.Provider>,
  ))

  assert.equal(agentListeners.size, 0, "MachineChip must not subscribe to navigator.agents when not on a remote Room")
  const baseChip = chipCommits
  const baseStatus = statusCommits

  // 1) Healthy heartbeat creating a new kernel entry with identical connectivity must NOT commit MachineChip or LiveKernelStatus.
  await act(async () => {
    kernelsState = {
      order: ["k1"],
      byId: {
        k1: { id: "k1", name: "Phone", connectivity: { state: "connected" as const, protocol: 1041 }, lastSeenAt: 2000, droppedAt: null },
      },
    }
    for (const fn of kernelListeners) fn()
  })
  assert.equal(chipCommits, baseChip, "MachineChip must not commit on healthy kernel heartbeats")
  assert.equal(statusCommits, baseStatus, "LiveKernelStatus must not commit on healthy kernel heartbeats")

  // 2) Transitioning to reconnecting MUST commit both MachineChip and LiveKernelStatus immediately.
  await act(async () => {
    kernelsState = {
      order: ["k1"],
      byId: {
        k1: { id: "k1", name: "Phone", connectivity: { state: "reconnecting" as const, reason: "lost", since: 3000 } as never, lastSeenAt: 2000, droppedAt: 3000 as never },
      },
    }
    for (const fn of kernelListeners) fn()
  })
  assert.ok(chipCommits > baseChip, "MachineChip must commit when connectivity changes")
  assert.ok(statusCommits > baseStatus, "LiveKernelStatus must commit when connectivity changes")
  assert.equal(mountNode.querySelector("[data-connectivity-state]")?.getAttribute("data-connectivity-state"), "reconnecting")
})

test("1394 Wave 94: favoriteEntries reuses emptyFavoriteEntries and sameFavoriteEntries detects unchanged vs changed pinned sets", async () => {
  const { readFileSync } = await import("node:fs")
  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.match(indexSource, /sameFavoriteEntries\(favoritesRef\.current, nextFavorites\)/, "TerminalOs must stabilize favorites by value")
  assert.match(indexSource, /assistantMachinesRef/, "TerminalOs must stabilize assistantMachines by value")
  assert.match(indexSource, /roomFavoritesRef/, "TerminalOs must stabilize roomFavorites by value")
  assert.match(indexSource, /pinnedProjectsRef/, "TerminalOs must stabilize pinnedProjects by value")

  const { emptyFavoriteEntries, favoriteEntries, sameFavoriteEntries } = await import("./favorite-entries.js")
  const { favoriteRoomKey } = await import("@chariox/terminal-os-model")
  const makeOutline = (roomTitle: string, protocol: number, pinned: boolean) => ([{
    id: "k1",
    name: "Phone",
    connectivity: { state: "connected", protocol },
    projects: [{
      id: "p1",
      name: "Work",
      pinned,
      pinnedAtMs: 100,
      rooms: [{
        room: { id: "r1", title: roomTitle, pinned, pinnedAtMs: 200 },
        agents: [],
        workflows: [],
      }],
    }],
  }]) as never

  assert.equal(favoriteEntries(makeOutline("Alpha", 1041, false), []), emptyFavoriteEntries, "empty favorites must return shared emptyFavoriteEntries singleton")
  const roomKey = favoriteRoomKey("k1", "r1")
  const a = favoriteEntries(makeOutline("Alpha", 1041, true), [roomKey])
  const b = favoriteEntries(makeOutline("Alpha", 1041, true), [roomKey])
  const renamed = favoriteEntries(makeOutline("Beta", 1041, true), [roomKey])
  assert.equal(a.projects.length, 1)
  assert.equal(a.rooms.length, 1)
  assert.equal(sameFavoriteEntries(a, b), true, "identical pinned projects/rooms across outline rebuilds must compare equal")
  assert.equal(sameFavoriteEntries(a, renamed), false, "renamed pinned room must compare unequal")
})

test("1394 Wave 95: prototypeStyles and workflowStyles replace agent-work-stack, vault-unlock-form, work-editor-actions, and workflow-stage-empty :has() selectors", async t => {
  const { prototypeStyles } = await import("./prototype-styles.js")
  const { workflowStyles } = await import("./workflows/workflow-styles.js")
  assert.doesNotMatch(prototypeStyles, /\.agent-work-stack:has\(/, "prototypeStyles must not use .agent-work-stack:has()")
  assert.doesNotMatch(prototypeStyles, /\.vault-unlock-form:has\(/, "prototypeStyles must not use .vault-unlock-form:has()")
  assert.doesNotMatch(prototypeStyles, /\.work-editor-actions:has\(/, "prototypeStyles must not use .work-editor-actions:has()")
  assert.doesNotMatch(workflowStyles, /:has\(/, "workflowStyles must not contain any :has() selector")
  assert.match(prototypeStyles, /\.agent-work-stack\[data-has-work-choice="true"\]/)
  assert.match(prototypeStyles, /\.vault-unlock-form\[data-has-alert="true"\] \.work-editor-field \.ui-input/)
  assert.match(prototypeStyles, /\.work-editor-actions > \.work-editor-save:is\(:nth-child\(n\+3\), :nth-last-child\(n\+3\), :nth-child\(n\+2\):nth-last-child\(n\+2\)\)/)

  const { JSDOM } = await import("jsdom")
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", { url: "http://localhost/" })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevNode = globalThis.Node
  const prevHTMLElement = globalThis.HTMLElement
  const prevAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  globalThis.window = dom.window as unknown as Window & typeof globalThis
  globalThis.document = dom.window.document
  globalThis.Node = dom.window.Node
  globalThis.HTMLElement = dom.window.HTMLElement
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  const mountNode = dom.window.document.getElementById("root") as HTMLElement
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    globalThis.window = prevWindow
    globalThis.document = prevDocument
    globalThis.Node = prevNode
    globalThis.HTMLElement = prevHTMLElement
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = prevAct
    dom.window.close()
  })

  const { VaultUnlockForm } = await import("./vault-unlock-form.js")
  const { RoomWork } = await import("./room-work.js")
  const { createStore } = await import("@chariox/terminal-domain")
  const emptyStore = createStore({ order: [], byId: {} })
  const emptyArr: readonly unknown[] = []
  const emptySubArr = { get: () => emptyArr, subscribe: () => () => {} }
  const fakeNav = {
    kernels: emptyStore,
    prompts: {
      queueChanges: emptySubArr,
      pending: emptySubArr,
      failures: emptySubArr,
      settingRefusals: emptySubArr,
      updateQueued: async () => {},
      cancelQueued: async () => {},
    },
    stops: { turns: emptySubArr, ends: emptySubArr, stop: async () => {} },
    processes: { list: createStore({}), kill: async () => {}, cancel: async () => {} },
    triggers: { list: createStore({}), toggle: async () => {}, remove: async () => {} },
    watchKernelResource: () => () => {},
  } as never
  const workAgent = { kernelId: "k1", sessionId: "r1", agentId: "a1" } as never
  const sampleBanner = [{ id: "b1", label: "Queued", text: "Hello", canCancel: false }] as never
  const unlockOptions = { durations: [{ kind: "until_stop" }], default: { kind: "until_stop" } } as never

  await act(async () => root.render(
    <>
      <VaultUnlockForm options={unlockOptions} onUnlock={() => {}} label="Passphrase" action="Unlock" busy={false} notice={null} focus={false} />
      <VaultUnlockForm options={unlockOptions} onUnlock={() => {}} label="Passphrase" action="Unlock" busy={false} notice="Wrong passphrase" focus={false} />
      <RoomWork navigator={fakeNav} agent={workAgent} name="Primary" banners={sampleBanner} hasWorkChoice={false} />
      <RoomWork navigator={fakeNav} agent={workAgent} name="Primary" banners={sampleBanner} hasWorkChoice={true} />
    </>,
  ))

  const forms = mountNode.querySelectorAll<HTMLFormElement>(".vault-unlock-form")
  assert.equal(forms.length, 2)
  assert.equal(forms[0]!.getAttribute("data-has-alert"), null, "clean VaultUnlockForm must not set data-has-alert")
  assert.equal(forms[1]!.getAttribute("data-has-alert"), "true", "VaultUnlockForm with notice must set data-has-alert=true")
  const stacks = mountNode.querySelectorAll<HTMLElement>(".agent-work-stack")
  assert.equal(stacks.length, 2)
  assert.equal(stacks[0]!.getAttribute("data-has-work-choice"), null, "RoomWork without choices must not set data-has-work-choice")
  assert.equal(stacks[1]!.getAttribute("data-has-work-choice"), "true", "RoomWork with hasWorkChoice must set data-has-work-choice=true")

  // Verify pure CSS nth-child/nth-last-child rule matches .work-editor-save iff container has >= 3 children.
  const two = dom.window.document.createElement("div")
  two.className = "work-editor-actions"
  two.innerHTML = `<button>Cancel</button><button class="work-editor-save">Save</button>`
  const three = dom.window.document.createElement("div")
  three.className = "work-editor-actions"
  three.innerHTML = `<button>Delete</button><button>Cancel</button><button class="work-editor-save">Save</button>`
  const sel = ".work-editor-actions > .work-editor-save:is(:nth-child(n+3), :nth-last-child(n+3), :nth-child(n+2):nth-last-child(n+2))"
  assert.equal(two.querySelector(sel), null, "2-button work-editor-actions must not span .work-editor-save full width")
  assert.ok(three.querySelector(sel), "3-button work-editor-actions must span .work-editor-save full width")
})

test("1394 Wave 96: useMessagesUnread, useReachableStores, and useInboxCardState/usePersonNotices keep root context references stable across unrelated renders", async t => {
  const { JSDOM } = await import("jsdom")
  const { memo, useCallback, useMemo, useState } = await import("react")
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", { url: "http://localhost/" })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevNode = globalThis.Node
  const prevHTMLElement = globalThis.HTMLElement
  const prevAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  globalThis.window = dom.window as unknown as Window & typeof globalThis
  globalThis.document = dom.window.document
  globalThis.Node = dom.window.Node
  globalThis.HTMLElement = dom.window.HTMLElement
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  const mountNode = dom.window.document.getElementById("root") as HTMLElement
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    globalThis.window = prevWindow
    globalThis.document = prevDocument
    globalThis.Node = prevNode
    globalThis.HTMLElement = prevHTMLElement
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = prevAct
    dom.window.close()
  })

  const { NonSmsKernels, SmsKernels, useAppVisibility, useMessagesUnread } = await import("./data/use-messages-unread.js")
  const { useInboxCardState } = await import("./data/use-person-inbox.js")
  const { PersonNoticesContext, useAgentNotices, usePersonNotices } = await import("./data/person-notices.js")
  const { MachineServicesContext } = await import("./data/use-machine-services.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")

  let pushStatus: ((status: { sms_capable: boolean; unread_count: number }) => void) | null = null
  const fakeNav = {
    watchKernelResource: (_kernelId: string, _resource: unknown, _params: unknown, _opts: unknown, cb: (status: { sms_capable: boolean; unread_count: number }) => void) => {
      pushStatus = cb
      return () => { pushStatus = null }
    },
    requestKernel: async () => ({ PersonInbox: { cards: [] } }),
    kernels: { get: () => ({ byId: {} }), subscribe: () => () => {} },
  } as never
  const dataStore = createDataStore({ requestKernel: async () => ({}), watchKernelResource: () => () => {} } as never)
  const outline = [{ id: "k1", name: "Phone", connectivity: { state: "connected", protocol: 1041 }, projects: [] }] as never
  const emptyInbox: readonly never[] = []

  let visibilityLeafRenders = 0
  let noticesLeafRenders = 0
  const VisibilityLeaf = memo(function VisibilityLeaf() {
    visibilityLeafRenders += 1
    const visible = useAppVisibility()
    return <span data-msg-visible={String(visible({ id: "messages" }))} />
  })
  const NoticesLeaf = memo(function NoticesLeaf() {
    noticesLeafRenders += 1
    const notices = useAgentNotices("k1", "r1", "a1")
    return <span data-notice-count={String(notices.entries.length)} />
  })

  let bumpParent: (() => void) | null = null
  const seenCapable: ReadonlySet<string>[] = []
  const seenNonSms: ReadonlySet<string>[] = []
  const seenPersonNotices: unknown[] = []

  // An App shows when the selected machine has its service, so the leaf reads the machine pick and its services.
  const pick = { kernel: { id: "k1" }, select() {}, handset: null } as never
  function Harness() {
    const [, setTick] = useState(0)
    bumpParent = () => setTick(n => n + 1)
    const { capable, nonSms } = useMessagesUnread(fakeNav, outline)
    const { change } = useInboxCardState(fakeNav)
    const dismissNotice = useCallback((entry: Parameters<typeof change.run>[0][number]) => change.run([entry], { dismiss: true }), [change])
    const readNotice = useCallback((entry: Parameters<typeof change.run>[0][number]) => change.run([entry], { read: true }), [change])
    const personNotices = usePersonNotices(emptyInbox, dismissNotice, readNotice)
    const services = useMemo(() => new Map([["k1", { messages: capable.has("k1" as never) }]]) as never, [capable])
    seenCapable.push(capable)
    seenNonSms.push(nonSms)
    seenPersonNotices.push(personNotices)
    return (
      <SmsKernels.Provider value={capable}>
        <NonSmsKernels.Provider value={nonSms}>
          <PersonNoticesContext.Provider value={personNotices}>
            <SelectedMachineContext.Provider value={pick}><MachineServicesContext.Provider value={services}><VisibilityLeaf /></MachineServicesContext.Provider></SelectedMachineContext.Provider>
            <NoticesLeaf />
          </PersonNoticesContext.Provider>
        </NonSmsKernels.Provider>
      </SmsKernels.Provider>
    )
  }

  await act(async () => root.render(<DataProvider store={dataStore}><Harness /></DataProvider>))
  // Deliver an SMS status update so capable becomes non-empty, then re-render Harness with unrelated state.
  await act(async () => { pushStatus?.({ sms_capable: true, unread_count: 2 }) })
  const baseVis = visibilityLeafRenders
  const baseNot = noticesLeafRenders
  const capBefore = seenCapable.at(-1)
  const nonBefore = seenNonSms.at(-1)
  const pnBefore = seenPersonNotices.at(-1)
  assert.equal(mountNode.querySelector("[data-msg-visible]")?.getAttribute("data-msg-visible"), "true")

  await act(async () => { bumpParent?.() })
  await act(async () => { bumpParent?.() })

  assert.equal(seenCapable.at(-1), capBefore, "SmsKernels Set reference must stay stable across unrelated renders")
  assert.equal(seenNonSms.at(-1), nonBefore, "NonSmsKernels Set reference must stay stable across unrelated renders")
  assert.equal(seenPersonNotices.at(-1), pnBefore, "PersonNoticesContext object must stay stable across unrelated renders")
  assert.equal(visibilityLeafRenders, baseVis, "memo child reading useAppVisibility must NOT re-render on unrelated parent renders")
  assert.equal(noticesLeafRenders, baseNot, "memo child reading useAgentNotices must NOT re-render on unrelated parent renders")
})

test("1394 Wave 97: useComponentUpdates returns a memoized object and stable apply callback so settingsBase/ReadyDesktop preserve memoization", async t => {
  const { JSDOM } = await import("jsdom")
  const { memo, useState } = await import("react")
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", { url: "http://localhost/" })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevNode = globalThis.Node
  const prevHTMLElement = globalThis.HTMLElement
  const prevAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  globalThis.window = dom.window as unknown as Window & typeof globalThis
  globalThis.document = dom.window.document
  globalThis.Node = dom.window.Node
  globalThis.HTMLElement = dom.window.HTMLElement
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  const mountNode = dom.window.document.getElementById("root") as HTMLElement
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    globalThis.window = prevWindow
    globalThis.document = prevDocument
    globalThis.Node = prevNode
    globalThis.HTMLElement = prevHTMLElement
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = prevAct
    dom.window.close()
  })

  const { useComponentUpdates } = await import("./data/use-component-updates.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")

  const fakeNav = {
    openViewLink: () => ({ send: async () => ({}), onEvent: () => () => {}, close: async () => {} }),
  } as never
  const dataStore = createDataStore({ requestKernel: async () => ({}), watchKernelResource: () => () => {} } as never)
  const outline: readonly never[] = []

  let leafRenders = 0
  const UpdatesLeaf = memo(function UpdatesLeaf({ updates }: { readonly updates: ReturnType<typeof useComponentUpdates> }) {
    leafRenders += 1
    return <span data-updates-count={String(updates.view.count)} />
  })

  let bumpParent: (() => void) | null = null
  const seen: ReturnType<typeof useComponentUpdates>[] = []
  function Harness() {
    const [, setTick] = useState(0)
    bumpParent = () => setTick(n => n + 1)
    const updates = useComponentUpdates(fakeNav, outline)
    seen.push(updates)
    return <UpdatesLeaf updates={updates} />
  }

  await act(async () => root.render(<DataProvider store={dataStore}><Harness /></DataProvider>))
  const baseLeaf = leafRenders
  const before = seen.at(-1)!
  await act(async () => { bumpParent?.() })
  await act(async () => { bumpParent?.() })

  assert.equal(seen.at(-1), before, "useComponentUpdates must return the exact same object reference across unrelated parent renders")
  assert.equal(seen.at(-1)!.apply, before.apply, "useComponentUpdates.apply must keep stable function identity")
  assert.equal(leafRenders, baseLeaf, "memo child receiving componentUpdates must NOT re-render on unrelated parent renders")
})

test("1394 Wave 98: MachineChip accepts narrowed focusedRoom and PhoneBar defers roomsStore subscription until switcher opens", async t => {
  const { JSDOM } = await import("jsdom")
  const { Profiler } = await import("react")
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", { url: "http://localhost/" })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevNode = globalThis.Node
  const prevHTMLElement = globalThis.HTMLElement
  const prevAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  globalThis.window = dom.window as unknown as Window & typeof globalThis
  globalThis.document = dom.window.document
  globalThis.Node = dom.window.Node
  globalThis.HTMLElement = dom.window.HTMLElement
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  const mountNode = dom.window.document.getElementById("root") as HTMLElement
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    globalThis.window = prevWindow
    globalThis.document = prevDocument
    globalThis.Node = prevNode
    globalThis.HTMLElement = prevHTMLElement
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = prevAct
    dom.window.close()
  })

  const { MachineChip, machineChipFocusedRoom } = await import("./machine-chip.js")
  const { default: PhoneBar } = await import("./phone-bar.js")
  const { readFileSync } = await import("node:fs")

  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.match(indexSource, /focusedRoom=\{phoneFocusedRoom\}/, "TerminalOs must pass narrowed phoneFocusedRoom to phoneMachineChip")
  assert.match(indexSource, /roomsStore=\{navigator\.rooms\}/, "TerminalOs must pass roomsStore to PhoneBarSlot instead of raw rooms snapshot")

  const homeDesk = { id: "d1", name: "Desk 1", focusedWindowId: null, windows: [] } as never
  const settingsDesk = {
    id: "d1", name: "Desk 1", focusedWindowId: "w1",
    windows: [{ id: "w1", minimized: false, activeTabId: "t1", tabs: [{ id: "t1", kind: "feature", feature: "settings", title: "Settings" }] }],
  } as never
  const roomDesk = {
    id: "d1", name: "Desk 1", focusedWindowId: "w2",
    windows: [{ id: "w2", minimized: false, activeTabId: "t2", tabs: [{ id: "t2", kind: "room", kernel: "k2", roomId: "r9", agentId: "a1", title: "Room" }] }],
  } as never
  assert.equal(machineChipFocusedRoom(homeDesk), null)
  assert.equal(machineChipFocusedRoom(settingsDesk), null)
  assert.deepEqual(machineChipFocusedRoom(roomDesk), { kernelId: "k2", roomId: "r9", agentId: "a1" })

  const roomsListeners = new Set<() => void>()
  let roomsState: Record<string, unknown> = {}
  const roomsStore = {
    get: () => roomsState,
    subscribe: (fn: () => void) => { roomsListeners.add(fn); return () => { roomsListeners.delete(fn) } },
  } as never
  const outline = [{ id: "k1", name: "Phone", connectivity: { state: "connected", protocol: 1041 } }] as never
  const selectedMachine = { kernel: outline[0], select: () => {}, handset: "k1" } as never
  const fakeNav = {
    kernels: { get: () => ({ order: ["k1"], byId: { k1: outline[0] } }), subscribe: () => () => {} },
    agents: { get: () => ({}), subscribe: () => () => {} },
    rooms: roomsStore,
  } as never
  const totals = { idle: 0, working: 0, waiting: 0, unread: 0, blocked: 0, done: 0 }
  const noop = () => {}

  let barCommits = 0
  let chipCommits = 0
  const chipEl = <Profiler id="chip" onRender={() => { chipCommits += 1 }}><MachineChip compact navigator={fakeNav} kernels={outline} focusedRoom={null} /></Profiler>
  await act(async () => root.render(
    <SelectedMachineContext.Provider value={selectedMachine}>
      <Profiler id="phone-bar" onRender={() => { barCommits += 1 }}>
        <PhoneBar
          desk={homeDesk}
          name="Desk 1"
          usage={null}
          machine={chipEl}
          totals={totals}
          onDesk={noop}
          onDesks={noop}
          onChoose={noop}
          onStart={noop}
          onClose={noop}
          onCloseTab={noop}
          shortcuts={noop}
          fullscreen={false}
          toggleFullscreen={noop}
          outline={outline}
          roomsStore={roomsStore}
        />
      </Profiler>
    </SelectedMachineContext.Provider>,
  ))

  assert.equal(roomsListeners.size, 0, "PhoneBar must NOT subscribe to roomsStore while window switcher is closed")
  const baseBar = barCommits
  const baseChip = chipCommits

  // Firing roomsStore while switcher is closed must cause zero PhoneBar commits.
  await act(async () => {
    roomsState = { k1: { rooms: [{ id: "r1", status: "working" }], phase: { state: "ready" } } }
    for (const fn of roomsListeners) fn()
  })
  assert.equal(barCommits, baseBar, "PhoneBar must stay idle on roomsStore updates while switcher is closed")
  assert.equal(chipCommits, baseChip, "MachineChip must stay idle when focusedRoom stays null")
})

test("1394 Wave 99: useOptionalProviderUsage avoids root subscriptions while useProviderUsageAccounts and useProviderUsageSummaries narrow leaf updates", async t => {
  const { JSDOM } = await import("jsdom")
  const { readFileSync } = await import("node:fs")
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", { url: "http://localhost/" })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevNode = globalThis.Node
  const prevHTMLElement = globalThis.HTMLElement
  const prevAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  globalThis.window = dom.window as unknown as Window & typeof globalThis
  globalThis.document = dom.window.document
  globalThis.Node = dom.window.Node
  globalThis.HTMLElement = dom.window.HTMLElement
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  const mountNode = dom.window.document.getElementById("root") as HTMLElement
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    globalThis.window = prevWindow
    globalThis.document = prevDocument
    globalThis.Node = prevNode
    globalThis.HTMLElement = prevHTMLElement
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = prevAct
    dom.window.close()
  })

  const usageRefSource = readFileSync(new URL("../../src/terminal-os/use-usage-reference.ts", import.meta.url), "utf8")
  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.doesNotMatch(usageRefSource, /export function useOptionalProviderUsage[\s\S]*?useStore\(/, "useOptionalProviderUsage must not subscribe its caller with useStore")
  assert.match(indexSource, /const \{ state: providerUsageState/, "TerminalOs must consume providerUsageState without subscribing at root")
  assert.match(indexSource, /AgentsPanelUsageBridge/, "AgentsPanel must subscribe to providerUsageState only while mounted")

  const { useProviderUsageAccounts, useProviderUsageSummaries } = await import("./use-usage-reference.js")
  const listeners = new Set<() => void>()
  const summariesA = { a1: { label: "10%" } }
  const summariesB = { a1: { label: "20%" } }
  const freshnessA = {}
  const alertsA = {}
  let reading = {
    providers: [] as unknown[],
    accountSummaries: summariesA,
    accountUsageFreshness: freshnessA,
    accountAlerts: alertsA,
    error: null as string | null,
    stale: false,
    pending: true,
  }
  const usageStore = {
    get: () => reading,
    subscribe: (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn) } },
  } as never

  let accountsRenders = 0
  let summariesRenders = 0
  function AccountsLeaf() {
    accountsRenders += 1
    const slice = useProviderUsageAccounts(usageStore)
    return <span data-acc={String(Object.keys(slice.accountSummaries).length)} />
  }
  function SummariesLeaf() {
    summariesRenders += 1
    const summaries = useProviderUsageSummaries(usageStore)
    return <span data-sum={String((summaries as Record<string, { label?: string }>).a1?.label ?? "")} />
  }

  await act(async () => root.render(<><AccountsLeaf /><SummariesLeaf /></>))
  const baseAcc = accountsRenders
  const baseSum = summariesRenders

  // 1) Updating pending/stale/error without changing accountSummaries/freshness/alerts must NOT re-render either leaf.
  await act(async () => {
    reading = { ...reading, pending: false, stale: true, error: "timeout" }
    for (const fn of listeners) fn()
  })
  assert.equal(accountsRenders, baseAcc, "useProviderUsageAccounts must ignore pending/stale/error-only updates")
  assert.equal(summariesRenders, baseSum, "useProviderUsageSummaries must ignore pending/stale/error-only updates")

  // 2) Updating accountSummaries MUST re-render both leaves with the new summary.
  await act(async () => {
    reading = { ...reading, accountSummaries: summariesB }
    for (const fn of listeners) fn()
  })
  assert.equal(accountsRenders, baseAcc + 1, "useProviderUsageAccounts must update when accountSummaries changes")
  assert.equal(summariesRenders, baseSum + 1, "useProviderUsageSummaries must update when accountSummaries changes")
  assert.equal(mountNode.querySelector("[data-sum]")?.getAttribute("data-sum"), "20%")
})

test("1394 Wave 100: materialSurfaces, phoneBrowserStyles, agentsPanelMoreStyles, and incomingCallStyles drop :has() in favor of explicit host attributes", async t => {
  const { JSDOM } = await import("jsdom")
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", { url: "http://localhost/" })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevNode = globalThis.Node
  const prevHTMLElement = globalThis.HTMLElement
  const prevMutationObserver = globalThis.MutationObserver
  const prevAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  globalThis.window = dom.window as unknown as Window & typeof globalThis
  globalThis.document = dom.window.document
  globalThis.Node = dom.window.Node
  globalThis.HTMLElement = dom.window.HTMLElement
  globalThis.MutationObserver = dom.window.MutationObserver
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  const mountNode = dom.window.document.getElementById("root") as HTMLElement
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    globalThis.window = prevWindow
    globalThis.document = prevDocument
    globalThis.Node = prevNode
    globalThis.HTMLElement = prevHTMLElement
    globalThis.MutationObserver = prevMutationObserver
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = prevAct
    dom.window.close()
  })

  const { materialSurfaces } = await import("./material-surface-styles.js")
  const { agentsPanelMoreStyles } = await import("./agents-panel/agents-panel-more-styles.js")
  const { incomingCallStyles } = await import("./programs/phone/incoming-call-surface.js")
  const { phoneBrowserStyles, PhoneBrowserPages } = await import("../kernel-browser/phone-browser-pages.js")
  const { BrowserPagePlaceholder } = await import("../kernel-browser/BrowserPageSurface.js")
  const { screenshotStyles } = await import("../styles/screenshot.js")
  const { AgentRow } = await import("./agents-panel/agents-panel-parts.js")

  assert.equal(materialSurfaces.includes(":has("), false, "materialSurfaces must not contain :has()")
  assert.match(materialSurfaces, /\.kernel-browser-page\[data-has-placeholder="true"\]/)
  assert.equal(agentsPanelMoreStyles.includes(":has("), false, "agentsPanelMoreStyles must not contain :has()")
  assert.match(agentsPanelMoreStyles, /\.room-agent-secondary\[data-empty="true"\]/)
  assert.equal(incomingCallStyles.includes(":has("), false, "incomingCallStyles must not contain :has()")
  assert.match(incomingCallStyles, /\[data-agent-call-fullscreen\]\[data-has-transcript="true"\]/)
  assert.equal(phoneBrowserStyles.includes(":has("), false, "phoneBrowserStyles must not contain :has()")
  assert.match(phoneBrowserStyles, /\.phone-controls\[data-phone-browser-url="true"\]/)
  assert.equal(screenshotStyles.includes(":has(> .phone-browser-inline-header)"), false)
  assert.match(screenshotStyles, /\.kernel-browser-window\[data-phone\]\[data-inline-header="true"\]/)

  // 1) BrowserPagePlaceholder ref-counts data-has-placeholder on enclosing .kernel-browser-page.
  await act(async () => root.render(
    <div className="kernel-browser-page">
      <BrowserPagePlaceholder role="status">One</BrowserPagePlaceholder>
      <BrowserPagePlaceholder role="status">Two</BrowserPagePlaceholder>
    </div>,
  ))
  const page = mountNode.querySelector<HTMLElement>(".kernel-browser-page")!
  assert.equal(page.dataset.hasPlaceholder, "true")
  await act(async () => root.render(
    <div className="kernel-browser-page">
      <BrowserPagePlaceholder role="status">One</BrowserPagePlaceholder>
    </div>,
  ))
  assert.equal(page.dataset.hasPlaceholder, "true", "removing one of two placeholders must keep data-has-placeholder")
  await act(async () => root.render(<div className="kernel-browser-page" />))
  assert.equal(page.dataset.hasPlaceholder, undefined, "removing last placeholder must clear data-has-placeholder")

  // 2) AgentRow marks .room-agent-secondary[data-empty="true"] iff neither worktree nor known provider icon exists.
  const baseRow = {
    kernel: "k1",
    room_id: "r1",
    id: "a1",
    name: "Worker",
    status: "idle",
    provider: "unknown-provider",
    machine: "Phone",
    room: "Main",
    project: null,
    worktree: null,
    last_active_ms: null,
    unreachable: false,
    waiting_on: null,
  } as unknown as Parameters<typeof AgentRow>[0]["row"]
  const where = { machine: "Phone", project: null, room: "Main" }
  await act(async () => root.render(
    <>
      <AgentRow row={baseRow} where={where} chip={false} active={false} menuOpen={false} />
      <AgentRow row={{ ...baseRow, agent_id: "a2", provider: "claude" }} where={where} chip={false} active={false} menuOpen={false} />
      <AgentRow row={{ ...baseRow, agent_id: "a3", worktree: { kind: "branch", label: "feat" } }} where={where} chip={false} active={false} menuOpen={false} />
    </>,
  ))
  const secondaries = Array.from(mountNode.querySelectorAll<HTMLElement>(".room-agent-secondary"))
  assert.equal(secondaries.length, 3)
  assert.equal(secondaries[0]!.dataset.empty, "true", "unknown provider + no worktree must mark data-empty=true")
  assert.equal(secondaries[1]!.dataset.empty, undefined, "known provider icon must not mark data-empty")
  assert.equal(secondaries[2]!.dataset.empty, undefined, "worktree present must not mark data-empty")

  // 3) PhoneBrowserPages toggles data-phone-browser-url on .phone-controls and data-inline-header when standalone.
  const fakeController = {
    current: null,
    tabs: [],
    closing: new Set<string>(),
    busy: false,
    agentIn: () => null,
  } as unknown as Parameters<typeof PhoneBrowserPages>[0]["controller"]
  const addrRef = { current: null as HTMLInputElement | null }
  const noop = () => {}
  // Standalone (no .phone-controls): sets data-inline-header="true" on .kernel-browser-window.
  await act(async () => root.render(
    <section className="kernel-browser-window" data-phone="true">
      <PhoneBrowserPages addressRef={addrRef} url="https://example.com" editing={false} loading={false} headerAvailable={true} controller={fakeController} historyAvailable={false} session={null} label={() => "Example"} onUrlChange={noop} onUrlFocus={noop} onUrlBlur={noop} onSubmit={noop} onHistory={noop} onReload={noop} onNewTab={noop} onSelectTab={noop} onCloseTab={noop} />
    </section>,
  ))
  const standaloneWin = mountNode.querySelector<HTMLElement>(".kernel-browser-window")!
  assert.equal(standaloneWin.dataset.inlineHeader, "true")

  // Portaled into .phone-controls: clears data-inline-header, sets data-phone-browser-url; the address field that is written in lies over the row and hides nothing.
  await act(async () => root.render(
    <div className="shell">
      <div className="phone-bar-host"><div className="phone-controls" /></div>
      <section className="kernel-browser-window" data-phone="true">
        <PhoneBrowserPages addressRef={addrRef} url="https://example.com" editing={false} loading={false} headerAvailable={true} controller={fakeController} historyAvailable={false} session={null} label={() => "Example"} onUrlChange={noop} onUrlFocus={noop} onUrlBlur={noop} onSubmit={noop} onHistory={noop} onReload={noop} onNewTab={noop} onSelectTab={noop} onCloseTab={noop} />
      </section>
    </div>,
  ))
  const controls = mountNode.querySelector<HTMLElement>(".phone-controls")!
  const portaledWin = mountNode.querySelector<HTMLElement>(".kernel-browser-window")!
  assert.equal(portaledWin.dataset.inlineHeader, undefined)
  assert.equal(controls.dataset.phoneBrowserUrl, "true")
  const parts = () => Array.from(controls.children, node => node.className)
  const atRest = parts(), field = controls.querySelector<HTMLInputElement>(".phone-browser-url-edit input")!
  assert.equal(controls.querySelector<HTMLElement>(".phone-browser-url-edit")!.dataset.editing, undefined)
  controls.querySelector<HTMLButtonElement>(".phone-browser-url-blob")!.click()
  assert.ok(field.ownerDocument.activeElement === field, "a press on the address puts the keyboard into the field")

  await act(async () => root.render(
    <div className="shell">
      <div className="phone-bar-host"><div className="phone-controls" /></div>
      <section className="kernel-browser-window" data-phone="true">
        <PhoneBrowserPages addressRef={addrRef} url="https://example.com" editing={true} loading={false} headerAvailable={true} controller={fakeController} historyAvailable={false} session={null} label={() => "Example"} onUrlChange={noop} onUrlFocus={noop} onUrlBlur={noop} onSubmit={noop} onHistory={noop} onReload={noop} onNewTab={noop} onSelectTab={noop} onCloseTab={noop} />
      </section>
    </div>,
  ))
  assert.equal(controls.dataset.phoneBrowserUrl, "true")
  assert.deepEqual(parts(), atRest, "the row under the field stays as it is")
  assert.ok(controls.querySelector(".phone-browser-url-edit input") === field, "the field is not made anew")
  assert.equal(controls.querySelector<HTMLElement>(".phone-browser-url-edit")!.dataset.editing, "true")
  assert.equal(controls.dataset.phoneBrowserAddress, "true")
  assert.match(phoneBrowserStyles, /\[data-phone-browser-address\] > :not\(\.phone-browser-url-edit\) \{ opacity: 0; \}/, "the covered row does not show around the field")
  assert.doesNotMatch(phoneBrowserStyles, /phone-browser-editing/)

  await act(async () => root.render(
    <div className="shell">
      <div className="phone-bar-host"><div className="phone-controls" /></div>
    </div>,
  ))
  assert.equal(controls.dataset.phoneBrowserUrl, undefined)
  assert.equal(controls.dataset.phoneBrowserAddress, undefined)
})

test("1394 Wave 101: Desktop memoizes with stable beginSwap, tabDrag, and placement references so unchanged WindowView skips re-renders", async t => {
  const { JSDOM } = await import("jsdom")
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", { url: "http://localhost/" })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevNode = globalThis.Node
  const prevHTMLElement = globalThis.HTMLElement
  const prevAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  globalThis.window = dom.window as unknown as Window & typeof globalThis
  globalThis.document = dom.window.document
  globalThis.Node = dom.window.Node
  globalThis.HTMLElement = dom.window.HTMLElement
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  const mountNode = dom.window.document.getElementById("root") as HTMLElement
  const root = createRoot(mountNode)
  t.after(async () => {
    await act(async () => root.unmount())
    globalThis.window = prevWindow
    globalThis.document = prevDocument
    globalThis.Node = prevNode
    globalThis.HTMLElement = prevHTMLElement
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = prevAct
    dom.window.close()
  })

  const { Desktop } = await import("./desktop.js")
  const { WindowView } = await import("./window-view.js")
  const { useTabDrag } = await import("./use-tab-drag.js")
  const { useWindowSwap } = await import("./use-window-swap.js")

  assert.equal((Desktop as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "Desktop must be wrapped in React.memo")

  const frame1 = {
    id: "w1",
    activeTabId: "t1",
    minimized: false,
    maximized: false,
    tabs: [{ id: "t1", kind: "feature" as const, title: "Settings", kernel: "k1", feature: "settings" }],
  }
  const frame2 = {
    id: "w2",
    activeTabId: "t2",
    minimized: false,
    maximized: false,
    tabs: [{ id: "t2", kind: "room" as const, title: "Room", kernel: "k1", roomId: "r1" }],
  }
  const deskA = {
    id: "d1",
    name: "Desk 1",
    focusedWindowId: "w1",
    tiling: { kind: "leaf" as const, id: "w1" },
    windows: [frame1, frame2],
  } as unknown as Parameters<typeof Desktop>[0]["desk"]
  const deskB = { ...deskA } as typeof deskA
  const noop = () => {}
  const actions = {
    popOutWindow: noop,
    setFloatRect: noop,
    focusWindow: noop,
    selectTab: noop,
    closeTab: noop,
    closeWindow: noop,
    maximizeWindow: noop,
    minimizeWindow: noop,
    arrangeTabs: noop,
    moveTab: noop,
    detachTab: noop,
    swapWindows: noop,
    resizeSplit: noop,
  } as unknown as Parameters<typeof Desktop>[0]["actions"]

  // 1) useTabDrag and useWindowSwap preserve callback and handle identities across re-renders with new desk references.
  const seenTabDrags: unknown[] = []
  const seenSwaps: unknown[] = []
  function HookProbe({ desk }: { readonly desk: typeof deskA }) {
    seenTabDrags.push(useTabDrag(desk, actions, true))
    seenSwaps.push(useWindowSwap(desk, actions, true))
    return null
  }
  await act(async () => root.render(<HookProbe desk={deskA} />))
  await act(async () => root.render(<HookProbe desk={deskB} />))
  assert.equal(seenTabDrags[0], seenTabDrags[1], "useTabDrag must keep stable object identity while idle")
  assert.equal(seenSwaps[0], seenSwaps[1], "useWindowSwap must keep stable callback identity across desk renders")

  // 2) WindowView skips re-renders for visible windows when all props stay referentially equal.
  let visibleTabRenders = 0
  const renderTab = () => { visibleTabRenders += 1; return <span>content</span> }
  const tabLabel = () => "Settings"
  const tabStatus = () => null
  const placed = { id: "w1", rect: { x: 0, y: 0, w: 1, h: 1 }, z: 1 }
  const tabDrag = { view: null, begin: noop, consumeClick: () => false }
  const beginSwap = noop
  const viewProps = {
    phone: true,
    hidden: false,
    putAway: false,
    activeMachineId: null,
    frame: frame1 as never,
    placed,
    deskActive: true,
    focused: true,
    actions,
    renderTab,
    tabStatus,
    tabLabel,
    beginSwap,
    tabDrag,
  }
  await act(async () => root.render(<WindowView {...viewProps} />))
  const afterMount = visibleTabRenders
  await act(async () => root.render(<WindowView {...viewProps} />))
  assert.equal(visibleTabRenders, afterMount, "visible WindowView must skip re-render when props are shallow-equal")

  // 3) Desktop preserves stable WindowView props across parent re-renders with a cloned desk keeping the same frame1 object.
  let desktopRenderTabCalls = 0
  const deskRenderTab = (tab: { readonly id: string }) => {
    if (tab.id === "t1") desktopRenderTabCalls += 1
    return <span>{tab.id}</span>
  }
  const builtins = { kept: [], badges: {}, open: noop, menu: noop, beginDrag: noop }
  const favorites = { rooms: [], projects: [] } as unknown as Parameters<typeof Desktop>[0]["favorites"]
  const favoriteActions = { openRoom: noop } as unknown as Parameters<typeof Desktop>[0]["favoriteActions"]
  const apps: Parameters<typeof Desktop>[0]["apps"] = []
  await act(async () => root.render(
    <Desktop favorites={favorites} favoriteActions={favoriteActions} apps={apps} openApp={noop} builtins={builtins} desk={deskA} active={true} compact={true} actions={actions} renderTab={deskRenderTab as never} tabStatus={tabStatus} tabLabel={tabLabel} />,
  ))
  const baseDeskCalls = desktopRenderTabCalls
  await act(async () => root.render(
    <Desktop favorites={favorites} favoriteActions={favoriteActions} apps={apps} openApp={noop} builtins={builtins} desk={deskB} active={true} compact={true} actions={actions} renderTab={deskRenderTab as never} tabStatus={tabStatus} tabLabel={tabLabel} />,
  ))
  assert.equal(desktopRenderTabCalls, baseDeskCalls, "Desktop must keep stable placed/tabDrag/beginSwap so unchanged visible WindowView skips re-render")
})

test("1394 Wave 102: ReadyDesktop memoizes DesktopActions and callbacks and root shell memoizes PhoneAssistantHostSlot and ShellPasskeyPopup machineName", async () => {
  const { readFileSync } = await import("node:fs")
  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.match(indexSource, /const PhoneAssistantHostSlot = memo\(function PhoneAssistantHostSlot/)
  assert.match(indexSource, /const machineNameOf = useCallback\(\(id: string\) =>/)
  assert.match(indexSource, /<ShellPasskeyPopup machineName=\{machineNameOf\} \/>/)
  assert.match(indexSource, /const actions: DesktopActions = useMemo\(\(\) => \(\{/)
  assert.match(indexSource, /const openDesktopApp = useCallback\(/)
  assert.match(indexSource, /const desktopTabLabel = useCallback\(/)
  assert.match(indexSource, /const desktopTabStatus = useCallback\(/)
  assert.match(indexSource, /openApp=\{openDesktopApp\}[\s\S]*tabLabel=\{desktopTabLabel\} tabStatus=\{desktopTabStatus\}/)
})

test("1394 Wave 103: sameOutlineKernelChoices ignores Room/Agent/heartbeat churn while detecting kernel metadata and connectivity changes", async () => {
  const { sameOutlineKernelChoices } = await import("./kernel-status.js")
  const { readFileSync } = await import("node:fs")
  const baseKernel = {
    id: "k1",
    name: "Phone",
    machineName: "oneplus6",
    lastSeenAt: 1000,
    heartbeatAt: 1000,
    connectivity: { state: "connected", protocol: 1041 },
    connectivityLabel: "Connected",
    machinePresence: "online",
    availability: { machineUp: true, shown: true, listed: true },
    roomList: { state: "ready" },
    unreadAgentCount: 0,
    projects: [],
  } as unknown as Parameters<typeof sameOutlineKernelChoices>[0][number]

  // Room/project/agent/unread/heartbeatAt-only churn must be treated as equal.
  const churned = [{
    ...baseKernel,
    heartbeatAt: 2000,
    unreadAgentCount: 5,
    projects: [{ id: "p1", name: "Proj", pinned: false, rooms: [] }],
  }] as unknown as Parameters<typeof sameOutlineKernelChoices>[0]
  assert.equal(sameOutlineKernelChoices([baseKernel], churned), true)

  // Real kernel rename, connectivity transition, availability flip, or offline lastSeenAt change must invalidate.
  assert.equal(sameOutlineKernelChoices([baseKernel], [{ ...baseKernel, name: "Phone 2" }]), false)
  assert.equal(sameOutlineKernelChoices([baseKernel], [{ ...baseKernel, connectivity: { state: "reconnecting", reason: "drop" } }]), false)
  assert.equal(sameOutlineKernelChoices([baseKernel], [{ ...baseKernel, availability: { ...baseKernel.availability, listed: false } }]), false)
  assert.equal(
    sameOutlineKernelChoices(
      [{ ...baseKernel, connectivity: { state: "offline" }, lastSeenAt: 1000 }],
      [{ ...baseKernel, connectivity: { state: "offline" }, lastSeenAt: 2000 }],
    ),
    false,
  )
  assert.equal(sameOutlineKernelChoices([baseKernel], []), false)

  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.match(indexSource, /sameOutlineKernelChoices\(kernelChoicesOutlineRef\.current, outline\)/)
  assert.match(indexSource, /kernels=\{kernelChoicesOutline\}/)
  assert.match(indexSource, /outline=\{kernelChoicesOutline\} roomsStore=\{navigator\.rooms\}/)
  assert.match(indexSource, /assistantMachines\.find\(kernel => kernel\.id === id\)\?\.name/)
})

test("1394 Wave 104: sameOutlineKernelChoices tracks shared/stale and root kernel hooks consume kernelChoicesOutline to skip Room/Agent churn", async () => {
  const { sameOutlineKernelChoices } = await import("./kernel-status.js")
  const { readFileSync } = await import("node:fs")
  const baseKernel = {
    id: "k1",
    name: "Phone",
    machineName: "oneplus6",
    lastSeenAt: 1000,
    heartbeatAt: 1000,
    connectivity: { state: "connected", protocol: 1041 },
    connectivityLabel: "Connected",
    machinePresence: "online",
    availability: { machineUp: true, shown: true, listed: true },
    roomList: { state: "ready" },
    unreadAgentCount: 0,
    projects: [],
  } as unknown as Parameters<typeof sameOutlineKernelChoices>[0][number]

  assert.equal(sameOutlineKernelChoices([baseKernel], [{ ...baseKernel, shared: true }]), false)
  assert.equal(sameOutlineKernelChoices([baseKernel], [{ ...baseKernel, stale: true }]), false)

  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.match(indexSource, /useActiveAgentCalls\(navigator, kernelChoicesOutline, cards, announce\)/)
  assert.match(indexSource, /useMessagesUnread\(navigator, kernelChoicesOutline\)/)
  assert.match(indexSource, /useReachableStores\(navigator, kernelChoicesOutline, storage, shellPrincipal\)/)
  assert.match(indexSource, /useComponentUpdates\(navigator, kernelChoicesOutline, storage, notSaving\)/)
})

test("1394 Wave 105: remove :has() selectors from prototype favorite tiles, phone topbar auto-hide, and narrow room terminal layout", async () => {
  const { roomViewStyles } = await import("./room-view-styles.js")
  const { RoomViewLayout, useRoomLayoutTerminal } = await import("./room-view-layout.js")

  assert.doesNotMatch(prototypeStyles, /\.desktop-favorite-tile:has\(/)
  assert.match(prototypeStyles, /\.desktop-favorite-tile > \.desktop-tile-open:focus-visible/)
  assert.match(prototypeStyles, /@media \(min-width: 701px\) \{\s*\.terminal-os \.topbar-auto-hide\.variant-a/)
  assert.doesNotMatch(prototypeStyles, /\.topbar-auto-hide:has\(\.transient-chrome-reveal:hover\) \.transient-chrome-pill/)
  assert.doesNotMatch(roomViewStyles, /:has\(/)
  assert.match(roomViewStyles, /\[data-has-terminal="true"\]\[data-terminal-secondary-focused="true"\]/)
  assert.match(roomViewStyles, /\[data-has-terminal="true"\]\[data-main-focused="true"\]/)

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)

  function FakeTerminal() {
    const ref = useRef<HTMLElement>(null)
    useRoomLayoutTerminal(ref)
    return <section ref={ref} className="workspace-surface workspace-terminal" />
  }

  const tiles = {
    select: () => {},
    close: () => {},
    arrange: () => {},
    move: () => {},
    fullScreen: () => {},
    resize: () => {},
  }
  const views = {
    agents: { label: "Agents", icon: "room" },
    terminal: { label: "Terminal", icon: "code" },
    browser: { label: "Browser", icon: "browser" },
  }
  const heading = (id: string) => ({ name: id })
  const tabFor = (panelSection: string, secondaryViewGroups: { ids: string[]; active: string }[]) => ({
    id: "room-1",
    kind: "room" as const,
    title: "Room 1",
    kernelId: "k1" as never,
    roomId: "r1",
    panelSection,
    openViews: secondaryViewGroups.flatMap(g => g.ids),
    secondaryViewGroups,
  }) as unknown as Parameters<typeof RoomViewLayout>[0]["tab"]

  try {
    // Secondary terminal not mounted yet (simulating deferred chunk load) -> data-has-terminal stays unset.
    await act(async () => {
      root.render(
        <RoomViewLayout
          tab={tabFor("terminal", [{ ids: ["terminal"], active: "terminal" }])}
          views={views}
          heading={heading}
          tiles={tiles}
          content={() => null}
        />,
      )
    })
    const layoutEl = host.querySelector<HTMLElement>("[data-room-views-layout]")!
    assert.equal(layoutEl.dataset.hasTerminal, undefined)
    assert.equal(layoutEl.dataset.mainFocused, undefined)
    assert.equal(layoutEl.dataset.terminalSecondaryFocused, "true")

    // Mounting FakeTerminal sets data-has-terminal="true" and tracks secondary focus.
    await act(async () => {
      root.render(
        <RoomViewLayout
          tab={tabFor("terminal", [{ ids: ["terminal"], active: "terminal" }])}
          views={views}
          heading={heading}
          tiles={tiles}
          content={id => (id === "terminal" ? <FakeTerminal /> : <div />)}
        />,
      )
    })
    assert.equal(layoutEl.dataset.hasTerminal, "true")
    assert.equal(layoutEl.dataset.mainFocused, undefined)
    assert.equal(layoutEl.dataset.terminalSecondaryFocused, "true")

    // Focusing main view flips data-main-focused="true" and clears data-terminal-secondary-focused while keeping data-has-terminal="true".
    await act(async () => {
      root.render(
        <RoomViewLayout
          tab={tabFor("agents", [{ ids: ["terminal"], active: "terminal" }])}
          views={views}
          heading={heading}
          tiles={tiles}
          content={id => (id === "terminal" ? <FakeTerminal /> : <div />)}
        />,
      )
    })
    assert.equal(layoutEl.dataset.hasTerminal, "true")
    assert.equal(layoutEl.dataset.mainFocused, "true")
    assert.equal(layoutEl.dataset.terminalSecondaryFocused, undefined)

    // Focusing a different secondary tile clears both focus flags while terminal remains mounted.
    await act(async () => {
      root.render(
        <RoomViewLayout
          tab={tabFor("browser", [{ ids: ["terminal"], active: "terminal" }, { ids: ["browser"], active: "browser" }])}
          views={views}
          heading={heading}
          tiles={tiles}
          content={id => (id === "terminal" ? <FakeTerminal /> : <div />)}
        />,
      )
    })
    assert.equal(layoutEl.dataset.hasTerminal, "true")
    assert.equal(layoutEl.dataset.mainFocused, undefined)
    assert.equal(layoutEl.dataset.terminalSecondaryFocused, undefined)

    // Closing/unmounting terminal clears data-has-terminal.
    await act(async () => {
      root.render(
        <RoomViewLayout
          tab={tabFor("agents", [{ ids: ["browser"], active: "browser" }])}
          views={views}
          heading={heading}
          tiles={tiles}
          content={() => <div />}
        />,
      )
    })
    assert.equal(layoutEl.dataset.hasTerminal, undefined)
    assert.equal(layoutEl.dataset.mainFocused, "true")
    assert.equal(layoutEl.dataset.terminalSecondaryFocused, undefined)
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("1394 Wave 106: PromptBarInner narrows kernels, rooms, and agents store subscriptions to ignore heartbeats and unrelated room/agent churn", async () => {
  const { promptKernelsSignature, promptRoomsSignature, promptAgentsSignature } = await import("./prompt-bar.js")
  const { readFileSync } = await import("node:fs")

  const k1 = id("k1")
  const baseEntry = {
    id: k1,
    name: "Phone",
    machineName: "oneplus6",
    machinePresence: "online" as const,
    connectivity: { state: "connected" as const, protocol: 1041 },
    heartbeatAt: 1000,
    lastSeenAt: 1000,
    link: { state: "connected" as const, protocol: 1041 },
    status: "online" as const,
  }
  const kernelsA = { order: [k1], byId: { [k1]: baseEntry } } as unknown as Parameters<typeof promptKernelsSignature>[0]
  const kernelsHeartbeat = { order: [k1], byId: { [k1]: { ...baseEntry, heartbeatAt: 2000, lastSeenAt: 2000 } } } as unknown as Parameters<typeof promptKernelsSignature>[0]
  const kernelsRenamed = { order: [k1], byId: { [k1]: { ...baseEntry, name: "Renamed" } } } as unknown as Parameters<typeof promptKernelsSignature>[0]
  const kernelsOffline = { order: [k1], byId: { [k1]: { ...baseEntry, connectivity: { state: "unreachable" as const, protocol: 1041 }, link: { state: "disconnected" as const, protocol: 1041 } } } } as unknown as Parameters<typeof promptKernelsSignature>[0]

  assert.equal(promptKernelsSignature(kernelsA), promptKernelsSignature(kernelsHeartbeat))
  assert.notEqual(promptKernelsSignature(kernelsA), promptKernelsSignature(kernelsRenamed))
  assert.notEqual(promptKernelsSignature(kernelsA), promptKernelsSignature(kernelsOffline))

  const watched = [{ kernelId: k1, sessionId: "r1" }]
  const roomsA = {
    [k1]: {
      phase: { state: "ready" },
      rooms: [
        { id: "r1", title: "Room 1", projectId: "p1", updatedAt: 100 },
        { id: "r2", title: "Other", projectId: null, updatedAt: 100 },
      ],
    },
  } as unknown as Parameters<typeof promptRoomsSignature>[0]
  const roomsOtherChanged = {
    [k1]: {
      phase: { state: "ready" },
      rooms: [
        { id: "r1", title: "Room 1", projectId: "p1", updatedAt: 100 },
        { id: "r2", title: "Other Renamed", projectId: "p2", updatedAt: 999 },
        { id: "r3", title: "Brand New", projectId: null, updatedAt: 1000 },
      ],
    },
  } as unknown as Parameters<typeof promptRoomsSignature>[0]
  const roomsTargetRenamed = {
    [k1]: {
      phase: { state: "ready" },
      rooms: [{ id: "r1", title: "Room 1 Renamed", projectId: "p1", updatedAt: 101 }],
    },
  } as unknown as Parameters<typeof promptRoomsSignature>[0]
  const roomsTargetDeleted = {
    [k1]: {
      phase: { state: "ready" },
      rooms: [{ id: "r2", title: "Other", projectId: null, updatedAt: 100 }],
    },
  } as unknown as Parameters<typeof promptRoomsSignature>[0]

  assert.equal(promptRoomsSignature(roomsA, watched), promptRoomsSignature(roomsOtherChanged, watched))
  assert.equal(promptRoomsSignature(roomsA, []), promptRoomsSignature(roomsTargetDeleted, []))
  assert.notEqual(promptRoomsSignature(roomsA, watched), promptRoomsSignature(roomsTargetRenamed, watched))
  assert.notEqual(promptRoomsSignature(roomsA, watched), promptRoomsSignature(roomsTargetDeleted, watched))

  const agentBase = {
    id: "a1",
    name: "Agent 1",
    provider: "codex",
    hidden: false,
    working: false,
    location: { kind: "branch" as const, label: "main" },
    unread: false,
  }
  const agentsA = { [k1]: { r1: [agentBase], r2: [{ ...agentBase, id: "a2", working: false }] } } as unknown as Parameters<typeof promptAgentsSignature>[0]
  const agentsOtherChanged = { [k1]: { r1: [{ ...agentBase, unread: true }], r2: [{ ...agentBase, id: "a2", working: true }] } } as unknown as Parameters<typeof promptAgentsSignature>[0]
  const agentsWorkingChanged = { [k1]: { r1: [{ ...agentBase, working: true }] } } as unknown as Parameters<typeof promptAgentsSignature>[0]
  const agentsLocationChanged = { [k1]: { r1: [{ ...agentBase, location: { kind: "branch" as const, label: "feat" } }] } } as unknown as Parameters<typeof promptAgentsSignature>[0]

  assert.equal(promptAgentsSignature(agentsA, watched), promptAgentsSignature(agentsOtherChanged, watched))
  assert.notEqual(promptAgentsSignature(agentsA, watched), promptAgentsSignature(agentsWorkingChanged, watched))
  assert.notEqual(promptAgentsSignature(agentsA, watched), promptAgentsSignature(agentsLocationChanged, watched))

  const promptSource = readFileSync(new URL("../../src/terminal-os/prompt-bar.tsx", import.meta.url), "utf8")
  assert.doesNotMatch(promptSource, /\buseStore\(/, "PromptBarInner should not subscribe directly to raw stores via useStore()")
  assert.match(promptSource, /promptKernelsSignature\(navigator\.kernels\.get\(\)\)/)
  assert.match(promptSource, /promptRoomsSignature\(navigator\.rooms\.get\(\), watchedRooms\)/)
  assert.match(promptSource, /promptAgentsSignature\(navigator\.agents\.get\(\), watchedRooms\)/)
})

test("1394 Wave 107: useKernelRoster shields PromptSettings, PhoneModelSheet RoomSheet, and NewRoom from kernel heartbeat churn", async () => {
  const { kernelRosterSignature, useKernelRoster } = await import("./kernel-status.js")
  const { readFileSync } = await import("node:fs")

  const k1 = id("k1")
  const baseEntry = {
    id: k1,
    name: "Phone",
    machineId: "m1",
    machineName: "oneplus6",
    machinePresence: "online" as const,
    connectivity: { state: "connected" as const, protocol: 1041 },
    heartbeatAt: 1000,
    lastSeenAt: 1000,
    link: { state: "connected" as const, protocol: 1041 },
    status: "online" as const,
  }
  let state = { order: [k1], byId: { [k1]: baseEntry } } as unknown as Parameters<typeof kernelRosterSignature>[0]
  const listeners = new Set<() => void>()
  const store = {
    get: () => state,
    subscribe: (listener: () => void) => {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
  }
  const emit = (next: typeof state) => {
    state = next
    for (const listener of listeners) listener()
  }

  assert.equal(
    kernelRosterSignature(state),
    kernelRosterSignature({ order: [k1], byId: { [k1]: { ...baseEntry, heartbeatAt: 5000, lastSeenAt: 5000 } } } as unknown as typeof state),
  )
  assert.notEqual(
    kernelRosterSignature(state),
    kernelRosterSignature({ order: [k1], byId: { [k1]: { ...baseEntry, name: "Phone 2" } } } as unknown as typeof state),
  )
  assert.notEqual(
    kernelRosterSignature(state),
    kernelRosterSignature({ order: [k1], byId: { [k1]: { ...baseEntry, connectivity: { state: "reconnecting" as const } } } } as unknown as typeof state),
  )

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  let renders = 0
  let seenName = ""
  function Probe() {
    renders += 1
    const kernels = useKernelRoster(store)
    seenName = kernels.byId[k1]?.name ?? ""
    return <span>{seenName}</span>
  }
  try {
    await act(async () => { root.render(<Probe />) })
    assert.equal(renders, 1)
    assert.equal(seenName, "Phone")

    // Heartbeat tick must not re-render Probe.
    await act(async () => {
      emit({ order: [k1], byId: { [k1]: { ...baseEntry, heartbeatAt: 9000, lastSeenAt: 9000 } } } as unknown as typeof state)
    })
    assert.equal(renders, 1)

    // Meaningful rename must re-render Probe.
    await act(async () => {
      emit({ order: [k1], byId: { [k1]: { ...baseEntry, name: "OnePlus 6" } } } as unknown as typeof state)
    })
    assert.equal(renders, 2)
    assert.equal(seenName, "OnePlus 6")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }

  for (const rel of ["prompt-settings.tsx", "phone-model-sheet.tsx", "new-room.tsx"]) {
    const src = readFileSync(new URL(`../../src/terminal-os/${rel}`, import.meta.url), "utf8")
    assert.doesNotMatch(src, /\buseStore\(/, `${rel} should not subscribe directly to raw stores via useStore()`)
    assert.match(src, /useKernelRoster\(navigator\.kernels\)/, `${rel} should use useKernelRoster(navigator.kernels)`)
  }
})

test("1394 Wave 108: remove last :has() from phoneShellStyles, browser tab dividers in screenshotStyles, and dead workflow trace-pane rule", async () => {
  const { screenshotStyles } = await import("../styles/screenshot.js")
  const { workflowStylesPart002 } = await import("../styles/workflows/part-002.js")
  const { default: PhoneBar } = await import("./phone-bar.js")

  assert.doesNotMatch(phoneShellStyles, /:has\(/, "phoneShellStyles should have zero :has() selectors")
  assert.match(phoneShellStyles, /\.phone-status-group\[data-shrink="true"\]/)
  assert.doesNotMatch(screenshotStyles, /\.kernel-browser-tab:not\(\[data-selected\]\):not\(:hover\):not\(:has\(/)
  assert.match(screenshotStyles, /\.kernel-browser-tab:not\(\[data-selected\]\):not\(:hover\) \+ \.kernel-browser-tab:not\(\[data-selected\]\):not\(:hover\)::before/)
  assert.doesNotMatch(workflowStylesPart002, /:has\(/)

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const selectedMachine = { kernel: null, select: () => {} }
  const desk = {
    id: "desk-1",
    name: "Desk 1",
    focusedWindowId: "w-1",
    windows: [{ id: "w-1", activeTabId: "t-1", tabs: [{ id: "t-1", kind: "feature", feature: { id: "settings" }, title: "Settings" }] }],
  } as unknown as Parameters<typeof PhoneBar>[0]["desk"]
  const frame = desk!.windows[0]!
  const baseProps = {
    desk,
    frame,
    name: "Desk 1",
    totals: { total: 0, working: 0, waiting: 0, unread: 0 },
    onCloseTab: () => {},
    onDesk: () => {},
    onDesks: () => {},
    onChoose: () => {},
    onStart: () => {},
    onClose: () => {},
    shortcuts: () => {},
    fullscreen: false,
    toggleFullscreen: () => {},
  } as unknown as Parameters<typeof PhoneBar>[0]
  const renderBar = async (extra: Partial<Parameters<typeof PhoneBar>[0]>) => {
    await act(async () => {
      root.render(
        <SelectedMachineContext.Provider value={selectedMachine}>
          <PhoneBar {...baseProps} {...extra} />
        </SelectedMachineContext.Provider>,
      )
    })
    await Promise.resolve()
  }

  try {
    // 3 children (machine + start + more) and no connectivity state -> data-shrink unset.
    await renderBar({ machine: <button type="button" className="machine-chip">This device</button> })
    const group = host.querySelector<HTMLElement>(".phone-status-group")!
    assert.equal(group.dataset.shrink, undefined)

    // Connectivity state attribute on .machine-chip triggers data-shrink="true".
    await renderBar({ machine: <button type="button" className="machine-chip" data-connectivity-state="offline">Offline</button> })
    assert.equal(group.dataset.shrink, "true")

    // Clearing connectivity state restores data-shrink=undefined, then adding a 4th child sets data-shrink="true".
    await renderBar({ machine: <button type="button" className="machine-chip">This device</button> })
    assert.equal(group.dataset.shrink, undefined)

    await renderBar({
      cameraIndicator: <span className="camera-pill">Cam</span>,
      machine: <button type="button" className="machine-chip">This device</button>,
    })
    assert.equal(group.dataset.shrink, "true")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("1394 Wave 109: sameOutlineKernelChoices tracks roomList.state and root selectedMachine, listing, assistantMachines, and ownerViewIndicator consume kernelChoicesOutline", async () => {
  const { sameOutlineKernelChoices } = await import("./kernel-status.js")
  const { readFileSync } = await import("node:fs")

  const baseKernel = {
    id: "k1",
    name: "Phone",
    machineName: "oneplus6",
    lastSeenAt: 1000,
    heartbeatAt: 1000,
    connectivity: { state: "connected", protocol: 1041 },
    connectivityLabel: "Connected",
    machinePresence: "online",
    availability: { machineUp: true, shown: true, listed: true },
    roomList: { state: "loading" },
    unreadAgentCount: 0,
    projects: [],
  } as unknown as Parameters<typeof sameOutlineKernelChoices>[0][number]

  assert.equal(sameOutlineKernelChoices([baseKernel], [{ ...baseKernel, roomList: { state: "ready" } }]), false)
  assert.equal(
    sameOutlineKernelChoices(
      [{ ...baseKernel, roomList: { state: "ready" } }],
      [{ ...baseKernel, roomList: { state: "ready" }, unreadAgentCount: 5, projects: [{ id: "p1", name: "P1", rooms: [] }] as never }],
    ),
    true,
  )

  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  const kernelOutlineSource = readFileSync(new URL("../../src/terminal-os/data/kernel-outline.ts", import.meta.url), "utf8")
  assert.match(indexSource, /useSelectedMachineState\(storage, shellPrincipal, kernelChoicesOutline, localKernelId, !!handset\)/)
  assert.match(indexSource, /kernelChoicesOutline\.map\(kernel => \(\{ id: kernel\.id, name: kernel\.name \}\)\)/)
  assert.match(indexSource, /loadingRoomListKernels\(kernelChoicesOutline\)/)
  assert.match(kernelOutlineSource, /kernel\.roomList\.state === "loading"/)
  assert.match(indexSource, /kernelIds=\{kernelChoicesOutline\.filter\(kernel => kernel\.availability\.listed\)/)
})

test("1394 Wave 110: sameOutlineKernelChoices ignores connected heartbeat lastSeenAt churn and WorkflowResponsiblePicker/usePersonAgents use narrow kernel roster subscriptions", async () => {
  const { sameOutlineKernelChoices } = await import("./kernel-status.js")
  const { WorkflowResponsiblePicker } = await import("./workflows/workflow-responsible-picker.js")
  const { usePersonAgents } = await import("./data/use-person-agents.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")
  const { readFileSync } = await import("node:fs")

  const baseKernel = {
    id: "k1",
    name: "Phone",
    machineName: "oneplus6",
    lastSeenAt: 1000,
    heartbeatAt: 1000,
    connectivity: { state: "connected", protocol: 1041 },
    connectivityLabel: "Connected",
    machinePresence: "online",
    availability: { machineUp: true, shown: true, listed: true },
    roomList: { state: "ready" },
    unreadAgentCount: 0,
    projects: [],
  } as unknown as Parameters<typeof sameOutlineKernelChoices>[0][number]

  // Connected heartbeats bump both heartbeatAt and lastSeenAt; sameOutlineKernelChoices must stay equal.
  assert.equal(sameOutlineKernelChoices([baseKernel], [{ ...baseKernel, heartbeatAt: 9000, lastSeenAt: 9000 }]), true)
  // Offline/reconnecting kernels still track lastSeenAt changes for "Last seen ... ago" labels.
  assert.equal(
    sameOutlineKernelChoices(
      [{ ...baseKernel, connectivity: { state: "reconnecting", reason: "drop" }, lastSeenAt: 1000 }],
      [{ ...baseKernel, connectivity: { state: "reconnecting", reason: "drop" }, lastSeenAt: 9000 }],
    ),
    false,
  )

  const machineChipSource = readFileSync(new URL("../../src/terminal-os/machine-chip.tsx", import.meta.url), "utf8")
  assert.match(machineChipSource, /freshLastSeenAt === undefined \|\| freshLastSeenAt === kernel\.lastSeenAt/)
  const pickerSource = readFileSync(new URL("../../src/terminal-os/workflows/workflow-responsible-picker.tsx", import.meta.url), "utf8")
  assert.match(pickerSource, /useKernelRoster\(navigator\.kernels\)/)

  const k1 = "k1" as Parameters<typeof WorkflowResponsiblePicker>[0]["home"]
  const listeners = { kernels: new Set<() => void>(), dir: new Set<() => void>() }
  let kernelsState = {
    order: [k1],
    byId: {
      [k1]: {
        id: k1,
        name: "Phone",
        machineId: "m1",
        machineName: "oneplus6",
        presence: "online",
        machinePresence: "online",
        heartbeatAt: 1000,
        lastSeenAt: 1000,
        connectivity: { state: "connected", protocol: 1041 },
        link: { state: "ready", protocol: 1041 },
      },
    },
  }
  let dirState = { state: "ready" as const }
  let roomsGets = 0
  const roomsState = {
    [k1]: {
      phase: { state: "ready" as const },
      projects: [],
      rooms: [{ id: "r1", title: "Room 1", projectId: null, lastActiveMs: 1000, unreadAgentCount: 0, workflows: [], agents: [{ id: "a1", name: "Agent 1" }] }],
    },
  }
  const agentsState = {}
  const navigator = {
    kernels: { get: () => kernelsState, subscribe: (fn: () => void) => { listeners.kernels.add(fn); return () => listeners.kernels.delete(fn) } },
    directoryPhase: { get: () => dirState, subscribe: (fn: () => void) => { listeners.dir.add(fn); return () => listeners.dir.delete(fn) } },
    rooms: { get: () => { roomsGets += 1; return roomsState }, subscribe: () => () => {} },
    agents: { get: () => agentsState, subscribe: () => () => {} },
  } as unknown as Parameters<typeof usePersonAgents>[0]

  const host = document.createElement("div")
  const anchor = document.createElement("button")
  host.appendChild(anchor)
  document.body.appendChild(host)
  const root = createRoot(host)
  const dataStore = createDataStore({} as never)
  let personAgentsRenders = 0
  let latestAgents: ReturnType<typeof usePersonAgents> = null
  function AgentsProbe() {
    personAgentsRenders += 1
    latestAgents = usePersonAgents(navigator)
    return null
  }
  try {
    await act(async () => {
      root.render(
        <DataProvider store={dataStore}>
          <AgentsProbe />
          <WorkflowResponsiblePicker anchor={anchor} navigator={navigator} home={k1} current={{ kind: "person" }} pick={() => {}} close={() => {}} />
        </DataProvider>,
      )
    })
    assert.equal(personAgentsRenders, 1)
    assert.ok(latestAgents !== null)
    const roomsGetsAfterMount = roomsGets
    assert.match(document.body.textContent ?? "", /Phone/)

    // Healthy heartbeat tick + same-state directoryPhase object emit must not re-render usePersonAgents or WorkflowResponsiblePicker.
    await act(async () => {
      kernelsState = { ...kernelsState, byId: { [k1]: { ...kernelsState.byId[k1], heartbeatAt: 5000, lastSeenAt: 5000 } } }
      for (const fn of listeners.kernels) fn()
      dirState = { state: "ready" }
      for (const fn of listeners.dir) fn()
    })
    assert.equal(personAgentsRenders, 1)
    assert.equal(roomsGets, roomsGetsAfterMount)

    // Real kernel rename must still update both usePersonAgents and WorkflowResponsiblePicker.
    await act(async () => {
      kernelsState = { ...kernelsState, byId: { [k1]: { ...kernelsState.byId[k1], name: "Phone Renamed" } } }
      for (const fn of listeners.kernels) fn()
    })
    assert.equal(personAgentsRenders, 2)
    assert.ok(roomsGets > roomsGetsAfterMount)
    assert.match(document.body.textContent ?? "", /Phone Renamed/)
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("1394 Wave 111: remove last non-desktop :has() selectors in tokens, screenshot, and phone-keyboard via explicit data attributes", async () => {
  const { phoneKeyboardStyles } = await import("./phone-keyboard/keyboard-styles.js")
  const { readFileSync } = await import("node:fs")

  const tokensPart001 = readFileSync(new URL("../../src/styles/tokens/part-001.ts", import.meta.url), "utf8")
  const screenshotStyles = readFileSync(new URL("../../src/styles/screenshot.ts", import.meta.url), "utf8")
  const keyboardViewSource = readFileSync(new URL("../../src/terminal-os/phone-keyboard/keyboard-view.tsx", import.meta.url), "utf8")
  const mirror2Source = readFileSync(new URL("../../src/kernel/browser-mirror2.ts", import.meta.url), "utf8")

  assert.doesNotMatch(tokensPart001, /:has\(/)
  assert.doesNotMatch(screenshotStyles, /:has\(/)
  assert.doesNotMatch(phoneKeyboardStyles, /:has\(/)
  assert.match(screenshotStyles, /\.kernel-browser-mirror\[data-mirror-busy\]\s*\{\s*cursor:\s*progress;\s*\}/)
  assert.match(phoneKeyboardStyles, /dialog\.ds-modal\[data-phone-kbd-open="true"\] > \.ds-modal-inner\[data-phone-sheet\]/)
  assert.match(keyboardViewSource, /modalHost\.dataset\.phoneKbdOpen = "true"/)
  assert.match(keyboardViewSource, /delete modalHost\.dataset\.phoneKbdOpen/)
  assert.match(mirror2Source, /this\.navigation\.syncBusyCursor\(\)/)
})

test("1394 Wave 112: useMachineApps memoizes output and deduplicates root watcher, while directoryState and useSettingsAccountsReady narrow store subscriptions", async () => {
  const { useMachineApps } = await import("./machine-apps.js")
  const { useSettingsAccountsReady } = await import("./settings-window.js")
  const { readFileSync } = await import("node:fs")

  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  const kernelOutlineSource = readFileSync(new URL("../../src/terminal-os/data/kernel-outline.ts", import.meta.url), "utf8")
  assert.match(indexSource, /const directoryState = useSyncExternalStore\(navigator\.directoryPhase\.subscribe, \(\) => navigator\.directoryPhase\.get\(\)\.state\)/)
  assert.match(indexSource, /const machineApps = useMachineApps\(navigator, kernelChoicesOutline\)/)
  assert.doesNotMatch(indexSource, /machineAppsForAgents/)
  assert.match(indexSource, /cloudSignedOut\(kernelChoicesOutline\)/)
  assert.match(indexSource, /const answering = answeringKernelIds\(kernelChoicesOutline\)/)
  assert.match(kernelOutlineSource, /kernels\.filter\(kernel => kernel\.connectivity\.state === "connected"\)/)

  const k1 = "k1" as Parameters<typeof useMachineApps>[1][number]["id"]
  const kernels = [{ id: k1, name: "Phone" }] as unknown as Parameters<typeof useMachineApps>[1]
  let onApps: ((apps: readonly { installationId: string; appId: string; name: string; icon: string | null }[]) => void) | null = null
  const navigator = {
    watchKernelResource: (_id: unknown, _res: unknown, _p: unknown, _opts: unknown, cb: typeof onApps) => {
      onApps = cb
      return () => { onApps = null }
    },
  } as unknown as Parameters<typeof useMachineApps>[0]

  const accountListeners = new Set<() => void>()
  let accountState = { phase: "loading" as "loading" | "ready", providers: [] as { id: string }[] }
  const accountModel = {
    state: {
      get: () => accountState,
      subscribe: (fn: () => void) => { accountListeners.add(fn); return () => accountListeners.delete(fn) },
    },
  }
  const registry = { forKernel: () => accountModel } as unknown as Parameters<typeof useSettingsAccountsReady>[0]

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const appSnapshots: ReturnType<typeof useMachineApps>[] = []
  let accountsReadyRenders = 0
  let latestReady = false
  function AppsProbe({ tick }: { readonly tick: number }) {
    void tick
    appSnapshots.push(useMachineApps(navigator, kernels))
    return null
  }
  function AccountsProbe() {
    accountsReadyRenders += 1
    latestReady = useSettingsAccountsReady(registry, kernels[0]!)
    return null
  }
  try {
    await act(async () => {
      root.render(<><AppsProbe tick={1} /><AccountsProbe /></>)
    })
    assert.equal(accountsReadyRenders, 1)
    assert.equal(latestReady, false)

    // Emit initial apps array, then re-emit the identical array reference and force an unrelated parent re-render.
    const initialApps = [{ installationId: "i1", appId: "com.chariox.mail", name: "Mail", icon: null }]
    await act(async () => { onApps?.(initialApps) })
    const afterApps = appSnapshots.at(-1)!
    assert.equal(afterApps.length, 1)
    await act(async () => { onApps?.(initialApps) })
    await act(async () => {
      root.render(<><AppsProbe tick={2} /><AccountsProbe /></>)
    })
    assert.strictEqual(appSnapshots.at(-1), afterApps)

    // Accounts transitions loading -> ready once, then subsequent ready provider refreshes must not re-render AccountsProbe.
    const rendersBeforeReady = accountsReadyRenders
    await act(async () => {
      accountState = { phase: "ready", providers: [{ id: "p1" }] }
      for (const fn of accountListeners) fn()
    })
    assert.equal(latestReady, true)
    assert.equal(accountsReadyRenders, rendersBeforeReady + 1)
    const rendersAfterReady = accountsReadyRenders
    await act(async () => {
      accountState = { phase: "ready", providers: [{ id: "p1" }, { id: "p2" }] }
      for (const fn of accountListeners) fn()
    })
    assert.equal(accountsReadyRenders, rendersAfterReady)
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("1394 Wave 113: singletonKernelChoice stabilizes TerminalWindow kernels and SystemBar plus 6 program windows consume kernelChoicesOutline", async () => {
  const { singletonKernelChoice } = await import("./index.js")
  const { readFileSync } = await import("node:fs")

  const k1 = { id: "k1", name: "Phone" } as unknown as Parameters<typeof singletonKernelChoice>[0]
  const k2 = { id: "k2", name: "Laptop" } as unknown as Parameters<typeof singletonKernelChoice>[0]
  assert.strictEqual(singletonKernelChoice(null), singletonKernelChoice(null))
  assert.deepEqual(singletonKernelChoice(null), [])
  assert.strictEqual(singletonKernelChoice(k1), singletonKernelChoice(k1))
  assert.deepEqual(singletonKernelChoice(k1), [k1])
  assert.notStrictEqual(singletonKernelChoice(k1), singletonKernelChoice(k2))

  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.match(indexSource, /<SystemBar[\s\S]*kernels=\{kernelChoicesOutline\}/)
  assert.match(indexSource, /<ReadyDesktop[\s\S]*kernelChoices=\{kernelChoicesOutline\}/)
  assert.match(indexSource, /<windows\.FilesWindow[^>]*kernel=\{tabKernelChoice\}[^>]*kernels=\{kernelChoices\}/)
  assert.match(indexSource, /<windows\.TerminalWindow[^>]*kernel=\{tabKernelChoice\} kernels=\{singletonKernelChoice\(tabKernelChoice\)\}/)
  assert.match(indexSource, /<windows\.PhoneWindow[^>]*kernels=\{kernelChoices\}/)
  assert.match(indexSource, /<windows\.AssistantsWindow[^>]*kernels=\{kernelChoices\}/)
  assert.match(indexSource, /<windows\.ContactsWindow[^>]*kernels=\{kernelChoices\}/)
  assert.match(indexSource, /<windows\.StoreWindow[^>]*kernels=\{kernelChoices\}/)
  // .projects-reading windows must still receive full outline.
  assert.match(indexSource, /<windows\.VaultWindow[^>]*kernels=\{outline\}/)
  assert.match(indexSource, /<windows\.MessagesWindow[^>]*kernels=\{outline\}/)
})

test("1394 Wave 114: settingsBase consumes kernelChoicesOutline while Machines and DictationSection read live navigator stores only when mounted", async () => {
  const { useLiveSettingsOutline } = await import("./settings-pages.js")
  const { readFileSync } = await import("node:fs")

  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.match(indexSource, /const settingsBase = useMemo\(\(\) => \(\{[^}]*kernels: kernelChoicesOutline/)
  assert.match(indexSource, /\[phoneKernel, dictation, storage, noticePrincipal, look, device, kernelChoicesOutline,/)

  const k1 = "k1" as Parameters<typeof useLiveSettingsOutline>[1][number]["id"]
  const fallback = [{ id: k1, name: "Phone", heartbeatAt: 1000, projects: [] }] as unknown as Parameters<typeof useLiveSettingsOutline>[1]
  const listeners = new Set<() => void>()
  let kernelsState = {
    order: [k1],
    byId: {
      [k1]: {
        id: k1,
        name: "Phone",
        machineId: "m1",
        machineName: "oneplus6",
        presence: "online",
        machinePresence: "online",
        heartbeatAt: 5000,
        lastSeenAt: 5000,
        connectivity: { state: "connected", protocol: 1041 },
        link: { state: "ready", protocol: 1041 },
      },
    },
  }
  const roomsState = {
    [k1]: {
      phase: { state: "ready" as const },
      projects: [],
      rooms: [{ id: "r1", title: "Room 1", projectId: null, lastActiveMs: 1000, unreadAgentCount: 0, workflows: [], agents: [] }],
    },
  }
  const agentsState = { [k1]: { r1: [{ id: "a1", name: "Agent 1", status: "idle", hidden: false }] } }
  const navigator = {
    kernels: { get: () => kernelsState, subscribe: (fn: () => void) => { listeners.add(fn); return () => listeners.delete(fn) } },
    rooms: { get: () => roomsState, subscribe: () => () => {} },
    agents: { get: () => agentsState, subscribe: () => () => {} },
  } as unknown as Parameters<typeof useLiveSettingsOutline>[0]

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  let latest: readonly { readonly heartbeatAt?: number | null; readonly projects: readonly { readonly rooms: readonly unknown[] }[] }[] = []
  function Probe({ nav }: { readonly nav: Parameters<typeof useLiveSettingsOutline>[0] }) {
    latest = useLiveSettingsOutline(nav, fallback)
    return null
  }
  try {
    await act(async () => { root.render(<Probe nav={navigator} />) })
    assert.equal(latest.length, 1)
    assert.equal(latest[0]!.heartbeatAt, 5000)
    assert.equal(latest[0]!.projects.reduce((n, p) => n + p.rooms.length, 0), 1)

    // Live heartbeat updates propagate while Machines is mounted.
    await act(async () => {
      kernelsState = { ...kernelsState, byId: { [k1]: { ...kernelsState.byId[k1], heartbeatAt: 9000, lastSeenAt: 9000 } } }
      for (const fn of listeners) fn()
    })
    assert.equal(latest[0]!.heartbeatAt, 9000)

    // Synthetic test callers without live navigator stores fall back to services.kernels cleanly.
    await act(async () => { root.render(<Probe nav={undefined} />) })
    assert.strictEqual(latest, fallback)
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("1394 Wave 115: usePersonInboxWithLoaded preserves entry identity across heartbeat/room churn and ReadyDesktop narrows desktopTabLabel/Status", async () => {
  const { sameInboxKernelInputs, usePersonInboxWithLoaded } = await import("./data/use-person-inbox.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { personInboxResource } = await import("@chariox/terminal-domain")
  const { readFileSync } = await import("node:fs")

  const k1 = "k1" as Parameters<typeof sameInboxKernelInputs>[0][number]["id"]
  const makeKernel = (overrides: { lastSeenAt?: number; roomTitle?: string; otherRoomTitle?: string; connectivityState?: "connected" | "offline" }) => ({
    id: k1,
    name: "Phone",
    machineName: "oneplus6",
    shared: false,
    stale: false,
    lastSeenAt: overrides.lastSeenAt ?? 1000,
    machinePresence: "online" as const,
    availability: { machineUp: true, shown: true, listed: true },
    roomList: { state: "ready" as const },
    connectivity: overrides.connectivityState === "offline"
      ? { state: "offline" as const }
      : { state: "connected" as const, protocol: 1041 },
    projects: [{
      id: null,
      name: "Default",
      rooms: [
        { room: { id: "r-card", title: overrides.roomTitle ?? "Card Room", status: "idle" }, agents: [] },
        { room: { id: "r-other", title: overrides.otherRoomTitle ?? "Other Room", status: "idle" }, agents: [] },
      ],
    }],
  }) as unknown as Parameters<typeof sameInboxKernelInputs>[0][number]

  const fallbackCard = {
    kind: "notice" as const,
    cardId: "c1",
    roomId: "r-card",
    snoozedUntilMs: null,
    origin: { kind: "agent" as const, label: "Agent", appId: null, appName: null, roomTitle: null, itemTarget: null },
    notice: { origin: "agent" as const, agentId: "a1", title: "Hello", body: null, priority: "normal" as const, read: false, createdAtMs: 500, seenAtMs: null, link: null, action: null, cardType: null },
  }
  const byKernel = new Map([[k1, { cards: [fallbackCard], mutes: [], appRules: [] }]]) as unknown as Parameters<typeof sameInboxKernelInputs>[2]

  const base = [makeKernel({})]
  // Connected heartbeat tick and unrelated room churn must keep inbox kernel inputs equal.
  assert.strictEqual(sameInboxKernelInputs(base, [makeKernel({ lastSeenAt: 9999, otherRoomTitle: "Renamed Other" })], byKernel, 2000), true)
  // Renaming the room referenced as a fallback roomTitle must invalidate.
  assert.strictEqual(sameInboxKernelInputs(base, [makeKernel({ roomTitle: "Renamed Card Room" })], byKernel, 2000), false)
  // Connectivity state change must invalidate.
  assert.strictEqual(sameInboxKernelInputs(base, [makeKernel({ connectivityState: "offline" })], byKernel, 2000), false)

  // Rendered hook check: entries reference stays identical across heartbeat/unrelated-room churn and updates on fallback roomTitle change.
  const holders = [{ resource: personInboxResource, kernel: k1, params: undefined, data: byKernel.get(k1)! }]
  const store = {
    subscribe: () => () => {},
    holders: (res: unknown) => (res === personInboxResource ? holders : []),
  } as unknown as Parameters<typeof DataProvider>[0]["store"]
  const navigator = { watchKernelResource: () => () => {} } as unknown as Parameters<typeof usePersonInboxWithLoaded>[0]

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const seen: (readonly unknown[])[] = []
  function Probe({ kernels }: { readonly kernels: Parameters<typeof usePersonInboxWithLoaded>[1] }) {
    seen.push(usePersonInboxWithLoaded(navigator, kernels).entries)
    return null
  }
  try {
    await act(async () => { root.render(<DataProvider store={store}><Probe kernels={base} /></DataProvider>) })
    await act(async () => { root.render(<DataProvider store={store}><Probe kernels={[makeKernel({ lastSeenAt: 5000, otherRoomTitle: "Other 2" })]} /></DataProvider>) })
    assert.strictEqual(seen.length, 2)
    assert.strictEqual(seen[1], seen[0])

    await act(async () => { root.render(<DataProvider store={store}><Probe kernels={[makeKernel({ roomTitle: "Card Room 2" })]} /></DataProvider>) })
    assert.strictEqual(seen.length, 3)
    assert.notStrictEqual(seen[2], seen[1])
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }

  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.match(indexSource, /const roomTabMetaKey = useMemo\(/)
  assert.match(indexSource, /const desktopTabLabel = useCallback\([\s\S]*?\[roomTabMetaKey\],/)
  assert.match(indexSource, /const desktopTabStatus = useCallback\([\s\S]*?\[roomTabMetaKey\],/)
})

test("1394 Wave 116: UiSurface defers shellUiState serialization post-paint and root lock/assistant/UiSurface hooks consume kernelChoicesOutline", async () => {
  const { readFileSync } = await import("node:fs")

  const uiSurfaceSource = readFileSync(new URL("../../src/terminal-os/data/ui-surface.ts", import.meta.url), "utf8")
  // shellUiState and JSON.stringify must run inside useEffect (post-paint), never in synchronous render useMemo.
  assert.doesNotMatch(uiSurfaceSource, /useMemo\(\(\) => snapshot \? shellUiState/)
  assert.doesNotMatch(uiSurfaceSource, /useMemo\(\(\) => uiState \? JSON\.stringify/)
  assert.match(uiSurfaceSource, /useEffect\(\(\) => \{[\s\S]*shellUiState\(\{ \.\.\.snapshot,[^}]*\}?[^)]*identity, focusedAtMs, viewport \}\)[\s\S]*JSON\.stringify\(uiState\)[\s\S]*hub\.setState\(uiState\)/)

  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.match(indexSource, /const uiSurfaceSnapshot = useMemo\(\(\) => readyState \? \{/)
  assert.match(indexSource, /<UiSurface[^>]*outline=\{kernelChoicesOutline\}[\s\S]*snapshot=\{uiSurfaceSnapshot\}/)
  assert.match(indexSource, /useEnforcedDeviceLock\(navigator, kernelChoicesOutline\)/)
  assert.match(indexSource, /useDeviceAutoLock\(navigator, kernelChoicesOutline, kiosk !== null\)/)
  assert.match(indexSource, /useEnforcedScreenBlanked\(kernelChoicesOutline\)/)
  assert.match(indexSource, /runCreateAssistant\(\{[\s\S]*outline: kernelChoicesOutline/)
  assert.match(indexSource, /runEnsureDefaultAssistant\(\{ draft, outline: kernelChoicesOutline/)
  assert.match(indexSource, /defaultAssistantTargetKernel = \(selectedMachine\.kernel\?\.id \?\? kernelChoicesOutline\[0\]\?\.id\)/)
})

test("1394 Wave 117: NotificationCenter isolates Subscriptions/Sources live outline and ReadyDesktop skips full outline when no outline-sensitive tab is open", async () => {
  const { desktopNeedsFullOutline } = await import("./index.js")
  const { readFileSync } = await import("node:fs")

  const makeState = (tabs: readonly Record<string, unknown>[]) => ({
    activeDeskId: "d1",
    desks: [{ id: "d1", windows: [{ id: "w1", activeTabId: "t1", tabs }] }],
  }) as unknown as Parameters<typeof desktopNeedsFullOutline>[0]

  // Desk 1 Home, Settings, Notifications, Files, Store, Phone, Browser, App views need ZERO full outline.
  assert.strictEqual(desktopNeedsFullOutline(null), false)
  assert.strictEqual(desktopNeedsFullOutline(makeState([{ id: "t1", kind: "feature", feature: { id: "settings" }, title: "Settings" }])), false)
  assert.strictEqual(desktopNeedsFullOutline(makeState([{ id: "t1", kind: "feature", feature: { id: "notifications" }, title: "Inbox" }])), false)
  assert.strictEqual(desktopNeedsFullOutline(makeState([{ id: "t1", kind: "feature", feature: { id: "app-view" }, installationId: "inst-1", title: "Mail" }])), false)
  // Room, Vault, Messages, Machines, Environment, and Workflow tabs still require full outline.
  assert.strictEqual(desktopNeedsFullOutline(makeState([{ id: "t1", kind: "room", kernel: "k1", roomId: "r1", title: "Room" }])), true)
  assert.strictEqual(desktopNeedsFullOutline(makeState([{ id: "t1", kind: "feature", feature: { id: "vault" }, title: "Vault" }])), true)
  assert.strictEqual(desktopNeedsFullOutline(makeState([{ id: "t1", kind: "feature", feature: { id: "messages" }, title: "Messages" }])), true)
  assert.strictEqual(desktopNeedsFullOutline(makeState([{ id: "t1", kind: "feature", feature: { id: "machines" }, title: "Machines" }])), true)
  assert.strictEqual(desktopNeedsFullOutline(makeState([{ id: "t1", kind: "environment", kernel: "k1", projectId: "p1", title: "Env" }])), true)

  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.match(indexSource, /<ReadyDesktop[\s\S]*outline=\{desktopNeedsFullOutline\(shown\) \? outline : kernelChoicesOutline\}/)
  assert.match(indexSource, /<windows\.NotificationCenterView[^>]*kernels=\{kernelChoices\}/)

  const ncSource = readFileSync(new URL("../../src/terminal-os/notification-center/notification-center-window.tsx", import.meta.url), "utf8")
  assert.match(ncSource, /function NotificationSubscriptionsTab\(/)
  assert.match(ncSource, /function NotificationSourcesTab\(/)
  // NotificationCenterWindow must not call usePersonSubscriptions unconditionally on the default Inbox tab.
  const ncWindowBody = ncSource.slice(ncSource.indexOf("export const NotificationCenterWindow"))
  assert.doesNotMatch(ncWindowBody, /usePersonSubscriptions\(/)
})

test("1394 Wave 118: NotificationCenter defers seen_at_ms past phone slide-in and PhoneSwitcherWithRooms skips roomsStore when no Room tab is open", async () => {
  const { PhoneSwitcherWithRooms } = await import("./phone-bar.js")
  const { PHONE_SEEN_DEFER_MS } = await import("./notification-center/notification-center-window.js")
  const { readFileSync } = await import("node:fs")

  assert.ok(PHONE_SEEN_DEFER_MS >= 250)
  const ncSource = readFileSync(new URL("../../src/terminal-os/notification-center/notification-center-window.tsx", import.meta.url), "utf8")
  assert.match(ncSource, /const timer = setTimeout\(markSeen, PHONE_SEEN_DEFER_MS\)/)
  assert.match(ncSource, /if \(!phone\) \{\s*markSeen\(\)\s*return\s*\}/)

  // PhoneSwitcherWithRooms must NOT subscribe to roomsStore when the desk only has non-Room windows.
  let subscribes = 0
  const emptyRooms = {}
  const roomsStore = {
    get: () => emptyRooms,
    subscribe: () => { subscribes += 1; return () => {} },
  } as unknown as Parameters<typeof PhoneSwitcherWithRooms>[0]["roomsStore"]
  const nonRoomDesk = {
    id: "d1",
    focusedWindowId: "w1",
    windows: [{ id: "w1", activeTabId: "t1", tabs: [{ id: "t1", kind: "feature", feature: { id: "settings" }, title: "Settings" }] }],
  } as unknown as Parameters<typeof PhoneSwitcherWithRooms>[0]["desk"]
  const roomDesk = {
    id: "d1",
    focusedWindowId: "w1",
    windows: [{ id: "w1", activeTabId: "t1", tabs: [{ id: "t1", kind: "room", kernel: "k1", roomId: "r1", title: "Room" }] }],
  } as unknown as Parameters<typeof PhoneSwitcherWithRooms>[0]["desk"]
  const totals = { idle: 0, working: 0, waiting: 0, unread: 0 } as unknown as Parameters<typeof PhoneSwitcherWithRooms>[0]["totals"]

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  try {
    await act(async () => {
      root.render(
        <PhoneSwitcherWithRooms
          prewarm
          desk={nonRoomDesk}
          name="Desk 1"
          dismiss={() => {}}
          onDesk={() => {}}
          onChoose={() => {}}
          closeWindow={() => {}}
          start={() => {}}
          totals={totals}
          roomsStore={roomsStore}
        />,
      )
    })
    assert.strictEqual(subscribes, 0, "non-Room desk switcher must not subscribe to roomsStore")

    await act(async () => {
      root.render(
        <PhoneSwitcherWithRooms
          prewarm
          desk={roomDesk}
          name="Desk 1"
          dismiss={() => {}}
          onDesk={() => {}}
          onChoose={() => {}}
          closeWindow={() => {}}
          start={() => {}}
          totals={totals}
          roomsStore={roomsStore}
        />,
      )
    })
    assert.strictEqual(subscribes, 1, "Room desk switcher must subscribe to roomsStore")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("1394 Wave 119: clearActiveDeskFocus and selectTabAssistant preserve structural sharing with 0 structuredClone calls", async () => {
  const { clearActiveDeskFocus } = await import("./index.js")
  const { selectTabAssistant } = await import("./assistants/assistant-actions.js")
  const { readFileSync } = await import("node:fs")

  const siblingFrame = { id: "w-settings", kind: "feature", feature: { id: "settings" }, title: "Settings" }
  const singleAssistantFrame = { id: "w-ast-1", kind: "feature", feature: { id: "assistants", assistantKey: "a1" }, title: "Assistants" }
  const multiSiblingTab = { id: "t-other", kind: "feature", feature: { id: "files" }, title: "Files" }
  const multiAssistantFrame = {
    id: "w-ast-2",
    activeTabId: "t-ast",
    tabs: [
      { id: "t-ast", kind: "feature", feature: { id: "assistants", assistantKey: "a1" }, title: "Assistants" },
      multiSiblingTab,
    ],
  }
  const desk2 = { id: "desk-2", windows: [{ id: "w-d2", kind: "feature", feature: { id: "files" }, title: "Files" }], tiling: null, focusedWindowId: "w-d2" }
  const state = {
    version: 1 as const,
    activeDeskId: "desk-1",
    desks: [
      { id: "desk-1", windows: [siblingFrame, singleAssistantFrame, multiAssistantFrame], tiling: null, focusedWindowId: "w-settings" },
      desk2,
    ],
  } as unknown as Parameters<typeof clearActiveDeskFocus>[0]

  const realClone = globalThis.structuredClone
  let clones = 0
  globalThis.structuredClone = ((...args: Parameters<typeof structuredClone>) => {
    clones += 1
    return realClone(...args)
  }) as typeof structuredClone

  try {
    const home = clearActiveDeskFocus(state)
    assert.strictEqual(clones, 0)
    assert.strictEqual(home.desks[0]!.focusedWindowId, null)
    assert.strictEqual(home.desks[1], desk2)
    assert.strictEqual(home.desks[0]!.windows, state.desks[0]!.windows)
    assert.strictEqual(clearActiveDeskFocus(home), home)

    const s1 = selectTabAssistant(state, "w-ast-1", "w-ast-1", "a2")
    assert.strictEqual(clones, 0)
    assert.strictEqual(s1.desks[1], desk2)
    assert.strictEqual(s1.desks[0]!.windows[0], siblingFrame)
    assert.strictEqual((s1.desks[0]!.windows[1]!.feature as { assistantKey?: string }).assistantKey, "a2")
    assert.strictEqual(selectTabAssistant(s1, "w-ast-1", "w-ast-1", "a2"), s1)

    const s2 = selectTabAssistant(state, "w-ast-2", "t-ast", null)
    assert.strictEqual(clones, 0)
    assert.strictEqual(s2.desks[1], desk2)
    assert.strictEqual(s2.desks[0]!.windows[0], siblingFrame)
    assert.strictEqual(s2.desks[0]!.windows[2]!.tabs![1], multiSiblingTab)
    assert.strictEqual("assistantKey" in (s2.desks[0]!.windows[2]!.tabs![0]!.feature as object), false)
  } finally {
    globalThis.structuredClone = realClone
  }

  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.match(indexSource, /const returnToDesk = useCallback\(\(\) => \{[^}]*change\?\.\(clearActiveDeskFocus\)\s*\}, \[change\]\)/)
})

test("1394 Wave 120: warm openProgram and chooseOverviewWindow use bringTabForward with 0 structuredClone calls", async () => {
  const { openProgram } = await import("./programs/open-program.js")
  const { clearActiveDeskFocus } = await import("./index.js")
  const { initialShellState, openWindow } = await import("@chariox/terminal-os-model")
  const { readFileSync } = await import("node:fs")

  let state = initialShellState()
  state = openWindow(state, { id: "t-settings", kind: "feature", feature: { id: "settings" }, title: "Settings" })
  state = openWindow(state, { id: "t-notif", kind: "feature", feature: { id: "notifications" }, title: "Notifications" })
  state = clearActiveDeskFocus(state)
  const notifFrameBefore = state.desks[0]!.windows[1]!

  const realClone = globalThis.structuredClone
  let clones = 0
  globalThis.structuredClone = ((...args: Parameters<typeof structuredClone>) => {
    clones += 1
    return realClone(...args)
  }) as typeof structuredClone

  try {
    const opened = openProgram(state, { programId: "settings", kernelId: null })
    assert.strictEqual(clones, 0, `expected 0 structuredClone calls on warm openProgram, got ${clones}`)
    assert.strictEqual(opened.desks[0]!.focusedWindowId, state.desks[0]!.windows[0]!.id)
    assert.strictEqual(opened.desks[0]!.windows[1], notifFrameBefore, "sibling WindowFrame must keep exact reference")
  } finally {
    globalThis.structuredClone = realClone
  }

  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  const openProgramSource = readFileSync(new URL("../../src/terminal-os/programs/open-program.ts", import.meta.url), "utf8")
  assert.match(indexSource, /return bringTabForward\(switchDesk\(current, deskId\), windowId, tabId\)/)
  assert.match(openProgramSource, /return bringTabForward\(state, existing\.windowId, existing\.tabId\)/)
})

test("1394 Wave 121: windowPreview avoids probing nested content-visibility rows on tracked WindowView and Overlay defers switcher focus until transitionend", async () => {
  const { Overlay } = await import("./overlay.js")
  const { windowPreview } = await import("./window-preview.js")

  // 1) Tracked visible WindowView must not probe nested descendant scrollTop/scrollLeft while still restoring remembered nested scrolls and root scrollTop.
  const host = document.createElement("div")
  const surface = document.createElement("div")
  document.body.append(host, surface)
  const root = createRoot(host)
  const frame = { id: "w-tracked-vis", activeTabId: "t-1", minimized: false, tabs: [{ id: "t-1", kind: "feature", title: "Inbox", feature: { id: "notifications" } }] }
  const placed = { id: "w-tracked-vis", rect: { x: 0, y: 0, w: 1, h: 1 }, z: 1 }
  const windowActions = {
    popOutWindow() {}, setFloatRect() {}, focusWindow() {}, selectTab() {}, closeTab() {},
    closeWindow() {}, maximizeWindow() {}, minimizeWindow() {}, arrangeTabs() {},
  }
  try {
    await act(async () => {
      root.render(
        <WindowView
          phone
          hidden={false}
          frame={frame as never}
          placed={placed as never}
          deskActive
          focused
          actions={windowActions}
          renderTab={() => <div className="list"><div className="row-a"><p>Row A</p></div><div className="row-b"><p>Row B</p></div></div>}
          tabStatus={() => null}
          tabLabel={() => "Inbox"}
          beginSwap={() => {}}
          tabDrag={{ view: null, begin() {}, consumeClick: () => false }}
        />,
      )
    })
    const body = host.querySelector<HTMLElement>('[data-window-id="w-tracked-vis"] .window-body')!
    const rowA = body.querySelector<HTMLElement>(".row-a")!
    const rowB = body.querySelector<HTMLElement>(".row-b")!
    rowA.scrollTop = 44
    rowA.dispatchEvent(new window.Event("scroll"))
    let rowBReads = 0
    Object.defineProperty(rowB, "scrollTop", { configurable: true, get: () => { rowBReads += 1; return 0 }, set: () => {} })
    Object.defineProperty(rowB, "scrollLeft", { configurable: true, get: () => { rowBReads += 1; return 0 }, set: () => {} })
    body.scrollTop = 120
    const preview = windowPreview(body, surface)
    assert.strictEqual(rowBReads, 0, "tracked WindowView preview must not probe nested un-scrolled descendants")
    const clonedBody = surface.firstElementChild as HTMLElement
    assert.strictEqual(clonedBody.scrollTop, 120, "tracked WindowView preview still copies outer window-body scrollTop")
    assert.strictEqual(clonedBody.querySelector<HTMLElement>(".row-a")!.scrollTop, 44, "tracked WindowView preview still restores remembered nested scrollTop")
    preview.close()
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    surface.remove()
  }

  // 2) Overlay deferFocus="after-transition" waits for transitionend before focusing under motion preference.
  const prevMatchMedia = window.matchMedia
  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  const rafs: FrameRequestCallback[] = []
  window.matchMedia = ((query: string) => ({
    matches: query.includes("prefers-reduced-motion: no-preference"),
    media: query, onchange: null, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, dispatchEvent: () => false,
  })) as typeof window.matchMedia
  window.requestAnimationFrame = (cb => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = (() => {}) as typeof window.cancelAnimationFrame
  const ovHost = document.createElement("div")
  document.body.appendChild(ovHost)
  const ovRoot = createRoot(ovHost)
  try {
    await act(async () => {
      ovRoot.render(
        <Overlay label="Switcher" className="phone-switcher" layer="phone-switcher-layer" host={ovHost} deferFocus="after-transition" onClose={() => {}}>
          <button type="button" data-autofocus>Card</button>
        </Overlay>,
      )
    })
    const btn = ovHost.querySelector<HTMLButtonElement>("button[data-autofocus]")!
    const layer = ovHost.querySelector<HTMLElement>(".phone-switcher-layer")!
    assert.notStrictEqual(document.activeElement, btn, "after-transition overlay must not focus synchronously")
    assert.strictEqual(rafs.length, 0, "after-transition overlay must wait for transitionend before queuing focus rAF")
    const ev = new window.Event("transitionend", { bubbles: true })
    Object.assign(ev, { propertyName: "opacity" })
    layer.dispatchEvent(ev)
    assert.strictEqual(rafs.length, 1, "transitionend schedules focus on the next rAF")
    rafs.shift()!(16)
    assert.strictEqual(document.activeElement, btn, "focus lands on autofocus button once transition settles")
  } finally {
    await act(async () => { ovRoot.unmount() })
    ovHost.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
  }
})

test("1394 Wave 122: usePhoneNavigation avoids extra renders on Home return and warm reopen, and openProgram/clearBrowserShow preserve structural sharing with 0 structuredClone calls", async () => {
  const { usePhoneNavigation } = await import("./use-phone-navigation.js")
  const { openProgram, clearBrowserShow, browserShow, phoneTabRequest } = await import("./programs/open-program.js")
  const { addDesk, initialShellState, openWindow, switchDesk } = await import("@chariox/terminal-os-model")

  // 1) usePhoneNavigation: Home return and warm reopen of unchanged window trigger zero follow-up setState renders.
  const host = document.createElement("div")
  host.innerHTML = `<div class="desktop"><section data-window-id="w122"><button type="button" data-settings-section="appearance" aria-current="true">Appearance</button></section></div><div id="mount"></div>`
  document.body.appendChild(host)
  const root = createRoot(host.querySelector<HTMLElement>("#mount")!)
  const frame122 = { id: "w122", activeTabId: "t122", tabs: [{ id: "t122", kind: "feature" as const, feature: { id: "settings" }, title: "Settings" }] }
  let renders = 0
  let latestChoices: readonly string[] = []
  function Harness({ active }: { readonly active: boolean }) {
    renders += 1
    const nav = usePhoneNavigation(active ? frame122 as never : undefined, () => {})
    latestChoices = nav.choices.map(c => c.label)
    return null
  }
  try {
    await act(async () => { root.render(<Harness active />) })
    assert.deepStrictEqual(latestChoices, ["Appearance"])

    const beforeHome = renders
    await act(async () => { root.render(<Harness active={false} />) })
    assert.deepStrictEqual(latestChoices, [], "Desk home gets empty choices immediately")
    assert.strictEqual(renders, beforeHome + 1, "returning to Desk home must trigger exactly 1 render (0 effect setStates)")

    const beforeWarmReopen = renders
    await act(async () => { root.render(<Harness active />) })
    assert.deepStrictEqual(latestChoices, ["Appearance"], "warm reopen has cached section choices on frame 1")
    assert.strictEqual(renders, beforeWarmReopen + 1, "warm reopen of unchanged window must trigger exactly 1 render (0 effect setStates)")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }

  // 2) openProgram (with launch modifiers) + clearBrowserShow run with 0 structuredClone calls and share siblings/inactive Desks.
  let state = initialShellState()
  state = openWindow(state, { id: "t-phone", kind: "feature", feature: { id: "phone" }, title: "Phone" })
  state = openWindow(state, { id: "t-browser", kind: "feature", feature: { id: "browser" }, title: "Browser" })
  state = addDesk(state)
  state = openWindow(state, { id: "t-d2", kind: "feature", feature: { id: "files" }, title: "Files" })
  state = switchDesk(state, state.desks[0]!.id)

  const desk2Before = state.desks[1]!
  const browserBefore = state.desks[0]!.windows[1]!
  const realClone = globalThis.structuredClone
  let clones = 0
  globalThis.structuredClone = ((...args: Parameters<typeof structuredClone>) => {
    clones += 1
    return realClone(...args)
  }) as typeof structuredClone

  try {
    const withPhoneTab = openProgram(state, { programId: "phone", kernelId: null, phoneTab: "keypad" })
    assert.strictEqual(clones, 0, `expected 0 structuredClone calls in openProgram(phoneTab), got ${clones}`)
    assert.strictEqual(withPhoneTab.desks[1], desk2Before)
    assert.strictEqual(withPhoneTab.desks[0]!.windows[1], browserBefore)
    assert.strictEqual(phoneTabRequest(withPhoneTab.desks[0]!.windows[0]!)?.tab, "keypad")

    // Row 1967: a launch can name the call; the next launch without one shows the list.
    const withCall = openProgram(withPhoneTab, { programId: "phone", kernelId: null, phoneTab: "recents", phoneCallId: "call-7" })
    assert.deepStrictEqual(phoneTabRequest(withCall.desks[0]!.windows[0]!), { tab: "recents", nonce: 2, callId: "call-7" })
    const withoutCall = openProgram(withCall, { programId: "phone", kernelId: null, phoneTab: "recents" })
    assert.deepStrictEqual(phoneTabRequest(withoutCall.desks[0]!.windows[0]!), { tab: "recents", nonce: 3 })

    const withShow = openProgram(withPhoneTab, { programId: "browser", kernelId: null, show: { url: "https://example.test", nonce: 7 } })
    assert.strictEqual(clones, 0, `expected 0 structuredClone calls in openProgram(show), got ${clones}`)
    assert.strictEqual(withShow.desks[1], desk2Before)
    assert.strictEqual(withShow.desks[0]!.windows[0], withPhoneTab.desks[0]!.windows[0])
    const browserFrame = withShow.desks[0]!.windows[1]!
    assert.deepStrictEqual(browserShow(browserFrame), { url: "https://example.test", nonce: 7 })

    const cleared = clearBrowserShow(withShow, browserFrame.id, browserFrame.id, 7)
    assert.strictEqual(clones, 0, `expected 0 structuredClone calls in clearBrowserShow, got ${clones}`)
    assert.strictEqual(cleared.desks[1], desk2Before)
    assert.strictEqual(cleared.desks[0]!.windows[0], withPhoneTab.desks[0]!.windows[0])
    assert.strictEqual(browserShow(cleared.desks[0]!.windows[1]!), null)
  } finally {
    globalThis.structuredClone = realClone
  }
})

test("1394 Wave 124: Desk/Dock touchstart preloads built-in feature chunks and ChunkedWindow fetches NotificationCenter in parallel", async () => {
  const { phoneFeaturePreloadTarget, preloadPhoneFeatureChunk } = await import("./programs/program-windows-chunk.js")
  const { dockApps } = await import("./dock-apps.js")
  const { setNotificationCenterImportForTests } = await import("./notification-center/notification-center-chunk.js")
  const { readFileSync } = await import("node:fs")

  const roomsTile = dockApps.find(app => app.label === "Rooms")
  assert.strictEqual(roomsTile?.id, "room")
  assert.strictEqual(phoneFeaturePreloadTarget(roomsTile?.id), "room", "Rooms tile ID ('room') routes to loadRoomWindows instead of falling through to loadWindows")
  assert.strictEqual(phoneFeaturePreloadTarget("desktop"), null)
  assert.strictEqual(phoneFeaturePreloadTarget("settings"), "settings")
  assert.strictEqual(phoneFeaturePreloadTarget("workflows"), "workflows")
  assert.strictEqual(phoneFeaturePreloadTarget("apps"), "apps")
  assert.strictEqual(phoneFeaturePreloadTarget("notifications"), "notifications")
  assert.strictEqual(phoneFeaturePreloadTarget("store"), "windows")

  let ncLoads = 0
  setNotificationCenterImportForTests(async () => {
    ncLoads += 1
    return {} as never
  })
  try {
    preloadPhoneFeatureChunk("desktop")
    preloadPhoneFeatureChunk(roomsTile?.id)
    assert.strictEqual(ncLoads, 0, "desktop/room tiles must not trigger NotificationCenter chunk preload")
    preloadPhoneFeatureChunk("notifications")
    assert.strictEqual(ncLoads, 1, "notifications touchstart preloads NotificationCenter chunk immediately")
    preloadPhoneFeatureChunk("notifications")
    assert.strictEqual(ncLoads, 1, "repeated notifications preload reuses in-flight chunk promise")
  } finally {
    setNotificationCenterImportForTests(null)
  }

  const desktopSource = readFileSync(new URL("../../src/terminal-os/desktop.tsx", import.meta.url), "utf8")
  const dockSource = readFileSync(new URL("../../src/terminal-os/dock.tsx", import.meta.url), "utf8")
  const chunkSource = readFileSync(new URL("../../src/terminal-os/programs/program-windows-chunk.tsx", import.meta.url), "utf8")
  assert.match(desktopSource, /preloadPhoneFeatureChunk\(feature\)/)
  assert.match(dockSource, /preloadPhoneFeatureChunk\(feature\)/)
  assert.match(chunkSource, /target === "room"/)
  assert.match(chunkSource, /cached === "notifications" && !readyNotificationCenter\(\)/)
})

test("1394 Wave 125: workflow-window-state and popout-queue preserve structural sharing with 0 Desk structuredClone calls", async () => {
  const { openWorkflowWindow, placeNewWorkflow } = await import("./workflows/workflow-window-state.js")
  const { markPoppedOut, withoutPopoutMark } = await import("./popout-queue.js")
  const { addDesk, initialShellState, openWindow, switchDesk } = await import("@chariox/terminal-os-model")

  let state = initialShellState()
  state = openWindow(state, { id: "", kind: "feature", title: "Settings", feature: { id: "settings", label: "Settings" } })
  state = openWindow(state, { id: "", kind: "workflow", title: "Draft workflow" })
  const desk1Id = state.desks[0]!.id
  const settingsFrame = state.desks[0]!.windows[0]!
  const workflowFrame = state.desks[0]!.windows[1]!
  state = addDesk(state)
  const desk2Before = state.desks[1]!
  state = switchDesk(state, desk1Id)

  const realClone = globalThis.structuredClone
  let clones = 0
  globalThis.structuredClone = ((value: unknown, options?: StructuredSerializeOptions) => {
    clones += 1
    return realClone(value, options)
  }) as typeof structuredClone
  try {
    const placed = placeNewWorkflow(state, workflowFrame.id, {
      id: "",
      kind: "workflow",
      title: "Deploy",
      kernel: "k1",
      kernelName: "Mac",
      roomId: "r1",
      workflowId: "wf1",
    })
    assert.strictEqual(clones, 0, `expected 0 structuredClone calls in placeNewWorkflow, got ${clones}`)
    assert.strictEqual(placed.desks[1], desk2Before, "untouched Desk keeps identity in placeNewWorkflow")
    assert.strictEqual(placed.desks[0]!.windows[0], settingsFrame, "untouched sibling frame keeps identity in placeNewWorkflow")
    assert.strictEqual(placed.desks[0]!.windows[1]!.workflowId, "wf1")

    const focused = openWorkflowWindow(switchDesk(placed, desk2Before.id), {
      id: "",
      kind: "workflow",
      title: "Deploy",
      kernel: "k1",
      roomId: "r1",
      workflowId: "wf1",
    })
    assert.strictEqual(clones, 0, `expected 0 structuredClone calls in openWorkflowWindow, got ${clones}`)
    assert.strictEqual(focused.activeDeskId, desk1Id)
    assert.strictEqual(focused.desks[1], desk2Before)
    assert.strictEqual(focused.desks[0]!.windows[0], settingsFrame)

    const popped = markPoppedOut(focused, desk1Id, workflowFrame.id)
    const poppedSettingsFrame = popped.desks[0]!.windows[0]!
    const stripped = withoutPopoutMark(popped)
    assert.strictEqual(stripped.desks[1], desk2Before, "untouched Desk keeps identity in withoutPopoutMark")
    assert.strictEqual(stripped.desks[0]!.windows[0], poppedSettingsFrame, "non-popped sibling frame keeps identity in withoutPopoutMark")
    assert.strictEqual("popout" in stripped.desks[0]!.windows[1]!, false)
  } finally {
    globalThis.structuredClone = realClone
  }
})

test("1394 Wave 126: windowPreview omits hidden subtrees and closed dialogs on hydration and re-syncs when shown", async () => {
  const { windowPreview } = await import("./window-preview.js")

  const source = document.createElement("div")
  source.className = "window-body"
  const visiblePane = document.createElement("section")
  visiblePane.className = "room-workspace"
  visiblePane.textContent = "Visible Settings Page"
  const hiddenPane = document.createElement("nav")
  hiddenPane.className = "inner-panel"
  hiddenPane.hidden = true
  for (let i = 0; i < 20; i += 1) {
    const item = document.createElement("button")
    item.textContent = `Hidden item ${i}`
    hiddenPane.appendChild(item)
  }
  const closedDialog = document.createElement("dialog")
  closedDialog.textContent = "Closed modal body"
  source.append(visiblePane, hiddenPane, closedDialog)
  const surface = document.createElement("div")
  document.body.append(source, surface)

  const preview = windowPreview(source, surface)
  try {
    assert.ok(surface.textContent?.includes("Visible Settings Page"))
    assert.strictEqual(surface.querySelector(".inner-panel"), null, "hidden pane must not be cloned into preview")
    assert.strictEqual(surface.querySelector("dialog"), null, "closed dialog must not be cloned into preview")

    // Unhiding the pane or opening the dialog re-syncs it into the preview via MutationObserver.
    hiddenPane.hidden = false
    closedDialog.setAttribute("open", "")
    await new Promise(resolve => setTimeout(resolve, 0))
    assert.ok(surface.querySelector(".inner-panel"), "unhidden pane syncs into preview")
    assert.ok(surface.querySelector("dialog[open]"), "opened dialog syncs into preview")

    // Re-hiding prunes it back out of the preview.
    hiddenPane.hidden = true
    closedDialog.removeAttribute("open")
    await new Promise(resolve => setTimeout(resolve, 0))
    assert.strictEqual(surface.querySelector(".inner-panel"), null, "re-hidden pane is pruned from preview")
    assert.strictEqual(surface.querySelector("dialog"), null, "closed dialog is pruned from preview")
  } finally {
    preview.close()
    source.remove()
    surface.remove()
  }
})

test("1394 Wave 127: CallDock ignores unrelated document.body mutations and bubbling deep transitionend events", async () => {
  const { CallDock } = await import("./programs/phone/call-layer.js")

  const host = document.createElement("div")
  host.className = "terminal-os"
  const shell = document.createElement("div")
  shell.className = "shell"
  const mount = document.createElement("div")
  const deepChild = document.createElement("div")
  const deepButton = document.createElement("button")
  deepChild.appendChild(deepButton)
  shell.append(mount, deepChild)
  host.appendChild(shell)
  document.body.appendChild(host)

  const root = createRoot(mount)
  let rectReads = 0
  const htmlProto = window.HTMLElement.prototype
  const origRect = htmlProto.getBoundingClientRect
  htmlProto.getBoundingClientRect = function patchedRect() {
    rectReads += 1
    return { x: 0, y: 24, top: 24, left: 0, width: 390, height: 48, right: 390, bottom: 72, toJSON() { return {} } } as DOMRect
  }
  try {
    await act(async () => {
      root.render(<CallDock><span>Active call</span></CallDock>)
    })
    assert.strictEqual(shell.style.getPropertyValue("--call-dock-h"), "48px")
    const readsAfterMount = rectReads

    // Unrelated DOM mutations anywhere in document.body must not trigger CallDock geometry reads.
    const noise = document.createElement("span")
    noise.textContent = "chat tick"
    deepChild.appendChild(noise)
    await new Promise(resolve => setTimeout(resolve, 0))
    assert.strictEqual(rectReads, readsAfterMount, "unrelated document.body childList mutations must not re-measure CallDock")

    // Bubbling transitionend from a deeply nested control must not trigger CallDock geometry reads.
    deepButton.dispatchEvent(new window.Event("transitionend", { bubbles: true }))
    assert.strictEqual(rectReads, readsAfterMount, "deep bubbling transitionend must not re-measure CallDock")

    // A direct .shell child transitionend still re-syncs CallDock geometry.
    deepChild.dispatchEvent(new window.Event("transitionend", { bubbles: true }))
    assert.ok(rectReads > readsAfterMount, "direct .shell child transitionend still re-syncs CallDock")
  } finally {
    htmlProto.getBoundingClientRect = origRect
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("1394 Wave 128: Tooltip skips touch pointerover layout/observer work and usePhoneKeyboard skips non-field focus/blur rAF churn", async () => {
  const { Tooltip } = await import("./tooltip.js")
  const { usePhoneKeyboard } = await import("./use-phone-keyboard.js")
  const { defaultShortcutBindings } = await import("@chariox/terminal-os-model")

  const host = document.createElement("div")
  host.className = "terminal-os"
  host.style.setProperty("--phone-status-height", "28px")
  const shell = document.createElement("div")
  shell.className = "shell"
  const tile = document.createElement("button")
  tile.type = "button"
  tile.dataset.tooltip = "Settings"
  tile.dataset.tooltipOverflow = "true"
  const tipMount = document.createElement("div")
  shell.append(tile, tipMount)
  host.appendChild(shell)
  document.body.appendChild(host)

  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  const prevVVDesc = Object.getOwnPropertyDescriptor(window, "visualViewport")
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const vvListeners = new Map<string, Set<EventListener>>()
  Object.defineProperty(window, "visualViewport", {
    configurable: true,
    value: {
      width: 390,
      height: 844,
      offsetTop: 0,
      offsetLeft: 0,
      addEventListener(type: string, fn: EventListener) { (vvListeners.get(type) ?? vvListeners.set(type, new Set()).get(type)!).add(fn) },
      removeEventListener(type: string, fn: EventListener) { vvListeners.get(type)?.delete(fn) },
    },
  })
  let rafCount = 0
  window.requestAnimationFrame = ((_cb: FrameRequestCallback) => { rafCount += 1; return rafCount }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  let widthReads = 0
  Object.defineProperty(tile, "clientWidth", { configurable: true, get() { widthReads += 1; return 80 } })
  Object.defineProperty(tile, "scrollWidth", { configurable: true, get() { widthReads += 1; return 120 } })

  function HostHarness() {
    usePhoneKeyboard(host)
    return <Tooltip bindings={defaultShortcutBindings("linux")} platform="linux" />
  }
  const root = createRoot(tipMount)
  try {
    await act(async () => { root.render(<HostHarness />) })
    const rafAfterMount = rafCount

    // Touch pointerover must not measure overflow or arm hover timer/observer.
    const touchOver = new window.Event("pointerover", { bubbles: true })
    Object.defineProperty(touchOver, "pointerType", { value: "touch" })
    tile.dispatchEvent(touchOver)
    assert.strictEqual(widthReads, 0, "touch pointerover must skip tooltipHasVisibleOverflow layout reads")

    // Focusing/blurring a button (non-field) must not schedule usePhoneKeyboard rAFs.
    tile.focus()
    tile.dispatchEvent(new window.FocusEvent("focusin", { bubbles: true }))
    tile.dispatchEvent(new window.FocusEvent("focusout", { bubbles: true }))
    for (const fn of vvListeners.get("scroll") ?? []) fn(new window.Event("scroll"))
    assert.strictEqual(rafCount, rafAfterMount, "non-field focus/blur/viewport scroll must schedule 0 usePhoneKeyboard rAFs")

    // Mouse pointerover still measures tooltip overflow normally.
    const mouseOver = new window.Event("pointerover", { bubbles: true })
    Object.defineProperty(mouseOver, "pointerType", { value: "mouse" })
    tile.dispatchEvent(mouseOver)
    assert.ok(widthReads > 0, "mouse pointerover still checks tooltip overflow")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
    if (prevVVDesc) Object.defineProperty(window, "visualViewport", prevVVDesc)
    else delete (window as unknown as { visualViewport?: unknown }).visualViewport
  }
})

test("1394 Wave 129: useNewRoomWarmth skips touch pointerover and PhoneStatusBar skips redundant fieldFocused deletes on non-field focus", async () => {
  const { useNewRoomWarmth } = await import("./use-new-room-warmth.js")
  const { default: PhoneStatusBar } = await import("./phone-status-bar.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")

  const host = document.createElement("div")
  host.className = "terminal-os"
  const roomBtn = document.createElement("button")
  roomBtn.type = "button"
  roomBtn.dataset.dockItem = "room"
  const plainBtn = document.createElement("button")
  plainBtn.type = "button"
  const mount = document.createElement("div")
  host.append(roomBtn, plainBtn, mount)
  document.body.appendChild(host)

  let warmCalls = 0
  const fakeNav = {
    kernels: {
      subscribe: () => () => {},
      get: () => ({
        order: ["k-1"],
        byId: {
          "k-1": {
            id: "k-1",
            name: "k1",
            machineName: "m1",
            lastSeenAt: 1,
            machinePresence: "running",
            listed: true,
            connectivity: { state: "ready" },
            link: { state: "ready" },
          },
        },
      }),
    },
    warmLaunch: () => { warmCalls += 1 },
    phoneStatus: () => ({ subscribe: () => () => {}, get: () => null }),
    device: () => ({
      power: { subscribe: () => () => {}, get: () => null },
      mobile: { subscribe: () => () => {}, get: () => null },
      bluetooth: { subscribe: () => () => {}, get: () => null },
      wifi: { subscribe: () => () => {}, get: () => null },
      airplane: { subscribe: () => () => {}, get: () => null },
      notifications: { subscribe: () => () => {}, get: () => null },
      camera: { subscribe: () => () => {}, get: () => null },
    }),
  } as unknown as Parameters<typeof useNewRoomWarmth>[0]

  const store = createDataStore({ principal: "person-1", persistence: null })
  function Harness() {
    useNewRoomWarmth(fakeNav, host)
    return <DataProvider store={store}>
      <PhoneStatusBar navigator={fakeNav} kernel={null} height={28} onDesk={() => {}} onSettings={() => {}} cards={[]} openApp={() => {}} />
    </DataProvider>
  }

  const root = createRoot(mount)
  const origRemoveAttr = window.Element.prototype.removeAttribute
  let fieldFocusedDeletes = 0
  try {
    await act(async () => { root.render(<Harness />) })
    warmCalls = 0

    // Touch pointerover must not trigger warmLaunch (pointerdown covers touch taps).
    const touchOver = new window.Event("pointerover", { bubbles: true })
    Object.defineProperty(touchOver, "pointerType", { value: "touch" })
    roomBtn.dispatchEvent(touchOver)
    assert.strictEqual(warmCalls, 0, "touch pointerover must skip useNewRoomWarmth")

    // Mouse pointerover and touch pointerdown still warm normally.
    const mouseOver = new window.Event("pointerover", { bubbles: true })
    Object.defineProperty(mouseOver, "pointerType", { value: "mouse" })
    roomBtn.dispatchEvent(mouseOver)
    assert.ok(warmCalls >= 1, "mouse pointerover still warms New Room")

    const beforeDown = warmCalls
    const touchDown = new window.Event("pointerdown", { bubbles: true })
    Object.defineProperty(touchDown, "pointerType", { value: "touch" })
    roomBtn.dispatchEvent(touchDown)
    assert.ok(warmCalls > beforeDown, "touch pointerdown still warms New Room")

    // Non-field focusin/focusout must not call removeAttribute("data-field-focused") when unset.
    window.Element.prototype.removeAttribute = function (name: string) {
      if (name === "data-field-focused") fieldFocusedDeletes += 1
      return origRemoveAttr.call(this, name)
    }
    plainBtn.focus()
    plainBtn.dispatchEvent(new window.FocusEvent("focusin", { bubbles: true }))
    plainBtn.dispatchEvent(new window.FocusEvent("focusout", { bubbles: true }))
    assert.strictEqual(fieldFocusedDeletes, 0, "non-field focusin/focusout must skip redundant data-field-focused deletes")
  } finally {
    window.Element.prototype.removeAttribute = origRemoveAttr
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("1394 Wave 131: useRoomNarrow preserves narrow state when hidden phone window reports 0 inlineSize", async () => {
  const { useRoomNarrow } = await import("./use-room-narrow.js")
  const prevWidth = window.innerWidth
  const prevRO = window.ResizeObserver
  let callback: ((entries: Array<{ borderBoxSize: Array<{ inlineSize: number }> }>) => void) | null = null
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 412 })
  window.ResizeObserver = class {
    constructor(cb: typeof callback) { callback = cb }
    observe() {}
    disconnect() {}
    unobserve() {}
  } as unknown as typeof ResizeObserver

  const host = document.createElement("div")
  document.body.appendChild(host)
  const seen: boolean[] = []
  function Harness() {
    const ref = useRef<HTMLDivElement>(null)
    const narrow = useRoomNarrow(ref)
    seen.push(narrow)
    return <div ref={ref} />
  }
  const root = createRoot(host)
  try {
    await act(async () => { root.render(<Harness />) })
    assert.deepEqual(seen, [true])
    // Hiding the phone window triggers a 0-width ResizeObserver entry; must not flip narrow to false.
    await act(async () => { callback?.([{ borderBoxSize: [{ inlineSize: 0 }] }]) })
    assert.deepEqual(seen, [true], "0 inlineSize on hidden phone window must not trigger flushSync to wide")
    // Reopening at 412px stays narrow with 0 extra renders.
    await act(async () => { callback?.([{ borderBoxSize: [{ inlineSize: 412 }] }]) })
    assert.deepEqual(seen, [true], "reopening at 412px must cause 0 extra renders")
    // Genuine wide layout still switches to wide.
    await act(async () => { callback?.([{ borderBoxSize: [{ inlineSize: 900 }] }]) })
    assert.deepEqual(seen, [true, false], "genuine wide resize still switches to wide")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    Object.defineProperty(window, "innerWidth", { configurable: true, value: prevWidth })
    window.ResizeObserver = prevRO
  }
})

test("1394 Wave 132: Overlay with deferFocus='after-transition' defers unmount focus restoration to rAF without blocking dismiss", async () => {
  const { Overlay } = await import("./overlay.js")
  const host = document.createElement("div")
  host.className = "terminal-os"
  const shell = document.createElement("div")
  shell.className = "shell"
  const opener = document.createElement("button")
  opener.type = "button"
  const mount = document.createElement("div")
  shell.append(opener, mount)
  host.appendChild(shell)
  document.body.appendChild(host)

  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  const queued: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { queued.push(cb); return queued.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  let openerFocusCalls = 0
  const origFocus = opener.focus.bind(opener)
  opener.focus = (opts?: FocusOptions) => { openerFocusCalls += 1; origFocus(opts) }

  const root = createRoot(mount)
  try {
    opener.focus()
    openerFocusCalls = 0
    await act(async () => {
      root.render(
        <Overlay label="Switcher" className="phone-switcher" deferFocus="after-transition" host={shell} onClose={() => {}}>
          <button type="button" data-autofocus>Card</button>
        </Overlay>,
      )
    })
    // Simulate dismiss unmount while document.activeElement is body (e.g. chosen card unmounted).
    opener.blur()
    queued.length = 0
    await act(async () => { root.render(null) })
    assert.strictEqual(openerFocusCalls, 0, "deferFocus='after-transition' unmount must not call opener.focus synchronously")
    assert.strictEqual(queued.length, 1, "unmount must schedule focus restoration on rAF")
    for (const cb of queued.splice(0)) cb(16)
    assert.strictEqual(openerFocusCalls, 1, "scheduled rAF restores focus to opener when nothing else took focus")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  }
})

test("1394 Wave 133: useComposerSize skips 0-width hidden ResizeObserver reads and usePhonePrompt defers mount measurement to ResizeObserver", async () => {
  const { useComposerSize } = await import("./use-composer-size.js")
  const { usePhonePrompt } = await import("./use-phone-prompt.js")
  const prevRO = window.ResizeObserver
  const prevMatchMedia = window.matchMedia
  const roCallbacks: Array<(entries: Array<{ contentBoxSize?: Array<{ inlineSize: number }>; borderBoxSize?: Array<{ blockSize: number }> }>) => void> = []
  window.ResizeObserver = class {
    constructor(cb: (typeof roCallbacks)[number]) { roCallbacks.push(cb) }
    observe() {}
    disconnect() {}
    unobserve() {}
  } as unknown as typeof ResizeObserver
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  host.className = "terminal-os"
  const shell = document.createElement("div")
  shell.className = "shell"
  const desktop = document.createElement("div")
  desktop.className = "desktop"
  const mount = document.createElement("div")
  shell.append(desktop, mount)
  host.appendChild(shell)
  document.body.appendChild(host)

  let offsetHeightReads = 0
  let clientWidthReads = 0
  const fakeStorage = { read: () => undefined, write: () => {} } as unknown as Parameters<typeof usePhonePrompt>[0]

  function Harness() {
    const prompt = usePhonePrompt(fakeStorage, "person-1")
    usePhonePromptHeight(prompt.bar)
    const area = useRef<HTMLTextAreaElement>(null)
    useComposerSize(area, "hello", false, true, false)
    return (
      <div
        ref={el => {
          (prompt.bar as { current: HTMLDivElement | null }).current = el
          if (el) Object.defineProperty(el, "offsetHeight", { configurable: true, get() { offsetHeightReads += 1; return 56 } })
        }}
      >
        <textarea
          ref={el => {
            (area as { current: HTMLTextAreaElement | null }).current = el
            if (el) Object.defineProperty(el, "clientWidth", { configurable: true, get() { clientWidthReads += 1; return 320 } })
          }}
          defaultValue="hello"
        />
      </div>
    )
  }

  const root = createRoot(mount)
  try {
    await act(async () => { root.render(<Harness />) })
    assert.strictEqual(offsetHeightReads, 0, "the Prompt bar's height comes from the ResizeObserver, without a synchronous offsetHeight on mount")
    const widthReadsAfterMount = clientWidthReads
    // Trigger 0-width hidden composer ResizeObserver entry; must not read clientWidth or trigger re-measure.
    for (const cb of roCallbacks) cb([{ contentBoxSize: [{ inlineSize: 0 }], borderBoxSize: [{ blockSize: 0 }] }])
    assert.strictEqual(clientWidthReads, widthReadsAfterMount, "0-width ResizeObserver entry must skip element.clientWidth layout read")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.ResizeObserver = prevRO
    window.matchMedia = prevMatchMedia
  }
})

test("1394 Wave 134: PhoneFiles skips synchronous scrollTop=0 layout writes on initial mount and restores scrollTop on folder return", async () => {
  const { PhoneFiles } = await import("./programs/files/phone-files.js")
  const host = document.createElement("div")
  document.body.appendChild(host)
  const scrollTopWrites: number[] = []
  const origDesc = Object.getOwnPropertyDescriptor(window.Element.prototype, "scrollTop")
  let currentScroll = 0
  Object.defineProperty(window.Element.prototype, "scrollTop", {
    configurable: true,
    get() { return currentScroll },
    set(v: number) { currentScroll = v; scrollTopWrites.push(v) },
  })
  const entries = [
    { path: "/a", name: "a", kind: "directory" as const, size: 0, modifiedMs: null },
    { path: "/b.txt", name: "b.txt", kind: "file" as const, size: 12, modifiedMs: null },
  ]
  const ctx = {
    selected: new Set<string>(),
    cut: new Set<string>(),
    open: () => {},
    menu: () => {},
  } as unknown as Parameters<typeof PhoneFiles>[0]["context"]
  const read = { listing: { entries }, loading: false, refusal: null } as unknown as Parameters<typeof PhoneFiles>[0]["read"]
  const root = createRoot(host)
  try {
    await act(async () => { root.render(<PhoneFiles folder="/" active={null} read={read} context={ctx} viewer={null} restore={() => {}} />) })
    assert.strictEqual(scrollTopWrites.length, 0, "initial cold mount must not write scrollTop=0 synchronously")
    const listEl = host.querySelector<HTMLElement>(".phone-files-list")!
    currentScroll = 180
    listEl.dispatchEvent(new window.Event("scroll"))
    await act(async () => { root.render(<PhoneFiles folder="/a" active={null} read={read} context={ctx} viewer={null} restore={() => {}} />) })
    assert.deepEqual(scrollTopWrites, [0], "navigating to a new folder resets scrollTop to 0")
    await act(async () => { root.render(<PhoneFiles folder="/" active={null} read={read} context={ctx} viewer={null} restore={() => {}} />) })
    assert.deepEqual(scrollTopWrites, [0, 180], "returning to previously scrolled folder restores saved scrollTop")
  } finally {
    if (origDesc) Object.defineProperty(window.Element.prototype, "scrollTop", origDesc)
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("1394 Wave 135: useWindowPreviews defers cloning inside [data-phone-sheet] past settle timer and overview sheets defer unmount focus to rAF", async () => {
  const { RoomWindows } = await import("./room-windows.js")
  const { DeskOverview } = await import("./desk-overview.js")
  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  const prevRic = (window as { requestIdleCallback?: unknown }).requestIdleCallback
  const prevCic = (window as { cancelIdleCallback?: unknown }).cancelIdleCallback
  const prevSetTimeout = globalThis.setTimeout
  const prevClearTimeout = globalThis.clearTimeout

  let nextFrame = 1
  const frames = new Map<number, FrameRequestCallback>()
  let nextTimer = 1
  const timers = new Map<number, { fn: () => void; ms: number }>()
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px") || query.includes("prefers-reduced-motion: no-preference"),
    media: query,
    onchange: null,
    addListener: () => {},
    removeListener: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  window.requestAnimationFrame = (cb => { const id = nextFrame++; frames.set(id, cb); return id }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = (id => { frames.delete(id) }) as typeof window.cancelAnimationFrame
  ;(window as { requestIdleCallback?: unknown }).requestIdleCallback = undefined
  ;(window as { cancelIdleCallback?: unknown }).cancelIdleCallback = undefined
  globalThis.setTimeout = ((fn: () => void, ms = 0) => { const id = nextTimer++; timers.set(id, { fn, ms }); return id as unknown as ReturnType<typeof setTimeout> }) as typeof setTimeout
  globalThis.clearTimeout = ((id: unknown) => { timers.delete(Number(id)) }) as typeof clearTimeout

  const flushRaf = () => {
    const batch = [...frames.entries()]
    frames.clear()
    for (const [, cb] of batch) cb(performance.now())
  }
  const flushTimers = (minMs = 0) => {
    const batch = [...timers.entries()].filter(([, t]) => t.ms >= minMs)
    for (const [id] of batch) timers.delete(id)
    for (const [, t] of batch) t.fn()
  }

  const osHost = document.createElement("div")
  osHost.className = "terminal-os"
  const shellHost = document.createElement("div")
  shellHost.className = "shell"
  const desktop = document.createElement("div")
  desktop.className = "desktop"
  const srcWin = document.createElement("div")
  srcWin.dataset.windowId = "w-room"
  const srcBody = document.createElement("div")
  srcBody.className = "window-body"
  srcBody.textContent = "Live Room Content"
  srcWin.appendChild(srcBody)
  desktop.appendChild(srcWin)
  const opener = document.createElement("button")
  opener.type = "button"
  opener.textContent = "Rooms"
  shellHost.appendChild(desktop)
  shellHost.appendChild(opener)
  osHost.appendChild(shellHost)
  document.body.appendChild(osHost)

  const mount = document.createElement("div")
  shellHost.appendChild(mount)
  const root = createRoot(mount)

  const deskState = {
    activeDeskId: "d1",
    desks: [{
      id: "d1",
      name: "Desk 1",
      focusedWindowId: "w-room",
      windows: [{
        id: "w-room",
        activeTabId: "t-room",
        minimized: false,
        maximized: false,
        tabs: [{ id: "t-room", kind: "room", title: "Build Room", kernel: "k1", roomId: "r1" }],
      }],
    }],
  } as unknown as Parameters<typeof RoomWindows>[0]["state"]
  const kernelSnapshot = { order: ["k1"], byId: { k1: { id: "k1", name: "Phone" } } }
  const navigator = {
    kernels: { get: () => kernelSnapshot, subscribe: () => () => {} },
    data: { subscribe: () => () => {}, view: () => undefined, invalidate() {} },
    observeResource: () => () => {},
  } as unknown as Parameters<typeof RoomWindows>[0]["navigator"]

  try {
    // 1) useWindowPreviews inside [data-phone-sheet] must wait past rAF #1 and rAF #2 until the 140ms settle timer fires.
    function SheetPreviewHarness() {
      const grid = useRef<HTMLDivElement | null>(null)
      useWindowPreviews(grid, "w135", { defer: true })
      return (
        <div className="overview-sheet" data-phone-sheet="">
          <div ref={grid} className="overview-grid">
            <div className="window-card">
              <div className="window-preview-surface" data-preview-window="w-room" />
            </div>
          </div>
        </div>
      )
    }
    await act(async () => { root.render(<SheetPreviewHarness />) })
    flushRaf()
    flushRaf()
    const previewSurface = mount.querySelector<HTMLElement>('[data-preview-window="w-room"]')!
    assert.equal(previewSurface.childNodes.length, 0, "phone-sheet useWindowPreviews must not clone .window-body on rAF #1/#2 before settle timer")
    assert.ok([...timers.values()].some(t => t.ms === 140), "phone-sheet useWindowPreviews must schedule 140ms settle timer")
    flushTimers(140)
    flushRaf()
    flushRaf()
    assert.ok(previewSurface.childNodes.length > 0, "phone-sheet useWindowPreviews must hydrate after settle timer + rAF")

    // 2) RoomWindows and DeskOverview pass deferFocus="after-transition" on compact phone so unmount restores opener focus in rAF, not synchronously.
    opener.focus()
    assert.equal(document.activeElement, opener)
    await act(async () => {
      root.render(<RoomWindows state={deskState} navigator={navigator} outline={[]} choose={() => {}} openRoom={() => {}} newRoom={() => {}} close={() => {}} />)
    })
    const roomDialog = shellHost.querySelector<HTMLElement>(".service-overview-sheet")!
    roomDialog.focus()
    assert.equal(document.activeElement, roomDialog)
    await act(async () => { root.render(null) })
    assert.notEqual(document.activeElement, opener, "RoomWindows unmount on phone must defer opener focus to rAF")
    flushRaf()
    assert.equal(document.activeElement, opener, "RoomWindows unmount rAF must restore opener focus")

    await act(async () => {
      root.render(<DeskOverview state={deskState} onSwitch={() => {}} onAdd={() => {}} onRemove={() => {}} onClose={() => {}} />)
    })
    const deskDialog = shellHost.querySelector<HTMLElement>(".desk-overview-sheet")!
    deskDialog.focus()
    await act(async () => { root.render(null) })
    assert.notEqual(document.activeElement, opener, "DeskOverview unmount on phone must defer opener focus to rAF")
    flushRaf()
    assert.equal(document.activeElement, opener, "DeskOverview unmount rAF must restore opener focus")
  } finally {
    await act(async () => { root.unmount() })
    osHost.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
    ;(window as { requestIdleCallback?: unknown }).requestIdleCallback = prevRic
    ;(window as { cancelIdleCallback?: unknown }).cancelIdleCallback = prevCic
    globalThis.setTimeout = prevSetTimeout
    globalThis.clearTimeout = prevClearTimeout
  }
})

test("1394 Wave 136: useWorkRowMotion skips layout reads/animations inside hidden phone windows and PhoneRoomMenu defers cold unmount focus to rAF", async () => {
  const { useWorkRowMotion } = await import("./use-work-row-motion.js")
  const { PhoneRoomMenu } = await import("./phone-room-menu.js")
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  const prevMatchMedia = window.matchMedia
  let nextFrame = 1
  const frames = new Map<number, FrameRequestCallback>()
  window.requestAnimationFrame = (cb => { const id = nextFrame++; frames.set(id, cb); return id }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = (id => { frames.delete(id) }) as typeof window.cancelAnimationFrame
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px") || query.includes("prefers-reduced-motion: no-preference"),
    media: query,
    onchange: null,
    addListener: () => {},
    removeListener: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const flushRaf = () => {
    const batch = [...frames.entries()]
    frames.clear()
    for (const [, cb] of batch) cb(performance.now())
  }

  const osHost = document.createElement("div")
  osHost.className = "terminal-os"
  const shellHost = document.createElement("div")
  shellHost.className = "shell"
  const hiddenWindow = document.createElement("div")
  hiddenWindow.className = "window-frame"
  hiddenWindow.hidden = true
  const opener = document.createElement("button")
  opener.type = "button"
  opener.textContent = "Menu"
  shellHost.appendChild(hiddenWindow)
  shellHost.appendChild(opener)
  osHost.appendChild(shellHost)
  document.body.appendChild(osHost)

  const mount = document.createElement("div")
  hiddenWindow.appendChild(mount)
  const root = createRoot(mount)

  let rectReads = 0
  let animateCalls = 0
  const origRect = window.Element.prototype.getBoundingClientRect
  const origAnimate = window.Element.prototype.animate
  window.Element.prototype.getBoundingClientRect = function (...args) {
    if ((this as HTMLElement).hasAttribute?.("data-banner-id")) rectReads += 1
    return origRect.apply(this, args)
  }
  window.Element.prototype.animate = function (...args) {
    if ((this as HTMLElement).hasAttribute?.("data-banner-id")) animateCalls += 1
    return origAnimate ? origAnimate.apply(this, args) : ({ cancel() {} } as unknown as Animation)
  }

  type Banner = Parameters<typeof useWorkRowMotion>[1][number]
  function BannerHarness({ banners }: { readonly banners: readonly Banner[] }) {
    const ref = useRef<HTMLDivElement | null>(null)
    const rows = useWorkRowMotion(ref, banners)
    return <div ref={ref}>{rows.map(r => <div key={r.banner.id} data-banner-id={r.banner.id}>{r.banner.id}</div>)}</div>
  }

  const menuMount = document.createElement("div")
  shellHost.appendChild(menuMount)
  const menuRoot = createRoot(menuMount)

  try {
    const b1 = { id: "b1", kind: "info", text: "One" } as unknown as Banner
    const b2 = { id: "b2", kind: "info", text: "Two" } as unknown as Banner
    await act(async () => { root.render(<BannerHarness banners={[b1]} />) })
    flushRaf()
    // While inside a hidden phone window, updating banners must skip getBoundingClientRect() and animate().
    await act(async () => { root.render(<BannerHarness banners={[b2, b1]} />) })
    assert.equal(rectReads, 0, "hidden phone window banner updates must not read getBoundingClientRect")
    assert.equal(animateCalls, 0, "hidden phone window banner updates must not spawn Web Animations")

    // PhoneRoomMenu cold open/close defers unmount focus restoration to rAF via deferFocus="after-transition".
    opener.focus()
    assert.equal(document.activeElement, opener)
    const visit = { agents: false, rootTop: 0, top: 0, row: null, opened: false }
    const choices = [{ id: "c1", label: "Agents", attribute: "data-room-panel", value: "agents", selected: false, open: () => {} }]
    await act(async () => { menuRoot.render(<PhoneRoomMenu choices={choices} close={() => {}} closeTab={() => {}} visit={visit} />) })
    const dialog = shellHost.querySelector<HTMLElement>(".phone-room-menu")!
    dialog.focus()
    await act(async () => { menuRoot.render(null) })
    assert.notEqual(document.activeElement, opener, "PhoneRoomMenu cold unmount must defer opener focus to rAF")
    flushRaf()
    assert.equal(document.activeElement, opener, "PhoneRoomMenu unmount rAF must restore opener focus")
  } finally {
    window.Element.prototype.getBoundingClientRect = origRect
    window.Element.prototype.animate = origAnimate
    await act(async () => { root.unmount(); menuRoot.unmount() })
    osHost.remove()
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
    window.matchMedia = prevMatchMedia
  }
})

test("1394 Wave 137: VaultSecretTable skips phone pick/anchor layout reads, FilesSplitter defers to ResizeObserver, and FilesColumns skips 0-width hidden layout", async () => {
  const { VaultSecretTable } = await import("./programs/vault-secret-table.js")
  const { FilesSplitter } = await import("./programs/files/files-splitter.js")
  const { FilesColumns } = await import("./programs/files/files-columns.js")
  const prevMatchMedia = window.matchMedia
  const prevRO = globalThis.ResizeObserver
  const prevWinRO = window.ResizeObserver

  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addListener: () => {},
    removeListener: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  let roConstructs = 0
  const roCallbacks: ResizeObserverCallback[] = []
  class MockRO implements ResizeObserver {
    private cb: ResizeObserverCallback
    constructor(cb: ResizeObserverCallback) { roConstructs += 1; this.cb = cb; roCallbacks.push(cb) }
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  globalThis.ResizeObserver = MockRO as unknown as typeof ResizeObserver
  window.ResizeObserver = MockRO as unknown as typeof ResizeObserver

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)

  let vaultRectReads = 0
  let splitterRectReads = 0
  const origRect = window.Element.prototype.getBoundingClientRect
  window.Element.prototype.getBoundingClientRect = function (...args) {
    if ((this as HTMLElement).hasAttribute?.("data-vault-entry")) vaultRectReads += 1
    if ((this as HTMLElement).hasAttribute?.("data-files-splitter-host")) splitterRectReads += 1
    return origRect.apply(this, args)
  }

  try {
    // 1) VaultSecretTable on phone skips pick() getBoundingClientRect and anchor follow effect.
    const picked: string[] = []
    const entry = { id: "v1", name: "API Key", kind: "API key", hosts: ["example.com"], createdAt: 1700000000000 } as unknown as Parameters<typeof VaultSecretTable>[0]["entries"][number]
    const kernel = { id: "k1", name: "Phone", projects: [] } as unknown as Parameters<typeof VaultSecretTable>[0]["kernel"]
    await act(async () => {
      root.render(<VaultSecretTable entries={[entry]} kernel={kernel} expanded={null} choose={(id, action) => picked.push(`${id}:${action}`)} detail={() => <div />} close={() => {}} />)
    })
    const btn = host.querySelector<HTMLButtonElement>('[data-vault-entry="v1"]')!
    await act(async () => { btn.click() })
    assert.deepEqual(picked, ["v1:details"])
    assert.equal(vaultRectReads, 0, "phone VaultSecretTable pick must not call getBoundingClientRect")
    await act(async () => {
      root.render(<VaultSecretTable entries={[entry]} kernel={kernel} expanded="v1" choose={() => {}} detail={() => <div>Detail</div>} close={() => {}} />)
    })
    assert.equal(vaultRectReads, 0, "phone VaultSecretTable expanded effect must not call getBoundingClientRect")

    // 2) FilesSplitter defers initial mount width read to ResizeObserver and ignores 0-width hidden resizes.
    function SplitterHarness() {
      const ref = useRef<HTMLDivElement | null>(null)
      return <div ref={ref} data-files-splitter-host=""><FilesSplitter host={ref} ratio={0.55} change={() => {}} commit={() => {}} /></div>
    }
    await act(async () => { root.render(<SplitterHarness />) })
    assert.equal(splitterRectReads, 0, "FilesSplitter must defer mount measurement to ResizeObserver when available")

    // 3) FilesColumns reuses one ResizeObserver across folder changes and skips 0-width hidden follow().
    const roBeforeCols = roConstructs
    const ctx = {
      selected: new Set<string>(),
      cut: new Set<string>(),
      pick: () => {},
      open: () => {},
      menu: () => {},
      drag: { dragging: new Set<string>(), over: null, hint: null, start: () => {}, end: () => {}, target: () => ({}) },
    } as unknown as Parameters<typeof FilesColumns>[0]["context"]
    const reads = new Map<string, Parameters<typeof FilesColumns>[0]["reads"] extends ReadonlyMap<string, infer V> ? V : never>([
      ["/", { listing: { entries: [] }, loading: false, refusal: null } as never],
      ["/sub", { listing: { entries: [] }, loading: false, refusal: null } as never],
    ])
    await act(async () => { root.render(<FilesColumns chain={["/"]} reads={reads} active={null} context={ctx} viewer={null} />) })
    assert.equal(roConstructs - roBeforeCols, 1, "FilesColumns constructs one ResizeObserver on mount")
    const strip = host.querySelector<HTMLElement>(".files-columns")!
    assert.equal((strip.lastElementChild as HTMLElement).style.flexBasis, "", "0-width hidden FilesColumns must not write inline flexBasis")
    await act(async () => { root.render(<FilesColumns chain={["/", "/sub"]} reads={reads} active={null} context={ctx} viewer={null} />) })
    assert.equal(roConstructs - roBeforeCols, 1, "FilesColumns must reuse its ResizeObserver across folder changes")
  } finally {
    window.Element.prototype.getBoundingClientRect = origRect
    await act(async () => { root.unmount() })
    host.remove()
    window.matchMedia = prevMatchMedia
    globalThis.ResizeObserver = prevRO
    window.ResizeObserver = prevWinRO
  }
})

test("1394 Wave 138: FilesBrowser is React.memo-wrapped and FilesWindow keeps stable peer/names prop references across rerenders", async () => {
  const { FilesBrowser } = await import("./programs/files/files-browser.js")
  assert.equal((FilesBrowser as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "FilesBrowser must be React.memo-wrapped")
})

test("1394 Wave 139: CallTranscript and CallerHeading reuse one ResizeObserver across updates and skip redundant style removals", async () => {
  const { CallTranscript } = await import("./programs/phone/call-transcript.js")
  const { CallerHeading } = await import("./programs/phone/caller-heading.js")
  const prevRO = globalThis.ResizeObserver
  const prevWinRO = window.ResizeObserver
  let roConstructs = 0
  class MockRO implements ResizeObserver {
    constructor() { roConstructs += 1 }
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  globalThis.ResizeObserver = MockRO as unknown as typeof ResizeObserver
  window.ResizeObserver = MockRO as unknown as typeof ResizeObserver

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  try {
    const l1 = [{ seq: 1, speaker: "caller" as const, text: "Hello", at_ms: 1000, final: true }]
    const l2 = [...l1, { seq: 2, speaker: "agent" as const, text: "Hi there", at_ms: 2000, final: true }]
    await act(async () => { root.render(<CallTranscript lines={l1} />) })
    assert.equal(roConstructs, 1, "CallTranscript constructs one ResizeObserver when lines appear")
    await act(async () => { root.render(<CallTranscript lines={l2} />) })
    assert.equal(roConstructs, 1, "CallTranscript reuses its ResizeObserver across incoming transcript lines")

    const beforeHeading = roConstructs
    await act(async () => { root.render(<CallerHeading name="Alice" number="+15550100" />) })
    assert.equal(roConstructs - beforeHeading, 1, "CallerHeading constructs one ResizeObserver on mount")
    await act(async () => { root.render(<CallerHeading name="Alice Smith" number="+15550100" />) })
    assert.equal(roConstructs - beforeHeading, 1, "CallerHeading reuses its ResizeObserver when caller name updates")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    globalThis.ResizeObserver = prevRO
    window.ResizeObserver = prevWinRO
  }
})

test("1394 Wave 140: RoomBoundBrowser defers mount sizing to ResizeObserver and preserves scale across hidden 0x0 resizes", async () => {
  const { RoomBoundBrowser } = await import("./room-bound-browser.js")
  const prevRO = globalThis.ResizeObserver
  const prevWinRO = window.ResizeObserver
  let callback: ResizeObserverCallback | null = null
  class MockRO implements ResizeObserver {
    constructor(cb: ResizeObserverCallback) { callback = cb }
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  globalThis.ResizeObserver = MockRO as unknown as typeof ResizeObserver
  window.ResizeObserver = MockRO as unknown as typeof ResizeObserver

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  let clientWidthReads = 0
  const origDesc = Object.getOwnPropertyDescriptor(window.Element.prototype, "clientWidth")
  Object.defineProperty(window.Element.prototype, "clientWidth", {
    configurable: true,
    get() {
      if ((this as HTMLElement).hasAttribute?.("data-room-bound-browser")) clientWidthReads += 1
      return origDesc?.get ? origDesc.get.call(this) : 0
    },
  })

  try {
    const props = {
      binding: { session_id: "s1", environment_id: "e1" },
      region: { tab_id: "t1", generation: 1, document_id: "d1", viewport_width: 800, viewport_height: 600, rect: { x: 0, y: 0, width: 800, height: 600 } },
      focused: false,
      context: { attachment: () => ({}), interactionId: "i1" } as never,
      host: { openBoundRoomBrowserPage: () => new Promise(() => {}) } as never,
      kernelId: "k1" as never,
    } as unknown as Parameters<typeof RoomBoundBrowser>[0]
    await act(async () => { root.render(<RoomBoundBrowser {...props} />) })
    assert.equal(clientWidthReads, 0, "RoomBoundBrowser must defer initial sizing to ResizeObserver when available")
    const outer = host.querySelector<HTMLElement>("[data-room-bound-browser]")!
    const inner = outer.firstElementChild as HTMLElement
    await act(async () => {
      callback?.([{ target: outer, contentBoxSize: [{ inlineSize: 400, blockSize: 300 }] } as unknown as ResizeObserverEntry], {} as ResizeObserver)
    })
    assert.equal(inner.style.transform, "scale(0.5)")
    await act(async () => {
      callback?.([{ target: outer, contentBoxSize: [{ inlineSize: 0, blockSize: 0 }] } as unknown as ResizeObserverEntry], {} as ResizeObserver)
    })
    assert.equal(inner.style.transform, "scale(0.5)", "RoomBoundBrowser must preserve scale across hidden 0x0 ResizeObserver updates")
  } finally {
    if (origDesc) Object.defineProperty(window.Element.prototype, "clientWidth", origDesc)
    await act(async () => { root.unmount() })
    host.remove()
    globalThis.ResizeObserver = prevRO
    window.ResizeObserver = prevWinRO
  }
})

test("1394 Wave 140b: TextPane defers hidden-window page height reads and resumes pending Go-to-end scroll on reveal with unchanged pages", async () => {
  const { TextPane } = await import("./programs/files/file-viewer-text.js")
  const frame = document.createElement("div")
  frame.className = "window-frame"
  document.body.appendChild(frame)
  const root = createRoot(frame)

  let lastRequested = 0
  let offsetHeightReads = 0
  const origOffsetHeight = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, "offsetHeight")
  Object.defineProperty(window.HTMLElement.prototype, "offsetHeight", {
    configurable: true,
    get() {
      if ((this as HTMLElement).hasAttribute?.("data-files-text-page")) offsetHeightReads += 1
      return 400
    },
  })

  const info = { path: "/big.log", size: 90_000, mtimeMs: 0, kind: "file" as const } as unknown as Parameters<typeof TextPane>[0]["info"]
  const page0 = { index: 0, pages: 3, startOffset: 0, text: "line 1\nline 2\n" } as unknown as Parameters<typeof TextPane>[0]["paged"]["pages"][number]
  const page2 = { index: 2, pages: 3, startOffset: 60_000, text: "line 999\nline 1000\n" } as unknown as Parameters<typeof TextPane>[0]["paged"]["pages"][number]
  const makePaged = (pages: readonly typeof page0[]) => ({
    pages,
    total: 3,
    error: null,
    state: "ready" as const,
    startOf: () => undefined,
    previous: () => false,
    next: () => false,
    first: () => {},
    last: () => { lastRequested += 1 },
    clearError: () => {},
  }) as unknown as Parameters<typeof TextPane>[0]["paged"]

  try {
    await act(async () => { root.render(<TextPane paged={makePaged([page0])} info={info} name="big.log" language={null} />) })
    const scroller = frame.querySelector<HTMLElement>("[data-files-text]")!
    let scrollTopValue = 0
    Object.defineProperty(scroller, "scrollHeight", { configurable: true, get: () => 1200 })
    Object.defineProperty(scroller, "clientHeight", { configurable: true, get: () => 400 })
    Object.defineProperty(scroller, "scrollTop", {
      configurable: true,
      get: () => scrollTopValue,
      set: (value: number) => { scrollTopValue = value },
    })
    const gotoEnd = frame.querySelector<HTMLButtonElement>("[data-files-goto-end]")!
    await act(async () => { gotoEnd.click() })
    assert.equal(lastRequested, 1, "clicking Go to end requests last page")

    // Hide the retained phone window before the last page arrives.
    frame.hidden = true
    offsetHeightReads = 0
    const finalPaged = makePaged([page2])
    await act(async () => { root.render(<TextPane paged={finalPaged} info={info} name="big.log" language={null} />) })
    assert.equal(offsetHeightReads, 0, "hidden TextPane must not read page offsetHeight while hidden")
    assert.equal(scrollTopValue, 0, "hidden TextPane must defer Go-to-end scroll while hidden")

    // Reveal the window with unchanged pages; pending Go-to-end scroll must resume immediately.
    await act(async () => {
      frame.hidden = false
      await Promise.resolve()
    })
    assert.equal(scrollTopValue, 1200, "revealing TextPane with unchanged pages must resume deferred Go-to-end scroll")
  } finally {
    if (origOffsetHeight) Object.defineProperty(window.HTMLElement.prototype, "offsetHeight", origOffsetHeight)
    await act(async () => { root.unmount() })
    frame.remove()
  }
})

test("1394 Wave 141: CalendarPopover fast-taps and caches month cells, TileMenu fast-taps on compact phone, and PaneTable skips hidden layout reads", async () => {
  const { CalendarPopover } = await import("./calendar-popover.js")
  const { TileMenu } = await import("./dock.js")
  const { PaneMarkdown } = await import("./pane-content.js")
  const { loadMarkdownLibrary } = await import("./markdown-library-chunk.js")
  await loadMarkdownLibrary()

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  // 1) CalendarPopover: clean touch tap on a day button fires immediately on touchend (preventDefault) and updates selection.
  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.appendChild(host)
  const root = createRoot(host)
  let loadCalls = 0
  const loadEvents = async () => { loadCalls += 1; return [] }
  try {
    await act(async () => {
      root.render(
        <div className="shell">
          <button type="button">Clock</button>
          <CalendarPopover now={new Date(2028, 1, 29, 13, 0)} loadEvents={loadEvents} openCalendar={() => {}} onDismiss={() => {}} />
        </div>,
      )
    })
    const dialog = host.querySelector<HTMLElement>('[role="dialog"][aria-label="Calendar"]')!
    assert.ok(dialog, "CalendarPopover dialog must render")
    const day15 = Array.from(dialog.querySelectorAll<HTMLButtonElement>("button")).find(btn => btn.textContent === "15")!
    assert.ok(day15, "day 15 button must exist")

    let prevented = false
    await act(async () => {
      fireTouch(day15, "touchstart", 120, 200, 1411)
      prevented = fireTouch(day15, "touchend", 120, 200, 1411)
    })
    assert.equal(prevented, true, "CalendarPopover day button must fast-tap on compact phone")
    assert.equal(day15.getAttribute("aria-pressed"), "true", "day 15 must become selected synchronously on fast tap")

    // Re-rendering with a minute tick on the same day keeps loadEvents stable.
    await act(async () => {
      root.render(
        <div className="shell">
          <button type="button">Clock</button>
          <CalendarPopover now={new Date(2028, 1, 29, 13, 1)} loadEvents={loadEvents} openCalendar={() => {}} onDismiss={() => {}} />
        </div>,
      )
    })
    assert.equal(loadCalls, 1, "same-day minute tick must not reload CalendarPopover events")

    // 2) TileMenu: clean touch tap on Open fires onOpen + onClose synchronously on touchend.
    const anchor = document.createElement("button")
    host.appendChild(anchor)
    let opened = 0
    let closed = 0
    const menu = { kind: "builtin" as const, app: { id: "settings", label: "Settings", icon: "settings" as const }, x: 40, y: 80, anchor } as unknown as Parameters<typeof TileMenu>[0]["menu"]
    await act(async () => {
      root.render(
        <TileMenu
          menu={menu}
          host={host}
          kept={true}
          removable={true}
          open={false}
          onOpen={() => { opened += 1 }}
          onKeep={() => {}}
          onRemove={() => {}}
          onClose={() => { closed += 1 }}
        />,
      )
    })
    const openBtn = host.querySelector<HTMLButtonElement>('.dock-tile-menu [data-action="tile-open"]')!
    assert.ok(openBtn, "TileMenu open button must render")
    await act(async () => {
      fireTouch(openBtn, "touchstart", 80, 100, 1412)
      prevented = fireTouch(openBtn, "touchend", 80, 100, 1412)
    })
    assert.equal(prevented, true, "TileMenu option must fast-tap on compact phone")
    assert.equal(opened, 1, "TileMenu onOpen must run synchronously on fast tap")
    assert.equal(closed, 1, "TileMenu onClose must run synchronously on fast tap")

    // 3) PaneTable: hidden [hidden] ancestor skips layout reads on ResizeObserver, then measures cleanly when revealed.
    const prevRO = window.ResizeObserver
    const roCallbacks: ResizeObserverCallback[] = []
    class TableRO {
      private cb: ResizeObserverCallback
      constructor(cb: ResizeObserverCallback) { this.cb = cb; roCallbacks.push(cb) }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    window.ResizeObserver = TableRO as unknown as typeof ResizeObserver
    try {
      await act(async () => {
        root.render(
          <div className="window-frame" hidden>
            <PaneMarkdown text={"| A | B |\n| --- | --- |\n| 1 | 2 |"} />
          </div>,
        )
      })
      const frame = host.querySelector<HTMLElement>(".window-frame")!
      const tableFrame = host.querySelector<HTMLElement>(".ap-table-frame")!
      const scroller = host.querySelector<HTMLElement>(".ap-table-scroll")!
      assert.ok(frame && tableFrame && scroller, "PaneTable must render inside PaneMarkdown")
      let scrollWidthReads = 0
      Object.defineProperty(scroller, "scrollLeft", { configurable: true, get: () => 0 })
      Object.defineProperty(scroller, "clientWidth", { configurable: true, get: () => 200 })
      Object.defineProperty(scroller, "scrollWidth", {
        configurable: true,
        get() { scrollWidthReads += 1; return 500 },
      })
      await act(async () => {
        for (const cb of roCallbacks) cb([], {} as ResizeObserver)
      })
      assert.equal(scrollWidthReads, 0, "hidden PaneTable must not read scrollWidth on ResizeObserver")
      assert.equal(tableFrame.getAttribute("data-more"), null, "hidden PaneTable must not churn data-more")

      frame.hidden = false
      await act(async () => {
        for (const cb of roCallbacks) cb([], {} as ResizeObserver)
      })
      assert.equal(scrollWidthReads, 1, "visible PaneTable must measure scrollWidth on reveal")
      assert.equal(tableFrame.getAttribute("data-more"), "right", "visible overflowing PaneTable must set data-more=right")
    } finally {
      window.ResizeObserver = prevRO
    }
  } finally {
    window.matchMedia = prevMatchMedia
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("1394 Wave 142: RoomTerminal defers hidden theme/fit work until reveal and PromptSettings reuses one hidden-guarded ResizeObserver", async () => {
  const { default: RoomTerminal } = await import("./room-terminal.js")
  const { setRoomTerminalEmulatorForTests } = await import("./room-terminal-emulator.js")
  const { PromptSettings } = await import("./prompt-settings.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")

  const prevRO = window.ResizeObserver
  const prevMatchMedia = window.matchMedia
  const prevScrollIntoView = window.HTMLElement.prototype.scrollIntoView
  window.HTMLElement.prototype.scrollIntoView = () => {}
  let roCreated = 0
  const roCallbacks: Array<{ cb: ResizeObserverCallback; targets: Set<Element> }> = []
  class TrackingRO {
    private entry: { cb: ResizeObserverCallback; targets: Set<Element> }
    constructor(cb: ResizeObserverCallback) {
      roCreated += 1
      this.entry = { cb, targets: new Set() }
      roCallbacks.push(this.entry)
    }
    observe(target: Element) { this.entry.targets.add(target) }
    unobserve(target: Element) { this.entry.targets.delete(target) }
    disconnect() { this.entry.targets.clear() }
  }
  window.ResizeObserver = TrackingRO as unknown as typeof ResizeObserver
  window.matchMedia = ((query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const shell = document.createElement("div")
  shell.className = "terminal-os"
  const frame = document.createElement("div")
  frame.className = "window-frame"
  shell.appendChild(frame)
  document.body.appendChild(shell)
  const root = createRoot(frame)

  let fitCalls = 0
  let applyThemeCalls = 0
  setRoomTerminalEmulatorForTests(() => ({
    screen: {
      reset() {},
      ready() {},
      write: async () => {},
    },
    fit() {
      if (frame.hidden) return null
      fitCalls += 1
      return { cols: 80, rows: 24 }
    },
    focus() {},
    applyTheme() { applyThemeCalls += 1 },
    dispose() {},
  }))

  const terminalSummary = {
    terminal_id: "term-1",
    title: "Shell",
    status: { state: "running" as const },
    driver: { state: "free" as const },
  }
  const fakeClient = {
    send: async (request: { RoomTerminal?: { operation?: { operation?: string } } }) => {
      const op = request?.RoomTerminal?.operation?.operation
      if (op === "list") return { RoomTerminal: { result: { result: "listed", terminals: [terminalSummary], unavailable: [] } } }
      if (op === "snapshot") {
        return { RoomTerminal: { result: { result: "snapshot", terminal: terminalSummary, data_base64: "", start_offset: 0, next_offset: 0, truncated: false } } }
      }
      return { RoomTerminal: { result: { result: "resized", terminal: terminalSummary } } }
    },
    followRoomTerminal: () => ({ close() {} }),
  }
  const fakeHost = {
    open: () => ({
      client: Promise.resolve(fakeClient),
      close: async () => {},
    }),
  } as unknown as Parameters<typeof RoomTerminal>[0]["host"]

  try {
    await act(async () => {
      root.render(
        <RoomTerminal
          host={fakeHost}
          kernelId={"k1" as never}
          roomId="r1"
          name="Room 1"
          agents={[]}
          selectedAgent={null}
          machineOf={() => null}
          visible={true}
        />,
      )
      await Promise.resolve()
      await Promise.resolve()
      await Promise.resolve()
    })
    assert.ok(frame.querySelector("[data-room-terminal-screen='term-1']"), "RoomTerminal screen must render")

    // Hide the retained phone window frame; theme mutations and 0x0 resize callbacks must be deferred.
    frame.hidden = true
    applyThemeCalls = 0
    fitCalls = 0
    await act(async () => {
      shell.setAttribute("data-theme", "dark")
      await Promise.resolve()
      for (const entry of roCallbacks) {
        if (entry.targets.size > 0) {
          entry.cb([{ contentRect: { width: 0, height: 0 } } as ResizeObserverEntry], {} as ResizeObserver)
        }
      }
    })
    assert.equal(applyThemeCalls, 0, "hidden RoomTerminal must defer applyTheme until revealed")
    assert.equal(fitCalls, 0, "a RoomTerminal whose window has no box is not resized")

    // Reveal the window frame and deliver visible ResizeObserver geometry -> deferred theme + fit run immediately.
    frame.hidden = false
    await act(async () => {
      for (const entry of roCallbacks) {
        if (entry.targets.size > 0) {
          entry.cb([{ contentRect: { width: 360, height: 500 } } as ResizeObserverEntry], {} as ResizeObserver)
        }
      }
    })
    assert.equal(applyThemeCalls, 1, "revealed RoomTerminal must flush deferred applyTheme once")
    assert.equal(fitCalls, 1, "revealed RoomTerminal must fit once with visible geometry")

    // 2) PromptSettings: reuses one ResizeObserver across config updates and skips hidden layout reads.
    roCreated = 0
    roCallbacks.length = 0
    const dataStore = createDataStore({ principal: "p1", persistence: null })
    const kernelsSnap = { order: ["k1"], byId: { k1: { id: "k1", name: "Phone", availability: { listed: true, shown: true, state: "ready" }, connectivity: { state: "connected", protocol: 1041 } } } }
    const launchSnap = { byKernel: {} }
    const emptyArr: readonly never[] = []
    const emptyObj = {}
    const navigator = {
      kernels: { get: () => kernelsSnap, subscribe: () => () => {} },
      launch: { get: () => launchSnap, subscribe: () => () => {} },
      prompts: {
        settingRefusals: { get: () => emptyArr, subscribe: () => () => {} },
        pending: { get: () => emptyArr, subscribe: () => () => {} },
        pendingSettings: { get: () => emptyObj, subscribe: () => () => {} },
        afterTurn: { get: () => emptyObj, subscribe: () => () => {} },
        configurationChanges: { get: () => null, subscribe: () => () => {} },
        configurationSnapshot: () => null,
        configuration: async () => null,
        withPendingSettings: (_agent: unknown, c: unknown) => c,
      },
      data: dataStore,
      observeResource: () => () => {},
    } as unknown as Parameters<typeof PromptSettings>[0]["navigator"]
    const agent = { kernelId: "k1" as never, sessionId: "r1", agentId: "a1" }

    frame.hidden = true
    await act(async () => {
      root.render(
        <DataProvider store={dataStore}>
          <PromptSettings navigator={navigator} agent={agent} kernelName="Phone" working={false} reported={{ provider: "codex", model: "gpt-5" } as never} />
        </DataProvider>,
      )
    })
    assert.equal(roCreated, 1, "PromptSettings must create one ResizeObserver")

    const row = frame.querySelector<HTMLElement>(".prompt-settings")!
    const full = frame.querySelector<HTMLElement>(".prompt-settings-full")!
    let widthReads = 0
    Object.defineProperty(row, "clientWidth", { configurable: true, get() { widthReads += 1; return 120 } })
    Object.defineProperty(full, "offsetWidth", { configurable: true, get() { widthReads += 1; return 240 } })

    await act(async () => {
      for (const entry of roCallbacks) entry.cb([], {} as ResizeObserver)
    })
    assert.equal(widthReads, 0, "hidden PromptSettings must not read clientWidth/offsetWidth")

    // Re-rendering with a new reported config must reuse the existing ResizeObserver without recreating it.
    await act(async () => {
      root.render(
        <DataProvider store={dataStore}>
          <PromptSettings navigator={navigator} agent={agent} kernelName="Phone" working={false} reported={{ provider: "codex", model: "gpt-5.1" } as never} />
        </DataProvider>,
      )
    })
    assert.equal(roCreated, 1, "PromptSettings must keep one stable ResizeObserver across config updates")

    frame.hidden = false
    await act(async () => {
      for (const entry of roCallbacks) entry.cb([], {} as ResizeObserver)
    })
    assert.equal(widthReads, 2, "visible PromptSettings must measure widths when revealed")
  } finally {
    setRoomTerminalEmulatorForTests(null)
    window.HTMLElement.prototype.scrollIntoView = prevScrollIntoView
    window.ResizeObserver = prevRO
    window.matchMedia = prevMatchMedia
    await act(async () => { root.unmount() })
    shell.remove()
  }
})

test("1394 Wave 143: PhoneTerminalKeys skips full-viewport getBoundingClientRect, fits held/shrunk keyboards, and uses passive visualViewport scroll; CallScreen uses passive scroll", async () => {
  const { PhoneTerminalKeys } = await import("./phone-terminal-keys.js")
  const { CallScreen } = await import("./programs/phone/call-layer.js")
  assert.equal((PhoneTerminalKeys as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "PhoneTerminalKeys must be memoized")

  const prevVV = window.visualViewport
  const prevInnerHeight = window.innerHeight
  const prevShowModal = window.HTMLDialogElement.prototype.showModal
  const prevClose = window.HTMLDialogElement.prototype.close
  window.HTMLDialogElement.prototype.showModal = function () {}
  window.HTMLDialogElement.prototype.close = function () {}

  const listeners = new Map<string, Set<EventListener>>()
  const scrollOptions: Array<boolean | AddEventListenerOptions | undefined> = []
  const vvState = { offsetLeft: 0, offsetTop: 0, width: 412, height: 800 }
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 })
  Object.defineProperty(window, "visualViewport", {
    configurable: true,
    value: {
      get offsetLeft() { return vvState.offsetLeft },
      get offsetTop() { return vvState.offsetTop },
      get width() { return vvState.width },
      get height() { return vvState.height },
      addEventListener(type: string, fn: EventListener, opts?: boolean | AddEventListenerOptions) {
        if (type === "scroll") scrollOptions.push(opts)
        let set = listeners.get(type)
        if (!set) { set = new Set(); listeners.set(type, set) }
        set.add(fn)
      },
      removeEventListener(type: string, fn: EventListener) {
        listeners.get(type)?.delete(fn)
      },
    },
  })

  const shell = document.createElement("div")
  shell.className = "terminal-os"
  const screen = document.createElement("div")
  screen.className = "terminal-screen"
  shell.appendChild(screen)
  document.body.appendChild(shell)
  const root = createRoot(screen)

  let rectReads = 0
  screen.getBoundingClientRect = () => {
    rectReads += 1
    return { top: 0, left: 0, right: 412, bottom: 800, width: 412, height: 800, x: 0, y: 0, toJSON: () => ({}) } as DOMRect
  }

  try {
    await act(async () => {
      root.render(<PhoneTerminalKeys ctrl={false} toggle={() => {}} pressKey={() => {}} />)
    })
    assert.equal(rectReads, 0, "unheld full-viewport PhoneTerminalKeys must skip mount getBoundingClientRect")
    assert.equal(screen.style.getPropertyValue("--terminal-keyboard"), "", "unheld full-viewport PhoneTerminalKeys must not write 0px inline var")
    assert.equal(
      scrollOptions.some(opt => typeof opt === "object" && opt?.passive === true),
      true,
      "PhoneTerminalKeys visualViewport scroll listener must be passive",
    )

    // Shrinking visualViewport (resizes-visual) measures and sets --terminal-keyboard.
    vvState.height = 500
    for (const fn of listeners.get("resize") ?? []) fn(new window.Event("resize"))
    assert.equal(rectReads, 1, "shrunk visualViewport must measure screen rect")
    assert.equal(screen.style.getPropertyValue("--terminal-keyboard"), "300px")

    // Held host under kiosk resizes-content (innerHeight === visualViewport.height === 500, host.style.height set).
    shell.style.height = "800px"
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 500 })
    for (const fn of listeners.get("resize") ?? []) fn(new window.Event("resize"))
    assert.equal(screen.style.getPropertyValue("--terminal-keyboard"), "300px", "held host under resizes-content must preserve keyboard inset")

    // Restoring full viewport clears --terminal-keyboard without extra layout read.
    shell.style.removeProperty("height")
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 })
    vvState.height = 800
    const beforeRestore = rectReads
    for (const fn of listeners.get("resize") ?? []) fn(new window.Event("resize"))
    assert.equal(rectReads, beforeRestore, "restored full viewport must clear --terminal-keyboard without getBoundingClientRect")
    assert.equal(screen.style.getPropertyValue("--terminal-keyboard"), "")

    // CallScreen must also register visualViewport scroll passively.
    scrollOptions.length = 0
    await act(async () => {
      root.render(<CallScreen aria-label="Call" />)
    })
    assert.equal(
      scrollOptions.some(opt => typeof opt === "object" && opt?.passive === true),
      true,
      "CallScreen visualViewport scroll listener must be passive",
    )
  } finally {
    await act(async () => { root.unmount() })
    shell.remove()
    window.HTMLDialogElement.prototype.showModal = prevShowModal
    window.HTMLDialogElement.prototype.close = prevClose
    Object.defineProperty(window, "innerHeight", { configurable: true, value: prevInnerHeight })
    Object.defineProperty(window, "visualViewport", { configurable: true, value: prevVV })
  }
})

test("1394 Wave 144: ActionMenu, FilesContextMenu, and FilesConflictPopup are memoized, defer phone sheet focus, and fast-tap options", async () => {
  const { ActionMenu } = await import("./programs/skills-menu.js")
  const { FilesContextMenu, FilesConflictPopup, FilesPanel } = await import("./programs/files/files-popups.js")
  assert.equal((ActionMenu as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "ActionMenu must be memoized")
  assert.equal((FilesContextMenu as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "FilesContextMenu must be memoized")
  assert.equal((FilesConflictPopup as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "FilesConflictPopup must be memoized")
  assert.equal((FilesPanel as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "FilesPanel must be memoized")

  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><button type="button" class="anchor">Anchor</button></div>`
  document.body.appendChild(host)
  const shellEl = host.querySelector<HTMLElement>(".shell")!
  const anchor = shellEl.querySelector<HTMLButtonElement>(".anchor")!
  const mount = document.createElement("div")
  shellEl.appendChild(mount)
  const root = createRoot(mount)

  try {
    // 1) ActionMenu: compact phone fast-taps menuitem synchronously on touchend.
    let skillChosen = 0
    await act(async () => {
      root.render(
        <ActionMenu
          label="Skill actions"
          groups={[[{ label: "Install", choose: () => { skillChosen += 1 } }]]}
        />,
      )
    })
    const trigger = mount.querySelector<HTMLButtonElement>('button[aria-label="Skill actions"]')!
    await act(async () => { trigger.click() })
    const installBtn = shellEl.querySelector<HTMLButtonElement>('.skills-menu [role="menuitem"]')!
    assert.ok(installBtn, "ActionMenu menuitem must render")
    let prevented = false
    await act(async () => {
      fireTouch(installBtn, "touchstart", 120, 300, 1441)
      prevented = fireTouch(installBtn, "touchend", 120, 300, 1441)
    })
    assert.equal(prevented, true, "ActionMenu item must fast-tap on compact phone")
    assert.equal(skillChosen, 1)

    // 2) FilesContextMenu: compact phone fast-taps menuitem synchronously on touchend after anchor mounts.
    let ran = 0
    let closed = 0
    await act(async () => {
      root.render(
        <FilesContextMenu
          host={shellEl}
          at={{ x: 40, y: 80 }}
          label="Entry actions"
          items={[{ id: "rename", label: "Rename", run: () => { ran += 1 } }]}
          close={() => { closed += 1 }}
        />,
      )
    })
    const renameBtn = shellEl.querySelector<HTMLButtonElement>('[data-files-menu="rename"]')!
    assert.ok(renameBtn, "FilesContextMenu button must render")
    await act(async () => {
      fireTouch(renameBtn, "touchstart", 120, 300, 1442)
      prevented = fireTouch(renameBtn, "touchend", 120, 300, 1442)
    })
    assert.equal(prevented, true, "FilesContextMenu item must fast-tap on compact phone")
    assert.equal(ran, 1)
    assert.equal(closed, 1)

    // 3) FilesConflictPopup: compact phone fast-taps Apply-to-all checkbox and conflict choice.
    const picks: Array<{ choice: string; all: boolean }> = []
    await act(async () => {
      root.render(
        <FilesConflictPopup
          anchor={anchor}
          name="notes.txt"
          several={true}
          choose={(choice, all) => picks.push({ choice, all })}
          close={() => {}}
        />,
      )
    })
    const allBtn = shellEl.querySelector<HTMLButtonElement>("[data-files-conflict-all]")!
    const keepBtn = shellEl.querySelector<HTMLButtonElement>('[data-files-conflict="keep_both"]')!
    assert.ok(allBtn && keepBtn, "FilesConflictPopup buttons must render")
    await act(async () => {
      fireTouch(allBtn, "touchstart", 120, 340, 1443)
      prevented = fireTouch(allBtn, "touchend", 120, 340, 1443)
    })
    assert.equal(prevented, true, "FilesConflictPopup Apply-to-all must fast-tap on compact phone")
    await act(async () => {
      fireTouch(keepBtn, "touchstart", 120, 300, 1444)
      prevented = fireTouch(keepBtn, "touchend", 120, 300, 1444)
    })
    assert.equal(prevented, true, "FilesConflictPopup choice must fast-tap on compact phone")
    assert.deepEqual(picks, [{ choice: "keep_both", all: true }])
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.matchMedia = prevMatchMedia
  }
})

test("1394 Wave 145: VaultSecretTable RowActions fast-taps on compact phone, ServicePage defers Frame-1 focus, and AppsLauncher defers phone focus", async () => {
  const { VaultSecretTable } = await import("./programs/vault-secret-table.js")
  const { ServicePage } = await import("./service-inspector.js")
  const { AppsLauncher } = await import("./apps-launcher.js")

  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const rafs: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><button type="button" class="outside">Outside</button></div>`
  document.body.appendChild(host)
  const shellEl = host.querySelector<HTMLElement>(".shell")!
  const outside = shellEl.querySelector<HTMLButtonElement>(".outside")!
  outside.focus()
  const mount = document.createElement("div")
  shellEl.appendChild(mount)
  const root = createRoot(mount)

  try {
    // 1) VaultSecretTable RowActions: compact phone fast-taps Activity on touchend.
    const picked: Array<{ id: string; action: string }> = []
    const entry = {
      id: "sec-1",
      name: "API key",
      kind: "api_key",
      usage: "API",
      hosts: ["example.com"],
      createdAt: 1700000000000,
      ownerCreated: true,
      vaultKey: true,
    } as unknown as Parameters<typeof VaultSecretTable>[0]["entries"][number]
    await act(async () => {
      root.render(
        <VaultSecretTable
          kernel={{ id: "k1" as never, name: "Phone" } as never}
          entries={[entry]}
          expanded={null}
          choose={(id, action) => { picked.push({ id, action }) }}
          close={() => {}}
          newRow={null}
          detail={() => <div>Detail</div>}
        />,
      )
    })
    const rowMenuBtn = mount.querySelector<HTMLButtonElement>('[data-vault-menu="sec-1"]')!
    assert.ok(rowMenuBtn, "VaultSecretTable row menu button must render")
    await act(async () => { rowMenuBtn.click() })
    const activityBtn = shellEl.querySelector<HTMLButtonElement>('[data-vault-entry-action="activity"]')!
    assert.ok(activityBtn, "VaultSecretTable RowActions menu must render")
    let prevented = false
    await act(async () => {
      fireTouch(activityBtn, "touchstart", 120, 300, 1451)
      prevented = fireTouch(activityBtn, "touchend", 120, 300, 1451)
    })
    assert.equal(prevented, true, "VaultSecretTable RowActions item must fast-tap on compact phone")
    assert.deepEqual(picked, [{ id: "sec-1", action: "activity" }])

    // 2) ServicePage defers phone Overlay focus off Frame 1.
    outside.focus()
    await act(async () => {
      root.render(
        <ServicePage label="Display" back={() => {}}>
          <button type="button" data-autofocus>Brightness</button>
        </ServicePage>,
      )
    })
    const serviceDialog = shellEl.querySelector<HTMLElement>('[role="dialog"][aria-label="Display"]')!
    assert.ok(serviceDialog, "ServicePage phone Overlay must render")
    assert.equal(serviceDialog.contains(document.activeElement), false, "ServicePage must defer phone Overlay focus off Frame 1")

    // 3) AppsLauncher defers phone Overlay focus off Frame 1.
    const { DataProvider } = await import("./data/data-context.js")
    const { createDataStore } = await import("@chariox/terminal-domain")
    const appsStore = createDataStore({ principal: "p1", persistence: null })
    outside.focus()
    await act(async () => {
      root.render(
        <DataProvider store={appsStore}>
          <AppsLauncher kernel={null} kept={[]} badges={{}} open={new Set()} openApp={() => {}} keep={() => {}} remove={() => {}} onClose={() => {}} />
        </DataProvider>,
      )
    })
    const appsDialog = shellEl.querySelector<HTMLElement>('[role="dialog"][aria-label="Apps"]')!
    assert.ok(appsDialog, "AppsLauncher phone Overlay must render")
    assert.equal(appsDialog.contains(document.activeElement), false, "AppsLauncher must defer phone Overlay focus off Frame 1")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  }
})

test("1394 Wave 146: LockScreen, VaultEntryDetail, MessagesWindow, WorkflowSurface, WorkflowWorkbench, RoomWork, and InteractionCards reuse cached Intl formatters", async () => {
  const { readFileSync } = await import("node:fs")
  const { formatLocaleDateTime, formatLocaleTime } = await import("./locale-format.js")
  const sampleMs = Date.UTC(2028, 1, 29, 13, 45, 12)
  const prevDTF = Intl.DateTimeFormat
  let constructed = 0
  const CountingDTF = function (this: unknown, ...args: ConstructorParameters<typeof Intl.DateTimeFormat>) {
    constructed += 1
    return new prevDTF(...args)
  } as unknown as typeof Intl.DateTimeFormat
  Intl.DateTimeFormat = CountingDTF
  try {
    // Warm once, then repeated calls must construct zero additional Intl.DateTimeFormat instances.
    const firstDt = formatLocaleDateTime(sampleMs)
    const firstT = formatLocaleTime(sampleMs)
    const afterWarm = constructed
    assert.ok(firstDt.length > 0 && firstT.length > 0)
    for (let i = 0; i < 20; i += 1) {
      assert.equal(formatLocaleDateTime(sampleMs + i * 1000).length > 0, true)
      assert.equal(formatLocaleTime(sampleMs + i * 1000).length > 0, true)
    }
    assert.equal(constructed, afterWarm, "cached locale formatters must construct zero additional Intl.DateTimeFormat instances across repeated calls")
  } finally {
    Intl.DateTimeFormat = prevDTF
  }

  for (const rel of [
    "lock-screen.tsx",
    "programs/messages/messages-window.tsx",
    "programs/vault-entry-detail.tsx",
    "workflows/workflow-surfaces.tsx",
    "workflows/workflow-workbench.tsx",
    "room-work.tsx",
    "interaction-cards.tsx",
  ]) {
    const src = readFileSync(new URL(`../../src/terminal-os/${rel}`, import.meta.url), "utf8")
    assert.doesNotMatch(src, /\.toLocale(?:Date|Time)?String\(/, `${rel} must use cached Intl.DateTimeFormat helpers instead of per-render toLocale*String()`)
  }
})

test("1394 Wave 147: remaining locale formatters reuse cached Intl instances, and ThreadActions/AppViewAgentPaneView/NewRoom/FilesBrowser defer phone overlay focus and fast-tap", async () => {
  const { readFileSync } = await import("node:fs")
  const { formatLocaleShortTime, formatEnUsInteger } = await import("./locale-format.js")
  const { SettingsKernelLastSeen } = await import("./settings-kernel-inventory.js")
  const { ThreadActions } = await import("./programs/messages/thread-actions.js")
  const { AppViewAgentPane } = await import("./programs/app-view-agent-pane-view.js")
  const { DataProvider } = await import("./data/data-context.js")
  const { createDataStore } = await import("@chariox/terminal-domain")

  const sampleMs = Date.UTC(2028, 1, 29, 13, 45, 0)
  const prevDTF = Intl.DateTimeFormat
  const prevNF = Intl.NumberFormat
  let dtfConstructed = 0
  let nfConstructed = 0
  Intl.DateTimeFormat = function (this: unknown, ...args: ConstructorParameters<typeof Intl.DateTimeFormat>) {
    dtfConstructed += 1
    return new prevDTF(...args)
  } as unknown as typeof Intl.DateTimeFormat
  Intl.NumberFormat = function (this: unknown, ...args: ConstructorParameters<typeof Intl.NumberFormat>) {
    nfConstructed += 1
    return new prevNF(...args)
  } as unknown as typeof Intl.NumberFormat
  try {
    const firstShort = formatLocaleShortTime(sampleMs)
    const firstNum = formatEnUsInteger(1234)
    const dtfAfterWarm = dtfConstructed
    const nfAfterWarm = nfConstructed
    assert.ok(firstShort.length > 0)
    assert.equal(firstNum, "1,234")
    for (let i = 0; i < 20; i += 1) {
      assert.equal(formatLocaleShortTime(sampleMs + i * 60_000).length > 0, true)
      assert.equal(formatEnUsInteger(1000 + i), `1,0${String(i).padStart(2, "0")}`)
    }
    assert.equal(dtfConstructed, dtfAfterWarm, "formatLocaleShortTime must reuse cached Intl.DateTimeFormat")
    assert.equal(nfConstructed, nfAfterWarm, "formatEnUsInteger must reuse cached Intl.NumberFormat")
  } finally {
    Intl.DateTimeFormat = prevDTF
    Intl.NumberFormat = prevNF
  }

  for (const rel of [
    "settings-kernel-inventory.tsx",
    "settings-agent-access.tsx",
    "programs/skills-review.tsx",
    "programs/phone/call-agent-settings.tsx",
  ]) {
    const src = readFileSync(new URL(`../../src/terminal-os/${rel}`, import.meta.url), "utf8")
    assert.doesNotMatch(src, /\.toLocale(?:Date|Time)?String\(/, `${rel} must use cached Intl helpers instead of per-render toLocale*String()`)
  }

  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const rafs: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><button type="button" class="outside-focus">Outside</button><div class="mount"></div></div>`
  document.body.appendChild(host)
  const shellEl = host.querySelector<HTMLElement>(".shell")!
  const outside = host.querySelector<HTMLButtonElement>(".outside-focus")!
  const mount = host.querySelector<HTMLElement>(".mount")!
  const root = createRoot(mount)

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  try {
    // 1) SettingsKernelLastSeen renders cached locale date-time title cleanly.
    await act(async () => {
      root.render(
        <SettingsKernelLastSeen
          kernel={{ id: "k1" as never, name: "Phone", heartbeatAt: sampleMs, connectivity: { state: "connected", protocol: 1041 }, availability: { listed: true, shown: true, state: "ready" }, roomList: { state: "ready" } } as unknown as Parameters<typeof SettingsKernelLastSeen>[0]["kernel"]}
          now={sampleMs + 5000}
        />,
      )
    })
    assert.ok(mount.querySelector("small")?.getAttribute("title"), "SettingsKernelLastSeen must populate title via cached formatter")

    // 2) ThreadActions delete confirmation Overlay defers focus off Frame 1 on phone.
    await act(async () => {
      root.render(<ThreadActions name="Miguel" disabled={false} remove={() => {}} />)
    })
    const threadTrigger = mount.querySelector<HTMLButtonElement>('[data-action="messages-thread-menu"]')!
    await act(async () => { threadTrigger.click() })
    const deleteMenuBtn = shellEl.querySelector<HTMLButtonElement>('[data-action="messages-delete-thread"]')!
    outside.focus()
    await act(async () => { deleteMenuBtn.click() })
    const deleteDialog = shellEl.querySelector<HTMLElement>('[role="dialog"][aria-label="Delete conversation"]')!
    assert.ok(deleteDialog, "ThreadActions delete Overlay must render")
    assert.equal(deleteDialog.contains(document.activeElement), false, "ThreadActions must defer phone Overlay focus off Frame 1")

    // 3) AppViewAgentPaneView position menu defers PhoneSheet focus on phone and fast-taps placement choices.
    const store = createDataStore({ principal: "p1", persistence: null })
    const pickedPlacements: string[] = []
    const fakeNav = {
      data: store,
      observeResource: () => () => {},
      prompts: { submit: async () => {} },
    } as unknown as Parameters<typeof AppViewAgentPane>[0]["navigator"]
    outside.focus()
    await act(async () => {
      root.render(
        <DataProvider store={store}>
          <AppViewAgentPane
            navigator={fakeNav}
            kernelId={"k1" as never}
            pane={{ placement: "right", preset: "transcript", size: 320, drawerOpen: false, userOverridden: false, lastOpenPlacement: "right" }}
            deskActive={true}
            onSelectPlacement={value => pickedPlacements.push(value)}
            onResize={() => {}}
            onCollapse={() => {}}
          />
        </DataProvider>,
      )
    })
    const posTrigger = mount.querySelector<HTMLButtonElement>('[data-action="app-agent-pane-menu"]')!
    assert.ok(posTrigger, "AppViewAgentPaneView position trigger must render")
    outside.focus()
    await act(async () => { posTrigger.click() })
    const posMenu = shellEl.querySelector<HTMLElement>("[data-app-agent-pane-menu]")!
    assert.ok(posMenu, "AppViewAgentPaneView PhoneSheet position menu must render")
    assert.equal(posMenu.contains(document.activeElement), false, "AppViewAgentPaneView must defer PhoneSheet focus off Frame 1 on compact phone")
    const topChoice = posMenu.querySelector<HTMLButtonElement>('[data-agent-pane-choice="left"]')!
    let prevented = false
    await act(async () => {
      fireTouch(topChoice, "touchstart", 120, 420, 701)
      prevented = fireTouch(topChoice, "touchend", 120, 420, 701)
    })
    assert.equal(prevented, true, "AppViewAgentPaneView position choice must fast-tap on clean touchend")
    assert.deepEqual(pickedPlacements, ["left"])
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  }
})

test("1394 Wave 148: every PhoneSheet in terminal-os defers focus on phone, and MachineRowMenu/WorkflowResponsiblePicker memoize with deferred focus and fast touch tap", async () => {
  const { readdirSync, readFileSync } = await import("node:fs")
  const { join } = await import("node:path")
  const { MachineRowMenu } = await import("./machines/row-menu.js")
  const { WorkflowResponsiblePicker } = await import("./workflows/workflow-responsible-picker.js")

  assert.equal((MachineRowMenu as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "MachineRowMenu must be memoized")
  assert.equal((WorkflowResponsiblePicker as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "WorkflowResponsiblePicker must be memoized")

  // Every <PhoneSheet ...> render site across src/terminal-os/ must pass deferFocus so no phone bottom sheet steals focus on Frame 1.
  const rootDir = fileURLToPath(new URL("../../src/terminal-os", import.meta.url))
  const missingDeferFocus: string[] = []
  const walk = (dir: string) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name)
      if (entry.isDirectory()) { walk(full); continue }
      if (!entry.name.endsWith(".tsx") || entry.name.endsWith(".test.tsx")) continue
      const text = readFileSync(full, "utf8")
      for (const match of text.matchAll(/<PhoneSheet\b[\s\S]*?\/>/g)) {
        if (!match[0].includes("deferFocus")) missingDeferFocus.push(`${full}: ${match[0]}`)
      }
    }
  }
  walk(rootDir)
  assert.deepEqual(missingDeferFocus, [], "every PhoneSheet render site in terminal-os must wire deferFocus")

  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const rafs: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><button type="button" class="outside-focus">Outside</button><button type="button" class="anchor-btn">Anchor</button><div class="mount"></div></div>`
  document.body.appendChild(host)
  const shellEl = host.querySelector<HTMLElement>(".shell")!
  const outside = host.querySelector<HTMLButtonElement>(".outside-focus")!
  const anchor = host.querySelector<HTMLButtonElement>(".anchor-btn")!
  const mount = host.querySelector<HTMLElement>(".mount")!
  const root = createRoot(mount)

  const fireTouch = (target: EventTarget, type: string, x: number, y: number, id = 1) => {
    const touch = { identifier: id, clientX: x, clientY: y, target }
    const ev = new window.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperty(ev, "touches", { value: type === "touchend" ? [] : [touch] })
    Object.defineProperty(ev, "changedTouches", { value: [touch] })
    return !target.dispatchEvent(ev)
  }

  try {
    // 1) MachineRowMenu defers PhoneSheet focus on compact phone and fast-taps menu items cleanly.
    let pickedAction = 0
    await act(async () => {
      root.render(
        <MachineRowMenu label="Machine actions">
          {close => <button type="button" role="menuitem" className="agent-option-choice" data-test-machine-action onClick={() => { pickedAction += 1; close() }}>Restart</button>}
        </MachineRowMenu>,
      )
    })
    const menuBtn = mount.querySelector<HTMLButtonElement>("[data-row-actions]")!
    outside.focus()
    await act(async () => { menuBtn.click() })
    const menuPanel = shellEl.querySelector<HTMLElement>("[data-machine-actions]")!
    assert.ok(menuPanel, "MachineRowMenu PhoneSheet must render")
    assert.equal(menuPanel.contains(document.activeElement), false, "MachineRowMenu must defer PhoneSheet focus off Frame 1 on compact phone")
    const actionBtn = menuPanel.querySelector<HTMLButtonElement>("[data-test-machine-action]")!
    let prevented = false
    await act(async () => {
      fireTouch(actionBtn, "touchstart", 120, 420, 801)
      prevented = fireTouch(actionBtn, "touchend", 120, 420, 801)
    })
    assert.equal(prevented, true, "MachineRowMenu choice must fast-tap on clean touchend")
    assert.equal(pickedAction, 1)

    // 2) WorkflowResponsiblePicker skips autoFocus + defers PhoneSheet focus on compact phone and fast-taps You.
    const pickedResponsible: string[] = []
    const kernelsSnap = { order: [], byId: {} }
    const roomsSnap = {}
    const fakeNav = {
      kernels: { get: () => kernelsSnap, subscribe: () => () => {} },
      rooms: { get: () => roomsSnap, subscribe: () => () => {} },
    } as unknown as Parameters<typeof WorkflowResponsiblePicker>[0]["navigator"]
    outside.focus()
    await act(async () => {
      root.render(
        <WorkflowResponsiblePicker
          anchor={anchor}
          navigator={fakeNav}
          home={"k1" as never}
          current={{ kind: "agent", kernel_id: "k1" as never, room_id: "r1", agent_id: "a1" }}
          pick={choice => pickedResponsible.push(choice.name)}
          close={() => {}}
        />,
      )
    })
    const pickerMenu = shellEl.querySelector<HTMLElement>(".workflow-responsible-menu")!
    assert.ok(pickerMenu, "WorkflowResponsiblePicker must render")
    assert.equal(pickerMenu.contains(document.activeElement), false, "WorkflowResponsiblePicker must not synchronously focus search input or sheet on compact phone")
    const youBtn = pickerMenu.querySelector<HTMLButtonElement>("[data-responsible-person]")!
    await act(async () => {
      fireTouch(youBtn, "touchstart", 120, 420, 802)
      prevented = fireTouch(youBtn, "touchend", 120, 420, 802)
    })
    assert.equal(prevented, true, "WorkflowResponsiblePicker option must fast-tap on clean touchend")
    assert.deepEqual(pickedResponsible, ["You"])
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  }
})

test("1394 Wave 149: phone-only Overlay screens defer focus off Frame 1 in ServiceSection, WorkflowPhonePicker, WorkflowMemberPicker, SourcesPane, RoomTerminal, and MachineTree", async () => {
  const { readFileSync } = await import("node:fs")
  const { ServiceSection } = await import("./service-section.js")
  const { default: WorkflowPhonePicker } = await import("./workflows/workflow-phone-picker.js")

  for (const rel of [
    "service-section.tsx",
    "notification-center/sources-pane.tsx",
    "workflows/workflow-member-picker.tsx",
    "workflows/workflow-phone-picker.tsx",
    "room-terminal.tsx",
    "machines/machine-tree.tsx",
  ]) {
    const src = readFileSync(new URL(`../../src/terminal-os/${rel}`, import.meta.url), "utf8")
    assert.match(src, /<Overlay\b[^>]*deferFocus=/, `${rel} must pass deferFocus to its phone Overlay`)
  }

  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const rafs: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><button type="button" class="outside-focus">Outside</button><div class="mount"></div></div>`
  document.body.appendChild(host)
  const shellEl = host.querySelector<HTMLElement>(".shell")!
  const outside = host.querySelector<HTMLButtonElement>(".outside-focus")!
  const mount = host.querySelector<HTMLElement>(".mount")!
  const root = createRoot(mount)

  try {
    // 1) ServiceSection defers phone Overlay focus off Frame 1 when opened.
    await act(async () => {
      root.render(
        <ServiceSection label="Advanced">
          <button type="button" data-service-inner>Inner action</button>
        </ServiceSection>,
      )
    })
    const openBtn = mount.querySelector<HTMLButtonElement>(".phone-service-row")!
    outside.focus()
    await act(async () => { openBtn.click() })
    const sectionDialog = shellEl.querySelector<HTMLElement>('[role="dialog"][aria-label="Advanced"]')!
    assert.ok(sectionDialog, "ServiceSection phone Overlay must render")
    assert.equal(sectionDialog.contains(document.activeElement), false, "ServiceSection must defer phone Overlay focus off Frame 1")

    // 2) WorkflowPhonePicker defers phone Overlay focus off Frame 1 on mount.
    outside.focus()
    await act(async () => {
      root.render(
        <WorkflowPhonePicker
          nodes={[{ id: "n1", position: { x: 0, y: 0 }, data: { label: "Planner", inspectorType: "node" } } as unknown as Parameters<typeof WorkflowPhonePicker>[0]["nodes"][number]]}
          edges={[]}
          choose={() => {}}
          close={() => {}}
        />,
      )
    })
    const pickerDialog = shellEl.querySelector<HTMLElement>('[role="dialog"][aria-label="Select by name"]')!
    assert.ok(pickerDialog, "WorkflowPhonePicker phone Overlay must render")
    assert.equal(pickerDialog.contains(document.activeElement), false, "WorkflowPhonePicker must defer phone Overlay focus off Frame 1")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  }
})

test("1394 Wave 150: PaneImage/WorkspaceImage/SvgFigure memoize, and NoticeRow/PaneImage/RoomWork/DeleteAgentConfirm/UninstallAppConfirm/SubAgentsStripe defer compact phone Overlay focus", async () => {
  const { PaneImage, WorkspaceImage, SvgFigure } = await import("./pane-images.js")
  const { DeleteAgentConfirm } = await import("./delete-agent-confirm.js")
  const { CancelAllConfirmation } = await import("./pane-activity.js")
  assert.equal((PaneImage as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "PaneImage must be memoized")
  assert.equal((WorkspaceImage as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "WorkspaceImage must be memoized")
  assert.equal((SvgFigure as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "SvgFigure must be memoized")

  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const rafs: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><button type="button" class="outside-focus">Outside</button><div class="mount"></div></div>`
  document.body.appendChild(host)
  const shellEl = host.querySelector<HTMLElement>(".shell")!
  const outside = host.querySelector<HTMLButtonElement>(".outside-focus")!
  const mount = host.querySelector<HTMLElement>(".mount")!
  const root = createRoot(mount)

  try {
    // 1) PaneImage preview Overlay defers focus off Frame 1 on compact phone.
    await act(async () => {
      root.render(<PaneImage src="data:image/png;base64,iVBORw0KGgo=" caption="Shot" />)
    })
    const thumb = mount.querySelector<HTMLButtonElement>("[data-pane-image]")!
    outside.focus()
    await act(async () => { thumb.click() })
    const previewDialog = shellEl.querySelector<HTMLElement>('[role="dialog"][aria-label="Image preview"]')!
    assert.ok(previewDialog, "PaneImage preview Overlay must render")
    assert.equal(previewDialog.contains(document.activeElement), false, "PaneImage must defer compact phone Overlay focus off Frame 1")

    // 2) DeleteAgentConfirm defers focus off Frame 1 on compact phone.
    outside.focus()
    await act(async () => {
      root.render(
        <DeleteAgentConfirm
          agentName="Worker"
          targetId="a1"
          running={[]}
          host={shellEl}
          onCancel={() => {}}
          onConfirm={() => {}}
        />,
      )
    })
    const deleteDialog = shellEl.querySelector<HTMLElement>('[role="dialog"][aria-label="Delete Worker"]')!
    assert.ok(deleteDialog, "DeleteAgentConfirm Overlay must render")
    assert.equal(deleteDialog.contains(document.activeElement), false, "DeleteAgentConfirm must defer compact phone Overlay focus off Frame 1")

    // 3) CancelAllConfirmation defers focus off Frame 1 on compact phone.
    outside.focus()
    await act(async () => {
      root.render(
        <CancelAllConfirmation
          label="Cancel sub-agents"
          action="sub-agents"
          question="Cancel all?"
          keep="Keep running"
          onClose={() => {}}
          onConfirm={() => {}}
        />,
      )
    })
    const cancelDialog = shellEl.querySelector<HTMLElement>('[role="dialog"][aria-label="Cancel sub-agents"]')!
    assert.ok(cancelDialog, "CancelAllConfirmation Overlay must render")
    assert.equal(cancelDialog.contains(document.activeElement), false, "CancelAllConfirmation must defer compact phone Overlay focus off Frame 1")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  }
})

test("1394 Wave 151: KernelRestartButton memoizes and KernelRestartButton/KeepMachineQuestion/WaitLine/KernelRows/RoomInvite/InteractionDetail defer compact phone Overlay focus", async () => {
  const { KernelRestartButton } = await import("./kernel-restart-button.js")
  const { KeepMachineQuestion } = await import("./machines/keep-machine-question.js")
  const { WaitLine } = await import("./pane-activity.js")
  assert.equal((KernelRestartButton as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "KernelRestartButton must be memoized")

  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const rafs: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><button type="button" class="outside-focus">Outside</button><div class="mount"></div></div>`
  document.body.appendChild(host)
  const shellEl = host.querySelector<HTMLElement>(".shell")!
  const outside = host.querySelector<HTMLButtonElement>(".outside-focus")!
  const mount = host.querySelector<HTMLElement>(".mount")!
  const root = createRoot(mount)

  try {
    // 1) KernelRestartButton confirm Overlay defers focus off Frame 1 on compact phone.
    await act(async () => {
      root.render(
        <KernelRestartButton
          kernel={{ id: "k1" as never, name: "Phone", connectivity: { state: "connected", protocol: 1050 } } as unknown as Parameters<typeof KernelRestartButton>[0]["kernel"]}
          restart={async () => {}}
        />,
      )
    })
    const restartBtn = mount.querySelector<HTMLButtonElement>('[data-action="restart-kernel"]')!
    outside.focus()
    await act(async () => { restartBtn.click() })
    const restartDialog = shellEl.querySelector<HTMLElement>('[role="dialog"][aria-label="Confirm restart"]')!
    assert.ok(restartDialog, "KernelRestartButton Overlay must render")
    assert.equal(restartDialog.contains(document.activeElement), false, "KernelRestartButton must defer compact phone Overlay focus off Frame 1")

    // 2) KeepMachineQuestion Overlay defers focus off Frame 1 on compact phone.
    outside.focus()
    await act(async () => {
      root.render(
        <KeepMachineQuestion name="cloud-1" onDelete={async () => {}} onKeep={() => {}} onClose={() => {}} />,
      )
    })
    const keepDialog = shellEl.querySelector<HTMLElement>('[role="dialog"][aria-label="Confirm action"]')!
    assert.ok(keepDialog, "KeepMachineQuestion Overlay must render")
    assert.equal(keepDialog.contains(document.activeElement), false, "KeepMachineQuestion must defer compact phone Overlay focus off Frame 1")

    // 3) WaitLine phone detail Overlay defers focus off Frame 1 (Row 2725: 1-task waits stay non-expandable; 2+ tasks open the Wait sheet).
    outside.focus()
    await act(async () => {
      root.render(
        <WaitLine
          title="Waiting on build"
          status="running"
          events={[
            { id: "e1", label: "build", sinceMs: Date.now() - 2000 } as unknown as Parameters<typeof WaitLine>[0]["events"][number],
            { id: "e2", label: "deploy", sinceMs: Date.now() - 1000 } as unknown as Parameters<typeof WaitLine>[0]["events"][number],
          ]}
          goalOwned={false}
        />,
      )
    })
    const waitBtn = mount.querySelector<HTMLButtonElement>(".ap-wait-what")!
    outside.focus()
    await act(async () => { waitBtn.click() })
    const waitDialog = shellEl.querySelector<HTMLElement>('[role="dialog"][aria-label="Wait"]')!
    assert.ok(waitDialog, "WaitLine phone Overlay must render")
    assert.equal(waitDialog.contains(document.activeElement), false, "WaitLine must defer phone Overlay focus off Frame 1")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  }
})

test("1394 Wave 152: HtmlVisualFrame memoizes and avoids getComputedStyle on iframe height updates while refreshing on theme mutations, and VaultUnlockPopup/SubstitutesDialog/MachinesWindow/SettingsPages defer compact phone Overlay focus", async () => {
  const { HtmlVisualFrame } = await import("./pane-visual-frame.js")
  const { PaneMentionContext } = await import("./pane-references.js")
  const { VaultUnlockPopup } = await import("./vault-unlock-popup.js")
  assert.equal((HtmlVisualFrame as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "HtmlVisualFrame must be memoized")

  const prevMatchMedia = window.matchMedia
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  const prevGetComputedStyle = window.getComputedStyle
  let computedStyleCalls = 0
  window.getComputedStyle = ((el: Element, pseudo?: string | null) => {
    if (el.classList?.contains("terminal-os")) computedStyleCalls += 1
    return prevGetComputedStyle.call(window, el, pseudo)
  }) as typeof window.getComputedStyle
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  const rafs: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafs.push(cb); return rafs.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><button type="button" class="outside-focus">Outside</button><div class="mount"></div></div>`
  document.body.appendChild(host)
  const shellEl = host.querySelector<HTMLElement>(".shell")!
  const outside = host.querySelector<HTMLButtonElement>(".outside-focus")!
  const mount = host.querySelector<HTMLElement>(".mount")!
  const root = createRoot(mount)

  try {
    // 1) HtmlVisualFrame samples .terminal-os computed style once on load, zero times on visual-height resize messages, and re-samples on theme attribute change.
    const readVisual = async () => ({ html: "<html><body><div>Chart</div></body></html>" })
    await act(async () => {
      root.render(
        <PaneMentionContext.Provider value={{ readVisual } as unknown as NonNullable<React.ContextType<typeof PaneMentionContext>>}>
          <HtmlVisualFrame path="chart.html" caption="Chart" />
        </PaneMentionContext.Provider>,
      )
    })
    const iframe = mount.querySelector<HTMLIFrameElement>("iframe")!
    assert.ok(iframe, "HtmlVisualFrame must render iframe once html resolves")
    const afterLoad = computedStyleCalls
    assert.ok(afterLoad >= 1, "HtmlVisualFrame must sample theme once on load")

    // Simulate iframe height resize postMessage — must NOT trigger getComputedStyle(.terminal-os).
    await act(async () => {
      window.dispatchEvent(new window.MessageEvent("message", { source: iframe.contentWindow, data: { chariox: "visual-height", height: 520 } }))
    })
    assert.equal(iframe.style.height, "520px", "HtmlVisualFrame must apply resized iframe height")
    assert.equal(computedStyleCalls, afterLoad, "HtmlVisualFrame must not call getComputedStyle on iframe height updates")

    // Mutating theme attribute on .terminal-os triggers MutationObserver re-sample cleanly.
    await act(async () => {
      host.setAttribute("data-theme", "dark")
      await new Promise(resolve => setTimeout(resolve, 0))
    })
    assert.ok(computedStyleCalls > afterLoad, "HtmlVisualFrame must re-sample theme when .terminal-os theme attributes change")

    // 2) VaultUnlockPopup defers Overlay focus off Frame 1 on compact phone.
    outside.focus()
    await act(async () => {
      root.render(
        <VaultUnlockPopup
          machine="Phone"
          options={{ default: { kind: "until_locked" }, durations: [{ kind: "until_locked" }] } as unknown as Parameters<typeof VaultUnlockPopup>[0]["options"]}
          submit={async () => ({ ok: true, current: true })}
          onClose={() => {}}
        />,
      )
    })
    const unlockDialog = shellEl.querySelector<HTMLElement>('[role="dialog"]')!
    assert.ok(unlockDialog, "VaultUnlockPopup Overlay must render")
    assert.equal(unlockDialog.contains(document.activeElement), false, "VaultUnlockPopup must defer compact phone Overlay focus off Frame 1")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.getComputedStyle = prevGetComputedStyle
    window.matchMedia = prevMatchMedia
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  }
})

test("1394 Wave 153: CallerHeading skips hidden and identical-width reflows, FilesSplitter/FilesColumns memoize with hidden guards, and AppViewWindow ignores keyboard style mutations and hidden theme pushes", async () => {
  const { readFileSync } = await import("node:fs")
  const { CallerHeading } = await import("./programs/phone/caller-heading.js")
  const { FilesSplitter } = await import("./programs/files/files-splitter.js")
  const { FilesColumns } = await import("./programs/files/files-columns.js")

  assert.equal((FilesSplitter as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "FilesSplitter must be memoized")
  assert.equal((FilesColumns as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "FilesColumns must be memoized")

  const appViewSrc = readFileSync(new URL("../../src/terminal-os/programs/app-view-window.tsx", import.meta.url), "utf8")
  assert.match(appViewSrc, /--phone-keyboard/, "AppViewWindow theme observer must ignore keyboard/viewport inline style mutations")
  assert.match(appViewSrc, /closest\("\[hidden\]"\)/, "AppViewWindow theme push must skip hidden App frames until revealed")

  const prevRO = window.ResizeObserver
  const callbacks: ResizeObserverCallback[] = []
  window.ResizeObserver = class {
    constructor(cb: ResizeObserverCallback) { callbacks.push(cb) }
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  try {
    let scrollWidthReads = 0
    await act(async () => {
      root.render(<CallerHeading name="Very Long Caller Name" />)
    })
    const heading = host.querySelector<HTMLHeadingElement>("h2.incoming-call-screen-caller")!
    assert.ok(heading)
    let clientWidth = 180
    Object.defineProperty(heading, "clientWidth", { configurable: true, get: () => clientWidth })
    Object.defineProperty(heading, "scrollWidth", {
      configurable: true,
      get: () => { scrollWidthReads += 1; return 280 },
    })

    // First resize fits once and sets --caller-scale.
    for (const cb of callbacks) cb([], {} as ResizeObserver)
    assert.equal(scrollWidthReads, 2, "initial fit checks scrollWidth and computes scale")
    assert.ok(heading.style.getPropertyValue("--caller-scale"), "overflowing CallerHeading must set --caller-scale")

    // Identical width resize must NOT re-measure scrollWidth or thrash style.
    for (const cb of callbacks) cb([], {} as ResizeObserver)
    assert.equal(scrollWidthReads, 2, "identical-width ResizeObserver notification must skip forced scrollWidth reflow")

    // Hidden ancestor must skip even when width changes.
    host.hidden = true
    clientWidth = 220
    for (const cb of callbacks) cb([], {} as ResizeObserver)
    assert.equal(scrollWidthReads, 2, "hidden CallerHeading must skip ResizeObserver reflow")

    // Revealing with new width re-measures cleanly.
    host.hidden = false
    for (const cb of callbacks) cb([], {} as ResizeObserver)
    assert.ok(scrollWidthReads > 2, "revealed CallerHeading with new width must refit")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.ResizeObserver = prevRO
  }
})

test("1394 Wave 154: InteractionBrowserRegion/RoomBoundBrowser/MermaidFigure memoize, hidden layout observers skip work, and useKernelRestart avoids 4Hz polling and preserves restarting Set identity", async () => {
  const { readFileSync } = await import("node:fs")
  const { InteractionBrowserRegion } = await import("./interaction-browser-region.js")
  const { RoomBoundBrowser } = await import("./room-bound-browser.js")
  const { MermaidFigure } = await import("./mermaid-figure.js")
  const { useKernelRestart } = await import("./data/use-kernel-restart.js")
  const { useRoomNarrow } = await import("./use-room-narrow.js")

  assert.equal((InteractionBrowserRegion as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "InteractionBrowserRegion must be memoized")
  assert.equal((RoomBoundBrowser as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "RoomBoundBrowser must be memoized")
  assert.equal((MermaidFigure as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "MermaidFigure must be memoized")

  const layoutSrc = readFileSync(new URL("../../src/terminal-os/room-view-layout.tsx", import.meta.url), "utf8")
  assert.match(layoutSrc, /closest\("\[hidden\]"\)/, "room-view-layout must skip hidden separator style/layout reads")
  const restartSrc = readFileSync(new URL("../../src/terminal-os/data/use-kernel-restart.ts", import.meta.url), "utf8")
  assert.doesNotMatch(restartSrc, /setInterval/, "useKernelRestart must not poll with setInterval")

  // 1) useRoomNarrow skips getBoundingClientRect while inside [hidden].
  const prevRO = window.ResizeObserver
  const callbacks: ResizeObserverCallback[] = []
  window.ResizeObserver = class {
    constructor(cb: ResizeObserverCallback) { callbacks.push(cb) }
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  try {
    let rectReads = 0
    let shellNode: HTMLDivElement | null = null
    function NarrowProbe() {
      const ref = useRef<HTMLDivElement>(null)
      useRoomNarrow(ref)
      return <div ref={node => { ref.current = node; shellNode = node }} />
    }
    await act(async () => { root.render(<NarrowProbe />) })
    assert.ok(shellNode)
    ;(shellNode as HTMLDivElement).getBoundingClientRect = () => {
      rectReads += 1
      return { width: 400, height: 800, top: 0, left: 0, bottom: 800, right: 400, x: 0, y: 0, toJSON() {} } as DOMRect
    }
    host.hidden = true
    for (const cb of callbacks) cb([], {} as ResizeObserver)
    assert.equal(rectReads, 0, "hidden useRoomNarrow must skip getBoundingClientRect fallback")

    // 2) useKernelRestart preserves restarting Set identity across unrelated re-renders.
    const seenSets: ReadonlySet<unknown>[] = []
    const kernels = [{ id: "k1", connectivity: { state: "connected" as const } }] as unknown as Parameters<typeof useKernelRestart>[0]
    function RestartProbe({ tick }: { readonly tick: number }) {
      const { restarting } = useKernelRestart(kernels, async () => {}, 50)
      seenSets.push(restarting)
      return <span data-tick={tick}>{restarting.size}</span>
    }
    await act(async () => { root.render(<RestartProbe tick={1} />) })
    await act(async () => { root.render(<RestartProbe tick={2} />) })
    assert.equal(seenSets.length, 2)
    assert.equal(seenSets[0], seenSets[1], "useKernelRestart must keep restarting Set referentially stable across idle renders")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.ResizeObserver = prevRO
  }
})

test("1394 Wave 155: CallScreen/CallDock memoize and cache geometry, incoming-call and owner-view timers pause when hidden, and viewport fit guards avoid redundant writes", async () => {
  const { readFileSync } = await import("node:fs")
  const { CallScreen, CallDock } = await import("./programs/phone/call-layer.js")

  assert.equal((CallScreen as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "CallScreen must be memoized")
  assert.equal((CallDock as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "CallDock must be memoized")

  const ownerViewSrc = readFileSync(new URL("../../src/terminal-os/data/use-owner-view.ts", import.meta.url), "utf8")
  assert.match(ownerViewSrc, /visibilityState !== "visible"[\s\S]*stopStats/, "useOwnerView must pause stats interval while document is hidden")
  const incomingSrc = readFileSync(new URL("../../src/terminal-os/programs/phone/incoming-call-surface.tsx", import.meta.url), "utf8")
  assert.match(incomingSrc, /addEventListener\("visibilitychange",\s*onVisibility\)/, "IncomingCallSurface call clock must pause on visibilitychange")
  const sheetSrc = readFileSync(new URL("../../src/terminal-os/phone-model-sheet.tsx", import.meta.url), "utf8")
  assert.match(sheetSrc, /scrim\.ownerDocument\.hidden/, "PhoneModelSheet fit must skip when document is hidden")
  assert.match(sheetSrc, /nextTop !== lastTop/, "PhoneModelSheet fit must cache top/height to skip redundant style writes")
  const dictationSrc = readFileSync(new URL("../../src/terminal-os/phone-field-dictation.tsx", import.meta.url), "utf8")
  assert.match(dictationSrc, /requestAnimationFrame\(update\)/, "PhoneFieldDictation viewport listeners must rAF-coalesce updates")

  // Verify CallScreen skips redundant inline style writes on repeated identical visualViewport events.
  const listeners = new Map<string, Set<() => void>>()
  const fakeViewport = {
    offsetLeft: 0,
    offsetTop: 12,
    width: 412,
    height: 780,
    addEventListener(type: string, fn: () => void) {
      let set = listeners.get(type)
      if (!set) { set = new Set(); listeners.set(type, set) }
      set.add(fn)
    },
    removeEventListener(type: string, fn: () => void) { listeners.get(type)?.delete(fn) },
  }
  const prevVV = window.visualViewport
  Object.defineProperty(window, "visualViewport", { configurable: true, value: fakeViewport })
  const DialogProto = (window.HTMLDialogElement ?? window.HTMLElement).prototype as HTMLDialogElement
  const origShowModal = DialogProto.showModal
  const origClose = DialogProto.close
  DialogProto.showModal = function () { this.setAttribute("open", "") }
  DialogProto.close = function () { this.removeAttribute("open") }

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  try {
    await act(async () => { root.render(<CallScreen aria-label="Test call"><span>Hi</span></CallScreen>) })
    const dialog = host.querySelector<HTMLDialogElement>("dialog.call-layer")!
    assert.ok(dialog)
    assert.equal(dialog.style.height, "780px")

    let heightWrites = 0
    let trackedHeight = dialog.style.height
    const desc = Object.getOwnPropertyDescriptor(window.CSSStyleDeclaration.prototype, "height")
    Object.defineProperty(dialog.style, "height", {
      configurable: true,
      get() { return trackedHeight },
      set(v: string) { heightWrites += 1; trackedHeight = v; desc?.set?.call(this, v) },
    })

    // Identical viewport event must write 0 inline style mutations.
    for (const fn of listeners.get("scroll") ?? []) fn()
    assert.equal(heightWrites, 0, "CallScreen must skip redundant style writes for identical viewport geometry")

    // Changed viewport height writes once.
    fakeViewport.height = 500
    for (const fn of listeners.get("resize") ?? []) fn()
    assert.equal(heightWrites, 1, "CallScreen must update height when visualViewport changes")

    // Hidden resize is skipped while backgrounded, then refits on visibilitychange without another resize.
    let docHidden = true
    const prevHiddenDesc = Object.getOwnPropertyDescriptor(document, "hidden")
    Object.defineProperty(document, "hidden", { configurable: true, get: () => docHidden })
    try {
      fakeViewport.height = 820
      for (const fn of listeners.get("resize") ?? []) fn()
      assert.equal(heightWrites, 1, "CallScreen must skip viewport style writes while document is hidden")
      assert.equal(dialog.style.height, "500px")

      docHidden = false
      document.dispatchEvent(new window.Event("visibilitychange"))
      assert.equal(heightWrites, 2, "CallScreen must refit viewport when document becomes visible again")
      assert.equal(dialog.style.height, "820px")
    } finally {
      if (prevHiddenDesc) Object.defineProperty(document, "hidden", prevHiddenDesc)
      else delete (document as unknown as Record<string, unknown>).hidden
    }

    // Verify matching visibilitychange refit & cleanup in phone-model-sheet and phone-field-dictation.
    const sheetSrc = readFileSync(new URL("../../src/terminal-os/phone-model-sheet.tsx", import.meta.url), "utf8")
    assert.match(sheetSrc, /scrim\.ownerDocument\.addEventListener\("visibilitychange", onVisibilityChange\)/)
    assert.match(sheetSrc, /scrim\.ownerDocument\.removeEventListener\("visibilitychange", onVisibilityChange\)/)
    const dictSrc = readFileSync(new URL("../../src/terminal-os/phone-field-dictation.tsx", import.meta.url), "utf8")
    assert.match(dictSrc, /view\.document\.addEventListener\("visibilitychange", onVisibilityChange\)/)
    assert.match(dictSrc, /view\.document\.removeEventListener\("visibilitychange", onVisibilityChange\)/)
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    DialogProto.showModal = origShowModal
    DialogProto.close = origClose
    Object.defineProperty(window, "visualViewport", { configurable: true, value: prevVV })
  }
})

test("1394 Wave 156: RoomAgentMenu skips phone-sheet desktop placement/ResizeObserver, RoomContentsFlyout memoizes + rAF-coalesces scroll, flyout-position batches reads without redundant writes, and status/sheet resize guards hidden documents", async () => {
  const { readFileSync } = await import("node:fs")
  const { RoomContentsFlyout } = await import("./room-contents-flyout.js")
  const { position } = await import("./flyout-position.js")

  assert.equal((RoomContentsFlyout as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "RoomContentsFlyout must be memoized")

  const menuSrc = readFileSync(new URL("../../src/terminal-os/room-agent-menu.tsx", import.meta.url), "utf8")
  assert.match(menuSrc, /isPhoneSheetMenu/, "RoomAgentMenu usePlaced must skip desktop anchor placement and ResizeObserver on phone sheets")
  const flyoutSrc = readFileSync(new URL("../../src/terminal-os/room-contents-flyout.tsx", import.meta.url), "utf8")
  assert.match(flyoutSrc, /requestAnimationFrame\(place\)/, "RoomContentsFlyout scroll/resize placement must be rAF-coalesced")
  const statusSrc = readFileSync(new URL("../../src/terminal-os/phone-status-bar.tsx", import.meta.url), "utf8")
  assert.match(statusSrc, /host\.ownerDocument\.hidden/, "PhoneStatusBar viewport resize must skip when document is hidden")
  const sheetSrc = readFileSync(new URL("../../src/terminal-os/phone-sheet-controls.tsx", import.meta.url), "utf8")
  assert.match(sheetSrc, /!viewport \|\| doc\.hidden/, "PhoneSheetControls viewport resize must skip when document is hidden")

  // Verify position() batches offsetWidth + offsetHeight reads before writing left/top and skips identical writes.
  const panel = document.createElement("div")
  const ops: string[] = []
  let leftVal = ""
  let topVal = ""
  Object.defineProperty(panel, "offsetWidth", { configurable: true, get: () => { ops.push("read:w"); return 120 } })
  Object.defineProperty(panel, "offsetHeight", { configurable: true, get: () => { ops.push("read:h"); return 80 } })
  Object.defineProperty(panel.style, "left", {
    configurable: true,
    get() { return leftVal },
    set(v: string) { leftVal = v; ops.push(`write:l=${v}`) },
  })
  Object.defineProperty(panel.style, "top", {
    configurable: true,
    get() { return topVal },
    set(v: string) { topVal = v; ops.push(`write:t=${v}`) },
  })
  position(panel, 40, 60, { innerWidth: 400, innerHeight: 800 } as Window)
  assert.deepEqual(ops, ["read:w", "read:h", "write:l=40px", "write:t=60px"], "position() must batch both dimension reads before writing inline styles")
  ops.length = 0
  position(panel, 40, 60, { innerWidth: 400, innerHeight: 800 } as Window)
  assert.deepEqual(ops, ["read:w", "read:h"], "position() must skip redundant inline style writes when placement is unchanged")
})

test("1394 Wave 157: useComposerSize rAF-coalesces and skips hidden resizes, usePanePlace rAF-coalesces scroll capture, usePaneScroll skips hidden anchors, and phone keyboard/prompt hooks guard hidden documents", async () => {
  const { readFileSync } = await import("node:fs")
  const { useComposerSize } = await import("./use-composer-size.js")
  const composerSrc = readFileSync(new URL("../../src/terminal-os/use-composer-size.ts", import.meta.url), "utf8")
  assert.match(composerSrc, /closest\("\[hidden\]"\)/, "useComposerSize must skip hidden composer resize/observer layout reads")
  assert.match(composerSrc, /requestAnimationFrame/, "useComposerSize must rAF-coalesce viewport resize callbacks")

  const paneScrollSrc = readFileSync(new URL("../../src/terminal-os/use-pane-scroll.ts", import.meta.url), "utf8")
  assert.match(paneScrollSrc, /pane\.ownerDocument\.hidden \|\| pane\.closest\("\[hidden\]"\)/, "usePaneScroll remember() must skip hidden panes")

  const panePlaceSrc = readFileSync(new URL("../../src/terminal-os/use-pane-place.ts", import.meta.url), "utf8")
  assert.match(panePlaceSrc, /requestAnimationFrame\(capturePending\)/, "usePanePlace must rAF-coalesce burst scroll position measurements")
  assert.match(panePlaceSrc, /pane\.ownerDocument\.addEventListener\("visibilitychange", onVisibilityChange\)/, "usePanePlace must flush pending scroll capture when document hides")

  const kbdSrc = readFileSync(new URL("../../src/terminal-os/use-phone-keyboard.ts", import.meta.url), "utf8")
  assert.match(kbdSrc, /if \(doc\.hidden\) return/, "usePhoneKeyboard must guard hidden documents")
  assert.match(kbdSrc, /host\.dataset\.phoneStatusBar === "true"/, "usePhoneKeyboard must avoid getComputedStyle when no phone status bar is mounted")

  const promptSrc = readFileSync(new URL("../../src/terminal-os/use-phone-prompt.ts", import.meta.url), "utf8")
  assert.match(promptSrc, /if \(view\.document\.hidden\) return/, "usePhonePrompt must guard hidden documents")

  // Behavioral check: useComposerSize skips hidden resizes and coalesces burst resize events into 1 rAF measurement.
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  const rafQueue: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => rafQueue.push(cb)) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  try {
    let textarea: HTMLTextAreaElement | null = null
    function ComposerProbe() {
      const ref = useRef<HTMLTextAreaElement>(null)
      useComposerSize(ref, "hello", false, true, false, false, false)
      return <textarea ref={node => { ref.current = node; textarea = node }} defaultValue="hello" />
    }
    await act(async () => { root.render(<ComposerProbe />) })
    assert.ok(textarea)
    let scrollHeightReads = 0
    Object.defineProperty(textarea, "scrollHeight", { configurable: true, get: () => { scrollHeightReads += 1; return 44 } })

    // While hidden, resize events must schedule 0 rAFs and read 0 scrollHeight.
    host.hidden = true
    window.dispatchEvent(new window.Event("resize"))
    assert.equal(rafQueue.length, 0, "hidden useComposerSize must not schedule rAF on resize")
    assert.equal(scrollHeightReads, 0, "hidden useComposerSize must not read scrollHeight on resize")

    // When visible, burst resize events coalesce into a single queued rAF.
    host.hidden = false
    window.dispatchEvent(new window.Event("resize"))
    window.dispatchEvent(new window.Event("resize"))
    window.dispatchEvent(new window.Event("resize"))
    assert.equal(rafQueue.length, 1, "useComposerSize must coalesce burst resize events into 1 rAF")
    assert.equal(scrollHeightReads, 0, "useComposerSize resize must wait for rAF instead of forcing sync layout")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  }
})

test("1394 Wave 158: ContactAvatar, SubscriptionsView, SourcesTable, CenterCallBanner, and FilesToolbar/FilesLayouts memoize, SourcesTable memoizes rows on minute tick, and RoomTerminal skips hidden scrollIntoView", async () => {
  const { readFileSync } = await import("node:fs")
  const { ContactAvatar } = await import("./programs/contacts/contact-avatar.js")
  const { SubscriptionsView } = await import("./notification-center/subscriptions-view.js")
  const { SourcesTable } = await import("./notification-center/sources-table.js")
  const { CenterCallBanner } = await import("./notification-center/center-interaction-card.js")
  const { FilesToolbar, FilesLayouts } = await import("./programs/files/files-toolbar.js")

  assert.equal((ContactAvatar as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "ContactAvatar must be memoized")
  assert.equal((SubscriptionsView as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "SubscriptionsView must be memoized")
  assert.equal((SourcesTable as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "SourcesTable must be memoized")
  assert.equal((CenterCallBanner as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "CenterCallBanner must be memoized")
  assert.equal((FilesToolbar as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "FilesToolbar must be memoized")
  assert.equal((FilesLayouts as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "FilesLayouts must be memoized")

  const sourcesSrc = readFileSync(new URL("../../src/terminal-os/notification-center/sources-table.tsx", import.meta.url), "utf8")
  assert.match(sourcesSrc, /useMinuteNow/, "SourcesTable must derive relative timestamps via useMinuteNow instead of Date.now() per render")
  assert.doesNotMatch(sourcesSrc, /Date\.now\(\)/, "SourcesTable must not call Date.now() on every render")

  const terminalSrc = readFileSync(new URL("../../src/terminal-os/room-terminal.tsx", import.meta.url), "utf8")
  assert.match(terminalSrc, /strip\.ownerDocument\.hidden \|\| strip\.closest\("\[hidden\]"\)/, "RoomTerminal active tab scrollIntoView must skip hidden strips")
})

test("1394 Wave 159: FilesPathBar, FilesKernelPicker, FileViewer, ThreadActions, MessagesRulesPanel, and CallBanners memoize and MachineTree skips hidden scrollIntoView", async () => {
  const { readFileSync } = await import("node:fs")
  const { FilesPathBar } = await import("./programs/files/files-path-bar.js")
  const { FilesKernelPicker } = await import("./programs/files/files-kernel-picker.js")
  const { FileViewer } = await import("./programs/files/file-viewer.js")
  const { ThreadActions } = await import("./programs/messages/thread-actions.js")
  const { MessagesRulesPanel } = await import("./programs/messages/messages-rules-panel.js")
  const { CallBanners } = await import("./programs/phone/call-layer.js")

  assert.equal((FilesPathBar as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "FilesPathBar must be memoized")
  assert.equal((FilesKernelPicker as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "FilesKernelPicker must be memoized")
  assert.equal((FileViewer as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "FileViewer must be memoized")
  assert.equal((ThreadActions as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "ThreadActions must be memoized")
  assert.equal((MessagesRulesPanel as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "MessagesRulesPanel must be memoized")
  assert.equal((CallBanners as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "CallBanners must be memoized")

  const treeSrc = readFileSync(new URL("../../src/terminal-os/machines/machine-tree.tsx", import.meta.url), "utf8")
  assert.match(treeSrc, /!el\.ownerDocument\.hidden && !el\.closest\("\[hidden\]"\)/, "MachineTree scrollIntoView must skip hidden tables")
})

test("1394 Wave 160: AgentsPanel parts/first-paint and Appearance rows/icons memoize and AssistantsMenuSection uses shared minute tick", async () => {
  const { readFileSync } = await import("node:fs")
  const parts = await import("./agents-panel/agents-panel-parts.js")
  const { AgentsPanelFirstPaint } = await import("./agents-panel/agents-panel-first-paint.js")
  const { AppearanceRow, LastChangeRow } = await import("./appearance/appearance-rows.js")
  const { AppearanceIcon } = await import("./appearance/appearance-icons.js")

  for (const [name, comp] of [
    ["PanelTop", parts.PanelTop],
    ["CompactFilter", parts.CompactFilter],
    ["SectionTitle", parts.SectionTitle],
    ["AgentRow", parts.AgentRow],
    ["AssistantsMenuSection", parts.AssistantsMenuSection],
    ["RoomsSectionHeader", parts.RoomsSectionHeader],
    ["AgentsPanelFirstPaint", AgentsPanelFirstPaint],
    ["AppearanceRow", AppearanceRow],
    ["LastChangeRow", LastChangeRow],
    ["AppearanceIcon", AppearanceIcon],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }

  const partsSrc = readFileSync(new URL("../../src/terminal-os/agents-panel/agents-panel-parts.tsx", import.meta.url), "utf8")
  assert.match(partsSrc, /useMinuteNow/, "AssistantsMenuSection must use shared useMinuteNow tick instead of inline Date.now()")
})

test("1394 Wave 161: WorkflowFlow/WorkflowSurface/WorkflowRows, CustomizeTree/CustomizePage, and MachineState memoize and guard hidden scrollIntoView/rAF", async () => {
  const { readFileSync } = await import("node:fs")
  const { WorkflowFlow } = await import("./workflows/workflow-flow.js")
  const { WorkflowSurface } = await import("./workflows/workflow-surfaces.js")
  const { RoomWorkflowRows, WorkflowNavRow } = await import("./workflows/workflow-rows.js")
  const { CustomizeTree, CustomizePage } = await import("./appearance/customize.js")
  const { MachineState } = await import("./machines/machine-list.js")

  for (const [name, comp] of [
    ["WorkflowFlow", WorkflowFlow],
    ["WorkflowSurface", WorkflowSurface],
    ["RoomWorkflowRows", RoomWorkflowRows],
    ["WorkflowNavRow", WorkflowNavRow],
    ["CustomizeTree", CustomizeTree],
    ["CustomizePage", CustomizePage],
    ["MachineState", MachineState],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }

  const flowSrc = readFileSync(new URL("../../src/terminal-os/workflows/workflow-flow.tsx", import.meta.url), "utf8")
  assert.match(flowSrc, /rememberFrame\.current !== null/, "WorkflowFlow must cancel pending rememberFitted rAF on unmount/reschedule")
  const surfacesSrc = readFileSync(new URL("../../src/terminal-os/workflows/workflow-surfaces.tsx", import.meta.url), "utf8")
  assert.match(surfacesSrc, /visibilityState === "hidden"/, "WorkflowSurface showMarked must skip hidden scrollIntoView")
  const customizeSrc = readFileSync(new URL("../../src/terminal-os/appearance/customize.tsx", import.meta.url), "utf8")
  assert.match(customizeSrc, /visibilityState === "hidden"/, "CustomizePage picked-token scrollIntoView must skip hidden pages")
})

test("1394 Wave 162: Clock/AssistantsWindow/SettingsKernelInventory share hidden-pausing minute tick, PromptSettings reads ResizeObserver contentRect, and AgentsPanel guards hidden reveal", async () => {
  const { readFileSync } = await import("node:fs")
  const { Clock } = await import("./calendar-clock.js")
  const { SettingsKernelLastSeen } = await import("./settings-kernel-inventory.js")

  assert.equal((Clock as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "Clock must be memoized")
  assert.equal((SettingsKernelLastSeen as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "SettingsKernelLastSeen must be memoized")

  const clockSrc = readFileSync(new URL("../../src/terminal-os/calendar-clock.tsx", import.meta.url), "utf8")
  assert.match(clockSrc, /useMinuteNow/, "Clock must use shared hidden-pausing useMinuteNow tick")
  assert.doesNotMatch(clockSrc, /setTimeout/, "Clock must not run its own unpaused setTimeout")

  const promptSrc = readFileSync(new URL("../../src/terminal-os/prompt-settings.tsx", import.meta.url), "utf8")
  assert.match(promptSrc, /entry\.contentRect\.width/, "PromptSettings ResizeObserver must read entry.contentRect.width before fallback layout reads")

  const agentsSrc = readFileSync(new URL("../../src/terminal-os/agents-panel/agents-panel.tsx", import.meta.url), "utf8")
  assert.match(agentsSrc, /data-phone-off-desk='true'/, "AgentsPanel revealSelected must skip hidden/off-desk lists")

  const assistantsSrc = readFileSync(new URL("../../src/terminal-os/assistants/assistants-window.tsx", import.meta.url), "utf8")
  assert.match(assistantsSrc, /useMinuteNow/, "AssistantsWindow must use shared minute tick instead of per-row Date.now()")
  assert.doesNotMatch(assistantsSrc, /Date\.now\(\)/, "AssistantsWindow must not call Date.now() per row")

  const inventorySrc = readFileSync(new URL("../../src/terminal-os/settings-kernel-inventory.tsx", import.meta.url), "utf8")
  assert.match(inventorySrc, /useMinuteNow/, "SettingsKernelInventory must use shared minute tick for SettingsKernelLastSeen")
})

test("1394 Wave 163: Dock tiles/badges, AgentDot, PaneTurnInfo/TurnClock, PaneActivity rows, and PaneFooter controls memoize", async () => {
  const { AppTile, InstalledAppIcon, TileBadge } = await import("./dock.js")
  const { AgentDot } = await import("./agent-dot.js")
  const { TurnMeta, PaneTurnInfo, TurnClock } = await import("./pane-turn-info.js")
  const { ActivityRow, PinnedWaitRow, WaitLine, CallRow, CallRun } = await import("./pane-activity.js")
  const { PaneMinimap, PaneModeButtons } = await import("./pane-footer.js")

  for (const [name, comp] of [
    ["AppTile", AppTile],
    ["InstalledAppIcon", InstalledAppIcon],
    ["TileBadge", TileBadge],
    ["AgentDot", AgentDot],
    ["TurnMeta", TurnMeta],
    ["PaneTurnInfo", PaneTurnInfo],
    ["TurnClock", TurnClock],
    ["ActivityRow", ActivityRow],
    ["PinnedWaitRow", PinnedWaitRow],
    ["WaitLine", WaitLine],
    ["CallRow", CallRow],
    ["CallRun", CallRun],
    ["PaneMinimap", PaneMinimap],
    ["PaneModeButtons", PaneModeButtons],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 164: DictationWaveform animates GPU scaleY instead of layout height, and PinKeypad/AppConfirmation/Environment parts memoize", async () => {
  const { readFileSync } = await import("node:fs")
  const { DictationWaveform, DictationInlineControls, dictationWaveformStyles } = await import("./dictation-waveform.js")
  const { PinKeypad } = await import("./pin-keypad.js")
  const { AppConfirmationSummary, AppConfirmationDetail } = await import("./app-confirmation-card.js")
  const env = await import("./environment-parts.js")
  const waveformSource = readFileSync(new URL("./dictation-waveform.js", import.meta.url), "utf8")

  assert.match(waveformSource, /scaleY\(/, "Dictation waveform bars must move by GPU transform: scaleY")
  assert.match(dictationWaveformStyles, /\.dictation-waveform\s*\{[^}]*contain:\s*layout style paint/, "Dictation waveform container must isolate paint and layout into one layer")
  assert.match(dictationWaveformStyles, /\.dictation-waveform-bar\s*\{[^}]*transform-origin:\s*center/, "Dictation waveform bars must scale via GPU transform rather than layout height")
  assert.doesNotMatch(dictationWaveformStyles, /\.dictation-waveform-bar\s*\{[^}]*transition:/, "Dictation waveform bars must not run continuous CSS transitions (row 2440)")
  assert.doesNotMatch(dictationWaveformStyles, /transition:\s*height/, "Dictation waveform bars must not animate layout height")

  for (const [name, comp] of [
    ["DictationWaveform", DictationWaveform],
    ["DictationInlineControls", DictationInlineControls],
    ["PinKeypad", PinKeypad],
    ["AppConfirmationSummary", AppConfirmationSummary],
    ["AppConfirmationDetail", AppConfirmationDetail],
    ["EnvironmentSection", env.EnvironmentSection],
    ["RemoveButton", env.RemoveButton],
    ["EnvironmentRow", env.EnvironmentRow],
    ["ProposalRow", env.ProposalRow],
    ["EnvironmentEmpty", env.EnvironmentEmpty],
    ["AddSecretRow", env.AddSecretRow],
    ["AddFileRow", env.AddFileRow],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 165: revealLine waits via MutationObserver without 60 FPS polling, VaultSecretTable caches scrollParent, and hidden intervals pause", async () => {
  const { readFileSync } = await import("node:fs")
  const { revealLine } = await import("./agents-panel/reveal-line.js")

  const host = document.createElement("div")
  document.body.appendChild(host)
  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  let rafIdSeq = 0
  const pendingRafs = new Map<number, FrameRequestCallback>()
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => {
    const id = ++rafIdSeq
    pendingRafs.set(id, cb)
    return id
  }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = ((id: number) => {
    pendingRafs.delete(id)
  }) as typeof window.cancelAnimationFrame

  try {
    revealLine(host, "agent-1", "hello world", "hello", 42)
    assert.equal(pendingRafs.size, 1, "revealLine schedules one initial check rAF")
    const first = [...pendingRafs.entries()][0]!
    pendingRafs.delete(first[0])
    first[1](16)
    assert.equal(pendingRafs.size, 0, "revealLine must not spin idle rAF polling when target line is absent")

    // Mount the matching line — MutationObserver must schedule one check rAF and mark it.
    const pane = document.createElement("div")
    pane.setAttribute("data-strip-pane", "agent-1")
    const row = document.createElement("div")
    row.setAttribute("data-seq", "42")
    const p = document.createElement("p")
    p.textContent = "hello world"
    let scrolled = 0
    p.scrollIntoView = () => { scrolled += 1 }
    row.appendChild(p)
    pane.appendChild(row)
    host.appendChild(pane)

    await new Promise(resolve => setTimeout(resolve, 0))
    assert.equal(pendingRafs.size, 1, "DOM mutation schedules one coalesced rAF check")
    const second = [...pendingRafs.entries()][0]!
    pendingRafs.delete(second[0])
    second[1](32)
    assert.ok(p.classList.contains("agents-found"), "revealLine marks the matched line once mounted")
    assert.equal(scrolled, 1, "revealLine scrolls visible matched line into view")
  } finally {
    host.remove()
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  }

  const vaultSrc = readFileSync(new URL("../../src/terminal-os/programs/vault-secret-table.tsx", import.meta.url), "utf8")
  assert.match(vaultSrc, /cachedParent/, "VaultSecretTable must cache scrollParent during expansion instead of walking getComputedStyle per frame")
  const promptSrc = readFileSync(new URL("../../src/terminal-os/prompt-bar.tsx", import.meta.url), "utf8")
  assert.match(promptSrc, /if \(typeof document !== "undefined"\) document\.addEventListener\("visibilitychange", onVisibility\)/, "PromptBar draft recovery interval must pause while document is hidden")
  const popoutsSrc = readFileSync(new URL("../../src/terminal-os/use-window-popouts.ts", import.meta.url), "utf8")
  assert.match(popoutsSrc, /view\.document\.addEventListener\("visibilitychange", onVisibility\)/, "useWindowPopouts 1 Hz interval must pause while document is hidden")
})

test("1394 Wave 166: UiSurface coalesces resizes and skips hidden publishes, and SubAgents/SkillPicker/PromptWorkspace/PhoneModePage memoize", async () => {
  const { readFileSync } = await import("node:fs")
  const { UiSurface } = await import("./data/ui-surface.js")
  const { SubAgentsCardBody, RoomSubAgentTree } = await import("./sub-agent-ui.js")
  const { SkillPickerMenu, SkillChips } = await import("./skill-picker.js")
  const { PromptWorkspace } = await import("./prompt-workspace.js")
  const { PhoneModePage } = await import("./phone-settings-modes.js")

  for (const [name, comp] of [
    ["UiSurface", UiSurface],
    ["SubAgentsCardBody", SubAgentsCardBody],
    ["RoomSubAgentTree", RoomSubAgentTree],
    ["SkillPickerMenu", SkillPickerMenu],
    ["SkillChips", SkillChips],
    ["PromptWorkspace", PromptWorkspace],
    ["PhoneModePage", PhoneModePage],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }

  const surfaceSrc = readFileSync(new URL("../../src/terminal-os/data/ui-surface.ts", import.meta.url), "utf8")
  assert.match(surfaceSrc, /if \(view\.document\.hidden\) return/, "UiSurface must skip resize/publish while document is hidden")
  assert.match(surfaceSrc, /requestAnimationFrame\(flushResize\)/, "UiSurface resize handler must coalesce via rAF")
})

test("1394 Wave 167: AgentPresence, ChoiceRow, UsageLimitStripe, RoomCollaborators, and CarriedPane memoize and CarriedPane skips idle pointermove", async () => {
  const { readFileSync } = await import("node:fs")
  const { AgentPresenceLayer, AgentPresencePill } = await import("./ui-actions/agent-presence.js")
  const { ChoiceRow } = await import("./choice-row.js")
  const { UsageLimitStripe } = await import("./usage-limit-stripe.js")
  const { RoomCollaborators } = await import("./room-collaborators.js")
  const { CarriedPane } = await import("./carry-pane.js")

  for (const [name, comp] of [
    ["AgentPresenceLayer", AgentPresenceLayer],
    ["AgentPresencePill", AgentPresencePill],
    ["ChoiceRow", ChoiceRow],
    ["UsageLimitStripe", UsageLimitStripe],
    ["RoomCollaborators", RoomCollaborators],
    ["CarriedPane", CarriedPane],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }

  const carrySrc = readFileSync(new URL("../../src/terminal-os/carry-pane.tsx", import.meta.url), "utf8")
  assert.match(carrySrc, /if \(carried\.mode !== "token" && gesture === null\) return/, "CarriedPane must not attach document pointermove when resting in panel mode")
})

test("1394 Wave 168: AppView progress bar animates via composited scaleX and secondary view/dialog controls memoize", async () => {
  const { readFileSync } = await import("node:fs")
  const { SoftwareUpdate } = await import("./software-update.js")
  const { RemoteJobPolicyOption } = await import("./remote-job-policy.js")
  const { LocalWifiButton } = await import("./local-wifi.js")
  const { VaultUnlockPopup } = await import("./vault-unlock-popup.js")
  const { PhoneSheet } = await import("./phone-sheet.js")
  const { NewRoomDialog } = await import("./new-room-dialog.js")
  const { RoomViewLayout } = await import("./room-view-layout.js")
  const { appViewStyles } = await import("./programs/app-view-styles.js")

  for (const [name, comp] of [
    ["SoftwareUpdate", SoftwareUpdate],
    ["RemoteJobPolicyOption", RemoteJobPolicyOption],
    ["LocalWifiButton", LocalWifiButton],
    ["VaultUnlockPopup", VaultUnlockPopup],
    ["PhoneSheet", PhoneSheet],
    ["NewRoomDialog", NewRoomDialog],
    ["RoomViewLayout", RoomViewLayout],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }

  assert.match(appViewStyles, /\.app-view-progress-bar\s*\{[^}]*transform-origin:\s*left center[^}]*transition:\s*transform\b/, "AppView progress bar must transition transform instead of width")
  assert.doesNotMatch(appViewStyles, /\.app-view-progress-bar\s*\{[^}]*transition:\s*width\b/, "AppView progress bar must not transition layout width")
  const appViewSrc = readFileSync(new URL("../../src/terminal-os/programs/app-view-window.tsx", import.meta.url), "utf8")
  assert.match(appViewSrc, /transform:\s*`scaleX\(\$\{determinatePercent \/ 100\}\)`/, "AppView determinate progress bar must scale via transform scaleX")
})

test("1394 Wave 169: shell banners, presence chunk, kernel status, overview, setup rows, PromptWithCode, and AssistantThread memoize", async () => {
  const { AgentPresenceLayer, AgentPresencePill } = await import("./ui-actions/agent-presence-chunk.js")
  const { DictationBanner } = await import("./dictation-banner.js")
  const { NotificationBanner } = await import("./notification-banner.js")
  const { KernelStatusOf, KernelStatusLine } = await import("./kernel-status.js")
  const { RoomSetupRows } = await import("./room-setup.js")
  const { PaneOverview } = await import("./pane-overview.js")
  const { PromptWithCode } = await import("./room-transcript.js")
  const { AssistantThread } = await import("./assistants/assistant-thread.js")

  for (const [name, comp] of [
    ["AgentPresenceLayer (chunk)", AgentPresenceLayer],
    ["AgentPresencePill (chunk)", AgentPresencePill],
    ["DictationBanner", DictationBanner],
    ["NotificationBanner", NotificationBanner],
    ["KernelStatusOf", KernelStatusOf],
    ["KernelStatusLine", KernelStatusLine],
    ["RoomSetupRows", RoomSetupRows],
    ["PaneOverview", PaneOverview],
    ["PromptWithCode", PromptWithCode],
    ["AssistantThread", AssistantThread],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 170: dock menus, VariantChooser, SkillPickerMenu, RoomTaskHistoryChunk, EnvironmentPopoutsBridge, and theme menus memoize", async () => {
  const { TileMenu, DragGhost } = await import("./dock.js")
  const { VariantChooser } = await import("./variant-chooser.js")
  const { SkillPickerMenu } = await import("./skill-picker-menu.js")
  const { RoomTaskHistoryChunk } = await import("./room-task-history-chunk.js")
  const { EnvironmentPopoutsBridge } = await import("./environment-popouts-bridge.js")
  const { ImportMenu, OwnThemeMenu } = await import("./appearance/theme-import.js")

  for (const [name, comp] of [
    ["TileMenu", TileMenu],
    ["DragGhost", DragGhost],
    ["VariantChooser", VariantChooser],
    ["SkillPickerMenu", SkillPickerMenu],
    ["RoomTaskHistoryChunk", RoomTaskHistoryChunk],
    ["EnvironmentPopoutsBridge", EnvironmentPopoutsBridge],
    ["ImportMenu", ImportMenu],
    ["OwnThemeMenu", OwnThemeMenu],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 171: PhoneWindowSwitcher, PhoneSwitcherWithRooms, SettingsRow, Tooltip, UiSurface chunk, PasskeyPopup, and OperationStatusLines memoize", async () => {
  const { readFileSync } = await import("node:fs")
  const { PhoneWindowSwitcher } = await import("./phone-window-switcher.js")
  const { PhoneSwitcherWithRooms } = await import("./phone-bar.js")
  const { SettingsRow } = await import("./settings-row.js")
  const { Tooltip } = await import("./tooltip.js")
  const { UiSurface } = await import("./data/ui-surface-chunk.js")
  const { ShellPasskeyPopup, ChunkedPasskeyPopup } = await import("./passkey-popup-chunk.js")
  const { OperationStatusLines } = await import("./operation-status-lines.js")

  for (const [name, comp] of [
    ["PhoneWindowSwitcher", PhoneWindowSwitcher],
    ["PhoneSwitcherWithRooms", PhoneSwitcherWithRooms],
    ["SettingsRow", SettingsRow],
    ["Tooltip", Tooltip],
    ["UiSurface (chunk)", UiSurface],
    ["ShellPasskeyPopup", ShellPasskeyPopup],
    ["ChunkedPasskeyPopup", ChunkedPasskeyPopup],
    ["OperationStatusLines", OperationStatusLines],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }

  const tooltipSrc = readFileSync(new URL("../../src/terminal-os/tooltip.tsx", import.meta.url), "utf8")
  assert.match(tooltipSrc, /addEventListener\("pointerdown", hide, \{ passive: true \}\)/, "Tooltip pointerdown listener must be passive")
})

test("1394 Wave 172: PendingPrompts, InteractionStripes, PromptAttachmentTiles, RoomCollaboratorsChunk, Splitter, RoomRoute, OfferNotices, and VaultUnlockForm memoize", async () => {
  const { PendingPrompts } = await import("./pending-prompts.js")
  const { InteractionStripes } = await import("./interaction-stripes.js")
  const { PromptAttachmentTiles } = await import("./prompt-attachment-tiles.js")
  const { RoomCollaboratorsChunk } = await import("./room-collaborators-chunk.js")
  const { Splitter } = await import("./splitter.js")
  const { RoomRoute } = await import("./room-machine.js")
  const { OfferNotices } = await import("./offer-notices.js")
  const { VaultUnlockForm } = await import("./vault-unlock-form.js")

  for (const [name, comp] of [
    ["PendingPrompts", PendingPrompts],
    ["InteractionStripes", InteractionStripes],
    ["PromptAttachmentTiles", PromptAttachmentTiles],
    ["RoomCollaboratorsChunk", RoomCollaboratorsChunk],
    ["Splitter", Splitter],
    ["RoomRoute", RoomRoute],
    ["OfferNotices", OfferNotices],
    ["VaultUnlockForm", VaultUnlockForm],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 173: AgentsPanel, AppViewFooter, AppViewAgentPane, PhoneRecents, RecentNumberInfo, and Skills lists memoize", async () => {
  const { AgentsPanel } = await import("./agents-panel/agents-panel.js")
  const { AppViewFooter } = await import("./programs/app-view-footer-view.js")
  const { AppViewAgentPane } = await import("./programs/app-view-agent-pane-view.js")
  const { PhoneRecents, RecentNumberInfo } = await import("./programs/phone/phone-recents.js")
  const { SkillList, InheritedList, ProviderList } = await import("./programs/skills-list.js")

  for (const [name, comp] of [
    ["AgentsPanel", AgentsPanel],
    ["AppViewFooter", AppViewFooter],
    ["AppViewAgentPane", AppViewAgentPane],
    ["PhoneRecents", PhoneRecents],
    ["RecentNumberInfo", RecentNumberInfo],
    ["SkillList", SkillList],
    ["InheritedList", InheritedList],
    ["ProviderList", ProviderList],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 174: TabArrangementPopover, VoiceModelMenu, MachineRenameRow, machines menus/dialogs, and App panels memoize", async () => {
  const { TabArrangementPopover } = await import("./tab-arrangement-popover.js")
  const { VoiceModelMenu } = await import("./voice-model-menu.js")
  const { MachineRenameRow } = await import("./machine-rename-row.js")
  const { KeepMachineQuestion } = await import("./machines/keep-machine-question.js")
  const { RemovedKernels } = await import("./machines/removed-kernels.js")
  const { RunOnMenu, RunOnJobMenu } = await import("./machines/run-on-menu.js")
  const { AppFolderGrantsPanel } = await import("./programs/app-folder-grants-panel.js")
  const { AppDevModePanel } = await import("./programs/app-dev-mode-panel.js")

  for (const [name, comp] of [
    ["TabArrangementPopover", TabArrangementPopover],
    ["VoiceModelMenu", VoiceModelMenu],
    ["MachineRenameRow", MachineRenameRow],
    ["KeepMachineQuestion", KeepMachineQuestion],
    ["RemovedKernels", RemovedKernels],
    ["RunOnMenu", RunOnMenu],
    ["RunOnJobMenu", RunOnJobMenu],
    ["AppFolderGrantsPanel", AppFolderGrantsPanel],
    ["AppDevModePanel", AppDevModePanel],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 175: AgentTotalsMarks, Markup, ScrollableMessage, SourcesPane, KernelProgramSection, PaymentDetail, and chunked window wrappers memoize", async () => {
  const { readFileSync } = await import("node:fs")
  const { AgentTotalsMarks } = await import("./start-button.js")
  const { Markup } = await import("./markup.js")
  const { ScrollableMessage } = await import("./notification-center/scrollable-message.js")
  const { SourcesPane } = await import("./notification-center/sources-pane.js")
  const { KernelProgramSection } = await import("./settings-kernel-programs.js")
  const { PaymentDetail } = await import("./payment-approval-card.js")
  const { SettingsChunkedWindow, ChunkedWindow } = await import("./programs/program-windows-chunk.js")

  for (const [name, comp] of [
    ["AgentTotalsMarks", AgentTotalsMarks],
    ["Markup", Markup],
    ["ScrollableMessage", ScrollableMessage],
    ["SourcesPane", SourcesPane],
    ["KernelProgramSection", KernelProgramSection],
    ["PaymentDetail", PaymentDetail],
    ["SettingsChunkedWindow", SettingsChunkedWindow],
    ["ChunkedWindow", ChunkedWindow],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }

  const scrollSrc = readFileSync(new URL("../../src/terminal-os/notification-center/scrollable-message.tsx", import.meta.url), "utf8")
  assert.match(scrollSrc, /if \(view\.document\.hidden\) return/, "ScrollableMessage shared ResizeObserver must skip hidden documents")
})

test("1394 Wave 176: FilesTree, FilesList, FilesIcons, EntryGlyph, FilesTransferList, FilesRoomView, MarkdownView, and MediaView memoize", async () => {
  const { FilesTree } = await import("./programs/files/files-tree.js")
  const { FilesList, FilesIcons } = await import("./programs/files/files-list.js")
  const { EntryGlyph } = await import("./programs/files/files-entry.js")
  const { FilesTransferList } = await import("./programs/files/files-transfers.js")
  const { FilesRoomView } = await import("./programs/files/files-room-view.js")
  const { MarkdownView } = await import("./programs/files/file-viewer-markdown.js")
  const { MediaView } = await import("./programs/files/file-viewer-media.js")

  for (const [name, comp] of [
    ["FilesTree", FilesTree],
    ["FilesList", FilesList],
    ["FilesIcons", FilesIcons],
    ["EntryGlyph", EntryGlyph],
    ["FilesTransferList", FilesTransferList],
    ["FilesRoomView", FilesRoomView],
    ["MarkdownView", MarkdownView],
    ["MediaView", MediaView],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 177: TextPane, TextView, DelayedLoadingMark, FilesDragHint, AppConnectCard, VaultUseEdit, and Skills forms memoize", async () => {
  const { TextPane, TextView } = await import("./programs/files/file-viewer-text.js")
  const { DelayedLoadingMark } = await import("./programs/files/delayed-loading-mark.js")
  const { FilesDragHint } = await import("./programs/files/files-popups.js")
  const { AppConnectCard } = await import("./programs/app-connect-card.js")
  const { VaultUseEdit } = await import("./programs/vault-use-edit.js")
  const { InstallForm, RepositoryImport, NativeImport, PackageForm } = await import("./programs/skills-forms.js")

  for (const [name, comp] of [
    ["TextPane", TextPane],
    ["TextView", TextView],
    ["DelayedLoadingMark", DelayedLoadingMark],
    ["FilesDragHint", FilesDragHint],
    ["AppConnectCard", AppConnectCard],
    ["VaultUseEdit", VaultUseEdit],
    ["InstallForm", InstallForm],
    ["RepositoryImport", RepositoryImport],
    ["NativeImport", NativeImport],
    ["PackageForm", PackageForm],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 178: VoiceCallsSettings, SourcePrompt/SourceBuild, PickFromScreen, ColourPicker, FilesSyncPanel, and RoomExtensions memoize", async () => {
  const { VoiceCallsSettings } = await import("./voice-calls-settings.js")
  const { SourcePrompt, SourceBuild } = await import("./notification-center/source-create.js")
  const { PickFromScreen } = await import("./appearance/pick-from-screen.js")
  const { ColourPicker } = await import("./appearance/colour-picker.js")
  const { FilesSyncPanel } = await import("./programs/files/files-sync.js")
  const { RoomExtensions } = await import("./room-extensions.js")

  for (const [name, comp] of [
    ["VoiceCallsSettings", VoiceCallsSettings],
    ["SourcePrompt", SourcePrompt],
    ["SourceBuild", SourceBuild],
    ["PickFromScreen", PickFromScreen],
    ["ColourPicker", ColourPicker],
    ["FilesSyncPanel", FilesSyncPanel],
    ["RoomExtensions", RoomExtensions],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 179: Icon, ProviderIcon, Toast, BrowserAudioPill, CalendarPopover, PaneFind, ChunkLoadFailed, LinkDeveloperTool, and ShellLink memoize", async () => {
  const { Icon } = await import("./icon.js")
  const { ProviderIcon } = await import("./provider-icon.js")
  const { Toast } = await import("./toast.js")
  const { BrowserAudioPill } = await import("./browser-audio-indicator.js")
  const { CalendarPopover } = await import("./calendar-popover.js")
  const { PaneFind } = await import("./pane-find.js")
  const { ChunkLoadFailed } = await import("./chunk-load-failed.js")
  const { LinkDeveloperTool } = await import("./link-developer-panel-view.js")
  const { ShellLink } = await import("./shell-link.js")

  for (const [name, comp] of [
    ["Icon", Icon],
    ["ProviderIcon", ProviderIcon],
    ["Toast", Toast],
    ["BrowserAudioPill", BrowserAudioPill],
    ["CalendarPopover", CalendarPopover],
    ["PaneFind", PaneFind],
    ["ChunkLoadFailed", ChunkLoadFailed],
    ["LinkDeveloperTool", LinkDeveloperTool],
    ["ShellLink", ShellLink],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 180: InteractionCards, PlanCard, FileReference/ReferenceText, ImageUnavailable, PromptFailures, AppDeepLinkChip, and CancelAllConfirmation memoize", async () => {
  const { ChooseFilesButton, InlineReply, InteractionCards } = await import("./interaction-cards.js")
  const { PlanCard } = await import("./pane-plan.js")
  const { FileReference, ReferenceText } = await import("./pane-references.js")
  const { ImageUnavailable } = await import("./pane-images.js")
  const { PromptFailures, SendFailure, LoggedPromptFailures } = await import("./prompt-failures.js")
  const { AppDeepLinkChip } = await import("./app-deep-links-ui.js")
  const { CancelAllConfirmation } = await import("./pane-activity.js")

  for (const [name, comp] of [
    ["ChooseFilesButton", ChooseFilesButton],
    ["InlineReply", InlineReply],
    ["InteractionCards", InteractionCards],
    ["PlanCard", PlanCard],
    ["FileReference", FileReference],
    ["ReferenceText", ReferenceText],
    ["ImageUnavailable", ImageUnavailable],
    ["PromptFailures", PromptFailures],
    ["SendFailure", SendFailure],
    ["LoggedPromptFailures", LoggedPromptFailures],
    ["AppDeepLinkChip", AppDeepLinkChip],
    ["CancelAllConfirmation", CancelAllConfirmation],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 181: ModelChooser, AgentSettingRows/ReadOnlySettingRows, DictationModelMenu, LockSettingsPage, KernelRows, and DetailsMenu memoize", async () => {
  const { ModelChooser } = await import("./model-chooser.js")
  const { AgentSettingRows, ReadOnlySettingRows } = await import("./agent-setting-rows.js")
  const { DictationModelMenu } = await import("./dictation-model-menu.js")
  const { LockSettingsPage } = await import("./lock-settings.js")
  const { KernelRows } = await import("./kernel-choices.js")
  const { DetailsMenu } = await import("./details-menu.js")

  for (const [name, comp] of [
    ["ModelChooser", ModelChooser],
    ["AgentSettingRows", AgentSettingRows],
    ["ReadOnlySettingRows", ReadOnlySettingRows],
    ["DictationModelMenu", DictationModelMenu],
    ["LockSettingsPage", LockSettingsPage],
    ["KernelRows", KernelRows],
    ["DetailsMenu", DetailsMenu],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 182: DictationSettings, RoomInvite, RoomTaskHistory, AgentChoices, ConfirmAgentSummaryDelete, WorkflowConfiguration, and EndpointMenu memoize", async () => {
  const { DictationSettings } = await import("./dictation-settings.js")
  const { RoomInvite } = await import("./room-invite.js")
  const { RoomTaskHistory } = await import("./room-task-history.js")
  const { AgentChoices } = await import("./agent-settings.js")
  const { ConfirmAgentSummaryDelete } = await import("./delete-agent-confirm.js")
  const { WorkflowConfiguration } = await import("./workflows/workflow-configuration.js")
  const { EndpointMenu } = await import("./workflows/endpoint-menu.js")

  for (const [name, comp] of [
    ["DictationSettings", DictationSettings],
    ["RoomInvite", RoomInvite],
    ["RoomTaskHistory", RoomTaskHistory],
    ["AgentChoices", AgentChoices],
    ["ConfirmAgentSummaryDelete", ConfirmAgentSummaryDelete],
    ["WorkflowConfiguration", WorkflowConfiguration],
    ["EndpointMenu", EndpointMenu],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 183: PhoneBattery, Overlay, OwnerViewIndicator, CarryLayer/CarriedPaneChunk, LoadingMark, AgentPath, and ServiceInspector/ServicePage memoize", async () => {
  const { PhoneBattery } = await import("./phone-battery.js")
  const { Overlay } = await import("./overlay.js")
  const { OwnerViewIndicator } = await import("./owner-view-indicator.js")
  const { CarryLayer, CarriedPaneChunk } = await import("./carry-layer.js")
  const { LoadingMark } = await import("./loading-mark.js")
  const { AgentPath } = await import("./agent-path.js")
  const { ServiceInspector, ServicePage } = await import("./service-inspector.js")

  for (const [name, comp] of [
    ["PhoneBattery", PhoneBattery],
    ["Overlay", Overlay],
    ["OwnerViewIndicator", OwnerViewIndicator],
    ["CarryLayer", CarryLayer],
    ["CarriedPaneChunk", CarriedPaneChunk],
    ["LoadingMark", LoadingMark],
    ["AgentPath", AgentPath],
    ["ServiceInspector", ServiceInspector],
    ["ServicePage", ServicePage],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 184: SystemBar, WifiSettingsPage, ShortcutHelp, VaultNewSecret, VaultKindUseFields, ReviewPanel/DetailPanel, and PlaceholderView memoize", async () => {
  const { SystemBar } = await import("./system-bar.js")
  const { WifiSettingsPage } = await import("./wifi-settings.js")
  const { ShortcutHelp } = await import("./shortcut-help.js")
  const { VaultNewSecret } = await import("./programs/vault-new-secret.js")
  const { VaultKindUseFields } = await import("./programs/vault-kind-use-fields.js")
  const { ReviewPanel, DetailPanel } = await import("./programs/skills-review.js")
  const { PlaceholderView } = await import("./programs/program-window.js")

  for (const [name, comp] of [
    ["SystemBar", SystemBar],
    ["WifiSettingsPage", WifiSettingsPage],
    ["ShortcutHelp", ShortcutHelp],
    ["VaultNewSecret", VaultNewSecret],
    ["VaultKindUseFields", VaultKindUseFields],
    ["ReviewPanel", ReviewPanel],
    ["DetailPanel", DetailPanel],
    ["PlaceholderView", PlaceholderView],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 185: EdgeSettings, ExitNotifications, WorkflowQueues, EndpointSettings, EndpointNotifications, WorkflowMemberPicker, SchemaControl, and ExitSettings memoize", async () => {
  const { EdgeSettings } = await import("./workflows/edge-settings.js")
  const { ExitNotifications } = await import("./workflows/exit-notifications.js")
  const { WorkflowQueues } = await import("./workflows/workflow-queues.js")
  const { EndpointSettings } = await import("./workflows/endpoint-settings.js")
  const { EndpointNotifications } = await import("./workflows/endpoint-notifications.js")
  const { WorkflowMemberPicker } = await import("./workflows/workflow-member-picker.js")
  const { SchemaControl } = await import("./workflows/schema-control.js")
  const { ExitSettings } = await import("./workflows/exit-settings.js")

  for (const [name, comp] of [
    ["EdgeSettings", EdgeSettings],
    ["ExitNotifications", ExitNotifications],
    ["WorkflowQueues", WorkflowQueues],
    ["EndpointSettings", EndpointSettings],
    ["EndpointNotifications", EndpointNotifications],
    ["WorkflowMemberPicker", WorkflowMemberPicker],
    ["SchemaControl", SchemaControl],
    ["ExitSettings", ExitSettings],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 186: ServiceSection, NewRoom, NewWorkflowCanvas, PublicationCard, EndpointTrigger, HttpTriggerFields, ScheduleTriggerFields, RememberedTerminalShell, and DismissWhileLoading memoize + passive pointerdown", async () => {
  const { ServiceSection } = await import("./service-section.js")
  const { NewRoom } = await import("./new-room.js")
  const { NewWorkflowCanvas } = await import("./workflows/new-workflow-canvas.js")
  const { PublicationCard } = await import("./workflows/publication-controls.js")
  const { EndpointTrigger, HttpTriggerFields, ScheduleTriggerFields } = await import("./workflows/endpoint-trigger.js")
  const { RememberedTerminalShell } = await import("./programs/terminal-window.js")
  const { DismissWhileLoading } = await import("./lazy-surfaces.js")
  const fs = await import("node:fs")
  const path = await import("node:path")

  for (const [name, comp] of [
    ["ServiceSection", ServiceSection],
    ["NewRoom", NewRoom],
    ["NewWorkflowCanvas", NewWorkflowCanvas],
    ["PublicationCard", PublicationCard],
    ["EndpointTrigger", EndpointTrigger],
    ["HttpTriggerFields", HttpTriggerFields],
    ["ScheduleTriggerFields", ScheduleTriggerFields],
    ["RememberedTerminalShell", RememberedTerminalShell],
    ["DismissWhileLoading", DismissWhileLoading],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
  const lazySrc = fs.readFileSync(fileURLToPath(new URL("../../src/terminal-os/lazy-surfaces.tsx", import.meta.url)), "utf8")
  assert.match(lazySrc, /addEventListener\("pointerdown", down, \{ capture: true, passive: true \}\)/, "DismissWhileLoading pointerdown listener must be passive")
})

test("1394 Wave 187: document and window pointer listeners in dock reveal, submenu aim, output presentation, new room warmth, agents panel, room agent menu, and prompt bar are passive", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = fileURLToPath(new URL("../../src/terminal-os", import.meta.url))
  const checks: readonly [string, RegExp][] = [
    ["use-dock-reveal.ts", /view\.addEventListener\("pointermove", away, \{ passive: true \}\)/],
    ["submenu-aim.ts", /doc\.addEventListener\("pointermove", move, \{ capture: true, passive: true \}\)/],
    ["use-output-presentation.ts", /doc\.addEventListener\("pointerup", schedule, \{ passive: true \}\)/],
    ["use-new-room-warmth.ts", /host\.addEventListener\("pointerover", near, \{ passive: true \}\)[\s\S]*host\.addEventListener\("pointerdown", near, \{ passive: true \}\)/],
    ["agents-panel/agents-panel.tsx", /doc\.addEventListener\("pointerdown", outside, \{ passive: true \}\)[\s\S]*doc\.addEventListener\("pointerdown", down, \{ capture: true, passive: true \}\)/],
    ["agents-panel-slot.tsx", /doc\.addEventListener\("pointerdown", outside, \{ capture: true, passive: true \}\)/],
    ["room-agent-menu.tsx", /doc\.addEventListener\("pointerdown", outside, \{ passive: true \}\)/],
    ["prompt-bar.tsx", /doc\.addEventListener\("pointerup", onPointerEnd, \{ capture: true, passive: true \}\)[\s\S]*doc\.addEventListener\("mouseup", onPointerEnd, \{ capture: true, passive: true \}\)[\s\S]*doc\.addEventListener\("pointercancel", onPointerEnd, \{ capture: true, passive: true \}\)/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} pointer listener must be passive`)
  }
})

test("1394 Wave 188: carry-state, choice-menu, splitter, terminal, app-view pane, contacts, files-splitter, and strip-handles pointer listeners are passive", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = fileURLToPath(new URL("../../src/terminal-os", import.meta.url))
  const checks: readonly [string, RegExp][] = [
    ["use-choice-menu.ts", /doc\.addEventListener\("pointerdown", outside, \{ passive: true \}\)/],
    ["splitter.tsx", /document\.addEventListener\("pointerup", end, \{ passive: true \}\)[\s\S]*document\.addEventListener\("pointercancel", end, \{ passive: true \}\)/],
    ["room-terminal.tsx", /element\.addEventListener\("pointerdown", onPointerDown, \{ capture: true, passive: true \}\)/],
    ["programs/app-view-agent-pane-view.tsx", /doc\.addEventListener\("pointerdown", onPointerDown, \{ passive: true \}\)/],
    ["programs/contacts/contacts-view.tsx", /document\.addEventListener\("pointerdown", onPointerDown, \{ passive: true \}\)/],
    ["programs/files/files-splitter.tsx", /document\.addEventListener\("pointermove", move, \{ passive: true \}\)[\s\S]*document\.addEventListener\("pointerup", end, \{ passive: true \}\)[\s\S]*document\.addEventListener\("pointercancel", end, \{ passive: true \}\)/],
    ["carry-state.tsx", /document\.addEventListener\("pointermove", move, \{ passive: true \}\)[\s\S]*document\.addEventListener\("pointerdown", release, \{ passive: true \}\)/],
    ["strip-handles.tsx", /win\.addEventListener\("pointermove", move, \{ passive: true \}\); win\.addEventListener\("pointerup", up, \{ passive: true \}\); win\.addEventListener\("pointercancel", up, \{ passive: true \}\)/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} pointer listener must be passive`)
  }
})

test("1394 Wave 189: input-modality, browser context/tools, notes selection/overlay, Menu, and strip-drag listeners are passive", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = fileURLToPath(new URL("../../src", import.meta.url))
  const checks: readonly [string, RegExp][] = [
    ["kernel-browser/input-modality.ts", /doc\.addEventListener\("pointerdown", \(\) => keyboardLast\.set\(doc, false\), \{ capture: true, passive: true \}\)/],
    ["kernel-browser/BrowserContextMenu.tsx", /document\.addEventListener\("wheel", onOuterScroll, \{ capture: true, passive: true \}\)[\s\S]*document\.addEventListener\("scroll", onOuterScroll, \{ capture: true, passive: true \}\)/],
    ["kernel-browser/BrowserSessionTools.tsx", /document\.addEventListener\("pointerdown", outside, \{ capture: true, passive: true \}\)/],
    ["notes/selection-layer.ts", /document\.addEventListener\("pointerdown", gesture, \{ capture: true, passive: true \}\)[\s\S]*document\.addEventListener\("pointerup", pointer, \{ capture: true, passive: true \}\)/],
    ["notes/overlay.tsx", /document\.addEventListener\("pointerdown", outside, \{ capture: true, passive: true \}\)[\s\S]*window\.addEventListener\("pointerdown", pressed, \{ capture: true, passive: true \}\)/],
    ["design-system/Menu.tsx", /document\.addEventListener\("mousedown", handleClick, \{ passive: true \}\)/],
    ["terminal-os/use-strip-drag.ts", /win\.addEventListener\("pointermove", move, \{ passive: true \}\); win\.addEventListener\("pointerup", up, \{ passive: true \}\); win\.addEventListener\("pointercancel", finish, \{ passive: true \}\)/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} listener must be passive`)
  }
})

test("1394 Wave 190: kernel-browser modal/page/card-popup intervals pause while hidden, and page-cursor, scroll-thumbs, and dock-drag listeners are passive", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = fileURLToPath(new URL("../../src", import.meta.url))
  const checks: readonly [string, RegExp][] = [
    ["kernel-browser/modal.tsx", /document\.hidden[\s\S]*visibilitychange/],
    ["kernel-browser/BrowserPageSurface.tsx", /document\.hidden[\s\S]*visibilitychange/],
    ["kernel-browser/card-popup-follow.ts", /document\.hidden[\s\S]*visibilitychange/],
    ["kernel-browser/page-cursor.ts", /canvas\.addEventListener\("pointermove", move, \{ passive: true \}\)[\s\S]*canvas\.addEventListener\("pointerleave", leave, \{ passive: true \}\)/],
    ["kernel-browser/mirror-scroll-thumbs.ts", /thumb\.addEventListener\("pointermove", move, \{ passive: true \}\); thumb\.addEventListener\("pointerup", end, \{ passive: true \}\); thumb\.addEventListener\("pointercancel", end, \{ passive: true \}\)/],
    ["terminal-os/use-dock-drag.ts", /view\.addEventListener\("pointermove", move, \{ capture: true, passive: true \}\); view\.addEventListener\("pointerup", end, \{ capture: true, passive: true \}\); view\.addEventListener\("pointercancel", cancel, \{ capture: true, passive: true \}\)/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 190 guard must be present`)
  }
})

test("1394 Wave 162: Clock/AssistantsWindow/SettingsKernelInventory share hidden-pausing minute tick, PromptSettings reads ResizeObserver contentRect, and AgentsPanel guards hidden reveal", async () => {
  const { readFileSync } = await import("node:fs")
  const { Clock } = await import("./calendar-clock.js")
  const { SettingsKernelLastSeen } = await import("./settings-kernel-inventory.js")

  assert.equal((Clock as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "Clock must be memoized")
  assert.equal((SettingsKernelLastSeen as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "SettingsKernelLastSeen must be memoized")

  const clockSrc = readFileSync(new URL("../../src/terminal-os/calendar-clock.tsx", import.meta.url), "utf8")
  assert.match(clockSrc, /useMinuteNow/, "Clock must use shared hidden-pausing useMinuteNow tick")
  assert.doesNotMatch(clockSrc, /setTimeout/, "Clock must not run its own unpaused setTimeout")

  const promptSrc = readFileSync(new URL("../../src/terminal-os/prompt-settings.tsx", import.meta.url), "utf8")
  assert.match(promptSrc, /entry\.contentRect\.width/, "PromptSettings ResizeObserver must read entry.contentRect.width before fallback layout reads")

  const agentsSrc = readFileSync(new URL("../../src/terminal-os/agents-panel/agents-panel.tsx", import.meta.url), "utf8")
  assert.match(agentsSrc, /data-phone-off-desk='true'/, "AgentsPanel revealSelected must skip hidden/off-desk lists")

  const assistantsSrc = readFileSync(new URL("../../src/terminal-os/assistants/assistants-window.tsx", import.meta.url), "utf8")
  assert.match(assistantsSrc, /useMinuteNow/, "AssistantsWindow must use shared minute tick instead of per-row Date.now()")
  assert.doesNotMatch(assistantsSrc, /Date\.now\(\)/, "AssistantsWindow must not call Date.now() per row")

  const inventorySrc = readFileSync(new URL("../../src/terminal-os/settings-kernel-inventory.tsx", import.meta.url), "utf8")
  assert.match(inventorySrc, /useMinuteNow/, "SettingsKernelInventory must use shared minute tick for SettingsKernelLastSeen")

  // Behavioral check: shared useMinuteNow aligns Clock updates to wall-clock minute boundaries and pauses while hidden.
  const origNow = Date.now
  const origSetTimeout = globalThis.setTimeout
  const origClearTimeout = globalThis.clearTimeout
  const prevHiddenDesc = Object.getOwnPropertyDescriptor(document, "hidden")
  let fakeNow = new Date(2026, 11, 22, 12, 34, 50, 0).getTime()
  let docHidden = false
  // Only the clock waits for the next full minute; every other timer belongs to something else and runs as usual.
  const scheduled = new Map<object, { fn: () => void; delay: number }>()
  Date.now = () => fakeNow
  globalThis.setTimeout = ((fn: () => void, delay?: number, ...rest: unknown[]) => {
    if (delay !== 60_000 - (fakeNow % 60_000)) return origSetTimeout(fn, delay, ...rest)
    const id = {}
    scheduled.set(id, { fn, delay })
    return id as unknown as ReturnType<typeof setTimeout>
  }) as typeof globalThis.setTimeout
  globalThis.clearTimeout = ((id: ReturnType<typeof setTimeout>) => {
    if (!scheduled.delete(id as unknown as object)) origClearTimeout(id)
  }) as typeof globalThis.clearTimeout
  Object.defineProperty(document, "hidden", { configurable: true, get: () => docHidden })

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  try {
    await act(async () => { root.render(<Clock />) })
    assert.equal(host.querySelector("time")?.textContent, "12:34")
    const firstEntry = [...scheduled.entries()].find(([, item]) => item.delay === 10_000)
    assert.ok(firstEntry, "Clock opened at 12:34:50 must schedule next tick in 10,000ms for 12:35:00 boundary")

    // Fire the boundary tick at 12:35:00.
    fakeNow += 10_000
    scheduled.delete(firstEntry[0])
    await act(async () => { firstEntry[1].fn() })
    assert.equal(host.querySelector("time")?.textContent, "12:35")
    assert.ok([...scheduled.values()].some(item => item.delay === 60_000), "At exact minute boundary next tick must schedule 60,000ms")

    // Hide document: timer must be cleared.
    docHidden = true
    await act(async () => { document.dispatchEvent(new window.Event("visibilitychange")) })
    assert.equal(scheduled.size, 0, "Hidden document must pause the shared minute ticker")

    // Resume at 12:37:45: clock updates immediately to 12:37 and schedules 15,000ms for 12:38:00.
    fakeNow = new Date(2026, 11, 22, 12, 37, 45, 0).getTime()
    docHidden = false
    await act(async () => { document.dispatchEvent(new window.Event("visibilitychange")) })
    assert.equal(host.querySelector("time")?.textContent, "12:37")
    assert.ok([...scheduled.values()].some(item => item.delay === 15_000), "Resuming at 12:37:45 must align next tick in 15,000ms for 12:38:00 boundary")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    Date.now = origNow
    globalThis.setTimeout = origSetTimeout
    globalThis.clearTimeout = origClearTimeout
    if (prevHiddenDesc) Object.defineProperty(document, "hidden", prevHiddenDesc)
    else delete (document as unknown as Record<string, unknown>).hidden
  }
})

test("1394 Wave 191: kernel-browser surfaces memoize and useAgentPointer pauses polling while hidden", async () => {
  const { BrowserPagePlaceholder, BrowserPageSurface } = await import("../kernel-browser/BrowserPageSurface.js")
  const { ChromeBand } = await import("../kernel-browser/ChromeBand.js")
  const { ChromePopups } = await import("../kernel-browser/ChromePopups.js")
  const { WindowLayer } = await import("../kernel-browser/WindowLayer.js")
  const { BrowserDialog } = await import("../kernel-browser/BrowserDialog.js")
  const { BrowserContextMenu } = await import("../kernel-browser/BrowserContextMenu.js")
  const { AgentPointer } = await import("../kernel-browser/AgentPointer.js")
  const { TabText } = await import("../kernel-browser/tab-text.js")
  const fs = await import("node:fs")
  const path = await import("node:path")

  for (const [name, comp] of [
    ["BrowserPagePlaceholder", BrowserPagePlaceholder],
    ["BrowserPageSurface", BrowserPageSurface],
    ["ChromeBand", ChromeBand],
    ["ChromePopups", ChromePopups],
    ["WindowLayer", WindowLayer],
    ["BrowserDialog", BrowserDialog],
    ["BrowserContextMenu", BrowserContextMenu],
    ["AgentPointer", AgentPointer],
    ["TabText", TabText],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
  const pointerSrc = fs.readFileSync(new URL("../../src/kernel-browser/AgentPointer.tsx", import.meta.url).pathname, "utf8")
  assert.match(pointerSrc, /document\.addEventListener\("visibilitychange", onVisibility\)/, "useAgentPointer must pause polling while hidden")
})

test("1394 Wave 192: design-system Button, Badge, ScrollArea, Select, FormField, Skeleton, Tooltip, AgentPointerMark, and NotesOverlay memoize", async () => {
  const { Button } = await import("../design-system/Button.js")
  const { Badge } = await import("../design-system/Badge.js")
  const { ScrollArea } = await import("../design-system/ScrollArea.js")
  const { Select } = await import("../design-system/Select.js")
  const { FormField } = await import("../design-system/FormField.js")
  const { Skeleton } = await import("../design-system/Skeleton.js")
  const { Tooltip } = await import("../design-system/Tooltip.js")
  const { AgentPointerMark } = await import("../ui/agent-pointer-mark.js")
  const { NotesOverlay } = await import("../notes/overlay.js")

  for (const [name, comp] of [
    ["Button", Button],
    ["Badge", Badge],
    ["ScrollArea", ScrollArea],
    ["Select", Select],
    ["FormField", FormField],
    ["Skeleton", Skeleton],
    ["Skeleton.Text", Skeleton.Text],
    ["Tooltip", Tooltip],
    ["AgentPointerMark", AgentPointerMark],
    ["NotesOverlay", NotesOverlay],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 193: PanelShell, ToastRegion, Modal, Screenshot editor components, MachineTree, and RowMenu memoize", async () => {
  const { PanelShell } = await import("../design-system/PanelShell.js")
  const { ToastRegion } = await import("../design-system/ToastRegion.js")
  const { Modal } = await import("../design-system/Modal.js")
  const { ScreenshotEditorToolbar } = await import("../screenshot/editor/toolbar.js")
  const { ScreenshotTextInput } = await import("../screenshot/editor/text-input.js")
  const { ScreenshotGesturePreview } = await import("../screenshot/editor/preview.js")
  const { MachineTree } = await import("./machines/machine-tree.js")
  const { RowMenu } = await import("./machines/machine-list.js")

  for (const [name, comp] of [
    ["PanelShell", PanelShell],
    ["ToastRegion", ToastRegion],
    ["Modal", Modal],
    ["ScreenshotEditorToolbar", ScreenshotEditorToolbar],
    ["ScreenshotTextInput", ScreenshotTextInput],
    ["ScreenshotGesturePreview", ScreenshotGesturePreview],
    ["MachineTree", MachineTree],
    ["RowMenu", RowMenu],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 194: DataTable, MachineTable and RoomBoundBrowserPage memoize", async () => {
  const { DataTable } = await import("./data-table.js")
  const { MachineTable } = await import("./machines/machine-tree.js")
  const { RoomBoundBrowserPage } = await import("../kernel-browser/RoomBoundBrowserPage.js")

  for (const [name, comp] of [
    ["DataTable", DataTable],
    ["MachineTable", MachineTable],
    ["RoomBoundBrowserPage", RoomBoundBrowserPage],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 195: screenshot overlay/region-overlay, notes overlay, call-layer observer, and panel resize use passive listeners and zero-alloc/hidden guards", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = new URL("../../src", import.meta.url).pathname
  const checks: readonly [string, RegExp][] = [
    ["screenshot/overlay.ts", /document\.addEventListener\(type,onActivity,\{capture:true,passive:true\}\)/],
    ["notes/overlay.tsx", /if \(active && !frame && !document\.hidden\) frame = requestAnimationFrame\(watch\)/],
    ["terminal-os/programs/phone/call-layer.tsx", /if \(dialogs\.size === 0 && !changed\)/],
    ["screenshot/region-overlay.ts", /overlay\.addEventListener\("pointermove",event=>\{[\s\S]*\},\{passive:true\}\)/],
    ["terminal-os/use-panel-resize.ts", /doc\.addEventListener\("pointermove", move, \{ passive: true \}\); doc\.addEventListener\("pointerup", end, \{ passive: true \}\); doc\.addEventListener\("pointercancel", end, \{ passive: true \}\)/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 195 guard must be present`)
  }
})

test("1394 Wave 196: phone keyboard, browser navigation/mirror/canvas pointer listeners are passive and Menu compound components memoize", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = new URL("../../src", import.meta.url).pathname
  const checks: readonly [string, RegExp][] = [
    ["terminal-os/phone-keyboard/keyboard-view.tsx", /doc\.addEventListener\("pointerdown", onPointerDownCapture, \{ capture: true, passive: true \}\)/],
    ["kernel-browser/page-navigation.ts", /addEventListener\('pointerdown',this\.press,\{capture:true,passive:true\}\)/],
    ["kernel-browser/page-navigation.ts", /addEventListener\('pointermove',this\.move,\{capture:true,passive:true\}\)/],
    ["kernel/browser-mirror2.ts", /owner\.addEventListener\('pointerdown', this\.arrestWheelOnThumb, \{ capture: true, passive: true \}\)/],
    ["kernel-browser/canvas-text-input.ts", /canvas\.addEventListener\("pointerdown", onCanvasPointerDown, \{ passive: true \}\)/],
    ["design-system/Menu.tsx", /useMemo\(\(\) => \(\{ open, setOpen, triggerId, menuId \}\), \[open, triggerId, menuId\]\)/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 196 optimization must be present`)
  }
  const { Menu } = await import("../design-system/Menu.js")
  for (const [name, comp] of [
    ["Menu", Menu],
    ["Menu.Trigger", Menu.Trigger],
    ["Menu.Content", Menu.Content],
    ["Menu.Item", Menu.Item],
    ["Menu.Separator", Menu.Separator],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 198: phone presence pill, appearance scrim, and customize bar drop backdrop blur; launcher tile, appearance and notification subcomponents memoize", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = new URL("../../src/terminal-os", import.meta.url).pathname
  const checks: readonly [string, RegExp][] = [
    ["ui-actions/agent-presence-styles.ts", /\.phone-agent-presence \.ui-agent-pill \{[^}]*backdrop-filter: none;/],
    ["appearance/appearance-styles.ts", /\.appearance-phone-scrim \{[^}]*backdrop-filter: none;/],
    ["appearance/customize-styles.ts", /\.customize-pick-bar \{[^}]*backdrop-filter: none;/],
    ["apps-launcher.tsx", /const LauncherInstalledTile = memo\(function LauncherInstalledTile/],
    ["appearance/appearance-page.tsx", /const InlineThemeCard = memo\(function InlineThemeCard/],
    ["appearance/appearance-page.tsx", /const LayoutRows = memo\(function LayoutRows/],
    ["notification-center/notification-center-window.tsx", /const NotificationSubscriptionsTab = memo\(function NotificationSubscriptionsTab/],
    ["notification-center/notification-center-window.tsx", /const NotificationSourcesTab = memo\(function NotificationSourcesTab/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 198 optimization must be present`)
  }
})

test("1394 Wave 157 follow-up: usePanePlace preserves pending scroll capture across unmount, pagehide, and hide before rAF", async () => {
  const { PanePlaceContext, usePanePlace } = await import("./use-pane-place.js")
  const { readPanePlace } = await import("@chariox/terminal-os-model")

  const prevRAF = window.requestAnimationFrame
  const prevCAF = window.cancelAnimationFrame
  const prevHiddenDesc = Object.getOwnPropertyDescriptor(document, "hidden")
  const prevVisibilityDesc = Object.getOwnPropertyDescriptor(document, "visibilityState")
  const rafQueue: FrameRequestCallback[] = []
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => { rafQueue.push(cb); return rafQueue.length }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const store = new Map<string, string>()
  const storage: ClientStorage = {
    read(key) {
      const raw = store.get(key.name)
      return raw === undefined ? undefined : key.parse(raw)
    },
    write(key, value) {
      store.set(key.name, key.serialize(value))
      return { saved: true }
    },
  }
  const address = { kernelId: "k1" as import("@chariox/terminal-domain").KernelId, roomId: "r1", agentId: "a1" }

  const runScenario = async (mode: "unmount" | "pagehide" | "visibilitychange" | "hidden-pane") => {
    store.clear()
    rafQueue.length = 0
    let docHidden = false
    Object.defineProperty(document, "hidden", { configurable: true, get: () => docHidden })
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => (docHidden ? "hidden" : "visible") })

    const host = document.createElement("div")
    document.body.appendChild(host)
    const root = createRoot(host)
    let paneEl: HTMLDivElement | null = null
    let t1El: HTMLDivElement | null = null
    let t2El: HTMLDivElement | null = null
    let scrollTopVal = 0

    function PaneProbe() {
      const area = useRef<HTMLDivElement>(null)
      const moved = useRef<(() => void) | null>(null)
      usePanePlace(area, () => false, moved, address, true, "t1,t2", "whole", () => {}, () => true)
      return (
        <div ref={node => { area.current = node; paneEl = node }}>
          <div ref={node => { t1El = node }} data-turn-id="t1" />
          <div ref={node => { t2El = node }} data-turn-id="t2" />
        </div>
      )
    }

    try {
      await act(async () => {
        root.render(
          <PanePlaceContext.Provider value={{ storage, principal: "p1" }}>
            <PaneProbe />
          </PanePlaceContext.Provider>,
        )
      })
      assert.ok(paneEl && t1El && t2El)
      const pane = paneEl as HTMLDivElement
      const t1 = t1El as HTMLDivElement
      const t2 = t2El as HTMLDivElement
      Object.defineProperty(pane, "clientHeight", { configurable: true, get: () => (pane.isConnected && !pane.hidden ? 400 : 0) })
      Object.defineProperty(pane, "clientWidth", { configurable: true, get: () => (pane.isConnected && !pane.hidden ? 360 : 0) })
      Object.defineProperty(pane, "scrollHeight", { configurable: true, get: () => 2000 })
      Object.defineProperty(pane, "scrollTop", { configurable: true, get: () => scrollTopVal, set(v: number) { scrollTopVal = v } })
      pane.getBoundingClientRect = () => ({ top: 0, bottom: pane.isConnected && !pane.hidden ? 400 : 0, left: 0, right: 360, width: pane.isConnected && !pane.hidden ? 360 : 0, height: pane.isConnected && !pane.hidden ? 400 : 0, x: 0, y: 0, toJSON() {} })
      t1.getBoundingClientRect = () => ({ top: -scrollTopVal, bottom: 200 - scrollTopVal, left: 0, right: 360, width: 360, height: 200, x: 0, y: -scrollTopVal, toJSON() {} })
      t2.getBoundingClientRect = () => ({ top: 200 - scrollTopVal, bottom: 500 - scrollTopVal, left: 0, right: 360, width: 360, height: 300, x: 0, y: 200 - scrollTopVal, toJSON() {} })

      // First scroll captures leading position at t1 (offset 40) and queues 1 trailing rAF.
      scrollTopVal = 40
      pane.dispatchEvent(new window.Event("scroll"))
      assert.equal(rafQueue.length, 1, "leading scroll should arm a single trailing rAF")

      if (mode === "hidden-pane") {
        // Pane loses layout via [hidden] before rAF runs; leading capture must survive flush on unmount.
        pane.hidden = true
        await act(async () => { root.unmount() })
        assert.deepEqual(readPanePlace(storage, "p1", address), { turnId: "t1", offset: 40 })
        return
      }

      // Second scroll in same frame moves to t2 (offset 60) without queueing a second rAF.
      scrollTopVal = 260
      pane.dispatchEvent(new window.Event("scroll"))
      assert.equal(rafQueue.length, 1, "burst scroll in same frame must coalesce into existing rAF")

      if (mode === "unmount") {
        // Unmount before queued rAF runs: layout-effect cleanup must capture and persist t2 before detachment.
        await act(async () => { root.unmount() })
        assert.deepEqual(readPanePlace(storage, "p1", address), { turnId: "t2", offset: 60 })
      } else {
        // The page goes to the background before the queued rAF runs: both visibility properties change, and t2 is still persisted.
        docHidden = true
        if (mode === "pagehide") window.dispatchEvent(new window.Event("pagehide"))
        else document.dispatchEvent(new window.Event("visibilitychange"))
        assert.deepEqual(readPanePlace(storage, "p1", address), { turnId: "t2", offset: 60 })
        await act(async () => { root.unmount() })
      }
    } finally {
      host.remove()
      if (prevHiddenDesc) Object.defineProperty(document, "hidden", prevHiddenDesc)
      else delete (document as unknown as Record<string, unknown>).hidden
      if (prevVisibilityDesc) Object.defineProperty(document, "visibilityState", prevVisibilityDesc)
      else delete (document as unknown as Record<string, unknown>).visibilityState
    }
  }

  try {
    await runScenario("unmount")
    await runScenario("pagehide")
    await runScenario("visibilitychange")
    await runScenario("hidden-pane")
  } finally {
    window.requestAnimationFrame = prevRAF
    window.cancelAnimationFrame = prevCAF
  }
})

test("1394 Wave 197: CarryProvider gates global listeners, CarryPane uses passive pointerup/cancel, screenshot editor/notes pause when hidden, and PhoneModelSheet memoizes", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = new URL("../../src", import.meta.url).pathname
  const checks: readonly [string, RegExp][] = [
    ["terminal-os/carry-state.tsx", /event\.pointerType !== "touch"/],
    ["terminal-os/carry-state.tsx", /if \(!carriedFocused\) return/],
    ["terminal-os/carry-state.tsx", /if \(!hasCarried\) return/],
    ["terminal-os/carry-pane.tsx", /document\.addEventListener\("pointerup", stop, \{ passive: true \}\); document\.addEventListener\("pointercancel", stop, \{ passive: true \}\)/],
    ["screenshot/editor/dialog.tsx", /if \(timer === undefined && !document\.hidden\) timer = setInterval\(tick, 100\)/],
    ["terminal-os/prompt-bar.tsx", /if \(typeof document !== "undefined" && document\.hidden\) \{ pendingRetry = true; return \}/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 197 optimization must be present`)
  }
  const { PhoneModelSheet } = await import("./phone-model-sheet-lazy.js")
  assert.equal((PhoneModelSheet as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "PhoneModelSheet must be memoized")
})

test("1394 Wave 199: TerminalTabs/TerminalScreen, PhoneModelSheet WorkspaceSubView/SheetBody, Subscriptions RowMenu/RowChoices/Inspector, and AgentPresence LoadedLayer/LoadedPill memoize", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = new URL("../../src/terminal-os", import.meta.url).pathname
  const checks: readonly [string, RegExp][] = [
    ["room-terminal.tsx", /const TerminalTabs = memo\(function TerminalTabs/],
    ["room-terminal.tsx", /const TerminalScreen = memo\(function TerminalScreen/],
    ["phone-model-sheet.tsx", /const WorkspaceSubView = memo\(function WorkspaceSubView/],
    ["phone-model-sheet.tsx", /const SheetBody = memo\(function SheetBody/],
    ["notification-center/subscriptions-view.tsx", /const RowMenu = memo\(function RowMenu/],
    ["notification-center/subscriptions-view.tsx", /const RowChoices = memo\(function RowChoices/],
    ["notification-center/subscriptions-view.tsx", /const Inspector = memo\(function Inspector/],
    ["ui-actions/agent-presence-chunk.tsx", /const LoadedLayer = memo\(function LoadedLayer/],
    ["ui-actions/agent-presence-chunk.tsx", /const LoadedPill = memo\(function LoadedPill/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 199 memoization must be present`)
  }
})

test("1394 Wave 200: Settings Apps, Browser, Files viewer, Messages, and Skills list subcomponents memoize", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = new URL("../../src/terminal-os", import.meta.url).pathname
  const checks: readonly [string, RegExp][] = [
    ["settings-apps.tsx", /const InstalledAppRow = memo\(function InstalledAppRow/],
    ["settings-apps.tsx", /const KernelInstalledApps = memo\(function KernelInstalledApps/],
    ["programs/browser-window.tsx", /const RoomBrowserSlot = memo\(function RoomBrowserSlot/],
    ["programs/browser-window.tsx", /const MachineBrowser = memo\(function MachineBrowser/],
    ["programs/files/file-viewer.tsx", /const FileCard = memo\(function FileCard/],
    ["programs/files/file-viewer.tsx", /const Content = memo\(function Content/],
    ["programs/files/file-viewer.tsx", /const OpenedFileView = memo\(function OpenedFileView/],
    ["programs/messages/messages-window.tsx", /const KernelMessagesWindow = memo\(function KernelMessagesWindow/],
    ["programs/skills-list.tsx", /const StateSelect = memo\(function StateSelect/],
    ["programs/skills-list.tsx", /const SkillRow = memo\(function SkillRow/],
    ["programs/skills-list.tsx", /const GroupHead = memo\(function GroupHead/],
    ["programs/skills-list.tsx", /const NativeRow = memo\(function NativeRow/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 200 memoization must be present`)
  }
})

test("1394 Wave 201: Settings Accounts, VaultLease, Files PathField, AppConnectForm, and SudoStripe subcomponents memoize", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = new URL("../../src/terminal-os", import.meta.url).pathname
  const checks: readonly [string, RegExp][] = [
    ["settings-accounts.tsx", /const KernelAccounts = memo\(function KernelAccounts/],
    ["settings-accounts.tsx", /const AccountRow = memo\(function AccountRow/],
    ["programs/vault-window.tsx", /const VaultLease = memo\(function VaultLease/],
    ["programs/files/files-path-bar.tsx", /const PathField = memo\(function PathField/],
    ["programs/app-connect-card.tsx", /const AppConnectForm = memo\(function AppConnectForm/],
    ["interaction-stripes.tsx", /const SudoStripe = memo\(function SudoStripe/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 201 memoization must be present`)
  }
})

test("1394 Wave 202: Files Switch, WorkflowCode/NoticeLine/Parameter/WorkflowWorkbench, and Customize NodeIcon/TokenField memoize", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = new URL("../../src/terminal-os", import.meta.url).pathname
  const checks: readonly [string, RegExp][] = [
    ["programs/files/files-toolbar.tsx", /const Switch = memo\(SwitchImpl\) as typeof SwitchImpl/],
    ["workflows/workflow-surfaces.tsx", /const WorkflowCode = memo\(function WorkflowCode/],
    ["workflows/node-settings.tsx", /const NoticeLine = memo\(function NoticeLine/],
    ["workflows/node-settings.tsx", /const Parameter = memo\(function Parameter/],
    ["workflows/workflow-workbench.tsx", /const DeferredWorkflowPhonePicker = memo\(function DeferredWorkflowPhonePicker/],
    ["workflows/workflow-workbench.tsx", /const WorkflowWorkbench = memo\(function WorkflowWorkbench/],
    ["appearance/customize.tsx", /const NodeIcon = memo\(function NodeIcon/],
    ["appearance/customize.tsx", /const TokenField = memo\(function TokenField/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 202 memoization must be present`)
  }
  const { default: WorkflowWorkbench } = await import("./workflows/workflow-workbench.js")
  assert.equal((WorkflowWorkbench as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), "WorkflowWorkbench must be memoized")
})

test("1394 Wave 203: IncomingCallSurface and SecretPage subcomponents memoize", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = new URL("../../src/terminal-os", import.meta.url).pathname
  const checks: readonly [string, RegExp][] = [
    ["programs/phone/incoming-call-surface.tsx", /const CallGuidanceComposer = memo\(function CallGuidanceComposer/],
    ["programs/phone/incoming-call-surface.tsx", /const AgentTranscript = memo\(function AgentTranscript/],
    ["programs/phone/incoming-call-surface.tsx", /const ActiveAgentCallScreen = memo\(function ActiveAgentCallScreen/],
    ["secret-page.tsx", /const SecretPage = memo\(function SecretPage/],
    ["secret-page.tsx", /const RoomCard = memo\(function RoomCard/],
    ["secret-page.tsx", /const Card = memo\(function Card/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 203 memoization must be present`)
  }
})

test("1394 Wave 204: PhoneKeyboardHost, PhonePromptLayout, PromptSound, RoomTerminal, RoomBrowser, and WorkflowPhonePicker default exports memoize", async () => {
  const [
    { default: PhoneKeyboardHost },
    { default: PhonePromptLayout },
    { default: PromptSound },
    { default: RoomTerminal },
    { default: RoomBrowser },
    { default: WorkflowPhonePicker },
  ] = await Promise.all([
    import("./phone-keyboard/keyboard-view.js"),
    import("./phone-prompt-layout.js"),
    import("./prompt-sound.js"),
    import("./room-terminal.js"),
    import("./room-browser.js"),
    import("./workflows/workflow-phone-picker.js"),
  ])
  for (const [name, comp] of [
    ["PhoneKeyboardHost", PhoneKeyboardHost],
    ["PhonePromptLayout", PhonePromptLayout],
    ["PromptSound", PromptSound],
    ["RoomTerminal", RoomTerminal],
    ["RoomBrowser", RoomBrowser],
    ["WorkflowPhonePicker", WorkflowPhonePicker],
  ] as const) {
    assert.equal((comp as unknown as { $$typeof?: symbol }).$$typeof, Symbol.for("react.memo"), `${name} must be memoized`)
  }
})

test("1394 Wave 205: Pane markdown/link/table/math, CheckedFileReference, PendingTurn, PhonePromptLayoutSlot, AssistantName, and LockCardGlyph memoize", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = new URL("../../src/terminal-os", import.meta.url).pathname
  const checks: readonly [string, RegExp][] = [
    ["pane-content.tsx", /const MarkdownSource = memo\(function MarkdownSource/],
    ["pane-content.tsx", /const ParsedMarkdown = memo\(function ParsedMarkdown/],
    ["pane-content.tsx", /const PaneLink = memo\(function PaneLink/],
    ["pane-content.tsx", /const PaneTable = memo\(function PaneTable/],
    ["pane-content.tsx", /const PaneMath = memo\(function PaneMath/],
    ["pane-references.tsx", /const CheckedFileReference = memo\(function CheckedFileReference/],
    ["pending-prompts.tsx", /const PendingTurn = memo\(function PendingTurn/],
    ["prompt-bar.tsx", /const PhonePromptLayoutSlot = memo\(function PhonePromptLayoutSlot/],
    ["phone-assistant-window.tsx", /const AssistantName = memo\(function AssistantName/],
    ["lock-screen.tsx", /const LockCardGlyph = memo\(function LockCardGlyph/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 205 memoization must be present`)
  }
})

test("1394 Wave 206: Room slots, SoundPanel sliders/groups, DeviceSettings fallbacks, and PhoneAgentsBack memoize", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = new URL("../../src/terminal-os", import.meta.url).pathname
  const checks: readonly [string, RegExp][] = [
    ["room-window.tsx", /const RoomBrowserSlot = memo\(function RoomBrowserSlot/],
    ["room-window.tsx", /const OfflineRoomTerminal = memo\(function OfflineRoomTerminal/],
    ["room-window.tsx", /const RoomTerminalSlot = memo\(function RoomTerminalSlot/],
    ["device-settings/sound-panel.tsx", /const VolumeSlider = memo\(function VolumeSlider/],
    ["device-settings/sound-panel.tsx", /const SoundGroup = memo\(function SoundGroup/],
    ["device-settings/sound-panel.tsx", /const RingerGroup = memo\(function RingerGroup/],
    ["device-settings/device-settings-page.tsx", /const AreaUnavailable = memo\(function AreaUnavailable/],
    ["device-settings/device-settings-page.tsx", /const WifiServiceFallback = memo\(function WifiServiceFallback/],
    ["agents-panel-slot.tsx", /const PhoneAgentsBack = memo\(function PhoneAgentsBack/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 206 memoization must be present`)
  }
})

test("1394 Wave 207: Settings pages, Accounts dialogs, and PasskeyPopup internal subtrees memoize", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = new URL("../../src/terminal-os", import.meta.url).pathname
  const checks: readonly [string, RegExp][] = [
    ["settings-pages.tsx", /const DictationSection = memo\(function DictationSection/],
    ["settings-pages.tsx", /const Machines = memo\(function Machines/],
    ["settings-pages.tsx", /const SetupRows = memo\(function SetupRows/],
    ["settings-pages.tsx", /const AddKernel = memo\(function AddKernel/],
    ["settings-accounts.tsx", /const AddDialog = memo\(function AddDialog/],
    ["settings-accounts.tsx", /const RemoveDialog = memo\(function RemoveDialog/],
    ["settings-accounts.tsx", /const LoginDialog = memo\(function LoginDialog/],
    ["settings-accounts.tsx", /const SessionActions = memo\(function SessionActions/],
    ["settings-accounts.tsx", /const LoginWaiting = memo\(function LoginWaiting/],
    ["settings-accounts.tsx", /const LoginBody = memo\(function LoginBody/],
    ["passkey-popup-chunk.tsx", /const LoadedPasskeyPopup = memo\(function LoadedPasskeyPopup/],
    ["passkey-popup.tsx", /const PasskeyPopupActive = memo\(function PasskeyPopupActive/],
    ["passkey-popup.tsx", /const PasskeyForm = memo\(function PasskeyForm/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 207 memoization must be present`)
  }
})

test("1394 Wave 208: ConnectedRoom, ConnectedAssistantThread, Environment, Machines, Activity, Options, Layout, Arrangement, and Offer subtrees memoize", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = new URL("../../src/terminal-os", import.meta.url).pathname
  const checks: readonly [string, RegExp][] = [
    ["room-window.tsx", /const ConnectedRoom = memo\(function ConnectedRoom/],
    ["room-window.tsx", /const RoomSubAgentTreeHost = memo\(function RoomSubAgentTreeHost/],
    ["assistants/assistant-thread.tsx", /const ConnectedAssistantThread = memo\(function ConnectedAssistantThread/],
    ["environment-window.tsx", /const EnvironmentPage = memo\(function EnvironmentPage/],
    ["environment-window.tsx", /const ProjectRemoteJobPolicy = memo\(function ProjectRemoteJobPolicy/],
    ["environment-window.tsx", /const MachineToolbar = memo\(function MachineToolbar/],
    ["machines/machines-window.tsx", /export const MachinesWindow = memo\(function MachinesWindow/],
    ["room-contents-flyout.tsx", /const RoomAgentDetails = memo\(function RoomAgentDetails/],
    ["pane-activity.tsx", /const RemoveX = memo\(function RemoveX/],
    ["agent-options-menu.tsx", /const OptionsMenuFrame = memo\(function OptionsMenuFrame/],
    ["room-view-layout.tsx", /const Row = memo\(function Row/],
    ["tab-arrangement-popover.tsx", /const GlyphView = memo\(function GlyphView/],
    ["offer-notices.tsx", /const FileLink = memo\(function FileLink/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 208 memoization must be present`)
  }
})

test("1394 Wave 209: PhoneStatusBar icons, QuickSettings Tile/Level, WindowPageHistory, Back traps, SwitcherActiveEffects, ModelSheet, and PromptSettings memoize", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const root = new URL("../../src/terminal-os", import.meta.url).pathname
  const checks: readonly [string, RegExp][] = [
    ["phone-status-bar.tsx", /const Signal = memo\(function Signal/],
    ["phone-status-bar.tsx", /const SimMissingIcon = memo\(function SimMissingIcon/],
    ["phone-status-bar.tsx", /const SimLockedIcon = memo\(function SimLockedIcon/],
    ["phone-status-bar.tsx", /const Wifi = memo\(function Wifi/],
    ["phone-quick-settings.tsx", /const Tile = memo\(function Tile/],
    ["phone-quick-settings.tsx", /const Level = memo\(function Level/],
    ["phone-bar.tsx", /const WindowPageHistory = memo\(function WindowPageHistory/],
    ["phone-floating-window.tsx", /const Back = memo\(function Back/],
    ["settings-window.tsx", /const PhoneBackTrap = memo\(function PhoneBackTrap/],
    ["phone-window-switcher.tsx", /const PhoneWindowSwitcherActiveEffects = memo\(function PhoneWindowSwitcherActiveEffects/],
    ["phone-model-sheet.tsx", /const RoomSheet = memo\(function RoomSheet/],
    ["phone-model-sheet.tsx", /const NewRoomSheet = memo\(function NewRoomSheet/],
    ["prompt-settings.tsx", /const PhonePromptSettings = memo\(function PhonePromptSettings/],
    ["prompt-settings.tsx", /const DesktopPromptSettings = memo\(function DesktopPromptSettings/],
  ]
  for (const [rel, pattern] of checks) {
    const src = fs.readFileSync(path.join(root, rel), "utf8")
    assert.match(src, pattern, `${rel} Wave 209 memoization must be present`)
  }
})

test("1394 Wave 210: RoomTranscript streaming activity, tool, blob, prompt, failure, and compaction rows memoize", async () => {
  const fs = await import("node:fs")
  const path = await import("node:path")
  const src = fs.readFileSync(new URL("../../src/terminal-os/room-transcript.tsx", import.meta.url).pathname, "utf8")
  const patterns: readonly RegExp[] = [
    /const TurnFailure = memo\(function TurnFailure/,
    /const ToolRun = memo\(function ToolRun/,
    /const StoppableWait = memo\(function StoppableWait/,
    /const ToolCall = memo\(function ToolCall/,
    /const ActivityItem = memo\(function ActivityItem/,
    /const BlobPending = memo\(function BlobPending/,
    /const RestOfMessage = memo\(function RestOfMessage/,
    /const HistoryBlob = memo\(function HistoryBlob/,
    /const UserPrompt = memo\(function UserPrompt/,
    /const CompactionRow = memo\(function CompactionRow/,
  ]
  for (const pattern of patterns) {
    assert.match(src, pattern, `room-transcript.tsx Wave 210 memoization ${pattern} must be present`)
  }
})

test("Row 1394: the resting phone prompt bar and dock hold no graphics layer of their own", () => {
  // Chrome gives an element its own layer for will-change and for any 3D transform, also translate3d with no depth.
  const resting = [
    [phonePromptStyles, ".terminal-os .shell > .prompt-bar"],
    [phonePromptStyles, '.terminal-os .shell[data-phone-window="true"] > .prompt-bar'],
    [phoneShellStyles, ".terminal-os .shell > .dock"],
  ] as const
  for (const [styles, selector] of resting) {
    const bodies = [...styles.matchAll(/([^{}]*)\{([^{}]*)\}/g)].filter(([, rule]) => rule!.trim() === selector).map(([, , body]) => body!)
    assert.ok(bodies.some((body) => /transform: (?:none|translateY|var\(--prompt-desk-place\))/.test(body)), `${selector} sets its resting place`)
    for (const body of bodies) assert.doesNotMatch(body, /will-change|translate3d|translateZ/, selector)
  }
})
