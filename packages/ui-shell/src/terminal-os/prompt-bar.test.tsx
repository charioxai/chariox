// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import type { CaptureDeps } from "../screenshot/overlay.js"
import { originalImage } from "../screenshot/editor/version.js"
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

test("the prompt of a Room whose agents are all hidden says so, not that it has none", async t => {
  const shell = await mount(t)
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  assert.doesNotMatch(input(shell).placeholder, /hidden/)
  await act(async () => { await shell.navigator.prompts.hideAgent({ kernelId: shell.kernel.kernelId, sessionId: "room-1", agentId: "agent-1" }, true) })
  assert.equal(input(shell).placeholder, "Agent hidden. Unhide it to write to it.")
})

test("with no focused agent, an empty Room offers the first assistant and a hidden agent still needs unhiding", async t => {
  const kernel = new FakeKernel(id("k1"))
  kernel.hiddenIds.add("agent-1")
  kernel.emptyRoom = { id: "room-empty", alias: "Empty", pinned: true }
  const shell = await mount(t, { kernels: [kernel] })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  const front = async (frame: string) => {
    await act(async () => shell.doc.querySelector(`[data-window-id='${frame}']`)!.dispatchEvent(new window.MouseEvent("pointerdown", { bubbles: true, button: 0 })))
    assert.ok(shell.doc.querySelector(`[data-window-id='${frame}'][data-focused='true']`), `${frame} is in front`)
    return input(shell).placeholder
  }
  const hidden = "Agent hidden. Unhide it to write to it."
  assert.equal(input(shell).placeholder, hidden)
  await shell.openRoom("room-empty")
  assert.equal(await front("window-2"), "Ask an assistant…")
  assert.equal(shell.doc.querySelector("[data-prompt-bar]")?.getAttribute("data-composer-recipient"), "initial:k1")
  assert.equal(input(shell).readOnly, false)
  assert.equal(await front("window-1"), hidden)
})

test("Undo returns focus to the last agent even when an empty Room is in front", async t => {
  const kernel = new FakeKernel(id("k1"))
  kernel.emptyRoom = { id: "room-empty", alias: "Empty", pinned: true }
  const shell = await mount(t, { kernels: [kernel] })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  await shell.openRoom("room-empty")
  assert.equal(input(shell).placeholder, "Message reviewer…")
  await act(async () => {
    shell.navigator.prompts.deleteAgentWithUndo({ kernelId: kernel.kernelId, sessionId: "room-1", agentId: "agent-1" })
  })
  assert.equal(input(shell).placeholder, "Ask an assistant…")
  await shell.click("[data-action='undo-delete']")
  assert.equal(input(shell).placeholder, "Message reviewer…")
})

test("an empty Room explains how to add an agent when the machine cannot create an assistant", async t => {
  const kernel = new FakeKernel(id("k1"))
  kernel.emptyRoom = { id: "room-empty", alias: "Empty", pinned: true }
  const shell = await mount(t, { kernels: [kernel] })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1040 }))
  await shell.openRoom("room-empty")
  assert.equal(input(shell).placeholder, "This Room has no agent yet. Add one to start.")
})

test("row 3028: unfocused first-key capture and Backspace/Delete use execCommand so native Undo stays intact", async t => {
  const shell = await mount(t)
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1041 }))
  await shell.openRoom()
  const area = input(shell)
  const ViewKey = shell.doc.defaultView!.KeyboardEvent

  const calls: Array<[string, boolean, string | undefined]> = []
  ;(shell.doc as unknown as { execCommand: (cmd: string, ui?: boolean, val?: string) => boolean }).execCommand = (cmd, ui = false, val) => {
    calls.push([cmd, ui, val])
    const start = area.selectionStart ?? area.value.length
    const end = area.selectionEnd ?? start
    if (cmd === "insertText" && typeof val === "string") {
      area.value = area.value.slice(0, start) + val + area.value.slice(end)
      area.setSelectionRange(start + val.length, start + val.length)
      return true
    }
    if (cmd === "delete") {
      const from = start === end ? Math.max(0, start - 1) : start
      area.value = area.value.slice(0, from) + area.value.slice(end)
      area.setSelectionRange(from, from)
      return true
    }
    if (cmd === "forwardDelete") {
      const to = start === end ? Math.min(area.value.length, end + 1) : end
      area.value = area.value.slice(0, start) + area.value.slice(to)
      area.setSelectionRange(start, start)
      return true
    }
    return false
  }

  // Blur textarea so typing routes through document-level unfocused first-key capture.
  area.blur()
  await act(async () => { shell.doc.body.dispatchEvent(new ViewKey("keydown", { key: "h", bubbles: true, cancelable: true })) })
  assert.equal(area.value, "h")
  assert.deepEqual(calls[0], ["insertText", false, "h"], "unfocused printable first key must insert via execCommand('insertText')")

  // Blur again and press Backspace: must delete through execCommand('delete').
  area.blur()
  await act(async () => { shell.doc.body.dispatchEvent(new ViewKey("keydown", { key: "Backspace", bubbles: true, cancelable: true })) })
  assert.equal(area.value, "")
  assert.deepEqual(calls[1], ["delete", false, undefined], "unfocused Backspace must delete via execCommand('delete')")
})
