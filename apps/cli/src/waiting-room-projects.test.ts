import assert from "node:assert/strict"
import test from "node:test"

import {
  cycleWaitingRoomProjectSelectionId as cycleProjectSelectionId,
  describeWaitingRoomProjectSelection as describeProjectSelection,
  existingProjectSelectionId,
  projectSelectionFromId,
  waitingRoomProjectOptions as projectOptions,
  type WaitingRoomProjectSummary as ProjectSummary,
} from "./waiting-room-projects.js"

test("MP-08 OWNER-19 selector offers Auto, all kernel projects, then New", () => {
  const projects = [
    project("default", "chariox", "default", "/repo", 100),
    project("other", "Other", "named", "/other", 500),
    project("older", "Docs", "named", "/repo", 200),
    project("newer", "Frontend", "named", "/repo", 400),
    { ...project("archived", "Old", "named", "/repo", 800), status: "archived" as const },
  ]

  assert.deepEqual(
    projectOptions(projects, "/repo").map(({ id, label }) => ({ id, label })),
    [
      { id: "default", label: "Auto (chariox)" },
      { id: "existing:other", label: "Other" },
      { id: "existing:newer", label: "Frontend" },
      { id: "existing:older", label: "Docs" },
      { id: "existing:default", label: "chariox" },
      { id: "new", label: "New" },
    ],
  )
})

test("project selector offers a named Project from a supporting Workspace", () => {
  const multiRepo = {
    ...project("multi", "Chariox", "named", "/chariox", 400),
    workspace_ids: ["/chariox", "/chariox-cloud"],
  }

  assert.deepEqual(
    projectOptions([multiRepo], "/chariox-cloud").map(({ id, label }) => ({ id, label })),
    [
      { id: "default", label: "Auto (new project)" },
      { id: "existing:multi", label: "Chariox" },
      { id: "new", label: "New" },
    ],
  )
})

test("project selector cycles and serializes all launch policies", () => {
  const projects = [project("named", "Frontend", "named", "/repo", 100)]
  const existing = existingProjectSelectionId("named")

  assert.equal(cycleProjectSelectionId("default", projects, 1, "/repo"), existing)
  assert.equal(cycleProjectSelectionId(existing, projects, 1, "/repo"), "new")
  assert.equal(cycleProjectSelectionId("new", projects, 1, "/repo"), "default")
  assert.equal(describeProjectSelection(existing, projects, "/repo"), "Frontend")
  assert.deepEqual(projectSelectionFromId("default"), { kind: "default" })
  assert.deepEqual(projectSelectionFromId(existing), { kind: "existing", project_id: "named" })
  assert.deepEqual(projectSelectionFromId("new"), { kind: "new" })
  assert.deepEqual(projectSelectionFromId("new", " Release "), { kind: "new", name: "Release" })
})

function project(
  id: string,
  name: string,
  kind: "default" | "named",
  workspaceId: string,
  activityAt: number,
): ProjectSummary {
  return {
    id,
    owner_user_id: "owner",
    workspace_id: workspaceId,
    name,
    kind,
    status: "active",
    created_at_ms: 1,
    updated_at_ms: activityAt,
    session_count: 0,
    last_session_activity_at_ms: activityAt,
    joined_collaborator_count: 0,
    pending_collaboration_invite_count: 0,
  }
}
