import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises"
import { createServer } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"

import { isKernelEndpointReachable } from "./kernel-endpoint.js"
import { loadLocalKernelPresences, localKernelEndpoint } from "./local-kernel-presence.js"
import { readPublicationPackageMetadata } from "./publication-deployment-api.js"
import { mixHex } from "./theme-color-utils.js"

const automationModuleUrl = new URL("./cli-automation.js", import.meta.url).href

test("readPublicationPackageMetadata rejects null metadata and symlinked deployment_contract escaping package root", async () => {
  const outer = await mkdtemp(join(tmpdir(), "chariox-cli-w4-pub-"))
  try {
    const pkgDir = join(outer, "pkg")
    await mkdir(pkgDir)

    const outsideSecret = join(outer, "outside-secret.json")
    await writeFile(outsideSecret, JSON.stringify({ secret: "TOP_SECRET_OUTSIDE_ROOT" }))
    await symlink(outsideSecret, join(pkgDir, "deployment-contract.json"))
    await writeFile(join(pkgDir, "publication.json"), JSON.stringify({
      schema_version: 1,
      package_version: 4,
      publication_id: "pub-1",
      workflow_id: "wf-1",
      deployment_contract: { path: "deployment-contract.json", schema_version: 1 },
      hooks: [{ id: "h1", endpoint_id: "ep-1", transport: "human_http" }],
    }))

    await assert.rejects(
      () => readPublicationPackageMetadata(pkgDir),
      /deployment contract path must stay inside the package root/,
    )

    const nullPkgDir = join(outer, "null-pkg")
    await mkdir(nullPkgDir)
    await writeFile(join(nullPkgDir, "publication.json"), "null")
    await assert.rejects(
      () => readPublicationPackageMetadata(nullPkgDir),
      /publication package metadata must be a JSON object/,
    )
  } finally {
    await rm(outer, { recursive: true, force: true })
  }
})

test("cli-automation server rejects null/array JSON payloads cleanly without crashing and stays alive for valid requests", async () => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cli-w4-auto-"))
  const socketPath = join(dir, "auto.sock")
  try {
    const script = `
      import assert from "node:assert/strict";
      import { createConnection } from "node:net";
      import { startCliAutomationServer, stopCliAutomationServer } from ${JSON.stringify(automationModuleUrl)};

      const socketPath = ${JSON.stringify(socketPath)};
      const server = await startCliAutomationServer({
        socketPath,
        handleRequest: async (req) => req.action === "ping" ? "pong" : null,
        formatError: (e) => e instanceof Error ? e.message : String(e),
      });
      try {
        const lines = await new Promise((resolve, reject) => {
          const client = createConnection(socketPath);
          let buf = "";
          const out = [];
          client.setEncoding("utf8");
          client.on("error", reject);
          client.on("connect", () => {
            client.write('null\\n[]\\n{"id":1,"action":"ping"}\\n');
          });
          client.on("data", (chunk) => {
            buf += chunk;
            while (buf.includes("\\n")) {
              const i = buf.indexOf("\\n");
              const line = buf.slice(0, i).trim();
              buf = buf.slice(i + 1);
              if (line) out.push(JSON.parse(line));
              if (out.length === 3) {
                client.end();
                resolve(out);
              }
            }
          });
        });
        assert.equal(lines[0].ok, false);
        assert.match(lines[0].error, /must be a JSON object/);
        assert.equal(lines[1].ok, false);
        assert.match(lines[1].error, /must be a JSON object/);
        assert.deepEqual(lines[2], { id: 1, ok: true, data: "pong" });
        console.log("AUTOMATION_OK");
      } finally {
        stopCliAutomationServer(server, socketPath);
      }
    `
    const run = spawnSync(process.execPath, ["--input-type=module", "-e", script], {
      encoding: "utf8",
      timeout: 5_000,
    })
    assert.equal(run.status, 0, run.stderr)
    assert.match(run.stdout, /AUTOMATION_OK/)
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})

test("local-kernel-presence avoids double-bracketing IPv6 hosts and rejects poisoned host strings", async () => {
  assert.equal(
    localKernelEndpoint({
      kernelId: "k1",
      machineId: "m1",
      host: "[::1]",
      port: 43121,
      heartbeatAtMs: 1,
    }),
    "ws://[::1]:43121/kernel",
  )

  const dir = await mkdtemp(join(tmpdir(), "chariox-cli-w4-presence-"))
  try {
    const now = 100_000
    await writeFile(join(dir, "poisoned.json"), JSON.stringify({
      schema_version: 1,
      kernel_id: "k-bad",
      machine_id: "m-bad",
      host: "127.0.0.1/evil",
      port: 43121,
      heartbeat_at_ms: now,
    }))
    const presences = loadLocalKernelPresences(dir, now + 100)
    assert.deepEqual(presences, [], "poisoned host containing path separator must be rejected")
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})

test("isKernelEndpointReachable detects live IPv6 loopback servers", async (t) => {
  const server = createServer()
  let listening = false
  try {
    await new Promise<void>((resolve, reject) => {
      server.once("error", reject)
      server.listen(0, "::1", () => resolve())
    })
    listening = true
  } catch {
    t.skip("IPv6 loopback ::1 unavailable in this environment")
    return
  }
  try {
    const addr = server.address()
    assert.ok(addr && typeof addr !== "string")
    const reachable = await isKernelEndpointReachable(`ws://[::1]:${addr.port}/kernel`)
    assert.equal(reachable, true, "live IPv6 loopback server must be detected as reachable")
  } finally {
    if (listening) {
      await new Promise<void>((resolve) => server.close(() => resolve()))
    }
  }
})

test("mixHex clamps out-of-range and NaN amounts to valid #rrggbb colors", () => {
  assert.equal(mixHex("#000000", "#ffffff", 1.5), "#ffffff")
  assert.equal(mixHex("#000000", "#ffffff", -0.5), "#000000")
  assert.equal(mixHex("#000000", "#ffffff", Number.NaN), "#000000")
  assert.equal(mixHex("#000000", "#ffffff", Number.POSITIVE_INFINITY), "#000000")
})
