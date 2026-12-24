// MD-DISPLAY-04: decode ownership, tile batch pinning and prediction restoration.
import test from 'node:test';import assert from 'node:assert/strict';import{WorkerVideoDecoder}from'./decoder-worker.mjs';import{ScrollPrediction}from'./scroll-prediction.mjs';
test('MD-DISPLAY worker decoder bounds jobs and closes late transferred frames',async()=>{let worker;class W{constructor(){worker=this}postMessage(data){this.sent=data}terminate(){this.stopped=true}}const d=new WorkerVideoDecoder(W),f={codec:'vp09.00.40.08',key:true,sequence:1,width:2560,height:1600};const pending=d.decode(f,new Uint8Array([1]));await assert.rejects(d.decode(f,new Uint8Array([1])),/busy/);let closed=0;const frame={close(){closed++}};worker.onmessage({data:{id:worker.sent.id,frame}});assert.equal(await pending,frame);const closing=d.decode({...f,sequence:2,key:false},new Uint8Array([2]));d.close();await assert.rejects(closing,/closed/);worker.onmessage({data:{id:worker.sent.id,frame}});assert.equal(closed,1);assert.equal(worker.stopped,true)});
test('MD-DISPLAY optional scroll prediction restores real pixels and requires an explicit rectangle',()=>{const old=globalThis.OffscreenCanvas;const draws=[];globalThis.OffscreenCanvas=class{constructor(w,h){this.width=w;this.height=h}getContext(){return {drawImage(...args){draws.push(args)}}}};try{const canvas={width:2560,height:1600,getContext:()=>({save(){},restore(){},beginPath(){},rect(){},clip(){},drawImage(...args){draws.push(args)}})},input={kind:'scroll',delta_x:0,delta_y:40};assert.equal(new ScrollPrediction(canvas,null).predict(input,2),false);const p=new ScrollPrediction(canvas,{x:0,y:100,width:1280,height:700});assert.equal(p.predict(input,2),true);assert.equal(draws.length,2);p.restore();assert.equal(draws.length,3);assert.equal(p.saved,null);p.close()}finally{globalThis.OffscreenCanvas=old}});

test('MP-11 the decoder worker replaces an errored decoder on the next key frame',async()=>{
 const prior={WorkerGlobalScope:globalThis.WorkerGlobalScope,self:globalThis.self,VideoDecoder:globalThis.VideoDecoder,EncodedVideoChunk:globalThis.EncodedVideoChunk};
 const posted=[];let fail=true;
 globalThis.WorkerGlobalScope=class{static [Symbol.hasInstance](value){return value===globalThis}};
 globalThis.self={postMessage:data=>posted.push(data)};
 globalThis.EncodedVideoChunk=class{constructor(value){Object.assign(this,value)}};
 globalThis.VideoDecoder=class{constructor(c){this.c=c;this.state='configured'}configure(){}
  close(){if(this.state==='closed')throw Error('InvalidStateError');this.state='closed'}
  decode(chunk){queueMicrotask(()=>{if(fail){this.state='closed';this.c.error(Error('decode'))}else this.c.output({timestamp:chunk.timestamp,close(){}})})}};
 try{
  await import('./decoder-worker.mjs?errored-decoder');
  const send=id=>globalThis.self.onmessage({data:{id,codec:'vp8',key:true,sequence:id,width:8,height:8,bytes:new Uint8Array([1])}});
  send(1);await new Promise(resolve=>setTimeout(resolve,0));
  fail=false;send(2);await new Promise(resolve=>setTimeout(resolve,0));
  assert.deepEqual(posted.map(m=>[m.id,Boolean(m.error)]),[[1,true],[2,false]]);
 }finally{for(const [key,value] of Object.entries(prior))if(value===undefined)delete globalThis[key];else globalThis[key]=value}
})

// MP-08/MP-10/MP-11: multiplexing retains ownership and per-chain bounds.
test('MP-08/MP-10/MP-11 shared decoder channels reset independently and close late output',async()=>{
 let worker;class W{constructor(){worker=this;this.messages=[]}postMessage(data){this.messages.push(data)}terminate(){this.stopped=true}}
 const d=new WorkerVideoDecoder(W),f={codec:'vp8',key:true,sequence:1,width:1280,height:100};
 const row=d.decode(f,new Uint8Array([1]),0),video=d.decode(f,new Uint8Array([2]),8);row.catch(()=>{});
 await assert.rejects(d.decode(f,new Uint8Array([3]),0),/busy/);
 await assert.rejects(d.decode(f,new Uint8Array([3]),9),/busy/);
 d.reset(0);await assert.rejects(row,/reset/);assert.equal(d.closed,false);
 let closed=0;worker.onmessage({data:{id:worker.messages[0].id,frame:{close(){closed++}}}});assert.equal(closed,1);
 const frame={close(){closed++}};worker.onmessage({data:{id:worker.messages[1].id,frame}});assert.equal(await video,frame);
 const restarted=d.decode(f,new Uint8Array([4]),0);d.close();await assert.rejects(restarted,/closed/);assert(worker.stopped);
});

test('V5-A decoder worker configures BT.709/SMPTE170M limited-range colorSpace for H.264',async()=>{
 const prior={WorkerGlobalScope:globalThis.WorkerGlobalScope,self:globalThis.self,VideoDecoder:globalThis.VideoDecoder,EncodedVideoChunk:globalThis.EncodedVideoChunk};
 const configs=[],posted=[];
 globalThis.WorkerGlobalScope=class{static [Symbol.hasInstance](value){return value===globalThis}};
 globalThis.self={postMessage:data=>posted.push(data)};
 globalThis.EncodedVideoChunk=class{constructor(value){Object.assign(this,value)}};
 globalThis.VideoDecoder=class{constructor(c){this.c=c;this.state='configured'}configure(cfg){configs.push(cfg)}close(){this.state='closed'}decode(chunk){queueMicrotask(()=>this.c.output({timestamp:chunk.timestamp,close(){}}))}};
 try{
  await import('./decoder-worker.mjs?v5a-colorspace');
  globalThis.self.onmessage({data:{id:1,channel:8,codec:'avc1.420033',key:true,sequence:1,width:64,height:64,bytes:new Uint8Array([1])}});
  await new Promise(resolve=>setTimeout(resolve,0));
  assert.equal(posted.length,1);assert(!posted[0].error);
  assert.deepEqual(configs[0].colorSpace,{primaries:'bt709',transfer:'bt709',matrix:'smpte170m',fullRange:false});
 }finally{for(const [key,value] of Object.entries(prior))if(value===undefined)delete globalThis[key];else globalThis[key]=value}
});

test('row 1610: decoder worker configures BT.709 limited-range colorSpace for VP8',async()=>{
 const prior={WorkerGlobalScope:globalThis.WorkerGlobalScope,self:globalThis.self,VideoDecoder:globalThis.VideoDecoder,EncodedVideoChunk:globalThis.EncodedVideoChunk};
 const configs=[],posted=[];
 globalThis.WorkerGlobalScope=class{static [Symbol.hasInstance](value){return value===globalThis}};
 globalThis.self={postMessage:data=>posted.push(data)};
 globalThis.EncodedVideoChunk=class{constructor(value){Object.assign(this,value)}};
 globalThis.VideoDecoder=class{constructor(c){this.c=c;this.state='configured'}configure(cfg){configs.push(cfg)}close(){this.state='closed'}decode(chunk){queueMicrotask(()=>this.c.output({timestamp:chunk.timestamp,close(){}}))}};
 try{
  await import('./decoder-worker.mjs?row1610-vp8-colorspace');
  globalThis.self.onmessage({data:{id:1,channel:8,codec:'vp8',key:true,sequence:1,width:1272,height:708,bytes:new Uint8Array([1])}});
  await new Promise(resolve=>setTimeout(resolve,0));
  assert.equal(posted.length,1);assert(!posted[0].error);
  assert.deepEqual(configs[0].colorSpace,{primaries:'bt709',transfer:'bt709',matrix:'bt709',fullRange:false});
 }finally{for(const [key,value] of Object.entries(prior))if(value===undefined)delete globalThis[key];else globalThis[key]=value}
});
