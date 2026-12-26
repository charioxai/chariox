// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2232: On the phone there is no Escape key; while an agent is stoppable and text, a file, or dictation
// stands in the prompt field, a dedicated Stop button stays beside Send so the person can stop in one press
// without clearing or sending the draft.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { fireEvent } from "@testing-library/react"
import type { DictationRecorder } from "@chariox/terminal-domain"
import { appears } from "./appears-test-support.js"
import { id, mount } from "./shell-test-support.js"

type Shell = Awaited<ReturnType<typeof mount>>
const input = (shell: Shell) => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
const stopButtons = (shell: Shell) => [...shell.doc.querySelectorAll<HTMLButtonElement>("[data-prompt-bar] [data-action='stop-turn']")]
const sendButtons = (shell: Shell) => [...shell.doc.querySelectorAll<HTMLButtonElement>("[data-prompt-bar] [data-action='send-prompt']")]

function makeLiveDictationRecorder(): DictationRecorder {
  return {
    async begin() {
      return {
        async stop() {
          return new Uint8Array(16_000 * 2).fill(5)
        },
        abort() {},
      }
    },
  }
}

async function openWorkingRoom(
  t: import("node:test").TestContext,
  options: {
    readonly compact: boolean
    readonly stopEnds?: readonly { readonly kind: string; readonly label: string }[]
    readonly dictation?: DictationRecorder
    readonly localKernelId?: ReturnType<typeof id>
    readonly entries?: NonNullable<Parameters<typeof mount>[1]>["entries"]
  },
) {
  let resolveStop: (() => void) | null = null
  const shell = await mount(t, {
    compact: options.compact,
    ...(options.dictation ? { dictation: options.dictation } : {}),
    ...(options.localKernelId ? { localKernelId: options.localKernelId } : {}),
    ...(options.entries ? { entries: options.entries } : {}),
    beforeStart: ({ kernel }) => {
      kernel.working = true
      kernel.queuedPromptId = "queued-1"
      if (options.stopEnds) {
        kernel.agentLiveness = { stop_ends: options.stopEnds }
      }
      if (options.dictation) {
        kernel.dictation.configured = true
        kernel.dictation.service = "local"
        kernel.dictation.keyState = "not_required"
      }
    },
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await appears(() => shell.doc.querySelector("[data-prompt-bar] [data-action='stop-turn']"), "working agent starts with Stop")
  const holdStop = () => {
    shell.kernel.stopGate = new Promise<void>(resolve => { resolveStop = resolve })
  }
  const releaseStop = async () => {
    await act(async () => {
      resolveStop?.()
      resolveStop = null
      await new Promise(resolve => setTimeout(resolve, 20))
    })
  }
  return { shell, holdStop, releaseStop }
}

test("row 2232: phone keeps a one-press Stop button beside Send while text stands in the field, without losing the draft", async t => {
  const { shell, holdStop, releaseStop } = await openWorkingRoom(t, { compact: true })
  assert.equal(stopButtons(shell).length, 1, "empty working field shows one Stop button")
  assert.equal(sendButtons(shell).length, 0, "empty working field shows no separate Send button")

  await act(async () => {
    const area = input(shell)
    area.focus()
    fireEvent.input(area, { target: { value: "Follow up after this" } })
  })

  assert.equal(sendButtons(shell).length, 1, "text in field shows enabled Send to queue behind the turn")
  assert.equal(sendButtons(shell)[0]!.disabled, false)
  assert.equal(stopButtons(shell).length, 1, "phone still shows a one-press Stop button beside Send")
  assert.equal(stopButtons(shell)[0]!.disabled, false)
  assert.equal(stopButtons(shell)[0]!.getAttribute("aria-label"), "Stop turn")
  const toolbarActions = [...shell.doc.querySelectorAll("[data-prompt-bar] .prompt-toolbar button")]
    .map(button => button.getAttribute("data-action"))
  assert.equal(toolbarActions.at(-2), "stop-turn", "Stop sits immediately beside Send")
  assert.equal(toolbarActions.at(-1), "send-prompt", "Send remains the rightmost primary button")

  // Tapping Stop in one press sends CancelActivePrompt and keeps the typed draft untouched.
  holdStop()
  await act(async () => { stopButtons(shell)[0]!.click() })
  assert.equal(stopButtons(shell).length, 1, "in-flight Stop never duplicates the Stop button")
  assert.equal(sendButtons(shell).length, 1, "in-flight Stop keeps Send as Send")
  assert.equal(stopButtons(shell)[0]!.getAttribute("aria-label"), "Stopping…")
  assert.equal(stopButtons(shell)[0]!.getAttribute("aria-busy"), "true")
  const cancel = shell.kernel.requests.find(request => "CancelActivePrompt" in request)?.CancelActivePrompt as { target_agent_id: string } | undefined
  assert.equal(cancel?.target_agent_id, "agent-1", "one press sends CancelActivePrompt for the active agent")
  assert.equal(input(shell).value, "Follow up after this", "draft text stays intact after stopping")
  assert.equal(shell.kernel.requests.some(request => "SubmitPrompt" in request), false, "stopping never sends the draft")

  // Once the kernel accepts Stop, the separate Stop button disappears while Send stays ready for the draft.
  await releaseStop()
  assert.equal(stopButtons(shell).length, 0, "accepted Stop clears the separate Stop button")
  assert.equal(sendButtons(shell).length, 1, "Send stays ready for the preserved draft")
  assert.equal(sendButtons(shell)[0]!.disabled, false)
  assert.equal(input(shell).value, "Follow up after this")
})

test("row 2232: phone keeps Stop beside Send when a file is attached and when dictation is active", async t => {
  const { shell } = await openWorkingRoom(t, { compact: true, dictation: makeLiveDictationRecorder() })

  // 1) File attached with empty text
  const DomFile = shell.doc.defaultView!.File
  const file = new DomFile([new Uint8Array([104, 101, 108, 108, 111])], "notes.txt", { type: "text/plain" })
  const fileInput = shell.doc.querySelector<HTMLInputElement>("[data-prompt-bar] .prompt-file-input")!
  Object.defineProperty(fileInput, "files", { value: [file], configurable: true })
  await act(async () => { fireEvent.change(fileInput) })
  await appears(() => shell.doc.querySelector("[data-attachment-tile]"), "attached file tile renders")

  assert.equal(sendButtons(shell).length, 1, "attached file enables Send")
  assert.equal(sendButtons(shell)[0]!.disabled, false)
  assert.equal(stopButtons(shell).length, 1, "attached file on phone still shows Stop beside Send")

  // Remove the file so the field is empty again -> single Stop button, no duplicate.
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-attachment-tile] button[aria-label^='Remove']")!.click() })
  await appears(() => shell.doc.querySelector("[data-attachment-tile]") === null ? {} : null, "attachment tile removed")
  assert.equal(stopButtons(shell).length, 1, "clearing attachment returns to single Stop button")
  assert.equal(sendButtons(shell).length, 0)

  // 2) Active dictation with empty text
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-prompt-bar] [data-action='toggle-microphone']")!.click() })
  await appears(() => shell.doc.querySelector("[data-prompt-bar][data-dictating='true']"), "dictation entered listening phase")
  assert.equal(sendButtons(shell).length, 1, "active dictation shows Send")
  assert.equal(stopButtons(shell).length, 1, "active dictation on phone still shows Stop beside Send")

  await act(async () => { stopButtons(shell)[0]!.click() })
  assert.equal(
    shell.kernel.requests.some(request => "CancelActivePrompt" in request),
    true,
    "one press of Stop during phone dictation cancels the agent turn",
  )
  assert.equal(
    shell.doc.querySelector("[data-prompt-bar]")?.getAttribute("data-dictating"),
    "true",
    "stopping the agent turn does not cancel active dictation",
  )
})

test("row 2232: sending a queued draft on phone still queues it and returns cleanly to a single Stop button", async t => {
  const { shell } = await openWorkingRoom(t, { compact: true })
  await act(async () => { fireEvent.input(input(shell), { target: { value: "Queue this next" } }) })
  assert.equal(stopButtons(shell).length, 1)
  assert.equal(sendButtons(shell).length, 1)

  await act(async () => {
    sendButtons(shell)[0]!.click()
    await new Promise(resolve => setTimeout(resolve, 20))
  })
  assert.equal(shell.kernel.requests.some(request => "SubmitPrompt" in request), true, "Send queues the draft behind the running turn")
  assert.equal(input(shell).value, "")
  assert.equal(stopButtons(shell).length, 1, "empty field after send shows a single Stop button")
  assert.equal(sendButtons(shell).length, 0)
})

test("row 2232: phone Stop beside Send still asks confirmation for stop_ends and disappears on restarted kernel; desktop stays single-button", async t => {
  const localEntries = [{ kernelId: id("k1"), machineId: "machine-1", displayName: "studio", issuer: "local", presence: "online" }] as const
  const { shell } = await openWorkingRoom(t, {
    compact: true,
    stopEnds: [{ kind: "sub_agent", label: "sub-agent reviewer" }],
    localKernelId: id("k1"),
    entries: [...localEntries],
  })
  await act(async () => { fireEvent.input(input(shell), { target: { value: "Keep this draft" } }) })
  assert.equal(stopButtons(shell).length, 1)
  await act(async () => { stopButtons(shell)[0]!.click() })
  assert.ok(shell.doc.querySelector("[data-stop-confirmation]"), "Stop beside Send routes through stop confirmation when waits will end")
  assert.equal(input(shell).value, "Keep this draft", "opening stop confirmation preserves the draft")
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='cancel-stop']")!.click() })

  // Local kernel restart disables both Stop and Send (Row 1782).
  await act(async () => {
    shell.kernel.setStatus({ state: "access-expired", issuer: "local" })
    await new Promise(resolve => setTimeout(resolve, 20))
  })
  assert.equal(stopButtons(shell).length, 0, "restarted kernel hides phone Stop beside Send")
  assert.equal(sendButtons(shell).length, 1)
  assert.equal(sendButtons(shell)[0]!.disabled, true)

  // Desktop stays single-button when a draft is present (Escape stops on desktop).
  const desktop = await openWorkingRoom(t, { compact: false })
  await act(async () => { fireEvent.input(input(desktop.shell), { target: { value: "Desktop draft" } }) })
  assert.equal(stopButtons(desktop.shell).length, 0, "desktop keeps single Send button while text stands in the field")
  assert.equal(sendButtons(desktop.shell).length, 1)
})

test("row 2232: phone keeps the draft on its own full-width line above Stop and Send even when the keyboard is closed", async t => {
  const { shell } = await openWorkingRoom(t, { compact: true })
  const bar = () => shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const draft = "Check the failing logs after the build ends and share a summary."

  assert.equal(bar().getAttribute("data-phone-expanded"), "false", "empty unfocused phone bar starts collapsed")

  await act(async () => {
    const area = input(shell)
    area.focus()
    fireEvent.input(area, { target: { value: draft } })
  })
  assert.equal(bar().getAttribute("data-phone-expanded"), "true", "focused bar expands with draft above buttons")
  assert.equal(stopButtons(shell).length, 1)
  assert.equal(sendButtons(shell).length, 1)

  // Close the keyboard (blur): the draft must remain on its own full-width row above Stop + Send.
  await act(async () => {
    input(shell).blur()
  })
  assert.equal(bar().getAttribute("data-phone-expanded"), "true", "unfocused bar stays expanded while Stop sits beside Send so the draft stays readable")
  assert.equal(input(shell).getAttribute("data-composer-collapsed"), null, "textarea stays full-width and uncollapsed while Stop sits beside Send")

  // Clearing the draft returns the idle collapsed single-row bar.
  await act(async () => {
    fireEvent.input(input(shell), { target: { value: "" } })
  })
  assert.equal(bar().getAttribute("data-phone-expanded"), "false", "clearing the draft collapses the unfocused bar again")
})
