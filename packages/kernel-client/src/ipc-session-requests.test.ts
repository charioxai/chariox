import assert from "node:assert/strict"
import test from "node:test"

import {
  archiveProjectRequest,
  createSessionRequest,
  createProjectRequest,
  deleteProjectRequest,
  listProjectsRequest,
  renameProjectRequest,
  restoreProjectRequest,
  updateProjectWorkspacesRequest,
} from "./ipc-session-requests.js"
import { LOCAL_DAEMON_PROTOCOL_VERSION } from "./kernel-types.js"

test("project session selection and lifecycle requests match the current protocol", () => {

  assert.deepEqual(
    createSessionRequest(
      "workspace-1",
      "worktree-1",
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      { kind: "existing", project_id: "project-1" },
    ),
    {
      CreateSession: {
        workspace_id: "workspace-1",
        worktree_id: "worktree-1",
        alias: null,
        slice_ref: null,
        project_selection: { kind: "existing", project_id: "project-1" },
      },
    },
  )
  assert.deepEqual(listProjectsRequest(true), { ListProjects: { include_archived: true } })
  assert.deepEqual(renameProjectRequest("project-1", "Renamed"), {
    RenameProject: { project_id: "project-1", name: "Renamed" },
  })
  assert.deepEqual(updateProjectWorkspacesRequest("project-1", ["workspace-1", "workspace-2"]), {
    UpdateProjectWorkspaces: {
      project_id: "project-1",
      workspace_ids: ["workspace-1", "workspace-2"],
    },
  })
  assert.deepEqual(archiveProjectRequest("project-1"), {
    ArchiveProject: { project_id: "project-1" },
  })
  assert.deepEqual(deleteProjectRequest("project-1"), {
    DeleteProject: { project_id: "project-1" },
  })
  assert.deepEqual(restoreProjectRequest("project-1"), {
    RestoreProject: { project_id: "project-1" },
  })
})

test("archived Rooms are listed and restored headlessly", async () => {
  const { listArchivedSessionsRequest, restoreSessionRequest } = await import(
    "./ipc-session-requests.js"
  )
  assert.deepEqual(listArchivedSessionsRequest(), { ListArchivedSessions: null })
  assert.deepEqual(restoreSessionRequest("room"), { RestoreSession: { session_id: "room" } })
})

test("Room stars use the shared kernel pin request", async () => {
  const { setRoomPinnedRequest } = await import("./ipc-session-requests.js")
  assert.deepEqual(setRoomPinnedRequest("room", true), { SetRoomPinned: { session_id: "room", pinned: true } })
  assert.deepEqual(setRoomPinnedRequest("room", false), { SetRoomPinned: { session_id: "room", pinned: false } })
})

test("MP-08 MP-10 MP-11 standalone Project creation has no invented Workspace/session", () => {
  assert.deepEqual(createProjectRequest("No folders"), { CreateProject: { name: "No folders" } })
  assert.equal(JSON.stringify(createProjectRequest("No folders")).includes("workspace"), false)
})

test("Row 1291 createSessionRequest forwards no_default_agent only when requested", () => {
  assert.deepEqual(
    createSessionRequest(
      "workspace-1",
      "worktree-1",
      "dedicated",
      undefined,
      null,
      null,
      null,
      null,
      null,
      null,
      true,
    ),
    {
      CreateSession: {
        workspace_id: "workspace-1",
        worktree_id: "worktree-1",
        alias: "dedicated",
        slice_ref: null,
        no_default_agent: true,
      },
    },
  )
  assert.equal(
    "no_default_agent" in createSessionRequest("workspace-1", "worktree-1").CreateSession,
    false,
  )
})
