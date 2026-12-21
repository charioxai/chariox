import assert from "node:assert/strict"
import test from "node:test"

import { cliWaitingRoomSliceApiOptions as cliRoomListSliceApiOptions } from "./waiting-room-slice-api-options.js"

test("production Room List composition forwards slice Project development setup", () => {
  assert.deepEqual(cliRoomListSliceApiOptions({
    name: "project-slice",
    displayMode: "headless",
    workspaceId: "/primary",
    worktreeId: "/primary-worktree",
    workspaceMount: "/primary-worktree",
    developmentSetup: {
      kind: "source_projects", projects: [{ projectId: "project-1", repositories: [
        { role: "primary", workspaceId: "/primary", worktreeId: "/primary-worktree" },
        { role: "supporting", workspaceId: "/supporting", worktreeId: null },
      ] }],
    },
  }), {
    name: "project-slice",
    displayMode: "headless",
    workspaceId: "/primary",
    worktreeId: "/primary-worktree",
    workspaceMount: "/primary-worktree",
    developmentSetup: {
      kind: "source_projects", projects: [{ projectId: "project-1", repositories: [
        { role: "primary", workspaceId: "/primary", worktreeId: "/primary-worktree" },
        { role: "supporting", workspaceId: "/supporting", worktreeId: null },
      ] }],
    },
  })
})
