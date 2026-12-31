// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: whole video goes to the compositor; repairs keep an
// canvas overlay until the next complete decoded video image (key or delta).
// No producer or protection-policy changes.
const SUSTAINED_FRAMES=8,SUSTAINED_MS=250,SUSTAINED_WAITING=3,FIRST_PRESENT_MS=250,FRONT_MS=1200;
export class VideoSink {
 constructor(canvas,onTiming,{direct=false,paced=false,offscreen=false,skipDraw=false,sinkWritable=null,sinkFactory=null}={}){
  this.canvas=canvas;this.onTiming=onTiming;this.overlayRevision=0;this.direct=direct;this.paced=paced&&direct;this.offscreen=Boolean(offscreen)&&direct&&!this.paced;this.workerCanvas=false;this.skipDraw=Boolean(skipDraw);this.sinkWritable=sinkWritable??null;this.sinkFactory=typeof sinkFactory==='function'?sinkFactory:null;this.externalSink=false;this.canvasFull=false;this.skippedDraw=false;this.frameDrawn=false;this.pending=[];this.closed=false;this.overlayActive=false;this.presentationJobs=new Map();this.presentationMarks=new Map();this.lastPresentedTimestamp=-Infinity;
  this.visibility=()=>{const hidden=Boolean(canvas.ownerDocument?.hidden);this.decoder?.setHidden?.(hidden);if(hidden){if(this.raf!==undefined)this.cancelRaf?.(this.raf);this.endFrame();this.commitPending(false);}};
  canvas.ownerDocument?.addEventListener?.('visibilitychange',this.visibility);
 }
 setup(decoder){
  if(this.decoder===decoder)return Boolean(this.track||this.externalSink);
  this.freeze();this.stopTrack();this.decoder=decoder;
  decoder?.setHidden?.(Boolean(this.canvas.ownerDocument?.hidden));
  const writable=this.sinkFactory?this.sinkFactory():this.sinkWritable;
  if(!this.sinkFactory)this.sinkWritable=null;
  if(writable){
   this.externalSink=true;
   decoder.setSink(writable);
   if(this.canvas.dataset)this.canvas.dataset.displaySink='worker-track';
   return true;
  }
  this.externalSink=false;
  const document=this.canvas.ownerDocument,parent=this.canvas.parentElement;
  if(!document?.createElement||!parent)return false;
  let track;
  if(!this.direct&&globalThis.MediaStreamTrackGenerator&&globalThis.MediaStream){
   try{track=new MediaStreamTrackGenerator({kind:'video'});decoder.setSink(track.writable);}
   catch{track?.stop();track=null;}
  }
  const video=document.createElement(track?'video':'canvas');
  // MP-08/MP-10/MP-11: video pixels use this sibling, not the repair overlay.
  // Interactive Tab displays render directly onto a worker-owned OffscreenCanvas (avoiding main-thread
  // 1920x1080 drawImage and rAF stalls); paced page crops stay vsync-synced; Chrome UI keeps desynchronized:true.
  let workerCanvas=false;
  if(this.offscreen&&!track&&typeof video.transferControlToOffscreen==='function'&&typeof decoder?.setCanvas==='function'){
   try{const transferred=video.transferControlToOffscreen();decoder.setCanvas(transferred,{alpha:false});workerCanvas=true;}
   catch{workerCanvas=false;}
  }
  this.workerCanvas=workerCanvas;this.workerDrawn=false;
  if(this.direct&&!this.paced&&!track&&!workerCanvas)video.getContext?.('2d',{desynchronized:true});
  this.track=track;this.video=video;
  if(this.canvas.dataset){delete this.canvas.dataset.displayPresentedSequence;delete this.canvas.dataset.displayCommittedAt;}
  if(track){video.muted=true;video.autoplay=true;video.playsInline=true;video.srcObject=new MediaStream([track]);}
  video.setAttribute?.('aria-hidden','true');
  const sinkKind=track?'track':workerCanvas?'worker-canvas':'canvas';
  if(this.canvas.dataset)this.canvas.dataset.displaySink=sinkKind;
  if(video.dataset)video.dataset.displaySink=sinkKind;
  Object.assign(video.style,{position:'absolute',pointerEvents:'none'});
  if(document.defaultView?.getComputedStyle(parent).position==='static'){this.parent=parent;this.parentPosition=parent.style.position;parent.style.position='relative';}
  this.canvasOpacity=this.canvas.style.opacity;this.canvasBackground=this.canvas.style.background;this.canvas.style.background='transparent';
  if(document.defaultView?.getComputedStyle(this.canvas).position==='static'){this.canvasPosition=this.canvas.style.position;this.canvas.style.position='relative';}
  parent.insertBefore(video,this.canvas);
  // Row 1448: see armFront. Its own canvas, so nothing about the sink canvas changes.
  let front=null;
  if(workerCanvas&&typeof decoder.setFront==='function'){
   try{front=document.createElement('canvas');front.width=1;front.height=1;decoder.setFront(front.transferControlToOffscreen());}catch{front=null;}
  }
  if(front){front.hidden=true;front.setAttribute?.('aria-hidden','true');Object.assign(front.style,{position:'absolute',pointerEvents:'none'});parent.insertBefore(front,this.canvas);}
  this.front=front;
  const applyStyle=(el,next)=>{for(const [k,v] of Object.entries(next))if(el.style[k]!==v)el.style[k]=v;};
  const sync=()=>{
   if(video.hidden!==this.canvas.hidden)video.hidden=this.canvas.hidden;
   if(front&&!front.hidden){
    if(!this.canvas.hidden)this.dropFrontAfterPaint();
    // Back to the page copy before the front canvas had left: it must not stay over the living page.
    else if(this.frontLeaving)this.dropFront();
   }
   // While both video and front canvases are hidden (pure Mirror2 mode), nothing paints on either
   // sibling: skip getComputedStyle/offset* reflows and style writes until one becomes visible.
   if(this.canvas.hidden&&(!front||front.hidden))return;
   const style=document.defaultView?.getComputedStyle(this.canvas);
   const objectFit=style?.objectFit??'fill';
   const zIndex=style?.zIndex&&style.zIndex!=='auto'?style.zIndex:'';
   if(!this.canvas.hidden){
    const box={
     left:`${this.canvas.offsetLeft??0}px`,
     top:`${this.canvas.offsetTop??0}px`,
     width:`${this.canvas.offsetWidth??this.canvas.width}px`,
     height:`${this.canvas.offsetHeight??this.canvas.height}px`,
     objectFit,
     visibility:style?.visibility&&style.visibility!=='visible'?style.visibility:'',
     display:style?.display==='none'?'none':'',
     zIndex,
    };
    applyStyle(video,box);
    if(front&&!front.hidden)applyStyle(front,{...box,zIndex:zIndex||'1'});
    return;
   }
   // The front canvas is on the screen exactly while the sink canvas is still hidden. A hidden element measures 0x0 and
   // "not displayed", so take the place the page has already given it.
   // The page copy's frame has layer 1 and makes no layer group of its own: without a number the canvas lies under it, unseen.
   // It keeps that layer until it leaves: the page copy is still there for two frames after the sink canvas is shown.
   const own=this.canvas.style;
   applyStyle(front,{left:own.left||'0px',top:own.top||'0px',width:own.width||'100%',height:own.height||'100%',objectFit,visibility:'',display:'',zIndex:zIndex||'1'});
  };
  this.sync=sync;
  sync();
  if(globalThis.ResizeObserver){this.resize=new ResizeObserver(sync);this.resize.observe(this.canvas);this.resize.observe(parent);}
  if(globalThis.MutationObserver){
   this.mutation=new MutationObserver(records=>{
    if(!records||records.some(record=>record.target!==this.canvas||!(record.attributeName?.startsWith('data-display-')||record.attributeName?.startsWith('data-stream-'))))sync();
   });
   for(let node=this.canvas;node;node=node.parentElement)this.mutation.observe(node,{attributes:true});
  }
  // Row 487: a new media element shows nothing until it presents its first frame. The overlay keeps the picture it holds
  // (the frozen last frame of the stream this one replaces) until then, so a reconnect never shows an empty pane.
  // A new canvas sink (direct region crops: a desynchronized context) reaches the screen on its own schedule too.
  this.retiredRevision=undefined;this.awaitingFirst=true;clearTimeout(this.firstTimer);this.firstTimer=undefined;this.firstRevision=undefined;
  if(track){this.observePresentation(video);video.play().catch(()=>{});}
  return Boolean(track);
 }
 // Row 1448: the first picture after the kernel's switch to video waited for the page: its decode, the message that ends the
 // page copy, that copy's teardown and a style change, about 40 ms. For a short time after a click, an empty canvas lies over
 // the page copy; the worker puts the marked picture there itself. It leaves once the sink canvas is on the screen.
 armFront(ms=FRONT_MS){
  if(this.closed||!this.front||!this.canvas.hidden)return;
  clearTimeout(this.frontTimer);this.frontTimer=setTimeout(()=>this.dropFront(),ms);
  if(!this.front.hidden)return;
  this.decoder.showFront(true);this.front.hidden=false;this.sync?.();
 }
 dropFront(){
  clearTimeout(this.frontTimer);this.frontTimer=undefined;this.frontLeaving=false;this.frontTurn=undefined;
  if(!this.front||this.front.hidden)return;
  this.front.hidden=true;this.decoder?.showFront?.(false);
 }
 // The page copy goes two frames after the sink canvas is shown (video-uncover.ts). The worker empties the front canvas on its
 // own schedule, so it stays two frames longer: else the old page could be seen through it for a moment.
 dropFrontAfterPaint(){
  if(this.frontLeaving)return;
  const view=this.canvas.ownerDocument?.defaultView,front=this.front;this.frontLeaving=true;clearTimeout(this.frontTimer);this.frontTimer=undefined;
  if(!view?.requestAnimationFrame||this.canvas.ownerDocument.hidden){this.dropFront();return;}
  const mine=this.frontTurn={};let left=4;
  const turn=()=>{if(this.front!==front||this.frontTurn!==mine)return;if(--left)view.requestAnimationFrame(turn);else this.dropFront();};
  view.requestAnimationFrame(turn);
 }
 restoreStyle(){
  if(this.canvasPosition!==undefined){if(this.canvas.style.position==='relative')this.canvas.style.position=this.canvasPosition;this.canvasPosition=undefined;}
  if(this.canvasOpacity!==undefined)this.canvas.style.opacity=this.canvasOpacity;
  if(this.canvasBackground!==undefined)this.canvas.style.background=this.canvasBackground;
  if(this.parent){this.parent.style.position=this.parentPosition;this.parent=null;}
 }
 // MP-08/MP-10/MP-11: writer completion only queues pixels. Join rVFC's
 // exact media timestamp to the decoded image, including callbacks arriving
 // before the worker reply. These bounded maps hold numeric metadata only.
 observePresentation(video){
  if(this.closed||this.video!==video||!video.requestVideoFrameCallback)return;
  this.videoCallback=video.requestVideoFrameCallback((_now,metadata)=>{
   if(this.closed||this.video!==video)return;
   this.firstPresented();
   const timestamp=Math.round(metadata.mediaTime*1000000);
   if(Number.isSafeInteger(timestamp)&&Number.isFinite(metadata.presentationTime)){
    const mark={committedAt:performance.timeOrigin+metadata.presentationTime,expectedDisplayAt:performance.timeOrigin+metadata.expectedDisplayTime,presentedFrames:metadata.presentedFrames};
    this.presentationMarks.set(timestamp,mark);
    this.publishPresentation(timestamp);
    while(this.presentationMarks.size>32)this.presentationMarks.delete(this.presentationMarks.keys().next().value);
   }
   this.observePresentation(video);
  });
 }
 firstPresented(){if(!this.awaitingFirst)return;this.awaitingFirst=false;clearTimeout(this.firstTimer);this.firstTimer=undefined;if(!this.closed&&this.firstRevision!==undefined&&this.overlayRevision===this.firstRevision)this.retireOverlay();this.firstRevision=undefined;}
 publishPresentation(timestamp){
  const job=this.presentationJobs.get(timestamp),mark=this.presentationMarks.get(timestamp);
  if(!job||!mark)return;
  this.presentationJobs.delete(timestamp);this.presentationMarks.delete(timestamp);
  Object.assign(job.outcome,mark);
  if(timestamp>this.lastPresentedTimestamp&&this.canvas.dataset){this.lastPresentedTimestamp=timestamp;this.canvas.dataset.displayPresentedSequence=String(job.sequence);this.canvas.dataset.displayCommittedAt=String(mark.committedAt);}
  this.onTiming('client_present',job.outcome.writtenAt,{sequence:job.sequence,...mark,decodedAt:job.outcome.decodedAt,writtenAt:job.outcome.writtenAt,mediaTimestamp:timestamp});
  for(const [older,pending]of this.presentationJobs)if(older<timestamp){this.presentationJobs.delete(older);this.onTiming('client_present_drop',pending.outcome.decodedAt,{sequence:pending.sequence});}
 }
 stopTrack(){this.sync=null;if(this.videoCallback!==undefined)this.video?.cancelVideoFrameCallback?.(this.videoCallback);this.videoCallback=undefined;this.presentationJobs.clear();this.presentationMarks.clear();this.lastPresentedTimestamp=-Infinity;this.resize?.disconnect();this.mutation?.disconnect();this.resize=null;this.mutation=null;this.track?.stop();this.track=null;this.workerCanvas=false;clearTimeout(this.frontTimer);this.frontTimer=undefined;this.front?.remove();this.front=null;if(this.video){this.video.pause?.();this.video.srcObject=null;this.video.remove();this.video=null;}this.restoreStyle();}
 // Called only after the ordered video job passed the worker geometry check.
 async commit(result,frame){
  const image=result.image??result;
  if(this.closed)return {drawn:false};
  const decodedAt=result.decodedAt??performance.timeOrigin+performance.now();
  if(result.writtenAt!==undefined){
   this.canvasFull=false;
   if(image)this.remember(image);
   else{this.last?.close();this.last=null;}
   if(this.awaitingFirst&&this.video?.requestVideoFrameCallback){
    // The first frame of a new element: retire the overlay when it is on screen, or FIRST_PRESENT_MS after the first write at
    // most (armed once). Only what the overlay held at this write retires: a repair drawn after it is newer than this frame.
    this.firstRevision=this.overlayRevision;
    this.firstTimer??=setTimeout(()=>this.firstPresented(),FIRST_PRESENT_MS);
   }else this.retireOverlay();
   const ts=image?.timestamp??result.timestamp;
   const outcome={decodedAt,writtenAt:result.writtenAt,drawn:true,...(Number.isSafeInteger(ts)?{mediaTimestamp:ts}:{})};
   if(Number.isSafeInteger(ts)&&this.video?.requestVideoFrameCallback){
    this.presentationJobs.set(ts,{sequence:frame.sequence,outcome});
    this.publishPresentation(ts);
    while(this.presentationJobs.size>32)this.presentationJobs.delete(this.presentationJobs.keys().next().value);
   }
   return outcome;
  }
  if(result.committedAt!==undefined){
   const hadFrozen=this.overlayActive||this.canvasFull||this.canvas.dataset?.displayFrozen==='1';
   this.canvasFull=false;this.workerDrawn=true;
   this.last?.close();this.last=null;
   if(this.awaitingFirst&&this.video&&hadFrozen){
    this.firstRevision=this.overlayRevision;this.firstTimer??=setTimeout(()=>this.firstPresented(),FIRST_PRESENT_MS);
    const view=this.canvas.ownerDocument?.defaultView;
    if(view?.requestAnimationFrame)view.requestAnimationFrame(()=>view.requestAnimationFrame(()=>this.firstPresented()));
    else this.firstPresented();
   }else{this.awaitingFirst=false;this.retireOverlay();}
   return {decodedAt,committedAt:result.committedAt,drawn:true};
  }
  return new Promise(resolve=>{
   this.pending.push({image,frame,decodedAt,resolve});
   if(this.raf!==undefined)return;
   const view=this.canvas.ownerDocument?.defaultView??globalThis;
   // Hidden documents cannot run rAF. Preserve their latest base immediately:
   // the presenter advances/ACKs the cursor and retires the borrowed images.
   if(this.canvas.ownerDocument?.hidden){this.commitPending(false);return;}
   // MP-08/MP-10/MP-11: an intermediate region canvas is copied into a
   // visible surface by onPresented; only that surface needs a paint boundary.
   if(this.paced&&this.direct){this.commitPaced(view);return;}
   if(this.direct||this.canvas.isConnected===false){this.commitPending(true);return;}
   this.cancelRaf=view.cancelAnimationFrame?.bind(view)??clearTimeout;
   const commit=()=>this.commitPending(!this.canvas.ownerDocument?.hidden);
   this.raf=view.requestAnimationFrame?view.requestAnimationFrame(commit):setTimeout(commit,0);
  });
 }
 // vidlat r39: a page crop shows one decoded frame per compositor frame. Frames that arrive within
 // one frame used to overwrite each other (~15 % of the draws never reached the screen); each later
 // one now waits for the next frame. Decode-ahead hands over several at once: only the newest of them waits.
 commitPaced(view){
  // Sparse updates (typing) keep one waiting frame, so a burst never queues the page up behind the compositor. Sustained motion
  // (video, a long scroll) delivers near the display rate and its jitter must not cost frames: up to three may wait.
  const waiting=this.sustained()?SUSTAINED_WAITING:1;
  while(this.frameDrawn&&this.pending.length>waiting){const job=this.pending.shift();job.resolve({drawn:false,decodedAt:job.decodedAt});this.onTiming('client_present_drop',job.decodedAt);}
  if(!this.frameDrawn){this.frameDrawn=true;this.armFrame(view);this.commitOldest();return;}
  this.armFrame(view);
 }
 // At least SUSTAINED_FRAMES commits within SUSTAINED_MS: the page is in continuous motion.
 sustained(){
  const now=performance.now(),recent=this.recent??=[];
  recent.push(now);if(recent.length>SUSTAINED_FRAMES)recent.shift();
  return recent.length===SUSTAINED_FRAMES&&now-recent[0]<SUSTAINED_MS;
 }
 armFrame(view){
  if(this.frameRaf!==undefined||!view.requestAnimationFrame)return;
  this.cancelFrame=view.cancelAnimationFrame?.bind(view);
  // A document whose animation frames do not run (throttled or detached) must not hold decoded frames: a timer ends the frame too.
  let ended=false,timer;
  const end=()=>{
   if(ended)return;ended=true;clearTimeout(timer);
   this.frameRaf=undefined;this.frameDrawn=false;
   if(this.closed||!this.pending.length)return;
   // Paced page crops use a compositor-synchronized 2D canvas (or skipDraw track), so committing
   // synchronously inside rAF avoids setTimeout(0) timer clamping and gives the compositor the full vsync budget.
   this.frameDrawn=true;this.armFrame(view);
   this.commitOldest();
  };
  this.frameRaf=view.requestAnimationFrame(end);
  timer=setTimeout(()=>{if(!ended){this.cancelFrame?.(this.frameRaf);end();}},50);
  this.frameTimer=()=>{ended=true;clearTimeout(timer);};
 }
 endFrame(){if(this.frameRaf!==undefined)this.cancelFrame?.(this.frameRaf);this.frameTimer?.();this.frameRaf=undefined;this.frameDrawn=false;}
 commitOldest(){const job=this.pending.shift();if(!job)return;const rest=this.pending;this.pending=[job];this.commitPending(true);this.pending=rest;}
 commitPending(visible){
  this.raf=undefined;const jobs=this.pending.splice(0),latest=jobs.at(-1);
  if(!latest)return;
  if(!this.closed){
   const {image,frame}=latest,target=this.video??this.canvas;
   if(target.width!==frame.width)target.width=frame.width;
   if(target.height!==frame.height)target.height=frame.height;
   if(this.skipDraw){this.skippedDraw=target===this.canvas;}
   else{target.getContext('2d').drawImage(image,0,0,frame.width,frame.height);if(target===this.canvas)this.skippedDraw=false;}
   this.canvasFull=false;
   // Row 487: the first frame of a new sink canvas is drawn now but composited on a later frame (desynchronized): the overlay
   // (the frozen previous picture) retires two animation frames later, or FIRST_PRESENT_MS after this draw at most.
   if(this.awaitingFirst&&target!==this.canvas){
    this.firstRevision=this.overlayRevision;this.firstTimer??=setTimeout(()=>this.firstPresented(),FIRST_PRESENT_MS);
    const view=this.canvas.ownerDocument?.defaultView;
    if(view?.requestAnimationFrame)view.requestAnimationFrame(()=>view.requestAnimationFrame(()=>this.firstPresented()));
   }else this.retireOverlay();
   this.remember(image);
  }
  const committedAt=visible?performance.timeOrigin+performance.now():undefined;
  for(const job of jobs){const drawn=!this.closed&&visible&&job===latest;job.resolve({drawn,decodedAt:job.decodedAt,committedAt});if(!drawn&&!this.closed)this.onTiming('client_present_drop',job.decodedAt);}
 }
 ensureExternalSink(getDecoder){if(!this.closed&&(!this.externalSink||!this.decoder||this.decoder.closed)&&(this.sinkFactory||this.sinkWritable)&&typeof getDecoder==='function')this.setup(getDecoder());}
 writeExternalFrame(frame){if(!this.closed&&this.externalSink&&this.decoder?.writeSink)this.decoder.writeSink(frame);else frame?.close?.();}
 async syncLast(){
  if(this.closed||(!this.externalSink&&!this.workerCanvas)||this.canvasFull||this.last||!this.decoder?.lastSinkFrame)return;
  const frame=await this.decoder.lastSinkFrame();
  if(this.closed){frame?.close?.();return;}
  if(frame){this.last?.close();this.last=frame;}
 }
 remember(image){this.last?.close();this.last=image.clone?.();}
 /** The complete picture on the screen. A worker's canvas hands no picture back; the canvas itself can still be drawn from. */
 shownPicture(){return this.last??(this.workerCanvas&&this.workerDrawn?this.video:null);}
 retireOverlay(){
  if(!this.video&&!this.track)return;
  if(this.retiredRevision===this.overlayRevision)return;
  // A codec delta reconstructs a complete image. Earlier exact repairs and
  // scroll moves belong to the old image, even when no new key is needed.
  // Clear the bitmap too: snapshots and later patches must not revive it.
  this.canvas.getContext('2d').clearRect(0,0,this.canvas.width,this.canvas.height);
  this.canvas.style.background='transparent';this.canvas.style.opacity='0';this.overlayActive=false;
  if(this.canvas.dataset)delete this.canvas.dataset.displayFrozen;
  this.retiredRevision=this.overlayRevision;
 }
 overlay(frame,partial=false){
  if(!this.video&&!this.track){
   if(this.skippedDraw||this.externalSink){
    this.skippedDraw=false;
    if(partial&&!this.canvasFull){
     if(this.last){
      if(this.canvas.width!==frame.width)this.canvas.width=frame.width;
      if(this.canvas.height!==frame.height)this.canvas.height=frame.height;
      this.canvas.getContext('2d').drawImage(this.last,0,0,frame.width,frame.height);
     }else if(this.externalSink){
      throw Error('MD-DISPLAY: repair base lost; subscribe afresh');
     }
    }
    this.canvasFull=true;
   }
   return;
  }
  this.overlayRevision=(this.overlayRevision??0)+1;
  if(this.canvas.width!==frame.width)this.canvas.width=frame.width;
  if(this.canvas.height!==frame.height)this.canvas.height=frame.height;
  if(!this.overlayActive){
   this.canvas.getContext('2d').clearRect(0,0,frame.width,frame.height);
   this.canvas.style.background='transparent';
   this.canvas.style.opacity=this.canvasOpacity??'';this.overlayActive=true;
  }
 }
 snapshot(context){
  if(this.externalSink&&this.canvasFull){
   context.globalCompositeOperation='copy';
   context.drawImage(this.canvas,0,0,this.canvas.width,this.canvas.height);
   context.globalCompositeOperation='source-over';
   return true;
  }
  let drew=false;
  const shown=this.shownPicture();
  if((this.video||this.track||this.skippedDraw||this.externalSink)&&shown){context.globalCompositeOperation='copy';context.drawImage(shown,0,0,this.canvas.width,this.canvas.height);context.globalCompositeOperation='source-over';drew=true;}
  if((!this.video&&!this.track&&!this.skippedDraw&&!this.externalSink)||this.overlayActive){context.drawImage(this.canvas,0,0);drew=true;}
  return drew;
 }
 freeze(){
  if((this.video||this.track||this.skippedDraw||this.externalSink)&&this.shownPicture()&&!this.canvasFull){
   const copy=new OffscreenCanvas(this.canvas.width,this.canvas.height);this.snapshot(copy.getContext('2d'));
   this.canvas.getContext('2d').drawImage(copy,0,0);copy.width=1;copy.height=1;
   this.skippedDraw=false;this.canvasFull=true;
   if(this.canvas.dataset)this.canvas.dataset.displayFrozen='1';
  }
 }
 close({preserveFrame=false}={}){
  if(preserveFrame)this.freeze();
  this.closed=true;clearTimeout(this.firstTimer);this.firstTimer=undefined;this.awaitingFirst=false;this.canvas.ownerDocument?.removeEventListener?.('visibilitychange',this.visibility);if(this.raf!==undefined)this.cancelRaf?.(this.raf);this.raf=undefined;this.endFrame();commitHidden(this.pending);
  this.last?.close();this.last=null;this.stopTrack();
 }
}
function commitHidden(jobs){for(const job of jobs.splice(0)){job.resolve({drawn:false,decodedAt:job.decodedAt});}}
