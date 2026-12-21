// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  archiveProjectRequest,
  deleteProjectRequest,
  listProjectsRequest,
  projectSelectionPayload,
  renameProjectRequest,
  restoreProjectRequest,
} from "./project-requests.js"

test("project lifecycle requests match the kernel contract", () => {
  assert.deepEqual(listProjectsRequest(true), { ListProjects: { include_archived: true } })
  assert.deepEqual(renameProjectRequest("project-1", " Release "), { RenameProject: { project_id: "project-1", name: "Release" } })
  assert.deepEqual(archiveProjectRequest("project-1"), { ArchiveProject: { project_id: "project-1" } })
  assert.deepEqual(deleteProjectRequest("project-1"), { DeleteProject: { project_id: "project-1" } })
  assert.deepEqual(restoreProjectRequest("project-1"), { RestoreProject: { project_id: "project-1" } })
})

test("Default project selection stays implicit while Existing and New are tagged", () => {
  assert.equal(projectSelectionPayload({ kind: "default" }), null)
  assert.deepEqual(projectSelectionPayload({ kind: "existing", project_id: "project-2" }), { kind: "existing", project_id: "project-2" })
  assert.deepEqual(projectSelectionPayload({ kind: "new" }), { kind: "new" })
})
