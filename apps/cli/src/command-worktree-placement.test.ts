import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"

import {
  defaultWorktreeDirectoryBase,
  prepareLocalGitWorktree,
  suggestNamedWorktreePath,
} from "./command-worktree-placement.js"

test("default worktree directory base uses branch leaf without duplicate repo prefix", () => {
  assert.equal(
    defaultWorktreeDirectoryBase("chariox-cloud", "chariox/chariox-cloud-session-1783622367"),
    "chariox-cloud-session-1783622367",
  )
  assert.equal(
    defaultWorktreeDirectoryBase("chariox", "chariox/chariox-session-1779647319"),
    "chariox-session-1779647319",
  )
  assert.equal(
    defaultWorktreeDirectoryBase("chariox-cloud", "feature/worktree-name"),
    "chariox-cloud-worktree-name",
  )
})

test("suggested worktree path uses de-duplicated default directory base", () => {
  assert.equal(
    suggestNamedWorktreePath("/Users/miguel/chariox-cloud", "chariox/chariox-cloud-session-1783622367"),
    "/Users/miguel/chariox-cloud-session-1783622367",
  )
})

test("prepareLocalGitWorktree requires --from when creating a new branch and honors explicit --from", async () => {
  const root = mkdtempSync(join(tmpdir(), "chariox-cli-wt-from-"))
  const repo = join(root, "repo")
  const git = (args: string[], cwd = repo) =>
    execFileSync("git", args, { cwd, encoding: "utf8" }).trim()
  try {
    execFileSync("git", ["init", "-b", "main", repo])
    git(["config", "user.email", "tests@example.invalid"])
    git(["config", "user.name", "Chariox Tests"])
    writeFileSync(join(repo, "README.md"), "base\n")
    git(["add", "."])
    git(["commit", "-m", "base"])
    const mainSha = git(["rev-parse", "HEAD"])

    git(["checkout", "-b", "parent-feature"])
    writeFileSync(join(repo, "README.md"), "parent\n")
    git(["add", "."])
    git(["commit", "-m", "parent"])

    await assert.rejects(
      () => prepareLocalGitWorktree({
        baseDirectory: repo,
        targetDirectory: join(root, "missing-from"),
        branch: "child-new",
      }),
      /--from <ref>.*parent-feature|parent-feature.*--from <ref>/,
    )

    const created = await prepareLocalGitWorktree({
      baseDirectory: repo,
      targetDirectory: join(root, "from-main"),
      branch: "child-from-main",
      fromRef: "main",
    })
    assert.equal(git(["rev-parse", "HEAD"], created), mainSha)

    git(["branch", "existing-branch", "main"])
    const existing = await prepareLocalGitWorktree({
      baseDirectory: repo,
      targetDirectory: join(root, "existing"),
      branch: "existing-branch",
    })
    assert.equal(git(["rev-parse", "HEAD"], existing), mainSha)
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
})
