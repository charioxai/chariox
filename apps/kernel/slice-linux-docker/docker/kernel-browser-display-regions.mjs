// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: public 519 adapter over the owners' private region leases.
// No client geometry, native handle, permission path, or separate frame pump.
import {reserveDisplay,maxDisplays,regionCodecs} from './kernel-browser-display-admission.mjs';
import {randomUUID} from 'node:crypto';
import {UserDomainRefusal} from './kernel-browser-refusal.mjs';
import {assertNotCancelled} from './browser-controller-actions.mjs';
import {NativeWindowRegionCapture} from './kernel-browser-window-region.mjs';
import {createRegionDisplay,rebindRegion} from './kernel-browser-region-display.mjs';
import {inputHostTab} from './kernel-browser-input.mjs';
import {lateInputAck,markDispatched} from './kernel-browser-input-queue.mjs';
import {popupActionId} from './kernel-browser-popup-evidence.mjs';
import {slowMark,timestamp} from './kernel-browser-timing.mjs';

const refuse=()=>{throw new UserDomainRefusal('stale_reference','region_retired');};
// The kernel Chrome's own UI (band, popups): window leases, not page regions.
const chromeUi=target=>target?.kind==='browser_chrome'||target?.kind==='browser_auxiliary';
function checkedTarget(target) {
 const keys=target?.kind==='region'?['kind','mirror_subscription_id','document_id','sequence','region_id']:
  target?.kind==='browser_chrome'||target?.kind==='browser_window'?['kind','window_generation']:
  target?.kind==='browser_auxiliary'?['kind','window_generation','auxiliary_id']:[];
 if(!keys.length||Object.keys(target).some(key=>!keys.includes(key))||keys.some(key=>!(key in target)))refuse();
 return target;
}
export function subscribeRegion(host,command,scope,signal,options={}) {
 return reserveDisplay(host,async()=>{
  const result=await subscribeReservedRegion(host,command,scope,signal,options);
  host.timing?.(command.target?.kind==='region'?'display_subscribe_region':`display_subscribe_${command.target?.kind??'target'}`,timestamp());
  return result;
 }).catch(error=>{
  // The private resolver can lose an issued node/epoch during measurement or capture startup, or
  // intentionally exclude hidden/backdrop/duplicate tiles from opening a second region stream.
  // Keep user_domain_stale_reference on the wire while separating excluded subscribes from live retirements.
  if(error?.resolveExcluded||error?.mirrorReason==='region_duplicate')throw new UserDomainRefusal('stale_reference','region_excluded');
  if(['region_epoch','region_target','region_identity','region_retired'].includes(error?.mirrorReason))refuse();
  throw error;
 });
}
async function prepareMirrorRegion(host,tab,window,reference,generation,scope,{signal,bindingId}={}) {
 if(!host.mirror.v2?.regions)refuse();
 const lease=await host.mirror.v2.regions.resolve({...reference,generation},scope,{signal,...(bindingId?{bindingId}:{})});
 try {
  if(lease.tab_id!==tab.tab_id||lease.document_id!==tab.document_id||!await lease.isCurrent())refuse();
  const scale=lease.device_scale_factor,r=lease.rect;
  if(scale!==window.scale)refuse();
  const page=window.page_rect;
  if(!page||typeof window.isPageCurrent!=='function'||!await window.isPageCurrent())refuse();
  // A hidden mirror can retain its document/geometry while another Tab paints
  // in this SAME X window. Only the browser owner's native active-tab observer
  // can admit that readback; focus-emulated visibility is not authority.
  if(typeof host.arbiter?.isActiveTab!=='function'||!await host.arbiter.isActiveTab(tab,window))refuse();
  // Stay INSIDE the canonical clip; the codec's even dimensions never expose
  // adjacent pixels. Keep the offset for the existing mirror input resolver.
  const left=Math.ceil(r.x*scale),top=Math.ceil(r.y*scale),width=2*Math.floor((Math.min(page.width,Math.floor((r.x+r.width)*scale))-left)/2),height=2*Math.floor((Math.min(page.height,Math.floor((r.y+r.height)*scale))-top)/2);
  if(width<2||height<2)refuse();
  const offset={x:left/scale-r.x,y:top/scale-r.y};
  const element=lease.element_offset;
  if(!element||![element.x,element.y].every(v=>Number.isFinite(v)&&v>=0))refuse();
  // The mirror clip origin is relative to the opaque element. Capture rounds
  // inward again; paint uses both offsets, input uses only this last rounding.
  const placement=Object.freeze({x:element.x+offset.x,y:element.y+offset.y});
  if(![placement.x,placement.y].every(v=>Number.isFinite(v)&&v>=0))refuse();
  let currentRect={left:page.left+left,top:page.top+top,width,height};
  const args={surface:'page',window:{id:window.xid,width:window.bounds.width,height:window.bounds.height},
   rect:currentRect,contentHeight:page.height,contentRect:page,
   attestationState:lease.attestationState,
   // The owner's fresh viewport query proves geometry and the active target
   // together; a second active() query repeats the same native admission.
   cachedCurrent:typeof window.isPageCurrentCached==='function'?()=>lease.isAlive()&&window.isPageCurrentCached(tab.target_id):undefined,
   isCurrent:()=>lease.isAlive()&&window.isCurrent(),
   validateCurrent:async()=>window.isCurrent()&&await window.isPageCurrent(tab.target_id)&&await lease.isCurrent(),
   publishCurrent:async()=>window.isCurrent()&&await (window.isPagePublishable??window.isPageCurrent)(tab.target_id)&&await (lease.publishCurrent?lease.publishCurrent():lease.isCurrent())};
  args.occluded=async()=>await host.chromeWindows?.inWindowOverNow?.(currentRect)===true;
  const setCurrentRect=next=>{currentRect=next;};
  return {lease,args,placement,offset,page,scale,setCurrentRect};
 }catch(error){await lease.close();throw error;}
}
function attachRegionMoveCrop(stream,page,scale,placement,setCurrentRect) {
 stream.moveRegionCrop=async now=>{
  const source=stream.regionSource;
  if(!source||typeof source.moveCrop!=='function')return false;
  const r=now.rect;
  const newLeft=Math.ceil(r.x*scale),newTop=Math.ceil(r.y*scale);
  const newWidth=2*Math.floor((Math.min(page.width,Math.floor((r.x+r.width)*scale))-newLeft)/2);
  const newHeight=2*Math.floor((Math.min(page.height,Math.floor((r.y+r.height)*scale))-newTop)/2);
  if(newWidth!==source.region.width||newHeight!==source.region.height)return false;
  const newOffset={x:newLeft/scale-r.x,y:newTop/scale-r.y};
  const newElement={x:r.x-now.box[0],y:r.y-now.box[1]};
  if(![newElement.x,newElement.y,newOffset.x,newOffset.y].every(v=>Number.isFinite(v)&&v>=0))return false;
  if(Math.abs((newElement.x+newOffset.x)-placement.x)>1/scale+1e-6||Math.abs((newElement.y+newOffset.y)-placement.y)>1/scale+1e-6)return false;
  const physLeft=page.left+newLeft,physTop=page.top+newTop;
  if(!await source.moveCrop({left:physLeft,top:physTop}))return false;
  setCurrentRect({left:physLeft,top:physTop,width:newWidth,height:newHeight});
  stream.regionOffset=newOffset;
  return true;
 };
}
const wrapWatchLease=(origLease,host,tabId,watchHolder)=>Object.create(origLease,{
 binding_id:{value:origLease.binding_id,enumerable:true,configurable:true,writable:true},
 close:{value:async()=>{try{await origLease.close();}finally{await host.releaseWatchedWindow?.(tabId,watchHolder).catch(()=>{});}},enumerable:true,configurable:true,writable:true},
});
async function rebindMirrorRegion(host,stream,scope,signal,{Capture}) {
 assertNotCancelled(signal);
 const target=stream.regionTarget,policy=host.protection,generation=host.generation;
 const tab=host.tabs.get(stream.tab_id);
 if(!tab||tab.document_id!==stream.regionLease.document_id)refuse();
 const watchHolder=`region-${randomUUID()}`;
 await host.ensureWatchedWindow?.(tab,watchHolder);
 let window,prepared,wrappedLease;
 try {
  window=typeof host.chromeWindows?.resolveForTarget==='function'
   ? await host.chromeWindows.resolveForTarget(tab.target_id)
   : host.chromeWindows?.current()?.tabbed;
  if(!window||window.role!=='tabbed'||window.browser_generation!==generation||!window.isCurrent())refuse();
  const mstream=host.mirror.v2?.regions?.mirror?.service?.require?.(target.mirror_subscription_id,scope,generation);
  const nextSequence=mstream?.issued;
  if(!Number.isSafeInteger(nextSequence)||nextSequence<=stream.regionLease.sequence)refuse();
  const {kind,...reference}=target;
  prepared=await prepareMirrorRegion(host,tab,window,{...reference,sequence:nextSequence},generation,scope,{signal,bindingId:stream.binding_id});
  const origLease=prepared.lease;
  wrappedLease=wrapWatchLease(origLease,host,tab.tab_id,watchHolder);
 }catch(error){
  await host.releaseWatchedWindow?.(tab.tab_id,watchHolder).catch(()=>{});
  throw error;
 }
 const prev=stream.regionPlacement;
 if(!prev||Math.abs(prepared.placement.x-prev.x)>1e-6||Math.abs(prepared.placement.y-prev.y)>1e-6){
  await wrappedLease.close();
  refuse();
 }
 try {
  await rebindRegion(host,stream,{lease:wrappedLease,args:prepared.args,window,tab,policy,generation,Capture});
 } finally {
  if(host.displays.get(stream.subscription_id)===stream&&stream.regionLease===wrappedLease&&wrappedLease.isAlive()){
   wrappedLease.attachDisplay(stream);
   stream.regionOffset=prepared.offset;
   stream.regionPlacement=prepared.placement;
   attachRegionMoveCrop(stream,prepared.page,prepared.scale,prepared.placement,prepared.setCurrentRect);
  }
 }
}
async function subscribeReservedRegion(host,command,scope,signal,{Capture=NativeWindowRegionCapture,Screencast}={}) {
 assertNotCancelled(signal);
 const target=checkedTarget(command.target);
 // A browser with no display of its own (headless, or not on Linux) has no window to read a region from, now or later:
 // say so once instead of refusing as a stale reference the viewer retries.
 // R1: without a display of its own (headless), a page region is a crop of the Tab's shared screencast; Chrome's own UI and
 // windows still need the display.
 // With H.264 off the browser's display cannot be read as video either: page regions take the same screencast, in VP8.
 // A kernel built without `native-display` (the phone's) has the display but nothing that reads its windows (row 1341): every page
 // region was refused as a lost window, so a playing video showed one still a second and never kept the phone's screen on.
 const unread=target.kind==='region'&&host.nativeWindowInventoryAvailable?.()===false;
 if(!host.chromium?.display||host.h264===false||unread){
  if(target.kind!=='region')throw Error('MP-08: region video needs the browser\'s own display');
  if(command._agent_input||command.focused_agent||command.generation!==host.generation)refuse();
  if(!Array.isArray(command.codecs)||command.codecs.length>8||!command.codecs.includes('png')||!command.codecs.some(codec=>regionCodecs.includes(codec))||
   !Number.isInteger(command.bitrate)||command.bitrate<500_000||command.bitrate>64_000_000||![1,2].includes(command.device_scale_factor)||host.displays.size>=maxDisplays)refuse();
  const {subscribeScreencastRegion,ScreencastRegionCapture}=await import('./kernel-browser-screencast-region.mjs');
  return subscribeScreencastRegion(host,command,scope,signal,{Screencast:Screencast??ScreencastRegionCapture});
 }
 // State advertisement is not admission: a terminal can guess a window epoch.
 // Only managed lockdown proves Chrome cannot replace this unmasked band
 // with same-size fullscreen page pixels.
 if(chromeUi(target)&&host.chromium?.policy!=='managed')refuse();
 if(command._agent_input||command.focused_agent||command.generation!==host.generation)refuse();
 if(!Array.isArray(command.codecs)||command.codecs.length>8||!command.codecs.includes('png')||!command.codecs.includes('avc1.420033')||
  !Number.isInteger(command.bitrate)||command.bitrate<500_000||command.bitrate>64_000_000||![1,2].includes(command.device_scale_factor)||host.displays.size>=maxDisplays)refuse();
 // Protocol 560: the owner's window display asks no Tab or renderer anything.
 if(target.kind==='browser_window')return (await import('./kernel-browser-window-display.mjs')).subscribeBrowserWindow(host,command,scope,signal,Capture===NativeWindowRegionCapture?{}:{Capture});
 const tab=await host.displayTarget(command),policy=host.protection,generation=host.generation;
 if(tab.tab_id!==command.tab_id)refuse();
 let lease,args,placement,offset={x:0,y:0},overlayTab=null,mirrorRegion=null,watchHolder=null;
 if(target.kind==='region'){
  watchHolder=`region-${randomUUID()}`;
  await host.ensureWatchedWindow?.(tab,watchHolder);
 }
 let window;
 try {
  if(target.kind==='region'&&typeof host.chromeWindows?.resolveForTarget==='function'){
   window=await host.chromeWindows.resolveForTarget(tab.target_id);
  }else{
   const windows=host.chromeWindows?.current();
   // A band or popup stream is bound to the window's identity only: a page-only geometry change (r54) leaves it current.
   const tabbed=windows?.tabbed;
   window=tabbed&&target.kind!=='region'&&tabbed.isBandCurrent?{...tabbed,isCurrent:tabbed.isBandCurrent}:tabbed;
  }
 }catch(error){
  if(watchHolder)await host.releaseWatchedWindow?.(tab.tab_id,watchHolder).catch(()=>{});
  throw error;
 }
 if(!window||window.role!=='tabbed'||window.browser_generation!==generation||!window.isCurrent()){
  if(watchHolder)await host.releaseWatchedWindow?.(tab.tab_id,watchHolder).catch(()=>{});
  refuse();
 }
 if(target.kind==='region') {
  if(!host.mirror.v2?.regions){if(watchHolder)await host.releaseWatchedWindow?.(tab.tab_id,watchHolder).catch(()=>{});refuse();}
  // A hidden mirror can retain its document/geometry while another Tab paints
  // in this SAME X window. Only the browser owner's native active-tab observer
  // can admit native X11 readback; fail closed when the observer is missing.
  if(typeof host.arbiter?.isActiveTab!=='function'){if(watchHolder)await host.releaseWatchedWindow?.(tab.tab_id,watchHolder).catch(()=>{});refuse();}
  // Row 665: when another Tab owns Chrome's single X11 window, serve this
  // background Tab's opaque region from its own MP-11-fenced screencast crop
  // so multiple panes and cards can stream live video simultaneously.
  let active;
  try {
   active=await host.arbiter.isActiveTab(tab,window);
  }catch(error){
   if(watchHolder)await host.releaseWatchedWindow?.(tab.tab_id,watchHolder).catch(()=>{});
   throw error;
  }
  if(!active){
   if(watchHolder)await host.releaseWatchedWindow?.(tab.tab_id,watchHolder).catch(()=>{});
   if(typeof host.screencastFor!=='function')refuse();
   const {subscribeScreencastRegion,ScreencastRegionCapture}=await import('./kernel-browser-screencast-region.mjs');
   return subscribeScreencastRegion(host,command,scope,signal,{Screencast:Screencast??ScreencastRegionCapture});
  }
  if(Capture===NativeWindowRegionCapture&&process.env.CHARIOX_BROWSER_DIRECT_VIDEO!=='0'){
   let direct=null;
   try{
    const {tryDirectVideoRegion}=await import('./kernel-browser-screencast-region.mjs');
    direct=await tryDirectVideoRegion(host,command,scope,signal);
   }catch(error){
    if(watchHolder)await host.releaseWatchedWindow?.(tab.tab_id,watchHolder).catch(()=>{});
    throw error;
   }
   if(direct){
    if(watchHolder)await host.releaseWatchedWindow?.(tab.tab_id,watchHolder).catch(()=>{});
    return direct;
   }
  }
  const {kind,...reference}=target;
  try {
   mirrorRegion=await prepareMirrorRegion(host,tab,window,reference,generation,scope,{signal});
  }catch(error){
   if(watchHolder)await host.releaseWatchedWindow?.(tab.tab_id,watchHolder).catch(()=>{});
   throw error;
  }
  ({lease,args,placement,offset}=mirrorRegion);
  if(watchHolder){
   const origLease=lease;
   lease=wrapWatchLease(origLease,host,tab.tab_id,watchHolder);
  }
 } else {
  if(!Number.isSafeInteger(target.window_generation)||target.window_generation!==window.window_generation)refuse();
  // Protocol 530: one of the band window's own popups (menu, dropdown, extension popup, bubble).
  const popup=target.kind==='browser_auxiliary'?host.chromeWindows.auxiliary(target.auxiliary_id):null;
  const current=()=>host.chromium.policy==='managed'&&window.isCurrent()&&(!popup||popup.isCurrent());
  args={...(popup?host.chromeWindows.auxiliaryRegion(popup):host.chromeWindows.band(window)),isCurrent:current};
  // Chrome UI drawn in the window over the page (a dialog's page overlay, the omnibox dropdown) shows
  // Chrome's ACTIVE Tab around or after it: that Tab's masks and fence, on every readback.
  if(args.inWindow){
   const active=await host.arbiter?.activeTab?.();
   if(!active||typeof host.arbiter?.isActiveTab!=='function'||!await host.arbiter.isActiveTab(active,window))refuse();
   overlayTab=active;args.validateCurrent=async()=>current()&&await host.arbiter.isActiveTab(active,window);
   if(host.tabGroups?.nativeStateSupported?.()===true)args.cachedCurrent=()=>current()&&host.tabGroups.cachedActive()===active.target_id;
  }
  const binding_id=`host-chrome-region-${randomUUID()}`;
  lease={binding_id,generation,document_id:`chrome-window-${generation}-${window.window_generation}${popup?`-${popup.auxiliary_id}`:''}`,sequence:window.window_generation,
   isAlive:current,isCurrent:async()=>current(),close:async()=>{}};
 }
 const result=await createRegionDisplay({host,command,scope,signal,target,lease,args,window,tab,policy,generation,placement,offset,overlayTab,Capture});
 const stream=host.displays.get(result.subscription_id);
 if(mirrorRegion&&stream){
  attachRegionMoveCrop(stream,mirrorRegion.page,mirrorRegion.scale,mirrorRegion.placement,mirrorRegion.setCurrentRect);
  if(command.resize_rebind===true){
   stream.resizeRebind=true;
   stream.rebindSource=rebindSignal=>rebindMirrorRegion(host,stream,scope,rebindSignal,{Capture});
   result.resize_rebind=true;
  }
 }
 return result;
}
// A visible page is admitted from the cached native state (a parsing page answers renderer reads late and an unparkable
// wait here would outlast the viewer's request); every fence before the dispatch still reads live through the input guard.
const streamAdmitted=stream=>stream.regionTarget.kind==='visible_page'&&stream.regionFrameCurrent?stream.regionFrameCurrent():stream.regionCurrent();
function inputStream(host,command,scope) {
 if(command._agent_input||command.focused_agent||command.generation!==host.generation)refuse();
 const stream=[...host.displays.values()].find(s=>s.binding_id===command.binding_id);
 if(!stream||stream.observed_by!==scope||
  (stream.tab_id!==command.tab_id&&!(chromeUi(stream.regionTarget)&&command.region_document_id&&host.tabs.has(command.tab_id)))||stream.expires<=Date.now()||
  stream.regionLease.document_id!==(command.region_document_id??command.document_id)||stream.regionLease.sequence!==command.sequence||
  !stream.regionLease.isAlive()||!stream.regionWindow.isCurrent())refuse();
 return stream;
}
// Read-only pre-ledger adaptation: the owner arbiter observes the ACTIVE page.
// The ordinary Rust actor ledger still admits every resulting input action.
export async function regionInputTarget(host,command,scope,signal) {
 const stream=inputStream(host,command,scope);assertNotCancelled(signal);
 if(stream.regionTarget.kind==='browser_window')refuse();
 // MP-11: this only names the stream's own tab/document. A visible page needs no renderer read for that (a parsing
 // page answers late); the input that follows runs the fresh regionCurrent, input guard and final fences.
 if(!await streamAdmitted(stream))refuse();
 if(['region','visible_page'].includes(stream.regionTarget.kind))return {tab_id:stream.tab_id,document_id:stream.regionLease.document_id};
 if(typeof host.arbiter?.resolveDisplayInput!=='function')refuse();
 // This window epoch is kernel-issued private adapter data, not an extra
 // public DisplayInput field or a client window claim.
 const target=await host.arbiter.resolveDisplayInput({...command,window_generation:stream.regionWindow.window_generation},scope,{signal,stream});
 if(!target||!host.tabs.has(target.tab_id)||!target.document_id)refuse();
 return {tab_id:target.tab_id,document_id:target.document_id,region_document_id:stream.regionLease.document_id};
}
function bindDownloadRoom(host,stream,command) {
 const tab=host.tabs.get(stream.regionSource?.tab?.tab_id??stream.tab_id);
 if(tab)host.downloads.bind(tab,command._download_session);
}
export async function regionInput(host,command,scope,signal) {
 const browserAtStart=host.browser;
 const stream=inputStream(host,command,scope);assertNotCancelled(signal);
 // Protocol 560: the window display is view-only; the mirror and the band own input.
 if(stream.regionTarget.kind==='browser_window')refuse();
 if(!await slowMark(host.timing,'input_wait region_admit',streamAdmitted(stream)))refuse();
 // The person's Room owns any download this input starts, whichever dispatch path carries it.
 bindDownloadRoom(host,stream,command);
 if(stream.regionTarget.kind==='visible_page')return (await import('./kernel-browser-page-display.mjs')).inputVisiblePage(host,stream,command,scope,signal);
 if(chromeUi(stream.regionTarget)) {
  if(typeof host.arbiter?.input!=='function')refuse();
  // vidlat C10: like page input, a band input marks its stream's input epoch/time and a numeric
  // input_dispatch at the native action boundary (band frames are then graded as input-triggered).
  const tab=stream.regionSource.tab?.tab_id??stream.tab_id;
  const onDispatch=()=>{
   host.inputChangedAt?.set(tab,performance.now());
   host.timing.event?.('input_dispatch',{at:performance.timeOrigin+performance.now(),input:host.inputCount=(host.inputCount??0)+1,kind:{click:1,text:2,key:3,scroll:4}[command.input?.kind]??0});
   host.inputEpochs?.set(tab,(host.inputEpochs.get(tab)??0)+1);
  };
  return host.arbiter.input({stream,command,scope,signal,onDispatch});
 }
 const input=command.input;
 if(!['click','scroll'].includes(input?.kind)||input.button!==undefined||!Number.isInteger(input.x)||!Number.isInteger(input.y)||input.x<0||input.y<0||input.x>=stream.css_width||input.y>=stream.css_height)refuse();
 const resolved=await stream.regionLease.resolveInput({...input,sequence:command.sequence,x:input.x+stream.regionOffset.x,y:input.y+stream.regionOffset.y},scope,{signal});
 const guard=resolved.guard;
 resolved.guard=async()=>{if(!await stream.regionCurrent())refuse();await guard?.();};
 if(host.dispatchRegionInput)return host.dispatchRegionInput(stream,resolved,command,signal);
 const tab=await host.displayTarget(command);
 if(tab.document_id!==stream.regionLease.document_id)refuse();
 let dispatched=false;
 try { await host.sampleLane(tab).run('input',()=>host.popupEvidence.capture(host.browser,tab,popupActionId(command),beginDispatch=>
  inputHostTab(host.browser,tab,{kind:'mirror'},{signal,resolveMirror:async()=>resolved,onDispatch:()=>{
   dispatched=true;
   if(input.kind==='scroll'&&resolved.leaving){
    const mirrorStream=host.mirror?.streams?.get?.(stream.regionLease.mirror_subscription_id);
    if(mirrorStream)host.mirror?.v2?.regions?.endDirectLeases?.(mirrorStream);
    else stream.regionLease.endDirectLease?.();
   }
   host.inputEpochs.set(tab.tab_id,(host.inputEpochs.get(tab.tab_id)??0)+1);host.inputChangedAt.set(tab.tab_id,performance.now());stream.regionSource.wake();return beginDispatch();
  }}))); }
 catch(error){if(dispatched)markDispatched(error);if((dispatched&&!lateInputAck(error)||['browser_action_cancelled','stale_document_reference'].includes(error?.code))&&(host.isBrowserLive?.(browserAtStart)??host.browser===browserAtStart))await host.stop();throw error;}
 if(resolved.leaving)return host.observe(host.tabState(),null,scope);
 return host.observe(await host.reconcile().catch(error=>{if(error?.code==='browser_cdp_timeout')return host.tabState();throw markDispatched(error);}),null,scope);
}
