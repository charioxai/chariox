// MD-DISPLAY-02/04: private isolated-world encoder; source scripts cannot see it.
import {PortableEncoder} from './kernel-browser-display.mjs';
import {randomUUID} from 'node:crypto';
function codecRuntime() {
 let encoder,pending,configuration,encoderShape,selected,busy=false,lastTimestamp=0,hardwareFailed=false;
 const finish=(error,value)=>{const p=pending;pending=null;if(!p)return;clearTimeout(p.timer);error?p.reject(error):p.resolve(value)};
 const base64=bytes=>{let text='';for(let i=0;i<bytes.length;i+=8192)text+=String.fromCharCode(...bytes.subarray(i,i+8192));return btoa(text)};
 const decodeBase64=image=>{if(typeof Uint8Array.fromBase64==='function')return Uint8Array.fromBase64(image);const text=atob(image),bytes=new Uint8Array(text.length);for(let i=0;i<text.length;i++)bytes[i]=text.charCodeAt(i);return bytes};
 const resetEncoder=()=>{try{encoder?.close()}catch{}encoder=null;configuration=null;encoderShape=null};
 const makeConfig=(codec,width,height,bitrate,useSoftware)=>({codec,width,height,framerate:60,bitrate:Math.floor(bitrate*.45),bitrateMode:'variable',latencyMode:'realtime',hardwareAcceleration:useSoftware?'prefer-software':'prefer-hardware',...(codec.startsWith('avc')?{avc:{format:'annexb'}}:{})});
 const encodeFrame=(bitmap,config,keyFrame,timeoutMs=5000)=>{
  const signature=JSON.stringify(config);
  const shape=JSON.stringify([config.codec,config.width,config.height,config.hardwareAcceleration]);
  let needKey=Boolean(keyFrame);
  if(!encoder||encoderShape!==shape){
   resetEncoder();
   encoder=new VideoEncoder({output:chunk=>{try{if(chunk.byteLength>3*1024*1024)throw Error('output bound');const value=new Uint8Array(chunk.byteLength);chunk.copyTo(value);finish(null,{data_base64:base64(value),key:chunk.type==='key',acceleration:config.hardwareAcceleration})}catch(error){finish(error)}},error:()=>{resetEncoder();finish(Error('encode failed'))}});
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
   const frame=new VideoFrame(bitmap,{timestamp:lastTimestamp});
   try{encoder.encode(frame,{keyFrame:needKey})}catch(error){resetEncoder();finish(error)}finally{frame.close()}
  });
 };
 const codec={
  close(){resetEncoder();finish(Error('closed'));selected=null;lastTimestamp=0},
  async probe({codec,preferSoftware}){
   if(typeof VideoEncoder==='undefined')return false;
   const useSoftware=Boolean(preferSoftware||hardwareFailed);
   const base=makeConfig(codec,64,64,1_111_112,useSoftware);
   if((await VideoEncoder.isConfigSupported(base).catch(()=>null))?.supported)return true;
   if(!useSoftware&&(await VideoEncoder.isConfigSupported({...base,hardwareAcceleration:'prefer-software'}).catch(()=>null))?.supported)return true;
   return false;
  },
  async encode({image,bitrate,codec,reset,crop,preferSoftware}){
   if(busy)throw Error('encoder busy');busy=true;
   const bytes=decodeBase64(image);
   let full,bitmap;
   try{
    full=await createImageBitmap(new Blob([bytes]));
    if(crop){
     const {x,y,width,height}=crop;
     if(!Number.isSafeInteger(x)||!Number.isSafeInteger(y)||!Number.isSafeInteger(width)||!Number.isSafeInteger(height))throw Error('crop bound');
     const cw=width-(width%2),ch=height-(height%2);
     if(x<0||y<0||cw<2||ch<2||x+cw>full.width||y+ch>full.height||cw>2560||ch>2560||cw*ch>2560*1600)throw Error('crop bound');
     bitmap=await createImageBitmap(full,x,y,cw,ch);
    }else{
     if(full.width>2560||full.height>2560||full.width*full.height>2560*1600)throw Error('geometry bound');
     bitmap=full;
     full=null;
    }
    const useSoftware=Boolean(preferSoftware||hardwareFailed);
    const requestSignature=JSON.stringify([codec,bitmap.width,bitmap.height,bitrate,useSoftware]);
    let config=selected?.signature===requestSignature?selected.config:null;
    if(!config){
     config=makeConfig(codec,bitmap.width,bitmap.height,bitrate,useSoftware);
     if(!(await VideoEncoder.isConfigSupported(config)).supported){
      if(useSoftware)throw Error('codec unavailable');
      config={...config,hardwareAcceleration:'prefer-software'};
      if(!(await VideoEncoder.isConfigSupported(config)).supported)throw Error('codec unavailable');
     }
     selected={signature:requestSignature,config};
    }
    try{
     return await encodeFrame(bitmap,config,reset,config.hardwareAcceleration==='prefer-hardware'?2000:5000);
    }catch(error){
     // Row 1218: if hardware acceleration (e.g. VideoToolbox on macOS) fails or stalls mid-stream,
     // switch cleanly to prefer-software with an independent keyframe instead of killing the push pump.
     if(config.hardwareAcceleration!=='prefer-hardware')throw error;
     hardwareFailed=true;selected=null;resetEncoder();
     const swConfig=makeConfig(codec,bitmap.width,bitmap.height,bitrate,true);
     if(!(await VideoEncoder.isConfigSupported(swConfig).catch(()=>null))?.supported)throw error;
     selected={signature:JSON.stringify([codec,bitmap.width,bitmap.height,bitrate,true]),config:swConfig};
     return {...await encodeFrame(bitmap,swConfig,true,5000),softwareFallback:true};
    }
   }finally{bitmap?.close();full?.close();busy=false}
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
  encode(value){if(closed)return Promise.reject(Error('closed'));if(direct)return direct.encode(value);if(pending)return Promise.reject(Error('encoder busy'));return new Promise((resolve,reject)=>{const job=++id,timer=setTimeout(fail,10000);pending={id:job,op:'encode',value,timer,resolve,reject};try{worker.postMessage({id:job,op:'encode',value})}catch{fail()}})},
  close(){closed=true;fail();if(direct)direct.close();else worker.terminate()}
 };
})()`;
export class BrowserEncoder {
 constructor(browser,targetId,fallback=new PortableEncoder(),{preferSoftware=false}={}){this.worldName='chariox-kernel-display-codec-'+randomUUID();this.browser=browser;this.targetId=targetId;this.context=null;this.contextOff=null;this.fallback=fallback;this.preferSoftware=Boolean(preferSoftware);this._hardwareFallback=false;this._acceleration=null;this._timing=null;this.fallbackOnly=false;this.consecutiveFailures=0;this.forceKey=false;this.closed=false;this.busy=false;}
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
   const reply=await c.connection.send('Runtime.callFunctionOn',{executionContextId:c.id,functionDeclaration:'function(value){return globalThis.charioxDisplayCodec.probe(value)}',arguments:[{value:{codec,preferSoftware:this.preferSoftware||process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE==='1'}}],awaitPromise:true,returnByValue:true},c.sessionId);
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
   const reply=await c.connection.send('Runtime.callFunctionOn',{executionContextId:c.id,functionDeclaration:'function(value){return globalThis.charioxDisplayCodec.encode(value)}',arguments:[{value:{image,bitrate,codec,reset:Boolean(reset||this.forceKey),crop,preferSoftware}}],awaitPromise:true,returnByValue:true},c.sessionId);
   const result=reply.result?.value;
   if(this.closed||reply.exceptionDetails||typeof result?.data_base64!=='string'||result.data_base64.length>4*1024*1024||typeof result.key!=='boolean')throw Error('MD-DISPLAY: browser codec failed');
   if(result.softwareFallback===true){this.preferSoftware=true;this._hardwareFallback=true;}
   if(result.acceleration&&result.acceleration!==this._acceleration){
    this._acceleration=result.acceleration;
    this._timing?.(`webcodecs_${result.acceleration==='prefer-hardware'?'hw':'sw'}`,performance.timeOrigin+performance.now());
   }
   this.consecutiveFailures=0;this.forceKey=false;
   return {data_base64:result.data_base64,key:result.key};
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
