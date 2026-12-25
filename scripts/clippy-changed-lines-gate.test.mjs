import assert from "node:assert/strict"
import { execFileSync, spawnSync } from "node:child_process"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { delimiter, join } from "node:path"
import { fileURLToPath } from "node:url"
import test from "node:test"

import {
  clippyComparisonBase,
  findWarningRegressions,
  parseCliArgs,
  readGitRenames,
  warningFromCompilerEvent,
  warningIdentity,
} from "./clippy-changed-lines-gate.mjs"

test("final-head manual CI compares the complete branch, not just its last commit", () => {
  assert.equal(clippyComparisonBase(undefined, { GITHUB_EVENT_NAME: "workflow_dispatch" }), "origin/main")
  assert.equal(clippyComparisonBase(undefined, { GITHUB_BASE_REF: "release" }), "origin/release")
  assert.equal(clippyComparisonBase("reviewed-sha", { GITHUB_EVENT_NAME: "workflow_dispatch" }), "reviewed-sha")
  assert.equal(clippyComparisonBase(undefined, {}), "origin/main")
  assert.equal(clippyComparisonBase(undefined, { GITHUB_EVENT_NAME: "push" }), "HEAD^")
})

test("Clippy and lint reject stale origin/main and pass after fetching it", { skip: process.platform === "win32" }, (t) => {
  const root = mkdtempSync(join(tmpdir(), "main-baseline-"))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const origin = join(root, "origin")
  const checkout = join(root, "checkout")
  const bin = join(root, "bin")
  const invocations = join(root, "cargo-invocations")
  const git = (cwd, ...args) => execFileSync("git", [
    "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", ...args,
  ], { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim()

  git(root, "init", "-q", "-b", "main", origin)
  git(origin, "commit", "-q", "--allow-empty", "-m", "Initial main")
  git(root, "clone", "-q", origin, checkout)
  git(checkout, "switch", "-q", "-c", "topic")
  git(checkout, "commit", "-q", "--allow-empty", "-m", "Topic change")
  git(origin, "commit", "-q", "--allow-empty", "-m", "Advance main")

  // The gate runs the card-registry check from the repository root first; the fixture repo only needs it to pass.
  mkdirSync(join(checkout, "scripts", "checks"), { recursive: true })
  writeFileSync(join(checkout, "scripts", "checks", "run.mjs"), "process.exit(0)\n")

  mkdirSync(bin)
  writeFileSync(join(bin, "rustup"), '#!/bin/sh\nprintf "fixture-toolchain\\n"\n', { mode: 0o755 })
  writeFileSync(join(bin, "cargo"), '#!/bin/sh\ngit rev-parse HEAD >> "$CARGO_INVOCATIONS"\n', { mode: 0o755 })
  const env = {
    ...process.env,
    PATH: [bin, process.env.PATH].join(delimiter),
    CARGO_INVOCATIONS: invocations,
    CI: "",
    CHARIOX_BOUNDARY_BASE: "",
    GITHUB_EVENT_NAME: "",
    GITHUB_BASE_REF: "",
  }
  const run = (script, ...args) => spawnSync(process.execPath, [
    fileURLToPath(new URL(script, import.meta.url)), ...args,
  ], { cwd: checkout, env, encoding: "utf8", timeout: 15_000 })
  const commands = [
    ["./clippy-changed-lines-gate.mjs", "origin/main"],
    ["./checks/run.mjs", "--root", checkout, "--only", "commit-message-rules"],
  ]

  for (const [script, ...args] of commands) {
    const stale = run(script, ...args)
    assert.equal(stale.status, 1, stale.stderr || stale.stdout)
    assert.match(stale.stderr, /origin\/main.*stale/i)
    assert.match(stale.stderr, /git fetch origin main/)
  }
  assert.equal(existsSync(invocations), false, "Clippy should stop before invoking Cargo")

  git(checkout, "fetch", "-q", "origin", "main")
  const staleLocalBranch = run("./clippy-changed-lines-gate.mjs", "main")
  assert.equal(staleLocalBranch.status, 1, staleLocalBranch.stderr || staleLocalBranch.stdout)
  assert.match(staleLocalBranch.stderr, /main is stale.*git fetch origin main/)
  assert.equal(existsSync(invocations), false)

  for (const [script, ...args] of commands) {
    const current = run(script, ...args)
    assert.equal(current.status, 0, current.stderr || current.stdout)
  }
  assert.deepEqual(readFileSync(invocations, "utf8").trim().split("\n"), [
    git(checkout, "rev-parse", "HEAD"),
    git(origin, "rev-parse", "main"),
  ])
})

test("post-merge mode compares current main against the previous landing commit and refuses non-main or invalid bases", { skip: process.platform === "win32" }, (t) => {
  assert.deepEqual(parseCliArgs(["--post-merge"]), { postMerge: true, explicitBase: "" })
  assert.deepEqual(parseCliArgs(["--post-merge", "abc123"]), { postMerge: true, explicitBase: "abc123" })
  assert.deepEqual(parseCliArgs(["abc123", "--post-merge"]), { postMerge: true, explicitBase: "abc123" })
  assert.throws(() => parseCliArgs(["--unknown-flag"]), /Unknown option/)

  const root = mkdtempSync(join(tmpdir(), "post-merge-baseline-"))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const origin = join(root, "origin")
  const checkout = join(root, "checkout")
  const bin = join(root, "bin")
  const invocations = join(root, "cargo-invocations")
  const cardBases = join(root, "card-bases")
  const git = (cwd, ...args) => execFileSync("git", [
    "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", ...args,
  ], { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim()

  git(root, "init", "-q", "-b", "main", origin)
  git(origin, "commit", "-q", "--allow-empty", "-m", "Landing 12")
  const landing12 = git(origin, "rev-parse", "HEAD")
  git(origin, "commit", "-q", "--allow-empty", "-m", "Landing 13")
  const landing13 = git(origin, "rev-parse", "HEAD")

  git(root, "clone", "-q", origin, checkout)
  // Create a sibling commit not in main's ancestry.
  git(checkout, "checkout", "-q", "-b", "side", landing12)
  git(checkout, "commit", "-q", "--allow-empty", "-m", "Unmerged topic")
  const sideCommit = git(checkout, "rev-parse", "HEAD")
  git(checkout, "checkout", "-q", "main")

  mkdirSync(join(checkout, "scripts", "checks"), { recursive: true })
  writeFileSync(
    join(checkout, "scripts", "checks", "run.mjs"),
    'import { appendFileSync } from "node:fs"\nappendFileSync(process.env.CARD_BASES, `${process.env.CHARIOX_BOUNDARY_BASE ?? ""}\\n`)\n',
  )

  mkdirSync(bin)
  writeFileSync(join(bin, "rustup"), '#!/bin/sh\nprintf "fixture-toolchain\\n"\n', { mode: 0o755 })
  writeFileSync(join(bin, "cargo"), '#!/bin/sh\ngit rev-parse HEAD >> "$CARGO_INVOCATIONS"\n', { mode: 0o755 })
  const env = {
    ...process.env,
    PATH: [bin, process.env.PATH].join(delimiter),
    CARGO_INVOCATIONS: invocations,
    CARD_BASES: cardBases,
    CI: "",
    CHARIOX_BOUNDARY_BASE: "",
    GITHUB_EVENT_NAME: "",
    GITHUB_BASE_REF: "",
  }
  const run = (...args) => spawnSync(process.execPath, [
    fileURLToPath(new URL("./clippy-changed-lines-gate.mjs", import.meta.url)), ...args,
  ], { cwd: checkout, env, encoding: "utf8", timeout: 15_000 })

  // 1. Default --post-merge on current main compares HEAD (landing13) against HEAD^ (landing12).
  const defaultRun = run("--post-merge")
  assert.equal(defaultRun.status, 0, defaultRun.stderr || defaultRun.stdout)
  assert.deepEqual(readFileSync(invocations, "utf8").trim().split("\n"), [landing13, landing12])
  assert.deepEqual(readFileSync(cardBases, "utf8").trim().split("\n"), [landing12])

  // 2. Explicit previous landing commit works in --post-merge mode.
  rmSync(invocations, { force: true })
  rmSync(cardBases, { force: true })
  const explicitRun = run("--post-merge", landing12)
  assert.equal(explicitRun.status, 0, explicitRun.stderr || explicitRun.stdout)
  assert.deepEqual(readFileSync(invocations, "utf8").trim().split("\n"), [landing13, landing12])
  assert.deepEqual(readFileSync(cardBases, "utf8").trim().split("\n"), [landing12])

  // 3. Passing HEAD (empty diff) or a non-ancestor commit is rejected before invoking Cargo.
  rmSync(invocations, { force: true })
  const sameHead = run("--post-merge", landing13)
  assert.equal(sameHead.status, 1, sameHead.stderr || sameHead.stdout)
  assert.match(sameHead.stderr, /strict ancestor of HEAD/i)
  const nonAncestor = run("--post-merge", sideCommit)
  assert.equal(nonAncestor.status, 1, nonAncestor.stderr || nonAncestor.stdout)
  assert.match(nonAncestor.stderr, /strict ancestor of HEAD/i)
  assert.equal(existsSync(invocations), false, "Invalid --post-merge base must stop before invoking Cargo")

  // 4. Running --post-merge on a non-main branch (side) is rejected before invoking Cargo.
  git(checkout, "checkout", "-q", "side")
  const offMain = run("--post-merge", landing12)
  assert.equal(offMain.status, 1, offMain.stderr || offMain.stdout)
  assert.match(offMain.stderr, /--post-merge.*origin\/main|stale/i)
  assert.equal(existsSync(invocations), false, "Off-main --post-merge must stop before invoking Cargo")
})

function warning(file, line, code, message) {
  return { file, line, column: 1, code, message }
}

test("normalizes a compiler warning without tying identity to its line", () => {
  const diagnostic = warningFromCompilerEvent({
    reason: "compiler-message",
    message: {
      level: "warning",
      code: { code: "dead_code" },
      message: "function `unused` is never used",
      spans: [{ file_name: "src/lib.rs", line_start: 12, column_start: 4, is_primary: true }],
    },
  })

  assert.deepEqual(diagnostic, {
    ...warning("src/lib.rs", 12, "dead_code", "function `unused` is never used"),
    column: 4,
  })
  assert.equal(
    warningIdentity(diagnostic),
    warningIdentity(warning("src/lib.rs", 99, "dead_code", "function `unused` is never used")),
  )
})

test("names a file the same way when its crate's manifest sits in another directory", () => {
  // A split kernel crate keeps its sources in apps/kernel/src, so rustc reports them through its manifest directory.
  const moved = warningFromCompilerEvent({
    reason: "compiler-message",
    message: {
      level: "warning",
      code: { code: "clippy::manual_is_multiple_of" },
      message: "manual implementation of `.is_multiple_of()`",
      spans: [{
        file_name: "apps/kernel/display/../src/display_native/raster.rs",
        line_start: 7,
        column_start: 1,
        is_primary: true,
        text: [{ text: "    if width % 2 == 0 {" }],
      }],
    },
  })
  const before = warning("apps/kernel/src/display_native/raster.rs", 7, "clippy::manual_is_multiple_of", "manual implementation of `.is_multiple_of()`")

  assert.equal(moved.file, "apps/kernel/src/display_native/raster.rs")
  assert.equal(moved.sourceLine, "    if width % 2 == 0 {")
  assert.deepEqual(findWarningRegressions([before], [moved]), [])
})

test("detects a deletion-induced warning whose span is on an unchanged line", () => {
  const regression = warning("src/lib.rs", 4, "dead_code", "function `now_unused` is never used")
  assert.deepEqual(findWarningRegressions([], [regression]), [regression])
})

test("compares duplicate diagnostics as a multiset", () => {
  const existing = warning("src/lib.rs", 4, "dead_code", "function `unused` is never used")
  const duplicate = warning("src/lib.rs", 40, "dead_code", "function `unused` is never used")

  assert.deepEqual(findWarningRegressions([existing], [existing, duplicate]), [duplicate])
  assert.deepEqual(findWarningRegressions([existing], [duplicate]), [])
})

test("follows git renames only when lint, message, and source code line text all match", (t) => {
  const root = mkdtempSync(join(tmpdir(), "clippy-rename-map-"))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const git = (...args) => execFileSync("git", [
    "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", ...args,
  ], { cwd: root, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim()

  git("init", "-q", "-b", "main")
  mkdirSync(join(root, "apps/kernel/src"), { recursive: true })
  const movedBody = Array.from({ length: 20 }, (_, i) => `pub fn moved_fn_${i}() -> usize { ${i} }`).join("\n") + "\n"
  const copiedBody = Array.from({ length: 20 }, (_, i) => `pub fn copied_fn_${i}() -> usize { ${i} }`).join("\n") + "\n"
  writeFileSync(join(root, "apps/kernel/src/moved.rs"), movedBody)
  writeFileSync(join(root, "apps/kernel/src/copied.rs"), copiedBody)
  git("add", ".")
  git("commit", "-q", "-m", "base")
  const baseCommit = git("rev-parse", "HEAD")

  // Move moved.rs into another crate, and copy (do not move) copied.rs into another crate.
  mkdirSync(join(root, "apps/kernel/base/src"), { recursive: true })
  git("mv", "apps/kernel/src/moved.rs", "apps/kernel/base/src/moved.rs")
  writeFileSync(join(root, "apps/kernel/base/src/copied.rs"), copiedBody)
  git("add", ".")
  git("commit", "-q", "-m", "split move and copy")

  const renames = readGitRenames(root, baseCommit)
  assert.equal(renames.get("apps/kernel/src/moved.rs"), "apps/kernel/base/src/moved.rs")
  assert.equal(renames.has("apps/kernel/src/copied.rs"), false)

  const withLine = (file, line, code, message, sourceLine) => ({
    ...warning(file, line, code, message),
    sourceLine,
  })
  const oldMoved = withLine(
    "apps/kernel/src/moved.rs",
    10,
    "clippy::derivable_impls",
    "this `impl` can be derived",
    "impl Default for Example {",
  )
  const sameAfterMove = withLine(
    "apps/kernel/base/src/moved.rs",
    14,
    "clippy::derivable_impls",
    "this `impl` can be derived",
    "impl Default for Example {",
  )
  const newLintInMoved = withLine(
    "apps/kernel/base/src/moved.rs",
    18,
    "dead_code",
    "function `added` is never used",
    "fn added() {}",
  )
  const sameLintDifferentLineText = withLine(
    "apps/kernel/base/src/moved.rs",
    22,
    "clippy::derivable_impls",
    "this `impl` can be derived",
    "impl Default for NewlyAdded {",
  )
  const secondCopyInMoved = withLine(
    "apps/kernel/base/src/moved.rs",
    40,
    "clippy::derivable_impls",
    "this `impl` can be derived",
    "impl Default for Example {",
  )
  const missingSourceLine = warning(
    "apps/kernel/base/src/moved.rs",
    14,
    "clippy::derivable_impls",
    "this `impl` can be derived",
  )

  // 1. Old warning in a moved file with same lint, message, and code line text passes.
  assert.deepEqual(findWarningRegressions([oldMoved], [sameAfterMove], renames), [])
  // 2. New warning (different lint/message) in a moved file stays red.
  assert.deepEqual(findWarningRegressions([oldMoved], [sameAfterMove, newLintInMoved], renames), [newLintInMoved])
  // 3. Same lint and message in a moved file on a different code line text stays red.
  assert.deepEqual(findWarningRegressions([oldMoved], [sameLintDifferentLineText], renames), [sameLintDifferentLineText])
  // 4. Second copy of an old warning in a moved file stays red.
  assert.deepEqual(findWarningRegressions([oldMoved], [sameAfterMove, secondCopyInMoved], renames), [secondCopyInMoved])
  // 5. Missing source line text fails closed (stays red).
  assert.deepEqual(findWarningRegressions([oldMoved], [missingSourceLine], renames), [missingSourceLine])
  // 6. Copied (not moved) file stays red even with identical lint, message, and code line text.
  const oldCopied = withLine(
    "apps/kernel/src/copied.rs",
    10,
    "clippy::derivable_impls",
    "this `impl` can be derived",
    "impl Default for Copied {",
  )
  const warningInCopy = withLine(
    "apps/kernel/base/src/copied.rs",
    10,
    "clippy::derivable_impls",
    "this `impl` can be derived",
    "impl Default for Copied {",
  )
  assert.deepEqual(
    findWarningRegressions([oldCopied], [oldCopied, warningInCopy], renames),
    [warningInCopy],
  )
})
