// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Builds the small native POSIX openat(2) dev-folder reader shipped inside `apps/desktop/dist/`.
// On Linux, Desktop also has a pure-Node `/proc/self/fd/<dirFd>/<name>` fallback if no C compiler is present;
// on macOS, the native binary is required and compiled with `cc`.
import { execFileSync } from "node:child_process"
import { chmodSync, copyFileSync, mkdirSync } from "node:fs"
import { dirname, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"

const desktopRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..")
const srcPath = join(desktopRoot, "native", "openat-pack.c")
const distDir = join(desktopRoot, "dist")
const outPath = join(distDir, "chariox-openat-pack")

mkdirSync(distDir, { recursive: true })
copyFileSync(join(desktopRoot, "src", "electron-preload.cjs"), join(distDir, "electron-preload.cjs"))

const compiler = process.env.CC || "cc"
try {
  execFileSync(compiler, ["-O2", "-std=c11", "-Wall", "-Wextra", "-Werror", "-o", outPath, srcPath], {
    stdio: "inherit",
  })
  chmodSync(outPath, 0o755)
} catch (error) {
  if (process.platform === "linux") {
    // Linux runtime natively supports descriptor-bound `/proc/self/fd/<dirFd>/<name>` inside Node.
    console.warn(`[desktop] Skipping optional native openat-pack binary on Linux (${error instanceof Error ? error.message : String(error)}); using native /proc/self/fd reader.`)
    process.exit(0)
  }
  throw error
}
