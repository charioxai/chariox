// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { spawn } from "node:child_process"
import { access, readdir, stat } from "node:fs/promises"
import path from "node:path"
import process from "node:process"
import { fileURLToPath } from "node:url"

import {
  rustBinaryPath,
  rustManifestPath,
} from "./rust-workspace.mjs"

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const repoRoot = path.resolve(__dirname, "..")

export async function rustBuildInputs(root = repoRoot) {
  const kernelDir = path.join(root, "apps/kernel")
  const claudeHookDir = path.join(root, "packages/claude-hook")
  const relayDir = path.join(root, "apps/relay")
  return [
    path.join(root, "Cargo.toml"),
    path.join(root, "Cargo.lock"),
    path.join(root, ".cargo/config.toml"),
    path.join(kernelDir, "Cargo.toml"),
    path.join(claudeHookDir, "Cargo.toml"),
    path.join(relayDir, "Cargo.toml"),
    ...await collectFiles(path.join(kernelDir, "src"), [".rs", ".md"]),
    ...await collectFiles(path.join(kernelDir, "speech"), [".c", ".cmake"]),
    ...await collectFiles(path.join(claudeHookDir, "src"), [".rs"]),
    ...await collectFiles(path.join(relayDir, "src"), [".rs"]),
  ]
}

/** On Linux the kernel contains every provider process in a cgroup of its
 * own, which systemd delegates to a transient scope; elsewhere it runs as is. */
export function delegatedCommand(binaryPath, args, { platform = process.platform, uid = process.getuid?.() } = {}) {
  if (platform !== "linux") return [binaryPath, args]
  return ["systemd-run", [...(uid === 0 ? [] : ["--user"]), "--scope", "--quiet", "-p", "Delegate=yes", binaryPath, ...args]]
}

export async function startRustBin(binaryName, { delegated = false } = {}) {
  const binaryPath = rustBinaryPath(repoRoot, binaryName)
  const inputs = await rustBuildInputs(repoRoot)
  const buildWithClaudeHook = binaryName === "chariox-kernel"
  const outputs = buildWithClaudeHook
    ? [binaryPath, rustBinaryPath(repoRoot, "chariox-claude-hook")]
    : [binaryPath]
  const cargoArgs = buildWithClaudeHook
    ? [
      "build",
      "--manifest-path",
      path.join(repoRoot, "Cargo.toml"),
      "-p",
      "chariox-kernel",
      "--bin",
      "chariox-kernel",
      "-p",
      "chariox-claude-hook",
      "--bin",
      "chariox-claude-hook",
    ]
    : ["build", "--manifest-path", rustManifestPath(repoRoot, binaryName), "--bin", binaryName]

  if (await needsBuild(inputs, outputs)) {
    // stderr: stdout belongs to the command's own output, which agents parse.
    process.stderr.write(`Building ${binaryName} first: this takes about 5 minutes once; later runs start at once.\n`)
    await run("cargo", cargoArgs, repoRoot)
  }

  const [command, args] = delegated
    ? delegatedCommand(binaryPath, process.argv.slice(2))
    : [binaryPath, process.argv.slice(2)]
  const child = spawn(command, args, {
    cwd: repoRoot,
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

async function needsBuild(inputPaths, outputPaths) {
  for (const outputPath of outputPaths) {
    try {
      await access(outputPath)
    } catch {
      return true
    }
  }
  const newestInput = await newestModifiedTime(inputPaths)
  const oldestOutput = await oldestModifiedTime(outputPaths)
  return newestInput > oldestOutput
}

async function newestModifiedTime(paths) {
  let newest = 0
  for (const filePath of paths) {
    const { mtimeMs } = await stat(filePath)
    newest = Math.max(newest, mtimeMs)
  }
  return newest
}

async function oldestModifiedTime(paths) {
  let oldest = Number.POSITIVE_INFINITY
  for (const filePath of paths) {
    const { mtimeMs } = await stat(filePath)
    oldest = Math.min(oldest, mtimeMs)
  }
  return oldest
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
