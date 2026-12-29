// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A streaming progressive JPEG must not be read mid-download via Page.getResourceContent
// and cached as ok with truncated bytes. On real Chromium.
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { constants, inflateRawSync } from "node:zlib";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";

// Valid 8x8 progressive JPEG padded with two valid COM (0xFFFE) segments to ~40.5 KB
// so Chromium decodes it cleanly and fires load while streaming in two chunks.
const BASE_JPEG = Buffer.from(
  "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAMCAgMCAgMDAwMEAwMEBQgFBQQEBQoHBwYIDAoMDAsKCwsNDhIQDQ4RDgsLEBYQERMUFRUVDA8XGBYUGBIUFRT/" +
  "2wBDAQMEBAUEBQkFBQkUDQsNFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBT/" +
  "wgARCAAIAAgDASIAAhEBAxEB/8QAFQABAQAAAAAAAAAAAAAAAAAAAAb/xAAVAQEBAAAAAAAAAAAAAAAAAAAGB//" +
  "aAAwDAQACEAMQAAABgRWUn//EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAQUCf//EABQRAQAAAAAAAAAAAAAAAAAAAAD/" +
  "2gAIAQMBAT8Bf//EABQRAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQIBAT8Bf//EABQQAQAAAAAAAAAAAAAAAAAAAAD/" +
  "2gAIAQEABj8Cf//EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAT8hf//aAAwDAQACAAMAAAAQ+//" +
  "EABQRAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQMBAT8Qf//EABQRAQAAAAAAAAAAAAAAAAAAAAD/" +
  "2gAIAQIBAT8Qf//EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAT8Qf//Z",
  "base64"
);
const COM_SEGMENT = Buffer.concat([Buffer.from([0xff, 0xfe, 0x4e, 0x22]), Buffer.alloc(20000, 0x41)]);
const FULL_JPEG = Buffer.concat([BASE_JPEG.subarray(0, 2), COM_SEGMENT, COM_SEGMENT, BASE_JPEG.subarray(2)]);

test("streaming image waits for Network.loadingFinished instead of caching partial Page.getResourceContent bytes", async t => {
  const root = await mkdtemp(path.join(tmpdir(), "inflight-")), apps = await mkdtemp(path.join(tmpdir(), "inflight-apps-"));
  let chunk1Sent, releaseChunk2;
  const chunk1Ready = new Promise(resolve => { chunk1Sent = resolve; });
  const chunk2Gate = new Promise(resolve => { releaseChunk2 = resolve; });
  let activeResponse = null;
  const server = createServer((request, response) => {
    if (request.url === "/slow.jpg") {
      activeResponse = response;
      response.writeHead(200, { "Content-Type": "image/jpeg", "Content-Length": String(FULL_JPEG.length) });
      response.write(FULL_JPEG.subarray(0, 10000), () => chunk1Sent());
      void chunk2Gate.then(() => {
        if (!response.destroyed) response.end(FULL_JPEG.subarray(10000));
      });
      return;
    }
    response.writeHead(200, { "Content-Type": "text/html" });
    response.end('<!doctype html><body><div id="holder">ready</div></body>');
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const port = server.address().port;
  const host = new KernelBrowserHost(root, { appStorageRoot: apps });
  t.after(async () => {
    releaseChunk2();
    if (activeResponse && !activeResponse.destroyed) activeResponse.destroy();
    await host.stop();
    server.closeAllConnections();
    server.close();
    await rm(root, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  });

  const opened = await host.request({ op: "open", url: `http://127.0.0.1:${port}/` });
  const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id);
  for (let i = 0; i < 200; i++) {
    const ready = await connection.send("Runtime.evaluate", { expression: "location.protocol === 'http:' && document.readyState === 'complete'", returnByValue: true }, sessionId).catch(() => null);
    if (ready?.result?.value === true) break;
    await new Promise(r => setTimeout(r, 25));
  }
  const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2 });
  let sequence = 0, stream = Buffer.alloc(0);
  const slices = new Map();
  let gotJpeg = null;
  const pull = async wait_ms => {
    let packet = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: sequence, drift_nodes: [], wait_ms });
    if (packet.sequence === sequence) return null;
    sequence = packet.sequence;
    if (packet.reset) stream = Buffer.alloc(0);
    if (packet.encoding === "deflate") {
      stream = Buffer.concat([stream, Buffer.from(packet.packet_base64, "base64")]);
      const bytes = inflateRawSync(stream, { finishFlush: constants.Z_SYNC_FLUSH });
      packet = { ...JSON.parse(bytes.subarray(bytes.length - packet.packet_bytes)), resources: packet.resources ?? [] };
    }
    for (const r of packet.resources ?? []) {
      if (r.mime_type !== "image/jpeg") continue;
      const prev = slices.get(r.key) ?? "";
      const joined = r.offset ? prev + r.data_base64 : r.data_base64;
      slices.set(r.key, joined);
      if (!r.total || joined.length >= r.total) {
        gotJpeg = Buffer.from(joined, "base64");
        break;
      }
    }
    return packet;
  };

  // Establish initial snapshot cleanly, then inject the streaming image.
  await pull(1000);
  await connection.send("Runtime.evaluate", {
    expression: '(() => { const img = document.createElement("img"); img.src = "/slow.jpg"; img.width = 320; img.height = 240; document.getElementById("holder").appendChild(img); })()',
  }, sessionId);
  await chunk1Ready;
  // Give Chromium's Page.getResourceTree a beat to register the in-flight response while chunk 2 is held.
  await new Promise(r => setTimeout(r, 200));

  // Poll while chunk 2 is STILL held: unpatched mirror2 caches truncated 10000 B via Page.getResourceContent;
  // patched mirror2 must wait for Network.loadingFinished and send zero truncated image bytes.
  for (let i = 0; i < 4 && !gotJpeg; i++) await pull(150);
  assert.equal(gotJpeg, null, `must not deliver truncated JPEG (${gotJpeg?.length} B) before Network.loadingFinished`);

  // Release chunk 2 and verify the complete JPEG arrives intact.
  releaseChunk2();
  for (const end = Date.now() + 10_000; Date.now() < end && !gotJpeg;) await pull(250);
  const rb = host.browser?.responseBodies;
  const st = host.mirror?.streams?.get?.(subscription_id);
  const diag = `settled=${rb?.settled} reqs=${rb?.requests?.size} loaded=${rb?.loaded?.size} res=${JSON.stringify([...(st?.resources?.values() ?? [])].map(e => ({ key: e.key, state: e.state, tries: e.tries, triedAt: e.triedAt, sent: e.sent })))}`;
  assert.ok(gotJpeg, `expected complete JPEG resource to arrive after Network.loadingFinished (${diag})`);
  assert.equal(gotJpeg.length, FULL_JPEG.length, `expected complete ${FULL_JPEG.length} B JPEG, got ${gotJpeg.length} B`);
  assert.equal(gotJpeg.equals(FULL_JPEG), true, "mirrored JPEG bytes must match the complete response");
});

test("slow or hung image falls back to provisional bytes after 4 s and replaces them with full bytes if it finishes later", async t => {
  const root = await mkdtemp(path.join(tmpdir(), "inflight-hung-")), apps = await mkdtemp(path.join(tmpdir(), "inflight-hung-apps-"));
  let chunk1Sent, releaseChunk2;
  const chunk1Ready = new Promise(resolve => { chunk1Sent = resolve; });
  const chunk2Gate = new Promise(resolve => { releaseChunk2 = resolve; });
  let activeResponse = null;
  const server = createServer((request, response) => {
    if (request.url === "/hung.jpg") {
      activeResponse = response;
      response.writeHead(200, { "Content-Type": "image/jpeg", "Content-Length": String(FULL_JPEG.length) });
      // Send only the first 10 KB and hold chunk 2 past the 4 s provisional fallback window.
      response.write(FULL_JPEG.subarray(0, 10000), () => chunk1Sent());
      void chunk2Gate.then(() => {
        if (!response.destroyed) response.end(FULL_JPEG.subarray(10000));
      });
      return;
    }
    response.writeHead(200, { "Content-Type": "text/html" });
    response.end('<!doctype html><body><div id="holder">ready</div></body>');
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const port = server.address().port;
  const host = new KernelBrowserHost(root, { appStorageRoot: apps });
  t.after(async () => {
    releaseChunk2();
    if (activeResponse && !activeResponse.destroyed) activeResponse.destroy();
    await host.stop();
    server.closeAllConnections();
    server.close();
    await rm(root, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  });

  const opened = await host.request({ op: "open", url: `http://127.0.0.1:${port}/` });
  const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id);
  for (let i = 0; i < 200; i++) {
    const ready = await connection.send("Runtime.evaluate", { expression: "location.protocol === 'http:' && document.readyState === 'complete'", returnByValue: true }, sessionId).catch(() => null);
    if (ready?.result?.value === true) break;
    await new Promise(r => setTimeout(r, 25));
  }
  const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2 });
  let sequence = 0, stream = Buffer.alloc(0);
  const slices = new Map();
  const delivered = [];
  const pull = async wait_ms => {
    let packet = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: sequence, drift_nodes: [], wait_ms });
    if (packet.sequence === sequence) return null;
    sequence = packet.sequence;
    if (packet.reset) stream = Buffer.alloc(0);
    if (packet.encoding === "deflate") {
      stream = Buffer.concat([stream, Buffer.from(packet.packet_base64, "base64")]);
      const bytes = inflateRawSync(stream, { finishFlush: constants.Z_SYNC_FLUSH });
      packet = { ...JSON.parse(bytes.subarray(bytes.length - packet.packet_bytes)), resources: packet.resources ?? [] };
    }
    for (const r of packet.resources ?? []) {
      if (r.mime_type !== "image/jpeg") continue;
      const prev = slices.get(r.key) ?? "";
      const joined = r.offset ? prev + r.data_base64 : r.data_base64;
      slices.set(r.key, joined);
      if (!r.total || joined.length >= r.total) {
        delivered.push(Buffer.from(joined, "base64"));
        slices.delete(r.key);
      }
    }
    return packet;
  };

  await pull(1000);
  await connection.send("Runtime.evaluate", {
    expression: '(() => { const img = document.createElement("img"); img.src = "/hung.jpg"; img.width = 320; img.height = 240; document.getElementById("holder").appendChild(img); })()',
  }, sessionId);
  await chunk1Ready;
  await new Promise(r => setTimeout(r, 200));

  // Step 1: wait past the 4 s bounded fallback window while chunk 2 is still held.
  for (const end = Date.now() + 9_000; Date.now() < end && delivered.length < 1;) await pull(400);
  assert.ok(delivered.length >= 1, "hung image must fall back to provisional buffered bytes after bounded wait");
  assert.equal(delivered[0].length, 10000, `expected 10000 B provisional JPEG fallback, got ${delivered[0].length} B`);

  // Step 2: release chunk 2 after the 4 s provisional preview and verify the complete JPEG replaces it.
  releaseChunk2();
  for (const end = Date.now() + 10_000; Date.now() < end && !delivered.some(buf => buf.length === FULL_JPEG.length);) await pull(300);
  const rb = host.browser?.responseBodies;
  const st = host.mirror?.streams?.get?.(subscription_id);
  const diag = `settled=${rb?.settled} reqs=${rb?.requests?.size} loaded=${rb?.loaded?.size} res=${JSON.stringify([...(st?.resources?.values() ?? [])].map(e => ({ key: e.key, state: e.state, provisional: e.provisional, provisionalSettled: e.provisionalSettled, pendingUntil: e.pendingUntil, tries: e.tries, triedAt: e.triedAt, sent: e.sent, len: e.resource?.data_base64?.length })))}`;
  const full = delivered.find(buf => buf.length === FULL_JPEG.length);
  assert.ok(full, `expected complete ${FULL_JPEG.length} B JPEG to replace provisional fallback (delivered sizes=${delivered.map(b => b.length)}, ${diag})`);
  assert.equal(full.equals(FULL_JPEG), true, "replacement JPEG bytes must match the complete response byte-for-byte");
});

test("multipart/x-mixed-replace endless stream is not held pending by in-flight guard", async t => {
  const root = await mkdtemp(path.join(tmpdir(), "inflight-mjpeg-")), apps = await mkdtemp(path.join(tmpdir(), "inflight-mjpeg-apps-"));
  let frameSent;
  const frameReady = new Promise(resolve => { frameSent = resolve; });
  let activeResponse = null;
  const server = createServer((request, response) => {
    if (request.url === "/webcam.mjpeg") {
      activeResponse = response;
      response.writeHead(200, { "Content-Type": "multipart/x-mixed-replace; boundary=frame", "Cache-Control": "no-cache" });
      const part = Buffer.concat([
        Buffer.from("--frame\r\nContent-Type: image/jpeg\r\nContent-Length: " + BASE_JPEG.length + "\r\n\r\n"),
        BASE_JPEG,
        Buffer.from("\r\n--frame\r\n"),
      ]);
      response.write(part, () => frameSent());
      return;
    }
    response.writeHead(200, { "Content-Type": "text/html" });
    response.end('<!doctype html><body><div id="holder">ready</div></body>');
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const port = server.address().port;
  const host = new KernelBrowserHost(root, { appStorageRoot: apps });
  t.after(async () => {
    if (activeResponse && !activeResponse.destroyed) activeResponse.destroy();
    await host.stop();
    server.closeAllConnections();
    server.close();
    await rm(root, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  });

  const opened = await host.request({ op: "open", url: `http://127.0.0.1:${port}/` });
  const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id);
  for (let i = 0; i < 200; i++) {
    const ready = await connection.send("Runtime.evaluate", { expression: "location.protocol === 'http:' && document.readyState === 'complete'", returnByValue: true }, sessionId).catch(() => null);
    if (ready?.result?.value === true) break;
    await new Promise(r => setTimeout(r, 25));
  }
  const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2 });
  let sequence = 0;
  const pull = async wait_ms => {
    const packet = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: sequence, drift_nodes: [], wait_ms });
    if (packet.sequence !== sequence) sequence = packet.sequence;
    return packet;
  };
  await pull(1000);
  await connection.send("Runtime.evaluate", {
    expression: '(() => { const img = document.createElement("img"); img.src = "/webcam.mjpeg"; img.width = 64; img.height = 64; document.getElementById("holder").appendChild(img); })()',
  }, sessionId);
  await frameReady;
  await new Promise(r => setTimeout(r, 250));
  await pull(400);
  const rb = host.browser?.responseBodies;
  const world = host.mirror?.streams?.get?.(subscription_id)?.world;
  const url = `http://127.0.0.1:${port}/webcam.mjpeg`;
  assert.equal(rb.isPending(world, url), false, "multipart/x-mixed-replace stream must not stay pending");
});
