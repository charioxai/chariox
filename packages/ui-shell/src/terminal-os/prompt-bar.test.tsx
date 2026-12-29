// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import type { CaptureDeps } from "../screenshot/overlay.js"
import { originalImage } from "../screenshot/editor/version.js"
import { appears } from "./appears-test-support.js"
import { phonePromptStyles } from "./phone-prompt-styles.js"
import { phoneQuickStyles } from "./phone-quick-styles.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"

type Shell = Awaited<ReturnType<typeof mount>>
const input = (shell: Shell) => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!

test("WT-07 the Prompt bar has a field with plus, mute, microphone and Send icons", async t => {
  const shell = await mount(t)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.ok(shell.doc.querySelector("[data-prompt-bar]"))
  assert.equal(input(shell).placeholder, "Ask to start a new Room…")
  assert.deepEqual([...shell.doc.querySelectorAll("[data-prompt-bar] .prompt-plus, [data-prompt-bar] .prompt-toolbar button")].map(button => button.getAttribute("aria-label")), ["Add to the prompt", "Unmute", "Talk", "Use microphone", "Send prompt"])
  assert.ok(shell.doc.querySelector(".prompt-toolbar [data-action='attach-files']") === null, "files are added through plus")
  assert.ok(shell.doc.querySelector("[data-prompt-target], [data-action='capture-prompt'], [data-action='prompt-queue'], [data-action='prompt-commands'], [data-action='new-room']") === null)
})

test("row 1739: cancelling a pending capture while FileReader reads the PNG prevents committing it to the draft", async t => {
  let mounted: CaptureDeps | null = null
  const shell = await mount(t, {
    promptCapture: {
      mount: deps => { mounted = deps; return () => { mounted = null } },
      start: () => false,
      edit: async () => {},
      original: originalImage,
    },
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  const capture = mounted as CaptureDeps | null
  assert.ok(capture?.begin, "PromptBar must register CaptureDeps.begin")

  const OriginalFileReader = globalThis.FileReader
  let completeRead: (() => void) | null = null
  let startedRead: (() => void) | null = null
  const readStarted = new Promise<void>(resolve => { startedRead = resolve })
  class DelayedFileReader {
    result: string | null = null
    onload: (() => void) | null = null
    onerror: (() => void) | null = null
    readAsDataURL(_file: Blob) {
      startedRead?.()
      completeRead = () => {
        this.result = "data:image/png;base64,iVBORw0KGgo="
        this.onload?.()
      }
    }
  }
  globalThis.FileReader = DelayedFileReader as unknown as typeof FileReader
  try {
    let aborted = 0
    const pending = capture.begin({ width: 240, height: 120 }, () => { aborted += 1 })
    const tile = shell.doc.querySelector<HTMLElement>("[data-attachment-tile][data-kind='capturing']")
    assert.ok(tile, "pending capturing tile appears synchronously")
    const cancelBtn = tile.querySelector<HTMLButtonElement>("[data-action='cancel-capture']")
    assert.ok(cancelBtn, "pending capturing tile exposes a cancel button")

    const file = new File([new Uint8Array([137, 80, 78, 71])], "capture.png", { type: "image/png" })
    let finished: boolean | void | undefined
    const finishPromise = pending.finish(file, "chariox-terminal://screenshot/1", () => {}).then(result => { finished = result })
    await readStarted

    // User clicks × while FileReader.readAsDataURL is still in flight.
    await act(async () => { cancelBtn.click() })
    assert.equal(aborted, 1, "cancel click invokes capture abort callback")
    assert.equal(shell.doc.querySelector("[data-attachment-tile][data-kind='capturing']"), null, "pending tile disappears immediately on cancel")

    // FileReader finishes afterwards; the cancelled capture must NOT be committed to the draft.
    await act(async () => {
      completeRead?.()
      await finishPromise
    })
    assert.equal(finished, false, "finish returns false once cancelled before commit")
    assert.equal(shell.doc.querySelectorAll("[data-attachment-tile]").length, 0, "cancelled capture must not appear as an attachment")
  } finally {
    globalThis.FileReader = OriginalFileReader
  }
})

test("row 1813: context-window ring lives inside the + menu instead of the prompt bar on desktop and phone", async t => {
  for (const compact of [false, true]) {
    await t.test(compact ? "phone" : "desktop", async sub => {
      const shell = await mount(sub, {
      compact,
      beforeStart: ({ kernel }) => {
        const send = kernel.send.bind(kernel)
        kernel.send = async <T,>(request: Parameters<typeof send>[0]): Promise<T> => {
          if ("GetAgentUsageSnapshot" in request) {
            const asked = (request as { GetAgentUsageSnapshot: { session_id: string; agent_id: string } }).GetAgentUsageSnapshot
            return {
              AgentUsageSnapshot: {
                snapshot: {
                  session_id: asked.session_id,
                  agent_id: asked.agent_id,
                  route: { target: "local", target_kernel_id: "k1" },
                  context: { used_tokens: 42_000, limit_tokens: 200_000 },
                },
              },
            } as T
          }
          return send<T>(request)
        }
      },
    })
    await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
    await shell.openRoom()
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })

    assert.equal(
      shell.doc.querySelector("[data-prompt-bar] .prompt-toolbar .prompt-context-ring"),
      null,
      `compact=${compact}: context ring must not sit inside prompt toolbar`,
    )
    const plus = shell.doc.querySelector<HTMLButtonElement>("[data-prompt-bar] [data-action='prompt-plus']")!
    assert.ok(plus, "plus button present")
    await act(async () => { plus.click(); await new Promise(resolve => setTimeout(resolve, 25)) })
    const usageItem = shell.doc.querySelector<HTMLButtonElement>(".prompt-plus-menu [data-action='agent-usage']")
    assert.ok(usageItem, `compact=${compact}: usage item must appear inside + menu`)
    assert.ok(usageItem.querySelector(".prompt-context-ring"), `compact=${compact}: usage item renders the context ring`)
      await act(async () => { usageItem.click(); await new Promise(resolve => setTimeout(resolve, 25)) })
      assert.ok(shell.doc.querySelector("[data-agent-usage-menu]"), `compact=${compact}: clicking usage item opens AgentUsageMenu`)
    })
  }
})

test("row 1808: typing outside the prompt preserves the first letter and Ctrl/Cmd+A selects only the prompt", async t => {
  const shell = await mount(t)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  const area = input(shell)
  const ViewKey = shell.doc.defaultView!.KeyboardEvent

  // Focus on body: pressing the first letter focuses the prompt and inserts it instead of dropping it.
  area.blur()
  const firstKey = new ViewKey("keydown", { key: "H", bubbles: true, cancelable: true })
  await act(async () => { shell.doc.body.dispatchEvent(firstKey) })
  assert.equal(firstKey.defaultPrevented, true, "routed first character prevents stray button/page default")
  assert.equal(shell.doc.activeElement, area)
  assert.equal(area.value, "H", "first letter typed while unfocused must not be dropped")

  // Focus on a button with text already in the prompt: Ctrl+A selects only the prompt text, never the whole page.
  const plusBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='prompt-plus']")!
  plusBtn.focus()
  assert.equal(shell.doc.activeElement, plusBtn)
  const selectAll = new ViewKey("keydown", { key: "a", ctrlKey: true, bubbles: true, cancelable: true })
  await act(async () => { plusBtn.dispatchEvent(selectAll) })
  assert.equal(selectAll.defaultPrevented, true, "Ctrl+A outside text entry must not select whole screen")
  assert.equal(shell.doc.activeElement, area)
  assert.equal(area.selectionStart, 0)
  assert.equal(area.selectionEnd, 1)

  // Cmd+A also routes to the prompt and leaves other text inputs untouched.
  plusBtn.focus()
  const cmdA = new ViewKey("keydown", { key: "a", metaKey: true, bubbles: true, cancelable: true })
  await act(async () => { plusBtn.dispatchEvent(cmdA) })
  assert.equal(cmdA.defaultPrevented, true)
  assert.equal(shell.doc.activeElement, area)

  const otherInput = shell.doc.createElement("input")
  otherInput.type = "text"
  shell.doc.body.append(otherInput)
  otherInput.focus()
  const otherKey = new ViewKey("keydown", { key: "x", bubbles: true, cancelable: true })
  await act(async () => { otherInput.dispatchEvent(otherKey) })
  assert.equal(otherKey.defaultPrevented, false)
  assert.equal(area.value, "H")
  otherInput.remove()
})

test("row 1808: folded compact prompt unfolds synchronously before focusing or selecting", async t => {
  const shell = await mount(t, { compact: true })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const area = input(shell)
  const ViewKey = shell.doc.defaultView!.KeyboardEvent

  // Fold the phone prompt via + menu -> Hide prompt
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='prompt-plus']")!.click() })
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='hide-prompt']")!.click() })
  assert.equal(bar.getAttribute("data-phone-folded"), "true")

  // Spy on focus() to verify data-phone-folded is ALREADY false when focus() executes (otherwise display:none drops focus).
  let foldedAtFocus: string | null = null
  const origFocus = area.focus.bind(area)
  area.focus = ((opts?: FocusOptions) => {
    foldedAtFocus = bar.getAttribute("data-phone-folded")
    origFocus(opts)
  }) as typeof area.focus

  const key = new ViewKey("keydown", { key: "A", bubbles: true, cancelable: true })
  await act(async () => { shell.doc.body.dispatchEvent(key) })
  assert.equal(foldedAtFocus, "false", "prompt bar must unfold synchronously before textarea.focus() runs on first letter")
  assert.equal(area.value, "A")
  assert.equal(shell.doc.activeElement, area)

  // Fold again and press Ctrl+A: must unfold synchronously before focus() and select() run.
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='prompt-plus']")!.click() })
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='hide-prompt']")!.click() })
  assert.equal(bar.getAttribute("data-phone-folded"), "true")
  foldedAtFocus = null
  const ctrlA = new ViewKey("keydown", { key: "a", ctrlKey: true, bubbles: true, cancelable: true })
  await act(async () => { shell.doc.body.dispatchEvent(ctrlA) })
  assert.equal(foldedAtFocus, "false", "prompt bar must unfold synchronously before textarea.focus()/select() runs on Ctrl+A")
  assert.equal(shell.doc.activeElement, area)
  assert.equal(area.selectionStart, 0)
  assert.equal(area.selectionEnd, 1)
})

test("row 1808: clicking Show prompt unfolds synchronously and focuses the prompt without rAF stealing focus to +", async t => {
  const shell = await mount(t, { compact: true })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const area = input(shell)

  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='prompt-plus']")!.click() })
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='hide-prompt']")!.click() })
  assert.equal(bar.getAttribute("data-phone-folded"), "true")

  const showBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='show-prompt']")!
  await act(async () => { showBtn.click() })
  assert.equal(bar.getAttribute("data-phone-folded"), "false", "Show prompt unfolds synchronously")
  assert.equal(shell.doc.activeElement, area, "Show prompt focuses the prompt textarea immediately")
  // Wait past rAF to confirm focus is never stolen back to the + button while typing
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(shell.doc.activeElement, area, "focus stays in the prompt textarea after rAF")
})

test("row 1810 + row 2535: phone home edge and folded handle share one 20px strip where tap (with 5px tremble) unfolds without going Home and pull (including slow slanted pull) goes Home without unfolding", async t => {
  const shell = await mount(t, {
    compact: true,
    url: "https://app.test/terminal?kiosk=1&top_inset=32&machine=k1",
    entries: [{ kernelId: id("k1"), machineId: "machine-1", displayName: "Phone", issuer: "cloud", presence: "online" } as const],
  })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  await appears(() => shell.doc.querySelector(".phone-status-bar"), "the phone status bar mounts")
  const edge = shell.doc.querySelector<HTMLElement>(".phone-home-edge")!
  assert.ok(edge, ".phone-home-edge is mounted alongside the folded handle")
  edge.getBoundingClientRect = () => ({ top: 824, bottom: 844, left: 0, right: 390, width: 390, height: 20, x: 0, y: 824, toJSON() {} })

  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const shellEl = shell.doc.querySelector<HTMLElement>(".shell")!
  const desktop = shell.doc.querySelector<HTMLElement>(".shell > .desktop")!
  const area = input(shell)
  const ViewEvent = shell.doc.defaultView!.Event
  const touch = (el: Element, type: string, clientX: number, clientY: number, timeStamp = 100) => {
    const event = new ViewEvent(type, { bubbles: true, cancelable: true })
    const changedTouches = [{ clientX, clientY, identifier: 1, target: el }]
    Object.defineProperty(event, "timeStamp", { configurable: true, value: timeStamp })
    Object.assign(event, { touches: type === "touchend" || type === "touchcancel" ? [] : changedTouches, changedTouches })
    el.dispatchEvent(event)
    return event
  }
  const foldPrompt = async () => {
    await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='prompt-plus']")!.click() })
    await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='hide-prompt']")!.click() })
    assert.equal(bar.getAttribute("data-phone-folded"), "true")
    assert.equal(desktop.getAttribute("data-phone-folded-handle"), "true")
    assert.equal(edge.getAttribute("data-phone-folded-handle"), "true")
  }

  // 1. Fold via + -> Hide prompt: marks .desktop and .phone-home-edge without mutating .shell.
  await foldPrompt()
  assert.equal(bar.getAttribute("data-phone-folded-voice"), null)
  assert.equal(shellEl.getAttribute("data-phone-window"), "true")
  assert.equal(shellEl.getAttribute("data-phone-prompt-folded"), null, "folding must not mutate data-phone-prompt-folded on .shell")
  const showBtn = () => {
    const handle = shell.doc.querySelector<HTMLButtonElement>("[data-action='show-prompt']")!
    handle.getBoundingClientRect = () => ({ top: 824, bottom: 844, left: 147, right: 243, width: 96, height: 20, x: 147, y: 824, toJSON() {} })
    return handle
  }
  assert.equal(showBtn().getAttribute("aria-label"), "Show prompt")

  // 1b. Bottom-left and bottom-right corner taps on .phone-home-edge (outside the centered 96x20 handle) must NOT unfold the prompt.
  for (const cornerX of [24, 366]) {
    let cornerEnd!: Event
    await act(async () => {
      touch(edge, "touchstart", cornerX, 834, 80)
      assert.equal(showBtn().getAttribute("data-pressed"), null, "corner touch must not highlight the centered handle")
      cornerEnd = touch(edge, "touchend", cornerX, 834, 120)
    })
    assert.equal(bar.getAttribute("data-phone-folded"), "true", `corner tap at x=${cornerX} must not unfold the prompt`)
    assert.equal(cornerEnd.defaultPrevented, false, `corner tap at x=${cornerX} leaves touchend unprevented`)
  }

  // 1c. With a nonzero bottom safe-area inset, a centered tap on .phone-home-edge BELOW the 96x20 handle must NOT unfold the prompt.
  {
    const handle = shell.doc.querySelector<HTMLButtonElement>("[data-action='show-prompt']")!
    handle.getBoundingClientRect = () => ({ top: 790, bottom: 810, left: 147, right: 243, width: 96, height: 20, x: 147, y: 790, toJSON() {} })
    let belowEnd!: Event
    await act(async () => {
      touch(edge, "touchstart", 195, 828, 90)
      assert.equal(handle.getAttribute("data-pressed"), null, "touch below the handle in safe-area inset must not highlight the handle")
      belowEnd = touch(edge, "touchend", 195, 828, 130)
    })
    assert.equal(bar.getAttribute("data-phone-folded"), "true", "tap below the handle in safe-area inset must leave the prompt folded")
    assert.equal(belowEnd.defaultPrevented, false, "tap below the handle leaves touchend unprevented")
  }

  // 2. Tap with 5px trembling (dx=3, dy=-4, hypot=5 <= 8) on the handle unfolds without going Home and prevents trailing synthetic click.
  let tapEnd!: Event
  await act(async () => {
    const handle = showBtn()
    touch(handle, "touchstart", 195, 834, 100)
    touch(handle, "touchmove", 198, 830, 140)
    tapEnd = touch(handle, "touchend", 197, 831, 180)
  })
  assert.equal(tapEnd.defaultPrevented, true, "folded handle tap must preventDefault() on touchend so Chrome's trailing click cannot hit the unfolded prompt bar")
  assert.equal(bar.getAttribute("data-phone-folded"), "false", "tap with 5px trembling unfolds immediately")
  assert.equal(desktop.getAttribute("data-phone-folded-handle"), null, "unfolding clears .desktop marker")
  assert.equal(edge.getAttribute("data-phone-folded-handle"), null, "unfolding clears .phone-home-edge marker")
  assert.equal(shellEl.getAttribute("data-phone-window"), "true", "tap with 5px trembling does not go Home")
  assert.equal(shell.doc.activeElement, area, "tap unfolds and focuses the prompt textarea")

  // 3. Re-fold; small sideways drag (> 8px, not an upward Home pull) neither unfolds nor goes Home.
  await foldPrompt()
  await act(async () => {
    const handle = showBtn()
    touch(handle, "touchstart", 195, 834, 200)
    touch(handle, "touchmove", 215, 832, 260)
    touch(handle, "touchend", 215, 832, 300)
  })
  assert.equal(bar.getAttribute("data-phone-folded"), "true", "movement over 8px must not unfold")
  assert.equal(shellEl.getAttribute("data-phone-window"), "true", "sideways drag must not go Home")

  // 4. Slow, slightly slanted pull-up starting on the handle goes Home and leaves prompt folded.
  await act(async () => {
    const handle = showBtn()
    touch(handle, "touchstart", 195, 834, 100)
    touch(handle, "touchmove", 202, 818, 350)
    touch(handle, "touchmove", 210, 795, 650)
    touch(handle, "touchmove", 217, 770, 950)
    touch(handle, "touchend", 217, 770, 1000)
  })
  assert.equal(shellEl.getAttribute("data-phone-window"), null, "slow, slightly slanted pull-up from the shared strip goes Home")
  assert.equal(bar.getAttribute("data-phone-folded"), "true", "pull-up to Home must not unfold the prompt")

  // 5. Reopen window: straight pull-up from .phone-home-edge also goes Home without unfolding.
  await shell.openRoom()
  assert.equal(shellEl.getAttribute("data-phone-window"), "true")
  assert.equal(bar.getAttribute("data-phone-folded"), "true")
  await act(async () => {
    touch(edge, "touchstart", 120, 836, 100)
    touch(edge, "touchend", 120, 680, 220)
  })
  assert.equal(shellEl.getAttribute("data-phone-window"), null, "pull-up from .phone-home-edge returns to Desk")
  assert.equal(bar.getAttribute("data-phone-folded"), "true", "pull-up from .phone-home-edge leaves prompt folded")
})

test("row 1810 + row 2535: phonePromptStyles and phoneQuickStyles share one 20px bottom strip with zero upward page overlap", () => {
  // Normal folded (no live voice): .window-layer reserve is 20px + safe-area-inset-bottom across Browser and all windows (with or without .phone-home-edge).
  assert.match(
    phonePromptStyles,
    /\.shell\s*>\s*\.desktop\[data-phone-folded-handle="true"\]\s*>\s*\.window-layer\s*\{\s*--phone-prompt-reserve:\s*calc\(var\(--px\)\s*\*\s*20\s*\+\s*env\(safe-area-inset-bottom\)\);/,
    "normal folded handle must set --phone-prompt-reserve to 20px + safe-area-inset-bottom on .desktop > .window-layer",
  )
  // Flush at bottom: 0 with pointer-events: none wrapper so bottom-right/left page corners stay completely unobstructed (Row 2535).
  assert.match(
    phonePromptStyles,
    /\.shell\[data-phone-window="true"\]\s*>\s*\.prompt-bar\[data-phone-folded="true"\]:not\(\[data-phone-folded-voice="true"\]\)\s*\{[^}]*transform:\s*none;[^}]*height:\s*calc\(var\(--px\)\s*\*\s*20\s*\+\s*env\(safe-area-inset-bottom\)\);[^}]*pointer-events:\s*none;/,
    "folded open-window prompt bar must sit flush at bottom:0 at 20px height with pointer-events:none",
  )
  // With .phone-home-edge present, phoneQuickStyles lifts only unfolded or folded-voice prompt bars (never the folded handle), shares the 20px bottom strip, and hides the duplicate home line so only the handle bar draws in the middle.
  assert.match(
    phoneQuickStyles,
    /\.terminal-os\[data-phone-status-bar="true"\]\s*>\s*\.shell\[data-phone-window="true"\]\s*>\s*\.prompt-bar:not\(\[data-phone-typing="true"\]\):not\(\[data-phone-folded="true"\]\)/,
    "phoneQuickStyles must not lift the normal folded handle above .phone-home-edge",
  )
  assert.match(
    phoneQuickStyles,
    /\.terminal-os\[data-phone-window="true"\]:not\(\[data-phone-overlay="true"\]\)\s*>\s*\.phone-home-edge\[data-phone-folded-handle="true"\]:not\(\[data-field-focused="true"\]\):not\(\[data-phone-typing="true"\]\)\s*\{\s*height:\s*calc\(var\(--px\)\s*\*\s*20\s*\+\s*env\(safe-area-inset-bottom\)\);/,
    "phoneQuickStyles must match .phone-home-edge to the shared 20px bottom strip when folded",
  )
  assert.match(
    phoneQuickStyles,
    /\.terminal-os\[data-phone-window="true"\]:not\(\[data-phone-overlay="true"\]\)\s*>\s*\.phone-home-edge\[data-phone-folded-handle="true"\]::after\s*\{\s*display:\s*none;/,
    "phoneQuickStyles must hide the duplicate home line while the folded handle bar is drawn in the middle",
  )
  assert.doesNotMatch(
    phoneQuickStyles,
    /--phone-prompt-reserve:\s*calc\(var\(--px\)\s*\*\s*38/,
    "single shared strip must not reserve 38px",
  )
  // Intentional bottom-edge grabber exception: hit box stays strictly 96x20px centered with touch-action: none (no upward reach over page content; shares bottom strip with Home).
  assert.match(
    phonePromptStyles,
    /\.prompt-bar\[data-phone-folded="true"\]:not\(\[data-phone-folded-voice="true"\]\)\s*>\s*\.phone-show-prompt\s*\{[^}]*pointer-events:\s*auto;[^}]*width:\s*calc\(var\(--px\)\s*\*\s*96\);[^}]*height:\s*calc\(var\(--px\)\s*\*\s*20\);[^}]*min-height:\s*0;[^}]*touch-action:\s*none;/,
    "folded handle hit box must stay strictly 96x20px with touch-action:none",
  )
  // Centered 40x4 visual grabber bar inside ::before using design tokens only (no raw px/color literals).
  assert.match(
    phonePromptStyles,
    /\.prompt-bar\[data-phone-folded="true"\]:not\(\[data-phone-folded-voice="true"\]\)\s*>\s*\.phone-show-prompt::before\s*\{[^}]*width:\s*calc\(var\(--px\)\s*\*\s*40\);[^}]*height:\s*calc\(var\(--px\)\s*\*\s*4\);[^}]*border-radius:\s*calc\(var\(--px\)\s*\*\s*999\);[^}]*background:\s*color-mix\(in srgb,\s*var\(--ink\)\s*28%,\s*transparent\);/,
    "folded grabber visual bar must be 40x4 pill using --px and --ink tokens",
  )
  // Folded live voice keeps the 44px touch-target Show prompt pill beside the voice End pill.
  assert.match(
    phonePromptStyles,
    /\.terminal-os\s+\.phone-show-prompt\s*\{[^}]*min-height:\s*var\(--touch-target\);/,
    "folded live voice keeps the full 44px touch-target Show prompt pill",
  )
})
test("the prompt of a Room whose agents are all hidden says so, not that it has none", async t => {
  const shell = await mount(t)
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  assert.doesNotMatch(input(shell).placeholder, /hidden/)
  await act(async () => { await shell.navigator.prompts.hideAgent({ kernelId: shell.kernel.kernelId, sessionId: "room-1", agentId: "agent-1" }, true) })
  assert.equal(input(shell).placeholder, "Agent hidden. Unhide it to write to it.")
})

test("moving between two Rooms that take no message, the prompt says why for the one in front", async t => {
  const kernel = new FakeKernel(id("k1"))
  kernel.hiddenIds.add("agent-1")
  kernel.emptyRoom = { id: "room-empty", alias: "Empty", pinned: true }
  const shell = await mount(t, { kernels: [kernel] })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  // From the empty Desk: the prompt now keeps to the Room the person opened until they move.
  await shell.openRoom()
  const front = async (frame: string) => {
    await act(async () => shell.doc.querySelector(`[data-window-id='${frame}']`)!.dispatchEvent(new window.MouseEvent("pointerdown", { bubbles: true, button: 0 })))
    assert.ok(shell.doc.querySelector(`[data-window-id='${frame}'][data-focused='true']`), `${frame} is in front`)
    return input(shell).placeholder
  }
  const hidden = "Agent hidden. Unhide it to write to it."
  assert.equal(input(shell).placeholder, hidden)
  await shell.openRoom("room-empty")
  assert.equal(await front("window-2"), "This Room has no agent yet. Add one to start.")
  assert.equal(await front("window-1"), hidden)
})
