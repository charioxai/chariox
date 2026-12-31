// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, createRef } from "react"
import { createRoot } from "react-dom/client"
import { buttonStyles } from "./button-styles.js"
import { isDictatableField } from "./phone-field-dictation.js"
import { remoteApiKeyHint, SecretKeyInput } from "./secret-key-input.js"
import PhoneKeyboardHost from "./phone-keyboard/keyboard-view.js"
import { registerBrowserKeyboardTarget } from "../kernel-browser/phone-keyboard-sink.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

// Realistic 100-character synthetic API key sample (never a real credential).
const LONG_SAMPLE_VALUE = "sk-demo-0123456789abcdef-0123456789abcdef-0123456789abcdef-0123456789abcdef-0123456789abcdef-end0123"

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

test("SecretKeyInput pastes 100-char values cleanly, toggles visibility without enabling dictation, and clears", async () => {
  assert.equal(LONG_SAMPLE_VALUE.length, 100)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  const inputRef = createRef<HTMLInputElement>()
  const observed: string[] = []

  await withClipboard(
    async () => `  ${LONG_SAMPLE_VALUE.slice(0, 48)}\n${LONG_SAMPLE_VALUE.slice(48)}  \r\n`,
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
      assert.equal(input.getAttribute("enterkeyhint"), null, "does not force clipped 'Done' label on narrow phone Enter key")
      assert.equal(isDictatableField(input), false, "masked SecretKeyInput is excluded from field dictation")

      const clearBtn = host.querySelector<HTMLButtonElement>('[data-action="clear-secret"]')
      assert.ok(clearBtn?.disabled, "clear button is disabled while empty")

      const pasteBtn = host.querySelector<HTMLButtonElement>('[data-action="paste-secret"]')
      assert.ok(pasteBtn, "renders one-tap Paste button")
      await act(async () => {
        pasteBtn.click()
        await Promise.resolve()
      })

      assert.equal(input.value, LONG_SAMPLE_VALUE, "pastes full 100-char value with accidental line breaks stripped")
      assert.equal(observed.at(-1), LONG_SAMPLE_VALUE, "fires React onChange for pasted value")
      assert.equal(clearBtn?.disabled, false, "clear button enables once field has a value")

      const toggleBtn = host.querySelector<HTMLButtonElement>('[data-action="toggle-secret-visibility"]')
      assert.ok(toggleBtn, "renders Show/Hide button")
      await act(async () => { toggleBtn.click() })
      assert.equal(input.type, "text", "toggles to plaintext to inspect pasted key")
      assert.equal(isDictatableField(input), false, "revealed SecretKeyInput remains excluded from field dictation")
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

test("SecretKeyInput CSS uses --font-mono, hides duplicate field Paste when keyboard is open, and gives full width on phone", () => {
  assert.match(buttonStyles, /\.secret-key-field > \.ui-input\.ui-input\.ui-input\.secret-key-input\s*\{[^}]*font-family:\s*var\(--font-mono\)/)
  assert.match(buttonStyles, /\.shell\[data-inapp-keyboard="true"\] \.secret-key-paste/)
  assert.match(buttonStyles, /dialog\.ds-modal\[data-phone-kbd-open="true"\] \.secret-key-paste(?:\.button-secondary)*\s*\{\s*display:\s*none;\s*\}/)
  assert.match(buttonStyles, /@media \(max-width: 700px\)\s*\{[^}]*\.secret-key-field\s*\{\s*flex-wrap:\s*wrap;/)
  assert.match(buttonStyles, /@media \(max-width: 700px\)\s*\{[\s\S]*\.secret-key-field > \.ui-input\.ui-input\.ui-input\.secret-key-input\s*\{\s*flex:\s*1 0 100%;/)
})

test("PhoneKeyboardHost strip Paste fires once on touch pointerdown+click and keeps narrow Enter key unclipped", async () => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)

  const input = document.createElement("input")
  input.type = "password"
  input.setAttribute("aria-label", "Secret")
  input.setAttribute("enterkeyhint", "done")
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

  let readCalls = 0
  await withClipboard(
    async () => {
      readCalls++
      return `${LONG_SAMPLE_VALUE}\n`
    },
    async () => {
      await act(async () => {
        root.render(<PhoneKeyboardHost enabled />)
      })

      await act(async () => {
        input.focus()
        input.dispatchEvent(new window.FocusEvent("focusin", { bubbles: true }))
      })

      // Narrow alpha-row Enter key must render an icon instead of clipped "Done" text.
      const enterKey = document.querySelector<HTMLElement>('[data-phone-keyboard] [data-key-action="enter"]')
      assert.ok(enterKey, "renders Enter key")
      assert.equal(enterKey.textContent?.trim(), "", "narrow Enter key renders compact icon instead of overflowing text")
      assert.ok(enterKey.querySelector("svg"), "narrow Enter key renders check icon for enterkeyhint=done")
      assert.equal(enterKey.getAttribute("aria-label"), "Done")

      const pasteBtn = document.querySelector<HTMLButtonElement>('[data-action="kbd-paste"]')
      assert.ok(pasteBtn, "keyboard strip includes one-tap Paste button")

      // Simulate touch tap: pointerdown (pointerType: "touch") immediately followed by synthetic click.
      const touchDown = new window.Event("pointerdown", { bubbles: true, cancelable: true })
      Object.defineProperty(touchDown, "pointerType", { value: "touch" })
      await act(async () => {
        pasteBtn.dispatchEvent(touchDown)
        pasteBtn.click()
        await Promise.resolve()
      })

      assert.equal(readCalls, 1, "touch pointerdown followed by click invokes clipboard readText only once")
      assert.equal(input.value, LONG_SAMPLE_VALUE, "strip Paste inserts full 100-char key once into single-line masked input")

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

test("Row 1814: SecretKeyInput shows one-line computer-entry hint only on compact phone screens when remoteHint is set", async () => {
  const prevMatchMedia = window.matchMedia
  let isPhone = true
  window.matchMedia = ((query: string) => ({
    matches: isPhone && query.includes("700px"),
    media: query,
    onchange: null,
    addListener: () => {},
    removeListener: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  try {
    const hintText = remoteApiKeyHint("OnePlus", "Voice")
    assert.equal(hintText, "Or paste on your computer: pick OnePlus, then Voice.")
    assert.ok(hintText.length <= 60, `hint must be at most 60 chars, got ${hintText.length}`)
    const blankHint = remoteApiKeyHint("   ", "Vault")
    assert.equal(blankHint, "Or paste on your computer: pick this phone, then Vault.")
    assert.ok(blankHint.length <= 60, `blank fallback hint must be at most 60 chars, got ${blankHint.length}`)
    const longNameHint = remoteApiKeyHint("Very Long Machine Name On The Network 1234", "Voice")
    assert.equal(longNameHint, "Or paste on your computer: pick this phone, then Voice.")
    assert.ok(longNameHint.length <= 60, `long machine name hint must stay at most 60 chars, got ${longNameHint.length}`)
    assert.doesNotMatch(hintText, /\bkernel\b/i)

    await act(async () => {
      root.render(<SecretKeyInput ariaLabel="API key" stripLineBreaks remoteHint={hintText} />)
    })
    const input = host.querySelector<HTMLInputElement>("[data-secret-key-input]")
    const hint = host.querySelector<HTMLElement>("[data-secret-key-remote-hint]")
    assert.ok(hint, "renders computer-entry hint on phone")
    assert.equal(hint.textContent?.trim(), hintText)
    assert.ok(hint.id, "hint has an id for aria-describedby")
    assert.equal(input?.getAttribute("aria-describedby"), hint.id, "input links aria-describedby to the hint")
    assert.match(buttonStyles, /\.secret-key-remote-hint\s*\{[^}]*flex:\s*1 0 100%/)

    // Omitting remoteHint hides the line even on phone (e.g. non-API-key fields).
    await act(async () => {
      root.render(<SecretKeyInput ariaLabel="Password" />)
    })
    assert.equal(host.querySelector("[data-secret-key-remote-hint]"), null, "omits hint when remoteHint is not provided")
    assert.equal(host.querySelector<HTMLInputElement>("[data-secret-key-input]")?.getAttribute("aria-describedby"), null)

    // Desktop viewport hides the hint even when remoteHint is provided.
    isPhone = false
    await act(async () => {
      root.render(<SecretKeyInput key="desktop" ariaLabel="API key" stripLineBreaks remoteHint={hintText} />)
    })
    assert.equal(host.querySelector("[data-secret-key-remote-hint]"), null, "hides computer-entry hint on desktop")
    assert.equal(host.querySelector<HTMLInputElement>("[data-secret-key-input]")?.getAttribute("aria-describedby"), null)
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
    window.matchMedia = prevMatchMedia
  }
})
