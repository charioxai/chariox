// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { readRoomSnapshot, paneDecisions, decisionAsRequest } from "./room-state.js"

const browser_region = { tab_id: "t", ref: "r1", generation: 1, document_id: "doc", origin: "https://example.test", rect: { x: 10, y: 20, width: 300, height: 140 }, viewport_width: 1280, viewport_height: 800 }
const read = (view: unknown) => readRoomSnapshot(recordedSessionStateReply({ session: { id: "r", agents: [{ id: "a" }], active_interactions: [{ surface: "card", card_type: "popup_browser_region", id: "i", agent_id: "a", kind: "choice", message: "Review the page", choices: [{ id: "done", label: "Done" }], view }] }, agent_activity: { a: {} } }), "r").interactions[0]!

test("MP-08/09/10/11 PCD-08 Room projection preserves the kernel's region and each geometry update", () => {
  assert.deepEqual(read({ browser_region }).browserRegion, browser_region)
  const moved = { ...browser_region, rect: { x: 0, y: 0, width: 800, height: 300 } }
  assert.deepEqual(read({ browser_region: moved }).browserRegion, moved)
})
test("PCD-08 malformed viewport bounds or site origin cannot become a live region", () => {
  for (const invalid of [{ ...browser_region, generation: -1 }, { ...browser_region, rect: { ...browser_region.rect, x: 1200 } }, { ...browser_region, origin: "https://name:password@example.test/path" }, { ...browser_region, viewport_height: 0 }]) assert.equal(read({ browser_region: invalid }).browserRegion, undefined)
  assert.equal(read(null).browserRegion, undefined)
})

test("PCD-08 an offscreen or hidden element retains its empty region until it is visible again", () => {
  const empty = { ...browser_region, rect: { x: 1280, y: 800, width: 0, height: 0 } }
  assert.deepEqual(read({ browser_region: empty }).browserRegion, empty)
  assert.equal(read({ browser_region: { ...empty, origin: "null" } }).browserRegion?.origin, "null")
})

// MP-08/09/10/11: a person's pending action has no provider watch countdown.
test("a pending owner card replaces internal wait and blocked status text", () => {
  const snapshot = readRoomSnapshot(recordedSessionStateReply({ session: { id: "r", agents: [{ id: "a" }],
    active_interactions: [{ surface: "card", card_type: "popup_browser_region", id: "i", agent_id: "a", asking_task_id: "task", message: "Review the page", choices: [{ id: "cancel", label: "Cancel" }] }],
    agent_work: [{ work_id: "task", agent_id: "a", state: "waiting", reason: "Waiting 15 minutes for an attributed result and condition_met receipt", wait: { deadline_ms: 99999 } }]
  }, agent_activity: {} }), "r")
  assert.deepEqual(snapshot.agents[0]!.banners, [])
})

test("a kernel task decision stays in its own agent pane", () => {
  const snapshot=readRoomSnapshot(recordedSessionStateReply({session:{id:"r",agents:[{id:"vercel",alias:"Vercel"},{id:"signup",alias:"Signup"}],
    active_interactions:[{ surface: "card", card_type: "popup_browser_region",id:"blocked-signup",kernel_operation_id:"work-blocked-signup-1",related_agent_id:"signup",message:"Finish signup",choices:[{id:"resume",label:"Resume"}]}]},agent_activity:{}}),"r")
  const panes=paneDecisions(snapshot.agents,snapshot.decisions)
  assert.deepEqual(panes.signup?.map(item=>item.id),["blocked-signup"])
  assert.equal(panes.vercel,undefined)
})

test("an explicitly associated task decision never moves to an unrelated pane", () => {
  const snapshot=readRoomSnapshot(recordedSessionStateReply({session:{id:"r",agents:[{id:"vercel",alias:"Vercel"}],
    active_interactions:[{ surface: "card", card_type: "popup_browser_region",id:"blocked-signup",kernel_operation_id:"work-blocked-signup-1",related_agent_id:"signup",message:"Finish signup",choices:[{id:"resume",label:"Resume"}]}]},agent_activity:{}}),"r")
  assert.deepEqual(paneDecisions(snapshot.agents,snapshot.decisions),{})
})

// subagentcards: a sub-agent at any depth is no agent of the Room; the kernel names the Room agent whose pane shows its card.
test("a sub-agent's owner card shows in the pane the kernel places it in", () => {
  const snapshot=readRoomSnapshot(recordedSessionStateReply({session:{id:"r",agents:[{id:"orch",alias:"orch"},{id:"other",alias:"other"}],
    active_interactions:[{ surface: "card", card_type: "popup_browser_region",id:"machine-acquisition-7",kernel_operation_id:"machine-acquisition-7",related_agent_id:"grandchild",shown_in_agent_id:"orch",message:"Acquire a machine at the connected service's quoted rate?",choices:[{id:"approve",label:"Approve"},{id:"deny",label:"Deny"}]}]},agent_activity:{}}),"r")
  assert.deepEqual(snapshot.decisions.map(item=>[item.agentId,item.shownInAgentId]),[["grandchild","orch"]])
  assert.deepEqual(paneDecisions(snapshot.agents,snapshot.decisions),{orch:[snapshot.decisions[0]]})
})

const room_browser = { session_id: "r", environment_id: "reserved-browser" }
test("a leased Room popup retains its exact authority through the interaction projection", () => {
  const item = read({ browser_region, room_browser })
  assert.deepEqual(item.browserRoom, room_browser)
  assert.deepEqual(item.browserRegion, browser_region)
  assert.equal(read({ browser_region }).browserRoom, undefined)
})
test("malformed Room authority never becomes a user-domain browser region", () => {
  for (const room_browser of [null, {}, {session_id:"r"}, {session_id:"",environment_id:"e"}, {session_id:" r",environment_id:"e"}]) {
    assert.equal(read({browser_region, room_browser}).browserRegion, undefined)
    assert.equal(read({browser_region, room_browser}).browserRoom, undefined)
  }
})
test("a kernel-operation card retains its Room authority when shown as a request", () => {
  const snapshot = readRoomSnapshot(recordedSessionStateReply({session:{id:"r",agents:[{id:"a"}],active_interactions:[{surface:"card",card_type:"popup_browser_region",id:"i",kernel_operation_id:"operation",related_agent_id:"a",message:"Complete the step",choices:[{id:"cancel",label:"Cancel"}],view:{browser_region,room_browser}}]},agent_activity:{}}),"r")
  assert.equal(snapshot.decisions.length, 1)
  assert.deepEqual(decisionAsRequest(snapshot.decisions[0]!, "a").browserRoom, room_browser)
})

test("Room browser authority preserves long wire-valid IDs without a client-only cap", () => {
  const room_browser={session_id:"room-"+"s".repeat(512),environment_id:"environment-"+"e".repeat(512)}
  assert.deepEqual(read({browser_region,room_browser}).browserRoom,room_browser)
  const decision=readRoomSnapshot(recordedSessionStateReply({session:{id:"r",agents:[{id:"a"}],active_interactions:[{surface:"card",card_type:"popup_browser_region",id:"i",kernel_operation_id:"operation",related_agent_id:"a",message:"Complete",choices:[{id:"cancel",label:"Cancel"}],view:{browser_region,room_browser}}]},agent_activity:{}}),"r").decisions[0]!
  assert.deepEqual(decisionAsRequest(decision,"a").browserRoom,room_browser)
})

test("a malformed Room view cannot recover an unscoped handoff target",()=>{
  const snapshot=readRoomSnapshot(recordedSessionStateReply({session:{id:"r",agents:[{id:"a"}],active_interactions:[{surface:"card",card_type:"popup_browser_region",id:"i",agent_id:"a",message:"Complete",choices:[{id:"cancel",label:"Cancel"}],view:{browser_region,room_browser:null},handoff:{target:{tab_id:"user-tab"}}}]},agent_activity:{}}),"r")
  assert.equal(snapshot.interactions[0]!.browserRegion,undefined);assert.equal(snapshot.interactions[0]!.browserTabId,undefined)
})
