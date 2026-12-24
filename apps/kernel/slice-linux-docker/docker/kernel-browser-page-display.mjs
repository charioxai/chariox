// MP-08/MP-10/MP-11: kernel-owned visible-page admission over the shared region
// pump. No caller geometry, native handles, alternate ledger or input path.
import {randomUUID} from 'node:crypto';
import {CaptureRefusal,UserDomainRefusal} from './kernel-browser-refusal.mjs';
import {displayMaskRegions} from './kernel-browser-pixels.mjs';
import {assertNotCancelled} from './browser-controller-actions.mjs';
import {reserveDisplay} from './kernel-browser-display-admission.mjs';
import {createRegionDisplay,rebindRegion} from './kernel-browser-region-display.mjs';
import {VisiblePageCapture,visiblePageGeometry} from './kernel-browser-visible-page.mjs';
import {nativeRefusalReason} from './kernel-browser-native.mjs';
import {pressAsWhole,validPress} from './kernel-browser-held-press.mjs';
import {followStroke,strokeAsKey} from './kernel-browser-held-keys.mjs';
import {popupActionId} from './kernel-browser-popup-evidence.mjs';
import {observeLayout} from './kernel-browser-layout-observer.mjs';
const refuse=()=>{throw new UserDomainRefusal('stale_reference','region_retired');};
// MP-08/MP-10/MP-11: one shared human-viewer predicate, also used before
// selecting cached document metadata. It grants no input by itself.
export function viewerPageInputActive(host,command,scope){
 return command._display_input===true&&!command._agent_input&&!command.focused_agent&&
  [...host.displays.values()].some(s=>s.tab_id===command.tab_id&&s.observed_by===scope&&s.expires>Date.now());
}
export function nativeInputDocumentTarget(host,command,scope,nativeDisplay){
 if(command.op!=='input'||!['key','scroll'].includes(command.input?.kind)||!viewerPageInputActive(host,command,scope))return false;
 const source=nativeDisplay?.regionSource??host.compositors.get(command.tab_id)?.source;
 return source?.native===true&&source.attested===true&&source.valid?.()===true;
}
// MP-08/MP-10/MP-11: a renderer parsing a huge document answers CDP late (r47 WHATWG: every preview attach hit the
// 5 s timeout). The layout read only narrows the crop inside the native page rect, so this target's last read under
// the same emulated metrics and window binding stands in while the renderer is busy; a later read that differs
// fails the current check and retires the display.
// r41: a native start that cannot run (no pixel match: an animating page while a Vault fill is tracked; no
// readback) serves this subscription from the CDP display (protected PNG captures, no native window) instead
// of leaving the viewer on stale pixels; the next document subscribes to native again. Stale-document and
// lease refusals still propagate: the viewer retries those against the new document.
const pngFallbackReasons=new Set(['attestation_mismatch','first_frame_timeout']);
export function pngFallbackCommand(error,command){
 if(!pngFallbackReasons.has(nativeRefusalReason(error)))return null;
 return {...command,codecs:command.codecs.filter(c=>c==='png'||c.startsWith('chariox-'))};
}
const LAYOUT_WAIT_MS=400,layouts=new WeakMap(),proofs=new WeakMap();
export function subscribeVisiblePage(host,command,scope,signal,{Capture=VisiblePageCapture}={}){
 return reserveDisplay(host,()=>visiblePageBinding(host,command,scope,signal,Capture,null));
}
// Row 487: re-admit a resize_rebind stream's Tab on the window a resize produced (the same admission as a subscribe: layout
// read, geometry, native attestation, lease) and swap it into that stream. Any refusal leaves the caller to remove it.
export function rebindVisiblePage(host,stream,signal,{Capture=VisiblePageCapture}={}){
 return visiblePageBinding(host,{...stream.subscribeCommand,generation:host.generation},stream.observed_by,signal,Capture,stream);
}
async function visiblePageBinding(host,command,scope,signal,Capture,rebind){
  {
  assertNotCancelled(signal);
  if(command.generation!==host.generation||command.target||
   !command.codecs?.includes('png')||!command.codecs.includes('avc1.420033')||command.codecs.length>8||
   !Number.isInteger(command.bitrate)||command.bitrate<500_000||command.bitrate>64_000_000||![1,2].includes(command.device_scale_factor))refuse();
  // MP-08/MP-10/MP-11: the mirror and its native preview use the same
  // event-bound document owner. Stored state may lag a committed navigation.
  const tab=await (host.mirrorTarget??host.displayTarget).call(host,command),policy=host.protection,generation=host.generation;
  let document=tab.document_id;
  const watchHolder = `visible-page-${randomUUID()}`;
  let watchReleased = false;
  let leaseOwned = false;
  const releaseWatch = async () => {
    if (watchReleased) return;
    watchReleased = true;
    await host.releaseWatchedWindow?.(tab.tab_id, watchHolder)?.catch(() => {});
  };
  await host.ensureWatchedWindow?.(tab, watchHolder);
  try {
  const window = typeof host.chromeWindows.resolveForTarget === 'function'
    ? await host.chromeWindows.resolveForTarget(tab.target_id)
    : host.chromeWindows.current().tabbed;
  const browser=host.browser;
  if(window?.role!=='tabbed'||typeof window.isCurrent!=='function'||!window.isCurrent()||!Number.isSafeInteger(window.xid)||window.xid<=1)refuse();
  const frameProof=browser.currentPageFrame?.(tab.target_id);
  let connection,sessionId;
  try{({connection,sessionId}=frameProof??await browser.resolvePageTarget(tab.target_id));}
  catch(error){if(error?.code!=='browser_action_cancelled'&&(!window.isCurrent()||host.browser!==browser||host.generation!==generation||host.protection!==policy||policy.unknown||host.tabs.get(tab.tab_id)?.target_id!==tab.target_id))refuse();throw error;}
  // P1 (protocol 720): a Tab display keeps this binding for the Tab's later documents on the same connection and
  // session; its source follows each commit (LinuxCapture.followDocument) and this lease follows the source. Between a
  // navigation's start and its commit the page still shows the committed document, so that document stays current.
  const follows=command.tab_display===true&&typeof host.browser.committedPageDocument==='function';
  const documentCurrent=()=>{
   if(host.tabs.get(tab.tab_id)?.target_id!==tab.target_id)return false;
   if(follows){const committed=host.browser.committedPageDocument(tab.target_id);return committed?.connection===connection&&committed.sessionId===sessionId&&typeof committed.document_id==='string'&&committed.document_id.length>0;}
   return frameProof?host.browser.currentPageFrame?.(tab.target_id)===frameProof&&frameProof.frame.loaderId===document:host.tabs.get(tab.tab_id)?.document_id===document;
  };
  const metrics=browser.viewportByTarget?.get(tab.target_id);
  const reads=layouts.get(browser)??new Map(),key=JSON.stringify([metrics??null,window.window_generation,window.page_rect]);layouts.set(browser,reads);
  // A crop served from the last read is retired when the renderer's delayed read disagrees.
  // A renderer that is late is not a renderer that disagrees: a read that timed out keeps the crop and is read again,
  // a few times quickly and then slowly (each read makes a loading page lay out), while the display lives; any other failure retires it.
  let differs=false,closed=false;const verifyTimers=new Set();
  const closeVerify=()=>{closed=true;for(const t of verifyTimers)clearTimeout(t);verifyTimers.clear();};
  const watched=new WeakSet(),verify=(used,fresh,retries=3)=>{if(watched.has(fresh))return used;watched.add(fresh);fresh.then(viewport=>{if(JSON.stringify(viewport)!==JSON.stringify(used))differs=true;},error=>{
   if(closed||differs)return;if(error?.code==='browser_cdp_timeout'){const wait=host.layoutRetryMs??1000;const t=setTimeout(()=>{verifyTimers.delete(t);if(!closed&&alive())verify(used,read(),retries-1);},retries>0?wait:wait*5);verifyTimers.add(t);}else differs=true;});return used;};
  const read=()=>connection.send('Page.getLayoutMetrics',{},sessionId).then(m=>{const viewport={clientWidth:m.cssLayoutViewport?.clientWidth,clientHeight:m.cssLayoutViewport?.clientHeight,zoom:m.cssVisualViewport?.zoom??1,scale:m.cssVisualViewport?.scale};reads.set(tab.target_id,{key,viewport,pending:null});return viewport;});
  const measure=async()=>{
   const last=reads.get(tab.target_id),cached=last?.key===key?last:null;
   if(cached?.pending)return verify(cached.viewport,cached.pending);
   const fresh=read();
   if(!cached)return fresh;
   cached.pending=fresh;fresh.catch(()=>{if(cached.pending===fresh)cached.pending=null;});let timer;
   try{return await Promise.race([fresh,new Promise(resolve=>{timer=setTimeout(()=>resolve(verify(cached.viewport,fresh)),LAYOUT_WAIT_MS);})]);}finally{clearTimeout(timer);}
  };
  // The existing native observer retires this measurement on resize, zoom,
  // tab/window changes or detach. A cold binding retains fresh measurement.
  const viewportGuard=frameProof&&typeof metrics?.key==='string'?host.tabGroups?.nativeStateGuard?.():null;
  // Diagnostics only: the first condition that retired this binding, named once.
  let named=false;
  const why=()=>differs?'layout_differs':host.browser!==browser?'browser':host.protection!==policy||policy.unknown?'protection':host.generation!==generation?'generation':!window.isCurrent()?'window':!documentCurrent()?(host.tabs.get(tab.tab_id)?.target_id!==tab.target_id?'tab':frameProof?(host.browser.currentPageFrame?.(tab.target_id)!==frameProof?'frame_record':'loader'):'document_id'):viewportGuard&&!viewportGuard()?`guard ${host.tabGroups?.nativeState?.cause??''}`:'metrics';
  const name=()=>{if(!named){named=true;host.timing?.(`native_lease_dead ${why()}`,performance.timeOrigin+performance.now());}return false;};
  const aliveNow=()=>!differs&&host.browser===browser&&host.protection===policy&&!policy.unknown&&host.generation===generation&&window.isCurrent()&&documentCurrent()&&(!viewportGuard||viewportGuard()&&browser.viewportByTarget?.get(tab.target_id)===metrics);
  const alive=()=>aliveNow()||name();
  assertNotCancelled(signal);
  // Row 533: whole-page subscribe runs concurrently with resize/rebind; refuse a retired binding before geometry validation.
  if(!alive()){closeVerify();refuse();}
  let viewport;
  try{viewport=await measure();}
  catch(error){closeVerify();if(error?.code!=='browser_action_cancelled'&&!alive())refuse();throw error;}
  if(signal?.aborted){closeVerify();assertNotCancelled(signal);}
  if(!alive()){closeVerify();refuse();}
  let geometry;
  try{geometry=visiblePageGeometry(window,viewport);}catch(error){closeVerify();throw error;}
  host.timing.event?.('native_visible_page_geometry',{client_width:viewport.clientWidth,client_height:viewport.clientHeight,crop_width:geometry.width,crop_height:geometry.height,scale:window.scale});
  const current=async()=>alive()&&typeof window.isPageCurrent==='function'&&await window.isPageCurrent(tab.target_id)&&(viewportGuard?viewportGuard():JSON.stringify(await measure())===JSON.stringify(viewport))&&alive();
  let ok;
  try{ok=await current();}
  catch(error){closeVerify();if(error?.code!=='browser_action_cancelled'&&!alive())refuse();throw error;}
  if(!ok){closeVerify();refuse();}
  // Publication reuses the layout read while a page-side observer proves it current. A native-state guard already answers
  // without a read; the observer installs in the background so a busy renderer delays nothing.
  let observer=null,observerClosed=false,observerEpoch=0;
  // A document's observer ends with it: a followed document installs its own.
  const installObserver=()=>{
   const epoch=++observerEpoch;observer?.close();observer=null;
   if(!viewportGuard)observeLayout(connection,sessionId).then(o=>{if(observerClosed||epoch!==observerEpoch)o?.close();else observer=o;});
  };
  const closeObserver=()=>{observerClosed=true;observerEpoch++;observer?.close();observer=null;};
  const layoutRead=async()=>JSON.stringify(await measure())===JSON.stringify(viewport);
  const publishLayout=()=>viewportGuard?viewportGuard():observer?observer.valid()||observer.confirm(layoutRead):layoutRead();
  // A refused publication fences the source (a new attach follows): the mark names the check that refused.
  const publishable=async()=>{
   const refused=reason=>{host.timing?.(`native_publish_refused ${reason}`,performance.timeOrigin+performance.now());return false;};
   if(!alive())return refused('not_alive');
   if(typeof window.isPageCurrent!=='function'||!await (window.isPagePublishable??window.isPageCurrent)(tab.target_id))return refused('page');
   if(!await publishLayout())return refused('layout');
   return alive()||refused('not_alive_after');
  };
  // MP-08/MP-11: exact native attestation of this binding on this connection admits a later document of it.
  // The crop is not part of it: a new document without a scrollbar widens the crop inside the same page rect.
  const proofKey=JSON.stringify([metrics??null,window.window_generation,window.page_rect,window.scale,host.chromium.scale??1]);
  const attestation={proven:()=>proofs.get(connection)?.get(tab.target_id)===proofKey,
   prove:()=>{const proven=proofs.get(connection)??new Map();proven.set(tab.target_id,proofKey);proofs.set(connection,proven);}};
  const lease={binding_id:`host-page-region-${randomUUID()}`,document_id:document,sequence:window.window_generation,
   isAlive:alive,isCurrent:current,close:async()=>{closeVerify();closeObserver();await releaseWatch();}};
  installObserver();
  // The source follows a commit from its admission on, the display listens only once it is set up (the lease is read again
  // in between). A commit in that gap is taken up here: a lease that kept the page before refused every later input.
  const followSource=stream=>{
   const follow=next=>{document=next;lease.document_id=next;installObserver();stream.park(false);};
   stream.regionSource.onDocument(follow);
   const shown=stream.regionSource.tab?.document_id;
   if(typeof shown==='string'&&shown&&shown!==lease.document_id){host.timing?.('native_followed during_setup',performance.timeOrigin+performance.now());follow(shown);}
  };
  const args={window,viewport,attestation,followsDocument:follows,validateCurrent:current,publishCurrent:publishable,cachedCurrent:typeof window.isPageCurrentCached==='function'?()=>alive()&&window.isPageCurrentCached(tab.target_id):undefined,occluded:async()=>{
    if(typeof host.chromeWindows.inWindowOverNow!=='function')throw Error('MP-11: visible page occlusion unavailable');
    return host.chromeWindows.inWindowOverNow({left:geometry.window_region.left,top:geometry.window_region.top,width:geometry.width,height:geometry.height});
   }};
  try{
   if(rebind){
    // A resize does not change the page: the same Tab and document, now on the new window.
    if(rebind.tab_id!==tab.tab_id||rebind.regionLease.document_id!==document)refuse();
    await rebindRegion(host,rebind,{lease,args,window,tab,policy,generation,Capture});
    leaseOwned=true;
    if(follows)followSource(rebind);
    return null;
   }
   const result=await createRegionDisplay({host,command,scope,signal,target:{kind:'visible_page'},lease,args,window,tab,policy,generation,Capture});
   leaseOwned=true;
   const stream=host.displays.get(result.subscription_id);
   // Row 487 (local 1015): a viewer that asked keeps this subscription across a resize of the Browser window.
   if(command.resize_rebind===true&&stream){stream.resizeRebind=true;stream.subscribeCommand={...command};stream.rebindSource=signal=>rebindVisiblePage(host,stream,signal,{Capture});}
   const rebindable=stream?.resizeRebind===true?{resize_rebind:true}:{};
   if(!follows)return {...result,...rebindable};
   // The commit unparks the display: the new document's first frame leaves without waiting for the viewer.
   followSource(stream);
   result.document_id=lease.document_id;
   stream.tabDisplay=true;
   return {...result,tab_display:true,...rebindable};
  }catch(error){closeVerify();closeObserver();throw error;}
  }catch(error){if(!leaseOwned)await releaseWatch();throw error;}
  }
}
// MP-08/MP-10/MP-11: a private source hint can reuse only this exact live
// crop. It grants no input authority; ordinary admission and the final guard run.
export function visiblePageInputSource(host,stream,tab,scope){
 if(host.displays.get(stream.subscription_id)!==stream||stream.regionTarget?.kind!=='visible_page'||
  stream.tab_id!==tab.tab_id||stream.generation!==host.generation||stream.regionLease?.document_id!==tab.document_id||
  stream.observed_by!==scope||stream.suspended||!(stream.expires>Date.now())||
  !stream.regionWindow?.isCurrent()||!stream.regionSource?.attested||!stream.regionSource.valid())refuse();
 return stream.regionSource;
}
export async function inputVisiblePage(host,stream,command,scope,signal){
 // The caller already re-admitted this exact source/window/document. Keep all
 // normal page target, focus, cancellation and actor checks in host.request.
 const input=command.input;
 if(input?.kind==='press')return pressVisiblePage(host,stream,command,scope,signal);
 if(input?.kind==='keystroke')return await followStroke(host,command,scope)??dispatchVisiblePage(host,stream,{...command,input:strokeAsKey(input)},scope,signal);
 if(!['click','drag','scroll','key','text'].includes(input?.kind))refuse();
 for(const [x,y]of input.kind==='drag'?[[input.x,input.y],[input.to_x,input.to_y]]:
  ['click','scroll'].includes(input.kind)?[[input.x,input.y]]:[])
  if(!Number.isSafeInteger(x)||!Number.isSafeInteger(y)||x<0||y<0||x>=stream.css_width||y>=stream.css_height)refuse();
 // One pointer, one button: whatever else presses or drags ends a press that is still down.
 if(['click','drag'].includes(input.kind))await host.heldPress?.end('other');
 return dispatchVisiblePage(host,stream,command,scope,signal);
}
// Row 1448, local protocol 1093: a person's button goes down, moves and up again. Going down passes every check of a click;
// what follows belongs to that press alone. An `up` for a press that something else has ended does nothing.
async function pressVisiblePage(host,stream,command,scope,signal){
 const held=host.heldPress,input=command.input,state=()=>host.observe(host.tabState(),null,scope);
 if(!validPress(input))refuse();
 if(input.phase==='down'){
  if(input.x>=stream.css_width||input.y>=stream.css_height)refuse();
  await held.end('second');
  return dispatchVisiblePage(host,stream,command,scope,signal);
 }
 if(!held.is(scope,command.tab_id,input))return state();
 if(input.phase==='hold'||input.phase==='move'){if(input.phase==='move')held.move(input);else held.touch();host.notePersonInput?.(command);return state();}
 if(input.phase==='cancel'){await held.end('viewer');return state();}
 const entry=held.take(),tab=host.tabs.get(command.tab_id);
 // Never held: the ordinary click or drag of the whole press, with every check of its own.
 if(!entry.source)return wholePress(held,entry,input,whole=>inputVisiblePage(host,stream,{...command,input:whole},scope,signal));
 try{
  await host.popupEvidence.capture(host.browser,tab,popupActionId(command),async beginDispatch=>{
   const ended=beginDispatch();
   try{await entry.source.press('up',input.x,input.y);}finally{ended?.();}
   host.inputChangedAt.set(tab.tab_id,performance.now());host.inputEpochs.set(tab.tab_id,(host.inputEpochs.get(tab.tab_id)??0)+1);entry.source.wake?.();
  });
 }catch(error){if(error?.code!=='native_input_uncertain')throw error;}
 const timer=setTimeout(()=>{void host.reconcile().catch(()=>{});},25);timer.unref?.();
 return state();
}
async function wholePress(held,entry,input,run){
 try{return await run(pressAsWhole(entry,input));}
 catch(error){if(error?.afterDispatch!==true)held.giveBack(entry);throw error;}
}
// A video that is not a crop of the browser's window (no H.264, no desktop, a background Tab) has no button that can be held:
// the kernel keeps where the press began and makes the ordinary click or drag of it at the release.
export async function pressWithoutWindow(host,command,scope,signal){
 const held=host.heldPress,input=command.input,tab=host.ownedTab(command),state=()=>host.observe(host.tabState(),null,scope);
 if(command._agent_input||command.focused_agent||command._display_input!==true)throw new UserDomainRefusal('not_granted');
 if(!validPress(input))throw new Error('MD-2: unsupported input');
 if(typeof command.document_id==='string'&&command.document_id!==tab.document_id)refuse();
 if(input.phase==='down'){
  const page=host.pageSize(tab.tab_id);
  if(input.x>=page.width||input.y>=page.height)refuse();
  await held.end('second');
  held.start({scope,tab,input,source:null});
  return state();
 }
 if(!held.is(scope,tab.tab_id,input))return state();
 if(input.phase==='cancel'||held.entry.document_id!==tab.document_id){await held.end(input.phase==='cancel'?'viewer':'page');return state();}
 if(input.phase!=='up'){if(input.phase==='move')held.move(input);else held.touch();return state();}
 return wholePress(held,held.take(),input,whole=>host.request({...command,input:whole,observed_by:scope},{signal}));
}
function dispatchVisiblePage(host,stream,command,scope,signal){
 const {binding_id,sequence,region_document_id,...page}=command,input=command.input;
 assertNotCancelled(signal);
 const inputGuard=async()=>{
  assertNotCancelled(signal);
  const tab=host.tabs.get(command.tab_id);if(!tab)refuse();
  visiblePageInputSource(host,stream,tab,scope);
  if(!await (stream.regionInputCurrent??stream.regionCurrent)(input))refuse();
  visiblePageInputSource(host,stream,tab,scope);
 };
 // The live crop check runs as a fence before the dispatch, where a busy renderer parks the input.
 const tab=host.tabs.get(command.tab_id);if(!tab)refuse();visiblePageInputSource(host,stream,tab,scope);
 return host.request({...page,observed_by:scope},{signal,inputGuard,nativeDisplay:stream});
}

// MP-08/MP-11: the owner's selection is served by the ordinary protected screenshot (exact Vault values masked,
// document-fenced) of the top-left css area the viewer's frame covers, at the Tab's emulated scale. The frame size is a
// hint, never a caller rectangle: it must fit inside the kernel viewport. No live stream, mirror or window read binds
// the capture, so it works right after a navigation.
export async function captureVisiblePage(host,tab,frame){
 const scale=host.scales.get(tab.tab_id)??host.viewport().device_scale_factor,width=frame?.width/scale,height=frame?.height/scale,page=host.pageSize(tab.tab_id);
 if(!Number.isInteger(width)||!Number.isInteger(height)||width<1||height<1||width>page.width||height>page.height)throw new CaptureRefusal('view_resized');
 const shot=await host.displayScreenshot(tab,{x:0,y:0,width,height,scale:1},false);
 if(shot.width!==frame.width||shot.height!==frame.height)throw new CaptureRefusal('view_resized');
 return {...shot,protected_regions:shot[displayMaskRegions]??[]};
}
