// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { respondToInteractionRequest, type RoomInteraction } from "@chariox/terminal-domain"
import { InteractionCards } from "./interaction-cards.js"
import { interactionCardStyles } from "./interaction-card-styles.js"
import { loadPhoneSheetControls } from "./phone-sheet.js"
import { renderCenterInteractionCard } from "./notification-center/center-interaction-card.js"
import { prototypeStyles } from "./prototype-styles.js"
import type { InteractionActions } from "./interaction-stripes.js"

function signInInteraction(overrides: Partial<RoomInteraction> = {}): RoomInteraction {
  return {
    id: "secret-signin-1",
    agentId: "agent-1",
    shownInAgentId: "agent-1",
    askerName: "Coder",
    kind: "choice",
    cardType: "vault_secret_request",
    level: "critical",
    title: "Sign in to GitHub",
    message: "Enter your GitHub credentials.",
    requestedAtMs: Date.now(),
    choices: [{ id: "cancel", label: "Cancel", style: "danger", unlock: null, requiresPasskey: false }],
    customChoice: {
      id: "secret",
      label: "Password",
      placeholder: "Password",
      minLength: 1,
      maxLength: null,
      secret: true,
      username: {
        label: "Username",
        placeholder: "Username or email",
        siteOrigin: "https://github.com",
        action: "sign_in",
      },
    },
    ...overrides,
  }
}

function setInputValue(input: HTMLInputElement, value: string) {
  const proto = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")
  proto?.set?.call(input, value)
  input.dispatchEvent(new window.Event("input", { bubbles: true }))
}

test("row 2989: stripe Sign in opens the sign-in card without answering empty, validates field-locally, allows 1-char password, and submits both", async t => {
  const answers: { choiceId: string; reply?: string; username?: string }[] = []
  const actions: InteractionActions = {
    answer: async (_it, choiceId, reply, _files, username) => {
      answers.push({ choiceId, ...(reply !== undefined ? { reply } : {}), ...(username !== undefined ? { username } : {}) })
    },
    sudo: async () => {},
    passkey: () => false,
  }

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => {
    root.render(
      <InteractionCards
        roomId="room-1"
        interactions={[signInInteraction({ title: "Sign in to evil.example" })]}
        actions={actions}
        agentName="Coder"
      />,
    )
  })

  // 1. Clicking the stripe's "Sign in" button MUST open the card, NEVER submit empty.
  const stripeBtn = host.querySelector<HTMLButtonElement>('button[data-action="reply-interaction"]')
  assert.ok(stripeBtn, "stripe Sign in button rendered")
  assert.equal(stripeBtn.textContent, "Sign in")
  await act(async () => { stripeBtn.click() })
  assert.equal(answers.length, 0, "clicking stripe Sign in must not answer empty")

  // 2. Card shows kernel binding host even when the title names a different site.
  const detail = document.querySelector('[data-signin-card="true"]')
  assert.ok(detail, "sign-in card opened")
  const subtitle = detail.querySelector("[data-signin-subtitle]")?.textContent
  assert.equal(subtitle, "Will be saved in your Vault for github.com.")

  // 3. Submit button says "Sign in" when action="sign_in" is carried on the request.
  const saveBtn = detail.querySelector<HTMLButtonElement>("[data-signin-submit]")!
  assert.equal(saveBtn.textContent, "Sign in")

  // 4. Empty username shows field-local error strictly under Username (not under Password).
  await act(async () => { saveBtn.click() })
  assert.equal(answers.length, 0)
  assert.equal(detail.querySelector("[data-signin-username-error]")?.textContent, "Enter your username.")
  assert.equal(detail.querySelector("[data-signin-password-error]"), null)

  // 5. Fill username, leave password empty -> field-local error under Password only.
  const userInput = detail.querySelector<HTMLInputElement>("[data-signin-username]")!
  const passInput = detail.querySelector<HTMLInputElement>("[data-signin-password]")!
  await act(async () => { setInputValue(userInput, "  demo-user  ") })
  await act(async () => { saveBtn.click() })
  assert.equal(answers.length, 0)
  assert.equal(detail.querySelector("[data-signin-username-error]"), null)
  assert.equal(detail.querySelector("[data-signin-password-error]")?.textContent, "Enter your password.")

  // 6. Short 1-character password is accepted (no minimum length barrier) and submits trimmed username + raw password.
  await act(async () => { setInputValue(passInput, "x") })
  await act(async () => { saveBtn.click() })
  assert.deepEqual(answers, [{ choiceId: "secret", reply: "x", username: "demo-user" }])
})

test("row 2989: center card Sign in opens editable prefilled sign-in card and wire request carries username", async t => {
  const answers: { choiceId: string; reply?: string; username?: string }[] = []
  const actions: InteractionActions = {
    answer: async (_it, choiceId, reply, _files, username) => {
      answers.push({ choiceId, ...(reply !== undefined ? { reply } : {}), ...(username !== undefined ? { username } : {}) })
    },
    sudo: async () => {},
    passkey: () => false,
  }

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const prefilled = signInInteraction({
    customChoice: {
      id: "secret",
      label: "Password",
      placeholder: "Password",
      minLength: 1,
      maxLength: null,
      secret: true,
      username: {
        label: "Username",
        placeholder: "Username or email",
        value: "prefilled-demo",
        siteOrigin: "https://github.com",
      },
    },
  })

  await act(async () => {
    root.render(
      <InteractionCards
        roomId="room-1"
        interactions={[prefilled]}
        actions={actions}
        renderCard={ctx => renderCenterInteractionCard(ctx, { held: false, actions, menu: () => null })}
      />,
    )
  })

  // Omitted action (e.g., older machine or save-only request) shows "Save" on both card and modal,
  // while keeping "Will be saved in your Vault for github.com."
  const centerBtn = host.querySelector<HTMLButtonElement>('button[data-action="reply-interaction"]')
  assert.ok(centerBtn)
  assert.equal(centerBtn.textContent, "Save")
  await act(async () => { centerBtn.click() })
  assert.equal(answers.length, 0, "clicking center card Save must open modal, not answer empty")
  assert.equal(document.querySelector("[data-signin-subtitle]")?.textContent, "Will be saved in your Vault for github.com.")
  assert.equal(document.querySelector<HTMLButtonElement>("[data-signin-submit]")?.textContent, "Save")

  const userInput = document.querySelector<HTMLInputElement>("[data-signin-username]")!
  const passInput = document.querySelector<HTMLInputElement>("[data-signin-password]")!
  assert.equal(userInput.value, "prefilled-demo")
  await act(async () => {
    setInputValue(userInput, "edited-demo")
    setInputValue(passInput, "demo-pass-123")
  })
  await act(async () => { document.querySelector<HTMLButtonElement>("[data-signin-submit]")!.click() })
  assert.deepEqual(answers, [{ choiceId: "secret", reply: "demo-pass-123", username: "edited-demo" }])

  // Verify wire request shape with and without username.
  const withUser = respondToInteractionRequest("room-1", "id-1", "secret", "demo-pass-123", null, null, "edited-demo")
  assert.deepEqual(withUser, {
    RespondToInteraction: {
      session_id: "room-1",
      interaction_id: "id-1",
      choice_id: "secret",
      custom_reply: "demo-pass-123",
      username: "edited-demo",
    },
  })
  const withoutUser = respondToInteractionRequest("room-1", "id-1", "cancel")
  assert.equal("username" in withoutUser.RespondToInteraction, false)
})

test("row 2989: non-sign-in textarea keeps Shift+Enter newline without submitting and styles follow two-type-size rule", async t => {
  const answers: { choiceId: string; reply?: string }[] = []
  const actions: InteractionActions = {
    answer: async (_it, choiceId, reply) => {
      answers.push({ choiceId, ...(reply !== undefined ? { reply } : {}) })
    },
    sudo: async () => {},
    passkey: () => false,
  }
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const plain = signInInteraction({
    id: "plain-reply-1",
    cardType: "Question",
    title: "Add a note",
    message: "Write your answer.",
    customChoice: {
      id: "reply",
      label: "Send",
      placeholder: "Type here",
      description: undefined,
      minLength: 1,
      maxLength: null,
      secret: false,
      username: undefined,
    },
  })

  await act(async () => {
    root.render(<InteractionCards roomId="room-1" interactions={[plain]} actions={actions} agentName="Coder" />)
  })
  const readBtn = host.querySelector<HTMLButtonElement>('button[data-action="read-interaction"]')!
  assert.ok(readBtn)
  await act(async () => { readBtn.click() })
  const textarea = document.querySelector<HTMLTextAreaElement>("textarea.ui-textarea")!
  assert.ok(textarea)
  await act(async () => {
    const proto = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value")
    proto?.set?.call(textarea, "line one")
    textarea.dispatchEvent(new window.Event("input", { bubbles: true }))
  })

  await act(async () => {
    textarea.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", shiftKey: true, bubbles: true, cancelable: true }))
  })
  assert.equal(answers.length, 0, "Shift+Enter must not submit non-sign-in textarea")

  await act(async () => {
    textarea.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", shiftKey: false, bubbles: true, cancelable: true }))
  })
  assert.deepEqual(answers, [{ choiceId: "reply", reply: "line one" }])

  assert.doesNotMatch(interactionCardStyles, /\bfont-size\s*:/, "interactionCardStyles must not define ad-hoc font-size rules")
  assert.match(prototypeStyles, /\.signin-card-subtitle[\s\S]*\.interaction-problem[\s\S]*\.interaction-field-error/)
})

test("row 2989: sign-in card focuses the first empty input on every desktop open, and avoids autofocusing inputs on compact phone", async t => {
  const actions: InteractionActions = {
    answer: async () => {},
    sudo: async () => {},
    passkey: () => false,
  }
  const origMatchMedia = window.matchMedia
  let isPhone = false
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width") ? isPhone : false,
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
    window.matchMedia = origMatchMedia
    await act(async () => { root.unmount() })
    host.remove()
  })

  // 1. Desktop (wide): 5 consecutive open/close cycles must place focus in Username every single time.
  await act(async () => {
    root.render(<InteractionCards roomId="room-1" interactions={[signInInteraction()]} actions={actions} agentName="Coder" />)
  })
  for (let i = 0; i < 5; i += 1) {
    const openBtn = host.querySelector<HTMLButtonElement>('button[data-action="reply-interaction"]')!
    await act(async () => { openBtn.click() })
    const userInput = document.querySelector<HTMLInputElement>("[data-signin-username]")!
    assert.ok(userInput, `open #${i + 1}: username input rendered`)
    assert.equal(document.activeElement, userInput, `open #${i + 1}: desktop sign-in card must focus Username on open`)
    await act(async () => {
      document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
    })
    assert.equal(document.querySelector('[data-signin-card="true"]'), null, `open #${i + 1}: Escape closed card`)
  }

  // 2. Desktop with prefilled username: must focus Password immediately.
  const prefilled = signInInteraction({
    id: "secret-signin-prefilled",
    customChoice: {
      ...signInInteraction().customChoice!,
      username: { ...signInInteraction().customChoice!.username!, value: "alex@example.com" },
    },
  })
  await act(async () => {
    root.render(<InteractionCards roomId="room-1" interactions={[prefilled]} actions={actions} agentName="Coder" />)
  })
  await act(async () => { host.querySelector<HTMLButtonElement>('button[data-action="reply-interaction"]')!.click() })
  const passInput = document.querySelector<HTMLInputElement>("[data-signin-password]")!
  assert.equal(document.activeElement, passInput, "desktop sign-in card with prefilled username must focus Password")
  await act(async () => {
    document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })

  // 3. Compact phone: must NOT put data-autofocus on text inputs (matching VaultUnlockPopup so the software keyboard never jumps up on open).
  await loadPhoneSheetControls()
  isPhone = true
  await act(async () => {
    root.render(<InteractionCards key="phone" roomId="room-1" interactions={[signInInteraction({ id: "secret-signin-phone" })]} actions={actions} agentName="Coder" />)
  })
  await act(async () => { host.querySelector<HTMLButtonElement>('button[data-action="reply-interaction"]')!.click() })
  // Flush deferred rAF / transition fallback focus
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 450)) })
  const phoneUser = document.querySelector<HTMLInputElement>("[data-signin-username]")!
  const phonePass = document.querySelector<HTMLInputElement>("[data-signin-password]")!
  const backBtn = document.querySelector<HTMLButtonElement>("[data-sheet-back]")!
  assert.ok(backBtn, "phone sheet Back button rendered")
  assert.equal(phoneUser.hasAttribute("data-autofocus"), false, "phone sign-in card must not set data-autofocus on Username")
  assert.equal(phonePass.hasAttribute("data-autofocus"), false, "phone sign-in card must not set data-autofocus on Password")
  assert.equal(document.activeElement, backBtn, "phone sign-in sheet must focus Back rather than raising the software keyboard on an input")
  assert.notEqual(document.activeElement, phoneUser, "phone sign-in card must not auto-focus Username input on open")
  assert.notEqual(document.activeElement, phonePass, "phone sign-in card must not auto-focus Password input on open")
})
