import assert from "node:assert/strict";
import { createECDH } from "node:crypto";
import { once } from "node:events";
import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import test from "node:test";
import { fileURLToPath } from "node:url";

const moduleUrl = new URL("./managed-browser-computer-parity-product-transport.mjs", import.meta.url);
const kernelClientDistUrl = new URL("../../../../packages/kernel-client/dist/ipc.js", import.meta.url);
const kernelRequestsDistUrl = new URL("../../../../packages/kernel-client/dist/ipc-requests.js", import.meta.url);
const relayCryptoDistUrl = new URL("../../../../packages/kernel-client/dist/relay-crypto.js", import.meta.url);
const displayStreamDistUrl = new URL("../../../../packages/kernel-client/dist/display-stream.js", import.meta.url);
const browserRelayCryptoDistUrl = new URL("../../../../packages/kernel-client/dist/browser-relay-crypto.js", import.meta.url);
const hasPublicClientDist = [kernelClientDistUrl, kernelRequestsDistUrl, relayCryptoDistUrl]
  .every((url) => existsSync(fileURLToPath(url)));
const hasDisplayClientDist = [
  kernelClientDistUrl,
  kernelRequestsDistUrl,
  relayCryptoDistUrl,
  displayStreamDistUrl,
  browserRelayCryptoDistUrl,
].every((url) => existsSync(fileURLToPath(url)));

const importProductTransport = () => import(moduleUrl.href);

// OpenSSL drops a key's leading zero bytes; relay crypto takes all 32.
function privateKeyOf(ecdh) {
  const scalar = ecdh.getPrivateKey();
  return Buffer.concat([Buffer.alloc(32 - scalar.length), scalar]);
}

function cleanupTelemetryResponse() {
  return { KernelResourceTelemetry: { snapshot: {
    telemetry: { scope: "managed-target", authoritative: true, targetId: "machine-1", source: "kernel-test" },
    capturedAt: new Date().toISOString(),
    release: {
      status: "verified", runtimeReleaseDigest: `sha256:${"3".repeat(64)}`,
      sourceCommit: "1".repeat(40), sourceTree: "5".repeat(40),
      target: "x86_64-unknown-linux-gnu", activeReleasePath: "/usr/lib/chariox/releases/test",
      manifestSignatureVerified: true, manifestDigestVerified: true,
      kernelArtifactVerified: true, bootstrapReceiptVerified: true,
    },
    memory: { totalBytes: 8000, usedBytes: 4000, availableBytes: 4000 },
    disk: { totalBytes: 16000, usedBytes: 4000, availableBytes: 12000 },
    process: { count: 1, rssBytes: 100 }, logs: { bytes: 0 },
    cpuPercent: 5, cpuSampleWindowMs: 1000, docker: { containers: [] },
  } } };
}

test("factory fails closed when the managed parity endpoint is not configured", async () => {
  const imported = await importProductTransport();
  const previousEndpoint = process.env.CHARIOX_MANAGED_PARITY_HOME_KERNEL_URL;
  delete process.env.CHARIOX_MANAGED_PARITY_HOME_KERNEL_URL;
  try {
    await assert.rejects(
      () => imported.createManagedBrowserComputerParityTransport({ evidenceRoot: "/tmp/managed-parity-evidence" }),
      /CHARIOX_MANAGED_PARITY_HOME_KERNEL_URL/,
    );
  } finally {
    if (previousEndpoint === undefined) delete process.env.CHARIOX_MANAGED_PARITY_HOME_KERNEL_URL;
    else process.env.CHARIOX_MANAGED_PARITY_HOME_KERNEL_URL = previousEndpoint;
  }
});

test("factory requires the standard local operator authentication configuration", async () => {
  const imported = await importProductTransport();
  const previous = {
    endpoint: process.env.CHARIOX_MANAGED_PARITY_HOME_KERNEL_URL,
    ref: process.env.CHARIOX_MANAGED_PARITY_TARGET_KERNEL_REF,
    machine: process.env.CHARIOX_MANAGED_PARITY_TARGET_MACHINE_REF,
    client: process.env.CHARIOX_MANAGED_PARITY_CLIENT_ID,
    session: process.env.CHARIOX_MANAGED_PARITY_SESSION_ID,
    token: process.env.CHARIOX_KERNEL_LOCAL_AUTH_TOKEN,
    tokenFile: process.env.CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE,
  };
  process.env.CHARIOX_MANAGED_PARITY_HOME_KERNEL_URL = "ws://127.0.0.1:1";
  process.env.CHARIOX_MANAGED_PARITY_TARGET_KERNEL_REF = "kernel-1";
  process.env.CHARIOX_MANAGED_PARITY_TARGET_MACHINE_REF = "machine-1";
  process.env.CHARIOX_MANAGED_PARITY_CLIENT_ID = "managed-parity-test";
  process.env.CHARIOX_MANAGED_PARITY_SESSION_ID = "room-1";
  delete process.env.CHARIOX_KERNEL_LOCAL_AUTH_TOKEN;
  delete process.env.CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE;
  try {
    await assert.rejects(
      () => imported.createManagedBrowserComputerParityTransport({ evidenceRoot: "/tmp/managed-parity-evidence" }),
      /CHARIOX_KERNEL_LOCAL_AUTH_TOKEN(?:_FILE)?/,
    );
  } finally {
    for (const [key, value] of Object.entries({
      CHARIOX_MANAGED_PARITY_HOME_KERNEL_URL: previous.endpoint,
      CHARIOX_MANAGED_PARITY_TARGET_KERNEL_REF: previous.ref,
      CHARIOX_MANAGED_PARITY_TARGET_MACHINE_REF: previous.machine,
      CHARIOX_MANAGED_PARITY_CLIENT_ID: previous.client,
      CHARIOX_MANAGED_PARITY_SESSION_ID: previous.session,
      CHARIOX_KERNEL_LOCAL_AUTH_TOKEN: previous.token,
      CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE: previous.tokenFile,
    })) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }
});

test("selkies.attach does not turn metadata into attachment success or read a worker Room", async () => {
  const imported = await importProductTransport();
  let sends = 0;
  const transport = imported.createManagedBrowserComputerParityTransportFromPublicClient({
    client: {
      async send() {
        sends += 1;
        throw new Error("unexpected metadata request");
      },
    },
    requestApi: {
      getSliceDisplayEndpointRequest(sliceId, options) {
        return { GetSliceDisplayEndpoint: { slice_ref: sliceId, ...options } };
      },
    },
  });

  await assert.rejects(
    () => transport.run("selkies.attach", {
      binding: {
        kernelId: "kernel-1",
        machineId: "machine-1",
        roomId: "room-1",
        environmentId: "environment-1",
      },
      client: "web",
      displayBackend: "selkies",
    }),
    /sliceId, attachmentId, and viewerPublicKey.*public display authorization/,
  );
  assert.equal(sends, 0, "missing display binding must not fall back to worker Room metadata");
});

test("public Room action placement proof binds the action to the current Room Environment tab", async () => {
  const imported = await importProductTransport();
  let environment = {
    session_id: "room-1",
    environment_id: "environment-1",
    runtime_generation: 1,
    viewport: { revision: 1 },
    actors: [
      { actor_id: "agent:agent-1", kind: "agent" },
      { actor_id: "agent:agent-worker-2", kind: "agent" },
    ],
    tabs: [{ tab_id: "tab-1", focused: true }],
    focused_tab_id: "tab-1",
    actions: [{
      action_id: "browser-action-1",
      actor_id: "agent:agent-1",
      mode: "browser",
      kind: "click",
      state: "completed",
      targets: [{ kind: "browser_tab", id: "tab-1" }],
    }],
  };
  environment.actions.push({
    action_id: "computer-action-1",
    actor_id: "agent:agent-worker-2",
    mode: "computer",
    kind: "pointer_click",
    state: "completed",
    targets: [{ kind: "desktop" }, { kind: "browser_tab", id: "tab-1" }],
  });
  const requests = [];
  const proof = await imported.captureManagedParityPublicActionPlacementProof({
    client: {
      async send(request) {
        requests.push(request);
        return { RoomEnvironmentState: { environment } };
      },
    },
    requestApi: {
      getRoomEnvironmentStateRequest(sessionId) {
        return { GetRoomEnvironmentState: { session_id: sessionId } };
      },
    },
    roomId: "room-1",
    environmentId: "environment-1",
    actionId: "browser-action-1",
    actorId: "agent:agent-1",
    mode: "browser",
    actionKind: "click",
  });

  assert.deepEqual(proof, {
    source: "public-room-action",
    kind: "browser-action",
    roomId: "room-1",
    environmentId: "environment-1",
    tabId: "tab-1",
    actionId: "browser-action-1",
    actorId: "agent:agent-1",
  });
  assert.deepEqual(requests, [{ GetRoomEnvironmentState: { session_id: "room-1" } }]);

  const computerProof = await imported.captureManagedParityPublicActionPlacementProof({
    client: { async send() { return { RoomEnvironmentState: { environment } }; } },
    requestApi: {
      getRoomEnvironmentStateRequest(sessionId) {
        return { GetRoomEnvironmentState: { session_id: sessionId } };
      },
    },
    roomId: "room-1",
    environmentId: "environment-1",
    actionId: "computer-action-1",
    actorId: "agent:agent-worker-2",
    mode: "computer",
    actionKind: "pointer_click",
  });
  assert.deepEqual(computerProof, {
    source: "public-room-action",
    kind: "computer-action",
    roomId: "room-1",
    environmentId: "environment-1",
    tabId: "tab-1",
    actionId: "computer-action-1",
    actorId: "agent:agent-worker-2",
  });

  environment = {
    ...environment,
    actions: environment.actions.map((action) => ({
      ...action,
      targets: [{ kind: "browser_tab", id: "tab-stale" }],
    })),
  };
  await assert.rejects(
    () => imported.captureManagedParityPublicActionPlacementProof({
      client: { async send() { return { RoomEnvironmentState: { environment } }; } },
      requestApi: {
        getRoomEnvironmentStateRequest(sessionId) {
          return { GetRoomEnvironmentState: { session_id: sessionId } };
        },
      },
      roomId: "room-1",
      environmentId: "environment-1",
      actionId: "browser-action-1",
      actorId: "agent:agent-1",
      mode: "browser",
      actionKind: "click",
    }),
    /does not target the focused stable Browser Tab/,
  );

  environment = {
    ...environment,
    actors: [],
    actions: environment.actions.map((action) => ({
      ...action,
      actor_id: "agent:unregistered-agent",
      targets: [{ kind: "browser_tab", id: "tab-1" }],
    })),
  };
  await assert.rejects(
    () => imported.captureManagedParityPublicActionPlacementProof({
      client: { async send() { return { RoomEnvironmentState: { environment } }; } },
      requestApi: {
        getRoomEnvironmentStateRequest(sessionId) {
          return { GetRoomEnvironmentState: { session_id: sessionId } };
        },
      },
      roomId: "room-1",
      environmentId: "environment-1",
      actionId: "browser-action-1",
      actorId: "agent:unregistered-agent",
      mode: "browser",
      actionKind: "click",
    }),
    /did not match the completed Room agent action/,
  );
})

test("Selkies Web View placement proof uses the public Room's focused stable tab", async () => {
  const imported = await importProductTransport();
  const environment = {
    session_id: "room-1",
    environment_id: "environment-1",
    runtime_generation: 1,
    viewport: { revision: 1 },
    tabs: [{ tab_id: "tab-1", focused: true }],
    focused_tab_id: "tab-1",
    actions: [],
  };
  const requests = [];
  let frameIndex = 0;
  const stream = {
    endpoint: { stream_protocol: "selkies-v1", stream_id: "stream-1" },
    async sendControl() {},
    async receive() {
      frameIndex += 1;
      return frameIndex === 1
        ? { kind: "text", data: new TextEncoder().encode("VIDEO_STARTED") }
        : { kind: "binary", data: Uint8Array.from([4, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]) };
    },
    async close() {},
  };
  const transport = imported.createManagedBrowserComputerParityTransportFromPublicClient({
    client: {
      async send(request) {
        requests.push(request);
        if (Object.hasOwn(request, "RelayStatus")) {
          return { RelayStatus: { status: {
            configured: true,
            connected: true,
            daemon_id: "kernel-1",
            machine_id: "machine-1",
          } } };
        }
        if (Object.hasOwn(request, "GetRoomEnvironmentState")) {
          return { RoomEnvironmentState: { environment } };
        }
        throw new Error(`unexpected Web View proof request: ${JSON.stringify(request)}`);
      },
    },
    requestApi: {
      getSliceDisplayEndpointRequest(sliceId, options) {
        return { GetSliceDisplayEndpoint: { slice_ref: sliceId, ...options } };
      },
      relayStatusRequest() { return { RelayStatus: null }; },
      getRoomEnvironmentStateRequest(sessionId) {
        return { GetRoomEnvironmentState: { session_id: sessionId } };
      },
    },
    displayTransport: {
      async openSelkiesDisplayStream({ sessionId }) {
        assert.equal(sessionId, "room-1");
        return stream;
      },
    },
  });

  const result = await transport.run("selkies.attach", {
    binding: {
      kernelId: "kernel-1",
      machineId: "machine-1",
      roomId: "room-1",
      environmentId: "environment-1",
    },
    client: "web",
    displayBackend: "selkies",
    sliceId: "slice-1",
    attachmentId: "attachment-1",
  });

  assert.deepEqual(result.placementProof, {
    source: "public-web-view",
    kind: "web-view",
    roomId: "room-1",
    environmentId: "environment-1",
    tabId: "tab-1",
    visible: true,
  });
  assert.deepEqual(requests.map((request) => Object.keys(request)[0]), [
    "RelayStatus",
    "GetRoomEnvironmentState",
    "GetRoomEnvironmentState",
  ]);
})

test("selkies display authorization aborts an in-flight public request and closes its client", async () => {
  const imported = await importProductTransport();
  let sends = 0;
  let closed = 0;
  const transport = imported.createManagedBrowserComputerParityTransportFromPublicClient({
    client: {
      send() {
        sends += 1;
        return new Promise(() => {});
      },
      close() {
        closed += 1;
      },
    },
    requestApi: {
      getSliceDisplayEndpointRequest: () => ({ GetSliceDisplayEndpoint: { slice_ref: "slice-1" } }),
    },
  });
  const controller = new AbortController();
  const pending = transport.run("selkies.attach", {
    binding: { roomId: "room-1" },
    client: "web",
    displayBackend: "selkies",
    sliceId: "slice-1",
    attachmentId: "attachment-1",
    viewerPublicKey: "viewer-public-key",
  }, { signal: controller.signal });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(sends, 1);
  controller.abort();
  await assert.rejects(pending, /aborted while the public request was in flight/);
  assert.equal(closed, 1);
});

test("real LocalIpcClient authorizes a Selkies endpoint, then fails closed without a public stream connection API", { skip: !hasPublicClientDist }, async () => {
  let LocalIpcClient;
  let getSliceDisplayEndpointRequest;
  let decryptRelayPayload;
  let RelayClientIdentity;
  let WebSocketServer;
  try {
    ({ LocalIpcClient } = await import(kernelClientDistUrl.href));
    ({ getSliceDisplayEndpointRequest } = await import(kernelRequestsDistUrl.href));
    ({ decryptRelayPayload, RelayClientIdentity } = await import(relayCryptoDistUrl.href));
    ({ WebSocketServer } = createRequire(fileURLToPath(kernelClientDistUrl))("ws"));
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    throw new Error(
      `real Selkies public-client regression requires the built kernel-client dist and existing ws dependency; ${detail}`,
      { cause: error },
    );
  }

  const server = new WebSocketServer({ port: 0 });
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address === "object");
  const endpoint = `ws://127.0.0.1:${address.port}`;
  const receivedFrames = [];
  const receivedRequests = [];
  let serverError;
  server.on("connection", (socket) => {
    socket.on("message", (raw) => {
      try {
        const frame = JSON.parse(raw.toString());
        receivedFrames.push(frame);
        if (frame.kind === "client_connect") {
          assert.equal(frame.auth_token, "operator-test-token");
          assert.deepEqual(frame.target, { daemon_id: "daemon-1", daemon_alias: null });
          const daemon = createECDH("prime256v1");
          const daemonPublicKey = daemon.generateKeys().toString("base64");
          socket.daemon = daemon;
          socket.send(JSON.stringify({
            kind: "client_connected",
            target: frame.target,
            daemon_public_key: daemonPublicKey,
          }));
          return;
        }
        if (frame.kind !== "client_request") return;
        assert.ok(socket.daemon);
        const envelope = JSON.parse(decryptRelayPayload(privateKeyOf(socket.daemon), frame.encrypted_request));
        receivedRequests.push(envelope);
        assert.deepEqual(envelope.request, getSliceDisplayEndpointRequest("slice-1", {
          sessionId: "room-1",
          attachmentId: "attachment-1",
          viewerPublicKey: "viewer-public-key",
        }));
        const response = {
          SliceDisplayEndpoint: {
            endpoint: {
              slice_id: "slice-1",
              kind: "selkies",
              url: "wss://display.example/stream-1",
              access: "tunnel",
              stream_protocol: "selkies-v1",
              stream_id: "stream-1",
              peer_public_key: "peer-key-1",
            },
          },
        };
        const encryptedResponse = new RelayClientIdentity(privateKeyOf(socket.daemon)).encrypt(
          frame.encrypted_request.sender_public_key,
          Buffer.from(JSON.stringify(response), "utf8"),
        );
        socket.send(JSON.stringify({
          kind: "client_response",
          request_id: frame.request_id,
          encrypted_response: encryptedResponse,
        }));
      } catch (error) {
        serverError = error;
        socket.close();
      }
    });
  });

  const client = new LocalIpcClient(endpoint, {
    relayAuthToken: "operator-test-token",
    targetDaemonId: "daemon-1",
  });
  const imported = await importProductTransport();
  const transport = imported.createManagedBrowserComputerParityTransportFromPublicClient({
    client,
    requestApi: { getSliceDisplayEndpointRequest },
  });
  try {
    await assert.rejects(
      () => transport.run("selkies.attach", {
        binding: {
          kernelId: "kernel-1",
          machineId: "machine-1",
          roomId: "room-1",
          environmentId: "environment-1",
        },
        client: "web",
        displayBackend: "selkies",
        sliceId: "slice-1",
        attachmentId: "attachment-1",
        viewerPublicKey: "viewer-public-key",
      }),
      /no public Selkies display-stream connection API/,
    );
    assert.ifError(serverError);
    assert.deepEqual(receivedFrames.map((frame) => frame.kind), ["client_connect", "client_request"]);
    assert.equal(receivedRequests.length, 1, "one authorized display metadata request is allowed");
    assert.equal(receivedRequests[0].request.GetSliceDisplayEndpoint.slice_ref, "slice-1");
  } finally {
    client.close();
    await new Promise((resolve) => server.close(resolve));
  }
});

test("real LocalIpcClient authorizes and connects the encrypted Selkies display stream", { skip: !hasDisplayClientDist }, async () => {
  let LocalIpcClient;
  let getSliceDisplayEndpointRequest;
  let getRoomEnvironmentStateRequest;
  let relayStatusRequest;
  let decryptRelayPayload;
  let RelayClientIdentity;
  let createBrowserRelayKeypair;
  let decryptBrowserRelayPayload;
  let encryptBrowserRelayPayload;
  let openSelkiesDisplayStream;
  let WebSocket;
  let WebSocketServer;
  try {
    ({ LocalIpcClient } = await import(kernelClientDistUrl.href));
    ({ getSliceDisplayEndpointRequest, getRoomEnvironmentStateRequest, relayStatusRequest } = await import(kernelRequestsDistUrl.href));
    ({ decryptRelayPayload, RelayClientIdentity } = await import(relayCryptoDistUrl.href));
    ({
      createRelayKeypair: createBrowserRelayKeypair,
      decryptRelayPayload: decryptBrowserRelayPayload,
      encryptRelayPayload: encryptBrowserRelayPayload,
    } = await import(new URL("../../../../packages/kernel-client/dist/browser-relay-crypto.js", import.meta.url).href));
    ({ openSelkiesDisplayStream } = await import(displayStreamDistUrl.href));
    ({ WebSocket, WebSocketServer } = createRequire(fileURLToPath(kernelClientDistUrl))("ws"));
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    throw new Error(
      `real Selkies stream regression requires the built public display client and existing ws dependency; ${detail}`,
      { cause: error },
    );
  }

  const worker = createECDH("prime256v1");
  const workerPublicKey = worker.generateKeys().toString("base64");
  const displayWorker = await createBrowserRelayKeypair();
  const server = new WebSocketServer({ port: 0 });
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address === "object");
  const relayEndpoint = `ws://127.0.0.1:${address.port}`;
  const displayEndpoint = `${relayEndpoint}/display/tunnel-1/stream`;
  const receivedFrames = [];
  const receivedRequests = [];
  const receivedDisplayControls = [];
  let viewerPublicKey;
  let serverError;
  server.on("connection", (socket, request) => {
    const pathname = new URL(request.url ?? "/", relayEndpoint).pathname;
    if (pathname === "/display/tunnel-1/stream") {
      socket.on("message", async (raw, isBinary) => {
        try {
          assert.equal(isBinary, true, "Selkies viewer controls must use the relay binary lane");
          const packet = JSON.parse(raw.toString());
          const fragment = JSON.parse(await decryptBrowserRelayPayload(displayWorker.privateKey, packet, viewerPublicKey));
          receivedDisplayControls.push(fragment);
          assert.equal(fragment.protocol, "chariox-display-v1");
          assert.equal(fragment.stream_id, "tunnel-1");
          assert.equal(fragment.sender, "viewer");
          assert.equal(fragment.sequence, 0);
          assert.equal(fragment.kind, "text");
          assert.equal(Buffer.from(fragment.data_base64, "base64").toString("utf8"), "START_VIDEO");
          assert.equal(typeof viewerPublicKey, "string");
          const response = await encryptBrowserRelayPayload(
            viewerPublicKey,
            JSON.stringify({
              protocol: "chariox-display-v1",
              stream_id: "tunnel-1",
              sender: "kernel",
              sequence: 0,
              kind: "text",
              final_fragment: true,
              data_base64: Buffer.from("VIDEO_STARTED", "utf8").toString("base64"),
            }),
            displayWorker,
          );
          socket.send(Buffer.from(JSON.stringify(response.payload), "utf8"));
          const videoFrame = Buffer.alloc(12, 0x2a);
          videoFrame[0] = 4;
          const frameResponse = await encryptBrowserRelayPayload(
            viewerPublicKey,
            JSON.stringify({
              protocol: "chariox-display-v1",
              stream_id: "tunnel-1",
              sender: "kernel",
              sequence: 1,
              kind: "binary",
              final_fragment: true,
              data_base64: videoFrame.toString("base64"),
            }),
            displayWorker,
          );
          socket.send(Buffer.from(JSON.stringify(frameResponse.payload), "utf8"));
        } catch (error) {
          serverError = error;
          socket.close();
        }
      });
      return;
    }

    socket.on("message", (raw) => {
      try {
        const frame = JSON.parse(raw.toString());
        receivedFrames.push(frame);
        if (frame.kind === "client_connect") {
          assert.equal(frame.auth_token, "operator-test-token");
          assert.deepEqual(frame.target, { daemon_id: "daemon-1", daemon_alias: null });
          socket.daemon = worker;
          socket.send(JSON.stringify({
            kind: "client_connected",
            target: frame.target,
            daemon_public_key: workerPublicKey,
          }));
          return;
        }
        if (frame.kind !== "client_request") return;
        const envelope = JSON.parse(decryptRelayPayload(privateKeyOf(worker), frame.encrypted_request));
        receivedRequests.push(envelope);
        let response;
        if (Object.hasOwn(envelope.request, "RelayStatus")) {
          assert.deepEqual(envelope.request, relayStatusRequest());
          response = {
            RelayStatus: {
              status: {
                configured: true,
                connected: true,
                daemon_id: "daemon-1",
                machine_id: "machine-1",
              },
            },
          };
        } else if (Object.hasOwn(envelope.request, "GetRoomEnvironmentState")) {
          assert.deepEqual(envelope.request, getRoomEnvironmentStateRequest("room-1"));
          response = {
            RoomEnvironmentState: {
              environment: {
                session_id: "room-1",
                environment_id: "environment-1",
                runtime_generation: 1,
                viewport: { revision: 1 },
                tabs: [{ tab_id: "tab-1", focused: true }],
                focused_tab_id: "tab-1",
              },
            },
          };
        } else {
          const requestValue = envelope.request.GetSliceDisplayEndpoint;
          viewerPublicKey = requestValue.viewer_public_key;
          assert.equal(Buffer.from(viewerPublicKey, "base64").length, 65);
          assert.deepEqual(envelope.request, getSliceDisplayEndpointRequest("slice-1", {
            sessionId: "room-1",
            attachmentId: "attachment-1",
            viewerPublicKey,
          }));
          response = {
            SliceDisplayEndpoint: {
              endpoint: {
                slice_id: "slice-1",
                kind: "selkies",
                url: displayEndpoint,
                access: "tunnel",
                stream_protocol: "chariox-display-v1",
                stream_id: "tunnel-1",
                peer_public_key: displayWorker.publicKeyBase64,
              },
            },
          };
        }
        const encryptedResponse = new RelayClientIdentity(privateKeyOf(socket.daemon)).encrypt(
          frame.encrypted_request.sender_public_key,
          Buffer.from(JSON.stringify(response), "utf8"),
        );
        socket.send(JSON.stringify({
          kind: "client_response",
          request_id: frame.request_id,
          encrypted_response: encryptedResponse,
        }));
      } catch (error) {
        serverError = error;
        socket.close();
      }
    });
  });

  const viewer = createECDH("prime256v1");
  viewer.generateKeys();
  const client = new LocalIpcClient(relayEndpoint, {
    relayAuthToken: "operator-test-token",
    targetDaemonId: "daemon-1",
    relayIdentity: new RelayClientIdentity(privateKeyOf(viewer)),
  });
  const imported = await importProductTransport();
  const transport = imported.createManagedBrowserComputerParityTransportFromPublicClient({
    client,
    requestApi: { getSliceDisplayEndpointRequest, getRoomEnvironmentStateRequest, relayStatusRequest },
    displayTransport: { openSelkiesDisplayStream, webSocket: WebSocket },
  });
  try {
    const result = await transport.run("selkies.attach", {
      binding: {
        kernelId: "daemon-1",
        machineId: "machine-1",
        roomId: "room-1",
        environmentId: "environment-1",
      },
      client: "web",
      displayBackend: "selkies",
      sliceId: "slice-1",
      attachmentId: "attachment-1",
    });
    assert.equal(result.attached, true);
    assert.equal(result.displayProtocol, "chariox-display-v1");
    assert.equal(result.displayStreamId, "tunnel-1");
    assert.deepEqual(result.placementProof, {
      source: "public-web-view",
      kind: "web-view",
      roomId: "room-1",
      environmentId: "environment-1",
      tabId: "tab-1",
      visible: true,
    });
    assert.deepEqual(result.startupMessage, { kind: "text", byteLength: "VIDEO_STARTED".length });
    assert.deepEqual(result.firstFrame, { kind: "binary", byteLength: 12, recordType: 4 });
    assert.deepEqual(receivedFrames.map((frame) => frame.kind), [
      "client_connect", "client_request", "client_request", "client_request", "client_request",
    ]);
    assert.deepEqual(receivedRequests.map(({ request }) => Object.keys(request)[0]), [
      "RelayStatus", "GetRoomEnvironmentState", "GetSliceDisplayEndpoint", "GetRoomEnvironmentState",
    ]);
    assert.equal(receivedDisplayControls.length, 1);
    assert.ifError(serverError);
  } finally {
    await client.close();
    await new Promise((resolve) => server.close(resolve));
  }
});

test("real public create binds and starts the home-owned slice before attach uses returned identities", { skip: !hasPublicClientDist }, async () => {
  let LocalIpcClient;
  let attachToSessionRequest;
  let bindRoomEnvironmentSliceRequest;
  let createSliceRequest;
  let deleteSessionRequest;
  let deleteSliceRequest;
  let detachFromSessionRequest;
  let endSessionRequest;
  let getRoomEnvironmentSliceRequest;
  let getRoomEnvironmentStateRequest;
  let getRoomEnvironmentResourceInventoryRequest;
  let getSliceRequest;
  let getSliceDisplayEndpointRequest;
  let listSessionsRequest;
  let listSlicesRequest;
  let relayStatusRequest;
  let startSliceRequest;
  let decryptRelayPayload;
  let RelayClientIdentity;
  let WebSocketServer;
  try {
    ({ LocalIpcClient } = await import(kernelClientDistUrl.href));
    ({
      attachToSessionRequest,
      bindRoomEnvironmentSliceRequest,
      createSliceRequest,
      deleteSessionRequest,
      deleteSliceRequest,
      detachFromSessionRequest,
      endSessionRequest,
      getRoomEnvironmentSliceRequest,
      getRoomEnvironmentStateRequest,
      getRoomEnvironmentResourceInventoryRequest,
      getSliceRequest,
      getSliceDisplayEndpointRequest,
      listSessionsRequest,
      listSlicesRequest,
      relayStatusRequest,
      startSliceRequest,
    } = await import(kernelRequestsDistUrl.href));
    ({ decryptRelayPayload, RelayClientIdentity } = await import(relayCryptoDistUrl.href));
    ({ WebSocketServer } = createRequire(fileURLToPath(kernelClientDistUrl))("ws"));
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    throw new Error(
      `real managed Selkies create regression requires the built kernel-client dist and existing ws dependency; ${detail}`,
      { cause: error },
    );
  }

  const worker = createECDH("prime256v1");
  const workerPublicKey = worker.generateKeys().toString("base64");
  const server = new WebSocketServer({ port: 0 });
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address === "object");
  const endpoint = `ws://127.0.0.1:${address.port}`;
  const receivedRequests = [];
  let inventoryMode = "valid";
  let slicePresent = false;
  let roomPresent = false;
  let roomEnded = false;
  let attachmentPresent = false;
  let serverError;
  server.on("connection", (socket) => {
    socket.on("message", (raw) => {
      try {
        const frame = JSON.parse(raw.toString());
        if (frame.kind === "client_connect") {
          assert.equal(frame.auth_token, "operator-test-token");
          assert.deepEqual(frame.target, { daemon_id: "daemon-1", daemon_alias: null });
          socket.daemon = worker;
          socket.send(JSON.stringify({
            kind: "client_connected",
            target: frame.target,
            daemon_public_key: workerPublicKey,
          }));
          return;
        }
        if (frame.kind !== "client_request") return;
        const envelope = JSON.parse(decryptRelayPayload(privateKeyOf(worker), frame.encrypted_request));
        receivedRequests.push(envelope.request);
        let response;
        if (Object.hasOwn(envelope.request, "CreateSlice")) {
          slicePresent = true;
          roomPresent = true;
          roomEnded = false;
          const createRequest = envelope.request.CreateSlice;
          assert.match(createRequest.name, /^managed-parity-run-(?:1|zero|duplicate)-selkies$/);
          assert.deepEqual(envelope.request, createSliceRequest({
            name: createRequest.name,
            backend: "ssh_docker",
            displayMode: "headed",
            workerKernelRef: "worker-ref-1",
            base: "clean",
          }));
          response = {
            SliceCreated: {
              slice: {
                id: "slice-1",
                name: createRequest.name,
                owner_kernel_id: "daemon-1",
                owner_machine_id: "machine-1",
                environment_session_id: null,
                session_id: null,
                backend: "ssh_docker",
                os: "linux",
                display_mode: "headed",
                status: "stopped",
                worker_kernel_ref: "worker-ref-1",
                worker_kernel_id: null,
                worker_machine_id: null,
                created_at_ms: 1,
                updated_at_ms: 1,
              },
            },
          };
        } else if (Object.hasOwn(envelope.request, "BindRoomEnvironmentSlice")) {
          assert.deepEqual(envelope.request, bindRoomEnvironmentSliceRequest("room-1", "slice-1"));
          response = {
            RoomEnvironmentSlice: {
              binding: {
                session_id: "room-1",
                slice_id: "slice-1",
                owner_kernel_id: "daemon-1",
                worker_kernel_ref: "worker-ref-1",
              },
            },
          };
        } else if (Object.hasOwn(envelope.request, "StartSlice")) {
          assert.deepEqual(envelope.request, startSliceRequest("slice-1"));
          response = {
            SliceStarted: {
              slice: {
                id: "slice-1",
                name: "managed-parity-run-1-selkies",
                owner_kernel_id: "daemon-1",
                owner_machine_id: "machine-1",
                environment_session_id: "room-1",
                session_id: "room-1",
                backend: "ssh_docker",
                os: "linux",
                display_mode: "headed",
                status: "running",
                worker_kernel_ref: "worker-ref-1",
                worker_kernel_id: "daemon-1",
                worker_machine_id: "machine-1",
                created_at_ms: 1,
                updated_at_ms: 2,
              },
            },
          };
        } else if (Object.hasOwn(envelope.request, "GetSlice")) {
          assert.deepEqual(envelope.request, getSliceRequest("slice-1"));
          response = {
            Slice: {
              slice: {
                id: "slice-1",
                name: "managed-parity-run-1-selkies",
                owner_kernel_id: "daemon-1",
                owner_machine_id: "machine-1",
                environment_session_id: "room-1",
                session_id: "room-1",
                backend: "ssh_docker",
                os: "linux",
                display_mode: "headed",
                status: "running",
                worker_kernel_ref: "worker-ref-1",
                worker_kernel_id: "daemon-1",
                worker_machine_id: "machine-1",
                display_endpoint: {
                  slice_id: "slice-1",
                  kind: "selkies",
                  url: "http://127.0.0.1:1234/",
                  access: "local",
                  expires_at_ms: null,
                  capabilities: ["view", "websocket", "h264", "software_encoding"],
                  stream_protocol: null,
                  stream_id: null,
                  peer_public_key: null,
                },
                created_at_ms: 1,
                updated_at_ms: 2,
              },
            },
          };
        } else if (Object.hasOwn(envelope.request, "GetRoomEnvironmentState")) {
          assert.deepEqual(envelope.request, getRoomEnvironmentStateRequest("room-1"));
          const environmentActive = slicePresent && roomPresent;
          response = {
            RoomEnvironmentState: {
              environment: {
                session_id: "room-1",
                environment_id: "environment-1",
                runtime_generation: 1,
                lifecycle: environmentActive ? "ready" : "stopped",
                health: ["browser_controller", "browser", "desktop", "streamer"].map((component) => ({
                  component,
                  state: environmentActive ? "ready" : "unavailable",
                  diagnostic_code: null,
                })),
                viewport: { revision: 1 },
                tabs: environmentActive ? [{ tab_id: "tab-1", focused: true }] : [],
                focused_tab_id: environmentActive ? "tab-1" : null,
                actions: [],
                input_ownership: [],
                pending_input_takeovers: [],
              },
            },
          };
        } else if (Object.hasOwn(envelope.request, "GetRoomEnvironmentSlice")) {
          assert.deepEqual(envelope.request, getRoomEnvironmentSliceRequest("room-1"));
          response = {
            RoomEnvironmentSlice: {
              binding: slicePresent && roomPresent
                ? {
                  session_id: "room-1",
                  slice_id: "slice-1",
                  owner_kernel_id: "daemon-1",
                  worker_kernel_ref: "worker-ref-1",
                }
                : null,
            },
          };
        } else if (Object.hasOwn(envelope.request, "ListSessions")) {
          assert.deepEqual(envelope.request, listSessionsRequest());
          response = {
            SessionsListed: {
              sessions: [
                ...(roomPresent ? [{ id: "room-1", status: roomEnded ? "ended" : "active", attachment_ids: attachmentPresent ? ["attachment-web-1"] : [] }] : []),
                { id: "other-room" },
              ],
            },
          };
        } else if (Object.hasOwn(envelope.request, "ListSlices")) {
          assert.deepEqual(envelope.request, listSlicesRequest());
          response = {
            SlicesListed: {
              slices: [
                ...(slicePresent ? [{
                  id: "slice-1",
                  environment_session_id: "room-1",
                  worker_machine_id: "machine-1",
                  worker_kernel_ref: "worker-ref-1",
                  agent_ids: [],
                }] : []),
                { id: "foreign-slice", environment_session_id: "other-room" },
              ],
            },
          };
        } else if (Object.hasOwn(envelope.request, "GetRoomEnvironmentResourceInventory")) {
          assert.deepEqual(
            envelope.request,
            getRoomEnvironmentResourceInventoryRequest("room-1", "slice-1"),
          );
          const inventory = inventoryMode === "zero"
            ? { browser_ids: [], profile_ids: ["profile-room-1"] }
            : inventoryMode === "duplicate"
              ? {
                browser_ids: ["browser-process-1", "browser-process-2"],
                profile_ids: ["profile-room-1", "profile-room-2"],
              }
              : { browser_ids: ["browser-process-1"], profile_ids: ["profile-room-1"] };
          response = {
            RoomEnvironmentResourceInventory: {
              inventory: {
                session_id: "room-1",
                environment_id: "environment-1",
                slice_id: "slice-1",
                ...inventory,
              },
            },
          };
        } else if (Object.hasOwn(envelope.request, "RelayStatus")) {
          assert.deepEqual(envelope.request, relayStatusRequest());
          response = {
            RelayStatus: {
              status: {
                configured: true,
                connected: true,
                daemon_id: "daemon-1",
                machine_id: "machine-1",
              },
            },
          };
        } else if (Object.hasOwn(envelope.request, "AttachToSession")) {
          const requestValue = envelope.request.AttachToSession;
          assert.equal(requestValue.session_id, "room-1");
          assert.match(requestValue.client_id, /^managed-parity-web-/);
          assert.deepEqual(envelope.request, attachToSessionRequest("room-1", requestValue.client_id));
          attachmentPresent = true;
          response = {
            SessionAttached: {
              attachment: {
                id: "attachment-web-1",
                session_id: "room-1",
              },
            },
          };
        } else if (Object.hasOwn(envelope.request, "GetSliceDisplayEndpoint")) {
          assert.deepEqual(envelope.request, getSliceDisplayEndpointRequest("slice-1", {
            sessionId: "room-1",
            attachmentId: "attachment-web-1",
            viewerPublicKey: "viewer-public-key-1",
          }));
          response = {
            SliceDisplayEndpoint: {
              endpoint: {
                slice_id: "slice-1",
                kind: "selkies",
                url: "wss://display.example/stream-1",
                access: "tunnel",
                stream_protocol: "chariox-display-v1",
                stream_id: "stream-1",
                peer_public_key: "peer-key-1",
              },
            },
          };
        } else if (Object.hasOwn(envelope.request, "DetachFromSession")) {
          assert.deepEqual(envelope.request, detachFromSessionRequest("attachment-web-1"));
          attachmentPresent = false;
          response = {
            SessionDetached: {
              attachment: {
                id: "attachment-web-1",
                session_id: "room-1",
              },
            },
          };
        } else if (Object.hasOwn(envelope.request, "DeleteSlice")) {
          assert.deepEqual(envelope.request, deleteSliceRequest("slice-1"));
          slicePresent = false;
          response = {
            SliceDeleted: {
              slice: {
                id: "slice-1",
                name: "managed-parity-run-1-selkies",
                owner_kernel_id: "daemon-1",
                owner_machine_id: "machine-1",
                environment_session_id: "room-1",
                session_id: "room-1",
                backend: "ssh_docker",
                os: "linux",
                display_mode: "headed",
                status: "stopped",
                worker_kernel_ref: "worker-ref-1",
                worker_kernel_id: null,
                worker_machine_id: null,
                created_at_ms: 1,
                updated_at_ms: 3,
              },
            },
          };
        } else if (Object.hasOwn(envelope.request, "EndSession")) {
          assert.deepEqual(envelope.request, endSessionRequest("room-1"));
          roomEnded = true;
          response = { SessionEnded: { session: { id: "room-1", status: "ended" } } };
        } else if (Object.hasOwn(envelope.request, "DeleteSession")) {
          assert.deepEqual(envelope.request, deleteSessionRequest("room-1"));
          roomPresent = false;
          response = { SessionDeleted: { session: { id: "room-1", status: "ended" } } };
        } else {
          if (Object.hasOwn(envelope.request, "GetKernelResourceTelemetry")) {
            response = cleanupTelemetryResponse();
          } else throw new Error(`unexpected managed create request ${JSON.stringify(envelope.request)}`);
        }
        const encryptedResponse = new RelayClientIdentity(privateKeyOf(socket.daemon)).encrypt(
          frame.encrypted_request.sender_public_key,
          Buffer.from(JSON.stringify(response), "utf8"),
        );
        socket.send(JSON.stringify({
          kind: "client_response",
          request_id: frame.request_id,
          encrypted_response: encryptedResponse,
        }));
      } catch (error) {
        serverError = error;
        socket.close();
      }
    });
  });

  const client = new LocalIpcClient(endpoint, {
    relayAuthToken: "operator-test-token",
    targetDaemonId: "daemon-1",
  });
  const imported = await importProductTransport();
  let opened;
  const transport = imported.createManagedBrowserComputerParityTransportFromPublicClient({
    client,
    requestApi: {
      attachToSessionRequest,
      bindRoomEnvironmentSliceRequest,
      createSliceRequest,
      deleteSessionRequest,
      deleteSliceRequest,
      detachFromSessionRequest,
      endSessionRequest,
      getRoomEnvironmentSliceRequest,
      getRoomEnvironmentStateRequest,
      getRoomEnvironmentResourceInventoryRequest,
      getSliceRequest,
      getSliceDisplayEndpointRequest,
      listSessionsRequest,
      listSlicesRequest,
      relayStatusRequest,
      startSliceRequest,
    },
    targetKernelRef: "worker-ref-1",
    targetMachineRef: "machine-1",
    displayTransport: {
      async openSelkiesDisplayStream(options) {
        opened = options;
        const endpointResponse = await options.client.send(getSliceDisplayEndpointRequest(options.sliceId, {
          sessionId: options.sessionId,
          attachmentId: options.attachmentId,
          viewerPublicKey: "viewer-public-key-1",
        }));
        const endpoint = endpointResponse.SliceDisplayEndpoint.endpoint;
        let receiveCount = 0;
        return {
          endpoint,
          async sendControl() {},
          async receive() {
            if (receiveCount++ === 0) {
              return { kind: "text", data: Uint8Array.from(Buffer.from("VIDEO_STARTED", "utf8")) };
            }
            return { kind: "binary", data: Uint8Array.from([4, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]) };
          },
          async close() {},
        };
      },
    },
  });
  try {
    const created = await transport.run("selkies.create", {
      runId: "managed-parity-run-1",
      binding: {
        kernelId: "daemon-1",
        machineId: "machine-1",
        roomId: "room-1",
        environmentId: "environment-1",
      },
      displayBackend: null,
      kernelOwnedDefault: true,
    });
    assert.deepEqual(created, {
      kernelId: "daemon-1",
      machineId: "machine-1",
      roomId: "room-1",
      environmentId: "environment-1",
      displayBackend: "selkies",
      sliceId: "slice-1",
      roomCount: 1,
      browserCount: 1,
      profileCount: 1,
    });
    assert.equal(Object.hasOwn(created, "display_endpoint"), false,
      "stopped CreateSlice must not be treated as the backend observation");

    await assert.rejects(
      () => transport.run("selkies.create", {
        runId: "managed-parity-run-duplicate",
        binding: {
          kernelId: "daemon-1",
          machineId: "machine-1",
          roomId: "room-1",
          environmentId: "environment-1",
        },
        displayBackend: null,
        kernelOwnedDefault: true,
      }),
      /already owns a slice/,
    );

    const attached = await transport.run("selkies.attach", {
      runId: "managed-parity-run-1",
      binding: {
        kernelId: "daemon-1",
        machineId: "machine-1",
        roomId: "room-1",
        environmentId: "environment-1",
      },
      client: "web",
      displayBackend: "selkies",
    });
    assert.equal(attached.attached, true);
    assert.equal(attached.sliceId, "slice-1");
    assert.equal(attached.attachmentId, "attachment-web-1");
    assert.equal(opened.sliceId, "slice-1");
    assert.equal(opened.attachmentId, "attachment-web-1");
    const cleaned = await transport.run("cleanup.perform", { scope: "run_owned_resources" });
    assert.deepEqual(cleaned, {
      cleaned: true,
      sliceId: "slice-1",
      attachmentIds: ["attachment-web-1"],
    });
    assert.deepEqual(receivedRequests.map((request) => Object.keys(request)[0]), [
      "CreateSlice",
      "BindRoomEnvironmentSlice",
      "StartSlice",
      "GetSlice",
      "RelayStatus",
      "GetRoomEnvironmentState",
      "ListSessions",
      "ListSlices",
      "GetRoomEnvironmentResourceInventory",
      "RelayStatus",
      "GetRoomEnvironmentState",
      "AttachToSession",
      "GetSliceDisplayEndpoint",
      "GetRoomEnvironmentState",
      "ListSlices",
      "ListSessions",
      "GetRoomEnvironmentResourceInventory",
      "GetRoomEnvironmentState",
      "GetKernelResourceTelemetry",
      "ListSessions",
      "DetachFromSession",
      "ListSlices",
      "ListSlices",
      "DeleteSlice",
      "ListSlices",
      "GetRoomEnvironmentSlice",
      "GetRoomEnvironmentState",
    ]);
    assert.ifError(serverError);

    const inventoryResults = [];
    for (const mode of ["zero", "duplicate"]) {
      inventoryMode = mode;
      const invalidTransport = imported.createManagedBrowserComputerParityTransportFromPublicClient({
        client,
        requestApi: {
          bindRoomEnvironmentSliceRequest,
          createSliceRequest,
          deleteSessionRequest,
          deleteSliceRequest,
          detachFromSessionRequest,
          endSessionRequest,
          getRoomEnvironmentResourceInventoryRequest,
          getRoomEnvironmentSliceRequest,
          getRoomEnvironmentStateRequest,
          getSliceRequest,
          getSliceDisplayEndpointRequest,
          listSessionsRequest,
          listSlicesRequest,
          relayStatusRequest,
          startSliceRequest,
        },
        targetKernelRef: "worker-ref-1",
        targetMachineRef: "machine-1",
      });
      let error;
      try {
        await invalidTransport.run("selkies.create", {
          runId: `managed-parity-run-${mode}`,
          binding: {
            kernelId: "daemon-1",
            machineId: "machine-1",
            roomId: "room-1",
            environmentId: "environment-1",
          },
          displayBackend: null,
          kernelOwnedDefault: true,
        });
      } catch (caught) {
        error = caught;
      }
      inventoryResults.push({
        mode,
        rejectedForCardinality: error instanceof Error
          && /exactly one worker browser and profile identity/.test(error.message),
      });
      await invalidTransport.run("cleanup.perform", { scope: "run_owned_resources" });
    }
    assert.deepEqual(inventoryResults, [
      { mode: "zero", rejectedForCardinality: true },
      { mode: "duplicate", rejectedForCardinality: true },
    ]);
  } finally {
    await client.close();
    await new Promise((resolve) => server.close(resolve));
  }
});

test("real LocalIpcClient rejects foreign destroy identities before any delete request", { skip: !hasPublicClientDist }, async () => {
  let LocalIpcClient;
  let deleteSliceRequest;
  let detachFromSessionRequest;
  let getSliceDisplayEndpointRequest;
  let WebSocketServer;
  try {
    ({ LocalIpcClient } = await import(kernelClientDistUrl.href));
    ({
      deleteSliceRequest,
      detachFromSessionRequest,
      getSliceDisplayEndpointRequest,
    } = await import(kernelRequestsDistUrl.href));
    ({ WebSocketServer } = createRequire(fileURLToPath(kernelClientDistUrl))("ws"));
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    throw new Error(
      `foreign destroy regression requires the built kernel-client dist and existing ws dependency; ${detail}`,
      { cause: error },
    );
  }

  const server = new WebSocketServer({ port: 0 });
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address === "object");
  const clientRequests = [];
  server.on("connection", (socket) => {
    socket.on("message", (raw) => {
      const frame = JSON.parse(raw.toString());
      if (frame.kind === "client_request") clientRequests.push(frame);
    });
  });

  const client = new LocalIpcClient(`ws://127.0.0.1:${address.port}`, {
    relayAuthToken: "operator-test-token",
    targetDaemonId: "daemon-1",
  });
  const imported = await importProductTransport();
  const transport = imported.createManagedBrowserComputerParityTransportFromPublicClient({
    client,
    requestApi: {
      deleteSliceRequest,
      detachFromSessionRequest,
      getSliceDisplayEndpointRequest,
    },
  });
  try {
    await assert.rejects(
      () => transport.run("selkies.destroy", { sliceId: "foreign-slice" }),
      /tracked owned slice/,
    );
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(clientRequests.length, 0, "foreign destroy must not reach the public delete request");
  } finally {
    await client.close();
    await new Promise((resolve) => server.close(resolve));
  }
});

test("real LocalIpcClient cleanup deletes a slice after post-create validation fails", { skip: !hasPublicClientDist }, async () => {
  let LocalIpcClient;
  let deleteSessionRequest;
  let createSliceRequest;
  let deleteSliceRequest;
  let detachFromSessionRequest;
  let endSessionRequest;
  let getRoomEnvironmentResourceInventoryRequest;
  let getRoomEnvironmentSliceRequest;
  let getRoomEnvironmentStateRequest;
  let getSliceRequest;
  let getSliceDisplayEndpointRequest;
  let listSessionsRequest;
  let listSlicesRequest;
  let decryptRelayPayload;
  let RelayClientIdentity;
  let WebSocketServer;
  try {
    ({ LocalIpcClient } = await import(kernelClientDistUrl.href));
    ({
      deleteSessionRequest,
      createSliceRequest,
      deleteSliceRequest,
      detachFromSessionRequest,
      endSessionRequest,
      getRoomEnvironmentResourceInventoryRequest,
      getRoomEnvironmentSliceRequest,
      getRoomEnvironmentStateRequest,
      getSliceRequest,
      getSliceDisplayEndpointRequest,
      listSessionsRequest,
      listSlicesRequest,
    } = await import(kernelRequestsDistUrl.href));
    ({ decryptRelayPayload, RelayClientIdentity } = await import(relayCryptoDistUrl.href));
    ({ WebSocketServer } = createRequire(fileURLToPath(kernelClientDistUrl))("ws"));
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    throw new Error(
      `partial managed Selkies cleanup regression requires the built kernel-client dist and existing ws dependency; ${detail}`,
      { cause: error },
    );
  }

  const worker = createECDH("prime256v1");
  const workerPublicKey = worker.generateKeys().toString("base64");
  const server = new WebSocketServer({ port: 0 });
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address === "object");
  const endpoint = `ws://127.0.0.1:${address.port}`;
  const receivedRequests = [];
  let slicePresent = false;
  let roomPresent = false;
  let serverError;
  server.on("connection", (socket) => {
    socket.on("message", (raw) => {
      try {
        const frame = JSON.parse(raw.toString());
        if (frame.kind === "client_connect") {
          assert.equal(frame.auth_token, "operator-test-token");
          assert.deepEqual(frame.target, { daemon_id: "daemon-1", daemon_alias: null });
          socket.daemon = worker;
          socket.send(JSON.stringify({
            kind: "client_connected",
            target: frame.target,
            daemon_public_key: workerPublicKey,
          }));
          return;
        }
        if (frame.kind !== "client_request") return;
        const envelope = JSON.parse(decryptRelayPayload(privateKeyOf(worker), frame.encrypted_request));
        receivedRequests.push(envelope.request);
        let response;
        if (Object.hasOwn(envelope.request, "CreateSlice")) {
          slicePresent = true;
          roomPresent = true;
          assert.deepEqual(envelope.request, createSliceRequest({
            name: "managed-parity-partial-selkies",
            backend: "ssh_docker",
            displayMode: "headed",
            workerKernelRef: "worker-ref-1",
            base: "clean",
          }));
          response = {
            SliceCreated: {
              slice: {
                id: "slice-partial-1",
                backend: "unsupported-backend",
                display_mode: "headed",
                worker_kernel_ref: "worker-ref-1",
              },
            },
          };
        } else if (Object.hasOwn(envelope.request, "ListSlices")) {
          assert.deepEqual(envelope.request, listSlicesRequest());
          response = { SlicesListed: { slices: slicePresent ? [{
            id: "slice-partial-1",
            backend: "unsupported-backend",
            environment_session_id: "room-1",
            worker_kernel_ref: "worker-ref-1",
            worker_machine_id: "machine-1",
            agent_ids: [],
          }] : [] } };
        } else if (Object.hasOwn(envelope.request, "ListSessions")) {
          assert.deepEqual(envelope.request, listSessionsRequest());
          response = { SessionsListed: { sessions: roomPresent
            ? [{ id: "room-1", status: "active", attachment_ids: [] }]
            : [] } };
        } else if (Object.hasOwn(envelope.request, "GetRoomEnvironmentResourceInventory")) {
          assert.deepEqual(
            envelope.request,
            getRoomEnvironmentResourceInventoryRequest("room-1", "slice-partial-1"),
          );
          response = { RoomEnvironmentResourceInventory: { inventory: {
            session_id: "room-1",
            environment_id: "environment-1",
            slice_id: "slice-partial-1",
            browser_ids: ["browser-partial-1"],
            profile_ids: ["profile-partial-1"],
          } } };
        } else if (Object.hasOwn(envelope.request, "GetRoomEnvironmentState")) {
          assert.deepEqual(envelope.request, getRoomEnvironmentStateRequest("room-1"));
          response = { RoomEnvironmentState: { environment: {
            session_id: "room-1",
            environment_id: "environment-1",
            runtime_generation: 1,
            lifecycle: slicePresent && roomPresent ? "ready" : "stopped",
            health: ["browser_controller", "browser", "desktop", "streamer"].map((component) => ({
              component,
              state: slicePresent && roomPresent ? "ready" : "unavailable",
              diagnostic_code: null,
            })),
            viewport: { revision: 1 },
            tabs: [],
            actions: [],
            input_ownership: [],
            pending_input_takeovers: [],
          } } };
        } else if (Object.hasOwn(envelope.request, "GetRoomEnvironmentSlice")) {
          assert.deepEqual(envelope.request, getRoomEnvironmentSliceRequest("room-1"));
          response = { RoomEnvironmentSlice: { binding: null } };
        } else if (Object.hasOwn(envelope.request, "DeleteSlice")) {
          assert.deepEqual(envelope.request, deleteSliceRequest("slice-partial-1"));
          slicePresent = false;
          response = { SliceDeleted: { slice: { id: "slice-partial-1" } } };
        } else if (Object.hasOwn(envelope.request, "EndSession")) {
          assert.deepEqual(envelope.request, endSessionRequest("room-1"));
          response = { SessionEnded: { session: { id: "room-1", status: "ended" } } };
        } else if (Object.hasOwn(envelope.request, "DeleteSession")) {
          assert.deepEqual(envelope.request, deleteSessionRequest("room-1"));
          roomPresent = false;
          response = { SessionDeleted: { session: { id: "room-1", status: "ended" } } };
        } else {
          if (Object.hasOwn(envelope.request, "GetKernelResourceTelemetry")) {
            response = cleanupTelemetryResponse();
          } else throw new Error(`unexpected partial cleanup request ${JSON.stringify(envelope.request)}`);
        }
        const encryptedResponse = new RelayClientIdentity(privateKeyOf(socket.daemon)).encrypt(
          frame.encrypted_request.sender_public_key,
          Buffer.from(JSON.stringify(response), "utf8"),
        );
        socket.send(JSON.stringify({
          kind: "client_response",
          request_id: frame.request_id,
          encrypted_response: encryptedResponse,
        }));
      } catch (error) {
        serverError = error;
        socket.close();
      }
    });
  });

  const client = new LocalIpcClient(endpoint, {
    relayAuthToken: "operator-test-token",
    targetDaemonId: "daemon-1",
  });
  const imported = await importProductTransport();
  const transport = imported.createManagedBrowserComputerParityTransportFromPublicClient({
    client,
    requestApi: {
      createSliceRequest,
      deleteSessionRequest,
      deleteSliceRequest,
      detachFromSessionRequest,
      endSessionRequest,
      getRoomEnvironmentResourceInventoryRequest,
      getRoomEnvironmentSliceRequest,
      getRoomEnvironmentStateRequest,
      getSliceRequest,
      getSliceDisplayEndpointRequest,
      listSessionsRequest,
      listSlicesRequest,
    },
    targetKernelRef: "worker-ref-1",
    targetMachineRef: "machine-1",
  });
  try {
    await assert.rejects(
      () => transport.run("selkies.create", {
        runId: "managed-parity-partial",
        binding: {
          kernelId: "daemon-1",
          machineId: "machine-1",
          roomId: "room-1",
          environmentId: "environment-1",
        },
        displayBackend: null,
        kernelOwnedDefault: true,
      }),
      /non-managed slice backend/,
    );
    const cleaned = await transport.run("cleanup.perform", { scope: "run_owned_resources" });
    assert.deepEqual(cleaned, {
      cleaned: true,
      sliceId: "slice-partial-1",
      attachmentIds: [],
    });
    assert.deepEqual(receivedRequests.map((request) => Object.keys(request)[0]), [
      "CreateSlice",
      "ListSlices",
      "ListSessions",
      "GetRoomEnvironmentResourceInventory",
      "GetRoomEnvironmentState",
      "GetKernelResourceTelemetry",
      "ListSlices",
      "ListSlices",
      "DeleteSlice",
      "ListSlices",
      "GetRoomEnvironmentSlice",
      "GetRoomEnvironmentState",
    ]);
    assert.ifError(serverError);
  } finally {
    await client.close();
    await new Promise((resolve) => server.close(resolve));
  }
});
