// Row 487 (local 1015): a visible page that asked for resize_rebind keeps its subscription across a resize of
// the Browser window; the kernel admits the same Tab on the new window and input must name the new window epoch.
import test from 'node:test';
import assert from 'node:assert/strict';
import {visiblePageGeometry} from './kernel-browser-visible-page.mjs';
import {subscribeVisiblePage} from './kernel-browser-page-display.mjs';
import {rebindResizedDisplays} from './kernel-browser-resize.mjs';
import {regionInputTarget} from './kernel-browser-display-regions.mjs';

const windowAt=(generation,width,height)=>({role:'tabbed',xid:42,scale:1,window_generation:generation,browser_generation:1,pid:42,current:true,
 bounds:{width,height:height+87},page_rect:{left:0,top:87,width,height},isCurrent(){return this.current;},isPageCurrent:async target=>target==='target'});
function rig(){
 const tab={tab_id:'t',target_id:'target',document_id:'d'};let window=windowAt(2,1280,712);const listeners=new Set(),removed=[],closed=[];
 const host={generation:1,protection:{unknown:false},tabs:new Map([['t',tab]]),displays:new Map(),displayTarget:async()=>tab,
  chromium:{display:{},scale:1,browserPid:42},timing:Object.assign(()=>{},{event:()=>{}}),armDisplayExpiry:()=>{},
  chromeWindows:{current:()=>({tabbed:window}),inWindowOverNow:async()=>false,onRetire:fn=>{listeners.add(fn);return()=>listeners.delete(fn);}},
  browser:{inputCapture:{hold:async()=>async()=>{}},resolvePageTarget:async()=>({connection:{send:async()=>({cssLayoutViewport:{clientWidth:window.page_rect.width,clientHeight:window.page_rect.height},cssVisualViewport:{zoom:1,scale:1}})},sessionId:'s'})},
  removeDisplay:async id=>{removed.push(id);const s=host.displays.get(id);if(s)await s.close();}};
 class Capture {constructor(options){this.options=options;this.region=visiblePageGeometry(options.window,options.viewport);this.tab=options.tab;}async start(){return this;}async close(){closed.push(this.region.css_width);}valid(){return true;}}
 // The resize: the old window retires (viewport_resize), the window re-binds at the new size.
 // A real resize retires the window twice: viewport_resize, then window_changed when the window re-binds (bench timeline).
 const resize=(width,height)=>{window.current=false;for(const fn of listeners)fn({window_generation:window.window_generation,reason:'viewport_resize'});
  for(const fn of listeners)fn({window_generation:window.window_generation,reason:'window_changed'});window=windowAt(window.window_generation+1,width,height);};
 return {host,tab,Capture,resize,removed,closed,get window(){return window;}};
}
const subscribe=(r,extra={})=>subscribeVisiblePage(r.host,{op:'display_subscribe',tab_id:'t',generation:1,codecs:['png','avc1.420033'],bitrate:8_000_000,device_scale_factor:1,...extra},'terminal:a',undefined,{Capture:r.Capture});

test('Row 487 resize_rebind: the same subscription follows a resize at the new size and window epoch',async()=>{
 const r=rig();const result=await subscribe(r,{resize_rebind:true});
 assert.equal(result.resize_rebind,true,'the kernel echoes the capability');
 const stream=r.host.displays.get(result.subscription_id),firstSource=stream.regionSource;
 assert.deepEqual([stream.css_width,stream.css_height,stream.regionLease.sequence],[1280,712,2]);
 r.resize(1672,846);
 assert.equal(r.host.displays.get(result.subscription_id),stream,'the resize does not remove the display');assert.ok(stream.rebinding,'its delivery waits');
 await rebindResizedDisplays(r.host);
 assert.equal(r.host.displays.get(result.subscription_id),stream,'same subscription');assert.equal(stream.binding_id,result.binding_id,'same binding');
 assert.deepEqual([stream.css_width,stream.css_height,stream.regionLease.sequence],[1672,846,3],'new size and window epoch');
 assert.notEqual(stream.regionSource,firstSource);assert.deepEqual(r.closed,[1280],'the old source closed');
 assert.equal(stream.rebinding,null);assert.deepEqual(r.removed,[]);
 // Frames name the new window epoch.
 assert.equal(stream.resizeRebind,true);assert.equal(stream.regionLease.sequence,3);
 await stream.close();
});

test('Row 487 resize_rebind (orch15 cell): after a rebind, input with the OLD binding sequence is refused and the NEW one lands',async()=>{
 const r=rig();const result=await subscribe(r,{resize_rebind:true});const stream=r.host.displays.get(result.subscription_id);
 const input=sequence=>regionInputTarget(r.host,{op:'display_input_target',tab_id:'t',generation:1,document_id:'d',binding_id:result.binding_id,sequence,input:{kind:'click',x:10,y:10}},'terminal:a');
 assert.deepEqual(await input(2),{tab_id:'t',document_id:'d'});
 r.resize(1672,846);
 await assert.rejects(input(2),/refused|stale/,'while the rebind is pending, nothing is admitted');
 await rebindResizedDisplays(r.host);
 await assert.rejects(input(2),/refused|stale/,'the old window epoch is refused');
 assert.deepEqual(await input(3),{tab_id:'t',document_id:'d'},'the new one is admitted');
 await stream.close();
});

test('Row 487 resize_rebind: a viewer that did not ask is removed on the resize, as before; a refused rebind removes the display',async()=>{
 {const r=rig();const result=await subscribe(r);assert.equal(result.resize_rebind,undefined);
  r.resize(1672,846);await new Promise(resolve=>setTimeout(resolve,0));assert.deepEqual(r.removed,[result.subscription_id]);}
 {const r=rig();const result=await subscribe(r,{resize_rebind:true});const stream=r.host.displays.get(result.subscription_id);
  r.resize(1672,846);r.tab.document_id='d2';r.host.tabs.set('t',{...r.tab});
  const waiting=stream.rebinding.done;await rebindResizedDisplays(r.host);
  assert.equal(await waiting,false,'the waiting credits learn it');assert.deepEqual(r.removed,[result.subscription_id],'another document: removed, the viewer re-subscribes');}
});

test('Row 487 #1723 review 1: a resumed resize_rebind display tells the viewer it still follows rebinds',async()=>{
 const {DisplaySessions}=await import('./kernel-display-resumption.mjs');
 let now=1000;const lease={document_id:'d',sequence:3};
 const stream={subscription_id:'old',source_kind:'region',observed_by:'owner',sequence:9,expires:61000,lastCreditAt:1000,document_id:'d',binding_id:'b',
  regionLease:lease,css_width:1672,css_height:846,resizeRebind:true,invalidate(){},async close(){}};
 const host={generation:7,protection:{},displays:new Map([['old',stream]]),armDisplayExpiry(){}};
 const sessions=new DisplaySessions(host,{now:()=>now,clock:()=>now,id:()=>'new'});
 const source={};await sessions.suspend('old','owner',7,()=>source);now+=500;
 const resumed=await sessions.resume('old','owner',7,()=>source);
 assert.equal(resumed.resize_rebind,true);assert.deepEqual([resumed.sequence,resumed.css_width,resumed.css_height],[3,1672,846],'at the epoch and size it is at now');
});

test('Row 487 #1723 review 2: a credit under way when the resize retires the window waits for the rebind instead of failing',async()=>{
 const {displayCredit}=await import('./kernel-browser-display-credit.mjs');
 let settle;const done=new Promise(resolve=>{settle=resolve;});let checks=0;
 const stream={tab_id:'t',regionTarget:{kind:'visible_page'},regionLease:{isAlive:()=>true},regionWindow:{isCurrent:()=>true},adoptLease:()=>0,
  // The first liveness check of this credit sees the window the resize just retired (and the hold it left).
  regionSource:{valid:()=>{checks++;if(checks===1){stream.rebinding={done,settled:false};return false;}return false;},closed:false,allowed:()=>true}};
 const host={generation:1,timing:Object.assign(()=>{},{event:()=>{}}),pageSize:()=>({width:1672,height:846}),inputEpochs:new Map(),inputChangedAt:new Map()};
 let failed=null;const credit=displayCredit(host,stream,{generation:1,after_sequence:0},undefined).catch(error=>{failed=error;});
 await new Promise(resolve=>setTimeout(resolve,30));
 assert.equal(failed,null,'it waits for the rebind');
 stream.rebinding=null;settle(false);await credit;
 assert.equal(failed?.code,'user_domain_stale_reference','a refused rebind ends it as a retired region');
});

test('Row 487 #1723 review 3: a rebind whose last check ends after the hold timed out installs nothing and closes what it opened',async()=>{
 const r=rig();const result=await subscribe(r,{resize_rebind:true});const stream=r.host.displays.get(result.subscription_id);const first=stream.regionSource;
 r.resize(1672,846);
 // The new window's page check is slow; the hold times out (and the display is removed) while it is pending.
 let release;const slow=new Promise(resolve=>{release=resolve;});const pageCurrent=r.window.isPageCurrent;let calls=0;
 r.window.isPageCurrent=async target=>{if(++calls>=2)await slow;return pageCurrent(target);};
 const rebinding=rebindResizedDisplays(r.host);
 await new Promise(resolve=>setTimeout(resolve,20));
 stream.rebinding.settle(false);await r.host.removeDisplay(result.subscription_id);
 release();await rebinding;
 assert.equal(stream.regionSource,first,'nothing was swapped into the closed stream');
 assert.deepEqual(r.closed.sort(),[1280,1672],'the old source closed with the stream, the new one at the refusal');
});

test('Row 487 #1723 review 2b: a credit that waited through a whole completed rebind starts again on the new lease',async()=>{
 const {displayCredit}=await import('./kernel-browser-display-credit.mjs');
 const oldLease={isAlive:()=>true},newLease={isAlive:()=>true};let checks=0;
 const stream={tab_id:'t',regionTarget:{kind:'visible_page'},regionLease:oldLease,regionWindow:{isCurrent:()=>true},adoptLease:()=>0,
  regionSource:{valid:()=>{checks++;
   // While the first attempt waited, the rebind completed: the hold is gone and the lease was replaced.
   if(checks===1){stream.regionLease=newLease;stream.rebinding=null;return false;}
   return false;},closed:false,allowed:()=>true}};
 const host={generation:1,timing:Object.assign(()=>{},{event:()=>{}}),pageSize:()=>({width:1672,height:846}),inputEpochs:new Map(),inputChangedAt:new Map()};
 await assert.rejects(displayCredit(host,stream,{generation:1,after_sequence:0},undefined),/refused|stale/);
 assert.equal(checks,2,'it started again against the new lease (the second attempt is the one that saw it retired)');
});

test('Row 533: a window retiring while resize_rebind opens its source refuses as stale_reference, never kernel-browser-visible-page.mjs:9:9',async()=>{
 const {hostErrorLabel}=await import('./kernel-browser-error-label.mjs');
 const r=rig();const marks=[];
 r.host.timing=Object.assign(label=>marks.push(label),{event:()=>{}});
 const result=await subscribe(r,{resize_rebind:true});
 const stream=r.host.displays.get(result.subscription_id);
 r.resize(1672,846);
 // Retire the replacement window right before openRegionSource constructs Capture (visiblePageGeometry).
 r.host.browser.inputCapture.hold=async()=>{r.window.current=false;return async()=>{};};
 const directError=await stream.rebindSource().then(()=>null,e=>e);
 assert(directError,'retired rebind must refuse');
 assert.equal(directError.code,'user_domain_stale_reference',`got ${hostErrorLabel(directError)}`);
 assert(!hostErrorLabel(directError).includes('kernel-browser-visible-page.mjs'));
 assert.equal(hostErrorLabel(directError),'navigation_race user_domain_stale_reference');
 // Through rebindResizedDisplays, the timing mark records the stale_reference code instead of generic error.
 r.window.current=true;
 await rebindResizedDisplays(r.host);
 assert(marks.includes('region_rebind_refused user_domain_stale_reference'),`expected stale_reference mark, got: ${marks.join(', ')}`);
});

test('Row 533: rebindRegion preserves openRegionSource error when lease.isCurrent() rejects on a still-live binding',async()=>{
 const {rebindRegion}=await import('./kernel-browser-region-display.mjs');
 const r=rig();
 const openError=Object.assign(Error('capture start failed'),{code:'capture_start_failed'});
 let leaseClosed=0,alive=true;
 const lease={binding_id:'b',document_id:'d',sequence:2,isAlive:()=>alive,
  isCurrent:async()=>{throw Error('probe failed');},close:async()=>{leaseClosed++;}};
 const stream={subscription_id:'sub',binding_id:'b',regionTarget:{kind:'visible_page'},rebinding:{settled:false}};
 class FailingCapture{async start(){throw openError;}async close(){}}
 const err=await rebindRegion(r.host,stream,{lease,args:{},window:r.window,tab:r.tab,policy:r.host.protection,generation:r.host.generation,Capture:FailingCapture}).then(()=>null,e=>e);
 assert.equal(err,openError,'original openRegionSource error must not be masked by lease.isCurrent() rejection');
 assert.equal(leaseClosed,1,'lease must still be closed');
 // When the binding has retired synchronously while lease.isCurrent() rejects, refuse as stale_reference.
 alive=false;
 const retiredErr=await rebindRegion(r.host,stream,{lease,args:{},window:r.window,tab:r.tab,policy:r.host.protection,generation:r.host.generation,Capture:FailingCapture}).then(()=>null,e=>e);
 assert.equal(retiredErr?.code,'user_domain_stale_reference');
 assert.equal(leaseClosed,2,'lease must still be closed on retirement');
});

test('V5-C region resize_rebind: an unclipped element region follows a window resize on the same subscription and refuses if placement shifts',async()=>{
 const {subscribeRegion}=await import('./kernel-browser-display-regions.mjs');
 const {Mirror2Regions}=await import('./kernel-browser-mirror2-regions.mjs');
 const {windowRegionGeometry}=await import('./kernel-browser-window-region.mjs');
 const setup=(nextBox)=>{
  const tab={tab_id:'t',target_id:'target',document_id:'d'};
  const makeWin=(g,w,h)=>({...windowAt(g,w,h),isPageCurrent:async target=>target===undefined||target==='target'});
  let win=makeWin(2,1280,712),pageSize={width:1280,height:712},boxes=[{id:'n3',box:[40,60,640,360]}];
  const listeners=new Set(),removed=[],closed=[];
  const mstream={id:'m1',tab_id:'t',document_id:'d',wire:2,resetAt:1,issued:5,policy:null,chain:Promise.resolve(),
   regionRecords:new Map([['n1',{id:'n1',kind:'document'}],['n3',{id:'n3',parent:'n1',kind:'tile'}]]),
   introduced:new Map([['n1',1],['n3',1]]),identity:new Map([['n1',1],['n3',1]])};
  const mirror={service:{require:()=>mstream},regionBoxes:async()=>boxes,hurry:()=>{}};
  const host={generation:1,protection:{unknown:false},tabs:new Map([['t',tab]]),scales:new Map([['t',1]]),displays:new Map(),
   displayTarget:async()=>tab,pageSize:()=>({...pageSize}),chromium:{display:{},scale:1,browserPid:42},
   timing:Object.assign(()=>{},{event:()=>{}}),armDisplayExpiry:()=>{},
   arbiter:{isActiveTab:async()=>true},
   chromeWindows:{current:()=>({tabbed:win}),inWindowOverNow:async()=>false,onRetire:fn=>{listeners.add(fn);return()=>listeners.delete(fn);}},
   browser:{inputCapture:{hold:async()=>async()=>{}},resolvePageTarget:async()=>({connection:{},sessionId:'s'})},
   removeDisplay:async id=>{removed.push(id);const s=host.displays.get(id);if(s)await s.close();}};
  mstream.policy=host.protection;
  mirror.host=host;
  host.mirror={v2:{regions:new Mirror2Regions(mirror)}};
  class Capture{constructor(o){this.options=o;this.region=windowRegionGeometry(o.surface,o.window,o.rect,o.contentHeight,o.scale,o.contentRect);this.tab=o.tab;}async start(){return this;}async close(){closed.push(this.region.css_width);}valid(){return true;}}
  const resize=(w,h)=>{win.current=false;for(const fn of listeners)fn({window_generation:win.window_generation,reason:'viewport_resize'});
   pageSize={width:w,height:h};mstream.issued=9;boxes=[{id:'n3',box:nextBox}];win=makeWin(win.window_generation+1,w,h);};
  const cmd={op:'display_subscribe',tab_id:'t',generation:1,codecs:['png','avc1.420033'],bitrate:8_000_000,device_scale_factor:1,resize_rebind:true,
   target:{kind:'region',mirror_subscription_id:'m1',document_id:'d',sequence:5,region_id:'n3'}};
  return {host,Capture,resize,removed,closed,cmd};
 };
 // Unclipped resize: placement stays {0,0}, width/height grow 640x360 -> 800x450 on SAME subscription & binding_id.
 {const r=setup([40,60,800,450]);const res=await subscribeRegion(r.host,r.cmd,'owner',undefined,{Capture:r.Capture});
  assert.equal(res.resize_rebind,true);
  const stream=r.host.displays.get(res.subscription_id);
  r.resize(1600,900);
  assert.ok(stream.rebinding,'region display holds across viewport_resize');
  await rebindResizedDisplays(r.host);
  assert.equal(r.host.displays.get(res.subscription_id),stream,'same subscription kept');
  assert.equal(stream.binding_id,res.binding_id,'same binding_id kept');
  assert.deepEqual([stream.css_width,stream.css_height,stream.regionLease.sequence],[800,450,9]);
  assert.deepEqual(r.removed,[]);assert.deepEqual(r.closed,[640]);
  await stream.close();}
 // Resize that clips element (changes placement x from 0 to 20): rebind refuses cleanly and removes display.
 {const r=setup([-20,60,800,450]);const res=await subscribeRegion(r.host,r.cmd,'owner',undefined,{Capture:r.Capture});
  r.resize(1600,900);
  await rebindResizedDisplays(r.host);
  assert.deepEqual(r.removed,[res.subscription_id],'placement change refuses rebind and falls back to remove');}
});

test('Row 871: resize_rebind in a non-main watched window preserves its watched-window holder until the rebound stream closes',async()=>{
 const r=rig();
 const holders=new Set();
 let retiredCount=0;
 r.host.ensureWatchedWindow=async(_tab,holder)=>{holders.add(holder);};
 r.host.releaseWatchedWindow=async(_tabId,holder)=>{
  holders.delete(holder);
  if(holders.size===0)retiredCount++;
 };
 const result=await subscribe(r,{resize_rebind:true});
 assert.equal(holders.size,1,'initial subscribe holds the watched window');
 assert.equal(retiredCount,0);
 const stream=r.host.displays.get(result.subscription_id);

 // Resize and rebind: replacement acquires its holder before old lease releases, so count never drops to 0.
 r.resize(1600,900);
 await rebindResizedDisplays(r.host);
 assert.equal(retiredCount,0,'resize rebind must never drop the last watched-window holder or retire the window');
 assert.equal(holders.size,1,'rebound lease holds exactly one replacement holder');

 // Closing the rebound stream releases the replacement holder cleanly.
 await stream.close();
 assert.equal(holders.size,0);
 assert.equal(retiredCount,1);
});

test('Row 1449: rebindMirrorRegion skips closed-stream attachDisplay and attaches on old-source close error; subscribeRegion releases watchHolder when isActiveTab throws',async()=>{
 const {subscribeRegion}=await import('./kernel-browser-display-regions.mjs');
 const {Mirror2Regions}=await import('./kernel-browser-mirror2-regions.mjs');
 const {windowRegionGeometry}=await import('./kernel-browser-window-region.mjs');

 const makeRig=({onFirstClose,isActiveTab}={})=>{
  const tab={tab_id:'t',target_id:'target',document_id:'d'};
  const makeWin=(g,w,h)=>({...windowAt(g,w,h),isPageCurrent:async target=>target===undefined||target==='target'});
  let win=makeWin(2,1280,712),pageSize={width:1280,height:712},boxes=[{id:'n3',box:[40,60,640,360]}];
  const listeners=new Set(),holders=new Set();
  const mstream={id:'m1',tab_id:'t',document_id:'d',wire:2,resetAt:1,issued:5,policy:null,chain:Promise.resolve(),
   regionRecords:new Map([['n1',{id:'n1',kind:'document'}],['n3',{id:'n3',parent:'n1',kind:'tile'}]]),
   introduced:new Map([['n1',1],['n3',1]]),identity:new Map([['n1',1],['n3',1]])};
  const mirror={service:{require:()=>mstream},regionBoxes:async()=>boxes,hurry:()=>{}};
  const host={generation:1,protection:{unknown:false},tabs:new Map([['t',tab]]),scales:new Map([['t',1]]),displays:new Map(),
   displayTarget:async()=>tab,pageSize:()=>({...pageSize}),chromium:{display:{},scale:1,browserPid:42},
   timing:Object.assign(()=>{},{event:()=>{}}),armDisplayExpiry:()=>{},
   ensureWatchedWindow:async(_t,h)=>{holders.add(h);},
   releaseWatchedWindow:async(_id,h)=>{holders.delete(h);},
   arbiter:{isActiveTab:isActiveTab??(async()=>true)},
   chromeWindows:{current:()=>({tabbed:win}),inWindowOverNow:async()=>false,onRetire:fn=>{listeners.add(fn);return()=>listeners.delete(fn);}},
   browser:{inputCapture:{hold:async()=>async()=>{}},resolvePageTarget:async()=>({connection:{},sessionId:'s'})},
   removeDisplay:async id=>{const s=host.displays.get(id);if(s)await s.close();}};
  mstream.policy=host.protection;
  mirror.host=host;
  host.mirror={v2:{regions:new Mirror2Regions(mirror)}};
  let closeCalls=0;
  class Capture{
   constructor(o){this.options=o;this.region=windowRegionGeometry(o.surface,o.window,o.rect,o.contentHeight,o.scale,o.contentRect);this.tab=o.tab;}
   async start(){return this;}
   async close(){if(++closeCalls===1&&onFirstClose)return onFirstClose();}
   valid(){return true;}
  }
  const resize=(w,h)=>{win.current=false;for(const fn of listeners)fn({window_generation:win.window_generation,reason:'viewport_resize'});
   pageSize={width:w,height:h};mstream.issued=9;boxes=[{id:'n3',box:[40,60,800,450]}];win=makeWin(win.window_generation+1,w,h);};
  const cmd={op:'display_subscribe',tab_id:'t',generation:1,codecs:['png','avc1.420033'],bitrate:8_000_000,device_scale_factor:1,resize_rebind:true,
   target:{kind:'region',mirror_subscription_id:'m1',document_id:'d',sequence:5,region_id:'n3'}};
  return {host,Capture,resize,cmd,holders,mstream};
 };

 // 1) Concurrent stream.close() during old source close must not throw region_display or re-insert closed stream.
 {
  let enterOldClose,releaseOldClose;
  const entered=new Promise(r=>{enterOldClose=r;});
  const gate=new Promise(r=>{releaseOldClose=r;});
  const r=makeRig({onFirstClose:async()=>{enterOldClose();await gate;}});
  const res=await subscribeRegion(r.host,r.cmd,'owner',undefined,{Capture:r.Capture});
  const stream=r.host.displays.get(res.subscription_id);
  r.resize(1600,900);
  const rebinding=stream.rebindSource();
  await entered;
  await stream.close();
  releaseOldClose();
  await rebinding;
  assert.equal(r.host.displays.has(res.subscription_id),false,'closed stream must not be re-inserted into host.displays');
  assert.equal(r.holders.size,0,'all watch holders must be released');
 }

 // 2) Old source close failure after swap must still attach the swapped lease and refresh region moveCrop.
 {
  const r=makeRig({onFirstClose:async()=>{throw Error('old close boom');}});
  const res=await subscribeRegion(r.host,r.cmd,'owner',undefined,{Capture:r.Capture});
  const stream=r.host.displays.get(res.subscription_id);
  const oldMoveCrop=stream.moveRegionCrop;
  r.resize(1600,900);
  await assert.rejects(stream.rebindSource(),/old close boom/);
  assert.equal(r.host.displays.get(res.subscription_id),stream,'stream remains registered');
  assert.notEqual(stream.moveRegionCrop,oldMoveCrop,'moveRegionCrop must be refreshed after lease swap');
  await stream.close();
  assert.equal(r.holders.size,0);
 }

 // 3) Throwing arbiter.isActiveTab must release the acquired watchHolder.
 {
  const r=makeRig({isActiveTab:async()=>{throw Error('arbiter boom');}});
  await assert.rejects(subscribeRegion(r.host,r.cmd,'owner',undefined,{Capture:r.Capture}),/arbiter boom/);
  assert.equal(r.holders.size,0,'watchHolder must be released when arbiter.isActiveTab throws');
 }
});
