// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08 / MP-11: protected desktop source for the shared XDamage/codec pipeline.
import {resumeAfterCapturePresentation} from './browser-capture-presentation.mjs';
import { spawn } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';
import { NativePipe, NativeRaster } from './kernel-browser-native-pipe.mjs';
import { DEFAULT_CODEC_WAIT_MS, prepareNativeCodecEnvironment } from './kernel-browser-native-codec.mjs';
import { NativeWorkerControl, nativeWorkerResource } from './kernel-browser-native-worker.mjs';
import { SharedRasterPool } from './kernel-browser-shared-raster.mjs';
import { safeChildPid } from './kernel-browser-display.mjs';
import { displayMaskRegions, maskNativeRaster } from './kernel-browser-pixels.mjs';
import { ProtectionGate, awaitPresented, hasBrowserFill, measureBrowserProtection } from './browser-protection-regions.mjs';
const helper = name => fileURLToPath(new URL(name, import.meta.url));
const python = () => process.env.CHARIOX_BROWSER_DISPLAY_PYTHON || '/usr/bin/python3';
// MP-08/MP-10: the kernel's own native worker (XShm capture + x264), shared
// with the browser display, when this kernel was built with it.
export function nativeDesktopWorker(environment = process.env) {
  return nativeWorkerResource(environment);
}
const UNOBSERVED_MS = 200, HEARTBEAT_MS = 100;
// MP-11: process identity is pid, parent and start time (never run state), in pid order.
const identities = list => list.map(({ pid, parent, started }) => ({ pid, parent, started })).sort((a, b) => a.pid - b.pid);
const validMasks = (masks, width, height) => Array.isArray(masks) && masks.length <= 4096 && masks.every(rect => Array.isArray(rect) && rect.length === 4 && rect.every(Number.isSafeInteger) &&
  rect[0] >= 0 && rect[1] >= 0 && rect[2] >= 1 && rect[3] >= 1 && rect[0] + rect[2] <= width && rect[1] + rect[3] <= height);
// Row 1517: video codecs require even dimensions; an odd-height owned desktop (e.g. 2560x2647)
// captures at the largest even size inside the root (2560x2646) while keeping 1:1 root coordinates.
export function desktopCaptureSize(binding) {
  return { width: binding.width - (binding.width % 2), height: binding.height - (binding.height % 2) };
}
export function clipDesktopMasks(masks, width, height) {
  if (!Array.isArray(masks)) return masks;
  const clipped = [];
  for (const rect of masks) {
    if (!Array.isArray(rect) || rect.length !== 4 || !rect.every(Number.isSafeInteger)) return masks;
    const x = Math.max(0, rect[0]), y = Math.max(0, rect[1]);
    const right = Math.min(width, rect[0] + rect[2]), bottom = Math.min(height, rect[1] + rect[3]);
    if (right > x && bottom > y) clipped.push([x, y, right - x, bottom - y]);
  }
  return clipped;
}
async function settle(child) {
  if (!child) return;
  safeChildPid(child);
  try { child.stdin?.end?.(); } catch { /* stdin may already be closed */ }
  const safeKill = signal => { try { child.kill(signal); } catch (error) { if (error?.code !== 'ESRCH') throw error; } };
  for (let n = 0; n < 50 && child.exitCode === null && child.signalCode === null; n++) await delay(20);
  if (child.exitCode === null && child.signalCode === null) safeKill('SIGTERM');
  for (let n = 0; n < 50 && child.exitCode === null && child.signalCode === null; n++) await delay(20);
  if (child.exitCode === null && child.signalCode === null) {
    const exited = new Promise(resolve => child.once('exit', resolve));
    safeKill('SIGKILL');
    if (child.exitCode === null && child.signalCode === null) await exited;
  }
}
// MP-08/MP-11: the session owner's own view reads the desktop as it is (they may reveal a password to themselves).
// The model never subscribes to a stream: its captures are Computer screenshots, masked kernel-side. Other viewers stay on the masked source.
class OwnerFeed {
  constructor(source) { this.source=source;this.listeners=new Set();this.latest=null;this.changedAt=0; }
  get closed() { return this.source.closed; }
  valid() { return this.source.valid(); }
  subscribe(fn) { if(this.source.closed)return()=>{};this.listeners.add(fn);return()=>this.listeners.delete(fn); }
  sample() { return this.source.closed?null:this.latest; }
  publish(sample) {
    this.latest?.raw.release?.();sample.raw.retain?.();sample.published_ms=Date.now();
    this.latest=sample;this.changedAt=performance.now();
    for(const listener of [...this.listeners])listener(sample);
  }
  close() { this.latest?.raw.release?.();this.latest=null;this.listeners.clear(); }
}
export class DesktopSource {
  constructor(binding, policy, { native = nativeDesktopWorker(), h264 = true, timing = () => {} } = {}) {
    this.binding=binding;this.policy=policy;this.native=native;this.h264=h264;this.timing=timing;this.listeners=new Set();this.closed=false;this.closing=null;this.latest=null;this.pending=[];this.stepStarted=null;this.verifiedStep=null;this.owner=new OwnerFeed(this);
    // MP-08/MP-11: kernel-browser windows are revealed only under a stable,
    // presented CDP measurement that is re-verified after each frame's capture.
    this.gate=new ProtectionGate(async()=>{
      const browser=this.binding.browser?.();
      if(!browser||this.policy.unknown)return null;
      const presented=Date.now();
      await awaitPresented(browser,this.gate.protection?.pages??[],1);
      const measured=Date.now();this.timing('desktop_gate_presented',presented,measured);
      try{return await measureBrowserProtection(browser,this.policy);}finally{this.timing('desktop_gate_measure',measured);}
    });
  }
  valid() { return !this.closed && this.binding.isCurrent?.() !== false; }
  fillTracked() { const browser=this.binding.browser?.();return Boolean(browser&&hasBrowserFill(browser,this.policy)); }
  subscribe(fn) { if(this.closed)return()=>{};this.listeners.add(fn);return()=>this.listeners.delete(fn); }
  sample() { return this.closed?null:this.latest; }
  ownerFeed() { return this.worker?this.owner:this; }
  async scope() {
    const at=Date.now();
    // MP-08/MP-10/MP-11: one conservative observation traversal; input
    // admission and process cleanup keep their complete ownership discovery.
    const tree=this.binding.renderProcesses?await this.binding.renderProcesses():{processes:await this.binding.ownedProcesses(),browser_processes:await this.binding.browserProcesses()};
    this.timing('desktop_process_tree',at);
    return {processes:identities(tree.processes),browser_processes:identities(tree.browser_processes),browser_protection:this.gate.protection,serial:this.gate.protectionSerial,mask:this.policy.unknown,values:[...this.policy.values]};
  }
  async start() {
    try { await this.binding.browser?.()?.connection?.presentationFence?.recoverFailed?.(); if(this.native)await this.startNative();else await this.startHelper(); }
    catch(error) { await this.close(); throw error; }
    // The gate measures from the start: with a tracked Vault fill the first frame waits for its adopted measurement.
    void this.verify();
    // The owner's first frame needs no proof; a masked one waits for the oracle's start and two snapshots.
    for(let n=0;n<500&&!this.latest&&!this.owner.latest&&!this.closed;n++)await delay(10);
    if(!(this.latest||this.owner.latest)||this.closed){await this.close();throw Error('MP-08: protected desktop source unavailable');}
    if(this.worker)void this.heartbeat();
    return this;
  }
  // Fallback without the native worker: the helper masks before its pipe.
  async startHelper() {
    const { width, height } = desktopCaptureSize(this.binding);
    const child=spawn(python(),['-u',helper('./kernel-browser-xshm.py')],{env:this.binding.environment,stdio:['pipe','pipe','ignore']});this.child=child;
    const fail=()=>{void this.close().catch(()=>{});};child.on('error',fail);child.on('exit',fail);child.stdin.on('error',fail);
    safeChildPid(child);
    const raster=new NativeRaster({maxHeight:2816,maxPixels:2560*2816});
    const pipe=new NativePipe(header=>{
      if(header.width!==width||header.height!==height||!validMasks(header.protected_regions,header.width,header.height))throw Error('MP-11: desktop raster protection/geometry');
    },(header,pixels)=>{
      if(this.closed)return;
      this.helperFrame(header,raster.apply(header,pixels));
    },{maxFrameBytes:2560*2816*4});
    child.stdout.on('data',bytes=>{try{pipe.push(bytes);}catch{fail();}});
    const scope=await this.scope();
    child.stdin.write(JSON.stringify({desktop:true,pid:process.pid,width,height,browser_protection:null,protection_serial:0,
      mask:scope.mask,values:scope.values,processes:scope.processes,browser_processes:scope.browser_processes})+'\n');
  }
  helperFrame(header,raw) {
    raw.format='bgr0';raw[displayMaskRegions]=header.protected_regions.map(([x,y,width,height])=>({x,y,width,height}));
    this.offer({raw,serial:raw.serial,width:raw.width,height:raw.height,motion:true,data_base64:raw.signature},header.protection_serial,header.captured_ms);
  }
  // MP-08/MP-10/MP-11: the native worker reads the owned desktop root into
  // private slots and encodes with x264; every readback is masked here, bound
  // between two equal protection snapshots taken before and after it.
  async startNative() {
    const {width,height}=desktopCaptureSize(this.binding);
    const environment=this.h264?await prepareNativeCodecEnvironment({worker:this.native.executable,
      environment:{...this.binding.environment,CHARIOX_BROWSER_DISPLAY_CODEC_ROOT:process.env.CHARIOX_BROWSER_DISPLAY_CODEC_ROOT},waitMs:DEFAULT_CODEC_WAIT_MS}):this.binding.environment;
    this.current=await this.scope();
    this.poolRoot=await mkdtemp(path.join(this.native.root,'raster-'));
    this.spawnOracle();
    const child=spawn(this.native.executable,['--display-native-worker'],{env:environment,stdio:['pipe','pipe','ignore']});this.child=child;
    const fail=()=>{void this.close().catch(()=>{});};
    child.on('error',fail);child.on('exit',fail);child.stdin.on('error',fail);safeChildPid(child);
    this.worker=new NativeWorkerControl(child);
    const pool=new SharedRasterPool(this.poolRoot,(slot,serial)=>this.worker.notify({release:slot,serial}),{width,height,desktop:true});
    const pipe=new NativePipe(header=>{
      if(header.reply!==undefined){this.worker.validate(header);return;}
      if(header.width!==width||header.height!==height||!Number.isSafeInteger(header.serial)||header.serial<1||!Number.isFinite(header.captured_ms))throw Error('MP-11: desktop raster geometry');
    },(header,bytes)=>{
      if(header.reply!==undefined){this.worker.receive(header,bytes);return;}
      const raw=pool.apply(header);raw.format='bgr0';
      raw.nativeEncode=values=>this.worker.request('encode',{...values,serial:raw.serial});
      raw.nativeExact=values=>this.worker.request('exact',{...values,serial:raw.serial});
      raw.nativeRetire=encoder=>this.worker.retire(encoder);
      raw.nativeDelivered=(encoder,revision)=>this.worker.delivered(encoder,revision);
      raw.nativeCommit=(encoder,admit)=>this.worker.commit(encoder,raw.serial,admit);
      if(this.closed){raw.release();return;}
      this.ownerFrame(raw);this.next?.release();this.next=raw;void this.protect();
    },{maxFrameBytes:2560*2816*4});
    child.stdout.on('data',bytes=>{try{pipe.push(bytes);}catch{fail();}});
    child.stdin.write(JSON.stringify({pid:process.pid,width,height,pool:this.poolRoot,desktop:true,h264:this.h264})+'\n');
  }
  spawnOracle() {
    const oracle=spawn(python(),['-u',helper('./kernel-desktop-protection.py')],{env:this.binding.environment,stdio:['pipe','pipe','ignore']});this.oracle=oracle;
    const lost=()=>{if(this.oracle===oracle)this.lost();};
    oracle.on('error',lost);oracle.on('exit',lost);oracle.stdin.on('error',lost);safeChildPid(oracle);
    this.answers=createInterface({input:oracle.stdout})[Symbol.asyncIterator]();
  }
  // MP-08/MP-11: a lost oracle or ownership read withholds masked frames only (readbacks drop while it is rebuilt);
  // the source and the owner's feed stay. The proof restarts from a fresh scope and no snapshot of the old oracle.
  lost() {
    if(this.closed||this.rebuilding)return;
    this.rebuilding=this.rebuild().finally(()=>{this.rebuilding=null;});
  }
  async rebuild() {
    for(let wait=0;!this.closed;wait=250){
      await delay(wait);
      try{
        const old=this.oracle;this.oracle=null;await settle(old);
        const scope=await this.scope();
        if(this.closed)return;
        this.current=scope;this.history=[];this.spawnOracle();this.worker.notify({refresh:true},true);return;
      }catch{}
    }
  }
  async measure(scope) {
    const start=Date.now();
    this.oracle.stdin.write(JSON.stringify({processes:scope.processes,browser_processes:scope.browser_processes,browser_protection:scope.browser_protection,values:scope.values??[],fill:this.fillTracked()})+'\n');
    let timer;
    const next=await Promise.race([this.answers.next(),new Promise(resolve=>{timer=setTimeout(resolve,5000,{done:true});})]).finally(()=>clearTimeout(timer));
    if(next.done)throw Error('MP-11: desktop protection unavailable');
    const {width,height}=desktopCaptureSize(this.binding);
    const {digest,masks:rawMasks,state}=JSON.parse(next.value);
    const masks=rawMasks===null?null:clipDesktopMasks(rawMasks,width,height);
    // A measured kernel-browser window the transform could not bind (state[3]).
    this.withheld=Array.isArray(state)&&state[3]>0;
    if(typeof digest!=='string'||masks!==null&&!validMasks(masks,width,height))throw Error('MP-11: desktop protection reply');
    // Wall-clock ms like the worker's captured_ms; receipt follows completion.
    const snapshot={scope,digest,masks,start,end:Date.now()+1},now=Date.now();
    this.timing('desktop_protection_snapshot'+(Array.isArray(state)&&state.length===4&&state.every(Number.isSafeInteger)?' a'+state[0]+'c'+state[1]+'p'+state[2]+'w'+state[3]:''),start,now);
    this.history=[...(this.history??[]).filter(item=>item.end>now-2000).slice(-63),snapshot];
    return snapshot;
  }
  // Snapshots run back to back while readbacks arrive. A readback is bound
  // between the last snapshot that ended before it began and one requested
  // after it arrived: all snapshots in that span must agree (else it is
  // masked whole). A span with an unobserved gap above UNOBSERVED_MS, or no
  // preceding snapshot, drops the readback and reads again.
  async protect() {
    if(this.protecting)return;this.protecting=true;
    try{while(this.next&&!this.closed){
      const raw=this.next,scope=this.current;this.next=null;this.inflight=true;
      if(scope.mask||this.rebuilding){raw.release();continue;}
      try{await this.measure(scope);}catch(error){raw.release();throw error;}
      if(this.closed){raw.release();break;}
      const first=this.history.findLastIndex(item=>item.end<=raw.captured_ms),span=first<0?[]:this.history.slice(first);
      if(span.length<2||span.some((item,index)=>index&&item.start-span[index-1].end>UNOBSERVED_MS)){
        this.timing('desktop_readback_dropped',raw.captured_ms);raw.release();if(!this.next)this.worker.notify({refresh:true},true);continue;
      }
      const stable=span.every(item=>item.scope===scope&&item.digest===span[0].digest);
      if(!stable||span[0].masks===null){
        this.timing('desktop_readback_dropped',raw.captured_ms);raw.release();
        if(!this.next)this.worker.notify({refresh:true},true);continue;
      }
      this.timing('desktop_readback_bound',raw.captured_ms);
      this.bind(raw,span[0].masks,scope.serial,raw.captured_ms);
    }}catch{this.next?.release();this.next=null;this.lost();}
    finally{this.protecting=false;this.inflight=false;}
  }
  // MP-08/MP-11: idle snapshots keep a preceding observation for the first
  // readback after a quiet desktop: the same bracketing rule, more observations.
  async heartbeat() { while(!this.closed){await delay(HEARTBEAT_MS);await this.observeIdle();} }
  async observeIdle() {
    const scope=this.current;
    if(this.closed||!this.worker||this.rebuilding||this.protecting||this.next||!scope||scope.mask)return;
    this.protecting=true;
    try{await this.measure(scope);}
    catch{this.lost();return;}
    finally{this.protecting=false;}
    if(this.next)void this.protect();
  }
  bind(raw,masks,serial,captured) {
    const {width,height}=desktopCaptureSize(this.binding);
    const regions=masks.map(([x,y,w,h])=>({x,y,width:w,height:h}));
    const masked=maskNativeRaster(raw,regions,this.previousRegions,this.latest?.raw);
    if(masked!==raw)raw.release();
    this.previousRegions=regions;
    this.offer({raw:masked,serial:raw.serial,captured_ms:captured,width,height,motion:true,data_base64:masked.signature},serial,captured);
  }
  // A frame coincident with a CDP capture is dropped; a fresh one is asked for once the window is restored.
  transient(start,duration=0) {
    const presentation=this.binding.browser?.()?.connection?.presentationFence;
    if(!presentation||presentation.stable(start,start+(duration??0)))return false;
    this.timing('desktop_capture_transient_dropped',start);resumeAfterCapturePresentation(this,presentation,()=>this.wake());return true;
  }
  ownerFrame(raw) {
    if(this.transient(raw.captured_ms,raw.capture_ms))return;
    this.owner.publish({raw,serial:raw.serial,captured_ms:raw.captured_ms,width:raw.width,height:raw.height,motion:true,data_base64:raw.signature});
  }
  offer(sample,serial,captured) {
    if(this.closed){sample.raw.release?.();return;}
    if(this.transient(captured??sample.raw.captured_ms,sample.raw.capture_ms)){sample.raw.release?.();return;}
    // Serial 0 has no adopted measurement. With the native oracle a tracked fill is covered whole by the oracle itself
    // (the frame arrives masked, no wait); the helper path has no such cover and waits for the adopted measurement.
    if(serial===0){if(!this.worker&&this.fillTracked())sample.raw.release?.();else this.publish(sample);}
    else if(serial===this.gate.protectionSerial){this.pending.push({sample,serial,captured});this.settle();}
    else sample.raw.release?.();
  }
  // MP-08/MP-11: publish the newest frame that a completed gate step verified
  // (same serial, step began after its capture). Retain only the running
  // step's newest candidate and the newest frame (no starvation while scrolling).
  settle() {
    const step=this.verifiedStep;
    const ready=step?this.pending.findLastIndex(item=>item.serial===step.serial&&item.captured<step.started):-1;
    if(ready>=0){for(const item of this.pending.splice(0,ready))item.sample.raw.release?.();this.publish(this.pending.shift().sample);}
    const serial=this.gate.protectionSerial,start=this.stepStarted??-Infinity;
    const candidate=this.pending.findLast(item=>item.serial===serial&&item.captured<start),newest=this.pending.findLast(item=>item.serial===serial);
    for(const item of this.pending)if(item!==candidate&&item!==newest)item.sample.raw.release?.();
    this.pending=[...new Set([candidate,newest])].filter(Boolean);
  }
  publish(sample) {
    if(this.closed){sample.raw.release?.();return;}
    this.latest?.raw.release?.();
    sample.published_ms=Date.now();
    this.latest=sample;this.changedAt=performance.now();
    for(const listener of [...this.listeners])listener(sample);
  }
  async verify() {
    while(!this.closed) {
      // Measuring holds the renderer's main thread (DOMSnapshot): only measure
      // to adopt protection or to verify a captured frame, never while idle.
      // A step starts when a readback arrives, alongside its AT-SPI binding.
      // A withheld kernel-browser window may come from a stale measurement on a
      // still desktop (no readbacks): re-measure calmly until it binds.
      if(!this.pending.length&&!this.next&&!this.inflight&&!this.withheld&&this.gate.protectionSerial!==0){await delay(4);continue;}
      this.stepStarted=Date.now();
      const {started,verified,changed}=await this.gate.step();
      this.stepStarted=null;this.verifiedStep=verified===null?null:{started,serial:verified};
      const published=this.latest;this.settle();
      this.timing(this.latest!==published?'desktop_gate_verified':'desktop_gate_step',started);
      if(changed)await this.wake();
      // Unadopted (no browser, DevTools open, unbindable page): retry calmly.
      await delay(!this.gate.protectionSerial?50:this.withheld&&!this.pending.length&&!this.next?250:4);
    }
  }
  wake() {
    // MP-08/MP-10/MP-11: coalesce capture hints while one ownership refresh
    // is running; the final hint still obtains a fresh scope.
    if(this.closed)return Promise.resolve();
    // MP-08/MP-10/MP-11: wake the existing protected producer immediately.
    // This grants no new PID or mask; changed/unadopted protection waits for
    // the refreshed scope, and every raster keeps its ordinary fences.
    if(this.worker && !this.current?.mask && this.current?.serial>0 &&
       this.current.serial===this.gate.protectionSerial && this.current.browser_protection===this.gate.protection)
      this.worker.notify({refresh:true},true);
    this.wakePending=true;
    if(this.waking)return this.waking;
    this.waking=(async()=>{
      do {
        this.wakePending=false;
        const scope=await this.scope();
        if(this.closed)return;
        if(this.worker){
          const key=value=>JSON.stringify([value.processes,value.browser_processes,value.serial,value.mask]);
          if(key(scope)!==key(this.current))this.current=scope;
          this.worker.notify({refresh:true},true);
        }else this.child?.stdin.write(JSON.stringify({refresh:true,processes:scope.processes,browser_processes:scope.browser_processes,browser_protection:scope.browser_protection,protection_serial:scope.serial,values:scope.values})+'\n');
      }while(this.wakePending&&!this.closed);
    })().catch(()=>this.worker?this.lost():this.close()).finally(()=>{this.waking=null});
    return this.waking;
  }
  async close() {
    if(this.closing)return this.closing;
    if(this.closed&&!this.child&&!this.oracle&&!this.poolRoot)return;
    this.closed=true;this.presentationResume?.();this.presentationResume=null;
    for(const raw of [this.latest?.raw,...this.pending.map(item=>item.sample.raw),this.next])raw?.release?.();
    this.latest=null;this.pending=[];this.next=null;this.listeners.clear();this.owner.close();
    const child=this.child,oracle=this.oracle,poolRoot=this.poolRoot;this.child=null;this.oracle=null;this.poolRoot=null;
    this.worker?.close();
    const closing=(async()=>{
      await Promise.all([settle(child),settle(oracle)]);
      if(poolRoot)await rm(poolRoot,{recursive:true,force:true});
    })();
    this.closing=closing;
    try{await closing;}finally{if(this.closing===closing)this.closing=null;}
  }
}
