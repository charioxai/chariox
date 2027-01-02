// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// R1 (proposal R): region video for a browser without its own display (headless: always on macOS, test rigs on Linux). A region
// lease is a crop of the Tab's one shared screencast (Chrome's own frames, the source the whole-tab fallback uses), so a Tab's
// regions and its whole-tab video decode each frame once. The stream, encoder and viewer are the ones a native region uses.
import {randomUUID} from 'node:crypto';
import {UserDomainRefusal} from './kernel-browser-refusal.mjs';
import {assertNotCancelled} from './browser-controller-actions.mjs';
import {regionCodecs} from './kernel-browser-display-admission.mjs';
import {DisplayStream,PortableEncoder} from './kernel-browser-display.mjs';
import {BrowserEncoder} from './kernel-browser-webcodecs.mjs';
import {DirectVideoCapture,DirectVideoEncoder} from './kernel-browser-direct-video.mjs';
import {displayMaskRegions,displayFullMaskRegions} from './kernel-browser-pixels.mjs';
const refuse=()=>{throw new UserDomainRefusal('stale_reference');};
// Whether this page's screencast must stay away from its viewers. Agents never get it: their pictures and page text are masked where
// they are taken. The owner alone sees the page as it is, like every other display (`display_masked` false). With a guest watching, a
// Vault-filled field on this page stops it. The policy also names each value and fill of other pages and earlier runs: one saved
// password stopped all page video for good (row 1729).
export function screencastProtected(host,tab,policy){
 if(policy.unknown)return true;
 if(policy.display_masked===false)return false;
 const elsewhere=target=>target?.kind==='browser'&&typeof target.target_id==='string'&&typeof target.document_id==='string'&&(target.target_id!==tab.target_id||target.document_id!==tab.document_id);
 return [...policy.targets??[],...host.browser?.fillTargets?.values?.()??[]].some(target=>!elsewhere(target));
}
// Row 401 F2 (webperf-r19 A1): a stream's encoder helper needs ~96 ms on b3 before its first key frame (process start, imports,
// first decode and crop). A region a mirror reset retires is re-subscribed 15-65 ms later, so warming at subscribe hides only part
// of it: closing a screencast region stream also warms one fresh helper (it never encoded anything), which the next screencast
// region subscription takes; unused, it closes after SPARE_ENCODER_MS.
const SPARE_ENCODER_MS=5000;
const encoderFailed=encoder=>encoder?.unavailable===true;
function regionEncoder(host){
 const spare=host.spareRegionEncoder;
 if(spare){host.spareRegionEncoder=null;clearTimeout(spare.timer);return spare.encoder;}
 const encoder=new PortableEncoder();
 void encoder.warm().then(()=>{if(encoderFailed(encoder))host.portableEncoderUnavailable=true;});
 return encoder;
}
function warmSpareEncoder(host){
 if(host.spareRegionEncoder||host.portableEncoderUnavailable)return;
 const encoder=new PortableEncoder();
 void encoder.warm().then(()=>{if(encoderFailed(encoder)){host.portableEncoderUnavailable=true;if(host.spareRegionEncoder?.encoder===encoder){clearTimeout(host.spareRegionEncoder.timer);host.spareRegionEncoder=null;}}});
 const timer=setTimeout(()=>{if(host.spareRegionEncoder?.encoder===encoder){host.spareRegionEncoder=null;void encoder.close();}},SPARE_ENCODER_MS);
 timer.unref?.();host.spareRegionEncoder={encoder,timer};
}
function createExactCapture({host,tab,lease,scale,motion,width,height,getTarget,getCrop,isClipped,setMeasuring}){
 const originMatches=(a,b)=>a&&b&&a.scale===1&&b.scale===1&&Math.abs(a.pageX-b.pageX)<=1e-3&&Math.abs(a.pageY-b.pageY)<=1e-3;
 const sampleMatches=(a,b)=>originMatches(a,b)&&a.scroll_gen===b.scroll_gen;
 return async()=>{
  if(isClipped?.())throw Object.assign(Error('MP-08: clipped direct video skips viewport exact capture'),{busy:true});
  setMeasuring?.(1);
  try{
   if(!await lease.isCurrent())throw Object.assign(Error('MP-08: screencast region retired before exact capture'),{busy:true});
  }finally{setMeasuring?.(-1);}
  if(isClipped?.())throw Object.assign(Error('MP-08: clipped direct video skips viewport exact capture'),{busy:true});
  const {rev,left:snapLeft,top:snapTop}=getCrop();
  const sampled=typeof lease.pageOrigin==='function'?lease.pageOrigin():null;
  if(sampled&&!(sampled.scale===1&&Number.isFinite(sampled.pageX)&&Number.isFinite(sampled.pageY)))throw Object.assign(Error('MP-08: screencast region exact needs an unzoomed viewport'),{busy:true});
  const factor=scale/(host.scales.get(tab.tab_id)??1);
  const targetConn=getTarget();
  const origin=async()=>{const v=(await targetConn.connection.send('Page.getLayoutMetrics',{},targetConn.sessionId))?.cssVisualViewport;
   if(!(v?.scale===1&&Number.isFinite(v.pageX)&&Number.isFinite(v.pageY)))throw Object.assign(Error('MP-08: screencast region exact needs an unzoomed viewport'),{busy:true});return v;};
  const before=await origin();
  if(sampled&&!originMatches(before,sampled))throw Object.assign(Error('MP-08: screencast region viewport origin moved before exact capture'),{busy:true});
  const {protected_regions=[],...shot}=await host.screenshot(tab,{x:snapLeft/motion,y:snapTop/motion,width:width/motion,height:height/motion,scale:factor,origin:sampled??before},true,'png',false,true);
  const after=await origin();
  if(after.pageX!==before.pageX||after.pageY!==before.pageY||(sampled&&!originMatches(after,sampled)))throw Object.assign(Error('MP-08: screencast region moved during its exact capture'),{busy:true});
  if(sampled&&Number.isSafeInteger(sampled.scroll_gen)){
   const flushed=typeof lease.flushScroll==='function'
     ?await lease.flushScroll(60)
     :await new Promise(resolve=>{
       if(typeof targetConn?.connection?.send!=='function'||targetConn.connection.isOpen?.()===false){resolve(false);return;}
       let done=false;
       const finish=ok=>{if(done)return;done=true;clearTimeout(timer);resolve(ok);};
       const timer=setTimeout(()=>finish(false),60);
       timer.unref?.();
       targetConn.connection.send('Runtime.evaluate',{expression:'typeof requestAnimationFrame==="function"?new Promise(r=>requestAnimationFrame(()=>r(true))):true',awaitPromise:true,...(Number.isSafeInteger(targetConn.executionContextId)?{contextId:targetConn.executionContextId}:{})},targetConn.sessionId,{timeoutMs:60})
         .then(r=>finish(!r?.exceptionDetails&&r?.result?.value===true),()=>finish(false));
     });
   if(!flushed)throw Object.assign(Error('MP-08: screencast region scroll flush timed out'),{busy:true});
  }
  if(!await lease.isCurrent())throw Object.assign(Error('MP-08: screencast region retired during its exact capture'),{busy:true});
  const postSampled=typeof lease.pageOrigin==='function'?lease.pageOrigin():null;
  if(isClipped?.()||getCrop().rev!==rev||(sampled&&!sampleMatches(postSampled,sampled)))throw Object.assign(Error('MP-08: screencast region moved during its exact capture'),{busy:true});
  if(protected_regions.length)throw Error('MP-11: protected pixels in a screencast region');
  const png=Buffer.from(shot.data_base64,'base64');
  return {...shot,width:png.readUInt32BE(16),height:png.readUInt32BE(20),crop_revision:rev,[displayMaskRegions]:[],[displayFullMaskRegions]:[]};
 };
}
export async function subscribeScreencastRegion(host,command,scope,signal,{Screencast}){
 const target=command.target,tab=await host.displayTarget(command),policy=host.protection,generation=host.generation;
 if(tab.tab_id!==command.tab_id||!host.mirror.v2?.regions||typeof host.screencastFor!=='function')refuse();
 const {kind,...reference}=target,codec=regionCodecs.find(value=>command.codecs.includes(value));
 const lease=await host.mirror.v2.regions.resolve({...reference,generation},scope,{signal});
 let source,stream,encoder=null,usedDirect=false;
 const pickBrowserEncoder=async()=>{
  if(!host.browser?.resolvePageTarget||!tab.target_id)return null;
  const candidate=new BrowserEncoder(host.browser,tab.target_id,null,{preferSoftware:process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE==='1'});
  if(await candidate.probe(codec))return candidate;
  await candidate.close().catch(()=>{});
  // Row 1742: only a real "no" may tell the viewer to stop asking for this document; no answer is asked again.
  if(candidate.probeUnanswered)throw Error('MP-08: region video encoder not ready');
  return null;
 };
 try{
  if(lease.tab_id!==tab.tab_id||lease.document_id!==tab.document_id||!await lease.isCurrent())refuse();
  // R2 (P5): motion at DPR1 geometry for every viewer density (R0: full DPR2 frames cost 3x headed CPU and +43 ms P95, DPR1
  // geometry 1.8x and +25 ms). The shared screencast runs at the page's CSS size and the crop is the lease rect in CSS pixels;
  // the lossless exact still at rest keeps the viewer's density.
  const scale=lease.device_scale_factor,motion=1,r=lease.rect;
  // Inside the canonical clip, even dimensions (as a native region); the page is the screencast's whole frame.
  const left=Math.ceil(r.x*motion),top=Math.ceil(r.y*motion),width=2*Math.floor((Math.floor((r.x+r.width)*motion)-left)/2),height=2*Math.floor((Math.floor((r.y+r.height)*motion)-top)/2);
  if(width<2||height<2)refuse();
  let cropLeft=left,cropTop=top,cropRevision=0,exactMeasuring=0;
  const updateCropOrigin=(newLeft,newTop)=>{
   if(newLeft!==cropLeft||newTop!==cropTop){
    cropLeft=newLeft;cropTop=newTop;cropRevision++;
    if(exactMeasuring===0)stream?.refiner?.invalidate();
   }
  };
  const offset={x:left/motion-r.x,y:top/motion-r.y};
  // As a native region: the mirror clip origin is relative to the opaque element; paint uses both offsets (placement, captured
  // here), input only the inward rounding (offset).
  const element=lease.element_offset;
  if(!element||![element.x,element.y].every(v=>Number.isFinite(v)&&v>=0))refuse();
  const placement=Object.freeze({x:element.x+offset.x,y:element.y+offset.y});
  if(![placement.x,placement.y].every(v=>Number.isFinite(v)&&v>=0))refuse();
  const allowed=p=>host.protection===p&&!screencastProtected(host,tab,p)&&host.generation===generation;
  const makeExact=getTarget=>createExactCapture({
   host,tab,lease,scale,motion,width,height,getTarget,
   getCrop:()=>({rev:cropRevision,left:cropLeft,top:cropTop}),
   setMeasuring:d=>{exactMeasuring+=d;},
  });
  // Row 1218 / 1127: for untransformed top-level <video> regions without protection (including clipped
  // intersections >= 16px on each axis), capture VideoFrame(video) directly inside the Mirror2 isolated
  // world with WebCodecs H.264 before starting a full-page Page.startScreencast.
  const directTarget=process.env.CHARIOX_BROWSER_DIRECT_VIDEO!=='0'&&typeof lease.directElement==='function'?lease.directElement():null;
  const directClipped=Boolean(directTarget?.clipped);
  if(directTarget&&!(directClipped&&(width<16||height<16))&&allowed(policy)){
   host.directVideoRegions??=new Set();
   const candidate=new DirectVideoCapture({
    ...directTarget,tab,width,height,bitrate:command.bitrate,codec,policy,allowed,
    clipped:directClipped,
    cropX:directClipped?placement.x:0,
    cropY:directClipped?placement.y:0,
    preferSoftware:process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE==='1',
    exactCapture:makeExact(()=>directTarget),
    timing:host.timing,
    onRegister:s=>host.directVideoRegions.add(s),
    onUnregister:s=>host.directVideoRegions.delete(s),
   });
   if(await candidate.start()){
    source=candidate;
    assertNotCancelled(signal);
    encoder=new DirectVideoEncoder(candidate,{bitrate:command.bitrate});
    usedDirect=true;
   }else{
    await candidate.close().catch(()=>{});
   }
  }
  if(!usedDirect){
   // Row 401 F2: the stream's encoder is warm (a spare) or starts now, ahead of the source and its first frame.
   // Row 1100: when PortableEncoder lacks PyAV (e.g. a clean headless host), fall back to Chrome's isolated-world
   // WebCodecs H.264 encoder (prefer-software when SOFTWARE=1) before failing fast with region_video_no_display.
   encoder=host.portableEncoderUnavailable?null:regionEncoder(host);
   const shared=await host.screencastFor(tab,motion);
   assertNotCancelled(signal);
   source=new Screencast({shared,tab,scale:motion,policy,rect:{left,top,width,height},
    // No pixels for a guest while a Vault-filled field is on the page (R1c).
    allowed,validateCurrent:()=>lease.isCurrent(),timing:host.timing,
    // The lossless still at rest: the protected capture cropped to this region (CSS pixels), never the whole viewport.
    // At the viewer's density (the presenter accepts css size x DPR), re-rasterized by Chrome through the clip scale when the page
    // itself runs at a lower one (headless). A protected region inside the clip refuses: this source never shows one.
    exact:makeExact(()=>source)});
   await source.start();
   assertNotCancelled(signal);
   if(encoder?.warming)await encoder.warming;
   assertNotCancelled(signal);
   if(encoder&&encoderFailed(encoder)){host.portableEncoderUnavailable=true;await encoder.close().catch(()=>{});encoder=null;}
   if(!encoder){
    encoder=await pickBrowserEncoder();
    assertNotCancelled(signal);
    if(!encoder)throw Error('MP-08: region video portable encoder unavailable');
   }
  }
  if(host.protection!==policy||!await lease.isCurrent())refuse();
  const result={source_kind:'region',binding_id:lease.binding_id,document_id:lease.document_id,sequence:lease.sequence,generation,
   subscription_id:`host-display-${randomUUID()}`,codec,bitrate:command.bitrate,device_scale_factor:scale,
   css_width:source.region.css_width,css_height:source.region.css_height,region_offset:placement,...(usedDirect?{}:{layers_included:true})};
  stream=new DisplayStream({...result,tab_id:tab.tab_id,observed_by:scope,relay_binary:command.codecs.includes('chariox-relay-binary-v96'),
   dependencies:command.codecs.includes('chariox-video-dependencies-v1'),stripes:false},{timing:host.timing,encoder});
  stream.viewFocused = command.focused !== false;
  host.cpuGovernor?.register(stream.subscription_id, { focused: stream.viewFocused, parked: Boolean(stream.parked) });
  // A screencast region has no window: its frames are current while its source is (policy, document and fences).
  // Row 1218: wire steady-state publishCurrent (4 Hz + immediate on attr/scroll) for per-frame publication checks
  // like headed regions do, keeping full live isCurrent for startup and input.
  Object.assign(stream,{regionScreencast:true,regionLease:lease,regionSource:source,regionTarget:target,regionOffset:offset,regionPlacement:placement,regionCropRevision:()=>cropRevision,regionCurrent:lease.isCurrent,...(typeof lease.publishCurrent==='function'?{regionFrameCurrent:usedDirect&&lease.publishBeside||lease.publishCurrent}:{}),regionWindow:{isCurrent:()=>source.valid()}});
  // Row 1218 Fix 4/6: follow pure crop-origin translations and sub-pixel/DPR rounding in-place so
  // benign layout/scroll shifts never retire and reconnect the headless/Mac region stream for ~1 s.
  stream.moveRegionCrop=async now=>{
   const nr=now?.rect;
   if(!nr)return false;
   if(usedDirect){
    if(now.composited)return false;
    const nowClipped=Math.abs(nr.x-now.box[0])>=1||Math.abs(nr.y-now.box[1])>=1||Math.abs(nr.width-now.box[2])>=1||Math.abs(nr.height-now.box[3])>=1;
    if(nowClipped!==directClipped)return false;
    if(directClipped){
     if(Number.isFinite(directTarget.elementWidth)&&Math.abs(now.box[2]-directTarget.elementWidth)>1+1e-6)return false;
     if(Number.isFinite(directTarget.elementHeight)&&Math.abs(now.box[3]-directTarget.elementHeight)>1+1e-6)return false;
     const newLeft=Math.ceil(nr.x*motion),newTop=Math.ceil(nr.y*motion);
     const newWidth=2*Math.floor((Math.floor((nr.x+nr.width)*motion)-newLeft)/2),newHeight=2*Math.floor((Math.floor((nr.y+nr.height)*motion)-newTop)/2);
     if(newWidth!==width||newHeight!==height)return false;
     if(nr.width*motion<width-1e-6||nr.height*motion<height-1e-6)return false;
     const newOffset={x:newLeft/motion-nr.x,y:newTop/motion-nr.y};
     const newElement={x:nr.x-now.box[0],y:nr.y-now.box[1]};
     if(![newElement.x,newElement.y,newOffset.x,newOffset.y].every(v=>Number.isFinite(v)&&v>=0))return false;
     if(Math.abs((newElement.x+newOffset.x)-placement.x)>1/motion+1e-6||Math.abs((newElement.y+newOffset.y)-placement.y)>1/motion+1e-6)return false;
     updateCropOrigin(newLeft,newTop);
     stream.regionOffset=newOffset;
     return true;
    }
    // DirectVideoCapture reads pixels strictly from VideoFrame(videoElement), never from a viewport crop.
    // Allow fractional CSS origins (e.g. 16.25px) and <= 1px upward DPR rounding in place while keeping
    // exactCapture's negotiated width/height strictly inside nr (rebind if nr shrinks below negotiated size).
    if(nr.width*motion<width-1e-6||nr.height*motion<height-1e-6)return false;
    if(Math.abs(nr.width-r.width)>1+1e-6||Math.abs(nr.height-r.height)>1+1e-6)return false;
    const newLeft=nr.x*motion,newTop=nr.y*motion;
    const newOffset={x:0,y:0};
    const newElement={x:nr.x-now.box[0],y:nr.y-now.box[1]};
    if(![newElement.x,newElement.y].every(v=>Number.isFinite(v)&&v>=0))return false;
    if(Math.abs((newElement.x+newOffset.x)-placement.x)>1/motion+1e-6||Math.abs((newElement.y+newOffset.y)-placement.y)>1/motion+1e-6)return false;
    updateCropOrigin(newLeft,newTop);
    stream.regionOffset=newOffset;
    return true;
   }
   const newLeft=Math.ceil(nr.x*motion),newTop=Math.ceil(nr.y*motion);
   const newWidth=2*Math.floor((Math.floor((nr.x+nr.width)*motion)-newLeft)/2),newHeight=2*Math.floor((Math.floor((nr.y+nr.height)*motion)-newTop)/2);
   if(newWidth!==width||newHeight!==height)return false;
   const newOffset={x:newLeft/motion-nr.x,y:newTop/motion-nr.y};
   const newElement={x:nr.x-now.box[0],y:nr.y-now.box[1]};
   if(![newElement.x,newElement.y,newOffset.x,newOffset.y].every(v=>Number.isFinite(v)&&v>=0))return false;
   if(Math.abs((newElement.x+newOffset.x)-placement.x)>1/motion+1e-6||Math.abs((newElement.y+newOffset.y)-placement.y)>1/motion+1e-6)return false;
   if(typeof source.moveCrop==='function'){
    source.moveCrop({left:newLeft,top:newTop});
   }else return false;
   updateCropOrigin(newLeft,newTop);
   stream.regionOffset=newOffset;
   return true;
  };
  const close=stream.close.bind(stream);
  let closing;
  stream.close=()=>closing??=(async()=>{
   const failedBeforeClose=encoderFailed(encoder);
   host.cpuGovernor?.unregister(stream.subscription_id);
   try{const errors=(await Promise.allSettled([close(),source.close()])).filter(r=>r.status==='rejected').map(r=>r.reason);if(errors.length)throw new AggregateError(errors,'MD-DISPLAY: region teardown failed');}
   finally{if(failedBeforeClose)host.portableEncoderUnavailable=true;await lease.close();if(!usedDirect&&!host.portableEncoderUnavailable&&host.generation===generation&&!host.stopping&&!host.stopped)warmSpareEncoder(host);}
  })();
  lease.attachDisplay(stream);host.armDisplayExpiry(stream);
  return result;
 }catch(error){
  let current;
  try{current=await lease.isCurrent();}
  finally{if(stream)await stream.close();else{try{await Promise.all([source?.close(),encoder?.close?.()]);}finally{await lease.close();}}}
  if(!current)refuse();
  throw error;
 }
}
// Direct VideoFrame(<video>) region capture for headed Linux too: captures the full <video> element box
// when it fits within WebCodecs bounds so scrolling across viewport edges never retires on geometry_size.
// Returns null (closing its lease cleanly) when the region is not an eligible unprotected <video>, letting
// the caller fall back to NativeWindowRegionCapture without side effects.
export async function tryDirectVideoRegion(host,command,scope,signal){
 if(process.env.CHARIOX_BROWSER_DIRECT_VIDEO==='0')return null;
 const target=command.target,tab=await host.displayTarget(command),policy=host.protection,generation=host.generation;
 if(tab.tab_id!==command.tab_id||!host.mirror.v2?.regions)return null;
 const {kind,...reference}=target,codec=regionCodecs.find(value=>command.codecs.includes(value));
 if(!codec)return null;
 const mstream=host.mirror.v2.regions.mirror?.service?.require?.(reference.mirror_subscription_id,scope,generation);
 const taintKey=`${reference.mirror_subscription_id}:${mstream?.resetAt??0}:${reference.document_id}:${reference.region_id}`;
 const attrSeq=mstream?.attrSequence?.get?.(reference.region_id)??0;
 const taintStamp=`${attrSeq}:${mstream?.videoReadyGen??0}`;
 if(host.directVideoTainted?.get(taintKey)===taintStamp)return null;
 const lease=await host.mirror.v2.regions.resolve({...reference,generation},scope,{signal});
 let source,stream,encoder=null;
 try{
  const allowed=p=>host.protection===p&&!screencastProtected(host,tab,p)&&host.generation===generation;
  const directTarget=typeof lease.directElement==='function'?lease.directElement():null;
  const elemW=directTarget?2*Math.floor((directTarget.elementWidth??0)/2):0,elemH=directTarget?2*Math.floor((directTarget.elementHeight??0)/2):0;
  const fullElementDirect=Boolean(directTarget)&&elemW>=2&&elemH>=2&&elemW<=2560&&elemH<=1600&&elemW*elemH<=2560*1600;
  if(fullElementDirect)lease.setFullElementStartup?.(true);
  if(lease.tab_id!==tab.tab_id||lease.document_id!==tab.document_id||!directTarget||!allowed(policy)||!await lease.isCurrent()){
   await lease.close();
   return null;
  }
  const scale=lease.device_scale_factor,motion=1,r=lease.rect;
  const clipLeft=Math.ceil(r.x*motion),clipTop=Math.ceil(r.y*motion);
  const clipWidth=2*Math.floor((Math.floor((r.x+r.width)*motion)-clipLeft)/2),clipHeight=2*Math.floor((Math.floor((r.y+r.height)*motion)-clipTop)/2);
  const capWidth=fullElementDirect?elemW:clipWidth,capHeight=fullElementDirect?elemH:clipHeight;
  const capClipped=fullElementDirect?false:Boolean(directTarget.clipped);
  if(capWidth<2||capHeight<2||(capClipped&&(capWidth<16||capHeight<16))){
   await lease.close();
   return null;
  }
  const clipOffset={x:clipLeft/motion-r.x,y:clipTop/motion-r.y};
  const element=lease.element_offset;
  if(!fullElementDirect&&(!element||![element.x,element.y].every(v=>Number.isFinite(v)&&v>=0))){
   await lease.close();
   return null;
  }
  const placement=fullElementDirect?Object.freeze({x:0,y:0}):Object.freeze({x:element.x+clipOffset.x,y:element.y+clipOffset.y});
  const offset=fullElementDirect?{x:0,y:0}:clipOffset;
  let cropLeft=fullElementDirect?r.x*motion:clipLeft,cropTop=fullElementDirect?r.y*motion:clipTop,cropRevision=0,exactMeasuring=0;
  let directCurrentlyClipped=Boolean(directTarget.clipped);
  const updateCropOrigin=(newLeft,newTop)=>{
   if(newLeft!==cropLeft||newTop!==cropTop){cropLeft=newLeft;cropTop=newTop;cropRevision++;if(exactMeasuring===0)stream?.refiner?.invalidate();}
  };
  const makeExact=createExactCapture({
   host,tab,lease,scale,motion,width:capWidth,height:capHeight,
   getTarget:()=>directTarget,
   getCrop:()=>({rev:cropRevision,left:cropLeft,top:cropTop}),
   isClipped:()=>fullElementDirect&&directCurrentlyClipped,
   setMeasuring:d=>{exactMeasuring+=d;},
  });
  host.directVideoRegions??=new Set();
  const candidate=new DirectVideoCapture({
   ...directTarget,tab,width:capWidth,height:capHeight,bitrate:command.bitrate,codec,policy,allowed,
   clipped:capClipped,cropX:capClipped?placement.x:0,cropY:capClipped?placement.y:0,
   preferSoftware:process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE==='1',
   exactCapture:makeExact,timing:host.timing,
   onRegister:s=>host.directVideoRegions.add(s),
   onUnregister:s=>host.directVideoRegions.delete(s),
  });
  if(!await candidate.start()){
   if(candidate.declineReason==='tainted_or_unreadable'){
    host.directVideoTainted??=new Map();
    if(host.directVideoTainted.size>=64&&!host.directVideoTainted.has(taintKey))host.directVideoTainted.delete(host.directVideoTainted.keys().next().value);
    host.directVideoTainted.set(taintKey,taintStamp);
   } else {
    host.directVideoTainted?.delete(taintKey);
   }
   await candidate.close().catch(()=>{});
   await lease.close();
   return null;
  }
  host.directVideoTainted?.delete(taintKey);
  source=candidate;
  assertNotCancelled(signal);
  encoder=new DirectVideoEncoder(candidate,{bitrate:command.bitrate});
  if(host.protection!==policy||!await lease.isCurrent())refuse();
  if(fullElementDirect){
   const curR=lease.currentRect?.()??lease.rect;
   const curDirect=typeof lease.directElement==='function'?lease.directElement():null;
   directCurrentlyClipped=curDirect?Boolean(curDirect.clipped):true;
   if(!directCurrentlyClipped)updateCropOrigin(curR.x*motion,curR.y*motion);
  }
  const result={source_kind:'region',binding_id:lease.binding_id,document_id:lease.document_id,sequence:lease.sequence,generation,
   subscription_id:`host-display-${randomUUID()}`,codec,bitrate:command.bitrate,device_scale_factor:scale,
   css_width:source.region.css_width,css_height:source.region.css_height,region_offset:placement};
  stream=new DisplayStream({...result,tab_id:tab.tab_id,observed_by:scope,relay_binary:command.codecs.includes('chariox-relay-binary-v96'),
   dependencies:command.codecs.includes('chariox-video-dependencies-v1'),stripes:false},{timing:host.timing,encoder});
  stream.viewFocused=command.focused!==false;
  host.cpuGovernor?.register(stream.subscription_id,{focused:stream.viewFocused,parked:Boolean(stream.parked)});
  const syncFullElementBox=now=>{
   const nr=now?.rect;
   if(!nr||now.composited||nr.width<2||nr.height<2)return false;
   if(Math.abs(now.box[2]-directTarget.elementWidth)>1+1e-6||Math.abs(now.box[3]-directTarget.elementHeight)>1+1e-6)return false;
   const nowClipped=Math.abs(nr.x-now.box[0])>=1||Math.abs(nr.y-now.box[1])>=1||Math.abs(nr.width-now.box[2])>=1||Math.abs(nr.height-now.box[3])>=1;
   if(nowClipped!==directCurrentlyClipped){
    directCurrentlyClipped=nowClipped;
    cropRevision++;
    if(exactMeasuring===0)stream?.refiner?.invalidate();
   }
   if(!nowClipped)updateCropOrigin(nr.x*motion,nr.y*motion);
   stream.regionOffset={x:0,y:0};
   return true;
  };
  Object.assign(stream,{regionScreencast:true,isFullElementDirect:fullElementDirect,...(fullElementDirect?{syncFullElementBox}:{}),regionLease:lease,regionSource:source,regionTarget:target,regionOffset:offset,regionPlacement:placement,regionCropRevision:()=>cropRevision,regionCurrent:lease.isCurrent,...(typeof lease.publishCurrent==='function'?{regionFrameCurrent:lease.publishBeside||lease.publishCurrent}:{}),regionWindow:{isCurrent:()=>source.valid()}});
  stream.moveRegionCrop=async now=>{
   if(fullElementDirect)return syncFullElementBox(now);
   const nr=now?.rect;
   if(!nr||now.composited)return false;
   const nowClipped=Math.abs(nr.x-now.box[0])>=1||Math.abs(nr.y-now.box[1])>=1||Math.abs(nr.width-now.box[2])>=1||Math.abs(nr.height-now.box[3])>=1;
   if(nowClipped!==capClipped)return false;
   if(Math.abs(now.box[2]-directTarget.elementWidth)>1+1e-6||Math.abs(now.box[3]-directTarget.elementHeight)>1+1e-6)return false;
   const newLeft=Math.ceil(nr.x*motion),newTop=Math.ceil(nr.y*motion);
   const newWidth=2*Math.floor((Math.floor((nr.x+nr.width)*motion)-newLeft)/2),newHeight=2*Math.floor((Math.floor((nr.y+nr.height)*motion)-newTop)/2);
   if(newWidth!==capWidth||newHeight!==capHeight)return false;
   const newOffset={x:newLeft/motion-nr.x,y:newTop/motion-nr.y},newElement={x:nr.x-now.box[0],y:nr.y-now.box[1]};
   if(![newElement.x,newElement.y,newOffset.x,newOffset.y].every(v=>Number.isFinite(v)&&v>=0))return false;
   if(Math.abs((newElement.x+newOffset.x)-placement.x)>1/motion+1e-6||Math.abs((newElement.y+newOffset.y)-placement.y)>1/motion+1e-6)return false;
   updateCropOrigin(newLeft,newTop);
   stream.regionOffset=newOffset;
   return true;
  };
  const close=stream.close.bind(stream);
  let closing;
  stream.close=()=>closing??=(async()=>{
   host.cpuGovernor?.unregister(stream.subscription_id);
   try{const errors=(await Promise.allSettled([close(),source.close()])).filter(r=>r.status==='rejected').map(r=>r.reason);if(errors.length)throw new AggregateError(errors,'MD-DISPLAY: region teardown failed');}
   finally{await lease.close();}
  })();
  lease.attachDisplay(stream);host.armDisplayExpiry(stream);
  return result;
 }catch(error){
  let current;
  try{current=await lease.isCurrent();}
  finally{if(stream)await stream.close();else{try{await Promise.all([source?.close(),encoder?.close?.()]);}finally{await lease.close();}}}
  if(!current)refuse();
  throw error;
 }
}
// One region's view of the Tab's shared screencast. Frames are the shared ones, named at the crop's size with the crop
// rectangle (device pixels) for the encoder; validity, protection fences and wakes are the shared source's. Closing a
// region only lets go of the shared source: it stops with its last user (host.screencastFor).
export class ScreencastRegionCapture {
 constructor({shared,tab,scale,policy,rect,allowed,validateCurrent,timing=()=>{},exact=null}){
  Object.assign(this,{shared,tab,scale,policy,rect,allowed,validateCurrent,timing,exactCapture:exact});
  this.region={css_width:rect.width/scale,css_height:rect.height/scale};this.listeners=new Set();this.closed=false;
 }
 get source(){return this.shared.source;}
 // The page session the display credit path reads layout from (as a native region's capture carries it).
 get connection(){return this.source.connection;}
 get sessionId(){return this.source.sessionId;}
 get regionRevision(){return this.source.regionRevision;}
 get changedAt(){return this.source.changedAt;}
 // The crop in the encoder's terms (device pixels): PortableEncoder.encode(..., {crop}) crops the shared image after decoding.
 moveCrop({left,top}){this.rect={...this.rect,left,top};}
 crop(frame){return frame&&{...frame,width:this.rect.width,height:this.rect.height,crop:{x:this.rect.left,y:this.rect.top,width:this.rect.width,height:this.rect.height},motion:true};}
 async start(){
  if(this.closed)throw Error('MD-DISPLAY: region source closed');
  await this.shared.ready;
  if(!this.valid())throw Error('MD-DISPLAY: compositor policy fenced');
  this.off=this.source.subscribe(frame=>{if(this.valid())for(const listener of this.listeners)listener(this.crop(frame));});
  return this;
 }
 subscribe(fn){this.listeners.add(fn);return()=>this.listeners.delete(fn);}
 sample(after=-1){return this.valid()?this.crop(this.source.sample(after)):null;}
 valid(){return !this.closed&&!this.source.closed&&!this.source.fenced&&this.allowed(this.policy);}
 wake(){this.source.wake?.();}
 pause(){this.source.pause?.();}
 resume(){this.source.resume?.();}
 close(){
  if(this.closing)return this.closing;
  this.closed=true;this.off?.();this.off=null;this.listeners.clear();
  return this.closing=Promise.resolve(this.shared.release?.());
 }
}
// orch14 decision 11-22 04:4xZ under AGENTS.md "Secrets and agents" (Mac informed): a region crop may use Chrome's raw screencast
// pixels while the page's protection policy is known and only the owner watches, or the page has no Vault-filled field; the pixel-exact start check
// and the per-frame protected screenshot of the whole-tab fallback (CompositorSource, unchanged) protect nothing in that state.
// Every other MP-11 fence holds: no frame for a guest while the page has a filled field; a navigation, a protection change or a policy
// replacement (a Vault fill registers its target first) fences at once, and a frame captured at or after a fence never reaches
// a lease (each frame carries its capture time and the fence generation it was taken under, checked again at publication).
import {regionProtectionChanged} from './kernel-browser-region-protection.mjs';
// Row 1742: a JPEG's own size, from its frame header; null when there is none.
export function jpegSize(base64){
 for(const bytes of [Buffer.from(base64.slice(0,4096),'base64'),Buffer.from(base64,'base64')]){
  if(bytes[0]!==0xff||bytes[1]!==0xd8)return null;
  for(let at=2;at+9<=bytes.length&&bytes[at]===0xff;at+=2+bytes.readUInt16BE(at+2)){
   const marker=bytes[at+1];
   if(marker>=0xc0&&marker<=0xcf&&marker!==0xc4&&marker!==0xc8&&marker!==0xcc)return {width:bytes.readUInt16BE(at+7),height:bytes.readUInt16BE(at+5)};
  }
 }
 return null;
}
export class RegionScreencast {
 constructor({connection,sessionId,tab,width,height,policy,allowed,quality=80,timing=()=>{},now=()=>Date.now()}){
  Object.assign(this,{connection,sessionId,tab,width,height,policy,allowed,quality,timing,now});
  this.listeners=new Set();this.latest=null;this.serial=0;this.generation=0;this.fenceAt=0;this.fenced=false;this.closed=false;this.regionRevision=0;this.changedAt=0;this.otherSize=false;
 }
 // Row 1742: a still of one region makes Chrome lay the page out at that region's size for a moment, and right after a resize the
 // old surface comes once more; both arrive here scaled into our bounds. A region's crop does not fit such a picture: the encoder
 // failed on it, the page took another still, and that spoilt the next stream too. The page's own picture follows by itself.
 fits(data){
  const size=jpegSize(data),off=size?Math.max(Math.abs(size.width-this.width),Math.abs(size.height-this.height)):0;
  if(off>2&&!this.otherSize)this.timing('region_screencast_other_size',performance.timeOrigin+performance.now());
  return !(this.otherSize=off>2);
 }
 subscribe(fn){this.listeners.add(fn);return()=>this.listeners.delete(fn);}
 // Synchronous: called by the host before a policy replacement takes effect, and on every protection or navigation event.
 fence(reason,permanent=false){this.generation++;this.regionRevision++;this.fenceAt=this.now();this.latest=null;if(permanent)this.fenced=true;this.timing(`region_screencast_fenced ${reason}`,performance.timeOrigin+performance.now());}
 valid(){return !this.closed&&!this.fenced&&this.allowed(this.policy);}
 admits(frame){return !!frame&&this.valid()&&frame.generation===this.generation&&frame.capturedAt>=this.fenceAt&&frame.document_id===this.tab.document_id;}
 onMessage(message){
  if(message.sessionId!==this.sessionId||this.closed)return;
  if(message.method==='Page.frameNavigated'&&!message.params?.frame?.parentId){this.fence('navigation',true);return;}
  if(regionProtectionChanged(message,this.sessionId,{targets:false})){this.fence('protection');return;}
  if(message.method!=='Page.screencastFrame')return;
  void this.connection.send('Page.screencastFrameAck',{sessionId:message.params?.sessionId},this.sessionId).catch(()=>{});
  const data=message.params?.data,stamp=message.params?.metadata?.timestamp;
  if(typeof data!=='string'||data.length>4*1024*1024||!Number.isFinite(stamp)||!this.fits(data))return;
  // CDP stamps the frame's capture in seconds since the epoch.
  const frame={data_base64:data,format:'jpeg',width:this.width,height:this.height,capturedAt:stamp*1000,generation:this.generation,document_id:this.tab.document_id,tab_id:this.tab.tab_id,motion:true};
  if(!this.admits(frame))return;
  // Row 1097: a looping transparent video over a static scene produces bit-identical screencast JPEGs.
  // Keep serial and changedAt steady across identical frames so NativeRefiner settles to the exact PNG.
  if(this.latest&&this.admits(this.latest)&&this.latest.data_base64===data)return;
  frame.serial=++this.serial;frame.signature=`${this.generation}:${frame.serial}`;this.latest=frame;this.changedAt=performance.now();
  for(const listener of this.listeners)if(this.admits(frame))listener(frame);
 }
 async start(){
  if(!this.valid())throw Error('MD-DISPLAY: region screencast policy fenced');
  this.off=this.connection.subscribe(message=>this.onMessage(message));
  await this.connection.send('Page.startScreencast',{format:'jpeg',quality:this.quality,maxWidth:this.width,maxHeight:this.height,everyNthFrame:1},this.sessionId);
  return this;
 }
 sample(after=-1){const frame=this.latest;return this.admits(frame)&&frame.serial>after?frame:null;}
 wake(){}
 close(){
  if(this.closing)return this.closing;
  this.closed=true;this.latest=null;this.listeners.clear();this.off?.();this.off=null;
  return this.closing=this.connection.send('Page.stopScreencast',{},this.sessionId).catch(()=>{});
 }
}
