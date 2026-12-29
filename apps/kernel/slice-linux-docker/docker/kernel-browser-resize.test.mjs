// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: the ordinary controller entry uses this layout mutation.
import test from 'node:test';import assert from 'node:assert/strict';
import {resizeBrowserPage} from './kernel-browser-resize.mjs';
import {KernelBrowserHost} from './kernel-browser-host.mjs';
import {UserDomainRefusal} from './kernel-browser-refusal.mjs';
const command={op:'resize',tab_id:'t',generation:1,width:900,height:600};
function fixture(){
 const calls=[],tab={tab_id:'t',target_id:'T'},old={width:1280,height:800},bounds={width:1280,height:888,windowState:'normal'};
 const stream={tab_id:'t',invalidate(){calls.push('stream_reset')}};
 const host={generation:1,tabs:new Map([['t',tab]]),displays:new Map([['s',stream]]),pageSize:()=>old,
  browser:{resolvePageTarget:async()=>({sessionId:'s',connection:{send:async(m,p)=>{calls.push([m,p]);if(m==='Browser.setWindowBounds')Object.assign(bounds,p.bounds);return {windowId:7,bounds:{...bounds}};}}})},
  chromium:{desktop:{binding:()=>({})}},chromeWindows:{resolve:async()=>{},current:()=>({tabbed:{scale:1,page_rect:{width:old.width,height:old.height}}}),retire:reason=>calls.push(reason)},closeCompositors:async()=>calls.push('close_source'),setLayout:async(t,owner,size)=>{calls.push(['layout',owner,size]);Object.assign(old,size)},stateSignal:{notify(){}},rebindWindows:async()=>calls.push('rebind')};
 return {host,tab,calls,stream};
}
test('MP-08/MP-10 resize changes native bounds and page layout without closing mirrors',async()=>{
 const {host,tab,calls,stream}=fixture();assert.deepEqual(await resizeBrowserPage(host,tab,command),{width:900,height:600});
 assert.equal(calls[1],'viewport_resize');assert.equal(calls[2],'close_source');assert.deepEqual(host.windowLayout,{width:900,height:600});
 assert.deepEqual(calls.find(call=>Array.isArray(call)&&call[0]==='Browser.setWindowBounds'),['Browser.setWindowBounds',{windowId:7,bounds:{width:900,height:688}}]);
 assert.deepEqual(calls.find(call=>Array.isArray(call)&&call[0]==='layout'),['layout','resize',{width:900,height:600}]);assert.equal(stream.css_width,900);assert.equal(stream.css_height,600);
 const count=calls.length;await resizeBrowserPage(host,tab,command);assert.equal(calls.length,count+1,'same size reads the current window but produces no intermediate resizes');
});
test('MP-08/MP-10 resize refreshes a cached page rectangle before measuring the native window inset',async()=>{
 const {host,tab,calls}=fixture();let refreshed=false;
 host.chromeWindows.current=()=>({tabbed:{scale:1,page_rect:refreshed?{width:1280,height:800}:{width:1600,height:1000}}});
 host.chromeWindows.resolve=async()=>{refreshed=true;assert(!calls.some(call=>Array.isArray(call)&&call[0]==='Browser.setWindowBounds'),'refresh precedes the resize mutation')};
 assert.deepEqual(await resizeBrowserPage(host,tab,command),{width:900,height:600});
 assert(refreshed);assert.deepEqual(calls.find(call=>Array.isArray(call)&&call[0]==='Browser.setWindowBounds'),['Browser.setWindowBounds',{windowId:7,bounds:{width:900,height:688}}]);
});
test('MP-08/MP-11 a target retired while refreshing geometry cannot resize its replacement',async()=>{
 const {host,tab,calls}=fixture();host.chromeWindows.resolve=async()=>{host.generation=2};
 await assert.rejects(resizeBrowserPage(host,tab,command),/target retired/);
 assert(!calls.some(call=>Array.isArray(call)&&call[0]==='Browser.setWindowBounds'));
});
// BH (Miguel 11-20: a big screen's page stopped at 1080): a headed browser lays out the asked page when it fits its video
// bound (2560 per side, 2560x1600 in area), else the largest page of the asked shape inside it, and answers that size.
for(const [asked,applied] of [[[1700,2100],[1700,2100]],[[1620,1654],[1620,1654]],[[2560,1600],[2560,1600]],[[2900,1900],[2500,1638]],[[3840,2400],[2560,1600]]])test(`BH headed resize ${asked.join('x')} lays out ${applied.join('x')}`,async()=>{
 const {host,tab,calls}=fixture();assert.deepEqual(await resizeBrowserPage(host,tab,{...command,width:asked[0],height:asked[1]}),{width:applied[0],height:applied[1]});
 assert.deepEqual(calls.find(call=>Array.isArray(call)&&call[0]==='layout'),['layout','resize',{width:applied[0],height:applied[1]}]);
});
// A headed Chrome routes input by the last frame it drew: a resize answers only after the shown Tab drew one at the new size.
test('MP-08/MP-10 a headed resize of the shown Tab draws a frame at the new size before it answers',async()=>{
 const {host,tab,calls}=fixture();host.browser.inputCapture={visibility:async()=>true};
 assert.deepEqual(await resizeBrowserPage(host,tab,command),{width:900,height:600});
 const at=method=>calls.findIndex(call=>Array.isArray(call)&&call[0]===method);
 assert.deepEqual(calls[at('Page.captureScreenshot')],['Page.captureScreenshot',{format:'jpeg',quality:1,optimizeForSpeed:true,captureBeyondViewport:false}]);
 assert(at('Page.captureScreenshot')>at('layout')&&at('layout')>at('Browser.setWindowBounds'),'the frame is drawn after the window and the page took the new size');
});
test('MP-08/MP-10 a headed resize frame wait is best-effort and bounded: a frame not drawn or a failed read leaves the resize answered and named',async()=>{
 const {host,tab}=fixture(),timings=[],send=(await host.browser.resolvePageTarget()).connection.send;
 host.timing=name=>timings.push(name);host.browser.inputCapture={visibility:async(connection,sessionId,wake)=>{assert.equal(wake,true,'a busy renderer counts as hidden');return true;}};
 host.browser.resolvePageTarget=async()=>({sessionId:'s',connection:{send:async(m,p,sessionId,options)=>{if(m!=='Page.captureScreenshot')return send(m,p);assert.deepEqual(options,{timeoutMs:1000,presentationUnchanged:true});throw Object.assign(Error('browser CDP method Page.captureScreenshot timed out after 1000ms'),{code:'browser_cdp_timeout'});}}});
 assert.deepEqual(await resizeBrowserPage(host,tab,command),{width:900,height:600});assert.deepEqual(timings,['resize_frame_timeout']);assert.deepEqual(host.resizeSettled,{width:900,height:600});
 host.browser.inputCapture={visibility:async()=>{throw Error('Execution context was destroyed');}};
 assert.deepEqual(await resizeBrowserPage(host,tab,{...command,width:902}),{width:902,height:600},'a navigation during the read does not fail the applied resize');
 assert.deepEqual(timings,['resize_frame_timeout','resize_frame_failed']);assert.deepEqual(host.resizeSettled,{width:902,height:600});
});
// Review o#2405: on a desktop-bound browser every capture goes through the presentation fence. The frame capture changes no
// presentation and bypasses it, so a renderer too busy for the fence's restore proof cannot leave the live view frozen.
test('MP-08/MP-10 a headed resize leaves the presentation fence clean, also when the renderer is too busy to draw in time',async()=>{
 const {fenceScreenshotPresentation}=await import('./browser-capture-presentation.mjs');
 for(const busy of [false,true]){
  const {host,tab,calls}=fixture(),timings=[];
  const connection={send:async(m,p)=>{calls.push([m,p]);if(m==='Browser.getWindowForTarget')return {windowId:7,bounds:{width:1280,height:888,windowState:'normal'}};
   if(m==='Page.captureScreenshot'&&busy)return new Promise(()=>{});if(m==='Runtime.evaluate')return new Promise(()=>{});return {};}};
  fenceScreenshotPresentation(connection);host.timing=name=>timings.push(name);
  host.browser={resolvePageTarget:async()=>({sessionId:'s',connection}),inputCapture:{visibility:async()=>true}};
  const started=performance.now();
  assert.deepEqual(await resizeBrowserPage(host,tab,command),{width:900,height:600});
  const waited=performance.now()-started;
  assert(busy?waited>=990&&waited<1500:waited<500,`answered ${busy?'at the bound':'once drawn'}: ${Math.round(waited)} ms`);
  assert.deepEqual(timings,busy?['resize_frame_timeout']:[]);assert.deepEqual(host.resizeSettled,{width:900,height:600});
  assert(calls.some(call=>call[0]==='Page.captureScreenshot'),'the frame was asked for');
  assert(!calls.some(call=>call[0]==='Runtime.evaluate'),'no restore proof runs for it');
  const fence=connection.presentationFence;
  assert.equal(fence.intervals.length,0,'the fence opened no interval');assert(fence.stable(Date.now()),'later native frames stay admitted');
  assert.equal(await new Promise(resolve=>{fence.whenStable(()=>resolve(true));setTimeout(resolve,200,false);}),true,'a source waiting on the fence resumes');
 }
});
test('MP-08/MP-10 a hidden Tab or a headless browser draws no frame on resize',async()=>{
 {const {host,tab,calls}=fixture();host.browser.inputCapture={visibility:async()=>false};await resizeBrowserPage(host,tab,command);assert(!calls.some(call=>call[0]==='Page.captureScreenshot'),'hidden: nothing to draw');}
 {const {host,tab,calls}=fixture();host.chromium.desktop={binding:()=>null};host.browser.inputCapture={visibility:async()=>true};await resizeBrowserPage(host,tab,command);assert(!calls.some(call=>call[0]==='Page.captureScreenshot'),'headless lays out synchronously');}
});
test('BH a headless browser (a Linux desktop object that is not bound) lays out a 2900x1900 or 3840x2400 page as asked',async()=>{
 for(const [width,height] of [[2900,1900],[3840,2400]]){const {host,tab}=fixture();host.chromium.desktop={binding:()=>null};assert.deepEqual(await resizeBrowserPage(host,tab,{...command,width,height}),{width,height});}
});
for(const bad of [{width:0},{width:900.5},{height:NaN},{width:3842},{height:3842},{width:3840,height:2402}])test('MP-08/MP-11 malformed or oversized resize fails before native mutation '+JSON.stringify(bad),async()=>{
 const {host,tab,calls}=fixture();await assert.rejects(resizeBrowserPage(host,tab,{...command,...bad}),/viewport between/);assert.deepEqual(calls,[]);
});
test('MP-08/MP-11 cancellation and retired target cannot move a replacement window',async()=>{
 const {host,tab,calls}=fixture(),abort=new AbortController();abort.abort();await assert.rejects(resizeBrowserPage(host,tab,command,abort.signal));assert.deepEqual(calls,[]);
 host.generation=2;await assert.rejects(resizeBrowserPage(host,tab,command),/target retired/);assert(!calls.some(c=>Array.isArray(c)&&c[0]==='Browser.setWindowBounds'));
});

test('MP-08/MP-10 the ordinary host browser entry routes the resize mutation',async()=>{
 const {host,tab}=fixture();Object.assign(host,{admittedOffer:KernelBrowserHost.prototype.admittedOffer,wakeTarget:async()=>{},isDeferredUnloaded:()=>false,deferredRestoreTabs:new Map(),start:async()=>{},h264:true,protection:{unknown:false},streams:new Map(),target:async command=>{assert.equal(command.generation,1);return tab},displayTarget:async command=>{assert.equal(command.generation,1);return tab},appForInput:()=>null});
 assert.deepEqual(await KernelBrowserHost.prototype.requestNow.call(host,command),{width:900,height:600});
});
test('MP-08/MP-10 failed layout application leaves the last committed size retryable',async()=>{
 const proto=KernelBrowserHost.prototype,host={chromium:{desktop:null},layouts:new Map(),layoutRevisions:new Map(),browser:{setLayout:async()=>{throw Error('layout unavailable')}},pageSize:proto.pageSize,noteLayout:proto.noteLayout,layoutRevision:proto.layoutRevision};
 await assert.rejects(proto.setLayout.call(host,{tab_id:'t',target_id:'T'},'resize',{width:900,height:600}),/layout unavailable/);assert.equal(host.layouts.size,0);assert.equal(host.layoutRevisions.size,0);
});

test('MP-08/MP-10 resize refuses odd video dimensions before mutating the window',async()=>{const {host,tab,calls}=fixture();await assert.rejects(resizeBrowserPage(host,tab,{...command,width:901}),/even/);assert.deepEqual(calls,[])});

// A Tab opened in the resized window starts at the window's size: the person's view needs no second resize (which retires the band under a click).
test('MP-08/MP-10 resize lays out every Tab of the shared window',async()=>{
 const {host,tab,calls}=fixture();const other={tab_id:'u',target_id:'U'};host.tabs.set('u',other);
 await resizeBrowserPage(host,tab,command);
 assert.deepEqual(calls.filter(c=>Array.isArray(c)&&c[0]==='layout').map(c=>c[2]),[{width:900,height:600},{width:900,height:600}]);
});

// #1073 P2: Tab layouts commit one by one; a failure after the first must not let a retry of the same size take the
// same-size shortcut while the other Tab, the streams and the window bindings are still at the old size.
test('MP-08/MP-10 a retried resize completes a partially applied one across every Tab, stream and binding',async()=>{
 const proto=KernelBrowserHost.prototype,calls=[],bounds={width:1280,height:888,windowState:'normal'};
 const tabs=new Map([['t',{tab_id:'t',target_id:'T'}],['u',{tab_id:'u',target_id:'U'}]]);
 const streams=[{tab_id:'t',invalidate(){calls.push('reset t')}},{tab_id:'u',invalidate(){calls.push('reset u')}}];
 let failU=1;
 const host={generation:1,tabs,displays:new Map(streams.map((s,i)=>[String(i),s])),layouts:new Map(),layoutRevisions:new Map(),windowLayout:null,
  pageSize:proto.pageSize,noteLayout:proto.noteLayout,layoutRevision:proto.layoutRevision,setLayout:proto.setLayout,
  browser:{nativeViewport:async target_id=>({target_id,width:bounds.width,height:bounds.height-88}),setLayout:async target=>{if(target==='U'&&failU-->0)throw Error('layout unavailable');calls.push('layout '+target)},
   resolvePageTarget:async()=>({sessionId:'s',connection:{send:async(m,p)=>{if(m==='Browser.setWindowBounds')Object.assign(bounds,p.bounds);return {windowId:7,bounds:{...bounds}};}}})},
  chromium:{desktop:{binding:()=>({})}},chromeWindows:{resolve:async()=>{},current:()=>({tabbed:{scale:1,page_rect:{width:bounds.width,height:bounds.height-88}}}),retire:()=>{}},
  closeCompositors:async()=>{},stateSignal:{notify(){}},rebindWindows:async()=>calls.push('rebind')};
 host.browser.resolvePageTarget=host.browser.resolvePageTarget.bind(host.browser);
 await assert.rejects(resizeBrowserPage(host,tabs.get('t'),command),/layout unavailable/);
 assert.deepEqual(host.pageSize('t'),{width:900,height:600},'the first Tab already committed');
 assert.deepEqual(host.pageSize('u'),{width:1280,height:800});assert(!calls.includes('rebind'));
 calls.length=0;
 assert.deepEqual(await resizeBrowserPage(host,tabs.get('t'),command),{width:900,height:600});
 for(const id of ['t','u'])assert.deepEqual(host.pageSize(id),{width:900,height:600},`Tab ${id} at the window size`);
 for(const s of streams)assert.deepEqual([s.css_width,s.css_height],[900,600],`stream of ${s.tab_id} at the window size`);
 assert(calls.includes('reset t')&&calls.includes('reset u')&&calls.includes('rebind'),'streams invalidated and windows re-bound: '+calls);
 // Once complete, the same size is a no-op again.
 calls.length=0;await resizeBrowserPage(host,tabs.get('t'),command);assert.deepEqual(calls,[]);
});

test('MP-08/MP-10 resize waits for a native fit to settle before measuring shared window geometry',async()=>{
 const {withWindowGeometry}=await import('./kernel-browser-window-geometry.mjs');
 const {fitNativeViewport}=await import('./kernel-browser-native-viewport.mjs');
 const {host,tab}=fixture();let bounds={width:1280,height:888,windowState:'normal'},fitting=false,release;
 const held=new Promise(resolve=>{release=resolve}),calls=[];
 const connection={async send(method,params){
  calls.push(method);
  if(method==='Browser.setWindowBounds')bounds={...bounds,...params.bounds};
  return {windowId:7,bounds:{...bounds}};
 }};
 host.browser.resolvePageTarget=async()=>({connection,sessionId:'s'});
 host.chromeWindows.current=()=>({tabbed:{scale:1,page_rect:{width:1280,height:800}}});
 const fit=withWindowGeometry(connection,()=>fitNativeViewport({connection,windowId:7,sessionId:'s',width:1280,height:800,wait:async()=>{},measure:async()=>{fitting=true;await held;return {width:1280,height:800}}}));
 while(!fitting)await new Promise(resolve=>setImmediate(resolve));
 const before=calls.length,resize=resizeBrowserPage(host,tab,command);resize.catch(()=>{});
 await new Promise(resolve=>setImmediate(resolve));
 try{assert.equal(calls.length,before,'resize must not measure a fitting window')}finally{release()}
 await fit;assert.deepEqual(await resize,{width:900,height:600});
});

test('MP-08/MP-10 compositor shutdown runs outside the window geometry lane',async()=>{
 const {withWindowGeometry}=await import('./kernel-browser-window-geometry.mjs');
 const {host,tab}=fixture(),{connection}=await host.browser.resolvePageTarget(tab.target_id);
 host.closeCompositors=()=>withWindowGeometry(connection,async()=>{});
 const timeout=new Promise((_,reject)=>{const timer=setTimeout(()=>reject(Error('geometry lane deadlocked during close')),1000);timer.unref()});
 await Promise.race([resizeBrowserPage(host,tab,command),timeout]);
});

test('MP-08/MP-11 a native capture retired while waiting cannot fit a stale layout',async()=>{
 const {withWindowGeometry}=await import('./kernel-browser-window-geometry.mjs');
 const {LinuxCapture}=await import('./kernel-browser-native.mjs');
 let release,current=true,calls=0;
 const connection={send:async()=>{calls++;return {}}};
 const held=withWindowGeometry(connection,()=>new Promise(resolve=>{release=resolve}));
 while(!release)await new Promise(resolve=>setImmediate(resolve));
 const capture={connection,pageWindow:null,valid:()=>current};
 const read=LinuxCapture.prototype.prepareReadback.call(capture);read.catch(()=>{});
 current=false;release();await held;
 await assert.rejects(read,/native attestation retired/);assert.equal(calls,0);
});

for(const resized of [false,true])test('MP-08/MP-10 headless resize measures the shared window rather than a Tab layout: '+(resized?'resized':'launch'),async()=>{
 const tab={tab_id:'new',target_id:'NEW'},bounds={width:resized?506:1280,height:resized?709:887,windowState:'normal'},layouts=[];
 const connection={send:async(method,params)=>{if(method==='Page.getLayoutMetrics')return{cssLayoutViewport:{clientWidth:resized?1280:506,clientHeight:resized?800:622}};if(method==='Browser.setWindowBounds')Object.assign(bounds,params.bounds);return{windowId:7,bounds:{...bounds}}}};
 const host={admittedOffer:KernelBrowserHost.prototype.admittedOffer,wakeTarget:async()=>{},isDeferredUnloaded:()=>false,deferredRestoreTabs:new Map(),start:async()=>{},h264:true,generation:1,protection:{unknown:false},streams:new Map(),target:async()=>tab,displayTarget:async()=>tab,appForInput:()=>null,tabs:new Map([['new',tab]]),displays:new Map(),windowLayout:resized?{width:506,height:622}:null,pageSize:()=>({width:1280,height:800}),browser:{resolvePageTarget:async()=>({connection,sessionId:'s'})},chromium:{desktop:{binding:()=>null}},chromeWindows:{retire:()=>{}},closeCompositors:async()=>{},setLayout:async(t,owner,size)=>layouts.push(size),stateSignal:{notify(){}},rebindWindows:async()=>{}};
 assert.deepEqual(await KernelBrowserHost.prototype.requestNow.call(host,{op:'resize',tab_id:'new',generation:1,width:900,height:600}),{width:900,height:600});
 assert.equal(bounds.width,900);assert.equal(bounds.height,687);assert.deepEqual(layouts,[{width:900,height:600}]);
});

for(const scale of [1,2])test(`row 634: transient native window lease retirement during measure retries cleanly at DPR ${scale}`,async()=>{
 const {host,tab,calls}=fixture();
 let resolves=0,reads=0;
 host.chromeWindows.resolve=async()=>{
  resolves++;
  if(resolves===1)throw Error('MP-11: native window inventory lease');
 };
 host.chromeWindows.current=()=>{
  reads++;
  if(reads===1)throw new UserDomainRefusal('stale_reference');
  return {tabbed:{scale,page_rect:{width:1280*scale,height:800*scale}}};
 };
 assert.deepEqual(await resizeBrowserPage(host,tab,command),{width:900,height:600});
 assert.equal(resolves,3,'retried after inventory lease error and stale current()');
 assert.equal(reads,2);
 assert.deepEqual(calls.find(call=>Array.isArray(call)&&call[0]==='Browser.setWindowBounds'),['Browser.setWindowBounds',{windowId:7,bounds:{width:900,height:688}}]);
 assert.deepEqual(host.resizeSettled,{width:900,height:600});
});

test('row 634: transient native window lease retirement during rebindWindows retries and settles resizeSettled',async()=>{
 const {host,tab}=fixture();
 let rebinds=0;
 host.rebindWindows=async()=>{
  rebinds++;
  if(rebinds===1)throw Error('MP-11: native window inventory lease');
  if(rebinds===2)throw new UserDomainRefusal('stale_reference');
 };
 assert.deepEqual(await resizeBrowserPage(host,tab,command),{width:900,height:600});
 assert.equal(rebinds,3);
 assert.deepEqual(host.resizeSettled,{width:900,height:600});
});

test('row 634: rebindWindows retries when real chromeWindows.bound has not settled yet after setWindowBounds',async()=>{
 const {host,tab}=fixture();
 host.chromeWindows.bound=null;
 let rebinds=0;
 host.rebindWindows=async()=>{
  rebinds++;
  if(rebinds>=2)host.chromeWindows.bound={tabbed:{isCurrent:()=>true}};
 };
 assert.deepEqual(await resizeBrowserPage(host,tab,command),{width:900,height:600});
 assert.equal(rebinds,2);
 assert.deepEqual(host.resizeSettled,{width:900,height:600});
});

for(const failure of [
 ['inventory_lease',()=>Error('MP-11: native window inventory lease')],
 ['stale_reference',()=>new UserDomainRefusal('stale_reference')],
])test(`row 634: persistent ${failure[0]} in measure reports a plain actionable refusal through host.handle`,async()=>{
 const {host,tab,calls}=fixture();
 let attempts=0;
 const marks=[];
 host.chromeWindows.resolve=async()=>{attempts++;throw failure[1]();};
 Object.assign(host,{
  timing:label=>marks.push(label),
  wakeShown:()=>{},
  nativeComputer:{held:new Set()},
  protection:{unknown:false,values:[]},
  request:async(params,{signal})=>resizeBrowserPage(host,tab,params,signal),
 });
 const reply=await KernelBrowserHost.prototype.handleNow.call(host,{id:634,method:'host.browser',params:command});
 assert.equal(reply.ok,false);
 assert.equal(reply.error.code,'kernel_browser_failed');
 assert.match(reply.error.message,/native window lease retired/i);
 assert.match(reply.error.message,/refresh the browser view/i);
 assert(!reply.error.message.includes('MP-11:'),reply.error.message);
 assert(!reply.error.message.includes('User-domain request refused'),reply.error.message);
 assert(!reply.error.message.includes('MD-2: host browser operation failed'),reply.error.message);
 assert.equal(attempts,4,'initial attempt plus bounded retries');
 assert(!calls.some(call=>Array.isArray(call)&&call[0]==='Browser.setWindowBounds'),'no native resize mutation after failed measure');
 assert(marks.some(mark=>mark.includes('native_window_inventory_retired')),`expected retired inventory diagnostic in ${JSON.stringify(marks)}`);
});

test('row 634: persistent lease retirement in rebindWindows reports a plain refusal and leaves resizeSettled unset',async()=>{
 const {host,tab}=fixture();
 let rebinds=0;
 host.rebindWindows=async()=>{rebinds++;throw Error('MP-11: native window inventory lease');};
 Object.assign(host,{
  timing:()=>{},
  wakeShown:()=>{},
  nativeComputer:{held:new Set()},
  protection:{unknown:false,values:[]},
  request:async(params,{signal})=>resizeBrowserPage(host,tab,params,signal),
 });
 const reply=await KernelBrowserHost.prototype.handleNow.call(host,{id:635,method:'host.browser',params:command});
 assert.equal(reply.ok,false);
 assert.equal(reply.error.code,'kernel_browser_failed');
 assert.match(reply.error.message,/native window lease retired/i);
 assert(!reply.error.message.includes('MP-11:'),reply.error.message);
 assert(!reply.error.message.includes('MD-2: host browser operation failed'),reply.error.message);
 assert.equal(rebinds,4);
 assert.equal(host.resizeSettled,undefined);
});

for(const failure of [
 ['inventory_lease',()=>Error('MP-11: native window inventory lease')],
 ['stale_reference',()=>new UserDomainRefusal('stale_reference')],
])test(`row 634: persistent ${failure[0]} through real KernelBrowserHost.prototype.rebindWindows refuses instead of succeeding with bound === null`,async()=>{
 const {host,tab,stream}=fixture();
 let measureDone=false,rebindAttempts=0,rebindSourceCalls=0;
 const retires=[];
 host.chromium.display={owned:true};
 host.chromeWindows.bound={tabbed:{isCurrent:()=>true}};
 host.chromeWindows.retire=reason=>{retires.push(reason);host.chromeWindows.bound=null;};
 host.chromeWindows.resolve=async()=>{
  if(!measureDone){measureDone=true;return;}
  rebindAttempts++;
  throw failure[1]();
 };
 host.rebindWindows=KernelBrowserHost.prototype.rebindWindows;
 stream.rebinding={settle(){}};
 stream.rebindSource=async()=>{rebindSourceCalls++;};
 Object.assign(host,{
  timing:()=>{},
  wakeShown:()=>{},
  nativeComputer:{held:new Set()},
  protection:{unknown:false,values:[]},
  request:async(params,{signal})=>resizeBrowserPage(host,tab,params,signal),
 });
 const reply=await KernelBrowserHost.prototype.handleNow.call(host,{id:637,method:'host.browser',params:command});
 assert.equal(reply.ok,false);
 assert.equal(reply.error.code,'kernel_browser_failed');
 assert.match(reply.error.message,/native window lease retired/i);
 assert(!reply.error.message.includes('MP-11:'),reply.error.message);
 assert(!reply.error.message.includes('MD-2: host browser operation failed'),reply.error.message);
 assert.equal(rebindAttempts,4,'initial rebind plus bounded retries');
 assert.equal(host.chromeWindows.bound,null);
 assert.equal(host.resizeSettled,undefined);
 assert.equal(rebindSourceCalls,0,'must not rebind displays while chromeWindows.bound is null');
 assert(retires.includes('viewport_resize'));
 assert(retires.includes('window_changed'));
});

test('row 634: persistent bound === null after non-throwing rebindWindows exhausts retries and refuses',async()=>{
 const {host,tab,stream}=fixture();
 let rebinds=0,rebindSourceCalls=0;
 host.chromeWindows.bound=null;
 host.rebindWindows=async()=>{rebinds++;};
 stream.rebinding={settle(){}};
 stream.rebindSource=async()=>{rebindSourceCalls++;};
 Object.assign(host,{
  timing:()=>{},
  wakeShown:()=>{},
  nativeComputer:{held:new Set()},
  protection:{unknown:false,values:[]},
  request:async(params,{signal})=>resizeBrowserPage(host,tab,params,signal),
 });
 const reply=await KernelBrowserHost.prototype.handleNow.call(host,{id:638,method:'host.browser',params:command});
 assert.equal(reply.ok,false);
 assert.equal(reply.error.code,'kernel_browser_failed');
 assert.match(reply.error.message,/native window lease retired/i);
 assert.equal(rebinds,4);
 assert.equal(host.resizeSettled,undefined);
 assert.equal(rebindSourceCalls,0);
});

test('row 634: non-lease chromeWindows.resolve error through real KernelBrowserHost.prototype.rebindWindows fails immediately without silent success',async()=>{
 const {host,tab,stream}=fixture();
 let measureDone=false,rebindAttempts=0,rebindSourceCalls=0;
 const retires=[];
 host.chromium.display={owned:true};
 host.chromeWindows.bound={tabbed:{isCurrent:()=>true}};
 host.chromeWindows.retire=reason=>{retires.push(reason);host.chromeWindows.bound=null;};
 host.chromeWindows.resolve=async()=>{
  if(!measureDone){measureDone=true;return;}
  rebindAttempts++;
  throw Object.assign(Error('browser CDP method Browser.getWindowForTarget timed out after 5000ms'),{code:'browser_cdp_timeout'});
 };
 host.rebindWindows=KernelBrowserHost.prototype.rebindWindows;
 stream.rebinding={settle(){}};
 stream.rebindSource=async()=>{rebindSourceCalls++;};
 Object.assign(host,{
  timing:()=>{},
  wakeShown:()=>{},
  nativeComputer:{held:new Set()},
  protection:{unknown:false,values:[]},
  request:async(params,{signal})=>resizeBrowserPage(host,tab,params,signal),
 });
 const reply=await KernelBrowserHost.prototype.handleNow.call(host,{id:639,method:'host.browser',params:command});
 assert.equal(reply.ok,false);
 assert.equal(reply.error.code,'kernel_browser_failed');
 assert(!/native window lease retired/i.test(reply.error.message),reply.error.message);
 assert.match(reply.error.message,/browser_cdp_timeout/);
 assert.equal(rebindAttempts,1,'non-lease errors must not retry as lease retirement');
 assert.equal(host.chromeWindows.bound,null);
 assert.equal(host.resizeSettled,undefined);
 assert.equal(rebindSourceCalls,0);
 assert(retires.includes('window_changed'));
});

test('row 634: cancellation and generation retirement abort lease retries immediately',async()=>{
 {
  const {host,tab}=fixture(),abort=new AbortController();
  let attempts=0;
  host.chromeWindows.resolve=async()=>{attempts++;abort.abort();throw Error('MP-11: native window inventory lease');};
  await assert.rejects(resizeBrowserPage(host,tab,command,abort.signal),error=>error?.code==='browser_action_cancelled');
  assert.equal(attempts,1);
 }
 {
  const {host,tab}=fixture();
  let attempts=0;
  host.chromeWindows.resolve=async()=>{attempts++;host.generation=2;throw Error('MP-11: native window inventory lease');};
  await assert.rejects(resizeBrowserPage(host,tab,command),/target retired/);
  assert.equal(attempts,1);
 }
});

test('row 634: tall resize after transient lease retirement updates layout for y > 800 clicks',async()=>{
 const {host,tab}=fixture();
 let resolves=0;
 host.chromeWindows.resolve=async()=>{if(++resolves===1)throw Error('MP-11: native window inventory lease');};
 assert.deepEqual(await resizeBrowserPage(host,tab,{...command,width:1280,height:1040}),{width:1280,height:1040});
 assert.deepEqual(host.pageSize(tab.tab_id),{width:1280,height:1040});
 const {inputHostTab}=await import('./kernel-browser-input.mjs');
 const sent=[];
 const cdp={send:async(method,params)=>{sent.push([method,params]);if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f',loaderId:'d'}}};return {};}};
 const browser={resolvePageTarget:async()=>({connection:cdp,sessionId:'s'}),resolveInputTarget:async()=>({connection:cdp,sessionId:'s'}),inputCapture:{run:async(_c,_s,fn)=>fn()}};
 await inputHostTab(browser,{...tab,document_id:'d'},{kind:'click',x:120,y:950},{viewport:{css_width:host.pageSize(tab.tab_id).width,css_height:host.pageSize(tab.tab_id).height}});
 const press=sent.find(([m,p])=>m==='Input.dispatchMouseEvent'&&p.type==='mousePressed');
 assert(press,'click at y=950 (> 800) dispatched cleanly');
 assert.deepEqual([press[1].x,press[1].y],[120,950]);
});

test('row 634: spoofed plain Error cannot impersonate ResizeRefusal through host.handle',async()=>{
 const {host}=fixture();
 Object.assign(host,{
  timing:()=>{},
  wakeShown:()=>{},
  nativeComputer:{held:new Set()},
  protection:{unknown:false,values:[]},
  request:async()=>{throw Error('spoofed private-canary');},
 });
 const reply=await KernelBrowserHost.prototype.handleNow.call(host,{id:636,method:'host.browser',params:command});
 assert.equal(reply.ok,false);
 assert.equal(reply.error.code,'kernel_browser_failed');
 assert(!reply.error.message.includes('private-canary'),reply.error.message);
 assert.match(reply.error.message,/MD-2: host browser operation failed/);
});

test('row 1218: headless resize recovers cleanly after OS clamps narrow or tall window bounds',async()=>{
 const tab={tab_id:'t',target_id:'T',document_id:'doc'};
 const bounds={width:1280,height:887,windowState:'normal'};
 let page={width:1280,height:800};
 const layouts=[];
 const host={
  generation:1,tabs:new Map([['t',tab]]),displays:new Map(),pageSize:()=>page,
  browser:{resolvePageTarget:async()=>({sessionId:'s',connection:{send:async(m,p)=>{
   if(m==='Browser.setWindowBounds'){
    // Simulate macOS Cocoa NSWindow min width (500px) and display height clamp (945px)
    bounds.width=Math.max(500,p.bounds.width);
    bounds.height=Math.min(945,Math.max(200,p.bounds.height));
   }
   return {windowId:7,bounds:{...bounds}};
  }}})},
  chromium:{desktop:null},closeCompositors:async()=>{},
  setLayout:async(_t,_o,size)=>{page={...size};layouts.push(size);},
  stateSignal:{notify(){}},rebindWindows:async()=>{},
 };
 // Narrow pane (e.g. 350px) gets clamped to 500px by OS; subsequent enlarge to 1200x800 must NOT fail with geometry_unavailable.
 assert.deepEqual(await resizeBrowserPage(host,tab,{...command,width:350,height:600}),{width:350,height:600});
 assert.equal(bounds.width,500);
 assert.deepEqual(await resizeBrowserPage(host,tab,{...command,width:1200,height:800}),{width:1200,height:800});
 assert.equal(bounds.width,1200);
 assert.equal(bounds.height,887);
 // Tall pane clamped by display height must also allow subsequent resizes cleanly.
 assert.deepEqual(await resizeBrowserPage(host,tab,{...command,width:1400,height:960}),{width:1400,height:960});
 assert.equal(bounds.height,945);
 assert.deepEqual(await resizeBrowserPage(host,tab,{...command,width:1280,height:720}),{width:1280,height:720});
 assert.deepEqual(layouts,[{width:350,height:600},{width:1200,height:800},{width:1400,height:960},{width:1280,height:720}]);
});

test('row 1218: resize closes region screencasts and screencastFor replaces stale-dimension screencasts',async()=>{
 const {host,tab,calls}=fixture();
 host.chromium.desktop={binding:()=>null};
 host.closeRegionScreencasts=async()=>calls.push('close_region_screencasts');
 assert.deepEqual(await resizeBrowserPage(host,tab,command),{width:900,height:600});
 assert(calls.includes('close_region_screencasts'),'resize must close active region screencasts alongside compositors');

 // Also verify screencastFor itself never reuses a RegionScreencast with stale page dimensions even if users > 0.
 let closedOld=0;
 const oldSource={width:800,height:600,valid:()=>true,close:async()=>{closedOld++;}};
 const host2=Object.create(KernelBrowserHost.prototype);
 Object.assign(host2,{
  generation:1,protection:{unknown:false,values:[],targets:[]},
  layouts:new Map([['t',{width:1200,height:800,subscriptionId:'resize'}]]),
  regionScreencasts:new Map([['t',{source:oldSource,document:'doc',scale:1,users:1,ready:Promise.resolve(oldSource)}]]),
  regionScreencastClosing:new Map(),
  browser:{resolvePageTarget:async()=>({connection:{subscribe:()=>()=>{},send:async()=>({})},sessionId:'s'})},
  timing:()=>{},
 });
 const shared=await host2.screencastFor({tab_id:'t',target_id:'T',document_id:'doc'},1);
 await shared.ready;
 assert.equal(shared.source.width,1200);
 assert.equal(shared.source.height,800);
 assert.equal(closedOld,1,'stale-dimension RegionScreencast must be closed and replaced');
 await shared.release();
});

// Row 1341: candidate 0 arm64 ran headed Chromium on a kernel-owned Xvfb desktop without --features native-display,
// so CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER was unset and every resize failed with native_window_inventory_retired.
// Chrome on headed Linux also clamps narrow phone windows to a 500 px page width (508 px outer with 4+4 GTK insets).
test('row 1341: headed owned desktop without native-display worker resizes phone viewports cleanly across OS min-width clamps',async()=>{
 const savedWorker=process.env.CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER;
 delete process.env.CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER;
 try{
  const tab={tab_id:'t',target_id:'T'};
  const bounds={left:0,top:0,width:1280,height:887,windowState:'normal'};
  const native={target_id:'T',width:1272,height:796};
  const layouts=[];
  const stream={tab_id:'t',parked:false,invalidate(){}};
  let inventoryCalls=0;
  const host={
   generation:1,
   tabs:new Map([['t',tab]]),
   displays:new Map([['s',stream]]),
   pageSize:()=>layouts.at(-1)??{width:1280,height:800},
   browser:{
    nativeViewport:async()=>({...native}),
    resolvePageTarget:async()=>({sessionId:'s',connection:{send:async(m,p)=>{
     if(m==='Browser.setWindowBounds'){
      bounds.width=Math.max(508,p.bounds.width);
      bounds.height=p.bounds.height;
      native.width=bounds.width-8;
      native.height=bounds.height-91;
     }
     return {windowId:7,bounds:{...bounds}};
    }}}),
   },
   chromium:{desktop:{binding:()=>({})},display:{owned:true}},
   chromeWindows:{
    resolve:async()=>{inventoryCalls++;throw Error('MP-11: native window inventory lease');},
    current:()=>{throw Error('MP-11: native window inventory lease');},
    retire(){},
   },
   nativeWindowInventoryAvailable:KernelBrowserHost.prototype.nativeWindowInventoryAvailable,
   rebindWindows:KernelBrowserHost.prototype.rebindWindows,
   closeCompositors:async()=>{},
   setLayout:async(_t,_owner,size)=>{layouts.push(size);},
   stateSignal:{notify(){}},
  };
  assert.deepEqual(await resizeBrowserPage(host,tab,{...command,width:390,height:704}),{width:390,height:704});
  assert.equal(bounds.width,508,'Chromium clamps narrow headed windows to 508 px outer');
  assert.equal(bounds.height,795,'height keeps exact 91 px window inset');
  // Second phone resize and desktop restore must keep exact 8x91 insets despite the prior 508 px clamp.
  assert.deepEqual(await resizeBrowserPage(host,tab,{...command,width:390,height:660}),{width:390,height:660});
  assert.equal(bounds.height,751);
  assert.deepEqual(await resizeBrowserPage(host,tab,{...command,width:1280,height:800}),{width:1280,height:800});
  assert.equal(bounds.width,1288);
  assert.equal(bounds.height,891);
  assert.deepEqual(layouts,[{width:390,height:704},{width:390,height:660},{width:1280,height:800}]);
  assert.equal(inventoryCalls,0,'must not attempt native X11 window inventory without a native-display worker');
 }finally{
  if(savedWorker!==undefined)process.env.CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER=savedWorker;
 }
});

test('row 1341: headed owned desktop without native-display refuses clearly when tab viewport is unavailable',async()=>{
 const savedWorker=process.env.CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER;
 delete process.env.CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER;
 try{
  const {host,tab}=fixture();
  host.nativeWindowInventoryAvailable=KernelBrowserHost.prototype.nativeWindowInventoryAvailable;
  host.browser.nativeViewport=async()=>null;
  await assert.rejects(resizeBrowserPage(host,tab,{...command,width:390,height:704}),error=>error.reason==='geometry_unavailable');
 }finally{
  if(savedWorker!==undefined)process.env.CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER=savedWorker;
 }
});

test('row 2406: an agent resize without any viewer still waits for a drawn frame before a click in the newly exposed area',async()=>{
 const {host,tab,calls}=fixture();
 host.displays=new Map();
 host.mirror={streams:new Map()};
 let frameDrawn=false,releaseFrame;
 const frameHeld=new Promise(resolve=>{releaseFrame=resolve;});
 const send=(await host.browser.resolvePageTarget()).connection.send;
 host.browser={
  resolvePageTarget:async()=>({sessionId:'s',connection:{send:async(m,p,sid,opts)=>{
   calls.push([m,p]);
   if(m==='Page.captureScreenshot'){await frameHeld;frameDrawn=true;return {data:''};}
   return send(m,p,sid,opts);
  }}}),
  inputCapture:{visibility:async()=>true},
 };
 let resized=false;
 const pending=resizeBrowserPage(host,tab,{...command,width:1280,height:1040}).then(res=>{resized=true;return res;});
 await new Promise(resolve=>setTimeout(resolve,20));
 assert.equal(resized,false,'unwatched agent resize must wait for Page.captureScreenshot so a subsequent click in the newly exposed area is not dropped');
 releaseFrame();
 assert.deepEqual(await pending,{width:1280,height:1040});
 assert.equal(frameDrawn,true);
 // Follow-up click in the newly exposed area (y=950 > 800) succeeds after the drawn frame settled.
 const {inputHostTab}=await import('./kernel-browser-input.mjs');
 const sent=[];
 const cdp={send:async(method,params)=>{sent.push([method,params]);if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f',loaderId:'d'}}};return {};}};
 const browser={resolvePageTarget:async()=>({connection:cdp,sessionId:'s'}),resolveInputTarget:async()=>({connection:cdp,sessionId:'s'}),inputCapture:{run:async(_c,_s,fn)=>fn()}};
 await inputHostTab(browser,{...tab,document_id:'d'},{kind:'click',x:120,y:950},{viewport:{css_width:host.pageSize(tab.tab_id).width,css_height:host.pageSize(tab.tab_id).height}});
 const press=sent.find(([m,p])=>m==='Input.dispatchMouseEvent'&&p.type==='mousePressed');
 assert(press,'click in newly exposed area dispatched after resize frame');
 assert.deepEqual([press[1].x,press[1].y],[120,950]);
});

test('row 2406: cold-start restore resize (waitForFrame: false) skips Page.captureScreenshot and never waits for resize_frame_timeout',async()=>{
 const {host,tab,calls}=fixture(),timings=[];
 host.displays=new Map();
 host.mirror={streams:new Map()};
 host.timing=name=>timings.push(name);
 const send=(await host.browser.resolvePageTarget()).connection.send;
 host.browser={
  resolvePageTarget:async()=>({sessionId:'s',connection:{send:async(m,p)=>{
   if(m==='Page.captureScreenshot')return new Promise(()=>{});
   return send(m,p);
  }}}),
  inputCapture:{visibility:async()=>{calls.push('visibility');return true;}},
 };
 const started=performance.now();
 assert.deepEqual(await resizeBrowserPage(host,tab,command,undefined,{waitForFrame:false}),{width:900,height:600});
 const elapsed=performance.now()-started;
 assert(elapsed<250,`cold-start restore resize must not wait 1 s: ${Math.round(elapsed)} ms`);
 assert.deepEqual(timings,[]);
 assert(!calls.includes('visibility'),'cold-start restore resize does not probe renderer visibility');
 assert(!calls.some(call=>Array.isArray(call)&&call[0]==='Page.captureScreenshot'));
 assert.deepEqual(host.resizeSettled,{width:900,height:600});
});

test('row 2406: a person looking via unparked display or Mirror2 still gets a drawn frame after resize',async()=>{
 for(const viewer of ['display','mirror_with_parked_display']){
  const {host,tab,calls}=fixture();
  if(viewer==='mirror_with_parked_display'){
   host.displays=new Map([['s',{tab_id:'t',parked:true,invalidate(){}}]]);
   host.mirror={streams:new Map([['m1',{tab_id:'t'}]])};
  }
  host.browser.inputCapture={visibility:async()=>true};
  assert.deepEqual(await resizeBrowserPage(host,tab,command),{width:900,height:600});
  const at=method=>calls.findIndex(call=>Array.isArray(call)&&call[0]===method);
  assert(at('Page.captureScreenshot')>at('layout'),`expected Page.captureScreenshot after layout for ${viewer}`);
 }
});

test('row 2406: several windows with different sizes resize independently and keep their own bounds',async()=>{
 const tabA={tab_id:'a',target_id:'TA'},tabB={tab_id:'b',target_id:'TB'};
 const winBounds=new Map([[7,{width:1280,height:888,windowState:'normal'}],[12,{width:1000,height:788,windowState:'normal'}]]);
 const sizes=new Map([['a',{width:1280,height:800}],['b',{width:1000,height:700}]]);
 const captures=[];
 const host={
  generation:1,tabs:new Map([['a',tabA],['b',tabB]]),
  displays:new Map([['da',{tab_id:'a',parked:false,invalidate(){}}],['db',{tab_id:'b',parked:false,invalidate(){}}]]),
  pageSize:id=>sizes.get(id),
  nativeWindowInventoryAvailable:()=>false,
  browser:{
   nativeViewport:async tid=>{
    const b=winBounds.get(tid==='TA'?7:12);
    return {target_id:tid,width:b.width,height:b.height-88};
   },
   resolvePageTarget:async tid=>({
    sessionId:`s-${tid}`,
    connection:{send:async(m,p,sid)=>{
     if(m==='Browser.getWindowForTarget'){const wid=p.targetId==='TA'?7:12;return {windowId:wid,bounds:{...winBounds.get(wid)}};}
     if(m==='Browser.setWindowBounds'){Object.assign(winBounds.get(p.windowId),p.bounds);return {};}
     if(m==='Page.captureScreenshot'){captures.push(sid);return {data:''};}
     return {};
    }},
   }),
   inputCapture:{visibility:async()=>true},
  },
  chromium:{desktop:{binding:()=>({})},display:{owned:true}},
  chromeWindows:{retire(){}},
  closeCompositors:async()=>{},
  setLayout:async(t,_o,size)=>{sizes.set(t.tab_id,{...size});},
  stateSignal:{notify(){}},
  rebindWindows:async()=>{},
 };
 assert.deepEqual(await resizeBrowserPage(host,tabA,{op:'resize',tab_id:'a',generation:1,width:900,height:600}),{width:900,height:600});
 assert.deepEqual(winBounds.get(7),{width:900,height:688,windowState:'normal'});
 assert.deepEqual(winBounds.get(12),{width:1000,height:788,windowState:'normal'},'second window untouched when first window resizes');
 assert.deepEqual(await resizeBrowserPage(host,tabB,{op:'resize',tab_id:'b',generation:1,width:500,height:400}),{width:500,height:400});
 assert.deepEqual(winBounds.get(12),{width:500,height:488,windowState:'normal'});
 assert.deepEqual(winBounds.get(7),{width:900,height:688,windowState:'normal'},'first window untouched when second window resizes');
 assert.deepEqual(captures,['s-TA','s-TB']);
});

test('row 2406: a hidden page still draws no frame on resize even when a person is looking',async()=>{
 const {host,tab,calls}=fixture();
 host.mirror={streams:new Map([['m1',{tab_id:'t'}]])};
 host.browser.inputCapture={visibility:async()=>false};
 assert.deepEqual(await resizeBrowserPage(host,tab,command),{width:900,height:600});
 assert(!calls.some(call=>Array.isArray(call)&&call[0]==='Page.captureScreenshot'));
 assert.deepEqual(host.resizeSettled,{width:900,height:600});
});

test('row 2406: headless resize accounts for launchWindowSize when measuring initial inset',async()=>{
 const tab={tab_id:'t',target_id:'T'};
 const bounds={width:1300,height:937,windowState:'normal'};
 const layouts=[];
 const host={
  generation:1,tabs:new Map([['t',tab]]),displays:new Map(),pageSize:()=>({width:1280,height:800}),
  browser:{resolvePageTarget:async()=>({sessionId:'s',connection:{send:async(m,p)=>{
   if(m==='Browser.setWindowBounds')Object.assign(bounds,p.bounds);
   return {windowId:7,bounds:{...bounds}};
  }}})},
  chromium:{desktop:{binding:()=>null},launchWindowSize:{width:1300,height:850}},
  chromeWindows:{retire(){}},closeCompositors:async()=>{},
  setLayout:async(_t,_o,size)=>layouts.push(size),stateSignal:{notify(){}},rebindWindows:async()=>{},
 };
 assert.deepEqual(await resizeBrowserPage(host,tab,{...command,width:1300,height:850}),{width:1300,height:850});
 assert.deepEqual(bounds,{width:1300,height:937,windowState:'normal'},'inset stays 0x87 rather than being poisoned by displayGeometry diff');
 assert.deepEqual(layouts,[{width:1300,height:850}]);
});
