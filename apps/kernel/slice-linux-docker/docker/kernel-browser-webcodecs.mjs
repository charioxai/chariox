// MD-DISPLAY-02/04: private isolated-world encoder; source scripts cannot see it.
import {PortableEncoder} from './kernel-browser-display.mjs';
import {lowDelayBaselineKey} from './kernel-browser-h264.mjs';
import {randomUUID} from 'node:crypto';
function codecRuntime() {
 let encoder,pending,configuration,encoderShape,selected,busy=false,lastTimestamp=0,hardwareFailed=false,vp8NeedsBt709=false,i420Canvas=null,i420Ctx=null,i420Buffer=null,cropCanvas=null,cropCtx=null;
 const finish=(error,value)=>{const p=pending;pending=null;if(!p)return;clearTimeout(p.timer);error?p.reject(error):p.resolve(value)};
 const base64=bytes=>{let text='';for(let i=0;i<bytes.length;i+=8192)text+=String.fromCharCode(...bytes.subarray(i,i+8192));return btoa(text)};
 const decodeBase64=image=>{if(typeof Uint8Array.fromBase64==='function')return Uint8Array.fromBase64(image);const text=atob(image),bytes=new Uint8Array(text.length);for(let i=0;i<text.length;i++)bytes[i]=text.charCodeAt(i);return bytes};
 const resetEncoder=()=>{try{encoder?.close()}catch{}encoder=null;configuration=null;encoderShape=null};
 // Row 3241 (C4): on macOS, VideoToolbox realtime mode synchronously initializes Apple's rate controller,
 // blocking the GPU process for ~5 s on a cold launch (matching DirectVideoCapture).
 const makeConfig=(codec,width,height,bitrate,useSoftware,mac)=>({codec,width,height,framerate:60,bitrate:Math.floor(bitrate*.45),bitrateMode:'variable',latencyMode:mac&&!useSoftware?'quality':'realtime',hardwareAcceleration:useSoftware?'prefer-software':'prefer-hardware',...(codec.startsWith('avc')?{avc:{format:'annexb'}}:{})});
 // Row 1610: browsers such as Debian Chromium 147 convert RGB ImageBitmaps to BT.601 (smpte170m) for VP8 while
 // WebCodecs VideoDecoder defaults to BT.709, shifting motion colours until exact PNG repair settles. Convert to
 // explicit BT.709 limited-range I420 only when the browser's VP8 encoder reports a non-BT.709 matrix.
 const toBt709I420Frame=(bitmap,timestamp)=>{
  if(typeof OffscreenCanvas==='undefined')return null;
  const w=bitmap.width,h=bitmap.height;
  if(!i420Canvas||i420Canvas.width!==w||i420Canvas.height!==h){
   i420Canvas=new OffscreenCanvas(w,h);
   i420Ctx=i420Canvas.getContext('2d',{willReadFrequently:true});
   i420Buffer=null;
  }
  if(!i420Ctx)return null;
  i420Ctx.drawImage(bitmap,0,0);
  const rgba=i420Ctx.getImageData(0,0,w,h).data;
  const ySize=w*h,uvW=(w+1)>>1,uvH=(h+1)>>1,uvSize=uvW*uvH,total=ySize+uvSize*2;
  if(!i420Buffer||i420Buffer.length!==total)i420Buffer=new Uint8Array(total);
  const out=i420Buffer,uOff=ySize,vOff=ySize+uvSize;
  for(let y=0;y<h;y+=2){
   const y1=y+1<h?y+1:y,row0=y*w,row1=y1*w,uvRow=(y>>1)*uvW;
   for(let x=0;x<w;x+=2){
    const x1=x+1<w?x+1:x;
    const p00=(row0+x)<<2,p01=(row0+x1)<<2,p10=(row1+x)<<2,p11=(row1+x1)<<2;
    const r00=rgba[p00],g00=rgba[p00+1],b00=rgba[p00+2];
    const r01=rgba[p01],g01=rgba[p01+1],b01=rgba[p01+2];
    const r10=rgba[p10],g10=rgba[p10+1],b10=rgba[p10+2];
    const r11=rgba[p11],g11=rgba[p11+1],b11=rgba[p11+2];
    out[row0+x]=((47*r00+157*g00+16*b00+128)>>8)+16;
    if(x1!==x)out[row0+x1]=((47*r01+157*g01+16*b01+128)>>8)+16;
    if(y1!==y){
     out[row1+x]=((47*r10+157*g10+16*b10+128)>>8)+16;
     if(x1!==x)out[row1+x1]=((47*r11+157*g11+16*b11+128)>>8)+16;
    }
    const r=(r00+r01+r10+r11+2)>>2,g=(g00+g01+g10+g11+2)>>2,b=(b00+b01+b10+b11+2)>>2;
    const ui=uvRow+(x>>1);
    out[uOff+ui]=((-26*r-87*g+112*b+128)>>8)+128;
    out[vOff+ui]=((112*r-102*g-10*b+128)>>8)+128;
   }
  }
  return new VideoFrame(out,{format:'I420',codedWidth:w,codedHeight:h,timestamp,colorSpace:{primaries:'bt709',transfer:'bt709',matrix:'bt709',fullRange:false}});
 };
 const encodeFrame=(bitmap,config,keyFrame,timeoutMs=5000)=>{
  const signature=JSON.stringify(config);
  const shape=JSON.stringify([config.codec,config.width,config.height,config.hardwareAcceleration]);
  let needKey=Boolean(keyFrame);
  if(!encoder||encoderShape!==shape){
   resetEncoder();
   encoder=new VideoEncoder({output:(chunk,metadata)=>{try{if(chunk.byteLength>3*1024*1024)throw Error('output bound');const value=new Uint8Array(chunk.byteLength);chunk.copyTo(value);finish(null,{data_base64:base64(value),key:chunk.type==='key',acceleration:config.hardwareAcceleration,colorMatrix:metadata?.decoderConfig?.colorSpace?.matrix??null})}catch(error){finish(error)}},error:()=>{resetEncoder();finish(Error('encode failed'))}});
   try{encoder.configure(config);}catch(error){resetEncoder();throw error;}
   encoderShape=shape;configuration=signature;needKey=true;
  }else if(configuration!==signature){
   // Row 1218: reconfigure bitrate in place without tearing down/recreating the VideoEncoder context.
   try{encoder.configure(config);}catch(error){resetEncoder();throw error;}
   configuration=signature;needKey=true;
  }
  return new Promise((resolve,reject)=>{
   pending={resolve,reject,timer:setTimeout(()=>{resetEncoder();finish(Error('encode timeout'))},timeoutMs)};
   lastTimestamp=Math.max(lastTimestamp+1,Math.round(performance.now()*1000));
   const frame=(config.codec==='vp8'&&vp8NeedsBt709?toBt709I420Frame(bitmap,lastTimestamp):null)??new VideoFrame(bitmap,{timestamp:lastTimestamp});
   try{encoder.encode(frame,{keyFrame:needKey})}catch(error){resetEncoder();finish(error)}finally{frame.close()}
  });
 };
 const encodeWithBt709Check=async(bitmap,config,keyFrame,timeoutMs)=>{
  let result=await encodeFrame(bitmap,config,keyFrame,timeoutMs);
  if(config.codec==='vp8'&&!vp8NeedsBt709&&typeof result.colorMatrix==='string'&&result.colorMatrix!=='bt709'&&typeof OffscreenCanvas!=='undefined'){
   vp8NeedsBt709=true;
   resetEncoder();
   result=await encodeFrame(bitmap,config,true,timeoutMs);
  }
  const {colorMatrix:_ignore,...clean}=result;
  return clean;
 };
 const codec={
  close(){resetEncoder();i420Canvas=null;i420Ctx=null;i420Buffer=null;cropCanvas=null;cropCtx=null;finish(Error('closed'));selected=null;lastTimestamp=0},
  async probe({codec,preferSoftware,mac}){
   if(typeof VideoEncoder==='undefined')return false;
   const useSoftware=Boolean(preferSoftware||hardwareFailed);
   const base=makeConfig(codec,64,64,1_111_112,useSoftware,mac);
   if((await VideoEncoder.isConfigSupported(base).catch(()=>null))?.supported)return true;
   if(!useSoftware&&(await VideoEncoder.isConfigSupported(makeConfig(codec,64,64,1_111_112,true,mac)).catch(()=>null))?.supported)return true;
   return false;
  },
  async encode({image,bitrate,codec,reset,crop,preferSoftware,mac}){
   if(busy)throw Error('encoder busy');busy=true;
   const bytes=decodeBase64(image);
   let full,bitmap,closeBitmap=true;
   try{
    full=await createImageBitmap(new Blob([bytes]));
    if(crop){
     const {x,y,width,height,dstX,dstY,frameWidth,frameHeight}=crop;
     const partial=dstX!==undefined||dstY!==undefined||frameWidth!==undefined||frameHeight!==undefined;
     if(partial){
      if(typeof OffscreenCanvas==='undefined'||![x,y,width,height,dstX,dstY,frameWidth,frameHeight].every(Number.isSafeInteger))throw Error('crop bound');
      if(x<0||y<0||width<1||height<1||x+width>full.width||y+height>full.height)throw Error('crop bound');
      if(frameWidth<2||frameHeight<2||frameWidth%2!==0||frameHeight%2!==0||frameWidth>2560||frameHeight>2560||frameWidth*frameHeight>2560*1600)throw Error('crop bound');
      if(dstX<0||dstY<0||dstX+width>frameWidth||dstY+height>frameHeight)throw Error('crop bound');
      if(!cropCanvas||cropCanvas.width!==frameWidth||cropCanvas.height!==frameHeight){
       cropCanvas=new OffscreenCanvas(frameWidth,frameHeight);
       cropCtx=cropCanvas.getContext('2d',{alpha:false});
      }
      if(!cropCtx)throw Error('crop bound');
      cropCtx.fillStyle='#000';
      cropCtx.fillRect(0,0,frameWidth,frameHeight);
      cropCtx.drawImage(full,x,y,width,height,dstX,dstY,width,height);
      bitmap=cropCanvas;
      closeBitmap=false;
     }else{
      if(!Number.isSafeInteger(x)||!Number.isSafeInteger(y)||!Number.isSafeInteger(width)||!Number.isSafeInteger(height))throw Error('crop bound');
      const cw=width-(width%2),ch=height-(height%2);
      if(x<0||y<0||cw<2||ch<2||x+cw>full.width||y+ch>full.height||cw>2560||ch>2560||cw*ch>2560*1600)throw Error('crop bound');
      bitmap=await createImageBitmap(full,x,y,cw,ch);
     }
    }else{
     if(full.width>2560||full.height>2560||full.width*full.height>2560*1600)throw Error('geometry bound');
     bitmap=full;
     full=null;
    }
    const useSoftware=Boolean(preferSoftware||hardwareFailed);
    const requestSignature=JSON.stringify([codec,bitmap.width,bitmap.height,bitrate,useSoftware,Boolean(mac)]);
    let config=selected?.signature===requestSignature?selected.config:null;
    if(!config){
     config=makeConfig(codec,bitmap.width,bitmap.height,bitrate,useSoftware,mac);
     if(!(await VideoEncoder.isConfigSupported(config)).supported){
      if(useSoftware)throw Error('codec unavailable');
      config=makeConfig(codec,bitmap.width,bitmap.height,bitrate,true,mac);
      if(!(await VideoEncoder.isConfigSupported(config)).supported)throw Error('codec unavailable');
     }
     selected={signature:requestSignature,config};
    }
    try{
     const hwTimeoutMs=mac?8000:2000;
     return await encodeWithBt709Check(bitmap,config,reset,config.hardwareAcceleration==='prefer-hardware'?hwTimeoutMs:5000);
    }catch(error){
     // Row 1218: if hardware acceleration (e.g. VideoToolbox on macOS) fails or stalls mid-stream,
     // switch cleanly to prefer-software with an independent keyframe instead of killing the push pump.
     if(config.hardwareAcceleration!=='prefer-hardware')throw error;
     hardwareFailed=true;selected=null;resetEncoder();
     const swConfig=makeConfig(codec,bitmap.width,bitmap.height,bitrate,true,mac);
     if(!(await VideoEncoder.isConfigSupported(swConfig).catch(()=>null))?.supported)throw error;
     selected={signature:JSON.stringify([codec,bitmap.width,bitmap.height,bitrate,true,Boolean(mac)]),config:swConfig};
     return {...await encodeWithBt709Check(bitmap,swConfig,true,5000),softwareFallback:true};
    }
   }finally{if(closeBitmap)bitmap?.close();full?.close();busy=false}
  }
 };return codec;
}
const install=`(() => {
 const createCodec=${codecRuntime.toString()};
 if(typeof Worker==='undefined'){globalThis.charioxDisplayCodec=createCodec();return;}
 const code='const codec=('+createCodec.toString()+')();self.onmessage=async({data})=>{try{const fn=data.op==="probe"?codec.probe:codec.encode;self.postMessage({id:data.id,result:await fn(data.value)})}catch{self.postMessage({id:data.id,error:true})}};';
 let worker,pending,id=0,direct=null,workerAlive=false,closed=false,url;
 // Row 1218: pages with Trusted Types (YouTube) or strict worker-src CSP reject blob Workers even in an isolated world.
 // VideoEncoder and createImageBitmap already execute off the main thread in Chromium, so fall back to direct in-world codec.
 try{url=URL.createObjectURL(new Blob([code],{type:'text/javascript'}));worker=new Worker(url)}
 catch{globalThis.charioxDisplayCodec=createCodec();return;}
 finally{if(url)URL.revokeObjectURL(url)}
 const fail=()=>{const p=pending;pending=null;if(p){clearTimeout(p.timer);p.reject(Error('isolated worker failed'))}};
 worker.onerror=()=>{
  if(closed||workerAlive||direct){fail();return;}
  const p=pending;pending=null;if(p)clearTimeout(p.timer);
  try{worker.terminate()}catch{}
  direct=createCodec();
  if(p){Promise.resolve().then(()=>p.op==='probe'?direct.probe(p.value):direct.encode(p.value)).then(p.resolve,p.reject);}
 };
 worker.onmessage=({data})=>{workerAlive=true;const p=pending;if(!p||p.id!==data.id)return;pending=null;clearTimeout(p.timer);data.error?p.reject(Error('isolated worker failed')):p.resolve(data.result)};
 globalThis.charioxDisplayCodec={
  probe(value){if(closed)return Promise.reject(Error('closed'));if(direct)return direct.probe(value);if(pending)return Promise.reject(Error('encoder busy'));return new Promise((resolve,reject)=>{const job=++id,timer=setTimeout(fail,5000);pending={id:job,op:'probe',value,timer,resolve,reject};try{worker.postMessage({id:job,op:'probe',value})}catch{fail()}})},
  encode(value){if(closed)return Promise.reject(Error('closed'));if(direct)return direct.encode(value);if(pending)return Promise.reject(Error('encoder busy'));return new Promise((resolve,reject)=>{const job=++id,timer=setTimeout(fail,value?.mac?15000:10000);pending={id:job,op:'encode',value,timer,resolve,reject};try{worker.postMessage({id:job,op:'encode',value})}catch{fail()}})},
  close(){closed=true;fail();if(direct)direct.close();else worker.terminate()}
 };
})()`;
export class BrowserEncoder {
 constructor(browser,targetId,fallback=new PortableEncoder(),{preferSoftware=false,platform=process.platform}={}){this.worldName='chariox-kernel-display-codec-'+randomUUID();this.browser=browser;this.targetId=targetId;this.context=null;this.contextOff=null;this.fallback=fallback;this.preferSoftware=Boolean(preferSoftware);this.mac=platform==='darwin';this._hardwareFallback=false;this._acceleration=null;this._timing=null;this.fallbackOnly=false;this.consecutiveFailures=0;this.forceKey=false;this.closed=false;this.busy=false;}
 get nativeRevision(){return this.fallback?.nativeRevision;}
 get nativeDeliveredRevision(){return this.fallback?.nativeDeliveredRevision;}
 get nativeSession(){return this.fallback?.nativeSession;}
 get backend(){return this.fallback?.backend ?? 'webcodecs';}
 // Row 1218 Fix 4: WebCodecs retunes bitrate in-place; CreditBudget ramps must not force IDR cascades.
 get liveRateControl(){return !this.fallbackOnly;}
 get hardwareFallback(){return this._hardwareFallback||this.fallback?.hardwareFallback;}
 get converter(){return this.fallback?.converter;}
 get workers(){return this.fallback?.workers;}
 set timing(value){this._timing=value;if(this.fallback)this.fallback.timing=value;}
 discard(encoded){this.fallback?.discard?.(encoded)}
 adoptPacket(packet){this.fallback?.adoptPacket?.(packet)}
 handedOff(encoded){this.fallback?.handedOff?.(encoded)}
 retire(){this.fallback?.retire?.()}
 async encodeStripes(...args){if(!this.fallback)throw Error('MD-DISPLAY: stripes unavailable');return this.fallback.encodeStripes(...args)}
 // Row 1742: "no" from Chrome is final; no answer (a slow start, a navigation, a lost context) leaves probeUnanswered set.
 async probe(codec='avc1.420033'){
  this.probeUnanswered=false;
  if(this.closed)return false;
  try{
   const c=await this.contextFor();
   if(!c)return false;
   if(this.closed){this.probeUnanswered=true;return false;}
   const reply=await c.connection.send('Runtime.callFunctionOn',{executionContextId:c.id,functionDeclaration:'function(value){return globalThis.charioxDisplayCodec.probe(value)}',arguments:[{value:{codec,preferSoftware:this.preferSoftware||process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE==='1',mac:this.mac}}],awaitPromise:true,returnByValue:true},c.sessionId);
   this.probeUnanswered=Boolean(reply.exceptionDetails)||typeof reply.result?.value!=='boolean';
   return !this.probeUnanswered&&reply.result.value;
  }catch{this.probeUnanswered=true;return false;}
 }
 async contextFor(){
  const {connection,sessionId}=await this.browser.resolvePageTarget(this.targetId);
  // Row 1218: avoid a 60 Hz Page.getFrameTree CDP round-trip on live connections by caching the isolated world
  // and invalidating synchronously on top-frame navigation or execution-context destruction.
  if(this.context?.subscribed&&this.context.connection===connection&&this.context.sessionId===sessionId&&connection.isOpen?.()!==false)return this.context;
  const {frameTree}=await connection.send('Page.getFrameTree',{},sessionId);
  const frame=frameTree?.frame;
  if(!frame?.loaderId)throw Error('MD-DISPLAY: encoder source unavailable');
  if(this.context?.document===frame.loaderId&&this.context.connection===connection&&this.context.sessionId===sessionId)return this.context;
  await this.closeContext();
  // Chrome's error page cannot start a worker: it would stay in the target list, never answer, and time out every state read.
  if(frame.unreachableUrl!==undefined)return null;
  const {executionContextId}=await connection.send('Page.createIsolatedWorld',{frameId:frame.id,worldName:this.worldName,grantUniveralAccess:false},sessionId);
  const subscribed=typeof connection.subscribe==='function';
  let contextOff=null,invalidated=false;
  if(subscribed){
   contextOff=connection.subscribe(msg=>{
    if(msg.sessionId!==sessionId)return;
    if((msg.method==='Page.frameNavigated'&&!msg.params?.frame?.parentId)||msg.method==='Runtime.executionContextsCleared'||(msg.method==='Runtime.executionContextDestroyed'&&msg.params?.executionContextId===executionContextId)){
     invalidated=true;
     if(this.context?.id===executionContextId){this.context=null;this.contextOff?.();this.contextOff=null;}
    }
   });
  }
  let result;
  try{
   result=await connection.send('Runtime.evaluate',{expression:install,contextId:executionContextId,returnByValue:true},sessionId);
  }catch(error){
   contextOff?.();
   throw error;
  }
  if(this.closed){
   contextOff?.();
   await connection.send('Runtime.callFunctionOn',{executionContextId,functionDeclaration:'function(){globalThis.charioxDisplayCodec?.close()}',returnByValue:true},sessionId).catch(()=>{ /* best-effort teardown */ });
   throw Error('MD-DISPLAY: browser encoder closed');
  }
  if(invalidated||result.exceptionDetails){
   contextOff?.();
   if(invalidated&&!result.exceptionDetails){
    await connection.send('Runtime.callFunctionOn',{executionContextId,functionDeclaration:'function(){globalThis.charioxDisplayCodec?.close()}',returnByValue:true},sessionId).catch(()=>{ /* best-effort teardown */ });
   }
   throw Error('MD-DISPLAY: browser encoder unavailable');
  }
  this.contextOff=contextOff;
  this.context={connection,sessionId,id:executionContextId,document:frame.loaderId,subscribed};
  return this.context;
 }
 async encode(image,bitrate,reset=false,codec='vp09.00.10.08',regions=[],{crop}={}){
  if(this.closed)throw Error('MD-DISPLAY: browser encoder closed');
  if(this.busy)throw Object.assign(Error('MD-DISPLAY: browser encoder busy'),{busy:true});
  this.busy=true;
  try{
  const preferSoftware=this.preferSoftware||process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE==='1';
  if(this.fallback&&(typeof image==='object'||regions.length))return await this.fallback.encode(image,bitrate,reset,codec,regions,{crop});
  if(typeof image==='object'||regions.length)throw Error('MD-DISPLAY: browser encoder unsupported frame');
  if(this.fallbackOnly){if(!this.fallback)throw Error('MD-DISPLAY: browser codec failed');return await this.fallback.encode(image,bitrate,reset,codec,regions,{crop});}
  try{
   const c=await this.contextFor();
   if(this.closed)throw Error('MD-DISPLAY: browser encoder closed');
   if(!c){if(!this.fallback)throw Error('MD-DISPLAY: browser encoder unavailable');return await this.fallback.encode(image,bitrate,true,codec,regions,{crop});}
   const encodeTimeoutMs=this.mac&&!preferSoftware?16_000:10_000;
   const reply=await c.connection.send('Runtime.callFunctionOn',{executionContextId:c.id,functionDeclaration:'function(value){return globalThis.charioxDisplayCodec.encode(value)}',arguments:[{value:{image,bitrate,codec,reset:Boolean(reset||this.forceKey),crop,preferSoftware,mac:this.mac}}],awaitPromise:true,returnByValue:true},c.sessionId,{timeoutMs:encodeTimeoutMs});
   const result=reply.result?.value;
   if(this.closed||reply.exceptionDetails||typeof result?.data_base64!=='string'||result.data_base64.length>4*1024*1024||typeof result.key!=='boolean')throw Error('MD-DISPLAY: browser codec failed');
   if(result.softwareFallback===true){this.preferSoftware=true;this._hardwareFallback=true;}
   if(result.acceleration&&result.acceleration!==this._acceleration){
    this._acceleration=result.acceleration;
    this._timing?.(`webcodecs_${result.acceleration==='prefer-hardware'?'hw':'sw'}`,performance.timeOrigin+performance.now());
   }
   this.consecutiveFailures=0;this.forceKey=false;
   const data_base64=this.mac&&result.key&&result.acceleration==='prefer-hardware'?lowDelayBaselineKey(result.data_base64):result.data_base64;
   return {data_base64,key:result.key};
  }catch(error){
   // Switching backend must start an independent frame, never reuse its delta base.
   await this.closeContext();
   if(this.closed)throw Error('MD-DISPLAY: browser encoder closed');
   if(!this.fallback||this.fallback.unavailable){
    // Row 1218: when BrowserEncoder is the sole usable encoder (macOS / no PyAV), recover cleanly from transient
    // frame/world errors with a fresh keyframe instead of permanently bricking the push pump.
    this.forceKey=true;
    if(++this.consecutiveFailures<=3)throw Object.assign(Error('MD-DISPLAY: browser codec retry'),{busy:true});
    throw error;
   }
   try{
    const encoded=await this.fallback.encode(image,bitrate,true,codec,regions,{crop});
    this.fallbackOnly=true;
    return encoded;
   }catch(fallbackError){
    if(this.fallback.unavailable){
     this.fallback=null;
     this.forceKey=true;
     if(++this.consecutiveFailures<=3)throw Object.assign(Error('MD-DISPLAY: browser codec retry'),{busy:true});
    }
    throw fallbackError;
   }
  }
  }finally{this.busy=false}
 }
 async closeContext(){this.contextOff?.();this.contextOff=null;const c=this.context;this.context=null;if(c)await c.connection.send('Runtime.callFunctionOn',{executionContextId:c.id,functionDeclaration:'function(){globalThis.charioxDisplayCodec?.close()}',returnByValue:true},c.sessionId).catch(()=>{});}
 async close(){this.closed=true;const results=await Promise.allSettled([this.closeContext(),this.fallback?.close?.()]);const failed=results.find(result=>result.status==='rejected');if(failed)throw failed.reason;}
}
