import assert from "node:assert/strict";
import test from "node:test";

import { setBrowserPermission } from "./browser-controller-permissions.mjs";

test("permission decisions are document-bound and scoped to the current HTTP origin", async () => {
  const connection = new FakePermissionConnection();
  const result = await setBrowserPermission({
    connection,
    sessionId: "session-a",
    targetId: "target-a",
    documentId: "loader-a",
    targetUrl: "https://app.example.test/path?query=1",
    permission: "camera",
    setting: "granted",
  });

  assert.deepEqual(result, {
    target_id: "target-a",
    document_id: "loader-a",
    permission: "camera",
    setting: "granted",
  });
  assert.deepEqual(
    connection.calls.find((call) => call.method === "Browser.setPermission"),
    {
      method: "Browser.setPermission",
      params: {
        permission: { name: "camera" },
        setting: "granted",
        origin: "https://app.example.test",
      },
      sessionId: undefined,
    },
  );
});

test("permission control rejects unsupported names, unsafe origins, and stale documents", async () => {
  const connection = new FakePermissionConnection();
  const base = {
    connection,
    sessionId: "session-a",
    targetId: "target-a",
    documentId: "loader-a",
    targetUrl: "https://app.example.test/",
    setting: "denied",
  };
  await assert.rejects(
    setBrowserPermission({ ...base, permission: "filesystem" }),
    (error) => error.code === "browser_permission_invalid",
  );
  await assert.rejects(
    setBrowserPermission({ ...base, permission: "geolocation", targetUrl: "file:///tmp/page.html" }),
    (error) => error.code === "browser_permission_origin_denied",
  );
  await assert.rejects(
    setBrowserPermission({ ...base, permission: "geolocation", setting: "allow" }),
    (error) => error.code === "browser_permission_invalid",
  );
  connection.loaderId = "loader-b";
  await assert.rejects(
    setBrowserPermission({ ...base, permission: "geolocation" }),
    (error) => error.code === "stale_document_reference",
  );
});

test("row 1346: kernel browser refuses granted/prompt for microphone, camera, and display-capture while allowing denied", async () => {
  const connection = new FakePermissionConnection();
  const blockedPermissions = new Set(["camera", "microphone", "display-capture"]);
  const base = {
    connection,
    sessionId: "session-a",
    targetId: "target-a",
    documentId: "loader-a",
    targetUrl: "https://app.example.test/",
    blockedPermissions,
  };
  for (const permission of ["microphone", "camera", "display-capture"]) {
    for (const setting of ["granted", "prompt"]) {
      await assert.rejects(
        setBrowserPermission({ ...base, permission, setting }),
        (error) => error.code === "browser_permission_invalid",
        `must refuse ${permission}=${setting}`,
      );
    }
  }
  assert.equal(
    connection.calls.filter((call) => call.method === "Browser.setPermission").length,
    0,
    "blocked permissions must never reach Browser.setPermission",
  );
  const denied = await setBrowserPermission({ ...base, permission: "microphone", setting: "denied" });
  assert.equal(denied.setting, "denied");
  const geo = await setBrowserPermission({ ...base, permission: "geolocation", setting: "granted" });
  assert.equal(geo.setting, "granted");
});

test("row 1449: permission control rejects empty documentId and binds origin to live frame URL when present", async () => {
  const connection = new FakePermissionConnection();
  connection.loaderId = undefined;
  await assert.rejects(
    setBrowserPermission({
      connection,
      sessionId: "session-a",
      targetId: "target-a",
      documentId: undefined,
      targetUrl: "https://app.example.test/",
      permission: "geolocation",
      setting: "granted",
    }),
    (error) => error.code === "stale_document_reference",
  );

  // When live Page.getFrameTree reports a different URL than stale targetUrl, use the live frame origin.
  const liveConn = {
    calls: [],
    async send(method, params = {}, sessionId) {
      this.calls.push({ method, params, sessionId });
      if (method === "Page.getFrameTree") {
        return { frameTree: { frame: { loaderId: "loader-a", url: "https://live.example.test/page" } } };
      }
      if (method === "Browser.setPermission") return {};
      throw new Error(`unexpected ${method}`);
    },
  };
  await setBrowserPermission({
    connection: liveConn,
    sessionId: "session-a",
    targetId: "target-a",
    documentId: "loader-a",
    targetUrl: "https://stale.example.test/old",
    permission: "geolocation",
    setting: "granted",
  });
  assert.equal(
    liveConn.calls.find((c) => c.method === "Browser.setPermission").params.origin,
    "https://live.example.test",
  );

  // If live frame URL is non-HTTP(S) (e.g. about:blank), refuse even if stale targetUrl was https.
  liveConn.send = async (method) => {
    if (method === "Page.getFrameTree") return { frameTree: { frame: { loaderId: "loader-a", url: "about:blank" } } };
    throw new Error(`unexpected ${method}`);
  };
  await assert.rejects(
    setBrowserPermission({
      connection: liveConn,
      sessionId: "session-a",
      targetId: "target-a",
      documentId: "loader-a",
      targetUrl: "https://stale.example.test/old",
      permission: "geolocation",
      setting: "granted",
    }),
    (error) => error.code === "browser_permission_origin_denied",
  );
});

class FakePermissionConnection {
  constructor() {
    this.calls = [];
    this.loaderId = "loader-a";
  }

  async send(method, params = {}, sessionId) {
    this.calls.push({ method, params, sessionId });
    if (method === "Page.getFrameTree") {
      return { frameTree: { frame: { loaderId: this.loaderId } } };
    }
    if (method === "Browser.setPermission") return {};
    throw new Error(`unexpected CDP method ${method}`);
  }
}
