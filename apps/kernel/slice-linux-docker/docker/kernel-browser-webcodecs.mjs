// MD-DISPLAY-02/04: private isolated-world encoder; source scripts cannot see it.
import {PortableEncoder} from './kernel-browser-display.mjs';
import {randomUUID} from 'node:crypto';
function codecRuntime() {
 let encoder,pending,configuration,selected,busy=false;
 const finish=(error,value)=>{const p=pending;pending=null;if(!p)return;clearTimeout(p.timer);error?p.reject(error):p.resolve(value)};
 const base64=bytes=>{let text='';for(let i=0;i<bytes.length;i+=8192)text+=String.fromCharCode(...bytes.subarray(i,i+8192));return btoa(text)};
 const codec={
  close(){encoder?.close();encoder=null;finish(Error('closed'));configuration=null;selected=null},
  async probe({codec,preferSoftware}){
   if(typeof VideoEncoder==='undefined')return false;
   const hw=preferSoftware?'prefer-software':'prefer-hardware';
   const base={codec,width:64,height:64,framerate:60,bitrate:500_000,bitrateMode:'variable',latencyMode:'realtime',hardwareAcceleration:hw,...(codec.startsWith('avc')?{avc:{format:'annexb'}}:{})};
   if((await VideoEncoder.isConfigSupported(base).catch(()=>null))?.supported)return true;
   if(!preferSoftware&&(await VideoEncoder.isConfigSupported({...base,hardwareAcceleration:'prefer-software'}).catch(()=>null))?.supported)return true;
   return false;
  },
  async encode({image,bitrate,codec,reset,crop,preferSoftware}){
   if(busy)throw Error('encoder busy');busy=true;
   const text=atob(image),bytes=new Uint8Array(text.length);for(let i=0;i<text.length;i++)bytes[i]=text.charCodeAt(i);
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
    const requestSignature=JSON.stringify([codec,bitmap.width,bitmap.height,bitrate,Boolean(preferSoftware)]);
    let config=selected?.signature===requestSignature?selected.config:null;
    if(!config){config={codec,width:bitmap.width,height:bitmap.height,framerate:60,bitrate:Math.floor(bitrate*.45),bitrateMode:'variable',latencyMode:'realtime',hardwareAcceleration:preferSoftware?'prefer-software':'prefer-hardware',...(codec.startsWith('avc')?{avc:{format:'annexb'}}:{})};
    if(!(await VideoEncoder.isConfigSupported(config)).supported){if(preferSoftware)throw Error('codec unavailable');config.hardwareAcceleration='prefer-software';if(!(await VideoEncoder.isConfigSupported(config)).supported)throw Error('codec unavailable');}
     selected={signature:requestSignature,config};
    }
    const signature=JSON.stringify(config);
    if(!encoder||configuration!==signature){
     encoder?.close();encoder=new VideoEncoder({output:chunk=>{try{if(chunk.byteLength>3*1024*1024)throw Error('output bound');const value=new Uint8Array(chunk.byteLength);chunk.copyTo(value);finish(null,{data_base64:base64(value),key:chunk.type==='key'})}catch(error){finish(error)}},error:()=>finish(Error('encode failed'))});
     encoder.configure(config);configuration=signature;
    }
    return await new Promise((resolve,reject)=>{
     pending={resolve,reject,timer:setTimeout(()=>finish(Error('encode timeout')),5000)};const frame=new VideoFrame(bitmap,{timestamp:Math.round(performance.now()*1000)});
     try{encoder.encode(frame,{keyFrame:reset})}catch(error){finish(error)}finally{frame.close()}
    });
   }finally{bitmap?.close();full?.close();busy=false}
  }
 };return codec;
}
const install=`(() => {
 const createCodec=${codecRuntime.toString()};
 if(typeof Worker==='undefined'){globalThis.charioxDisplayCodec=createCodec();return;}
 const code='const codec=('+createCodec.toString()+')();self.onmessage=async({data})=>{try{const fn=data.op==="probe"?codec.probe:codec.encode;self.postMessage({id:data.id,result:await fn(data.value)})}catch{self.postMessage({id:data.id,error:true})}};';
 let worker,pending,id=0;
 const url=URL.createObjectURL(new Blob([code],{type:'text/javascript'}));
 try{worker=new Worker(url)}finally{URL.revokeObjectURL(url)}
 const fail=()=>{const p=pending;pending=null;if(p){clearTimeout(p.timer);p.reject(Error('isolated worker failed'))}};
 worker.onerror=fail;
 worker.onmessage=({data})=>{const p=pending;if(!p||p.id!==data.id)return;pending=null;clearTimeout(p.timer);data.error?p.reject(Error('isolated worker failed')):p.resolve(data.result)};
 globalThis.charioxDisplayCodec={
  probe(value){if(pending)return Promise.reject(Error('encoder busy'));return new Promise((resolve,reject)=>{const job=++id,timer=setTimeout(fail,5000);pending={id:job,timer,resolve,reject};try{worker.postMessage({id:job,op:'probe',value})}catch{fail()}})},
  encode(value){if(pending)return Promise.reject(Error('encoder busy'));return new Promise((resolve,reject)=>{const job=++id,timer=setTimeout(fail,5000);pending={id:job,timer,resolve,reject};try{worker.postMessage({id:job,op:'encode',value})}catch{fail()}})},
  close(){fail();worker.terminate()}
 };
})()`;
export class BrowserEncoder {
 constructor(browser,targetId,fallback=new PortableEncoder(),{preferSoftware=false}={}){this.worldName='chariox-kernel-display-codec-'+randomUUID();this.browser=browser;this.targetId=targetId;this.context=null;this.fallback=fallback;this.preferSoftware=Boolean(preferSoftware);this.fallbackOnly=false;this.closed=false;this.busy=false;}
 get nativeRevision(){return this.fallback?.nativeRevision;}
 get nativeDeliveredRevision(){return this.fallback?.nativeDeliveredRevision;}
 get nativeSession(){return this.fallback?.nativeSession;}
 get backend(){return this.fallback?.backend ?? 'webcodecs';}
 get hardwareFallback(){return this.fallback?.hardwareFallback;}
 get converter(){return this.fallback?.converter;}
 get workers(){return this.fallback?.workers;}
 set timing(value){if(this.fallback)this.fallback.timing=value;}
 discard(encoded){this.fallback?.discard?.(encoded)}
 adoptPacket(packet){this.fallback?.adoptPacket?.(packet)}
 handedOff(encoded){this.fallback?.handedOff?.(encoded)}
 retire(){this.fallback?.retire?.()}
 async encodeStripes(...args){if(!this.fallback)throw Error('MD-DISPLAY: stripes unavailable');return this.fallback.encodeStripes(...args)}
 async probe(codec='avc1.420033'){
  if(this.closed)return false;
  try{
   const c=await this.contextFor();
   if(!c||this.closed)return false;
   const reply=await c.connection.send('Runtime.callFunctionOn',{executionContextId:c.id,functionDeclaration:'function(value){return globalThis.charioxDisplayCodec.probe(value)}',arguments:[{value:{codec,preferSoftware:this.preferSoftware||process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE==='1'}}],awaitPromise:true,returnByValue:true},c.sessionId);
   return !reply.exceptionDetails&&reply.result?.value===true;
  }catch{return false;}
 }
 async contextFor(){
  const {connection,sessionId}=await this.browser.resolvePageTarget(this.targetId);
  const {frameTree}=await connection.send('Page.getFrameTree',{},sessionId);
  const frame=frameTree?.frame;
  if(!frame?.loaderId)throw Error('MD-DISPLAY: encoder source unavailable');
  if(this.context?.document===frame.loaderId)return this.context;
  await this.closeContext();
  // Chrome's error page cannot start a worker: it would stay in the target list, never answer, and time out every state read.
  if(frame.unreachableUrl!==undefined)return null;
  const {executionContextId}=await connection.send('Page.createIsolatedWorld',{frameId:frame.id,worldName:this.worldName,grantUniveralAccess:false},sessionId);
  this.context={connection,sessionId,id:executionContextId,document:frame.loaderId};
  const result=await connection.send('Runtime.evaluate',{expression:install,contextId:executionContextId,returnByValue:true},sessionId);
  if(this.closed){await this.closeContext();throw Error('MD-DISPLAY: browser encoder closed');}
  if(result.exceptionDetails){this.context=null;throw Error('MD-DISPLAY: browser encoder unavailable');}
  return this.context;
 }
 async encode(image,bitrate,reset=false,codec='vp09.00.10.08',regions=[],{crop}={}){
  if(this.closed)throw Error('MD-DISPLAY: browser encoder closed');
  if(this.busy)throw Object.assign(Error('MD-DISPLAY: browser encoder busy'),{busy:true});
  this.busy=true;
  try{
  const preferSoftware=this.preferSoftware||process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE==='1';
  if(this.fallback&&(typeof image==='object'||regions.length||process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE==='1'))return await this.fallback.encode(image,bitrate,reset,codec,regions,{crop});
  if(typeof image==='object'||regions.length)throw Error('MD-DISPLAY: browser encoder unsupported frame');
  if(this.fallbackOnly){if(!this.fallback)throw Error('MD-DISPLAY: browser codec failed');return await this.fallback.encode(image,bitrate,reset,codec,regions,{crop});}
  try{
   const c=await this.contextFor();
   if(this.closed)throw Error('MD-DISPLAY: browser encoder closed');
   if(!c){if(!this.fallback)throw Error('MD-DISPLAY: browser encoder unavailable');return await this.fallback.encode(image,bitrate,true,codec,regions,{crop});}
   const reply=await c.connection.send('Runtime.callFunctionOn',{executionContextId:c.id,functionDeclaration:'function(value){return globalThis.charioxDisplayCodec.encode(value)}',arguments:[{value:{image,bitrate,codec,reset,crop,preferSoftware}}],awaitPromise:true,returnByValue:true},c.sessionId);
   const result=reply.result?.value;
   if(this.closed||reply.exceptionDetails||typeof result?.data_base64!=='string'||result.data_base64.length>4*1024*1024||typeof result.key!=='boolean')throw Error('MD-DISPLAY: browser codec failed');
   return result;
  }catch(error){
   // Switching backend must start an independent frame, never reuse its delta base.
   await this.closeContext();this.fallbackOnly=true;
   if(this.closed)throw Error('MD-DISPLAY: browser encoder closed');
   if(!this.fallback)throw error;
   return await this.fallback.encode(image,bitrate,true,codec,regions,{crop});
  }
  }finally{this.busy=false}
 }
 async closeContext(){const c=this.context;this.context=null;if(c)await c.connection.send('Runtime.callFunctionOn',{executionContextId:c.id,functionDeclaration:'function(){globalThis.charioxDisplayCodec?.close()}',returnByValue:true},c.sessionId).catch(()=>{});}
 async close(){this.closed=true;const results=await Promise.allSettled([this.closeContext(),this.fallback?.close?.()]);const failed=results.find(result=>result.status==='rejected');if(failed)throw failed.reason;}
}
