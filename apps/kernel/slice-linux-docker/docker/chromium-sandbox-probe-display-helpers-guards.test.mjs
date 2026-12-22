import assert from "node:assert/strict";
import test from "node:test";
import {
  boundedResponseJson,
  formatProbeFailure,
  namespaceLink,
  validateSandboxReport,
  withSandboxText,
} from "./chromium-sandbox-probe.mjs";
import { reserveDisplay } from "./kernel-browser-display-admission.mjs";
import { withLiveNode } from "./kernel-browser-node-ref.mjs";
import { SampleLane } from "./kernel-browser-sample-lane.mjs";

const text = "PID namespaces Yes\nNetwork namespaces Yes\nSeccomp-BPF sandbox Yes\n";
const browser = {
  pid: 40,
  namespacePids: [40],
  uid: 1000,
  uids: [1000, 1000, 1000, 1000],
  pidNamespace: "pid:[100]",
  netNamespace: "net:[100]",
  seccompFilters: 1,
};

test("chromium-sandbox-probe guards null records, non-object errors, malformed responses, and credentials in debugger URL", async (t) => {
  let err;
  try {
    validateSandboxReport(text, null, []);
  } catch (caught) {
    err = caught;
  }
  assert.match(formatProbeFailure(err), /non-root browser/);

  try {
    validateSandboxReport(text, browser, [null]);
  } catch (caught) {
    err = caught;
  }
  assert.match(formatProbeFailure(err), /unexpected renderer UID/);

  await assert.rejects(namespaceLink("/fixture", async () => { throw null; }), (e) => e === null);

  await assert.rejects(
    boundedResponseJson(null),
    (e) => /invalid debugger response/.test(formatProbeFailure(e)),
  );
  await assert.rejects(
    boundedResponseJson(new Response("{not-json")),
    (e) => /invalid debugger response/.test(formatProbeFailure(e)),
  );

  t.mock.method(globalThis, "fetch", async () => new Response(JSON.stringify({
    webSocketDebuggerUrl: "ws://user:pass@127.0.0.1:9222/devtools/browser/1",
  })));
  await assert.rejects(
    withSandboxText(async () => "ok"),
    (e) => /unexpected debugger endpoint/.test(formatProbeFailure(e)),
  );
});

test("display-admission, sample-lane, and node-ref validate host/operation arguments", async () => {
  await assert.rejects(reserveDisplay(null, async () => "x"), TypeError);
  await assert.rejects(reserveDisplay({ displays: new Set() }, "not-a-fn"), TypeError);

  const lane = new SampleLane();
  await assert.rejects(lane.run("input", null), TypeError);
  assert.equal(await lane.run("input", () => 7), 7);

  await assert.rejects(withLiveNode(null), TypeError);
});
