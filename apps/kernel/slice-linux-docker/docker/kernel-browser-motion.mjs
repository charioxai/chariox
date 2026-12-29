// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MD-DISPLAY-02/04: source-driven encoding, bounded latest work and recovery.
// Capture/encode never await a viewer credit. Dropped dependencies force a key.
import {displayMaskRegions,encodePng} from './kernel-browser-pixels.mjs';
const frameBytes=frame=>JSON.stringify(frame.encoded??{}).length+(frame.encoded?.packet?.length??0)+(frame.force_lossless?frame.data_base64.length:0);
// MP-08/MP-10: full viewport motion benefits from vertical reference reuse
// across stripe boundaries. Existing negotiated full-video packets provide
// that path; sparse rows still keep their independent bounded references.
// The private exact row span selects codec mode only, never cropped pixels.
const motionHeight=raw=>Number.isSafeInteger(raw.motion_height)&&raw.motion_height>=0&&raw.motion_height<=raw.height?raw.motion_height:raw.height;
const denseNative=raw=>raw?.nativeEncode&&!raw[displayMaskRegions]?.length&&Array.isArray(raw.damage)&&raw.damage.length===4&&
 (raw.damage[2]-raw.damage[0])*(raw.damage[3]-raw.damage[1])>raw.width*raw.height/2&&motionHeight(raw)>=raw.height*.75;
// TR-06 (row 332): a whole-page video asks only for the rate its picture needs: ~3 Mbit/s for a 1020x622 picture at DPR1,
// scaled by device-pixel area, never above the negotiated ceiling (the viewer's cap and credit pressure) nor below 0.5 Mbit/s.
// The area is each frame's, so a resized page re-targets with its next frame; the encoders re-rate their session in place.
const AREA_BITS_PER_PIXEL=3_000_000/(1020*622);
export function areaBitrate(ceiling,width,height){
 const area=width*height;
 return Number.isFinite(area)&&area>0?Math.min(ceiling,Math.max(Math.min(ceiling,500_000),Math.round(area*AREA_BITS_PER_PIXEL))):ceiling;
}
export class MotionEncoder {
 constructor(source,encoder,{bitrate,codec,areaRate=false,independent=false,stripes=false,bootstrapExact=false,latest=false,valid=()=>true,shouldEncode=()=>true,minIntervalMs=()=>0,onEncode=()=>{},timing=()=>{},now=()=>performance.now()}={}){
  Object.assign(this,{source,encoder,bitrate,codec,areaRate,independent,stripes,bootstrapExact,latest,valid,shouldEncode,minIntervalMs,onEncode,timing,now});this.frames=[];this.pending=null;this.later=null;this.active=null;this.key=true;this.resetRows=new Set();this.rate=new CreditBudget(bitrate,now);this.revision=0;this.lastSerial=-1;this.closed=false;this.readyWaiters=new Set();this.lastEncodedAt=undefined;this.paceTimer=null;
  this.off=source.subscribe(sample=>this.offer(sample));this.offFence=source.onFence?.(()=>this.wakeReady());this.offer(source.sample());
 }
 wakeReady(){for(const wake of [...this.readyWaiters])wake();}
 waitReady(ms=20,signal){
  if(this.frames.length||this.failure||this.closed||!this.valid()||signal?.aborted)return Promise.resolve();
  return new Promise(resolve=>{
   const wake=()=>{clearTimeout(timer);signal?.removeEventListener('abort',wake);this.readyWaiters.delete(wake);resolve();};
   const timer=setTimeout(wake,ms);this.readyWaiters.add(wake);signal?.addEventListener('abort',wake,{once:true});
  });
 }
 // MP-08/MP-10: encode a sample previously skipped as a lossless candidate.
 // Nothing was encoded for it, so no reference chain is retired.
 retry(sample){if(sample?.serial===this.lastSerial&&!this.pending&&!this.closed){this.lastSerial=sample.serial-1;this.offer(sample)}}
 offer(sample){if(!sample||this.closed||!this.valid()||sample.serial<=this.lastSerial)return;this.lastSerial=sample.serial;if(!this.shouldEncode(sample,this)){this.wakeReady();return;}
  const next={...sample,offeredAt:this.now()};sample.raw?.retain?.();
  // The worker may have encoded the waiting picture already (raw.auto, at most one at a time): the picture after it then
  // refers to it, and leaving it out costs a key. It keeps its place and only what waits behind it is replaced.
  if(this.pending?.raw?.auto&&!this.key&&!this.independent){if(this.later)this.source.rejected?.('serial_skipped',sample);this.later?.raw?.release?.();this.later=next;}
  else{if(this.pending)this.source.rejected?.('serial_skipped',sample);this.releasePending();this.pending=next;}
  // PERF_AUDIT 4.2.1: Chrome UI (band, popups) shows the newest sample rather than deltas queued behind a
  // closed ACK gate; the next encode is a key (a band crop IDR is cheap). Page streams keep every delta.
  if(this.latest&&this.frames.length>=2){for(const frame of this.frames)this.encoder.discard?.(frame.encoded);this.frames=[];this.keyed('latest');this.revision++;this.timing('motion_stale_dropped',performance.timeOrigin+this.now());}
  this.pump();}
 // MP-08/MP-10: coalesce only unencoded samples. Every completed
 // packet retains its decoder reference until delivery.
 // Row 1218: pre-encoded push sources (DirectVideoCapture) finish encode() in <0.1ms; buffer up to 6
 // compact chunks (still bounded by 1 MB) so brief relay/ACK jitter never drops deltas into IDR cascades.
 maxFrames(){return this.source?.preencoded===true?6:2;}
 pump(){
  if(this.starting||this.active||!this.pending||this.closed||this.frames.length>=this.maxFrames())return;
  const minGap=this.minIntervalMs();
  if(minGap>0&&this.lastEncodedAt!==undefined){
   const wait=this.lastEncodedAt+minGap-this.now();
   if(wait>0){
    if(!this.paceTimer){this.paceTimer=setTimeout(()=>{this.paceTimer=null;this.pump();},Math.ceil(wait));this.paceTimer.unref?.();}
    return;
   }
  }
  if(this.paceTimer){clearTimeout(this.paceTimer);this.paceTimer=null;}
  this.starting=true;
  try{
   this.active=this.run().catch(()=>{if(!this.closed)this.failure=Error('MD-DISPLAY: motion encoder failed')}).finally(()=>{this.active=null;if(this.failure)this.wakeReady();if(this.pending&&!this.closed&&!this.failure)this.pump()});
  }finally{this.starting=false;}
 }
 async run(){
  while(this.pending&&!this.closed&&!this.failure&&this.frames.length<this.maxFrames()){
   const minGap=this.minIntervalMs();
   if(minGap>0&&this.lastEncodedAt!==undefined&&this.now()<this.lastEncodedAt+minGap)break;
   const sample=this.pending;this.pending=this.later;this.later=null;this.activeSerial=sample.serial;this.native=Boolean(sample.raw?.nativeEncode);const rowMode=Boolean(this.stripes&&sample.raw&&!denseNative(sample.raw));if(this.rowMode!==rowMode)this.keyed('row_mode');this.rowMode=rowMode;const revision=this.revision,key=this.independent||this.key;this.key=false;this.activeKey=key;this.activeDocumentId=sample.document_id;const reset=key?true:[...this.resetRows];this.resetRows.clear();const at=performance.timeOrigin+this.now();
   try{
   // MP-08/MP-10/MP-11: one small protected native PNG establishes the
   // canvas without eight cold decoder-worker fetches. Motion stays video.
   // Dense desktops keep the existing codec path, never a synthetic base.
   if(this.bootstrapExact&&sample.raw?.nativeExact){
    this.bootstrapExact=false;let exact;
    try{exact=await sample.raw.nativeExact({encoder:this.encoder.nativeSession,regions:sample.raw[displayMaskRegions]??[],patch:false});}
    catch(error){if(!error?.busy&&!error?.refused)throw error;}
    if(this.closed||!this.valid()||revision!==this.revision)continue;
    if(exact?.native_exact===true&&exact.width===sample.raw.width&&exact.height===sample.raw.height&&typeof exact.data_base64==='string'&&exact.data_base64.length<=64*1024){
     const {raw,...protectedSample}=sample;
     this.frames.push({...protectedSample,...exact,refinement_serial:sample.serial,motion:false,force_lossless:true});
     this.key=true;this.wakeReady();continue;
    }
   }
   let encoded;const bitrate=this.areaRate?areaBitrate(this.rate.bitrate,sample.raw?.width??sample.width,sample.raw?.height??sample.height):this.rate.bitrate;
   const encodeStart=this.now();
   try{encoded=rowMode?await this.encoder.encodeStripes({...sample.raw,motion:true},bitrate,reset,this.codec):await this.encoder.encode(sample.raw?{...sample.raw,motion:true}:sample.data_base64,bitrate,key,this.codec,sample[displayMaskRegions]??[],sample.crop?{crop:sample.crop}:{});}
   // MP-11: an overlapping exact encode (busy) or one refused protected frame
   // skips this sample; the next one starts an independent reference chain.
   catch(error){if(!error?.busy&&!error?.refused)throw error;this.keyed(error.busy?'busy':'refused');continue;}
   const encodeEnd=this.now();this.lastEncodedAt=encodeEnd;this.onEncode(Math.max(0,encodeEnd-encodeStart));
   this.timing('motion_encode',at);
   if(encoded.dropped){
    // MP-11: discard every lossy byte, retire its references, and present only
    // this already-protected exact raster. Never freeze a newly masked field.
    this.keyed('protected_drop');
    if(this.closed||!this.valid()||revision!==this.revision)continue;
    let png=sample.data_base64,nativeExact;
    if(sample.raw?.nativeExact){
     const raw=sample.raw;let exact;
     // MP-10: a busy native queue skips this sample; the key stays requested.
     try{exact=await raw.nativeExact({encoder:this.encoder.nativeSession,regions:raw[displayMaskRegions]??[],patch:false});}catch(error){if(!error?.busy)throw error;continue;}
     if(this.closed||!this.valid()||revision!==this.revision)continue;
     png=exact.data_base64;
     // MP-08/MP-10/MP-11: the native exact contract includes indexed PNGs
     // and prepared repair tiles; never send it through the RGBA-only decoder.
     nativeExact={...exact,refinement_serial:sample.serial};
    }else if(sample.raw){
     const raw=sample.raw,pixels=Buffer.from(raw.pixels);
     for(let i=0;i<pixels.length;i+=4){const blue=pixels[i];pixels[i]=pixels[i+2];pixels[i+2]=blue;pixels[i+3]=255;}
     png=encodePng(raw.width,raw.height,pixels);
    }
    this.timing('protected_codec_drop',performance.timeOrigin+this.now());
    const {raw,...protectedSample}=sample;
    // MP-11: exact fallback uses the bounded PNG budget. The smaller video
    // packet budget must not prevent a safe Retina raster from settling.
    if(png.length+this.frames.reduce((n,f)=>n+frameBytes(f),0)>4*1024*1024){this.invalidate(false);throw Error('MP-11: protected fallback exceeds bounded queue');}
    this.frames.push({...protectedSample,...nativeExact,data_base64:png,motion:false,force_lossless:true});this.wakeReady();
    continue;
   }
   if(this.encoder.hardwareFallback)this.timing('motion_hardware_fallback',performance.timeOrigin+this.now());
   if(['vaapi','v4l2m2m','x264','openh264','vp8','vp9','webcodecs'].includes(this.encoder.backend))this.timing('motion_backend_'+this.encoder.backend,performance.timeOrigin+this.now());
   if([1,2,4].includes(this.encoder.workers))this.timing('motion_workers_'+this.encoder.workers,performance.timeOrigin+this.now());
   if(encoded.packet)this.timing('motion_packet_native',performance.timeOrigin+this.now());
   if(encoded.reduced)this.timing('motion_reduced_contention',performance.timeOrigin+this.now());
   if(['libyuv','swscale'].includes(this.encoder.converter))this.timing('motion_converter_'+this.encoder.converter,performance.timeOrigin+this.now());
   if(this.closed||!this.valid()){this.encoder.discard?.(encoded);return;}
   if(encoded.stripes?.length===0)continue;
   if(revision!==this.revision){this.encoder.discard?.(encoded);if(encoded.stripes&&!this.key)for(const row of encoded.stripes)this.resetRows.add(row.row);else this.keyed('stale_revision');continue;}
   if(this.frames.length>=this.maxFrames()||this.frames.reduce((n,f)=>n+frameBytes(f),(JSON.stringify(encoded).length+(encoded.packet?.length??0)))>1024*1024){this.encoder.discard?.(encoded);this.invalidate(true,'queue_bound');continue;}
   this.frames.push({...sample,encoded,encode_started_ms:at,encoded_ms:performance.timeOrigin+this.now()});this.wakeReady();
   }finally{this.activeKey=false;this.activeDocumentId=null;sample.raw?.release?.()}
  }
 }
 // MP-08/MP-10: native x264 and WebCodecs sessions retune their rate live (no forced IDR);
 // other encoders restart their reference chain on a rate change.
 feedback(lag){if(this.rate.feedback(lag)&&!this.native&&!this.encoder?.liveRateControl)this.keyed('rate');}
 // MP-08/MP-10: the queue is bounded (two frames) and the client ACK gate
 // bounds delivery, so queued deltas are never dropped (Selkies keeps every
 // encoded frame of a live chain; a drop would force an IDR and a rate cut).
 take(){
  if(this.failure)throw this.failure;
  const frame=this.frames.shift()??null;this.pump();return frame;
 }
 get independentFrameReady(){const frame=this.frames[0];return Boolean(frame?.force_lossless||frame?.encoded?.key||frame?.encoded?.stripes?.length===8&&frame.encoded.stripes.every(row=>row.key));}
 // `after`: the source serial an exact frame just showed. Work encoded from that raster or a newer one cannot regress
 // it and keeps its reference chain (retiring an in-flight encode costs a key: one per repair on a settling page).
 retireUnsent(after,cause='retired'){
  if(Number.isSafeInteger(after)&&[...this.frames.map(frame=>frame.serial),this.active?this.activeSerial:after,this.pending?.serial??after].every(serial=>serial>=after))return;
  if(this.frames.length||this.active||this.pending)this.invalidateRows(false,cause);
 }
 // Video queued or encoding: retiring it costs a key.
 get holdsVideo(){return Boolean(this.frames.length||this.active);}
 releasePending(){this.pending?.raw?.release?.();this.later?.raw?.release?.();this.pending=this.later=null;}
 // Drop only an unencoded pending raw sample without advancing or resetting the encoder reference chain.
 dropPending(){this.releasePending();this.lastSerial=Math.max(this.lastSerial,this.source.sample()?.serial??-1);}
 invalidateRows(reoffer=true,cause){if(!this.rowMode||this.frames.some(frame=>!frame.encoded?.stripes))return this.invalidate(reoffer,cause);for(const frame of this.frames)for(const row of frame.encoded.stripes)this.resetRows.add(row.row);this.revision++;for(const frame of this.frames)this.encoder.discard?.(frame.encoded);this.frames=[];this.releasePending();if(reoffer){this.lastSerial=-1;if(!this.closed)this.offer(this.source.sample())}else this.lastSerial=Math.max(this.lastSerial,this.source.sample()?.serial??-1);}
 invalidate(reoffer=true,cause='invalidated'){this.revision++;this.keyed(cause);for(const frame of this.frames)this.encoder.discard?.(frame.encoded);this.frames=[];this.releasePending();if(reoffer){this.lastSerial=-1;const sample=!this.closed&&this.valid()?this.source.sample():null;if(sample)this.offer(sample);else this.wakeReady();}else{this.lastSerial=Math.max(this.lastSerial,this.source.sample()?.serial??-1);this.wakeReady();}}
 // Diagnostics: the first reason a key was asked for since the last one shipped (display_key timing label).
 keyed(cause){this.key=true;this.keyCause??=cause;}
 close(){if(this.closing)return this.closing;this.closed=true;clearTimeout(this.paceTimer);this.paceTimer=null;this.wakeReady();this.off?.();this.offFence?.();this.invalidate(false);return this.closing=(async()=>{await this.active;})();}
}

// MD-DISPLAY-02/04: credit pressure, not a bandwidth estimator. Never exceed
// the negotiated ceiling; sustained backlog lowers motion bitrate only.
export class CreditBudget {
 constructor(ceiling,now=()=>performance.now()){this.ceiling=ceiling;this.bitrate=ceiling;this.floor=Math.min(ceiling,500000);this.now=now;this.changedAt=now();this.pressureAt=null;this.clearAt=null;}
 feedback(lag){
  const now=this.now();if(!Number.isSafeInteger(lag)||lag<0||lag>8)return false;
  // MP-08/MP-10: up to four pipelined credits are ordinary scheduling, not
  // evidence of congestion. Reserve adaptation for a nearly full8-frame window.
  if(lag>=6){this.clearAt=null;this.pressureAt??=now;if(now-this.pressureAt<500||now-this.changedAt<500)return false;this.pressureAt=now;return this.set(Math.max(this.floor,Math.round(this.bitrate*.8)),now)}
  // MP-08/MP-10: +10% per 5 s without pressure (the ACK gate's clean period).
  this.pressureAt=null;if(lag<=1){this.clearAt??=now;if(now-this.clearAt>=5000&&now-this.changedAt>=5000){this.clearAt=now;return this.set(Math.min(this.ceiling,Math.round(this.bitrate*1.1)),now)}}else this.clearAt=null;return false;
 }
 set(value,now){if(value===this.bitrate)return false;this.bitrate=value;this.changedAt=now;return true;}
}
