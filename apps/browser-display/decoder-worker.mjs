// MP-08/MP-10/MP-11: one worker, eight repair chains and a <=3 video queue.
/** Row 1448: the smallest rectangle in which two I420 pictures differ, or null when they are equal. Rows are padded to
 * `stride` bytes (a multiple of 64; colour rows half of it). Whole words are compared, so its edges are even. */
function changedPart(next,shown,width,height,stride){
 let left=width,right=0,top=height,bottom=0;
 const plane=(from,words,rows,scale)=>{
  for(let y=0;y<rows;y++){
   const row=from+y*words,end=row+words;let differs=0;
   for(let i=row;i<end;i+=8)differs|=(next[i]^shown[i])|(next[i+1]^shown[i+1])|(next[i+2]^shown[i+2])|(next[i+3]^shown[i+3])|(next[i+4]^shown[i+4])|(next[i+5]^shown[i+5])|(next[i+6]^shown[i+6])|(next[i+7]^shown[i+7]);
   if(!differs)continue;
   let a=0,b=words-1;while(next[row+a]===shown[row+a])a++;while(next[row+b]===shown[row+b])b--;
   left=Math.min(left,a*4*scale);right=Math.max(right,(b+1)*4*scale);top=Math.min(top,y*scale);bottom=Math.max(bottom,(y+1)*scale);
  }
 };
 const luma=stride/4*height,colour=stride/8*(height/2);
 plane(0,stride/4,height,1);plane(luma,stride/8,height/2,2);plane(luma+colour,stride/8,height/2,2);
 right=Math.min(right,width);
 // A part of an I420 picture starts and ends on whole 2x2 colour blocks; the browser refuses any other.
 top&=~1;bottom=(bottom+1)&~1;
 return right>left&&bottom>top?{x:left,y:top,width:right-left,height:bottom-top}:null;
}
/** Row 1448: draws pictures on a canvas without a graphics card. There drawImage converts the whole 1920x1080 picture to
 * RGB for every small change (12-15 ms); this converts only the changed part. Pictures come in order, one at a time. */
class PartPainter {
 constructor(context){this.context=context;this.next=null;this.shown=null;this.size='';this.pixels=null;}
 /** The canvas no longer shows the last picture this painter drew. */
 forget(){this.size='';}
 async paint(frame,width,height){
  const whole=()=>{this.context.drawImage(frame,0,0,width,height);};
  const visible=frame.visibleRect;
  if(this.context===null||frame.format!=='I420'||width%2||height%2||visible?.width!==width||visible?.height!==height||visible.x||visible.y){this.forget();whole();return;}
  const stride=Math.ceil(width/64)*64,luma=stride*height,colour=luma/4,size=`${width}:${height}`;
  if(this.next?.byteLength!==luma*3/2){this.next=new Uint32Array(luma*3/8);this.shown=new Uint32Array(luma*3/8);this.forget();}
  const known=this.size===size;
  // A copy leaves the bytes behind each row as they are: after another width they would look like a change on every row.
  if(!known){this.next.fill(0);this.shown.fill(0);}
  // Until this picture is on the canvas, nothing may be compared with it.
  this.forget();
  await frame.copyTo(this.next,{layout:[{offset:0,stride},{offset:luma,stride:stride/2},{offset:luma+colour,stride:stride/2}]});
  const part=known?changedPart(this.next,this.shown,width,height,stride):{x:0,y:0,width,height};
  if(part&&part.width*part.height*2>width*height)whole();
  else if(part){
   const bytes=part.width*part.height*4;
   if(!this.pixels||this.pixels.byteLength<bytes)this.pixels=new ArrayBuffer(width*height*4);
   const pixels=new Uint8ClampedArray(this.pixels,0,bytes);
   await frame.copyTo(pixels,{format:'RGBX',rect:part});
   this.context.putImageData(new ImageData(pixels,part.width,part.height),part.x,part.y);
  }
  [this.next,this.shown]=[this.shown,this.next];this.size=size;
 }
}
const inWorker=typeof WorkerGlobalScope!=='undefined'&&globalThis instanceof WorkerGlobalScope;
if(inWorker){
 const channels=new Map();let writer=null,offscreen=null,offscreenCtx=null,parts=null,writing=Promise.resolve(),lastTimestamp=0,lastSinkFrame=null,lastWriteAt=-Infinity;
 const recentWrites=[];
 // Row 1448: the front canvas lies over the page copy for a moment after a click, empty. The first picture the kernel sends
 // for its own switch to video goes there straight from here; the page takes over with the sink canvas a little later.
 let front=null,frontOn=false,frontShown=false;
 const toFront=(reveal,width,height)=>{
  if(!frontOn||!front||!(frontShown||reveal))return;
  frontShown=true;
  if(front.canvas.width!==width)front.canvas.width=width;
  if(front.canvas.height!==height)front.canvas.height=height;
  front.drawImage(offscreen,0,0);
 };
 let noCard;
 // With a graphics card drawImage is the fast way and a copy back to memory the slow one.
 const withoutGraphicsCard=()=>{
  if(noCard===undefined){
   try{const gl=new OffscreenCanvas(1,1).getContext('webgl',{failIfMajorPerformanceCaveat:true});noCard=!gl;gl?.getExtension('WEBGL_lose_context')?.loseContext();}catch{noCard=false;}
  }
  return noCard;
 };
 const now=()=>globalThis.performance?performance.timeOrigin+performance.now():Date.now();
 const mono=()=>globalThis.performance?performance.now():Date.now();
 const retire=channel=>{const state=channels.get(channel);channels.delete(channel);if(state?.decoder?.state!=='closed')state?.decoder?.close();return state;};
 const fail=channel=>{const state=retire(channel);for(const job of state?.pending?.values()??[])self.postMessage({id:job.id,error:'MD-DISPLAY: worker decode failed'});};
 self.onmessage=({data})=>{
  if(data.op==='sink'){lastSinkFrame?.close();lastSinkFrame=null;lastWriteAt=-Infinity;recentWrites.length=0;offscreen=null;offscreenCtx=null;parts=null;writer=data.writable.getWriter();return;}
  if(data.op==='canvas'){lastSinkFrame?.close();lastSinkFrame=null;writer=null;offscreen=data.canvas??null;offscreenCtx=offscreen?offscreen.getContext('2d',data.options??{alpha:false}):null;parts=offscreenCtx&&withoutGraphicsCard()?new PartPainter(offscreenCtx):null;return;}
  if(data.op==='front'){
   if(data.canvas)front=data.canvas.getContext('2d');
   frontOn=data.on===true;frontShown=false;
   if(front&&!data.canvas)front.clearRect(0,0,front.canvas.width,front.canvas.height);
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
        const context=offscreenCtx,painter=parts;
        if(offscreen.width!==job.width){offscreen.width=job.width;painter?.forget();}
        if(offscreen.height!==job.height){offscreen.height=job.height;painter?.forget();}
        if(painter){
         try{await painter.paint(frame,job.width,job.height);}
         catch{parts=null;context.drawImage(frame,0,0,job.width,job.height);}
         if(channels.get(channel)!==current||offscreenCtx!==context){frame.close();return;}
        }else context.drawImage(frame,0,0,job.width,job.height);
        toFront(job.reveal,job.width,job.height);
        const committedAt=now();
        lastSinkFrame?.close();lastSinkFrame=frame.clone();
        frame.close();
        current.pending.delete(timestamp);
        self.postMessage({id:job.id,frame:null,decodedAt,committedAt,timestamp});
        return;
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
         await writer.ready;await writer.write(frame);writtenAt=now();
         lastWriteAt=mono();recentWrites.push(lastWriteAt);if(recentWrites.length>6)recentWrites.shift();
         if(channels.get(channel)!==current)return;
         current.pending.delete(timestamp);
         self.postMessage({id:job.id,frame:null,decodedAt,writtenAt,timestamp});
         return;
        }
        image=frame.clone();await writer.ready;await writer.write(frame);writtenAt=now();
       }
       if(channels.get(channel)!==current){image.close();return;}
       current.pending.delete(timestamp);
       self.postMessage({id:job.id,frame:image,decodedAt,writtenAt},[image]);
      }catch{if(!job.noReturn||image!==frame)image.close();fail(channel);}
      finally{if(job.noReturn||image!==frame)frame.close();}
     };
     // Track writes and part-wise painting remain source-ordered even when one of them waits.
     if(job.sink&&(writer||parts)){writing=writing.then(deliver,deliver);}else void deliver();
    },error:()=>{if(channels.get(channel)===current){if(current.pending.size===0)self.postMessage({id:null,error:'MD-DISPLAY: worker decode failed'});fail(channel);}}});
    state.decoder.configure({codec,codedWidth:width,codedHeight:height,optimizeForLatency:true,...(codec.startsWith('avc1.')?{colorSpace:{primaries:'bt709',transfer:'bt709',matrix:'smpte170m',fullRange:false}}:{})});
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
 writeSink(frame){if(!this.closed)this.worker.postMessage({op:'write',frame},[frame]);else frame?.close?.();}
 lastSinkFrame(){
  if(this.closed)return Promise.resolve(null);
  return new Promise(resolve=>{
   const id=++this.next,timer=setTimeout(()=>{this.jobs.delete(id);resolve(null);},2000);
   this.jobs.set(id,{channel:-1,sink:false,resolve:frame=>resolve(frame??null),reject:()=>resolve(null),timer});
   try{this.worker.postMessage({op:'last',id});}catch{clearTimeout(timer);this.jobs.delete(id);resolve(null);}
  });
 }
 decode(frame,bytes,channel=0,sink=false,noReturn=false){
  if(this.closed||!Number.isSafeInteger(channel)||channel<0||channel>8||(this.channels.get(channel)??0)>=(channel===8?3:1)||this.jobs.size>=11)return Promise.reject(Error('MD-DISPLAY: worker decoder unavailable/busy'));
  return new Promise((resolve,reject)=>{
   const id=++this.next,timer=setTimeout(()=>{this.jobs.delete(id);this.channels.set(channel,(this.channels.get(channel)??1)-1);reject(Error('MD-DISPLAY: worker decode timeout'));this.close()},5000);
   this.jobs.set(id,{channel,sink,resolve,reject,timer});this.channels.set(channel,(this.channels.get(channel)??0)+1);
   try{this.worker.postMessage({id,channel,codec:frame.codec,key:frame.key,sequence:frame.sequence,width:frame.width,height:frame.height,cssWidth:frame.css_width,cssHeight:frame.css_height,...(frame.reveal===true?{reveal:true}:{}),sink,noReturn,bytes},[bytes.buffer])}catch(error){clearTimeout(timer);this.jobs.delete(id);this.channels.set(channel,(this.channels.get(channel)??1)-1);reject(error);this.close()}
  });
 }
 reset(channel){
  for(const [id,p]of this.jobs)if(p.channel===channel){clearTimeout(p.timer);this.jobs.delete(id);this.channels.delete(channel);p.reject(Error('MD-DISPLAY: worker decoder reset'))}
  if(!this.closed)this.worker.postMessage({op:'reset',channel});
 }
 close(){if(this.closed)return;this.closed=true;for(const p of this.jobs.values()){clearTimeout(p.timer);p.reject(Error('MD-DISPLAY: decoder worker closed'))}this.jobs.clear();this.channels.clear();this.worker.terminate()}
}
export{changedPart,PartPainter};
