import assert from "node:assert/strict"
import test from "node:test"

import {
  defaultWorktreeDirectoryBase,
  parseAgentSpawnOptions,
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

test("agent spawn worktree flags accept --base as an alias for --from and reject both together", () => {
  const withBase = parseAgentSpawnOptions([
    "worker",
    "--worktree",
    "../worker",
    "--branch",
    "feat/worker",
    "--base",
    "origin/main",
  ])
  assert.equal(withBase.error, undefined)
  assert.equal(withBase.gitWorktree, "../worker")
  assert.equal(withBase.branch, "feat/worker")
  assert.equal(withBase.fromRef, "origin/main")

  const conflict = parseAgentSpawnOptions([
    "worker",
    "--worktree",
    "../worker",
    "--branch",
    "feat/worker",
    "--base",
    "HEAD",
    "--from",
    "origin/main",
  ])
  assert.match(conflict.error ?? "", /either --base or --from/)
})
