// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { paymentCardRefusal, paymentCardValue } from "./payment-card.js"
import { vaultEntries } from "./entries.js"
import { paymentCardBinding, vaultUseBinding } from "./use-binding.js"
import { VaultEntriesModel } from "./entries-model.js"

// Published payment-provider test numbers, never real ones.
const now = Date.UTC(2026, 10, 9)
const card = { number: "4242 4242 4242 4242", expiry: "08 / 29", securityCode: "123", nameOnCard: "A. Example" }

test("a typed card becomes the kernel's one structured value", () => {
  const made = paymentCardValue(card, now)
  assert.ok(made.ok)
  assert.deepEqual(JSON.parse(made.ok ? made.value : "{}"), { number: "4242424242424242", expiry_month: 8, expiry_year: 2029, security_code: "123", name: "A. Example" })
  for (const expiry of ["08/29", "0829", "08/2029", " 8 / 29 "]) {
    const other = paymentCardValue({ ...card, expiry }, now)
    assert.ok(other.ok && JSON.parse(other.value).expiry_year === 2029 && JSON.parse(other.value).expiry_month === 8, expiry)
  }
})

test("every refusal is one fixed calm sentence that never contains what was typed", () => {
  const cases: [Partial<typeof card>, string][] = [
    [{ number: "4242 4242 4242 4241" }, "Enter a valid card number."],
    [{ number: "4242-abcd-4242-4242" }, "Enter a valid card number."],
    [{ number: "" }, "Enter a valid card number."],
    [{ expiry: "07 / 26" }, "Enter an expiry date that has not passed."],
    [{ expiry: "13 / 29" }, "Enter an expiry date that has not passed."],
    [{ expiry: "soon" }, "Enter an expiry date that has not passed."],
    [{ securityCode: "12" }, "Enter the 3 or 4 digit security code."],
    [{ securityCode: "12a" }, "Enter the 3 or 4 digit security code."],
    [{ nameOnCard: "A".repeat(101) }, "Enter the name on the card."],
  ]
  for (const [change, sentence] of cases) {
    const made = paymentCardValue({ ...card, ...change }, now)
    assert.ok(!made.ok && made.message === sentence, JSON.stringify(change))
    assert.ok(!made.ok && !made.message.includes("4242") && !made.message.includes("123"))
  }
  assert.ok(paymentCardValue({ ...card, expiry: "11 / 26" }, now).ok, "the current month has not passed")
})

test("the name on the card is optional and left out of the value when empty", () => {
  const without = paymentCardValue({ ...card, nameOnCard: "  " }, now)
  assert.ok(without.ok && !("name" in JSON.parse(without.value)))
  const long = paymentCardValue({ ...card, nameOnCard: "A".repeat(101) }, now)
  assert.ok(!long.ok)
})

test("the kernel's own validation refusals map to the same fixed sentences and nothing else is shown", () => {
  for (const sentence of ["Enter a valid card number.", "Enter an expiry date that has not passed.", "Enter the 3 or 4 digit security code.", "Enter the name on the card.", "Enter the card number, expiry, security code and name."]) {
    assert.equal(paymentCardRefusal(Error(`vault_payment_card: ${sentence}`)), sentence)
  }
  assert.equal(paymentCardRefusal(Error("socket 4242424242424242 closed")), null)
  assert.equal(paymentCardRefusal("not an error"), null)
})

test("a payment card is marked as a card and bound to no site, whatever was typed as a use", () => {
  assert.equal(vaultUseBinding("Payment card", ""), paymentCardBinding)
  assert.equal(vaultUseBinding("Payment card", "shop.example"), paymentCardBinding)
  assert.equal(paymentCardBinding.value_kind, "payment_card")
  assert.ok(!JSON.stringify(paymentCardBinding).includes("origin"))
})

const listed = (metadata: Record<string, unknown>) => ({ CredentialsListed: { credentials: [{ id: "card-1", description: "Company card", source: { type: "vault", key: "k" }, allowed_hosts: [], allowed_uses: ["browser"], injection: { kind: "browser" },
  metadata: { created_by_kind: "owner_payment_card", created_at_ms: 5, use_binding: paymentCardBinding, payment_card: { last4: "4242", expiry_month: 8, expiry_year: 2029, name: "A. Example", brand: "Visa" }, ...metadata } }] } })

test("the owner list shows brand, last four, expiry and name only, under Payment card", () => {
  const [entry] = vaultEntries(listed({}))
  assert.equal(entry!.kind, "Payment card")
  assert.equal(entry!.usage, "Asks before every payment")
  assert.deepEqual(entry!.paymentCard, { last4: "4242", expiryMonth: 8, expiryYear: 2029, name: "A. Example", brand: "Visa" })
  assert.equal(entry!.ownerCreated, true)
  const sneaky = vaultEntries(listed({ payment_card: { last4: "4242", expiry_month: 8, expiry_year: 2029, name: "A. Example", number: "4242424242424242", security_code: "123" } }))
  assert.ok(!JSON.stringify(sneaky).includes("4242424242424242") && !JSON.stringify(sneaky).includes("123"))
  assert.equal(vaultEntries(listed({ payment_card: { last4: "42" } }))[0]!.paymentCard, null, "a malformed summary is not shown")
  assert.equal(vaultEntries(listed({ payment_card: { last4: "4242", expiry_month: 8, expiry_year: 2029 } }))[0]!.paymentCard?.name, null, "the name is optional")
})

test("a card the kernel lists without allowed hosts, as r2 omits them, is read the same", () => {
  const credential = (listed({}) as any).CredentialsListed.credentials[0]
  delete credential.allowed_hosts
  const [entry] = vaultEntries({ CredentialsListed: { credentials: [credential] } })
  assert.deepEqual([entry!.kind, entry!.hosts], ["Payment card", []])
})

test("saving a card sends the kernel one create request and a kernel refusal is one fixed sentence", async () => {
  const requests: unknown[] = []
  let refusal: Error | null = null
  const model = new VaultEntriesModel({ send: async request => {
    requests.push(request)
    if (refusal) throw refusal
    return { OwnerVault: { result: { action: "saved", id: "card-1" } } }
  } })
  const made = paymentCardValue(card, now)
  assert.ok(made.ok)
  assert.deepEqual(await model.create({ name: "Company card", kind: "Payment card", usage: "", generate: false, value: made.ok ? made.value : "" }), { ok: true, id: "card-1" })
  assert.deepEqual((requests[0] as any).OwnerVault.use_binding, paymentCardBinding)
  assert.equal((requests[0] as any).OwnerVault.kind, "Payment card")
  refusal = Error("vault_payment_card: Enter a valid card number.")
  assert.deepEqual(await model.create({ name: "Company card", kind: "Payment card", usage: "", generate: false, value: made.ok ? made.value : "" }), { ok: false, message: "Enter a valid card number." })
  refusal = Error("transport said 4242424242424242 123 A. Example")
  const unknown = await model.create({ name: "Company card", kind: "Payment card", usage: "", generate: false, value: made.ok ? made.value : "" })
  assert.ok(!unknown.ok && !unknown.message.includes("4242") && !unknown.message.includes("Example"))
  assert.ok(!JSON.stringify(model.state.get()).includes("4242424242424242"))
})
