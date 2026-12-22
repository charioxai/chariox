#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-08 / MP-11: unsigned generic .deb; no scripts, credentials or kernel service.
import { spawnSync } from "node:child_process"
import { copyFile, chmod, lstat, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { dirname, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { assertLinuxElfPortability } from "./lib/linux-elf-portability.mjs"

export async function packageSetupLinux(binary, output, version, arch = "amd64") {
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version ?? "")) throw new Error("public Setup version required")
  if (!["amd64", "arm64"].includes(arch)) throw new Error(`unsupported Debian package architecture: ${arch}`)
  const meta = await lstat(binary)
  if (!meta.isFile() || meta.isSymbolicLink()) throw new Error("regular unsigned Setup executable required")
  await assertLinuxElfPortability(binary, {
    platform: arch === "arm64" ? "linux-arm64" : "linux-x64",
    glibcFloor: process.env.CHARIOX_GLIBC_FLOOR || undefined,
    glibcxxFloor: process.env.CHARIOX_GLIBCXX_FLOOR || undefined,
    kind: "executable",
    label: "chariox-setup",
  })
  const scratch = await mkdtemp(join(tmpdir(), "chariox-setup-deb-"))
  try {
    await mkdir(join(scratch, "DEBIAN")); await mkdir(join(scratch, "usr/bin"), { recursive: true })
    await copyFile(binary, join(scratch, "usr/bin/chariox-setup")); await chmod(join(scratch, "usr/bin/chariox-setup"), 0o755)
    const doc = join(scratch, "usr/share/doc/chariox-setup"), root = fileURLToPath(new URL("../", import.meta.url))
    await mkdir(doc, { recursive: true })
    await copyFile(join(root, "LICENSE"), join(doc, "copyright")); await copyFile(join(root, "THIRD_PARTY_LICENSES.md"), join(doc, "THIRD_PARTY_LICENSES.md"))
    await writeFile(join(scratch, "DEBIAN/control"), `Package: chariox-setup\nVersion: ${version}\nArchitecture: ${arch}\nMaintainer: Chariox <support@chariox.com>\nDepends: python3, libc6 (>= 2.35)\nSection: utils\nPriority: optional\nDescription: Chariox per-user kernel setup\n Generic installer; run as the intended user to approve and set up a kernel.\n`)
    await mkdir(dirname(resolve(output)), { recursive: true })
    if (spawnSync("dpkg-deb", ["--root-owner-group", "--build", scratch, resolve(output)], { stdio: "ignore" }).status !== 0) throw new Error("unsigned Setup .deb packaging failed")
  } finally { await rm(scratch, { recursive: true, force: true }) }
}
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (process.argv.length !== 5 && process.argv.length !== 6) throw new Error("Setup executable, unsigned .deb, version and optional architecture required")
  await packageSetupLinux(...process.argv.slice(2))
}
