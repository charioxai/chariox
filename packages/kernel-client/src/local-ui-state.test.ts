// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  decodeLocalUiStateSaved,
  decodeLocalUiStateSnapshot,
  draftIdBelongsToKernel,
  readLocalUiStateRequest,
  saveLocalUiStateRequest,
} from "./local-ui-state.js"

test("Row 1439: draftIdBelongsToKernel allows only this kernel's drafts and unassigned newRoom", () => {
  assert.equal(draftIdBelongsToKernel(JSON.stringify(["phone-a", "room-1", "agent", "a1"]), "phone-a"), true)
  assert.equal(draftIdBelongsToKernel(JSON.stringify(["phone-a", "newRoom"]), "phone-a"), true)
  assert.equal(draftIdBelongsToKernel(JSON.stringify(["assistant", "phone-a/asst-1"]), "phone-a"), true)
  assert.equal(draftIdBelongsToKernel(JSON.stringify(["assistant", "initial"]), "phone-a"), true)
  assert.equal(draftIdBelongsToKernel(JSON.stringify([null, "newRoom"]), "phone-a"), true)

  assert.equal(draftIdBelongsToKernel(JSON.stringify(["phone-b", "room-1", "agent", "a1"]), "phone-a"), false)
  assert.equal(draftIdBelongsToKernel(JSON.stringify(["assistant", "phone-b/asst-1"]), "phone-a"), false)
  assert.equal(draftIdBelongsToKernel(JSON.stringify(["assistant", "phone-a/"]), "phone-a"), false)
  assert.equal(draftIdBelongsToKernel("none", "phone-a"), false)
  assert.equal(draftIdBelongsToKernel("not-json", "phone-a"), false)
})

test("Row 1439: request builders and snapshot decoders match kernel protocol shape", () => {
  assert.deepEqual(readLocalUiStateRequest(), { ReadLocalUiState: {} })
  const payload = {
    desks: [{ id: "desk-1" }, { id: "desk-2" }],
    active_desk_id: "desk-2",
    drafts: [{
      draft_id: JSON.stringify(["phone-a", "room-1", "agent", "a1"]),
      text: "unfinished note",
      attachments: [],
    }],
  }
  assert.deepEqual(saveLocalUiStateRequest(0, payload), {
    SaveLocalUiState: { expected_revision: 0, state: payload },
  })
  assert.deepEqual(
    decodeLocalUiStateSnapshot({ LocalUiStateSnapshot: { revision: 1, state: payload } }),
    { revision: 1, state: payload },
  )
  assert.deepEqual(
    decodeLocalUiStateSnapshot({ LocalUiStateSnapshot: { revision: 0, state: null } }),
    { revision: 0, state: null },
  )
  assert.equal(
    decodeLocalUiStateSnapshot({ LocalUiStateSnapshot: { revision: 1, state: { desks: [{ id: "desk-1" }], active_desk_id: "desk-9", drafts: [] } } }),
    null,
  )
  assert.deepEqual(decodeLocalUiStateSaved({ LocalUiStateSaved: { revision: 2 } }), { revision: 2 })
})
