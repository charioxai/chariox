import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import {
  buildStoreCatalog,
  STORE_CATALOG_SCHEMA,
  summarizeManifestAccess,
  validateSvgIcon,
  verifyStoreCatalog,
} from "./catalog.js";
import { startStoreServer } from "./server.js";

function makeTarHeader(name: string, size: number): Buffer {
  const header = Buffer.alloc(512, 0);
  header.write(name, 0, Math.min(name.length, 100), "utf8");
  header.write("0000644\0", 100, 8, "ascii");
  header.write("0000000\0", 108, 8, "ascii");
  header.write("0000000\0", 116, 8, "ascii");
  header.write(`${size.toString(8).padStart(11, "0")}\0`, 124, 12, "ascii");
  header.write("00000000000\0", 136, 12, "ascii");
  header.fill(0x20, 148, 156);
  header[156] = 48; // '0'
  header.write("ustar\0", 257, 6, "ascii");
  header.write("00", 263, 2, "ascii");
  let checksum = 0;
  for (let i = 0; i < 512; i += 1) checksum += header[i] ?? 0;
  header.write(`${checksum.toString(8).padStart(6, "0")}\0 `, 148, 8, "ascii");
  return header;
}

function makeTar(files: Record<string, string | Buffer>): Buffer {
  const chunks: Buffer[] = [];
  for (const [name, content] of Object.entries(files)) {
    const data = Buffer.isBuffer(content) ? content : Buffer.from(content, "utf8");
    chunks.push(makeTarHeader(name, data.length));
    chunks.push(data);
    const pad = (512 - (data.length % 512)) % 512;
    if (pad > 0) chunks.push(Buffer.alloc(pad, 0));
  }
  chunks.push(Buffer.alloc(1024, 0));
  return Buffer.concat(chunks);
}

function createTestKeyPair(dir: string): { keyPath: string; trustPath: string; publicKeyBase64: string; keyId: string } {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const spki = publicKey.export({ type: "spki", format: "der" });
  const pkcs8 = privateKey.export({ type: "pkcs8", format: "der" });
  const rawPub = spki.subarray(spki.length - 32);
  const rawPriv = pkcs8.subarray(pkcs8.length - 32);
  const publicKeyBase64 = rawPub.toString("base64");
  const keyId = "dev-test-key";
  const keyPath = path.join(dir, "publisher.key");
  const trustPath = path.join(dir, "publisher.trust.json");
  writeFileSync(keyPath, rawPriv);
  writeFileSync(
    trustPath,
    JSON.stringify({
      schema: "chariox.developer-publisher.v1",
      algorithm: "ed25519",
      publicKey: publicKeyBase64,
      publisher: { id: "com.chariox", name: "Chariox", keyId },
    }),
  );
  return { keyPath, trustPath, publicKeyBase64, keyId };
}

test("builds, signs, verifies, and serves catalog + immutable packages + sandboxed icons", async () => {
  const root = mkdtempSync(path.join(tmpdir(), "chariox-store-test-"));
  try {
    const pkgsDir = path.join(root, "packages");
    const outDir = path.join(root, "dist");
    mkdirSync(pkgsDir, { recursive: true });

    const { keyPath, trustPath, publicKeyBase64, keyId } = createTestKeyPair(root);
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="14" fill="#2563eb"/></svg>`;
    const manifest = {
      schema: "chariox.app.v2",
      appId: "com.chariox.todo",
      displayName: "Todo",
      version: "2.0.0",
      icon: "ui/icon.svg",
      publisher: { id: "com.chariox", name: "Chariox", keyId },
      runtime: { engine: "node", entry: "runtime/index.mjs" },
      requiredFeatures: ["node-v8"],
      capabilities: { network: [{ origin: "https://api.example.com", methods: ["GET"] }], externalFiles: ["user_selected"] },
    };
    writeFileSync(
      path.join(pkgsDir, "com.chariox.todo.chariox-app"),
      makeTar({
        "manifest.json": JSON.stringify(manifest),
        "ui/icon.svg": svg,
      }),
    );

    const nowMs = 1_800_000_000_000;
    const built = buildStoreCatalog({
      packagesDir: pkgsDir,
      outDir,
      keyFile: keyPath,
      trustFile: trustPath,
      nowMs,
      ttlMs: 60_000,
    });
    assert.equal(built.appCount, 1);
    assert.ok(built.signaturePath !== null);

    const catalogBytes = readFileSync(built.catalogPath);
    const sigBase64 = readFileSync(built.signaturePath!, "utf8").trim();
    const trusted = [{ publisher_id: "com.chariox", key_id: keyId, public_key_base64: publicKeyBase64 }];

    const verified = verifyStoreCatalog(catalogBytes, sigBase64, trusted, nowMs + 1_000);
    assert.equal(verified.schema, STORE_CATALOG_SCHEMA);
    const firstApp = verified.apps[0];
    assert.ok(firstApp !== undefined);
    assert.equal(firstApp.app_id, "com.chariox.todo");
    assert.ok(firstApp.access_summary.some(line => line.includes("api.example.com")));

    // Fail closed on tampered catalog, expired catalog, and untrusted publisher
    const tampered = Buffer.from(catalogBytes.toString("utf8").replace("Todo", "Evil"), "utf8");
    assert.throws(() => verifyStoreCatalog(tampered, sigBase64, trusted, nowMs + 1_000), /signature verification failed/);
    assert.throws(() => verifyStoreCatalog(catalogBytes, sigBase64, trusted, nowMs + 120_000), /expired/);
    assert.throws(() => verifyStoreCatalog(catalogBytes, sigBase64, [], nowMs + 1_000), /untrusted/);

    // HTTP server serves healthz, catalog, sig, ETag 304, package, and sandboxed icon; rejects traversal and POST
    const server = await startStoreServer({ dataDir: outDir });
    try {
      const health = await fetch(`${server.url}/healthz`);
      assert.equal(health.status, 200);

      const catRes = await fetch(`${server.url}/v1/catalog.json`);
      assert.equal(catRes.status, 200);
      const etag = catRes.headers.get("etag");
      assert.ok(etag !== null);

      const cat304 = await fetch(`${server.url}/v1/catalog.json`, { headers: { "if-none-match": etag! } });
      assert.equal(cat304.status, 304);

      const pkgRes = await fetch(`${server.url}${firstApp.package_url}`);
      assert.equal(pkgRes.status, 200);
      assert.equal((await pkgRes.arrayBuffer()).byteLength, firstApp.package_bytes);

      const iconRes = await fetch(`${server.url}${firstApp.icon_url ?? ""}`);
      assert.equal(iconRes.status, 200);
      assert.equal(iconRes.headers.get("content-security-policy"), "default-src 'none'; sandbox");

      const traversal = await fetch(`${server.url}/v1/packages/../../etc/passwd`);
      assert.equal(traversal.status, 404);

      const postRes = await fetch(`${server.url}/v1/catalog.json`, { method: "POST" });
      assert.equal(postRes.status, 405);
    } finally {
      await server.close();
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("supports unsigned mac-sign staging and rejects active SVG icons", () => {
  const root = mkdtempSync(path.join(tmpdir(), "chariox-store-macsign-"));
  try {
    const pkgsDir = path.join(root, "packages");
    const outDir = path.join(root, "out");
    mkdirSync(pkgsDir, { recursive: true });

    writeFileSync(
      path.join(pkgsDir, "com.chariox.docs.chariox-app"),
      makeTar({
        "manifest.json": JSON.stringify({
          schema: "chariox.app.v2",
          appId: "com.chariox.docs",
          displayName: "Documents",
          version: "2.0.0",
          publisher: { id: "com.chariox", name: "Chariox", keyId: "prod-2026" },
          runtime: { engine: "wasm", component: "runtime/app.wasm" },
        }),
      }),
    );

    const staged = buildStoreCatalog({
      packagesDir: pkgsDir,
      outDir,
      unsignedForMacSign: true,
      publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-2026" },
    });
    assert.equal(staged.signaturePath, null);
    assert.ok(staged.signRequestPath !== null);
    assert.ok(staged.sha256SumsPath !== null);
    assert.ok(readFileSync(staged.signRequestPath!, "utf8").includes("Mac Signing Steps"));

    assert.throws(
      () => validateSvgIcon(Buffer.from("<svg><script>alert(1)</script></svg>")),
      /disallowed active/,
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("summarizeManifestAccess names capabilities.tcp and capabilities.deviceCamera accurately", () => {
  assert.deepEqual(
    summarizeManifestAccess({
      appId: "com.chariox.mail",
      version: "0.1.4",
      capabilities: {
        tcp: {
          allowedPorts: [143, 443, 465, 587, 993, 2525],
          allowDynamicHosts: true,
          requireTls: true,
          allowStartTls: true,
        },
      },
    }),
    [
      "Isolated App data stored on the chosen machine",
      "Connects to any server (ports 143, 443, 465, 587, 993, 2525)",
    ],
  );
  assert.deepEqual(
    summarizeManifestAccess({
      appId: "com.chariox.calendar",
      version: "0.1.0",
      capabilities: {
        tcp: {
          allowedPorts: [443],
          allowDynamicHosts: true,
          requireTls: true,
        },
      },
    }),
    [
      "Isolated App data stored on the chosen machine",
      "Connects to any server (port 443)",
    ],
  );
  assert.deepEqual(
    summarizeManifestAccess({
      appId: "com.example.tcp-disabled",
      version: "1.0.0",
      capabilities: {
        tcp: {
          allowedPorts: [8443, 443],
          allowDynamicHosts: false,
        },
      },
    }),
    ["Isolated App data stored on the chosen machine"],
  );
  assert.deepEqual(
    summarizeManifestAccess({
      appId: "com.example.tcp-srv",
      version: "1.0.0",
      capabilities: {
        tcp: {
          allowedPorts: [443],
          allowDynamicHosts: false,
          dnsSrvPrefixes: ["_imaps._tcp"],
        },
      },
    }),
    [
      "Isolated App data stored on the chosen machine",
      "Looks up DNS SRV records (_imaps._tcp)",
    ],
  );
  assert.deepEqual(
    summarizeManifestAccess({
      appId: "com.chariox.camera",
      version: "0.1.1",
      capabilities: {
        deviceCamera: true,
      },
    }),
    [
      "Isolated App data stored on the chosen machine",
      "Use this machine's camera",
    ],
  );
});

test("row 1765: an App that can reach the internet must say what its actions do, and the reviewer is asked about each group", () => {
  const root = mkdtempSync(path.join(tmpdir(), "chariox-store-actions-"));
  try {
    const packagesDir = path.join(root, "packages");
    mkdirSync(packagesDir);
    const build = (more: Record<string, unknown>, tools = ["send", "list"], uiActions: unknown[] = []) => {
      const manifest = {
        appId: "com.example.chat",
        version: "1.0.0",
        publisher: { id: "com.example", keyId: "k1" },
        runtime: { engine: "node" },
        tools: "schemas/tools.json",
        ...more,
      };
      writeFileSync(
        path.join(packagesDir, "chat.chariox-app"),
        makeTar({
          "manifest.json": JSON.stringify(manifest),
          "schemas/tools.json": JSON.stringify({ tools: tools.map(name => ({ name })) }),
          "schemas/ui-actions.json": JSON.stringify({ uiActions }),
        }),
      );
      const staged = buildStoreCatalog({
        packagesDir,
        outDir: path.join(root, "out"),
        unsignedForMacSign: true,
        publisher: { id: "com.example", name: "Example", key_id: "k1" },
      });
      return readFileSync(staged.signRequestPath!, "utf8");
    };
    const waysOut = [
      { network: [{ origin: "https://api.example.com" }] },
      { tcp: { allowedPorts: [993] } },
      { connections: [{ generator: "com.example" }] },
      { workspace: { credential: "github" } },
    ];
    for (const capabilities of waysOut) {
      assert.throws(() => build({ capabilities }), /com\.example\.chat 1\.0\.0 can reach the internet .*Add "agentActions" to app\.json/s);
    }
    assert.doesNotMatch(build({ capabilities: { externalFiles: ["read"] } }), /Questions before signing/);
    assert.doesNotMatch(build({ capabilities: waysOut[0] }, ["view_state"]), /Questions before signing/);
    const uiActions = "schemas/ui-actions.json";
    assert.doesNotMatch(build({ capabilities: waysOut[0], uiActions }, ["view_state"]), /Questions before signing/);
    assert.throws(() => build({ capabilities: waysOut[0], uiActions }, [], [{ name: "send" }]), /Add "agentActions"/);

    const agentActions = [
      { id: "read", name: "Read messages", does: "read", labels: ["private"], actions: ["list"] },
      { id: "send", name: "Send messages", does: "change", labels: ["reaches_people"], actions: ["send"] },
    ];
    const request = build({ capabilities: waysOut[0], agentActions });
    assert.match(request, /### `com\.example\.chat` v1\.0\.0\n- \[ \] "Read messages" \(`list`\) says: only reads; shows private things\. Is this all it does\?/);
    assert.match(request, /- \[ \] "Send messages" \(`send`\) says: changes something; someone else receives or sees it\. Is this all it does\?/);
    assert.ok(request.indexOf("Questions before signing") < request.indexOf("Mac Signing Steps"));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
