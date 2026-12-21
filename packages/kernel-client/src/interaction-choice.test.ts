import assert from "node:assert/strict"
import test from "node:test"

import type { RuntimeInteraction } from "./kernel-types.js"
import {
  appendInteractionCustomReply,
  deleteInteractionCustomReply,
  interactionCustomChoiceIndex,
  interactionCustomReplyKeyText,
  interactionCustomReplyPasteText,
  nextInteractionChoiceIndex,
  resolveInteractionChoiceKeyAction,
  resolveInteractionChoiceSubmission,
  shouldEditCustomInteractionOnEnter,
} from "./interaction-choice.js"

test("resolveInteractionChoiceSubmission submits regular choices", () => {
  assert.deepEqual(resolveInteractionChoiceSubmission({
    interaction: interaction(),
    selectedIndex: 1,
    customReply: "",
  }), {
    action: "submit",
    selectedIndex: 1,
    choiceId: "deny",
    customReply: null,
  })
})

test("resolveInteractionChoiceSubmission can attach custom replies to fixed choices", () => {
  assert.deepEqual(resolveInteractionChoiceSubmission({
    interaction: interaction({
      custom_choice: {
        id: "passphrase",
        label: "Passphrase",
        input_kind: "secret",
      },
    }),
    selectedIndex: 0,
    customReply: "vault-passphrase",
  }), {
    action: "submit",
    selectedIndex: 0,
    choiceId: "allow",
    customReply: "vault-passphrase",
  })
})

test("resolveInteractionChoiceSubmission validates custom replies", () => {
  const source = interaction({
    custom_choice: {
      id: "custom",
      label: "Custom",
      min_length: 3,
      max_length: 10,
    },
  })

  assert.deepEqual(resolveInteractionChoiceSubmission({
    interaction: source,
    requestedIndex: 99,
    customReply: "ok",
  }), {
    action: "edit_custom",
  })
  assert.deepEqual(resolveInteractionChoiceSubmission({
    interaction: source,
    requestedIndex: 99,
    customReply: "ship",
  }), {
    action: "submit",
    selectedIndex: 2,
    choiceId: "custom",
    customReply: "ship",
  })
})

test("resolveInteractionChoiceSubmission reports unavailable empty interactions", () => {
  assert.deepEqual(resolveInteractionChoiceSubmission({
    interaction: interaction({ choices: [] }),
    selectedIndex: 0,
    customReply: "",
  }), {
    action: "unavailable",
  })
})

test("interaction choice helpers handle cycling and custom indexes", () => {
  const source = interaction({
    custom_choice: {
      id: "custom",
      label: "Custom",
    },
  })
  assert.equal(interactionCustomChoiceIndex(source), 2)
  assert.equal(nextInteractionChoiceIndex({ interaction: source, currentIndex: 2, delta: 1 }), 0)
  assert.equal(nextInteractionChoiceIndex({ interaction: source, currentIndex: 0, delta: -1 }), 2)
  assert.equal(nextInteractionChoiceIndex({
    interaction: interaction({ choices: [] }),
    currentIndex: 0,
    delta: 1,
  }), null)
})

test("custom reply helpers respect editing thresholds", () => {
  const source = interaction({
    custom_choice: {
      id: "custom",
      label: "Custom",
    },
  })
  assert.equal(appendInteractionCustomReply({ current: "ab", input: "c", maxLength: 3 }), "abc")
  assert.equal(appendInteractionCustomReply({ current: "abc", input: "d", maxLength: 3 }), "abc")
  assert.equal(deleteInteractionCustomReply("abc"), "ab")
  assert.equal(shouldEditCustomInteractionOnEnter({
    interaction: source,
    selectedIndex: 2,
    customReply: "",
  }), true)
  assert.equal(shouldEditCustomInteractionOnEnter({
    interaction: source,
    selectedIndex: 2,
    customReply: "custom",
  }), false)
})

test("resolveInteractionChoiceKeyAction handles custom reply editing keys", () => {
  const source = interaction({
    custom_choice: {
      id: "custom",
      label: "Custom",
    },
  })

  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: source,
    event: { name: "a" },
    selectedIndex: 2,
    customEditing: true,
    customReply: "",
  }), {
    action: "append_custom_reply",
    input: "a",
    consumeEvent: true,
  })
  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: source,
    event: { name: "backspace" },
    selectedIndex: 2,
    customEditing: true,
    customReply: "abc",
  }), {
    action: "delete_custom_reply",
    consumeEvent: true,
  })
  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: source,
    event: { name: "escape" },
    selectedIndex: 2,
    customEditing: true,
    customReply: "abc",
  }), {
    action: "cancel_custom_edit",
    consumeEvent: true,
  })
  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: source,
    event: { name: "tab" },
    selectedIndex: 2,
    customEditing: true,
    customReply: "abc",
  }), {
    action: "handled",
    consumeEvent: false,
  })
})

test("custom replies keep letter case, shifted symbols, spaces and Unicode as typed", () => {
  const source = interaction({ custom_choice: { id: "passphrase", label: "Vault passphrase", input_kind: "secret" } })
  // Terminal key events as OpenTUI parses them: legacy bytes name a shifted
  // letter in lower case and keep the typed text in `sequence`; the kitty
  // protocol puts its associated text in `sequence`.
  const keys = [
    { name: "c", shift: true, sequence: "C" },
    { name: "o", sequence: "o" },
    { name: "r", shift: true, sequence: "R" },
    { name: "1", shift: true, sequence: "!" },
    { name: "@", sequence: "@" },
    { name: "3", shift: true, sequence: "#" },
    { name: "space", sequence: " " },
    { name: "é", sequence: "é" },
    { name: "\u{1D11E}", sequence: "\u{1D11E}" },
    { name: "ß", shift: true, sequence: "ẞ" },
    // kitty without associated text: the sequence is the escape sequence.
    { name: "z", shift: true, sequence: "\u001b[122;2u" },
  ]
  let reply = ""
  for (const event of keys) {
    const action = resolveInteractionChoiceKeyAction({
      interaction: source,
      event,
      selectedIndex: 2,
      customEditing: true,
      customReply: reply,
    })
    assert.equal(action.action, "append_custom_reply", event.name)
    reply = appendInteractionCustomReply({
      current: reply,
      input: action.action === "append_custom_reply" ? action.input : "",
      maxLength: 512,
    })
  }
  assert.equal(reply, "CoR!@# é\u{1D11E}ẞZ")
  assert.notEqual(reply, reply.toLowerCase())
})

test("custom reply key text ignores chords and keys that type nothing", () => {
  assert.equal(interactionCustomReplyKeyText({ name: "a", ctrl: true, sequence: "\u0001" }), "")
  assert.equal(interactionCustomReplyKeyText({ name: "a", meta: true, sequence: "\u001ba" }), "")
  assert.equal(interactionCustomReplyKeyText({ name: "b", alt: true, sequence: "b" }), "")
  assert.equal(interactionCustomReplyKeyText({ name: "up", sequence: "\u001b[A" }), "")
  assert.equal(interactionCustomReplyKeyText({ name: "f1", sequence: "\u001bOP" }), "")
  assert.equal(interactionCustomReplyKeyText({ name: "tab", sequence: "\t" }), "")
  assert.equal(interactionCustomReplyKeyText({ name: "a", shift: true }), "A")
  assert.equal(interactionCustomReplyKeyText({ name: "space" }), " ")
  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: interaction({ custom_choice: { id: "custom", label: "Custom" } }),
    event: { name: "a", ctrl: true, sequence: "\u0001" },
    selectedIndex: 2,
    customEditing: true,
    customReply: "",
  }), { action: "handled", consumeEvent: false })
})

test("pasted custom replies are kept exactly, one line, within the length limit", () => {
  assert.equal(interactionCustomReplyPasteText("Mixed Case!@# é\u{1D11E}"), "Mixed Case!@# é\u{1D11E}")
  assert.equal(interactionCustomReplyPasteText("Copied-Line\r\n"), "Copied-Line")
  assert.equal(interactionCustomReplyPasteText("two\nlines"), null)
  assert.equal(interactionCustomReplyPasteText("tab\there"), null)
  assert.equal(interactionCustomReplyPasteText("esc\u001b[31m"), null)
  assert.equal(
    appendInteractionCustomReply({ current: "Ab", input: "C\u{1D11E}dE", maxLength: 4 }),
    "AbC\u{1D11E}",
  )
  assert.equal(deleteInteractionCustomReply("aB\u{1D11E}"), "aB")
})

test("custom reply minimum length counts characters, as the kernel does", () => {
  const source = interaction({ custom_choice: { id: "custom", label: "Custom", min_length: 2 } })
  assert.deepEqual(resolveInteractionChoiceSubmission({
    interaction: source,
    selectedIndex: 2,
    customReply: "\u{1D11E}",
  }), { action: "edit_custom" })
})

test("resolveInteractionChoiceKeyAction handles navigation and submission keys", () => {
  const source = interaction({
    custom_choice: {
      id: "custom",
      label: "Custom",
    },
  })

  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: source,
    event: { name: "left" },
    selectedIndex: 0,
    customEditing: false,
    customReply: "",
  }), {
    action: "cycle",
    delta: -1,
    consumeEvent: true,
  })
  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: source,
    event: { name: "3" },
    selectedIndex: 0,
    customEditing: false,
    customReply: "",
  }), {
    action: "begin_custom_edit",
    selectedIndex: 2,
    consumeEvent: true,
  })
  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: source,
    event: { name: "1" },
    selectedIndex: 0,
    customEditing: false,
    customReply: "",
  }), {
    action: "submit",
    choiceIndex: 0,
    consumeEvent: true,
  })
  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: source,
    event: { name: "enter" },
    selectedIndex: 2,
    customEditing: false,
    customReply: "",
  }), {
    action: "begin_custom_edit",
    selectedIndex: 2,
    consumeEvent: true,
  })
  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: source,
    event: { name: "enter" },
    selectedIndex: 2,
    customEditing: false,
    customReply: "custom",
  }), {
    action: "submit",
    consumeEvent: true,
  })
})

test("resolveInteractionChoiceKeyAction ignores releases and unrelated keys", () => {
  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: interaction(),
    event: { name: "enter", eventType: "release" },
    selectedIndex: 0,
    customEditing: false,
    customReply: "",
  }), {
    action: "ignore",
  })
  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: interaction(),
    event: { name: "x" },
    selectedIndex: 0,
    customEditing: false,
    customReply: "",
  }), {
    action: "ignore",
  })
})

test("interaction choice helpers guard negative/non-finite indices, chords, and non-digit names", () => {
  const source = interaction()
  assert.deepEqual(resolveInteractionChoiceSubmission({
    interaction: source,
    selectedIndex: -5,
    customReply: "",
  }), {
    action: "submit",
    selectedIndex: 0,
    choiceId: "allow",
    customReply: null,
  })
  assert.deepEqual(resolveInteractionChoiceSubmission({
    interaction: source,
    requestedIndex: Number.NaN,
    customReply: "",
  }), {
    action: "submit",
    selectedIndex: 0,
    choiceId: "allow",
    customReply: null,
  })
  assert.equal(nextInteractionChoiceIndex({ interaction: source, currentIndex: 0, delta: -5 }), 1)
  assert.equal(nextInteractionChoiceIndex({ interaction: source, currentIndex: -3, delta: 0 }), 1)
  assert.equal(nextInteractionChoiceIndex({ interaction: source, currentIndex: Number.NaN, delta: 1 }), 1)
  assert.equal(appendInteractionCustomReply({ current: "ab", input: "c", maxLength: -1 }), "ab")
  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: source,
    event: { name: "1", ctrl: true },
    selectedIndex: 0,
    customEditing: false,
    customReply: "",
  }), { action: "ignore" })
  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: source,
    event: { name: "enter", meta: true },
    selectedIndex: 0,
    customEditing: false,
    customReply: "",
  }), { action: "ignore" })
  assert.deepEqual(resolveInteractionChoiceKeyAction({
    interaction: source,
    event: { name: "1x" },
    selectedIndex: 0,
    customEditing: false,
    customReply: "",
  }), { action: "ignore" })
})

function interaction(overrides: Partial<Extract<RuntimeInteraction, { agent_id: string }>> = {}): RuntimeInteraction {
  return {
    id: "interaction-1",
    agent_id: "agent-1",
    kind: "choice",
    level: "info",
    title: null,
    message: "Choose",
    choices: [
      { id: "allow", label: "Allow", reply: "yes" },
      { id: "deny", label: "Deny", reply: "no" },
    ],
    custom_choice: null,
    timeout_sec: null,
    default_on_timeout: null,
    requested_at_ms: 1,
    ...overrides,
  }
}
