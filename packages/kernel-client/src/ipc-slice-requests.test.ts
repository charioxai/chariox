import assert from "node:assert/strict"
import test from "node:test"
import {
  createSliceRequest,
  getSliceDisplayEndpointRequest,
  repairMachineSlicesRequest,
  restoreSliceBackupRequest,
} from "./ipc-slice-requests.js"
import type { SliceDisplayEndpoint } from "./kernel-types-cloud.js"
import { LOCAL_DAEMON_PROTOCOL_VERSION } from "./kernel-types.js"

test("slice creation forwards an explicit display backend on the shared client path", () => {
  const request = createSliceRequest({
    name: "desktop",
    displayMode: "headed",
    displayBackend: "selkies",
  })
  assert.equal(request.CreateSlice.display_backend, "selkies")
  assert.equal(request.CreateSlice.display_mode, "headed")
})

test("headed slice creation defaults to Selkies on the shared client path", () => {
  assert.equal(
    createSliceRequest({ name: "desktop", displayMode: "headed" }).CreateSlice.display_backend,
    "selkies",
  )
})

test("headed slice creation preserves explicit noVNC rollback", () => {
  assert.equal(
    createSliceRequest({ name: "rollback", displayMode: "headed", displayBackend: "novnc" }).CreateSlice.display_backend,
    "novnc",
  )
})

test("slice backup restore uses the shared kernel lifecycle contract", () => {

  assert.deepEqual(
    restoreSliceBackupRequest("linux-dev", "gmail-ready-20260609"),
    {
      RestoreSliceBackup: {
        slice_ref: "linux-dev",
        backup_ref: "gmail-ready-20260609",
      },
    },
  )
})

test("Room display admission sends the attachment and viewer identity in protocol 293", () => {

  assert.deepEqual(
    getSliceDisplayEndpointRequest("slice-1", {
      sessionId: "room-1",
      attachmentId: "attachment-1",
      viewerPublicKey: "viewer-public-key",
    }),
    {
      GetSliceDisplayEndpoint: {
        slice_ref: "slice-1",
        session_id: "room-1",
        attachment_id: "attachment-1",
        viewer_public_key: "viewer-public-key",
      },
    },
  )
})

test("Room display endpoint exposes the encrypted stream metadata", () => {
  const endpoint: SliceDisplayEndpoint = {
    slice_id: "slice-1",
    kind: "selkies",
    url: "wss://relay.example.test/display/display-1/stream",
    access: "tunnel",
    capabilities: ["encrypted", "single_use"],
    stream_protocol: "chariox-display-v1",
    stream_id: "display-1",
    peer_public_key: "worker-public-key",
  }
  assert.equal(endpoint.stream_protocol, "chariox-display-v1")
  assert.equal(endpoint.stream_id, "display-1")
  assert.equal(endpoint.peer_public_key, "worker-public-key")
})

test("slice create serializes exact multi-repository development selection", () => {

  assert.deepEqual(
    createSliceRequest({
      name: "project-slice",
      workspaceId: "/primary",
      worktreeId: "/primary-worktree",
      workspaceMount: "/primary-worktree",
      developmentSetup: {
        kind: "source_projects", projects: [{ projectId: "project-1", repositories: [
          { role: "primary", workspaceId: "/primary", worktreeId: "/primary-worktree" },
          { role: "supporting", workspaceId: "/supporting", worktreeId: null },
        ] }],
      },
    }),
    {
      CreateSlice: {
        name: "project-slice",
        backend: "local_docker",
        os: "linux",
        display_mode: "headless",
        workspace_id: "/primary",
        worktree_id: "/primary-worktree",
        workspace_mount: "/primary-worktree",
        development: {
          kind: "source_projects", projects: [{ project_id: "project-1", repositories: [
            { role: "primary", workspaceId: "/primary", worktreeId: "/primary-worktree" },
            { role: "supporting", workspaceId: "/supporting", worktreeId: null },
          ] }],
        },
        worker_kernel_ref: null,
        display_url: null,
        provider_auth: [],
        from_saved_state: null,
        base: null,
      },
    },
  )
})

test("legacy slice create omits the optional development selection", () => {
  const request = createSliceRequest({ name: "legacy-slice" })
  assert.equal("development" in request.CreateSlice, false)
})

test("MP-08/MP-10/MP-11 Room shared display carries the 525 offer and resume hint",()=>{
  const sharedDisplay={codecs:["avc1.420033","png"],bitrate:8000000,device_scale_factor:2 as const,resume_hint:"room-display-old"}
  assert.deepEqual(getSliceDisplayEndpointRequest("slice-1",{sessionId:"room-1",attachmentId:"attachment-1",viewerPublicKey:"viewer-key",sharedDisplay}),{GetSliceDisplayEndpoint:{slice_ref:"slice-1",session_id:"room-1",attachment_id:"attachment-1",viewer_public_key:"viewer-key",shared_display:sharedDisplay}})
})

test("row 3136: repairMachineSlicesRequest serializes default and optional fields", () => {
  assert.deepEqual(repairMachineSlicesRequest(), { RepairMachineSlices: {} })
  assert.deepEqual(repairMachineSlicesRequest({ credentialId: "cred-1", timeoutSeconds: 90 }), {
    RepairMachineSlices: { credential_id: "cred-1", timeout_seconds: 90 },
  })
})
