// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MD-DISPLAY-02/04: flag-gated codec/repair policy over the protected host seam.
import {randomUUID} from 'node:crypto';
import { spawn } from 'node:child_process';
import {unlinkSync,mkdtempSync,openSync,writeSync,ftruncateSync,closeSync,rmdirSync} from 'node:fs';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';
import { decodePng, encodePng, displayMaskRegions, displayNativeMaskSource, displayUnprotected } from './kernel-browser-pixels.mjs';
import {dirtyTiles, nativeDamageTiles} from './kernel-browser-tiles.mjs';
import {PixelWorker} from './kernel-browser-pixel-worker.mjs';
export {dirtyTiles} from './kernel-browser-tiles.mjs';
import { timestamp } from './kernel-browser-timing.mjs';
import { areaBitrate } from './kernel-browser-motion.mjs';
import { cpuContention } from './kernel-browser-contention.mjs';
import { discardPacket } from './kernel-browser-native-worker.mjs';

// MP-08/MP-10: protocol 466 binary frame: JSON header without payload strings
// plus raw payload bytes, then the relay's base64 ciphertext and envelope.
const egressLimit = 1024 * 1024;
export const egressBytes = (packet, binary = false) => {
  let raw = packet.native_packet?.length ?? 0;
  const header = JSON.stringify(packet, (key, value) => {
    if (key === 'data_base64') { raw += Math.ceil(value.length * 3 / 4); return undefined; }
    return key === 'native_packet' ? undefined : value;
  });
  return Math.ceil((8 + Buffer.byteLength(header) + raw) * (binary ? 1 : 4 / 3)) + 1024;
};
const packetName = packet => process.env.CHARIOX_BROWSER_DISPLAY_PACKET_ROOT && /^[a-f0-9]{32}\.json$/.test(packet?.name) &&
  Number.isSafeInteger(packet.length) && packet.length >= 1 && packet.length <= 1024 * 1024;
// L3 stage 2b: a returned frame's private lease offer; the credit reply carries the grant.
export const directLease=Symbol('directLease');
export function safeChildPid(child) {
  if (!Number.isSafeInteger(child?.pid) || child.pid <= 1) throw new Error('MD-DISPLAY: unsafe child PID');
  return child.pid;
}
// MP-08/MP-10/MP-11: each owned helper gets EOF, then TERM, then KILL.
// Exit events avoid charging the grace period after a child has already exited.
export async function closeDisplayChild(child, graceMs = 500) {
  if (!child || child.pid === undefined) return;
  safeChildPid(child);
  const exited = () => child.exitCode !== null || child.signalCode !== null;
  const wait = ms => exited() ? Promise.resolve() : new Promise(resolve => {
    const done = () => { clearTimeout(timer); child.removeListener('exit', done); resolve(); };
    const timer = setTimeout(done, ms);
    child.once('exit', done);
  });
  if (exited()) return;
  child.stdin.end();
  await wait(graceMs);
  if (exited()) return;
  child.kill('SIGTERM');
  await wait(graceMs);
  if (exited()) return;
  child.kill('SIGKILL');
  await wait(2000);
  if (!exited()) throw new Error('MD-DISPLAY: owned helper did not exit after SIGKILL');
}
export class PortableEncoder {
  constructor() { this.child = null; this.pending = null; this.failure = null; this.packets=new Set();this.nativeSession=randomUUID(); }
  // R1 (agreed with webperf-r19 11-22): options.crop {x,y,width,height} in device pixels: an encoded image (a region of a
  // display-less browser's Tab screencast) is cropped in the child right after decoding; the raw frame shape is unchanged.
  async encode(png, bitrate, reset = false, codec = 'vp09.00.10.08', regions = [], {crop} = {}) {
    if(png?.nativeEncode&&codec==='avc1.420033')return this.nativeEncode(png,bitrate,reset,false);
    return typeof png==='object' ? this.exchange({raw:png,bitrate,reset,codec}) : this.exchange({png,bitrate,reset,codec,protected_regions:regions,...(crop?{crop}:{})});
  }
  async encodeStripes(raw,bitrate,reset=false,codec='avc1.420033'){
    if(raw.nativeEncode&&codec==='avc1.420033')return this.nativeEncode(raw,bitrate,reset,true);
    return this.exchange({raw,bitrate,reset,codec,operation:'stripes'});
  }
    async nativeEncode(raw,bitrate,reset,stripes,rekeyed=false){
      this.nativeRetire=raw.nativeRetire;
      // MP-08/MP-10: dense whole-frame motion reduces resolution only under
      // measured CPU contention; native DPR2 stays sharp otherwise.
      const reduced=!stripes&&!raw[displayMaskRegions]?.length&&cpuContention.engaged();
      const unprotected=raw[displayUnprotected]===true&&!raw[displayMaskRegions]?.length;
      this.nativeRetireState=raw.nativeRetireState;
      // L3 (AUDIT2 §4): use the worker's auto-encoded packet only after this
      // frame's fence proved it unprotected, under the current generation,
      // when no key is needed; otherwise retire the record and encode a key.
      const record=raw.nativeAutoCurrent?.(),mine=raw.auto&&record?.encoder===this.nativeSession&&record.generation===raw.auto.generation;
      const auto=mine?raw.auto.take():null;let reply,fromAuto=false;
      if(auto){
        if(!stripes&&reset===false&&unprotected){const {generation,value}=await auto;if(generation===raw.auto.generation&&value.busy!==true){reply=value;fromAuto=true;this.timing?.('native_auto_encode',performance.timeOrigin+performance.now());}}
        else{raw.nativeRetireState(this.nativeSession);auto.then(({value})=>discardPacket(value.packet),()=>{});reset=true;this.keyCause='auto_retired';this.timing?.('native_auto_retired',performance.timeOrigin+performance.now());}
      }
      reply??=await raw.nativeEncode({encoder:this.nativeSession,bitrate,reset,...(!stripes?{stripes:false}:{}),...(reduced?{reduced:true}:{}),regions:raw[displayMaskRegions]??[],...(unprotected?{unprotected:true}:{})});
      if(!['native-openh264','native-x264','native-vaapi','native-v4l2m2m'].includes(reply.backend)||!Array.isArray(reply.stripes)&&reply.dropped!==true)throw Error('MP-11: native codec reply');
      this.backend=reply.backend.slice('native-'.length);this.hardwareFallback=reply.hardware_fallback===true;this.converter='libyuv';this.workers=1;
      if(this.hardwareFallback&&typeof reply.hardware_diagnostic==='string'&&reply.hardware_diagnostic.length<=4096&&reply.hardware_diagnostic!==this.hardwareDiagnostic){this.hardwareDiagnostic=reply.hardware_diagnostic;this.timing?.hardware?.(reply.hardware_diagnostic);}
      if(reply.dropped)return {dropped:true};
      if(reply.stripes.length>8||reply.stripes.some(r=>Object.hasOwn(r,'data_base64')))throw Error('MP-11: native row headers');
      if(reply.packet){
        if(!process.env.CHARIOX_BROWSER_DISPLAY_PACKET_ROOT||!/^[a-f0-9]{32}\.json$/.test(reply.packet.name)||!Number.isSafeInteger(reply.packet.length)||reply.packet.length<1||reply.packet.length>1024*1024)throw Error('MP-11: native packet bounds');
        this.packets.add(reply.packet.name);
      }else if(reply.stripes.length)throw Error('MP-11: native packet missing');
      if(!stripes&&reply.stripes.length){if(reply.stripes.length!==1||reply.stripes[0].row!==0||reply.stripes[0].y!==0||reply.stripes[0].height!==raw.height||reply.whole!==true)throw Error('MP-11: native whole frame');
        // L3: a delta must follow the last packet this encoder returned; an
        // encode nobody received in between skips this sample for a key.
        const row=reply.stripes[0];
        if(!row.key&&row.reference_sequence!==this.chainSequence){discardPacket(reply.packet);this.packets.delete(reply.packet.name);this.chainSequence=undefined;this.keyCause='chain_gap';this.timing?.('native_chain_gap',performance.timeOrigin+performance.now());
          // Skipping the sample would hold its pixels until the next damage (a typed glyph after a quiet moment): encode this readback again as a key under a retired record.
          if(!rekeyed){raw.nativeRetireState?.(this.nativeSession);return this.nativeEncode(raw,bitrate,true,stripes,true);}
          throw Object.assign(Error('MD-DISPLAY: native chain gap'),{busy:true});}
        this.chainSequence=row.sequence;
        // The worker reads the wall clock; performance.now() stands still while a phone sleeps, and every record would come expired.
        if(unprotected&&raw.nativeArm&&!this.aheadPaused?.()){const now=Date.now();if(fromAuto||!record||record.encoder!==this.nativeSession||record.bitrate!==bitrate||record.reduced!==reduced||record.until_ms-now<125)raw.nativeArm({encoder:this.nativeSession,bitrate,reduced,until_ms:now+250});}this.nativeRevision=reply.revision;return {key:reply.stripes[0].key,packet:reply.packet,...(fromAuto&&unprotected&&raw.nativeGrant?{lease:this.leaseOffer(raw,row.sequence,bitrate,reduced)}:{}),native_revision:reply.revision,native_deliver:raw.nativeDelivered,reduced:reply.reduced===true};}
      this.nativeRevision=reply.revision;return {stripes:reply.stripes,native_revision:reply.revision,native_deliver:raw.nativeDelivered,...(reply.packet?{packet:reply.packet}:{})};
    }
  async hash(png) { return this.exchange({png,operation:'fingerprint'}); }
  // Row 401 F2: start the helper ahead of the first frame. Its cold start (process, imports, first decode and crop) cost ~96 ms
  // of a region's first key frame after every (re)subscribe; a frame sent meanwhile waits for it rather than being refused busy.
  warm() {
    if(this.child||this.failure)return Promise.resolve();
    return this.warming??=this.exchange({operation:'warm'}).then(()=>{},()=>{}).finally(()=>{this.warming=null;});
  }
  async exchange(request) {
    if(this.warming&&request.operation!=='warm')await this.warming;
    if(request.raw)request={...request,protected_regions:request.raw[displayMaskRegions]??[]};
    if (this.failure) throw this.failure;
    if (!this.child) {
      const child = spawn(process.env.CHARIOX_BROWSER_DISPLAY_PYTHON || 'python3',
        ['-u', fileURLToPath(new URL('./kernel-browser-encoder.py', import.meta.url))],
        { stdio: ['pipe', 'pipe', 'ignore'] });
      this.child = child;
      const fail = () => {
        if (this.closing) return;
        this.unavailable = true;
        this.failure = new Error('MD-DISPLAY: portable encoder unavailable');
        this.pending?.reject(this.failure); this.pending = null;
      };
      child.on('error', fail); child.stdin.on('error', fail); child.on('exit', fail);
      let received = 0;
      child.stdout.on('data', bytes => { received += bytes.length; if (received > 6 * 1024 * 1024) fail(); });
      createInterface({ input: child.stdout }).on('line', line => {
        received = 0;
        try {
          const reply = JSON.parse(line);
          // MP-08/MP-10: helper diagnostics stay private, never in a frame.
          if(process.env.CHARIOX_BROWSER_DISPLAY_TIMING==='1'&&Array.isArray(reply.timings)&&reply.timings.length<=64){
            const stages=new Set(['codec_input_guard','codec_row_copy_hash','codec_row_init','codec_convert','codec_encode','codec_output_guard','codec_base64','codec_packetize']);
            const spans=reply.timings.filter(span=>Array.isArray(span)&&span.length===3&&stages.has(span[0])&&Number.isFinite(span[1])&&Number.isFinite(span[2])&&span[2]>=span[1]);
            if(this.timing?.batch)this.timing.batch(spans);else for(const span of spans)this.timing?.(...span);
          }
          // MP-11: a refused protected frame fails that request only; the
          // helper starts a fresh codec, and the caller retires its references.
          if(reply.error){const pending=this.pending;this.pending=null;return pending?.reject(Object.assign(Error('MD-DISPLAY: protected frame encode refused'),{refused:true}));}
          if(reply.dropped===true){
            this.backend=({libx264:'x264',libopenh264:'openh264',libvpx:'vp8'})[reply.backend]??reply.backend;
            this.converter=['libyuv','swscale'].includes(reply.converter)?reply.converter:null;
            this.pending?.resolve({dropped:true});this.pending=null;return;
          }
          if(this.pending?.stripes){
            if(!Array.isArray(reply.stripes)||reply.stripes.length>8)return fail();
            this.workers=reply.workers;this.backend=({libx264:'x264',libopenh264:'openh264',libvpx:'vp8'})[reply.backend];this.converter=['libyuv','swscale'].includes(reply.converter)?reply.converter:null;if(reply.packet){
              if(!process.env.CHARIOX_BROWSER_DISPLAY_PACKET_ROOT||!/^[a-f0-9]{32}\.json$/.test(reply.packet.name)||!Number.isSafeInteger(reply.packet.length)||reply.packet.length<1||reply.packet.length>1024*1024||reply.stripes.some(r=>Object.hasOwn(r,'data_base64')))return fail();
              this.packets.add(reply.packet.name);
            }
            this.pending.resolve({stripes:reply.stripes,...(reply.packet?{packet:reply.packet}:{})});
          }else if(this.pending?.warm){
            this.pending.resolve(reply.warm===true);
          }else if(this.pending?.hash){
            if(!/^[a-f0-9]{64}$/.test(reply.signature)||!Number.isInteger(reply.width)||!Number.isInteger(reply.height)||reply.width<1||reply.height<1||reply.width>2560||reply.height>2560||reply.width*reply.height>2560*1600)return fail();
            this.pending.resolve(reply);
          }else{
            if(typeof reply.data_base64!=='string'||reply.data_base64.length>4*1024*1024)return fail();
            this.backend=['vaapi','x264','openh264','vp8','vp9'].includes(reply.backend)?reply.backend:null;
            this.converter=null;
            this.pending?.resolve({data_base64:reply.data_base64,key:reply.key});
          }
          this.pending=null;
        } catch { fail(); }
      });
    }
    if (this.pending) throw Object.assign(new Error('MD-DISPLAY: encoder busy'),{busy:true});
    try {
      return await new Promise((resolve, reject) => {
        let pending;
        const finish = (fn, arg) => {
          clearTimeout(timer);
          if (this.pending === pending) this.pending = null;
          fn(arg);
        };
        const timer = setTimeout(() => finish(reject, new Error('MD-DISPLAY: encode timeout')), 10_000);
        pending = { stripes:request.operation==='stripes',hash:request.operation==='fingerprint',warm:request.operation==='warm', resolve: value => finish(resolve, value), reject: error => finish(reject, error) };
        this.pending = pending;
        try {
          if(request.raw?.[displayNativeMaskSource]){
            // MP-08/MP-10/MP-11: lease held by MotionEncoder until the native
            // helper finishes. No unmasked bytes enter a codec or packet file.
            this.child.stdin.write(JSON.stringify({...request,raw:{...request.raw,shared:request.raw[displayNativeMaskSource],mask_shared:true}})+'\n');
          }else if(request.raw?.shared){this.child.stdin.write(JSON.stringify(request)+'\n')}else if(request.raw){
            const {pixels,...raw}=request.raw,root=process.env.CHARIOX_BROWSER_DISPLAY_PACKET_ROOT;
            if(root){
              // MP-08/MP-10/MP-11: one private immutable request snapshot, not
              // an unmasked capture lease. The helper closes its mmap before
              // replying; only then can the next exchange overwrite this file.
              const at=timestamp();
              if(!Buffer.isBuffer(pixels)||pixels.length!==raw.length||pixels.length>2560*2816*4)throw Error('MP-11: encoder raster bound');
              if(!this.raster){
                const directory=mkdtempSync(path.join(root,'encoder-')),file=path.join(directory,'raster');
                this.raster={directory,file,fd:openSync(file,'wx',0o600)};
              }
              let offset=0;while(offset<pixels.length){const written=writeSync(this.raster.fd,pixels,offset,pixels.length-offset,offset);if(written<=0)throw Error('MP-11: encoder raster write');offset+=written;}
              ftruncateSync(this.raster.fd,pixels.length);
              this.timing?.('encoder_raster_handoff',at);
              this.child.stdin.write(JSON.stringify({...request,raw:{...raw,shared:{path:this.raster.file,length:pixels.length}}})+'\n');
            }else{this.child.stdin.write(JSON.stringify({...request,raw})+'\n');this.child.stdin.write(pixels)}
          }else this.child.stdin.write(JSON.stringify(request) + '\n');
        } catch (error) {
          finish(reject, error);
        }
      });
    } catch (error) { if(!error?.refused)await this.close(); throw error; }
  }
  // MP-08/MP-10/MP-11: native scroll residual packets share this owner set.
  adoptPacket(packet){if(!packetName(packet))throw Error('MP-11: native packet bounds');this.packets.add(packet.name);}
  discard(encoded){
    const name=encoded?.packet?.name;
    if(name&&this.packets.delete(name)){
      this.chainSequence=undefined;
      try{unlinkSync(path.join(process.env.CHARIOX_BROWSER_DISPLAY_PACKET_ROOT,name))}catch(error){if(error.code!=='ENOENT')throw error}
    }
  }
  // MP-11: forget the native reference chain and its delivery certificates.
  // L3: the worker may send the frames after this one itself, under the same
  // record; renewals keep that record alive only while it stays current.
  leaseOffer(raw,chain,bitrate,reduced){
    const generation=raw.auto.generation,encoder=this.nativeSession;
    return {generation,chain,grant:lease=>raw.nativeGrant(lease),
      current:()=>raw.nativeAutoCurrent?.()?.generation===generation&&raw.nativeUntargeted?.()===true,
      renew:()=>raw.nativeArm({encoder,bitrate,reduced,until_ms:Date.now()+250})};
  }
  retire(){this.nativeRetireState?.(this.nativeSession);this.chainSequence=undefined;this.nativeRetire?.(this.nativeSession);this.nativeRevision=undefined;this.nativeDeliveredRevision=undefined;}
  handedOff(encoded){if(encoded?.packet)this.packets.delete(encoded.packet.name);if(Number.isSafeInteger(encoded?.native_revision)){encoded.native_deliver?.(this.nativeSession,encoded.native_revision);this.nativeDeliveredRevision=encoded.native_revision;}}
  close() {
    return this.closing ??= (async () => {
      this.failure ??= new Error('MD-DISPLAY: portable encoder closed');
      // A pending encode keeps its raster lease until the reply or child exit.
      try{this.nativeRetireState?.(this.nativeSession);this.nativeRetire?.(this.nativeSession);this.nativeRetire=null;await this.closeChild()}finally{
        const pending=this.pending;this.pending=null;pending?.reject(this.failure);
        if(this.raster){const {fd,file,directory}=this.raster;this.raster=null;closeSync(fd);unlinkSync(file);rmdirSync(directory);}
      }
    })();
  }
  async closeChild() {
    const child = this.child; this.child = null;
    await closeDisplayChild(child);
    // An in-flight helper can publish a packet while draining its final request.
    for(const name of [...this.packets])this.discard({packet:{name}});
  }
}

export { losslessRegion } from './kernel-browser-pixels.mjs';

export const exactPatchLimit=bitrate=>Math.floor(Math.min(192_000,Math.max(24_000,bitrate/8*.5*.75-4096)));

const LEASE_GAP_MS = 110, LEASE_STREAK = 12;
// Row 1448: upkeep of a parked Tab display's copy at the viewer (requestStandby).
// Row 1448: how long a switch to video waits for the page's change before it sends the unchanged picture after all.
const STANDBY_SKIPPED_MS = 100;
const STANDBY_DELAY_MS = 150, STANDBY_INTERVAL_MS = 1000, STANDBY_LIMIT_MS = 1000, STANDBY_ARMED_MS = 400, STANDBY_CATCH_UP = 5, STANDBY_CHANGED = 2;
// A picture this small only confirms what the viewer has.
const STANDBY_CURRENT_BYTES = 3000;
export class DisplayStream {
  // L3 stage 2b: a lease takes Node off the frame path, but its end costs a key frame
  // (adoptLease invalidates the codec chain). It is offered only to sustained motion
  // (video, canvas, a long scroll): `leaseStreak` consecutive frames at most LEASE_GAP_MS apart.
  constructor(binding, { encoder = new PortableEncoder(), now = () => performance.now(), wait = delay, timing = () => {}, leases = true, leaseStreak = LEASE_STREAK } = {}) {
    this.leaseStreak = leaseStreak;this.streak = 0;this.streakAt = -Infinity;
    this.leases = leases;
    this.pixels=new PixelWorker();Object.assign(this, binding); this.encoder = encoder; this.now = now; this.wait = wait;
    this.sequence = 0; this.previous = null; this.exact = false; this.repair = null;this.repairSerial=null;
    this.refillAt = now(); this.tokens = 0;
    this.expires = Date.now() + 60_000;
    this.timing = timing;
    this.encoder.timing = timing;
    this.encoder.aheadPaused = () => this.parked;
  }
  canPatchNative(sample) {
    // Row 341 (A): page-density patches never land on a viewer-density canvas; the next video frame restores it.
    if((this.previousDensity??this.device_scale_factor)!==this.device_scale_factor)return false;
    if(!this.previous||this.repair)return false;
    const raw=sample.raw;
    const committed=this.exact?(this.compositorCommittedSerial??this.compositorSerial):this.compositorSerial;
    if(raw?.nativeExact&&sample.serial===committed+1&&
       this.compositorMasks===JSON.stringify(raw[displayMaskRegions]??[])&&nativeDamageTiles(raw,true,true)!==null)return true;
    return (Number.isSafeInteger(raw?.base_serial)?this.exact&&raw.base_serial===committed:sample.serial===committed+1)&&nativeDamageTiles(raw,true)!==null;
  }
  discardSource(source){this.encoder.discard?.(source.encoded);if(source.native_packet)this.encoder.discard?.({packet:source.native_packet});}
  // MP-08/MP-10: lossless scroll needs a complete exact unprotected canvas
  // and residuals within the budget below; everything else stays video. A
  // capture plan against the previous readback is used when that readback
  // was delivered; otherwise the worker plans against its committed canvas.
  shiftKind(sample) {
    const raw=sample?.raw;
    if(!this.shiftCandidate(sample))return null;
    return sample.serial===(this.compositorCommittedSerial??this.compositorSerial)+1&&raw.shift_adjacent?'adjacent':'overlay';
  }
  // The motion encoder skips candidates before their credit; a refused plan
  // holds lossless frames until exactness returns (see shiftHold).
  shiftCandidate(sample) {
    if((this.previousDensity??this.device_scale_factor)!==this.device_scale_factor)return false;
    const raw=sample?.raw;
    if(!this.previous||this.repair||!this.exact||this.shiftHold||!raw?.nativeExact||raw[displayMaskRegions]?.length||this.compositorMasks!=='[]'||!(sample.serial>this.compositorSerial))return false;
    // A protection refresh readback past an undelivered change gets a static
    // plan against the committed canvas (bounded by the worker to a quarter frame).
    return this.shiftFits(raw.shift_adjacent,raw)||(raw.identical===true&&sample.serial>this.compositorSerial+1);
  }
  // Lossless residuals keep the canvas exact, so a single large one is
  // allowed (a quarter of the frame / a quarter second of link). Sustained
  // residuals above 90% of the link or 2.5 frames of pixels per second
  // (encode CPU), e.g. repeated wheel jumps or photos, use video.
  shiftFits(plan,raw) {
    const pixels=raw.width*raw.height;
    if(!plan||!Number.isSafeInteger(plan.dirty_pixels)||plan.dirty_pixels<0||plan.dirty_pixels>pixels)return false;
    // Wire bytes per residual pixel include WebP, frame header and the relay's base64.
    const estimate=plan.dirty_pixels*(this.shiftBytesPerPixel??(this.relay_binary ? .225 : .3)),link=this.bitrate/8,[bytes,area]=this.shiftRate();
    return plan.dirty_pixels<=pixels/4&&estimate<=link*.25&&bytes+estimate<=link*.9&&area+plan.dirty_pixels<=pixels*2.5;
  }
  // Cheaper WebP effort while residual traffic stays under half the link.
  shiftEffort(){return this.shiftRate()[0]>this.bitrate/8/2?50:0;}
  // Lossless residual bytes and pixels over roughly the last second.
  shiftRate(bytes=0,area=0){
    const now=this.now(),decay=Math.exp(-Math.max(0,now-(this.shiftAt??now))/1000);this.shiftAt=now;
    this.shiftBytes=(this.shiftBytes??0)*decay+bytes;this.shiftArea=(this.shiftArea??0)*decay+area;
    return [this.shiftBytes,this.shiftArea];
  }
  acceptsCredit(after) { return Number.isSafeInteger(after) && after >= Math.max(0,this.sequence-8) && after <= this.sequence; }
  resetForDelivery() {
    const prepared=this.resumed&&this.producer?.independentFrameReady;
    this.resumed=false;if(!prepared)this.invalidate(true,'resume');
  }
  // MP-11: every per-frame check of a leased frame becomes this retire; the
  // record is renewed only while the frame's synchronous binding still holds.
  renewLease(offer,currentBinding){
    clearInterval(this.leaseTimer);
    let checking=false,lastLive=this.now(),lastVerified=this.now();
    this.leaseTimer=setInterval(()=>{
      if(!offer.current()||!currentBinding()){this.endLease();return;}
      const checkRegion=this.regionTarget?.kind==='region'&&this.regionLease?.publishCurrent;
      if(checkRegion&&!checking&&this.now()-lastLive>=200){
        checking=true;lastLive=this.now();
        void Promise.resolve(this.regionLease.publishCurrent()).then(ok=>{checking=false;if(ok){lastVerified=this.now();}else if(this.leased){this.endLease();}},()=>{checking=false;if(this.leased)this.endLease();});
      }
      if(checkRegion&&this.now()-lastVerified>=400){this.endLease();return;}
      offer.renew();
      // Its frames bypass Node, so no credit renews the display itself: the kernel holds a lease only while a viewer
      // acknowledges it, and the display lasts as long as that and 60 s more.
      this.lastCreditAt=Date.now();this.expires=this.lastCreditAt+60_000;
    },100);
    this.leaseTimer.unref?.();
  }
  // L3: a credit reaching Node ends any lease; the kernel sent up to afterSequence.
  // Returns how many frames the worker sent under it.
  adoptLease(afterSequence){
    if(!this.leased)return 0;
    this.endLease();this.leased=false;this.streak=0;
    if(!Number.isSafeInteger(afterSequence)||afterSequence<=this.sequence)return 0;
    const frames=afterSequence-this.sequence;this.sequence=afterSequence;
    if(!this.producer?.holdsVideo)this.regionSource?.dropStale?.();
    // Keep the continuous H.264 reference chain across a clean direct-lease end on an unprotected Tab display;
    // worker.rs automatically forces an IDR if any leased frame was discarded or stalled.
    if(this.tabDisplay&&this.dependencies&&this.previous&&this.compositorMasks==='[]'&&this.producer){
      if(Number.isSafeInteger(this.encoder?.chainSequence))this.encoder.chainSequence+=frames;
      this.keyReason=undefined;
      this.refiner?.invalidate();
      this.exact=false;this.deliveredExact=null;this.compositorSerial=null;this.compositorCommittedSerial=null;this.repair=null;this.repairSerial=null;
    }else this.invalidate(true,'lease');
    return frames;
  }
  endLease(){if(this.leased||this.leaseTimer)this.keyReason='lease_end';clearInterval(this.leaseTimer);this.leaseTimer=null;this.encoder?.nativeRetireState?.(this.encoder.nativeSession);}
  // `reencode` false: the frame in hand is itself an independent key, so the producer's chain already restarts with it.
  // `reason` labels the key this forces (frame_out timing).
  invalidate(reencode=true,reason='invalidated') { if(this.leased||this.leaseTimer)this.endLease();this.motionActive=false;this.shiftHold=false;this.compositorSerial=null;this.compositorCommittedSerial=null;this.previous = null; this.exact = false; this.deliveredExact = null; this.repair = null;this.repairSerial=null; this.capture?.invalidate();this.refiner?.invalidate();if(reencode){this.producer?.invalidate();this.keyReason=reason;} this.producer?.wakeReady?.(); }
  async frame(source, documentId, afterSequence, validate = async () => true, currentBinding = () => true, leaseCurrent = currentBinding) {
    const codec={};
    const epoch=this.deliveryEpoch??0;
    const active=()=>!this.suspended&&(this.deliveryEpoch??0)===epoch;
    try{return await this.buildFrame(source,documentId,afterSequence,async()=>active()&&await validate(),()=>active()&&currentBinding(),codec,()=>active()&&leaseCurrent())}
    // MP-11: a taken or fresh codec packet advanced the reference chain that
    // the client never receives; the next video frame must be independent.
    catch(error){if(source.encoded||codec.used)this.invalidate(true,'error');this.discardSource(source);throw error}
  }
  async buildFrame(source, documentId, afterSequence, validate, currentBinding, codec, leaseCurrent = currentBinding) {
    let at = timestamp();
    this.adoptLease(afterSequence);
    const current = source.motion || source.native_tiles || source.native_exact ? {width:source.width,height:source.height,signature:source.data_base64,pixels:null}
      : source.pixels ?? await this.pixels.run('decode',{data:source.data_base64,scale:source.viewer_density??this.device_scale_factor});
    // Row 341 (A): a still at the viewer's density (above the page's) ships as one PNG at that density.
    const density=source.viewer_density??this.device_scale_factor;
    this.timing('png_decode', at); at = timestamp();
    // Already-admitted 419 credits may lag the delivered sequence. Eight
    // frames is the hard recovery window; clients still validate every base.
    // An unprotected Tab display keeps its continuous H.264 reference chain across same-geometry documents.
    const tabContinuity = Boolean(this.tabDisplay && this.dependencies && this.previous && this.compositorMasks === '[]' && source.motion && !(source[displayMaskRegions]?.length) && current.width === this.previous.width && current.height === this.previous.height);
    const bound = (documentId === this.document_id || tabContinuity) && this.acceptsCredit(afterSequence);
    // MP-11: tile-only native work belongs to an existing compositor base.
    // Its serial is a scheduling hint and can never become a full PNG.
    if(source.native_repair&&(!bound||!this.previous)){this.invalidate(true,'repair_unbound');return null;}
    // Row 341 (A): page-density repair tiles never land on a canvas at another density (a delivered viewer-density still).
    // An independent frame restores the page density first.
    if(source.native_repair&&(this.previousDensity??this.device_scale_factor)!==this.device_scale_factor){this.invalidate(true,'repair_density');return null;}
    if (source.native_tiles && !bound) throw Error('MD-DISPLAY: native patch base lost');
    const wasExact = this.exact;
    if (!bound) {
      // Selection can already have taken a delta from the producer. Resetting
      // only future work cannot make that packet independently decodable.
      // A taken key ships: encoding its raster again would send the same IDR twice (every new document's first frame).
      const delta=source.encoded && (source.encoded.stripes ? source.encoded.stripes.length!==8||source.encoded.stripes.some(r=>!r.key) : !source.encoded.key);
      this.invalidate(!source.encoded||delta,documentId!==this.document_id?'document':'credit_lag');
      if (delta) {this.discardSource(source);return null;}
    }
    const same = current.signature ? this.previous?.signature === current.signature : Boolean(this.previous?.pixels && this.previous.pixels.equals(current.pixels));
    // Taken packets have already advanced the persistent codec reference chain.
    // Only suppress duplicates before encoding; every encoded dependency ships.
    if (same && (this.exact || source.motion) && !source.encoded && !source.native_tiles) {
      if (this.exact && !this.repair && source.refinerExact) this.deliveredExact = source.refinerExact;
      return null;
    }
    // Private crop metadata comes only from the protected native capture. The
    // cached frame is cloned unchanged outside it; full verification has no hint.
    const clip = source.dirty_clip;
    const region = clip && { x:clip.x*this.device_scale_factor, y:clip.y*this.device_scale_factor,
      width:clip.width*this.device_scale_factor, height:clip.height*this.device_scale_factor };
    const tiles = this.exact && this.previous?.pixels && !source.motion && !source.native_tiles && (this.previousDensity??this.device_scale_factor)===density ? await this.pixels.run('tiles',{previous:this.previous,current,region}) : [];
    this.timing('compare_tiles', at); at = timestamp();
    const png = () => typeof source.data_base64 === 'function' ? source.data_base64() : source.data_base64;
    const full = () => ({ kind: 'png', data_base64: png() });
    const patch = { kind: 'tiles', base_sequence: this.sequence, tiles };
    // Half a second of negotiated frame budget, including outer base64. One
    // credit remains outstanding; narrow links reduce batch size/cadence.
    const patchLimit = exactPatchLimit(this.bitrate);
    // MP-11: a safe codec fallback can exceed the wire PNG budget. Repair
    // only an admitted base in credited tiles; never bootstrap from a patch.
    const safeFallback = source.force_lossless && bound && this.previous;
    let payload, repair = null, bootstrap = false, offer = null;
    if (source.native_tiles) payload = {kind:'tiles', base_sequence:this.sequence, tiles:source.native_tiles,
      ...(source.moves?{moves:source.moves}:{}),...(source.native_packet?{native_packet:source.native_packet}:{})};
    else if (bound && (same || source.settled_verified || safeFallback) && (!this.exact || !this.previous?.pixels || safeFallback || density!==(this.previousDensity??this.device_scale_factor)) && !source.motion) {
      const exact = source.native_repair?null:full();
      // Row 341 (A): a frame that changes the canvas density ships whole: tiles cannot change the canvas size.
      if (exact&&(density!==this.device_scale_factor||density!==(this.previousDensity??this.device_scale_factor))) payload = exact;
      else if (exact&&JSON.stringify(exact).length <= patchLimit&&(!source.repair_tiles||JSON.stringify(source.repair_tiles).length+128>=JSON.stringify(exact).length)) payload = exact;
      else {
        // A verified capture may supersede the immutable RGB snapshot while
        // repair batches are still queued. Never mark its older tiles exact.
        if(this.repair && (!same || this.repairSerial!==source.refinement_serial))this.repair=null;
        const remaining = this.repair ?? source.repair_tiles ?? await this.pixels.run('tiles',{previous:null,current,all:true});
        const batch = []; let size = 128;
        for (const tile of remaining) {
          const cost = JSON.stringify(tile).length + 1;
          if (batch.length && size + cost > patchLimit) break;
          batch.push(tile); size += cost;
        }
        payload = { kind:'tiles', base_sequence:this.sequence, tiles:batch };
        repair = remaining.slice(batch.length);
      }
    } else if (!source.motion && tiles.length && JSON.stringify(patch).length < Math.min(patchLimit, source.full_size_hint ?? JSON.stringify(full()).length)) payload = patch;
    else if (this.codec === 'png'||source.force_lossless) payload = full();
    else {
      codec.used = true;
      let encoded = source.encoded;
      if (!encoded) {
        try {
          encoded = await this.encoder.encode(png(), this.whole_page ? areaBitrate(this.bitrate, current.width, current.height) : this.bitrate, !this.dependencies || !bound || !this.previous || this.exact || Boolean(this.repair),this.codec,source[displayMaskRegions]??[],source.crop?{crop:source.crop}:{});
        } catch (error) {
          if (error?.busy) {
            // Row 1218: transient BrowserEncoder busy/retry on macOS/no-PyAV must not retire the display stream.
            // Motion frames drop cleanly; PNG captures fall back to lossless full() (bounded by tile bootstrap).
            this.timing('display_key busy', timestamp());
            if (source.motion || !png()) { this.discardSource(source); return null; }
            encoded = { dropped: true };
          } else {
            throw error;
          }
        }
      }
      offer=encoded.lease??null;
      if(encoded.dropped)payload=full();
      else if(encoded.stripes){payload={kind:'stripes',base_sequence:this.sequence,stripes:encoded.stripes,...(encoded.packet?{native_packet:encoded.packet}:{})};}
      else {
      if(!this.dependencies && typeof encoded!=='string' && !encoded.key)throw Error('MD-DISPLAY: unnegotiated dependent frame');
      payload = { kind:'video', codec:this.codec, ...(typeof encoded === 'string' ? {key:true,data_base64:encoded} : encoded.packet ? {key:encoded.key,native_packet:encoded.packet} : encoded) };
      }
    }
    // MP-11: a rejected first codec frame may have no compositor base and
    // its protected PNG may exceed the wire bound. Admit an opaque black PNG
    // first, then repair the SAME protected raster with ordinary tile credits.
    // No lossy pixels or partial canvas can authorize this bootstrap.
    const envelope = payload => ({ ...payload, subscription_id: this.subscription_id, tab_id: this.tab_id,
      generation: source.generation, document_id: documentId, sequence: this.sequence + 1,
      width: source.motion ? (this.css_width??1280)*this.device_scale_factor : current.width, height: source.motion ? (this.css_height??800)*this.device_scale_factor : current.height, css_width: this.css_width??1280, css_height: this.css_height??800,
      device_scale_factor: source.motion ? this.device_scale_factor : density, colour: 'srgb',
      // Row 487: the window epoch input must name; a resize rebind raises it.
      ...(this.resizeRebind === true && this.regionLease ? { binding_sequence: this.regionLease.sequence } : {}),
      // Row 1448: the kernel itself switched this page to video. The viewer may show this picture at once, ahead of the
      // message that ends its page copy.
      ...(this.revealNext === true && payload.kind === 'video' ? { reveal: true } : {}) });
    let packet = envelope(payload);
    if (payload.kind === 'png' && egressBytes(packet,this.relay_binary) > egressLimit) {
      // Existing repair certificates belong to the replaced video canvas,
      // not this new black base. Bootstrap must cover EVERY protected pixel.
      const raster=current.pixels?current:await this.pixels.run('decode',{data:payload.data_base64,scale:this.device_scale_factor});
      const remaining=await this.pixels.run('tiles',{previous:null,current:raster,all:true});
      const black = Buffer.alloc(current.width*current.height*4);
      for(let n=3;n<black.length;n+=4)black[n]=255;
      payload={kind:'png',data_base64:encodePng(current.width,current.height,black)};
      repair=remaining;
      bootstrap=true;
      packet=envelope(payload);
    }
    this.timing('select_encode', at); at = timestamp();
    const bytes = egressBytes(packet,this.relay_binary);
    if (bytes > egressLimit) throw new Error('MD-DISPLAY: packet exceeds bounded egress');
    this.timing('packet_serialize', at); at = timestamp();
    // MD-DISPLAY-02/04: bounded 16 KiB burst accrued while capture/input runs.
    // Account all base64/envelope bytes, including bootstrap and exact repairs.
    this.tokens = Math.min(16 * 1024, this.tokens + Math.max(0, this.now() - this.refillAt) * this.bitrate / 8000);
    // Absolute time, rather than repeated relative slices: a busy event loop
    // can oversleep a timer. Charge those real milliseconds once, never again.
    this.refillAt = this.now();
    // MP-08/MP-10: one input frame borrows at most32KiB. Keep the debt
    // so later input/motion repays it; large repairs never bypass the ceiling.
    const urgent=source.input_triggered===true&&bytes<=32768&&this.tokens>=0;
    // MP-08/MP-10: rate-controlled video is bounded by its encoder and the
    // client ACK gate; native exact patches and lossless scroll frames by
    // their own budgets (patch limit, shiftFits). The ACK pump bounds bulk
    // repairs too; only legacy credits pay this pre-delivery byte delay.
    const video=['video','stripes'].includes(payload.kind)||Boolean(source.native_tiles);
    const unpaced=video||source.push_delivery===true;
    if(source.push_delivery===true&&!currentBinding()){
      if(['video','stripes'].includes(payload.kind))this.invalidate(true,'superseded');
      else{this.capture?.invalidate();this.refiner?.invalidate();this.repair=null;}
      this.discardSource(source);return null;
    }
    const deadline = this.now() + (urgent||unpaced?0:Math.max(0,bytes-this.tokens)*8000/this.bitrate);
    if(deadline<=this.now()&&!video)await this.wait(0);
    while(this.now()<deadline){
      if(!currentBinding()){
        if(['video','stripes'].includes(payload.kind))this.invalidate(true,'superseded');else{this.capture?.invalidate();this.refiner?.invalidate();this.repair=null;}
        this.discardSource(source);return null;
      }
      const before=this.now(),slice=Math.min(deadline-before,8);await this.wait(slice);
      // Deterministic test clocks may not advance; real clocks always do.
      if(this.now()===before)break;
    }
    this.tokens = Math.min(16*1024, this.tokens + Math.max(0,this.now()-this.refillAt)*this.bitrate/8000)-(unpaced?0:bytes);
    this.tokens = Math.max(urgent?-32768:0,this.tokens); this.refillAt = this.now();
    this.timing('pacing', at);
    if (!await validate() || !leaseCurrent()) { if(['video','stripes'].includes(payload.kind))this.invalidate(true,'refused');else{this.capture?.invalidate();this.refiner?.invalidate();this.repair=null;}this.discardSource(source);return null; }
    if(bootstrap){
      this.producer?.retireUnsent(undefined,'bootstrap');this.refiner?.invalidate();
      this.encoder.retire?.();
    }
    this.encoder.handedOff?.(source.encoded);
    if(source.native_packet){
      this.encoder.handedOff?.({packet:source.native_packet});
      const pixels=source.native_tiles.reduce((n,t)=>n+t.width*t.height,0);
      this.shiftRate(bytes,pixels);
      if(pixels>=4096)this.shiftBytesPerPixel=(this.shiftBytesPerPixel??(this.relay_binary ? .225 : .3))*.8+bytes/pixels*.2;
    }
    this.document_id = documentId; this.previous = current; this.previousDensity = density; this.repair = repair?.length ? repair : null;this.repairSerial=source.refinement_serial;
    // A small exact patch can acknowledge input over a lossy video base. It
    // certifies only its damaged pixels; idle native verification still repairs
    // the untouched raster before the whole frame becomes exact.
    this.exact = source.native_tiles ? wasExact : !['video','stripes'].includes(payload.kind) && !this.repair; this.sequence++;
    this.deliveredExact = this.exact && !this.repair ? (source.refinerExact ?? null) : null;
    if(this.exact&&!wasExact)this.shiftHold=false;
    if(packet.reveal===true)this.revealNext=false;
    if(!['video','stripes'].includes(payload.kind))this.producer?.retireUnsent(source.refinement_serial??source.serial,'exact_frame');
    // L3 stage 2b: only a push-delivered whole video frame from the worker's
    // unprotected auto packet, with references on and no repair owed.
    if(payload.kind==='video'){const at=this.now();this.streak=at-this.streakAt<=LEASE_GAP_MS?this.streak+1:1;this.streakAt=at;}
    if(this.leases&&this.streak>=this.leaseStreak&&offer&&payload.kind==='video'&&payload.native_packet&&source.push_delivery===true&&this.dependencies&&!this.repair&&(!this.regionTarget||['visible_page','browser_chrome','browser_window','region'].includes(this.regionTarget.kind))){
      const {key,sequence,native_packet,reveal,...template}=packet;
      packet[directLease]=()=>{
        if(!offer.current()||!leaseCurrent())return null;
        const lease=offer.grant({generation:offer.generation,sequence,chain:offer.chain,template});
        if(lease){this.leased=true;this.renewLease(offer,leaseCurrent);}
        return lease;
      };
    }
    return packet;
  }
  // P1: a parked display sends nothing and its source reads nothing back; the next frame after unparking is independent:
  // the viewer kept no reference it can trust. Two holders park it, each cleared only by its own owner: the viewer
  // painting the DOM mirror (a Tab's next commit clears it) and the kernel pump while nobody watches (`watch`).
  get parked() { return Boolean(this.viewParked || this.watchParked); }
  // Row 1363: a stream also rests while its film lies below the page; it is watched all the same.
  get silent() { return this.parked || Boolean(this.filmResting); }
  rest(resting) { const was = this.silent; this.filmResting = Boolean(resting); this.settle(was); }
  park(parked, watch = false) {
    const was = this.silent, wasParked = this.parked, standby = this.standbyOpen === true, armed = standby && this.standbyArmed();
    this[watch ? 'watchParked' : 'viewParked'] = Boolean(parked);
    if (this.parked) this.film?.end('parked');
    if (watch && parked) this.endStandby(); // nobody watches: nothing is kept current
    this.settle(was, watch, standby, armed);
    if (this.parked !== wasParked) this.onParkChanged?.(this.parked);
  }
  settle(was, watch = false, standby = false, armed = false) {
    if (this.silent === was) return;
    this.standbyOpen = false; this.standbyDueAt = undefined;
    if (this.parked) this.revealNext = false;
    // A parked stream takes single pictures and leaves others out. The worker must not encode one ahead then: the picture
    // after an unused one refers to it, and the switch back to video would need a key.
    if (this.parked) this.encoder?.nativeRetireState?.(this.encoder.nativeSession);
    // Keep the continuous H.264 reference chain across viewer park/unpark on an unprotected Tab display
    // when no encoded frame is discarded (same DPB as the live viewer VideoDecoder).
    if (this.keepsChain && !watch && (!this.producer.holdsVideo || standby)) {
      // A running standby source may already hold what the page changed to: offer it instead of dropping it. An armed one
      // has offered every sample but an unchanged one, which waits a little longer: the page's change is on its way.
      if (armed) { this.timing?.('standby_ready', timestamp()); if (this.standbySkipped) this.offerSkippedLater(); }
      else if (standby) { this.producer.lastSerial = -1; this.producer.offer(this.producer.source.sample()); }
      else this.producer.dropPending();
      this.refiner?.invalidate();
      this.exact = false; this.deliveredExact = null; this.compositorSerial = null; this.compositorCommittedSerial = null;
    } else this.invalidate(true,'park');
    this.regionSource?.park?.(this.silent);
    if (this.parked && !watch && this.keepsChain) this.requestStandby(STANDBY_CATCH_UP, STANDBY_DELAY_MS);
    if (this.silent) this.producer?.wakeReady?.();
    else {
      if (this.tabDisplay) this.keyAt = performance.now();
      for (const wake of this.unparkWaiters ?? []) wake(); this.unparkWaiters = null;
    }
  }
  get keepsChain() {
    return Boolean(this.tabDisplay && this.dependencies && this.previous && this.compositorMasks === '[]' && this.producer);
  }
  // Row 1448: the viewer keeps decoding its parked Tab display unseen. Without upkeep that copy is seconds old, or only
  // the coarse key a new stream starts with, and the switch to video has to carry the difference (10-30 KB instead of
  // one packet a picture). So while the line has nothing to do with this page, a few pictures bring it up to date:
  // after parking, and after the page changed, at most once a second.
  requestStandby(pictures = STANDBY_CHANGED, delay = STANDBY_DELAY_MS) {
    if (!this.viewParked || this.watchParked || this.standbyOpen) return;
    const now = this.now();
    this.standbyLeft = Math.max(this.standbyDueAt === undefined ? 0 : this.standbyLeft, pictures);
    this.standbyDueAt ??= Math.max(now + delay, (this.standbyEndedAt ?? -Infinity) + STANDBY_INTERVAL_MS);
  }
  // Row 3238: drop queued or trailing non-armed standby upkeep while Mirror2 is actively scrolling the page copy.
  // Unparked streams (video viewers, newcomers, mid-scroll switches to video) and click-armed standby are untouched.
  deferStandby() {
    if (!this.viewParked || this.standbyArmed()) return;
    this.standbyDueAt = undefined;
    this.standbyLeft = 0;
    if (this.standbyOpen && !this.producer?.holdsVideo) this.endStandby();
  }
  // Row 1448: a click may turn this page into one that needs video. The kernel learns that only after the page has
  // changed and was read; waking, capturing and encoding came on top of it. So capture and encode from the click on, but
  // send nothing: the page copy has the line until the switch, or until this short time is over.
  armForInput() {
    if (!this.viewParked || this.watchParked || !this.keepsChain) return;
    const before = this.standbyOpen;
    this.openStandby(this.now() + STANDBY_ARMED_MS);
    if (before) this.standbyChanged = false; // a picture left out after the click before stays owed: the running capture brings no other one
    this.standbyUntil = this.standbyArmedUntil + STANDBY_LIMIT_MS;
    this.standbyLeft = STANDBY_CHANGED;
  }
  // Row 1448: a click wakes the capture, and its first picture is the page as it was. Encoding that keeps the encoder and a
  // processor busy just when the page reacts, and it goes out ahead of the change. So right after a click an unchanged
  // picture is left out. It is made up for if no change follows.
  standbySkips(sample) {
    if (!this.standbyArmed()) return false;
    const unchanged = sample?.raw?.identical === true;
    if (!unchanged) this.standbyChanged = true;
    this.standbySkipped = unchanged && !this.standbyChanged ? sample.serial : 0;
    return unchanged;
  }
  offerSkipped() {
    const skipped = this.standbySkipped, sample = skipped ? this.producer?.source.sample() : null;
    this.standbySkipped = 0;
    if (sample?.serial === skipped) this.producer.retry(sample); // anything newer has been encoded by now
  }
  offerSkippedLater() {
    setTimeout(() => { if (!this.parked) this.offerSkipped(); }, STANDBY_SKIPPED_MS).unref?.();
  }
  standbyArmed() { return this.standbyOpen === true && this.now() < this.standbyArmedUntil; }
  // Parked, and no upkeep may send now: nothing leaves, not even for a credit that was already waiting.
  get standbyHeld() { return this.parked && (!this.standbyOpen || this.standbyArmed()); }
  standbyDue(command) {
    if (this.keepsChain && this.standbyArmed()) return false;
    if (this.standbyOpen) this.offerSkipped();
    if (!this.standbyOpen && (this.standbyDueAt === undefined || this.now() < this.standbyDueAt)) return false;
    if (this.keepsChain && this.viewParked && !this.watchParked && (this.standbyOpen ? this.now() < this.standbyUntil : !command.push?.congested)) return true;
    this.endStandby();
    return false;
  }
  openStandby(armedUntil = -Infinity) {
    if (this.standbyOpen) { if (armedUntil > 0) this.standbyArmedUntil = armedUntil; return; }
    this.standbyOpen = true; this.standbyDueAt = undefined; this.standbySkipped = 0; this.standbyChanged = false; this.standbyArmedUntil = armedUntil; this.standbyUntil = this.now() + STANDBY_LIMIT_MS;
    this.regionSource?.park?.(false);
  }
  // One picture at a time, so the end of the upkeep never holds an encoded picture (retiring one costs a key).
  standbyHolds(producer) { return this.standbyOpen === true && !this.standbyArmed() && (this.standbyLeft <= 0 || Boolean(producer?.holdsVideo)); }
  standbySent(bytes) {
    if (!this.standbyOpen) return;
    this.standbyLeft = bytes <= STANDBY_CURRENT_BYTES ? 0 : this.standbyLeft - 1;
    if (this.standbyLeft <= 0) {
      this.producer.dropPending();
      if (!this.producer.holdsVideo) this.endStandby();
    } else if (!this.producer.pending && !this.producer.holdsVideo) { this.producer.lastSerial = -1; this.producer.offer(this.producer.source.sample()); }
  }
  endStandby() {
    this.standbyDueAt = undefined;
    if (!this.standbyOpen) return;
    this.standbyOpen = false; this.standbySkipped = 0; this.standbyEndedAt = this.now();
    // Nobody gets a picture that is still in hand: it goes, with whatever is being encoded, and the next one is a key.
    if (this.producer?.holdsVideo) { this.invalidate(false, 'standby'); this.producer.invalidate(false, 'standby'); this.keyReason = 'standby'; }
    else this.producer?.dropPending();
    this.refiner?.invalidate();
    if (this.parked) this.regionSource?.park?.(true);
    this.producer?.wakeReady?.();
  }
  waitUnparked(ms, signal) {
    if (!this.silent || signal?.aborted) return Promise.resolve();
    return new Promise(resolve => {
      const waiters = this.unparkWaiters ??= new Set();
      const done = () => { clearTimeout(timer); signal?.removeEventListener('abort', done); waiters.delete(done); resolve(); };
      const timer = setTimeout(done, ms); waiters.add(done);
      signal?.addEventListener('abort', done, { once: true });
    });
  }
  close() {
    if(this.closing)return this.closing;
    this.film?.end('closed');clearTimeout(this.timer);this.endLease();this.park(false);this.park(false,true);this.invalidate();
    // Stop offering work before closing the encoder that releases active work.
    this.closing=Promise.allSettled([this.producer?.close(),this.refiner?.close(),this.pixels.close(),this.encoder.close()]).then(results=>{
      const errors=results.filter(result=>result.status==='rejected').map(result=>result.reason);
      if(errors.length)throw new AggregateError(errors,'MD-DISPLAY: stream teardown failed');
    });
    return this.closing;
  }
}
