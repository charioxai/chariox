// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-11: authority-sensitive native dispatch, without page values.
import test from "node:test";
import assert from "node:assert/strict";
import { inputHostTab, settleTabScroll, waitForScrollSettle } from "./kernel-browser-input.mjs";

function fixture(protectedTarget = false) {
  const sent = [];
  const connection = { send: async (method, params) => {
    sent.push({ method, params });
    if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "f", loaderId: "doc" } } };
    if (method === "Page.createIsolatedWorld") return { executionContextId: 7 };
    if (method === "Runtime.evaluate") return { result: { value: protectedTarget } };
    return {};
  } };
  return { sent, browser: { resolvePageTarget: async () => ({ connection, sessionId: "s" }), inputCapture: { run: async (_c, _s, fn) => fn() } } };
}
const tab = { target_id: "t", document_id: "doc" };
test("MP-11: retained typing, keys and clicks dispatch identically to focused input", async () => {
  for (const input of [{kind:'click',x:1,y:2},{kind:'text',text:'fixture'},
    ...['Tab','Shift+Tab','Enter','Space','Delete','Backspace','ArrowLeft','Home','a','Escape'].map(key=>({kind:'key',key}))]) {
    const focused=fixture(), retained=fixture();
    await inputHostTab(focused.browser,tab,input);
    await inputHostTab(retained.browser,tab,input,{retained:true});
    assert.deepEqual(retained.sent,focused.sent);
    assert(retained.sent.some(({method})=>method.startsWith('Input.')));
    assert(!retained.sent.some(({method})=>method.startsWith('DOMDebugger.')));
  }
});
test("MP-08: retained wheel and focused clicks proceed",async()=>{
  const {browser,sent}=fixture(false);
  await inputHostTab(browser,tab,{kind:'scroll',x:1,y:2,delta_x:0,delta_y:100},{retained:true});
  await inputHostTab(browser,tab,{kind:'click',x:1,y:2});
  assert.deepEqual(sent.filter(call=>call.method.startsWith('Input.')).map(call=>call.params.type),['mouseWheel','mousePressed','mouseReleased']);
});
test("MP-08/MP-11: focused paired Tab releases before reporting revocation",async()=>{
  const {browser,sent}=fixture(false);
  const cancellation=new AbortController();
  const {connection}=await browser.resolvePageTarget();
  const send=connection.send;
  connection.send=async(method,params)=>{
    const result=await send(method,params);
    if(method==='Input.dispatchKeyEvent' && params.type==='keyDown') cancellation.abort();
    return result;
  };
  await assert.rejects(inputHostTab(browser,tab,{kind:'key',key:'Tab'},{signal:cancellation.signal}),{code:'browser_action_cancelled'});
  assert.equal(sent.filter(call=>call.method==='Input.dispatchKeyEvent').length,2);
});

// A-L23: typing is the person's own (or a benign agent's); secrets on screen are masked at egress, not by refusing keys.
test("A-L23: text, keys and chords reach password, one-time-code and card fields without a focus read", async () => {
  for (const retained of [false, true]) for (const input of [
    {kind:'text',text:'fixture'}, ...['a','é','😀',' ', 'Enter','Space'].map(key=>({kind:'key',key})), {kind:'key',key:'v',modifiers:2},
  ]) {
    const {browser,sent}=fixture(true);
    await inputHostTab(browser,tab,input,{retained});
    assert(sent.some(({method})=>method.startsWith('Input.')),JSON.stringify(input));
    assert(!sent.some(({method})=>method==='Runtime.evaluate'),'no page read before a key');
  }
});
test("MP-08/MP-11: protected targets keep non-text navigation", async () => {
  for (const key of ['Tab','Shift+Tab','ArrowLeft','ArrowRight','Home','End','Escape']) {
    const {browser,sent}=fixture(true);
    await inputHostTab(browser,tab,{kind:'key',key});
    assert.deepEqual(sent.filter(({method})=>method.startsWith('Input.')).map(({params})=>params.type),['keyDown','keyUp']);
  }
});

test('MP-11: an asynchronous live mirror guard fences physical dispatch',async()=>{
  let release,entered,dispatches=0,guards=0,captured=false;
  const held=new Promise(resolve=>release=resolve),started=new Promise(resolve=>entered=resolve);
  const connection={async send(method){if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'frame',loaderId:'d'}}};assert.equal(method,'Input.dispatchMouseEvent');return {};}};
  const browser={async resolvePageTarget(){return {connection,sessionId:'s'}},inputCapture:{async run(_connection,_session,operation){captured=true;return operation()}}};
  const pending=inputHostTab(browser,{target_id:'t',document_id:'d'},{kind:'mirror'},{onDispatch(){dispatches++},resolveMirror:async()=>({input:{kind:'click',x:10,y:10},guard(){assert(captured);guards++;entered();return held}})});
  try{await started;await new Promise(resolve=>setImmediate(resolve));assert.equal(dispatches,0,'MP-11: live guard must settle before either physical event');}finally{release();await pending;}
  assert.equal(dispatches,1);assert.equal(guards,1,'MP-08/MP-11: the final admission guard precedes the ordered press/release pair');
});

test('A-L23: IME composition reaches a protected field after the final mirror guard',async()=>{
 const {browser,sent}=fixture(true);let guarded=false;
 await inputHostTab(browser,tab,{kind:'mirror'},{resolveMirror:async()=>({
  guard:async()=>{guarded=true;},
  perform:send=>send('Input.imeSetComposition',{text:'文',selectionStart:1,selectionEnd:1}),
 })});
 assert(guarded);assert.equal(sent.filter(x=>x.method==='Input.imeSetComposition').length,1);
});

test('MP-08/MP-11: native navigation and editing keys carry their Chromium virtual key codes',async()=>{
 const codes={Tab:9,Enter:13,Escape:27,Backspace:8,Delete:46,ArrowLeft:37,ArrowRight:39,ArrowUp:38,ArrowDown:40,Home:36,End:35};
 for(const [key,code]of Object.entries(codes)){
   const events=[];const connection={async send(method,params){if(method==='Page.getFrameTree')return {frameTree:{frame:{loaderId:'d'}}};if(method==='Input.dispatchKeyEvent'){events.push(params);return {}};if(method==='Page.createIsolatedWorld')return {executionContextId:7};if(method==='Runtime.evaluate')return {result:{value:false}};throw Error(`unexpected ${method}`)}};
   const browser={async resolvePageTarget(){return {connection,sessionId:'s'}},inputCapture:{run(_c,_s,fn){return fn()}}};
   await inputHostTab(browser,{target_id:'t',document_id:'d'},{kind:'key',key});
   assert.deepEqual(events.map(e=>e.windowsVirtualKeyCode),[code,code]);assert.deepEqual(events.map(e=>e.type),['keyDown','keyUp']);
 }
});
// MP-08/MP-10: a deferred wheel ack lets the next ordered input dispatch while
// the renderer acknowledges the previous one; the document fence still runs first.
test('MP-08/MP-10 asynchronous scroll returns after an ordered, fenced dispatch without the renderer ack',async()=>{
  const {browser,sent}=fixture();const {connection}=await browser.resolvePageTarget();const send=connection.send;
  let release;const acked=new Promise(r=>release=r);
  connection.send=async(method,params)=>{if(method==='Input.dispatchMouseEvent'){sent.push({method,params});await acked;return {}}return send(method,params)};
  let dispatched=0;
  const result=await inputHostTab(browser,tab,{kind:'scroll',x:10,y:10,delta_x:0,delta_y:120},{asyncScroll:true,onDispatch:()=>{dispatched++;}});
  assert.ok(result.ack instanceof Promise,'lane work returns before the renderer ack');
  assert.equal(dispatched,1);
  const methods=sent.map(x=>x.method);assert.ok(methods.indexOf('Page.getFrameTree')<methods.indexOf('Input.dispatchMouseEvent'),'document fence precedes dispatch');
  release();await result.ack;
  assert.equal(await inputHostTab(browser,tab,{kind:'scroll',x:10,y:10,delta_x:0,delta_y:120}),undefined,'synchronous callers still await the ack');
});
// r55: the page session's ordered navigation events prove the document, so a person's native wheel is not held 5 s by a
// busy renderer's Page.getFrameTree. Without a proof (a navigation in flight) the renderer is still asked.
test('MP-08/MP-10/MP-11 a native wheel is fenced by the ordered navigation events when they prove the document',async()=>{
  const {browser,sent}=fixture();const {connection}=await browser.resolvePageTarget();const wheels=[];
  browser.currentPageFrame=()=>({connection,sessionId:'s',frame:{id:'f',loaderId:'doc'}});
  await inputHostTab(browser,tab,{kind:'scroll',x:10,y:20,delta_x:0,delta_y:-240},{nativeWheel:(...a)=>{wheels.push(a);return true}});
  assert.deepEqual(wheels,[[10,20,0,-2]]);assert.equal(sent.some(x=>x.method==='Page.getFrameTree'),false,'no renderer round trip');
  browser.currentPageFrame=()=>({connection,sessionId:'s',frame:{id:'f',loaderId:'moved'}});
  await assert.rejects(inputHostTab(browser,tab,{kind:'scroll',x:10,y:20,delta_x:0,delta_y:-240},{nativeWheel:()=>true}),error=>error.code==='stale_document_reference');
  assert.equal(sent.some(x=>x.method==='Page.getFrameTree'),false,'a moved document is refused from the events too');
  browser.currentPageFrame=()=>undefined;wheels.length=0;
  await inputHostTab(browser,tab,{kind:'scroll',x:10,y:20,delta_x:0,delta_y:-240},{nativeWheel:(...a)=>{wheels.push(a);return true}});
  assert.equal(sent.some(x=>x.method==='Page.getFrameTree'),true,'no proof: the renderer is asked');
});
// r55: a wheel needs no page focus: it must not wait for the renderer to re-enable focus emulation (5 s on a busy page).
test('MP-08/MP-10/MP-11 a wheel does not resume focus emulation before it is sent, a key does',async()=>{
  const {browser}=fixture();const options=[];
  browser.inputCapture.run=async(_c,_s,fn,opts)=>{options.push(opts);return fn()};
  await inputHostTab(browser,tab,{kind:'scroll',x:10,y:20,delta_x:0,delta_y:120},{});
  await inputHostTab(browser,tab,{kind:'key',key:'Tab'},{});
  assert.equal(options[0]?.resumeFocus,false);assert.notEqual(options[1]?.resumeFocus,false);
});
// MP-08/MP-10: wheel notches use the owned display after the same fences;
// unavailable native input keeps precise CDP deltas or fails closed.
test('MP-08/MP-10 notch wheel input routes to the owned display after the document fence',async()=>{
  const {browser,sent}=fixture();const wheels=[];let dispatched=0;
  await inputHostTab(browser,tab,{kind:'scroll',x:10,y:20,delta_x:0,delta_y:-240},{nativeWheel:(...a)=>{wheels.push(a);return true},onDispatch:()=>{dispatched++;}});
  assert.deepEqual(wheels,[[10,20,0,-2]]);assert.equal(dispatched,1);
  assert.ok(sent.some(x=>x.method==='Page.getFrameTree'),'document fence ran');assert.equal(sent.filter(x=>x.method==='Input.dispatchMouseEvent').length,0);
  await inputHostTab(browser,tab,{kind:'scroll',x:10,y:20,delta_x:0,delta_y:37},{nativeWheel:()=>false});
  assert.equal(sent.filter(x=>x.method==='Input.dispatchMouseEvent').length,1);
  await inputHostTab(browser,tab,{kind:'scroll',x:10,y:20,delta_x:0,delta_y:120},{nativeWheel:()=>false});
  assert.equal(sent.filter(x=>x.method==='Input.dispatchMouseEvent').length,2,'MP-11: refused native input falls back to CDP');
});

// MP-08/MP-10: only exact mouse-wheel steps use native notches.
test('MP-08/MP-10 viewer mouse-wheel steps map to native notches',async()=>{
 const {notches}=await import('./kernel-browser-input.mjs');
 assert.deepEqual([120,-240,100,-100,200,53,-80,0].map(notches),[1,-2,null,null,null,null,null,0]);
 assert.deepEqual([1,-12,37,49].map(notches),[null,null,null,null]);
});

test('MP-08/MP-10: precise wheel motion preserves its distance and direction',async()=>{
 const {browser,sent}=fixture(),wheels=[];let dispatched=0;
 const deltas=[1,16,37,49,53,80,100,200,-1,-16,-37,-49,-53,-80,-100,-200];
 for(const delta_y of deltas)await inputHostTab(browser,tab,{kind:'scroll',x:10,y:20,delta_x:0,delta_y},{nativeWheel:(...args)=>{wheels.push(args);return true;},onDispatch:()=>{dispatched++;}});
 assert.deepEqual(wheels,[],'a trackpad pixel must not become a whole native wheel notch');
 assert.deepEqual(sent.filter(call=>call.method==='Input.dispatchMouseEvent').map(call=>call.params.deltaY),deltas);
 assert.equal(dispatched,deltas.length);
 assert.ok(sent.some(call=>call.method==='Page.getFrameTree'),'the document fence is retained');
});
// MP-08/MP-10: viewer clicks on the owned display use XTest after the fence.
test('MP-08/MP-10 viewer click routes to the owned display after the document fence; refusal falls back to CDP',async()=>{
  const {browser,sent}=fixture();const clicks=[];let dispatched=0;
  await inputHostTab(browser,tab,{kind:'click',x:10,y:20},{nativeClick:(...a)=>{clicks.push(a);return true},onDispatch:()=>{dispatched++;}});
  assert.deepEqual(clicks,[[10,20]]);assert.equal(dispatched,1);
  assert.ok(sent.some(x=>x.method==='Page.getFrameTree'),'document fence ran');assert.equal(sent.filter(x=>x.method==='Input.dispatchMouseEvent').length,0);
  await inputHostTab(browser,tab,{kind:'click',x:10,y:20},{nativeClick:()=>false});
  assert.equal(sent.filter(x=>x.method==='Input.dispatchMouseEvent').length,2,'MP-11: refused native click falls back to CDP press/release');
  // MP-11 (review #893 P2): the worker's asynchronous refusal also falls back.
  await inputHostTab(browser,tab,{kind:'click',x:10,y:20},{nativeClick:async()=>false,onDispatch:()=>{dispatched++;}});
  assert.equal(sent.filter(x=>x.method==='Input.dispatchMouseEvent').length,4,'MP-11: a covered owned window refuses; CDP reaches the renderer');
  // MP-11 (review #893 @8067044d1 P2): a native click/wheel whose reply was
  // lost may have been dispatched: it is never replayed via CDP.
  const uncertain=async()=>{throw Object.assign(Error('MP-11: native input outcome uncertain'),{code:'native_input_uncertain'})};
  const before=dispatched;
  await inputHostTab(browser,tab,{kind:'click',x:10,y:20},{nativeClick:uncertain,onDispatch:()=>{dispatched++;}});
  await inputHostTab(browser,tab,{kind:'scroll',x:10,y:20,delta_x:0,delta_y:120},{nativeWheel:uncertain,onDispatch:()=>{dispatched++;}});
  assert.equal(sent.filter(x=>x.method==='Input.dispatchMouseEvent').length,4,'MP-11: no CDP replay of an uncertain native action');
  assert.equal(dispatched,before+2,'the uncertain action counts as dispatched once');
});
// r67: a busy renderer (a snapshot in flight) answers document.hasFocus() late. Once a read has proven the page holds
// focus for this document, the next keys do not wait for it while Chrome's own UI holds no claim.
test('MP-08/MP-10 r67 a known page focus does not wait for a busy renderer',async()=>{
  const delay=ms=>new Promise(resolve=>setTimeout(resolve,ms));
  const state={documentId:'doc'};
  const connection={send:async(method)=>{
    if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f',loaderId:state.documentId}}};
    if(method==='Page.createIsolatedWorld')return {executionContextId:7};
    if(method==='Runtime.evaluate'){await delay(400);return {result:{value:true}};}
    return {};}};
  const browser={chariox_window_keys:new Set(['t']),resolvePageTarget:async()=>({connection,sessionId:'s'}),inputCapture:{run:async(_c,_s,fn)=>fn()}};
  const press=async(chromeFocused=()=>false)=>{
    const keys=[],at=performance.now();
    await inputHostTab(browser,{target_id:'t',document_id:state.documentId},{kind:'key',key:'a'},{nativeKey:(...a)=>{keys.push(a);return true},chromeFocused});
    assert.equal(keys.length,1);
    return performance.now()-at;
  };
  assert.ok(await press()>=380,'without a proof the key waits for the read');
  const proven=await press();
  assert.ok(proven<250,`a proven focus does not wait for a busy renderer (${proven|0} ms)`);
  assert.ok(await press(()=>true)>=380,'a Chrome UI focus claim voids the proof');
  state.documentId='doc2';
  assert.ok(await press()>=380,'the proof is for one document');
});
// Row 1743: after an address opened a page, Chrome's address field still holds the window's keyboard, while the page
// says that it has the focus: Enter pressed on the window loaded the page again and dropped what was typed.
test('a key goes straight to the page until a click pressed on the window gave the page its keyboard',async()=>{
  const {browser,sent}=fixture(),pressed=[];
  const {connection}=await browser.resolvePageTarget(),send=connection.send;
  connection.send=async(m,p)=>m==='Runtime.evaluate'&&p.expression==='document.hasFocus()'?{result:{value:true}}:send(m,p);
  const key=(name,modifiers)=>inputHostTab(browser,tab,{kind:'key',key:name,...(modifiers?{modifiers}:{})},{nativeKey:(...a)=>{pressed.push(a);return true}});
  const toPage=()=>sent.filter(x=>x.method==='Input.dispatchKeyEvent'&&x.params.type==='keyDown').map(x=>[x.params.key,x.params.modifiers??0]);
  await key('Enter');await key('Enter',8);await key('ArrowLeft',8);
  assert.deepEqual([pressed,toPage()],[[],[['Enter',0],['Enter',8],['ArrowLeft',8]]]);
  await inputHostTab(browser,tab,{kind:'click',x:10,y:20},{nativeClick:()=>false});
  await key('Enter');assert.equal(pressed.length,0,'a click that did not reach the window changes nothing');
  await inputHostTab(browser,tab,{kind:'click',x:10,y:20},{nativeClick:()=>true});
  await key('Enter');assert.deepEqual(pressed,[[0xff0d,false]]);assert.equal(toPage().length,4);
});
// MP-08/MP-10: viewer keys on the owned display use XTest after the document,
// and focus fences; anything else stays on CDP.
test('MP-08/MP-10 viewer keys route to the owned display only for a focused page',async()=>{
  const run=async({focused=true,native=()=>true,key='a',modifiers,raw=false})=>{
    const sent=[],keys=[];let dispatched=0;
    const connection={send:async(method,params)=>{sent.push({method,params});
      if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f',loaderId:'doc'}}};
      if(method==='Page.createIsolatedWorld')return {executionContextId:7};
      if(method==='Runtime.evaluate')return {result:{value:focused}};
      return {};}};
    const browser={chariox_window_keys:new Set([tab.target_id]),resolvePageTarget:async()=>({connection,sessionId:'s'}),inputCapture:{run:async(_c,_s,fn)=>fn()}};
    const result=await inputHostTab(browser,tab,{kind:'key',key,...(modifiers===undefined?{}:{modifiers})},{nativeKey:(...a)=>{keys.push(a);return native(...a)},onDispatch:()=>{dispatched++;}}).then(()=>'ok',e=>e.code??e.message);
    return {result,keys,dispatched,cdp:sent.filter(x=>x.method==='Input.dispatchKeyEvent').length,...(raw?{sent}:{})};
  };
  assert.deepEqual(await run({}),{result:'ok',keys:[[97,false]],dispatched:1,cdp:0});
  // Row 2099: the display adds the Shift its own key for a character needs; told twice, "<" becomes ">" and "/" becomes "?".
  for(const [key,modifiers] of [['<'],['<',8],['A'],['A',8],['/',8],['1',8]])assert.deepEqual((await run({key,modifiers})).keys,[[key.charCodeAt(0),false]],key);
  for(const [key,shift] of [['A',8],['<',8],['/',undefined],['a',undefined]]){
    const {sent}=await run({key,focused:false,raw:true});
    assert.deepEqual(sent.filter(x=>x.method==='Input.dispatchKeyEvent').map(x=>[x.params.type,x.params.key,x.params.modifiers]),[['keyDown',key,shift],['keyUp',key,shift]],'the page sees Shift on a letter or sign that needs it');
  }
  assert.deepEqual(await run({key:'Shift+Tab'}),{result:'ok',keys:[[0xff09,true]],dispatched:1,cdp:0});
  assert.deepEqual(await run({key:'Shift+Space'}),{result:'ok',keys:[[0x20,true]],dispatched:1,cdp:0},'Row 1106: Shift+Space scrolls up natively via XTest');
  {
    const {result,keys,cdp,sent}=await run({key:'Shift+Space',focused:false,raw:true});
    assert.deepEqual([result,keys,cdp],['ok',[],2],'Row 1106: Shift+Space falls back to CDP with Shift modifier and Space descriptor');
    assert.deepEqual(
      sent.filter(x=>x.method==='Input.dispatchKeyEvent').map(x=>[x.params.type,x.params.key,x.params.code,x.params.modifiers,x.params.windowsVirtualKeyCode,x.params.text]),
      [['keyDown',' ','Space',8,32,' '],['keyUp',' ','Space',8,32,undefined]],
    );
  }
  assert.deepEqual(await run({key:'Shift+Enter'}),{result:'ok',keys:[[0xff0d,true]],dispatched:1,cdp:0},'Shift+Enter keeps its Shift: a chat page breaks the line instead of sending');
  {
    const {result,cdp,sent}=await run({key:'Shift+Enter',focused:false,raw:true});
    assert.deepEqual([result,cdp],['ok',2]);
    assert.deepEqual(sent.filter(x=>x.method==='Input.dispatchKeyEvent').map(x=>[x.params.type,x.params.key,x.params.modifiers,x.params.text]),[['keyDown','Enter',8,'\r'],['keyUp','Enter',8,undefined]]);
  }
  assert.deepEqual(await run({key:'Shift+ArrowLeft'}),{result:'ok',keys:[[0xff51,true]],dispatched:1,cdp:0},'MP-08: review #941-2 Shift extends the selection');
  for (const key of ['Shift+Backspace','Shift+a','Ctrl+ArrowLeft','Shift+Shift+Home','Ctrl+a','Ctrl+Shift+Backspace','Ctrl+Ctrl+Delete']) assert.equal((await run({key})).result,'MD-2: unsupported key',key);
  for (const key of ['Ctrl+Backspace','Ctrl+Delete']) {
    const {result,keys,cdp,sent}=await run({key,raw:true});
    assert.deepEqual([result,keys,cdp],['ok',[],2],`MP-08: review #320-2 ${key} deletes a word through CDP (XTest presses no Ctrl)`);
    assert.deepEqual(sent.filter(x=>x.method==='Input.dispatchKeyEvent').map(x=>[x.params.type,x.params.key,x.params.modifiers,x.params.windowsVirtualKeyCode]),[['keyDown',key.slice(5),2,key==='Ctrl+Delete'?46:8],['keyUp',key.slice(5),2,key==='Ctrl+Delete'?46:8]]);
  }
  assert.deepEqual(await run({key:'Enter'}),{result:'ok',keys:[[0xff0d,false]],dispatched:1,cdp:0});
  assert.deepEqual(await run({focused:false}),{result:'ok',keys:[],dispatched:1,cdp:2},'unfocused page (browser UI focus) stays on CDP');
  assert.deepEqual(await run({key:'é'}),{result:'ok',keys:[],dispatched:1,cdp:2},'non-ASCII text stays on CDP');
  assert.deepEqual(await run({native:()=>false}),{result:'ok',keys:[[97,false]],dispatched:1,cdp:2},'MP-11: refused native key falls back to CDP');
});
test("MP-08/MP-10: CDP pointer input follows the emulated view scale (DPR1 page on a scale-2 host)",async()=>{
  // Hosted mirror h3: a DPR1 page on a scale-2 window is emulated at view
  // scale 1/2; unscaled CDP coordinates landed at twice the CSS position.
  const {browser,sent}=fixture(false);
  await inputHostTab(browser,tab,{kind:'click',x:1051,y:541},{viewScale:0.5});
  await inputHostTab(browser,tab,{kind:'scroll',x:100,y:200,delta_x:0,delta_y:120},{viewScale:0.5});
  assert.deepEqual(sent.filter(c=>c.method==='Input.dispatchMouseEvent').map(c=>[c.params.type,c.params.x,c.params.y]),[['mousePressed',525.5,270.5],['mouseReleased',525.5,270.5],['mouseWheel',50,100]]);
  const plain=fixture(false);await inputHostTab(plain.browser,tab,{kind:'click',x:1051,y:541});
  assert.deepEqual(plain.sent.filter(c=>c.method==='Input.dispatchMouseEvent').map(c=>[c.params.x,c.params.y]),[[1051,541],[1051,541]]);
});

// MP-08/MP-10: a press acknowledgement is renderer/frame paced. Its matching
// release must already be ordered on the same CDP connection, not wait a frame.
test('MP-08/MP-10: click release is queued before the press acknowledgement', async () => {
  const { browser, sent } = fixture();
  const { connection } = await browser.resolvePageTarget();
  const send = connection.send;
  const pressed = Promise.withResolvers(), ack = Promise.withResolvers();
  connection.send = async (method, params) => {
    const reply = await send(method, params);
    if (method === 'Input.dispatchMouseEvent' && params.type === 'mousePressed') {
      pressed.resolve(); await ack.promise;
    }
    return reply;
  };
  const pending = inputHostTab(browser, tab, { kind: 'click', x: 10, y: 20 });
  try {
    await pressed.promise; await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(sent.filter(x => x.method === 'Input.dispatchMouseEvent').map(x => x.params.type), ['mousePressed', 'mouseReleased']);
  } finally { ack.resolve(); await pending; }
});

for (const fault of ['cancel', 'navigate', 'press-error'])
test(`MP-08/MP-11: an admitted click pairs its release after ${fault} without replay`, async () => {
  const { browser, sent } = fixture();
  const { connection } = await browser.resolvePageTarget();
  const send = connection.send, cancellation = new AbortController();
  let navigated = false, releaseSettled = false;
  connection.send = async (method, params) => {
    if (method === 'Page.getFrameTree' && navigated) return { frameTree: { frame: { loaderId: 'new' } } };
    const reply = await send(method, params);
    if (method === 'Input.dispatchMouseEvent') {
      if (params.type === 'mousePressed') {
        if (fault === 'cancel') cancellation.abort();
        if (fault === 'navigate') navigated = true;
        if (fault === 'press-error') throw Error('press outcome uncertain');
      } else { await new Promise(resolve => setImmediate(resolve)); releaseSettled = true; }
    }
    return reply;
  };
  const pending = inputHostTab(browser, tab, { kind: 'click', x: 10, y: 20 }, { signal: cancellation.signal });
  if (fault === 'cancel') await assert.rejects(pending, { code: 'browser_action_cancelled' });
  else if (fault === 'press-error') await assert.rejects(pending, /press outcome uncertain/);
  else await pending;
  assert.deepEqual(sent.filter(x => x.method === 'Input.dispatchMouseEvent').map(x => x.params.type), ['mousePressed', 'mouseReleased']);
  assert(releaseSettled, 'the input lane holds ownership until the paired release settles');
});

test('MP-08/MP-10/MP-11: a fenced mirror click leaves its document fence to the live guard, the last call before the press; an unfenced one keeps the input fence', async () => {
  for (const fenced of [true, false]) {
    const { browser, sent } = fixture();
    let captured = false, guardAt = -1;
    browser.inputCapture.run = async (_c, _s, operation) => { captured = true; return operation(); };
    await inputHostTab(browser, tab, { kind: 'mirror' }, { resolveMirror: async () => ({ input: { kind: 'click', x: 10, y: 20 }, fenced, guard: async () => { assert(captured); guardAt = sent.length; } }) });
    const first = sent.findIndex(call => call.method === 'Input.dispatchMouseEvent');
    assert.equal(guardAt, first, 'nothing separates the guard from the press');
    assert.equal(sent.slice(0, first).filter(call => call.method === 'Page.getFrameTree').length, fenced ? 0 : 2);
  }
});

test('MP-08/MP-11: a late mirror click takes its point inside the capture; a refusal or cancellation presses nothing', async () => {
  const run = async ({ aim, inputGuard, signal }) => {
    const { browser, sent } = fixture(), order = [];
    browser.inputCapture.run = async (_c, _s, operation) => { order.push('capture'); return operation(); };
    const click = { input: { kind: 'click' }, fenced: true, guard: async () => { order.push('guard'); }, aim: async again => { order.push(`aim ${again}`); return aim(); } };
    const error = await inputHostTab(browser, tab, { kind: 'mirror' }, { signal, resolveMirror: async () => click, ...(inputGuard ? { inputGuard: async () => { order.push('further guard'); } } : {}) }).then(() => null, value => value);
    return { order, error, mouse: sent.filter(call => call.method === 'Input.dispatchMouseEvent').map(({ params }) => [params.type, params.x, params.y]) };
  };
  const pressed = [['mousePressed', 10, 20], ['mouseReleased', 10, 20]], at = async () => ({ x: 10, y: 20 });
  assert.deepEqual(await run({ aim: at }), { order: ['capture', 'aim false', 'guard'], error: null, mouse: pressed });
  assert.deepEqual(await run({ aim: at, inputGuard: true }), { order: ['capture', 'aim true', 'further guard', 'guard'], error: null, mouse: pressed });
  const refused = await run({ aim: async () => { throw new Error('MP-11: changed mirror input target'); } });
  assert.match(refused.error.message, /changed mirror input target/); assert.deepEqual(refused.mouse, []);
  const outside = await run({ aim: async () => ({ x: 100000, y: 20 }) });
  assert(outside.error); assert.deepEqual(outside.mouse, []);
  const stop = new AbortController(), cancelled = await run({ signal: stop.signal, aim: async () => { stop.abort(); return at(); } });
  assert.equal(cancelled.error?.code, 'browser_action_cancelled'); assert.deepEqual(cancelled.mouse, []);
});

test('MP-08/MP-11: a mirror click without a guard still fences navigation during capture before press', async () => {
  const { browser, sent } = fixture();
  const { connection } = await browser.resolvePageTarget();
  const send = connection.send;
  let captured = false;
  browser.inputCapture.run = async (_c, _s, operation) => { captured = true; return operation(); };
  connection.send = (method, params) => method === 'Page.getFrameTree' && captured ? Promise.resolve({ frameTree: { frame: { loaderId: 'new' } } }) : send(method, params);
  await assert.rejects(inputHostTab(browser, tab, { kind: 'mirror' }, { resolveMirror: async () => ({ input: { kind: 'click', x: 10, y: 20 } }) }), { code: 'stale_document_reference' });
  assert.equal(sent.filter(call => call.method === 'Input.dispatchMouseEvent').length, 0);
});

test('MP-08/MP-10 protocol498 Ctrl+A is a chord with paired releases and no inserted a',async()=>{
 const {browser,sent}=fixture(false);
 await inputHostTab(browser,tab,{kind:'key',key:'a',modifiers:2},{nativeKey:()=>{throw Error('modifiers require fenced CDP')}});
 const events=sent.filter(x=>x.method==='Input.dispatchKeyEvent').map(x=>x.params);
 assert.equal(events.length,2);assert.equal(events[0].modifiers,2);assert.equal(events[1].modifiers,2);
 assert.equal(events[0].windowsVirtualKeyCode,65);assert.equal(events[0].code,'KeyA');assert.equal(events[0].text,undefined);
});
test('A-L23 protocol498 modifier chords reach protected fields',async()=>{
 for(const key of ['a','c','v','x','ArrowLeft'])for(const modifiers of [2,4,10]){
  const {browser,sent}=fixture(true);
  await inputHostTab(browser,tab,{kind:'key',key,modifiers});
  assert.equal(sent.filter(x=>x.method==='Input.dispatchKeyEvent').length,2);
 }
});
test('MP-11 protocol498 malformed modifiers are refused before input',async()=>{
 for(const modifiers of [-1,16,NaN,null,1.5,'2']){
  const {browser,sent}=fixture(false);
  await assert.rejects(inputHostTab(browser,tab,{kind:'key',key:'a',modifiers}),/modifiers/);
  assert.equal(sent.filter(x=>x.method.startsWith('Input.')).length,0);
 }
});
// Review #1016 @f0ccdb5c2 P2: undo/redo in a mirrored iframe editor keeps the mirror's observed-frame admission.
test('MP-08/MP-11 mirrored undo/redo chords keep the mirror\'s observed-frame admission',async()=>{
  for(const modifiers of [2,10]){
    const {browser,sent}=fixture();
    await inputHostTab(browser,tab,{kind:'mirror'},{resolveMirror:async()=>({input:{kind:'key',key:'z',modifiers},guard:async()=>{}})});
    assert.deepEqual(sent.filter(x=>x.method==='Input.dispatchKeyEvent').map(x=>[x.params.type,x.params.code,x.params.modifiers]),[['keyDown','KeyZ',modifiers],['keyUp','KeyZ',modifiers]]);
  }
});

for(const fault of ['navigation','cancel','press-error'])test(`MP-08/MP-10/MP-11 a key pairs its release after ${fault}`,async()=>{
 const {browser,sent}=fixture(false);const {connection}=await browser.resolvePageTarget();const original=connection.send;
 const cancellation=new AbortController();let navigated=false,releaseSettled=false;
 connection.send=async(method,params)=>{
  if(method==='Page.getFrameTree'&&navigated)return {frameTree:{frame:{id:'f',loaderId:'next'}}};
  const result=await original(method,params);
  if(method==='Input.dispatchKeyEvent'){
   if(params.type==='keyDown'){
    navigated=fault==='navigation';if(fault==='cancel')cancellation.abort();
    if(fault==='press-error')throw Error('key press reply failed');
   }else{await new Promise(resolve=>setImmediate(resolve));releaseSettled=true;}
  }return result;
 };
 const task=inputHostTab(browser,tab,{kind:'key',key:'Enter'},{signal:cancellation.signal});
 if(fault==='cancel')await assert.rejects(task,{code:'browser_action_cancelled'});
 else if(fault==='press-error')await assert.rejects(task,/key press reply failed/);
 else await task;
 assert.deepEqual(sent.filter(x=>x.method==='Input.dispatchKeyEvent').map(x=>x.params.type),['keyDown','keyUp']);
 assert(releaseSettled,'release must settle before another actor acquires input');
});

// Coordinator 15:08Z (mdmain r11 Notes on the video fallback): protocol 530 page drag.
test("MP-08/MP-11 (530): a page drag presses, moves and releases in the view scale; the release is queued with the press", async () => {
  const { browser, sent } = fixture(false);
  const { connection } = await browser.resolvePageTarget();
  const send = connection.send, pressed = Promise.withResolvers(), ack = Promise.withResolvers();
  connection.send = async (method, params) => { const reply = await send(method, params); if (params?.type === "mousePressed") { pressed.resolve(); await ack.promise; } return reply; };
  const pending = inputHostTab(browser, tab, { kind: "drag", x: 100, y: 40, to_x: 300, to_y: 60 }, { viewScale: 0.5 });
  try {
    await pressed.promise; await new Promise(resolve => setImmediate(resolve));
    const mouse = sent.filter(x => x.method === "Input.dispatchMouseEvent").map(x => x.params);
    assert.deepEqual(mouse.map(p => p.type), ["mousePressed", ...Array(8).fill("mouseMoved"), "mouseReleased"], "moves and release ordered behind the press");
    assert.deepEqual([mouse[0].x, mouse[0].y, mouse.at(-1).x, mouse.at(-1).y], [50, 20, 150, 30]);
    assert(mouse.slice(1, -1).every(p => p.buttons === 1), "the primary button stays down while moving");
  } finally { ack.resolve(); await pending; }
  await assert.rejects(inputHostTab(browser, tab, { kind: "drag", x: 1, y: 1, to_x: 99999, to_y: 1 }), /outside viewport/);
});
// r15 B5: an HTML5 drag-and-drop never completes from CDP mouse events alone; intercepted, the kernel finishes it with drag events.
test("B5: an intercepted drag-and-drop drops at the end point after the queued release; a selection drag gets no drag events", async () => {
  for (const intercepted of [true, false]) {
    const { browser, sent } = fixture(false);
    const { connection } = await browser.resolvePageTarget();
    const listeners = new Set(), send = connection.send; let moves = 0;
    connection.subscribe = listener => { listeners.add(listener); return () => listeners.delete(listener); };
    connection.send = async (method, params) => {
      const reply = await send(method, params);
      if (intercepted && params?.type === "mouseMoved" && ++moves === 3) for (const l of listeners) l({ method: "Input.dragIntercepted", sessionId: "s", params: { data: { items: [{ mimeType: "text/plain", data: "payload" }], dragOperationsMask: 1 } } });
      return reply;
    };
    await inputHostTab(browser, tab, { kind: "drag", x: 100, y: 40, to_x: 300, to_y: 60 }, { viewScale: 0.5 });
    const steps = sent.filter(x => x.method.startsWith("Input.")).map(x => x.method === "Input.dispatchMouseEvent" ? x.params.type : x.method === "Input.dispatchDragEvent" ? `drag:${x.params.type}` : `${x.method.slice(6)}:${x.params.enabled}`);
    assert.deepEqual(steps, ["setInterceptDrags:true", "mousePressed", ...Array(8).fill("mouseMoved"), "mouseReleased", ...(intercepted ? ["drag:dragEnter", "drag:dragOver", "drag:drop"] : []), "setInterceptDrags:false"]);
    if (intercepted) { const drop = sent.find(x => x.params?.type === "drop").params; assert.deepEqual([drop.x, drop.y, drop.data.items[0].data], [150, 30, "payload"]); }
    assert.equal(listeners.size, 0, "the drag listener is removed");
  }
});
// #1514 review: an acknowledgement timeout must not leave drags intercepted (the host keeps the browser) or an intercepted drag open.
test("B5: a mouse, enable or drop acknowledgement timeout still disables interception and cancels an intercepted drag", async () => {
  const cases = [
    { fails: p => p?.type === "mouseMoved" && p.x === 75, intercepted: false, tail: ["setInterceptDrags:false"] },
    { fails: p => p?.type === "mouseReleased", intercepted: true, tail: ["drag:dragCancel", "setInterceptDrags:false"] },
    { fails: p => p?.enabled === true, intercepted: false, tail: ["setInterceptDrags:false"], completes: true },
    { fails: p => p?.type === "dragOver", intercepted: true, tail: ["drag:dragEnter", "drag:dragOver", "drag:dragCancel", "setInterceptDrags:false"] },
  ];
  for (const { fails, intercepted, tail, completes } of cases) {
    const { browser, sent } = fixture(false);
    const { connection } = await browser.resolvePageTarget();
    const listeners = new Set(), send = connection.send; let moves = 0;
    connection.subscribe = listener => { listeners.add(listener); return () => listeners.delete(listener); };
    connection.send = async (method, params) => {
      const reply = await send(method, params);
      if (intercepted && params?.type === "mouseMoved" && ++moves === 3) for (const l of listeners) l({ method: "Input.dragIntercepted", sessionId: "s", params: { data: { items: [], dragOperationsMask: 1 } } });
      if (fails(params)) throw new Error("CDP command timed out");
      return reply;
    };
    const drag = inputHostTab(browser, tab, { kind: "drag", x: 100, y: 40, to_x: 300, to_y: 60 }, { viewScale: 0.5 });
    // A drag whose interception could not be confirmed still completes as a plain (selection) drag.
    if (completes) await drag; else await assert.rejects(drag, /timed out/);
    const steps = sent.filter(x => x.method === "Input.setInterceptDrags" || x.method === "Input.dispatchDragEvent").map(x => x.method === "Input.dispatchDragEvent" ? `drag:${x.params.type}` : `setInterceptDrags:${x.params.enabled}`);
    assert.deepEqual(steps, ["setInterceptDrags:true", ...tail]);
    if (intercepted) { const cancel = sent.find(x => x.params?.type === "dragCancel").params; assert.deepEqual([cancel.x, cancel.y], [150, 30]); }
    assert.equal(listeners.size, 0, "the drag listener is removed");
  }
});
test("A-L24: a drag from or onto a protected field is dispatched like any other", async () => {
  const { browser, sent } = fixture(true);
  await inputHostTab(browser, tab, { kind: "drag", x: 10, y: 10, to_x: 200, to_y: 10 });
  assert(sent.filter(x => x.method === "Input.dispatchMouseEvent").length >= 3);
  assert(!sent.some(x => x.method === "Runtime.evaluate"), "no page read before a drag");
});

test('MP-11 ordinary page input applies a retired visible crop guard before any press',async()=>{
 const {inputHostTab}=await import('./kernel-browser-input.mjs');const sent=[];
 const connection={send:async(method,params)=>{sent.push(method);if(method==='Page.getFrameTree')return {frameTree:{frame:{loaderId:'d'}}};return {};}};
 const browser={resolvePageTarget:async()=>({connection,sessionId:'s'}),inputCapture:{run:async(_c,_s,fn)=>fn()}};
 await assert.rejects(inputHostTab(browser,{target_id:'t',document_id:'d'},{kind:'click',x:12,y:700},{inputGuard:async()=>{throw Error('retired visible crop');}}),/retired visible crop/);
 assert(!sent.some(m=>m.startsWith('Input.')),'a retired crop must dispatch no button press');
});

test('MP-11 Row 1449: drag applies inputGuard before any mouse press, uses PointerOutsideViewport on to_x/to_y, and forwards inputTimestamp', async () => {
  const { inputHostTab } = await import('./kernel-browser-input.mjs');
  const { PointerOutsideViewport } = await import('./kernel-browser-refusal.mjs');
  const sent = [];
  const connection = { send: async (method, params) => { sent.push({ method, params }); if (method === 'Page.getFrameTree') return { frameTree: { frame: { loaderId: 'd' } } }; return {}; } };
  const browser = { resolvePageTarget: async () => ({ connection, sessionId: 's' }), inputCapture: { run: async (_c, _s, fn) => fn() } };
  let guardCalls = 0;
  await assert.rejects(
    inputHostTab(browser, { target_id: 't', document_id: 'd' }, { kind: 'drag', x: 10, y: 10, to_x: 100, to_y: 20 }, {
      inputGuard: async () => { guardCalls++; throw new Error('retired visible crop'); },
    }),
    /retired visible crop/,
  );
  assert.equal(guardCalls, 1, 'drag must invoke inputGuard before dispatching');
  assert.equal(sent.some(s => s.method.startsWith('Input.')), false, 'a refused inputGuard must dispatch no drag events');

  // Out-of-bounds drag destination throws structured PointerOutsideViewport.
  await assert.rejects(
    inputHostTab(browser, { target_id: 't', document_id: 'd' }, { kind: 'drag', x: 10, y: 10, to_x: 99999, to_y: 20 }),
    error => error instanceof PointerOutsideViewport,
  );

  // Permitted drag runs inputGuard once, does not duplicate check(), and forwards inputTimestamp.
  sent.length = 0;
  guardCalls = 0;
  await inputHostTab(browser, { target_id: 't', document_id: 'd' }, { kind: 'drag', x: 10, y: 10, to_x: 50, to_y: 20 }, {
    inputGuard: async () => { guardCalls++; },
    inputTimestamp: 42.5,
  });
  assert.equal(guardCalls, 1);
  assert.equal(sent.filter(s => s.method === 'Page.getFrameTree').length, 2, 'drag checks document at entry and before guard without a redundant duplicate check');
  const mouseEvents = sent.filter(s => s.method === 'Input.dispatchMouseEvent');
  assert.equal(mouseEvents.length, 10);
  assert.ok(mouseEvents.every(s => s.params.timestamp === 42.5), 'all drag mouse events must carry inputTimestamp');
});

test('MP-08/MP-11: an empty claimed text insertion leaves the focused value alone', async () => {
  const {browser,sent} = fixture();
  await inputHostTab(browser,tab,{kind:'text',text:''},{inputToken:'caller'});
  assert.equal(sent.filter(item => item.method === 'Input.insertText').length,1);
  assert.equal(sent.some(item => item.method === 'Runtime.evaluate' && item.params.expression?.includes('__charioxViewInput.edit')),false);
});

test('claimed text keeps native insertion and clears its claim after acknowledgement or failure', async () => {
  for (const fails of [false,true]) {
    const {browser,sent} = fixture();
    const {connection} = await browser.resolvePageTarget();
    const send = connection.send;
    connection.send = async (method,params,...args) => {
      const reply = await send(method,params,...args);
      if (fails && method === 'Input.insertText') throw new Error('uncertain native dispatch');
      if (method === 'Runtime.evaluate' && /\.(startText|finishText)\(/.test(params.expression)) return {result:{value:true}};
      return reply;
    };
    let dispatched = 0;
    const running = inputHostTab(browser,tab,{kind:'text',text:'Edit'},{inputToken:'caller',onDispatch:()=>{dispatched++;}});
    if (fails) await assert.rejects(running,/uncertain native dispatch/); else await running;
    assert.equal(dispatched,1);
    const editCalls = sent.filter(({method,params})=>method==='Input.insertText' || params.expression?.includes('__charioxViewInput'));
    assert.deepEqual(editCalls.map(({method})=>method),fails ? ['Runtime.evaluate','Runtime.evaluate','Input.insertText','Runtime.evaluate'] : ['Runtime.evaluate','Runtime.evaluate','Input.insertText','Runtime.evaluate','Runtime.evaluate']);
    assert.match(editCalls[0].params.expression,/\.armText\("Edit","caller"\)/);
    assert.match(editCalls[1].params.expression,/\.startText\("caller"\)/);
    assert.deepEqual(editCalls[2].params,{text:'Edit'});
    if (!fails) assert.match(editCalls[3].params.expression,/\.finishText\("caller"\)/);
    assert.match(editCalls.at(-1).params.expression,/\.clearText\("caller"\)/);
  }
});

for (const refusal of ['startText','finishText']) {
  test(`claimed insertion reports ${refusal} refusal and clears its claim`, async () => {
    const {browser,sent} = fixture();
    const {connection} = await browser.resolvePageTarget();
    const send = connection.send;
    connection.send = async (method,params,...args) => {
      const reply = await send(method,params,...args);
      if (method === 'Runtime.evaluate' && /\.(startText|finishText)\(/.test(params.expression))
        return {result:{value:!params.expression.includes('.'+refusal+'(')}};
      return reply;
    };
    await assert.rejects(inputHostTab(browser,tab,{kind:'text',text:'Edit'},{inputToken:'caller'}),{code:'stale_element_reference'});
    assert.equal(sent.filter(item => item.method === 'Input.insertText').length,refusal === 'startText' ? 0 : 1);
    assert.match(sent.at(-1).params.expression,/\.clearText\("caller"\)/);
  });
}

test('cancellation after the text guard refuses dispatch and clears the claim', async () => {
  const {browser,sent} = fixture(), controller = new AbortController();
  const {connection} = await browser.resolvePageTarget(), send = connection.send;
  connection.send = async (method,params,...args) => {
    const reply = await send(method,params,...args);
    if (params.expression?.includes('.startText(')) { controller.abort(); return {result:{value:true}}; }
    return reply;
  };
  await assert.rejects(inputHostTab(browser,tab,{kind:'text',text:'Edit'},{inputToken:'caller',signal:controller.signal}),{code:'browser_action_cancelled'});
  assert.equal(sent.some(item => item.method === 'Input.insertText'),false);
  assert.match(sent.at(-1).params.expression,/\.clearText\("caller"\)/);

});

test('MP-08/MP-10: the toolbar history keys navigate Chromium history without injecting page keys', async () => {
 for (const [key, expected] of [['BrowserBack', 11], ['BrowserForward', 33]]) {
  const {browser,sent}=fixture();const {connection}=await browser.resolvePageTarget();const send=connection.send;
  connection.send=async(method,params)=>method==='Page.getNavigationHistory'?{currentIndex:1,entries:[{id:11},{id:22},{id:33}]}:send(method,params);
  await inputHostTab(browser,tab,{kind:'key',key});
  assert.deepEqual(sent.filter(x=>x.method==='Page.navigateToHistoryEntry'),[{method:'Page.navigateToHistoryEntry',params:{entryId:expected}}]);
  assert(!sent.some(x=>x.method==='Input.dispatchKeyEvent'));
 }
});
test('Back retries only the history read while Chrome attaches the current page', async () => {
  for (const outcome of ['ready', 'changed', 'detached', 'other']) {
    const { browser, sent } = fixture();
    const { connection } = await browser.resolvePageTarget();
    const send = connection.send;
    const refusal = Object.assign(new Error(outcome === 'other'
      ? 'Page.getNavigationHistory: another error'
      : 'Page.getNavigationHistory: Not attached to an active page'), { code: 'browser_cdp_command_failed' });
    let reads = 0;
    connection.send = async (method, params) => {
      if (method !== 'Page.getNavigationHistory') return send(method, params);
      reads++;
      if (outcome === 'changed') browser.documentIdsByTarget = new Map([[tab.target_id, 'other']]);
      if (reads === 1 || outcome === 'detached') throw refusal;
      return { currentIndex: 1, entries: [{ id: 11 }, { id: 22 }] };
    };
    const back = inputHostTab(browser, tab, { kind: 'key', key: 'BrowserBack' });
    if (outcome === 'ready') await back;
    else if (outcome === 'changed') await assert.rejects(back, { code: 'stale_document_reference' });
    else await assert.rejects(back, error => error === refusal);
    assert.equal(reads, outcome === 'ready' ? 2 : outcome === 'detached' ? 4 : 1);
    assert.equal(sent.filter(item => item.method === 'Page.navigateToHistoryEntry').length, outcome === 'ready' ? 1 : 0);
  }
});
test('MP-08/MP-10: Alt-arrow in a page (macOS Option-arrow caret movement) stays page input, never history', async () => {
 for (const key of ['ArrowLeft', 'ArrowRight']) {
  const {browser,sent}=fixture();
  await inputHostTab(browser,tab,{kind:'key',key,modifiers:1});
  assert(!sent.some(x=>x.method==='Page.navigateToHistoryEntry'||x.method==='Page.getNavigationHistory'),'Alt-arrow must not navigate history');
  assert(sent.some(x=>x.method==='Input.dispatchKeyEvent'&&x.params?.key===key&&x.params?.modifiers===1),'Alt-arrow reaches the page');
 }
});
test('MP-08/MP-11: history keys preserve navigation edges and document admission', async () => {
 const {browser,sent}=fixture();const {connection}=await browser.resolvePageTarget();const send=connection.send;
 let changed=false;
 connection.send=async(method,params)=>{
  if(method==='Page.getNavigationHistory')return {currentIndex:0,entries:[{id:11},{id:22}]};
  if(method==='Page.getFrameTree'&&changed)return {frameTree:{frame:{id:'f',loaderId:'other'}}};
  return send(method,params);
 };
 await inputHostTab(browser,tab,{kind:'key',key:'BrowserBack'});
 assert(!sent.some(x=>x.method==='Page.navigateToHistoryEntry'||x.method==='Input.dispatchKeyEvent'));
 connection.send=async(method,params)=>{if(method==='Page.getNavigationHistory'){changed=true;return {currentIndex:0,entries:[{id:11},{id:22}]}};return method==='Page.getFrameTree'&&changed?{frameTree:{frame:{id:'f',loaderId:'other'}}}:send(method,params)};
 await assert.rejects(inputHostTab(browser,tab,{kind:'key',key:'BrowserForward'}),{code:'stale_document_reference'});
 assert(!sent.some(x=>x.method==='Page.navigateToHistoryEntry'));
});

test("row 553: a click anywhere inside the tab's own page size is accepted, and the refusal names that size", async () => {
  // A tab laid out 1280 x 1324 (a resized viewer); the canonical state viewport is 1280 x 800.
  const viewport = { css_width: 1280, css_height: 1324 };
  const accepted = fixture();
  await inputHostTab(accepted.browser, tab, { kind: "click", x: 640, y: 1219 }, { viewport });
  assert(accepted.sent.some(({ method }) => method === "Input.dispatchMouseEvent"));
  const refused = fixture();
  await assert.rejects(inputHostTab(refused.browser, tab, { kind: "click", x: 640, y: 1324 }, { viewport }), /1280x1324/);
  assert(!refused.sent.some(({ method }) => method.startsWith("Input.")));
});

test('BrowserBack/BrowserForward reuse cached history without focus emulation or extra history round trip', async () => {
  const { browser, sent } = fixture();
  let captureCalls = 0;
  browser.inputCapture.run = async (_c, _s, fn) => { captureCalls++; return fn(); };
  browser.navigationHistoryByTarget = new Map([[tab.target_id, { documentId: tab.document_id, revision: 0, currentIndex: 1, entries: [{ id: 10 }, { id: 20 }, { id: 30 }] }]]);
  await inputHostTab(browser, tab, { kind: 'key', key: 'BrowserBack' });
  assert.equal(captureCalls, 0, 'history navigation skips focus-emulation wrapper');
  assert(!sent.some(x => x.method === 'Page.getNavigationHistory'), 'cached history skips extra Page.getNavigationHistory');
  assert.deepEqual(sent.filter(x => x.method === 'Page.navigateToHistoryEntry'), [{ method: 'Page.navigateToHistoryEntry', params: { entryId: 10 } }]);
  assert.equal(browser.navigationHistoryByTarget.has(tab.target_id), false, 'cache entry is consumed on navigation');
});

test('BrowserBack returns target history_url only for known cross-document entries and omits pushState/hash/unknown entries', async () => {
  const { browser } = fixture();
  const wikiTab = { ...tab, url: 'https://en.wikipedia.org/wiki/Web_browser' };
  // Record entry 10 as a prior different document and entry 15 as a same-document pushState path.
  browser.historyEntryDocumentsByTarget = new Map([[wikiTab.target_id, new Map([
    [10, 'doc-prev-mdn'],
    [15, wikiTab.document_id],
    [20, wikiTab.document_id],
  ])]]);
  browser.navigationHistoryByTarget = new Map([[wikiTab.target_id, {
    documentId: wikiTab.document_id,
    revision: 0,
    currentIndex: 1,
    entries: [
      { id: 10, url: 'https://developer.mozilla.org/en-US/docs/Web/JavaScript' },
      { id: 20, url: 'https://en.wikipedia.org/wiki/Web_browser' },
      { id: 30, url: 'https://en.wikipedia.org/wiki/Web_browser#History' },
    ],
  }]]);
  const backRes = await inputHostTab(browser, wikiTab, { kind: 'key', key: 'BrowserBack' });
  assert.deepEqual(backRes, { history_url: 'https://developer.mozilla.org/en-US/docs/Web/JavaScript' });

  // Same-document pushState between two different paths must NOT emit history_url.
  browser.navigationHistoryByTarget = new Map([[wikiTab.target_id, {
    documentId: wikiTab.document_id,
    revision: 1,
    currentIndex: 1,
    entries: [
      { id: 15, url: 'https://en.wikipedia.org/wiki/Step_one_pushstate' },
      { id: 20, url: 'https://en.wikipedia.org/wiki/Web_browser' },
      { id: 30, url: 'https://en.wikipedia.org/wiki/Web_browser#History' },
      { id: 40, url: 'https://en.wikipedia.org/wiki/Unknown_unobserved_entry' },
    ],
  }]]);
  const pushStateRes = await inputHostTab(browser, wikiTab, { kind: 'key', key: 'BrowserBack' });
  assert.equal(pushStateRes, undefined, 'same-document pushState traversal between different paths must not emit history_url');

  // Unknown document identity for destination entry must NOT emit history_url.
  browser.navigationHistoryByTarget = new Map([[wikiTab.target_id, {
    documentId: wikiTab.document_id,
    revision: 2,
    currentIndex: 2,
    entries: [
      { id: 15, url: 'https://en.wikipedia.org/wiki/Step_one_pushstate' },
      { id: 20, url: 'https://en.wikipedia.org/wiki/Web_browser' },
      { id: 30, url: 'https://en.wikipedia.org/wiki/Web_browser#History' },
      { id: 40, url: 'https://en.wikipedia.org/wiki/Unknown_unobserved_entry' },
    ],
  }]]);
  const unknownRes = await inputHostTab(browser, wikiTab, { kind: 'key', key: 'BrowserForward' });
  assert.equal(unknownRes, undefined, 'unknown destination document identity must suppress speculative history_url');
});

test('cross-document BrowserForward propagates CDP failure and retries stale cached entry with live URL', async () => {
  const wikiTab = { ...tab, url: 'https://en.wikipedia.org/wiki/Web_browser' };
  // 1. Stale cached entryId rejected -> retries once live and returns the live entry's URL when document is known cross-document.
  const r = fixture();
  const { connection: rConn } = await r.browser.resolvePageTarget();
  const rSend = rConn.send;
  const navIds = [];
  rConn.send = async (method, params) => {
    if (method === 'Page.navigateToHistoryEntry') {
      navIds.push(params.entryId);
      if (params.entryId === 20) throw new Error('No entry with given id');
      return {};
    }
    if (method === 'Page.getNavigationHistory') {
      return { currentIndex: 0, entries: [{ id: 10, url: 'https://en.wikipedia.org/wiki/Web_browser' }, { id: 99, url: 'https://en.wikipedia.org/wiki/Updated_dest' }] };
    }
    return rSend(method, params);
  };
  r.browser.historyEntryDocumentsByTarget = new Map([[wikiTab.target_id, new Map([[10, wikiTab.document_id], [99, 'doc-updated-dest']])]]);
  r.browser.navigationHistoryByTarget = new Map([[wikiTab.target_id, {
    documentId: wikiTab.document_id,
    revision: 0,
    currentIndex: 0,
    entries: [
      { id: 10, url: 'https://en.wikipedia.org/wiki/Web_browser' },
      { id: 20, url: 'https://en.wikipedia.org/wiki/Application_software' },
    ],
  }]]);
  const rRes = await inputHostTab(r.browser, wikiTab, { kind: 'key', key: 'BrowserForward' });
  assert.deepEqual(navIds, [20, 99], 'invalid cached entryId falls back once to live history entry');
  assert.deepEqual(rRes, { history_url: 'https://en.wikipedia.org/wiki/Updated_dest' });

  // 2. Rejected cross-document traversal with real URLs propagates the error (never returns fake history_url).
  const f = fixture();
  const { connection: fConn } = await f.browser.resolvePageTarget();
  const fSend = fConn.send;
  fConn.send = async (method, params) => {
    if (method === 'Page.navigateToHistoryEntry') throw Object.assign(new Error('timeout'), { code: 'browser_cdp_timeout' });
    return fSend(method, params);
  };
  f.browser.navigationHistoryByTarget = new Map([[wikiTab.target_id, {
    documentId: wikiTab.document_id,
    revision: 0,
    currentIndex: 0,
    entries: [
      { id: 10, url: 'https://en.wikipedia.org/wiki/Web_browser' },
      { id: 20, url: 'https://en.wikipedia.org/wiki/Application_software' },
    ],
  }]]);
  await assert.rejects(inputHostTab(f.browser, wikiTab, { kind: 'key', key: 'BrowserForward' }), { code: 'browser_cdp_timeout' });
});

test('mirrored BrowserBack preserves resolved guard, stale revision reads live, and timeout never double-traverses', async () => {
  // 1. Mirrored BrowserBack key runs after resolveMirror and enforces its guard.
  const m = fixture();
  let guarded = 0;
  m.browser.navigationHistoryByTarget = new Map([[tab.target_id, { documentId: tab.document_id, revision: 0, currentIndex: 1, entries: [{ id: 11 }, { id: 22 }] }]]);
  await inputHostTab(m.browser, tab, { kind: 'mirror' }, { resolveMirror: async () => ({ input: { kind: 'key', key: 'BrowserBack' }, guard: async () => { guarded++; } }) });
  assert.equal(guarded, 1);
  assert.deepEqual(m.sent.filter(x => x.method === 'Page.navigateToHistoryEntry'), [{ method: 'Page.navigateToHistoryEntry', params: { entryId: 11 } }]);
  assert(!m.sent.some(x => x.method === 'Input.dispatchKeyEvent'));

  // 2. Stale historyRevision (same-document pushState) falls back to live Page.getNavigationHistory.
  const s = fixture();
  const { connection: sConn } = await s.browser.resolvePageTarget();
  const sSend = sConn.send;
  sConn.send = async (method, params) => method === 'Page.getNavigationHistory' ? { currentIndex: 2, entries: [{ id: 1 }, { id: 2 }, { id: 3 }] } : sSend(method, params);
  s.browser.historyRevisionByTarget = new Map([[tab.target_id, 5]]);
  s.browser.navigationHistoryByTarget = new Map([[tab.target_id, { documentId: tab.document_id, revision: 4, currentIndex: 1, entries: [{ id: 1 }, { id: 2 }] }]]);
  await inputHostTab(s.browser, tab, { kind: 'key', key: 'BrowserBack' });
  assert.deepEqual(s.sent.filter(x => x.method === 'Page.navigateToHistoryEntry'), [{ method: 'Page.navigateToHistoryEntry', params: { entryId: 2 } }]);

  // 3. Uncertain CDP timeout propagates without issuing a second Page.navigateToHistoryEntry.
  const t = fixture();
  const { connection: tConn } = await t.browser.resolvePageTarget();
  const tSend = tConn.send;
  let navCalls = 0;
  tConn.send = async (method, params) => {
    if (method === 'Page.navigateToHistoryEntry') { navCalls++; throw Object.assign(new Error('timeout'), { code: 'browser_cdp_timeout' }); }
    return tSend(method, params);
  };
  t.browser.navigationHistoryByTarget = new Map([[tab.target_id, { documentId: tab.document_id, revision: 0, currentIndex: 1, entries: [{ id: 10 }, { id: 20 }] }]]);
  await assert.rejects(inputHostTab(t.browser, tab, { kind: 'key', key: 'BrowserBack' }), { code: 'browser_cdp_timeout' });
  assert.equal(navCalls, 1, 'timed-out history traversal must not retry a second traversal');

  // 4. Same-document history push during first guard forces a live history re-read before dispatch.
  const g = fixture();
  const { connection: gConn } = await g.browser.resolvePageTarget();
  const gSend = gConn.send;
  let liveReads = 0, guardCalls = 0;
  gConn.send = async (method, params) => {
    if (method === 'Page.getNavigationHistory') {
      liveReads++;
      return { currentIndex: 2, entries: [{ id: 10 }, { id: 20 }, { id: 25 }] };
    }
    return gSend(method, params);
  };
  g.browser.historyRevisionByTarget = new Map([[tab.target_id, 0]]);
  g.browser.navigationHistoryByTarget = new Map([[tab.target_id, { documentId: tab.document_id, revision: 0, currentIndex: 1, entries: [{ id: 10 }, { id: 20 }] }]]);
  await inputHostTab(g.browser, tab, { kind: 'key', key: 'BrowserBack' }, {
    inputGuard: async () => {
      // Simulate a single Page.navigatedWithinDocument bumping the revision during the first guard wait.
      if (++guardCalls === 1) {
        const cur = g.browser.historyRevisionByTarget.get(tab.target_id) ?? 0;
        g.browser.historyRevisionByTarget.set(tab.target_id, cur + 1);
      }
    },
  });
  assert.equal(liveReads, 1, 'must re-read live history when revision changes during guard admission');
  assert.deepEqual(g.sent.filter(x => x.method === 'Page.navigateToHistoryEntry'), [{ method: 'Page.navigateToHistoryEntry', params: { entryId: 20 } }]);

  // 5. Continuous history mutations across every guard refuse boundedly with zero stale dispatches.
  const b = fixture();
  const { connection: bConn } = await b.browser.resolvePageTarget();
  const bSend = bConn.send;
  bConn.send = async (method, params) => method === 'Page.getNavigationHistory' ? { currentIndex: 2, entries: [{ id: 10 }, { id: 20 }, { id: 25 }] } : bSend(method, params);
  b.browser.historyRevisionByTarget = new Map([[tab.target_id, 0]]);
  b.browser.navigationHistoryByTarget = new Map([[tab.target_id, { documentId: tab.document_id, revision: 0, currentIndex: 1, entries: [{ id: 10 }, { id: 20 }] }]]);
  await assert.rejects(inputHostTab(b.browser, tab, { kind: 'key', key: 'BrowserBack' }, {
    inputGuard: async () => {
      const cur = b.browser.historyRevisionByTarget.get(tab.target_id) ?? 0;
      b.browser.historyRevisionByTarget.set(tab.target_id, cur + 1);
    },
  }), { code: 'stale_document_reference' });
  assert.deepEqual(b.sent.filter(x => x.method === 'Page.navigateToHistoryEntry'), [], 'never dispatches a stale entry when revision keeps mutating');
});

test('Row 924: PageUp and PageDown (plain and Shift+) dispatch via native XTest keysym and CDP virtual key codes', async () => {
  const keys = [];
  const { browser, sent } = fixture();
  browser.chariox_window_keys = new Set([tab.target_id]);
  const { connection } = await browser.resolvePageTarget();
  const origSend = connection.send;
  connection.send = async (m, p) => m === 'Runtime.evaluate' && p.expression === 'document.hasFocus()' ? { result: { value: true } } : origSend(m, p);
  await inputHostTab(browser, tab, { kind: 'key', key: 'PageDown' }, { nativeKey: (ks, sh) => { keys.push([ks, sh]); return true; } });
  await inputHostTab(browser, tab, { kind: 'key', key: 'PageUp' }, { nativeKey: (ks, sh) => { keys.push([ks, sh]); return true; } });
  await inputHostTab(browser, tab, { kind: 'key', key: 'Shift+PageDown' }, { nativeKey: (ks, sh) => { keys.push([ks, sh]); return true; } });
  await inputHostTab(browser, tab, { kind: 'key', key: 'Shift+PageUp' }, { nativeKey: (ks, sh) => { keys.push([ks, sh]); return true; } });
  assert.deepEqual(keys, [[0xff56, false], [0xff55, false], [0xff56, true], [0xff55, true]]);

  // CDP path (when nativeKey is unavailable) sends proper windowsVirtualKeyCode 34 / 33.
  const cdp = fixture();
  await inputHostTab(cdp.browser, tab, { kind: 'key', key: 'PageDown' });
  await inputHostTab(cdp.browser, tab, { kind: 'key', key: 'PageUp' });
  const dispatched = cdp.sent.filter(x => x.method === 'Input.dispatchKeyEvent').map(x => [x.params.type, x.params.key, x.params.windowsVirtualKeyCode]);
  assert.deepEqual(dispatched, [
    ['keyDown', 'PageDown', 34], ['keyUp', 'PageDown', 34],
    ['keyDown', 'PageUp', 33], ['keyUp', 'PageUp', 33],
  ]);
});

test("Row 661: page middle-click dispatches CDP middle mousePressed/mouseReleased while unresolved right-click stays refused", async () => {
  const { browser, sent } = fixture();
  await inputHostTab(browser, tab, { kind: "click", x: 40, y: 55, button: "middle" });
  const events = sent.filter(call => call.method === "Input.dispatchMouseEvent").map(call => call.params);
  assert.deepEqual(events, [
    { type: "mousePressed", x: 40, y: 55, button: "middle", buttons: 4, clickCount: 1 },
    { type: "mouseReleased", x: 40, y: 55, button: "middle", clickCount: 1 },
  ]);
  await assert.rejects(inputHostTab(browser, tab, { kind: "click", x: 40, y: 55, button: "right" }), /unsupported input/);
});

test("Row 662: resolved mirror right-click returns post-dispatch context_menu metadata", async () => {
  const { browser, sent } = fixture();
  const events = [];
  const reply = await inputHostTab(
    browser,
    tab,
    { kind: "mirror", subscription_id: "s1", sequence: 1, action: { kind: "click", node_id: "n2", x: 12, y: 8, button: "right" } },
    {
      resolveMirror: async () => ({
        input: { kind: "click", x: 40, y: 55, button: "right" },
        fenced: true,
        guard: async () => { events.push("guard"); },
        after: async () => {
          events.push("after");
          return { context_menu: { handled: false, link_url: "https://example.com/next", editable: false } };
        },
      }),
    },
  );
  assert.deepEqual(events, ["guard", "after"]);
  assert.deepEqual(
    sent.filter(call => call.method === "Input.dispatchMouseEvent").map(call => call.params),
    [
      { type: "mousePressed", x: 40, y: 55, button: "right", buttons: 2, clickCount: 1 },
      { type: "mouseReleased", x: 40, y: 55, button: "right", clickCount: 1 },
    ],
  );
  assert.deepEqual(reply, { context_menu: { handled: false, link_url: "https://example.com/next", editable: false } });
});

test("MP-08/MP-10: rapid left clicks within 500ms and 4px advance clickCount 1->2->3->1 and reset on gap, move, right-click, document change, or other input", async () => {
  const { browser, sent } = fixture(false);
  const counts = () => sent
    .filter(c => c.method === 'Input.dispatchMouseEvent' && (c.params.type === 'mousePressed' || c.params.type === 'mouseReleased'))
    .map(c => [c.params.type, c.params.button, c.params.clickCount]);

  // 1->2->3->1 across rapid left clicks (including small <=4px jitter and tiny hover move)
  await inputHostTab(browser, tab, { kind: 'click', x: 100, y: 50 }, { inputTimestamp: 10.0 });
  await inputHostTab(browser, tab, { kind: 'mirror' }, {
    inputTimestamp: 10.08,
    resolveMirror: async () => ({ input: { kind: 'move', x: 102, y: 51 }, fenced: true, guard: async () => {} }),
  });
  await inputHostTab(browser, tab, { kind: 'mirror' }, {
    inputTimestamp: 10.15,
    resolveMirror: async () => ({ input: { kind: 'click', x: 102, y: 51 }, fenced: true, guard: async () => {} }),
  });
  await inputHostTab(browser, tab, { kind: 'click', x: 100, y: 50 }, { inputTimestamp: 10.30 });
  await inputHostTab(browser, tab, { kind: 'click', x: 100, y: 50 }, { inputTimestamp: 10.45 });
  assert.deepEqual(counts(), [
    ['mousePressed', 'left', 1], ['mouseReleased', 'left', 1],
    ['mousePressed', 'left', 2], ['mouseReleased', 'left', 2],
    ['mousePressed', 'left', 3], ['mouseReleased', 'left', 3],
    ['mousePressed', 'left', 1], ['mouseReleased', 'left', 1],
  ]);

  // >500ms gap resets to 1
  sent.length = 0;
  await inputHostTab(browser, tab, { kind: 'click', x: 100, y: 50 }, { inputTimestamp: 11.1 });
  assert.deepEqual(counts(), [['mousePressed', 'left', 1], ['mouseReleased', 'left', 1]]);

  // >4px distance resets to 1
  sent.length = 0;
  await inputHostTab(browser, tab, { kind: 'click', x: 106, y: 50 }, { inputTimestamp: 11.2 });
  assert.deepEqual(counts(), [['mousePressed', 'left', 1], ['mouseReleased', 'left', 1]]);

  // Right-click always uses clickCount: 1 and breaks the left-click streak
  sent.length = 0;
  await inputHostTab(browser, tab, { kind: 'mirror' }, {
    inputTimestamp: 11.3,
    resolveMirror: async () => ({ input: { kind: 'click', x: 106, y: 50, button: 'right' }, fenced: true, guard: async () => {} }),
  });
  await inputHostTab(browser, tab, { kind: 'click', x: 106, y: 50 }, { inputTimestamp: 11.4 });
  assert.deepEqual(counts(), [
    ['mousePressed', 'right', 1], ['mouseReleased', 'right', 1],
    ['mousePressed', 'left', 1], ['mouseReleased', 'left', 1],
  ]);

  // Intervening key resets streak to 1
  sent.length = 0;
  await inputHostTab(browser, tab, { kind: 'key', key: 'Enter' }, { inputTimestamp: 11.45 });
  await inputHostTab(browser, tab, { kind: 'click', x: 106, y: 50 }, { inputTimestamp: 11.5 });
  assert.deepEqual(counts(), [['mousePressed', 'left', 1], ['mouseReleased', 'left', 1]]);

  // Large hover move (>4px) resets streak to 1
  sent.length = 0;
  await inputHostTab(browser, tab, { kind: 'mirror' }, {
    inputTimestamp: 11.55,
    resolveMirror: async () => ({ input: { kind: 'move', x: 120, y: 50 }, fenced: true, guard: async () => {} }),
  });
  await inputHostTab(browser, tab, { kind: 'click', x: 106, y: 50 }, { inputTimestamp: 11.6 });
  assert.deepEqual(counts(), [['mousePressed', 'left', 1], ['mouseReleased', 'left', 1]]);

  // Document change resets streak to 1
  sent.length = 0;
  const tab2 = { target_id: 't', document_id: 'd2' };
  const { connection } = await browser.resolvePageTarget();
  const prevSend = connection.send;
  connection.send = async (method, params) => method === 'Page.getFrameTree' ? { frameTree: { frame: { id: 'f', loaderId: 'd2' } } } : prevSend(method, params);
  await inputHostTab(browser, tab2, { kind: 'click', x: 106, y: 50 }, { inputTimestamp: 11.7 });
  assert.deepEqual(counts(), [['mousePressed', 'left', 1], ['mouseReleased', 'left', 1]]);

  // Failed click dispatch resets streak to 1
  connection.send = async (method, params) => {
    if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'f', loaderId: 'd2' } } };
    if (method === 'Input.dispatchMouseEvent' && params.type === 'mousePressed') throw new Error('cdp_fail');
    return prevSend(method, params);
  };
  await assert.rejects(inputHostTab(browser, tab2, { kind: 'click', x: 106, y: 50 }, { inputTimestamp: 11.8 }), /cdp_fail/);
  sent.length = 0;
  connection.send = async (method, params) => method === 'Page.getFrameTree' ? { frameTree: { frame: { id: 'f', loaderId: 'd2' } } } : prevSend(method, params);
  await inputHostTab(browser, tab2, { kind: 'click', x: 106, y: 50 }, { inputTimestamp: 11.9 });
  assert.deepEqual(counts(), [['mousePressed', 'left', 1], ['mouseReleased', 'left', 1]]);
});

test('R1106-UNIT-PRINTABLE-KEY-CODES: printable Space, digits, and US punctuation carry Chromium DOM code and virtual key codes on keyDown and keyUp', async () => {
  const cases = [
    [' ', 'Space', 32],
    ['0', 'Digit0', 48],
    ['5', 'Digit5', 53],
    ['9', 'Digit9', 57],
    ['!', 'Digit1', 49],
    ['@', 'Digit2', 50],
    ['#', 'Digit3', 51],
    ['$', 'Digit4', 52],
    ['%', 'Digit5', 53],
    ['^', 'Digit6', 54],
    ['&', 'Digit7', 55],
    ['*', 'Digit8', 56],
    ['(', 'Digit9', 57],
    [')', 'Digit0', 48],
    [';', 'Semicolon', 186],
    [':', 'Semicolon', 186],
    ['=', 'Equal', 187],
    ['+', 'Equal', 187],
    [',', 'Comma', 188],
    ['<', 'Comma', 188],
    ['-', 'Minus', 189],
    ['_', 'Minus', 189],
    ['.', 'Period', 190],
    ['>', 'Period', 190],
    ['/', 'Slash', 191],
    ['?', 'Slash', 191],
    ['`', 'Backquote', 192],
    ['~', 'Backquote', 192],
    ['[', 'BracketLeft', 219],
    ['{', 'BracketLeft', 219],
    ['\\', 'Backslash', 220],
    ['|', 'Backslash', 220],
    [']', 'BracketRight', 221],
    ['}', 'BracketRight', 221],
    ["'", 'Quote', 222],
    ['"', 'Quote', 222],
    ['a', 'KeyA', 65],
    ['Z', 'KeyZ', 90],
  ];
  for (const [key, expectedCode, expectedVk] of cases) {
    const { browser, sent } = fixture();
    await inputHostTab(browser, tab, { kind: 'key', key });
    const events = sent.filter(x => x.method === 'Input.dispatchKeyEvent').map(x => x.params);
    assert.deepEqual(events.map(e => e.type), ['keyDown', 'keyUp'], `key=${JSON.stringify(key)}`);
    assert.deepEqual(events.map(e => e.key), [key, key], `key=${JSON.stringify(key)}`);
    assert.deepEqual(events.map(e => e.code), [expectedCode, expectedCode], `code for ${JSON.stringify(key)}`);
    assert.deepEqual(events.map(e => e.windowsVirtualKeyCode), [expectedVk, expectedVk], `vk for ${JSON.stringify(key)}`);
    assert.equal(events[0].text, key, `keyDown text for ${JSON.stringify(key)}`);
    assert.equal(events[1].text, undefined, `keyUp has no text for ${JSON.stringify(key)}`);
  }

  // Both named "Space" and printable " " emit identical CDP keyDown/keyUp descriptors.
  {
    const named = fixture(), printed = fixture();
    await inputHostTab(named.browser, tab, { kind: 'key', key: 'Space' });
    await inputHostTab(printed.browser, tab, { kind: 'key', key: ' ' });
    assert.deepEqual(printed.sent, named.sent);
  }

  // Modified punctuation chords preserve modifiers and omit text while carrying code/VK.
  {
    const { browser, sent } = fixture();
    await inputHostTab(browser, tab, { kind: 'key', key: '/', modifiers: 2 });
    const events = sent.filter(x => x.method === 'Input.dispatchKeyEvent').map(x => x.params);
    assert.deepEqual(events.map(e => [e.type, e.key, e.code, e.windowsVirtualKeyCode, e.modifiers, e.text]), [
      ['keyDown', '/', 'Slash', 191, 2, undefined],
      ['keyUp', '/', 'Slash', 191, 2, undefined],
    ]);
  }

  // Non-ASCII printable keys still dispatch cleanly without throwing or fabricating an ASCII DOM code.
  for (const nonAscii of ['é', '😀']) {
    const { browser, sent } = fixture();
    await inputHostTab(browser, tab, { kind: 'key', key: nonAscii });
    const events = sent.filter(x => x.method === 'Input.dispatchKeyEvent').map(x => x.params);
    assert.deepEqual(events.map(e => e.key), [nonAscii, nonAscii]);
    assert.equal(events[0].text, nonAscii);
  }
});

test('MP-08/MP-10: mirrored hover move and scroll_to avoid redundant visibilityState probes and focus-emulation resumes', async () => {
  const { Mirror2 } = await import('./kernel-browser-mirror2.mjs');
  const tab = { tab_id: 't', target_id: 'target', document_id: 'doc' };
  const world = {
    ref: 'm',
    sessionId: 's',
    contextId: 1,
    frame: { loaderId: 'doc' },
    connection: {
      isOpen: () => true,
      async send(method, params) {
        if (method === 'Runtime.evaluate' && params.expression.includes('.point(')) return { result: { value: { x: 40, y: 50, visible: true } } };
        if (method === 'Runtime.evaluate' && params.expression.includes('.scrollTo(')) return { result: { value: [0, 120] } };
        return { result: { value: true } };
      },
    },
  };
  const host = {
    generation: 1,
    protection: {},
    pageSize: () => ({ width: 1280, height: 800 }),
    browser: { connection: world.connection, documentIdsByTarget: new Map([['target', 'doc']]) },
  };
  const stream = {
    id: 'sub', tab_id: 't', document_id: 'doc', policy: host.protection, wire: 2,
    issued: 5, resetAt: 1, fallback: null, attrSequence: new Map(), identity: new Map(),
    frameSlots: new Map(), ownScrolls: new Map(), world,
  };
  const mirror = new Mirror2({ host, require: () => stream });

  const moveResolved = await mirror.resolveInput(stream, tab, { subscription_id: 'sub', sequence: 5, action: { kind: 'move', node_id: 'n3', x: 10, y: 12 } }, 'owner');
  assert.equal(moveResolved.fenced, true, 'move is fenced');
  assert.equal(moveResolved.visible, true, 'move propagates visible flag from point()');
  assert.equal(moveResolved.resumeFocus, false, 'move does not resume focus emulation');

  const scrollResolved = await mirror.resolveInput(stream, tab, { subscription_id: 'sub', sequence: 5, action: { kind: 'scroll_to', node_id: null, x: 0, y: 120 } }, 'owner');
  assert.equal(scrollResolved.fenced, true, 'scroll_to is fenced');
  assert.equal(scrollResolved.visible, true, 'scroll_to needs no visibilityState probe');
  assert.equal(scrollResolved.resumeFocus, false, 'scroll_to does not resume focus emulation');

  // Verify inputHostTab forwards knownVisible & resumeFocus=false to inputCapture.run for both move and scroll_to.
  const { browser } = fixture();
  const captureOpts = [];
  browser.inputCapture.run = async (_c, _s, fn, opts) => { captureOpts.push(opts); return fn(); };
  await inputHostTab(browser, tab, { kind: 'mirror' }, { resolveMirror: async () => moveResolved });
  await inputHostTab(browser, tab, { kind: 'mirror' }, { resolveMirror: async () => scrollResolved });
  assert.deepEqual(captureOpts, [
    { resumeFocus: false, knownVisible: true },
    { resumeFocus: false, knownVisible: true },
  ]);
});

test('PageDown and PageUp (including Shift variants) dispatch via CDP keycodes and native keysyms', async () => {
  const f = fixture();
  await inputHostTab(f.browser, tab, { kind: 'key', key: 'PageDown' });
  await inputHostTab(f.browser, tab, { kind: 'key', key: 'PageUp' });
  await inputHostTab(f.browser, tab, { kind: 'key', key: 'Shift+PageDown' });
  await inputHostTab(f.browser, tab, { kind: 'key', key: 'Shift+PageUp' });
  await inputHostTab(f.browser, tab, { kind: 'key', key: 'PageDown', modifiers: 8 });
  const keys = f.sent.filter(x => x.method === 'Input.dispatchKeyEvent' && x.params.type === 'keyDown').map(x => x.params);
  assert.deepEqual(keys, [
    { type: 'keyDown', key: 'PageDown', code: 'PageDown', windowsVirtualKeyCode: 34 },
    { type: 'keyDown', key: 'PageUp', code: 'PageUp', windowsVirtualKeyCode: 33 },
    { type: 'keyDown', key: 'PageDown', code: 'PageDown', modifiers: 8, windowsVirtualKeyCode: 34 },
    { type: 'keyDown', key: 'PageUp', code: 'PageUp', modifiers: 8, windowsVirtualKeyCode: 33 },
    { type: 'keyDown', key: 'PageDown', code: 'PageDown', modifiers: 8, windowsVirtualKeyCode: 34 },
  ]);

  // Native X11 fast path maps PageUp/PageDown to XK_Page_Up (0xff55) and XK_Page_Down (0xff56).
  const nativeCalls = [];
  const conn = { send: async method => method === 'Page.getFrameTree' ? { frameTree: { frame: { id: 'f', loaderId: 'doc' } } } : method === 'Page.createIsolatedWorld' ? { executionContextId: 7 } : method === 'Runtime.evaluate' ? { result: { value: true } } : {} };
  const nBrowser = { chariox_window_keys: new Set([tab.target_id]), resolvePageTarget: async () => ({ connection: conn, sessionId: 's' }), inputCapture: { run: async (_c, _s, fn) => fn() } };
  const nativeKey = (keysym, shift) => { nativeCalls.push([keysym, shift]); return true; };
  await inputHostTab(nBrowser, tab, { kind: 'key', key: 'PageDown' }, { nativeKey });
  await inputHostTab(nBrowser, tab, { kind: 'key', key: 'PageUp' }, { nativeKey });
  await inputHostTab(nBrowser, tab, { kind: 'key', key: 'PageDown', modifiers: 8 }, { nativeKey });
  assert.deepEqual(nativeCalls, [
    [0xff56, false],
    [0xff55, false],
    [0xff56, true],
  ]);

  // Unsupported keys remain rejected.
  await assert.rejects(inputHostTab(f.browser, tab, { kind: 'key', key: 'F12' }), /MD-2: unsupported key/);
});

test('row 2099: a mirror input whose copy ended is refused before anything of it is sent, so the viewer may send it again', async () => {
  const refusal = 'MP-11: stale mirror protection policy or admitted input';
  const inputs = {
    click: guard => ({ input: { kind: 'click', x: 10, y: 20 }, fenced: true, guard }),
    middle: guard => ({ input: { kind: 'click', x: 10, y: 20, button: 'middle' }, fenced: true, guard }),
    key: guard => ({ input: { kind: 'key', key: 'a' }, guard }),
    Enter: guard => ({ input: { kind: 'key', key: 'Enter' }, guard }),
    text: guard => ({ guard, perform: async send => { await guard(); return send('Input.insertText', { text: 'ü' }); } }),
  };
  for (const [name, resolved] of Object.entries(inputs)) {
    let checks = 0, refusedAt = 0;
    const physical = sent => sent.filter(call => call.method.startsWith('Input.')).length;
    const attempt = async endsAt => {
      const { browser, sent } = fixture(); checks = 0;
      const guard = async () => { assert.equal(physical(sent), 0, `${name}: no check after the first event`); if (++checks === endsAt) throw new Error(refusal); };
      const outcome = await inputHostTab(browser, tab, { kind: 'mirror' }, { resolveMirror: async () => resolved(guard) }).then(() => 'sent', error => error.message);
      return { outcome, physical: physical(sent) };
    };
    const whole = await attempt(0), all = checks;
    assert.equal(whole.outcome, 'sent'); assert(whole.physical > 0); assert(all > 0, `${name}: checked at least once`);
    for (let endsAt = 1; endsAt <= all; endsAt++) { assert.deepEqual(await attempt(endsAt), { outcome: refusal, physical: 0 }, `${name}: refused at check ${endsAt} of ${all}`); refusedAt = endsAt; }
    assert.equal(refusedAt, all);
  }
});

test('row 2488: direct agent pointer move dispatches mouseMoved without pressing a button and enforces viewport and document fences', async () => {
  const f = fixture();
  let checked = 0;
  await inputHostTab(f.browser, tab, { kind: 'move', x: 180, y: 110 }, {
    viewport: { css_width: 432, css_height: 768 },
    inputGuard: async () => { checked++; },
  });
  assert.equal(checked, 1, 'direct agent move checks the observed document fence');
  assert.deepEqual(
    f.sent.filter(c => c.method === 'Input.dispatchMouseEvent').map(c => c.params),
    [{ type: 'mouseMoved', x: 180, y: 110, button: 'none', buttons: 0 }],
    'dispatches only mouseMoved with no button press',
  );
  await assert.rejects(
    inputHostTab(f.browser, tab, { kind: 'move', x: 500, y: 110 }, { viewport: { css_width: 432, css_height: 768 } }),
    /outside|viewport/i,
  );
  await assert.rejects(
    inputHostTab(f.browser, tab, { kind: 'move', x: 180, y: 110 }, {
      viewport: { css_width: 432, css_height: 768 },
      inputGuard: async () => { throw new Error('stale_document_reference'); },
    }),
    /stale_document_reference/,
  );
});

test('row 2990: settleScroll awaits frame-quiet scroll settlement after wheel and target scroll, skips on display path, and tolerates transient context loss', async () => {
  const { browser, sent } = fixture();
  await inputHostTab(browser, tab, { kind: 'scroll', x: 10, y: 20, delta_x: 0, delta_y: 80 }, { settleScroll: true });
  const wheelEval = sent.filter(c => c.method === 'Runtime.evaluate');
  assert.equal(wheelEval.length, 1, 'wheel scroll with settleScroll awaits one settle evaluation');
  assert.equal(wheelEval[0].params.awaitPromise, true);
  assert.match(wheelEval[0].params.expression, /requestAnimationFrame/);
  assert.match(wheelEval[0].params.expression, /addEventListener\("scroll"/);

  sent.length = 0;
  let targetDispatchedBeforeSettle = false;
  let targetDispatched = 0;
  const orderConn = {
    send: async (method, params) => {
      sent.push({ method, params });
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'f', loaderId: 'doc' } } };
      if (method === 'Page.createIsolatedWorld') return { executionContextId: 7 };
      if (method === 'Runtime.evaluate') {
        targetDispatchedBeforeSettle = targetDispatched === 1;
        return { result: { value: { x: 0, y: 0 } } };
      }
      return {};
    },
  };
  const orderBrowser = { resolvePageTarget: async () => ({ connection: orderConn, sessionId: 's' }), inputCapture: { run: async (_c, _s, fn) => fn() } };
  await inputHostTab(orderBrowser, tab, { kind: 'scroll', target: 'backend:42' }, {
    settleScroll: true,
    onDispatch: () => { targetDispatched += 1; },
  });
  assert.equal(sent.filter(c => c.method === 'DOM.scrollIntoViewIfNeeded').length, 1);
  assert.equal(sent.filter(c => c.method === 'Runtime.evaluate').length, 1, 'scroll target with settleScroll awaits settle evaluation');
  assert.equal(sent.find(c => c.method === 'Runtime.evaluate').params.contextId, 7, 'scroll target settle runs in the isolated world');
  assert.equal(targetDispatchedBeforeSettle, true, 'scroll target marks dispatched before waiting for settle');

  // settleTabScroll creates and uses the isolated world even with an empty cache, and never falls back to the main world on failure.
  const fresh = fixture();
  await settleTabScroll(fresh.browser, tab);
  const tabEval = fresh.sent.find(c => c.method === 'Runtime.evaluate');
  assert.equal(tabEval?.params?.contextId, 7, 'settleTabScroll runs in the isolated world');

  const noWorldSent = [];
  const noWorldConn = {
    send: async (method, params) => {
      noWorldSent.push({ method, params });
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'f', loaderId: 'doc' } } };
      if (method === 'Page.createIsolatedWorld') throw new Error('isolated world unavailable');
      return {};
    },
  };
  const noWorldBrowser = { resolvePageTarget: async () => ({ connection: noWorldConn, sessionId: 's' }), inputCapture: { run: async (_c, _s, fn) => fn() } };
  await settleTabScroll(noWorldBrowser, tab);
  await inputHostTab(noWorldBrowser, tab, { kind: 'scroll', x: 10, y: 20, delta_x: 0, delta_y: 80 }, { settleScroll: true });
  assert.equal(noWorldSent.filter(c => c.method === 'Runtime.evaluate').length, 0, 'never falls back to main-world Runtime.evaluate if isolated world creation fails');

  // Background/hidden tab: initial evaluate reports hidden=true, then host polls until two consecutive reads match without hitting the 500ms cap.
  let hiddenPollCount = 0;
  const hiddenSnapshots = [
    { hidden: true, snapshot: [0, 0, 0, 0, 0] },
    [1, 0, 40, 0, 40],
    [1, 0, 40, 0, 40],
    [1, 0, 40, 0, 40],
  ];
  const hiddenConn = {
    send: async method => {
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'f', loaderId: 'doc' } } };
      if (method === 'Page.createIsolatedWorld') return { executionContextId: 7 };
      if (method === 'Runtime.evaluate') {
        const value = hiddenSnapshots[Math.min(hiddenPollCount, hiddenSnapshots.length - 1)];
        hiddenPollCount += 1;
        return { result: { value } };
      }
      return {};
    },
  };
  const hiddenBrowser = { resolvePageTarget: async () => ({ connection: hiddenConn, sessionId: 's' }), inputCapture: { run: async (_c, _s, fn) => fn() } };
  const tHidden = performance.now();
  await inputHostTab(hiddenBrowser, tab, { kind: 'scroll', x: 10, y: 20, delta_x: 0, delta_y: 40 }, { settleScroll: true });
  const hiddenMs = performance.now() - tHidden;
  assert.equal(hiddenPollCount, 4, 'hidden tab polls until offsets stop changing for two consecutive reads');
  assert.ok(hiddenMs < 300, `hidden tab settle must finish fast via host polling, took ${Math.round(hiddenMs)}ms`);

  sent.length = 0;
  await inputHostTab(browser, tab, { kind: 'scroll', x: 10, y: 20, delta_x: 0, delta_y: 80 }, { settleScroll: false });
  assert.equal(sent.filter(c => c.method === 'Runtime.evaluate').length, 0, 'display scroll path (settleScroll=false) does not run settle evaluation');

  // Non-cancellation Runtime.evaluate error (e.g. navigation during scroll) degrades cleanly without failing the already-dispatched scroll.
  const failingConn = {
    send: async method => {
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'f', loaderId: 'doc' } } };
      if (method === 'Page.createIsolatedWorld') return { executionContextId: 7 };
      if (method === 'Runtime.evaluate') throw new Error('Execution context was destroyed');
      return {};
    },
  };
  const failingBrowser = { resolvePageTarget: async () => ({ connection: failingConn, sessionId: 's' }), inputCapture: { run: async (_c, _s, fn) => fn() } };
  await inputHostTab(failingBrowser, tab, { kind: 'scroll', x: 10, y: 20, delta_x: 0, delta_y: 80 }, { settleScroll: true });

  // Cancellation during settle still propagates.
  const ac = new AbortController();
  const cancellingConn = {
    send: async method => {
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'f', loaderId: 'doc' } } };
      if (method === 'Page.createIsolatedWorld') return { executionContextId: 7 };
      if (method === 'Runtime.evaluate') {
        ac.abort();
        return new Promise(() => {});
      }
      return {};
    },
  };
  const cancellingBrowser = { resolvePageTarget: async () => ({ connection: cancellingConn, sessionId: 's' }), inputCapture: { run: async (_c, _s, fn) => fn() } };
  await assert.rejects(
    inputHostTab(cancellingBrowser, tab, { kind: 'scroll', x: 10, y: 20, delta_x: 0, delta_y: 80 }, { settleScroll: true, signal: ac.signal }),
    error => error?.code === 'browser_action_cancelled',
  );

  // Row 2990: a hidden-tab follow-up poll that never answers must still stay within maxWaitMs
  // and pass a bounded timeoutMs to CDP so it never waits for the 5s default request timeout.
  let stalledEvalCalls = 0;
  const evalOptions = [];
  const stalledHiddenConn = {
    send: (method, _params, _sessionId, options) => {
      if (method === 'Runtime.evaluate') {
        stalledEvalCalls += 1;
        evalOptions.push(options);
        if (stalledEvalCalls === 1) {
          return Promise.resolve({ result: { value: { hidden: true, snapshot: [0, 0, 0, 0, 0] } } });
        }
        return new Promise(() => {});
      }
      return Promise.resolve({});
    },
  };
  const tStalled = performance.now();
  const stalledWait = waitForScrollSettle(stalledHiddenConn, 's', { contextId: 7, maxWaitMs: 120 });
  const stalledOutcome = await Promise.race([
    stalledWait.then(() => 'settled'),
    new Promise(resolve => setTimeout(() => resolve('exceeded'), 400)),
  ]);
  const stalledMs = performance.now() - tStalled;
  assert.equal(stalledOutcome, 'settled', `unanswered hidden-tab poll must not exceed maxWaitMs (took ${Math.round(stalledMs)}ms)`);
  assert.equal(stalledEvalCalls, 2, 'hidden-tab poll should stop after the unanswered follow-up look times out');
  assert.ok(
    Number.isFinite(evalOptions[1]?.timeoutMs) && evalOptions[1].timeoutMs > 0 && evalOptions[1].timeoutMs <= 120,
    `follow-up poll must pass remaining timeoutMs <= maxWaitMs to CDP, got ${JSON.stringify(evalOptions[1])}`,
  );
});

test('row 2990: mirror-resolved human wheel scroll never awaits settle even if settleScroll is true, while direct agent scroll still settles', async () => {
  const { browser, sent } = fixture();
  await inputHostTab(
    browser,
    tab,
    { kind: 'mirror', subscription_id: 'sub-1', sequence: 1, action: { kind: 'scroll', x: 10, y: 20, delta_x: 0, delta_y: 120 } },
    {
      settleScroll: true,
      resolveMirror: async () => ({ input: { kind: 'scroll', x: 10, y: 20, delta_x: 0, delta_y: 120 } }),
    },
  );
  assert.equal(sent.filter(c => c.method === 'Input.dispatchMouseEvent' && c.params?.type === 'mouseWheel').length, 1, 'mirror wheel still dispatches mouseWheel');
  assert.equal(sent.filter(c => c.method === 'Runtime.evaluate').length, 0, 'mirror-resolved wheel must never wait on settleCurrentScroll');

  sent.length = 0;
  await inputHostTab(browser, tab, { kind: 'scroll', x: 10, y: 20, delta_x: 0, delta_y: 120 }, { settleScroll: true });
  assert.equal(sent.filter(c => c.method === 'Runtime.evaluate').length, 1, 'direct agent scroll still awaits settleCurrentScroll');
});
