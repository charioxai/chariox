// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: one worker, eight repair chains and a <=3 video queue.
/** Row 1448: without a graphics card the browser turns a video picture into RGB only with the help of the page's main thread,
 * and right after a click that is busy replacing the page copy. This does it in the worker alone. Rows like those of the
 * picture before keep their pixels, and as pages are mostly flat, four pixels like the four before them are copied. */
class OwnColours {
 constructor(){this.next=null;this.last=null;this.pixels=null;this.known=false;}
 accepts(frame,width,height){
  const part=frame.visibleRect,colour=frame.colorSpace;
  return frame.format==='I420'&&width%4===0&&height%2===0&&part?.width===width&&part.height===height&&!part.x&&!part.y&&colour?.fullRange===false&&colour.matrix==='smpte170m';
 }
 async convert(frame,width,height){
  const luma=width*height,chroma=width/2;
  if(this.pixels?.width!==width||this.pixels.height!==height){
   const planes=()=>{const raw=new Uint8Array(luma*3/2);return {raw,fours:new Uint32Array(raw.buffer,0,luma/4),twos:new Uint16Array(raw.buffer)};};
   this.next=planes();this.last=planes();this.known=false;
   this.pixels=new ImageData(width,height);this.words=new Uint32Array(this.pixels.data.buffer);
   // The browser's own whole-number arithmetic (libyuv, BT.601), so that a picture drawn here and one drawn by it are the same.
   const table=by=>Int32Array.from({length:256},(_,i)=>(i-128)*by);
   this.y=Int32Array.from({length:256},(_,i)=>(i*257*18997>>>16)-1160);this.rv=table(102);this.gu=table(-25);this.gv=table(-52);this.bu=table(128);
   this.clamp=Uint8Array.from({length:1024},(_,i)=>Math.max(0,Math.min(255,i-384)));
  }
  const {next,last,known,words,y,rv,gu,gv,bu,clamp}=this,{raw,fours,twos}=next;
  await frame.copyTo(raw,{layout:[{offset:0,stride:width},{offset:luma,stride:chroma},{offset:luma*5/4,stride:chroma}]});
  const same=(now,before,from,to)=>{while(from<to&&now[from]===before[from])from++;return from===to;};
  let colours=false;
  for(let row=0;row<height;row++){
   let at=row*width,u=luma+(row>>1)*chroma,v=u+luma/4,four=0,us=-1,vs=0;
   if(row%2===0)colours=known&&same(twos,last.twos,u>>1,u+chroma>>1)&&same(twos,last.twos,v>>1,v+chroma>>1);
   if(colours&&same(fours,last.fours,at>>2,at+width>>2))continue;
   for(const end=at+width;at<end;at+=4,u+=2,v+=2){
    const nextFour=fours[at>>2],nextUs=twos[u>>1],nextVs=twos[v>>1];
    if(nextFour===four&&nextUs===us&&nextVs===vs){words[at]=words[at-4];words[at+1]=words[at-3];words[at+2]=words[at-2];words[at+3]=words[at-1];continue;}
    four=nextFour;us=nextUs;vs=nextVs;
    for(let pair=0;pair<2;pair++){
     const red=rv[raw[v+pair]],green=gu[raw[u+pair]]+gv[raw[v+pair]],blue=bu[raw[u+pair]];
     for(let i=at+pair*2,to=i+2;i<to;i++){const light=y[raw[i]];words[i]=0xff000000|clamp[(light+blue>>6)+384]<<16|clamp[(light+green>>6)+384]<<8|clamp[(light+red>>6)+384];}
    }
   }
  }
  this.next=last;this.last=next;this.known=true;
  return this.pixels;
 }
}
const inWorker=typeof WorkerGlobalScope!=='undefined'&&globalThis instanceof WorkerGlobalScope;
if(inWorker){
 const channels=new Map();let writer=null,offscreen=null,offscreenCtx=null,padCanvas=null,padCtx=null,writing=Promise.resolve(),lastTimestamp=0,lastSinkFrame=null,lastWriteAt=-Infinity;
 // Row 3030: pad cropped unlayered region frames onto a full-slot OffscreenCanvas inside the worker
 // so originalVideo stays in DOM stacking order (controls/subtitles/menus/cookie banners above it)
 // without a main-thread blit or any page-style mutation.
 const padForSink=(frame,pad)=>{
  if(!pad||typeof OffscreenCanvas!=='function'||typeof VideoFrame!=='function')return frame;
  const {slotWidth,slotHeight,x,y,cssWidth,cssHeight}=pad;
  if(![slotWidth,slotHeight,x,y,cssWidth,cssHeight].every(Number.isFinite)||slotWidth<=0||slotHeight<=0||cssWidth<=0||cssHeight<=0)return frame;
  const sx=frame.displayWidth/cssWidth,sy=frame.displayHeight/cssHeight;
  const pw=Math.max(2,Math.round(slotWidth*sx)),ph=Math.max(2,Math.round(slotHeight*sy));
  if(pw>8192||ph>8192||pw*ph>16_777_216)return frame;
  const px=Math.max(0,Math.round(x*sx)),py=Math.max(0,Math.round(y*sy));
  if(px+frame.displayWidth>pw+1||py+frame.displayHeight>ph+1)return frame;
  if(!padCanvas||padCanvas.width!==pw||padCanvas.height!==ph){padCanvas=new OffscreenCanvas(pw,ph);padCtx=padCanvas.getContext('2d');}
  if(!padCtx)return frame;
  padCtx.clearRect(0,0,pw,ph);
  padCtx.drawImage(frame,px,py,frame.displayWidth,frame.displayHeight);
  return new VideoFrame(padCanvas,{timestamp:frame.timestamp});
 };
 const recentWrites=[];
 // Row 3030: bounded 1-refresh vsync guard for OffscreenCanvas during sustained motion. Sparse
 // updates (typing, clicks, handover reveal) draw immediately; sustained motion waits at most one
 // native screen refresh (60 Hz, 120 Hz, VRR — never assuming 60 Hz) so arrival jitter does not
 // overwrite an uncomposited frame. Queue buildup, hidden/locked tabs, stopped rAF, resize,
 // format change, reset, or target changes end any open wait immediately.
 let vsyncWait=null,vsyncWake=null,queuedDraws=0,hidden=false,rafStopped=false,rafProbePending=false;
 const wakeVsync=()=>{const wake=vsyncWake;vsyncWake=null;vsyncWait=null;wake?.();};
 const armVsync=()=>{
  if(vsyncWait||hidden||rafStopped||typeof self.requestAnimationFrame!=='function')return;
  vsyncWait=new Promise(resolve=>{
   let done=false,rafId;
   const finish=timedOut=>{
    if(done)return;
    done=true;clearTimeout(timer);
    if(rafId!==undefined)self.cancelAnimationFrame?.(rafId);
    if(vsyncWake===wakeNow){vsyncWake=null;vsyncWait=null;}
    if(timedOut){
     rafStopped=true;
     if(!rafProbePending&&typeof self.requestAnimationFrame==='function'){
      rafProbePending=true;
      self.requestAnimationFrame(()=>{rafProbePending=false;rafStopped=false;});
     }
    }else rafStopped=false;
    resolve();
   };
   const wakeNow=()=>finish(false);
   vsyncWake=wakeNow;
   const timer=setTimeout(()=>finish(true),22);
   rafId=self.requestAnimationFrame(wakeNow);
  });
 };
 // Row 1448: the front canvas lies over the page copy for a moment after a click, empty. The first picture the kernel sends
 // for its own switch to video goes there straight from here; the page takes over with the sink canvas a little later.
 let front=null,frontOn=false,frontShown=false,own=null,drawing=Promise.resolve();
 const toFront=(reveal,width,height)=>{
  if(!frontOn||!front||!(frontShown||reveal))return;
  frontShown=true;
  if(front.canvas.width!==width)front.canvas.width=width;
  if(front.canvas.height!==height)front.canvas.height=height;
  front.drawImage(offscreen,0,0);
 };
 const now=()=>globalThis.performance?performance.timeOrigin+performance.now():Date.now();
 const mono=()=>globalThis.performance?performance.now():Date.now();
 const retire=channel=>{const state=channels.get(channel);channels.delete(channel);if(state?.decoder?.state!=='closed')state?.decoder?.close();lastWriteAt=-Infinity;recentWrites.length=0;wakeVsync();return state;};
 const fail=channel=>{const state=retire(channel);for(const job of state?.pending?.values()??[])self.postMessage({id:job.id,error:'MD-DISPLAY: worker decode failed'});};
 self.onmessage=({data})=>{
  if(data.op==='hidden'){hidden=data.hidden===true;if(hidden)wakeVsync();else rafStopped=false;return;}
  if(data.op==='sink'){lastSinkFrame?.close();lastSinkFrame=null;lastWriteAt=-Infinity;recentWrites.length=0;offscreen=null;offscreenCtx=null;writer=data.writable.getWriter();wakeVsync();return;}
  if(data.op==='canvas'){lastSinkFrame?.close();lastSinkFrame=null;lastWriteAt=-Infinity;recentWrites.length=0;writer=null;padCanvas=null;padCtx=null;offscreen=data.canvas??null;offscreenCtx=offscreen?offscreen.getContext('2d',data.options??{alpha:false}):null;wakeVsync();return;}
  if(data.op==='front'){
   if(data.canvas){
    front=data.canvas.getContext('2d');
    // With a graphics card drawImage is the fast way and waits for nobody.
    try{const gl=new OffscreenCanvas(1,1).getContext('webgl',{failIfMajorPerformanceCaveat:true});own=gl?null:new OwnColours();gl?.getExtension('WEBGL_lose_context')?.loseContext();}catch{own=null;}
   }
   frontOn=data.on===true;frontShown=false;
   if(frontOn)wakeVsync();
   if(front&&!data.canvas){
    // Its full size now, while the click is still on its way: a canvas that grows with its first picture reaches the screen a frame later.
    const {canvas}=front,full=frontOn&&lastSinkFrame&&offscreen?offscreen:{width:1,height:1};
    if(canvas.width!==full.width)canvas.width=full.width;
    if(canvas.height!==full.height)canvas.height=full.height;
    front.clearRect(0,0,canvas.width,canvas.height);
    // The first run is the slow one: it goes over the picture that is already there, before the new one arrives.
    const shown=frontOn&&own&&lastSinkFrame;
    if(shown)drawing=drawing.then(async()=>{if(shown===lastSinkFrame&&own.accepts(shown,full.width,full.height))await own.convert(shown,full.width,full.height);}).catch(()=>{});
   }
   if(!frontOn&&own)drawing=drawing.then(()=>{if(!frontOn)own=new OwnColours();});
   return;
  }
  if(data.op==='last'){const f=lastSinkFrame?lastSinkFrame.clone():null;if(f)self.postMessage({id:data.id,frame:f},[f]);else self.postMessage({id:data.id,frame:null});return;}
  if(data.op==='write'){const f=data.frame;if(writer&&f){const ts=Math.max(Math.round(mono()*1000),lastTimestamp+1);lastTimestamp=ts;let out=f;try{if(typeof VideoFrame!=='undefined'){out=new VideoFrame(f,{timestamp:ts});f.close();}}catch{out=f;}writing=writing.then(async()=>{try{await writer.ready;await writer.write(out);}catch{}finally{out.close();}});}else f?.close();return;}
  const {id,codec,key,sequence,width,height,bytes}=data,channel=data.channel??0;
  if(!Number.isSafeInteger(channel)||channel<0||channel>8){self.postMessage({id,error:'MD-DISPLAY: worker channel bound'});return;}
  if(data.op==='reset'){fail(channel);return;}
  let state=channels.get(channel);
  try{
   if((state?.pending.size??0)>=(channel===8?3:1))throw Error('queue bound');
   if(!Number.isSafeInteger(id)||!Number.isSafeInteger(sequence)||!bytes||bytes.byteLength<1||bytes.byteLength>4*1024*1024||!['vp8','vp09.00.50.08','vp09.00.40.08','vp09.00.10.08','avc1.420033'].includes(codec))throw Error('codec bound');
   const format=`${codec}:${width}:${height}`;
   if(!state||state.format!==format){
    if(!key)throw Error('independent key required');
    fail(channel);state={pending:new Map(),format};channels.set(channel,state);
    const current=state;
    state.decoder=new VideoDecoder({output:frame=>{
     const timestamp=frame.timestamp,job=current.pending.get(timestamp);
     if(channels.get(channel)!==current||!job){frame.close();return;}
     const decodedAt=now();
     // Geometry is checked before a frame can enter the native track. Repair
     // outputs are validated by StripePresenter before its atomic canvas commit.
     if(job.sink&&!((frame.displayWidth===job.width&&frame.displayHeight===job.height)||(frame.displayWidth===job.cssWidth&&frame.displayHeight===job.cssHeight)||(job.cssWidth===1920&&job.cssHeight===1080&&frame.displayWidth===1280&&frame.displayHeight===720))){frame.close();fail(channel);return;}
     const deliver=async()=>{
      if(channels.get(channel)!==current){frame.close();return;}
      let image=frame,writtenAt;
      try{
       if(job.sink&&offscreenCtx&&!writer){
        const at=mono();
        const sustained=recentWrites.length>=6&&at-recentWrites[0]<150;
        const resized=offscreen.width!==job.width||offscreen.height!==job.height;
        if(sustained&&!hidden&&!rafStopped&&!frontOn&&!resized&&queuedDraws<=1&&vsyncWait){
         await vsyncWait;
         if(channels.get(channel)!==current){frame.close();return;}
        }
       }
       if(job.sink&&offscreenCtx&&!writer){
        if(offscreen.width!==job.width)offscreen.width=job.width;
        if(offscreen.height!==job.height)offscreen.height=job.height;
        const context=offscreenCtx;let rgb=null;
        if(frontOn&&own?.accepts(frame,job.width,job.height)){
         rgb=await own.convert(frame,job.width,job.height).catch(()=>null);
         if(channels.get(channel)!==current){frame.close();return;}
        }
        if(offscreenCtx===context&&!writer){
         if(rgb)context.putImageData(rgb,0,0);else context.drawImage(frame,0,0,job.width,job.height);
         toFront(job.reveal,job.width,job.height);
         const committedAt=now();
         lastWriteAt=mono();recentWrites.push(lastWriteAt);if(recentWrites.length>6)recentWrites.shift();
         if(recentWrites.length>=6&&lastWriteAt-recentWrites[0]<150&&queuedDraws<=1)armVsync();
         lastSinkFrame?.close();lastSinkFrame=frame.clone();
         frame.close();
         current.pending.delete(timestamp);
         self.postMessage({id:job.id,frame:null,decodedAt,committedAt,timestamp});
         return;
        }
       }
       if(job.sink&&writer){
        if(job.noReturn){
         // Prevent TCP-coalesced frames during sustained 60fps motion from overwriting each other
         // inside MediaStreamTrackGenerator before the compositor's 16.67ms vsync samples them.
         const at=mono();
         const sustained=recentWrites.length>=6&&at-recentWrites[0]<150;
         const gap=at-lastWriteAt;
         if(sustained&&current.pending.size<=2&&gap<11){
          const wait=Math.min(11-gap,9);
          if(wait>=1)await new Promise(resolve=>setTimeout(resolve,wait));
          if(channels.get(channel)!==current)return;
         }
         lastSinkFrame?.close();lastSinkFrame=frame.clone();
         const out=padForSink(frame,job.pad);
         try{await writer.ready;await writer.write(out);writtenAt=now();}
         finally{if(out!==frame)out.close();}
         lastWriteAt=mono();recentWrites.push(lastWriteAt);if(recentWrites.length>6)recentWrites.shift();
         if(channels.get(channel)!==current)return;
         current.pending.delete(timestamp);
         self.postMessage({id:job.id,frame:null,decodedAt,writtenAt,timestamp});
         return;
        }
        image=frame.clone();
        const out=padForSink(frame,job.pad);
        try{await writer.ready;await writer.write(out);writtenAt=now();}
        finally{if(out!==frame)out.close();}
       }
       if(channels.get(channel)!==current){image.close();return;}
       current.pending.delete(timestamp);
       if(job.noReturn){image.close();self.postMessage({id:job.id,frame:null,decodedAt,committedAt:now(),timestamp});}
       else self.postMessage({id:job.id,frame:image,decodedAt,writtenAt},[image]);
      }catch{if(!job.noReturn||image!==frame)image.close();fail(channel);}
      finally{if(job.noReturn||image!==frame)frame.close();}
     };
     // Track writes remain source-ordered even when writable backpressure waits.
     if(job.sink&&writer){writing=writing.then(deliver,deliver);}
     // A picture being converted or paced onto the worker canvas is never overtaken by the next one.
     else if(job.sink&&(own||offscreenCtx)){queuedDraws++;if(queuedDraws>1)wakeVsync();const run=()=>deliver().finally(()=>{queuedDraws--;});drawing=drawing.then(run,run);}else void deliver();
    },error:()=>{if(channels.get(channel)===current){if(current.pending.size===0)self.postMessage({id:null,error:'MD-DISPLAY: worker decode failed'});fail(channel);}}});
    const colorSpace=codec.startsWith('avc1.')?{primaries:'bt709',transfer:'bt709',matrix:'smpte170m',fullRange:false}:codec==='vp8'?{primaries:'bt709',transfer:'bt709',matrix:'bt709',fullRange:false}:undefined;
    state.decoder.configure({codec,codedWidth:width,codedHeight:height,optimizeForLatency:true,...(colorSpace?{colorSpace}:{})});
   }
   // MP-08/MP-10/MP-11: sparse damage/repairs make sequence a dependency
   // cursor, never a60Hz media clock. Native live tracks must see the actual
   // arrival cadence, including idle gaps. Break same-tick ties by1us.
   const timestamp=Math.max(Math.round((globalThis.performance?performance.now():Date.now())*1000),lastTimestamp+1);lastTimestamp=timestamp;
   state.pending.set(timestamp,data);
   state.decoder.decode(new EncodedVideoChunk({type:key?'key':'delta',timestamp,data:bytes}));
  }catch{fail(channel);self.postMessage({id,error:'MD-DISPLAY: worker decode failed'});}
 };
}
export class WorkerVideoDecoder {
 constructor(WorkerClass=globalThis.Worker){
  this.jobs=new Map();this.channels=new Map();this.next=0;this.closed=false;
  this.worker=new WorkerClass(new URL('./decoder-worker.mjs',import.meta.url),{type:'module',name:'MD-DISPLAY decoder'});
  this.worker.onmessage=({data})=>{const p=this.jobs.get(data.id);if(!p){data.frame?.close();return}clearTimeout(p.timer);this.jobs.delete(data.id);if(p.channel>=0)this.channels.set(p.channel,(this.channels.get(p.channel)??1)-1);if(data.error)p.reject(Error(data.error));else p.resolve(p.sink?{image:data.frame??null,decodedAt:data.decodedAt,writtenAt:data.writtenAt,committedAt:data.committedAt,timestamp:data.timestamp}:data.frame)};
  this.worker.onerror=()=>this.close();
 }
 setSink(writable){this.worker.postMessage({op:'sink',writable},[writable]);}
 setCanvas(canvas,options){this.worker.postMessage({op:'canvas',canvas,options},canvas?[canvas]:[]);}
 setFront(canvas){this.worker.postMessage({op:'front',canvas,on:false},[canvas]);}
 showFront(on){if(!this.closed)this.worker.postMessage({op:'front',on});}
 setHidden(hidden){if(!this.closed)this.worker.postMessage({op:'hidden',hidden:Boolean(hidden)});}
 writeSink(frame){if(!this.closed)this.worker.postMessage({op:'write',frame},[frame]);else frame?.close?.();}
 lastSinkFrame(){
  if(this.closed)return Promise.resolve(null);
  return new Promise(resolve=>{
   const id=++this.next,timer=setTimeout(()=>{this.jobs.delete(id);resolve(null);},2000);
   this.jobs.set(id,{channel:-1,sink:false,resolve:frame=>resolve(frame??null),reject:()=>resolve(null),timer});
   try{this.worker.postMessage({op:'last',id});}catch{clearTimeout(timer);this.jobs.delete(id);resolve(null);}
  });
 }
 decode(frame,bytes,channel=0,sink=false,noReturn=false,pad=null){
  if(this.closed||!Number.isSafeInteger(channel)||channel<0||channel>8||(this.channels.get(channel)??0)>=(channel===8?3:1)||this.jobs.size>=11)return Promise.reject(Error('MD-DISPLAY: worker decoder unavailable/busy'));
  return new Promise((resolve,reject)=>{
   const id=++this.next,timer=setTimeout(()=>{this.jobs.delete(id);this.channels.set(channel,(this.channels.get(channel)??1)-1);reject(Error('MD-DISPLAY: worker decode timeout'));this.close()},5000);
   this.jobs.set(id,{channel,sink,resolve,reject,timer});this.channels.set(channel,(this.channels.get(channel)??0)+1);
   try{this.worker.postMessage({id,channel,codec:frame.codec,key:frame.key,sequence:frame.sequence,width:frame.width,height:frame.height,cssWidth:frame.css_width,cssHeight:frame.css_height,...(frame.reveal===true?{reveal:true}:{}),...(pad?{pad}:{}),sink,noReturn,bytes},[bytes.buffer])}catch(error){clearTimeout(timer);this.jobs.delete(id);this.channels.set(channel,(this.channels.get(channel)??1)-1);reject(error);this.close()}
  });
 }
 reset(channel){
  for(const [id,p]of this.jobs)if(p.channel===channel){clearTimeout(p.timer);this.jobs.delete(id);this.channels.delete(channel);p.reject(Error('MD-DISPLAY: worker decoder reset'))}
  if(!this.closed)this.worker.postMessage({op:'reset',channel});
 }
 close(){if(this.closed)return;this.closed=true;for(const p of this.jobs.values()){clearTimeout(p.timer);p.reject(Error('MD-DISPLAY: decoder worker closed'))}this.jobs.clear();this.channels.clear();this.worker.terminate()}
}
export{OwnColours};
