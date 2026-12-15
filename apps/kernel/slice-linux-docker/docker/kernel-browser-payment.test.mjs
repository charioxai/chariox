import test from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { PaymentActions } from "./kernel-browser-payment.mjs";

test("PaymentActions accepts top-level checkout origin approval for cross-origin card iframe fills and allows one Pay click", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "chariox-payment-test-"));
  try {
    const actions = new PaymentActions(dir);
    const tab = {
      tab_id: "tab-1",
      target_id: "target-1",
      document_id: "doc-1",
      url: "https://console.twilio.com/billing/upgrade",
    };
    const now = Date.now();
    // Mismatched processor iframe origin is still rejected.
    assert.throws(
      () =>
        actions.register(tab, {
          id: "vault-card-1",
          origin: "https://js.stripe.com",
          expires_at_ms: now + 60_000,
        }),
      (err) => err?.reason === "payment_approval_required",
    );

    // Top-level checkout origin is accepted.
    const approval = {
      id: "vault-card-1",
      origin: "https://console.twilio.com",
      expires_at_ms: now + 60_000,
    };
    actions.register(tab, approval);

    const browser = {
      paymentInputTarget: async () => ({
        document_id: "doc-1",
        payment: true,
        origin: "https://console.twilio.com",
      }),
    };
    const payCommand = {
      _agent_input: true,
      input: { kind: "click", x: 100, y: 200 },
      _vault_payment_approvals: [approval],
    };

    // First Pay click succeeds and reserves the approval durably.
    await actions.beforeInput(browser, tab, payCommand);
    // Second Pay click under the same approval is refused.
    await assert.rejects(
      () => actions.beforeInput(browser, tab, payCommand),
      (err) => err?.reason === "payment_already_sent",
    );
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
