// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { projectUxMinimumProtocolVersion, requireProjectUxProtocol } from "./project-ux-protocol.js"

test("project actions reject older kernels before sending new shapes", () => {
  assert.equal(projectUxMinimumProtocolVersion, 542)
  for (const request of [{SetProjectPinned: {project_id: "p", pinned: true}}, {CreateSession: {project_selection: {kind: "new", name: "Release"}}}]) {
    assert.throws(() => requireProjectUxProtocol(request, 520), /Upgrade the kernel/)
    assert.doesNotThrow(() => requireProjectUxProtocol(request, 542))
  }
  assert.doesNotThrow(() => requireProjectUxProtocol({CreateSession: {}}, 520))
  assert.doesNotThrow(() => requireProjectUxProtocol({CreateSession: {project_selection: {kind: "existing", project_id: "p"}}}, 520))
})


test("B-01 Project pin distinguishes an unknown protocol from an outdated kernel", () => {
  assert.throws(() => requireProjectUxProtocol({ SetProjectPinned: { project_id: "p", pinned: true } }, undefined), /protocol.*not.*reported.*Reconnect/i)
})

test("Project Remote jobs requests cannot silently read or change the Room choice on Landing 12", () => {
  for (const request of [
    { GetRemoteJobPolicy: { session_id: "room", project: true } },
    { SetRemoteJobPolicy: { session_id: "room", project: true, policy: "when_busy" } },
  ]) {
    assert.throws(() => requireProjectUxProtocol(request, 1012), /Project actions require kernel protocol 1013/)
    assert.doesNotThrow(() => requireProjectUxProtocol(request, 1013))
  }
  assert.doesNotThrow(() => requireProjectUxProtocol({ SetRemoteJobPolicy: { session_id: "room", policy: "off" } }, 1012))
})
