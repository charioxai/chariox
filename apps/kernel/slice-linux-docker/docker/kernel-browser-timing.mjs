// MD-DISPLAY-02/04: opt-in local stage diagnostics. Never record page data or IDs.
import {
  appendFileSync,
  closeSync,
  mkdirSync,
  openSync,
  readSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import path from 'node:path';
const DEFAULT_TIMING_MAX_BYTES = 4 * 1024 * 1024;
const DEFAULT_HARDWARE_MAX_BYTES = 512 * 1024;
export const timestamp = () => performance.timeOrigin + performance.now();
/** `operation`'s result; a stage that took over a quarter second is named in the timing log (fixed labels only). */
export async function slowMark(timing, stage, operation) {
  const at = timestamp();
  try { return await operation; } finally { if (timestamp() - at > 250) timing?.(stage, at); }
}

// r55: a Node event loop that stalls delays every request behind it without any step to name: mark the stall itself.
// Row 2073: only an open request can be delayed, so the timer runs only then, and only where a mark would be written.
export function stallWatch(timing, { every = 100, late = 400 } = {}) {
  let open = 0, timer = null, due = 0;
  const look = () => { const now = timestamp(), by = now - due; due = now + every; if (by > late) timing('node_loop_stall', now - by); };
  return {
    begin() {
      if (++open > 1 || process.env.CHARIOX_BROWSER_DISPLAY_TIMING !== '1') return;
      due = timestamp() + every; timer = setInterval(look, every); timer.unref?.();
    },
    end() {
      if (open === 0 || --open > 0 || !timer) return;
      clearInterval(timer); timer = null; look();
    },
    active: () => timer !== null,
  };
}

// MP-08/MP-10/MP-11: the host controller receives a private packet directory,
// not CHARIOX_HOME. Keep the trace there without widening its environment.
export function roomDisplayTiming(environment=process.env) {
  const root=environment.CHARIOX_BROWSER_DISPLAY_PACKET_ROOT??environment.CHARIOX_HOME;
  return typeof root==='string'&&path.isAbsolute(root)?displayTiming(root):()=>{};
}
export function displayTiming(root, options = {}) {
  // The browser root is created by the first `start`, which can come after the first mark. A diagnostic must never
  // end the controller (its flush runs in a timer, where a throw is fatal), so a record that cannot be written is
  // dropped; the first drop is named once in the daemon log.
  let reported=false;
  const reportUnwritable=()=>{
    if(!reported){reported=true;console.error('CHARIOX-LOG display_timing_unwritable');}
  };
  const writeWithCreate=(fn)=>{
    try{fn();return true}
    catch(error){
      if(error.code==='ENOENT'){
        try{mkdirSync(root,{recursive:true,mode:0o700});fn();return true}catch{}
      }
      reportUnwritable();
      return false;
    }
  };
  // Keep active + one rotated backup strictly within `maxBytes` across restarts.
  const boundedLog=(name,maxBytes,defaultMaxBytes)=>{
    const cap=Number.isFinite(maxBytes)&&maxBytes>=2?Math.floor(maxBytes):defaultMaxBytes;
    const rotateBytes=Math.max(1,Math.floor(cap/2));
    const file=path.join(root,name),backup=`${file}.1`;
    let written=null;
    const fileSize=(target)=>{
      try{return statSync(target).size}catch{return 0}
    };
    const trimIfOversized=()=>{
      try{
        if(fileSize(backup)>rotateBytes)rmSync(backup,{force:true});
        const size=fileSize(file);
        if(size<=rotateBytes)return;
        const keep=Math.min(size,rotateBytes);
        const buf=Buffer.allocUnsafe(keep);
        const fd=openSync(file,'r');
        let bytesRead=0;
        try{bytesRead=readSync(fd,buf,0,keep,size-keep)}finally{closeSync(fd)}
        const slice=buf.subarray(0,bytesRead);
        const newline=slice.indexOf(0x0a);
        const tail=newline>=0&&newline+1<slice.length?slice.subarray(newline+1):Buffer.alloc(0);
        rmSync(backup,{force:true});
        writeFileSync(file,tail,{mode:0o600});
        written=tail.length;
      }catch{}
    };
    trimIfOversized();
    const write = (data)=>{
      const chunkBytes=Buffer.byteLength(data);
      if(chunkBytes===0||chunkBytes>cap)return false;
      if(written===null)written=fileSize(file);
      if(written>rotateBytes){
        try{rmSync(backup,{force:true})}catch{}
        if(!writeWithCreate(()=>writeFileSync(file,data,{mode:0o600})))return false;
        written=chunkBytes;
        return true;
      }
      if(written>0&&written+chunkBytes>rotateBytes){
        try{renameSync(file,backup);written=0;}catch{
          try{rmSync(backup,{force:true})}catch{}
        }
        if(chunkBytes>rotateBytes){try{rmSync(backup,{force:true})}catch{}}
        if(!writeWithCreate(()=>writeFileSync(file,data,{mode:0o600})))return false;
        written=chunkBytes;
        return true;
      }
      if(written===0&&chunkBytes>rotateBytes){try{rmSync(backup,{force:true})}catch{}}
      if(!writeWithCreate(()=>appendFileSync(file,data,{mode:0o600})))return false;
      written+=chunkBytes;
      return true;
    };
    write.rotateBytes = rotateBytes;
    return write;
  };
  const writeTiming=boundedLog('display-timing.jsonl',options.maxBytes,DEFAULT_TIMING_MAX_BYTES);
  const maxBatchBytes=Math.min(65536,writeTiming.rotateBytes);
  const writeHardware=boundedLog('display-hardware.jsonl',options.maxHardwareBytes,DEFAULT_HARDWARE_MAX_BYTES);
  // MP-08/MP-10: bounded control diagnostics, one append per frame interval.
  // Per-stage open/write/close otherwise dominates the Node control CPU sample.
  let pending=[],bytes=0,timer;
  const flush=()=>{
    clearTimeout(timer);timer=null;
    if(!pending.length)return;
    writeTiming(pending.join(''));
    pending=[];bytes=0;
  };
  const timing = (stage, started, finished) => {
    if (process.env.CHARIOX_BROWSER_DISPLAY_TIMING !== '1') return;
    const ended = finished ?? timestamp();
    const line=JSON.stringify({
      stage, started_ms: started, ended_ms: ended, duration_ms: ended - started,
    })+'\n';
    const lineBytes=Buffer.byteLength(line);
    if(bytes+lineBytes>maxBatchBytes||pending.length>=256)flush();
    pending.push(line);bytes+=lineBytes;
    if(!timer){timer=setTimeout(flush,16);timer.unref();}
  };
  // MP-08/MP-10: one append for a helper batch; diagnostics must not open a
  // file for every row/stage in the software encode critical path.
  timing.batch = spans => {
    if(process.env.CHARIOX_BROWSER_DISPLAY_TIMING!=='1'||!spans||typeof spans[Symbol.iterator]!=='function')return;
    for(const [stage,start,end]of spans)timing(stage,start,end);
  };
  // MP-10/MP-11: private fixed-label driver diagnostics, never frame transport.
  timing.hardware = diagnostic => {
    if(process.env.CHARIOX_BROWSER_DISPLAY_TIMING!=='1'||typeof diagnostic!=='string'||diagnostic.length>4096)return;
    writeHardware(JSON.stringify({diagnostic})+'\n');
  };
  // MP-08/MP-10: per-input/per-frame join records (fixed stage, finite
  // numbers only) so input -> dispatch -> readback -> frame can be matched.
  timing.event = (stage, fields) => {
    if(process.env.CHARIOX_BROWSER_DISPLAY_TIMING!=='1')return;
    const values=fields&&typeof fields==='object'?Object.fromEntries(Object.entries(fields).filter(([,v])=>Number.isFinite(v))):{};
    const ended=timestamp(),started=values.at??ended;delete values.at;
    const line=JSON.stringify({...values,stage,started_ms:started,ended_ms:ended,duration_ms:ended-started})+'\n';
    const lineBytes=Buffer.byteLength(line);
    if(bytes+lineBytes>maxBatchBytes||pending.length>=256)flush();
    pending.push(line);bytes+=lineBytes;
    if(!timer){timer=setTimeout(flush,16);timer.unref();}
  };
  timing.flush=flush;
  return timing;
}

// MP-08/MP-10/MP-11: private scheduler attribution; never serialize a request,
// identifier, key, coordinate or payload into the diagnostic log.
export function timedHostRequests(host, scheduleRequest) {
  const queued = new WeakMap();
  return {
    scheduleRequest(request) {
      const target=request.method==='host.browser'&&request.params?.op==='display_input_target';
      const display=request.method==='host.browser'&&request.params?.op==='screenshot'&&typeof request.params?.display_subscription_id==='string';
      if (target||display||['host.browser','host.computer'].includes(request.method)&&request.params?.op==='input')
        queued.set(request,{at:timestamp(),stage:target?'host_input_target_queue':display?'host_display_queue':'host_input_queue'});
      return scheduleRequest(request);
    },
    handleRequest(request, options) {
      const started = queued.get(request);
      if (started !== undefined) { queued.delete(request); host.timing(started.stage, started.at); }
      const target=request.method==='host.browser'&&request.params?.op==='display_input_target';
      const display=request.method==='host.browser'&&request.params?.op==='screenshot'&&typeof request.params?.display_subscription_id==='string';
      if(!target&&!display)return host.handle(request,options);
      // Native region input resolves its active Tab before ledger admission.
      // Attribute that separate seam without logging a binding, key or payload.
      const kind=display?host.displays?.get(request.params.display_subscription_id)?.regionTarget?.kind:null;
      const sourceKind={browser_chrome:1,region:2,browser_auxiliary:3,visible_page:4,browser_window:5}[kind]??0;
      const at=timestamp(),complete=()=>display?host.timing.event?.('host_display',{at,source_kind:sourceKind}):host.timing('host_input_target',at);
      let result;
      try{result=host.handle(request,options)}catch(error){complete();throw error}
      if(result&&typeof result.then==='function')return Promise.resolve(result).finally(complete);
      complete();return result;
    },
  };
}
