// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, createRef } from "react"
import { createRoot } from "react-dom/client"
import { SecretKeyInput } from "./secret-key-input.js"
import PhoneKeyboardHost from "./phone-keyboard/keyboard-view.js"
import { registerBrowserKeyboardTarget } from "../kernel-browser/phone-keyboard-sink.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const LONG_SAMPLE_VALUE = "demo-long-value-0123456789-abcdef-0123456789-abcdef-0123456789-end"

function withClipboard(readText: () => Promise<string>, fn: () => Promise<void>): Promise<void> {
  const nav = window.navigator as unknown as { clipboard?: { readText?: () => Promise<string> } }
  const prevDescriptor = Object.getOwnPropertyDescriptor(nav, "clipboard")
  Object.defineProperty(nav, "clipboard", { configurable: true, value: { readText } })
  const globalNav = globalThis.navigator as unknown as { clipboard?: { readText?: () => Promise<string> } }
  const prevGlobalDesc = Object.getOwnPropertyDescriptor(globalNav, "clipboard")
  if (globalNav && globalNav !== nav) {
    Object.defineProperty(globalNav, "clipboard", { configurable: true, value: { readText } })
  }
  return fn().finally(() => {
    if (prevDescriptor) Object.defineProperty(nav, "clipboard", prevDescriptor)
    else delete nav.clipboard
    if (globalNav && globalNav !== nav) {
      if (prevGlobalDesc) Object.defineProperty(globalNav, "clipboard", prevGlobalDesc)
      else delete globalNav.clipboard
    }
  })
}

test("SecretKeyInput pastes long values cleanly, toggles visibility, and clears", async () => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  const inputRef = createRef<HTMLInputElement>()
  const observed: string[] = []

  await withClipboard(
    async () => `  ${LONG_SAMPLE_VALUE.slice(0, 32)}\n${LONG_SAMPLE_VALUE.slice(32)}  \r\n`,
    async () => {
      await act(async () => {
        root.render(
          <SecretKeyInput
            inputRef={inputRef}
            ariaLabel="API key"
            stripLineBreaks
            dataAttributes={{ "data-dictation-key": "" }}
            onChange={event => observed.push(event.currentTarget.value)}
          />,
        )
      })

      const input = host.querySelector<HTMLInputElement>("[data-dictation-key]")
      assert.ok(input, "renders input with data attribute")
      assert.equal(input, inputRef.current)
      assert.equal(input.type, "password")
      assert.equal(input.getAttribute("autocapitalize"), "none")
      assert.equal(input.getAttribute("autocorrect"), "off")

      const clearBtn = host.querySelector<HTMLButtonElement>('[data-action="clear-secret"]')
      assert.ok(clearBtn?.disabled, "clear button is disabled while empty")

      const pasteBtn = host.querySelector<HTMLButtonElement>('[data-action="paste-secret"]')
      assert.ok(pasteBtn, "renders one-tap Paste button")
      await act(async () => {
        pasteBtn.click()
        await Promise.resolve()
      })

      assert.equal(input.value, LONG_SAMPLE_VALUE, "pastes full value with accidental line breaks stripped")
      assert.equal(observed.at(-1), LONG_SAMPLE_VALUE, "fires React onChange for pasted value")
      assert.equal(clearBtn?.disabled, false, "clear button enables once field has a value")

      const toggleBtn = host.querySelector<HTMLButtonElement>('[data-action="toggle-secret-visibility"]')
      assert.ok(toggleBtn, "renders Show/Hide button")
      await act(async () => { toggleBtn.click() })
      assert.equal(input.type, "text", "toggles to plaintext to inspect pasted key")
      await act(async () => { toggleBtn.click() })
      assert.equal(input.type, "password", "toggles back to masked")

      await act(async () => { clearBtn!.click() })
      assert.equal(input.value, "", "clears the entire key in one tap")
      assert.equal(clearBtn?.disabled, true, "clear button disables again when empty")
    },
  )

  await act(async () => { root.unmount() })
  host.remove()
})

test("PhoneKeyboardHost strip Paste button inserts long value into masked Chariox input and browser target", async () => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)

  const input = document.createElement("input")
  input.type = "password"
  input.setAttribute("aria-label", "Secret")
  document.body.append(input)

  const browserSink = document.createElement("textarea")
  browserSink.setAttribute("aria-label", "Browser text input")
  document.body.append(browserSink)
  const sentToBrowser: string[] = []
  const unregister = registerBrowserKeyboardTarget(browserSink, {
    element: browserSink,
    sendText: text => sentToBrowser.push(text),
    sendKey: () => {},
  })

  await withClipboard(
    async () => `${LONG_SAMPLE_VALUE}\n`,
    async () => {
      await act(async () => {
        root.render(<PhoneKeyboardHost enabled />)
      })

      await act(async () => {
        input.focus()
        input.dispatchEvent(new window.FocusEvent("focusin", { bubbles: true }))
      })

      const pasteBtn = document.querySelector<HTMLButtonElement>('[data-action="kbd-paste"]')
      assert.ok(pasteBtn, "keyboard strip includes one-tap Paste button")

      await act(async () => {
        pasteBtn.click()
        await Promise.resolve()
      })

      assert.equal(input.value, LONG_SAMPLE_VALUE, "strip Paste inserts full key into single-line masked input")

      await act(async () => {
        browserSink.focus()
        browserSink.dispatchEvent(new window.FocusEvent("focusin", { bubbles: true }))
      })

      await act(async () => {
        pasteBtn.click()
        await Promise.resolve()
      })

      assert.equal(sentToBrowser.at(-1), `${LONG_SAMPLE_VALUE}\n`, "strip Paste forwards clipboard text to active browser target")
    },
  )

  unregister()
  await act(async () => { root.unmount() })
  input.remove()
  browserSink.remove()
  host.remove()
})
