// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-08 / MP-11: packaging cannot perform enrollment or install a service.
import assert from "node:assert/strict"
import test from "node:test"
import { spawnSync } from "node:child_process"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createMinimalLinuxElfFixture } from "./lib/linux-elf-fixture.mjs"
import { packageSetupLinux } from "./package-chariox-setup-linux.mjs"
test("MP-07/MP-11 unsigned Linux package contains only generic executable and public metadata", async t => {
  const dir = await mkdtemp(join(process.env.CHARIOX_BYOM_TEST_STATE ?? tmpdir(), "setup-deb-test-")); t.after(() => rm(dir, { recursive: true, force: true }))
  const binary = join(dir, "setup"), arm64Binary = join(dir, "setup-arm64"), output = join(dir, "setup.deb")
  await writeFile(binary, createMinimalLinuxElfFixture("linux-x64", "executable", "synthetic generic executable"), { mode: 0o755 })
  await writeFile(arm64Binary, createMinimalLinuxElfFixture("linux-arm64", "executable", "synthetic generic arm64 executable"), { mode: 0o755 })
  await packageSetupLinux(binary, output, "0.3.0")
  assert.equal(spawnSync("dpkg-deb", ["--extract", output, join(dir, "extracted")]).status, 0)
  assert.deepEqual(await readFile(join(dir, "extracted/usr/bin/chariox-setup")), await readFile(binary))
  for (const [name, source] of [["copyright", "LICENSE"], ["THIRD_PARTY_LICENSES.md", "THIRD_PARTY_LICENSES.md"]])
    assert.deepEqual(await readFile(join(dir, "extracted/usr/share/doc/chariox-setup", name)), await readFile(new URL(`../${source}`, import.meta.url)))
  const control = spawnSync("dpkg-deb", ["--ctrl-tarfile", output])
  const names = spawnSync("tar", ["-tf", "-"], { input: control.stdout, encoding: "utf8" }).stdout.trim().split("\n")
  assert.deepEqual(names.sort(), ["./", "./control"])
  assert.equal(spawnSync("dpkg-deb", ["--field", output, "Architecture"], { encoding: "utf8" }).stdout.trim(), "amd64")
  const arm64Output = join(dir, "setup-arm64.deb")
  await packageSetupLinux(arm64Binary, arm64Output, "0.3.0", "arm64")
  assert.equal(spawnSync("dpkg-deb", ["--field", arm64Output, "Architecture"], { encoding: "utf8" }).stdout.trim(), "arm64")
  await assert.rejects(packageSetupLinux(binary, output, "0.3.0", "mips64"), /architecture/)
  await assert.rejects(packageSetupLinux(binary, output, "0.3.0\nmalformed"), /version/)
})
