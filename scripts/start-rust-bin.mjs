// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { spawn } from "node:child_process"
import { access, readdir, stat, utimes } from "node:fs/promises"
import path from "node:path"
import process from "node:process"
import { fileURLToPath } from "node:url"

import {
  rustBinaryPath,
  rustManifestPath,
} from "./rust-workspace.mjs"

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const repoRoot = path.resolve(__dirname, "..")

export async function rustBuildInputs(binaryName = "chariox-kernel", root = repoRoot) {
  const rootInputs = [
    path.join(root, "Cargo.toml"),
    path.join(root, "Cargo.lock"),
    path.join(root, ".cargo/config.toml"),
  ]
  const kernelDir = path.join(root, "apps/kernel")
  const claudeHookDir = path.join(root, "packages/claude-hook")
  const relayDir = path.join(root, "apps/relay")

  if (binaryName === "chariox-claude-hook") {
    return [
      ...rootInputs,
      path.join(claudeHookDir, "Cargo.toml"),
      ...await collectFiles(path.join(claudeHookDir, "src"), [".rs"]),
    ]
  }
  const relayInputs = [
    path.join(relayDir, "Cargo.toml"),
    ...await collectFiles(path.join(relayDir, "src"), [".rs"]),
  ]
  if (binaryName === "chariox-relay") {
    return [
      ...rootInputs,
      ...relayInputs,
    ]
  }
  const kernelInputs = [
    ...rootInputs,
    path.join(kernelDir, "Cargo.toml"),
    ...relayInputs,
    ...await collectFiles(path.join(kernelDir, "src"), [".rs", ".md"]),
    ...await collectFiles(path.join(kernelDir, "speech"), [".c", ".cmake"]),
  ]
  if (binaryName === "chariox-kernel") {
    return [
      ...kernelInputs,
      path.join(claudeHookDir, "Cargo.toml"),
      ...await collectFiles(path.join(claudeHookDir, "src"), [".rs"]),
    ]
  }
  return kernelInputs
}

/** On Linux the kernel contains every provider process in a cgroup of its
 * own, which systemd delegates to a transient scope; elsewhere it runs as is. */
export function delegatedCommand(binaryPath, args, { platform = process.platform, uid = process.getuid?.() } = {}) {
  if (platform !== "linux") return [binaryPath, args]
  return ["systemd-run", [...(uid === 0 ? [] : ["--user"]), "--scope", "--quiet", "-p", "Delegate=yes", binaryPath, ...args]]
}

export async function startRustBin(binaryName, { delegated = false, root = repoRoot } = {}) {
  const binaryPath = rustBinaryPath(root, binaryName)
  const buildWithClaudeHook = binaryName === "chariox-kernel"
  const targets = buildWithClaudeHook
    ? [
      [binaryPath, await rustBuildInputs("chariox-kernel", root)],
      [rustBinaryPath(root, "chariox-claude-hook"), await rustBuildInputs("chariox-claude-hook", root)],
    ]
    : [[binaryPath, await rustBuildInputs(binaryName, root)]]
  const cargoArgs = buildWithClaudeHook
    ? [
      "build",
      "--manifest-path",
      path.join(root, "Cargo.toml"),
      "-p",
      "chariox-kernel",
      "--bin",
      "chariox-kernel",
      "-p",
      "chariox-claude-hook",
      "--bin",
      "chariox-claude-hook",
    ]
    : ["build", "--manifest-path", rustManifestPath(root, binaryName), "--bin", binaryName]

  let shouldBuild = false
  for (const [outputPath, inputPaths] of targets) {
    if (await needsBuild(inputPaths, outputPath)) {
      shouldBuild = true
      break
    }
  }

  if (shouldBuild) {
    const buildStartedAt = new Date()
    // stderr: stdout belongs to the command's own output, which agents parse.
    process.stderr.write(`Building ${binaryName} first: this takes about 5 minutes once; later runs start at once.\n`)
    await run("cargo", cargoArgs, root)
    // Cargo leaves unchanged binaries at their prior mtime when an unrelated workspace
    // manifest/lockfile edit triggered the check; stamp with buildStartedAt so the next start
    // does not re-enter cargo while any source saved during the build still triggers a rebuild.
    for (const [outputPath] of targets) {
      try {
        const outputStat = await stat(outputPath)
        if (outputStat.mtimeMs < buildStartedAt.getTime()) {
          await utimes(outputPath, buildStartedAt, buildStartedAt)
        }
      } catch {
        // Missing binary will fail at spawn below.
      }
    }
  }

  const [command, args] = delegated
    ? delegatedCommand(binaryPath, process.argv.slice(2))
    : [binaryPath, process.argv.slice(2)]
  const child = spawn(command, args, {
    cwd: root,
    stdio: "inherit",
    env: process.env,
  })

  child.on("exit", (code, signal) => {
    if (signal) {
      process.kill(process.pid, signal)
      return
    }
    process.exit(code ?? 1)
  })
}

async function needsBuild(inputPaths, outputPath) {
  let outputStat
  try {
    await access(outputPath)
    outputStat = await stat(outputPath)
  } catch {
    return true
  }
  const newestInput = await newestModifiedTime(inputPaths)
  return newestInput > outputStat.mtimeMs
}

async function newestModifiedTime(paths) {
  let newest = 0
  for (const filePath of paths) {
    const { mtimeMs } = await stat(filePath)
    newest = Math.max(newest, mtimeMs)
  }
  return newest
}

async function collectFiles(root, extensions) {
  const files = []
  for (const entry of await readdir(root, { withFileTypes: true })) {
    const fullPath = path.join(root, entry.name)
    if (entry.isDirectory()) {
      files.push(...await collectFiles(fullPath, extensions))
      continue
    }
    if (!entry.isFile()) {
      continue
    }
    if (!extensions.some((extension) => entry.name.endsWith(extension))) {
      continue
    }
    files.push(fullPath)
  }
  return files
}

async function run(command, args, cwd) {
  await new Promise((resolve, reject) => {
    const child = spawn(command, args, {
      cwd,
      env: process.env,
      stdio: "inherit",
    })
    child.on("exit", (code) => {
      if (code === 0) {
        resolve()
        return
      }
      reject(new Error(`${command} ${args.join(" ")} exited with code ${code ?? 1}`))
    })
    child.on("error", reject)
  })
}
