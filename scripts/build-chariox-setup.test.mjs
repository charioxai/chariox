// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-11: capture the generated entry, then execute real Setup argument admission.
import assert from "node:assert/strict"
import { execFile } from "node:child_process"
import { mkdtemp, mkdir, writeFile, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { dirname, join, resolve } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"
import { promisify } from "node:util"
const execute = promisify(execFile)

test("MP-07 / MP-11 generated Setup entry retains the actionable failure without a stack trace", async t => {
  const root = await mkdtemp(join(tmpdir(), "setup-entry-test-"))
  t.after(() => rm(root, {recursive: true, force: true}))
  const bin = join(root, "bin"), output = join(root, "output")
  await mkdir(bin)
  // Capture only the compiler input. Setup itself and its thrown diagnostic are real.
  await writeFile(join(bin, "bun"), '#!/bin/sh\nentry="$4"\nfor arg do output=$arg; done\ncp "$entry" "$output"\n', {mode: 0o755})
  await execute(process.execPath, [resolve("scripts/build-chariox-setup.mjs"), "--version", "0.1.0", "--public-key", "a".repeat(64), "--target", "linux-x64", "--output", output], {env: {...process.env, PATH: `${bin}:${process.env.PATH}`}})
  const result = await execute(process.execPath, [join(output, "chariox-setup"), "--invalid-option"]).catch(error => error)
  assert.equal(result.code, 1)
  assert.equal(result.stdout, "")
  assert.equal(result.stderr, "Setup failed: invalid Setup arguments; enrollment codes belong on stdin\n")
  assert.doesNotMatch(result.stderr, /at runSetup|entry\.mjs/)
})

test("OSS boundary: Setup's default connected service is the kernel client's one default", async () => {
  const { defaultControlPlaneUrl } = await import("./lib/default-control-plane-url.mjs")
  const repository = resolve(dirname(fileURLToPath(import.meta.url)), "..")
  const { DEFAULT_CONTROL_PLANE_URL } = await import(join(repository, "packages/kernel-client/dist/default-control-plane.js"))
  assert.equal(await defaultControlPlaneUrl(repository), DEFAULT_CONTROL_PLANE_URL)
})

test("linux-x64 Setup compiles against Bun's baseline target so non-AVX2 processors can start it", async t => {
  const root = await mkdtemp(join(tmpdir(), "setup-target-test-"))
  t.after(() => rm(root, {recursive: true, force: true}))
  const bin = join(root, "bin")
  await mkdir(bin)
  const record = join(root, "args.txt")
  await writeFile(join(bin, "bun"), `#!/bin/sh\nprintf '%s\\n' "$@" > "${record}"\nfor arg do output=$arg; done\n: > "$output"\n`, {mode: 0o755})
  for (const [target, expected] of [
    ["linux-x64", "--target=bun-linux-x64-baseline"],
    ["linux-arm64", "--target=bun-linux-arm64"],
    ["darwin-arm64", "--target=bun-darwin-arm64"],
  ]) {
    const output = join(root, target)
    await execute(process.execPath, [resolve("scripts/build-chariox-setup.mjs"), "--version", "0.1.0", "--public-key", "a".repeat(64), "--target", target, "--output", output], {env: {...process.env, PATH: `${bin}:${process.env.PATH}`}})
    const { readFile } = await import("node:fs/promises")
    const args = (await readFile(record, "utf8")).trim().split("\n")
    assert.ok(args.includes(expected), `${target}: expected ${expected} in ${JSON.stringify(args)}`)
  }
})

test("row 2344: every Setup target pins its platform OpenCode 2 archive from the toolchain lockfile", async () => {
  const { providerArtifactsForTarget } = await import("./build-chariox-setup.mjs")
  const repository = resolve(dirname(fileURLToPath(import.meta.url)), "..")
  const expectedPackages = {
    "linux-x64": "@opencode/cli-linux-x64-baseline",
    "linux-arm64": "@opencode/cli-linux-arm64",
    "darwin-arm64": "@opencode/cli-darwin-arm64",
  }
  for (const [target, pkg] of Object.entries(expectedPackages)) {
    const artifacts = await providerArtifactsForTarget(repository, target)
    assert.ok(artifacts.opencode, `${target}: missing pinned opencode artifact`)
    assert.ok(Number(artifacts.opencode.version.split(".")[0]) >= 2, `${target}: expected OpenCode >= 2, got ${artifacts.opencode.version}`)
    assert.ok(artifacts.opencode.url.includes(pkg), `${target}: expected ${pkg} in ${artifacts.opencode.url}`)
    assert.match(artifacts.opencode.integrity, /^sha512-/)
    if (target === "linux-x64") {
      assert.ok(artifacts.claude && artifacts.codex, "linux-x64 retains Claude and Codex pins")
    } else {
      assert.equal(artifacts.claude, undefined)
      assert.equal(artifacts.codex, undefined)
    }
  }
})
