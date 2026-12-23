import assert from "node:assert/strict"
import test from "node:test"
import type { PasskeyPrompt } from "@chariox/kernel-client/kernel-types"
import { createPasskeyPopupController, passkeyPromptsFromEvent, type PasskeyPopupKey } from "./passkey-popup-controller.js"

const prompt = (id: string, sessionId = "session-1"): PasskeyPrompt => ({
  kind: "critical_approval", session_id: sessionId, interaction_id: id,
  title: "Approve App action", message: "An App asks to perform a protected action.",
  approve_choice_id: "approve", refuse_choice_id: "deny", requested_at_ms: 1, expires_at_ms: 300_001,
})
const secretPrompt = (id: string): PasskeyPrompt => ({
  kind: "vault_secret", session_id: "kernel-access", interaction_id: id,
  title: "Value for the Vault", message: "An external agent asks for the value of Drill key, for api.example.com. It goes to your Chariox Vault and no agent sees it.",
  approve_choice_id: "secret", refuse_choice_id: "cancel", requested_at_ms: 1, expires_at_ms: 300_001,
})
const key = (name: string, extra: Partial<PasskeyPopupKey> = {}): PasskeyPopupKey => ({
  name, preventDefault() { this.defaultPrevented = true }, stopPropagation() {}, ...extra,
})
const paste = (text: string, rawText: string | null = null) => {
  const events: string[] = []
  return { events, event: { text, rawText,
    preventDefault: () => { events.push("prevent") }, stopPropagation: () => { events.push("stop") } } }
}
const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 0))
const type = (h: ReturnType<typeof harness>, text: string) => {
  for (const sequence of Array.from(text)) h.popup.handleKey(key(sequence === " " ? "space" : sequence, { sequence }))
}

function harness(serverClock?: import("./kernel-clock.js").KernelClock) {
  let connected = true
  let resolve!: () => void
  let reject!: (error: Error) => void
  const requests: unknown[][] = []
  const notices: string[] = []
  const focus: string[] = []
  const popup = createPasskeyPopupController({
    connected: () => connected, onView() {},
    ...(serverClock ? {serverClock} : {}),
    onOpen: () => focus.push("open"), onClose: () => focus.push("close"), scroll() {},
    respond: (prompt, choiceId, proof, ...rest: unknown[]) => {
      // A Vault value request is answered with a custom reply, never a passkey proof.
      requests.push(proof ? [prompt.interaction_id, choiceId, proof] : rest[0] !== undefined ? [prompt.interaction_id, choiceId, { reply: rest[0] }] : [prompt.interaction_id, choiceId])
      return new Promise<void>((yes, no) => { resolve = yes; reject = no })
    },
    notify: (message) => notices.push(message),
  })
  return { popup, requests, notices, focus,
    resolve: () => resolve(),
    reject: (message: string) => reject(new Error(message)),
    setConnected(value: boolean) { connected = value },
  }
}

test("only well-formed passkey prompts reach the popup", () => {
  const malformed = [
    { ...prompt("a"), kind: "unknown" },
    { ...prompt("b"), interaction_id: " " },
    { ...prompt("c"), refuse_choice_id: "approve" },
    { ...prompt("d"), expires_at_ms: "soon" },
    null,
  ]
  assert.deepEqual(passkeyPromptsFromEvent([...malformed, prompt("ok")]), [prompt("ok")])
  assert.deepEqual(passkeyPromptsFromEvent(undefined), [])
})

test("a new prompt needs explicit focus and does not take composer keys", () => {
  const h = harness()
  h.popup.apply([prompt("p1")])
  assert.equal(h.popup.view().open, false)
  assert.deepEqual(h.focus, [])
  assert.equal(h.popup.ownsInput(), false)
  assert.equal(h.popup.handleKey(key("x")), false)
  assert.equal(h.popup.handleKey(key("return")), false)
  assert.deepEqual(h.requests, [])
  assert.equal(h.popup.handleKey(key("f8")), true)
  assert.deepEqual(h.focus, ["open"])
  h.popup.apply([])
  assert.equal(h.popup.view().open, false)
  assert.equal(h.popup.view().count, 0)
  assert.deepEqual(h.focus, ["open", "close"])
})

test("a typed and pasted passkey is kept exactly and sent with the approve choice", async () => {
  const h = harness()
  h.popup.apply([prompt("p1")])
  h.popup.show()
  h.popup.handleKey(key("x", { shift: true, sequence: "X" }))
  h.popup.handleKey(key("\u{1D11E}", { sequence: "\u{1D11E}" }))
  h.popup.handleKey(key("1", { shift: true, sequence: "!" }))
  h.popup.handleKey(key("backspace"))
  h.popup.handleKey(key("backspace"))
  h.popup.handleKey(key("\u{1D11E}", { sequence: "\u{1D11E}" }))
  assert.equal(h.popup.handlePaste(paste("Pa$te Ünï\u{1F511} \n").event), true)
  // OpenTUI strips the escape sequence from `text`; the raw paste keeps it.
  h.popup.handlePaste(paste("AbCd", "Ab\u001b[31mCd").event)
  assert.match(h.popup.view().error ?? "", /^Paste not added/)
  h.popup.handlePaste(paste("first\nsecond").event)
  h.popup.handlePaste(paste("tab\there").event)
  h.popup.handlePaste(paste("y".repeat(512)).event)
  assert.deepEqual(h.popup.view().passkey, { length: 13, rememberMinutes: 0 })
  assert.equal(JSON.stringify(h.popup.view()).includes("Pa$te"), false, "the view holds only the length")
  h.popup.handleKey(key("return"))
  assert.deepEqual(h.requests, [["p1", "approve", { passkey: "X\u{1D11E}Pa$te Ünï\u{1F511} ", rememberMinutes: null }]])
  assert.equal(h.popup.view().passkey.length, 0, "the passkey is dropped once sent")
  h.resolve()
  await settle()
  assert.equal(h.popup.view().open, false, "answered here, it closes before the kernel's next set")
  h.popup.apply([prompt("p1")])
  assert.equal(h.popup.view().open, false, "a set sent before the answer cannot reopen it")
})

test("a terminal control sequence typed into the passkey clears it and the rest of that input", async () => {
  const h = harness()
  h.popup.apply([prompt("p1")])
  h.popup.show()
  // An unbracketed paste of styled text, as OpenTUI parses it into keys.
  h.popup.handleKey(key("a", { sequence: "a" }))
  h.popup.handleKey(key("", { sequence: "\u001b[31m", ctrl: true, meta: true, alt: true }))
  h.popup.handleKey(key("b", { sequence: "b" }))
  h.popup.handleKey(key("return", { sequence: "\r" }))
  assert.equal(h.requests.length, 0)
  assert.equal(h.popup.view().passkey.length, 0)
  assert.match(h.popup.view().error ?? "", /control sequence/)
  await settle()
  type(h, "o")
  h.popup.handleKey(key("return"))
  assert.deepEqual(h.requests, [["p1", "approve", { passkey: "o", rememberMinutes: null }]])
})

test("a wrong passkey keeps the popup open and asks again", async () => {
  const h = harness()
  h.popup.apply([prompt("p1")])
  h.popup.show()
  type(h, "guess")
  h.popup.handleKey(key("return"))
  h.reject("local transport `critical approval` failed: PASSKEY_REJECTED: the passkey is not correct")
  await settle()
  assert.equal(h.popup.view().open, true)
  assert.equal(h.popup.view().error, "That passkey is not correct.")
  assert.equal(h.popup.view().passkey.length, 0)
  h.popup.handleKey(key("return"))
  assert.deepEqual(h.requests[1], ["p1", "approve"], "the kernel checks owner-wide presence")
  h.reject("PASSKEY_REQUIRED: enter your passkey")
  await settle()
  assert.equal(h.popup.view().error, "Enter your Chariox passkey to approve.")
})

test("a later answer is told it was already answered and the popup closes", async () => {
  const h = harness()
  h.popup.apply([prompt("p1"), prompt("p2")])
  h.popup.show()
  type(h, "right")
  h.popup.handleKey(key("return"))
  h.reject("PASSKEY_ALREADY_ANSWERED: already answered")
  await settle()
  assert.deepEqual(h.notices, ["This passkey request was already answered."])
  assert.equal(h.popup.view().prompt?.interaction_id, "p2")
  assert.equal(h.popup.view().error, null)
})

test("Ctrl+R refuses with the refuse choice and no passkey", async () => {
  const h = harness()
  h.popup.apply([prompt("p1")])
  h.popup.show()
  type(h, "half")
  h.popup.handleKey(key("r", { ctrl: true, sequence: "\u0012" }))
  assert.deepEqual(h.requests, [["p1", "deny"]])
  assert.equal(h.popup.view().passkey.length, 0)
})

test("Esc hides the popup and only explicit focus brings it back", () => {
  const h = harness()
  h.popup.apply([prompt("p1")])
  h.popup.show()
  type(h, "secret")
  h.popup.handleKey(key("escape"))
  assert.equal(h.popup.view().open, false)
  assert.equal(h.popup.view().count, 1, "the prompt stays pending in the kernel")
  assert.equal(h.popup.view().passkey.length, 0, "hiding drops the typed passkey")
  assert.equal(h.popup.handleKey(key("x")), false, "a hidden popup takes no keys")
  assert.equal(h.popup.handleKey(key("f8")), true)
  assert.equal(h.popup.view().open, true)
  h.popup.handleKey(key("escape"))
  h.popup.apply([prompt("p1")])
  assert.equal(h.popup.view().open, false, "the same set does not reopen it")
  h.popup.apply([prompt("p1"), prompt("p2")])
  assert.equal(h.popup.view().open, false)
  assert.equal(h.popup.view().prompt?.interaction_id, "p1")
  h.popup.handleKey(key("escape"))
  assert.equal(h.popup.show("session-1", "p2"), true)
  assert.equal(h.popup.view().prompt?.interaction_id, "p2")
  assert.equal(h.popup.show("session-1", "unknown"), false)
})

test("the kernel decides whether remembered presence still authorizes an approval", async () => {
  const h = harness()
  h.popup.apply([prompt("p1"), prompt("p2")])
  h.popup.show()
  type(h, "x")
  h.popup.handleKey(key("tab"))
  assert.equal(h.popup.view().passkey.rememberMinutes, 5)
  h.popup.handleKey(key("return"))
  assert.deepEqual(h.requests[0], ["p1", "approve", { passkey: "x", rememberMinutes: 5 }])
  h.resolve()
  await settle()
  assert.equal(h.popup.view().prompt?.interaction_id, "p2")
  assert.equal(h.popup.view().open, false)
  h.popup.handleKey(key("return"))
  assert.equal(h.requests.length, 1, "remembered presence cannot consume a composer Enter")
  h.popup.show()
  h.popup.handleKey(key("return"))
  assert.deepEqual(h.requests[1], ["p2", "approve"])
  h.reject("PASSKEY_REQUIRED: approving this critical action needs your Chariox passkey")
  await settle()
  assert.equal(h.popup.view().error, "Enter your Chariox passkey to approve.")
  h.popup.handleKey(key("return"))
  assert.deepEqual(h.requests[2], ["p2", "approve"])
})

test("a fresh terminal tries the owner's kernel remember window without local proof", async () => {
  const h = harness()
  h.popup.apply([prompt("remembered-in-another-client")])
  h.popup.show()
  h.popup.handleKey(key("return"))
  assert.deepEqual(h.requests, [["remembered-in-another-client", "approve"]])
  h.resolve()
  await settle()
  assert.equal(h.popup.view().count, 0)
})

test("a disconnected terminal sends nothing", () => {
  const h = harness()
  h.popup.apply([prompt("p1")])
  h.popup.show()
  h.setConnected(false)
  type(h, "secret")
  h.popup.handleKey(key("return"))
  h.popup.handleKey(key("r", { ctrl: true }))
  assert.equal(h.requests.length, 0)
  assert.equal(h.popup.view().connected, false)
})

test("a passkey typed for one request never answers another that takes its place", async () => {
  const h = harness()
  h.popup.apply([prompt("p1"), prompt("p2")])
  h.popup.show()
  type(h, "for-p1")
  h.popup.handleKey(key("tab"))
  assert.deepEqual(h.popup.view().passkey, { length: 6, rememberMinutes: 5 })
  // Another terminal answered p1: the kernel's set keeps only p2, at index 0.
  h.popup.apply([prompt("p2")])
  assert.equal(h.popup.view().prompt?.interaction_id, "p2")
  assert.deepEqual(h.popup.view().passkey, { length: 0, rememberMinutes: 0 })
  h.popup.handleKey(key("return"))
  assert.deepEqual(h.requests, [], "nothing typed for p2, so nothing is sent")
  // The same explicitly focused request keeps what was typed for it.
  h.popup.show()
  type(h, "for-p2")
  h.popup.apply([prompt("p2"), prompt("p3")])
  assert.equal(h.popup.view().passkey.length, 6)
  // An earlier request leaving moves the shown one, never the entry.
  h.popup.apply([prompt("p0"), prompt("p2"), prompt("p3")])
  assert.equal(h.popup.view().prompt?.interaction_id, "p2")
  assert.equal(h.popup.view().passkey.length, 6)
  h.popup.apply([prompt("p2"), prompt("p3")])
  assert.equal(h.popup.view().prompt?.interaction_id, "p2")
  assert.equal(h.popup.view().passkey.length, 6)
})

test("an answered earlier request leaves the shown one in view", async () => {
  const h = harness()
  h.popup.apply([prompt("p1"), prompt("p2"), prompt("p3")])
  h.popup.show()
  h.popup.handleKey(key("r", { ctrl: true }))
  assert.deepEqual(h.requests, [["p1", "deny"]])
  // The approval panel shows another request while the refusal is pending.
  assert.equal(h.popup.show("session-1", "p3"), true)
  h.resolve()
  await settle()
  assert.equal(h.popup.view().prompt?.interaction_id, "p3")
  assert.equal(h.popup.view().count, 2)
})

test("access grants and extensions require a fresh passkey and let the owner choose a bounded term", async () => {
  const h = harness()
  h.popup.apply([prompt("critical")])
  h.popup.show()
  type(h, "correct")
  h.popup.handleKey(key("tab"))
  h.popup.handleKey(key("return"))
  h.resolve(); await settle()
  for (const kind of ["access_grant", "access_extension"] as const) {
    const access = { ...prompt(kind), kind, term: { minutes: 30 }, max_lifetime_minutes: 45 }
    h.popup.apply([access])
    h.popup.show()
    const count = h.requests.length
    h.popup.handleKey(key("return"))
    await settle()
    assert.equal(h.requests.length, count, "remembered critical presence cannot grant access")
    assert.match(h.popup.view().error!, /Enter your Chariox passkey/)
    h.popup.handleKey(key("tab"))
    assert.equal(h.popup.view().passkey.rememberMinutes, 0)
    assert.equal(h.popup.view().passkey.lifetime, 45)
    type(h, "fresh")
    h.popup.handleKey(key("return"))
    assert.deepEqual(h.requests.at(-1), [kind, "approve", { passkey: "fresh", rememberMinutes: null, accessLifetime: 45 }])
    h.resolve(); await settle()
  }
})

test("only a new access grant can last until the agent exits", async () => {
  for (const [kind, afterMax] of [["access_grant", "until_exit"], ["access_extension", 5]] as const) {
    const h = harness()
    h.popup.apply([{ ...prompt(kind), kind, term: { minutes: 480 }, max_lifetime_minutes: 1440 }])
    h.popup.show()
    assert.equal(h.popup.view().passkey.lifetime, 480)
    h.popup.handleKey(key("tab"))
    assert.equal(h.popup.view().passkey.lifetime, 1440)
    h.popup.handleKey(key("tab"))
    assert.equal(h.popup.view().passkey.lifetime, afterMax, kind)
    if (kind === "access_grant") {
      type(h, "fresh")
      h.popup.handleKey(key("return"))
      assert.deepEqual(h.requests.at(-1), [kind, "approve", { passkey: "fresh", rememberMinutes: null, accessLifetime: "until_exit" }])
    }
  }
})

test("a request that asked for until-exit opens the popup on it", () => {
  const h = harness()
  h.popup.apply([{ ...prompt("access_grant"), kind: "access_grant", term: "until_holder_exits", max_lifetime_minutes: 1440 }])
  h.popup.show()
  assert.equal(h.popup.view().passkey.lifetime, "until_exit")
})

test("MP-08/MP-10/MP-11 A04 sudo asks for a fresh passkey and offers a 1-8 hour window", async () => {
  const h = harness()
  h.popup.apply([prompt("critical")])
  h.popup.show()
  type(h, "correct")
  h.popup.handleKey(key("tab"))
  h.popup.handleKey(key("return"))
  h.resolve(); await settle()
  const sudo = { ...prompt("sudo"), kind: "sudo" as const, lifetime_minutes: 60, max_lifetime_minutes: 480 }
  assert.deepEqual(passkeyPromptsFromEvent([sudo]), [sudo])
  h.popup.apply([sudo])
  h.popup.show()
  const count = h.requests.length
  h.popup.handleKey(key("return"))
  await settle()
  assert.equal(h.requests.length, count, "the remembered critical passkey never mints sudo")
  assert.match(h.popup.view().error!, /Enter your Chariox passkey/)
  assert.equal(h.popup.view().passkey.lifetime, 60)
  const offered: Array<number | string> = [60]
  for (let i = 0; i < 4; i++) {
    h.popup.handleKey(key("tab"))
    offered.push(h.popup.view().passkey.lifetime!)
  }
  assert.deepEqual(offered, [60, 120, 240, 480, 60])
  assert.equal(h.popup.view().passkey.rememberMinutes, 0)
  h.popup.handleKey(key("tab"))
  type(h, "fresh")
  h.popup.handleKey(key("return"))
  assert.deepEqual(h.requests.at(-1), ["sudo", "approve", { passkey: "fresh", rememberMinutes: null, accessLifetime: 120 }])
  h.resolve(); await settle()
})

test("MP-08/MP-11 reconnect rejects stale acknowledgements and rechecks kernel presence", async () => {
  const h = harness()
  h.popup.apply([prompt("old")])
  h.popup.show()
  type(h, "pk")
  h.popup.cycleRemember()
  const pending = h.popup.approve()
  h.popup.invalidateConnectionState()
  h.resolve()
  await pending
  h.popup.apply([prompt("fresh")])
  h.popup.show()
  const check = h.popup.approve()
  assert.deepEqual(h.requests[1], ["fresh", "approve"])
  h.reject("PASSKEY_REQUIRED: enter your passkey")
  await check
  assert.match(h.popup.view().error ?? "", /Enter your Chariox passkey/)
})

test("MP-08/MP-11 resume keeps an already fresh prompt feed", () => {
  const h = harness()
  h.popup.invalidateConnectionState()
  h.popup.apply([prompt("fresh")])
  h.popup.invalidateConnectionState({preservePrompts: true})
  assert.equal(h.popup.view().count, 1)
  assert.equal(h.popup.view().prompt?.interaction_id, "fresh")
})


test("MP-08/MP-11 kernel countdown expires once and reports the unanswered extension", () => {
  let now = 1_000
  const h = harness({now: () => now, synchronize: async () => {}, invalidate() {}})
  try {
    h.popup.apply([{...prompt("timed"), kind: "access_extension", expires_at_ms: 4_000}])
    assert.equal(h.popup.view().remainingMs, 3_000)
    now = 4_001
    h.popup.apply([])
    assert.equal(h.popup.view().count, 0)
    assert.deepEqual(h.notices, ["Extension request expired — access ended"])
    h.popup.apply([])
    assert.equal(h.notices.length, 1)
  } finally {h.popup.dispose()}
})

for (const reason of ["expired", "answered", "revoked"] as const) {
  test(`MP-08/MP-11 sudo closure ${reason} is authoritative with a lagging client clock`, () => {
    const h = harness({now: () => 1_000, synchronize: async () => {}, invalidate() {}})
    const pending = {...prompt("timed-sudo"), kind: "sudo" as const, expires_at_ms: 4_000}
    const metadata = {kernel_now_ms: 4_001, closed: [{session_id: pending.session_id, interaction_id: pending.interaction_id, kind: pending.kind, expires_at_ms: pending.expires_at_ms, reason}]}
    try {
      h.popup.apply([pending], {kernel_now_ms: 1_000, closed: []})
      h.popup.apply([], metadata)
      h.popup.apply([], metadata)
      assert.equal(h.popup.view().count, 0)
      assert.deepEqual(h.notices, reason === "expired" ? ["Sudo request expired"] : [])
    } finally {h.popup.dispose()}
  })
}

test("MP-08/MP-10/MP-11 a new sudo extension remains visible beside an answered attempt", async () => {
  const h = harness()
  const first: PasskeyPrompt = { ...prompt("sudo:window:extend:1:first"), kind: "sudo", refuse_choice_id: "refuse", lifetime_minutes: 60, max_lifetime_minutes: 480 }
  const retry = { ...first, interaction_id: "sudo:window:extend:1:retry" }
  h.popup.apply([first])
  h.popup.show()
  h.popup.handleKey(key("r", { ctrl: true }))
  assert.deepEqual(h.requests, [[first.interaction_id, "refuse"]])
  h.resolve()
  await settle()
  // Coalesced feeds can still contain the answered attempt when the retry arrives.
  h.popup.apply([first, retry])
  assert.equal(h.popup.show(), true)
  assert.equal(h.popup.view().prompt?.interaction_id, retry.interaction_id)
  assert.equal(h.popup.view().count, 1)
  assert.equal(h.popup.view().passkey.length, 0)
})

test("a Vault value request reaches the popup and the typed value is its custom reply", async () => {
  assert.deepEqual(passkeyPromptsFromEvent([secretPrompt("s1"), prompt("p1")]), [secretPrompt("s1"), prompt("p1")])
  const h = harness()
  h.popup.apply([secretPrompt("s1")])
  h.popup.show()
  assert.equal(h.popup.view().open, true)
  h.popup.handleKey(key("return"))
  assert.deepEqual(h.requests, [], "nothing to send before a value is typed")
  assert.equal(h.popup.view().error, null)
  type(h, "sk-live-1")
  assert.equal(h.popup.view().passkey.length, 9)
  assert.equal(JSON.stringify(h.popup.view()).includes("sk-live-1"), false, "the view holds only the length")
  h.popup.handleKey(key("return"))
  assert.deepEqual(h.requests, [["s1", "secret", { reply: "sk-live-1" }]])
  assert.equal(h.popup.view().passkey.length, 0, "the value is dropped once sent")
  h.resolve()
  await settle()
  assert.equal(h.popup.view().open, false)
})

test("a refused Vault value is not kept for the next try", async () => {
  const h = harness()
  h.popup.apply([secretPrompt("s1")])
  h.popup.show()
  type(h, "sk-live-1")
  h.popup.handleKey(key("return"))
  h.reject("unreachable")
  await settle()
  assert.equal(h.popup.view().passkey.length, 0)
  assert.equal(JSON.stringify(h.popup.view()).includes("sk-live-1"), false)
})

test("Ctrl+R cancels a Vault value request and sends no value", () => {
  const h = harness()
  h.popup.apply([secretPrompt("s1")])
  h.popup.show()
  type(h, "half")
  h.popup.handleKey(key("r", { ctrl: true, sequence: "\u0012" }))
  assert.deepEqual(h.requests, [["s1", "cancel"]])
  assert.equal(h.popup.view().passkey.length, 0)
})

test("a Vault value longer than a passkey is typed, pasted and sent whole", async () => {
  const token = "sk-live-".padEnd(1_000, "x")
  const typedIn = harness()
  typedIn.popup.apply([secretPrompt("s1")])
  typedIn.popup.show()
  type(typedIn, token)
  assert.equal(typedIn.popup.view().passkey.length, 1_000)
  assert.equal(typedIn.popup.view().error, null)
  typedIn.popup.handleKey(key("return"))
  assert.deepEqual(typedIn.requests, [["s1", "secret", { reply: token }]])

  const pastedIn = harness()
  pastedIn.popup.apply([secretPrompt("s2")])
  pastedIn.popup.show()
  pastedIn.popup.handlePaste(paste(token).event)
  assert.equal(pastedIn.popup.view().passkey.length, 1_000)
  assert.equal(pastedIn.popup.view().error, null)
  pastedIn.popup.handleKey(key("return"))
  assert.deepEqual(pastedIn.requests, [["s2", "secret", { reply: token }]])
})

test("a passkey keeps its own shorter limit", () => {
  const h = harness()
  h.popup.apply([prompt("p1")])
  h.popup.show()
  h.popup.handlePaste(paste("y".repeat(513)).event)
  assert.equal(h.popup.view().passkey.length, 0)
  assert.match(h.popup.view().error ?? "", /^Paste not added/)
})

test("MP-08/MP-09/MP-10/MP-11 a card payment needs the typed passkey and offers no remember window", async () => {
  const h = harness()
  const payment = prompt("vault-card-0000000000000001")
  h.popup.apply([payment])
  h.popup.show()
  h.popup.handleKey(key("return"))
  await settle()
  assert.equal(h.requests.length, 0, "a remembered passkey never approves a payment")
  assert.match(h.popup.view().error!, /Enter your Chariox passkey/)
  h.popup.handleKey(key("tab"))
  assert.equal(h.popup.view().passkey.rememberMinutes, 0)
  type(h, "typed")
  h.popup.handleKey(key("return"))
  assert.deepEqual(h.requests.at(-1), [payment.interaction_id, "approve", { passkey: "typed", rememberMinutes: null }])
})

const installPrompt = {
  kind: "app_install", session_id: "room-1", session_alias: "Projects", interaction_id: "app_install_op-1",
  title: "Install App", message: "Install this App with the declared capabilities?",
  approve_choice_id: "approve", refuse_choice_id: "decline", requested_at_ms: 1, expires_at_ms: Number.MAX_SAFE_INTEGER,
  app_install: { request_id: "op-1", operation: "install", review: { appId: "com.excalidraw", version: "1.0.0", publisherName: "Excalidraw" } },
}

test("an App install decision from the feed needs no passkey, never expires and is answered on Enter", async () => {
  let now = 1_000
  const h = harness({now: () => now, synchronize: async () => {}, invalidate() {}})
  try {
    const feed = { event: "passkey_prompts_changed", kernel_now_ms: 1_000, prompts: [installPrompt] }
    const prompts = passkeyPromptsFromEvent(feed.prompts, true)
    assert.equal(prompts.length, 1)
    h.popup.apply(prompts, feed)
    assert.equal(h.popup.show(), true)
    now = 400 * 24 * 3_600_000
    h.popup.apply(prompts, { kernel_now_ms: now })
    assert.equal(h.popup.view().count, 1)
    assert.deepEqual(h.notices, [])
    h.popup.handleKey(key("return"))
    await settle()
    assert.deepEqual(h.requests, [["app_install_op-1", "approve"]])
    h.resolve()
    await settle()
    assert.equal(h.popup.view().count, 0)
  } finally {h.popup.dispose()}
})

test("an App install decision is declined with Ctrl+R and a malformed review is not a prompt", async () => {
  const h = harness()
  try {
    assert.equal(passkeyPromptsFromEvent([{ ...installPrompt, app_install: undefined }]).length, 0)
    h.popup.apply(passkeyPromptsFromEvent([installPrompt]))
    h.popup.show()
    h.popup.handleKey(key("r", { ctrl: true }))
    await settle()
    assert.deepEqual(h.requests, [["app_install_op-1", "decline"]])
  } finally {h.popup.dispose()}
})

test("passkey popup rejects non-finite timestamps, guards empty sudo lifetime options, and handles non-string paste", () => {
  assert.equal(passkeyPromptsFromEvent([{ ...installPrompt, expires_at_ms: Number.NaN }]).length, 0)
  assert.equal(passkeyPromptsFromEvent([{ ...installPrompt, requested_at_ms: Number.POSITIVE_INFINITY }]).length, 0)

  const h = harness()
  try {
    const narrowSudo = {
      ...prompt("sudo-1"),
      kind: "sudo" as const,
      lifetime_minutes: 30,
      max_lifetime_minutes: 30,
    }
    h.popup.apply([narrowSudo])
    h.popup.show()
    h.popup.cycleRemember()
    assert.equal(h.popup.view().passkey.lifetime, 30)
    assert.equal(h.popup.handlePaste({ text: undefined as unknown as string, preventDefault() {}, stopPropagation() {} }), true)
  } finally {
    h.popup.dispose()
  }
})
