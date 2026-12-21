// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { RoomBrowserPage, RoomBrowserControl } from "./room-browser-page.js"
import type { RoomEnvironmentSnapshot, RoomEnvironmentInputTarget } from "./room-environment-requests.js"

function fixture() {
  const binding = { session_id:"room", environment_id:"environment" }
  let environment:RoomEnvironmentSnapshot = { ...binding, runtime_generation:7, lifecycle:"ready", health:[], viewport:{css_width:1600,css_height:1000,device_scale_factor:2,desktop_pixel_width:3200,desktop_pixel_height:2000,revision:11,last_actor_id:null}, actors:[], pointers:[], tabs:[{tab_id:"leased-tab",url:"https://example.test",title:"Page",document_revision:19,focused:true}], focused_tab_id:"leased-tab", actions:[], input_ownership:[], pending_input_takeovers:[], event_cursor:1 }
  let contentRect={x:80,y:160,width:2560,height:1600},failedReads=0,failedReleases=0
  let busy=false,changeRuntimeDuringTakeover=false
  const same=(a:RoomEnvironmentInputTarget,b:RoomEnvironmentInputTarget)=>a.kind===b.kind&&(a.kind!=="browser_tab"||b.kind==="browser_tab"&&a.id===b.id)
  const requests: Record<string, unknown>[] = []
  const client = { localDaemonProtocolVersion:1020, async send<T>(request:unknown):Promise<T> {
    const r = request as Record<string, unknown>;requests.push(r)
    if (r.GetRoomEnvironmentState) {if(failedReads-->0)throw Error("Read temporarily unavailable");return {RoomEnvironmentState:{environment}} as T}
    if (r.GetRoomEnvironmentTabAccessibility) return {RoomEnvironmentTabAccessibility:{accessibility:{session_id:"room",tab_id:"leased-tab",document_revision:19,display_binding:{environment_id:"environment",runtime_generation:7,viewport_revision:11,document_revision:19,browser_generation:5,document_id:"browser-doc",content_rect:contentRect,css_width:1280,css_height:800}}}} as T
    // Exact pinned28f human_browser_action_runtime_state.rs:176: activation needs this BrowserTab, not Desktop authority.
    if (r.SubmitRoomEnvironmentBrowserAction) {const tab=(r.SubmitRoomEnvironmentBrowserAction as {action:{tab_id:string}}).action.tab_id;if(!environment.input_ownership.some(o=>o.target.kind==="browser_tab"&&o.target.id===tab&&o.actor_id==="human"))throw Error("input_takeover_required");environment={...environment,focused_tab_id:tab};return {RoomEnvironmentActionSubmitted:{action_id:"show",environment}} as T}
    if (r.RequestRoomEnvironmentInputTakeover) {
      const target=(r.RequestRoomEnvironmentInputTakeover as {target:RoomEnvironmentInputTarget}).target
      const owner=environment.input_ownership.find(o=>same(o.target,target))
      if(owner&&owner.actor_id!=="human")throw Error("input_owned_by_another_actor")
      if(!owner&&busy){environment={...environment,pending_input_takeovers:[{target,human_actor_id:"human",blocking_action_ids:["running-action"]}]};return{RoomEnvironmentTakeoverUpdated:{outcome:{state:"cancellation_required",action_ids:["running-action"]},environment}} as T}
      environment={...environment,runtime_generation:environment.runtime_generation+(changeRuntimeDuringTakeover?1:0),input_ownership:[...environment.input_ownership.filter(o=>!same(o.target,target)),{target,actor_id:"human"}]};changeRuntimeDuringTakeover=false;return {RoomEnvironmentTakeoverUpdated:{outcome:{state:"granted"},environment}} as T
    }
    if (r.SubmitRoomEnvironmentAction) return {RoomEnvironmentActionSubmitted:{action_id:"type",environment}} as T
    if (r.ReleaseRoomEnvironmentInput) {if(failedReleases-->0)throw Error("Release temporarily unavailable");const target=(r.ReleaseRoomEnvironmentInput as {target:RoomEnvironmentInputTarget}).target;if(!environment.input_ownership.some(o=>same(o.target,target)&&o.actor_id==="human"))throw Error("input_not_owned");environment={...environment,input_ownership:environment.input_ownership.filter(o=>!same(o.target,target))};return {RoomEnvironmentInputReleased:{environment}} as T}
    throw Error("Unexpected unscoped request")
  } }
  return { binding, client, requests, get environment(){return environment}, set environment(v){environment=v}, get contentRect(){return contentRect},set contentRect(v){contentRect=v},set busy(v:boolean){busy=v},set changeRuntimeDuringTakeover(v:boolean){changeRuntimeDuringTakeover=v},finishAction:()=>{busy=false;environment={...environment,input_ownership:[...environment.input_ownership,...environment.pending_input_takeovers.map(p=>({target:p.target,actor_id:p.human_actor_id}))],pending_input_takeovers:[]}},agentInput:()=>{if(environment.input_ownership.some(o=>o.target.kind==="desktop")||environment.pending_input_takeovers.some(o=>o.target.kind==="desktop"))throw Error("human takeover blocks agent");return"accepted"},failRead:()=>{failedReads=1},failRelease:()=>{failedReleases=1},page:new RoomBrowserPage(client,binding,"leased-tab","room") }
}
test("leased page activation, typing and release use only the exact Room action contract", async () => {
  const f=fixture(), frame=f.page.frame(await f.page.activate())
  await f.page.input(frame,{kind:"keyboard_text",text:"dummy"});await f.page.release()
  const input=f.requests.find(r=>r.SubmitRoomEnvironmentAction)!.SubmitRoomEnvironmentAction as Record<string,unknown>
  assert.equal(input.session_id,"room");assert.equal(input.runtime_generation,7);assert.equal(input.viewport_revision,11)
  assert.deepEqual(input.action,{kind:"keyboard_text",text:"dummy"})
  assert(f.requests.every(r=>!r.KernelBrowser));assert(f.requests.some(r=>r.ReleaseRoomEnvironmentInput))
})
test("an already-focused card opens without unauthorized tab activation or takeover",async()=>{
 const f=fixture();await f.page.activate()
 assert(!f.requests.some(r=>r.SubmitRoomEnvironmentBrowserAction||r.RequestRoomEnvironmentInputTakeover))
})
test("changing focus acquires and retires the exact BrowserTab authority required by pinned28f",async()=>{
 const f=fixture();f.environment={...f.environment,focused_tab_id:"other"}
 await f.page.activate();await f.page.release()
 const takeover=f.requests.find(r=>r.RequestRoomEnvironmentInputTakeover)!.RequestRoomEnvironmentInputTakeover as {target:unknown}
 assert.deepEqual(takeover.target,{kind:"browser_tab",id:"leased-tab"})
 assert.deepEqual(f.environment.input_ownership,[])
})
test("a desktop takeover pending at dismissal is followed until grant and then released for agent input",async()=>{
 const f=fixture();f.busy=true
 await assert.rejects(()=>f.page.input(f.page.frame(f.environment),{kind:"keyboard_text",text:"dummy"}),/busy|pending|finish/)
 await assert.rejects(()=>f.page.release(),/pending|finish/)
 assert(!f.requests.some(r=>r.ReleaseRoomEnvironmentInput))
 f.finishAction();await f.page.release()
 assert.equal(f.agentInput(),"accepted");assert.equal(f.requests.filter(r=>r.ReleaseRoomEnvironmentInput).length,1)
})
test("a second input after a delayed grant still belongs to this card's control lifetime",async()=>{
 const f=fixture();f.busy=true;const frame=f.page.frame(f.environment)
 await assert.rejects(()=>f.page.input(frame,{kind:"keyboard_text",text:"first"}),/busy|pending|finish/)
 f.finishAction();await f.page.input(frame,{kind:"keyboard_text",text:"second"});await f.page.release()
 assert.equal(f.agentInput(),"accepted")
})
test("an existing human pending takeover is never appropriated by a new card",async()=>{
 const f=fixture();f.busy=true;f.environment={...f.environment,pending_input_takeovers:[{target:{kind:"desktop"},human_actor_id:"human",blocking_action_ids:["running-action"]}]}
 await assert.rejects(()=>f.page.input(f.page.frame(f.environment),{kind:"keyboard_text",text:"dummy"}),/busy|pending|finish/)
 f.finishAction();await f.page.release()
 assert(!f.requests.some(r=>r.ReleaseRoomEnvironmentInput));assert.equal(f.environment.input_ownership[0]!.actor_id,"human")
})
test("dismissed activation also follows and retires its pending BrowserTab control",async()=>{
 const f=fixture();f.busy=true;f.environment={...f.environment,focused_tab_id:"other"}
 await assert.rejects(()=>f.page.activate(),/pending|finish/)
 await assert.rejects(()=>f.page.release(),/pending|finish/)
 f.finishAction();await f.page.release()
 assert.deepEqual(f.environment.input_ownership,[])
 assert.deepEqual((f.requests.find(r=>r.ReleaseRoomEnvironmentInput)!.ReleaseRoomEnvironmentInput as {target:unknown}).target,{kind:"browser_tab",id:"leased-tab"})
})
test("shared full-tab BrowserTab control cannot strand this card's separate Desktop ownership",async()=>{
 const f=fixture(),control=new RoomBrowserControl(),card=new RoomBrowserPage(f.client,f.binding,"leased-tab","room",()=>true,control),full=new RoomBrowserPage(f.client,f.binding,"leased-tab","room",()=>true,control)
 await card.input(card.frame(f.environment),{kind:"keyboard_text",text:"card"})
 f.environment={...f.environment,focused_tab_id:"other"};await full.activate()
 await card.release();assert(!f.environment.input_ownership.some(o=>o.target.kind==="desktop"));assert(f.environment.input_ownership.some(o=>o.target.kind==="browser_tab"))
 await full.release();assert.deepEqual(f.environment.input_ownership,[])
})
test("a stale frame after an effectful takeover refuses input but still retires its newly granted control",async()=>{
 const f=fixture(),frame=f.page.frame(f.environment);f.changeRuntimeDuringTakeover=true
 await assert.rejects(()=>f.page.input(frame,{kind:"keyboard_text",text:"stale"}),/runtime|changed/)
 assert(!f.requests.some(r=>r.SubmitRoomEnvironmentAction))
 await f.page.release();assert.deepEqual(f.environment.input_ownership,[])
})
test("activation and typing preserve pre-existing human BrowserTab control",async()=>{
 const f=fixture();f.environment={...f.environment,focused_tab_id:"other",input_ownership:[{target:{kind:"browser_tab",id:"leased-tab"},actor_id:"human"}]}
 await f.page.activate();await f.page.input(f.page.frame(f.environment),{kind:"keyboard_text",text:"dummy"});await f.page.release()
 assert.deepEqual(f.environment.input_ownership,[{target:{kind:"browser_tab",id:"leased-tab"},actor_id:"human"}])
})
test("an old-runtime view cannot block retirement of a new-runtime control lifetime",async()=>{
 const f=fixture(),control=new RoomBrowserControl(),old=new RoomBrowserPage(f.client,f.binding,"leased-tab","room",()=>true,control),current=new RoomBrowserPage(f.client,f.binding,"leased-tab","room",()=>true,control)
 await old.input(old.frame(f.environment),{kind:"keyboard_text",text:"old"})
 f.environment={...f.environment,runtime_generation:8,input_ownership:[]}
 await current.input(current.frame(f.environment),{kind:"keyboard_text",text:"current"});await current.release();await old.release()
 assert.deepEqual(f.environment.input_ownership,[])
})
test("foreign Room or replaced environment never falls back to the user's browser", async () => {
  const f=fixture();assert.throws(()=>new RoomBrowserPage(f.client,f.binding,"leased-tab","foreign"),/another Room/)
  f.environment={...f.environment,environment_id:"replacement"};await assert.rejects(()=>f.page.activate(),/environment|binding/)
  assert.equal(f.requests.length,1)
})
test("a reload, viewport change or different focused Tab refuses old-frame input before takeover", async () => {
  for(const change of ["runtime","viewport","document","focus"]){
    const f=fixture(),frame=f.page.frame(await f.page.read())
    if(change==="runtime")f.environment={...f.environment,runtime_generation:8}
    if(change==="viewport")f.environment={...f.environment,viewport:{...f.environment.viewport,revision:12}}
    if(change==="document")f.environment={...f.environment,tabs:[{...f.environment.tabs[0]!,document_revision:20}]}
    if(change==="focus")f.environment={...f.environment,focused_tab_id:"other"}
    await assert.rejects(()=>f.page.input(frame,{kind:"keyboard_text",text:"dummy"}),/changed|Show/)
    assert(!f.requests.some(r=>r.RequestRoomEnvironmentInputTakeover||r.SubmitRoomEnvironmentAction))
  }
})

test("closing the crop cannot release control acquired by its full-tab continuation",async()=>{
  const f=fixture(),control=new RoomBrowserControl()
  const card=new RoomBrowserPage(f.client,f.binding,"leased-tab","room",()=>true,control)
  const full=new RoomBrowserPage(f.client,f.binding,"leased-tab","room",()=>true,control)
  const frame=card.frame(await card.read())
  await card.input(frame,{kind:"keyboard_text",text:"card"})
  await full.input(frame,{kind:"keyboard_text",text:"full"})
  await card.release();assert.equal(f.requests.filter(r=>r.ReleaseRoomEnvironmentInput).length,0)
  await full.release();assert.equal(f.requests.filter(r=>r.ReleaseRoomEnvironmentInput).length,1)
})

test("card input refreshes the measured binding before converting document CSS to Room desktop actions",async()=>{
  const f=fixture(),frame=f.page.frame(await f.page.read())
  const region={tab_id:"leased-tab",generation:5,document_id:"browser-doc",viewport_width:1280,viewport_height:800} as import("./room-display-types.js").RoomBrowserRegion
  const shown=await f.page.presentation(region)
  await f.page.inputRegion(frame,region,{kind:"click",x:100,y:50},shown.presentation)
  const input=f.requests.find(r=>r.SubmitRoomEnvironmentAction)!.SubmitRoomEnvironmentAction as Record<string,unknown>
  assert.deepEqual(input.action,{kind:"pointer_click",x:140,y:130,button:"left",click_count:1})
  const measurement=f.requests.reduce((last,r,index)=>r.GetRoomEnvironmentTabAccessibility?index:last,-1)
  assert(measurement>f.requests.findIndex(r=>r.RequestRoomEnvironmentInputTakeover));assert(measurement<f.requests.findIndex(r=>r.SubmitRoomEnvironmentAction))
})

test("closing a card preserves human control already held before this flow",async()=>{
 const f=fixture();f.environment={...f.environment,input_ownership:[{target:{kind:"desktop"},actor_id:"human"}]}
 const frame=f.page.frame(await f.page.read());await f.page.input(frame,{kind:"keyboard_text",text:"dummy"});await f.page.release()
 assert(!f.requests.some(r=>r.ReleaseRoomEnvironmentInput))
})

test("flow-owned control releases after its original Tab and view close",async()=>{
 const f=fixture();let live=true
 const page=new RoomBrowserPage(f.client,f.binding,"leased-tab","room",()=>live)
 await page.input(page.frame(await page.read()),{kind:"keyboard_text",text:"dummy"})
 live=false;f.environment={...f.environment,lifecycle:"stopping",tabs:[],focused_tab_id:""}
 await page.release();await page.release()
 assert.equal(f.requests.filter(r=>r.ReleaseRoomEnvironmentInput).length,1)
})

test("a failed cleanup read or release retains ownership for a later retry",async()=>{
 for(const failure of ["read","release"]){
  const f=fixture();await f.page.input(f.page.frame(await f.page.read()),{kind:"keyboard_text",text:"dummy"})
  if(failure==="read")f.failRead();else f.failRelease()
  await assert.rejects(()=>f.page.release(),/temporarily unavailable/)
  await f.page.release();await f.page.release()
  assert.equal(f.requests.filter(r=>r.ReleaseRoomEnvironmentInput).length,failure==="read"?1:2)
  assert.deepEqual(f.environment.input_ownership,[])
 }
})

test("cleanup does not release replacement actor or restarted-runtime control",async()=>{
 for(const change of ["actor","runtime"]){
  const f=fixture();await f.page.input(f.page.frame(await f.page.read()),{kind:"keyboard_text",text:"dummy"})
  f.environment=change==="actor"?{...f.environment,input_ownership:[{target:{kind:"desktop"},actor_id:"another-human"}]}:{...f.environment,runtime_generation:8}
  await f.page.release();assert(!f.requests.some(r=>r.ReleaseRoomEnvironmentInput))
 }
})

test("same-document native movement refuses input until its new measurement is presented",async()=>{
 const f=fixture(),frame=f.page.frame(await f.page.read())
 const region={tab_id:"leased-tab",generation:5,document_id:"browser-doc",viewport_width:1280,viewport_height:800} as import("./room-display-types.js").RoomBrowserRegion
 const shown=await f.page.presentation(region)
 f.contentRect={...f.contentRect,x:240,y:200}
 await assert.rejects(()=>f.page.inputRegion(frame,region,{kind:"click",x:100,y:50},shown.presentation),/moved|presented/)
 assert(!f.requests.some(r=>r.SubmitRoomEnvironmentAction))
 const current=await f.page.presentation(region)
 await f.page.inputRegion(frame,region,{kind:"click",x:100,y:50},current.presentation)
 const input=f.requests.find(r=>r.SubmitRoomEnvironmentAction)!.SubmitRoomEnvironmentAction as Record<string,unknown>
 assert.deepEqual(input.action,{kind:"pointer_click",x:220,y:150,button:"left",click_count:1})
 await f.page.release()
})
