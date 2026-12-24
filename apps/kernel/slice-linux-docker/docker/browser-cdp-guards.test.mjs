// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict";
import test from "node:test";
import {
  createCdpMessenger,
  dispatchMouseClickAllowDialog,
  selectPageTarget,
  validateDebuggerWebSocketUrl,
} from "./browser-cdp.mjs";

test("selectPageTarget and validateDebuggerWebSocketUrl reject malformed target lists and non-loopback origins", () => {
  assert.throws(() => selectPageTarget(null), /Invalid Chromium debugger target list/);
  assert.throws(() => selectPageTarget([null, { type: "service_worker", webSocketDebuggerUrl: "ws://127.0.0.1:9222/a" }]), /No Chromium page target/);
  const picked = selectPageTarget([
    { type: "page", url: "about:blank", webSocketDebuggerUrl: "ws://127.0.0.1:9222/1" },
    { type: "page", url: "https://example.test", webSocketDebuggerUrl: "ws://127.0.0.1:9222/2" },
  ]);
  assert.equal(picked.webSocketDebuggerUrl, "ws://127.0.0.1:9222/2");

  assert.equal(
    validateDebuggerWebSocketUrl("ws://127.0.0.1:9222/devtools/page/1"),
    "ws://127.0.0.1:9222/devtools/page/1",
  );
  for (const bad of [
    "not-a-url",
    "wss://127.0.0.1:9222/devtools/page/1",
    "ws://evil.example:9222/devtools/page/1",
    "ws://127.0.0.1:9333/devtools/page/1",
    "ws://user:pass@127.0.0.1:9222/devtools/page/1",
  ]) {
    assert.throws(() => validateDebuggerWebSocketUrl(bad));
  }
});

test("createCdpMessenger rejects pending requests on socket close, ignores malformed frames, and enforces timeout", async () => {
  class FakeSocket extends EventTarget {
    sent = [];
    send(data) { this.sent.push(data); }
  }

  const sock = new FakeSocket();
  const { send } = createCdpMessenger(sock, 5000);
  const pending = send("Page.navigate", { url: "https://example.test" });
  // Malformed or primitive JSON frames must not crash listener or settle pending call.
  sock.dispatchEvent(new MessageEvent("message", { data: "{broken" }));
  sock.dispatchEvent(new MessageEvent("message", { data: "null" }));
  sock.dispatchEvent(new Event("close"));
  await assert.rejects(pending, /WebSocket closed/);
  await assert.rejects(send("Runtime.evaluate", {}), /WebSocket closed/);

  const slowSock = new FakeSocket();
  const slow = createCdpMessenger(slowSock, 20);
  await assert.rejects(slow.send("Runtime.evaluate", {}), /timed out/);
});

test("dispatchMouseClickAllowDialog returns promptly when mouseReleased opens a synchronous JavaScript dialog", async () => {
  class FakeSocket extends EventTarget {
    sent = [];
    send(data) {
      const msg = JSON.parse(data);
      this.sent.push(msg);
      if (msg.method === "Input.dispatchMouseEvent" && msg.params?.type === "mouseReleased") {
        queueMicrotask(() => {
          this.dispatchEvent(new MessageEvent("message", {
            data: JSON.stringify({ method: "Page.javascriptDialogOpening", params: { type: "alert", message: "READY" } }),
          }));
        });
        return;
      }
      queueMicrotask(() => {
        this.dispatchEvent(new MessageEvent("message", {
          data: JSON.stringify({ id: msg.id, result: {} }),
        }));
      });
    }
  }

  const sock = new FakeSocket();
  const { send, waitForEvent, failAll } = createCdpMessenger(sock, 5000);
  const openedDialog = await dispatchMouseClickAllowDialog(send, waitForEvent, 120, 200, 1000);
  assert.equal(openedDialog, true);
  assert.equal(sock.sent[0].method, "Page.enable");
  failAll("test cleanup");
});
