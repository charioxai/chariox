// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { decisionAsRequest, readRoomSnapshot } from "./room-state.js"

const state = (interactions: unknown[]) => recordedSessionStateReply({ session: { id: "r", agents: [], active_interactions: interactions }, agent_activity: {} })
const card = (extra: object = {}) => ({ surface: "card", card_type: "provider_native_permission", id: "i", kernel_operation_id: "handoff:op", title: "Agent hand-off", message: "Click Allow", choices: [{ id: "done", label: "Done", style: "primary" }], requested_at_ms: 1, ...extra })

test("a hand-off card carries the browser tab it asks the person to act in; other cards carry none", () => {
  const handoff = card({ id: "handoff-1", handoff: { kind: "click", target: { tab_id: "host-tab-9", generation: 3, document_id: "d", node_ref: "n", origin: "https://vercel.com", path: "/device", label: "Allow" } } })
  const [bound, plain] = readRoomSnapshot(state([handoff, card({ id: "plain" })]), "r").decisions
  assert.equal(bound?.browserTabId, "host-tab-9")
  assert.equal(plain?.browserTabId, undefined)
})

test("an App's request for files is a kernel decision that names the operation the owner's chosen files answer", () => {
  const pick = card({ id: "app_file_pick_op1", kernel_operation_id: "file_pick:file-pick-op1", title: "Share a file with an App", choices: [{ id: "decline", label: "Decline", style: "secondary" }] })
  const [asked, plain] = readRoomSnapshot(state([pick, card({ id: "plain" })]), "r").decisions
  assert.deepEqual(asked?.filePick, { operationId: "file-pick-op1" })
  assert.equal(plain?.filePick, undefined)
})

test("a question's free-text box carries the label and placeholder the agent gave, and none when it gave none", () => {
  const asked = card({ id: "q1", kernel_operation_id: "q", title: "Question", custom_choice: { id: "reply", label: "Something else", placeholder: "Another colour", min_length: 1 } })
  const plain = card({ id: "q2", kernel_operation_id: "q", title: "Question", custom_choice: { id: "reply", label: "", min_length: 1 } })
  const [first, second] = readRoomSnapshot(state([asked, plain]), "r").decisions
  assert.equal(first?.custom?.label, "Something else")
  assert.equal(first?.custom?.placeholder, "Another colour")
  assert.equal(second?.custom?.label, "", "no fixed 'Reply' label of the client's own")
})

test("an App's clipboard or link offer and its file offer name the operation Accept and Save take", () => {
  const host = card({ id: "app_host_op1", kernel_operation_id: "host_action:op1", title: "Copy text from an App", choices: [{ id: "accept_host_action", label: "Accept", style: "primary" }, { id: "decline", label: "Decline", style: "secondary" }] })
  const file = card({ id: "file_export_op2", kernel_operation_id: "file_export:op2", title: "Save a file from an App", choices: [{ id: "save_file", label: "Save file", style: "primary" }, { id: "decline", label: "Decline", style: "secondary" }] })
  const [asked, saved, plain] = readRoomSnapshot(state([host, file, card({ id: "plain" })]), "r").decisions
  assert.deepEqual(asked?.hostAction, { operationId: "op1" })
  assert.deepEqual(saved?.fileExport, { operationId: "op2" })
  assert.equal(plain?.hostAction, undefined)
  assert.equal(plain?.fileExport, undefined)
})

test("666 a hand-off on a kernel-browser element carries the live page view to its card, like a browser card; one without stays plain", () => {
  const view = { browser_region: { tab_id: "host-tab-9", ref: "backend:7", generation: 3, document_id: "d", origin: "https://nopecha.com", rect: { x: 0, y: 48, width: 326, height: 108 }, viewport_width: 498, viewport_height: 612 } }
  const handoff = card({ id: "handoff-1", view, handoff: { kind: "click", target: { tab_id: "host-tab-9", generation: 3, document_id: "d", node_ref: "backend:7", origin: "https://nopecha.com", path: "/", label: "I am human" } } })
  const [live, plain] = readRoomSnapshot(state([handoff, card({ id: "plain" })]), "r").decisions
  assert.equal(live?.browserRegion?.tab_id, "host-tab-9")
  assert.deepEqual(live?.browserRegion?.rect, { x: 0, y: 48, width: 326, height: 108 })
  assert.equal(decisionAsRequest(live!, "agent").browserRegion?.ref, "backend:7", "the card the person opens shows the live page")
  assert.equal(plain?.browserRegion, undefined)
  assert.equal(decisionAsRequest(plain!, "agent").browserRegion, undefined)
})

test("an App's folder request carries its operation id from structured folder_request or the folder_grant: fallback", () => {
  const structured = card({ id: "fg-1", kernel_operation_id: "folder_grant:fg-op-1", folder_request: { operation_id: "fg-op-1", installation_id: "app_1", requested_mode: "read_write" } })
  const fallback = card({ id: "fg-2", kernel_operation_id: "folder_grant:fg-op-2", installation_id: "app_2" })
  const [first, second, plain] = readRoomSnapshot(state([structured, fallback, card({ id: "plain" })]), "r").decisions
  assert.deepEqual(first?.folderPick, { operationId: "fg-op-1", installationId: "app_1", requestedMode: "read_write" })
  assert.deepEqual(second?.folderPick, { operationId: "fg-op-2", installationId: "app_2" })
  assert.equal(plain?.folderPick, undefined)
})
