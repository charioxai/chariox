// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createUserAppViewController } from "./user-app-view-controller.js"
import { appViewText } from "./user-app-view-outline.js"
import { passkeyPromptsFromEvent } from "./passkey-popup-controller.js"
import { answerUserDomainInteraction } from "./user-domain-interaction-api.js"
import { handleAppSlashCommand } from "./app-command-handler.js"
import { parseSlashCommand } from "./commands.js"

const view = { view_id: "v", installation_id: "fixture", generation: "g", origin: "https://app.invalid" }
function harness() {
  const requests: any[] = [], notices: string[] = []
  let views: any[] = []
  let interactions: any[] = [{ id: "a", level: "warning", message: "Allow fixture?", choices: [{id:"deny", label:"Deny"}] }]
  const original = { async send(request: any): Promise<any> {
    requests.push(request)
    if (request.OpenUserAppView) { views.push(view); return {UserAppViewOpened: {view}} }
    if (request.ListUserAppViews) return {UserAppViewsListed: {views}}
    if (request.CloseUserAppView) { views = views.filter(v => v.view_id !== request.CloseUserAppView.view_id); return {UserAppViewClosed: {view_id: request.CloseUserAppView.view_id}} }
    if (request.CallUserAppView) return {UserAppViewCallResult: {result: {ok:true},error:null}}
    if (request.SubscribeUserAppViews) return {UserAppViewsChanged: {cursor:1,views,interactions}}
    if (request.AnswerUserDomainInteraction) return {UserDomainInteractionAnswered: {interaction_id:request.AnswerUserDomainInteraction.interaction_id}}
    throw new Error("unexpected request")
  } }
  let client = original, opened = 0, closed = 0
  const controller = createUserAppViewController({ client: () => client, onView() {}, onOpen(){opened++}, onClose(){closed++}, scroll(){}, notify(v){notices.push(v)} })
  return { controller, original, requests, notices, counts:()=>[opened,closed], setViews(v:any[]){views=v}, setInteractions(v:any[]){interactions=v}, setClient(v:typeof client){client=v} }
}
function key(name:string, sequence?:string, extra:any={}) { return {name,sequence,...extra,preventDefault(){},stopPropagation(){}} }

test("room-list App opens client-native view without session and closes on dispose", async () => {
  const h = harness()
  try { assert.equal(await h.controller.handle(["open","fixture"]),true)
    assert.deepEqual(h.requests[0],{OpenUserAppView:{installation_id:"fixture"}})
    assert.match(h.controller.view().text,/App fixture · user domain/)
    assert.match(h.controller.view().text,/client native/)
    h.controller.hide(); assert.deepEqual(h.counts(),[1,1])
    assert.equal(h.requests.some(r=>r.CloseUserAppView),false)
  } finally { await h.controller.dispose() }
  assert.deepEqual(h.requests.at(-1),{CloseUserAppView:{view_id:"v"}})
})
test("App open uses user domain; the controller leaves invalid flags to the command parser",async()=>{
  const h=harness()
  try { assert.equal(await h.controller.handle(["open","fixture"]),true)
    assert.deepEqual(h.requests[0],{OpenUserAppView:{installation_id:"fixture"}})
    const count=h.requests.length
    assert.equal(await h.controller.handle(["open","fixture","--session","room"]),false)
    assert.equal(await h.controller.handle(["open","--session"]),false)
    assert.equal(h.requests.length,count)
  } finally {await h.controller.dispose()}
})
test("kernel switch rejects reads/actions and cleanup uses only the original client",async()=>{
  const h=harness();const foreign:any[]=[]
  try { await h.controller.handle(["view","open","fixture"])
    h.setClient({async send(r){foreign.push(r);throw Error("wrong kernel")}})
    await assert.rejects(h.controller.handle(["view","call","echo","{}"]),/previous kernel/)
    h.controller.handleKey(key("w",undefined,{ctrl:true}));await h.controller.idle();assert.equal(foreign.length,0)
  }finally{await h.controller.dispose()}
  assert.deepEqual(h.requests.at(-1),{CloseUserAppView:{view_id:"v"}})
})
test("closed or replaced generation rejects direct App calls",async()=>{
  const h=harness()
  try {await h.controller.handle(["view","open","fixture"]);h.setViews([{...view,generation:"g2"}])
    await assert.rejects(h.controller.handle(["view","call","echo","{}"]),/ended/)
  }finally{await h.controller.dispose()}
})
test("native instances list and show cleanly without reopening",async()=>{
  const h=harness()
  try {h.setViews([view]);await h.controller.handle(["views"])
    assert.match(h.controller.view().text,/client native/)
    await h.controller.handle(["view","show","v"])
    assert.match(h.controller.view().text,/View v/)
    assert.equal(h.requests.some(r=>r.OpenUserAppView),false)
  }finally{await h.controller.dispose()}
  assert.equal(h.requests.some(r=>r.CloseUserAppView),false)
})
test("direct keyboard command calls the existing App channel with parsed data",async()=>{
  const h=harness()
  try {await h.controller.handle(["view","open","fixture"]);await h.controller.handle(["view","call","echo",'{"text":"hi"}'])
    assert.deepEqual(h.requests.at(-1),{CallUserAppView:{view_id:"v",method:"echo",input:{text:"hi"}}})
    assert.deepEqual(h.notices,['{"ok":true}'])
    await assert.rejects(h.controller.handle(["view","call","echo","bad json"]),SyntaxError)
  }finally{await h.controller.dispose()}
})
test("owner approval choices are fetched from kernel, critical proof belongs only in popup",async()=>{
  const h=harness()
  try {await h.controller.handle(["view","approvals"]);assert.match(h.controller.view().text,/Allow fixture/)
    await assert.rejects(h.controller.handle(["view","answer","a","allow"]),/No such/)
    await h.controller.handle(["view","answer","a","deny"])
    assert.deepEqual(h.requests.at(-1),{AnswerUserDomainInteraction:{interaction_id:"a",choice_id:"deny",passkey:null,passkey_remember_minutes:null}})
    h.setInteractions([{id:"a",level:"critical",choices:[{id:"approve"}]}])
    await assert.rejects(h.controller.handle(["view","answer","a","approve"]),/F8/)
  }finally{await h.controller.dispose()}
})
test("App text escaping strips terminal control sequences",async()=>{
  const safe = appViewText("button\x1b[31m\x07safe")
  assert.doesNotMatch(safe,/[\x00-\x08\x0b-\x1f\x7f]/)
  assert.match(safe,/button.*safe/)
})
test("Ctrl+W explicitly closes; malformed or failed kernel open is rejected",async()=>{
  const h=harness()
  try {await h.controller.handle(["view","open","fixture"]);h.controller.handleKey(key("w",undefined,{ctrl:true}));await h.controller.idle()
    assert.equal(h.controller.ownsInput(),false);assert.match(h.notices[0]!,/closed/)
    h.setClient({async send(){return {UserAppViewOpened:{view:{view_id:"bad"}}}}})
    await assert.rejects(h.controller.handle(["view","open","fixture"]),/invalid App view/)
  }finally{await h.controller.dispose()}
})
test("session-less critical popup is flag gated; proof reply requires matching kernel acknowledgment",async()=>{
  const prompt={kind:"critical_approval",session_id:"",interaction_id:"a",title:"Allow?",message:"Fixture",approve_choice_id:"allow",refuse_choice_id:"deny",requested_at_ms:1,expires_at_ms:100}
  assert.deepEqual(passkeyPromptsFromEvent([prompt]),[]);assert.deepEqual(passkeyPromptsFromEvent([prompt],true),[prompt])
  assert.deepEqual(passkeyPromptsFromEvent([{...prompt,kind:"sudo"}],true),[])
  let request:any
  await answerUserDomainInteraction({async send(r){request=r;return {UserDomainInteractionAnswered:{interaction_id:"a"}}}},"a","allow",{passkey:"synthetic",rememberMinutes:5})
  assert.deepEqual(request,{AnswerUserDomainInteraction:{interaction_id:"a",choice_id:"allow",passkey:"synthetic",passkey_remember_minutes:5}})
  await assert.rejects(answerUserDomainInteraction({async send(){return {UserDomainInteractionAnswered:{interaction_id:"other"}}}},"a","deny"),/did not confirm/)
})
test("actual TUI slash handler opens user-domain App views with and without a Room", async () => {
  const h = harness()
  const room: any[] = []
  const deps = {userAppViews:h.controller,sendAppRequest:async(request:any)=>{room.push(request);return {}},appendNotice(){},flashFooter(){}}
  try {
    await handleAppSlashCommand(deps,parseSlashCommand("/app open fixture") as any)
    assert.deepEqual(h.requests[0],{OpenUserAppView:{installation_id:"fixture"}})
    await handleAppSlashCommand({...deps,currentAppSessionId:()=>"room"},parseSlashCommand("/app open fixture") as any)
    assert.deepEqual(room,[])
    assert.equal(h.requests.filter(r=>r.OpenUserAppView).length,2)
  } finally {await h.controller.dispose()}
})

test("user-app-view controller rejects null envelopes, non-array interactions, and kernel switch during close by id", async () => {
  const h = harness()
  try {
    h.setClient({ async send() { return { UserAppViewsListed: null } } })
    await assert.rejects(h.controller.handle(["views"]), /did not confirm/)

    h.setClient({ async send() { return { UserAppViewsChanged: { cursor: 1, views: [], interactions: "bad" } } } })
    await assert.rejects(h.controller.handle(["view", "answer", "a", "deny"]), /No such pending App approval choice/)

    let releaseList!: () => void
    const gate = new Promise<void>((resolve) => { releaseList = resolve })
    const foreignCalls: unknown[] = []
    h.setClient({
      async send(request: any) {
        if (request.ListUserAppViews) {
          await gate
          return { UserAppViewsListed: { views: [view] } }
        }
        return { UserAppViewClosed: { view_id: "v" } }
      },
    })
    const closing = h.controller.handle(["view", "close", "v"])
    h.setClient({ async send(request: any) { foreignCalls.push(request); return { UserAppViewClosed: { view_id: "v" } } } })
    releaseList()
    await assert.rejects(closing, /previous kernel/)
    assert.deepEqual(foreignCalls, [])
  } finally {
    await h.controller.dispose()
  }
})
