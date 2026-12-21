// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  attachWorkspaceLinkRequest,
  commitWorkspaceChangesRequest,
  createSessionRequest,
  createWorkspaceLinkRequest,
  deleteWorkspaceWorktreeRequest,
  exportDebugBundleRequest,
  generateWorkspaceCommitMessageRequest,
  getDaemonHealthRequest,
  getWorkspaceFileContentRequest,
  getWorkspaceGitOverviewRequest,
  getWorkspaceLiveSyncStatusRequest,
  listWorkspaceFilesRequest,
  runWorkspaceCommitMessageUtilityRequest,
  setWorkspaceLiveSyncModeRequest,
} from "./kernel-requests.js"

test("workspace git overview request matches kernel shape", () => {
  assert.deepEqual(
    getWorkspaceGitOverviewRequest("/repo", "/repo", "origin/main"),
    {
      GetWorkspaceGitOverview: {
        workspace_id: "/repo",
        worktree_id: "/repo",
        compare_ref: "origin/main",
      },
    },
  )
})

test("workspace files request matches kernel shape", () => {
  assert.deepEqual(
    listWorkspaceFilesRequest("/repo", "/repo-feature", "src", "origin/main", 200),
    {
      ListWorkspaceFiles: {
        workspace_id: "/repo",
        worktree_id: "/repo-feature",
        path_prefix: "src",
        compare_ref: "origin/main",
        limit: 200,
      },
    },
  )
})

test("workspace file content request matches kernel shape", () => {
  assert.deepEqual(
    getWorkspaceFileContentRequest("/repo", "/repo-feature", "src/app.ts", "origin/main", "fingerprint-1", 500_000),
    {
      GetWorkspaceFileContent: {
        workspace_id: "/repo",
        worktree_id: "/repo-feature",
        path: "src/app.ts",
        compare_ref: "origin/main",
        known_fingerprint: "fingerprint-1",
        max_bytes: 500_000,
      },
    },
  )
})

test("workspace git action requests match kernel shape", () => {
  assert.deepEqual(
    generateWorkspaceCommitMessageRequest("/repo", "/repo-feature", "origin/main", "session-1", "agent-1"),
    {
      GenerateWorkspaceCommitMessage: {
        workspace_id: "/repo",
        worktree_id: "/repo-feature",
        compare_ref: "origin/main",
        session_id: "session-1",
        agent_id: "agent-1",
      },
    },
  )
  assert.deepEqual(
    runWorkspaceCommitMessageUtilityRequest("/repo", "/repo-feature", "origin/main", "session-1", "agent-1"),
    {
      RunAgentUtility: {
        session_id: "session-1",
        agent_id: "agent-1",
        kind: "WorkspaceCommitMessage",
        input: {
          WorkspaceCommitMessage: {
            workspace_id: "/repo",
            worktree_id: "/repo-feature",
            compare_ref: "origin/main",
          },
        },
      },
    },
  )
  assert.deepEqual(
    commitWorkspaceChangesRequest("/repo", "/repo-feature", "Update workspace", ["src/a.ts"], " chariox/ship "),
    {
      CommitWorkspaceChanges: {
        workspace_id: "/repo",
        worktree_id: "/repo-feature",
        message: "Update workspace",
        files: ["src/a.ts"],
        branch: "chariox/ship",
      },
    },
  )
  assert.deepEqual(
    deleteWorkspaceWorktreeRequest("/repo", "/repo-feature", { force: true }),
    {
      DeleteWorkspaceWorktree: {
        workspace_id: "/repo",
        worktree_id: "/repo-feature",
        force: true,
      },
    },
  )
})

test("workspace live sync requests match kernel shape", () => {
  assert.deepEqual(getDaemonHealthRequest(), { GetDaemonHealth: null })
  assert.deepEqual(exportDebugBundleRequest("session-1", { bundleLabel: "glitch", limit: 250 }), {
    ExportDebugBundle: {
      session_id: "session-1",
      bundle_label: "glitch",
      limit: 250,
    },
  })
  assert.deepEqual(exportDebugBundleRequest("session-1"), {
    ExportDebugBundle: {
      session_id: "session-1",
      bundle_label: null,
      limit: null,
    },
  })
  assert.deepEqual(getWorkspaceLiveSyncStatusRequest("session-1"), {
    GetWorkspaceLiveSyncStatus: {
      session_id: "session-1",
    },
  })
  assert.deepEqual(setWorkspaceLiveSyncModeRequest("session-1", "tracked"), {
    SetWorkspaceLiveSyncMode: {
      session_id: "session-1",
      mode: "tracked",
    },
  })
  assert.deepEqual(setWorkspaceLiveSyncModeRequest("session-1", "off"), {
    SetWorkspaceLiveSyncMode: {
      session_id: "session-1",
      mode: "unrestricted",
    },
  })
  assert.deepEqual(createWorkspaceLinkRequest("session-1", "shared"), {
    CreateWorkspaceLink: {
      session_id: "session-1",
      name: "shared",
    },
  })
  assert.deepEqual(attachWorkspaceLinkRequest("session-1", "shared", "/repo"), {
    AttachWorkspaceLink: {
      session_id: "session-1",
      link_ref: "shared",
      repo_root: "/repo",
      branch: null,
      repo_fingerprint: null,
    },
  })
})

test("session creation maps live sync off to the unrestricted kernel protocol value", () => {
  assert.deepEqual(createSessionRequest("/repo", "/repo", "Main", undefined, null, "off"), {
    CreateSession: {
      workspace_id: "/repo",
      worktree_id: "/repo",
      alias: "Main",
      workspace_live_sync_mode: "unrestricted",
    },
  })
  assert.deepEqual(createSessionRequest("/repo", "/repo", "Main", undefined, null, "managed"), {
    CreateSession: {
      workspace_id: "/repo",
      worktree_id: "/repo",
      alias: "Main",
      workspace_live_sync_mode: "managed",
    },
  })
  assert.deepEqual(createSessionRequest("/repo", "/repo", "Main", undefined, null, "off", "kernel-worker"), {
    CreateSession: {
      workspace_id: "/repo",
      worktree_id: "/repo",
      alias: "Main",
      kernel_ref: "kernel-worker",
      workspace_live_sync_mode: "unrestricted",
    },
  })
  assert.deepEqual(createSessionRequest("/repo", "/repo", "Main", undefined, null, "off", "kernel-worker"), {
    CreateSession: {
      workspace_id: "/repo",
      worktree_id: "/repo",
      alias: "Main",
      kernel_ref: "kernel-worker",
      workspace_live_sync_mode: "unrestricted",
    },
  })
})

test("session creation omits Default and sends Existing or New project selection", () => {
  assert.equal("project_selection" in createSessionRequest("/repo", "/repo", undefined, undefined, null, null, null, { kind: "default" }).CreateSession, false)
  assert.deepEqual(createSessionRequest("/repo", "/repo", undefined, undefined, null, null, null, { kind: "existing", project_id: "project-2" }).CreateSession.project_selection, {
    kind: "existing",
    project_id: "project-2",
  })
  assert.deepEqual(createSessionRequest("/repo", "/repo", undefined, undefined, null, null, null, { kind: "new" }).CreateSession.project_selection, { kind: "new" })
})
