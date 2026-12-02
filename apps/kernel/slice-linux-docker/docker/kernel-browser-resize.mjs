// MP-08/MP-10/MP-11: a mutation of the owned Tab, not a new observation attachment.
import {assertNotCancelled} from './browser-controller-actions.mjs';
import {withWindowGeometry} from './kernel-browser-window-geometry.mjs';
import {displayGeometry,pageLimit,pageBound,boundedPage} from './kernel-browser-geometry.mjs';
export async function resizeBrowserPage(host,tab,command,signal){
 if(!Number.isSafeInteger(command.width)||!Number.isSafeInteger(command.height)||command.width<320||command.height<200||command.width>pageLimit.side||command.height>pageLimit.side||command.width*command.height>pageLimit.area)throw Error('browser resize needs a viewport between 320x200 and 3840 per side (3840x2400 in area); adjust the browser area');
 if(command.width%2||command.height%2)throw Error('browser resize needs even width and height for video; round down to an even viewport size');
 // BH: a headed browser (a live owned Linux desktop or display; every Linux host has a desktop object, bound or not) lays
 // out at most its video bound; the answer names the page applied.
 const {width,height}=boundedPage(command.width,command.height,host.chromium?.desktop?.binding?.()||host.chromium?.display?pageBound.headed:pageBound.headless);
 assertNotCancelled(signal);
 if(host.generation!==command.generation||host.tabs.get(tab.tab_id)?.target_id!==tab.target_id)throw Error('browser resize target retired; refresh the browser view and try again');
 const previous=host.pageSize(tab.tab_id);
 const browser=host.browser,{connection}=await browser.resolvePageTarget(tab.target_id);
 const current=()=>{assertNotCancelled(signal);if(host.browser!==browser||host.generation!==command.generation||host.tabs.get(tab.tab_id)?.target_id!==tab.target_id)throw Error('browser resize target retired; refresh the browser view and try again');};
 current();
 const measure=async()=>{
 current();
 let page;
 if(host.chromium?.desktop?.binding?.()){
  // A native viewport resize can leave the page binding valid but its rectangle stale.
  // Refresh it before combining it with the current CDP window bounds.
  await host.chromeWindows.resolve();current();
  const window=host.chromeWindows.current().tabbed;
  page={width:window.page_rect.width/window.scale,height:window.page_rect.height/window.scale};
 }else{
  // Headless Tabs can retain different emulated layouts. Only the shared
  // window's last size (or its launch size) describes its actual content area.
  page=host.windowLayout??displayGeometry;
 }
 const {windowId,bounds}=await connection.send('Browser.getWindowForTarget',{targetId:tab.target_id});current();
 if(bounds?.windowState!=='normal')throw Error('restore the browser window before resizing');
 const inset={width:bounds.width-page.width,height:bounds.height-page.height};
 if(![inset.width,inset.height].every(Number.isSafeInteger)||inset.width<0||inset.width>64||inset.height<0||inset.height>256)throw Error('browser window geometry unavailable; refresh the browser view and resize again');
 const outer={width:width+inset.width,height:height+inset.height};
 return {windowId,bounds,outer};
 };
 // Capture fits share the window, including while display credits run beside input.
 const measured=await withWindowGeometry(connection,measure);
 const complete=!host.windowLayout||host.resizeSettled===host.windowLayout;
 if(complete&&previous.width===width&&previous.height===height&&measured.bounds.width===measured.outer.width&&measured.bounds.height===measured.outer.height)return {width,height};
 host.chromeWindows?.retire('viewport_resize');
 // A compositor may be waiting for a fit. Drain it outside the geometry lane.
 const hadCompositors=(host.compositors?.size??0)>0;
 await host.closeCompositors();current();
 return withWindowGeometry(connection,async()=>{
 const {windowId,outer}=hadCompositors?await measure():measured;
 await connection.send('Browser.setWindowBounds',{windowId,bounds:outer});current();
 // Every Tab shares the one window: all of them, and Tabs opened later, are laid out at its size.
 const layout=host.windowLayout={width,height};
 const desktopBound=Boolean(host.chromium?.desktop?.binding?.());
 await Promise.all([...host.tabs.values()].map(other=>desktopBound?host.setLayout(other,'resize',{width,height},Promise.resolve({target_id:other.target_id,width,height})):host.setLayout(other,'resize',{width,height})));current();
 for(const stream of host.displays.values())if(!stream.regionTarget){stream.css_width=width;stream.css_height=height;stream.invalidate(true,'resize');}
 host.stateSignal.notify();
 const hasActiveDisplay=[...(host.displays?.values()??[])].some(stream=>!stream.parked);
 if(hasActiveDisplay){await host.rebindWindows();current();}
 else void Promise.resolve(host.rebindWindows?.()).catch(()=>{});
 // Row 487: visible pages that asked to follow a resize are admitted on the new window now; delivery waits for it.
 void rebindResizedDisplays(host);
 host.resizeSettled=layout;
 await host.save?.();
 return {width,height};
 });
}
// Row 487: each stream the resize's window retire left waiting is re-admitted on the current window (rebindSource), or
// removed as before when that admission refuses. Its credits wait on stream.rebinding and see the outcome.
export async function rebindResizedDisplays(host){
 for(const stream of [...host.displays.values()]){
  const hold=stream.rebinding;if(!hold)continue;
  try{await stream.rebindSource();hold.settle(true);}
  catch(error){
   host.timing?.(`region_rebind_refused ${error?.reason??error?.code??'error'}`,performance.timeOrigin+performance.now());
   hold.settle(false);await host.removeDisplay(stream.subscription_id).catch(()=>{});
  }
 }
}
