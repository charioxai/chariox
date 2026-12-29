// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1810: when an agent shows a Browser tab on the phone, close our in-app keyboard if the prompt field is empty,
// keep it open with text and cursor intact if the person has unsent text, and never switch the prompt to another agent.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { fireEvent } from "@testing-library/react"
import { isPhoneKeyboardVisible } from "../kernel-browser/phone-keyboard-sink.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"

const flushMicrotasks = async () => {
  await act(async () => {
    for (let i = 0; i < 6; i++) await Promise.resolve()
  })
}

async function waitFor(condition: () => boolean, label: string, describe?: () => string) {
  const deadline = Date.now() + 8_000
  while (Date.now() < deadline) {
    if (condition()) return
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
  }
  throw new Error(`Timed out waiting for ${label}${describe ? ` (${describe()})` : ""}`)
}

async function mountPhoneShell(t: { after(fn: () => Promise<void>): void }) {
  const shell = await mount(t, {
    localKernelId: id("k1"),
    compact: true,
    url: "http://127.0.0.1/?kiosk=1",
    beforeStart: ({ kernel }) => {
      kernel.assistants = [{
        assistant_id: "assistant-00000000000000000000000000000001",
        name: "Assistant",
        provider: "claude",
        model: null,
        account_profile: null,
        effort: null,
        is_default: true,
        default_since_ms: 1,
        thread: { session_id: "hidden-assistant-1", agent_id: "assistant-agent-1" },
        machine_alias: "studio",
        activity: "idle",
        created_at_ms: 1_797_239_000_001,
      }]
    },
  })
  const kernel = shell.kernel
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1138 }) })
  await waitFor(
    () => kernel.requests.some(req => "RegisterUiSurface" in req)
      && shell.doc.querySelector("[data-prompt-input]") !== null
      && shell.doc.querySelector("[data-phone-keyboard]") !== null,
    "UI surface registration, Prompt bar, and PhoneKeyboardHost",
    () => JSON.stringify({
      registered: kernel.requests.some(req => "RegisterUiSurface" in req),
      prompt: shell.doc.querySelector("[data-prompt-input]") !== null,
      kbd: shell.doc.querySelector("[data-phone-keyboard]") !== null,
      reqs: kernel.requests.map(r => Object.keys(r)[0]),
    }),
  )
  return { shell, kernel }
}

async function invokeBrowserTabShow(kernel: FakeKernel, callId: string, tabId: string) {
  await act(async () => {
    kernel.emit({
      event: "ui_action_requested",
      surface_id: "uis-1",
      call_id: callId,
      action: "browser.tab_show",
      input: { tab_id: tabId },
      agent: { id: "assistant-agent-1", name: "Assistant", colour: "blue" },
    } as never)
  })
  await waitFor(
    () => kernel.requests.some(req => {
      const body = (req as Record<string, unknown>).AnswerUiAction as Record<string, unknown> | undefined
      return body?.call_id === callId
    }),
    `AnswerUiAction for ${callId}`,
  )
  await flushMicrotasks()
}

test("row 1810: phone browser.tab_show closes empty keyboard and keeps prompt recipient (no Room open)", async t => {
  const { shell, kernel } = await mountPhoneShell(t)
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const kbd = shell.doc.querySelector<HTMLElement>("[data-phone-keyboard]")!

  await act(async () => {
    input.focus()
    fireEvent.focus(input)
  })
  await flushMicrotasks()
  assert.equal(isPhoneKeyboardVisible(), true, "in-app keyboard opens when prompt is focused")
  assert.equal(kbd.hidden, false, "keyboard element is shown before browser.tab_show")
  const recipientBefore = bar.dataset.composerRecipient

  await invokeBrowserTabShow(kernel, "call-empty-no-room", "tab-empty-1")

  assert.ok(shell.doc.querySelector('[data-window-id][data-feature="browser"], .window-frame .room-browser, .window-frame'), "Browser window opens")
  assert.equal(isPhoneKeyboardVisible(), false, "empty keyboard must close when browser.tab_show opens a page")
  assert.equal(kbd.hidden, true, "keyboard element must be hidden after browser.tab_show with empty field")
  assert.notEqual(shell.doc.activeElement, input, "empty prompt textarea must blur so native and in-app keyboards close")
  assert.equal(bar.dataset.composerRecipient, recipientBefore, "prompt recipient must not change to another agent")
})

test("row 1810: phone browser.tab_show keeps keyboard open with unsent text and cursor intact (no Room open)", async t => {
  const { shell, kernel } = await mountPhoneShell(t)
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const kbd = shell.doc.querySelector<HTMLElement>("[data-phone-keyboard]")!

  await act(async () => {
    input.focus()
    fireEvent.focus(input)
    input.value = "check the price"
    input.setSelectionRange(5, 5)
    fireEvent.input(input)
  })
  await flushMicrotasks()
  assert.equal(isPhoneKeyboardVisible(), true, "in-app keyboard opens while typing")
  const recipientBefore = bar.dataset.composerRecipient

  await invokeBrowserTabShow(kernel, "call-unsent-no-room", "tab-unsent-1")

  assert.equal(isPhoneKeyboardVisible(), true, "keyboard must stay open when the field has unsent text")
  assert.equal(kbd.hidden, false, "keyboard element must stay visible with unsent text")
  assert.equal(shell.doc.activeElement, input, "prompt textarea must keep focus with unsent text")
  assert.equal(input.value, "check the price", "unsent text must be kept")
  assert.equal(input.selectionStart, 5, "cursor start must be kept")
  assert.equal(input.selectionEnd, 5, "cursor end must be kept")
  assert.equal(bar.dataset.composerRecipient, recipientBefore, "prompt recipient must not change to another agent")
})

test("row 1810: phone browser.tab_show with a Room open closes empty keyboard and keeps Room prompt recipient", async t => {
  const { shell, kernel } = await mountPhoneShell(t)
  await shell.openRoom()
  await waitFor(() => shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")?.dataset.composerRecipient === "room", "Room composer recipient")
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const kbd = shell.doc.querySelector<HTMLElement>("[data-phone-keyboard]")!

  await act(async () => {
    input.focus()
    fireEvent.focus(input)
  })
  await flushMicrotasks()
  assert.equal(isPhoneKeyboardVisible(), true, "keyboard opens on Room prompt focus")
  assert.equal(bar.dataset.composerRecipient, "room")

  await invokeBrowserTabShow(kernel, "call-empty-room-open", "tab-room-empty-1")

  assert.equal(isPhoneKeyboardVisible(), false, "empty keyboard must close when browser.tab_show opens a page over a Room")
  assert.equal(kbd.hidden, true, "keyboard element must be hidden")
  assert.notEqual(shell.doc.activeElement, input, "empty prompt textarea must blur")
  assert.equal(bar.dataset.composerRecipient, "room", "prompt recipient must stay on the Room agent, not switch to another agent")
})

test("row 1810: phone browser.tab_show with a Room open keeps keyboard, unsent text, cursor, and Room prompt recipient", async t => {
  const { shell, kernel } = await mountPhoneShell(t)
  await shell.openRoom()
  await waitFor(() => shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")?.dataset.composerRecipient === "room", "Room composer recipient")
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const kbd = shell.doc.querySelector<HTMLElement>("[data-phone-keyboard]")!

  await act(async () => {
    input.focus()
    fireEvent.focus(input)
    input.value = "hold on a second"
    input.setSelectionRange(7, 7)
    fireEvent.input(input)
  })
  await flushMicrotasks()
  assert.equal(isPhoneKeyboardVisible(), true, "keyboard opens while typing in Room prompt")
  assert.equal(bar.dataset.composerRecipient, "room")

  await invokeBrowserTabShow(kernel, "call-unsent-room-open", "tab-room-unsent-1")

  assert.equal(isPhoneKeyboardVisible(), true, "keyboard must stay open when Room prompt has unsent text")
  assert.equal(kbd.hidden, false, "keyboard element must stay visible")
  assert.equal(shell.doc.activeElement, input, "prompt textarea must keep focus")
  assert.equal(input.value, "hold on a second", "unsent Room text must be kept")
  assert.equal(input.selectionStart, 7, "cursor start must be kept")
  assert.equal(input.selectionEnd, 7, "cursor end must be kept")
  assert.equal(bar.dataset.composerRecipient, "room", "prompt recipient must stay on the Room agent")
})
