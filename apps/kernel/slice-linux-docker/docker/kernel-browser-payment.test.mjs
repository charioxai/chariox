import test from "node:test";
import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { PaymentActions, paymentInputTarget } from "./kernel-browser-payment.mjs";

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

test("Row 1449: PaymentActions retries load after error, rejects invalid tab URL cleanly, and validates click coordinates", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "chariox-payment-guards-"));
  const journal = path.join(dir, "payment-submissions.jsonl");
  try {
    const actions = new PaymentActions(dir);

    // 1) Invalid or empty tab.url must raise typed payment_approval_required, not raw TypeError.
    assert.throws(
      () =>
        actions.register(
          { tab_id: "tab-1", url: "not-a-valid-url" },
          { id: "v1", origin: "https://shop.test", expires_at_ms: Date.now() + 60_000 },
        ),
      (err) => err?.reason === "payment_approval_required",
    );

    // 2) Failed load() must clear this.loaded so a subsequent retry succeeds once the file is readable.
    await mkdir(journal);
    await assert.rejects(() => actions.load());
    await rm(journal, { recursive: true, force: true });
    await writeFile(journal, `${JSON.stringify("already-paid")}\n`, { mode: 0o600 });
    await actions.load();
    assert.equal(actions.sent.has("already-paid"), true);

    // 3) paymentInputTarget must reject non-finite click coordinates without calling Runtime.evaluate.
    let evalCalls = 0;
    const browser = {
      resolvePageTarget: async () => ({
        sessionId: "s1",
        connection: {
          send: async () => {
            evalCalls++;
            return {};
          },
        },
      }),
    };
    await assert.rejects(
      () => paymentInputTarget(browser, { target_id: "t1", document_id: "d1" }, { kind: "click", x: NaN, y: 10 }),
      (err) => err?.reason === "payment_target_unavailable",
    );
    assert.equal(evalCalls, 0);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("paymentInputTarget pierces Shadow DOM, slotted buttons, and same-origin iframes and rejects non-finite click coordinates", async () => {
  const released = [];
  let lastEval = "";
  let lastFn = "";
  const connection = {
    send: async (method, params) => {
      if (method === "Runtime.evaluate") {
        lastEval = params.expression;
        return { result: { objectId: "obj-1" } };
      }
      if (method === "Runtime.callFunctionOn") {
        lastFn = params.functionDeclaration;
        return { result: { value: { payment: true, origin: "https://shop.test" } } };
      }
      if (method === "Runtime.releaseObject") {
        released.push(params.objectId);
        return {};
      }
      throw new Error(`unexpected CDP method ${method}`);
    },
  };
  const browser = { resolvePageTarget: async () => ({ connection, sessionId: "s1" }) };
  const tab = { target_id: "t1", document_id: "doc-1" };

  await assert.rejects(
    () => paymentInputTarget(browser, tab, { kind: "click", x: Number.NaN, y: 10 }),
    (err) => err?.reason === "payment_target_unavailable",
  );

  const clickRes = await paymentInputTarget(browser, tab, { kind: "click", x: 120, y: 80 });
  assert.deepEqual(clickRes, { payment: true, origin: "https://shop.test", document_id: "doc-1" });
  assert.match(lastEval, /shadowRoot/);
  assert.match(lastEval, /contentDocument/);
  assert.match(lastFn, /assignedSlot/);
  assert.match(lastFn, /collectControls/);
  assert.deepEqual(released, ["obj-1"]);

  const keyRes = await paymentInputTarget(browser, tab, { kind: "key", key: "Enter" });
  assert.equal(keyRes.payment, true);
  assert.match(lastEval, /shadowRoot\.activeElement/);
  assert.match(lastEval, /contentDocument/);
});
