// MP-08/MP-10/MP-11: use real presenter teardown, not a no-op close fixture.
import test from 'node:test';import assert from 'node:assert/strict';
const {BrowserDisplayPresenter,attachBrowserDisplay}=await import(process.env.MD_PRESENTER_SOURCE??'./presenter.mjs');
test('MP-08/MP-10 recovery frees decoders while retaining the painted canvas',()=>{
 const canvas={width:1280,height:800};const p=new BrowserDisplayPresenter(canvas,{generation:1,tab_id:'t',subscription_id:'s'});let freed=0;
 p.decoder={close:()=>freed++};p.close({preserveFrame:true});
 assert.equal(freed,1);assert.equal(p.closed,true);assert.deepEqual([canvas.width,canvas.height],[1280,800]);
 p.close();assert.deepEqual([canvas.width,canvas.height],[1,1]);
});
test('MP-08/MP-10 subscription recovery forwards preserveFrame to actual presenter',async()=>{
 const canvas={width:1280,height:800};const transport={kernelProtocolVersion:491,displayEventEncoding:'CXD1',subscribeDisplay:async()=>{},unsubscribeDisplay:async()=>{},onEvent:()=>()=>{},request:async({KernelBrowser:{command}})=>({KernelBrowser:{result:command.op==='display_subscribe'?{subscription_id:'s',generation:1}:{push:'running'}}})};
 const stream=await attachBrowserDisplay(canvas,transport,{tab_id:'t',generation:1});
 await stream.close({preserveFrame:true});assert.deepEqual([canvas.width,canvas.height],[1280,800]);
});
test('MP-08/MP-10 failed replacement registration preserves previous paint',async()=>{
 const canvas={width:1280,height:800};const transport={kernelProtocolVersion:491,displayEventEncoding:'CXD1',subscribeDisplay:async()=>{throw Error('relay disconnected')},onEvent:()=>()=>{},request:async({KernelBrowser:{command}})=>({KernelBrowser:{result:command.op==='display_subscribe'?{subscription_id:'s',generation:1}:{}}})};
 await assert.rejects(attachBrowserDisplay(canvas,transport,{tab_id:'t',generation:1}),/relay disconnected/);
 assert.deepEqual([canvas.width,canvas.height],[1280,800]);
});
test('MP-08/MP-10 protocol 525 transient teardown parks the producer and returns a bounded resume hint',async()=>{
 const commands=[],hints=[],canvas={width:1280,height:800};
 const transport={kernelProtocolVersion:525,displayEventEncoding:'CXD1',subscribeDisplay:async()=>{},unsubscribeDisplay:async()=>{},onEvent:()=>()=>{},request:async({KernelBrowser:{command}})=>{commands.push(command);return {KernelBrowser:{result:command.op==='display_subscribe'?{subscription_id:'old',generation:7}:{push:'running'}}}}};
 const display=await attachBrowserDisplay(canvas,transport,{tab_id:'tab',generation:7},{onResumeHint:hint=>hints.push(hint)});
 await display.close({preserveFrame:true});
 try{
  assert(commands.some(c=>c.op==='display_suspend'));assert(!commands.some(c=>c.op==='unsubscribe'));
  assert.equal(hints.at(-1).subscription_id,'old');assert.equal(hints.at(-1).generation,7);
  assert(hints.at(-1).expiresAt>performance.now()&&hints.at(-1).expiresAt<=performance.now()+5000);
  assert.deepEqual([canvas.width,canvas.height],[1280,800]);
 }finally{await display.close()}
});
test('MP-08/MP-11 replacement delivery repeats admission instead of replaying an opening grant',async()=>{
 const commands=[],registered=[],canvas={width:1280,height:800};
 const transport={kernelProtocolVersion:525,displayEventEncoding:'CXD1',subscribeDisplay:async binding=>registered.push(binding.subscription_id),unsubscribeDisplay:async()=>{},onEvent:()=>()=>{},request:async({KernelBrowser:{command}})=>{commands.push(command);return {KernelBrowser:{result:command.op==='display_resume'?{subscription_id:'fresh',generation:7,resumed:true}:{push:'running'}}}}};
 const display=await attachBrowserDisplay(canvas,transport,{tab_id:'tab',generation:7},{resumeHint:{subscription_id:'old',generation:7,targetKey:JSON.stringify(['tab',7]),desktop:false,device_scale_factor:1,expiresAt:performance.now()+5000}});
 try{assert.equal(commands[0].op,'display_resume');assert.equal(commands[0].subscription_id,'old');
 assert.deepEqual(registered,['fresh']);}finally{await display.close()}
});

test('MP-08/MP-10/MP-11 first independent push during registration reaches the presenter',async()=>{
 const previous=BrowserDisplayPresenter.prototype.present,seen=[],listeners=new Set();
 BrowserDisplayPresenter.prototype.present=async function(frame){this.sequence=frame.sequence;return true};
 const binding={subscription_id:'fresh',generation:7},frame={subscription_id:'fresh',generation:7,sequence:1,kind:'png',width:1280,height:800,data:new Uint8Array([1])};
 const transport={kernelProtocolVersion:535,displayEventEncoding:'CXD1',onEvent:fn=>{listeners.add(fn);return()=>listeners.delete(fn)},
  subscribeDisplay:async()=>{for(const listener of listeners)listener({event:'kernel_browser_frame',subscription_id:'fresh',frame})},unsubscribeDisplay:async()=>{},
  request:async({KernelBrowser:{command}})=>({KernelBrowser:{result:command.op==='display_subscribe'?binding:{push:'running'}}})};
 let stream;
 try{
  stream=await attachBrowserDisplay({width:1280,height:800},transport,{tab_id:'tab',generation:7},{onPresented:frame=>seen.push(frame.sequence)});
  await new Promise(resolve=>setTimeout(resolve,20));
  assert.deepEqual(seen,[1],'MP-10 do not lose the first independently decoded frame in the registration listener gap');
 }finally{await stream?.close();BrowserDisplayPresenter.prototype.present=previous}
});

for(const [independent,size,count,expected] of [[true,1,12,[9,10,11,12]],[false,1,12,[13]],[true,4*1024*1024,3,[3]]])test(`MP-08/MP-10 registration bursts recover with ${independent?'independent':'dependent'} frames of ${size} bytes`,async()=>{
 const previous=BrowserDisplayPresenter.prototype.present,listeners=new Set(),seen=[],acks=[];
 BrowserDisplayPresenter.prototype.present=async function(frame){this.sequence=frame.sequence;return true};
 const event=sequence=>({event:'kernel_browser_frame',subscription_id:'fresh',frame:{subscription_id:'fresh',generation:7,sequence,kind:independent?'png':'video',key:false,data:new Uint8Array(size)}});
 const transport={kernelProtocolVersion:540,displayEventEncoding:'CXD1',initialPush:true,
  onEvent:fn=>{listeners.add(fn);return()=>listeners.delete(fn)},
  subscribeDisplay:async()=>{for(let n=1;n<=count;n++)for(const listener of listeners)listener(event(n))},unsubscribeDisplay:async()=>{},
  request:async({KernelBrowser:{command}})=>{if(command.op==='display_ack')acks.push(command);return {KernelBrowser:{result:command.op==='display_subscribe'?{subscription_id:'fresh',generation:7}:{push:'running'}}}}};
 let stream;
 try{
  stream=await attachBrowserDisplay({width:1280,height:800},transport,{tab_id:'tab',generation:7},{onPresented:frame=>seen.push(frame.sequence)});
  if(!independent){
   assert.ok(acks.some(ack=>ack.lost),'a discarded dependency requests an independent frame');
   assert.deepEqual(seen,[],'dependent frames cannot paint after the registration window overflows');
   const key={...event(13),frame:{...event(13).frame,kind:'png'}};
   for(const listener of listeners)listener(key);
  }
  for(let n=0;n<50;n++)await Promise.resolve();
  assert.deepEqual(seen,expected,'only the bounded independently decodable suffix paints on the same binding');
  assert.equal(stream.error,null);
 }finally{await stream?.close();BrowserDisplayPresenter.prototype.present=previous}
});

test('resize_rebind failure or invalid geometry does not mutate presenter.binding before commit',async()=>{
 const binding={subscription_id:'s',generation:1,tab_id:'t',source_kind:'region',binding_id:'r',document_id:'d',sequence:1,device_scale_factor:1,css_width:320,css_height:200,resize_rebind:true};
 const canvas={width:320,height:200,style:{},getContext:()=>({clearRect(){},drawImage(){}})};
 const prior={Worker:globalThis.Worker,OffscreenCanvas:globalThis.OffscreenCanvas,createImageBitmap:globalThis.createImageBitmap};
 globalThis.Worker=class{};
 globalThis.OffscreenCanvas=class{constructor(w,h){this.width=w;this.height=h}getContext(){return {drawImage(){}}}};
 globalThis.createImageBitmap=async()=>({width:320,height:200,close(){}});
 const presenter=new BrowserDisplayPresenter(canvas,{...binding});
 try{
  assert.throws(()=>presenter.validate({subscription_id:'s',generation:1,tab_id:'t',document_id:'',sequence:1,binding_sequence:2,kind:'png',css_width:400,css_height:240,width:400,height:240,device_scale_factor:1},0),/geometry\/binding/);
  assert.deepEqual([presenter.binding.sequence,presenter.binding.css_width,presenter.binding.css_height],[1,320,200]);
  await presenter.present({subscription_id:'s',generation:1,tab_id:'t',document_id:'d',sequence:1,kind:'png',css_width:320,css_height:200,width:320,height:200,device_scale_factor:1,data:new Uint8Array([1])});
  presenter.getWorkerDecoder=()=>({closed:false,setSink(){},decode:async()=>{throw Error('MD-DISPLAY: worker decode failed')}});
  await assert.rejects(presenter.present({subscription_id:'s',generation:1,tab_id:'t',document_id:'d',sequence:2,binding_sequence:2,kind:'video',codec:'vp8',key:true,css_width:400,css_height:240,width:400,height:240,device_scale_factor:1,data:new Uint8Array([1])}),/worker decode failed/);
  assert.deepEqual([presenter.binding.sequence,presenter.binding.css_width,presenter.binding.css_height],[1,320,200]);
  assert.equal(await presenter.present({subscription_id:'s',generation:1,tab_id:'t',document_id:'d',sequence:3,kind:'png',css_width:320,css_height:200,width:320,height:200,device_scale_factor:1,data:new Uint8Array([1])}),true);
 }finally{presenter.close();Object.assign(globalThis,prior)}
});

test('video delta without prior video key or after worker decode failure rejects as video base lost before worker dispatch',async()=>{
 const binding={subscription_id:'s',generation:1,tab_id:'t',source_kind:'region',binding_id:'r',document_id:'d',sequence:1,device_scale_factor:1,css_width:320,css_height:200,resize_rebind:true};
 const canvas={width:320,height:200,style:{},getContext:()=>({clearRect(){},drawImage(){}})};
 const prior={Worker:globalThis.Worker,OffscreenCanvas:globalThis.OffscreenCanvas,createImageBitmap:globalThis.createImageBitmap};
 globalThis.Worker=class{};
 globalThis.OffscreenCanvas=class{constructor(w,h){this.width=w;this.height=h}getContext(){return {drawImage(){}}}};
 globalThis.createImageBitmap=async()=>({width:320,height:200,close(){}});
 const presenter=new BrowserDisplayPresenter(canvas,{...binding});
 let workerCalls=0,failDecode=false;
 presenter.getWorkerDecoder=()=>({closed:false,setSink(){},decode:async frame=>{workerCalls++;if(failDecode)throw Error('MD-DISPLAY: worker decode failed');return {image:{displayWidth:frame.width,displayHeight:frame.height,close(){},clone(){return this}},decodedAt:1}}});
 try{
  await presenter.present({subscription_id:'s',generation:1,tab_id:'t',document_id:'d',sequence:1,kind:'png',css_width:320,css_height:200,width:320,height:200,device_scale_factor:1,data:new Uint8Array([1])});
  await assert.rejects(presenter.present({subscription_id:'s',generation:1,tab_id:'t',document_id:'d',sequence:2,kind:'video',codec:'vp8',key:false,css_width:320,css_height:200,width:320,height:200,device_scale_factor:1,data:new Uint8Array([1])}),/video base lost/);
  assert.equal(workerCalls,0);
  // Key succeeds, next delta fails decode -> videoSequence resets to null so post-recovery delta rejects without dispatching.
  assert.equal(await presenter.present({subscription_id:'s',generation:1,tab_id:'t',document_id:'d',sequence:3,kind:'video',codec:'vp8',key:true,css_width:320,css_height:200,width:320,height:200,device_scale_factor:1,data:new Uint8Array([1])}),true);
  failDecode=true;
  await assert.rejects(presenter.present({subscription_id:'s',generation:1,tab_id:'t',document_id:'d',sequence:4,kind:'video',codec:'vp8',key:false,css_width:320,css_height:200,width:320,height:200,device_scale_factor:1,data:new Uint8Array([1])}),/worker decode failed/);
  await presenter.present({subscription_id:'s',generation:1,tab_id:'t',document_id:'d',sequence:5,kind:'png',css_width:320,css_height:200,width:320,height:200,device_scale_factor:1,data:new Uint8Array([1])});
  const before=workerCalls;
  await assert.rejects(presenter.present({subscription_id:'s',generation:1,tab_id:'t',document_id:'d',sequence:6,kind:'video',codec:'vp8',key:false,css_width:320,css_height:200,width:320,height:200,device_scale_factor:1,data:new Uint8Array([1])}),/video base lost/);
  assert.equal(workerCalls,before);
 }finally{presenter.close();Object.assign(globalThis,prior)}
});
