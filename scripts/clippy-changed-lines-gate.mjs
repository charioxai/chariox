#!/usr/bin/env node

import { spawn, spawnSync } from "node:child_process"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join, normalize } from "node:path"
import { pathToFileURL } from "node:url"
import { createInterface } from "node:readline"
import { isMainReference, requireCurrentOriginMain } from "./lib/ratchet.mjs"

function primarySpan(message) {
  return (message.spans ?? []).find((span) => span.is_primary) ?? null
}

export function warningFromCompilerEvent(event) {
  if (event?.reason !== "compiler-message" || event.message?.level !== "warning") return null
  const span = primarySpan(event.message)
  return {
    code: event.message.code?.code ?? "warning",
    column: span?.column_start ?? 0,
    // A split kernel crate reports apps/kernel/<crate>/../src/x.rs for the same file as before the split.
    file: span?.file_name ? normalize(span.file_name) : "<unknown>",
    line: span?.line_start ?? 0,
    message: event.message.message,
  }
}

export function warningIdentity(warning) {
  return JSON.stringify([warning.file, warning.code, warning.message])
}

export function findWarningRegressions(baseWarnings, headWarnings) {
  const remainingBaseline = new Map()
  for (const warning of baseWarnings) {
    const key = warningIdentity(warning)
    remainingBaseline.set(key, (remainingBaseline.get(key) ?? 0) + 1)
  }

  const regressions = []
  for (const warning of headWarnings) {
    const key = warningIdentity(warning)
    const remaining = remainingBaseline.get(key) ?? 0
    if (remaining > 0) {
      remainingBaseline.set(key, remaining - 1)
    } else {
      regressions.push(warning)
    }
  }
  return regressions
}

async function runClippy(cwd, targetDir, toolchain) {
  const child = spawn(
    "cargo",
    [
      "clippy",
      "--workspace",
      "--all-targets",
      "--all-features",
      "--message-format=json",
    ],
    {
      cwd,
      env: { ...process.env, CARGO_TARGET_DIR: targetDir, RUSTUP_TOOLCHAIN: toolchain },
      stdio: ["ignore", "pipe", "inherit"],
    },
  )

  const warnings = []
  let compilerError = false
  const lines = createInterface({ input: child.stdout })
  for await (const line of lines) {
    let event
    try {
      event = JSON.parse(line)
    } catch {
      continue
    }
    if (event?.reason === "compiler-message" && event.message?.level === "error") {
      compilerError = true
      process.stderr.write(event.message.rendered ?? `${event.message.message}\n`)
    }
    const warning = warningFromCompilerEvent(event)
    if (warning) warnings.push(warning)
  }

  const exitCode = await new Promise((resolve) => child.on("close", resolve))
  if (exitCode !== 0 || compilerError) {
    throw new Error(`Clippy could not analyze ${cwd} (exit ${exitCode ?? "unknown"}).`)
  }
  return warnings
}

function runGit(args, options = {}) {
  const result = spawnSync("git", args, { encoding: "utf8", ...options })
  if (result.status !== 0) {
    throw new Error(result.stderr || `git ${args.join(" ")} failed with exit ${result.status}`)
  }
  return result.stdout.trim()
}

export function parseCliArgs(argv) {
  let postMerge = false
  let explicitBase = ""
  for (const raw of argv) {
    const arg = raw.trim()
    if (!arg) continue
    if (arg === "--post-merge") {
      postMerge = true
    } else if (arg.startsWith("-")) {
      throw new Error(
        `Unknown option: ${arg}. Usage: node scripts/clippy-changed-lines-gate.mjs [--post-merge] [base]`,
      )
    } else if (!explicitBase) {
      explicitBase = arg
    } else {
      throw new Error(
        `Unexpected argument: ${arg}. Usage: node scripts/clippy-changed-lines-gate.mjs [--post-merge] [base]`,
      )
    }
  }
  return { postMerge, explicitBase }
}

export function clippyComparisonBase(explicitBase, env) {
  if (explicitBase?.trim()) return explicitBase.trim()
  if (env.GITHUB_BASE_REF) return `origin/${env.GITHUB_BASE_REF}`
  return !env.GITHUB_EVENT_NAME || env.GITHUB_EVENT_NAME === "workflow_dispatch" ? "origin/main" : "HEAD^"
}

function resolvePostMergeBaseline(repositoryRoot, explicitBase) {
  let headCommit
  try {
    headCommit = requireCurrentOriginMain(repositoryRoot, "HEAD")
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error)
    throw new Error(`--post-merge requires HEAD to match current origin/main: ${detail}`)
  }
  const baseLabel = explicitBase || "HEAD^"
  let baseCommit
  try {
    baseCommit = runGit(["rev-parse", "--verify", "--end-of-options", `${baseLabel}^{commit}`], {
      cwd: repositoryRoot,
    })
  } catch {
    throw new Error(`Cannot resolve --post-merge baseline ${baseLabel} in ${repositoryRoot}.`)
  }
  const ancestorCheck = spawnSync("git", ["merge-base", "--is-ancestor", baseCommit, headCommit], {
    cwd: repositoryRoot,
    encoding: "utf8",
  })
  if (baseCommit === headCommit || ancestorCheck.status !== 0) {
    throw new Error(
      `--post-merge baseline ${baseLabel} (${baseCommit.slice(0, 12)}) must be a strict ancestor of HEAD (${headCommit.slice(0, 12)}).`,
    )
  }
  return { baseLabel, baseCommit }
}

async function main() {
  const { postMerge, explicitBase } = parseCliArgs(process.argv.slice(2))
  const repositoryRoot = runGit(["rev-parse", "--show-toplevel"])
  let base
  let baseCommit
  if (postMerge) {
    const resolved = resolvePostMergeBaseline(repositoryRoot, explicitBase)
    base = resolved.baseLabel
    baseCommit = resolved.baseCommit
  } else {
    base = clippyComparisonBase(explicitBase, process.env)
    baseCommit = isMainReference(base) || !process.env.GITHUB_EVENT_NAME
      ? requireCurrentOriginMain(repositoryRoot, base)
      : base
  }
  const cards = spawnSync(process.execPath, ["scripts/checks/run.mjs", "--only", "runtime-card-registry"], {
    cwd: repositoryRoot, stdio: "inherit", env: { ...process.env, CHARIOX_BOUNDARY_BASE: baseCommit },
  })
  if (cards.status !== 0) throw new Error("Kernel card registry check failed")
  // The baseline checkout may carry an older pin; compare both with HEAD's compiler.
  const active = spawnSync("rustup", ["show", "active-toolchain"], {
    cwd: repositoryRoot, encoding: "utf8",
  })
  if (active.status !== 0) throw new Error(active.stderr || "Cannot resolve the Clippy toolchain")
  const toolchain = active.stdout.trim().split(/\s+/)[0]
  if (!toolchain) throw new Error("rustup returned no active toolchain")
  const targetDir = process.env.CARGO_TARGET_DIR || join(repositoryRoot, "target")
  const temporaryRoot = await mkdtemp(join(tmpdir(), "chariox-clippy-base-"))
  const baseWorktree = join(temporaryRoot, "checkout")

  let baseAdded = false
  try {
    const headWarnings = await runClippy(repositoryRoot, targetDir, toolchain)
    runGit(["worktree", "add", "--detach", "--quiet", baseWorktree, baseCommit], {
      cwd: repositoryRoot,
    })
    baseAdded = true
    const baseWarnings = await runClippy(baseWorktree, targetDir, toolchain)
    const regressions = findWarningRegressions(baseWarnings, headWarnings)

    if (regressions.length > 0) {
      console.error(`Clippy found ${regressions.length} warning regression(s) relative to ${base}:`)
      for (const diagnostic of regressions) {
        console.error(
          `${diagnostic.file}:${diagnostic.line}:${diagnostic.column}: ${diagnostic.code}: ${diagnostic.message}`,
        )
      }
      process.exitCode = 1
      return
    }

    console.log(
      `Clippy compared all workspace diagnostics with ${base} using ${toolchain}; no warning regressions found.`,
    )
  } finally {
    if (baseAdded) {
      const removal = spawnSync("git", ["worktree", "remove", "--force", baseWorktree], {
        cwd: repositoryRoot,
        encoding: "utf8",
      })
      if (removal.status !== 0) process.stderr.write(removal.stderr)
    }
    await rm(temporaryRoot, { force: true, recursive: true })
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    await main()
  } catch (error) {
    console.error(error instanceof Error ? error.message : error)
    process.exitCode = 1
  }
}
