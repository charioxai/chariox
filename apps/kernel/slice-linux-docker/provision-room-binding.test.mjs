import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const provisioner = fileURLToPath(new URL("./provision-linux-docker-slice.sh", import.meta.url));
const prefix = "CHARIOX_ROOM_ENVIRONMENT_";

// The first run also checks that a reused slice starts its runtime with the
// current disk reserve and is never recreated.
test("runtime startup passes the supplied Room binding and the current disk reserve across docker exec without inventing a binding", async () => {
  const root = await mkdtemp(join(tmpdir(), "chariox-room-binding-"));
  try {
    // Docker is the external boundary. The production provisioner runs intact.
    await writeFile(join(root, "docker"), `#!/usr/bin/env node
const { appendFileSync } = require("node:fs");
const args = process.argv.slice(2);
if (args[0] === "create") { appendFileSync(process.env.CHARIOX_TEST_DOCKER_LOG, JSON.stringify(args) + "\\n"); process.exit(0); }
if (args[0] === "info") { console.log("engine-fixture"); process.exit(0); }
if (args[0] === "container") process.exit(0);
if (args[0] === "inspect" && !args.includes("--format") && !args.includes("-f")) {
  console.log(JSON.stringify([{
    Id: "a".repeat(64), Image: "fixture-image", Created: "fixture-created",
    State: { Running: true, Paused: false, Restarting: false, Status: "running", Pid: 123, StartedAt: "fixture-started", FinishedAt: "" },
    HostConfig: { PidMode: "" }, Config: { Env: ["HOME=/home/slice"], Labels: {
      "io.chariox.slice.id": process.env.CHARIOX_SLICE_ID,
      "io.chariox.slice.owner-kernel-id": process.env.CHARIOX_SLICE_OWNER_KERNEL_ID,
      "io.chariox.slice.owner-machine-id": process.env.CHARIOX_SLICE_OWNER_MACHINE_ID,
    } },
  }]));
  process.exit(0);
}
if (args[0] === "inspect") {
  const format = args[args.indexOf("--format") + 1] ?? "";
  console.log(format.includes("HostConfig.Ulimits") ? "8192:8192" : "true");
  process.exit(0);
}
if (args[0] === "exec" && args.at(-2) === "id" && args.at(-1) === "-u") { console.log("1001"); process.exit(0); }
if (args[0] === "run" && args.includes("nsenter")) process.exit(0);
if (args[0] === "exec" && args.includes("python3")) {
  console.log(JSON.stringify({ disposition: "clear", profileProcessCount: 0 }));
  process.exit(0);
}
if (args[0] === "exec" && args.includes("df")) {
  console.log("Filesystem 1M-blocks Used Available Use% Mounted\\nfixture 10000 1 9999 1% /home/slice");
  process.exit(0);
}
if (args[0] === "exec" && args.includes("rm") && args.includes("/tmp/chariox-slice-state/cloud-relay-config.json")) {
  process.exit(0);
}
if (args[0] === "exec" && args.at(-1) === "/opt/chariox-slice/start-runtime.sh") {
  appendFileSync(process.env.CHARIOX_TEST_DOCKER_LOG, JSON.stringify(args) + "\\n");
  process.exit(0);
}
process.exit(0);
`, { mode: 0o700 });
    const log = join(root, "docker.jsonl");
    const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
      !name.startsWith(prefix) && !name.startsWith("CHARIOX_SLICE_")));
    const bindings = [
      { HOME_KERNEL_ID: "home", HOME_PUBLIC_KEY: "public-key-fixture", SESSION_ID: "room-1", SLICE_ID: "slice-1" },
      {},
      { SESSION_ID: "" },
    ];
    for (const [index, binding] of bindings.entries()) {
      const result = spawnSync("bash", [provisioner, "start-runtime"], {
        encoding: "utf8", timeout: 300_000,
        env: { ...environment, PATH: `${root}:${environment.PATH}`,
          TMPDIR: root, CHARIOX_TEST_DOCKER_LOG: log,
          CHARIOX_SLICE_NAME: "chariox-binding-fixture",
          CHARIOX_SLICE_ID: "slice-fixture",
          CHARIOX_SLICE_OWNER_KERNEL_ID: "kernel-fixture",
          CHARIOX_SLICE_OWNER_MACHINE_ID: "machine-fixture",
          ...(index === 0 ? { CHARIOX_SLICE_MIN_FREE_MB: "777" } : {}),
          ...Object.fromEntries(Object.entries(binding).map(([key, value]) => [prefix + key, value])),
        },
      });
      assert.equal(result.status, 0, result.stderr);
    }
    const calls = (await readFile(log, "utf8")).trim().split("\n").map(JSON.parse);
    assert.equal(calls.length, bindings.length, "a reused slice must start its runtime and never be recreated");
    assert.ok(calls[0].includes("CHARIOX_SLICE_MIN_FREE_MB=777"), `runtime reserve missing from ${calls[0].join(" ")}`);
    for (const [index, args] of calls.entries()) {
      const received = args.filter(value => value.startsWith(prefix));
      assert.deepEqual(received.sort(), Object.entries(bindings[index])
        .map(([key, value]) => `${prefix}${key}=${value}`).sort());
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
