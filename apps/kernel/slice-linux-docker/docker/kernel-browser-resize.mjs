// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: a mutation of the owned Tab, not a new observation attachment.
import {assertNotCancelled} from './browser-controller-actions.mjs';
import {withWindowGeometry} from './kernel-browser-window-geometry.mjs';
import {chromeBandHeight,displayGeometry,pageLimit,pageBound,boundedPage} from './kernel-browser-geometry.mjs';
import {ResizeRefusal,UserDomainRefusal} from './kernel-browser-refusal.mjs';

const WINDOW_LEASE_RETRY_DELAYS_MS=[25,50,100];
const RESIZE_FRAME_TIMEOUT_MS=1000;
const WINDOW_LEASE_MESSAGES=new Set([
 'MP-11: native window inventory lease',
 'MP-11: native window inventory unavailable',
 'MP-11: native window inventory binding',
 'MP-11: native page origin unavailable',
 'MP-11: native page origin differed',
]);
function isWindowLeaseError(error){
 return error?.code==='user_domain_stale_reference'||WINDOW_LEASE_MESSAGES.has(error?.message);
}
function waitRetry(ms,signal){
 assertNotCancelled(signal);
 return new Promise((resolve,reject)=>{
  const onAbort=()=>{clearTimeout(timer);try{assertNotCancelled(signal);}catch(error){reject(error);}};
  const timer=setTimeout(()=>{signal?.removeEventListener?.('abort',onAbort);resolve();},ms);
  signal?.addEventListener?.('abort',onAbort,{once:true});
 });
}

export async function resizeBrowserPage(host,tab,command,signal,{waitForFrame=true}={}){
 if(!Number.isSafeInteger(command.width)||!Number.isSafeInteger(command.height)||command.width<320||command.height<200||command.width>pageLimit.side||command.height>pageLimit.side||command.width*command.height>pageLimit.area)throw new ResizeRefusal('viewport_bounds');
 if(command.width%2||command.height%2)throw new ResizeRefusal('even_dimensions');
 // BH: a headed browser (a live owned Linux desktop or display; every Linux host has a desktop object, bound or not) lays
 // out at most its video bound; the answer names the page applied.
 const headed=Boolean(host.chromium?.desktop?.binding?.()||host.chromium?.display);
 const {width,height}=boundedPage(command.width,command.height,headed?pageBound.headed:pageBound.headless);
 assertNotCancelled(signal);
 if(host.generation!==command.generation||host.tabs.get(tab.tab_id)?.target_id!==tab.target_id)throw new ResizeRefusal('target_retired');
 const previous=host.pageSize(tab.tab_id);
 const browser=host.browser,{connection,sessionId}=await browser.resolvePageTarget(tab.target_id);
 const current=()=>{assertNotCancelled(signal);if(host.browser!==browser||host.generation!==command.generation||host.tabs.get(tab.tab_id)?.target_id!==tab.target_id)throw new ResizeRefusal('target_retired');};
 current();
 const resolveTabbedWindow=async()=>{
  let lastError;
  for(let attempt=0;attempt<=WINDOW_LEASE_RETRY_DELAYS_MS.length;attempt++){
   current();
   try{
    await host.chromeWindows.resolve();current();
    const window=host.chromeWindows.current().tabbed;
    if(window?.page_rect&&Number.isFinite(window.scale)&&window.scale>0)return window;
    throw new UserDomainRefusal('stale_reference');
   }catch(error){
    current();
    if(!isWindowLeaseError(error))throw error;
    lastError=error;
    if(attempt<WINDOW_LEASE_RETRY_DELAYS_MS.length)await waitRetry(WINDOW_LEASE_RETRY_DELAYS_MS[attempt],signal);
   }
  }
  throw new ResizeRefusal('window_lease_retired',lastError);
 };
 const desktopBound=Boolean(host.chromium?.desktop?.binding?.());
 const hasNativeWindows=desktopBound&&(host.nativeWindowInventoryAvailable?host.nativeWindowInventoryAvailable():true);
 const measure=async()=>{
 current();
 let page;
 if(hasNativeWindows){
  // A native viewport resize can leave the page binding valid but its rectangle stale.
  // Refresh it before combining it with the current CDP window bounds.
  const window=await resolveTabbedWindow();
  page={width:window.page_rect.width/window.scale,height:window.page_rect.height/window.scale};
 }else if(desktopBound){
  // Row 1341: a headed owned desktop without the native-display worker (e.g. arm64 builds without
  // --features native-display) still has Chrome's tab viewport; reading it keeps outer insets exact
  // even after Chromium clamps narrow phone windows to its minimum outer width.
  const native=await host.browser.nativeViewport?.(tab.target_id);current();
  if(!Number.isSafeInteger(native?.width)||!Number.isSafeInteger(native?.height)||native.width<=0||native.height<=0)throw new ResizeRefusal('geometry_unavailable');
  page={width:native.width,height:native.height};
 }else{
  // Headless Tabs can retain different emulated layouts. Only the shared
  // window's last size (or its launch size) describes its actual content area.
  page=host.windowLayout??host.chromium?.launchWindowSize??displayGeometry;
 }
 const {windowId,bounds}=await connection.send('Browser.getWindowForTarget',{targetId:tab.target_id});current();
 if(bounds?.windowState!=='normal')throw new ResizeRefusal('window_not_normal');
 if(![bounds?.width,bounds?.height].every(Number.isSafeInteger))throw new ResizeRefusal('geometry_unavailable');
 let inset={width:bounds.width-page.width,height:bounds.height-page.height};
 const validInset=[inset.width,inset.height].every(Number.isSafeInteger)&&inset.width>=0&&inset.width<=64&&inset.height>=0&&inset.height<=256;
 if(validInset){
  if(!desktopBound)host.headlessWindowInset=inset;
 }else if(!desktopBound){
  // Row 1218: headless OS windows (e.g. macOS Cocoa min width 500 px or display height cap) clamp
  // Browser.setWindowBounds while Emulation.setDeviceMetricsOverride still owns the page CSS viewport.
  // Reuse the last valid headless inset instead of permanently refusing all future resizes.
  inset=host.headlessWindowInset??{width:0,height:chromeBandHeight};
 }else{
  throw new ResizeRefusal('geometry_unavailable');
 }
 const outer={width:width+inset.width,height:height+inset.height};
 return {windowId,bounds,outer,desktopBound};
 };
 // Capture fits share the window, including while display credits run beside input.
 const measured=await withWindowGeometry(connection,measure);
 const complete=!host.windowLayout||host.resizeSettled===host.windowLayout;
 const boundsMatch=!measured.desktopBound||(measured.bounds.width===measured.outer.width&&measured.bounds.height===measured.outer.height);
 if(complete&&previous.width===width&&previous.height===height&&boundsMatch)return {width,height};
 host.chromeWindows?.retire('viewport_resize');
 // A compositor may be waiting for a fit. Drain it outside the geometry lane.
 const hadCompositors=(host.compositors?.size??0)>0||(host.regionScreencasts?.size??0)>0;
 await host.closeCompositors();current();
 await host.closeRegionScreencasts?.();current();
 return withWindowGeometry(connection,async()=>{
 const {windowId,outer}=hadCompositors?await measure():measured;
 await connection.send('Browser.setWindowBounds',{windowId,bounds:outer});current();
 // Every Tab shares the one window: all of them, and Tabs opened later, are laid out at its size.
 const layout=host.windowLayout={width,height};
 await Promise.all([...host.tabs.values()].filter(other=>other.tab_id===tab.tab_id||!host.isDeferredUnloaded?.(other.tab_id)).map(other=>desktopBound?host.setLayout(other,'resize',{width,height},Promise.resolve({target_id:other.target_id,width,height})):host.setLayout(other,'resize',{width,height})));current();
 for(const stream of host.displays.values())if(!stream.regionTarget){stream.css_width=width;stream.css_height=height;stream.invalidate(true,'resize');}
 host.stateSignal.notify();
 const rebindAfterResize=async()=>{
  let lastError;
  const checkBound=desktopBound&&host.chromeWindows&&Object.prototype.hasOwnProperty.call(host.chromeWindows,'bound');
  for(let attempt=0;attempt<=WINDOW_LEASE_RETRY_DELAYS_MS.length;attempt++){
   current();
   try{
    await host.rebindWindows({rethrow:true});current();
    if(!checkBound||host.chromeWindows.bound?.tabbed?.isCurrent?.())return;
    if(attempt<WINDOW_LEASE_RETRY_DELAYS_MS.length)await waitRetry(WINDOW_LEASE_RETRY_DELAYS_MS[attempt],signal);
   }catch(error){
    current();
    if(!isWindowLeaseError(error))throw error;
    lastError=error;
    if(attempt<WINDOW_LEASE_RETRY_DELAYS_MS.length)await waitRetry(WINDOW_LEASE_RETRY_DELAYS_MS[attempt],signal);
   }
  }
  throw new ResizeRefusal('window_lease_retired',lastError);
 };
 const hasActiveDisplay=[...(host.displays?.values()??[])].some(stream=>!stream.parked);
 if(hasActiveDisplay&&hasNativeWindows){await rebindAfterResize();current();}
 else if(hasNativeWindows)void Promise.resolve(host.rebindWindows?.()).catch(()=>{});
 // Row 487: visible pages that asked to follow a resize are admitted on the new window now; delivery waits for it.
 void rebindResizedDisplays(host);
 // A headed Chrome reports the new window and page sizes at once, but routes input by the last frame it drew: until it
 // draws one at the new size, a click or wheel in the newly exposed area is dropped or reaches the frame that was there
 // before (real Chromium: 200-500 ms). Both people and agents acting without a viewer need that drawn frame, so every
 // ordinary headed resize captures the shown Tab's viewport before answering. Only cold-start restoreWindowLayout passes
 // waitForFrame: false, because the restored Tab is still about:blank and gets its first frame by loading. The capture is
 // unclipped (a clip is in document coordinates and would move a scrolled page) at the page's own scale, so it changes
 // no presentation and bypasses the presentation fence. A hidden or minimized Tab, or a renderer too busy to say, draws
 // nothing to wait for. The wait is best-effort and bounded: the resize is already applied, so a frame not drawn within a
 // second, or a failed read, is recorded and the resize answered.
 if(headed&&waitForFrame){
  let answered=false;
  const frame=(async()=>{
   if(await browser.inputCapture?.visibility?.(connection,sessionId,true)!==true||answered)return null;
   await connection.send('Page.captureScreenshot',{format:'jpeg',quality:1,optimizeForSpeed:true,captureBeyondViewport:false},sessionId,{timeoutMs:RESIZE_FRAME_TIMEOUT_MS,presentationUnchanged:true});
   return null;
  })().catch(error=>error);
  let timer,onAbort;
  const outcome=await Promise.race([frame,new Promise(resolve=>{
   onAbort=()=>{clearTimeout(timer);resolve('aborted');};
   if(signal?.aborted){resolve('aborted');return;}
   timer=setTimeout(()=>{signal?.removeEventListener?.('abort',onAbort);resolve('timeout');},RESIZE_FRAME_TIMEOUT_MS);
   signal?.addEventListener?.('abort',onAbort,{once:true});
  })]).finally(()=>{clearTimeout(timer);if(onAbort)signal?.removeEventListener?.('abort',onAbort);answered=true;});
  if(outcome==='aborted')current();
  if(outcome)host.timing?.(outcome==='timeout'||outcome.code==='browser_cdp_timeout'?'resize_frame_timeout':'resize_frame_failed',performance.timeOrigin+performance.now());
  current();
 }
 host.resizeSettled=layout;
 await host.save?.();
 return {width,height};
 });
}
const claimedRebinds=new WeakSet();
// Row 487: each stream the resize's window retire left waiting is re-admitted on the current window (rebindSource), or
// removed as before when that admission refuses. Its credits wait on stream.rebinding and see the outcome.
export async function rebindResizedDisplays(host){
 for(const stream of [...host.displays.values()]){
  const hold=stream.rebinding;if(!hold||claimedRebinds.has(hold))continue;
  claimedRebinds.add(hold);
  if(host.displays.get(stream.subscription_id)!==stream){hold.settle(false);continue;}
  try{
   await stream.rebindSource();
   if(host.displays.get(stream.subscription_id)!==stream){hold.settle(false);continue;}
   hold.settle(true);
  }
  catch(error){
   host.timing?.(`region_rebind_refused ${error?.reason??error?.code??'error'}`,performance.timeOrigin+performance.now());
   hold.settle(false);await host.removeDisplay(stream.subscription_id).catch(()=>{});
  }
 }
}
