// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import { approveAccountRequest, checkAccountApprovalsRequest, joinAccountsRequest, lookAtAccountsRequest } from "./account-join.js"

test("row 1900: the requests are the ones the kernel pins", () => {
  const pinned = JSON.parse(readFileSync(new URL(
    "../../../apps/kernel/base/src/local/api/tests/protocol_shapes/account-join-1085.json", import.meta.url), "utf8"))
  assert.deepEqual([
    lookAtAccountsRequest(),
    approveAccountRequest("person-earlier"),
    checkAccountApprovalsRequest(),
    joinAccountsRequest(["person-earlier"]),
    joinAccountsRequest(["person-earlier"], { mail: "person-earlier" }),
  ], pinned.requests)
})
