// Row 1448: the canvas that lies over the page copy for a moment after a click, as the drawing worker fills it.
import test from 'node:test';
import assert from 'node:assert/strict';
let copy=0;
const settled=()=>new Promise(resolve=>setTimeout(resolve,0));
const canvasOf=(width,height,log)=>{const canvas={width,height};const context={canvas,drawImage(from){log?.push(from===undefined?'nothing':`picture ${canvas.width}x${canvas.height}`)},clearRect(x,y,w,h){log?.push(`empty ${w}x${h}`)}};canvas.getContext=()=>context;return canvas;};
async function inWorker(run){
 const names=['WorkerGlobalScope','self','VideoDecoder','EncodedVideoChunk'],prior=Object.fromEntries(names.map(name=>[name,globalThis[name]])),posted=[];
 globalThis.WorkerGlobalScope=class{static [Symbol.hasInstance](value){return value===globalThis}};
 globalThis.self={postMessage:data=>posted.push(data)};
 globalThis.EncodedVideoChunk=class{constructor(value){Object.assign(this,value)}};
 const frame=timestamp=>({timestamp,displayWidth:320,displayHeight:200,clone:()=>frame(timestamp),close(){}});
 globalThis.VideoDecoder=class{constructor(callbacks){this.callbacks=callbacks;this.state='configured'}configure(){}close(){this.state='closed'}decode(chunk){queueMicrotask(()=>this.callbacks.output(frame(chunk.timestamp)))}};
 try{
  await import(`./decoder-worker.mjs?front-canvas-${++copy}`);
  const send=data=>globalThis.self.onmessage({data});let id=0;
  await run({send,posted,show:async(extra={})=>{id++;send({id,channel:8,codec:'avc1.420033',key:id===1,sequence:id,width:320,height:200,cssWidth:320,cssHeight:200,sink:true,bytes:new Uint8Array([1]),...extra});await settled();}});
 }finally{for(const [name,value] of Object.entries(prior))if(value===undefined)delete globalThis[name];else globalThis[name]=value;}
}
test('row 1448 the front canvas stays empty until the marked picture, then follows, and is empty again at the end',()=>inWorker(async({send,posted,show})=>{
 const log=[],front=canvasOf(1,1,log);send({op:'canvas',canvas:canvasOf(1,1)});send({op:'front',canvas:front,on:false});
 await show({reveal:true});assert.deepEqual(log,[],'nobody pressed anything: the page shows the picture itself');
 send({op:'front',on:true});await show();assert.deepEqual(log,['empty 320x200'],'a picture for the hidden copy is not shown');
 await show({reveal:true});await show();assert.deepEqual(log.slice(1),['picture 320x200','picture 320x200']);
 send({op:'front',on:false});await show();assert.deepEqual(log.slice(3),['empty 1x1'],'nothing is left on it, and it holds no memory');
 assert.deepEqual([posted.length,posted.filter(message=>message.error).length],[5,0],'every picture is answered as before');
}));
test('row 1448 the front canvas has its full size at the press, not only with its first picture',()=>inWorker(async({send,show})=>{
 const front=canvasOf(1,1);send({op:'canvas',canvas:canvasOf(1,1)});send({op:'front',canvas:front,on:false});
 send({op:'front',on:true});assert.deepEqual([front.width,front.height],[1,1],'no picture yet, so no size is known');
 send({op:'front',on:false});await show();assert.deepEqual([front.width,front.height],[1,1],'nobody pressed');
 send({op:'front',on:true});assert.deepEqual([front.width,front.height],[320,200]);
}));
